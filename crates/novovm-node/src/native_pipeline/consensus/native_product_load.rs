//! Original tick, one native SDK/APFL submission entry, four-node final receipts.
//! Reuses ProductNodes and the shipped client; no test executor or generated QC.
//! Workload identities/order match resident_rpc_process/load + controller_workload:
//! 1024 independent senders, 64 nonces, one shared recipient, amount 1.
use super::*;
use crate::native_pipeline::{
    business::direct_nov_fee::{quote_transfer, TransferFeeRequest},
    consensus::native::{LaneLimits, MessageDomain},
    ingress::apfl::{ApflLimits, ApflTransferBatch},
    service::{
        client::{NativeApplicationClient, PreparedApplicationInput, PreparedQuery},
        native_decode_limits, ResidentConfig,
    },
};
use novovm_network::novorudp::{
    endpoint::NativePeer,
    fragments::ReassemblyLimits,
    object_link::{NativeSendLimits, NativeSendPolicy},
    object_sender::ObjectSendState,
    NovoRudpPacingProfile, NovoRudpWindowConfig,
};
use novovm_protocol::native_query::{
    AccountId, Answer, Balance, Query, ReceiptState, Status, MAX_RECEIPTS, STREAM,
};
use serde::Serialize;
use std::{
    collections::{BTreeSet, VecDeque},
    net::UdpSocket,
};

const WINDOW: usize = 8192;
// Existing endpoint/object sender/reassembly contracts all cap a turn at 64.
const IO_QUANTUM: usize = 64;
const RECENT_QUERY_COMPLETIONS: usize = 8;

#[path = "native_product_load/uca.rs"]
mod uca;

/// Diagnostic only. The ABI opens databases read/write even for reads: callers
/// must supply an offline COPY, never the measured store or a running signer.
/// Reuses the product archive codec and signature verifier; creates no votes.
#[test]
#[ignore = "requires explicit offline database copy and its original config"]
fn inspect_copied_first_height_decision() -> Result<()> {
    use crate::native_pipeline::consensus::chain::ChainRecord;
    use novovm_consensus::round_bft::{journal::codec::decode_archived_decision, VerifiedDecision};
    let database = PathBuf::from(std::env::var("NOVOVM_AUDIT_DATABASE_COPY")?);
    ensure!(
        database
            .file_name()
            .is_some_and(|n| n == "audit-copy.rocksdb"),
        "audit requires an explicitly named offline copy"
    );
    let config: ResidentConfig =
        serde_json::from_slice(&fs::read(std::env::var("NOVOVM_AUDIT_ORIGINAL_CONFIG")?)?)?;
    let genesis = config.genesis;
    let set = ValidatorSet::new_with_verifier(
        genesis.chain_id,
        genesis.validator_epoch,
        1,
        genesis
            .validators
            .iter()
            .map(|v| Validator::new(&v.public_key, v.weight))
            .collect::<Result<Vec<_>>>()?,
        process_crypto()?,
    )?;
    let store = CandidateStore::open(
        StoreConfig {
            library: library()?,
            database,
            domain: StorageDomain {
                chain_id: genesis.chain_id,
                genesis_config_commitment: genesis.genesis_config_commitment,
                protocol_commitment: genesis.protocol_commitment,
            },
            storage: StorageConfig::default(),
            packet_budget: PacketBudget::default(),
        },
        OpenMode::Existing,
    )?;
    let read = |key| -> Result<Vec<u8>> {
        store
            .read_metadata(&[key])?
            .values
            .pop()
            .flatten()
            .context("archive metadata missing")
    };
    let record = ChainRecord::decode(&read(MetaKey::ChainBlock { height: 1 })?)?;
    let outbox = record.outbox_key();
    let MetaKey::ConsensusOutbox {
        sequence,
        validator,
    } = outbox
    else {
        bail!("wrong outbox key")
    };
    let (proposal, certificate) = decode_archived_decision(&read(outbox)?, sequence)?;
    let point = record.point();
    VerifiedDecision::verify(
        &proposal,
        &certificate,
        &set,
        record.context(),
        point.block_hash,
    )?;
    let stored = store
        .recover(record.candidate_id())?
        .context("candidate absent")?;
    let statement = BlockStatement::from_stored(&stored, record.context(), &set, &record.parent())?;
    ensure!(
        statement.hash() == point.block_hash && stored.state_root() == point.state_root,
        "archive does not bind executed result"
    );
    ensure!(
        (1..=1024).contains(&sequence),
        "first-height audit revision bound"
    );
    // No public generic historical-outbox decoder exists: decode_replay is
    // private to the journal and requires its snapshot replay-reference pin.
    // Inspect only the current bounded NVOUT003 envelope + first signed message,
    // then reuse the product wire decoders/signature verifiers. This does NOT
    // validate historical replay evidence, snapshot lineage or timing.
    let inspect = |bytes: &[u8], revision: u64| -> Result<Value> {
        ensure!(
            (81..=novovm_consensus::round_bft::journal::metadata::MAX_VALUE_BYTES)
                .contains(&bytes.len()),
            "audit outbox size"
        );
        let (body, checksum) = bytes.split_at(bytes.len() - 32);
        let mut hash = Sha256::new();
        hash.update(b"novovm/signing-journal/v3/mldsa65\0");
        hash.update(body);
        ensure!(
            body.starts_with(b"NVOUT003") && hash.finalize().as_slice() == checksum,
            "audit outbox version/checksum"
        );
        ensure!(
            u64::from_be_bytes(body[8..16].try_into()?) == revision,
            "audit outbox sequence mismatch"
        );
        let kind = body[48];
        let mut summary = json!({"sequence":revision,"kind":kind,
            "envelope_verified":true,"message_signature_verified":false,
            "full_replay_evidence_revalidated":false});
        if kind == 0 {
            summary["kind"] = json!("state_only");
            return Ok(summary);
        }
        ensure!(body.len() >= 53, "audit truncated message frame");
        let size = u32::from_be_bytes(body[49..53].try_into()?) as usize;
        ensure!(
            size <= wire::MAX_WIRE_BYTES && size <= body.len() - 53,
            "audit message frame bound"
        );
        let frame = &body[53..53 + size];
        match kind {
            1 => {
                let p = wire::decode_proposal(frame)?;
                p.verify(&set)?;
                ensure!(
                    p.context == record.context() && p.proposer_id == validator,
                    "audit proposal owner/context"
                );
                summary["kind"] = json!("proposal");
                summary["round"] = json!(p.round);
                summary["value"] = json!(p.value);
            }
            2 => {
                let vote = wire::decode_vote(frame)?;
                vote.verify(&set)?;
                ensure!(
                    vote.context == record.context() && vote.validator_id == validator,
                    "audit vote owner/context"
                );
                summary["kind"] = json!("vote");
                summary["round"] = json!(vote.round);
                summary["phase"] = json!(vote.phase);
                summary["value"] = json!(vote.value);
            }
            3 => {
                let (p, qc) = decode_archived_decision(bytes, revision)?;
                VerifiedDecision::verify(&p, &qc, &set, record.context(), point.block_hash)?;
                summary["kind"] = json!("decision");
                summary["round"] = json!(p.round);
                summary["value"] = json!(p.value);
                summary["qc_signatures"] = json!(qc.votes.len());
            }
            _ => bail!("unknown audit outbox kind"),
        }
        summary["message_signature_verified"] = json!(true);
        Ok(summary)
    };
    let mut history = Vec::new();
    for revision in 1..=sequence {
        let bytes = read(MetaKey::ConsensusOutbox {
            validator,
            sequence: revision,
        })?;
        history.push(inspect(&bytes, revision)?);
    }
    println!(
        "{}",
        json!({"height":1,"round":proposal.round,
        "qc_signatures":certificate.votes.len(),"transactions":stored.raw_transactions().len(),
        "verified_decision":true,"validator":validator,
        "round_zero_leader":set.leader(1,0)?,"outbox_history":history,
        "scope":"offline copy; bounded envelope and message verification, not full replay validation or timing attribution"})
    );
    Ok(())
}

fn body_budget(batch: usize) -> usize {
    native_decode_limits(batch, false).body_bytes
}

fn env_count(name: &str, default: usize, max: usize) -> Result<usize> {
    let value = std::env::var(name)
        .ok()
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(default);
    ensure!(
        (1..=max).contains(&value),
        "{name} outside bounded test range"
    );
    Ok(value)
}
fn fixture_key(domain: &[u8], index: u64) -> SigningKey {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(index.to_be_bytes());
    SigningKey::from_bytes(&hash.finalize().into())
}
fn fixture_account(key: &SigningKey) -> Account {
    Account::try_from(Sha256::digest(key.verifying_key().to_bytes())[12..].to_vec()).unwrap()
}
fn clock_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

// Configuration only: the implementation remains the existing shared SDK.
fn client(
    nodes: &ProductNodes,
    index: usize,
    set: Arc<ValidatorSet>,
    batch: usize,
) -> Result<NativeApplicationClient> {
    let config: ResidentConfig = serde_json::from_slice(&fs::read(&nodes.configs[index])?)?;
    let codec = native_decode_limits(batch, config.uca_initialization.is_some());
    let message_bytes = codec.message_bytes;
    NativeApplicationClient::connect(
        UdpSocket::bind("127.0.0.1:0")?,
        process_identities()?.client_transport.clone(),
        NativePeer {
            key: transport_key(index).public_key().to_vec(),
            address: config.udp_addr,
        },
        MessageDomain {
            chain_id: CHAIN,
            genesis: config.genesis.genesis_config_commitment,
            protocol: config.genesis.protocol_commitment,
            validators: set,
        },
        codec,
        LaneLimits {
            receive: ReassemblyLimits {
                max_message_bytes: message_bytes,
                messages: 8,
                bytes: 8 * message_bytes,
                peer_messages: 8,
                peer_bytes: 8 * message_bytes,
                ttl: Duration::from_secs(30),
            },
            send: NativeSendLimits {
                messages: 8,
                bytes: 8 * message_bytes,
                peer_messages: 8,
                peer_bytes: 8 * message_bytes,
            },
        },
        NativeSendPolicy {
            window: NovoRudpWindowConfig {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 32,
                batch_pause_ms: 0,
                ack_wait_ms: 10,
                // Match the original node's bounded retry policy in BOTH
                // layers: the sender combines window/pacing flags with OR.
                // Keep probing temporary receiver backpressure until the
                // unchanged object TTL, rather than abandoning after 8 polls.
                no_progress_backoff: false,
                ..Default::default()
            },
            pacing: NovoRudpPacingProfile {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 32,
                batch_pause_ms: 0,
                ack_wait_ms: 10,
                no_progress_backoff: false,
            },
            ttl: Duration::from_secs(30),
        },
        clock_ms()?,
        Instant::now(),
    )
}

fn query(client: &mut NativeApplicationClient, selector: Query) -> Result<Answer> {
    query_before(client, selector, Instant::now() + Duration::from_secs(5))
}

fn query_before(
    client: &mut NativeApplicationClient,
    selector: Query,
    overall_deadline: Instant,
) -> Result<Answer> {
    let request = client.prepare_query(selector.clone())?;
    let deadline = (Instant::now() + Duration::from_secs(5)).min(overall_deadline);
    let mut sent = false;
    loop {
        let now = Instant::now();
        if now >= deadline {
            client.abandon_query(&request)?;
            bail!("native read deadline: {selector:?}");
        }
        let _ = client.poll(clock_ms()?, now, IO_QUANTUM)?;
        if !sent {
            sent = client.try_send_query(&request, now)?;
        }
        if let Some(reply) = client.poll_query_response(&request, now)? {
            let _ = client.poll(clock_ms()?, Instant::now(), IO_QUANTUM)?;
            return Ok(reply.answer);
        }
        std::thread::yield_now();
    }
}
fn ready(
    nodes: &mut ProductNodes,
    clients: &mut [NativeApplicationClient],
    set: Arc<ValidatorSet>,
    batch: usize,
) -> Result<Vec<Status>> {
    // Untimed fixture preparation, not a node/transport/consensus timeout.
    // Large independently approved initial states may take longer to install.
    let seconds = env_count("NOVOVM_NATIVE_PREPARATION_TIMEOUT_SECONDS", 90, 3600)?;
    let deadline = Instant::now() + Duration::from_secs(seconds as u64);
    loop {
        nodes.alive()?;
        let mut statuses = Vec::new();
        for (index, connection) in clients.iter_mut().enumerate() {
            loop {
                let now = Instant::now();
                ensure!(now < deadline, "native startup/recovery deadline");
                let attempt_deadline = deadline.min(now + Duration::from_secs(5));
                match super::application::recovery_status(nodes, connection, attempt_deadline) {
                    Ok(status) => {
                        statuses.push(status);
                        break;
                    }
                    Err(error) if error.is::<super::application::QueryTimeout>() => {
                        let now = Instant::now();
                        if now >= deadline {
                            return Err(error.context("native startup/recovery deadline"));
                        }
                        if connection.startup_handshake_expired(now) {
                            // Preparation can outlive an initial handshake. No
                            // connected session or measured load is restarted.
                            *connection = client(nodes, index, set.clone(), batch)?;
                            eprintln!(
                                "native startup renewed expired unconnected client peer={index}"
                            );
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        if statuses
            .iter()
            .all(|s| !s.recovering && s.indexed_height == s.height)
        {
            return Ok(statuses);
        }
        ensure!(
            Instant::now() < deadline,
            "native startup/recovery deadline"
        );
    }
}

#[test]
#[ignore = "requires trusted NOVOVM_AOEM_TEST_LIBRARY for the existing protected identity fixture; no sleeping or node startup"]
fn native_load_startup_client_expiry_is_not_a_lifetime_readiness_failure() -> Result<()> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/native-product-load")
        .join(format!(
            "startup-handshake-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    fs::create_dir_all(&directory)?;
    let (nodes, set) = setup_with_genesis(&directory, std::env::current_exe()?, genesis()?, 1)?;
    let created_before = Instant::now();
    let expired = client(&nodes, 0, set.clone(), 1)?;
    assert!(!expired.startup_handshake_expired(created_before + Duration::from_secs(29)));
    assert!(expired.startup_handshake_expired(Instant::now() + Duration::from_secs(31)));
    let fresh_before = Instant::now();
    let replacement = client(&nodes, 0, set, 1)?;
    assert!(!replacement.startup_handshake_expired(fresh_before + Duration::from_secs(29)));
    assert!(replacement.startup_handshake_expired(Instant::now() + Duration::from_secs(31)));
    assert!(
        nodes.processes.iter().all(Option::is_none),
        "no node process or altered timeout is needed"
    );
    Ok(())
}

#[derive(Clone, Serialize)]
struct Observation {
    hash: Hash,
    first_submit_us: Option<u64>,
    receipt_query_observed_us: [Option<u64>; 4],
    receipt: Option<ReceiptState>,
    expected_nonce: u64,
    expected_fee: u128,
}
impl Observation {
    fn complete(&self) -> bool {
        self.receipt_query_observed_us.iter().all(Option::is_some)
    }
}
#[derive(Default, Serialize)]
struct Counts {
    application_batches_sent: usize,
    application_batches_transport_delivered: usize,
    transport_failures: usize,
    observation_requests: usize,
    stalled_query_us: [u64; 4],
    advancing_query_us: [u64; 4],
    last_submit_us: u64,
    last_transport_completion_us: u64,
    receipt_query_requests_by_node: [usize; 4],
    observation_rows_received: usize,
    receipt_query_rows_received_by_node: [usize; 4],
    observation_not_final: usize,
    receipt_query_not_final_by_node: [usize; 4],
    observation_service_busy: usize,
    receipt_query_service_busy_by_node: [usize; 4],
    successful_transactions: usize,
    business_failed_transactions: usize,
    rejected_nonce: usize,
    deadline_expirations: usize,
    maximum_outstanding: usize,
    // Outbound query REQUEST completions, not replies or transaction finality.
    // The matching response below retains that same request identity so a
    // previous request still holding its one transport slot is distinguishable.
    query_transport_recent: [VecDeque<QueryTransportObservation>; 4],
    last_query_response: [Option<QueryResponseObservation>; 4],
    query_timeout: Option<QueryTimeoutObservation>,
}

#[derive(Serialize)]
struct QueryTransportObservation {
    elapsed_us: u64,
    fragment: Hash,
    state: &'static str,
}

#[derive(Serialize)]
struct QueryResponseObservation {
    elapsed_us: u64,
    sequence: u64,
    fragment: Hash,
}

#[derive(Serialize)]
struct QueryTimeoutObservation {
    node: usize,
    index: usize,
    count: usize,
    sent: bool,
    elapsed_us: u64,
    deadline_us: u64,
    sequence: u64,
    fragment: Hash,
}

impl Counts {
    fn record_query_completion(
        &mut self,
        node: usize,
        elapsed_us: u64,
        fragment: Hash,
        state: ObjectSendState,
    ) {
        let recent = &mut self.query_transport_recent[node];
        if recent.len() == RECENT_QUERY_COMPLETIONS {
            recent.pop_front();
        }
        recent.push_back(QueryTransportObservation {
            elapsed_us,
            fragment,
            state: match state {
                ObjectSendState::Sending => "sending",
                ObjectSendState::Delivered => "delivered",
                ObjectSendState::Expired => "expired",
                ObjectSendState::SessionReplaced => "session_replaced",
                ObjectSendState::Cancelled => "cancelled",
            },
        });
    }
}

struct PendingRead {
    request: PreparedQuery,
    index: usize,
    count: usize,
    sent: bool,
    deadline: Instant,
}

// Every row remains independently checked against all four nodes, including
// repeated rows in a partially-final batch. A batch response is not a finality
// shortcut; it only amortizes the authenticated request/response envelope.
fn observe_receipt(
    row: &mut Observation,
    node: usize,
    index: usize,
    value: ReceiptState,
    elapsed_us: u64,
    counts: &mut Counts,
) -> Result<bool> {
    counts.observation_rows_received += 1;
    match value {
        ReceiptState::Finalized {
            success,
            nonce_after,
            charged_fee,
            height,
            block_hash,
        } => {
            if let Some(expected) = row.receipt {
                ensure!(
                    expected == value,
                    "four-node/cold receipt mismatch at {index}"
                );
            }
            ensure!(
                nonce_after == row.expected_nonce
                    && charged_fee == row.expected_fee
                    && height > 0
                    && block_hash != [0; 32],
                "receipt economics/nonce mismatch at {index}"
            );
            row.receipt = Some(value);
            if row.receipt_query_observed_us[node].is_some() {
                return Ok(false);
            }
            row.receipt_query_observed_us[node] = Some(elapsed_us);
            if row.complete() {
                if success {
                    counts.successful_transactions += 1;
                } else {
                    counts.business_failed_transactions += 1;
                }
                return Ok(true);
            }
        }
        ReceiptState::RejectedNonce => {
            counts.rejected_nonce += 1;
            bail!("valid workload nonce rejected at {index}");
        }
        _ => {
            ensure!(
                row.receipt_query_observed_us[node].is_none(),
                "finalized receipt regressed at {index}"
            );
            counts.observation_not_final += 1;
        }
    }
    Ok(false)
}

/// Four existing native sessions are driven together. One outstanding read per
/// session is the real SDK contract, not HTTP batching or a privileged readback.
/// Supply uses the historical 8192 window and only four final replies free it.
#[allow(clippy::too_many_arguments)] // Keep process, SDK, workload and observation owners explicit.
fn drive(
    nodes: &mut ProductNodes,
    clients: &mut [NativeApplicationClient],
    ingress: usize,
    inputs: &[PreparedApplicationInput],
    batch: usize,
    observations: &mut [Observation],
    counts: &mut Counts,
    timeout: Duration,
) -> Result<Duration> {
    drive_at(
        nodes,
        clients,
        ingress,
        inputs,
        batch,
        observations,
        counts,
        timeout,
        Instant::now(),
        false,
    )
}

// Rolling NUAS windows reuse this SAME SDK/observer. A shared origin retains
// wave preparation/signing/head-query time and one overall deadline. Draining
// actual input DONEs between waves prevents a prior completion being attributed
// to the next wave; receipt timestamps remain the measurement endpoint.
#[allow(clippy::too_many_arguments)]
fn drive_at(
    nodes: &mut ProductNodes,
    clients: &mut [NativeApplicationClient],
    ingress: usize,
    inputs: &[PreparedApplicationInput],
    batch: usize,
    observations: &mut [Observation],
    counts: &mut Counts,
    timeout: Duration,
    start: Instant,
    drain_inputs: bool,
) -> Result<Duration> {
    let mut driver = LoadDriver::new(inputs, observations.len(), start)?;
    while !driver.finished(observations.len(), inputs.len(), drain_inputs) {
        driver.poll(
            nodes,
            clients,
            ingress,
            inputs,
            batch,
            observations,
            counts,
            timeout,
        )?;
        std::thread::yield_now();
    }
    observed_duration(observations, driver.cold)
}

// The same SDK send/query loop is reused by static, rolling and continuously
// supplied workloads. Supply policy never performs business execution/finality.
struct LoadDriver {
    start: Instant,
    query_batch: usize,
    cold: bool,
    dispatched: usize,
    complete: usize,
    next_batch: usize,
    cursors: [usize; 4],
    reads: [Option<PendingRead>; 4],
    delivered: BTreeSet<Hash>,
    ids: BTreeSet<Hash>,
    last_alive: Instant,
    finalized_heights: [u64; 4],
    adaptive_reads: bool,
    read_started: [Instant; 4],
    next_read: [Instant; 4],
    retry_delay: [Duration; 4],
}

impl LoadDriver {
    fn new(inputs: &[PreparedApplicationInput], rows: usize, start: Instant) -> Result<Self> {
        let cold = inputs.is_empty();
        Ok(Self {
            start,
            query_batch: env_count("NOVOVM_NATIVE_QUERY_BATCH", 1, MAX_RECEIPTS)?,
            cold,
            dispatched: if cold { rows } else { 0 },
            complete: 0,
            next_batch: 0,
            cursors: [0; 4],
            reads: std::array::from_fn(|_| None),
            delivered: BTreeSet::new(),
            ids: inputs.iter().map(PreparedApplicationInput::id).collect(),
            last_alive: Instant::now(),
            finalized_heights: [0; 4],
            adaptive_reads: !cold
                && std::env::var("NOVOVM_NATIVE_ADAPTIVE_READS").as_deref() == Ok("1"),
            read_started: [start; 4],
            next_read: [start; 4],
            retry_delay: [Duration::ZERO; 4],
        })
    }

    fn finished(&self, rows: usize, inputs: usize, drain_inputs: bool) -> bool {
        self.complete == rows && (!drain_inputs || self.delivered.len() == inputs)
    }

    #[allow(clippy::too_many_arguments)]
    fn poll(
        &mut self,
        nodes: &mut ProductNodes,
        clients: &mut [NativeApplicationClient],
        ingress: usize,
        inputs: &[PreparedApplicationInput],
        batch: usize,
        observations: &mut [Observation],
        counts: &mut Counts,
        timeout: Duration,
    ) -> Result<()> {
        let start = self.start;
        let query_batch = self.query_batch;
        let now = Instant::now();
        if start.elapsed() >= timeout {
            counts.deadline_expirations += 1;
            bail!(
                "native load timeout: completed={}/{}, dispatched={}, cursors={:?}",
                self.complete,
                observations.len(),
                self.dispatched,
                self.cursors
            );
        }
        if self.last_alive.elapsed() >= Duration::from_millis(100) {
            nodes.alive()?;
            self.last_alive = now;
        }
        let wall = clock_ms()?;
        for (node, client) in clients.iter_mut().enumerate() {
            for done in client.poll(wall, now, IO_QUANTUM)?.completed {
                if done.stream == STREAM {
                    counts.record_query_completion(
                        node,
                        now.saturating_duration_since(start).as_micros() as u64,
                        done.body.id(),
                        done.state,
                    );
                    continue;
                }
                if node != ingress
                    || !self.ids.contains(&done.body.id())
                    || done.state != ObjectSendState::Delivered
                {
                    counts.transport_failures += 1;
                    bail!(
                        "native application completion mismatch/expiry: node={node}, state={:?}",
                        done.state
                    );
                }
                if self.delivered.insert(done.body.id()) {
                    counts.application_batches_transport_delivered += 1;
                    counts.last_transport_completion_us = start.elapsed().as_micros() as u64;
                }
            }
        }
        if !self.cold && self.next_batch < inputs.len() {
            let end = (self.dispatched + batch).min(observations.len());
            if end - self.complete <= WINDOW {
                let elapsed = start.elapsed().as_micros() as u64;
                for row in &mut observations[self.dispatched..end] {
                    row.first_submit_us.get_or_insert(elapsed);
                }
                if clients[ingress].try_send(&inputs[self.next_batch], now)? {
                    self.dispatched = end;
                    self.next_batch += 1;
                    counts.application_batches_sent += 1;
                    counts.last_submit_us = start.elapsed().as_micros() as u64;
                    counts.maximum_outstanding = counts
                        .maximum_outstanding
                        .max(self.dispatched - self.complete);
                }
            }
        }
        for node in 0..4 {
            if self.reads[node].is_none() && self.cursors[node] < self.dispatched {
                let index = self.cursors[node];
                if self.adaptive_reads && now < self.next_read[node] {
                    continue;
                }
                self.read_started[node] = Instant::now();
                let count = query_batch.min(self.dispatched - index);
                let selector = if query_batch == 1 {
                    Query::Receipt {
                        hash: observations[index].hash,
                    }
                } else {
                    Query::Receipts {
                        hashes: observations[index..index + count]
                            .iter()
                            .map(|row| row.hash)
                            .collect::<Vec<_>>()
                            .try_into()
                            .map_err(anyhow::Error::msg)?,
                    }
                };
                self.reads[node] = Some(PendingRead {
                    request: clients[node].prepare_query(selector)?,
                    index,
                    count,
                    sent: false,
                    deadline: now + Duration::from_secs(5),
                });
                counts.observation_requests += 1;
                counts.receipt_query_requests_by_node[node] += 1;
            }
            let Some(read) = self.reads[node].as_mut() else {
                continue;
            };
            if now >= read.deadline {
                let (sequence, fragment) = read.request.diagnostic_identity();
                counts.query_timeout = Some(QueryTimeoutObservation {
                    node,
                    index: read.index,
                    count: read.count,
                    sent: read.sent,
                    elapsed_us: now.saturating_duration_since(start).as_micros() as u64,
                    deadline_us: read.deadline.saturating_duration_since(start).as_micros() as u64,
                    sequence,
                    fragment,
                });
                clients[node].abandon_query(&read.request)?;
                counts.deadline_expirations += 1;
                bail!(
                    "native receipt request deadline node={node} transaction={}",
                    read.index
                );
            }
            if !read.sent {
                read.sent = clients[node].try_send_query(&read.request, now)?;
            }
            let Some(response) = clients[node].poll_query_response(&read.request, now)? else {
                continue;
            };
            let index = read.index;
            let count = read.count;
            let (sequence, fragment) = read.request.diagnostic_identity();
            counts.last_query_response[node] = Some(QueryResponseObservation {
                elapsed_us: now.saturating_duration_since(start).as_micros() as u64,
                sequence,
                fragment,
            });
            self.reads[node] = None;
            let states = match response.answer {
                Answer::Receipt { state, .. } if query_batch == 1 => vec![state],
                Answer::Receipts { states, .. } if query_batch > 1 => states.into_vec(),
                Answer::Error(_) => {
                    counts.observation_service_busy += 1;
                    counts.receipt_query_service_busy_by_node[node] += 1;
                    continue;
                }
                other => bail!("unexpected receipt answer: {other:?}"),
            };
            ensure!(states.len() == count, "native receipt batch shape mismatch");
            counts.receipt_query_rows_received_by_node[node] += states.len();
            let elapsed_us = start.elapsed().as_micros() as u64;
            for (offset, state) in states.into_iter().enumerate() {
                if let ReceiptState::Finalized { height, .. } = state {
                    self.finalized_heights[node] = self.finalized_heights[node].max(height);
                }
                if !matches!(
                    state,
                    ReceiptState::Finalized { .. } | ReceiptState::RejectedNonce
                ) {
                    counts.receipt_query_not_final_by_node[node] += 1;
                }
                self.complete += usize::from(observe_receipt(
                    &mut observations[index + offset],
                    node,
                    index + offset,
                    state,
                    elapsed_us,
                    counts,
                )?);
            }
            while self.cursors[node] < self.dispatched
                && observations[self.cursors[node]].receipt_query_observed_us[node].is_some()
            {
                self.cursors[node] += 1;
            }
            // Per-peer RPC wall times overlap one another and execution.
            let rtt = self.read_started[node].elapsed();
            if self.cursors[node] == index {
                counts.stalled_query_us[node] += rtt.as_micros() as u64;
                if self.adaptive_reads {
                    // Back off only unchanged prefixes. Keep driving all sockets.
                    let cadence = start.elapsed() / self.next_batch.max(1) as u32;
                    let delay = (self.retry_delay[node] * 2)
                        .max(rtt)
                        .min(cadence / 2)
                        .min(rtt * 32);
                    self.retry_delay[node] = delay;
                    self.next_read[node] = Instant::now() + delay;
                }
            } else {
                counts.advancing_query_us[node] += rtt.as_micros() as u64;
                self.retry_delay[node] = Duration::ZERO;
            }
        }
        Ok(())
    }
}

fn observed_duration(observations: &[Observation], cold: bool) -> Result<Duration> {
    let completed_us = observations
        .iter()
        .flat_map(|row| row.receipt_query_observed_us.iter().flatten().copied())
        .max()
        .context("no finalized receipt observation")?;
    let first_submit_us = if cold {
        0
    } else {
        observations
            .iter()
            .filter_map(|row| row.first_submit_us)
            .min()
            .context("no native submission attempt")?
    };
    Ok(Duration::from_micros(
        completed_us
            .checked_sub(first_submit_us)
            .context("receipt observation preceded first submission")?,
    ))
}

fn verify_balances(
    clients: &mut [NativeApplicationClient],
    expected: &[(Account, u128)],
    reference: Status,
) -> Result<Vec<Balance>> {
    let mut first = Vec::new();
    for (node, client) in clients.iter_mut().enumerate() {
        let mut values = Vec::new();
        for (account, amount) in expected {
            let account = AccountId::Bytes20(account.as_bytes().try_into()?);
            let deadline = Instant::now() + Duration::from_secs(10);
            let balance = loop {
                if let Answer::NovBalance(Some(value)) =
                    query(client, Query::NovBalance { account })?
                {
                    break value;
                }
                ensure!(Instant::now() < deadline, "native balance read timeout");
            };
            ensure!(
                balance.amount == *amount
                    && balance.height == reference.height
                    && balance.state_root == reference.state_root,
                "native balance/fee conservation mismatch node={node}"
            );
            values.push(balance);
        }
        if node == 0 {
            first = values;
        } else {
            ensure!(values == first, "four-node balances differ");
        }
    }
    Ok(first)
}

fn same_head(statuses: &[Status], reference: Status) -> Result<()> {
    ensure!(
        statuses.iter().all(|s| s.height == reference.height
            && s.block_hash == reference.block_hash
            && s.state_root == reference.state_root
            && s.receipt_batch_commitment == reference.receipt_batch_commitment
            && s.state_version == reference.state_version
            && s.indexed_height == s.height),
        "four-node/cold authoritative head mismatch"
    );
    Ok(())
}
fn percentile(sorted: &[u64], percent: usize) -> Option<u64> {
    (!sorted.is_empty()).then(|| sorted[(sorted.len() * percent).div_ceil(100).saturating_sub(1)])
}

#[test]
#[ignore = "four actual original-tick nodes, AOEM, native-only 65536 signed transactions and cold restart; run alone"]
fn original_native_sdk_65536_final_receipts_and_cold_economics() -> Result<()> {
    let count = env_count("NOVOVM_NATIVE_LOAD_TRANSACTIONS", 65_536, 65_536)?;
    let batch = env_count("NOVOVM_NATIVE_LOAD_BATCH_SIZE", 1024, 1024)?;
    let query_batch = env_count("NOVOVM_NATIVE_QUERY_BATCH", 1, MAX_RECEIPTS)?;
    let timeout =
        Duration::from_secs(env_count("NOVOVM_NATIVE_LOAD_TIMEOUT_SECONDS", 600, 3600)? as u64);
    ensure!(
        count % batch == 0,
        "load count must be a whole number of signer/nonce batches"
    );
    let rounds = count / batch;
    let binary = fs::canonicalize(
        std::env::var_os("NOVOVM_RESIDENT_NODE_BINARY")
            .context("explicit original binary required")?,
    )?;
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/native-product-load")
        .join(format!(
            "{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    fs::create_dir_all(&directory)?;
    let directory = directory.canonicalize()?;
    eprintln!(
        "native original-tick load artifacts={}",
        directory.display()
    );
    let mut evidence = json!({"source":"original_native_execution_tick","transactions":count,"batch_size":batch,
        "full_65536_workload":count==65536 && batch==1024,"window":WINDOW,"sdk_io_quantum":IO_QUANTUM,"body_byte_budget":body_budget(batch),"real_processes":4,"real_machines":1,
        "transport":"native_novorudp_apfl","http_listeners":0,"signature_generation_timed":false,
        "binary":binary,"binary_sha256":hex(&Sha256::digest(fs::read(&binary)?)),
        "aoem_sha256":hex(&Sha256::digest(fs::read(library()?)?)),"backend":test_execution_backend()?,
        "timeout_seconds":timeout.as_secs(),"query_batch":query_batch,"cold_recovery_pass":false,"full_fee_state_audited":false,
        "business_proof_verified":false,"system_capacity_claim":false,
        "diagnostics_enabled":std::env::var("NOVOVM_NATIVE_LOAD_DIAGNOSTICS").as_deref()==Ok("1")});
    let mut phase = "prepare signed workload";
    let mut observations = Vec::new();
    let mut counts = Counts::default();
    let mut measured = None;
    let mut timed_attempt = None;
    let result = (|| -> Result<()> {
        let recipient = fixture_account(&fixture_key(
            b"novovm/controller-workload/recipient/v1\0",
            0,
        ));
        let keys: Vec<_> = (0..batch)
            .map(|i| fixture_key(b"novovm/controller-workload/sender/v1\0", i as u64))
            .collect();
        let senders: Vec<_> = keys.iter().map(fixture_account).collect();
        ensure!(
            senders.iter().collect::<BTreeSet<_>>().len() == batch && !senders.contains(&recipient),
            "workload identity collision"
        );
        let fee = quote_transfer(
            &TransferFeeRequest {
                tx_hash: [0; 32],
                payer: senders[0].clone(),
                recipient: recipient.clone(),
                asset: "NOV".into(),
                amount: 1,
                pay_asset: "NOV".into(),
                max_pay_amount: 0,
                slippage_bps: 0,
            },
            &policy(),
            0,
        )??
        .nov_amount;
        let debit = fee.checked_add(1).context("workload debit overflow")?;
        let funding = debit
            .checked_mul(rounds as u128)
            .and_then(|v| v.checked_add(1_000_000))
            .context("workload funding overflow")?;
        let mut raw = Vec::with_capacity(count);
        for nonce in 0..rounds {
            for (key, sender) in keys.iter().zip(&senders) {
                let mut tx = TransferV3 {
                    chain_id: CHAIN,
                    from: sender.as_bytes().to_vec(),
                    to: recipient.as_bytes().to_vec(),
                    asset: "NOV".into(),
                    amount: 1,
                    nonce: nonce as u64,
                    fee_policy: FeePolicy {
                        pay_asset: "NOV".into(),
                        max_pay_amount: 0,
                        slippage_bps: 0,
                    },
                    signature: Vec::new(),
                };
                let signature = key.sign(&signing_message(&tx)?);
                tx.signature
                    .extend_from_slice(&key.verifying_key().to_bytes());
                tx.signature.extend_from_slice(&signature.to_bytes());
                let bytes = encode_transfer_v3(&tx)?;
                let checked = authenticate_transfer_v3(&bytes, CHAIN, 1024)?;
                observations.push(Observation {
                    hash: checked.tx_hash(),
                    first_submit_us: None,
                    receipt_query_observed_us: [None; 4],
                    receipt: None,
                    expected_nonce: nonce as u64 + 1,
                    expected_fee: fee,
                });
                raw.push(bytes);
            }
        }
        let mut genesis = genesis()?;
        genesis.allocations = senders
            .iter()
            .map(|sender| GenesisAllocation {
                account_hex: hex(sender.as_bytes()),
                amount: funding.to_string(),
            })
            .collect();
        complete_test_supply(&mut genesis.allocations)?;
        genesis.genesis_config_commitment = genesis.derive_commitment()?;
        let (mut nodes, set) = setup_with_genesis(&directory, binary.clone(), genesis, batch)?;
        for path in &nodes.configs {
            let mut config: Value = serde_json::from_slice(&fs::read(path)?)?;
            config["rpc_addr"] = Value::Null;
            config["profile"] = json!(ORIGINAL_PROFILE);
            config["native_client_limit"] = json!(2);
            fs::write(path, serde_json::to_vec_pretty(&config)?)?;
        }
        let ingress = (0..4)
            .find(|i| {
                Validator::new(validator_key(*i).public_key(), 1)
                    .unwrap()
                    .id()
                    != set.leader(1, 0).unwrap()
            })
            .unwrap();
        evidence["single_submission_node"] = json!(ingress);
        evidence["first_proposer_is_submission_node"] = json!(false);
        phase = "start four original nodes";
        for i in 0..4 {
            nodes.start(i, "create")?;
        }
        let mut clients = (0..4)
            .map(|i| client(&nodes, i, set.clone(), batch))
            .collect::<Result<Vec<_>>>()?;
        let initial = ready(&mut nodes, &mut clients, set.clone(), batch)?;
        ensure!(initial.iter().all(|s| s.height == 0), "not a fresh genesis");
        // Existing readiness replies only: no extra observation traffic and no
        // timer reset. These precede APFL preparation, not the first submission.
        evidence["startup_status_before_apfl_preparation"] = json!(initial);
        for endpoint in &nodes.endpoints {
            let address: SocketAddr = endpoint.trim_start_matches("http://").parse()?;
            ensure!(
                std::net::TcpStream::connect_timeout(&address, Duration::from_millis(50)).is_err(),
                "HTTP listener unexpectedly open"
            );
        }
        let inputs = raw
            .chunks(batch)
            .map(|rows| {
                clients[ingress].prepare(Arc::new(ApflTransferBatch::from_raw(
                    rows,
                    ApflLimits {
                        transactions: batch,
                        transaction_bytes: 1024,
                        body_bytes: body_budget(batch),
                    },
                )?))
            })
            .collect::<Result<Vec<_>>>()?;
        phase = "native submission and four-node final receipt observation";
        timed_attempt = Some(Instant::now());
        measured = Some(drive(
            &mut nodes,
            &mut clients,
            ingress,
            &inputs,
            batch,
            &mut observations,
            &mut counts,
            timeout,
        )?);
        timed_attempt = None;
        ensure!(
            counts.successful_transactions == count && counts.business_failed_transactions == 0,
            "successful workload has business failures"
        );
        phase = "full native balances and head";
        let before = ready(&mut nodes, &mut clients, set.clone(), batch)?;
        same_head(&before, before[0])?;
        ensure!(
            before.iter().all(|s| s.apfl_rows >= count as u64),
            "APFL execution not observed on all nodes"
        );
        let mut expected: Vec<_> = senders
            .iter()
            .map(|a| (a.clone(), funding - rounds as u128 * debit))
            .collect();
        expected.push((recipient, count as u128));
        let balances = verify_balances(&mut clients, &expected, before[0])?;
        evidence["before"] = json!(before);
        evidence["balances"] = json!(balances);
        evidence["receipt_fee_total"] = json!((count as u128 * fee).to_string());
        evidence["account_amount_and_receipt_fee_conservation"] = json!(true);
        evidence["receipt_nonce_sequence_verified"] = json!(true);
        let old_pids: Vec<_> = nodes.processes.iter().flatten().map(Child::id).collect();
        drop(clients);
        nodes.stop_all()?;
        phase = "cold restart, all receipts and balances";
        for i in 0..4 {
            nodes.start(i, "existing")?;
        }
        let new_pids: Vec<_> = nodes.processes.iter().flatten().map(Child::id).collect();
        ensure!(
            new_pids.len() == 4 && new_pids.iter().all(|pid| !old_pids.contains(pid)),
            "four real processes did not restart"
        );
        let mut clients = (0..4)
            .map(|i| client(&nodes, i, set.clone(), batch))
            .collect::<Result<Vec<_>>>()?;
        let recovered = ready(&mut nodes, &mut clients, set.clone(), batch)?;
        same_head(&recovered, before[0])?;
        let mut cold = observations.clone();
        for row in &mut cold {
            row.receipt_query_observed_us = [None; 4];
        }
        let mut cold_counts = Counts::default();
        let cold_elapsed = drive(
            &mut nodes,
            &mut clients,
            ingress,
            &[],
            batch,
            &mut cold,
            &mut cold_counts,
            timeout,
        )?;
        ensure!(
            cold_counts.successful_transactions == count,
            "cold receipt count changed"
        );
        ensure!(
            verify_balances(&mut clients, &expected, before[0])? == balances,
            "cold balances differ"
        );
        evidence["recovered"] = json!(recovered);
        evidence["cold_receipt_observation_seconds"] = json!(cold_elapsed.as_secs_f64());
        evidence["cold_counts"] = json!(cold_counts);
        evidence["cold_recovery_pass"] = json!(true);
        nodes.stop_all()?;
        Ok(())
    })();
    let mut latency: Vec<_> = observations
        .iter()
        .filter(|r| r.complete())
        .map(|r| {
            r.receipt_query_observed_us
                .iter()
                .flatten()
                .copied()
                .max()
                .unwrap()
                .saturating_sub(r.first_submit_us.unwrap())
        })
        .collect();
    latency.sort_unstable();
    evidence["first_height_all_receipt_queries_observed_us"] = json!(observations
        .iter()
        .filter(|row| matches!(row.receipt, Some(ReceiptState::Finalized { height: 1, .. })))
        .flat_map(|row| row.receipt_query_observed_us.iter().flatten())
        .max());
    evidence["phase"] = json!(phase);
    evidence["adaptive_reads"] =
        json!(std::env::var("NOVOVM_NATIVE_ADAPTIVE_READS").as_deref() == Ok("1"));
    evidence["first_receipt_us"] = json!(observations
        .iter()
        .flat_map(|row| row.receipt_query_observed_us.iter().flatten())
        .min());
    evidence["passed"] = json!(result.is_ok());
    evidence["error"] = json!(result.as_ref().err().map(|e| format!("{e:#}")));
    evidence["counts"] = json!(counts);
    evidence["incomplete_timed_attempt_seconds"] =
        json!(timed_attempt.map(|start| start.elapsed().as_secs_f64()));
    evidence["transactions_not_receipt_query_observed_on_all_four"] =
        json!(observations.iter().filter(|row| !row.complete()).count());
    evidence["elapsed_seconds"] = json!(measured.map(|d| d.as_secs_f64()));
    evidence["successful_tps"] =
        json!(measured.map(|d| counts.successful_transactions as f64 / d.as_secs_f64()));
    evidence["business_failed_tps"] =
        json!(measured.map(|d| counts.business_failed_transactions as f64 / d.as_secs_f64()));
    evidence["latency_us"] = json!({"p95":percentile(&latency,95),"p99":percentile(&latency,99),"sample_count":latency.len(),
        "definition":"nearest-rank first native batch submission attempt to slowest of four receipt-query observations; includes bounded one-query-per-session observer and submission-window scheduling; not an internal finality timestamp"});
    evidence["timing"]=json!("first native SDK submission attempt through all unique four-node receipt-query observations; signatures, startup, APFL preparation, post-run economics and cold restart excluded");
    fs::write(
        directory.join("observations.json"),
        serde_json::to_vec(&observations)?,
    )?;
    fs::write(
        directory.join("report.json"),
        serde_json::to_vec_pretty(&evidence)?,
    )?;
    result
}

#[test]
fn native_load_query_failure_evidence_is_bounded_and_keeps_exact_request_identity() -> Result<()> {
    let mut counts = Counts::default();
    for n in 0..12_u8 {
        counts.record_query_completion(0, n as u64, [n; 32], ObjectSendState::Delivered);
    }
    counts.record_query_completion(1, 20, [20; 32], ObjectSendState::Expired);
    assert_eq!(
        counts.query_transport_recent[0].len(),
        RECENT_QUERY_COMPLETIONS
    );
    assert_eq!(
        counts.query_transport_recent[0].front().unwrap().fragment,
        [4; 32]
    );
    assert_eq!(
        counts.query_transport_recent[0].back().unwrap().fragment,
        [11; 32]
    );
    assert!(counts.query_transport_recent[2].is_empty());
    counts.last_query_response[0] = Some(QueryResponseObservation {
        elapsed_us: 21,
        sequence: 42,
        fragment: [42; 32],
    });
    counts.query_timeout = Some(QueryTimeoutObservation {
        node: 0,
        index: 1024,
        count: 128,
        sent: false,
        elapsed_us: 5_000_022,
        deadline_us: 5_000_022,
        sequence: 43,
        fragment: [43; 32],
    });
    let report = serde_json::to_value(&counts)?;
    assert_eq!(
        report["query_transport_recent"][0]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(report["query_transport_recent"][1][0]["state"], "expired");
    assert_eq!(report["last_query_response"][0]["sequence"], 42);
    assert_eq!(report["query_timeout"]["sequence"], 43);
    assert_eq!(report["query_timeout"]["fragment"], json!(vec![43; 32]));
    assert_eq!(report["query_timeout"]["sent"], false);
    assert_eq!(report["query_timeout"]["index"], 1024);
    assert_eq!(counts.successful_transactions, 0);
    Ok(())
}

#[test]
fn native_load_wallet_identity_and_percentile_contract() {
    let domain = b"novovm/controller-workload/sender/v1\0";
    assert_ne!(
        fixture_key(domain, 0).to_bytes(),
        fixture_key(domain, 256).to_bytes()
    );
    assert_eq!(percentile(&[], 95), None);
    assert_eq!(percentile(&[1, 2, 3, 4], 95), Some(4));
    assert_eq!(percentile(&(1..=100).collect::<Vec<_>>(), 95), Some(95));
    assert_eq!(percentile(&(1..=100).collect::<Vec<_>>(), 99), Some(99));
}

#[test]
fn native_load_batch_observer_requires_every_node_and_does_not_count_retries() -> Result<()> {
    let mut row = Observation {
        hash: [1; 32],
        first_submit_us: Some(0),
        receipt_query_observed_us: [None; 4],
        receipt: None,
        expected_nonce: 7,
        expected_fee: 45,
    };
    let good = ReceiptState::Finalized {
        success: true,
        nonce_after: 7,
        charged_fee: 45,
        height: 2,
        block_hash: [3; 32],
    };
    let mut counts = Counts::default();
    assert!(!observe_receipt(
        &mut row,
        0,
        0,
        ReceiptState::Received,
        1,
        &mut counts
    )?);
    for node in 0..3 {
        assert!(!observe_receipt(&mut row, node, 0, good, 2, &mut counts)?);
        assert!(!observe_receipt(&mut row, node, 0, good, 3, &mut counts)?);
    }
    assert_eq!(counts.successful_transactions, 0);
    assert!(observe_receipt(&mut row, 3, 0, good, 4, &mut counts)?);
    assert!(!observe_receipt(&mut row, 3, 0, good, 5, &mut counts)?);
    assert_eq!(counts.successful_transactions, 1);
    assert_eq!(
        row.receipt_query_observed_us,
        [Some(2), Some(2), Some(2), Some(4)]
    );
    let wrong = ReceiptState::Finalized {
        success: false,
        nonce_after: 7,
        charged_fee: 45,
        height: 2,
        block_hash: [3; 32],
    };
    assert!(observe_receipt(&mut row, 3, 0, wrong, 6, &mut counts).is_err());
    assert!(observe_receipt(&mut row, 3, 0, ReceiptState::NotRecent, 6, &mut counts).is_err());
    let mut failed = row.clone();
    failed.receipt_query_observed_us = [None; 4];
    failed.receipt = None;
    for node in 0..4 {
        assert_eq!(
            observe_receipt(&mut failed, node, 1, wrong, 7, &mut counts)?,
            node == 3
        );
    }
    assert_eq!(counts.business_failed_transactions, 1);
    assert_eq!(counts.successful_transactions, 1);
    Ok(())
}
