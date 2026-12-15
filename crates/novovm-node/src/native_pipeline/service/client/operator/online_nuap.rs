//! Online QC verification for a known ordered qualification block, without a store.
use super::*;
use crate::native_pipeline::{
    business::uca_application::ApplicationGrantBodyV1,
    consensus::statement::ParentPoint,
    execution::plan::ordered_receipt_commitment,
    service::{config::GenesisConfig, native_asset_plan_budget},
};
use native_query::ApplicationCommandStatusV1;
use novovm_protocol::uca_application::SignedApplicationGrantV1;
use receipt_proof::{Download, FinalityVerifier};
use sha2::{Digest, Sha256};

/// Caller pins this entire file out of band. Parent is a previously verified
/// point, never the untrusted result of the node being queried.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    client: ClientConfig,
    genesis: GenesisConfig,
    initialization: crate::native_pipeline::service::config::uca_genesis::UcaInitializationConfigV2,
    parent: ParentPoint,
}

/// A complete block is required: an isolated receipt cannot reconstruct the
/// candidate ID or ordered receipt commitment. No submission or signer RPC.
pub fn verify(path: &Path, sha256: &str, requests: &[PathBuf]) -> Result<Value> {
    run(path, sha256, requests, false)
}

/// Verify a contiguous sequence of fresh authorizations in committed order.
/// One independently authenticated header per block. Reconstruct every receipt
/// from its signed input and reject any disagreement with the certified root.
pub fn series(path: &Path, sha256: &str, requests: &[PathBuf]) -> Result<Value> {
    run(path, sha256, requests, true)
}

fn run(path: &Path, sha256: &str, requests: &[PathBuf], series: bool) -> Result<Value> {
    let started = Instant::now();
    let path = path.canonicalize()?;
    let bytes = read_bounded(&path, MAX_CLIENT_CONFIG_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == sha256,
        "trust pin mismatch"
    );
    let Trust {
        client: config,
        genesis,
        initialization,
        mut parent,
    } = serde_json::from_slice(&bytes)?;

    receipt_proof::validate_parent(&parent)?;
    ensure!(
        genesis.identity_only()
            && config.chain_id == genesis.chain_id
            && config.genesis == genesis.genesis_config_commitment
            && config.protocol == genesis.protocol_commitment
            && config.validator_epoch == genesis.validator_epoch
            && serde_json::to_vec(&config.validators)? == serde_json::to_vec(&genesis.validators)?,
        "qualification domain mismatch"
    );
    let budget = native_asset_plan_budget();
    ensure!(
        !requests.is_empty() && (series || requests.len() <= budget.transactions),
        "invalid NUAP count"
    );
    let base = path.parent().context("trust directory")?;
    let (identity, domain) = config.identity(base)?;
    let verifier = FinalityVerifier::new(&domain, identity.clone());
    let runtime = novovm_exec::AoemExecFacade::open(
        &base.join(&config.library),
        novovm_exec::AoemExecOpenOptions::default(),
    )?;
    let initial = initialization.verify(&genesis, &runtime)?.into_state();
    if parent.height == 0 {
        ensure!(
            parent == crate::native_pipeline::service::native_genesis_parent(initial.root()),
            "wrong approved H0 parent"
        );
    }
    let mut client = config.connect(identity, domain)?;
    let mut rest = requests;
    let mut blocks = 0usize;
    let mut query_us = 0u128;
    loop {
        let begin = Instant::now();
        let deadline = if series { Instant::now() } else { started }
            + Duration::from_millis(config.timeout_ms);
        let height = parent.height.checked_add(1).context("height overflow")?;
        let mut download = Download::header(height);
        let header = loop {
            ensure!(Instant::now() < deadline, "header verification deadline");
            let answer = authority::query_reply(&mut client, download.selector()?, deadline)?;
            if let Some(bytes) = download.accept(answer)? {
                break verifier.verify_header(&bytes, &parent)?;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let context = *header.execution_context();
        let point = header.point();
        query_us += begin.elapsed().as_micros();
        let count = usize::try_from(header.transaction_count())?;
        ensure!(
            count > 0
                && count <= budget.transactions
                && count <= rest.len()
                && (series || count == rest.len()),
            "unexpected certified count"
        );
        let (block, tail) = rest.split_at(count);
        let mut signed = Vec::new();
        let mut hashes = Vec::new();
        let mut remaining = budget.body_bytes;
        for file in block {
            let raw = read_bounded(file, remaining.min(budget.transaction_bytes))?;
            remaining -= raw.len();
            let command = SignedApplicationGrantV1::decode(&raw)?;
            ensure!(command.encode()? == raw, "noncanonical input");
            signed.push(command);
            hashes.push(format!("{:x}", Sha256::digest(raw)));
        }
        let facts = runtime
            .application_grant_verifier_v1()?
            .verify_batch(signed.clone())?
            .into_iter()
            .map(|checked| checked?.into_signature_fact())
            .collect::<Result<Vec<_>>>()?;
        let mut receipts = Vec::new();
        for command in &signed {
            let command_id = command.intent.command_id()?;
            if series {
                use novovm_protocol::uca_application::{
                    ApplicationGrantActionV1, ApplicationGrantReceiptV1,
                };
                let intent = &command.intent;
                ensure!(
                    intent.expected_revision == 0
                        && (intent.valid_from_height..intent.valid_until_height).contains(&height),
                    "expected fresh in-range grant"
                );
                let ApplicationGrantActionV1::Authorize {
                    not_before_height,
                    expires_at_height,
                } = intent.action
                else {
                    anyhow::bail!("expected authorization")
                };
                receipts.push(
                    ApplicationGrantReceiptV1 {
                        command_id,
                        grant_id: intent.selector.grant_id()?,
                        issuer_key_ref: intent.issuer_key_ref,
                        previous_revision: 0,
                        revision: 1,
                        revoked: false,
                        not_before_height,
                        expires_at_height,
                    }
                    .encode()?,
                );
                continue;
            }
            let answer = authority::query_reply(
                &mut client,
                Query::UcaApplicationCommand { command_id },
                deadline,
            )?;
            let Answer::UcaApplicationCommand(ApplicationCommandStatusV1::Finalized {
                receipt,
                height: h,
                block_hash,
                state_root,
            }) = answer
            else {
                anyhow::bail!("NUAP status unavailable or not finalized")
            };
            ensure!(
                h == height
                    && block_hash == point.block_hash
                    && state_root == point.state_root
                    && receipt.command_id == command_id
                    && receipt.grant_id == command.intent.selector.grant_id()?
                    && receipt.issuer_key_ref == command.intent.issuer_key_ref
                    && receipt.previous_revision == command.intent.expected_revision
                    && receipt.previous_revision.checked_add(1) == Some(receipt.revision),
                "different NUAP result"
            );
            receipts.push(receipt.encode()?);
        }
        let plan = ApplicationGrantBodyV1::prepare(signed, &facts, &genesis.policy, budget)?
            .bind(context)?;
        header.bind_execution_plan(plan.plan())?;
        ensure!(
            ordered_receipt_commitment(context.receipt_codec, &receipts)
                == point.receipt_batch_commitment,
            "receipt commitment mismatch"
        );
        ensure!(Instant::now() < deadline, "verification deadline");
        blocks += 1;
        if series {
            parent = point;
            rest = tail;
            if !rest.is_empty() {
                continue;
            }
            return Ok(
                json!({"kind":"certified_online_nuap_series","independently_verified_finality":true,"chain_id":genesis.chain_id,"point":parent,"blocks":blocks,"rows":requests.len(),"header_query_and_qc_us":query_us,"verify_process_us":started.elapsed().as_micros()}),
            );
        }
        return Ok(
            json!({"kind":"certified_online_nuap_block","independently_verified_finality":true,
        "chain_id":genesis.chain_id,"height":height,"point":point,"requests":hashes,
        "verify_process_us":started.elapsed().as_micros()}),
        );
    }
}

/// One bounded input batch, no automatic retry after transport admission.
pub fn submit(path: &Path, pin: &str, requests: &[PathBuf]) -> Result<Value> {
    let bytes = read_bounded(path, MAX_CLIENT_CONFIG_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == pin,
        "submission pin"
    );
    let config: ClientConfig = serde_json::from_slice(&bytes)?;
    ensure!(
        config.protocol == crate::native_pipeline::service::config::identity_only_protocol()
            && (7_000_000_000..8_000_000_000).contains(&config.chain_id),
        "qualification only"
    );
    let (id, domain) = config.identity(path.parent().context("config directory")?)?;
    let mut client = config.connect(id, domain)?;
    let budget = native_asset_plan_budget();
    let mut pending = std::collections::HashSet::new();
    let mut batches = requests.chunks(budget.transactions);
    let mut next = None;
    let mut done = false;
    let start = Instant::now();
    let deadline = start + Duration::from_millis(config.timeout_ms);
    ensure!(!requests.is_empty(), "empty submission");
    loop {
        let now = Instant::now();
        ensure!(now < deadline, "delivery deadline, outcome unknown");
        // NativeEndpoint accepts at most 64 datagrams per poll, independently
        // of batch length. The existing link owns in-flight backpressure.
        let poll = client.poll(wall_ms()?, now, requests.len().min(64))?;
        for d in poll.completed {
            ensure!(
                pending.remove(&d.body.id()) && d.state == ObjectSendState::Delivered,
                "incomplete delivery"
            );
        }
        if next.is_none() && !done {
            if let Some(batch) = batches.next() {
                let mut remaining = budget.body_bytes;
                let mut raw = Vec::new();
                for f in batch {
                    let bytes = read_bounded(f, remaining.min(budget.transaction_bytes))?;
                    remaining -= bytes.len();
                    raw.push(bytes);
                }
                next = Some(client.prepare_application_grants(raw)?);
            } else {
                done = true;
            }
        }
        if let Some(input) = &next {
            if client.try_send(input, Instant::now())? {
                ensure!(pending.insert(input.id()), "duplicate input");
                next = None;
                continue;
            }
        }
        if done && pending.is_empty() {
            break;
        }
        std::thread::yield_now();
    }
    Ok(
        json!({"kind":"transport_delivery_only","rows":requests.len(),"delivery_us":start.elapsed().as_micros()}),
    )
}
