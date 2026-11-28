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

pub(super) fn backfill(
    runtime: &AoemExecFacade,
    key: &novovm_exec::pq_signature::MldsaKeyPair,
    intent: &UcaRegistrationIntentV1,
    grant: &ApplicationGrantSelectorV1,
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    ingress: usize,
) -> Result<u64> {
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
    let command = RegistrationCommand::ClaimNumber;
    let claim = UcaRegistrationIntentV1 {
        valid_from_height: height,
        valid_until_height: height + 10,
        ..intent.clone()
    };
    let raw = runtime
        .sign_registration_command(
            command,
            claim,
            &key.public_key,
            &key.expanded_secret_key,
            intent.chain_id,
            intent.genesis,
            height,
        )?
        .encode_command(command)?;
    let input = clients[ingress].prepare_uca_registration(raw.clone())?;
    send_input(nodes, &mut clients[ingress], &input)?;
    let published = heads(nodes, clients, height, 0)?;
    let number = ORDINARY_UCA_NUMBER_MIN;
    check_all(nodes, clients, &grant.identity, number, &published[0])?;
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
