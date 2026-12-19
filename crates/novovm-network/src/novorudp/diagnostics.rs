//! Opt-in, bounded local evidence. No payloads, addresses, identity keys, IO
//! on the polling path or changes to transport acceptance/retry decisions.
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, sync::Mutex, time::Instant};
pub(crate) mod ack_trace;
mod relay;
pub use relay::{NativeRelayEvidenceV1, NativeRelayRouteEvidenceV1};
#[cfg(windows)]
pub(crate) mod windows_batch;

// Same poll owner's cumulative costs; no per-packet log, tag, lock or allocation.
// Sampling at a prime interval avoids locking onto the 32/64 packet quanta.
#[derive(Clone, Copy)]
pub(crate) enum IoPhase {
    ReceivePacket,
    SocketReceive,
    ReceiveAccounting,
    EnvelopeDecode,
    SecureOpen,
    OpenAead,
    FrameDecode,
    FragmentAccept,
    AckAccept,
    Feedback,
    AckPrepare,
    SenderPoll,
    FramePrepare,
    SecureSeal,
    FrameEncode,
    SealAead,
    EnvelopeEncode,
    SocketSend,
    SocketBatchSend,
}
const IO_NAMES: [&str; 19] = [
    "receive_packet",
    "socket_receive",
    "receive_accounting",
    "envelope_decode",
    "secure_open",
    "open_aead",
    "frame_decode",
    "fragment_accept",
    "ack_accept",
    "feedback",
    "ack_prepare",
    "sender_poll",
    "frame_prepare",
    "secure_seal",
    "frame_encode",
    "seal_aead",
    "envelope_encode",
    "socket_send",
    "socket_batch_send",
];
#[derive(Clone, Copy, Default, Serialize)]
struct IoCost {
    calls: u64,
    samples: u64,
    sampled_ns: u64,
    max_sample_ns: u64,
}
thread_local! {
    static IO_COSTS: std::cell::RefCell<[IoCost; 19]> = const {
        std::cell::RefCell::new([IoCost { calls: 0, samples: 0, sampled_ns: 0, max_sample_ns: 0 }; 19])
    };
}
pub fn io_cost_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("NOVOVM_PROFILE_NATIVE_IO").ok().as_deref() == Some("1"))
}

/// Packet count and actual encoded bytes. Refusal events measure attempted
/// bytes, never completed writes; repeated blocked attempts remain distinct.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct PacketBytes {
    pub packets: u64,
    pub bytes: u64,
}
impl PacketBytes {
    pub(crate) fn record(&mut self, bytes: usize) {
        self.packets = self.packets.saturating_add(1);
        self.bytes = self.bytes.saturating_add(bytes as u64);
    }
}
const TRAFFIC_NAMES: [&str; 14] = [
    "wire_sent",
    "wire_received",
    "send_would_block",
    "send_budget_deferred",
    "sealed_sent",
    "authenticated_received",
    "initial_sent",
    "repair_sent",
    "probe_sent",
    "fragment_accepted",
    "fragment_duplicate",
    "fragment_history",
    "fragment_backpressure",
    "fragment_rejected",
];
#[derive(Clone, Copy)]
pub(crate) enum Traffic {
    WireSent,
    WireReceived,
    SendWouldBlock,
    SendBudgetDeferred,
    SealedSent,
    AuthenticatedReceived,
    InitialSent,
    RepairSent,
    ProbeSent,
    FragmentAccepted,
    FragmentDuplicate,
    FragmentHistory,
    FragmentBackpressure,
    FragmentRejected,
}
#[derive(Clone, Copy, Default)]
struct StreamTraffic {
    stream: u64,
    // Data / Repair / ACK / other. No Host stream or business policy here.
    counts: [[PacketBytes; 4]; 14],
}
#[derive(Clone, Default)]
struct IoTraffic {
    streams: [Option<StreamTraffic>; 16],
    overflow: StreamTraffic,
}
impl IoTraffic {
    fn record(&mut self, event: Traffic, stream: u64, kind: usize, bytes: usize) {
        let slot = self
            .streams
            .iter()
            .position(|s| s.is_some_and(|s| s.stream == stream))
            .or_else(|| self.streams.iter().position(Option::is_none));
        let s = match slot {
            Some(i) => self.streams[i].get_or_insert_with(|| StreamTraffic {
                stream,
                ..Default::default()
            }),
            None => &mut self.overflow,
        };
        s.counts[event as usize][kind].record(bytes);
    }
    fn snapshot(&self) -> serde_json::Value {
        let view = |s: &StreamTraffic| {
            let events: std::collections::BTreeMap<_, _> =
                TRAFFIC_NAMES.iter().zip(s.counts.iter()).collect();
            serde_json::json!({"stream":s.stream,"events":events})
        };
        serde_json::json!({"scope":"current thread; wire_sent/received and blocked are immediate UDP only; sealed/authenticated include bound carriers; bytes include secure envelope, exclude IP/UDP headers; blocked/deferred bytes are attempts, NOT sent bytes; stages overlap, do not sum stages",
            "kinds":["data","repair","ack","other"],
            "streams":self.streams.iter().flatten().map(view).collect::<Vec<_>>(),
            "overflow":view(&self.overflow)})
    }
}
thread_local! {
    static IO_TRAFFIC: std::cell::RefCell<IoTraffic> = std::cell::RefCell::new(IoTraffic::default());
}
pub(crate) fn traffic(event: Traffic, stream: u64, kind: usize, bytes: usize) {
    if io_cost_enabled() {
        IO_TRAFFIC.with(|t| t.borrow_mut().record(event, stream, kind, bytes));
    }
}
pub(crate) fn frame_traffic(
    event: Traffic,
    frame: &super::frame::NovoRudpTransportFrameV0,
    bytes: usize,
) {
    use super::frame::NovoRudpTransportFrameKindV0 as Kind;
    let kind = match frame.kind {
        Kind::Data => 0,
        Kind::Repair => 1,
        Kind::Ack => 2,
        _ => 3,
    };
    traffic(event, frame.stream_id, kind, bytes);
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct NativeObjectTraffic {
    pub initial: PacketBytes,
    pub repair: PacketBytes,
    pub probe: PacketBytes,
}

#[test]
fn traffic_totals_keep_stages_separate_and_bound_unknown_streams() {
    let mut t = IoTraffic::default();
    t.record(Traffic::WireSent, 0, 3, 1200);
    t.record(Traffic::SendWouldBlock, 0, 3, 1200);
    t.record(Traffic::SealedSent, 1, 0, 1200);
    t.record(Traffic::FragmentAccepted, 1, 1, 1190);
    t.record(Traffic::FragmentDuplicate, 1, 1, 1190);
    t.record(Traffic::FragmentHistory, 1, 0, 1180);
    for stream in 2..100 {
        t.record(Traffic::AuthenticatedReceived, stream, 2, 220);
    }
    assert_eq!(t.streams.iter().flatten().count(), 16);
    assert_eq!(
        t.streams[0].unwrap().counts[Traffic::WireSent as usize][3].packets,
        1
    );
    assert_eq!(
        t.streams[1].unwrap().counts[Traffic::FragmentAccepted as usize][1].bytes,
        1190
    );
    assert_eq!(
        t.overflow.counts[Traffic::AuthenticatedReceived as usize][2].packets,
        84
    );
    assert_eq!(
        t.overflow.counts[Traffic::AuthenticatedReceived as usize][2].bytes,
        84 * 220
    );
}
pub(crate) struct IoSpan(Option<(IoPhase, Instant)>);
impl Drop for IoSpan {
    fn drop(&mut self) {
        if let Some((phase, start)) = self.0 {
            let ns = start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
            IO_COSTS.with(|costs| {
                let mut costs = costs.borrow_mut();
                let c = &mut costs[phase as usize];
                c.samples += 1;
                c.sampled_ns = c.sampled_ns.saturating_add(ns);
                c.max_sample_ns = c.max_sample_ns.max(ns);
            });
        }
    }
}
pub(crate) fn io_span(phase: IoPhase) -> IoSpan {
    if !io_cost_enabled() {
        return IoSpan(None);
    }
    sampled_io_span(phase)
}
fn sampled_io_span(phase: IoPhase) -> IoSpan {
    let sample = IO_COSTS.with(|costs| {
        let mut costs = costs.borrow_mut();
        let c = &mut costs[phase as usize];
        let sample = c.calls % 61 == 0;
        c.calls = c.calls.saturating_add(1);
        sample
    });
    IoSpan(sample.then(|| (phase, Instant::now())))
}
#[test]
fn io_sampling_is_bounded_nested_and_thread_local() {
    std::thread::spawn(|| {
        for _ in 0..123 {
            let _outer = sampled_io_span(IoPhase::ReceivePacket);
            let _inner = sampled_io_span(IoPhase::SocketReceive);
        }
        IO_COSTS.with(|costs| {
            let costs = costs.borrow();
            assert_eq!(costs[IoPhase::ReceivePacket as usize].calls, 123);
            assert_eq!(costs[IoPhase::ReceivePacket as usize].samples, 3);
            assert_eq!(costs[IoPhase::SocketReceive as usize].samples, 3);
            assert_eq!(costs[IoPhase::SocketSend as usize].calls, 0);
        });
    })
    .join()
    .unwrap();
}
pub fn native_io_cost_snapshot() -> Option<serde_json::Value> {
    native_io_cost_report_snapshot().map(|snapshot| {
        serde_json::to_value(snapshot).expect("native IO report consists of JSON fields")
    })
}

struct NativeIoCostReport<F>(F);

impl<F: Fn() -> serde_json::Value> Serialize for NativeIoCostReport<F> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (self.0)().serialize(serializer)
    }
}

pub fn native_io_cost_report_snapshot() -> Option<impl Serialize + Send> {
    io_cost_enabled().then(|| {
        let costs = IO_COSTS.with(|costs| *costs.borrow());
        let traffic = IO_TRAFFIC.with(|traffic| traffic.borrow().clone());
        #[cfg(windows)]
        let windows_batch = windows_batch::capture();
        NativeIoCostReport(move || {
            #[cfg(windows)]
            let batch = windows_batch();
            #[cfg(not(windows))]
            let batch = serde_json::Value::Null;
            let phases: std::collections::BTreeMap<_, _> = IO_NAMES.iter().zip(costs.iter()).collect();
            serde_json::json!({
                "scope": "current poll thread; lifetime inclusive sampled wall time; nested phases are not additive; not CPU time",
                "sample_every_calls": 61, "phases": phases,
                "traffic": traffic.snapshot(),
                "windows_batch_submit": batch
            })
        })
    })
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
#[repr(usize)]
pub enum NativeRejectReasonV1 {
    #[error("wire budget")]
    WireBudget,
    #[error("oversized datagram")]
    Oversize,
    #[error("handshake rejected")]
    Handshake,
    #[error("unknown source")]
    UnknownSource,
    #[error("no active session")]
    NoSession,
    #[error("secure route rejected")]
    SecureRoute,
    #[error("secure nonce rejected")]
    SecureNonce,
    #[error("secure replay rejected before authentication")]
    SecureReplay,
    #[error("secure authentication rejected")]
    SecureAuthentication,
    #[error("wire or frame decode rejected")]
    WireOrFrame,
    #[error("authenticated stream denied")]
    StreamDenied,
    #[error("unclassified open error")]
    OpenOther,
    #[error("unknown object stream")]
    UnknownStream,
    #[error("short object ACK")]
    AckShort,
    #[error("object ACK rejected")]
    ObjectAck,
    #[error("object fragment rejected")]
    ObjectFragment,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct HandshakeRejectCounts {
    pub expired_cookie: u64,
    pub wrong_cookie: u64,
    pub flight_conflict: u64,
    pub flight_limit: u64,
    pub assembly_limit: u64,
    pub challenge_mismatch: u64,
    pub challenge_source_or_expiry: u64,
    pub response_unmatched: u64,
    pub identity_mismatch: u64,
    pub pending: u64,
    pub reused: u64,
    pub missing_attempt: u64,
    pub unknown_source: u64,
    pub first_static_context: Option<&'static str>,
    pub direct_other: u64,
    pub assembled_other: u64,
    pub continuation_other: u64,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum HandshakeFailure {
    #[error("handshake cookie expired")]
    ExpiredCookie,
    #[error("invalid handshake cookie")]
    WrongCookie,
    #[error("source already has a different handshake flight")]
    FlightConflict,
    #[error("source handshake flight budget full")]
    FlightLimit,
    #[error("handshake continuation slots full")]
    AssemblyLimit,
    #[error("unsolicited handshake challenge")]
    ChallengeMismatch,
    #[error("unexpected/expired continuation challenge")]
    ChallengeSourceOrExpiry,
    #[error("no matching configured handshake response")]
    ResponseUnmatched,
    #[error("configured reconnect identity mismatch")]
    IdentityMismatch,
    #[error("source has a pending handshake")]
    Pending,
    #[error("reconnect reused a session")]
    Reused,
    #[error("no outgoing native handshake")]
    MissingAttempt,
    #[error("unsolicited continuation source")]
    UnknownSource,
}
impl HandshakeRejectCounts {
    fn merge(&mut self, other: Self) {
        self.expired_cookie = self.expired_cookie.saturating_add(other.expired_cookie);
        self.wrong_cookie = self.wrong_cookie.saturating_add(other.wrong_cookie);
        self.flight_conflict = self.flight_conflict.saturating_add(other.flight_conflict);
        self.flight_limit = self.flight_limit.saturating_add(other.flight_limit);
        self.assembly_limit = self.assembly_limit.saturating_add(other.assembly_limit);
        self.challenge_mismatch = self
            .challenge_mismatch
            .saturating_add(other.challenge_mismatch);
        self.challenge_source_or_expiry = self
            .challenge_source_or_expiry
            .saturating_add(other.challenge_source_or_expiry);
        self.response_unmatched = self
            .response_unmatched
            .saturating_add(other.response_unmatched);
        self.identity_mismatch = self
            .identity_mismatch
            .saturating_add(other.identity_mismatch);
        self.pending = self.pending.saturating_add(other.pending);
        self.reused = self.reused.saturating_add(other.reused);
        self.missing_attempt = self.missing_attempt.saturating_add(other.missing_attempt);
        self.unknown_source = self.unknown_source.saturating_add(other.unknown_source);
        self.first_static_context = self.first_static_context.or(other.first_static_context);
        self.direct_other = self.direct_other.saturating_add(other.direct_other);
        self.assembled_other = self.assembled_other.saturating_add(other.assembled_other);
        self.continuation_other = self
            .continuation_other
            .saturating_add(other.continuation_other);
    }

    pub(super) fn reject(&mut self, error: &anyhow::Error, continuation: bool, assembled: bool) {
        // Never retain a remote string, address, identity or formatted packet.
        if self.first_static_context.is_none() {
            self.first_static_context = error.downcast_ref::<&'static str>().copied();
        }
        let count = match error.downcast_ref::<HandshakeFailure>() {
            Some(HandshakeFailure::ExpiredCookie) => &mut self.expired_cookie,
            Some(HandshakeFailure::WrongCookie) => &mut self.wrong_cookie,
            Some(HandshakeFailure::FlightConflict) => &mut self.flight_conflict,
            Some(HandshakeFailure::FlightLimit) => &mut self.flight_limit,
            Some(HandshakeFailure::AssemblyLimit) => &mut self.assembly_limit,
            Some(HandshakeFailure::ChallengeMismatch) => &mut self.challenge_mismatch,
            Some(HandshakeFailure::ChallengeSourceOrExpiry) => &mut self.challenge_source_or_expiry,
            Some(HandshakeFailure::ResponseUnmatched) => &mut self.response_unmatched,
            Some(HandshakeFailure::IdentityMismatch) => &mut self.identity_mismatch,
            Some(HandshakeFailure::Pending) => &mut self.pending,
            Some(HandshakeFailure::Reused) => &mut self.reused,
            Some(HandshakeFailure::MissingAttempt) => &mut self.missing_attempt,
            Some(HandshakeFailure::UnknownSource) => &mut self.unknown_source,
            None if assembled => &mut self.assembled_other,
            None if continuation => &mut self.continuation_other,
            None => &mut self.direct_other,
        };
        *count = count.saturating_add(1);
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct NativeRejectCountsV1 {
    /// Subset of counts[Handshake], excluded from total().
    pub handshake: HandshakeRejectCounts,
    pub counts: [u64; 16],
}
impl NativeRejectCountsV1 {
    pub fn record(&mut self, reason: NativeRejectReasonV1) {
        let value = &mut self.counts[reason as usize];
        *value = value.saturating_add(1);
    }
    pub fn total(&self) -> u64 {
        self.counts.iter().fold(0u64, |a, b| a.saturating_add(*b))
    }
    pub fn merge(&mut self, other: Self) {
        self.handshake.merge(other.handshake);
        for (a, b) in self.counts.iter_mut().zip(other.counts) {
            *a = a.saturating_add(b);
        }
    }
}

pub fn transfer_tag_v1(session: [u8; 16], stream: u64, object: [u8; 32]) -> [u8; 32] {
    // The fresh authenticated session is the per-session random salt. A tag
    // cannot link the same object across sessions/nodes or reveal a stable ID.
    let mut hash = Sha256::new();
    hash.update(b"novonet-local-transfer-evidence-v1");
    hash.update(session);
    hash.update(stream.to_be_bytes());
    hash.update(object);
    hash.finalize().into()
}

#[derive(Clone, Copy)]
pub enum NativeProgressStageV1 {
    SendAdmitted,
    Fragment,
    Hash,
    Verified,
    WorkStarted,
    WorkFinished,
    ResponseQueued,
    AckProgress,
    TransportDone,
    ResponseValidated,
    StoredReceiptCreated,
}
#[derive(Clone, Debug, Serialize)]
pub struct NativeTransferEvidenceV1 {
    pub tag: [u8; 32],
    pub first_seen_us: u64,
    pub last_progress_us: u64,
    pub transport_done_us: Option<u64>,
    pub response_validated_us: Option<u64>,
    pub fragments: u64,
    pub assemblies_started: u64,
    pub assembly_start_observed: bool,
    /// Cumulative over the retained tag, unlike the current assembly's fragments.
    pub duplicate_data: u64,
    pub duplicate_repair: u64,
    /// Shape-checked completed-history hits, not a bytewise payload comparison.
    pub completed_history_hits: u64,
    pub total_fragments: Option<u64>,
    pub first_fragment_us: Option<u64>,
    pub last_fragment_us: Option<u64>,
    pub fragments_complete_us: Option<u64>,
    pub last_fragment_index: Option<u64>,
    pub repair_fragments: u64,
    pub hash_chunks: u64,
    pub first_hash_us: Option<u64>,
    pub last_hash_us: Option<u64>,
    pub send_admitted_us: Option<u64>,
    /// New sender jobs observed while this object record is retained. A live
    /// duplicate enqueue does not start another attempt; eviction loses history.
    pub send_attempts_observed: u64,
    pub send_terminal_us: Option<u64>,
    pub send_terminal_state: Option<&'static str>,
    pub send: Option<NativeSendEvidenceV1>,
    pub feedback_sent: NativeFeedbackEvidenceV1,
    pub feedback_received: NativeFeedbackEvidenceV1,
    pub acknowledged_best: u64,
    pub verified_us: Option<u64>,
    pub work_entered_us: Option<u64>,
    pub work_finished_us: Option<u64>,
    pub stored_receipt_created_us: Option<u64>,
    pub response_queued_us: Option<u64>,
    pub response_tag: Option<[u8; 32]>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct NativeFeedbackEvidenceV1 {
    pub packets: u64,
    pub first_us: Option<u64>,
    pub last_us: Option<u64>,
    pub max_gap_us: u64,
    pub omitted_windows: u64,
    // One sample per 64-position advancement, plus the terminal ACK. Bounds
    // remain independent of the number of feedback packets during loss.
    pub windows: Vec<NativeFeedbackWindowV1>,
}
#[derive(Clone, Debug, Serialize)]
pub struct NativeFeedbackWindowV1 {
    pub at_us: u64,
    pub epoch: u64,
    pub missing: u64,
    pub first_missing: Option<u64>,
}
/// Actual completed carrier writes, not queue admission or prepared frames.
#[derive(Clone, Debug, Serialize)]
pub struct NativeSendEvidenceV1 {
    pub polls: NativeSendPollEvidenceV1,
    pub initial_packets: u64,
    pub repair_packets: u64,
    pub probe_packets: u64,
    pub first_initial_us: Option<u64>,
    pub last_initial_us: Option<u64>,
    pub initial_complete_us: Option<u64>,
    pub first_repair_us: Option<u64>,
    pub first_repair_index: Option<u64>,
    pub repair_retry_passes: u64,
    pub first_repair_retry_us: Option<u64>,
    pub first_repair_retry_index: Option<u64>,
    pub last_repair_us: Option<u64>,
    pub first_probe_us: Option<u64>,
    pub last_probe_us: Option<u64>,
    pub last_repair_index: Option<u64>,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct NativeSendPollEvidenceV1 {
    pub calls: u64,
    pub offered_budget: u64,
    pub initial_calls: u64,
    pub initial_max_gap_us: u64,
    pub pacing_wait: u64,
    pub feedback_wait: u64,
    pub backoff_wait: u64,
    pub send_blocked: u64,
    pub udp_would_block: u64,
    pub batch_limited: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct NativeLinkPollEvidenceV1 {
    pub active_calls: u64,
    pub offered_budget: u64,
    pub reported_data_writes: u64,
    pub jobs_visited: u64,
    pub jobs_unvisited: u64,
    pub budget_exhausted: u64,
    pub deferred_yield: u64,
    pub visit_cap: u64,
    pub one_pass_end: u64,
}
/// Counts continue after object handoff and are not truncated by object eviction.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct NativeReceiveTotalsV1 {
    pub accepted_data: u64,
    pub accepted_repair: u64,
    pub duplicate_data: u64,
    pub duplicate_repair: u64,
    pub history_data: u64,
    pub history_repair: u64,
}
/// Retained only by an explicitly observed sender. Publishing once per poll
/// avoids taking the observer lock for every datagram in that send quantum.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NativeSendProgressV1 {
    pub polls: NativeSendPollEvidenceV1,
    pub last_poll: Option<Instant>,
    pub initial_packets: u64,
    pub repair_packets: u64,
    pub probe_packets: u64,
    pub first_initial: Option<Instant>,
    pub last_initial: Option<Instant>,
    pub initial_complete: Option<Instant>,
    pub first_repair: Option<Instant>,
    pub first_repair_index: Option<u64>,
    pub repair_retry_passes: u64,
    pub first_repair_retry: Option<Instant>,
    pub first_repair_retry_index: Option<u64>,
    pub last_repair: Option<Instant>,
    pub first_probe: Option<Instant>,
    pub last_probe: Option<Instant>,
    pub last_repair_index: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct NativeUdpRecoveryEvidenceV1 {
    /// Original configured peer index; no second identity or membership table.
    pub peer: usize,
    pub counts: [u64; 22],
    pub last_event: &'static str,
    pub last_event_us: u64,
    pub last_send_event: Option<&'static str>,
    pub last_send_us: Option<u64>,
    pub last_send_os_error: Option<i32>,
    pub active_session: Option<[u8; 16]>,
}

#[derive(Clone, Copy)]
pub(crate) enum UdpRecoveryEvent {
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    Request = 0,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    PassiveRole = 1,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    PendingReconnect = 2,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    ActiveAttempt = 3,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    AttemptStarted = 4,
    RetryWait = 5,
    NoTranscript,
    AttemptDeadline,
    // Slot 8 remains in the public historical counter layout, but native
    // session-relative handshakes no longer emit UTC SignedExpiry.
    DatagramSent = 9,
    BudgetDeferred,
    IoWouldBlock,
    SendFailed,
    InitObserved,
    ChallengeObserved,
    PartObserved,
    ContinuationRejected,
    HandshakeObserved,
    HandshakeRejected,
    AwaitingConfirmation,
    UdpActivated,
    PendingExpired,
}
const UDP_RECOVERY_NAMES: [&str; 22] = [
    "request",
    "passive_role",
    "pending_reconnect",
    "active_attempt",
    "attempt_started",
    "retry_wait",
    "no_transcript",
    "attempt_deadline",
    "signed_expiry",
    "datagram_sent",
    "budget_deferred",
    "io_would_block",
    "send_failed",
    "init_observed_unvalidated",
    "challenge_observed_unvalidated",
    "part_observed_unvalidated",
    "continuation_rejected",
    "handshake_observed_unvalidated",
    "handshake_rejected",
    "awaiting_aead_confirmation",
    "udp_route_activated",
    "pending_expired",
];

#[derive(Clone, Debug, Serialize)]
pub struct NativeEvidenceSnapshotV1 {
    pub contended_observations: u64,
    pub scope: &'static str,
    pub elapsed_us: u64,
    pub rejection_names: [&'static str; 16],
    pub rejections: NativeRejectCountsV1,
    pub first_unattributed_reject_us: Option<u64>,
    pub last_unattributed_reject_us: Option<u64>,
    pub omitted_records: u64,
    pub evicted_records: u64,
    pub expired_records: u64,
    pub objects: Vec<NativeTransferEvidenceV1>,
    /// All link lanes, independent of the per-object stream filter.
    pub send_polls: NativeLinkPollEvidenceV1,
    pub receive_totals: NativeReceiveTotalsV1,
    /// Opt-in local recovery evidence, independent of object eviction/stream filtering.
    pub udp_recovery_event_names: [&'static str; 22],
    pub udp_recovery: Vec<NativeUdpRecoveryEvidenceV1>,
    pub udp_recovery_omitted: u64,
    /// Local authenticated circuits and completed opaque writes, not object DONE.
    pub relay_circuits: Vec<NativeRelayEvidenceV1>,
    pub relay_evicted_records: u64,
    pub relay_omitted_observations: u64,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct NativeEvidenceRetentionV1 {
    pub retained_records: usize,
    pub omitted_records: u64,
    pub evicted_records: u64,
    pub expired_records: u64,
}
struct State {
    snapshot: NativeEvidenceSnapshotV1,
    records: VecDeque<NativeTransferEvidenceV1>,
}
pub struct NativeTransferDiagnosticsV1 {
    contentions: std::sync::atomic::AtomicU64,
    origin: Instant,
    stream_filter: Option<u64>,
    state: Mutex<State>,
}
impl State {
    fn expire(&mut self, at: u64) {
        let before = self.records.len();
        self.records
            .retain(|r| at.saturating_sub(r.first_seen_us) < 120_000_000);
        self.snapshot.expired_records = self
            .snapshot
            .expired_records
            .saturating_add((before - self.records.len()) as u64);
    }
    fn record(&mut self, tag: [u8; 32], at: u64) -> Option<&mut NativeTransferEvidenceV1> {
        self.expire(at);
        let index = match self.records.iter().position(|r| r.tag == tag) {
            Some(index) => index,
            None => {
                if self.records.len() == 256 {
                    if let Some(index) = self.records.iter().position(|r| {
                        r.transport_done_us.is_some()
                            || r.send_terminal_us.is_some()
                            || r.response_validated_us.is_some()
                            || r.response_tag.is_some_and(|tag| {
                                self.records.iter().any(|response| {
                                    response.tag == tag && response.transport_done_us.is_some()
                                })
                            })
                    }) {
                        self.records.remove(index);
                        self.snapshot.evicted_records =
                            self.snapshot.evicted_records.saturating_add(1);
                    } else {
                        self.snapshot.omitted_records =
                            self.snapshot.omitted_records.saturating_add(1);
                        return None;
                    }
                }
                self.records.push_back(NativeTransferEvidenceV1 {
                    tag,
                    first_seen_us: at,
                    last_progress_us: at,
                    transport_done_us: None,
                    response_validated_us: None,
                    fragments: 0,
                    assemblies_started: 0,
                    assembly_start_observed: false,
                    duplicate_data: 0,
                    duplicate_repair: 0,
                    completed_history_hits: 0,
                    total_fragments: None,
                    first_fragment_us: None,
                    last_fragment_us: None,
                    fragments_complete_us: None,
                    last_fragment_index: None,
                    repair_fragments: 0,
                    hash_chunks: 0,
                    first_hash_us: None,
                    last_hash_us: None,
                    send_admitted_us: None,
                    send_attempts_observed: 0,
                    send_terminal_us: None,
                    send_terminal_state: None,
                    send: None,
                    feedback_sent: NativeFeedbackEvidenceV1::default(),
                    feedback_received: NativeFeedbackEvidenceV1::default(),
                    acknowledged_best: 0,
                    verified_us: None,
                    work_entered_us: None,
                    work_finished_us: None,
                    stored_receipt_created_us: None,
                    response_queued_us: None,
                    response_tag: None,
                });
                self.records.len() - 1
            }
        };
        self.records.get_mut(index)
    }
}
impl NativeTransferDiagnosticsV1 {
    pub fn new() -> Self {
        Self { contentions: std::sync::atomic::AtomicU64::new(0), origin: Instant::now(), stream_filter: None, state: Mutex::new(State {
            snapshot: NativeEvidenceSnapshotV1 {
                contended_observations: 0,
                scope: "local monotonic clock; rejection association unknown; bounded test evidence",
                elapsed_us: 0,
                rejection_names: ["wire_budget","oversize","handshake","unknown_source","no_session","secure_route","secure_nonce","secure_replay_pre_auth","secure_authentication","wire_or_frame","stream_denied","open_other","unknown_stream","ack_short","object_ack","object_fragment"],
                rejections: NativeRejectCountsV1::default(), first_unattributed_reject_us: None,
                last_unattributed_reject_us: None, omitted_records: 0,
                evicted_records: 0, expired_records: 0, objects: Vec::new(),
                send_polls: NativeLinkPollEvidenceV1::default(),
                receive_totals: NativeReceiveTotalsV1::default(),
                udp_recovery_event_names: UDP_RECOVERY_NAMES,
                udp_recovery: Vec::new(), udp_recovery_omitted: 0,
                relay_circuits: Vec::new(), relay_evicted_records: 0,
                relay_omitted_observations: 0,
            }, records: VecDeque::new(),
        }) }
    }
    /// Scope a local observer before installation; excluded lanes perform no
    /// tag hashing or record work and do not consume the fixed record budget.
    pub fn for_stream(stream: u64) -> Self {
        Self {
            stream_filter: Some(stream),
            ..Self::new()
        }
    }
    pub(crate) fn tracks_stream(&self, stream: u64) -> bool {
        self.stream_filter.is_none_or(|selected| selected == stream)
    }
    pub fn elapsed_us(&self, now: Instant) -> u64 {
        self.micros(now)
    }
    fn lock_state(&self) -> std::sync::TryLockResult<std::sync::MutexGuard<'_, State>> {
        let result = self.state.try_lock();
        if result.is_err() {
            self.contentions
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        result
    }
    fn micros(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.origin)
            .as_micros()
            .min(u64::MAX as u128) as u64
    }
    pub(crate) fn udp_recovery(
        &self,
        peer: usize,
        event: UdpRecoveryEvent,
        session: Option<[u8; 16]>,
        now: Instant,
        os_error: Option<i32>,
    ) {
        let Ok(mut state) = self.lock_state() else {
            return;
        };
        let snapshot = &mut state.snapshot;
        let index = match snapshot.udp_recovery.iter().position(|r| r.peer == peer) {
            Some(index) => index,
            None if snapshot.udp_recovery.len() < 64 => {
                snapshot.udp_recovery.push(NativeUdpRecoveryEvidenceV1 {
                    peer,
                    counts: [0; 22],
                    last_event: UDP_RECOVERY_NAMES[event as usize],
                    last_event_us: 0,
                    last_send_event: None,
                    last_send_us: None,
                    last_send_os_error: None,
                    active_session: None,
                });
                snapshot.udp_recovery.len() - 1
            }
            None => {
                snapshot.udp_recovery_omitted = snapshot.udp_recovery_omitted.saturating_add(1);
                return;
            }
        };
        let row = &mut snapshot.udp_recovery[index];
        let at = self.micros(now);
        row.counts[event as usize] = row.counts[event as usize].saturating_add(1);
        row.last_event = UDP_RECOVERY_NAMES[event as usize];
        row.last_event_us = at;
        if session.is_some() {
            row.active_session = session;
        }
        if matches!(
            event,
            UdpRecoveryEvent::DatagramSent
                | UdpRecoveryEvent::BudgetDeferred
                | UdpRecoveryEvent::IoWouldBlock
                | UdpRecoveryEvent::SendFailed
        ) {
            row.last_send_event = Some(row.last_event);
            row.last_send_us = Some(at);
            row.last_send_os_error = os_error;
        }
    }
    pub fn reject(&self, counts: NativeRejectCountsV1, now: Instant) {
        if counts.total() == 0 {
            return;
        }
        if let Ok(mut s) = self.lock_state() {
            let at = self.micros(now);
            s.expire(at);
            s.snapshot.first_unattributed_reject_us.get_or_insert(at);
            s.snapshot.last_unattributed_reject_us = Some(at);
            s.snapshot.rejections.merge(counts);
        }
    }
    pub(crate) fn send_poll(
        &self,
        queued: usize,
        visited: usize,
        budget: usize,
        written: usize,
        deferred: bool,
    ) {
        if queued == 0 {
            return;
        }
        let Ok(mut s) = self.lock_state() else { return };
        let p = &mut s.snapshot.send_polls;
        p.active_calls = p.active_calls.saturating_add(1);
        p.offered_budget = p.offered_budget.saturating_add(budget as u64);
        p.reported_data_writes = p.reported_data_writes.saturating_add(written as u64);
        p.jobs_visited = p.jobs_visited.saturating_add(visited as u64);
        p.jobs_unvisited = p
            .jobs_unvisited
            .saturating_add(queued.saturating_sub(visited) as u64);
        if written == budget {
            p.budget_exhausted = p.budget_exhausted.saturating_add(1);
        } else if deferred && written > 0 {
            p.deferred_yield = p.deferred_yield.saturating_add(1);
        } else if visited < queued {
            p.visit_cap = p.visit_cap.saturating_add(1);
        } else {
            p.one_pass_end = p.one_pass_end.saturating_add(1);
        }
    }
    pub(crate) fn progress(
        &self,
        tag: [u8; 32],
        stage: NativeProgressStageV1,
        amount: u64,
        now: Instant,
    ) {
        let Ok(mut s) = self.lock_state() else {
            return;
        };
        let at = self.micros(now);
        // Evidence retention never prolongs transport/business TTL or custody.
        let Some(r) = s.record(tag, at) else { return };
        if matches!(stage, NativeProgressStageV1::AckProgress) && amount <= r.acknowledged_best {
            return;
        }
        r.last_progress_us = at;
        match stage {
            NativeProgressStageV1::SendAdmitted => {
                r.send_attempts_observed = r.send_attempts_observed.saturating_add(1);
                r.send_admitted_us = Some(at);
                r.send_terminal_us = None;
                r.send_terminal_state = None;
                r.send = None;
                r.feedback_received = NativeFeedbackEvidenceV1::default();
                r.acknowledged_best = 0;
                r.transport_done_us = None;
                r.total_fragments.get_or_insert(amount);
            }
            NativeProgressStageV1::Fragment => r.fragments = r.fragments.saturating_add(1),
            NativeProgressStageV1::Hash => {
                r.hash_chunks = r.hash_chunks.saturating_add(1);
                r.first_hash_us.get_or_insert(at);
                r.last_hash_us = Some(at);
            }
            NativeProgressStageV1::Verified => {
                r.verified_us.get_or_insert(at);
            }
            NativeProgressStageV1::WorkStarted => {
                r.work_entered_us.get_or_insert(at);
            }
            NativeProgressStageV1::WorkFinished => {
                r.work_finished_us.get_or_insert(at);
            }
            NativeProgressStageV1::ResponseQueued => {
                r.response_queued_us.get_or_insert(at);
            }
            NativeProgressStageV1::AckProgress => r.acknowledged_best = amount,
            NativeProgressStageV1::TransportDone => {
                r.transport_done_us.get_or_insert(at);
            }
            NativeProgressStageV1::ResponseValidated => {
                r.response_validated_us.get_or_insert(at);
            }
            NativeProgressStageV1::StoredReceiptCreated => {
                r.stored_receipt_created_us.get_or_insert(at);
            }
        }
    }
    pub(crate) fn fragment(
        &self,
        tag: [u8; 32],
        observation: super::fragments::FragmentObservation,
        index: u64,
        repair: bool,
        now: Instant,
    ) {
        let Ok(mut s) = self.lock_state() else { return };
        let at = self.micros(now);
        use super::fragments::FragmentObservation;
        let totals = &mut s.snapshot.receive_totals;
        let count = match (observation, repair) {
            (FragmentObservation::Accepted { .. }, false) => &mut totals.accepted_data,
            (FragmentObservation::Accepted { .. }, true) => &mut totals.accepted_repair,
            (FragmentObservation::Duplicate { completed: false }, false) => {
                &mut totals.duplicate_data
            }
            (FragmentObservation::Duplicate { completed: false }, true) => {
                &mut totals.duplicate_repair
            }
            (FragmentObservation::Duplicate { completed: true }, false) => &mut totals.history_data,
            (FragmentObservation::Duplicate { completed: true }, true) => {
                &mut totals.history_repair
            }
        };
        *count = count.saturating_add(1);
        let Some(r) = s.record(tag, at) else { return };
        let super::fragments::FragmentObservation::Accepted {
            started,
            received,
            total,
        } = observation
        else {
            if matches!(
                observation,
                super::fragments::FragmentObservation::Duplicate { completed: true }
            ) {
                r.completed_history_hits = r.completed_history_hits.saturating_add(1);
            } else if repair {
                r.duplicate_repair = r.duplicate_repair.saturating_add(1);
            } else {
                r.duplicate_data = r.duplicate_data.saturating_add(1);
            }
            return;
        };
        if started {
            r.assemblies_started = r.assemblies_started.saturating_add(1);
            r.assembly_start_observed = true;
            r.first_fragment_us = None;
            r.fragments_complete_us = None;
            r.repair_fragments = 0;
            r.hash_chunks = 0;
            r.first_hash_us = None;
            r.last_hash_us = None;
            r.verified_us = None;
        }
        r.last_progress_us = at;
        r.fragments = received as u64;
        r.total_fragments = Some(total as u64);
        r.first_fragment_us.get_or_insert(at);
        r.last_fragment_us = Some(at);
        r.last_fragment_index = Some(index);
        r.repair_fragments = r.repair_fragments.saturating_add(u64::from(repair));
        if received == total {
            r.fragments_complete_us.get_or_insert(at);
        }
    }
    pub(crate) fn send_progress(&self, tag: [u8; 32], p: NativeSendProgressV1, now: Instant) {
        let Ok(mut s) = self.lock_state() else { return };
        let Some(r) = s.record(tag, self.micros(now)) else {
            return;
        };
        if let Some(last) = [p.last_initial, p.last_repair, p.last_probe]
            .into_iter()
            .flatten()
            .max()
        {
            r.last_progress_us = r.last_progress_us.max(self.micros(last));
        }
        r.send = Some(NativeSendEvidenceV1 {
            polls: p.polls,
            initial_packets: p.initial_packets,
            repair_packets: p.repair_packets,
            probe_packets: p.probe_packets,
            first_initial_us: p.first_initial.map(|at| self.micros(at)),
            last_initial_us: p.last_initial.map(|at| self.micros(at)),
            initial_complete_us: p.initial_complete.map(|at| self.micros(at)),
            first_repair_us: p.first_repair.map(|at| self.micros(at)),
            first_repair_index: p.first_repair_index,
            repair_retry_passes: p.repair_retry_passes,
            first_repair_retry_us: p.first_repair_retry.map(|at| self.micros(at)),
            first_repair_retry_index: p.first_repair_retry_index,
            last_repair_us: p.last_repair.map(|at| self.micros(at)),
            first_probe_us: p.first_probe.map(|at| self.micros(at)),
            last_probe_us: p.last_probe.map(|at| self.micros(at)),
            last_repair_index: p.last_repair_index,
        });
    }
    pub(crate) fn send_finished(&self, tag: [u8; 32], state: &'static str, now: Instant) {
        let Ok(mut s) = self.lock_state() else { return };
        let at = self.micros(now);
        let Some(r) = s.record(tag, at) else { return };
        r.send_terminal_us.get_or_insert(at);
        r.send_terminal_state.get_or_insert(state);
    }
    pub(crate) fn feedback(
        &self,
        tag: [u8; 32],
        sent: bool,
        epoch: u64,
        missing: u64,
        first_missing: Option<u64>,
        now: Instant,
    ) {
        let Ok(mut s) = self.lock_state() else { return };
        let at = self.micros(now);
        let Some(r) = s.record(tag, at) else { return };
        let f = if sent {
            &mut r.feedback_sent
        } else {
            &mut r.feedback_received
        };
        f.packets += 1;
        f.first_us.get_or_insert(at);
        if let Some(previous) = f.last_us {
            f.max_gap_us = f.max_gap_us.max(at.saturating_sub(previous));
        }
        f.last_us = Some(at);
        if f.windows
            .last()
            .is_none_or(|w| w.first_missing.map(|n| n / 64) != first_missing.map(|n| n / 64))
        {
            if f.windows.len() < 256 {
                f.windows.push(NativeFeedbackWindowV1 {
                    at_us: at,
                    epoch,
                    missing,
                    first_missing,
                });
            } else {
                f.omitted_windows += 1;
            }
        }
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn response(&self, request: [u8; 32], response: [u8; 32], now: Instant) {
        self.progress(request, NativeProgressStageV1::ResponseQueued, 0, now);
        if let Ok(mut s) = self.lock_state() {
            if let Some(r) = s.records.iter_mut().find(|r| r.tag == request) {
                r.response_tag = Some(response);
            }
        }
    }
    pub fn snapshot(&self) -> Option<NativeEvidenceSnapshotV1> {
        self.snapshot_at(Instant::now())
    }
    /// Read one retained record without refreshing its lifetime or expiring
    /// unrelated records. The owner can export it at its normal handoff.
    pub fn snapshot_transfer(&self, tag: [u8; 32]) -> Option<NativeTransferEvidenceV1> {
        self.lock_state()
            .ok()?
            .records
            .iter()
            .find(|record| record.tag == tag)
            .cloned()
    }
    /// Scalar coverage evidence without cloning or changing the record set.
    pub fn snapshot_retention(&self) -> Option<NativeEvidenceRetentionV1> {
        let s = self.lock_state().ok()?;
        Some(NativeEvidenceRetentionV1 {
            retained_records: s.records.len(),
            omitted_records: s.snapshot.omitted_records,
            evicted_records: s.snapshot.evicted_records,
            expired_records: s.snapshot.expired_records,
        })
    }
    /// Cumulative observer-wide rejection counters, not attributed to one object.
    pub fn snapshot_rejections(&self) -> Option<NativeRejectCountsV1> {
        Some(self.lock_state().ok()?.snapshot.rejections)
    }
    pub fn snapshot_send_polls(&self) -> Option<NativeLinkPollEvidenceV1> {
        Some(self.lock_state().ok()?.snapshot.send_polls.clone())
    }
    pub fn snapshot_receive_totals(&self) -> Option<NativeReceiveTotalsV1> {
        Some(self.lock_state().ok()?.snapshot.receive_totals)
    }
    fn snapshot_at(&self, now: Instant) -> Option<NativeEvidenceSnapshotV1> {
        let mut s = self.lock_state().ok()?;
        s.expire(self.micros(now));
        let mut snapshot = s.snapshot.clone();
        snapshot.elapsed_us = self.micros(now);
        snapshot.contended_observations =
            self.contentions.load(std::sync::atomic::Ordering::Relaxed);
        snapshot.objects = s.records.iter().cloned().collect();
        Some(snapshot)
    }
}
impl Default for NativeTransferDiagnosticsV1 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_recovery_evidence_is_bounded_saturating_and_independent_of_objects() {
        let observer = NativeTransferDiagnosticsV1::for_stream(7);
        let now = observer.origin;
        for peer in 0..70 {
            observer.udp_recovery(peer, UdpRecoveryEvent::RetryWait, Some([3; 16]), now, None);
        }
        observer.udp_recovery(0, UdpRecoveryEvent::SendFailed, None, now, Some(10013));
        let snapshot = observer.snapshot_at(now).unwrap();
        assert_eq!(snapshot.udp_recovery.len(), 64);
        assert_eq!(snapshot.udp_recovery_omitted, 6);
        assert!(snapshot.objects.is_empty());
        assert_eq!(
            snapshot.udp_recovery[0].last_send_event,
            Some("send_failed")
        );
        assert_eq!(snapshot.udp_recovery[0].last_send_os_error, Some(10013));
        assert_eq!(snapshot.udp_recovery[0].active_session, Some([3; 16]));
        observer.state.lock().unwrap().snapshot.udp_recovery[0].counts[5] = u64::MAX;
        observer.udp_recovery(0, UdpRecoveryEvent::RetryWait, None, now, None);
        assert_eq!(
            observer.snapshot_at(now).unwrap().udp_recovery[0].counts[5],
            u64::MAX
        );
    }

    #[test]
    fn udp_recovery_observation_never_waits_for_an_exporter() {
        let observer = std::sync::Arc::new(NativeTransferDiagnosticsV1::new());
        let guard = observer.state.lock().unwrap();
        let copy = observer.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            copy.udp_recovery(
                0,
                UdpRecoveryEvent::DatagramSent,
                None,
                Instant::now(),
                None,
            );
            send.send(()).unwrap();
        });
        let immediate = receive.recv_timeout(Duration::from_secs(1));
        drop(guard);
        worker.join().unwrap();
        assert!(immediate.is_ok());
        let snapshot = observer.snapshot().unwrap();
        assert_eq!(snapshot.contended_observations, 1);
        assert!(snapshot.udp_recovery.is_empty());
    }

    #[test]
    fn diagnostic_contention_never_blocks_transport_observation() {
        let observer = std::sync::Arc::new(NativeTransferDiagnosticsV1::new());
        let guard = observer.state.lock().unwrap();
        let copy = observer.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            copy.progress(
                [7; 32],
                NativeProgressStageV1::TransportDone,
                0,
                Instant::now(),
            );
            send.send(()).unwrap();
        });
        let immediate = receive.recv_timeout(std::time::Duration::from_secs(1));
        drop(guard);
        worker.join().unwrap();
        assert!(immediate.is_ok(), "diagnostic waited for an exporter lock");
        let snapshot = observer.snapshot().unwrap();
        assert_eq!(snapshot.contended_observations, 1);
        assert!(
            snapshot.objects.is_empty(),
            "omitted observation became fake DONE"
        );
    }
    use std::time::Duration;
    #[test]
    fn feedback_tracks_actual_window_progress_with_bounded_evidence() {
        let d = NativeTransferDiagnosticsV1::new();
        let tag = [6; 32];
        for n in 0..300 {
            d.feedback(
                tag,
                true,
                n + 1,
                20_000 - n * 64,
                Some(n * 64),
                d.origin + Duration::from_millis(n),
            );
        }
        let record = d.snapshot_transfer(tag).unwrap();
        assert_eq!(record.feedback_sent.packets, 300);
        assert_eq!(record.feedback_sent.windows.len(), 256);
        assert_eq!(record.feedback_sent.omitted_windows, 44);
        assert_eq!(record.feedback_sent.max_gap_us, 1000);
        assert_eq!(record.feedback_received.packets, 0);
        d.feedback(
            tag,
            false,
            2,
            19_936,
            Some(64),
            d.origin + Duration::from_millis(350),
        );
        assert_eq!(
            d.snapshot_transfer(tag).unwrap().feedback_received.windows[0].epoch,
            2
        );
    }
    #[test]
    fn fragment_completion_and_read_only_snapshot_keep_separate_boundaries() {
        let d = NativeTransferDiagnosticsV1::for_stream(11);
        let tag = [4; 32];
        let now = d.origin;
        assert!(d.tracks_stream(11));
        assert!(!d.tracks_stream(12));
        use super::super::fragments::FragmentObservation::Accepted;
        d.fragment(
            tag,
            Accepted {
                started: true,
                received: 1,
                total: 2,
            },
            1,
            false,
            now,
        );
        d.fragment(
            tag,
            Accepted {
                started: false,
                received: 2,
                total: 2,
            },
            0,
            true,
            now + Duration::from_millis(7),
        );
        let complete = d.snapshot_transfer(tag).unwrap();
        assert_eq!(complete.first_fragment_us, Some(0));
        assert_eq!(complete.fragments_complete_us, Some(7000));
        assert_eq!(complete.last_fragment_index, Some(0));
        assert_eq!(complete.repair_fragments, 1);
        assert!(complete.first_hash_us.is_none());
        d.progress(
            tag,
            NativeProgressStageV1::Hash,
            1,
            now + Duration::from_millis(8),
        );
        d.progress(
            tag,
            NativeProgressStageV1::Hash,
            1,
            now + Duration::from_millis(9),
        );
        d.progress(
            tag,
            NativeProgressStageV1::Verified,
            0,
            now + Duration::from_millis(10),
        );
        let verified = d.snapshot_transfer(tag).unwrap();
        assert_eq!(verified.first_hash_us, Some(8000));
        assert_eq!(verified.last_hash_us, Some(9000));
        assert_eq!(verified.verified_us, Some(10000));
        assert_eq!(d.snapshot_transfer(tag).unwrap().last_progress_us, 10000);
        assert_eq!(d.state.lock().unwrap().snapshot.expired_records, 0);
        let expired = d.snapshot_at(now + Duration::from_secs(120)).unwrap();
        assert_eq!(expired.elapsed_us, 120_000_000);
        assert_eq!(expired.expired_records, 1);
        assert!(d.snapshot_transfer(tag).is_none());
        // Completed-history packets arrive after the first handoff snapshot;
        // stream totals must retain them even after the object record expires.
        use super::super::fragments::FragmentObservation::Duplicate;
        d.fragment(
            tag,
            Duplicate { completed: true },
            0,
            true,
            now + Duration::from_secs(121),
        );
        let totals = d.snapshot_receive_totals().unwrap();
        assert_eq!(totals.accepted_data, 1);
        assert_eq!(totals.accepted_repair, 1);
        assert_eq!(totals.history_repair, 1);
        assert_eq!(totals.duplicate_repair, 0);
        assert_eq!(complete.completed_history_hits, 0);
    }
    #[test]
    fn authenticated_session_salts_tags_and_progress_never_follows_repeat_ack() {
        let a = transfer_tag_v1([1; 16], 7, [2; 32]);
        assert_ne!(a, transfer_tag_v1([3; 16], 7, [2; 32]));
        assert_ne!(a, transfer_tag_v1([1; 16], 8, [2; 32]));
        let d = NativeTransferDiagnosticsV1::new();
        let now = d.origin;
        d.progress(a, NativeProgressStageV1::AckProgress, 2, now);
        d.progress(
            a,
            NativeProgressStageV1::AckProgress,
            1,
            now + Duration::from_secs(1),
        );
        d.progress(
            a,
            NativeProgressStageV1::AckProgress,
            2,
            now + Duration::from_secs(2),
        );
        let s = d.snapshot().unwrap();
        assert_eq!(s.objects[0].last_progress_us, 0);
        assert_eq!(s.objects[0].acknowledged_best, 2);
        let mut rejects = NativeRejectCountsV1::default();
        rejects.record(NativeRejectReasonV1::SecureReplay);
        d.reject(rejects, now + Duration::from_secs(3));
        let s = d.snapshot().unwrap();
        assert_eq!(s.first_unattributed_reject_us, Some(3_000_000));
        assert_eq!(s.objects[0].last_progress_us, 0); // no invented object association
        d.progress(
            a,
            NativeProgressStageV1::AckProgress,
            3,
            now + Duration::from_secs(4),
        );
        assert_eq!(d.snapshot().unwrap().objects[0].last_progress_us, 4_000_000);
    }
    #[test]
    fn bounded_evidence_preserves_active_records_and_reports_omission() {
        let d = NativeTransferDiagnosticsV1::new();
        let now = d.origin;
        for i in 0u64..300 {
            let mut id = [0u8; 32];
            id[..8].copy_from_slice(&i.to_be_bytes());
            d.progress(id, NativeProgressStageV1::Fragment, 1, now);
        }
        let s = d.snapshot().unwrap();
        assert_eq!(s.objects.len(), 256);
        assert_eq!(s.omitted_records, 44);
        d.progress(
            [9; 32],
            NativeProgressStageV1::Fragment,
            1,
            now + Duration::from_secs(120),
        );
        assert_eq!(d.snapshot().unwrap().objects.len(), 1);
    }
    #[test]
    fn idle_snapshot_expires_and_finished_work_keeps_blocked_response_evidence() {
        let d = NativeTransferDiagnosticsV1::new();
        let now = d.origin;
        for i in 0u64..256 {
            let mut id = [0u8; 32];
            id[..8].copy_from_slice(&i.to_be_bytes());
            d.progress(id, NativeProgressStageV1::WorkFinished, 0, now);
        }
        d.progress([9; 32], NativeProgressStageV1::Fragment, 1, now);
        assert_eq!(d.snapshot_at(now).unwrap().omitted_records, 1);
        let s = d.snapshot_at(now + Duration::from_secs(120)).unwrap();
        assert!(s.objects.is_empty());
        assert_eq!(s.expired_records, 256);
    }
    #[test]
    fn rejection_counts_saturate_and_do_not_change_category_order() {
        let mut counts = NativeRejectCountsV1 {
            counts: [u64::MAX; 16],
            ..Default::default()
        };
        counts.record(NativeRejectReasonV1::ObjectAck);
        counts.merge(counts);
        assert_eq!(counts.total(), u64::MAX);
        assert_eq!(counts.counts[14], u64::MAX);
    }
}
