use super::*;
use novovm_protocol::{
    native_query::{UcaNumberSelectorV1, UcaNumberStateV1},
    uca_registration::{RegistrationCommand, ORDINARY_UCA_NUMBER_MIN},
};

pub(super) fn discover(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    selector: UcaNumberSelectorV1,
) -> Result<UcaNumberStateV1> {
    let context = nodes[0].node.controller.context();
    let request = Query::UcaNumber {
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        selector,
    };
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(Instant::now() < deadline, "number observation deadline");
        match query(nodes, client, request.clone())? {
            Answer::UcaNumber(UcaNumberStateV1::Pending) => (),
            Answer::UcaNumber(state) => return Ok(state),
            other => anyhow::bail!("unexpected UCA number observation {other:?}"),
        }
    }
}

pub(super) fn check_all(
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    id: &UcaIdentityIdV1,
    number: u64,
    head: &PublishedHead,
) -> Result<()> {
    let expected = UcaNumberStateV1::Present {
        identity: id.clone(),
        number,
        height: head.height,
        state_root: head.state_root,
    };
    for client in clients {
        for selector in [
            UcaNumberSelectorV1::Number(number),
            UcaNumberSelectorV1::Identity(id.clone()),
        ] {
            assert_eq!(discover(nodes, client, selector)?, expected);
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Number {
    Sequential(u64),
    Origin(novovm_protocol::uca_number::UcaOriginV1),
}

impl std::fmt::Display for Number {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sequential(n) => n.fmt(formatter),
            Self::Origin(origin) => origin.fmt(formatter),
        }
    }
}

impl Number {
    pub(super) fn check_all(
        self,
        nodes: &mut [rpc::RpcLifecycle],
        clients: &mut [client::NativeApplicationClient],
        id: &UcaIdentityIdV1,
        head: &PublishedHead,
    ) -> Result<()> {
        match self {
            Self::Sequential(n) => check_all(nodes, clients, id, n, head),
            Self::Origin(origin) => super::origin::check_all(nodes, clients, id, origin, head),
        }
    }
}

pub(super) fn backfill(
    runtime: &AoemExecFacade,
    key: &novovm_exec::pq_signature::MldsaKeyPair,
    birth: Option<novovm_protocol::uca_registration::UcaOriginClaimV1>,
    intent: &UcaRegistrationIntentV1,
    grant: &ApplicationGrantSelectorV1,
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    ingress: usize,
) -> Result<Number> {
    let before = nodes[0].node.controller.parent();
    let height = before.height + 1;
    let identity_query = Query::UcaIdentity {
        chain_id: intent.chain_id,
        genesis: intent.genesis,
        identity: intent.identity.clone(),
    };
    let read_identity = |nodes: &mut [rpc::RpcLifecycle],
                         client: &mut client::NativeApplicationClient|
     -> Result<_> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(Instant::now() < deadline, "backfill identity query timeout");
            match query(nodes, client, identity_query.clone())? {
                Answer::UcaIdentity(IdentityStateV1::Pending) => (),
                Answer::UcaIdentity(IdentityStateV1::Present(view)) => return Ok(view),
                other => anyhow::bail!("backfill identity missing {other:?}"),
            }
        }
    };
    let old_identity = read_identity(nodes, &mut clients[ingress])?;
    let old_grants = grant_views(nodes, clients, grant, before.height)?;
    assert!(
        matches!(discover(nodes, &mut clients[ingress], UcaNumberSelectorV1::Identity(intent.identity.clone()))?, UcaNumberStateV1::Missing{state_root, height} if state_root==before.state_root && height==before.height)
    );
    if birth.is_some() {
        use novovm_protocol::native_query::{UcaOriginSelectorV1, UcaOriginStateV1};
        assert!(
            matches!(super::origin::discover(nodes, &mut clients[ingress], UcaOriginSelectorV1::Identity(intent.identity.clone()))?,
            UcaOriginStateV1::Missing{state_root, height} if state_root == before.state_root && height == before.height)
        );
    }
    let claim = UcaRegistrationIntentV1 {
        valid_from_height: height,
        valid_until_height: height + 10,
        ..intent.clone()
    };
    let (raw, number) = match birth {
        Some(birth) => {
            // Real historical header and holder signatures. Neither re-signing an altered
            // old intent nor re-signing a changed parent/QC may produce birth authority.
            let node = &nodes[0].node;
            let execution = crate::native_pipeline::execution::plan::BatchContext {
                height,
                ..node.template
            };
            let check = |evidence| -> Result<_> {
                let signed = runtime.sign_uca_origin_claim(
                    claim.clone(),
                    evidence,
                    &key.public_key,
                    &key.expanded_secret_key,
                    height,
                )?;
                let signed = runtime.verify_registration_command(
                    RegistrationCommand::ClaimOrigin,
                    signed,
                    intent.chain_id,
                    intent.genesis,
                    height,
                )?;
                crate::native_pipeline::business::uca_registration_origin::verify_origin_claim(
                    &signed,
                    &execution,
                    node.pipeline.origin_trust.as_deref(),
                )
            };
            let original = check(birth.clone())?;
            assert_eq!(original.origin, birth.origin);
            assert!(original.registration_digest.is_some());
            for mutation in 0..3 {
                let mut altered = birth.clone();
                let old = altered.registration.as_mut().unwrap();
                match mutation {
                    0 => old.intent.valid_until_height += 1,
                    1 => old.parent.state_root[0] ^= 1,
                    _ => *old.finalized_header.last_mut().unwrap() ^= 1,
                }
                assert!(check(altered).is_err());
            }
            println!("V8 historical birth authenticated; independently re-signed changed old intent, parent and QC were rejected");
            let number = Number::Origin(birth.origin);
            let signed = runtime.sign_uca_origin_claim(
                claim,
                birth,
                &key.public_key,
                &key.expanded_secret_key,
                height,
            )?;
            (
                signed.encode_command(RegistrationCommand::ClaimOrigin)?,
                number,
            )
        }
        None => {
            let command = RegistrationCommand::ClaimNumber;
            let signed = runtime.sign_registration_command(
                command,
                claim,
                &key.public_key,
                &key.expanded_secret_key,
                intent.chain_id,
                intent.genesis,
                height,
            )?;
            (
                signed.encode_command(command)?,
                Number::Sequential(ORDINARY_UCA_NUMBER_MIN),
            )
        }
    };
    let input = clients[ingress].prepare_uca_registration(raw.clone())?;
    send_input(nodes, &mut clients[ingress], &input)?;
    let published = heads(nodes, clients, height, 0)?;
    number.check_all(nodes, clients, &grant.identity, &published[0])?;
    if let Number::Sequential(value) = number {
        use crate::native_pipeline::{
            business::uca_registration_origin::verify_origin_receipt,
            consensus::statement::finalized_header,
        };
        use novovm_protocol::native_query::UcaOriginMaterialV1;
        assert_eq!(
            super::origin::material(nodes, &mut clients[ingress], &grant.identity, height)?,
            UcaOriginMaterialV1::Missing
        );
        let old = SignedUcaRegistrationV1::decode_command(&raw)?.0;
        let bytes = header_at(nodes, &mut clients[ingress], height)?;
        let domain = crate::native_pipeline::consensus::wire::Context {
            height,
            parent_block_hash: before.block_hash,
            parent_decision_hash: before.decision_hash,
            ..nodes[0].node.controller.context()
        };
        let header = finalized_header::verify(&bytes, &nodes[0].node.validators, domain, &before)?;
        assert!(verify_origin_receipt(&old.intent, Some(value), &header).is_err());
        println!("V7 authentic backfill QC at H{height} rejected as an origin; public metadata returned Missing");
    }
    let id = read_identity(nodes, &mut clients[ingress])?;
    assert_eq!(
        id,
        novovm_protocol::native_query::UcaIdentityViewV1 {
            state_root: published[0].state_root,
            height,
            ..old_identity
        }
    );
    for (old, updated) in old_grants
        .into_iter()
        .zip(grant_views(nodes, clients, grant, height)?)
    {
        assert_eq!(
            updated,
            ApplicationGrantViewV1 {
                state_root: published[0].state_root,
                height,
                ..old
            }
        );
    }
    // The caller missed its first publication answer. Re-submit identical signed bytes through a different device.
    let peer = (ingress + 1) % clients.len();
    let retry = clients[peer].prepare_uca_registration(raw.clone())?;
    send_input(nodes, &mut clients[peer], &retry)?;
    assert_eq!(
        query(
            nodes,
            &mut clients[peer],
            Query::UcaRegistration {
                request_hash: Sha256::digest(&raw).into()
            }
        )?,
        Answer::UcaRegistration(RegistrationStatusV1::Finalized {
            height,
            block_hash: published[0].block_hash
        })
    );
    assert_eq!(heads(nodes, clients, height, 0)?, published);
    println!("UCA backfill and late retry retained original identity and grant at height {height}, number {number}, block {}, root {}", rpc::hex(&published[0].block_hash), rpc::hex(&published[0].state_root));
    Ok(number)
}
