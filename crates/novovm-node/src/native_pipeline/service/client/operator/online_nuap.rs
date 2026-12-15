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
        parent,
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
        !requests.is_empty() && requests.len() <= budget.transactions,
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
    let mut signed = Vec::new();
    let mut hashes = Vec::new();
    let mut remaining = budget.body_bytes;
    for file in requests {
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
    let mut client = config.connect(identity, domain)?;
    let deadline = started + Duration::from_millis(config.timeout_ms);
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
    let mut receipts = Vec::new();
    for command in &signed {
        let command_id = command.intent.command_id()?;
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
    let plan =
        ApplicationGrantBodyV1::prepare(signed, &facts, &genesis.policy, budget)?.bind(context)?;
    header.bind_execution_plan(plan.plan())?;
    ensure!(
        ordered_receipt_commitment(context.receipt_codec, &receipts)
            == point.receipt_batch_commitment,
        "receipt commitment mismatch"
    );
    ensure!(Instant::now() < deadline, "verification deadline");
    Ok(
        json!({"kind":"certified_online_nuap_block","independently_verified_finality":true,
        "chain_id":genesis.chain_id,"height":height,"point":point,"requests":hashes,
        "verify_process_us":started.elapsed().as_micros()}),
    )
}
