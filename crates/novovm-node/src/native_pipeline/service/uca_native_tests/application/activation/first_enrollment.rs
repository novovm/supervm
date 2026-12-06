use super::*;
use crate::native_pipeline::{
    business::uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION,
    consensus::statement::ParentPoint, service::network::InstalledUcaAuthority,
};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::pq_signature::{MldsaKeyPair, MldsaRuntime};
use novovm_network::product_overlay::TransportIdentity;
use novovm_protocol::{
    uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_number::UcaOriginV1,
};
use std::fs;

pub(super) fn run(
    owner: &AoemExecFacade,
    configs: Vec<ResidentConfig>,
    mut nodes: Vec<rpc::RpcLifecycle>,
    mut clients: Vec<client::NativeApplicationClient>,
    client_identity: TransportIdentity,
    prior_identity: &UcaIdentityIdV1,
    prior_number: numbered::Number,
) -> Result<()> {
    let v9 = approved_configs(owner, &configs, &mut nodes, &mut clients, 9)?;
    shutdown(nodes)?;
    (nodes, clients) = reopen(&v9, &client_identity)?;
    let crypto = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let old = crypto.generate_keypair()?;
    let legacy = intent(nodes[0].node.controller.context(), &old)?;
    let legacy_wire = owner
        .sign_uca_registration_v1(
            legacy.clone(),
            &old.public_key,
            &old.expanded_secret_key,
            legacy.chain_id,
            legacy.genesis,
            legacy.valid_from_height,
        )?
        .encode()?;
    submit(&mut nodes, &mut clients[0], &legacy_wire)?;
    let legacy_status = client::uca_registration_status_query(&legacy_wire)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "V9 enrollment candidate did not complete"
        );
        match query(&mut nodes, &mut clients[0], legacy_status.clone())? {
            Answer::UcaRegistration(RegistrationStatusV1::Finalized { .. }) => break,
            Answer::UcaRegistration(
                RegistrationStatusV1::NotRecent
                | RegistrationStatusV1::Received
                | RegistrationStatusV1::Verified,
            ) => (),
            other => anyhow::bail!(
                "V9 registration failed before first enrollment activation: {other:?}"
            ),
        }
    }
    heads(&mut nodes, &mut clients, legacy.valid_from_height, 0)?;
    let v11 = approved_configs(
        owner,
        &v9,
        &mut nodes,
        &mut clients,
        FIRST_ENROLLMENT_SEMANTIC_VERSION,
    )?;
    shutdown(nodes)?;
    (nodes, clients) = reopen(&v11, &client_identity)?;
    let parent = nodes[0].node.controller.parent();
    let root = crypto.generate_keypair()?;
    let device = crypto.generate_keypair()?;
    let registration = intent(nodes[0].node.controller.context(), &root)?;
    let scope = ApplicationGrantSelectorV1::novonet_self_device(
        registration.chain_id,
        registration.genesis,
        registration.identity.clone(),
        &device.public_key,
    );
    let intent = UcaFirstEnrollmentIntentV1 {
        registration,
        device_scope: scope.clone(),
        expires_at_height: 0,
    };
    let message = intent.signing_bytes()?;
    let signed = SignedUcaFirstEnrollmentV1 {
        root_signature: sign(&crypto, &root, &message, FIRST_ENROLLMENT_ROOT_CONTEXT)?,
        device_signature: sign(&crypto, &device, &message, FIRST_ENROLLMENT_DEVICE_CONTEXT)?,
        root_public_key: root.public_key,
        device_public_key: device.public_key,
        intent,
    };
    let raw = signed.encode()?;
    let mut rejected = signed.clone();
    rejected.device_signature[0] ^= 1;
    let rejected = rejected.encode()?;
    submit(&mut nodes, &mut clients[0], &rejected)?;
    let rejection = client::uca_registration_status_query(&rejected)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "invalid enrollment rejection deadline"
        );
        if query(&mut nodes, &mut clients[0], rejection.clone())?
            == Answer::UcaRegistration(RegistrationStatusV1::RetryVerification)
        {
            break;
        }
    }
    assert_eq!(nodes[0].node.controller.parent(), parent);
    submit(&mut nodes, &mut clients[0], &raw)?;
    submit(&mut nodes, &mut clients[1], &raw)?;
    let height = parent.height + 1;
    let finalized = heads(&mut nodes, &mut clients, height, 0)?;
    let origin = UcaOriginV1 { height, index: 0 };
    origin::check_all(
        &mut nodes,
        &mut clients,
        &scope.identity,
        origin,
        &finalized[0],
    )?;
    prior_number.check_all(&mut nodes, &mut clients, prior_identity, &finalized[0])?;
    let claim = client::uca_registration_status_query(&raw)?;
    let final_status = Answer::UcaRegistration(RegistrationStatusV1::Finalized {
        height,
        block_hash: finalized[0].block_hash,
    });
    assert_eq!(
        query(&mut nodes, &mut clients[0], claim.clone())?,
        final_status
    );
    let state = authority_proof::read_certified_state(
        &mut nodes,
        finalized[0].state_root,
        Instant::now() + TIMEOUT,
    )?;
    let header = header_at(&mut nodes, &mut clients[0], height)?;
    verify_offline(
        &v11[0],
        nodes[0].node.validators.hash(),
        parent,
        origin,
        &header,
        &state,
        &raw,
    )?;

    shutdown(nodes)?;
    (nodes, clients) = reopen(&v11, &client_identity)?;
    assert_eq!(heads(&mut nodes, &mut clients, height, 0)?, finalized);
    submit(&mut nodes, &mut clients[1], &raw)?;
    assert_eq!(query(&mut nodes, &mut clients[1], claim)?, final_status);
    assert_eq!(nodes[1].node.controller.parent().height, height);
    origin::check_all(
        &mut nodes,
        &mut clients,
        &scope.identity,
        origin,
        &finalized[0],
    )?;
    prior_number.check_all(&mut nodes, &mut clients, prior_identity, &finalized[0])?;
    println!("V11 finalized exactly once, recovery preserved the original number and prior UCA, origin {origin}");
    shutdown(nodes)
}

fn intent(
    context: crate::native_pipeline::consensus::wire::Context,
    key: &MldsaKeyPair,
) -> Result<UcaRegistrationIntentV1> {
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key);
    let reference_hex = rpc::hex(&reference);
    let name = format!("uca:{}", reference_hex.trim_start_matches("0x"));
    Ok(UcaRegistrationIntentV1 {
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        identity: UcaIdentityIdV1::new(&name).map_err(anyhow::Error::msg)?,
        primary_key_ref: reference.as_slice().try_into()?,
        valid_from_height: context.height,
        valid_until_height: context.height + 20,
    })
}

fn sign(
    crypto: &MldsaRuntime,
    key: &MldsaKeyPair,
    message: &[u8],
    context: &[u8],
) -> Result<Vec<u8>> {
    Ok(crypto.sign(&key.public_key, &key.expanded_secret_key, message, context)?)
}

fn submit(
    nodes: &mut [rpc::RpcLifecycle],
    peer: &mut client::NativeApplicationClient,
    raw: &[u8],
) -> Result<()> {
    let input = peer.prepare_uca_registration(raw.to_vec())?;
    send_input(nodes, peer, &input)
}

fn shutdown(nodes: Vec<rpc::RpcLifecycle>) -> Result<()> {
    for node in nodes {
        node.node.shutdown()?;
    }
    Ok(())
}

fn verify_offline(
    config: &ResidentConfig,
    validator_set_hash: [u8; 32],
    parent: ParentPoint,
    origin: UcaOriginV1,
    header: &[u8],
    state: &authority_proof::StateNodes,
    raw: &[u8],
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let library = config.library.canonicalize()?;
    let genesis = &config.genesis;
    let pin = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    let path = dir.path().join("profile.json");
    let profile = serde_json::to_vec(&serde_json::json!({
        "chain_id": genesis.chain_id, "genesis": genesis.genesis_config_commitment, "protocol": genesis.protocol_commitment,
        "library": library, "library_sha256": pin(&fs::read(&library)?), "nameserver": "127.0.0.1", "relays": [],
        "seeds": genesis.validators.iter().take(2).enumerate().map(|(i, v)| serde_json::json!({"locator":format!("fixture-{i}.locator"),"transport_key":v.transport_public_key})).collect::<Vec<_>>(),
        "lookup_transport_keys": [&genesis.validators[0].transport_public_key],
        "verification": {"validator_epoch": genesis.validator_epoch, "validator_set_hash": validator_set_hash, "validators": genesis.validators, "trusted_parent": parent}
    }))?;
    fs::write(&path, &profile)?;
    let producer = dir.path().join("producer");
    let cache = producer
        .join("NOVOVM/native-discovery")
        .join(format!(
            "{}-{}-{}",
            genesis.chain_id,
            rpc::hex(&genesis.genesis_config_commitment),
            rpc::hex(&genesis.protocol_commitment)
        ))
        .join(format!(
            "headers-{}-{}",
            parent.height,
            pin(&serde_json::to_vec(&parent)?)
        ));
    let nodes = cache.join("state-nodes");
    fs::create_dir_all(&nodes)?;
    fs::write(cache.join(format!("{:020}.proof", origin.height)), header)?;
    for (hash, bytes) in &state.0 {
        fs::write(nodes.join(format!("{}.node", rpc::hex(hash))), bytes)?;
    }
    let producer = InstalledUcaAuthority::open_with_state_dir(&path, &pin(&profile), &producer)?;
    assert_eq!(producer.first_enrollment_origin(raw)?, Some(origin));
    let proof = producer.prove_first_enrollment(raw, origin)?;
    let verifier = InstalledUcaAuthority::open_with_state_dir(
        &path,
        &pin(&profile),
        &dir.path().join("cold-reader"),
    )?;
    let checked = verifier.verify_first_enrollment(raw, &proof)?;
    assert_eq!(checked.origin, origin);
    assert_eq!(checked.number, origin.to_string());
    assert_eq!(
        checked.request_hash.as_slice(),
        Sha256::digest(raw).as_slice()
    );
    let mut corrupted = proof.clone();
    *corrupted.last_mut().context("empty proof")? ^= 1;
    assert!(verifier.verify_first_enrollment(raw, &corrupted).is_err());
    let mut corrupted = proof;
    corrupted[23] ^= 1;
    assert!(verifier.verify_first_enrollment(raw, &corrupted).is_err());
    println!("Independent verifier checked finality, permanent UCA and first device scope at one certified root");
    Ok(())
}
