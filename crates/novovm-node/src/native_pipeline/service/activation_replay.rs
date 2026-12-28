//! Offline replay of the first block at a certified activation boundary.
use super::*;
#[cfg(feature = "iroh-transport")]
use crate::native_pipeline::business::nov_privacy::note_state::is_payment_profile;
use crate::native_pipeline::consensus::{
    statement::finalized_header,
    transport::{self, Message},
    ArchiveRead,
};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

const WAIT: Duration = Duration::from_secs(120);

pub fn run(
    configuration: &Path,
    database_copy: &Path,
    validator_id: &str,
    header_path: &Path,
    body_path: &Path,
    single_original_row: bool,
) -> Result<serde_json::Value> {
    let validator_id = config::decode_hex(validator_id)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected a 32-byte validator ID"))?;
    let mut config = ResidentConfig::read_config(configuration)?;
    ensure!(
        config.profile == config::ORIGINAL_PROFILE,
        "original node configuration required"
    );
    ensure!(
        (1..=256).contains(&config.workers) && (1..=1024).contains(&config.batch_size),
        "resident worker/batch limits out of range"
    );
    let original = config
        .database
        .canonicalize()
        .context("resolve original database path")?;
    let detached = database_copy
        .canonicalize()
        .context("resolve detached database path")?;
    ensure!(
        detached.is_dir() && !detached.starts_with(&original) && !original.starts_with(&detached),
        "provide an existing, physically detached database copy"
    );
    config.database = config::native_path(&detached);
    let initialization = config
        .uca_initialization
        .as_ref()
        .context("original UCA initialization required")?;
    let activation = config
        .business_activation
        .as_ref()
        .context("activation certificate required")?
        .activation;
    let codec = native_decode_limits(config.batch_size, true);
    let header_bytes = read_input(header_path, finalized_header::MAX_BYTES)?;
    let runtime = novovm_exec::AoemExecFacade::open(
        &config.library,
        novovm_exec::AoemExecOpenOptions::default(),
    )?;
    let meta = config.genesis.validated_allocations()?.0;
    let validators = Arc::new(
        (*meta)
            .clone()
            .with_verifier(Arc::new(AoemConsensusCrypto::new(&runtime)?)),
    );
    let local_member = validators
        .member(&validator_id)
        .context("original validator ID required")?;
    let initial = initialization
        .verify(&config.genesis, &runtime)?
        .into_state();
    let template = native_business_template(&config, initial.root())?;
    let schedule = native_business_schedule(&config, StartMode::Existing, &template, &validators)?
        .context("missing activation schedule")?;
    let mut pipeline = CandidatePipeline::start_with_initial_state(
        pipeline_config(&config),
        OpenMode::Existing,
        initial,
    )?;
    pipeline.business_schedule = Some(schedule.clone());
    pipeline.origin_trust = registration_origin_trust(&config, &template, &validators);
    let replay = (|| {
        let mut progress = open_native_progress(
            &config,
            &pipeline,
            &template,
            validators.clone(),
            PublicOnlyValidator(local_member.public_key().to_vec()),
        )?;
        let parent = progress
            .head()
            .context("detached database has no published parent")?;
        let position = progress.context();
        ensure!(
            position == activation.context
                && parent.state_root == activation.parent_state_root
                && parent.receipt_batch_commitment == activation.parent_receipt_root
                && parent.state_version == activation.parent_state_version,
            "detached copy is not at the approved activation boundary"
        );
        let (header, decision) =
            finalized_header::verify_with_decision(&header_bytes, &validators, position, &parent)?;
        let point = header.point();
        let context = *header.execution_context();
        ensure!(
            schedule.matches(&context, position, parent),
            "certified block does not select the approved rules"
        );
        let body = if single_original_row {
            ensure!(
                header.transaction_count() == 1
                    && parent.state_version.checked_add(1) == Some(point.state_version),
                "certified block requires more than one original row"
            );
            // Only the verified header and activation may select the payment row budget.
            let limit = codec.transaction_bytes;
            #[cfg(feature = "iroh-transport")]
            let limit = if is_payment_profile(&context) {
                finalized_header::private_payment_body_limits().transaction_bytes
            } else {
                limit
            };
            Message::Body {
                context,
                raw_transactions: vec![read_input(body_path, limit)?],
            }
        } else {
            transport::decode(&read_input(body_path, codec.message_bytes)?, codec)?
        };
        let body_id = transport::candidate_body_id(&body, codec)?;
        let source = decision.proposal().proposer_id;
        let round = decision.proposal().round;
        let signed_weight = decision.signed_weight();
        let deadline = Instant::now() + WAIT;
        while progress.is_recovering() {
            progress.poll_recovery(&pipeline, &config.genesis.policy, codec)?;
            progress.finish_recovery_if_ready()?;
            if progress.is_recovering() {
                wait(deadline, "parent journal recovery")?;
            }
        }
        progress.admit_archived_decision(decision, body_id)?;
        let mut bodies = CandidateBodies::new(
            &pipeline,
            template,
            config.genesis.policy.clone(),
            codec,
            BodyLimits {
                bodies: 1,
                bytes: native_body_retention_limit(codec),
                inflight: 1,
            },
        )?;
        ensure!(
            progress.retains_body(body_id) || bodies.offer(&Arc::new(body), false, &progress)?,
            "archived block did not fit the execution budget"
        );
        let deadline = Instant::now() + WAIT;
        while progress
            .missing_bodies()
            .any(|(_, wanted)| wanted == body_id)
        {
            bodies.poll(&pipeline, &mut progress)?;
            ensure!(
                bodies.rejected_execution == 0,
                "original archived body failed authentication or execution"
            );
            ensure!(
                bodies.executed == 0 || progress.retains_body(body_id),
                "executed candidate could not be retained"
            );
            if bodies.executed > 0 {
                break;
            }
            wait(deadline, "archived block execution")?;
        }
        progress.stage_archived_decision(source, point.block_hash)?;
        let deadline = Instant::now() + WAIT;
        while progress.head() == Some(parent) {
            progress.poll_acknowledgements(&pipeline)?;
            // Local journal output is deliberately never handed to a transport.
            progress.take_message();
            if progress.head() == Some(parent) {
                wait(deadline, "durable decision acknowledgement")?;
            }
        }
        ensure!(
            progress.head() == Some(point),
            "durable replay head differs from the certified header"
        );
        Ok((
            parent,
            point,
            position,
            context.semantic_version,
            round,
            signed_weight,
        ))
    })();
    let drained = pipeline.shutdown();
    let (parent, point, position, semantic_version, round, signed_weight) = replay?;
    drained?;

    let mut pipeline = CandidatePipeline::start(pipeline_config(&config), OpenMode::Existing)?;
    pipeline.business_schedule = Some(schedule);
    let readback = (|| {
        let mut archive = ArchiveRead::new(point.height, point, position, validators.clone())?;
        let deadline = Instant::now() + WAIT;
        let block = loop {
            if let Some(block) = archive.poll(&pipeline)? {
                break block.context("certified block absent after reopen")?;
            }
            wait(deadline, "cold archive readback")?;
        };
        ensure!(
            block.point() == point
                && block.parent() == parent
                && finalized_header::encode(&block)? == header_bytes,
            "cold archive does not match the original certified block"
        );
        Ok(serde_json::json!({
            "block_hash": digest_text(&point.block_hash),
            "state_root": digest_text(&point.state_root),
            "precommit_qc_sha256": digest_text(&Sha256::digest(super::super::consensus::wire::encode_quorum(block.certificate())?)),
            "parent_block_hash": digest_text(&parent.block_hash),
            "height": point.height,
            "round": round,
            "signed_weight": signed_weight,
            "semantic_version": semantic_version,
            "cold_archive_readback": true,
        }))
    })();
    let drained = pipeline.shutdown();
    readback.and_then(|report| drained.map(|()| report))
}

fn read_input(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((maximum + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= maximum,
        "invalid archived input size"
    );
    Ok(bytes)
}

fn wait(deadline: Instant, operation: &str) -> Result<()> {
    ensure!(Instant::now() < deadline, "{operation} timed out");
    std::thread::sleep(Duration::from_millis(1));
    Ok(())
}

fn digest_text(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("formatting into String cannot fail");
    }
    output
}
