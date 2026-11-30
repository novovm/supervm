//! Two-host qualification of the resident CPU component and reducer owners.
//! Only the restricted test exchange moves bytes. The merged output stays in
//! this module and must equal the full local execution before it is reported.

use super::*;
use crate::native_pipeline::business::quoted_transfer::TransferError;
use crate::native_pipeline::service::rpc::hex;
use crate::native_pipeline::{
    persistence::{PacketBudget, PreparedCandidate},
    proof,
};
use novovm_exec::resident::AoemLibrarySelection;
use novovm_network::service_concurrency::ServiceConcurrencyV1;
use serde::Deserialize;
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::Instant,
};

#[derive(Clone, Serialize, Deserialize)]
struct Capacity {
    work: usize,
    cpu: usize,
    available_memory_bytes: u64,
}

#[derive(Serialize, Deserialize)]
struct Assignment {
    input_sha256: NodeHash,
    plan: NodeHash,
    components: Vec<usize>,
}

#[derive(Serialize, Deserialize)]
struct ComponentOutput {
    component: usize,
    rows: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
struct Row {
    index: usize,
    before: (u128, u128, u64),
    output: Option<[u128; 5]>,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    input_sha256: NodeHash,
    plan: NodeHash,
    components: Vec<ComponentOutput>,
    compute_us: u64,
}

fn publish(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let target = dir.join(name);
    ensure!(
        !target.exists(),
        "exchange object already published: {name}"
    );
    let partial = dir.join(format!("{name}.{}.pending", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(partial, target)?;
    Ok(())
}

fn wait(dir: &Path, name: &str, deadline: Instant) -> Result<Vec<u8>> {
    let path = dir.join(name);
    loop {
        ensure!(
            Instant::now() < deadline,
            "exchange timed out waiting for {name}"
        );
        match fs::File::open(&path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take((proof::MAX_INPUT_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= proof::MAX_INPUT_BYTES, "exchange byte limit");
                return Ok(bytes);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(25))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn capacity(owner: &ServiceConcurrencyV1) -> Capacity {
    let state = owner.snapshot();
    Capacity {
        work: state.work_limit,
        cpu: state.resources.cpu_parallelism,
        available_memory_bytes: state.resources.available_memory_bytes,
    }
}

fn assignment(components: &[Vec<usize>], peers: &[Capacity]) -> Result<Vec<Vec<usize>>> {
    ensure!(
        !peers.is_empty() && peers.iter().all(|p| p.work > 0),
        "unavailable execution worker"
    );
    let mut load = vec![0usize; peers.len()];
    let mut assigned = vec![Vec::new(); peers.len()];
    let mut order: Vec<_> = (0..components.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(components[i].len()));
    for i in order {
        let size = components[i].len();
        let peer = (0..peers.len())
            .min_by(|&a, &b| {
                // Offer available hosts initial work, then compare their normalized
                // assigned load. The fixed test topology is not a worker budget.
                let left = (load[a] as u128 + size as u128) * peers[b].work as u128;
                let right = (load[b] as u128 + size as u128) * peers[a].work as u128;
                (load[a] != 0)
                    .cmp(&(load[b] != 0))
                    .then_with(|| left.cmp(&right))
                    .then_with(|| peers[b].cpu.cmp(&peers[a].cpu))
                    .then_with(|| {
                        peers[b]
                            .available_memory_bytes
                            .cmp(&peers[a].available_memory_bytes)
                    })
            })
            .context("no execution worker")?;
        load[peer] += size;
        assigned[peer].push(i);
    }
    Ok(assigned)
}

fn export_prediction(prediction: Prediction) -> Result<Row> {
    let output = prediction
        .outcome
        .map(|outcome| {
            let code = match outcome.failure() {
                None => 0,
                Some(TransferFailure::Fee(_)) if prediction.fee.quotation().is_err() => 1,
                Some(TransferFailure::Fee(_)) => {
                    let (approved, cap, _) = prediction.fee.intent_terms();
                    if approved > cap {
                        2
                    } else {
                        3
                    }
                }
                Some(TransferFailure::Business(TransferError::DebitOverflow)) => 4,
                Some(TransferFailure::Business(TransferError::InsufficientFunds { .. })) => 5,
                Some(TransferFailure::Business(TransferError::RecipientOverflow)) => 6,
                _ => anyhow::bail!("unrecognized resident prediction result"),
            };
            let delta = outcome.delta();
            Ok([
                delta.payer.after,
                delta.recipient.after,
                u128::from(delta.nonce_after),
                delta.fee_funding_delta,
                code,
            ])
        })
        .transpose()?;
    let prior = prediction.snapshot;
    Ok(Row {
        index: prediction.index,
        before: (
            prior.payer_balance,
            prior.recipient_balance,
            prior.next_nonce,
        ),
        output,
    })
}

fn execute_assignment(
    prepared: Arc<Prepared>,
    now: u128,
    work: &Assignment,
    session: &mut ComputeSession,
    owner: &Arc<ServiceConcurrencyV1>,
    deadline: Instant,
) -> Result<Reply> {
    let started = Instant::now();
    let (send, receive) = std::sync::mpsc::channel();
    let quotation = FeeQuotationContext::new(&prepared.policy, now)?;
    let mut pending = work.components.iter().copied().peekable();
    let mut components = Vec::new();
    while pending.peek().is_some() {
        ensure!(
            Instant::now() < deadline,
            "worker could not admit remaining components"
        );
        let mut tasks = Vec::<ComputeTask>::new();
        while let Some(&component) = pending.peek() {
            let indices = prepared
                .components
                .get(component)
                .context("assigned unknown component")?;
            let retained = indices
                .len()
                .checked_mul(std::mem::size_of::<Prediction>() + std::mem::size_of::<Row>())
                .context("worker retention overflow")?;
            let Some(mut permit) = owner.try_acquire_work(retained) else {
                break;
            };
            pending.next();
            let send = send.clone();
            let prepared = Arc::clone(&prepared);
            let quotation = Arc::clone(&quotation);
            tasks.push(Box::new(move || {
                let rows = speculate(&prepared, component, &quotation)?
                    .into_iter()
                    .map(export_prediction)
                    .collect::<Result<Vec<_>>>()?;
                send.send(ComponentOutput { component, rows })
                    .context("lost component collector")?;
                permit.completed();
                Ok(Vec::new())
            }));
        }
        if tasks.is_empty() {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        let count = tasks.len();
        let report = session.execute(tasks, deadline.saturating_duration_since(Instant::now()))?;
        ensure!(
            report.failed == 0 && report.processed as usize == count,
            "resident component execution incomplete"
        );
        for _ in 0..count {
            components.push(receive.try_recv()?);
        }
    }
    Ok(Reply {
        input_sha256: work.input_sha256,
        plan: work.plan,
        components,
        compute_us: u64::try_from(started.elapsed().as_micros())?,
    })
}

fn accept_reply(
    reply: Reply,
    assignment: &Assignment,
    prepared: &Prepared,
    quotation: &Arc<FeeQuotationContext>,
    ordered: &mut [Option<Vec<Prediction>>],
) -> Result<()> {
    ensure!(
        reply.input_sha256 == assignment.input_sha256
            && reply.plan == assignment.plan
            && reply.components.len() == assignment.components.len(),
        "wrong batch or component coverage"
    );
    for result in reply.components {
        ensure!(
            assignment.components.contains(&result.component),
            "foreign component"
        );
        let bucket = &mut ordered[result.component];
        let indices = &prepared.components[result.component];
        ensure!(
            bucket.is_none() && indices.len() == result.rows.len(),
            "duplicate or incomplete component"
        );
        *bucket = Some(
            result
                .rows
                .into_iter()
                .zip(indices)
                .map(|(row, &index)| {
                    ensure!(
                        index == row.index,
                        "worker row differs from original component order"
                    );
                    let fee = quotation.prepare_strict_cap(&prepared.requests[index])?;
                    let (intent, rejection) = super::intent(prepared, index, &fee)?;
                    let (payer_balance, recipient_balance, next_nonce) = row.before;
                    let snapshot = TransferSnapshot {
                        payer_balance,
                        recipient_balance,
                        next_nonce,
                    };
                    let outcome = row
                        .output
                        .map(|numeric| {
                            TransferOutcome::from_checked_integer_values(
                                &intent,
                                &snapshot,
                                rejection.as_deref(),
                                numeric,
                            )
                        })
                        .transpose()?;
                    Ok(Prediction {
                        index,
                        snapshot,
                        outcome,
                        fee,
                    })
                })
                .collect::<Result<_>>()?,
        );
    }
    Ok(())
}

pub(in crate::native_pipeline::business::nov_transfer_batch) fn qualify(
    dir: &Path,
    distributed: NovTransferInput,
    reference: &ExecutedNovBatch,
    session: &mut ComputeSession,
) -> Result<()> {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(240);
    let owner = ServiceConcurrencyV1::from_host();
    let worker: Capacity = serde_json::from_slice(&wait(dir, "worker-ready.json", deadline)?)?;
    let coordinator = capacity(&owner);
    let NovTransferInput { input, prepared } = distributed;
    let ExecutionInput::Uca(parent) = &input else {
        anyhow::bail!("qualification requires the original UCA plan")
    };
    let bytes = proof::encode_uca_replay_input(
        parent.plan(),
        &prepared.policy,
        &parent.encode_witness(proof::capture_budget())?,
    )?;
    let input_sha256 = Sha256::digest(&bytes).into();
    let plan = parent.plan().commitment();
    let parent_root = parent.plan().context().parent_state_root;
    let now = u128::from(parent.plan().context().timestamp_unix_ms);
    let assigned = assignment(&prepared.components, &[coordinator.clone(), worker.clone()])?;
    ensure!(
        assigned.iter().all(|group| !group.is_empty()),
        "qualification needs nonempty work on both hosts"
    );
    let assignments: Vec<_> = assigned
        .into_iter()
        .map(|components| Assignment {
            input_sha256,
            plan,
            components,
        })
        .collect();
    publish(dir, "batch.nvucae", &bytes)?;
    publish(
        dir,
        "worker-assignment.json",
        &serde_json::to_vec(&assignments[1])?,
    )?;
    let prepared = Arc::new(prepared);
    let local = execute_assignment(
        Arc::clone(&prepared),
        now,
        &assignments[0],
        session,
        &owner,
        deadline,
    )?;
    let remote: Reply = postcard::from_bytes(&wait(dir, "worker-result.bin", deadline)?)?;
    let local_compute_us = local.compute_us;
    let remote_compute_us = remote.compute_us;
    let quotation = FeeQuotationContext::new(&prepared.policy, now)?;
    let mut order = (0..prepared.components.len())
        .map(|_| None)
        .collect::<Vec<_>>();
    accept_reply(local, &assignments[0], &prepared, &quotation, &mut order)?;
    accept_reply(remote, &assignments[1], &prepared, &quotation, &mut order)?;
    let merged = finish(input, &prepared, order, now)?;
    ensure!(
        merged.receipts() == reference.receipts()
            && merged.spend_outputs() == reference.spend_outputs()
            && merged.fees() == reference.fees()
            && merged.effects().update().nodes() == reference.effects().update().nodes(),
        "distributed rows, state writes or fee accounting differ"
    );
    let expected_journal = proof::ExecutionJournalV1::from_executed(reference)?;
    let merged_journal = proof::ExecutionJournalV1::from_executed(&merged)?;
    ensure!(
        merged_journal == expected_journal,
        "execution journals differ"
    );
    let merged_packet = PreparedCandidate::from_executed(merged, PacketBudget::default())?;
    ensure!(
        merged_packet.plan_commitment() == plan
            && merged_packet.state_root() == reference.effects().update().root()
            && merged_packet.receipt_batch_commitment() == reference.receipt_batch_commitment()
            && merged_packet.statement_commitment() == reference.statement_commitment(),
        "distributed results differ from original AOEM execution"
    );
    let journal_bytes = expected_journal.encode();
    publish(dir, "expected-execution-journal.bin", &journal_bytes)?;
    publish(
        dir,
        "comparison.json",
        &serde_json::to_vec_pretty(&serde_json::json!({
            "compared": true,
            "input_sha256": hex(&input_sha256),
            "parent_root": hex(&parent_root),
            "plan": hex(&plan),
            "state_root": hex(&merged_packet.state_root()),
            "receipts": hex(&merged_packet.receipt_batch_commitment()),
            "statement": hex(&merged_packet.statement_commitment()),
            "expected_journal_sha256": hex(&Sha256::digest(journal_bytes)),
            "transactions": merged_packet.transaction_count(),
            "local": assignments[0].components,
            "remote": assignments[1].components,
            "coordinator": coordinator,
            "worker": worker,
            "local_compute_us": local_compute_us,
            "remote_compute_us": remote_compute_us,
            "exchange_through_merge_us": started.elapsed().as_micros(),
        }))?,
    )?;
    Ok(())
}

#[test]
#[ignore = "explicit AOEM library and restricted two-host execution exchange"]
fn execute_remote_uca_components() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_DISTRIBUTED_EXCHANGE").context("exchange directory")?,
    );
    let library = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM library")?,
    );
    let owner = ServiceConcurrencyV1::from_host();
    let deadline = Instant::now() + Duration::from_secs(240);
    let selection = AoemLibrarySelection::new(&library, Default::default())?;
    let verifier = selection.open_wire_facade()?.asset_spend_verifier_v3()?;
    let mut session = selection.open_compute()?;
    publish(
        &dir,
        "worker-ready.json",
        &serde_json::to_vec(&capacity(&owner))?,
    )?;
    let work: Assignment =
        serde_json::from_slice(&wait(&dir, "worker-assignment.json", deadline)?)?;
    let bytes = wait(&dir, "batch.nvucae", deadline)?;
    ensure!(
        work.input_sha256 == <NodeHash>::from(Sha256::digest(&bytes)),
        "worker input digest changed"
    );
    let NovTransferInput { input, prepared } =
        proof::uca_replay::read_worker_plan(&bytes, &verifier)?;
    ensure!(
        input.plan().commitment() == work.plan,
        "worker plan differs after signature and parent validation"
    );
    ensure!(
        !work.components.is_empty()
            && work
                .components
                .iter()
                .all(|&index| index < prepared.components.len())
            && work
                .components
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == work.components.len(),
        "missing, duplicate or out-of-range component assignment"
    );
    let now = u128::from(input.plan().context().timestamp_unix_ms);
    let reply = execute_assignment(
        Arc::new(prepared),
        now,
        &work,
        &mut session,
        &owner,
        deadline,
    )?;
    publish(&dir, "worker-result.bin", &postcard::to_allocvec(&reply)?)?;
    Ok(())
}
