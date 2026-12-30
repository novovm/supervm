use super::*;
use crate::endpoint_observation::{is_public_observed_endpoint_v2, EndpointObservationProbeV2};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

// Observation cadence and lease, shared with the listener mapping protocol.
use super::observer_refresh::{ATTEMPT, INTERVAL, SAMPLE_LIFETIME};

#[derive(Clone, Copy)]
pub struct ObservedUdpAddressV1 {
    pub address: SocketAddr,
    pub expires_at_ms: u64,
    pub independent_observers: usize,
}

#[derive(Clone, Default)]
pub struct ConfiguredUdpObservationsV1 {
    #[cfg(feature = "iroh-transport")]
    binding: Arc<std::sync::OnceLock<(crate::novorudp::stun::Mapping, tokio::runtime::Handle)>>,
    samples: Arc<Mutex<Vec<Published>>>,
    selected: Arc<Mutex<Option<Selection>>>,
    generation: Arc<AtomicU64>,
    responder: bool,
}

#[derive(Clone)]
enum Selection {
    Pair(Arc<observer_refresh::Witnesses>),
    Probe(Arc<observer_refresh::ProbeHint>),
    Reverse(Arc<LeasedReverse>),
}

struct Published {
    observation: ObservedUdpAddressV1,
    lease: Option<(u64, NativeRecoveryLocatorV1)>,
}

struct LeasedReverse {
    key: Vec<u8>,
    id: String,
    authority: NativeRecoveryAuthorityV1,
}

fn renewal(old: NativeRecoveryLocatorV1, new: NativeRecoveryLocatorV1) -> bool {
    old.address == new.address
        && old.grant_revision == new.grant_revision
        && old.sequence <= new.sequence
}

impl LeasedReverse {
    fn current(&self, wall: u64) -> Option<NativeRecoveryLocatorV1> {
        let lease = (self.authority)(&self.key, wall)?;
        (lease.sequence > 0
            && lease.grant_revision > 0
            && wall < lease.expires_at_ms
            && (is_public_observed_endpoint_v2(lease.address)
                || cfg!(test) && lease.address.ip().is_loopback()))
        .then_some(lease)
    }

    fn client(
        &self,
        endpoint: &NativeEndpoint,
        wall: u64,
    ) -> Option<(usize, NativeRecoveryLocatorV1)> {
        let lease = self.current(wall)?;
        let route = NativeRoute::Udp(lease.address);
        let peer = *endpoint.sources.get(&route)?;
        let p = endpoint.peers.get(&peer)?;
        (p.configured_key.is_none()
            && !p.observation_only
            && p.id.as_ref() == self.id
            && endpoint.local_key != self.key
            && endpoint.peer_route(peer).ok() == Some(route))
        .then_some((peer, lease))
    }
}

impl ConfiguredUdpObservationsV1 {
    /// Only the async product owner opts in. Polling may live on a non-Tokio
    /// thread, so borrow the caller's DNS executor, never start a new runtime.
    #[cfg(feature = "iroh-transport")]
    pub fn request_binding_hint(&self) -> Option<crate::novorudp::stun::Mapping> {
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let (hint, _) = self.binding.get_or_init(|| (Default::default(), runtime));
        hint.request();
        Some(hint.clone())
    }
    fn replace(&self, selection: Option<Selection>) -> Result<()> {
        let mut selected = self
            .selected
            .lock()
            .map_err(|_| anyhow::anyhow!("observer lock poisoned"))?;
        *selected = selection;
        self.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    pub fn clear_observers_v1(&self) -> Result<()> {
        self.replace(None)
    }

    pub fn responder_available_v1(&self) -> bool {
        self.responder
    }

    /// Persistent for this selection until a successful round or replacement.
    pub fn failed_observer_v1(&self) -> Option<Vec<u8>> {
        match self.selected.lock().ok()?.as_ref()? {
            Selection::Pair(w) => w.failed_key(),
            Selection::Probe(_) | Selection::Reverse(_) => None,
        }
    }

    /// Only an already authenticated UDP client can answer. The authority must
    /// bind the signed observer lease to the current finalized head and grant.
    /// Unlike a bootstrap hint this evidence can corroborate a configured peer.
    pub fn install_leased_reverse_v1(
        &self,
        key: Vec<u8>,
        authority: NativeRecoveryAuthorityV1,
    ) -> Result<()> {
        ensure!(
            self.responder && key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
            "invalid leased reverse witness"
        );
        self.replace(Some(Selection::Reverse(Arc::new(LeasedReverse {
            id: peer_id_from_mldsa65_public_key_v1(&key).to_string(),
            key,
            authority,
        }))))
    }

    /// Help one authorized responder obtain a reciprocal challenge on this socket.
    /// The nonblocking resolver must withdraw the hint on expiry or loss of authority.
    /// This selection cannot produce a mapping or a recovery route.
    pub fn install_probe_only_v1(
        &self,
        key: Vec<u8>,
        resolve: Arc<dyn Fn(u64) -> Option<SocketAddr> + Send + Sync>,
    ) -> Result<()> {
        ensure!(
            self.responder && key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
            "invalid observer probe identity or listener"
        );
        self.replace(Some(Selection::Probe(Arc::new(
            observer_refresh::ProbeHint { key, resolve },
        ))))
    }

    /// Two independent peer keys, including live business peers. Resolve their addresses only through
    /// the live finalized UCA authority, never from the carrier or a static IP.
    pub fn install_observers_v1(
        &self,
        keys: [Vec<u8>; 2],
        authority: NativeRecoveryAuthorityV1,
    ) -> Result<()> {
        ensure!(
            keys[0] != keys[1]
                && keys
                    .iter()
                    .all(|k| k.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES),
            "distinct observation identities required"
        );
        self.replace(Some(Selection::Pair(Arc::new(
            observer_refresh::Witnesses {
                keys,
                authority,
                state: Default::default(),
                failed: Default::default(),
            },
        ))))
    }

    /// Select an exit for revalidation only. A local observation is never an
    /// authenticated global lease. During a move, do not pick the first address.
    pub fn unique_public_exit(&self, wall_ms: u64) -> Option<std::net::IpAddr> {
        let mut addresses = self
            .current(wall_ms)
            .into_iter()
            .filter(|o| o.independent_observers >= 2 && is_public_observed_endpoint_v2(o.address))
            .map(|o| o.address.ip());
        let ip = addresses.next()?;
        addresses.all(|other| other == ip).then_some(ip)
    }

    pub fn current(&self, wall_ms: u64) -> Vec<ObservedUdpAddressV1> {
        let generation = self.generation.load(Ordering::Acquire);
        let snapshot = self.selected.lock().ok().and_then(|s| s.clone());
        let lease = match &snapshot {
            Some(Selection::Reverse(w)) => w.current(wall_ms).map(|l| (generation, l)),
            _ => None,
        };
        let mut current: Vec<_> = self
            .samples
            .lock()
            .map(|observations| {
                observations
                    .iter()
                    .filter_map(|entry| {
                        let mut result = entry.observation;
                        if let Some((epoch, old)) = entry.lease {
                            let (selected, new) = lease?;
                            if epoch != selected
                                || !renewal(old, new)
                                || self.generation.load(Ordering::Acquire) != generation
                            {
                                return None;
                            }
                            result.expires_at_ms = result.expires_at_ms.min(new.expires_at_ms);
                        }
                        Some(result)
                    })
                    .filter(|entry| entry.expires_at_ms > wall_ms)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(Selection::Pair(w)) = snapshot {
            if let Some(m) = w.state.current(wall_ms, Instant::now()) {
                if m.leases.is_some()
                    && m.leases == w.leases(wall_ms)
                    && self.generation.load(Ordering::Acquire) == generation
                {
                    current.push(ObservedUdpAddressV1 {
                        address: m.address,
                        expires_at_ms: m.expires_ms,
                        independent_observers: 2,
                    });
                }
            }
        }
        current
    }
}

struct Attempt {
    challenge: EndpointObservationProbeV2,
    session: [u8; 16],
    deadline: Instant,
    lease_end: u64,
}

struct Sample {
    session: [u8; 16],
    observer: SocketAddr,
    expires: Instant,
    lease_end: u64,
}

pub(super) struct ProbeState {
    #[cfg(test)]
    verified_replies: BTreeMap<SocketAddr, SocketAddr>,
    reverse: Option<String>,
    leased: Option<Arc<LeasedReverse>>,
    client: Option<(usize, NativeRecoveryLocatorV1)>,
    next_client: Option<Instant>,
    shared: ConfiguredUdpObservationsV1,
    generation: u64,
    probe: observer_refresh::ProbeOnly,
    attempts: BTreeMap<usize, Attempt>,
    samples: BTreeMap<(usize, SocketAddr), Sample>,
    next: Option<Instant>,
}

impl NativeEndpoint {
    /// A probe-only listener may acquire or lose its configured witness.
    /// Move admission state, never fork it or transfer trust between sockets.
    pub fn inherit_observer_admission_v1(&mut self, prior: Self) -> Result<()> {
        ensure!(
            !self.traffic_started
                && self.wire_budget.is_none()
                && self.endpoint_observer
                && prior.endpoint_observer
                && self.configured_observation.is_some()
                && prior.configured_observation.is_some()
                && self.local_key == prior.local_key
                && Arc::ptr_eq(&self.io, &prior.io)
                && prior.wire_budget.is_some(),
            "observer receive owner differs"
        );
        self.replay = prior.replay;
        self.wire_budget = prior.wire_budget;
        Ok(())
    }

    /// The normal configured challenge interval plus one response budget.
    pub fn configured_observer_recent_v1(&self, peer: usize, now: Instant) -> bool {
        self.configured_udp_peer(peer)
            && self
                .peer_last_authenticated(peer)
                .is_some_and(|last| now.saturating_duration_since(last) <= INTERVAL + ATTEMPT)
    }

    pub fn observe_configured_udp_v1(&mut self) -> Result<ConfiguredUdpObservationsV1> {
        ensure!(
            (self.configured.is_some() || self.open.is_some())
                && self.observer_refresh.is_none()
                && !self.traffic_started
                && self.configured_observation.is_none(),
            "configured UDP observation requires an unstarted configured endpoint"
        );
        // Keep admission policy and capacity unchanged. Only an endpoint
        // already accepting authenticated clients can advertise this service.
        if self.open.is_some() {
            self.enable_endpoint_observer_v2()?;
        }
        let shared = ConfiguredUdpObservationsV1 {
            responder: self.endpoint_observer && self.open.is_some(),
            ..Default::default()
        };
        self.configured_observation = Some(ProbeState {
            #[cfg(test)]
            verified_replies: BTreeMap::new(),
            reverse: None,
            leased: None,
            client: None,
            next_client: None,
            shared: shared.clone(),
            generation: 0,
            probe: Default::default(),
            attempts: BTreeMap::new(),
            samples: BTreeMap::new(),
            next: None,
        });
        Ok(shared)
    }

    /// The caller has verified this device against the same finalized UCA state
    /// as the configured peers. Its address must come from a live UDP handshake.
    pub fn enable_reverse_witness_v1(&mut self, key: &[u8]) -> Result<()> {
        ensure!(
            !self.traffic_started
                && self.open.is_some()
                && self.configured.is_some()
                && key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES
                && key != self.local_key
                && !self
                    .peers
                    .values()
                    .any(|p| p.configured_key.as_deref() == Some(key)),
            "invalid reverse witness"
        );
        let state = self
            .configured_observation
            .as_mut()
            .context("observation inactive")?;
        ensure!(state.reverse.is_none(), "reverse witness already bound");
        state.reverse = Some(peer_id_from_mldsa65_public_key_v1(key).to_string());
        Ok(())
    }

    pub(super) fn configured_udp_peer(&self, index: usize) -> bool {
        self.peers
            .get(&index)
            .is_some_and(|peer| peer.configured_key.is_some() && peer.session.is_some())
            && self
                .peer_route(index)
                .is_ok_and(|route| matches!(route, NativeRoute::Udp(_)))
    }

    // Retire before the handshake loop can transmit a retry to a stale address.
    pub(super) fn retire_stale_probe(&mut self, wall_ms: u64, now: Instant) {
        if let Some(state) = self.configured_observation.as_mut() {
            let replaced = state.replaced();
            if let Some(peer) = state.probe.retire_if_stale(replaced, wall_ms, now) {
                self.end_observation_peer(peer);
            }
        }
    }
}

impl ProbeState {
    fn set_client(&mut self, client: Option<(usize, NativeRecoveryLocatorV1)>, wall: u64) {
        if self.client != client {
            if let Some((old, prior)) = self.client {
                if !client.is_some_and(|(p, l)| {
                    p == old && wall < prior.expires_at_ms && renewal(prior, l)
                }) {
                    self.attempts.remove(&old);
                    self.samples.retain(|&(p, _), _| p != old);
                }
            }
            self.client = client;
        }
    }

    pub(super) fn replaced(&self) -> bool {
        self.generation != self.shared.generation.load(Ordering::Acquire)
    }

    pub(super) fn poll(
        &mut self,
        endpoint: &mut NativeEndpoint,
        frames: &mut Vec<NativeReceivedFrame>,
        wall_ms: u64,
        now: Instant,
    ) {
        #[cfg(feature = "iroh-transport")]
        if endpoint.stun.is_none() {
            if let Some((handle, runtime)) = self.shared.binding.get() {
                if let Ok(local) = endpoint.local_addr() {
                    let mut binding =
                        crate::novorudp::stun::Bindings::new(handle.clone(), local.is_ipv4());
                    binding.runtime = Some(runtime.clone());
                    endpoint.stun = Some(binding);
                }
            }
        }
        // A single cheap generation check on the hot path. The endpoint
        // owner alone removes the old temporary peer. Do not touch a listener
        // refresh or any established configured business session.
        if self.replaced() {
            self.set_client(None, wall_ms);
            self.leased = None;
            self.probe.clear(endpoint, frames);
            if let Some(refresh) = endpoint.observer_refresh.take() {
                if !refresh.is_configured() {
                    endpoint.observer_refresh = Some(refresh);
                    return;
                }
                refresh.cancel(endpoint);
            }
            if let (Ok(selected), Ok(local)) = (self.shared.selected.lock(), endpoint.local_addr())
            {
                self.generation = self.shared.generation.load(Ordering::Acquire);
                match selected.as_ref() {
                    Some(Selection::Pair(w)) => {
                        endpoint.observer_refresh =
                            Some(observer_refresh::Refresh::configured(w.clone(), local, now));
                    }
                    Some(Selection::Probe(hint)) => self.probe.hint = Some(hint.clone()),
                    Some(Selection::Reverse(w)) if self.reverse.is_none() => {
                        self.leased = Some(w.clone())
                    }
                    Some(Selection::Reverse(_)) => {}
                    None => {}
                }
            }
        }
        if self.probe.hint.is_some() && endpoint.observer_refresh.is_none() {
            self.probe.poll(endpoint, frames, wall_ms, now);
        }
        if let Some(w) = &self.leased {
            self.set_client(w.client(endpoint, wall_ms), wall_ms);
        }
        let client = self.client;
        let lease_end = |peer| {
            client
                .filter(|(id, _)| *id == peer)
                .map_or(u64::MAX, |(_, l)| l.expires_at_ms)
        };
        let reverse = self.reverse.as_deref();
        let eligible = |peer: usize| {
            endpoint.configured_udp_peer(peer)
                || client.is_some_and(|(id, _)| peer == id)
                || (reverse.is_some()
                    && endpoint.peer_id(peer).ok() == reverse
                    && endpoint.session_id(peer).is_some()
                    && matches!(endpoint.peer_route(peer), Ok(NativeRoute::Udp(_))))
        };
        self.attempts.retain(|&peer, attempt| {
            attempt.lease_end = attempt.lease_end.min(lease_end(peer));
            wall_ms < attempt.lease_end
                && now < attempt.deadline
                && eligible(peer)
                && endpoint.session_id(peer) == Some(attempt.session)
        });
        self.samples.retain(|&(peer, _), sample| {
            sample.lease_end = sample.lease_end.min(lease_end(peer));
            wall_ms < sample.lease_end
                && now < sample.expires
                && eligible(peer)
                && endpoint.session_id(peer) == Some(sample.session)
        });
        let local = endpoint.local_addr().ok();
        frames.retain(|frame| {
            let peer = frame.peer();
            let Some(attempt) = self.attempts.get(&peer) else {
                return true;
            };
            let Some(address) = attempt.challenge.observed(frame, peer, attempt.session) else {
                return true;
            };
            let session = attempt.session;
            let lease_end = attempt.lease_end;
            self.attempts.remove(&peer);
            if let (Some(local), Ok(NativeRoute::Udp(observer))) =
                (local, endpoint.peer_route(peer))
            {
                #[cfg(test)]
                self.verified_replies.insert(observer, address);
                if address.is_ipv4() == local.is_ipv4() && admissible_observed_address(address) {
                    self.samples.insert(
                        (peer, address),
                        Sample {
                            session,
                            observer,
                            expires: now + SAMPLE_LIFETIME,
                            lease_end,
                        },
                    );
                }
            }
            false
        });

        self.publish_samples(wall_ms, now);
        // The original listener releases temporary sessions after its answer.
        // A leased reverse client may already be connected before discovery.
        let incoming = reverse.and_then(|id| {
            frames.iter().find_map(|frame| {
                (frame.peer_id() == id
                    && !self.attempts.contains_key(&frame.peer())
                    && crate::endpoint_observation::observation_reply_v2(endpoint, frame).is_some())
                .then_some(frame.peer())
            })
        });
        let leased = client.map(|(peer, _)| peer).filter(|peer| {
            self.next_client.is_none_or(|next| now >= next) && !self.attempts.contains_key(peer)
        });
        if let Some(peer) = incoming.or(leased) {
            if leased.is_some() {
                self.next_client = Some(now + INTERVAL);
            }
            self.challenge(endpoint, peer, now, lease_end(peer));
        }
        if self.next.is_some_and(|next| now < next) {
            return;
        }
        let peers: Vec<_> = endpoint
            .peers
            .keys()
            .copied()
            .filter(|&peer| endpoint.configured_udp_peer(peer))
            .collect();
        if peers.is_empty() {
            return;
        }
        self.next = Some(now + INTERVAL);
        for peer in peers {
            self.challenge(endpoint, peer, now, u64::MAX);
        }
    }

    fn challenge(
        &mut self,
        endpoint: &mut NativeEndpoint,
        peer: usize,
        now: Instant,
        lease_end: u64,
    ) {
        let Some(session) = endpoint.session_id(peer) else {
            return;
        };
        let challenge = EndpointObservationProbeV2::default();
        if endpoint
            .try_send(peer, &challenge.request(session))
            .unwrap_or(false)
        {
            self.attempts.insert(
                peer,
                Attempt {
                    challenge,
                    session,
                    deadline: now + ATTEMPT,
                    lease_end,
                },
            );
        }
    }

    fn publish_samples(&self, wall_ms: u64, now: Instant) {
        let client = self.client;
        let mut addresses = BTreeMap::<SocketAddr, BTreeMap<std::net::IpAddr, Instant>>::new();
        for (&(peer, address), sample) in &self.samples {
            if client.is_some_and(|(id, _)| peer == id) {
                continue;
            }
            addresses
                .entry(address)
                .or_default()
                .entry(sample.observer.ip())
                .and_modify(|expires| *expires = (*expires).max(sample.expires))
                .or_insert(sample.expires);
        }
        if let Ok(mut current) = self.shared.samples.lock() {
            *current = addresses
                .into_iter()
                .filter_map(|(address, mut observers)| {
                    let minimum = if is_public_observed_endpoint_v2(address) {
                        2
                    } else {
                        1
                    };
                    // Only a missing second public witness may use this lease.
                    // Keep independently valid configured samples unconditionally.
                    let lease = if observers.len() < minimum {
                        let (peer, mut lease) = client?;
                        let sample = self.samples.get(&(peer, address))?;
                        lease.expires_at_ms = lease.expires_at_ms.min(sample.lease_end);
                        observers.insert(sample.observer.ip(), sample.expires);
                        Some((self.generation, lease))
                    } else {
                        None
                    };
                    let independent_observers = observers.len();
                    let mut leases = observers.into_values().collect::<Vec<_>>();
                    leases.sort_unstable_by(|a, b| b.cmp(a));
                    let expires = *leases.get(minimum - 1)?;
                    let expires = wall_ms
                        .saturating_add(expires.saturating_duration_since(now).as_millis() as u64);
                    Some(Published {
                        observation: ObservedUdpAddressV1 {
                            address,
                            independent_observers,
                            expires_at_ms: lease
                                .map_or(expires, |(_, l)| expires.min(l.expires_at_ms)),
                        },
                        lease,
                    })
                })
                .collect();
        }
    }
}

fn admissible_observed_address(address: SocketAddr) -> bool {
    if address.port() == 0
        || address.ip().is_unspecified()
        || address.ip().is_loopback()
        || address.ip().is_multicast()
    {
        return false;
    }
    match address {
        SocketAddr::V4(address) => {
            let ip = address.ip();
            !ip.is_link_local() && !ip.is_broadcast()
        }
        SocketAddr::V6(address) => {
            address.scope_id() == 0
                && address.flowinfo() == 0
                && !address.ip().is_unicast_link_local()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_identity::key;
    use std::{
        net::UdpSocket,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn unique_public_exit_follows_leases_not_ports_or_first_record() {
        let samples = ConfiguredUdpObservationsV1::default();
        let observe = |address: &str, independent_observers, expires_at_ms| {
            samples.samples.lock().unwrap().push(Published {
                observation: ObservedUdpAddressV1 {
                    address: address.parse().unwrap(),
                    independent_observers,
                    expires_at_ms,
                },
                lease: None,
            });
        };
        observe("192.168.1.1:11", 2, 100);
        observe("9.9.9.9:12", 1, 100);
        assert_eq!(samples.unique_public_exit(10), None);
        observe("8.8.8.8:13", 2, 20);
        observe("8.8.8.8:14", 2, 20);
        assert_eq!(samples.unique_public_exit(11), "8.8.8.8".parse().ok());
        observe("1.1.1.1:15", 2, 40);
        assert_eq!(samples.unique_public_exit(12), None);
        assert_eq!(samples.unique_public_exit(20), "1.1.1.1".parse().ok());
        assert_eq!(samples.unique_public_exit(40), None);
    }

    #[test]
    fn authenticated_observation_preserves_original_business_stream_permissions() -> Result<()> {
        use crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM;
        use crate::novorudp::{NovoRudpTransportFrameKindV0, NovoRudpTransportFrameV0};
        for stream in [ENDPOINT_OBSERVATION_STREAM, 7] {
            let start = Instant::now();
            let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
            let budget = NativeHandshakeBudget {
                lifetime: ATTEMPT,
                retry: Duration::from_millis(40),
            };
            let mut server = NativeEndpoint::listen_clients(
                UdpSocket::bind("127.0.0.1:0")?,
                key(1),
                1,
                vec![stream],
                budget.clone(),
            )?;
            let shared = server.observe_configured_udp_v1()?;
            assert!(shared.responder_available_v1());
            let socket = UdpSocket::bind("127.0.0.1:0")?;
            let expected = socket.local_addr()?;
            let mut client = NativeEndpoint::connect_client(
                socket,
                key(2),
                NativePeer {
                    address: server.local_addr()?,
                    key: key(1).public_key().to_vec(),
                },
                budget,
                wall,
                start,
            )?;
            let challenge = EndpointObservationProbeV2::default();
            let mut sent = false;
            let mut deliveries = 0;
            let mut answered = false;
            while !answered && start.elapsed() < ATTEMPT {
                let now = Instant::now();
                let wall_ms = wall + start.elapsed().as_millis() as u64;
                for frame in server.poll(wall_ms, now, 16)?.frames {
                    assert_eq!(frame.frame().payload, b"business");
                    deliveries += 1;
                }
                for frame in client.poll(wall_ms, now, 16)?.frames {
                    let session = client.session_id(0).unwrap();
                    assert_eq!(challenge.observed(&frame, 0, session), Some(expected));
                    answered = true;
                }
                if let Some(session) = client.session_id(0) {
                    if !sent {
                        let data = NovoRudpTransportFrameV0::new(
                            NovoRudpTransportFrameKindV0::Data,
                            session,
                            ENDPOINT_OBSERVATION_STREAM,
                            1,
                            0,
                            0,
                            b"business".to_vec(),
                        );
                        assert!(client.try_send(0, &data)?);
                        assert!(client.try_send(0, &challenge.request(session))?);
                        sent = true;
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(answered);
            assert_eq!(
                deliveries,
                usize::from(stream == ENDPOINT_OBSERVATION_STREAM)
            );
        }
        Ok(())
    }

    #[test]
    fn changing_witnesses_retires_only_temporary_peer_and_reports_failures() -> Result<()> {
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        let local = socket.local_addr()?;
        let now = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let mut endpoint = NativeEndpoint::listen_clients(
            socket,
            key(1),
            1,
            vec![7],
            NativeHandshakeBudget {
                lifetime: ATTEMPT,
                retry: Duration::from_millis(40),
            },
        )?;
        let shared = endpoint.observe_configured_udp_v1()?;
        assert!(shared.responder_available_v1());
        let pin = |i| key(i).public_key().to_vec();
        let silent = UdpSocket::bind("127.0.0.1:0")?;
        let first = silent.local_addr()?;
        let second = "127.0.0.2:45001".parse()?;
        let second_key = pin(3);
        let resolve: NativeRecoveryAuthorityV1 = Arc::new(move |k, _| {
            Some(NativeRecoveryLocatorV1 {
                sequence: 1,
                grant_revision: 1,
                expires_at_ms: wall + 30000,
                address: if k == second_key { second } else { first },
            })
        });
        let probe_sink = UdpSocket::bind("127.0.0.3:0")?;
        probe_sink.set_nonblocking(true)?;
        let target = probe_sink.local_addr()?;
        let until = wall + 1;
        shared.install_probe_only_v1(pin(5), Arc::new(move |t| (t < until).then_some(target)))?;
        endpoint.poll(wall, now, 16)?;
        let temporary = endpoint.observation_peer.context("probe did not start")?;
        endpoint.poll(until, now + Duration::from_millis(1), 16)?;
        assert!(!endpoint.peers.contains_key(&temporary));
        assert!(endpoint.observation_peer.is_none());
        assert_eq!(
            probe_sink.recv(&mut [0; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        shared.install_probe_only_v1(pin(5), Arc::new(move |_| Some(target)))?;
        endpoint.poll(until, now + Duration::from_millis(1), 16)?;
        assert!(
            endpoint.observation_peer.is_none(),
            "hint change bypassed cadence"
        );
        let now = now + INTERVAL;
        let wall = wall + INTERVAL.as_millis() as u64;
        endpoint.poll(wall, now, 16)?;
        let replaced = endpoint
            .observation_peer
            .context("second probe did not start")?;
        shared.install_observers_v1([pin(2), pin(3)], resolve.clone())?;
        endpoint.poll(wall, now, 16)?;
        assert!(!endpoint.peers.contains_key(&replaced));
        endpoint.poll(wall, now, 16)?;
        let old = endpoint.observation_peer.context("first attempt")?;
        shared.install_observers_v1([pin(4), pin(3)], resolve.clone())?;
        endpoint.poll(wall, now, 16)?;
        assert!(!endpoint.peers.contains_key(&old));
        endpoint.poll(wall, now, 16)?;
        assert!(endpoint.observation_peer.is_some());
        endpoint.poll(wall + 3000, now + ATTEMPT, 16)?;
        assert_eq!(shared.failed_observer_v1(), Some(pin(4)));
        assert_eq!(shared.failed_observer_v1(), Some(pin(4)));
        shared.install_observers_v1([pin(1), pin(3)], resolve)?;
        assert!(shared.failed_observer_v1().is_none());
        endpoint.poll(wall + 3000, now + ATTEMPT, 16)?;
        endpoint.poll(wall + 3000, now + ATTEMPT, 16)?;
        assert_eq!(shared.failed_observer_v1(), Some(pin(1)));
        shared.clear_observers_v1()?;
        endpoint.poll(wall + 3000, now + ATTEMPT, 16)?;
        assert!(endpoint.observation_peer.is_none());
        assert!(endpoint.observer_refresh.is_none());
        assert!(shared.failed_observer_v1().is_none());
        assert_eq!(endpoint.local_addr()?, local);
        Ok(())
    }

    #[test]
    fn leased_reverse_borrows_only_the_existing_authenticated_client() -> Result<()> {
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let budget = NativeHandshakeBudget {
            lifetime: ATTEMPT,
            retry: Duration::from_millis(40),
        };
        let mut node = NativeEndpoint::listen_clients(
            UdpSocket::bind("127.0.0.1:0")?,
            key(10),
            1,
            vec![7],
            budget.clone(),
        )?;
        let shared = node.observe_configured_udp_v1()?;
        let local = node.local_addr()?;
        let socket = UdpSocket::bind("127.0.0.2:0")?;
        let address = socket.local_addr()?;
        let lease = NativeRecoveryLocatorV1 {
            address,
            grant_revision: 1,
            sequence: 3,
            expires_at_ms: wall + 30_000,
        };
        let pin = key(11).public_key().to_vec();
        shared.install_leased_reverse_v1(pin.clone(), Arc::new(move |_, _| Some(lease)))?;
        node.poll(wall, start, 16)?;
        assert!(node.observation_peer.is_none() && node.peers.is_empty());
        let mut client = NativeEndpoint::connect_client(
            socket,
            key(11),
            NativePeer {
                address: local,
                key: key(10).public_key().to_vec(),
            },
            budget,
            wall,
            start,
        )?;
        shared.install_leased_reverse_v1(
            key(12).public_key().to_vec(),
            Arc::new(move |_, _| Some(lease)),
        )?;
        let mut authorized = false;
        while start.elapsed() < ATTEMPT {
            let now = Instant::now();
            let time = wall + start.elapsed().as_millis() as u64;
            assert!(node.poll(time, now, 16)?.frames.is_empty());
            assert!(node.observation_peer.is_none() && shared.current(time).is_empty());
            for frame in client.poll(time, now, 16)?.frames {
                assert!(authorized, "unrelated client received a challenge");
                let (seen, reply) =
                    crate::endpoint_observation::observation_reply_v2(&client, &frame)
                        .context("expected a reverse challenge")?;
                assert_eq!(seen, local);
                assert!(client.try_send(0, &reply)?);
            }
            if !authorized && node.session_id(0).is_some() {
                assert!(node
                    .configured_observation
                    .as_ref()
                    .unwrap()
                    .client
                    .is_none());
                shared.install_leased_reverse_v1(pin.clone(), Arc::new(move |_, _| Some(lease)))?;
                authorized = true;
            }
            if node
                .configured_observation
                .as_ref()
                .unwrap()
                .verified_replies
                .get(&address)
                == Some(&local)
            {
                let session = node.session_id(0).context("original session missing")?;
                assert!(!node.configured_udp_peer(0));
                shared.clear_observers_v1()?;
                node.poll(time, now, 16)?;
                assert!(node
                    .configured_observation
                    .as_ref()
                    .unwrap()
                    .client
                    .is_none());
                assert_eq!(node.session_id(0), Some(session));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        anyhow::bail!("leased reverse challenge was not answered")
    }

    #[test]
    fn leased_reverse_requires_a_second_ip_and_cannot_extend_evidence() -> Result<()> {
        let now = Instant::now();
        let mut node = NativeEndpoint::listen_clients(
            UdpSocket::bind("127.0.0.1:0")?,
            key(1),
            1,
            vec![7],
            NativeHandshakeBudget {
                lifetime: ATTEMPT,
                retry: Duration::from_millis(40),
            },
        )?;
        let shared = node.observe_configured_udp_v1()?;
        let lease = NativeRecoveryLocatorV1 {
            address: "12.1.1.1:43001".parse()?,
            sequence: 2,
            grant_revision: 1,
            expires_at_ms: 30_000,
        };
        let active = Arc::new(Mutex::new(Some(lease)));
        let proof = active.clone();
        shared.install_leased_reverse_v1(
            key(2).public_key().to_vec(),
            Arc::new(move |_, _| *proof.lock().unwrap()),
        )?;
        node.poll(100, now, 16)?;
        let state = node.configured_observation.as_mut().unwrap();
        // Unit test of the publication rule only. Loopback is never publishable.
        let address = "12.1.1.2:43002".parse()?;
        let sample = |observer| Sample {
            session: [1; 16],
            observer,
            expires: now + SAMPLE_LIFETIME,
            lease_end: 30_000,
        };
        state.set_client(Some((1, lease)), 100);
        state.samples.insert((1, address), sample(lease.address));
        state.publish_samples(100, now);
        assert!(shared.current(100).is_empty());
        state
            .samples
            .insert((0, address), sample("12.1.1.1:43003".parse()?));
        state.publish_samples(100, now);
        assert!(shared.current(100).is_empty());
        state
            .samples
            .insert((0, address), sample("12.1.1.3:43003".parse()?));
        state.publish_samples(100, now);
        assert_eq!(shared.current(100)[0].independent_observers, 2);
        let newer = NativeRecoveryLocatorV1 {
            sequence: 3,
            expires_at_ms: 40_000,
            ..lease
        };
        *active.lock().unwrap() = Some(newer);
        state.set_client(Some((1, newer)), 10_000);
        state.publish_samples(10_000, now);
        assert_eq!(shared.current(10_000)[0].expires_at_ms, 30_000);
        assert!(shared.current(30_000).is_empty());
        *active.lock().unwrap() = Some(NativeRecoveryLocatorV1 {
            grant_revision: 2,
            ..newer
        });
        assert!(shared.current(10_001).is_empty());
        *active.lock().unwrap() = None;
        assert!(shared.current(10_002).is_empty());
        state.set_client(None, 10_002);
        assert!(!state.samples.contains_key(&(1, address)));
        Ok(())
    }

    #[test]
    fn probe_only_answers_on_original_socket_without_learning_a_mapping() -> Result<()> {
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let budget = NativeHandshakeBudget {
            lifetime: ATTEMPT,
            retry: Duration::from_millis(40),
        };
        let sink = UdpSocket::bind("127.0.0.3:0")?;
        let mut directory = NativeEndpoint::bind(
            UdpSocket::bind("127.0.0.2:0")?,
            key(11),
            vec![NativePeer {
                key: key(10).public_key().to_vec(),
                address: sink.local_addr()?,
            }],
            budget.clone(),
            wall,
            start,
        )?;
        directory.allow_clients(
            key(11),
            1,
            vec![crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM],
            budget.clone(),
        )?;
        let remote = directory.local_addr()?;
        let directory_samples = directory.observe_configured_udp_v1()?;
        directory.enable_reverse_witness_v1(key(12).public_key())?;
        let mut caller = NativeEndpoint::listen_clients(
            UdpSocket::bind("127.0.0.1:0")?,
            key(12),
            1,
            vec![7],
            budget,
        )?;
        let local = caller.local_addr()?;
        let shared = caller.observe_configured_udp_v1()?;
        shared.install_probe_only_v1(
            key(11).public_key().to_vec(),
            Arc::new(move |_| Some(remote)),
        )?;
        while start.elapsed() < ATTEMPT {
            let now = Instant::now();
            let wall = wall + now.saturating_duration_since(start).as_millis() as u64;
            assert!(caller.poll(wall, now, 16)?.frames.is_empty());
            assert!(directory.poll(wall, now, 16)?.frames.is_empty());
            assert!(shared.current(wall).is_empty());
            assert!(directory_samples.current(wall).is_empty());
            assert!(caller
                .configured_observation
                .as_ref()
                .unwrap()
                .verified_replies
                .is_empty());
            if directory
                .configured_observation
                .as_ref()
                .unwrap()
                .verified_replies
                .get(&local)
                == Some(&remote)
            {
                assert_eq!(caller.local_addr()?, local);
                assert!(caller.observation_peer.is_none());
                assert_eq!(caller.peer_count(), 0);
                assert!(shared.failed_observer_v1().is_none());
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        anyhow::bail!("no authenticated reciprocal challenge on the original socket")
    }

    #[test]
    fn reverse_witness_from_empty_pool_uses_original_socket() -> Result<()> {
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let budget = NativeHandshakeBudget {
            lifetime: Duration::from_secs(4),
            retry: Duration::from_millis(40),
        };
        let b = UdpSocket::bind("127.0.0.1:0")?;
        let g = UdpSocket::bind("127.0.0.2:0")?;
        let y = UdpSocket::bind("127.0.0.3:0")?;
        let addresses = [b.local_addr()?, g.local_addr()?];
        let local = y.local_addr()?;
        let peer = |i: usize| NativePeer {
            address: addresses[i],
            key: key(10 + i as u8).public_key().to_vec(),
        };
        let mut directories = Vec::new();
        for (i, socket) in [b, g].into_iter().enumerate() {
            let identity = key(10 + i as u8);
            let socket = Arc::new(socket);
            let mut waiting = NativeEndpoint::listen_clients_shared(
                socket.clone(),
                identity.clone(),
                4,
                vec![crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM],
                budget.clone(),
            )?;
            waiting.set_wire_budget_v1(128 * 1024, start)?;
            waiting.observe_configured_udp_v1()?;
            waiting.poll(wall, start, 16)?;
            let usage = waiting.wire_usage_v1(start);
            let mut ep = NativeEndpoint::bind_shared(
                socket,
                identity.clone(),
                vec![peer(1 - i)],
                budget.clone(),
                wall,
                start,
            )?;
            ep.enable_configured_reconnect_v1()?;
            ep.enable_configured_route_learning_v1()?;
            ep.allow_clients(
                identity,
                4,
                vec![crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM],
                budget.clone(),
            )?;
            ep.enable_client_reconnect_v1()?;
            let obs = ep.observe_configured_udp_v1()?;
            ep.inherit_observer_admission_v1(waiting)?;
            assert_eq!(ep.wire_usage_v1(start), usage);
            assert!(ep.enable_reverse_witness_v1(&peer(1 - i).key).is_err());
            ep.enable_reverse_witness_v1(key(12).public_key())?;
            assert!(obs.current(wall).is_empty());
            directories.push((ep, obs));
        }
        let mut listener = NativeEndpoint::listen_clients(y, key(12), 4, vec![7], budget)?;
        listener.enable_endpoint_observer_v2()?;
        let source = vec![peer(0), peer(1)];
        let available = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready = available.clone();
        let mapping = listener.observe_listener_mapping(
            Arc::new(move || {
                if ready.load(Ordering::Acquire) {
                    source.clone()
                } else {
                    vec![]
                }
            }),
            start,
        )?;
        listener.poll(wall, start, 16)?;
        assert!(listener.observation_peer.is_none());
        available.store(true, Ordering::Release);
        while start.elapsed() < Duration::from_secs(6) {
            let now = Instant::now();
            let time = wall + start.elapsed().as_millis() as u64;
            for (ep, _) in &mut directories {
                ep.poll(time, now, 16)?;
            }
            listener.poll(time, now, 16)?;
            // Loopback may complete authenticated probes but must never yield a lease.
            if directories.iter().enumerate().all(|(i, (ep, obs))| {
                assert!(obs.current(time).is_empty());
                let replies = &ep.configured_observation.as_ref().unwrap().verified_replies;
                replies.get(&local) == Some(&addresses[i])
                    && replies.get(&addresses[1 - i]) == Some(&addresses[i])
            }) && listener.observation_peer.is_none()
            {
                for (ep, _) in &directories {
                    assert!(ep.configured_observer_recent_v1(0, now));
                    assert!(!ep.configured_observer_recent_v1(
                        0,
                        now + INTERVAL + ATTEMPT + Duration::from_secs(1)
                    ));
                }
                assert_eq!(listener.local_addr()?, local);
                assert!(listener.observation_peer.is_none());
                assert!(
                    mapping.current(time, now).is_none(),
                    "loopback must not be published"
                );
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        anyhow::bail!(
            "missing reciprocal UDP samples: {:?}",
            directories
                .iter()
                .map(|(ep, _)| &ep.configured_observation.as_ref().unwrap().verified_replies)
                .collect::<Vec<_>>()
        )
    }

    #[test]
    #[ignore = "requires an explicit local non-loopback device address"]
    fn configured_udp_challenge_reports_the_original_listener() -> Result<()> {
        let address: std::net::IpAddr = std::env::var("NOVOVM_PUBLICATION_TEST_UPLINK")?.parse()?;
        let local = Arc::new(UdpSocket::bind(SocketAddr::new(address, 0))?);
        let remote = Arc::new(UdpSocket::bind(SocketAddr::new(address, 0))?);
        let local_address = local.local_addr()?;
        let remote_address = remote.local_addr()?;
        let start = Instant::now();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let budget = NativeHandshakeBudget {
            lifetime: Duration::from_secs(4),
            retry: Duration::from_millis(40),
        };
        let mut a = NativeEndpoint::bind_shared(
            local,
            key(1),
            vec![NativePeer {
                address: remote_address,
                key: key(2).public_key().to_vec(),
            }],
            budget.clone(),
            wall,
            start,
        )?;
        let mut b = NativeEndpoint::bind_shared(
            remote,
            key(2),
            vec![NativePeer {
                address: local_address,
                key: key(1).public_key().to_vec(),
            }],
            budget,
            wall,
            start,
        )?;
        a.enable_configured_reconnect_v1()?;
        b.enable_configured_reconnect_v1()?;
        let verified = a.observe_configured_udp_v1()?;
        let _peer_verified = b.observe_configured_udp_v1()?;
        assert!(verified.current(wall).is_empty());
        while start.elapsed() < Duration::from_secs(5) {
            let now = Instant::now();
            let wall = wall + now.saturating_duration_since(start).as_millis() as u64;
            assert!(a.poll(wall, now, 16)?.frames.is_empty());
            assert!(b.poll(wall, now, 16)?.frames.is_empty());
            if let Some(sample) = verified.current(wall).first() {
                assert_eq!(sample.address, local_address);
                assert_eq!(sample.independent_observers, 1);
                assert!(verified.current(sample.expires_at_ms).is_empty());
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        anyhow::bail!(
            "configured observation failed: initiator_ready={}, responder_ready={}",
            a.session_id(0).is_some(),
            b.session_id(0).is_some()
        )
    }
}
