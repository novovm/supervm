//! Periodic endpoint observations share the listener socket and packet budget.
use super::*;
#[cfg(any(test, feature = "iroh-transport"))]
use crate::endpoint_observation::ObservationSourcesV2;
use crate::endpoint_observation::{
    is_public_observed_endpoint_v2, EndpointObservationProbeV2, ENDPOINT_OBSERVATION_STREAM,
};
use std::sync::Mutex;

pub(super) const INTERVAL: Duration = Duration::from_secs(20);
pub(super) const ATTEMPT: Duration = Duration::from_secs(3);
pub(super) const SAMPLE_LIFETIME: Duration = Duration::from_secs(80);

#[derive(Clone, Copy)]
pub(crate) struct Mapping {
    pub address: SocketAddr,
    pub expires_ms: u64,
    expires: Instant,
    pub(super) leases: Option<[NativeRecoveryLocatorV1; 2]>,
}

#[derive(Clone, Default)]
pub(crate) struct Observation(Arc<Mutex<Option<Mapping>>>);

impl Observation {
    pub fn current(&self, wall_ms: u64, now: Instant) -> Option<Mapping> {
        self.0
            .lock()
            .ok()
            .and_then(|mapping| *mapping)
            .filter(|mapping| wall_ms < mapping.expires_ms && now < mapping.expires)
    }

    fn store(&self, mapping: Option<Mapping>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = mapping;
        }
    }
}

pub(super) struct Witnesses {
    pub keys: [Vec<u8>; 2],
    pub authority: NativeRecoveryAuthorityV1,
    pub state: Observation,
    pub failed: Mutex<Option<usize>>,
}

impl Witnesses {
    pub fn failed_key(&self) -> Option<Vec<u8>> {
        (*self.failed.lock().ok()?).map(|i| self.keys[i].clone())
    }

    pub fn leases(&self, wall: u64) -> Option<[NativeRecoveryLocatorV1; 2]> {
        let resolve = |key: &[u8]| {
            let lease = (self.authority)(key, wall)?;
            (lease.sequence != 0
                && lease.grant_revision != 0
                && wall < lease.expires_at_ms
                && NativeRoute::Udp(lease.address).validate().is_ok())
            .then_some(lease)
        };
        Some([resolve(&self.keys[0])?, resolve(&self.keys[1])?])
    }
}

enum Sources {
    #[cfg(any(test, feature = "iroh-transport"))]
    Listener(ObservationSourcesV2),
    Configured(Arc<Witnesses>),
}

pub(super) struct Refresh {
    source: Sources,
    local: SocketAddr,
    state: Observation,
    next: Instant,
    round: Option<Round>,
    retry: Option<ListenerRetry>,
}

// Only failed listener rounds need a candidate snapshot. Never start another
// round while the first is active, even if the directory changes.
struct ListenerRetry {
    peers: [NativePeer; 2],
    delay: Duration,
    due: Instant,
}

struct Round {
    leases: Option<[NativeRecoveryLocatorV1; 2]>,
    peers: [NativePeer; 2],
    first: Option<SocketAddr>,
    partner: Option<Attempt>,
    attempt: Attempt,
}

struct Attempt {
    peer: usize,
    deadline: Instant,
    probe: EndpointObservationProbeV2,
    sent: Option<[u8; 16]>,
    answered_reverse: bool,
}

impl Attempt {
    fn send_challenge(&mut self, endpoint: &mut NativeEndpoint) {
        if self.sent.is_none() {
            if let Some(session) = endpoint.session_id(self.peer) {
                if endpoint
                    .try_send(self.peer, &self.probe.request(session))
                    .unwrap_or(false)
                {
                    self.sent = Some(session);
                }
            }
        }
    }

    fn answer_reverse(&mut self, endpoint: &mut NativeEndpoint, frames: &[NativeReceivedFrame]) {
        if self.sent.is_some()
            && self.sent == endpoint.session_id(self.peer)
            && !self.answered_reverse
        {
            if let Some((_, reply)) = frames
                .iter()
                .filter(|f| f.peer() == self.peer)
                .find_map(|f| crate::endpoint_observation::observation_reply_v2(endpoint, f))
            {
                self.answered_reverse = endpoint.try_send(self.peer, &reply).unwrap_or(false);
            }
        }
    }
}

pub(super) struct ProbeHint {
    pub key: Vec<u8>,
    pub resolve: Arc<dyn Fn(u64) -> Option<SocketAddr> + Send + Sync>,
}

// The responder needs a caller before it can make its own reverse challenge.
// No Observation, leases, or recovery route are held by this caller.
#[derive(Default)]
pub(super) struct ProbeOnly {
    pub hint: Option<Arc<ProbeHint>>,
    active: Option<(SocketAddr, Attempt)>,
    next: Option<Instant>,
}

impl ProbeOnly {
    pub fn retire_if_stale(&mut self, replaced: bool, wall_ms: u64, now: Instant) -> Option<usize> {
        let (address, attempt) = self.active.as_ref()?;
        if replaced
            || now >= attempt.deadline
            || self.hint.as_ref().and_then(|h| (h.resolve)(wall_ms)) != Some(*address)
        {
            return self.active.take().map(|(_, a)| a.peer);
        }
        None
    }

    pub fn clear(&mut self, endpoint: &mut NativeEndpoint, frames: &mut Vec<NativeReceivedFrame>) {
        self.hint = None;
        if let Some((_, attempt)) = self.active.take() {
            frames.retain(|f| f.peer() != attempt.peer);
            endpoint.end_observation_peer(attempt.peer);
        }
        // Changing a hint cannot accelerate the existing probe cadence.
    }

    pub fn poll(
        &mut self,
        endpoint: &mut NativeEndpoint,
        frames: &mut Vec<NativeReceivedFrame>,
        wall_ms: u64,
        now: Instant,
    ) {
        let Some(hint) = &self.hint else { return };
        if let Some((address, attempt)) = self.active.as_mut() {
            let id = attempt.peer;
            let valid = now < attempt.deadline
                && endpoint.observation_peer == Some(id)
                && endpoint.sources.get(&NativeRoute::Udp(*address)) == Some(&id)
                && attempt
                    .sent
                    .is_none_or(|s| Some(s) == endpoint.session_id(id))
                && (hint.resolve)(wall_ms) == Some(*address);
            if valid {
                attempt.answer_reverse(endpoint, frames);
                attempt.send_challenge(endpoint);
            }
            // Consume even a late response here. Never admit these frames into
            // configured observations, open-client replies or business streams.
            frames.retain(|f| f.peer() != id);
            if !valid || attempt.answered_reverse {
                endpoint.end_observation_peer(id);
                self.active = None;
            }
            return;
        }
        if self.next.is_some_and(|next| now < next) || endpoint.observation_peer.is_some() {
            return;
        }
        self.next = Some(now + INTERVAL);
        let Some(address) = (hint.resolve)(wall_ms) else {
            return;
        };
        let Ok(local) = endpoint.local_addr() else {
            return;
        };
        if address.is_ipv4() != local.is_ipv4()
            || address.ip() == local.ip()
            || !is_public_observed_endpoint_v2(address)
                && !(cfg!(test) && address.ip().is_loopback() && local.ip().is_loopback())
            || endpoint.sources.contains_key(&NativeRoute::Udp(address))
        {
            return;
        }
        let peer = NativePeer {
            key: hint.key.clone(),
            address,
        };
        if let Ok(attempt) = endpoint.start_observation_peer(&peer, wall_ms, now) {
            self.active = Some((address, attempt));
        }
    }
}

impl NativeEndpoint {
    #[cfg(any(test, feature = "iroh-transport"))]
    pub(crate) fn observe_listener_mapping(
        &mut self,
        source: ObservationSourcesV2,
        now: Instant,
    ) -> Result<Observation> {
        ensure!(
            self.open.is_some() && !self.traffic_started && self.observer_refresh.is_none(),
            "observation requires the original idle listener"
        );
        let state = Observation::default();
        self.observer_refresh = Some(Refresh {
            source: Sources::Listener(source),
            local: self.local_addr()?,
            state: state.clone(),
            next: now,
            round: None,
            retry: None,
        });
        Ok(state)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn observe_paired_socket(&mut self, local: SocketAddr) -> Result<()> {
        ensure!(
            !self.traffic_started && self.local_addr()?.is_ipv6() && local.is_ipv4(),
            "paired observation requires an idle dual-stack listener"
        );
        let refresh = self
            .observer_refresh
            .as_mut()
            .context("missing observation")?;
        ensure!(!refresh.is_configured(), "configured observation is fixed");
        refresh.local = local;
        Ok(())
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn invalidate_paired_observation(&mut self, local: SocketAddr) {
        let Some(refresh) = &mut self.observer_refresh else {
            return;
        };
        if refresh.is_configured() || !refresh.local.is_ipv4() {
            return;
        }
        // Neither an in-flight first reply nor an old confirmed address
        // may be reused for a different physical socket.
        refresh.state.store(None);
        refresh.local = local;
        refresh.next = Instant::now();
        refresh.retry = None;
        if let Some(round) = refresh.round.take() {
            self.end_observation_peer(round.attempt.peer);
        }
    }

    fn start_observation_peer(
        &mut self,
        peer: &NativePeer,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Attempt> {
        self.start_witness(peer, wall_ms, now, None)
    }

    fn start_witness(
        &mut self,
        peer: &NativePeer,
        wall_ms: u64,
        now: Instant,
        partner_of: Option<usize>,
    ) -> Result<Attempt> {
        let address = NativeRoute::Udp(peer.address);
        let id = peer_id_from_mldsa65_public_key_v1(&peer.key);
        // Borrow an established authenticated route without changing its owner.
        // end_observation_peer only removes the dedicated temporary handle.
        if let Some(&handle) = self.sources.get(&address) {
            ensure!(
                self.configured_udp_peer(handle)
                    && self.peers.get(&handle).is_some_and(|p| p.id.as_ref() == id)
                    && self.peer_route(handle).is_ok_and(|route| route == address),
                "observation route occupied by a different or inactive peer"
            );
            return Ok(Attempt {
                peer: handle,
                deadline: now + ATTEMPT,
                probe: EndpointObservationProbeV2::default(),
                sent: None,
                answered_reverse: false,
            });
        }
        ensure!(
            self.observation_peer == partner_of
                && self.observation_partner.is_none()
                && !self.sources.contains_key(&address)
                && !self.reconnect_source_in_use(address)
                && !self
                    .peers
                    .values()
                    .chain(self.waiting_clients.iter())
                    .any(|peer| peer.id.as_ref() == id),
            "observation cannot replace an existing peer"
        );
        let identity = self
            .configured
            .as_ref()
            .map(|p| &p.identity)
            .or_else(|| self.open.as_ref().map(|p| &p.identity))
            .context("observation listener ended")?
            .clone();
        ensure!(identity.public_key() != peer.key, "self observation");
        let handshake = NativeHandshake::start_role(
            identity,
            peer.key.clone(),
            address,
            wall_ms,
            now,
            ATTEMPT,
            Duration::from_millis(350),
            Some(true),
        )?;
        let handle = self.next_peer;
        self.insert_client(
            Peer {
                id: id.into(),
                configured_key: None,
                observation_only: true,
                handshake: Some(handshake),
                session: None,
                streams: Some(BTreeSet::from([ENDPOINT_OBSERVATION_STREAM])),
                reconnect: None,
                last_authenticated: now,
            },
            address,
        )?;
        if partner_of.is_some() {
            self.observation_partner = Some(handle);
        } else {
            self.observation_peer = Some(handle);
        }
        Ok(Attempt {
            peer: handle,
            deadline: now + ATTEMPT,
            probe: EndpointObservationProbeV2::default(),
            sent: None,
            answered_reverse: false,
        })
    }

    pub(super) fn end_observation_peer(&mut self, peer: usize) {
        if self.observation_peer == Some(peer) {
            let partner = self.observation_partner.take();
            self.sources
                .retain(|_, handle| *handle != peer && Some(*handle) != partner);
            self.peers.remove(&peer);
            if let Some(other) = partner {
                self.peers.remove(&other);
            }
            self.observation_peer = None;
        }
    }
}

fn eligible_sources(
    source: &Sources,
    local: SocketAddr,
    wall: u64,
) -> Option<([NativePeer; 2], Option<[NativeRecoveryLocatorV1; 2]>)> {
    let (peers, leases): ([NativePeer; 2], _) = match source {
        #[cfg(any(test, feature = "iroh-transport"))]
        Sources::Listener(get) => (get().try_into().ok()?, None),
        Sources::Configured(w) => {
            let leases = w.leases(wall)?;
            (
                std::array::from_fn(|i| NativePeer {
                    key: w.keys[i].clone(),
                    address: leases[i].address,
                }),
                Some(leases),
            )
        }
    };
    (peers[0].key != peers[1].key
        && peers[0].address.ip() != peers[1].address.ip()
        && peers.iter().all(|p| {
            p.key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES
                && p.address.is_ipv4() == local.is_ipv4()
        }))
    .then_some((peers, leases))
}

// Signed discovery leases sort before probe hints. Promotion can swap
// positions without replacing either independent, currently authorized peer.
// Configured leases are still compared in order by the caller.
fn same_witness_pair(a: &[NativePeer; 2], b: &[NativePeer; 2]) -> bool {
    let same = |x: &NativePeer, y: &NativePeer| x.key == y.key && x.address == y.address;
    (same(&a[0], &b[0]) && same(&a[1], &b[1])) || (same(&a[0], &b[1]) && same(&a[1], &b[0]))
}

impl Refresh {
    #[cfg(feature = "iroh-transport")]
    pub(super) fn binding_ready(&mut self, wall_ms: u64, now: Instant) {
        // Re-evaluate available signed peers only. Keep any challenged flight,
        // failure backoff, and the full renewal cadence for healthy mappings.
        if self.round.is_none()
            && self.retry.is_none()
            && self.state.current(wall_ms, now).is_none()
        {
            self.next = now;
        }
    }
    pub(super) fn is_configured(&self) -> bool {
        matches!(self.source, Sources::Configured(_))
    }

    pub(super) fn cancel(self, endpoint: &mut NativeEndpoint) {
        self.state.store(None);
        if let Some(round) = self.round {
            endpoint.end_observation_peer(round.attempt.peer);
        }
    }

    // Keep addresses, challenge material and peer identities out of diagnostics.
    fn trace_listener(&self, _index: usize, _stage: &'static str) {
        #[cfg(feature = "iroh-transport")]
        if !self.is_configured() {
            crate::native_application::timing::record(
                "observer",
                format_args!("listener_witness={_index} stage={_stage}"),
            );
        }
    }

    fn failed(
        &mut self,
        endpoint: &NativeEndpoint,
        now: Instant,
        mut peers: [NativePeer; 2],
        index: usize,
    ) {
        if !self.is_configured() {
            // Remember the failed identity and address, not its rank in the
            // directory. Never save a partial observation between rounds.
            peers.swap(0, index);
            if let Some(open) = &endpoint.open {
                let cadence = open.budget.retry.min(INTERVAL);
                let delay = self
                    .retry
                    .as_ref()
                    .map_or(cadence, |last| last.delay.saturating_mul(2).min(INTERVAL));
                self.next = now + cadence;
                self.retry = Some(ListenerRetry {
                    peers,
                    delay,
                    due: now + delay,
                });
            }
        }
        self.notify(Some(index));
    }

    fn notify(&self, failure: Option<usize>) {
        #[cfg(not(any(test, feature = "iroh-transport")))]
        let Sources::Configured(w) = &self.source;
        #[cfg(any(test, feature = "iroh-transport"))]
        let w = match &self.source {
            Sources::Configured(w) => w,
            Sources::Listener(_) => return,
        };
        if failure.is_some() {
            self.state.store(None);
        }
        if let Ok(mut slot) = w.failed.lock() {
            *slot = failure;
        };
    }

    pub(super) fn configured(w: Arc<Witnesses>, local: SocketAddr, now: Instant) -> Self {
        Self {
            state: w.state.clone(),
            source: Sources::Configured(w),
            local,
            next: now,
            round: None,
            retry: None,
        }
    }

    pub(super) fn poll(
        &mut self,
        endpoint: &mut NativeEndpoint,
        frames: &mut Vec<NativeReceivedFrame>,
        wall_ms: u64,
        now: Instant,
    ) {
        // ProbeState reconciles the selected generation immediately after
        // this poll. Do not dispatch or promote frames from a retired peer.
        if self.is_configured()
            && endpoint
                .configured_observation
                .as_ref()
                .is_some_and(|state| state.replaced())
        {
            if let Some(round) = self.round.take() {
                if endpoint.observation_peer == Some(round.attempt.peer) {
                    frames.retain(|frame| frame.peer() != round.attempt.peer);
                }
                endpoint.end_observation_peer(round.attempt.peer);
            }
            return;
        }
        if self.round.is_none() {
            if now < self.next {
                return;
            }
            self.next = now + INTERVAL;
            let Some((mut peers, leases)) = eligible_sources(&self.source, self.local, wall_ms)
            else {
                // Nothing was sent. Recheck the in-memory listener pool on the
                // existing handshake cadence instead of waiting a full renewal.
                if !self.is_configured() {
                    if let Some(open) = endpoint.open.as_ref() {
                        self.next = now + open.budget.retry.min(INTERVAL);
                    }
                }
                self.state.store(None);
                return;
            };
            if let Some(last) = &self.retry {
                if !same_witness_pair(&last.peers, &peers) {
                    self.retry = None;
                } else if now < last.due {
                    if let Some(open) = &endpoint.open {
                        self.next = last.due.min(now + open.budget.retry);
                    }
                    return;
                } else if peers[0].key != last.peers[0].key {
                    // Both key/address pairs were just revalidated. Probe the
                    // last failure first so an outage costs only one flight.
                    peers.swap(0, 1);
                }
            }
            let Ok(attempt) = endpoint.start_observation_peer(&peers[0], wall_ms, now) else {
                self.trace_listener(0, "start_failed");
                self.failed(endpoint, now, peers, 0);
                return;
            };
            // Overlap the two independent handshakes on this listener's
            // original socket and wire budget. Each challenge stays bound
            // to its own session and both approvals are checked again.
            let partner = if self.retry.is_none()
                && !self.is_configured()
                && endpoint.observation_peer == Some(attempt.peer)
            {
                match endpoint.start_witness(&peers[1], wall_ms, now, Some(attempt.peer)) {
                    Ok(other) => Some(other),
                    Err(_) => {
                        endpoint.end_observation_peer(attempt.peer);
                        self.trace_listener(1, "start_failed");
                        self.failed(endpoint, now, peers, 1);
                        return;
                    }
                }
            } else {
                None
            };
            self.round = Some(Round {
                leases,
                peers,
                first: None,
                partner,
                attempt,
            });
            return;
        }

        let mut round = self.round.take().expect("active observation round");
        // A ready second session used to spend its reply budget waiting for
        // the first witness. Consume either reply first, even in one poll.
        if let Some(other) = round.partner.as_mut() {
            let session = endpoint.session_id(other.peer);
            if now < other.deadline
                && session.is_some()
                && (other.sent.is_none() || frames.iter().any(|frame| frame.peer() == other.peer))
                && eligible_sources(&self.source, self.local, wall_ms).is_some_and(
                    |(peers, leases)| {
                        leases == round.leases && same_witness_pair(&peers, &round.peers)
                    },
                )
            {
                other.send_challenge(endpoint);
                if endpoint.endpoint_observer && endpoint.observation_partner == Some(other.peer) {
                    other.answer_reverse(endpoint, frames);
                }
                if let Some(id) = other.sent.filter(|id| Some(*id) == session) {
                    let mut observed = None;
                    frames.retain(|frame| {
                        if frame.peer() != other.peer {
                            return true;
                        }
                        observed = other.probe.observed(frame, other.peer, id).or(observed);
                        false
                    });
                    if let Some(address) = observed {
                        // Retire just the completed temporary handle. The
                        // other flight retains its original absolute deadline.
                        let current = endpoint.observation_peer.take();
                        endpoint.observation_peer = endpoint.observation_partner.take();
                        endpoint.end_observation_peer(other.peer);
                        endpoint.observation_peer = current;
                        round.partner = None;
                        round.first = Some(address);
                        round.peers.swap(0, 1);
                        self.trace_listener(0, "observed");
                    }
                }
            }
        }
        let attempt = &mut round.attempt;
        let index = usize::from(round.first.is_some());
        let expected = &round.peers[index];
        if endpoint.observation_peer != Some(attempt.peer)
            && (!endpoint.configured_udp_peer(attempt.peer)
                || endpoint.peer_route(attempt.peer).ok()
                    != Some(NativeRoute::Udp(expected.address))
                || attempt
                    .sent
                    .is_some_and(|id| endpoint.session_id(attempt.peer) != Some(id)))
        {
            self.trace_listener(index, "session_lost");
            self.failed(endpoint, now, round.peers, index);
            return;
        }
        // Only answer one reciprocal challenge from the selected authenticated
        // UDP peer, before removing this temporary handle. A borrowed configured
        // session already has its own responder below the refresh path.
        if !frames.is_empty()
            && endpoint.endpoint_observer
            && endpoint.observation_peer == Some(attempt.peer)
            && now < attempt.deadline
            && !attempt.answered_reverse
            && attempt.sent.is_some()
            && eligible_sources(&self.source, self.local, wall_ms).is_some_and(|(peers, leases)| {
                leases == round.leases && same_witness_pair(&peers, &round.peers)
            })
        {
            attempt.answer_reverse(endpoint, frames);
        }
        let mut observed = None;
        frames.retain(|frame| {
            if frame.peer() != attempt.peer {
                // A speculative witness cannot deliver application frames.
                return endpoint.observation_partner != Some(frame.peer());
            }
            if now < attempt.deadline {
                if let Some(session) = attempt.sent {
                    observed = attempt
                        .probe
                        .observed(frame, attempt.peer, session)
                        .or(observed);
                }
            }
            // A shared route also carries objects and other independent probes.
            endpoint.observation_peer != Some(attempt.peer)
        });
        if let Some(address) = observed {
            let approved = eligible_sources(&self.source, self.local, wall_ms).is_some_and(
                |(approved, leases)| {
                    leases == round.leases && same_witness_pair(&approved, &round.peers)
                },
            );
            if !approved {
                endpoint.end_observation_peer(attempt.peer);
                self.trace_listener(index, "sources_changed");
                self.state.store(None);
                self.failed(endpoint, now, round.peers, index);
                return;
            }
            let partner = endpoint.observation_partner.take();
            endpoint.end_observation_peer(attempt.peer);
            endpoint.observation_peer = partner;
            if let Some(first) = round.first {
                if first != address {
                    self.trace_listener(index, "mapping_mismatch");
                    self.state.store(None);
                    self.failed(endpoint, now, round.peers, index);
                    return;
                }
                let valid = address.is_ipv4() == self.local.is_ipv4()
                    && is_public_observed_endpoint_v2(address);
                self.retry = None;
                self.trace_listener(index, if valid { "confirmed" } else { "non_public" });
                self.notify((!valid).then_some(1));
                self.state.store(valid.then_some(Mapping {
                    address,
                    leases: round.leases,
                    expires_ms: round.leases.iter().flatten().map(|l| l.expires_at_ms).fold(
                        wall_ms.saturating_add(SAMPLE_LIFETIME.as_millis() as u64),
                        u64::min,
                    ),
                    expires: now + SAMPLE_LIFETIME,
                }));
            } else if let Ok(mut attempt) = match round.partner.take() {
                Some(other) => Ok(other),
                None => endpoint.start_observation_peer(&round.peers[1], wall_ms, now),
            } {
                if now < attempt.deadline {
                    attempt.send_challenge(endpoint);
                }
                self.trace_listener(0, "observed");
                round.first = Some(address);
                round.attempt = attempt;
                self.round = Some(round);
            } else {
                self.trace_listener(1, "start_failed");
                self.failed(endpoint, now, round.peers, 1);
            }
        } else if now >= attempt.deadline {
            let stage = if attempt.sent.is_some() {
                "reply_timeout"
            } else if endpoint.session_id(attempt.peer).is_some() {
                "send_timeout"
            } else {
                #[cfg(feature = "iroh-transport")]
                if !self.is_configured() {
                    let wait = endpoint
                        .peers
                        .get(&attempt.peer)
                        .and_then(|peer| peer.handshake.as_ref())
                        .map_or("retired", NativeHandshake::observation_wait);
                    crate::native_application::timing::record(
                        "observer",
                        format_args!("listener_wait={wait} slot={index}"),
                    );
                }
                "handshake_timeout"
            };
            self.trace_listener(index, stage);
            endpoint.end_observation_peer(attempt.peer);
            self.failed(endpoint, now, round.peers, index);
        } else {
            attempt.send_challenge(endpoint);
            self.round = Some(round);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        endpoint_observation::observation_reply_v2,
        novorudp::{NovoRudpTransportFrameKindV0, NovoRudpTransportFrameV0},
        test_identity::key,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(feature = "iroh-transport")]
    #[test]
    fn paired_witness_uses_the_bound_socket_and_retires_the_old_flight() -> Result<()> {
        let v6 = UdpSocket::bind("[::1]:0")?;
        let primary = v6.local_addr()?;
        let mut listener = NativeEndpoint::listen_clients(
            v6,
            key(101),
            1,
            vec![7],
            NativeHandshakeBudget {
                lifetime: ATTEMPT,
                retry: Duration::from_millis(50),
            },
        )?;
        let v4 = UdpSocket::bind("127.0.0.1:0")?;
        let paired = v4.local_addr()?;
        let mapping = crate::novorudp::stun::Mapping::default();
        let original = listener.attach_paired_ipv4(v4, mapping.clone())?;
        let witnesses = [
            UdpSocket::bind("127.0.0.2:0")?,
            UdpSocket::bind("127.0.0.3:0")?,
        ];
        let peers: Vec<_> = witnesses
            .iter()
            .enumerate()
            .map(|(i, socket)| NativePeer {
                key: key(102 + i as u8).public_key().to_vec(),
                address: socket.local_addr().unwrap(),
            })
            .collect();
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let state = listener.observe_listener_mapping(Arc::new(move || peers.clone()), start)?;
        listener.observe_paired_socket(paired)?;
        listener.poll(wall, start, 16)?;
        assert!(listener.observation_peer.is_some());
        // The first poll installs the temporary peer. Drive the normal
        // handshake sender on subsequent polls, as the listener loop does.
        assert!(listener.observation_partner.is_some());
        assert_eq!(listener.peer_count(), 0);
        // Neither observer answers. Both must see the same bound source
        // before the first handshake times out.
        for witness in &witnesses {
            witness.set_nonblocking(true)?;
            loop {
                let elapsed = start.elapsed();
                ensure!(elapsed < ATTEMPT, "paired handshake not received");
                listener.poll(wall + elapsed.as_millis() as u64, start + elapsed, 16)?;
                match witness.recv_from(&mut [0; 2048]) {
                    Ok((_, source)) => {
                        assert_eq!(source, paired);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let next = UdpSocket::bind("127.0.0.4:0")?;
        let replacement = next.local_addr()?;
        listener.replace_paired_ipv4(&original, next, &mapping)?;
        assert!(listener.observation_peer.is_none());
        assert!(listener.observation_partner.is_none());
        assert!(listener.peers.is_empty() && listener.sources.is_empty());
        let refresh = listener.observer_refresh.as_ref().unwrap();
        assert!(refresh.round.is_none() && refresh.retry.is_none());
        assert_eq!(refresh.local, replacement);
        assert!(state.current(wall, Instant::now()).is_none());
        assert_eq!(listener.local_addr()?, primary);
        Ok(())
    }

    #[test]
    fn witness_order_is_not_identity_but_key_and_address_must_stay_paired() {
        let make = |i| NativePeer {
            key: key(i).public_key().to_vec(),
            address: SocketAddr::from(([127, 0, 0, i], 41000)),
        };
        let pair = [make(1), make(2)];
        let mut other = [make(2), make(1)];
        assert!(same_witness_pair(&pair, &other));
        other[0].address.set_port(41001);
        assert!(!same_witness_pair(&pair, &other));
        other[0].address = pair[1].address;
        other[0].key = make(3).key;
        assert!(!same_witness_pair(&pair, &other));
        other[0].key = pair[0].key.clone();
        other[1].key = pair[1].key.clone();
        assert!(!same_witness_pair(&pair, &other));
    }

    #[test]
    fn listener_retry_targets_last_failure_before_spending_another_flight() -> Result<()> {
        let x = UdpSocket::bind("127.0.0.2:0")?;
        let y = UdpSocket::bind("127.0.0.3:0")?;
        let peers = [
            NativePeer {
                key: key(102).public_key().to_vec(),
                address: x.local_addr()?,
            },
            NativePeer {
                key: key(103).public_key().to_vec(),
                address: y.local_addr()?,
            },
        ];
        let fresh = peers.clone();
        let tick = Duration::from_millis(50);
        let mut listener = NativeEndpoint::listen_clients(
            UdpSocket::bind("127.0.0.1:0")?,
            key(101),
            1,
            vec![7],
            NativeHandshakeBudget {
                lifetime: ATTEMPT,
                retry: tick,
            },
        )?;
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        listener.observe_listener_mapping(Arc::new(move || fresh.to_vec()), start)?;
        let mut refresh = listener.observer_refresh.take().unwrap();
        refresh.failed(&listener, start, peers, 1);
        listener.observer_refresh = Some(refresh);
        listener.poll(wall, start, 16)?;
        assert!(listener.observation_peer.is_none());
        listener.poll(wall + 50, start + tick, 16)?;
        assert!(listener.observation_partner.is_none());
        assert_eq!(listener.peers.len(), 1);
        assert_eq!(
            listener
                .sources
                .get(&NativeRoute::Udp(y.local_addr()?))
                .copied(),
            listener.observation_peer
        );
        let round = listener
            .observer_refresh
            .as_ref()
            .unwrap()
            .round
            .as_ref()
            .unwrap();
        assert!(round.first.is_none());
        assert_eq!(round.peers[1].address, x.local_addr()?);
        Ok(())
    }

    #[test]
    fn periodic_observation_retries_timeout_and_notices_replacement_without_overlap() -> Result<()>
    {
        let sockets = [
            UdpSocket::bind("127.0.0.1:0")?,
            UdpSocket::bind("127.0.0.2:0")?,
            UdpSocket::bind("127.0.0.3:0")?,
        ];
        let peers: Vec<_> = sockets
            .iter()
            .enumerate()
            .map(|(i, s)| NativePeer {
                key: key(102 + i as u8).public_key().to_vec(),
                address: s.local_addr().unwrap(),
            })
            .collect();
        let changed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let available = changed.clone();
        let tick = Duration::from_millis(50);
        let mut listener = NativeEndpoint::listen_clients(
            UdpSocket::bind("127.0.0.1:0")?,
            key(101),
            1,
            vec![7],
            NativeHandshakeBudget {
                lifetime: ATTEMPT,
                retry: tick,
            },
        )?;
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        listener.observe_listener_mapping(
            Arc::new(move || {
                let i = if available.load(std::sync::atomic::Ordering::Acquire) {
                    2
                } else {
                    0
                };
                vec![peers[i].clone(), peers[1].clone()]
            }),
            start,
        )?;
        let mut poll = |elapsed: Duration| -> Result<Option<usize>> {
            listener.poll(wall + elapsed.as_millis() as u64, start + elapsed, 16)?;
            Ok(listener.observation_peer)
        };
        let first = poll(Duration::ZERO)?.context("first attempt")?;
        assert_eq!(poll(tick)?, Some(first));
        assert!(poll(ATTEMPT)?.is_none());
        let retry = ATTEMPT + tick;
        assert!(poll(retry)?.is_some());
        let failed = retry + ATTEMPT;
        assert!(poll(failed)?.is_none());
        assert!(poll(failed + tick)?.is_none());
        let third = failed + tick * 2;
        assert!(poll(third)?.is_some());
        assert!(poll(third + ATTEMPT)?.is_none());
        changed.store(true, std::sync::atomic::Ordering::Release);
        assert!(poll(third + ATTEMPT + tick)?.is_some());
        assert_eq!(
            listener
                .observer_refresh
                .as_ref()
                .unwrap()
                .round
                .as_ref()
                .unwrap()
                .peers[0]
                .address,
            sockets[2].local_addr()?
        );
        Ok(())
    }

    #[test]
    fn periodic_observation_uses_one_listener_and_preserves_a_live_business_session() -> Result<()>
    {
        const BUSINESS: u64 = 7;
        let local_socket = UdpSocket::bind("127.0.0.1:0")?;
        let local_addr = local_socket.local_addr()?;
        let handset = key(101);
        let budget = NativeHandshakeBudget {
            lifetime: ATTEMPT,
            retry: Duration::from_millis(25),
        };
        let mut listener = NativeEndpoint::listen_clients(
            local_socket,
            handset.clone(),
            1,
            vec![BUSINESS],
            budget.clone(),
        )?;
        listener.enable_endpoint_observer_v2()?;
        let mut observers = Vec::new();
        let mut source = Vec::new();
        for (seed, ip) in [(102, "127.0.0.1:0"), (103, "127.0.0.2:0")] {
            let socket = UdpSocket::bind(ip)?;
            let identity = key(seed);
            source.push(NativePeer {
                key: identity.public_key().to_vec(),
                address: socket.local_addr()?,
            });
            let mut observer = NativeEndpoint::listen_clients(
                socket,
                identity,
                1,
                vec![ENDPOINT_OBSERVATION_STREAM],
                budget.clone(),
            )?;
            observer.enable_client_reconnect_v1()?;
            observers.push(observer);
        }
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let available = ready.clone();
        let state = listener.observe_listener_mapping(
            Arc::new(move || {
                if available.load(std::sync::atomic::Ordering::Acquire) {
                    source.clone()
                } else {
                    Vec::new()
                }
            }),
            start,
        )?;
        listener.poll(wall, start, 16)?;
        assert!(listener.observation_peer.is_none());
        assert_eq!(
            listener.observer_refresh.as_ref().unwrap().next,
            start + budget.retry
        );
        ready.store(true, std::sync::atomic::Ordering::Release);
        // Withdraw the pair after the first real reply is sent, before polling
        // the listener. The retired challenge must not advance to witness two.
        let mut withdrawn = false;
        let clock = Instant::now();
        while clock.elapsed() < ATTEMPT {
            let elapsed = start.elapsed();
            let now = start + elapsed;
            let time = wall + elapsed.as_millis() as u64;
            listener.poll(time, now, 16)?;
            if withdrawn && listener.observation_peer.is_none() {
                let refresh = listener.observer_refresh.as_ref().unwrap();
                assert!(refresh.round.is_none());
                assert_eq!(refresh.next, now + budget.retry);
                assert!(state.current(time, now).is_none());
                break;
            }
            for frame in observers[0].poll(time, now, 16)?.frames {
                let (_, reply) =
                    observation_reply_v2(&observers[0], &frame).context("first witness")?;
                if observers[0].try_send(frame.peer(), &reply)? {
                    ready.store(false, std::sync::atomic::Ordering::Release);
                    withdrawn = true;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(withdrawn && listener.observation_peer.is_none());
        ready.store(true, std::sync::atomic::Ordering::Release);
        let mut business = NativeEndpoint::connect_client(
            UdpSocket::bind("127.0.0.1:0")?,
            key(104),
            NativePeer {
                key: handset.public_key().to_vec(),
                address: local_addr,
            },
            budget,
            wall,
            start,
        )?;
        let mut prior_session = None;
        for round in 0..2 {
            let clock = Instant::now();
            let mut sampled = [0; 2];
            let mut held = None;
            let mut sent = false;
            let mut received = false;
            while clock.elapsed() < 3 * ATTEMPT {
                let elapsed = start.elapsed() + INTERVAL * round;
                let now = start + elapsed;
                let wall_ms = wall + elapsed.as_millis() as u64;
                business.poll(wall_ms, now, 16)?;
                if let Some(session) = business.session_id(0) {
                    if let Some(saved) = prior_session {
                        assert_eq!(session, saved);
                    } else {
                        prior_session = Some(session);
                    }
                    if !sent {
                        sent = business.try_send(
                            0,
                            &NovoRudpTransportFrameV0::new(
                                NovoRudpTransportFrameKindV0::Data,
                                session,
                                BUSINESS,
                                round as u64,
                                0,
                                0,
                                vec![round as u8],
                            ),
                        )?;
                    }
                }
                let report = listener.poll(wall_ms, now, 16)?;
                assert!(listener.peer_count() <= 1);
                for frame in report.frames {
                    assert_eq!(frame.frame().stream_id, BUSINESS);
                    assert_eq!(frame.frame().payload, vec![round as u8]);
                    received = true;
                }
                for (index, observer) in observers.iter_mut().enumerate() {
                    for frame in observer.poll(wall_ms, now, 16)?.frames {
                        let (observed_addr, reply) = observation_reply_v2(observer, &frame)
                            .context("authenticated listener observation")?;
                        assert_eq!(observed_addr, local_addr);
                        // After the serial retry round, hold witness zero
                        // until the second real reply has been consumed.
                        if round == 1 && index == 0 {
                            held = Some((frame.peer(), reply));
                            continue;
                        }
                        if observer.try_send(frame.peer(), &reply)? {
                            sampled[index] += 1;
                        }
                    }
                }
                if sampled == [0, 1]
                    && listener
                        .observer_refresh
                        .as_ref()
                        .and_then(|refresh| refresh.round.as_ref())
                        .is_some_and(|active| active.first.is_some())
                {
                    if let Some((peer, reply)) = held.take() {
                        assert!(observers[0].try_send(peer, &reply)?);
                        sampled[0] += 1;
                    }
                }
                if received && sampled == [1, 1] && listener.observation_peer.is_none() {
                    assert_eq!(listener.local_addr()?, local_addr);
                    assert!(
                        state.current(wall_ms, now).is_none(),
                        "loopback may not be public"
                    );
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(received, "observation interrupted business");
            assert_eq!(sampled, [1, 1], "both pinned observers queried once");
            assert!(listener.observation_peer.is_none());
        }
        Ok(())
    }

    #[test]
    fn existing_peer_observation_borrows_only_the_authenticated_udp_route() -> Result<()> {
        let now = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let a = Arc::new(UdpSocket::bind("127.0.0.1:0")?);
        let b = Arc::new(UdpSocket::bind("127.0.0.1:0")?);
        let remote = NativePeer {
            address: b.local_addr()?,
            key: key(2).public_key().to_vec(),
        };
        let local = NativePeer {
            address: a.local_addr()?,
            key: key(1).public_key().to_vec(),
        };
        let budget = NativeHandshakeBudget {
            lifetime: ATTEMPT,
            retry: Duration::from_millis(40),
        };
        let mut a = NativeEndpoint::bind_shared(
            a,
            key(1),
            vec![remote.clone()],
            budget.clone(),
            wall,
            now,
        )?;
        let mut b = NativeEndpoint::bind_shared(b, key(2), vec![local], budget, wall, now)?;
        assert!(a.start_observation_peer(&remote, wall, now).is_err());
        while a.session_id(0).is_none() || b.session_id(0).is_none() {
            ensure!(now.elapsed() < ATTEMPT, "configured handshake timed out");
            let time = wall + now.elapsed().as_millis() as u64;
            a.poll(time, Instant::now(), 16)?;
            b.poll(time, Instant::now(), 16)?;
            std::thread::sleep(Duration::from_millis(2));
        }
        let session = a.session_id(0);
        let other = NativePeer {
            key: key(3).public_key().to_vec(),
            ..remote.clone()
        };
        assert!(a.start_observation_peer(&other, wall, now).is_err());
        let borrowed = a.start_observation_peer(&remote, wall, now)?;
        assert_eq!(borrowed.peer, 0);
        assert!(a.observation_peer.is_none());
        a.end_observation_peer(borrowed.peer);
        assert_eq!(a.session_id(0), session);
        assert_eq!(a.peer_route(0)?, NativeRoute::Udp(remote.address));
        Ok(())
    }

    #[test]
    fn configured_witnesses_reject_same_ip_expiry_and_withdrawal() -> Result<()> {
        let keys = [
            key(101).public_key().to_vec(),
            key(102).public_key().to_vec(),
        ];
        let first = NativeRecoveryLocatorV1 {
            sequence: 9,
            grant_revision: 1,
            expires_at_ms: 100,
            address: "127.0.0.1:3000".parse()?,
        };
        let second = Arc::new(Mutex::new(Some(NativeRecoveryLocatorV1 {
            address: "127.0.0.1:4000".parse()?,
            ..first
        })));
        let other = second.clone();
        let pin = keys[0].clone();
        let witnesses = Witnesses {
            keys,
            state: Observation::default(),
            failed: Default::default(),
            authority: Arc::new(move |k, _| {
                if k == pin {
                    Some(first)
                } else {
                    *other.lock().unwrap()
                }
            }),
        };
        let local = "0.0.0.0:9000".parse()?;
        let sources = Sources::Configured(Arc::new(witnesses));
        assert!(eligible_sources(&sources, local, 99).is_none());
        let update = NativeRecoveryLocatorV1 {
            address: "127.0.0.2:4000".parse()?,
            ..first
        };
        *second.lock().unwrap() = Some(update);
        assert!(eligible_sources(&sources, local, 99).is_some());
        assert!(eligible_sources(&sources, local, 100).is_none());
        *second.lock().unwrap() = None;
        assert!(eligible_sources(&sources, local, 99).is_none());
        Ok(())
    }

    #[test]
    fn mapping_expires_on_either_clock() {
        let state = Observation::default();
        let now = Instant::now();
        state.store(Some(Mapping {
            address: "8.8.8.8:42".parse().unwrap(),
            leases: None,
            expires_ms: 2000,
            expires: now + Duration::from_secs(1),
        }));
        assert!(state.current(1999, now).is_some());
        assert!(state.current(2000, now).is_none());
        assert!(state.current(1000, now + Duration::from_secs(1)).is_none());
    }
}
