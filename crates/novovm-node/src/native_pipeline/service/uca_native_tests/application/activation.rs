//! Existing-store activation via the original four validator and application paths.
use super::*;
use crate::native_pipeline::{
    consensus::{business_activation::review_activation_for, ArchiveRead},
    service::client::operator::receipt_proof::Download,
};
use novovm_protocol::{
    native_query::{ApplicationCommandStatusV1, IdentityStateV1, RegistrationStatusV1},
    uca_registration::{SignedUcaRegistrationV1, UcaRegistrationIntentV1, REGISTRATION_CONTEXT_V1},
};
#[cfg(feature = "iroh-transport")]
mod asas_v8;
#[cfg(feature = "iroh-transport")]
mod authority_proof;
mod concurrent;
#[cfg(feature = "iroh-transport")]
mod external_registration;
#[cfg(feature = "iroh-transport")]
mod first_enrollment;
#[cfg(all(windows, feature = "isolated-classic-reward"))]
pub(in super::super) use first_enrollment::resume_classic;
#[cfg(feature = "iroh-transport")]
pub(in super::super) use first_enrollment::run_founder;
mod numbered;
mod origin;
mod pressure;

fn application_command_status(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    command: &SignedApplicationGrantV1,
) -> Result<ApplicationCommandStatusV1> {
    let selector = Query::UcaApplicationCommand {
        command_id: command.intent.command_id()?,
    };
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "application command status deadline"
        );
        match query(nodes, client, selector.clone())? {
            Answer::UcaApplicationCommand(ApplicationCommandStatusV1::NotRecent) => continue,
            Answer::UcaApplicationCommand(status) => return Ok(status),
            answer => anyhow::bail!("unexpected application command answer: {answer:?}"),
        }
    }
}

fn archived_parent(
    nodes: &mut [rpc::RpcLifecycle],
) -> Result<crate::native_pipeline::consensus::statement::ParentPoint> {
    let parent = nodes[0].node.controller.parent();
    let boundary = nodes[0].node.controller.context();
    let mut archive = ArchiveRead::new(
        parent.height,
        parent,
        boundary,
        nodes[0].node.validators.clone(),
    )?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "activation fixture archive deadline"
        );
        if let Some(block) = archive.poll(&nodes[0].node.pipeline)? {
            return Ok(block
                .context("fixture finalized anchor not found")?
                .parent());
        }
        tick(nodes)?;
    }
}

fn header_at(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    height: u64,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + TIMEOUT;
    let mut download = Download::header(height);
    loop {
        ensure!(
            Instant::now() < deadline,
            "activation fixture anchor download deadline"
        );
        let response = query(nodes, client, download.selector()?)?;
        if let Some(bytes) = download.accept(response)? {
            return Ok(bytes);
        }
    }
}

fn approved_configs(
    runtime: &AoemExecFacade,
    configs: &[ResidentConfig],
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    version: u32,
) -> Result<Vec<ResidentConfig>> {
    let parent = nodes[0].node.controller.parent();
    let boundary = nodes[0].node.controller.context();
    let preceding = archived_parent(nodes)?;
    let header = header_at(nodes, &mut clients[0], parent.height)?;
    let reviewed = review_activation_for(&configs[0], runtime, &preceding, &header, version)?;
    assert_eq!(reviewed.subject().context, boundary);
    assert_eq!(reviewed.subject().parent_state_root, parent.state_root);
    assert_eq!(reviewed.subject().next.semantic_version, version);
    assert!(reviewed.assemble(vec![]).is_err());
    let mut corrupted = header.clone();
    *corrupted.last_mut().context("test archive empty")? ^= 1;
    assert!(review_activation_for(&configs[0], runtime, &preceding, &corrupted, version).is_err());
    let approvals = configs
        .iter()
        .map(|config| {
            review_activation_for(config, runtime, &preceding, &header, version)?.approve(runtime)
        })
        .collect::<Result<Vec<_>>>()?;
    let bundle = reviewed.assemble(approvals)?;
    let mut configs = configs.to_vec();
    for config in &mut configs {
        config.business_activation = Some(bundle.clone());
        config.native_client_limit = 8;
    }
    Ok(configs)
}

fn reopen(
    configs: &[ResidentConfig],
    client_identity: &novovm_network::product_overlay::TransportIdentity,
) -> Result<(Vec<rpc::RpcLifecycle>, Vec<client::NativeApplicationClient>)> {
    let nodes = start(configs, StartMode::Existing)?;
    let validators = nodes[0].node.validators.clone();
    let clients = configs
        .iter()
        .map(|config| connect(config, validators.clone(), client_identity.clone()))
        .collect::<Result<Vec<_>>>()?;
    Ok((nodes, clients))
}

pub(super) fn run(
    runtime: &AoemExecFacade,
    configs: &[ResidentConfig],
    mut nodes: Vec<rpc::RpcLifecycle>,
    mut clients: Vec<client::NativeApplicationClient>,
    client_identity: novovm_network::product_overlay::TransportIdentity,
    prior: &[PublishedHead],
    flow: FixtureFlow,
    genesis_owner: (&[u8], &[u8]),
) -> Result<()> {
    let numbered = flow == FixtureFlow::Numbered || flow.uses_origin();
    use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};

    let parent = nodes[0].node.controller.parent();
    let boundary = nodes[0].node.controller.context();
    ensure!(
        boundary.height == parent.height + 1
            && prior.iter().all(|head| {
                head.state_root == parent.state_root && head.block_hash == parent.block_hash
            }),
        "activation fixture must start on the already published checkpoint"
    );
    let mut configs = approved_configs(runtime, configs, &mut nodes, &mut clients, 6)?;
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    let (mut nodes, mut clients) = reopen(&configs, &client_identity)?;
    assert_eq!(heads(&mut nodes, &mut clients, parent.height, 0)?, prior);
    let ingress = (0..4)
        .find(|index| !nodes[*index].node.controller.is_local_leader().unwrap())
        .context("nonleader registration ingress")?;

    let crypto = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let key = crypto.generate_keypair()?;
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key);
    let name = format!(
        "uca:{}",
        reference
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let identity = UcaIdentityIdV1::new(&name).map_err(anyhow::Error::msg)?;
    let intent = UcaRegistrationIntentV1 {
        chain_id: boundary.chain_id,
        genesis: boundary.genesis_config_commitment,
        identity: identity.clone(),
        primary_key_ref: reference.as_slice().try_into()?,
        valid_from_height: boundary.height,
        valid_until_height: boundary.height + 8,
    };
    let signature = crypto.sign(
        &key.public_key,
        &key.expanded_secret_key,
        &intent.signing_bytes()?,
        REGISTRATION_CONTEXT_V1,
    )?;
    let proof = SignedUcaRegistrationV1 {
        intent,
        public_key: key.public_key.to_vec(),
        signature,
        origin_claim: None,
    };
    let mut competing = proof.intent.clone();
    competing.valid_until_height += 1;
    let competing = runtime.sign_uca_registration_v1(
        competing,
        &key.public_key,
        &key.expanded_secret_key,
        boundary.chain_id,
        boundary.genesis_config_commitment,
        boundary.height,
    )?;
    let raw = [proof.encode()?, competing.encode()?];
    let registration_queries = raw.each_ref().map(|raw| Query::UcaRegistration {
        request_hash: Sha256::digest(raw).into(),
    });
    let solo = std::slice::from_mut(&mut nodes[ingress]);
    for raw in raw {
        let prepared = clients[ingress].prepare_uca_registration(raw)?;
        send_input(solo, &mut clients[ingress], &prepared)?;
    }
    let deadline = Instant::now() + TIMEOUT;
    for selector in &registration_queries {
        loop {
            ensure!(
                Instant::now() < deadline,
                "same-identity concurrent intake deadline"
            );
            match query(solo, &mut clients[ingress], selector.clone())? {
                Answer::UcaRegistration(RegistrationStatusV1::NotRecent) => continue,
                Answer::UcaRegistration(
                    RegistrationStatusV1::Received | RegistrationStatusV1::Verified,
                ) => break,
                answer => anyhow::bail!("same-identity claims must both reach intake: {answer:?}"),
            }
        }
    }
    let registered = heads(&mut nodes, &mut clients, boundary.height, 0)?;
    assert_ne!(registered[0].state_root, parent.state_root);
    let contests = registration_queries
        .iter()
        .map(|selector| query(&mut nodes, &mut clients[ingress], selector.clone()))
        .collect::<Result<Vec<_>>>()?;
    let winner = Answer::UcaRegistration(RegistrationStatusV1::Finalized {
        height: boundary.height,
        block_hash: registered[0].block_hash,
    });
    assert!(contests.contains(&winner));
    assert!(contests.contains(&Answer::UcaRegistration(
        RegistrationStatusV1::IdentityAlreadyRegistered
    )));
    let birth_claim = if flow.uses_origin() {
        use novovm_protocol::native_query::UcaOriginMaterialV1 as Material;
        use novovm_protocol::uca_registration::{NativeRegistrationOriginV1, UcaOriginClaimV1};
        let intents = [&proof.intent, &competing.intent];
        let selected = usize::from(contests[0] != winner);
        let Material::Registration {
            origin: birth,
            intent: original,
            original_number,
        } = origin::material(
            &mut nodes,
            &mut clients[ingress],
            &identity,
            boundary.height,
        )?
        else {
            anyhow::bail!("archived winning registration missing")
        };
        assert_eq!(&original, intents[selected]);
        assert_eq!(
            birth,
            novovm_protocol::uca_number::UcaOriginV1 {
                height: boundary.height,
                index: 0
            }
        );
        assert_eq!(original_number, None);
        let founder = UcaIdentityIdV1::new(IDS[0]).map_err(anyhow::Error::msg)?;
        assert_eq!(
            origin::material(&mut nodes, &mut clients[ingress], &founder, boundary.height)?,
            Material::Missing
        );
        assert_eq!(
            origin::material(&mut nodes, &mut clients[ingress], &identity, 0)?,
            Material::Missing
        );
        assert_eq!(
            origin::material(&mut nodes, &mut clients[ingress], &founder, 0)?,
            Material::Genesis {
                origin: novovm_protocol::uca_number::UcaOriginV1 {
                    height: 0,
                    index: 0
                },
                primary_key_digest: Sha256::digest(genesis_owner.0).into()
            }
        );
        println!("V8 original evidence over authenticated application query H{}: registered winner only, genesis founder rank 0 and original key commitment matched", boundary.height);
        Some(UcaOriginClaimV1 {
            origin: birth,
            registration: Some(NativeRegistrationOriginV1 {
                intent: original,
                parent: crate::native_pipeline::business::uca_registration_origin::origin_parent(
                    parent,
                ),
                original_number,
                finalized_header: header_at(&mut nodes, &mut clients[ingress], boundary.height)?,
            }),
        })
    } else {
        None
    };
    println!("UCA same identity: {registration_queries:?} => {contests:?}");
    #[cfg(feature = "iroh-transport")]
    let authority_verifier = {
        use crate::native_pipeline::{
            proof::uca_authority::UcaAuthorityClaimV1,
            service::client::operator::receipt_proof::FinalityVerifier,
        };
        let domain = MessageDomain {
            chain_id: boundary.chain_id,
            genesis: boundary.genesis_config_commitment,
            protocol: boundary.protocol_commitment,
            validators: nodes[0].node.validators.clone(),
        };
        let verifier = FinalityVerifier::new(&domain, client_identity.clone());
        if let Some(history) = &birth_claim {
            authority_proof::export_origin_history(
                &configs[0],
                &verifier,
                parent,
                nodes[0].node.validators.hash(),
                history,
            )?;
        }
        let intents = [&proof.intent, &competing.intent];
        let selected = usize::from(contests[0] != winner);
        if !numbered {
            authority_proof::check_certified(
                &mut nodes,
                &mut clients[ingress],
                &verifier,
                &configs[0],
                parent,
                (
                    UcaAuthorityClaimV1::Registration(intents[selected].clone()),
                    UcaAuthorityClaimV1::Registration(intents[1 - selected].clone()),
                ),
                &format!("registration-{}", boundary.height),
            )?;
        }
        verifier
    };
    let selector = Query::UcaIdentity {
        chain_id: boundary.chain_id,
        genesis: boundary.genesis_config_commitment,
        identity: identity.clone(),
    };
    for client in &mut clients {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(
                Instant::now() < deadline,
                "native registration identity query timeout"
            );
            match query(&mut nodes, client, selector.clone())? {
                Answer::UcaIdentity(IdentityStateV1::Present(view)) => {
                    assert_eq!(view.primary_key_ref, proof.intent.primary_key_ref);
                    assert_eq!(view.state_root, registered[0].state_root);
                    assert_eq!(view.status, IdentityStatusV1::Active);
                    break;
                }
                Answer::UcaIdentity(IdentityStateV1::Pending) => (),
                answer => anyhow::bail!("unexpected native registration query result: {answer:?}"),
            }
        }
    }
    let selector = ApplicationGrantSelectorV1 {
        chain_id: boundary.chain_id,
        genesis: boundary.genesis_config_commitment,
        identity,
        application: [71; 32],
        service: [72; 32],
        device: [73; 32],
    };
    let grant_height = boundary.height + 1;
    let application = runtime.application_grant_signer_v1()?.sign(
        ApplicationGrantIntentV1 {
            selector: selector.clone(),
            issuer_key_ref: proof.intent.primary_key_ref,
            expected_revision: 0,
            valid_from_height: grant_height,
            valid_until_height: grant_height + 8,
            action: ApplicationGrantActionV1::Authorize {
                not_before_height: grant_height,
                expires_at_height: grant_height + 20,
            },
        },
        &key.public_key,
        &key.expanded_secret_key,
    )?;
    send_application(&mut nodes, &mut clients[ingress], &application)?;
    let published = heads(&mut nodes, &mut clients, grant_height, 0)?;
    assert_ne!(published[0].state_root, registered[0].state_root);
    if flow.uses_origin() {
        assert_eq!(
            origin::material(
                &mut nodes,
                &mut clients[ingress],
                &selector.identity,
                grant_height
            )?,
            novovm_protocol::native_query::UcaOriginMaterialV1::Missing
        );
    }
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    let (mut nodes, mut clients) = reopen(&configs, &client_identity)?;
    assert_eq!(heads(&mut nodes, &mut clients, grant_height, 0)?, published);
    for grant in grant_views(&mut nodes, &mut clients, &selector, grant_height)? {
        assert_eq!(grant.issuer_key_ref, proof.intent.primary_key_ref);
        assert_eq!(grant.revision, 1);
        assert!(!grant.revoked);
        assert_eq!(grant.not_before_height, grant_height);
        assert_eq!(grant.expires_at_height, grant_height + 20);
    }
    if flow == FixtureFlow::Pressure {
        let load = approved_configs(runtime, &configs, &mut nodes, &mut clients, 8)?;
        drop(clients);
        for service in nodes {
            service.node.shutdown()?;
        }
        let (mut nodes, mut clients) = reopen(&load, &client_identity)?;
        pressure::run(runtime, &mut nodes, &mut clients)?;
        drop(clients);
        for service in nodes {
            service.node.shutdown()?;
        }
        return Ok(());
    }
    let mut number = None;
    if numbered {
        let version = if flow.uses_origin() { 8 } else { 7 };
        configs = approved_configs(runtime, &configs, &mut nodes, &mut clients, version)?;
        drop(clients);
        for service in nodes {
            service.node.shutdown()?;
        }
        (nodes, clients) = reopen(&configs, &client_identity)?;
        assert_eq!(heads(&mut nodes, &mut clients, grant_height, 0)?, published);
        number = Some(numbered::backfill(
            runtime,
            &key,
            birth_claim,
            &proof.intent,
            &selector,
            &mut nodes,
            &mut clients,
            ingress,
        )?);
    }
    #[cfg(feature = "iroh-transport")]
    if let (Some(numbered::Number::Origin(origin)), Some(lab)) =
        (number, std::env::var_os("NOVOVM_ASAS_V8_ISOLATED_LAB"))
    {
        asas_v8::exercise(asas_v8::Lab {
            directory: std::path::PathBuf::from(lab),
            runtime,
            key: &key,
            issuer: proof.intent.primary_key_ref,
            base: &selector,
            origin,
            config: &configs[0],
            verifier: &authority_verifier,
            nodes: &mut nodes,
            clients: &mut clients,
            ingress,
        })?;
        drop(clients);
        for service in nodes {
            service.node.shutdown()?;
        }
        return Ok(());
    }
    #[cfg(feature = "iroh-transport")]
    let grant_parent = nodes[0].node.controller.parent();
    let revoke_height = nodes[0].node.controller.context().height;
    let published = heads(&mut nodes, &mut clients, revoke_height - 1, 0)?;
    let replacement_intent = ApplicationGrantIntentV1 {
        expected_revision: 1,
        valid_from_height: revoke_height,
        action: ApplicationGrantActionV1::Authorize {
            not_before_height: revoke_height,
            expires_at_height: grant_height + 20,
        },
        ..application.intent.clone()
    };
    let signer = runtime.application_grant_signer_v1()?;
    let make_replacement = |device, revision| {
        signer.sign(
            replacement_intent
                .clone()
                .into_device_replacement(device, revision)?,
            &key.public_key,
            &key.expanded_secret_key,
        )
    };
    let mut successor = selector.clone();
    successor.device = [74; 32];
    let mut alternative = selector.clone();
    alternative.device = [75; 32];
    missing_grant(&mut nodes, &mut clients, &successor, &published[0])?;
    missing_grant(&mut nodes, &mut clients, &alternative, &published[0])?;
    let stale = make_replacement(successor.device, 1)?;
    send_application(&mut nodes, &mut clients[ingress], &stale)?;
    assert_eq!(
        application_command_status(&mut nodes, &mut clients[ingress], &stale)?,
        ApplicationCommandStatusV1::Rejected
    );
    assert_eq!(
        heads(&mut nodes, &mut clients, revoke_height - 1, 0)?,
        published
    );
    missing_grant(&mut nodes, &mut clients, &successor, &published[0])?;
    for grant in grant_views(&mut nodes, &mut clients, &selector, revoke_height - 1)? {
        assert_eq!(grant.revision, 1);
        assert!(!grant.revoked);
    }

    let replacement = make_replacement(successor.device, 0)?;
    let competing = make_replacement(alternative.device, 0)?;
    let solo = std::slice::from_mut(&mut nodes[ingress]);
    send_application(solo, &mut clients[ingress], &replacement)?;
    assert_eq!(
        application_command_status(solo, &mut clients[ingress], &replacement)?,
        ApplicationCommandStatusV1::Received
    );
    send_application(solo, &mut clients[ingress], &competing)?;
    assert_eq!(
        application_command_status(solo, &mut clients[ingress], &competing)?,
        ApplicationCommandStatusV1::Rejected
    );
    let revoked = heads(&mut nodes, &mut clients, revoke_height, 0)?;
    assert_ne!(revoked[0].state_root, published[0].state_root);
    #[cfg(feature = "iroh-transport")]
    {
        use crate::native_pipeline::proof::uca_authority::UcaAuthorityClaimV1;
        authority_proof::check_certified(
            &mut nodes,
            &mut clients[ingress],
            &authority_verifier,
            &configs[0],
            grant_parent,
            (
                UcaAuthorityClaimV1::DeviceGrant {
                    selector: successor.clone(),
                    revision: 1,
                },
                UcaAuthorityClaimV1::DeviceGrant {
                    selector: selector.clone(),
                    revision: 1,
                },
            ),
            &format!("replacement-{}", revoke_height),
        )?;
    }
    for grant in grant_views(&mut nodes, &mut clients, &selector, revoke_height)? {
        assert_eq!(grant.revision, 2);
        assert!(grant.revoked);
        assert_eq!(grant.state_root, revoked[0].state_root);
    }
    for grant in grant_views(&mut nodes, &mut clients, &successor, revoke_height)? {
        assert_eq!(grant.revision, 1);
        assert!(!grant.revoked);
        assert_eq!(grant.state_root, revoked[0].state_root);
    }
    if let Some(n) = number {
        n.check_all(&mut nodes, &mut clients, &selector.identity, &revoked[0])?;
        println!("UCA device replacement retained number {n} at height {revoke_height}");
    }
    missing_grant(&mut nodes, &mut clients, &alternative, &revoked[0])?;
    let replacement_status =
        application_command_status(&mut nodes, &mut clients[ingress], &replacement)?;
    let ApplicationCommandStatusV1::Finalized {
        ref receipt,
        height,
        block_hash,
        state_root,
    } = replacement_status
    else {
        anyhow::bail!("replacement did not finalize: {replacement_status:?}");
    };
    assert_eq!(
        (height, block_hash, state_root),
        (revoke_height, revoked[0].block_hash, revoked[0].state_root)
    );
    assert!(receipt.revoked);
    assert_eq!((receipt.previous_revision, receipt.revision), (1, 2));
    println!("UCA atomic device replacement on four stores: {replacement_status:?}; stale successor and competing replacement rejected");

    // The original authorization is still within its signed height window,
    // so rejection here depends on the published revision rather than expiry.
    let Answer::Status(before) = query(&mut nodes, &mut clients[ingress], Query::Status)? else {
        anyhow::bail!("native stale-authorization baseline unavailable");
    };
    assert!(before.current_height < application.intent.valid_until_height);
    send_application(&mut nodes, &mut clients[ingress], &application)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "stale native authorization was not rejected"
        );
        if let Answer::Status(status) = query(&mut nodes, &mut clients[ingress], Query::Status)? {
            assert_eq!(
                (status.height, status.state_root),
                (revoke_height, revoked[0].state_root)
            );
            if status.rejected_inputs > before.rejected_inputs {
                break;
            }
        }
    }
    assert_eq!(heads(&mut nodes, &mut clients, revoke_height, 0)?, revoked);
    #[cfg(feature = "iroh-transport")]
    if flow == FixtureFlow::FirstEnrollment {
        return first_enrollment::run(
            runtime,
            configs,
            nodes,
            clients,
            client_identity,
            &selector.identity,
            number.context("legacy number missing")?,
        );
    }
    let (request, expected, final_height, registration) =
        concurrent::run(runtime, &configs, &mut nodes, &mut clients, flow)?;
    #[cfg(feature = "iroh-transport")]
    if numbered {
        let parent = archived_parent(&mut nodes)?;
        let mut wrong = registration.clone();
        wrong.valid_until_height += 1;
        use crate::native_pipeline::proof::uca_authority::UcaAuthorityClaimV1::Registration;
        authority_proof::check_certified(
            &mut nodes,
            &mut clients[ingress],
            &authority_verifier,
            &configs[0],
            parent,
            (Registration(registration), Registration(wrong)),
            &format!("numbered-registration-{final_height}"),
        )?;
    }
    #[cfg(not(feature = "iroh-transport"))]
    let _ = registration;
    let before_reopen = heads(&mut nodes, &mut clients, final_height, 0)?;
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    let (mut nodes, mut clients) = reopen(&configs, &client_identity)?;
    assert_eq!(
        heads(&mut nodes, &mut clients, final_height, 0)?,
        before_reopen
    );
    if let Some(n) = number {
        n.check_all(
            &mut nodes,
            &mut clients,
            &selector.identity,
            &before_reopen[0],
        )?;
    }
    for client in &mut clients {
        assert_eq!(
            query(&mut nodes, client, request.clone())?,
            Answer::UcaRegistration(expected)
        );
        assert_eq!(
            application_command_status(&mut nodes, client, &replacement)?,
            replacement_status
        );
    }
    for grant in grant_views(&mut nodes, &mut clients, &successor, final_height)? {
        assert_eq!(grant.revision, 1);
        assert!(!grant.revoked);
        assert_eq!(grant.state_root, before_reopen[0].state_root);
    }
    for grant in grant_views(&mut nodes, &mut clients, &selector, final_height)? {
        assert_eq!(grant.revision, 2);
        assert!(grant.revoked);
        assert_eq!(grant.state_root, before_reopen[0].state_root);
    }
    if flow.uses_origin() {
        origin::claim_genesis(runtime, &mut nodes, &mut clients, genesis_owner)?;
    }
    #[cfg(feature = "iroh-transport")]
    if let Some(exchange) = std::env::var_os("NOVOVM_UCA_EXTERNAL_REGISTRATION_DIR") {
        external_registration::run(
            std::path::Path::new(&exchange),
            &mut nodes,
            &mut clients,
            &configs,
            ingress,
            client_identity.clone(),
        )?;
    }
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    println!("Existing-store V6 activation, atomic device replacement, cold reopen and stale grant rejection verified on four validators");
    Ok(())
}
