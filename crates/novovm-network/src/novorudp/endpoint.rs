//! Socket owner for the original native handshake and encrypted frame adapter.
//! No protocol scheduler, execution, ledger, spawned worker or hidden retry queue.
//! One bounded receive quantum precedes a fair handshake-send quantum. Rejected
//! datagrams and an absent peer never terminate another peer's live session.

use super::{
    carrier::{NativeDatagramIo, NativeRoute},
    datagram::{NativeUdpSession, MAX_DATAGRAM_BYTES},
    diagnostics::{
        NativeRejectCountsV1, NativeRejectReasonV1, NativeTransferDiagnosticsV1, UdpRecoveryEvent,
    },
    handshake::NativeHandshake,
    handshake_continuation::{self, Received as ContinuationReceived},
    object_sender::NativeObjectSender,
    wire_budget::{NativeWireBudget, NativeWireUsage},
    NovoRudpTransportFrameV0,
};
use crate::product_overlay::TransportIdentity;
use crate::product_overlay::{
    peer_id_from_mldsa65_public_key_v1, HandshakeReplayCacheV1, ProductOverlayErrorV1,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct NativePeer {
    pub key: Vec<u8>,
    pub address: SocketAddr,
}

/// Node identity and actual carrier route remain independently bound.
#[derive(Clone)]
pub struct NativeRoutePeer {
    pub key: Vec<u8>,
    pub route: NativeRoute,
}
impl From<NativePeer> for NativeRoutePeer {
    fn from(peer: NativePeer) -> Self {
        Self {
            key: peer.key,
            route: NativeRoute::Udp(peer.address),
        }
    }
}

#[derive(Clone)]
pub struct NativeHandshakeBudget {
    pub lifetime: Duration,
    pub retry: Duration,
}

/// The recovery attempt is bound to the exact authenticated locator and grant
/// accepted by the discovery owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeRecoveryLocatorV1 {
    pub address: SocketAddr,
    pub sequence: u64,
    pub grant_revision: u64,
    pub expires_at_ms: u64,
}

/// Runs synchronously at the native session commit point. Returning None
/// withdraws permission; a changed locator invalidates any in-flight attempt.
pub type NativeRecoveryAuthorityV1 =
    Arc<dyn Fn(&[u8], u64) -> Option<NativeRecoveryLocatorV1> + Send + Sync>;

struct Peer {
    id: Arc<str>,
    // Only bind[_shared] installs this pinned identity. An open client never
    // becomes a configured peer merely by using its key or source address.
    configured_key: Option<Vec<u8>>,
    observation_only: bool,
    handshake: Option<NativeHandshake>,
    session: Option<NativeUdpSession>,
    streams: Option<BTreeSet<u64>>,
    reconnect: Option<reconnect::PendingReconnect>,
    last_authenticated: Instant,
}

struct ConfiguredAdmission {
    identity: TransportIdentity,
    budget: NativeHandshakeBudget,
    reconnect_v1: bool,
    route_learning_v1: bool,
}

struct OpenAdmission {
    identity: TransportIdentity,
    limit: usize,
    streams: BTreeSet<u64>,
    budget: NativeHandshakeBudget,
    reconnect_v1: bool,
    retire_clients: bool,
    observer_only_stream: bool,
}

enum ReceivedDatagram {
    Borrowed(usize, NativeRoute),
    Owned(Vec<u8>, NativeRoute),
}

/// A fresh authenticated generation replaced the old one. Application owners
/// must retire old operations as unknown, never relabel them as new requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeSessionChange {
    pub peer: usize,
    pub previous: [u8; 16],
    pub current: [u8; 16],
}

/// An idle dynamic peer has left this owner's live table. Handles are never
/// reused, so old frames, completions and application adapters cannot alias a
/// later identity. This event does not undo any durable business operation.
#[derive(Clone, Debug)]
pub struct NativePeerRetirement {
    pub peer: usize,
    pub identity: String,
    pub previous_session: Option<[u8; 16]>,
}

/// Constructed only after source, identity, encryption and replay checks.
pub struct NativeReceivedFrame {
    peer: usize,
    identity: Arc<str>,
    frame: NovoRudpTransportFrameV0,
    pub(crate) wire_bytes: usize,
}
impl NativeReceivedFrame {
    pub fn peer(&self) -> usize {
        self.peer
    }
    pub fn peer_id(&self) -> &str {
        &self.identity
    }
    pub fn frame(&self) -> &NovoRudpTransportFrameV0 {
        &self.frame
    }
    pub fn into_frame(self) -> NovoRudpTransportFrameV0 {
        self.frame
    }
}

/// Local listener accounting only. No peer identifiers or wire metadata.
/// A verified waiting offer expresses demand, never permission to enlarge a
/// resource budget or displace an active authenticated peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeClientAdmissionSnapshotV1 {
    pub peer_count: usize,
    pub capacity: usize,
    pub authenticated_waiting: bool,
}

#[derive(Default)]
pub struct NativePoll {
    pub received_datagrams: usize,
    pub frames: Vec<NativeReceivedFrame>,
    pub rejected_datagrams: usize,
    pub rejection_reasons: NativeRejectCountsV1,
    pub receive_errors: usize,
    /// Matching continuation challenge, not an authenticated session.
    pub handshake_challenge_received: bool,
    pub handshake_send_failures: usize,
    /// Typed local network failures, never authentication or partial-write errors.
    pub handshake_transport_unavailable: usize,
    pub handshakes_sent: usize,
    /// Earliest future continuation wake, never a request to spin on blocked IO.
    pub next_handshake_send: Option<Instant>,
    pub session_changes: Vec<NativeSessionChange>,
}

impl NativePoll {
    fn observe_send(&mut self, handshake: &NativeHandshake, now: Instant) {
        if let Some(due) = handshake.pending_send(now) {
            self.next_handshake_send =
                Some(self.next_handshake_send.map_or(due, |old| old.min(due)));
        }
    }

    fn handshake_send_failed(&mut self, error: &anyhow::Error) {
        self.handshake_send_failures += 1;
        if error.downcast_ref::<std::io::Error>().is_some_and(|error| {
            matches!(
                error.kind(),
                std::io::ErrorKind::NetworkUnreachable
                    | std::io::ErrorKind::HostUnreachable
                    | std::io::ErrorKind::NetworkDown
                    | std::io::ErrorKind::AddrNotAvailable
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::ConnectionRefused
            )
        }) {
            self.handshake_transport_unavailable += 1;
        }
    }
}

// Categories describe the existing rejection boundary, not authenticated peer
// attribution. In particular replay/route/nonce checks can precede AEAD.
fn classify_open_rejection(error: &anyhow::Error) -> NativeRejectReasonV1 {
    if let Some(reason) = error.downcast_ref::<NativeRejectReasonV1>() {
        return *reason;
    }
    match error.downcast_ref::<ProductOverlayErrorV1>() {
        Some(ProductOverlayErrorV1::SecureFrameRouteMismatch) => NativeRejectReasonV1::SecureRoute,
        Some(ProductOverlayErrorV1::SecureFrameNonceMismatch) => NativeRejectReasonV1::SecureNonce,
        Some(ProductOverlayErrorV1::SecureFrameReplay) => NativeRejectReasonV1::SecureReplay,
        Some(ProductOverlayErrorV1::SecureFrameAuthenticationFailed) => {
            NativeRejectReasonV1::SecureAuthentication
        }
        Some(
            ProductOverlayErrorV1::UnsupportedVersion(_) | ProductOverlayErrorV1::NovoRudpDecode(_),
        ) => NativeRejectReasonV1::WireOrFrame,
        _ => NativeRejectReasonV1::OpenOther,
    }
}

pub struct NativeEndpoint {
    #[cfg(feature = "iroh-transport")]
    stun: Option<super::stun::Bindings>,
    io: Arc<dyn NativeDatagramIo>,
    // Full UDP payload capacity, initialized once. Parsing sees only the exact
    // received prefix; old tail bytes are never input to authentication/decoding.
    receive_scratch: Vec<u8>,
    local_key: Vec<u8>,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    identity_verifier: TransportIdentity,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    bound_carriers: Option<Arc<carriers::BoundCarrierSet>>,
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    bound_keys: BTreeMap<usize, Vec<u8>>,
    peers: BTreeMap<usize, Peer>,
    next_peer: usize,
    // Up to MAX_WAITING_CLIENTS fully verified admissions wait, in arrival
    // order, for the owner to retire idle work. Each keeps its original
    // handshake deadline and transcript; none is answered before admission.
    waiting_clients: VecDeque<Peer>,
    sources: BTreeMap<NativeRoute, usize>,
    replay: HandshakeReplayCacheV1,
    turn: usize,
    open: Option<OpenAdmission>,
    configured: Option<ConfiguredAdmission>,
    // Local owner hints only. Never learned from unauthenticated packets.
    return_paths: Option<(Vec<SocketAddr>, Instant, Option<Instant>)>,
    wire_budget: Option<NativeWireBudget>,
    traffic_started: bool,
    endpoint_observer: bool,
    observer_refresh: Option<observer_refresh::Refresh>,
    configured_observation: Option<configured_observation::ProbeState>,
    observation_peer: Option<usize>,
    // Only for the other half of one approved listener witness pair.
    observation_partner: Option<usize>,
    recovery_diagnostics: Option<Arc<NativeTransferDiagnosticsV1>>,
    recovery_authority: Option<(BTreeSet<Vec<u8>>, NativeRecoveryAuthorityV1)>,
    recovery_attempts: BTreeMap<usize, NativeRecoveryLocatorV1>,
    recovery_highest: BTreeMap<usize, NativeRecoveryLocatorV1>,
    continuation: handshake_continuation::Receiver,
}

#[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
mod carriers;

impl NativeEndpoint {
    pub(crate) fn set_recovery_diagnostics_v1(
        &mut self,
        observer: Arc<NativeTransferDiagnosticsV1>,
    ) {
        self.recovery_diagnostics = Some(observer);
    }

    fn observe_udp_recovery(&self, peer: usize, event: UdpRecoveryEvent, now: Instant) {
        if let Some(observer) = &self.recovery_diagnostics {
            observer.udp_recovery(peer, event, self.session_id(peer), now, None);
        }
    }

    /// Install the same authorization source used for discovery. Once enabled,
    /// configured UDP recovery cannot fall back to a static socket address.
    pub fn set_recovery_authority_v1(
        &mut self,
        keys: BTreeSet<Vec<u8>>,
        authority: NativeRecoveryAuthorityV1,
    ) -> Result<()> {
        ensure!(
            !self.traffic_started && self.configured.is_some() && self.recovery_authority.is_none(),
            "install recovery authority exactly once before traffic"
        );
        let policy = self
            .configured
            .as_ref()
            .context("configured peers missing")?;
        ensure!(
            policy.reconnect_v1 && !keys.is_empty(),
            "locator recovery requires configured reconnect peers"
        );
        self.recovery_authority = Some((keys, authority));
        Ok(())
    }

    fn requires_recovery_locator(&self, peer: usize) -> bool {
        self.recovery_authority.as_ref().is_some_and(|(keys, _)| {
            self.peers
                .get(&peer)
                .and_then(|p| p.configured_key.as_deref())
                .is_some_and(|key| keys.contains(key))
        })
    }

    fn current_recovery_locator(
        &self,
        peer: usize,
        wall_ms: u64,
    ) -> Option<NativeRecoveryLocatorV1> {
        let key = self.peers.get(&peer)?.configured_key.as_deref()?;
        let (keys, authority) = self.recovery_authority.as_ref()?;
        if !keys.contains(key) {
            return None;
        }
        let lease = authority(key, wall_ms)?;
        (lease.sequence != 0
            && lease.grant_revision != 0
            && self.recovery_highest.get(&peer).is_none_or(|prior| {
                (lease.sequence > prior.sequence && lease.grant_revision >= prior.grant_revision)
                    || lease == *prior
            })
            && wall_ms < lease.expires_at_ms
            && NativeRoute::Udp(lease.address).validate().is_ok())
        .then_some(lease)
    }

    fn recovery_attempt_owner(&self, source: NativeRoute) -> Option<usize> {
        self.recovery_attempts.iter().find_map(|(&index, lease)| {
            (source == NativeRoute::Udp(lease.address)).then_some(index)
        })
    }

    fn recovery_peer_for_source(&self, source: NativeRoute) -> Option<usize> {
        if self.recovery_diagnostics.is_none() || !matches!(source, NativeRoute::Udp(_)) {
            return None;
        }
        let peer = self
            .sources
            .get(&source)
            .copied()
            .or_else(|| self.recovery_attempt_owner(source))?;
        (self.peers.get(&peer)?.configured_key.is_some() && self.peer_uses_reliable_carrier(peer))
            .then_some(peer)
    }
    /// Adopt a Finished-verified channel on its original authenticated carrier.
    /// This consumes the existing channel; it never performs a second UDP
    /// handshake or treats a transport route as a node identity proof.
    /// `io` must belong to the exact original, still-live bound carrier. Its
    /// owner must enforce revocation, Privacy and cancellation during IO;
    /// this proof snapshot does not establish ongoing runtime validity or
    /// negotiate a native service version on the owner's behalf.
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    pub fn from_bound_channel(
        io: Arc<dyn NativeDatagramIo>,
        channel: crate::transport_binding::BoundSecureChannelV1,
        binding: &crate::transport_binding::VerifiedTransportBinding,
        streams: Vec<u64>,
    ) -> Result<Self> {
        ensure!(
            !streams.is_empty()
                && streams.len() <= 16
                && !streams.contains(&0)
                && !streams.contains(&u64::MAX)
                && streams.iter().copied().collect::<BTreeSet<_>>().len() == streams.len(),
            "invalid bound native streams"
        );
        channel.verify_transport_binding(binding)?;
        let local_key = channel.local_identity_public_key().to_vec();
        let remote_key = channel.remote_identity_public_key().to_vec();
        let identity_verifier = channel.identity_verifier().clone();
        let route =
            NativeRoute::Carrier(super::carrier::VerifiedCarrierRoute::from_binding(binding));
        let session = NativeUdpSession::from_bound_channel(channel, binding)?;
        Self::from_authenticated_carrier(
            io,
            local_key,
            remote_key,
            identity_verifier,
            route,
            session,
            streams,
        )
    }

    /// Original native ML-DSA and route-bound AEAD confirmation through actual
    /// authenticated hops. Provenance remains the REAL first-hop binding, not
    /// a fabricated TLS exporter for the final native peer. No relay owns the
    /// end-to-end channel. The proof cannot be manufactured from an address.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn from_relayed_session(
        io: Arc<dyn NativeDatagramIo>,
        proof: crate::relay::hop::VerifiedRelaySession,
        streams: Vec<u64>,
    ) -> Result<Self> {
        let local = proof.identity.public_key().to_vec();
        let remote = proof.remote;
        ensure!(
            peer_id_from_mldsa65_public_key_v1(&remote) == proof.channel.remote_peer_id(),
            "relayed final identity differs"
        );
        let route = NativeRoute::Carrier(proof.route);
        let session = NativeUdpSession::from_relayed_channel(proof.channel, proof.route);
        Self::from_authenticated_carrier(io, local, remote, proof.identity, route, session, streams)
    }

    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    #[allow(clippy::too_many_arguments)]
    fn from_authenticated_carrier(
        io: Arc<dyn NativeDatagramIo>,
        local_key: Vec<u8>,
        remote_key: Vec<u8>,
        identity_verifier: TransportIdentity,
        route: NativeRoute,
        session: NativeUdpSession,
        streams: Vec<u64>,
    ) -> Result<Self> {
        ensure!(
            !streams.is_empty()
                && streams.len() <= 16
                && !streams.contains(&0)
                && !streams.contains(&u64::MAX)
                && streams.iter().copied().collect::<BTreeSet<_>>().len() == streams.len(),
            "invalid authenticated native streams"
        );
        let id: Arc<str> = session.remote_peer_id().into();
        let carriers = Arc::new(carriers::BoundCarrierSet::new(vec![(route, io)]));
        Ok(Self {
            io: carriers.clone(),
            receive_scratch: vec![0; 65536],
            local_key,
            identity_verifier,
            bound_carriers: Some(carriers),
            bound_keys: BTreeMap::from([(0, remote_key)]),
            peers: BTreeMap::from([(
                0,
                Peer {
                    id,
                    configured_key: None,
                    observation_only: false,
                    handshake: None,
                    session: Some(session),
                    streams: Some(streams.into_iter().collect()),
                    reconnect: None,
                    last_authenticated: Instant::now(),
                },
            )]),
            next_peer: 1,
            waiting_clients: VecDeque::new(),
            sources: BTreeMap::from([(route, 0)]),
            replay: HandshakeReplayCacheV1::new(256),
            turn: 0,
            open: None,
            configured: None,
            return_paths: None,
            #[cfg(feature = "iroh-transport")]
            stun: None,
            wire_budget: None,
            traffic_started: false,
            endpoint_observer: false,
            observer_refresh: None,
            configured_observation: None,
            observation_peer: None,
            observation_partner: None,
            recovery_diagnostics: None,
            recovery_authority: None,
            recovery_attempts: BTreeMap::new(),
            recovery_highest: BTreeMap::new(),
            continuation: handshake_continuation::Receiver::new(Instant::now()),
        })
    }
    /// Explicit bounded application listener, with no pre-enrolled client or
    /// validator dependency. Empty `bind` peers still fail; this constructor
    /// installs key-possession admission before the socket can receive data.
    pub fn listen_clients(
        socket: UdpSocket,
        identity: TransportIdentity,
        clients: usize,
        streams: Vec<u64>,
        budget: NativeHandshakeBudget,
    ) -> Result<Self> {
        Self::listen_clients_shared(Arc::new(socket), identity, clients, streams, budget)
    }

    /// Reuse an existing socket without creating another listener or OS handle.
    /// The enclosing transport must retain one receive owner and dispatch through
    /// `poll_with_receiver`; sharing the socket does not authenticate a sender.
    pub fn listen_clients_shared(
        socket: Arc<UdpSocket>,
        identity: TransportIdentity,
        clients: usize,
        streams: Vec<u64>,
        budget: NativeHandshakeBudget,
    ) -> Result<Self> {
        socket.set_nonblocking(true)?;
        Self::listen_clients_with_io(socket, identity, clients, streams, budget)
    }

    /// Use the enclosing owner's bounded nonblocking IO. Carrier routes remain
    /// rejected until exporter-bound handshake/Finished support is integrated.
    pub fn listen_clients_with_io(
        io: Arc<dyn NativeDatagramIo>,
        identity: TransportIdentity,
        clients: usize,
        streams: Vec<u64>,
        budget: NativeHandshakeBudget,
    ) -> Result<Self> {
        let mut endpoint = Self {
            io,
            receive_scratch: vec![0; 65536],
            local_key: identity.public_key().to_vec(),
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            identity_verifier: identity.clone(),
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            bound_carriers: None,
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            bound_keys: BTreeMap::new(),
            peers: BTreeMap::new(),
            next_peer: 0,
            waiting_clients: VecDeque::new(),
            sources: BTreeMap::new(),
            replay: HandshakeReplayCacheV1::new(256),
            turn: 0,
            open: None,
            configured: None,
            return_paths: None,
            #[cfg(feature = "iroh-transport")]
            stun: None,
            wire_budget: None,
            traffic_started: false,
            endpoint_observer: false,
            observer_refresh: None,
            configured_observation: None,
            observation_peer: None,
            observation_partner: None,
            recovery_diagnostics: None,
            recovery_authority: None,
            recovery_attempts: BTreeMap::new(),
            recovery_highest: BTreeMap::new(),
            continuation: handshake_continuation::Receiver::new(Instant::now()),
        };
        endpoint.allow_clients(identity, clients, streams, budget)?;
        Ok(endpoint)
    }

    pub fn bind(
        socket: UdpSocket,
        identity: TransportIdentity,
        peers: Vec<NativePeer>,
        budget: NativeHandshakeBudget,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        Self::bind_shared(Arc::new(socket), identity, peers, budget, wall_ms, now)
    }

    /// Bind the existing native state machine to the transport's shared socket.
    /// This does not install a receiver; the enclosing owner serializes reads.
    /// Keeps the original deterministic initial role/readiness contract. Owners
    /// capable of bidirectional application traffic may explicitly opt into
    /// `enable_configured_reconnect_v1` before polling.
    pub fn bind_shared(
        socket: Arc<UdpSocket>,
        identity: TransportIdentity,
        peers: Vec<NativePeer>,
        budget: NativeHandshakeBudget,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        socket.set_nonblocking(true)?;
        Self::bind_with_io(socket, identity, peers, budget, wall_ms, now)
    }

    pub(crate) fn bind_with_io(
        io: Arc<dyn NativeDatagramIo>,
        identity: TransportIdentity,
        peers: Vec<NativePeer>,
        budget: NativeHandshakeBudget,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        ensure!(!peers.is_empty(), "native endpoint peer bound");
        let mut sources = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut owned = BTreeMap::new();
        for (index, peer) in peers.into_iter().enumerate() {
            ensure!(
                peer.key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
                "native peer requires an ML-DSA-65 public key"
            );
            let id = peer_id_from_mldsa65_public_key_v1(&peer.key);
            ensure!(
                ids.insert(id.clone())
                    && sources
                        .insert(NativeRoute::Udp(peer.address), index)
                        .is_none(),
                "duplicate native peer/endpoint"
            );
            let handshake = NativeHandshake::start(
                identity.clone(),
                peer.key.clone(),
                peer.address,
                wall_ms,
                now,
                budget.lifetime,
                budget.retry,
            )?;
            owned.insert(
                index,
                Peer {
                    id: id.into(),
                    configured_key: Some(peer.key),
                    observation_only: false,
                    handshake: Some(handshake),
                    session: None,
                    streams: None,
                    reconnect: None,
                    last_authenticated: Instant::now(),
                },
            );
        }
        let continuation = handshake_continuation::Receiver::with_routes(
            now,
            sources.keys().filter_map(|route| {
                if let NativeRoute::Udp(address) = route {
                    Some(*address)
                } else {
                    None
                }
            }),
        );
        Ok(Self {
            io,
            receive_scratch: vec![0; 65536],
            local_key: identity.public_key().to_vec(),
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            identity_verifier: identity.clone(),
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            bound_carriers: None,
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            bound_keys: BTreeMap::new(),
            next_peer: owned.len(),
            waiting_clients: VecDeque::new(),
            peers: owned,
            sources,
            replay: HandshakeReplayCacheV1::new(256),
            turn: 0,
            open: None,
            configured: Some(ConfiguredAdmission {
                identity,
                budget,
                reconnect_v1: false,
                route_learning_v1: false,
            }),
            return_paths: None,
            #[cfg(feature = "iroh-transport")]
            stun: None,
            wire_budget: None,
            traffic_started: false,
            endpoint_observer: false,
            observer_refresh: None,
            configured_observation: None,
            observation_peer: None,
            observation_partner: None,
            recovery_diagnostics: None,
            recovery_authority: None,
            recovery_attempts: BTreeMap::new(),
            recovery_highest: BTreeMap::new(),
            continuation,
        })
    }

    /// Explicit open key-possession policy, not an empty allowlist. New peers
    /// get only the declared streams, never the configured validator routes.
    /// Slots are bounded and are not silently evicted/rebound to another key.
    pub fn allow_clients(
        &mut self,
        identity: TransportIdentity,
        additional: usize,
        streams: Vec<u64>,
        budget: NativeHandshakeBudget,
    ) -> Result<()> {
        ensure!(self.open.is_none(), "native open policy already installed");
        ensure!(
            identity.public_key() == self.local_key,
            "native client admission identity mismatch"
        );
        ensure!(
            additional > 0 && self.peers.len().checked_add(additional).is_some(),
            "native client slot bound"
        );
        ensure!(
            !streams.is_empty() && streams.len() <= 16 && !streams.contains(&0),
            "invalid client streams"
        );
        ensure!(
            !budget.retry.is_zero()
                && budget.retry < budget.lifetime
                && budget.lifetime <= Duration::from_secs(60),
            "invalid client handshake budget"
        );
        self.open = Some(OpenAdmission {
            identity,
            limit: self.peers.len() + additional,
            streams: streams.into_iter().collect(),
            budget,
            reconnect_v1: false,
            retire_clients: false,
            observer_only_stream: false,
        });
        Ok(())
    }

    /// Native SDK/application connection. The remote node key is explicitly
    /// bound; this identity need not be a validator or have a token balance.
    pub fn connect_client(
        socket: UdpSocket,
        identity: TransportIdentity,
        remote: NativePeer,
        budget: NativeHandshakeBudget,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        Self::connect_clients(socket, identity, vec![remote], budget, wall_ms, now)
    }

    /// A bounded set of explicitly pinned application services on one socket.
    /// Every remote uses the original client-initiated handshake role; an absent
    /// service does not serialize or change another peer's authentication.
    pub fn connect_clients(
        socket: UdpSocket,
        identity: TransportIdentity,
        remotes: Vec<NativePeer>,
        budget: NativeHandshakeBudget,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        socket.set_nonblocking(true)?;
        Self::connect_clients_with_io(
            Arc::new(socket),
            identity,
            remotes.into_iter().map(Into::into).collect(),
            budget,
            wall_ms,
            now,
        )
    }

    /// Same native peer lifecycle over a supplied IO owner. Only real UDP routes
    /// are currently active; authenticated carrier provenance alone cannot bind
    /// the original native handshake transcript to a reliable carrier.
    pub fn connect_clients_with_io(
        io: Arc<dyn NativeDatagramIo>,
        identity: TransportIdentity,
        remotes: Vec<NativeRoutePeer>,
        budget: NativeHandshakeBudget,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        ensure!(!remotes.is_empty(), "native endpoint peer bound");
        let local_key = identity.public_key().to_vec();
        let mut sources = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut peers = BTreeMap::new();
        for (index, remote) in remotes.into_iter().enumerate() {
            ensure!(
                remote.key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
                "native peer requires an ML-DSA-65 public key"
            );
            let id = peer_id_from_mldsa65_public_key_v1(&remote.key);
            ensure!(
                ids.insert(id.clone()) && sources.insert(remote.route, index).is_none(),
                "duplicate native peer/endpoint"
            );
            let handshake = NativeHandshake::start_role(
                identity.clone(),
                remote.key,
                remote.route,
                wall_ms,
                now,
                budget.lifetime,
                budget.retry,
                Some(true),
            )?;
            peers.insert(
                index,
                Peer {
                    id: id.into(),
                    configured_key: None,
                    observation_only: false,
                    handshake: Some(handshake),
                    session: None,
                    streams: None,
                    reconnect: None,
                    last_authenticated: Instant::now(),
                },
            );
        }
        let continuation = handshake_continuation::Receiver::with_routes(
            now,
            sources.keys().filter_map(|route| {
                if let NativeRoute::Udp(address) = route {
                    Some(*address)
                } else {
                    None
                }
            }),
        );
        Ok(Self {
            io,
            receive_scratch: vec![0; 65536],
            local_key,
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            identity_verifier: identity.clone(),
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            bound_carriers: None,
            #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
            bound_keys: BTreeMap::new(),
            next_peer: peers.len(),
            waiting_clients: VecDeque::new(),
            peers,
            sources,
            replay: HandshakeReplayCacheV1::new(256),
            turn: 0,
            open: None,
            configured: None,
            return_paths: None,
            #[cfg(feature = "iroh-transport")]
            stun: None,
            wire_budget: None,
            traffic_started: false,
            endpoint_observer: false,
            observer_refresh: None,
            configured_observation: None,
            observation_peer: None,
            observation_partner: None,
            recovery_diagnostics: None,
            recovery_authority: None,
            recovery_attempts: BTreeMap::new(),
            recovery_highest: BTreeMap::new(),
            continuation,
        })
    }

    fn accept_client(
        &mut self,
        source: NativeRoute,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        use crate::product_overlay::handshake_wire::{decode, HandshakeMessage};
        let open = self
            .open
            .as_ref()
            .context("native client admission disabled")?;
        let HandshakeMessage::Offer(offer) = decode(wire)? else {
            anyhow::bail!("client must initiate")
        };
        let id = peer_id_from_mldsa65_public_key_v1(&offer.initiator_identity_public_key);
        if let Some(index) = self
            .peers
            .iter()
            .find_map(|(&i, p)| (p.id.as_ref() == id).then_some(i))
        {
            return self.prepare_reconnect(index, source, wire, wall_ms, now);
        }
        let full = self.peer_count() >= open.limit;
        self.waiting_clients
            .retain(|p| p.reconnect.as_ref().is_some_and(|r| now < r.deadline));
        if let Some(peer) = self
            .waiting_clients
            .iter_mut()
            .find(|p| p.id.as_ref() == id)
        {
            // Only the original source and authenticated transcript may retry;
            // retain its position and immutable original deadline.
            let pending = peer
                .reconnect
                .as_mut()
                .context("waiting client lost handshake")?;
            return pending
                .handshake
                .receive_route(source, wire, wall_ms, now, &mut self.replay);
        }
        ensure!(
            self.waiting_clients.len() < open.limit && (!full || open.retire_clients),
            "native client admission occupied"
        );
        ensure!(
            !self.sources.contains_key(&source) && !self.reconnect_source_in_use(source),
            "native source already bound"
        );
        let mut handshake = NativeHandshake::start_role(
            open.identity.clone(),
            offer.initiator_identity_public_key.clone(),
            source,
            wall_ms,
            now,
            open.budget.lifetime,
            open.budget.retry,
            Some(false),
        )?;
        // All signature/domain/time/replay checks precede retaining a peer slot.
        handshake.receive_route(source, wire, wall_ms, now, &mut self.replay)?;
        let session = handshake.take_session();
        let (handshake, session, reconnect) = if open.retire_clients || session.is_none() {
            // A previously retired identity can arrive with a replayed signed
            // offer after the bounded replay cache rotates. Only fresh-channel
            // AEAD possession activates this new handle; pending offers expire.
            (
                None,
                None,
                Some(reconnect::PendingReconnect {
                    recovery_locator: None,
                    source,
                    handshake,
                    session,
                    deadline: now
                        .checked_add(open.budget.lifetime)
                        .context("client deadline overflow")?,
                }),
            )
        } else {
            (Some(handshake), session, None)
        };
        let peer = Peer {
            id: id.into(),
            configured_key: None,
            observation_only: false,
            handshake,
            session,
            streams: Some(open.streams.clone()),
            reconnect,
            last_authenticated: now,
        };
        if full || !self.waiting_clients.is_empty() {
            self.waiting_clients.push_back(peer);
        } else {
            self.insert_client(peer, source)?;
        }
        Ok(())
    }
    fn insert_client(&mut self, peer: Peer, source: NativeRoute) -> Result<()> {
        let index = self.next_peer;
        self.next_peer = index
            .checked_add(1)
            .context("native peer handle exhausted")?;
        if peer.session.is_some() || peer.handshake.is_some() {
            self.sources.insert(source, index);
        }
        self.peers.insert(index, peer);
        Ok(())
    }
    fn admit_waiting_clients(&mut self, now: Instant) -> Result<()> {
        self.waiting_clients
            .retain(|p| p.reconnect.as_ref().is_some_and(|r| now < r.deadline));
        while !self.waiting_clients.is_empty()
            && self
                .open
                .as_ref()
                .is_some_and(|open| self.peer_count() < open.limit)
        {
            let peer = self.waiting_clients.pop_front().expect("waiting client");
            let source = peer
                .reconnect
                .as_ref()
                .context("waiting client lost handshake")?
                .source;
            self.insert_client(peer, source)?;
        }
        Ok(())
    }
    fn waiting_count(&self, now: Instant) -> usize {
        self.waiting_clients
            .iter()
            .filter(|p| p.reconnect.as_ref().is_some_and(|r| now < r.deadline))
            .count()
    }
    /// Read the original admission state without changing its deadline. The
    /// waiting slot is populated only after signature/domain/time/replay checks
    /// in accept_client; malformed offers and resource shrink are not demand.
    pub fn client_admission_snapshot_v1(
        &self,
        now: Instant,
    ) -> Option<NativeClientAdmissionSnapshotV1> {
        let open = self.open.as_ref()?;
        Some(NativeClientAdmissionSnapshotV1 {
            peer_count: self.peer_count(),
            capacity: open.limit,
            authenticated_waiting: self.waiting_count(now) > 0,
        })
    }

    pub(crate) fn needs_client_capacity(&self, now: Instant) -> bool {
        // Room for every verified waiting client, retired in one owner turn.
        self.open.as_ref().is_some_and(|open| {
            self.peer_count().saturating_add(self.waiting_count(now)) > open.limit
        })
    }
    /// Configure once, before any poll/send. Reconnects and sessions cannot reset
    /// the node-wide combined ingress-admission/egress allowance.
    pub fn set_wire_budget_v1(&mut self, bytes_per_minute: u64, now: Instant) -> Result<()> {
        ensure!(
            !self.traffic_started && self.wire_budget.is_none(),
            "native wire budget already active or traffic started"
        );
        self.wire_budget = Some(NativeWireBudget::new(bytes_per_minute, now)?);
        Ok(())
    }

    pub fn wire_usage_v1(&mut self, now: Instant) -> Option<NativeWireUsage> {
        self.wire_budget.as_mut().map(|budget| budget.usage(now))
    }

    /// Adjust an already configured allowance to the owner's current resource
    /// decision. It cannot remove the budget or reset its rolling accounting.
    pub fn update_wire_budget_v1(&mut self, bytes_per_minute: u64, now: Instant) -> Result<()> {
        self.wire_budget
            .as_mut()
            .context("native wire budget not configured")?
            .set_limit(bytes_per_minute, now)
    }

    pub(crate) fn enable_endpoint_observer_v2(&mut self) -> Result<()> {
        ensure!(
            !self.traffic_started,
            "observer requires the listener before IO"
        );
        let open = self
            .open
            .as_mut()
            .context("observer requires native client admission")?;
        open.observer_only_stream |= open
            .streams
            .insert(crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM);
        self.endpoint_observer = true;
        Ok(())
    }

    pub(crate) fn set_return_paths(&mut self, paths: Vec<SocketAddr>, until: Option<Instant>) {
        self.return_paths = (!paths.is_empty()).then(|| (paths, Instant::now(), until));
    }

    #[cfg(feature = "iroh-transport")]
    pub fn accept_binding_handoff(&mut self, handoff: super::stun::Handoff) -> Result<()> {
        anyhow::ensure!(
            self.stun.is_none() && self.local_addr()? == handoff.0,
            "binding socket mismatch"
        );
        self.stun = Some(handoff.1);
        Ok(())
    }

    #[cfg(feature = "iroh-transport")]
    pub fn enable_binding_hints(&mut self, handle: super::stun::Mapping) -> Result<()> {
        self.stun = Some(super::stun::Bindings::new(
            handle,
            self.local_addr()?.is_ipv4(),
        ));
        Ok(())
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn attach_paired_ipv4(
        &mut self,
        socket: std::net::UdpSocket,
        handle: super::stun::Mapping,
    ) -> Result<Arc<dyn NativeDatagramIo>> {
        anyhow::ensure!(
            self.accepts_clients()
                && self.peer_count() == 0
                && self.stun.is_none()
                && self.local_addr()?.is_ipv6()
                && socket.local_addr()?.is_ipv4(),
            "paired IPv4 requires an unused IPv6 listener"
        );
        socket.set_nonblocking(true)?;
        let primary = self.io.clone();
        self.io = Arc::new(super::carrier::PairedIpv4Io::new(primary.clone(), socket));
        self.stun = Some(super::stun::Bindings::new(handle, true));
        Ok(primary)
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn replace_paired_ipv4(
        &mut self,
        primary: &Arc<dyn NativeDatagramIo>,
        socket: std::net::UdpSocket,
        mapping: &super::stun::Mapping,
    ) -> Result<()> {
        anyhow::ensure!(
            self.accepts_clients()
                && self.local_addr()? == primary.local_udp_addr()?
                && self.local_addr()?.is_ipv6()
                && socket.local_addr()?.is_ipv4(),
            "listener mismatch"
        );
        socket.set_nonblocking(true)?;
        let local = socket.local_addr()?;
        let next = Arc::new(super::carrier::PairedIpv4Io::new(primary.clone(), socket));
        let bindings = super::stun::Bindings::new(mapping.clone(), true);
        mapping.reset_for_rebind()?;
        self.invalidate_paired_observation(local);
        self.io = next;
        self.stun = Some(bindings);
        Ok(())
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.io.local_udp_addr()?)
    }
    pub fn accepts_clients(&self) -> bool {
        self.open.is_some()
    }
    pub fn peer_count(&self) -> usize {
        self.peers.len()
            - usize::from(self.observation_peer.is_some())
            - usize::from(self.observation_partner.is_some())
    }
    /// Live handles can be sparse after dynamic client retirement.
    pub fn peer_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.peers
            .iter()
            .filter_map(|(&index, peer)| (!peer.observation_only).then_some(index))
    }
    /// A listener can expire a first offer without retiring a live session.
    /// Register its identity with object lanes only on authenticated activation.
    /// Configured peers and outbound clients retain their pre-handshake slots.
    pub(super) fn object_peer_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.peers.iter().filter_map(|(&index, peer)| {
            let pending = self.open.is_some()
                && peer.configured_key.is_none()
                && peer.session.is_none()
                && peer.reconnect.is_some();
            (!peer.observation_only && !pending).then_some(index)
        })
    }
    pub(crate) fn update_client_capacity(&mut self, capacity: usize) -> Result<bool> {
        ensure!(capacity > 0, "zero native client capacity");
        let Some(open) = self.open.as_mut() else {
            return Ok(false);
        };
        open.limit = capacity;
        open.retire_clients = true;
        open.reconnect_v1 = true;
        Ok(true)
    }
    pub(crate) fn idle_client_candidates(&self, now: Instant, idle_for: Duration) -> Vec<usize> {
        let mut candidates: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(&index, peer)| {
                (peer.configured_key.is_none()
                    && !peer.observation_only
                    && peer.streams.is_some()
                    && peer.reconnect.as_ref().is_none_or(|r| now >= r.deadline)
                    && now.saturating_duration_since(peer.last_authenticated) >= idle_for)
                    .then_some((peer.last_authenticated, index))
            })
            .collect();
        candidates.sort_unstable();
        candidates.into_iter().map(|(_, index)| index).collect()
    }
    pub(crate) fn retire_client(&mut self, index: usize) -> Result<NativePeerRetirement> {
        let peer = self.peers.get(&index).context("unknown native peer")?;
        ensure!(
            self.open.is_some()
                && !peer.observation_only
                && peer.configured_key.is_none()
                && peer.streams.is_some(),
            "only dynamic clients may retire"
        );
        let retired = NativePeerRetirement {
            peer: index,
            identity: peer.id.to_string(),
            previous_session: peer.session.as_ref().map(NativeUdpSession::session_id),
        };
        self.sources.retain(|_, bound| *bound != index);
        self.peers.remove(&index);
        Ok(retired)
    }
    pub fn local_identity(&self) -> &[u8] {
        &self.local_key
    }
    #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
    pub(crate) fn identity_verifier(&self) -> &TransportIdentity {
        &self.identity_verifier
    }
    pub fn peer_id(&self, index: usize) -> Result<&str> {
        Ok(&self.peers.get(&index).context("unknown native peer")?.id)
    }

    /// The route retained by this receive owner after session authentication,
    /// not an endpoint advertised in a caller or peer-provided payload.
    pub fn peer_route(&self, index: usize) -> Result<NativeRoute> {
        ensure!(
            self.peers
                .get(&index)
                .context("unknown native peer")?
                .session
                .is_some(),
            "native peer has no authenticated session"
        );
        self.sources
            .iter()
            .find_map(|(route, peer)| {
                (*peer == index
                    && matches!(route, NativeRoute::Carrier(_))
                        == self.peer_uses_reliable_carrier(index))
                .then_some(*route)
            })
            .context("authenticated peer lost its route")
    }
    pub fn session_id(&self, index: usize) -> Option<[u8; 16]> {
        self.peers
            .get(&index)?
            .session
            .as_ref()
            .map(NativeUdpSession::session_id)
    }
    /// Last authenticated input, not an advertised reachability promise.
    pub fn peer_last_authenticated(&self, index: usize) -> Option<Instant> {
        let peer = self.peers.get(&index)?;
        peer.session.as_ref()?;
        Some(peer.last_authenticated)
    }
    pub fn expired_handshakes(&self, now: Instant) -> usize {
        self.peers
            .values()
            .filter(|p| p.handshake.as_ref().is_some_and(|h| h.is_expired(now)))
            .count()
    }

    pub fn poll(&mut self, wall_ms: u64, now: Instant, quantum: usize) -> Result<NativePoll> {
        let io = Arc::clone(&self.io);
        self.poll_with_route_receiver(wall_ms, now, quantum, |wire| io.try_receive(wire))
    }

    /// Poll through the enclosing transport's sole bounded datagram receiver.
    /// `Some` supplies an entire native datagram and its actual source; it is
    /// still untrusted and passes the same budget, handshake and AEAD checks.
    /// `None` consumes one quantum handled by another protocol, without adding
    /// a native rejection or native byte charge. That protocol's owner remains
    /// responsible for its own admission/accounting. `WouldBlock` ends input.
    /// The callback must not block, truncate, synthesize a source or perform
    /// native validation. A pre-existing bounded drain queue may prefetch;
    /// quantum bounds consumption here, not its underlying socket-read count.
    /// Handshake sends, reconnect expiry and generation filtering remain here.
    pub fn poll_with_receiver<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        mut receiver: F,
    ) -> Result<NativePoll>
    where
        F: FnMut(&mut [u8]) -> std::io::Result<Option<(usize, SocketAddr)>>,
    {
        self.poll_with_route_receiver(wall_ms, now, quantum, |wire| {
            receiver(wire)
                .map(|value| value.map(|(length, source)| (length, NativeRoute::Udp(source))))
        })
    }

    fn poll_with_route_receiver<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        mut receiver: F,
    ) -> Result<NativePoll>
    where
        F: FnMut(&mut [u8]) -> std::io::Result<Option<(usize, NativeRoute)>>,
    {
        self.poll_with_packet_receiver(wall_ms, now, quantum, |wire| {
            receiver(wire).map(|packet| {
                packet.map(|(length, source)| ReceivedDatagram::Borrowed(length, source))
            })
        })
    }

    /// Transfer the original socket owner's allocation through the same bounded
    /// authentication path; this does not accept already-authenticated frames.
    pub fn poll_with_owned_receiver<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        mut receiver: F,
    ) -> Result<NativePoll>
    where
        F: FnMut() -> std::io::Result<Option<(Vec<u8>, SocketAddr)>>,
    {
        self.poll_with_packet_receiver(wall_ms, now, quantum, |_| {
            receiver().map(|packet| {
                packet.map(|(wire, source)| ReceivedDatagram::Owned(wire, NativeRoute::Udp(source)))
            })
        })
    }

    fn poll_with_packet_receiver<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        mut receiver: F,
    ) -> Result<NativePoll>
    where
        F: FnMut(&mut [u8]) -> std::io::Result<Option<ReceivedDatagram>>,
    {
        ensure!(
            (1..=64).contains(&quantum),
            "invalid native endpoint quantum"
        );
        if self.observation_peer.is_some() {
            self.retire_stale_probe(wall_ms, now);
        }
        // Detach the scratch so the original handshake/session methods can
        // borrow this owner. Restore on EVERY Result path, including I/O errors.
        // Exclusive &mut self prevents a second safe caller from reentering.
        let mut wire = std::mem::take(&mut self.receive_scratch);
        // The transport still owns UDP reception/draining. Already bound
        // carrier frames share this same bounded authentication quantum.
        #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
        let carriers = self.configured.as_ref().and(self.bound_carriers.clone());
        let result = self.poll_with_scratch(
            wall_ms,
            now,
            quantum,
            |wire| {
                #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
                if let Some(carriers) = &carriers {
                    return carriers.receive_with(wire, &mut receiver);
                }
                receiver(wire)
            },
            &mut wire,
        );
        self.receive_scratch = wire;
        result
    }

    fn poll_with_scratch<F>(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
        mut receiver: F,
        wire: &mut [u8],
    ) -> Result<NativePoll>
    where
        F: FnMut(&mut [u8]) -> std::io::Result<Option<ReceivedDatagram>>,
    {
        ensure!(
            wire.len() == 65536,
            "native receive scratch capacity changed"
        );
        self.traffic_started = true;
        let mut result = NativePoll::default();
        // Refresh the outbound firewall mapping on the very same socket.
        // No response, peer allocation, liveness credit or application payload.
        if self
            .return_paths
            .as_ref()
            .is_some_and(|(_, _, until)| until.is_some_and(|end| now >= end))
        {
            self.return_paths = None;
        }
        if let Some((paths, due, _)) = &mut self.return_paths {
            if now >= *due {
                *due = now + Duration::from_secs(15);
                for &addr in paths.iter() {
                    let _ = super::wire_budget::try_send_datagram(
                        self.io.as_ref(),
                        b"NVRPATH1",
                        NativeRoute::Udp(addr),
                        now,
                        self.wire_budget.as_mut(),
                    );
                }
            }
        }
        #[cfg(feature = "iroh-transport")]
        if let Some(stun) = &mut self.stun {
            stun.poll(now, |addr, bytes| {
                super::wire_budget::try_send_datagram(
                    self.io.as_ref(),
                    bytes,
                    NativeRoute::Udp(addr),
                    now,
                    self.wire_budget.as_mut(),
                )
                .unwrap_or(false)
            });
        }
        self.expire_reconnects(now);
        self.continuation.expire(now);
        self.admit_waiting_clients(now)?;
        self.renew_configured_handshakes(wall_ms, now)?;
        // Full UDP payload buffer ensures even oversized rejected datagrams
        // have exact receive accounting on Windows (no WSAEMSGSIZE truncation).
        // An adopted reliable carrier has no unrelated UDP ICMP notifications.
        // A reset/refusal there must reach the owner so it retires this stream.
        let udp_io = self.configured.is_some()
            || self
                .sources
                .keys()
                .all(|route| matches!(route, NativeRoute::Udp(_)));
        for _ in 0..quantum {
            let packet = match receiver(wire) {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                // UDP ICMP errors can refer to a different peer's previous send.
                // Count them within this quantum; never tear down healthy peers.
                Err(error)
                    if udp_io
                        && matches!(
                            error.kind(),
                            ErrorKind::ConnectionReset
                                | ErrorKind::ConnectionRefused
                                | ErrorKind::Interrupted
                        ) =>
                {
                    result.receive_errors += 1;
                    continue;
                }
                // Windows reports an oversized UDP datagram as WSAEMSGSIZE.
                Err(error) if udp_io && cfg!(windows) && error.raw_os_error() == Some(10040) => {
                    result.rejected_datagrams += 1;
                    result
                        .rejection_reasons
                        .record(NativeRejectReasonV1::Oversize);
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            result.received_datagrams += 1;
            let (length, source) = match &packet {
                ReceivedDatagram::Borrowed(length, source) => (*length, *source),
                ReceivedDatagram::Owned(bytes, source) => (bytes.len(), *source),
            };
            // Keep the original budget-first short circuit: rejected oversized
            // datagrams are still charged before their shape is examined.
            let wire_refused = self
                .wire_budget
                .as_mut()
                .is_some_and(|budget| !budget.admit_receive(length, now));
            if wire_refused || length > wire.len() || length > MAX_DATAGRAM_BYTES {
                result.rejected_datagrams += 1;
                result.rejection_reasons.record(if wire_refused {
                    NativeRejectReasonV1::WireBudget
                } else {
                    NativeRejectReasonV1::Oversize
                });
                continue;
            }
            let bytes = match &packet {
                ReceivedDatagram::Borrowed(..) => &wire[..length],
                ReceivedDatagram::Owned(bytes, _) => bytes.as_slice(),
            };
            #[cfg(feature = "iroh-transport")]
            if let (Some(stun), NativeRoute::Udp(src)) = (&mut self.stun, source) {
                if stun.receive(src, bytes, now) {
                    if let Some(refresh) = &mut self.observer_refresh {
                        refresh.binding_ready(wall_ms, now);
                    }
                    continue;
                }
            }
            if bytes == b"NVRPATH1" && matches!(source, NativeRoute::Udp(_)) {
                continue;
            }
            if bytes.starts_with(handshake_continuation::MAGIC) {
                let recovery_peer = self.recovery_peer_for_source(source);
                if let Some(peer) = recovery_peer {
                    let event = match bytes.get(8) {
                        Some(1) => Some(UdpRecoveryEvent::InitObserved),
                        Some(2) => Some(UdpRecoveryEvent::ChallengeObserved),
                        Some(3) => Some(UdpRecoveryEvent::PartObserved),
                        _ => None,
                    };
                    if let Some(event) = event {
                        self.observe_udp_recovery(peer, event, now);
                    }
                }
                let mut assembled = false;
                if let Err(error) = self.receive_continuation(
                    source,
                    bytes,
                    wall_ms,
                    now,
                    &mut result,
                    &mut assembled,
                ) {
                    result
                        .rejection_reasons
                        .handshake
                        .reject(&error, true, assembled);
                    if let Some(peer) = recovery_peer {
                        self.observe_udp_recovery(
                            peer,
                            UdpRecoveryEvent::ContinuationRejected,
                            now,
                        );
                    }
                    result.rejected_datagrams += 1;
                    result
                        .rejection_reasons
                        .record(NativeRejectReasonV1::Handshake);
                }
                #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
                self.promote_udp_recoveries(&mut result, wall_ms, now)?;
                continue;
            }
            if bytes.starts_with(b"NVHSHK") {
                let recovery_peer = self.recovery_peer_for_source(source);
                if let Some(peer) = recovery_peer {
                    self.observe_udp_recovery(peer, UdpRecoveryEvent::HandshakeObserved, now);
                }
                if let Err(error) = self.receive_handshake(source, bytes, wall_ms, now) {
                    result
                        .rejection_reasons
                        .handshake
                        .reject(&error, false, false);
                    if let Some(peer) = recovery_peer {
                        self.observe_udp_recovery(peer, UdpRecoveryEvent::HandshakeRejected, now);
                    }
                    result.rejected_datagrams += 1;
                    result
                        .rejection_reasons
                        .record(NativeRejectReasonV1::Handshake);
                }
                #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
                self.promote_udp_recoveries(&mut result, wall_ms, now)?;
                continue;
            }
            if let Some((frame, change)) = self.confirm_reconnect(source, bytes, wall_ms, now) {
                result.frames.push(frame);
                result.session_changes.extend(change);
                #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
                self.promote_udp_recoveries(&mut result, wall_ms, now)?;
                continue;
            }
            let Some(&index) = self.sources.get(&source) else {
                result.rejected_datagrams += 1;
                result
                    .rejection_reasons
                    .record(NativeRejectReasonV1::UnknownSource);
                continue;
            };
            let peer = self.peers.get_mut(&index).expect("known native peer");
            if let Some(session) = &mut peer.session {
                let opened = match packet {
                    ReceivedDatagram::Borrowed(..) => session.open_route(source, &wire[..length]),
                    ReceivedDatagram::Owned(bytes, _) => session.open_route_owned(source, bytes),
                };
                match opened {
                    Ok(frame)
                        if peer
                            .streams
                            .as_ref()
                            .is_none_or(|streams| streams.contains(&frame.stream_id)) =>
                    {
                        if let Some(handshake) = peer.handshake.as_mut() {
                            handshake.confirm_peer_data(session.session_id());
                        }
                        peer.last_authenticated = now;
                        result.frames.push(NativeReceivedFrame {
                            peer: index,
                            identity: peer.id.clone(),
                            frame,
                            wire_bytes: length,
                        })
                    }
                    Ok(_) => {
                        result.rejected_datagrams += 1;
                        result
                            .rejection_reasons
                            .record(NativeRejectReasonV1::StreamDenied);
                    }
                    Err(error) => {
                        result.rejected_datagrams += 1;
                        result
                            .rejection_reasons
                            .record(classify_open_rejection(&error));
                    }
                }
            } else {
                result.rejected_datagrams += 1;
                result
                    .rejection_reasons
                    .record(NativeRejectReasonV1::NoSession);
            }
        }
        for _ in 0..quantum.min(self.peers.len()) {
            let index = self
                .peers
                .range(self.turn..)
                .next()
                .or_else(|| self.peers.first_key_value())
                .map(|(&i, _)| i)
                .expect("nonempty peers");
            self.turn = index.saturating_add(1);
            let recovery = self.configured.is_some() && self.peer_uses_reliable_carrier(index);
            let observer = self
                .recovery_diagnostics
                .as_deref()
                .filter(|_| recovery)
                .map(|observer| (observer, index));
            let peer = self.peers.get_mut(&index).expect("known native peer");
            let mut send = |flight: &mut NativeHandshake| {
                match flight.try_send_observed(
                    self.io.as_ref(),
                    wall_ms,
                    now,
                    self.wire_budget.as_mut(),
                    observer,
                ) {
                    Ok(true) => result.handshakes_sent += 1,
                    Ok(false) => {}
                    Err(error) => result.handshake_send_failed(&error),
                }
                result.observe_send(flight, now);
            };
            #[cfg(feature = "iroh-transport")]
            if self.open.is_none() && self.configured.is_none() && peer.session.is_none() {
                if let (Some(dial), Some(reverse)) = (&mut peer.handshake, &mut peer.reconnect) {
                    // Prioritize our original flight. An incomplete reverse
                    // offer must not occupy the listener's single untrusted
                    // fragment assembly ahead of the real outbound request.
                    send(dial);
                    if let Some(session) = dial.take_session() {
                        peer.session = Some(session);
                        peer.reconnect = None;
                    } else {
                        send(&mut reverse.handshake);
                        if let Some(session) = reverse.handshake.take_session() {
                            crate::native_application::timing::record(
                                "application",
                                format_args!("startup-reverse-confirmed"),
                            );
                            let mut winner =
                                peer.reconnect.take().expect("completed startup listener");
                            winner.handshake.retain_replaced_flight(dial);
                            peer.session = Some(session);
                            peer.handshake = Some(winner.handshake);
                        }
                    }
                    if peer.session.is_some() {
                        peer.last_authenticated = now;
                    }
                    continue;
                }
            }
            if let Some(pending) = &mut peer.reconnect {
                send(&mut pending.handshake);
                if pending.session.is_none() {
                    pending.session = pending.handshake.take_session();
                }
            }
            let Some(handshake) = peer.handshake.as_mut() else {
                continue;
            };
            if handshake.is_expired(now) {
                if let Some((observer, peer)) = observer {
                    observer.udp_recovery(peer, UdpRecoveryEvent::AttemptDeadline, None, now, None);
                }
                continue;
            }
            send(handshake);
            if peer.session.is_none() {
                peer.session = handshake.take_session();
            }
        }
        #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
        self.promote_udp_recoveries(&mut result, wall_ms, now)?;
        // Ordinary first-contact listeners can expose a mutually Finished
        // channel without waiting for business traffic. Reconnect/retirement
        // policy still requires the original allowed-stream confirmation.
        if self.open.as_ref().is_some_and(|open| !open.retire_clients) {
            for (&index, peer) in &mut self.peers {
                if peer.configured_key.is_none()
                    && peer.session.is_none()
                    && peer.reconnect.as_ref().is_some_and(|p| p.session.is_some())
                {
                    let mut pending = peer.reconnect.take().expect("completed pending client");
                    peer.session = pending.session.take();
                    peer.handshake = Some(pending.handshake);
                    peer.last_authenticated = now;
                    self.sources.insert(pending.source, index);
                }
            }
        }
        // A quantum can contain old data BEFORE the handover. Never hand it to
        // consumers after exposing a replacement generation.
        result
            .frames
            .retain(|frame| self.session_id(frame.peer) == Some(frame.frame.session_id));
        if let Some(mut refresh) = self.observer_refresh.take() {
            refresh.poll(self, &mut result.frames, wall_ms, now);
            self.observer_refresh = Some(refresh);
        }
        if let Some(mut observation) = self.configured_observation.take() {
            observation.poll(self, &mut result.frames, wall_ms, now);
            self.configured_observation = Some(observation);
        }
        if self.configured.is_some() {
            result.frames.retain(|frame| {
                if !self.configured_udp_peer(frame.peer())
                    || !crate::endpoint_observation::is_observation(frame.frame())
                {
                    return true;
                }
                if let Some((_, reply)) =
                    crate::endpoint_observation::observation_reply_v2(self, frame)
                {
                    // Only authenticated configured peers use this lane. The
                    // existing wire budget remains in force.
                    let _ = self.try_send(frame.peer(), &reply);
                }
                false
            });
        }
        if self.endpoint_observer {
            let mut remaining = 4;
            result.frames.retain(|frame| {
                if frame.frame.stream_id != crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM
                {
                    return true;
                }
                // A shared stream may carry business frames. Adding the probe
                // stream to client admission must not grant it for other data.
                if !crate::endpoint_observation::is_observation(frame.frame()) {
                    return self
                        .open
                        .as_ref()
                        .is_some_and(|open| !open.observer_only_stream)
                        || self
                            .peers
                            .get(&frame.peer)
                            .is_some_and(|p| p.configured_key.is_some());
                }
                if remaining > 0 {
                    if let Some((_, reply)) =
                        crate::endpoint_observation::observation_reply_v2(self, frame)
                    {
                        remaining -= 1;
                        // The observation describes this authenticated client's
                        // own source only and uses the original wire budget.
                        let _ = self.try_send(frame.peer, &reply);
                    }
                }
                false
            });
        }
        Ok(result)
    }

    fn receive_continuation(
        &mut self,
        source: NativeRoute,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
        result: &mut NativePoll,
        assembled: &mut bool,
    ) -> Result<()> {
        let NativeRoute::Udp(address) = source else {
            anyhow::bail!("bound carriers must use their original Finished handshake");
        };
        match self.continuation.receive(address, wire, now)? {
            ContinuationReceived::Reply(reply) => {
                let recovery_peer = self.recovery_peer_for_source(source);
                let deferred_before = self
                    .wire_budget
                    .as_ref()
                    .map(NativeWireBudget::send_deferred_count);
                let sent = super::wire_budget::try_send_datagram(
                    self.io.as_ref(),
                    &reply,
                    source,
                    now,
                    self.wire_budget.as_mut(),
                );
                if let Some(peer) = recovery_peer {
                    let deferred_after = self
                        .wire_budget
                        .as_ref()
                        .map(NativeWireBudget::send_deferred_count);
                    let event = match &sent {
                        Ok(true) => UdpRecoveryEvent::DatagramSent,
                        Ok(false) if deferred_before != deferred_after => {
                            UdpRecoveryEvent::BudgetDeferred
                        }
                        Ok(false) => UdpRecoveryEvent::IoWouldBlock,
                        Err(_) => UdpRecoveryEvent::SendFailed,
                    };
                    let os_error = sent
                        .as_ref()
                        .err()
                        .and_then(|e| e.downcast_ref::<std::io::Error>())
                        .and_then(std::io::Error::raw_os_error);
                    if let Some(observer) = &self.recovery_diagnostics {
                        observer.udp_recovery(peer, event, self.session_id(peer), now, os_error);
                    }
                }
                match sent {
                    Ok(true) => result.handshakes_sent += 1,
                    Ok(false) => {}
                    Err(error) => result.handshake_send_failed(&error),
                }
            }
            ContinuationReceived::Challenge => {
                let index = self
                    .sources
                    .get(&source)
                    .copied()
                    .or_else(|| {
                        self.peers.iter().find_map(|(index, peer)| {
                            peer.reconnect
                                .as_ref()
                                .is_some_and(|pending| pending.source == source)
                                .then_some(*index)
                        })
                    })
                    .or_else(|| self.recovery_attempt_owner(source))
                    .context(crate::novorudp::diagnostics::HandshakeFailure::UnknownSource)?;
                let peer = self.peers.get_mut(&index).context("unknown native peer")?;
                if let Some(pending) = peer.reconnect.as_mut() {
                    if pending
                        .handshake
                        .receive_continuation_challenge(source, wire, now)
                        .is_ok()
                    {
                        return Ok(());
                    }
                }
                peer.handshake
                    .as_mut()
                    .context(crate::novorudp::diagnostics::HandshakeFailure::MissingAttempt)?
                    .receive_continuation_challenge(source, wire, now)?;
                result.handshake_challenge_received = true;
            }
            ContinuationReceived::Complete(transcript) => {
                *assembled = true;
                // A valid cookie and digest do NOT authenticate a peer. Keep
                // the same admission/replay/reconnect and signed expiry checks.
                let recovery_peer = self.recovery_peer_for_source(source);
                if let Some(peer) = recovery_peer {
                    self.observe_udp_recovery(peer, UdpRecoveryEvent::HandshakeObserved, now);
                }
                let accepted = self.receive_handshake(source, &transcript, wall_ms, now);
                if accepted.is_err() {
                    if let Some(peer) = recovery_peer {
                        self.observe_udp_recovery(peer, UdpRecoveryEvent::HandshakeRejected, now);
                    }
                }
                accepted?;
            }
            ContinuationReceived::Pending => {}
        }
        Ok(())
    }

    pub fn try_send(&mut self, peer: usize, frame: &NovoRudpTransportFrameV0) -> Result<bool> {
        self.traffic_started = true;
        let io = self.peer_io(peer)?;
        let session = self
            .peers
            .get_mut(&peer)
            .context("unknown native peer")?
            .session
            .as_mut()
            .context("native peer not authenticated")?;
        session
            .try_send_limited(
                io.as_ref(),
                frame,
                Instant::now(),
                self.wire_budget.as_mut(),
            )
            .map(|sent| sent.is_some())
    }

    pub(crate) fn uses_deferred_writes(&self) -> bool {
        #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
        if self
            .bound_carriers
            .as_ref()
            .is_some_and(|io| io.deferred_writes())
        {
            return true;
        }
        self.io.deferred_writes()
    }

    pub(crate) fn peer_uses_deferred_writes(&self, peer: usize) -> bool {
        self.peer_io(peer).is_ok_and(|io| io.deferred_writes())
    }

    /// Terminal failure of ONE adopted stream, not an authentication success or
    /// permission to reuse it. Only a configured reconnect owner can retain
    /// unknown work while it obtains a freshly authenticated replacement.
    pub(crate) fn recoverable_carrier_failure(&self, peer: usize, error: &anyhow::Error) -> bool {
        self.configured
            .as_ref()
            .is_some_and(|policy| policy.reconnect_v1)
            && self.peer_uses_reliable_carrier(peer)
            && error.is::<super::carrier::NativeCarrierIoFailure>()
    }

    fn peer_io(&self, peer: usize) -> Result<Arc<dyn NativeDatagramIo>> {
        #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
        if self.peer_uses_reliable_carrier(peer) {
            return Ok(self
                .bound_carriers
                .as_ref()
                .context("bound carrier owner missing")?
                .for_route(self.peer_route(peer)?)?);
        }
        let _ = peer;
        Ok(self.io.clone())
    }

    pub(crate) fn peer_uses_reliable_carrier(&self, peer: usize) -> bool {
        self.peers
            .get(&peer)
            .and_then(|peer| peer.session.as_ref())
            .is_some_and(NativeUdpSession::is_bound_reliable_carrier)
    }

    pub(crate) fn drain_object_send(
        &mut self,
        peer: usize,
        stream: u64,
        id: [u8; 32],
        now: Instant,
    ) -> Result<bool> {
        let io = self.peer_io(peer)?;
        let session = self
            .peers
            .get_mut(&peer)
            .context("unknown native peer")?
            .session
            .as_mut()
            .context("native peer not authenticated")?;
        session.drain_object_send(io.as_ref(), stream, id, self.wire_budget.as_mut(), now)
    }

    pub(crate) fn cancel_object_send(
        &mut self,
        peer: usize,
        stream: u64,
        id: [u8; 32],
    ) -> Result<()> {
        self.cancel_retained_send(peer, stream, id, false)
    }
    pub(crate) fn retains_feedback(&self, peer: usize, frame: &NovoRudpTransportFrameV0) -> bool {
        self.peers
            .get(&peer)
            .and_then(|p| p.session.as_ref())
            .is_some_and(|session| session.retains_write(frame))
    }

    pub(crate) fn cancel_feedback_send(
        &mut self,
        peer: usize,
        stream: u64,
        id: [u8; 32],
    ) -> Result<()> {
        self.cancel_retained_send(peer, stream, id, true)
    }
    fn cancel_retained_send(
        &mut self,
        peer: usize,
        stream: u64,
        id: [u8; 32],
        feedback: bool,
    ) -> Result<()> {
        let io = self.peer_io(peer)?;
        let session = self
            .peers
            .get_mut(&peer)
            .context("unknown native peer")?
            .session
            .as_mut()
            .context("native peer not authenticated")?;
        session.cancel_send(
            io.as_ref(),
            stream,
            id,
            feedback,
            self.wire_budget.as_mut(),
            Instant::now(),
        )
    }

    pub fn poll_object(
        &mut self,
        peer: usize,
        object: &mut NativeObjectSender,
        now: Instant,
        quantum: usize,
    ) -> Result<usize> {
        self.traffic_started = true;
        let io = self.peer_io(peer)?;
        let session = self
            .peers
            .get_mut(&peer)
            .context("unknown native peer")?
            .session
            .as_mut()
            .context("native peer not authenticated")?;
        object.poll_send_limited(
            io.as_ref(),
            session,
            now,
            quantum,
            self.wire_budget.as_mut(),
        )
    }
}

mod configured_observation;
#[cfg(test)]
mod multiplex_tests;
pub(crate) mod observer_refresh;
pub use configured_observation::{ConfiguredUdpObservationsV1, ObservedUdpAddressV1};
mod reconnect;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod client_set_tests;

#[cfg(test)]
mod io_tests;
#[cfg(test)]
mod rejection_tests;
#[cfg(test)]
mod retirement_tests;
#[cfg(test)]
mod scratch_tests;
#[cfg(test)]
mod validator_reconnect_tests;

#[cfg(test)]
mod continuation_tests;

#[cfg(test)]
mod route_learning_tests;
