use super::*;
use novovm_protocol::{
    native_query::{UcaOriginSelectorV1, UcaOriginStateV1},
    uca_number::UcaOriginV1,
};

pub(super) fn material(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    identity: &UcaIdentityIdV1,
    height: u64,
) -> Result<novovm_protocol::native_query::UcaOriginMaterialV1> {
    use novovm_protocol::native_query::UcaOriginMaterialV1;
    let domain = nodes[0].node.controller.context();
    let request = Query::UcaOriginMaterial {
        chain_id: domain.chain_id,
        genesis: domain.genesis_config_commitment,
        identity: identity.clone(),
        height,
    };
    let read = |nodes: &mut [rpc::RpcLifecycle],
                client: &mut client::NativeApplicationClient,
                request: Query|
     -> Result<_> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(
                Instant::now() < deadline,
                "origin witness metadata deadline"
            );
            match query(nodes, client, request.clone())? {
                Answer::UcaOriginMaterial(UcaOriginMaterialV1::Pending) => (),
                Answer::UcaOriginMaterial(value) => return Ok(value),
                other => anyhow::bail!("unexpected original UCA metadata {other:?}"),
            }
        }
    };
    let located = read(nodes, client, request)?;
    if !matches!(located, UcaOriginMaterialV1::Missing) {
        let automatic = read(
            nodes,
            client,
            Query::UcaOriginMaterialAuto {
                chain_id: domain.chain_id,
                genesis: domain.genesis_config_commitment,
                identity: identity.clone(),
            },
        )?;
        assert_eq!(automatic, located);
        println!("UCA original registration auto lookup matched certified material at H{height}");
    }
    Ok(located)
}

pub(super) fn discover(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    selector: UcaOriginSelectorV1,
) -> Result<UcaOriginStateV1> {
    let context = nodes[0].node.controller.context();
    let request = Query::UcaOrigin {
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        selector,
    };
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(Instant::now() < deadline, "origin observation deadline");
        match query(nodes, client, request.clone())? {
            Answer::UcaOrigin(UcaOriginStateV1::Pending) => (),
            Answer::UcaOrigin(state) => return Ok(state),
            other => anyhow::bail!("unexpected UCA origin observation {other:?}"),
        }
    }
}

pub(super) fn check_all(
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    id: &UcaIdentityIdV1,
    origin: UcaOriginV1,
    head: &PublishedHead,
) -> Result<()> {
    let expected = UcaOriginStateV1::Present {
        identity: id.clone(),
        origin,
        height: head.height,
        state_root: head.state_root,
    };
    for client in clients {
        for selector in [
            UcaOriginSelectorV1::Identity(id.clone()),
            UcaOriginSelectorV1::Origin(origin),
        ] {
            assert_eq!(discover(nodes, client, selector)?, expected);
        }
    }
    Ok(())
}

/// Positions come directly from immutable published input bytes, independently of the RPC index.
pub(super) fn archived_positions(
    nodes: &mut [rpc::RpcLifecycle],
    start: u64,
    end: u64,
) -> Result<std::collections::BTreeMap<[u8; 32], UcaOriginV1>> {
    let mut positions = std::collections::BTreeMap::new();
    for height in start..=end {
        let node = &nodes[0].node;
        let mut archive = ArchiveRead::new(
            height,
            node.controller.parent(),
            node.controller.context(),
            node.validators.clone(),
        )?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(Instant::now() < deadline, "origin block archive deadline");
            if let Some(block) = archive.poll(&nodes[0].node.pipeline)? {
                let block = block.context("finalized registration archive missing")?;
                for (i, raw) in block.stored().raw_transactions().iter().enumerate() {
                    let hash: [u8; 32] = Sha256::digest(raw).into();
                    ensure!(
                        positions
                            .insert(
                                hash,
                                UcaOriginV1 {
                                    height,
                                    index: u32::try_from(i)?
                                }
                            )
                            .is_none(),
                        "duplicate archived registration"
                    );
                }
                break;
            }
            tick(nodes)?;
        }
    }
    Ok(positions)
}

fn submit_genesis_claim(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    raw: Vec<u8>,
) -> Result<Query> {
    let selector = Query::UcaRegistration {
        request_hash: Sha256::digest(&raw).into(),
    };
    let input = client.prepare_uca_registration(raw)?;
    send_input(nodes, client, &input)?;
    Ok(selector)
}

fn await_claim_outcome(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    selector: Query,
    expected: RegistrationStatusV1,
) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(Instant::now() < deadline, "genesis claim outcome deadline");
        match query(nodes, client, selector.clone())? {
            Answer::UcaRegistration(status) if status == expected => return Ok(()),
            Answer::UcaRegistration(
                RegistrationStatusV1::NotRecent
                | RegistrationStatusV1::Received
                | RegistrationStatusV1::Verified,
            ) => (),
            answer => anyhow::bail!(
                "unexpected genesis origin claim outcome: {answer:?}; expected {expected:?}"
            ),
        }
    }
}

pub(super) fn claim_genesis(
    runtime: &AoemExecFacade,
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    owner: (&[u8], &[u8]),
) -> Result<()> {
    use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
    use novovm_protocol::uca_registration::{RegistrationCommand, UcaOriginClaimV1};
    let context = nodes[0].node.controller.context();
    let id = UcaIdentityIdV1::new(IDS[0]).map_err(anyhow::Error::msg)?;
    let (public, secret) = owner;
    let intent = UcaRegistrationIntentV1 {
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        identity: id.clone(),
        primary_key_ref: derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, public)
            .as_slice()
            .try_into()?,
        valid_from_height: context.height,
        valid_until_height: context.height + 8,
    };
    let signed = |rank, intent, height| -> Result<Vec<u8>> {
        let claim = UcaOriginClaimV1 {
            origin: UcaOriginV1 {
                height: 0,
                index: rank,
            },
            registration: None,
        };
        Ok(runtime
            .sign_uca_origin_claim(intent, claim, public, secret, height)?
            .encode_command(RegistrationCommand::ClaimOrigin)?)
    };
    let read_identity = |nodes: &mut [rpc::RpcLifecycle],
                         client: &mut client::NativeApplicationClient|
     -> Result<_> {
        let selector = Query::UcaIdentity {
            chain_id: context.chain_id,
            genesis: context.genesis_config_commitment,
            identity: id.clone(),
        };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(
                Instant::now() < deadline,
                "genesis identity observation deadline"
            );
            match query(nodes, client, selector.clone())? {
                Answer::UcaIdentity(IdentityStateV1::Pending) => (),
                Answer::UcaIdentity(IdentityStateV1::Present(view)) => return Ok(view),
                other => anyhow::bail!("genesis identity absent {other:?}"),
            }
        }
    };
    let before = read_identity(nodes, &mut clients[0])?;
    let outsider = runtime
        .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
        .generate_keypair()?;
    let foreign_intent = UcaRegistrationIntentV1 {
        primary_key_ref: derive_primary_key_ref_from_binding_v1(
            UcaKeyAlgo::Mldsa65,
            &outsider.public_key,
        )
        .as_slice()
        .try_into()?,
        ..intent.clone()
    };
    let impostor = runtime.sign_uca_origin_claim(
        foreign_intent,
        UcaOriginClaimV1 {
            origin: UcaOriginV1 {
                height: 0,
                index: 0,
            },
            registration: None,
        },
        &outsider.public_key,
        &outsider.expanded_secret_key,
        context.height,
    )?;
    let impostor_status = submit_genesis_claim(
        nodes,
        &mut clients[0],
        impostor.encode_command(RegistrationCommand::ClaimOrigin)?,
    )?;
    await_claim_outcome(
        nodes,
        &mut clients[0],
        impostor_status,
        RegistrationStatusV1::RetryVerification,
    )?;
    assert_eq!(read_identity(nodes, &mut clients[0])?, before);
    // Rank 1 is outside this signed manifest's single identity.
    let wrong_rank = submit_genesis_claim(
        nodes,
        &mut clients[0],
        signed(1, intent.clone(), context.height)?,
    )?;
    await_claim_outcome(
        nodes,
        &mut clients[0],
        wrong_rank,
        RegistrationStatusV1::RetryVerification,
    )?;
    assert_eq!(read_identity(nodes, &mut clients[0])?, before);
    assert_eq!(
        discover(
            nodes,
            &mut clients[0],
            UcaOriginSelectorV1::Identity(id.clone())
        )?,
        UcaOriginStateV1::Missing {
            height: before.height,
            state_root: before.state_root
        }
    );

    let origin = UcaOriginV1 {
        height: 0,
        index: 0,
    };
    let issued = submit_genesis_claim(
        nodes,
        &mut clients[0],
        signed(0, intent.clone(), context.height)?,
    )?;
    let head = heads(nodes, clients, context.height, 0)?;
    let head = &head[0];
    await_claim_outcome(
        nodes,
        &mut clients[0],
        issued,
        RegistrationStatusV1::Finalized {
            height: head.height,
            block_hash: head.block_hash,
        },
    )?;
    check_all(nodes, clients, &id, origin, head)?;
    let after = read_identity(nodes, &mut clients[0])?;
    assert_eq!(
        after,
        novovm_protocol::native_query::UcaIdentityViewV1 {
            height: head.height,
            state_root: head.state_root,
            ..before
        }
    );

    let mut fresh_intent = intent;
    fresh_intent.valid_until_height += 1;
    let repeated = submit_genesis_claim(
        nodes,
        &mut clients[1],
        signed(0, fresh_intent, head.height + 1)?,
    )?;
    await_claim_outcome(
        nodes,
        &mut clients[1],
        repeated,
        RegistrationStatusV1::IdentityAlreadyRegistered,
    )?;
    check_all(nodes, clients, &id, origin, head)?;
    assert_eq!(read_identity(nodes, &mut clients[1])?, after);
    println!("UCA genesis manifest owner {id:?}, wrong original key and wrong rank RetryVerification; original rank 0 number {origin} finalized H{}; freshly signed claim returned IdentityAlreadyRegistered; original binding unchanged", head.height);
    Ok(())
}
