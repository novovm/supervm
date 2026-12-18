//! Detached, pinned four-seat NUAP archive verification. No signer or RPC.
use super::*;
use crate::native_pipeline::consensus::{
    crypto::AoemConsensusCrypto, statement::finalized_header, ArchiveRead,
};
use novovm_protocol::uca_application::{
    ApplicationGrantActionV1, ApplicationGrantReceiptV1, SignedApplicationGrantV1,
};
use sha2::{Digest, Sha256};
use std::path::Path;
mod predicates;

pub fn verify_pinned(
    config_path: &Path,
    config_pin: [u8; 32],
    copy: &Path,
    library_pin: [u8; 32],
    ceiling: ParentPoint,
    height: u64,
    request_pin: [u8; 32],
) -> Result<serde_json::Value> {
    let mut config = ResidentConfig::read_config_with_pin(config_path, Some(config_pin))?;
    config.validate_manifest()?;
    ensure!(
        config.genesis.protocol_commitment == config::identity_only_protocol()
            && config.genesis.allocations.is_empty()
            && config.business_activation.is_none(),
        "not identity-only"
    );
    ensure!(
        height > 0 && height <= ceiling.height,
        "invalid target height"
    );
    let original = config.database.canonicalize()?;
    let detached = copy.canonicalize()?;
    ensure!(
        detached.is_dir() && !detached.starts_with(&original) && !original.starts_with(&detached),
        "requires a detached cold copy"
    );
    config.database = detached;
    config.normalize_native_paths();
    ensure!(
        Sha256::digest(std::fs::read(&config.library)?)[..] == library_pin,
        "runtime pin mismatch"
    );
    let runtime = novovm_exec::AoemExecFacade::open(
        &config.library,
        novovm_exec::AoemExecOpenOptions::default(),
    )?;
    let meta = config.genesis.validated_allocations()?.0;
    let set = Arc::new(
        (*meta)
            .clone()
            .with_verifier(Arc::new(AoemConsensusCrypto::new(&runtime)?)),
    );
    let initial = config
        .uca_initialization
        .as_ref()
        .context("missing identity")?
        .verify(&config.genesis, &runtime)?
        .into_state();
    let template = native_business_template(&config, initial.root())?;
    let (mut context, mut parent) =
        native_genesis_anchor(&template, config.genesis.validator_epoch, &set);
    let pipeline = CandidatePipeline::start_with_initial_state(
        pipeline_config(&config),
        OpenMode::Existing,
        initial,
    )?;
    let checked = (|| -> Result<serde_json::Value> {
        let mut found = None;
        let mut ordered = Vec::new();
        let mut differential = None;
        for h in 1..=ceiling.height {
            let mut read = ArchiveRead::new(h, ceiling, context, set.clone())?;
            let deadline = Instant::now() + Duration::from_secs(45);
            let block = loop {
                ensure!(Instant::now() < deadline, "archive read deadline");
                if let Some(b) = read.poll(&pipeline)? {
                    break b.context("missing archive block")?;
                }
                std::thread::yield_now();
            };
            let (header, _) = finalized_header::verify_with_decision(
                &finalized_header::encode(&block)?,
                &set,
                context,
                &parent,
            )?;
            ensure!(
                header.point() == block.point() && block.parent() == parent,
                "wrong ancestry"
            );
            header.check_recovered_candidate(block.stored())?;
            let rows = block.stored().raw_transactions();
            let receipts = block.stored().receipt_bytes();
            ensure!(rows.len() == receipts.len(), "receipt count mismatch");
            if h == height && std::env::var_os("NOVOVM_ABCD_GRANT_V7").is_some() {
                differential = Some(predicates::compare(
                    &runtime,
                    &pipeline,
                    &config.genesis,
                    &header,
                    rows,
                    receipts,
                )?);
            }
            if h >= height {
                ordered.push(serde_json::json!({
                    "height": h,
                    "requests": rows.iter().map(|raw| format!("{:x}", Sha256::digest(raw))).collect::<Vec<_>>()
                }));
            }
            for (i, raw) in rows.iter().enumerate() {
                if Sha256::digest(raw)[..] != request_pin {
                    continue;
                }
                ensure!(h == height && found.is_none(), "duplicate or wrong height");
                let signed = SignedApplicationGrantV1::decode(raw)?;
                runtime
                    .application_grant_verifier_v1()?
                    .verify(signed.clone())?;
                let intent = signed.intent;
                let receipt = ApplicationGrantReceiptV1::decode(&receipts[i])?;
                let ApplicationGrantActionV1::Authorize {
                    not_before_height,
                    expires_at_height,
                } = intent.action
                else {
                    anyhow::bail!("expected authorization")
                };
                ensure!(
                    intent.selector.chain_id == context.chain_id
                        && intent.selector.genesis == context.genesis_config_commitment
                        && (intent.valid_from_height..intent.valid_until_height).contains(&h)
                        && receipt.command_id == intent.command_id()?
                        && receipt.grant_id == intent.selector.grant_id()?
                        && receipt.issuer_key_ref == intent.issuer_key_ref
                        && receipt.previous_revision == intent.expected_revision
                        && receipt.previous_revision.checked_add(1) == Some(receipt.revision)
                        && !receipt.revoked
                        && receipt.not_before_height == not_before_height
                        && receipt.expires_at_height == expires_at_height,
                    "authorization receipt mismatch"
                );
                found = Some(serde_json::json!({
                    "kind":"certified_nuap_archive",
                    "chain_id":context.chain_id,
                    "genesis":context.genesis_config_commitment,
                    "protocol":context.protocol_commitment,
                    "height":h, "index":i, "request_sha256":request_pin,
                    "command_id":receipt.command_id, "receipt":receipt,
                    "point":header.point(),
                    "round":block.certificate().verify(&set)?.round()
                }));
            }
            parent = header.point();
            context.height = h.checked_add(1).context("height overflow")?;
            context.parent_block_hash = parent.block_hash;
            context.parent_decision_hash = parent.decision_hash;
        }
        ensure!(parent == ceiling, "wrong head");
        let mut report = found.context("no matching signed request")?;
        if let Some(result) = differential {
            report["grant_predicates_v7"] = result;
        }
        report["certified_order"] = serde_json::Value::Array(ordered);
        Ok(report)
    })();
    let drained = pipeline.shutdown();
    checked.and_then(|value| drained.map(|()| value))
}
