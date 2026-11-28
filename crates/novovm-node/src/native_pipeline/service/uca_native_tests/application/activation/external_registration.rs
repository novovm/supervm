//! A consumer signs an isolated four-validator registration using its own product key store.
use super::*;
use crate::native_pipeline::{
    proof::uca_authority::UcaAuthorityClaimV1,
    service::client::operator::receipt_proof::FinalityVerifier,
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

pub(super) fn run(
    exchange: &Path,
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    configs: &[ResidentConfig],
    ingress: usize,
    identity: novovm_network::product_overlay::TransportIdentity,
) -> Result<()> {
    ensure!(
        exchange.is_absolute(),
        "absolute consumer exchange directory required"
    );
    // A fresh directory prevents a stale signature or receipt from a previous run.
    std::fs::create_dir(exchange)?;
    let context = nodes[ingress].node.controller.context();
    let parent = nodes[ingress].node.controller.parent();
    let domain = MessageDomain {
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        protocol: context.protocol_commitment,
        validators: nodes[ingress].node.validators.clone(),
    };
    let until = context
        .height
        .checked_add(8)
        .context("registration window")?;
    let invitation = serde_json::json!({
        "chain_id": domain.chain_id,
        "genesis": rpc::hex(&domain.genesis),
        "protocol": rpc::hex(&domain.protocol),
        "parent": parent,
        "validator_set_hash": rpc::hex(&domain.validators.hash()),
        "valid_from_height": context.height,
        "valid_until_height": until
    });
    File::create_new(exchange.join("domain.json"))?.write_all(&serde_json::to_vec(&invitation)?)?;
    let verifier = FinalityVerifier::new(&domain, identity);
    let request = exchange.join("registration.nuir");
    let deadline = Instant::now() + Duration::from_secs(900);
    let file = loop {
        match File::open(&request) {
            Ok(file) => break file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ensure!(
                    Instant::now() < deadline,
                    "external client signing deadline"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error.into()),
        }
    };
    let mut raw = Vec::new();
    file.take(8193).read_to_end(&mut raw)?;
    ensure!(raw.len() <= 8192, "external registration size");
    let signed = SignedUcaRegistrationV1::decode(&raw)?;
    let intent = signed.intent;
    ensure!(
        intent.chain_id == domain.chain_id
            && intent.genesis == domain.genesis
            && intent.valid_from_height == context.height
            && intent.valid_until_height == until,
        "external registration differs from the isolated signing invitation"
    );
    let hash: [u8; 32] = Sha256::digest(&raw).into();
    let selector = Query::UcaRegistration { request_hash: hash };
    let started = Instant::now();
    let prepared = clients[ingress].prepare_uca_registration(raw)?;
    let solo = std::slice::from_mut(&mut nodes[ingress]);
    send_input(solo, &mut clients[ingress], &prepared)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "signed registration admission deadline"
        );
        match query(solo, &mut clients[ingress], selector.clone())? {
            Answer::UcaRegistration(RegistrationStatusV1::NotRecent) => continue,
            Answer::UcaRegistration(
                RegistrationStatusV1::Received | RegistrationStatusV1::Verified,
            ) => break,
            other => anyhow::bail!("external registration admission: {other:?}"),
        }
    }
    let admitted_ms = started.elapsed().as_millis();
    let published = heads(nodes, clients, context.height, 0)?;
    let status = query(nodes, &mut clients[ingress], selector)?;
    ensure!(
        status
            == Answer::UcaRegistration(RegistrationStatusV1::Finalized {
                height: context.height,
                block_hash: published[0].block_hash
            }),
        "external UCA request did not reach finality: {status:?}"
    );
    ensure!(
        published.windows(2).all(|pair| pair[0] == pair[1]),
        "isolated validators disagree on the registration"
    );
    let receipt = serde_json::json!({
        "request_sha256": rpc::hex(&hash), "height": context.height,
        "block_hash": rpc::hex(&published[0].block_hash), "state_root": rpc::hex(&published[0].state_root),
        "observed_admission_ms": admitted_ms, "observed_finality_ms": started.elapsed().as_millis()
    });
    File::create_new(exchange.join("published.json"))?.write_all(&serde_json::to_vec(&receipt)?)?;
    let mut other = intent.clone();
    other.valid_until_height += 1;
    authority_proof::check_certified(
        nodes,
        &mut clients[ingress],
        &verifier,
        &configs[0],
        parent,
        (
            UcaAuthorityClaimV1::Registration(intent),
            UcaAuthorityClaimV1::Registration(other),
        ),
        "consumer-registration",
    )?;
    println!("Verified external signed registration {receipt}");
    Ok(())
}
