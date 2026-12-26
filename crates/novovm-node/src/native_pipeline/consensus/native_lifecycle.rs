//! Original-node wiring of native transport, exact-body execution and existing
//! durable consensus. This is not a second safety machine or a new executor.
//! Socket I/O is independently pollable; no ACK waits, synchronous AOEM calls,
//! body production by a fixture, or business calculation in the control loop.
use super::{
    bodies::CandidateBodies,
    message_evidence::VerifiedEvidence,
    native::{NativeChannel, PreparedMessage, ReceiveEvent},
    progress::RoundProgress,
    transport::Message,
    wire::{Hash, Phase, ValidatorSet},
};
use crate::native_pipeline::{
    business::direct_nov_fee::DirectNovFeePolicy, consensus::transport::DecodeLimits,
    pipeline::CandidatePipeline,
};
use anyhow::{ensure, Context, Result};
pub(crate) use ingress::{CheckedTransactionSource, TransactionOrigin, TransactionSource};
use novovm_network::novorudp::{object_link::NativeSendLimits, object_sender::ObjectSendState};
use novovm_protocol::native_query::{
    CandidateObservation, ProposalDispatch, ProposalProgress, SignedProposalObservation,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
pub mod probe;
mod time;

#[derive(Clone, Copy)]
pub struct DeliveryLimits {
    pub messages_per_peer: usize,
    pub bytes_per_peer: usize,
}

/// Reserve the actual largest signed control envelope, independently of the
/// larger data-body ceiling. Existing admitted controls keep their byte charge
/// until their original sender returns, so reserve both current and drain work.
fn control_reservation(
    validators: usize,
    codec: DecodeLimits,
    send: &NativeSendLimits,
) -> Result<(usize, usize)> {
    let draining = send.messages.min(send.peer_messages);
    let control_bytes = super::transport::durable_control_bound(validators, codec)?;
    let messages = 4usize
        .checked_add(draining)
        .context("control slot reserve overflow")?;
    let drain_bytes = draining
        .checked_mul(control_bytes)
        .context("control drain reserve overflow")?
        .min(send.bytes)
        .min(send.peer_bytes);
    let bytes = control_bytes
        .checked_mul(4)
        .and_then(|n| n.checked_add(drain_bytes))
        .context("control byte reserve overflow")?;
    Ok((messages, bytes))
}
// An expired ordinary attempt closes re-admission on a silent session.
// The original time exchange and transport probes still run in both directions.
#[derive(Clone, Copy)]
struct SendAttempt {
    session: [u8; 16],
    started: Instant,
}
impl SendAttempt {
    fn silent(self, session: Option<[u8; 16]>, last: Option<Instant>) -> bool {
        session == Some(self.session) && last.is_none_or(|at| at <= self.started)
    }
}

struct Delivery {
    attempt: Option<SendAttempt>,
    prepared: PreparedMessage,
    // NUAP gossip only. A partial projection never changes the wire object.
    unfinalized_commands: Vec<Hash>,
    // Only exact, live recovery replies. Weak identity cannot retain the
    // original transaction vectors after the candidate owner retires them.
    reply_source: Option<std::sync::Weak<Message>>,
    admitted: bool,
    retiring: bool,
    // Independent obligations share ONE immutable payload and send handle.
    realtime: bool,
    archive: bool,
    // Sticky resource class until this handle actually returns. Clearing an
    // obligation cannot prematurely free an auxiliary reservation.
    auxiliary: bool,
    height: u64,
}
// The exact local proposal object, at most one slot. This is an observation
// of the original send owner, not an input to retries or consensus.
struct ProposalDispatchEvidence {
    height: u64,
    round: u64,
    value: Hash,
    fragment: Hash,
    state: ProposalDispatch,
}

struct Fanout {
    prepared: PreparedMessage,
    pending: Vec<bool>,
}
struct Incoming {
    peer: usize,
    fragment: Option<Hash>,
    message: Arc<Message>,
    evidence: VerifiedEvidence,
}

/// Owns prepared messages until delivery or explicit expiry/retry. Per-peer
/// queues and native lane budgets both apply. Queue pressure retains the durable
/// outbox instead of dropping a signature. Superseded realtime obligations are
/// retired only after durable context/round advancement; decided history stays
/// available through the same owner's checked archive, not an unbounded queue.
pub struct NativeLifecycle {
    #[cfg(test)]
    time_test_offset_ms: i64,
    time_peers: Vec<time::TimePeer>,
    probe: Option<probe::ProbeState>,
    pub progress: RoundProgress,
    bodies: CandidateBodies,
    channel: NativeChannel,
    peers: Vec<Hash>,
    peer_names: BTreeMap<String, usize>,
    limits: DeliveryLimits,
    control_reserve_messages: usize,
    control_reserve_bytes: usize,
    paused: Vec<Option<SendAttempt>>,
    deliveries: Vec<VecDeque<Delivery>>,
    bytes: Vec<usize>,
    send_turn: usize,
    pending: [Option<Incoming>; 3],
    application_hints: Vec<(Hash, Arc<Message>)>,
    application_deferred: Option<(u64, u64)>,
    transactions: Vec<VecDeque<ingress::TransactionSource>>,
    client_transactions: VecDeque<ingress::TransactionSource>,
    transaction_turn: usize,
    transaction_session: Hash,
    transaction_sequence: u64,
    asset_pull: asset_pull::PullState,
    outbox: Option<Fanout>,
    round_recovery_votes: [Option<PreparedMessage>; 2],
    proposal_dispatch: Option<ProposalDispatchEvidence>,
    successor_outbox: Option<(Hash, Fanout)>,
    successor_announced: Option<Hash>,
    requested: BTreeMap<
        (Hash, Hash),
        body_pull::Request<crate::native_pipeline::execution::plan::BatchContext>,
    >,
    height: u64,
    round: u64,
    archives: Vec<recovery::ArchivePeer>,
    archive_turn: usize,
    decision_due: Option<Instant>,
    policy: DirectNovFeePolicy,
    validators: ValidatorSet,
    codec: DecodeLimits,
    frozen: bool,
    profile_last_io: Option<(Instant, Instant)>,
    pub rejected_messages: u64,
    rejections: rejection::Counts,
    pub requested_bodies: u64,
    pub served_bodies: u64,
    live_reply_encodes_saved: u64,
    pub expired_sends: u64,
    pub retired_sends: u64,
    pub archive_decisions: u64,
    pub archive_reads_started: u64,
    pub archive_cache_reused: u64,
    /// Logical early-body delivery obligations accepted, not wire/retransmit bytes.
    pub successor_body_enqueued: u64,
    pub successor_body_bytes: u64,
    pub application_references_sent: u64,
    pub application_references_received: u64,
    pub application_references_reused: u64,
    pub body_references_received: u64,
    pub body_references_reused: u64,
    pub body_reference_full_requests: u64,
}
impl NativeLifecycle {
    #[cfg(test)]
    pub(crate) fn assert_only_initial_archive_probes_for_test(&self) -> Result<()> {
        // Preparation is not permission to sign. The original recovery owner
        // does, however, ask every peer for the current decided height even
        // before a proposal. Check exact original wire identity, not just lane
        // or queue length, so votes/proposals/bodies cannot satisfy this test.
        let expected = self.channel.prepare(&Message::RequestDecision {
            context: self.progress.context(),
        })?;
        ensure!(
            self.outbox.is_none()
                && self.deliveries.iter().all(|queue| {
                    queue.len() == 1
                        && queue.iter().all(|delivery| {
                            !delivery.prepared.is_durable_control()
                                && delivery.prepared.fragment_id() == expected.fragment_id()
                        })
                }),
            "preparation emitted output other than exact initial archive probes"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn retain_control_for_deadline_test(
        &mut self,
        peer: Hash,
        message: Message,
    ) -> Result<()> {
        ensure!(
            matches!(
                &message,
                Message::Proposal { .. } | Message::Vote(_) | Message::Decision { .. }
            ),
            "deadline fixture requires control"
        );
        let peer = self
            .peers
            .iter()
            .position(|id| *id == peer)
            .context("unknown fixture peer")?;
        ensure!(self.pending[0].is_none(), "fixture control slot occupied");
        let evidence = self.channel.qualify_control_for_test(&message)?;
        self.pending[0] = Some(Incoming {
            peer,
            fragment: None,
            message: Arc::new(message),
            evidence,
        });
        Ok(())
    }

    pub fn new(
        progress: RoundProgress,
        bodies: CandidateBodies,
        channel: NativeChannel,
        validators: &ValidatorSet,
        limits: DeliveryLimits,
        policy: DirectNovFeePolicy,
        codec: DecodeLimits,
    ) -> Result<Self> {
        let send = channel.control_send_limits();
        let (control_reserve_messages, control_reserve_bytes) =
            control_reservation(validators.members().len(), codec, send)?;
        ensure!(
            (8..=4096).contains(&limits.messages_per_peer)
                && limits.messages_per_peer > control_reserve_messages
                && limits.bytes_per_peer
                    >= control_reserve_bytes
                        .checked_add(codec.message_bytes)
                        .context("delivery byte reserve overflow")?,
            "invalid native delivery budget"
        );
        progress.context().validate(validators)?;
        ensure!(
            channel.peer_count() + 1 == validators.members().len(),
            "missing native validator route"
        );
        let mut peers = Vec::new();
        let mut peer_names = BTreeMap::new();
        for peer in 0..channel.peer_count() {
            let name = channel.peer_id(peer)?;
            let validator = channel.validator_for_peer(peer)?;
            let member = validators
                .member(&validator)
                .context("unknown native validator route")?;
            ensure!(
                member.id() != progress.local_validator(),
                "native route targets local signer"
            );
            peers.push(member.id());
            peer_names.insert(name.to_owned(), peer);
        }
        ensure!(
            peers.iter().copied().collect::<BTreeSet<_>>().len() == peers.len(),
            "duplicate native validator route"
        );
        let count = peers.len();
        let height = progress.context().height;
        let round = progress.round();
        Ok(Self {
            progress,
            bodies,
            channel,
            peers,
            peer_names,
            limits,
            control_reserve_messages,
            control_reserve_bytes,
            paused: vec![None; count],
            deliveries: (0..count).map(|_| VecDeque::new()).collect(),
            bytes: vec![0; count],
            send_turn: 0,
            pending: std::array::from_fn(|_| None),
            application_hints: Vec::new(),
            application_deferred: None,
            transactions: (0..count).map(|_| VecDeque::new()).collect(),
            client_transactions: VecDeque::new(),
            transaction_turn: 0,
            transaction_session: rand::random(),
            transaction_sequence: 0,
            asset_pull: asset_pull::PullState::new(count),
            outbox: None,
            proposal_dispatch: None,
            successor_outbox: None,
            successor_announced: None,
            requested: BTreeMap::new(),
            height,
            round,
            archives: (0..count)
                .map(|_| recovery::ArchivePeer::default())
                .collect(),
            archive_turn: 0,
            decision_due: None,
            policy,
            validators: validators.clone(),
            codec,
            frozen: false,
            profile_last_io: None,
            rejected_messages: 0,
            rejections: Default::default(),
            round_recovery_votes: [None, None],
            requested_bodies: 0,
            served_bodies: 0,
            live_reply_encodes_saved: 0,
            expired_sends: 0,
            retired_sends: 0,
            probe: None,
            #[cfg(test)]
            time_test_offset_ms: 0,
            time_peers: (0..count).map(|_| time::TimePeer::default()).collect(),
            archive_decisions: 0,
            archive_reads_started: 0,
            archive_cache_reused: 0,
            successor_body_enqueued: 0,
            successor_body_bytes: 0,
            application_references_sent: 0,
            application_references_received: 0,
            application_references_reused: 0,
            body_references_received: 0,
            body_references_reused: 0,
            body_reference_full_requests: 0,
        })
    }

    pub(crate) fn registration_candidate_request(
        &self,
        body: &Message,
    ) -> Result<crate::native_pipeline::pipeline::BatchRequest> {
        super::transport::candidate_request(body, &self.bodies.policy)
    }

    pub fn offer(&mut self, body: &Arc<Message>) -> Result<bool> {
        ensure!(!self.frozen, "native lifecycle frozen");
        self.bodies.offer(body, true, &self.progress)
    }
    pub(crate) fn offer_admitted(
        &mut self,
        body: &Arc<Message>,
        admitted: &[&crate::native_pipeline::pipeline::AdmittedTransfer],
        pipeline: &CandidatePipeline,
    ) -> Result<bool> {
        ensure!(!self.frozen, "native lifecycle frozen");
        self.bodies
            .offer_admitted(body, admitted, pipeline, &self.progress)
    }
    pub(crate) fn bind_local_grants<'a>(
        &mut self,
        pipeline: &CandidatePipeline,
        lookup: impl Fn(
            &[Vec<u8>],
        ) -> Option<Vec<&'a crate::native_pipeline::pipeline::AdmittedTransfer>>,
    ) {
        self.bodies.bind_local_grants(pipeline, lookup);
    }
    pub fn executed(&self) -> u64 {
        self.bodies.executed
    }
    pub(crate) fn published_packet(
        &self,
        expected: super::statement::ParentPoint,
    ) -> Option<&crate::native_pipeline::persistence::PreparedCandidate> {
        if self.is_frozen() {
            return None;
        }
        self.progress.published_packet(expected)
    }
    pub fn rejected_execution(&self) -> u64 {
        self.bodies.rejected_execution
    }
    pub fn integer_execution(&self) -> (u64, u64) {
        (self.bodies.integer_rows, self.bodies.integer_plans)
    }
    pub fn apfl_execution_rows(&self) -> u64 {
        self.bodies.apfl_rows
    }
    pub fn pending_deliveries(&self) -> usize {
        self.deliveries.iter().map(VecDeque::len).sum()
    }
    /// Scheduling-only change token; no transaction or durable decision meaning.
    pub fn io_progress_generation(&self) -> u64 {
        self.channel.io_progress_generation()
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn network_probe_identities(&self) -> (Hash, Vec<Hash>) {
        (self.progress.local_validator(), self.peers.clone())
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_session_id(&self, peer: usize) -> Option<[u8; 16]> {
        self.channel.session_id(peer)
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_uses_bound_carrier(&self, peer: usize) -> Result<bool> {
        ensure!(peer < self.peers.len(), "not a configured validator peer");
        self.channel.peer_uses_bound_carrier(peer)
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_transport_key(&self, peer: usize) -> Result<Vec<u8>> {
        ensure!(peer < self.peers.len(), "not a configured validator peer");
        self.channel.peer_transport_key(peer)
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_last_authenticated(&self, peer: usize) -> Option<Instant> {
        self.channel.peer_last_authenticated(peer)
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_pending_deliveries(&self, peer: usize) -> Result<usize> {
        Ok(self
            .deliveries
            .get(peer)
            .context("unknown configured peer")?
            .len())
    }
    pub(crate) fn send_poll_evidence(
        &self,
    ) -> Option<novovm_network::novorudp::diagnostics::NativeLinkPollEvidenceV1> {
        self.channel.send_poll_evidence()
    }
    pub(crate) fn receive_totals(
        &self,
    ) -> Option<novovm_network::novorudp::diagnostics::NativeReceiveTotalsV1> {
        self.channel.receive_totals()
    }
    pub fn is_frozen(&self) -> bool {
        self.frozen || self.progress.is_frozen() || self.bodies.is_frozen()
    }

    /// Only framed I/O and delivery ownership. Even while assembly/execution
    /// waits on a body or durable storage, sessions/ACK/repair keep progressing.
    pub fn poll_io(&mut self, wall_ms: u64, now: Instant) -> Result<()> {
        ensure!(!self.is_frozen(), "native lifecycle frozen");
        use crate::native_pipeline::profile::{self, Phase};
        let start = profile::mark();
        if let Some((previous_start, previous_end)) = self.profile_last_io {
            let height = self.progress.context().height;
            profile::work_interval(
                Phase::NativeIoPeriod,
                Some(previous_start),
                start,
                height,
                None,
                None,
            );
            profile::work_interval(
                Phase::NativeIoGap,
                Some(previous_end),
                start,
                height,
                None,
                None,
            );
        }
        let result = self.io_inner(wall_ms, now);
        if let (Some(start), Some(end)) = (start, profile::mark()) {
            self.profile_last_io = Some((start, end));
        }
        if result.is_err() {
            self.frozen = true;
        }
        result
    }
    /// A NOVONET route change keeps the same lifecycle, journal and immutable
    /// delivery obligations. Authentication failure leaves the old route intact.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn peer_application_session_id(&self, peer: usize) -> Option<[u8; 16]> {
        self.channel.application_session_id(peer)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn set_recovery_authority_v1(
        &mut self,
        keys: std::collections::BTreeSet<Vec<u8>>,
        authority: novovm_network::novorudp::endpoint::NativeRecoveryAuthorityV1,
    ) -> Result<()> {
        self.channel.set_recovery_authority_v1(keys, authority)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn adopt_bound_carrier_if_needed(
        &mut self,
        peer: usize,
        replacement: novovm_network::novorudp::endpoint::NativeEndpoint,
        now: Instant,
        fallback_after: std::time::Duration,
        continuity: Option<novovm_network::bound_session::AuthenticatedObjectContinuityV1>,
    ) -> Result<bool> {
        ensure!(!self.is_frozen(), "native lifecycle frozen");
        let session = self.peer_session_id(peer);
        let bound = session.is_some() && self.peer_uses_bound_carrier(peer)?;
        if !allows_carrier_handoff(
            session,
            bound,
            self.peer_last_authenticated(peer),
            now,
            fallback_after,
        ) {
            return Ok(false);
        }
        // Both transports advance through this exclusive owner. There is no
        // reactor poll between the health check and the session mutation.
        if let Some(proof) = continuity {
            self.channel
                .resume_bound_carrier_v1(peer, proof, replacement, now)?;
            return Ok(true);
        }
        let report = self
            .channel
            .replace_bound_carrier_v1(peer, replacement, now)?;
        let result = self.accept_io_report(report, now);
        if result.is_err() {
            self.frozen = true;
        }
        result.map(|()| true)
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn observe_configured_udp_v1(
        &mut self,
    ) -> Result<novovm_network::novorudp::endpoint::ConfiguredUdpObservationsV1> {
        self.channel.observe_configured_udp_v1()
    }

    #[cfg(feature = "iroh-transport")]
    pub fn request_udp_recovery_v1(
        &mut self,
        peer: usize,
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        ensure!(!self.is_frozen(), "native lifecycle frozen");
        self.channel.request_udp_recovery_v1(peer, wall_ms, now)
    }
    fn io_inner(&mut self, wall_ms: u64, now: Instant) -> Result<()> {
        self.expire_network_probe(now);
        let report = self.channel.poll_io(wall_ms, now, 64)?;
        self.accept_io_report(report, now)
    }
    pub(crate) fn proposal_progress(&self) -> ProposalProgress {
        self.progress.proposal_progress()
    }

    pub(crate) fn consensus_diagnostic(&self, now: Instant) -> serde_json::Value {
        use crate::native_pipeline::service::rpc::hex;
        use serde_json::json;

        const PEER_LIMIT: usize = 16;
        let indices = self.channel.peer_indices();
        let peer_count = indices.len();
        let peers: Vec<_> = indices.into_iter().take(PEER_LIMIT).map(|peer| {
            let row = json!({
                "validator": self.channel.validator_for_peer(peer).ok().as_ref().map(|id| hex(id)),
                "session_established": self.channel.session_id(peer).is_some()
            });
            #[cfg(feature = "iroh-transport")]
            let row = {
                use novovm_network::novorudp::carrier::NativeRoute;
                let mut row = row;
                row["current_route"] = match self.channel.peer_route(peer).ok() {
                    Some(NativeRoute::Udp(address)) => json!({"kind": "udp", "endpoint": address}),
                    Some(NativeRoute::Carrier(_)) => json!({"kind": "bound_carrier"}),
                    None => serde_json::Value::Null,
                };
                row["last_authenticated_age_us"] = json!(self.channel.peer_last_authenticated(peer)
                    .map(|at| now.saturating_duration_since(at).as_micros() as u64));
                row
            };
            row
        }).collect();
        json!({
            "local_progress": self.progress.consensus_diagnostic(now),
            "configured_peers": peers,
            "live_reply_encodes_saved": self.live_reply_encodes_saved,
            "rejections": self.rejections.snapshot(self.rejected_messages),
            "omitted_peers": peer_count.saturating_sub(PEER_LIMIT),
            "recovery_vote_fragments": {
                "prevote": self.round_recovery_votes[0].as_ref().map(|vote| hex(&vote.fragment_id())),
                "precommit": self.round_recovery_votes[1].as_ref().map(|vote| hex(&vote.fragment_id()))
            }
        })
    }

    pub(crate) fn current_local_proposal(
        &self,
        hash: Hash,
    ) -> Result<Option<CandidateObservation>> {
        self.progress
            .current_local_candidate(hash, &self.bodies)
            .map(|(value, body_id, proposal)| {
                let signed_proposal = if let Some(proposal) = proposal {
                    let dispatch = self
                        .proposal_dispatch
                        .as_ref()
                        .filter(|record| {
                            record.height == proposal.context.height
                                && record.round == proposal.round
                                && record.value == proposal.value
                        })
                        .map_or(ProposalDispatch::Unobserved, |record| record.state);
                    Some(SignedProposalObservation {
                        proposer: proposal.proposer_id,
                        wire: super::wire::encode_proposal(proposal)?,
                        dispatch,
                    })
                } else {
                    None
                };
                Ok(CandidateObservation {
                    value,
                    body_id,
                    signed_proposal,
                })
            })
            .transpose()
    }

    fn accept_io_report(
        &mut self,
        report: novovm_network::novorudp::object_link::NativeLinkPoll,
        now: Instant,
    ) -> Result<()> {
        self.retire_network_time(now);
        if report.rejected != 0 {
            self.rejections.link(
                &mut self.rejected_messages,
                report.rejected as u64,
                report.rejection_reasons,
            );
        }
        if let Some(record) = self.proposal_dispatch.as_mut().filter(|record| {
            report.observed_initial_send == Some(record.fragment)
                && record.state != ProposalDispatch::Delivered
        }) {
            record.state = ProposalDispatch::Sent;
        }
        for completed in report.completed {
            if self.complete_network_time(&completed) {
                continue;
            }
            if self.complete_network_probe(&completed, now) {
                continue;
            }
            let queue = self
                .deliveries
                .get_mut(completed.peer)
                .context("completion peer out of range")?;
            let index = queue
                .iter()
                .position(|d| d.prepared.fragment_id() == completed.body.id())
                .context("native completion lost its retained input")?;
            ensure!(queue[index].admitted, "completion without native admission");
            let delivery = &queue[index];
            if completed.state == ObjectSendState::Delivered {
                if let Some(record) = self
                    .proposal_dispatch
                    .as_mut()
                    .filter(|record| record.fragment == completed.body.id())
                {
                    record.state = ProposalDispatch::Delivered;
                }
            }
            crate::native_pipeline::profile::traffic::completed(
                &completed,
                delivery.prepared.height().unwrap_or(0),
                delivery.prepared.traffic_payload,
                u8::from(delivery.realtime) | (u8::from(delivery.archive) << 1),
            );
            // Even superseded traffic can expire during an outage. Replacing
            // its queue entry must not restart a full repair budget every round.
            if completed.state == ObjectSendState::Expired {
                let peer = completed.peer;
                if let Some(attempt) = queue[index].attempt.take() {
                    if attempt.silent(
                        self.channel.session_id(peer),
                        self.channel.peer_last_authenticated(peer),
                    ) {
                        self.paused[peer] = Some(attempt);
                    }
                }
            }
            if queue[index].retiring {
                let done = queue.remove(index).expect("retired delivery");
                self.bytes[completed.peer] -= done.prepared.byte_len();
                crate::native_pipeline::profile::delivery_event(
                    match completed.state {
                        ObjectSendState::Delivered => "retired_drained_delivered",
                        ObjectSendState::Expired => "retired_drained_expired",
                        ObjectSendState::SessionReplaced => "retired_session_replaced",
                        ObjectSendState::Cancelled => "retired_cancelled",
                        ObjectSendState::Sending => {
                            anyhow::bail!("nonterminal retirement completion")
                        }
                    },
                    done.prepared.height().unwrap_or(0),
                    self.peers[completed.peer],
                    done.prepared.fragment_id(),
                    0,
                );
                continue;
            }
            match completed.state {
                ObjectSendState::Delivered => {
                    let done = queue.remove(index).expect("completed delivery");
                    if done.realtime && done.prepared.height().is_none() {
                        body_pull::confirm_request(
                            &mut self.requested,
                            self.peers[completed.peer],
                            done.prepared.fragment_id(),
                        );
                    }
                    self.bytes[completed.peer] -= done.prepared.byte_len();
                    crate::native_pipeline::profile::delivery_event(
                        "delivered",
                        done.prepared.height().unwrap_or(0),
                        self.peers[completed.peer],
                        done.prepared.fragment_id(),
                        u8::from(done.realtime) | (u8::from(done.archive) << 1),
                    );
                    if done.archive {
                        self.archive_delivery_completed(
                            completed.peer,
                            done.prepared.fragment_id(),
                        );
                    }
                }
                ObjectSendState::Expired => {
                    // Retry the SAME immutable bytes. This is not a transaction
                    // retry and cannot create a new signature/nonce/decision.
                    queue[index].admitted = false;
                    self.expired_sends += 1;
                }
                ObjectSendState::Sending => anyhow::bail!("nonterminal native completion"),
                ObjectSendState::SessionReplaced => {
                    // The endpoint has authenticated the SAME configured key
                    // and confirmed the fresh secret. Retry immutable original
                    // bytes; transport replacement grants no new signing right.
                    queue[index].admitted = false;
                }
                // Explicit retirement was handled above. An unrequested
                // cancellation is not an ACK or a safe retry authorization.
                ObjectSendState::Cancelled => {
                    anyhow::bail!("validator delivery unexpectedly cancelled")
                }
            }
        }
        if self.peers.is_empty() {
            return Ok(());
        }
        for _ in 0..self.peers.len() {
            let peer = self.send_turn;
            self.send_turn = (peer + 1) % self.peers.len();
            // One pending attempt per native lane. A full BODY lane must not
            // block a control message queued behind it for this same peer.
            let mut attempted = [false; 3];
            let probe_object = self
                .probe
                .as_ref()
                .and_then(|state| state.object_for_peer(peer));
            let session = self.channel.session_id(peer);
            let paused = self.paused[peer].is_some_and(|attempt| {
                attempt.silent(session, self.channel.peer_last_authenticated(peer))
            });
            if !paused {
                self.paused[peer] = None;
            }
            let regular_control_due = !paused
                && probe_object.is_some()
                && self.deliveries[peer].iter().any(|delivery| {
                    !delivery.admitted
                        && !delivery.retiring
                        && delivery.prepared.lane() == 0
                        && Some(delivery.prepared.fragment_id()) != probe_object
                        && self.time_peers[peer]
                            .send_window(delivery.prepared.fragment_id())
                            .is_none_or(|(not_before, _)| now >= not_before)
                });
            for delivery in self.deliveries[peer]
                .iter_mut()
                .filter(|d| !d.admitted && !d.retiring)
            {
                let lane = delivery.prepared.lane();
                if regular_control_due && Some(delivery.prepared.fragment_id()) == probe_object {
                    continue;
                }
                if attempted[lane] {
                    continue;
                }
                let time_window =
                    self.time_peers[peer].send_window(delivery.prepared.fragment_id());
                let ordinary =
                    time_window.is_none() && Some(delivery.prepared.fragment_id()) != probe_object;
                if paused && ordinary {
                    continue;
                }
                if time_window.is_some_and(|(not_before, _)| now < not_before) {
                    continue;
                }
                attempted[lane] = true;
                let admitted = if let Some(deadline) = self
                    .probe
                    .as_ref()
                    .and_then(|state| state.deadline(delivery.prepared.fragment_id()))
                    .or(time_window.map(|(_, deadline)| deadline))
                {
                    self.channel
                        .try_send_probe(peer, &delivery.prepared, now, deadline)?
                } else {
                    self.channel.try_send(peer, &delivery.prepared, now)?
                };
                if admitted {
                    delivery.attempt = session.filter(|_| ordinary).map(|session| SendAttempt {
                        session,
                        started: now,
                    });
                    delivery.admitted = true;
                    if let Some(record) = self.proposal_dispatch.as_mut().filter(|record| {
                        record.fragment == delivery.prepared.fragment_id()
                            && record.state == ProposalDispatch::Prepared
                    }) {
                        record.state = ProposalDispatch::Admitted;
                    }
                    if time_window.is_some() {
                        self.time_peers[peer].note_admission(delivery.prepared.fragment_id(), now);
                    }
                    if let Some(probe) = &mut self.probe {
                        probe.admitted(
                            delivery.prepared.fragment_id(),
                            self.channel.probe_transport(peer),
                            self.peers[peer],
                        );
                    }
                    self.channel.note_send_admission();
                    crate::native_pipeline::profile::delivery_event(
                        "admitted",
                        delivery.prepared.height().unwrap_or(0),
                        self.peers[peer],
                        delivery.prepared.fragment_id(),
                        u8::from(delivery.realtime) | (u8::from(delivery.archive) << 1),
                    );
                }
                if attempted.iter().all(|attempt| *attempt) {
                    break;
                }
            }
        }
        Ok(())
    }

    fn fits(&self, peer: usize, prepared: &PreparedMessage, archive: bool) -> bool {
        if let Some(existing) = self.deliveries[peer]
            .iter()
            .find(|d| d.prepared.fragment_id() == prepared.fragment_id())
        {
            if existing.retiring {
                return false;
            }
            // An existing body already consumes auxiliary capacity. Only a
            // realtime durable control newly acquiring archive responsibility
            // moves out of the reserved control class. Check BEFORE mutation.
            return !archive || existing.auxiliary || self.fits_auxiliary(peer, prepared);
        }
        if self.deliveries[peer].len() >= self.limits.messages_per_peer
            || prepared.byte_len() > self.limits.bytes_per_peer.saturating_sub(self.bytes[peer])
        {
            return false;
        }
        if !archive && prepared.is_durable_control() {
            return true;
        }
        self.fits_auxiliary(peer, prepared)
    }

    fn fits_auxiliary(&self, peer: usize, prepared: &PreparedMessage) -> bool {
        // Preserve the current proposal/prevote/precommit/decision PLUS all
        // possible old admitted control handles draining on the original lane.
        // Multiple advances cannot grow that drain beyond the lane admission
        // bound; unsent obsolete controls are removed immediately. Do not free
        // bytes early, enlarge the peer budget, or let archive traffic consume
        // the space required to fan out a new durable outbox to healthy peers.
        let mut auxiliary_count = 0;
        let mut auxiliary_bytes = 0usize;
        for delivery in &self.deliveries[peer] {
            if delivery.auxiliary {
                auxiliary_count += 1;
                auxiliary_bytes += delivery.prepared.byte_len();
            }
        }
        auxiliary_count < self.limits.messages_per_peer - self.control_reserve_messages
            && prepared.byte_len()
                <= self
                    .limits
                    .bytes_per_peer
                    .saturating_sub(self.control_reserve_bytes)
                    .saturating_sub(auxiliary_bytes)
    }
    // A fallback owns the pull before we release the old queue entry.
    // A transport handle, archive obligation or typed successor must drain
    // independently. Only a still-local ordinary request can be withdrawn.
    fn own_body_pull(&mut self, peer: usize, id: Hash, fragment: Hash) {
        self.requested.insert(
            (self.peers[peer], id),
            body_pull::Request::Awaiting(fragment),
        );
        for (other, queue) in self.deliveries.iter_mut().enumerate() {
            if other == peer || self.requested.contains_key(&(self.peers[other], id)) {
                continue;
            }
            if let Some(index) = queue.iter().position(|d| {
                !d.admitted
                    && !d.retiring
                    && !d.archive
                    && d.realtime
                    && d.prepared.height().is_none()
                    && d.prepared.fragment_id() == fragment
            }) {
                let old = queue.remove(index).expect("queued body request");
                self.bytes[other] -= old.prepared.byte_len();
                self.retired_sends += 1;
                crate::native_pipeline::profile::delivery_event(
                    "retired",
                    0,
                    self.peers[other],
                    fragment,
                    0,
                );
            }
        }
    }

    fn enqueue(&mut self, peer: usize, prepared: PreparedMessage) -> bool {
        self.enqueue_kind(peer, prepared, false)
    }
    fn enqueue_kind(&mut self, peer: usize, prepared: PreparedMessage, archive: bool) -> bool {
        if !self.fits(peer, &prepared, archive) {
            if archive {
                crate::native_pipeline::profile::delivery_event(
                    "recovery_backpressure",
                    prepared.height().unwrap_or(0),
                    self.peers[peer],
                    prepared.fragment_id(),
                    2,
                );
            }
            return false;
        }
        let id = prepared.fragment_id();
        let height = prepared.height().unwrap_or(0);
        let purposes;
        if let Some(existing) = self.deliveries[peer]
            .iter_mut()
            .find(|d| d.prepared.fragment_id() == prepared.fragment_id())
        {
            existing.archive |= archive;
            existing.realtime |= !archive;
            existing.auxiliary |= archive;
            purposes = u8::from(existing.realtime) | (u8::from(existing.archive) << 1);
        } else {
            self.bytes[peer] += prepared.byte_len();
            let auxiliary = archive || !prepared.is_durable_control();
            self.deliveries[peer].push_back(Delivery {
                attempt: None,
                prepared,
                unfinalized_commands: Vec::new(),
                reply_source: None,
                admitted: false,
                retiring: false,
                realtime: !archive,
                archive,
                auxiliary,
                height: self.progress.context().height,
            });
            purposes = if archive { 2 } else { 1 };
        }
        crate::native_pipeline::profile::delivery_event(
            if archive {
                "recovery_owned"
            } else {
                "realtime_owned"
            },
            height,
            self.peers[peer],
            id,
            purposes,
        );
        true
    }

    /// Assembly-side poll: strict body identities, async execution completions,
    /// exact requests and original journal ACK/outbox. Never constructs a vote
    /// or invokes Host balance/fee/nonce logic. No input receipt is finality.
    pub fn poll(&mut self, pipeline: &CandidatePipeline, now: Instant) -> Result<()> {
        ensure!(!self.is_frozen(), "native lifecycle frozen");
        let result = self.poll_inner(pipeline, now);
        if result.is_err() {
            self.frozen = true;
        }
        result
    }
    fn poll_inner(&mut self, pipeline: &CandidatePipeline, now: Instant) -> Result<()> {
        self.poll_network_time()?;
        self.poll_network_probe_time(now);
        self.progress
            .poll_recovery(pipeline, &self.policy, self.codec)?;
        self.bodies
            .qualify_remote_successor(&self.progress, &self.validators)?;
        self.bodies.poll(pipeline, &mut self.progress)?;
        self.progress.poll_acknowledgements(pipeline)?;
        if self.height != self.progress.context().height || self.round != self.progress.round() {
            let height_changed = self.height != self.progress.context().height;
            self.height = self.progress.context().height;
            self.round = self.progress.round();
            self.round_recovery_votes = [None, None];
            self.requested.retain(|_, claim| {
                height_changed
                    && claim
                        .claim()
                        .is_some_and(|context| context.height >= self.height)
            });
            // Genuine local advance postpones archive discovery. Do not read
            // old candidates on every healthy fast-path height just because
            // peers' latest context announcements are still in flight.
            self.decision_due = Some(
                now.checked_add(Duration::from_millis(250))
                    .context("request deadline overflow")?,
            );
            self.retire_realtime()?;
        }
        // Reserve the application handoff before taking transport custody. It
        // neither enters RoundProgress nor participates in validator fanout.
        if self.client_transactions.len() < ingress::CLIENT_SOURCE_SLOTS {
            match self.channel.poll_application(now, 64)? {
                Some(ReceiveEvent::Message(message)) => {
                    self.client_transactions
                        .push_back(ingress::TransactionSource::Raw {
                            message: Arc::new(message.message),
                            origin: ingress::TransactionOrigin::Client,
                        })
                }
                Some(ReceiveEvent::Rejected { .. }) => self
                    .rejections
                    .record(&mut self.rejected_messages, |r| &mut r.application_receive),
                None => {}
            }
        }
        // Reserve the one bounded application handoff before completing another
        // transport object. Backpressured bodies stay owned here, not discarded
        // after transport DONE or re-generated by a testing wallet.
        for lane in 0..3 {
            // Reuse the original controller's bounded control-event turn (32).
            // A rejected/late first object must not hide an already-arrived
            // eligible proposal/QC behind the deadline. This is not an inbox
            // capacity increase: use the same single retained slot, stop on
            // backpressure, and preserve one turn for each data lane.
            let turns = if lane == 0 { 32 } else { 1 };
            for _ in 0..turns {
                if self.pending[lane].is_none() {
                    match self.channel.poll_receive_lane(lane, now, 64)? {
                        Some(ReceiveEvent::Message(message)) => {
                            if matches!(&message.message, Message::AssetBodyReference { .. }) {
                                self.body_references_received += 1;
                            }
                            let peer = *self
                                .peer_names
                                .get(&message.peer)
                                .context("unmapped authenticated peer")?;
                            if let Message::NetworkProbe(probe) = &message.message {
                                self.receive_network_probe(peer, probe, message.fragment_id, now);
                                continue;
                            }
                            if let Message::NetworkTime(time) = &message.message {
                                if self.receive_network_time(peer, time).is_err() {
                                    self.rejections.record(&mut self.rejected_messages, |r| {
                                        &mut r.network_time
                                    });
                                }
                                continue;
                            }
                            let height = match &message.message {
                                Message::Proposal { proposal, .. }
                                | Message::Decision { proposal, .. } => proposal.context.height,
                                Message::Vote(vote) => vote.context.height,
                                Message::FarRoundWitness(votes) => {
                                    votes.first().map_or(0, |vote| vote.context.height)
                                }
                                Message::RequestDecision { context } => context.height,
                                Message::Body { context, .. }
                                | Message::ApflBody { context, .. }
                                | Message::AssetBody { context, .. }
                                | Message::ApplicationBodyReference { context, .. }
                                | Message::AssetBodyReference { context, .. } => context.height,
                                _ => 0,
                            };
                            crate::native_pipeline::profile::delivery_event(
                                "received",
                                height,
                                self.peers[peer],
                                message.fragment_id,
                                0,
                            );
                            self.pending[lane] = Some(Incoming {
                                peer,
                                fragment: Some(message.fragment_id),
                                message: Arc::new(message.message),
                                evidence: message.evidence,
                            });
                        }
                        Some(ReceiveEvent::Rejected { .. }) => {
                            self.rejections
                                .record(&mut self.rejected_messages, |r| &mut r.peer_receive);
                            continue;
                        }
                        None => break,
                    }
                }
                if let Some(received) = self.pending[lane].take() {
                    let peer = received.peer;
                    match received.message.as_ref() {
                        // Release the lane now. RPC can use the locator only
                        // after its verified offer becomes active. A miss
                        // leaves the original full-body recovery path intact.
                        Message::ApplicationBodyReference { .. } => {
                            if self.application_hints_enabled() {
                                self.retain_application_hint(self.peers[peer], received.message);
                            }
                        }
                        Message::AssetBodyReference { .. } => self.pending[lane] = Some(received),
                        Message::AssetBody { context, .. }
                            if context.height > self.progress.context().height =>
                        {
                            // Optional future input must never monopolize the
                            // sole body handoff and block its own parent. The
                            // original bounded body owner either takes one
                            // future input or declines it. Real proposal/body
                            // recovery remains available if optional capacity
                            // was unavailable; no finality obligation is lost.
                            match self.bodies.offer_remote_successor(
                                &received.message,
                                self.peers[peer],
                                pipeline,
                                &self.progress,
                                &self.validators,
                            ) {
                                Ok(true) => {
                                    let id = super::transport::candidate_body_id(
                                        &received.message,
                                        self.codec,
                                    )?;
                                    self.requested.remove(&(self.peers[peer], id));
                                }
                                Ok(false) => {
                                    self.rejections.record(&mut self.rejected_messages, |r| {
                                        &mut r.future_declined
                                    })
                                }
                                Err(_) => self
                                    .rejections
                                    .record(&mut self.rejected_messages, |r| &mut r.future_invalid),
                            }
                        }
                        Message::Body { .. }
                        | Message::ApflBody { .. }
                        | Message::AssetBody { .. } => {
                            let requested = if let Message::AssetBody { context, .. } =
                                received.message.as_ref()
                            {
                                self.requested.iter().find_map(|((source, id), claim)| {
                                    (*source == self.peers[peer] && claim.claim() == Some(*context))
                                        .then_some(*id)
                                })
                            } else {
                                None
                            };
                            let requested = requested.filter(|id| {
                                super::transport::candidate_body_id(&received.message, self.codec)
                                    .ok()
                                    == Some(*id)
                            });
                            let result = if requested.is_some() {
                                self.bodies
                                    .offer_requested_asset(&received.message, &self.progress)
                            } else {
                                self.bodies.offer(&received.message, false, &self.progress)
                            };
                            match result {
                                Ok(true) => {
                                    if let Some(id) = requested {
                                        self.requested.remove(&(self.peers[peer], id));
                                    }
                                }
                                Ok(false) => self.pending[lane] = Some(received),
                                Err(_) => self
                                    .rejections
                                    .record(&mut self.rejected_messages, |r| &mut r.body_admission),
                            }
                        }
                        Message::RequestBody { body_id } => {
                            // A slow requester's reply cannot occupy the shared
                            // evidence slot and hide healthy proposals/votes.
                            // Coalesce its idempotent exact hint per peer; the
                            // original body remains owned by live/archive state.
                            self.remember_body_request(peer, *body_id);
                        }
                        Message::RequestDecision { context } => {
                            self.request_archive(peer, *context)?;
                        }
                        Message::PullPendingAssets { session } => {
                            if self.channel.session_id(peer) == Some(*session) {
                                self.asset_pull.peers[peer].remember(*session, now);
                            } else {
                                self.rejections
                                    .record(&mut self.rejected_messages, |r| &mut r.pull_session);
                            }
                        }
                        Message::Proposal { .. }
                        | Message::Vote(_)
                        | Message::Decision { .. }
                        | Message::FarRoundWitness(_) => {
                            let result = self.progress.receive_verified(
                                self.peers[peer],
                                &received.message,
                                received.evidence,
                            );
                            if result.is_err() {
                                self.rejections.record(&mut self.rejected_messages, |r| {
                                    match received.message.as_ref() {
                                        Message::Proposal { .. } => &mut r.proposal,
                                        Message::Vote(_) => &mut r.vote,
                                        Message::Decision { .. } => &mut r.decision,
                                        _ => &mut r.far_round_witness,
                                    }
                                });
                            }
                            if let (Message::Vote(vote), Some(fragment)) =
                                (received.message.as_ref(), received.fragment)
                            {
                                let event = match result {
                                    Ok(admission) => admission.map(|value| value.delivery_event()),
                                    Err(_) => Some(self.progress.vote_rejection_event(vote)),
                                };
                                if let Some(event) = event {
                                    crate::native_pipeline::profile::delivery_event(
                                        event,
                                        vote.context.height,
                                        self.peers[peer],
                                        fragment,
                                        0,
                                    );
                                }
                            }
                        }
                        Message::Transactions { .. }
                        | Message::ApflTransactions { .. }
                        | Message::AssetTransactions { .. } => {
                            // Native DONE means bounded custody, never signature admission.
                            // RPC consumes these originals via the resident auth owner.
                            if self.transactions[peer].len() < 2 {
                                self.transactions[peer].push_back(
                                    ingress::TransactionSource::Raw {
                                        message: received.message,
                                        origin: ingress::TransactionOrigin::Peer(peer),
                                    },
                                );
                            } else {
                                self.pending[lane] = Some(received);
                            }
                        }
                        // Unsupported optional announcement/credit extensions
                        // are not another consensus or execution entrance.
                        _ => self
                            .rejections
                            .record(&mut self.rejected_messages, |r| &mut r.unsupported),
                    }
                }
                if self.pending[lane].is_some() {
                    break;
                }
            }
        }
        // ACK/context first, then the bounded native ingress above, then ready
        // evidence and deadlines. A control message already in custody must
        // not lose to the timeout of the same poll and force an avoidable round.
        self.progress.poll_after_receive(pipeline, now)?;
        if let Some(message) = self.progress.pending_message() {
            if self.outbox.is_none() {
                let prepared = self.channel.prepare(message)?;
                if let Message::Proposal { proposal, .. } = message {
                    let fragment = prepared.fragment_id();
                    if self
                        .proposal_dispatch
                        .as_ref()
                        .is_none_or(|record| record.fragment != fragment)
                    {
                        self.channel.observe_initial_send(fragment);
                        self.proposal_dispatch = Some(ProposalDispatchEvidence {
                            height: proposal.context.height,
                            round: proposal.round,
                            value: proposal.value,
                            fragment,
                            state: ProposalDispatch::Prepared,
                        });
                    }
                }
                self.outbox = Some(Fanout {
                    prepared,
                    pending: vec![true; self.peers.len()],
                });
            }
            let mut fanout = self.outbox.take().expect("prepared outbox");
            for peer in 0..self.peers.len() {
                if fanout.pending[peer] && self.enqueue(peer, fanout.prepared.clone()) {
                    fanout.pending[peer] = false;
                }
            }
            if fanout.pending.iter().any(|pending| *pending) {
                self.outbox = Some(fanout);
            } else {
                self.progress.take_message();
            }
        }
        self.poll_archives(pipeline)?;
        self.poll_round_recovery_reply(now);
        let repair_due = self.request_decisions(now)?;
        let mut missing = self.bodies.requests(&self.progress);
        // Proposal and decision may demand the same peer/body in this poll.
        // One resolution turn must cover both, without suppressing other peers.
        if missing.len() > 1 {
            let mut seen = std::collections::BTreeSet::new();
            missing.retain(|entry| seen.insert(*entry));
        }
        self.requested
            .retain(|key, claim| claim.claim().is_some() || missing.contains(key));
        if !missing.is_empty() {
            let parent = self.progress.context();
            let pulls = body_pull::schedule(
                &missing,
                &mut self.requested,
                repair_due,
                |owner, fragment| {
                    self.peers
                        .iter()
                        .position(|p| *p == owner)
                        .is_some_and(|peer| {
                            self.channel.session_id(peer).is_some()
                                && self.deliveries[peer].iter().any(|d| {
                                    d.admitted
                                        && d.realtime
                                        && !d.retiring
                                        && d.prepared.fragment_id() == fragment
                                })
                        })
                },
                |owner| {
                    let peer = self.peers.iter().position(|p| *p == owner)?;
                    self.channel.recovery_progress(peer, now, &parent)
                },
            );
            for (id, sources) in pulls {
                if sources
                    .iter()
                    .any(|source| self.defer_application_request(*source, id))
                {
                    continue;
                }
                let request = self
                    .channel
                    .prepare(&Message::RequestBody { body_id: id })?;
                for source in sources {
                    let Some(peer) = self.peers.iter().position(|p| *p == source) else {
                        continue;
                    };
                    if self.deliveries[peer].iter().any(|d| {
                        !d.retiring
                            && d.realtime
                            && d.prepared.fragment_id() == request.fragment_id()
                    }) {
                        // Already owned by this exact transport queue. Keep
                        // the repair cursor without accounting a new send.
                        self.own_body_pull(peer, id, request.fragment_id());
                        break;
                    }
                    if self.enqueue(peer, request.clone()) {
                        self.own_body_pull(peer, id, request.fragment_id());
                        self.requested_bodies += 1;
                        break;
                    }
                }
            }
        }
        self.fanout_successor()?;
        #[cfg(test)]
        for peer in 0..self.peers.len() {
            ensure!(
                self.deliveries[peer].len() <= self.limits.messages_per_peer,
                "delivery count overflow"
            );
            ensure!(
                self.bytes[peer] <= self.limits.bytes_per_peer,
                "delivery byte overflow"
            );
            ensure!(
                self.archives[peer].charge() <= self.codec.message_bytes.saturating_mul(2),
                "archive cache overflow"
            );
        }
        Ok(())
    }
}

mod application_reference;
mod asset_pull;
mod body_pull;
mod ingress;
mod recovery;
mod rejection;
mod successor;
pub use successor::SuccessorSelection;

#[cfg(test)]
mod archive_delivery_tests;

#[cfg(feature = "iroh-transport")]
/// Keep an authenticated UDP session that is still inside the existing
/// fallback health window, even if a carrier has completed its own handshake.
fn allows_carrier_handoff(
    session: Option<[u8; 16]>,
    bound: bool,
    last_authenticated: Option<Instant>,
    now: Instant,
    fallback_after: std::time::Duration,
) -> bool {
    session.is_none()
        || bound
        || last_authenticated
            .is_none_or(|last| now.saturating_duration_since(last) >= fallback_after)
}

#[cfg(all(test, feature = "iroh-transport"))]
#[test]
fn rejects_late_fallback_after_native_authentication() {
    let now = Instant::now();
    let window = std::time::Duration::from_millis(100);
    let udp = Some([1; 16]);
    assert!(!allows_carrier_handoff(udp, false, Some(now), now, window));
    let stale = now - window;
    assert!(allows_carrier_handoff(udp, false, Some(stale), now, window));
    assert!(allows_carrier_handoff(None, false, None, now, window));
    assert!(allows_carrier_handoff(
        Some([2; 16]),
        true,
        Some(now),
        now,
        window
    ));
}
#[test]
fn silent_expiry_waits_for_authenticated_progress_or_a_new_session() {
    let started = Instant::now();
    let attempt = SendAttempt {
        session: [1; 16],
        started,
    };
    let same = Some(attempt.session);
    assert!(attempt.silent(same, None));
    assert!(attempt.silent(same, Some(started)));
    assert!(attempt.silent(same, started.checked_sub(std::time::Duration::from_secs(1))));
    assert!(!attempt.silent(same, Some(started + std::time::Duration::from_nanos(1))));
    assert!(!attempt.silent(Some([2; 16]), Some(started)));
}
