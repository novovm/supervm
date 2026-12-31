//! One native endpoint with separately bounded object lanes. Reuses the original
//! handshake, frame, window repair, pacing and reassembly implementations.
//! No body encoding/decoding, business execution, consensus rules or worker.
use super::{
    diagnostics::{
        transfer_tag_v1, NativeProgressStageV1, NativeRejectCountsV1, NativeRejectReasonV1,
        NativeTransferDiagnosticsV1,
    },
    endpoint::{
        NativeClientAdmissionSnapshotV1, NativeEndpoint, NativePeerRetirement, NativePoll,
        NativeSessionChange,
    },
    fragments::{
        CompletedMessage, FragmentAdmission, FragmentProfile, OutgoingMessage, ReassemblyLimits,
    },
    object_ack::{encode_object_ack, OBJECT_WINDOW},
    object_receiver::NativeObjectReceiver,
    object_sender::{NativeObjectSender, ObjectSendState},
    send_durability::{NativeSendDurabilityV1, NativeSendEnqueueV1, NativeSendProgressV1},
    NovoRudpPacingProfile, NovoRudpSenderRepairDecision, NovoRudpTransportFrameKindV0,
    NovoRudpTransportFrameV0, NovoRudpWindowConfig,
};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub struct NativeSendLimits {
    pub messages: usize,
    pub bytes: usize,
    pub peer_messages: usize,
    pub peer_bytes: usize,
}
#[derive(Clone)]
pub struct NativeLaneConfig {
    pub stream: u64,
    pub domain: [u8; 32],
    pub receive: ReassemblyLimits,
    pub send: NativeSendLimits,
}
#[derive(Clone)]
pub struct NativeSendPolicy {
    pub window: NovoRudpWindowConfig,
    pub pacing: NovoRudpPacingProfile,
    pub ttl: Duration,
}

impl NativeSendPolicy {
    /// Only for NativeCarrierPump over an already reliable QUIC/TLS channel.
    /// Keep native framing, completion ACKs, deadlines and bounded queues; the
    /// carrier supplies congestion/backpressure, so do not duplicate every frame
    /// or insert a second fixed-rate pacing delay above it. Raw UDP is unchanged.
    pub fn reliable_carrier_v1(ttl: Duration) -> Self {
        Self {
            window: NovoRudpWindowConfig {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 64,
                batch_pause_ms: 0,
                no_progress_backoff: false,
                ..Default::default()
            },
            pacing: NovoRudpPacingProfile {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 64,
                batch_pause_ms: 0,
                no_progress_backoff: false,
                ..Default::default()
            },
            ttl,
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Usage {
    messages: usize,
    bytes: usize,
}
impl Usage {
    fn fits(self, bytes: usize, messages_limit: usize, bytes_limit: usize) -> bool {
        self.messages < messages_limit
            && self
                .bytes
                .checked_add(bytes)
                .is_some_and(|n| n <= bytes_limit)
    }
    fn add(&mut self, bytes: usize) {
        self.messages += 1;
        self.bytes += bytes;
    }
    fn remove(&mut self, bytes: usize) {
        self.messages -= 1;
        self.bytes -= bytes;
    }
}
type JobKey = (usize, u64, [u8; 32]);
type Feedback = (usize, [u8; 32]);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NativeApplicationRole {
    Client,
    Service,
}
/// Read-only local generation guard, not an identity/entitlement authority.
/// A pending operation can check this without holding the socket owner across
/// an await. Replacement or dropping the link permanently invalidates it.
#[derive(Clone)]
pub struct NativeSessionValidity(Arc<AtomicBool>);
impl NativeSessionValidity {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
    pub fn is_current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    fn invalidate(&self) {
        self.0.store(false, Ordering::Release);
    }
}
/// Local cancellation only: stops future sends when the original owner polls.
/// Does not recall datagrams, roll back remote commits or authorize a retry.
#[derive(Clone, Default)]
pub struct NativeSendCancellation(Arc<AtomicBool>);
impl NativeSendCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
struct PendingFeedback {
    trace_window: Option<super::diagnostics::ack_trace::Window>,
    original_deadline: Option<Instant>,
    frame: NovoRudpTransportFrameV0,
    dirty: bool,
    evidence: Option<(u64, u64, Option<u64>)>,
}
/// Durable custody for a dedicated application lane. Implementations use
/// protected local storage and current device authorization. A successful
/// commit must survive a process or power failure.
pub trait NativeReceiveDurabilityV1: Send {
    /// Verify current authorization and enumerate unfinished checkpoints from
    /// encrypted custody, one at a time. A committed object's checkpoint
    /// must be excluded even if its physical journal still exists.
    /// A corrupt log must fail the open.
    fn restore_checkpoints(
        &mut self,
        scope: [u8; 32],
        restore: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<()>;

    /// Store the encrypted snapshot before this ACK generation may be sent.
    fn commit_checkpoint(
        &mut self,
        scope: [u8; 32],
        object: [u8; 32],
        checkpoint: &[u8],
    ) -> Result<()>;

    /// Read the committed plaintext length for an authenticated object.
    /// Consult the durable completion record, including after a restart.
    fn completed_length(&mut self, scope: [u8; 32], object: [u8; 32]) -> Result<Option<usize>>;

    /// Atomically publish the business effect and its deduplication record
    /// under (scope, object), and retire the corresponding pending checkpoint
    /// as part of the same commit. Replaying a committed object succeeds
    /// without repeating its effect. Return an error on ambiguous commit.
    fn commit_delivery(
        &mut self,
        scope: [u8; 32],
        object: [u8; 32],
        chunks: &mut dyn Iterator<Item = &[u8]>,
    ) -> Result<()>;
}

struct Lane {
    config: NativeLaneConfig,
    receiver: NativeObjectReceiver,
    durability: Option<Box<dyn NativeReceiveDurabilityV1>>,
    send_durability: Option<Box<dyn NativeSendDurabilityV1>>,
    usage: Usage,
    peers: BTreeMap<usize, Usage>,
    feedback: VecDeque<Feedback>,
    queued: BTreeSet<Feedback>,
    pending_feedback: BTreeMap<Feedback, PendingFeedback>,
}
impl Lane {
    fn feedback(&mut self, peer: usize, id: [u8; 32]) {
        if let Some(pending) = self.pending_feedback.get_mut(&(peer, id)) {
            pending.dirty = true;
        }
        self.requeue_feedback(peer, id);
    }
    fn requeue_feedback(&mut self, peer: usize, id: [u8; 32]) {
        // Coalesced hint only. No payload eviction or fabricated completion.
        if self.queued.len() < self.config.receive.messages * 2 && self.queued.insert((peer, id)) {
            self.feedback.push_back((peer, id));
        }
    }
}

/// The caller must retain/report expired work; expiry is NOT transaction failure.
#[must_use]
pub struct NativeSendCompletion {
    pub peer: usize,
    pub stream: u64,
    pub state: ObjectSendState,
    pub body: Arc<OutgoingMessage>,
    /// Optional local observer binding to the actual send job's session, which
    /// may already have been replaced by the time completion is handed back.
    pub diagnostic_tag: Option<[u8; 32]>,
    /// Opt-in actual writes by this attempt; not bytes delivered or finalized.
    /// Deferred terminal drain writes are in sealed_sent, not sender cursors.
    pub traffic: Option<super::diagnostics::NativeObjectTraffic>,
}
#[must_use]
#[derive(Default)]
pub struct NativeLinkPoll {
    pub received_datagrams: usize,
    pub rejected: usize,
    pub rejection_reasons: NativeRejectCountsV1,
    pub ack_progress: usize,
    pub backpressured: usize,
    pub accepted_fragments: usize,
    pub duplicate_fragments: usize,
    pub feedback_sent: usize,
    pub data_sent: usize,
    /// Exact object whose initial send finished during this poll, if requested.
    pub observed_initial_send: Option<[u8; 32]>,
    /// Matching continuation challenge, not an authenticated session.
    pub handshake_challenge_received: bool,
    pub handshakes_sent: usize,
    /// Earliest future continuation wake, never a request to spin on blocked IO.
    pub next_handshake_send: Option<Instant>,
    pub handshake_send_failures: usize,
    pub handshake_transport_unavailable: usize,
    pub receive_errors: usize,
    pub send_failures: usize,
    /// At most the supplied poll quantum. Ownership transfers to the caller;
    /// it must budget retained completions before polling again.
    pub completed: Vec<NativeSendCompletion>,
    /// Process before receiving new application objects. Old business work may
    /// already have committed; this is NOT a rollback or automatic retry.
    pub session_changes: Vec<NativeSessionChange>,
    pub retired_inbound_messages: usize,
}

type ReturnUpdates = (
    tokio::sync::watch::Receiver<Vec<(std::net::SocketAddr, u64)>>,
    u64,
);

fn eligible_return_hint(
    primary_v4: bool,
    paired_ipv4: bool,
    addr: std::net::SocketAddr,
    expiry: u64,
    wall_ms: u64,
) -> bool {
    expiry > wall_ms
        && (addr.is_ipv4() == primary_v4 || (addr.is_ipv4() && paired_ipv4))
        && (!addr.is_ipv4() || expiry <= wall_ms.saturating_add(60_000))
        && addr.port() >= 1024
        && crate::endpoint_observation::is_public_observed_endpoint_v2(addr)
}

#[cfg(feature = "iroh-transport")]
struct PairedOwner {
    #[cfg(windows)]
    source: std::sync::Arc<std::sync::atomic::AtomicU32>,
    primary: std::sync::Arc<dyn super::carrier::NativeDatagramIo>,
    mapping: super::stun::Mapping,
    updates: Option<tokio::sync::mpsc::Receiver<PairedUpdate>>,
}

#[cfg(feature = "iroh-transport")]
pub type PairedUpdate = (
    std::net::Ipv4Addr,
    tokio::sync::oneshot::Sender<std::io::Result<std::net::SocketAddr>>,
);

pub struct NativeObjectLink {
    #[cfg(feature = "iroh-transport")]
    paired_owner: Option<Box<PairedOwner>>,
    pub(crate) return_updates: Option<ReturnUpdates>,
    paired_ipv4: bool,
    endpoint: NativeEndpoint,
    lanes: BTreeMap<u64, Lane>,
    streams: Vec<u64>,
    peers: BTreeMap<String, usize>,
    jobs: BTreeMap<JobKey, NativeObjectSender>,
    order: VecDeque<JobKey>,
    cancellations: BTreeMap<JobKey, NativeSendCancellation>,
    observed_send: Option<[u8; 32]>,
    feedback_turn: usize,
    epoch: u64,
    policy: NativeSendPolicy,
    // One application sequence owner per authenticated peer/stream. Bounded by
    // the existing peer and lane counts; not an admission/entitlement registry.
    application_owners: BTreeMap<(usize, u64, NativeApplicationRole), [u8; 16]>,
    retained_sessions: BTreeMap<usize, [u8; 16]>,
    session_validity: BTreeMap<usize, ([u8; 16], NativeSessionValidity)>,
    diagnostics: Option<Arc<NativeTransferDiagnosticsV1>>,
    ack_trace: Option<Arc<super::diagnostics::ack_trace::Trace>>,
}
impl NativeObjectLink {
    #[cfg(feature = "iroh-transport")]
    pub fn enable_binding_hints(&mut self, handle: super::stun::Mapping) -> Result<()> {
        self.endpoint.enable_binding_hints(handle)
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn attach_paired_ipv4(
        &mut self,
        socket: std::net::UdpSocket,
        handle: super::stun::Mapping,
    ) -> Result<()> {
        #[cfg(windows)]
        let std::net::IpAddr::V4(local) = socket.local_addr()?.ip() else {
            anyhow::bail!("expected a paired IPv4 socket");
        };
        let primary = self.endpoint.attach_paired_ipv4(socket, handle.clone())?;
        self.paired_owner = Some(Box::new(PairedOwner {
            #[cfg(windows)]
            source: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(local.into())),
            primary,
            mapping: handle,
            updates: None,
        }));
        self.paired_ipv4 = true;
        Ok(())
    }

    #[cfg(all(windows, feature = "iroh-transport"))]
    pub(crate) fn paired_source(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicU32>> {
        self.paired_owner.as_ref().map(|owner| owner.source.clone())
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn watch_paired(
        &mut self,
        updates: tokio::sync::mpsc::Receiver<PairedUpdate>,
    ) -> Result<()> {
        let owner = self
            .paired_owner
            .as_mut()
            .context("missing paired listener")?;
        anyhow::ensure!(owner.updates.is_none(), "paired watcher already installed");
        owner.updates = Some(updates);
        Ok(())
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn poll_paired(&mut self, ready: &mut tokio::net::UdpSocket) {
        use std::io;
        let Some(owner) = self.paired_owner.as_mut() else {
            return;
        };
        let Some(rx) = owner.updates.as_mut() else {
            return;
        };
        if rx.is_empty() {
            return;
        }
        let Ok((ip, ack)) = rx.try_recv() else { return };
        if ack.is_closed() {
            return;
        }
        let result = (|| -> io::Result<_> {
            let current = ready.local_addr()?;
            if ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_loopback() != current.ip().is_loopback()
                || !(1..224).contains(&ip.octets()[0])
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if current.ip() == ip {
                return Ok(current);
            }
            // Preserve the selected dynamic port. A conflict leaves the old
            // socket, its readiness handle and all mappings untouched.
            let socket = std::net::UdpSocket::bind((ip, current.port()))?;
            socket.set_nonblocking(true)?;
            let addr = socket.local_addr()?;
            let new_ready = tokio::net::UdpSocket::from_std(socket.try_clone()?)?;
            self.endpoint
                .replace_paired_ipv4(&owner.primary, socket, &owner.mapping)
                .map_err(io::Error::other)?;
            *ready = new_ready;
            #[cfg(windows)]
            owner
                .source
                .store(ip.into(), std::sync::atomic::Ordering::Release);
            Ok(addr)
        })();
        let _ = ack.send(result);
    }
    pub fn new(
        endpoint: NativeEndpoint,
        configs: Vec<NativeLaneConfig>,
        policy: NativeSendPolicy,
    ) -> Result<Self> {
        ensure!(
            (1..=16).contains(&configs.len()),
            "invalid native lane count"
        );
        ensure!(!policy.ttl.is_zero(), "zero native send TTL");
        let peers = endpoint
            .object_peer_indices()
            .map(|i| Ok((endpoint.peer_id(i)?.to_owned(), i)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let ids = peers.keys().cloned().collect::<Vec<_>>();
        let mut lanes = BTreeMap::new();
        for config in configs {
            ensure!(!lanes.contains_key(&config.stream), "duplicate native lane");
            let s = &config.send;
            ensure!(
                (1..=4096).contains(&s.messages)
                    && s.peer_messages > 0
                    && s.peer_messages <= s.messages
                    && s.peer_bytes > 0
                    && s.peer_bytes <= s.bytes,
                "invalid native send limits"
            );
            let receiver = if ids.is_empty() && endpoint.accepts_clients() {
                NativeObjectReceiver::awaiting_authenticated_peers(
                    config.stream,
                    config.domain,
                    config.receive.clone(),
                )?
            } else {
                NativeObjectReceiver::new(
                    config.stream,
                    config.domain,
                    ids.clone(),
                    config.receive.clone(),
                )?
            };
            lanes.insert(
                config.stream,
                Lane {
                    config,
                    receiver,
                    durability: None,
                    send_durability: None,
                    usage: Usage::default(),
                    peers: peers
                        .values()
                        .map(|&peer| (peer, Usage::default()))
                        .collect(),
                    feedback: VecDeque::new(),
                    queued: BTreeSet::new(),
                    pending_feedback: BTreeMap::new(),
                },
            );
        }
        let streams = lanes.keys().copied().collect::<Vec<_>>();
        Ok(Self {
            ack_trace: super::diagnostics::ack_trace::Trace::open(&streams),
            return_updates: None,
            #[cfg(feature = "iroh-transport")]
            paired_owner: None,
            paired_ipv4: false,
            endpoint,
            lanes,
            streams,
            peers,
            jobs: BTreeMap::new(),
            order: VecDeque::new(),
            cancellations: BTreeMap::new(),
            observed_send: None,
            feedback_turn: 0,
            epoch: 0,
            policy,
            application_owners: BTreeMap::new(),
            retained_sessions: BTreeMap::new(),
            session_validity: BTreeMap::new(),
            diagnostics: None,
        })
    }
    /// Enable durable ACK and application delivery on one dedicated lane.
    /// The owner drives this link outside consensus polling so a storage
    /// commit cannot block the consensus transport. Other lanes retain their
    /// existing handoff behavior. The dedicated link must already have one
    /// authenticated peer so startup custody is scoped before loading bytes.
    pub fn new_with_receive_durability_v1(
        endpoint: NativeEndpoint,
        configs: Vec<NativeLaneConfig>,
        policy: NativeSendPolicy,
        stream: u64,
        mut durability: impl NativeReceiveDurabilityV1 + 'static,
    ) -> Result<Self> {
        ensure!(
            endpoint.peer_count() == 1 && !endpoint.accepts_clients(),
            "durable receive requires a dedicated authenticated peer"
        );
        let mut link = Self::new(endpoint, configs, policy)?;
        let peer = link
            .endpoint
            .peer_indices()
            .next()
            .context("durable peer missing")?;
        let lane = link
            .lanes
            .get_mut(&stream)
            .context("unknown durable native lane")?;
        let scope = receive_checkpoint_scope(&link.endpoint, &lane.config, peer)?;
        let peer_id = link.endpoint.peer_id(peer)?;
        let now = Instant::now();
        let wall = checkpoint_wall_ms()?;
        durability.restore_checkpoints(scope, &mut |saved| {
            if let Some(id) = lane
                .receiver
                .restore_pending(peer_id, scope, saved, now, wall)?
            {
                lane.requeue_feedback(peer, id);
            }
            Ok(())
        })?;
        lane.durability = Some(Box::new(durability));
        Ok(link)
    }

    /// Open the protected outbox on a dedicated authenticated application
    /// link before polling. Restored work shares the original scheduler and
    /// its quotas. Persistence can block and belongs outside consensus IO.
    pub fn with_send_durability_v1(
        mut self,
        stream: u64,
        mut durability: impl NativeSendDurabilityV1 + 'static,
    ) -> Result<Self> {
        ensure!(
            self.endpoint.peer_count() == 1
                && !self.endpoint.accepts_clients()
                && self.jobs.is_empty(),
            "open durable outbox before polling a dedicated authenticated peer"
        );
        let peer = self
            .endpoint
            .peer_indices()
            .next()
            .context("durable peer missing")?;
        let lane = self
            .lanes
            .get(&stream)
            .context("unknown durable native lane")?;
        ensure!(
            lane.send_durability.is_none(),
            "durable outbox already installed"
        );
        let scope = send_checkpoint_scope(&self.endpoint, &lane.config, peer)?;
        let domain = lane.config.domain;
        let maximum = lane.config.receive.max_message_bytes;
        durability.restore_pending(scope, &mut |record| {
            let now = Instant::now();
            let Some(deadline) = record.remaining(checkpoint_wall_ms()?, now, self.policy.ttl)?
            else {
                return Ok(());
            };
            let body = Arc::new(OutgoingMessage::with_profile(
                domain,
                record.body,
                maximum,
                FragmentProfile::NativeUdpV2,
            )?);
            ensure!(body.id() == record.object, "outbox object hash mismatch");
            let key = (peer, stream, record.object);
            ensure!(
                !self.jobs.contains_key(&key),
                "duplicate outbox pending record"
            );
            ensure!(
                self.try_send_until(peer, stream, &body, now, deadline)?,
                "outbox exceeds send budget"
            );
            ensure!(
                !record
                    .progress
                    .as_ref()
                    .is_some_and(|progress| progress.done),
                "completed object returned as outbox pending"
            );
            let sender = self
                .jobs
                .get_mut(&key)
                .context("restored outbox job missing")?;
            sender.set_durable_origin(record.logical_session);
            sender.restore_durable_progress(record.progress)?;
            Ok(())
        })?;
        self.lanes
            .get_mut(&stream)
            .expect("validated lane")
            .send_durability = Some(Box::new(durability));
        Ok(self)
    }

    /// The original application session attached to this durable job,
    /// independent of the current authenticated carrier generation.
    pub fn durable_send_origin_v1(
        &self,
        peer: usize,
        stream: u64,
        object: [u8; 32],
    ) -> Option<[u8; 16]> {
        self.jobs.get(&(peer, stream, object))?.durable_origin()
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn observe_listener_mapping(
        &mut self,
        peers: crate::endpoint_observation::ObservationSourcesV2,
    ) -> Result<super::endpoint::observer_refresh::Observation> {
        self.endpoint
            .observe_listener_mapping(peers, Instant::now())
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn observe_paired_socket(&mut self, local: std::net::SocketAddr) -> Result<()> {
        anyhow::ensure!(self.paired_owner.is_some(), "no paired IPv4 socket");
        self.endpoint.observe_paired_socket(local)
    }

    /// Explicit local test observer. It cannot change peer/session or IO state.
    pub fn observe_initial_send(&mut self, object: [u8; 32]) {
        self.observed_send = Some(object);
    }

    pub fn set_diagnostics_v1(&mut self, observer: Arc<NativeTransferDiagnosticsV1>) {
        self.endpoint.set_recovery_diagnostics_v1(observer.clone());
        self.diagnostics = Some(observer);
    }
    /// Adopt a fresh, Finished-verified connection to the SAME peer. Retire
    /// old generation objects through the original session-change owner; their
    /// business outcome is unknown, never an inferred successful delivery.
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    pub fn replace_bound_carrier_v1(
        &mut self,
        peer: usize,
        replacement: NativeEndpoint,
        now: Instant,
    ) -> Result<NativeLinkPoll> {
        replacement.validate_bound_carriers_v1(&self.streams)?;
        let change = self
            .endpoint
            .replace_bound_carrier_v1(peer, replacement, now)?;
        self.process_poll(
            NativePoll {
                session_changes: change.into_iter().collect(),
                ..Default::default()
            },
            now,
            64,
        )
    }

    /// Continue an existing logical session across a fresh, independently
    /// authenticated carrier. Both owners must opt in for the same retained
    /// logical session. The caller must validate the current identity, grant,
    /// application scope and continuity before the old carrier is replaced.
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    pub fn resume_bound_carrier_v1(
        &mut self,
        peer: usize,
        continuity: crate::bound_session::AuthenticatedObjectContinuityV1,
        replacement: NativeEndpoint,
        now: Instant,
        authorize_continuity: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let expected = if continuity.local_restart {
            ensure!(
                !self.retained_sessions.contains_key(&peer)
                    && !self.jobs.keys().any(|(index, _, _)| *index == peer),
                "restart cannot overwrite retained objects"
            );
            None
        } else {
            Some((
                continuity.logical_session,
                continuity.previous_physical_session,
            ))
        };
        ensure!(
            self.application_session_id(peer).zip(self.session_id(peer)) == expected
                && replacement.session_id(0) == Some(continuity.physical_session),
            "recovering carrier does not match the live logical session and generation"
        );
        replacement.validate_bound_carriers_v1(&self.streams)?;
        authorize_continuity()?;
        let identity = self.endpoint.peer_id(peer)?.to_owned();
        let change = self
            .endpoint
            .replace_bound_carrier_v1(peer, replacement, now)?;
        debug_assert_eq!(change.is_none(), continuity.local_restart);
        self.retained_sessions
            .insert(peer, continuity.logical_session);
        for lane in self.lanes.values_mut() {
            lane.feedback.retain(|(index, _)| *index != peer);
            lane.queued.retain(|(index, _)| *index != peer);
            lane.pending_feedback.retain(|(index, _), _| *index != peer);
            let objects = lane
                .receiver
                .feedback_objects(&identity)
                .collect::<Vec<_>>();
            for id in objects {
                lane.requeue_feedback(peer, id);
            }
        }
        for ((index, _, _), sender) in &mut self.jobs {
            if *index == peer {
                sender.rebind_carrier(continuity.physical_session, now);
                if continuity.remote_restart {
                    sender.probe_restarted_receiver();
                }
            }
        }
        Ok(())
    }
    /// Probe the retained, configured UDP route without retiring the carrier.
    /// Only the original fresh UDP handshake can activate the recovered route.
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    pub fn request_udp_recovery_v1(
        &mut self,
        peer: usize,
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        self.endpoint.request_udp_recovery_v1(peer, wall_ms, now)
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn note_response_diagnostic_v1(
        &self,
        request: Option<[u8; 32]>,
        session: [u8; 16],
        stream: u64,
        id: [u8; 32],
        now: Instant,
    ) {
        if let (Some(d), Some(request)) = (
            self.diagnostics
                .as_ref()
                .filter(|d| d.tracks_stream(stream)),
            request,
        ) {
            d.response(request, transfer_tag_v1(session, stream, id), now);
        }
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn diagnostic_transfer_tag_v1(
        &self,
        session: [u8; 16],
        stream: u64,
        id: [u8; 32],
    ) -> Option<[u8; 32]> {
        self.diagnostics
            .as_ref()
            .filter(|d| d.tracks_stream(stream))
            .map(|_| transfer_tag_v1(session, stream, id))
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn note_response_validated_v1(&self, tag: [u8; 32], now: Instant) {
        if let Some(d) = &self.diagnostics {
            d.progress(tag, NativeProgressStageV1::ResponseValidated, 0, now);
        }
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.endpoint.local_addr()
    }
    /// Adopt pinned-peer recovery before polling; no client admission changes.
    /// The enclosing protocol supplies its existing bidirectional AEAD traffic.
    pub fn enable_configured_reconnect_v1(&mut self) -> Result<()> {
        self.endpoint.enable_configured_reconnect_v1()
    }
    #[cfg(feature = "iroh-transport")]
    pub fn set_recovery_authority_v1(
        &mut self,
        keys: BTreeSet<Vec<u8>>,
        authority: crate::novorudp::endpoint::NativeRecoveryAuthorityV1,
    ) -> Result<()> {
        self.endpoint.set_recovery_authority_v1(keys, authority)
    }

    pub fn observe_configured_udp_v1(
        &mut self,
    ) -> Result<super::endpoint::ConfiguredUdpObservationsV1> {
        self.endpoint.observe_configured_udp_v1()
    }

    /// Opt into authenticated UDP route learning before this owner's first I/O.
    /// Does not change pinned identities, lane budgets or object completion.
    pub fn enable_configured_route_learning_v1(&mut self) -> Result<()> {
        self.endpoint.enable_configured_route_learning_v1()
    }
    pub fn local_identity(&self) -> &[u8] {
        self.endpoint.local_identity()
    }
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    pub(crate) fn identity_verifier(&self) -> &crate::product_overlay::TransportIdentity {
        self.endpoint.identity_verifier()
    }
    pub fn session_id(&self, peer: usize) -> Option<[u8; 16]> {
        self.endpoint.session_id(peer)
    }
    pub fn application_session_id(&self, peer: usize) -> Option<[u8; 16]> {
        self.session_id(peer).map(|session| {
            self.retained_sessions
                .get(&peer)
                .copied()
                .unwrap_or(session)
        })
    }
    /// Actual active route only, not a claimed advertised address.
    pub fn peer_route(&self, peer: usize) -> Result<super::carrier::NativeRoute> {
        self.endpoint.peer_route(peer)
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn reverse_application(
        &mut self,
        peer: usize,
        client: Option<&crate::product_overlay::TransportIdentity>,
        now: Instant,
    ) -> Result<()> {
        self.endpoint.reverse_application(
            peer,
            client,
            now,
            crate::native_application::PULSE_INTERVAL * 2,
        )
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn finish_reverse_application(&mut self, now: Instant) -> Result<bool> {
        let Some(change) = self.endpoint.finish_reverse_application(now) else {
            return Ok(false);
        };
        let _ = self.process_poll(
            NativePoll {
                session_changes: vec![change],
                ..Default::default()
            },
            now,
            64,
        )?;
        Ok(true)
    }

    #[cfg(feature = "iroh-transport")]
    pub fn reverse_offer_received(&self, now: Instant) -> bool {
        self.endpoint.reverse_offer_received(now)
    }

    pub fn peer_last_authenticated(&self, peer: usize) -> Option<Instant> {
        self.endpoint.peer_last_authenticated(peer)
    }
    pub fn peer_id(&self, peer: usize) -> Result<&str> {
        self.endpoint.peer_id(peer)
    }
    /// Read-only, local listener demand for the existing resource owner. A
    /// rejected datagram is not evidence of authenticated admission demand.
    pub fn client_admission_snapshot_v1(
        &self,
        now: Instant,
    ) -> Option<NativeClientAdmissionSnapshotV1> {
        self.endpoint.client_admission_snapshot_v1(now)
    }

    pub fn peer_index(&self, identity: &str) -> Option<usize> {
        self.peers.get(identity).copied()
    }

    pub fn peer_count(&self) -> usize {
        self.endpoint.peer_count()
    }
    pub fn peer_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.endpoint.peer_indices()
    }
    /// Called by the original owner with its active business/Watch/response
    /// handles. Reclaim only idle dynamic identities when capacity is needed;
    /// no admitted operation, incomplete object or queued ACK is displaced.
    pub fn retire_idle_clients(
        &mut self,
        now: Instant,
        idle_for: Duration,
        protected: &BTreeSet<usize>,
        capacity: usize,
    ) -> Result<Vec<NativePeerRetirement>> {
        ensure!(!idle_for.is_zero(), "zero client idle observation");
        if !self.endpoint.update_client_capacity(capacity)?
            || !self.endpoint.needs_client_capacity(now)
        {
            return Ok(Vec::new());
        }
        let mut retired = Vec::new();
        for peer in self.endpoint.idle_client_candidates(now, idle_for) {
            if !self.endpoint.needs_client_capacity(now) {
                break;
            }
            let identity = self.endpoint.peer_id(peer)?.to_owned();
            if protected.contains(&peer)
                || self.jobs.keys().any(|key| key.0 == peer)
                || self.lanes.values().any(|lane| {
                    lane.receiver.has_pending_peer(&identity)
                        || lane.feedback.iter().any(|(p, _)| *p == peer)
                        || lane.queued.iter().any(|(p, _)| *p == peer)
                        || lane.pending_feedback.keys().any(|(p, _)| *p == peer)
                })
            {
                continue;
            }
            if let Some((_, validity)) = self.session_validity.remove(&peer) {
                validity.invalidate();
            }
            self.application_owners.retain(|(p, _, _), _| *p != peer);
            self.retained_sessions.remove(&peer);
            for lane in self.lanes.values_mut() {
                lane.receiver.retire_authenticated_peer(&identity);
                lane.peers.remove(&peer);
            }
            self.peers.remove(&identity);
            retired.push(self.endpoint.retire_client(peer)?);
        }
        Ok(retired)
    }
    pub fn session_validity(&mut self, peer: usize) -> Result<NativeSessionValidity> {
        let session = self
            .application_session_id(peer)
            .context("peer not authenticated")?;
        let entry = self
            .session_validity
            .entry(peer)
            .or_insert_with(|| (session, NativeSessionValidity::new()));
        if entry.0 != session {
            entry.1.invalidate();
            *entry = (session, NativeSessionValidity::new());
        }
        Ok(entry.1.clone())
    }
    /// Prevent dropping/recreating an application adapter from resetting replay
    /// counters on the SAME authenticated session. Only a genuinely new session
    /// may acquire this slot again; there is deliberately no reset/unclaim API.
    pub fn claim_application_session(
        &mut self,
        peer: usize,
        stream: u64,
        domain: [u8; 32],
        role: NativeApplicationRole,
    ) -> Result<[u8; 16]> {
        ensure!(
            self.lanes
                .get(&stream)
                .is_some_and(|l| l.config.domain == domain),
            "application lane/domain mismatch"
        );
        let session = self
            .application_session_id(peer)
            .context("application peer not authenticated")?;
        ensure!(
            self.application_owners.get(&(peer, stream, role)) != Some(&session),
            "application session already owned"
        );
        self.application_owners
            .insert((peer, stream, role), session);
        Ok(session)
    }
    /// Scheduling hint only. The first chunk has not passed full object verification.
    /// Neither the prefix nor this progress count establishes delivery or authority.
    pub fn pending_receive_progress(
        &self,
        peer: usize,
        stream: u64,
        now: Instant,
        matches: impl Fn(&[u8]) -> bool,
    ) -> Option<([u8; 32], usize)> {
        self.lanes.get(&stream)?.receiver.pending_receive_progress(
            self.peer_id(peer).ok()?,
            now,
            matches,
        )
    }

    pub fn pending_messages(&self, stream: u64) -> Result<usize> {
        Ok(self
            .lanes
            .get(&stream)
            .context("unknown native lane")?
            .receiver
            .pending_messages())
    }
    pub fn reserved_bytes(&self, stream: u64) -> Result<usize> {
        Ok(self
            .lanes
            .get(&stream)
            .context("unknown native lane")?
            .receiver
            .reserved_bytes())
    }
    /// Local scheduling advice only. Zero leaves demand with the caller.
    /// This is neither remote custody nor a reservation. try_send rechecks
    /// both budgets and the session when the original message is ready.
    pub fn outbound_offer_bytes(&self, peer: usize, stream: u64) -> usize {
        let Some(lane) = self.lanes.get(&stream) else {
            return 0;
        };
        let Some(usage) = lane.peers.get(&peer) else {
            return 0;
        };
        let limits = &lane.config.send;
        if !usage.fits(1, limits.peer_messages, limits.peer_bytes)
            || !lane.usage.fits(1, limits.messages, limits.bytes)
        {
            return 0;
        }
        let free = (limits.peer_bytes - usage.bytes).min(limits.bytes - lane.usage.bytes);
        self.jobs
            .range((peer, stream, [0; 32])..=(peer, stream, [u8::MAX; 32]))
            .filter_map(|(_, job)| job.recovering_offer_bytes())
            .fold(free, usize::min)
    }

    pub fn outbound_usage(&self, stream: u64) -> Result<(usize, usize)> {
        let u = self
            .lanes
            .get(&stream)
            .context("unknown native lane")?
            .usage;
        Ok((u.messages, u.bytes))
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn set_return_paths(
        &mut self,
        paths: Vec<std::net::SocketAddr>,
        until: Option<Instant>,
    ) {
        self.endpoint.set_return_paths(paths, until);
    }

    /// The endpoint's node-wide wire allowance, if one is configured.
    pub fn wire_usage_v1(&mut self, now: Instant) -> Option<super::wire_budget::NativeWireUsage> {
        self.endpoint.wire_usage_v1(now)
    }
    pub fn update_wire_budget_v1(&mut self, bytes_per_minute: u64, now: Instant) -> Result<()> {
        self.endpoint.update_wire_budget_v1(bytes_per_minute, now)
    }
    /// Encoding/hash belongs to the assembly caller. False leaves its original
    /// Arc untouched; duplicate in-flight work does not reset repair or TTL.
    pub fn try_send(
        &mut self,
        peer: usize,
        stream: u64,
        body: &Arc<OutgoingMessage>,
        now: Instant,
    ) -> Result<bool> {
        let deadline = now
            .checked_add(self.policy.ttl)
            .context("native send deadline overflow")?;
        self.try_send_until(peer, stream, body, now, deadline)
    }

    /// A short operation can finish before the transport's normal repair TTL.
    /// Reusing an in-flight object never restarts or extends its original TTL.
    pub fn try_send_until(
        &mut self,
        peer: usize,
        stream: u64,
        body: &Arc<OutgoingMessage>,
        now: Instant,
        deadline: Instant,
    ) -> Result<bool> {
        ensure!(now < deadline, "native send operation deadline");
        self.endpoint.peer_id(peer)?;
        let logical_session = self.application_session_id(peer);
        let lane = self.lanes.get_mut(&stream).context("unknown native lane")?;
        ensure!(
            body.profile() == FragmentProfile::NativeUdpV2
                && body.domain() == lane.config.domain
                && body.byte_len() <= lane.config.receive.max_message_bytes,
            "native outgoing object scope/shape mismatch"
        );
        let key = (peer, stream, body.id());
        if let Some(sender) = self.jobs.get(&key) {
            // A retired job still owns its quota until its completion is handed
            // back. Identical bytes in a new session are not that old job.
            return Ok(self.endpoint.session_id(peer) == Some(sender.session_id()));
        }
        let Some(session) = self.endpoint.session_id(peer) else {
            return Ok(false);
        };
        let bytes = body.byte_len();
        let limits = &lane.config.send;
        if !lane.usage.fits(bytes, limits.messages, limits.bytes)
            || !lane
                .peers
                .get(&peer)
                .context("missing native peer usage")?
                .fits(bytes, limits.peer_messages, limits.peer_bytes)
        {
            return Ok(false);
        }
        let mut sender = NativeObjectSender::new(
            body.clone(),
            session,
            stream,
            self.policy.window.clone(),
            self.policy.pacing.clone(),
            now,
            self.policy.ttl.min(deadline.duration_since(now)),
        )?;
        sender.ack_trace = self.ack_trace.as_ref().map(|t| (peer, Arc::clone(t)));
        if !self.endpoint.peer_uses_reliable_carrier(peer)
            && body.frame_count() == 1
            && logical_session.is_some_and(|id| {
                [
                    NativeApplicationRole::Client,
                    NativeApplicationRole::Service,
                ]
                .iter()
                .any(|&role| self.application_owners.get(&(peer, stream, role)) == Some(&id))
            })
        {
            sender.stagger_application_copies();
        }
        // Even an object that fits in one window can have repairs in flight
        // long after its last initial write. Its first pass still fits whole.
        if !self.endpoint.peer_uses_reliable_carrier(peer) && body.frame_count() > 1 {
            sender.pace_initial_udp();
        }
        if let Some(custody) = lane.send_durability.as_mut() {
            let scope = send_checkpoint_scope(&self.endpoint, &lane.config, peer)?;
            let now_wall = checkpoint_wall_ms()?;
            let remaining = sender.deadline().saturating_duration_since(Instant::now());
            let pending = NativeSendEnqueueV1::staged(
                body,
                logical_session.context("durable send requires an authenticated session")?,
                now_wall,
                remaining,
            )?;
            custody
                .commit_enqueue(scope, &pending)
                .context("persist outbound object before sending")?;
            sender.set_durable_origin(pending.logical_session);
        }
        if let Some(d) = self
            .diagnostics
            .as_ref()
            .filter(|d| d.tracks_stream(stream))
        {
            sender.enable_diagnostics_v1();
            d.progress(
                transfer_tag_v1(session, stream, body.id()),
                NativeProgressStageV1::SendAdmitted,
                body.frame_count() as u64,
                now,
            );
        }
        lane.usage.add(bytes);
        lane.peers
            .get_mut(&peer)
            .context("missing native peer usage")?
            .add(bytes);
        self.jobs.insert(key, sender);
        self.order.push_back(key);
        Ok(true)
    }
    /// Cancel only this retained object handle. An equal digest from another
    /// caller is not ownership of the queued send. Quota is returned by poll.
    pub fn cancel_send(&mut self, peer: usize, stream: u64, body: &Arc<OutgoingMessage>) -> bool {
        let Some(sender) = self.jobs.get_mut(&(peer, stream, body.id())) else {
            return false;
        };
        if !Arc::ptr_eq(sender.body(), body) {
            return false;
        }
        sender.cancel();
        true
    }

    /// Retain the caller's one-way cancellation signal with the SAME send job.
    /// Re-enqueue cannot replace its owner, restart its deadline or revive it.
    pub fn try_send_cancellable_until(
        &mut self,
        peer: usize,
        stream: u64,
        body: &Arc<OutgoingMessage>,
        now: Instant,
        deadline: Instant,
        cancellation: &NativeSendCancellation,
    ) -> Result<bool> {
        ensure!(!cancellation.is_cancelled(), "native send cancelled");
        let key = (peer, stream, body.id());
        if self.jobs.contains_key(&key) {
            ensure!(
                self.cancellations
                    .get(&key)
                    .is_some_and(|old| Arc::ptr_eq(&old.0, &cancellation.0)),
                "native send cancellation owner mismatch"
            );
        }
        let accepted = self.try_send_until(peer, stream, body, now, deadline)?;
        if accepted {
            self.cancellations.insert(key, cancellation.clone());
        }
        Ok(accepted)
    }
    pub fn poll(&mut self, wall_ms: u64, now: Instant, quantum: usize) -> Result<NativeLinkPoll> {
        // Use only bound families, within the same wire budget and cadence.
        if let Some((updates, next_expiry)) = &mut self.return_updates {
            match updates.has_changed() {
                Err(_) => {
                    self.endpoint.set_return_paths(Vec::new(), None);
                    self.return_updates = None;
                }
                changed if matches!(changed, Ok(true)) || wall_ms >= *next_expiry => {
                    let primary_v4 = self.endpoint.local_addr()?.is_ipv4();
                    let snapshot = updates.borrow_and_update();
                    *next_expiry = u64::MAX;
                    let mut paths = Vec::new();
                    for &(addr, expiry) in snapshot.iter() {
                        if eligible_return_hint(primary_v4, self.paired_ipv4, addr, expiry, wall_ms)
                        {
                            *next_expiry = (*next_expiry).min(expiry);
                            paths.push(addr);
                        }
                    }
                    paths.sort_unstable();
                    paths.dedup();
                    self.endpoint.set_return_paths(paths, None);
                }
                _ => {}
            }
        }
        let received = self.endpoint.poll(wall_ms, now, quantum)?;
        self.process_poll(received, now, quantum)
    }

    /// Reuse the same authenticated endpoint and object state machine when the
    /// original socket owner supplies datagrams. The receiver must be bounded
    /// and nonblocking; it preserves source addresses and encrypted wire bytes.
    /// `Ok(None)` consumes one poll turn used by the owner's other protocol.
    /// This does not accept pre-authenticated frames or bypass endpoint budgets.
    pub fn poll_with_receiver<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        receiver: F,
    ) -> Result<NativeLinkPoll>
    where
        F: FnMut(&mut [u8]) -> std::io::Result<Option<(usize, SocketAddr)>>,
    {
        let received = self
            .endpoint
            .poll_with_receiver(wall_ms, now, quantum, receiver)?;
        self.process_poll(received, now, quantum)
    }

    pub fn poll_with_owned_receiver<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        receiver: F,
    ) -> Result<NativeLinkPoll>
    where
        F: FnMut() -> std::io::Result<Option<(Vec<u8>, SocketAddr)>>,
    {
        let received = self
            .endpoint
            .poll_with_owned_receiver(wall_ms, now, quantum, receiver)?;
        self.process_poll(received, now, quantum)
    }

    fn process_poll(
        &mut self,
        received: NativePoll,
        now: Instant,
        quantum: usize,
    ) -> Result<NativeLinkPoll> {
        let NativePoll {
            frames,
            rejected_datagrams,
            rejection_reasons,
            handshake_send_failures,
            handshake_transport_unavailable,
            receive_errors,
            session_changes,
            ..
        } = received;
        // Handles are monotonic and never rebound; sparse retired identities
        // consume no per-peer state. Pending fresh-secret confirmations cannot
        // submit objects until the endpoint activates their authenticated session.
        for index in self.endpoint.object_peer_indices() {
            let id = self.endpoint.peer_id(index)?.to_owned();
            if !self.peers.contains_key(&id) {
                for lane in self.lanes.values_mut() {
                    lane.receiver.admit_authenticated_peer(id.clone())?;
                    lane.peers.insert(index, Usage::default());
                }
                self.peers.insert(id, index);
            }
        }
        let mut report = NativeLinkPoll {
            received_datagrams: received.received_datagrams,
            rejected: rejected_datagrams,
            handshakes_sent: received.handshakes_sent,
            next_handshake_send: received.next_handshake_send,
            handshake_challenge_received: received.handshake_challenge_received,
            rejection_reasons,
            handshake_send_failures,
            handshake_transport_unavailable,
            receive_errors,
            session_changes,
            ..Default::default()
        };
        for change in &report.session_changes {
            self.retained_sessions.remove(&change.peer);
            if let Some((_, validity)) = self.session_validity.remove(&change.peer) {
                validity.invalidate();
            }
            let id = self.endpoint.peer_id(change.peer)?;
            for lane in self.lanes.values_mut() {
                report.retired_inbound_messages += lane.receiver.retire_peer_session(id);
                lane.feedback.retain(|(peer, _)| *peer != change.peer);
                lane.queued.retain(|(peer, _)| *peer != change.peer);
                // The endpoint already retired that exact session and its IO.
                lane.pending_feedback
                    .retain(|(peer, _), _| *peer != change.peer);
            }
            for ((peer, _, _), sender) in &mut self.jobs {
                if *peer == change.peer {
                    sender.retire_session();
                }
            }
        }
        for lane in self.lanes.values_mut() {
            lane.receiver.expire(now);
        }
        for received in frames {
            let frame = received.frame();
            let stream = frame.stream_id;
            let Some(lane) = self.lanes.get_mut(&stream) else {
                report.rejected += 1;
                report
                    .rejection_reasons
                    .record(NativeRejectReasonV1::UnknownStream);
                continue;
            };
            if frame.kind == NovoRudpTransportFrameKindV0::Ack {
                let Some(id) = frame.payload.get(8..40) else {
                    report.rejected += 1;
                    report
                        .rejection_reasons
                        .record(NativeRejectReasonV1::AckShort);
                    continue;
                };
                let key = (received.peer(), stream, id.try_into()?);
                if let Some(sender) = self.jobs.get_mut(&key) {
                    if self
                        .cancellations
                        .get(&key)
                        .is_some_and(NativeSendCancellation::is_cancelled)
                    {
                        sender.cancel();
                    }
                    if sender.status() == ObjectSendState::Sending {
                        let before = sender.acknowledged_best_v1();
                        let mut custody_error = None;
                        let decision = {
                            let _cost =
                                super::diagnostics::io_span(super::diagnostics::IoPhase::AckAccept);
                            if let Some(custody) = lane.send_durability.as_mut() {
                                sender.on_ack_committing(
                                    frame,
                                    now,
                                    Some(&mut |progress: &NativeSendProgressV1| {
                                        let result = send_checkpoint_scope(
                                            &self.endpoint,
                                            &lane.config,
                                            key.0,
                                        )
                                        .and_then(|scope| {
                                            custody.commit_feedback(scope, key.2, progress)
                                        });
                                        if let Err(error) = result {
                                            custody_error = Some(error);
                                            anyhow::bail!("durable send feedback commit failed");
                                        }
                                        Ok(())
                                    }),
                                )
                            } else {
                                sender.on_ack(frame, now)
                            }
                        };
                        if let Some(error) = custody_error {
                            return Err(
                                error.context("persist outbound ACK or DONE before advancing")
                            );
                        }
                        if let Some(d) = self
                            .diagnostics
                            .as_ref()
                            .filter(|d| d.tracks_stream(stream))
                        {
                            if matches!(&decision, Ok(result) if !matches!(result, NovoRudpSenderRepairDecision::StaleAck { .. }))
                            {
                                let (epoch, missing, first_missing) = sender.feedback_state_v1();
                                d.feedback(
                                    transfer_tag_v1(
                                        sender.session_id(),
                                        stream,
                                        sender.body().id(),
                                    ),
                                    false,
                                    epoch,
                                    missing,
                                    first_missing,
                                    Instant::now(),
                                );
                            }
                        }
                        if decision.is_err() {
                            report.rejected += 1;
                            report
                                .rejection_reasons
                                .record(NativeRejectReasonV1::ObjectAck);
                        } else if sender.acknowledged_best_v1() > before {
                            report.ack_progress += 1;
                            if let Some(d) = self
                                .diagnostics
                                .as_ref()
                                .filter(|d| d.tracks_stream(stream))
                            {
                                d.progress(
                                    transfer_tag_v1(
                                        sender.session_id(),
                                        stream,
                                        sender.body().id(),
                                    ),
                                    NativeProgressStageV1::AckProgress,
                                    sender.acknowledged_best_v1(),
                                    Instant::now(),
                                );
                            }
                        }
                    }
                }
            } else {
                let mut custody_error = None;
                let record = |event| {
                    super::diagnostics::frame_traffic(event, frame, received.wire_bytes);
                    if let Some(trace) = &self.ack_trace {
                        trace.fragment(received.peer(), frame, event, received.wire_bytes);
                    }
                };
                let admission = lane.receiver.accept_received_observed(
                    &received,
                    now,
                    |observation| {
                        use super::diagnostics::Traffic;
                        use super::fragments::FragmentObservation;
                        let event = match observation {
                            FragmentObservation::Accepted { .. } => Traffic::FragmentAccepted,
                            FragmentObservation::Duplicate { completed: false } => {
                                Traffic::FragmentDuplicate
                            }
                            FragmentObservation::Duplicate { completed: true } => {
                                Traffic::FragmentHistory
                            }
                        };
                        record(event);
                        if let Some(d) = self
                            .diagnostics
                            .as_ref()
                            .filter(|d| d.tracks_stream(stream))
                        {
                            // The callback only runs after the original binding/shape checks.
                            d.fragment(
                                transfer_tag_v1(
                                    frame.session_id,
                                    stream,
                                    frame.payload[40..72]
                                        .try_into()
                                        .expect("validated fragment"),
                                ),
                                observation,
                                frame.sequence,
                                frame.kind == NovoRudpTransportFrameKindV0::Repair,
                                Instant::now(),
                            );
                        }
                    },
                    |id| {
                        let Some(durability) = lane.durability.as_mut() else {
                            return Ok(None);
                        };
                        let result =
                            receive_checkpoint_scope(&self.endpoint, &lane.config, received.peer())
                                .and_then(|scope| durability.completed_length(scope, id));
                        match result {
                            Ok(length) => Ok(length),
                            Err(error) => {
                                custody_error = Some(error);
                                anyhow::bail!("durable receive completion lookup failed");
                            }
                        }
                    },
                );
                if let Some(error) = custody_error {
                    return Err(
                        error.context("read durable receive completion before admitting object")
                    );
                }
                match admission {
                    Ok(FragmentAdmission::Backpressure) => {
                        report.backpressured += 1;
                        record(super::diagnostics::Traffic::FragmentBackpressure);
                    }
                    Ok(admission) => {
                        if admission == FragmentAdmission::Accepted {
                            report.accepted_fragments += 1;
                        } else {
                            report.duplicate_fragments += 1;
                        }
                        // Reliable bound carriers already deliver initial data in order.
                        // Report window progress without adding a second per-fragment
                        // ACK stream. Completion still ACKs only after poll_complete's
                        // whole-object verification; probes/repairs remain immediate.
                        // Deferred writes alone are not evidence of a reliable carrier.
                        if !self.endpoint.peer_uses_reliable_carrier(received.peer())
                            || admission != FragmentAdmission::Accepted
                            || frame.kind != NovoRudpTransportFrameKindV0::Data
                            || frame.sequence % OBJECT_WINDOW == OBJECT_WINDOW - 1
                        {
                            lane.feedback(received.peer(), frame.payload[40..72].try_into()?);
                        }
                    }
                    Err(_) => {
                        record(super::diagnostics::Traffic::FragmentRejected);
                        report.rejected += 1;
                        report
                            .rejection_reasons
                            .record(NativeRejectReasonV1::ObjectFragment);
                    }
                }
            }
        }
        if let Some(d) = &self.diagnostics {
            d.reject(report.rejection_reasons, now);
        }
        self.poll_feedback(now, quantum, &mut report)?;
        // Fair across retained jobs, with no per-object wait for an ACK.
        let queued = self.order.len();
        let mut visited = 0;
        for _ in 0..quantum.min(self.order.len()) {
            visited += 1;
            let key = self.order.pop_front().expect("bounded job count");
            let sender = self.jobs.get_mut(&key).expect("retained send job");
            let cancelled = self
                .cancellations
                .get(&key)
                .is_some_and(NativeSendCancellation::is_cancelled);
            if cancelled {
                sender.cancel();
            }
            if sender.status() == ObjectSendState::Sending {
                let sent =
                    self.endpoint
                        .poll_object(key.0, sender, now, quantum - report.data_sent);
                if let (Some(d), Some(progress)) =
                    (&self.diagnostics, sender.diagnostic_progress_v1())
                {
                    d.send_progress(
                        transfer_tag_v1(sender.session_id(), key.1, key.2),
                        progress,
                        now,
                    );
                }
                if self.observed_send == Some(key.2) && sender.initial_send_complete() {
                    report.observed_initial_send = self.observed_send.take();
                }
                match sent {
                    Ok(sent) => report.data_sent += sent,
                    Err(error) if self.endpoint.recoverable_carrier_failure(key.0, &error) => {
                        // No cursor/completion advances. The failed stream
                        // remains terminal; fresh authentication or the SAME
                        // object's original TTL resolves retained ownership.
                        report.send_failures += 1;
                    }
                    Err(error) if error.downcast_ref::<std::io::Error>().is_some() => {
                        report.send_failures += 1
                    }
                    Err(error) => {
                        self.order.push_front(key);
                        return Err(error);
                    }
                }
            }
            if sender.status() == ObjectSendState::Sending {
                self.order.push_back(key);
                if report.data_sent == quantum
                    || (report.data_sent > 0 && self.endpoint.peer_uses_deferred_writes(key.0))
                {
                    break;
                }
                continue;
            }
            // A complete ACK can arrive while a redundant repair frame is
            // partially written. Drain that frame under the original deadline
            // before releasing quota. Cancelling/expiring a partial stream is
            // still fatal; successful completion must not trigger cancellation.
            if self.endpoint.session_id(key.0) == Some(sender.session_id()) {
                if sender.status() == ObjectSendState::Delivered
                    && !cancelled
                    && now < sender.deadline()
                {
                    match self.endpoint.drain_object_send(key.0, key.1, key.2, now) {
                        Ok(true) => {}
                        Ok(false) => {
                            self.order.push_back(key);
                            continue;
                        }
                        Err(error) if self.endpoint.recoverable_carrier_failure(key.0, &error) => {
                            // Delivered was established by a genuine complete
                            // ACK above, never by this failed redundant write.
                            // Its reservation is already settled as unknown;
                            // the terminal stream cannot accept another frame.
                            report.send_failures += 1;
                        }
                        Err(error) => {
                            self.order.push_front(key);
                            return Err(error);
                        }
                    }
                } else if let Err(error) = self.endpoint.cancel_object_send(key.0, key.1, key.2) {
                    if self.endpoint.recoverable_carrier_failure(key.0, &error) {
                        report.send_failures += 1;
                    } else {
                        self.order.push_front(key);
                        return Err(error);
                    }
                }
            }
            if matches!(
                sender.status(),
                ObjectSendState::Cancelled | ObjectSendState::Expired
            ) {
                let lane = self.lanes.get_mut(&key.1).expect("configured lane");
                if let Some(custody) = lane.send_durability.as_mut() {
                    let result = send_checkpoint_scope(&self.endpoint, &lane.config, key.0)
                        .and_then(|scope| custody.commit_cancel(scope, key.2));
                    if let Err(error) = result {
                        self.order.push_front(key);
                        return Err(
                            error.context("persist outbound retirement before releasing object")
                        );
                    }
                }
            }
            let sender = self.jobs.remove(&key).expect("finished send job");
            self.cancellations.remove(&key);
            let state = sender.status();
            let diagnostic_tag = self
                .diagnostics
                .as_ref()
                .filter(|d| d.tracks_stream(key.1))
                .map(|d| {
                    let tag = transfer_tag_v1(sender.session_id(), key.1, key.2);
                    d.send_finished(
                        tag,
                        match state {
                            ObjectSendState::Sending => unreachable!("completed active sender"),
                            ObjectSendState::Delivered => "delivered",
                            ObjectSendState::Expired => "expired",
                            ObjectSendState::SessionReplaced => "session_replaced",
                            ObjectSendState::Cancelled => "cancelled",
                        },
                        Instant::now(),
                    );
                    tag
                });
            if state == ObjectSendState::Delivered {
                if let Some(d) = self.diagnostics.as_ref().filter(|d| d.tracks_stream(key.1)) {
                    d.progress(
                        transfer_tag_v1(sender.session_id(), key.1, key.2),
                        NativeProgressStageV1::TransportDone,
                        0,
                        Instant::now(),
                    );
                }
            }
            let traffic = sender.traffic();
            let body = sender.into_body();
            let lane = self.lanes.get_mut(&key.1).expect("configured lane");
            lane.usage.remove(body.byte_len());
            lane.peers
                .get_mut(&key.0)
                .context("missing native peer usage")?
                .remove(body.byte_len());
            report.completed.push(NativeSendCompletion {
                peer: key.0,
                stream: key.1,
                state,
                body,
                diagnostic_tag,
                traffic,
            });
        }
        // ACK-first alone can starve data, and data-first alone can starve ACKs.
        if let Some(d) = &self.diagnostics {
            d.send_poll(
                queued,
                visited,
                quantum,
                report.data_sent,
                self.endpoint.uses_deferred_writes(),
            );
        }
        // A deferred completion releases one slot: give feedback one bounded
        // opportunity after data completion instead of queuing another body.
        if self.endpoint.uses_deferred_writes()
            && report.data_sent > 0
            && report.feedback_sent < quantum
        {
            self.poll_feedback(now, quantum - report.feedback_sent, &mut report)?;
        }
        Ok(report)
    }
    fn poll_feedback(
        &mut self,
        now: Instant,
        quantum: usize,
        report: &mut NativeLinkPoll,
    ) -> Result<()> {
        // Control/body/ingress feedback have independent bounded hint queues.
        let _cost = super::diagnostics::io_span(super::diagnostics::IoPhase::Feedback);
        let mut empty_lanes = 0;
        for _ in 0..quantum {
            let stream = self.streams[self.feedback_turn];
            self.feedback_turn = (self.feedback_turn + 1) % self.streams.len();
            let lane = self.lanes.get_mut(&stream).expect("configured lane");
            let Some((peer, id)) = lane.feedback.pop_front() else {
                empty_lanes += 1;
                // A complete empty round cannot produce work in this poll.
                if empty_lanes == self.streams.len() {
                    break;
                }
                continue;
            };
            empty_lanes = 0;
            lane.queued.remove(&(peer, id));
            let Some(session) = self.endpoint.session_id(peer) else {
                continue;
            };
            let key = (peer, id);
            let epoch = if let Some(pending) = lane.pending_feedback.get(&key) {
                pending.frame.ack_epoch
            } else {
                self.epoch = self
                    .epoch
                    .checked_add(1)
                    .context("native ACK epoch exhausted")?;
                self.epoch
            };
            // Expiry still cancels the write. Capacity eviction alone must
            // not truncate an authenticated frame already in flight.
            let ack = {
                let _cost = super::diagnostics::io_span(super::diagnostics::IoPhase::AckPrepare);
                lane.receiver.transport_feedback(
                    self.endpoint.peer_id(peer)?,
                    id,
                    session,
                    epoch,
                    now,
                )?
            };
            let draining_evicted = ack.is_none();
            if let Some(ack) = ack {
                if !ack.receiver_done && !lane.pending_feedback.contains_key(&key) {
                    if let Some(durability) = lane.durability.as_mut() {
                        let checkpoint = (|| {
                            let scope =
                                receive_checkpoint_scope(&self.endpoint, &lane.config, peer)?;
                            lane.receiver.commit_pending_checkpoint(
                                self.endpoint.peer_id(peer)?,
                                id,
                                scope,
                                Instant::now(),
                                checkpoint_wall_ms()?,
                                |snapshot| durability.commit_checkpoint(scope, id, snapshot),
                            )
                        })();
                        if let Err(error) = checkpoint {
                            lane.requeue_feedback(peer, id);
                            return Err(error.context("persist receive progress before ACK"));
                        }
                    }
                }
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    lane.pending_feedback.entry(key)
                {
                    entry.insert(PendingFeedback {
                        original_deadline: if self.endpoint.peer_uses_deferred_writes(peer) {
                            lane.receiver
                                .feedback_deadline(self.endpoint.peer_id(peer)?, id)
                        } else {
                            None
                        },
                        frame: encode_object_ack(id, stream, &ack)?,
                        trace_window: self.ack_trace.as_ref().map(|_| (&ack).into()),
                        dirty: false,
                        evidence: self
                            .diagnostics
                            .as_ref()
                            .filter(|d| d.tracks_stream(stream))
                            .map(|_| {
                                (
                                    ack.header.epoch,
                                    ack.missing_count,
                                    ack.current_window.map(|w| w.start),
                                )
                            }),
                    });
                }
            } else if !lane.pending_feedback.get(&key).is_some_and(|pending| {
                // Bounded completion history can evict a verified object while
                // its ACK is mid-frame. Finish only the already sealed write
                // on this session. Never issue a fresh ACK from stale history.
                pending.original_deadline.is_some_and(|d| now < d)
                    && self.endpoint.retains_feedback(peer, &pending.frame)
            }) {
                if let Err(error) = self.endpoint.cancel_feedback_send(peer, stream, id) {
                    if self.endpoint.recoverable_carrier_failure(peer, &error) {
                        report.send_failures += 1;
                    } else {
                        lane.requeue_feedback(peer, id);
                        return Err(error);
                    }
                }
                lane.pending_feedback.remove(&key);
                continue;
            }
            let pending = lane
                .pending_feedback
                .get(&key)
                .expect("prepared native ACK");
            match self.endpoint.try_send(peer, &pending.frame) {
                Ok(true) => {
                    if draining_evicted {
                        crate::duplex::product_relay::relay_trace(
                            &session,
                            format_args!("native_feedback_drained_after_eviction"),
                        );
                    }
                    report.feedback_sent += 1;
                    let pending = lane
                        .pending_feedback
                        .remove(&key)
                        .expect("completed native ACK");
                    if let (Some(trace), Some(window)) = (&self.ack_trace, pending.trace_window) {
                        trace.sent_ack(peer, &pending.frame, window);
                    }
                    if let (Some(d), Some((epoch, missing, first_missing))) =
                        (&self.diagnostics, pending.evidence)
                    {
                        d.feedback(
                            transfer_tag_v1(session, stream, id),
                            true,
                            epoch,
                            missing,
                            first_missing,
                            Instant::now(),
                        );
                    }
                    if pending.dirty {
                        lane.feedback(peer, id);
                    }
                    // Let data use the freed slot before queuing another ACK.
                    if self.endpoint.peer_uses_deferred_writes(peer) {
                        break;
                    }
                }
                Ok(false) => lane.requeue_feedback(peer, id),
                Err(error) if self.endpoint.recoverable_carrier_failure(peer, &error) => {
                    report.send_failures += 1;
                    lane.requeue_feedback(peer, id);
                }
                Err(error) if error.downcast_ref::<std::io::Error>().is_some() => {
                    report.send_failures += 1;
                    lane.requeue_feedback(peer, id);
                }
                Err(error) => {
                    lane.requeue_feedback(peer, id);
                    return Err(error);
                }
            }
        }
        Ok(())
    }
    /// Export a pending object's received fragments for encrypted persistence
    /// by the application owner. Take the snapshot off the consensus hot path.
    /// The checkpoint contains plaintext application bytes until encrypted.
    pub fn checkpoint_pending_receive_v1(
        &self,
        peer: usize,
        stream: u64,
        object: [u8; 32],
    ) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
        let lane = self.lanes.get(&stream).context("unknown native lane")?;
        let scope = receive_checkpoint_scope(&self.endpoint, &lane.config, peer)?;
        lane.receiver.checkpoint_pending(
            self.endpoint.peer_id(peer)?,
            object,
            scope,
            Instant::now(),
            checkpoint_wall_ms()?,
        )
    }

    /// Restore an authenticated, integrity-checked checkpoint from encrypted
    /// local custody. The owner must revalidate current device authorization
    /// before importing it. This schedules only current-generation feedback.
    pub fn restore_pending_receive_v1(
        &mut self,
        peer: usize,
        stream: u64,
        saved: &[u8],
        authorize: impl FnOnce() -> Result<()>,
    ) -> Result<Option<[u8; 32]>> {
        let peer_id = self.endpoint.peer_id(peer)?;
        let lane = self.lanes.get_mut(&stream).context("unknown native lane")?;
        ensure!(
            lane.durability.is_none(),
            "durable checkpoints are restored by the authorized custody owner"
        );
        let scope = receive_checkpoint_scope(&self.endpoint, &lane.config, peer)?;
        authorize()?;
        let restored = lane.receiver.restore_pending(
            peer_id,
            scope,
            saved,
            Instant::now(),
            checkpoint_wall_ms()?,
        )?;
        if let Some(id) = restored {
            lane.requeue_feedback(peer, id);
        }
        Ok(restored)
    }

    /// Separate assembly-owner call. A free caller output slot is REQUIRED;
    /// completion custody leaves the reassembly budget, not the process budget.
    pub fn poll_complete(
        &mut self,
        stream: u64,
        now: Instant,
        quantum: usize,
    ) -> Result<Option<CompletedMessage>> {
        self.poll_complete_with_progress(stream, now, quantum)
            .map(|(item, _)| item)
    }
    /// An assembly owner can immediately continue real hash work without
    /// mistaking incomplete output for an idle transport. Missing input waits.
    pub fn poll_complete_with_progress(
        &mut self,
        stream: u64,
        now: Instant,
        quantum: usize,
    ) -> Result<(Option<CompletedMessage>, bool)> {
        let lane = self.lanes.get_mut(&stream).context("unknown native lane")?;
        let durable = lane.durability.is_some();
        let (item, progress) = if let Some(durability) = lane.durability.as_mut() {
            lane.receiver
                .poll_complete_with_commit(now, quantum, |peer_id, id, chunks| {
                    let peer = *self.peers.get(peer_id).context("completed unknown peer")?;
                    let scope = receive_checkpoint_scope(&self.endpoint, &lane.config, peer)?;
                    durability
                        .commit_delivery(scope, id, &mut chunks.iter().flatten().map(Vec::as_slice))
                        .context("commit application delivery and deduplication before DONE")
                })?
        } else if let Some(d) = self
            .diagnostics
            .as_ref()
            .filter(|d| d.tracks_stream(stream))
        {
            let endpoint = &self.endpoint;
            let peers = &self.peers;
            lane.receiver
                .poll_complete_observed(now, quantum, |peer, id| {
                    if let Some(session) = peers.get(peer).and_then(|p| endpoint.session_id(*p)) {
                        d.progress(
                            transfer_tag_v1(session, stream, id),
                            NativeProgressStageV1::Hash,
                            1,
                            Instant::now(),
                        );
                    }
                })?
        } else {
            lane.receiver.poll_complete_with_progress(now, quantum)?
        };
        if let Some(item) = &item {
            let peer = *self
                .peers
                .get(&item.peer)
                .context("completed unknown peer")?;
            lane.feedback(peer, item.id);
            if let (Some(d), Some(session)) = (
                self.diagnostics
                    .as_ref()
                    .filter(|d| d.tracks_stream(stream)),
                self.endpoint.session_id(peer),
            ) {
                d.progress(
                    transfer_tag_v1(session, stream, item.id),
                    NativeProgressStageV1::Verified,
                    0,
                    Instant::now(),
                );
            }
        }
        // The durable adapter owns delivery. Returning its payload would
        // hand the same business effect to a second owner.
        Ok((if durable { None } else { item }, progress))
    }
}

fn receive_checkpoint_scope(
    endpoint: &NativeEndpoint,
    config: &NativeLaneConfig,
    peer: usize,
) -> Result<[u8; 32]> {
    ensure!(
        endpoint.session_id(peer).is_some(),
        "receive checkpoint requires authenticated peer"
    );
    let peer_id = endpoint.peer_id(peer)?.as_bytes();
    let local = endpoint.local_identity();
    let mut hash = Sha256::new();
    hash.update(b"novovm.native.receive-checkpoint.v1\0");
    hash.update(config.domain);
    hash.update(config.receive.ttl.as_nanos().to_be_bytes());
    hash.update(config.stream.to_be_bytes());
    hash.update(Sha256::digest(local));
    hash.update(peer_id);
    Ok(hash.finalize().into())
}

fn send_checkpoint_scope(
    endpoint: &NativeEndpoint,
    config: &NativeLaneConfig,
    peer: usize,
) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(b"novovm.native.send-checkpoint.v1\0");
    hash.update(receive_checkpoint_scope(endpoint, config, peer)?);
    Ok(hash.finalize().into())
}

fn checkpoint_wall_ms() -> Result<u64> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

impl Drop for NativeObjectLink {
    fn drop(&mut self) {
        for (_, validity) in self.session_validity.values() {
            validity.invalidate();
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod receiver_tests;
