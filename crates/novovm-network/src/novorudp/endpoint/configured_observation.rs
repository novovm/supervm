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
    samples: Arc<Mutex<Vec<ObservedUdpAddressV1>>>,
    selected: Arc<Mutex<Option<Arc<observer_refresh::Witnesses>>>>,
    generation: Arc<AtomicU64>,
    responder: bool,
}

impl ConfiguredUdpObservationsV1 {
    fn replace(&self, witnesses: Option<observer_refresh::Witnesses>) -> Result<()> {
        let mut selected = self
            .selected
            .lock()
            .map_err(|_| anyhow::anyhow!("observer lock poisoned"))?;
        *selected = witnesses.map(Arc::new);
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
        self.selected.lock().ok()?.as_ref()?.failed_key()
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
        self.replace(Some(observer_refresh::Witnesses {
            keys,
            authority,
            state: Default::default(),
            failed: Default::default(),
        }))
    }

    pub fn current(&self, wall_ms: u64) -> Vec<ObservedUdpAddressV1> {
        let mut current: Vec<_> = self
            .samples
            .lock()
            .map(|observations| {
                observations
                    .iter()
                    .copied()
                    .filter(|entry| entry.expires_at_ms > wall_ms)
                    .collect()
            })
            .unwrap_or_default();
        let generation = self.generation.load(Ordering::Acquire);
        let snapshot = self.selected.lock().ok().and_then(|s| s.clone());
        if let Some(w) = snapshot {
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
}

struct Sample {
    session: [u8; 16],
    observer: SocketAddr,
    expires: Instant,
}

pub(super) struct ProbeState {
    shared: ConfiguredUdpObservationsV1,
    generation: u64,
    attempts: BTreeMap<usize, Attempt>,
    samples: BTreeMap<(usize, SocketAddr), Sample>,
    next: Option<Instant>,
}

impl NativeEndpoint {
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
            shared: shared.clone(),
            generation: 0,
            attempts: BTreeMap::new(),
            samples: BTreeMap::new(),
            next: None,
        });
        Ok(shared)
    }

    pub(super) fn configured_udp_peer(&self, index: usize) -> bool {
        self.peers
            .get(&index)
            .is_some_and(|peer| peer.configured_key.is_some() && peer.session.is_some())
            && self
                .peer_route(index)
                .is_ok_and(|route| matches!(route, NativeRoute::Udp(_)))
    }
}

impl ProbeState {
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
        // A single cheap generation check on the hot path. The endpoint
        // owner alone removes the old temporary peer. Do not touch a listener
        // refresh or any established configured business session.
        if self.replaced() {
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
                endpoint.observer_refresh = selected
                    .as_ref()
                    .map(|w| observer_refresh::Refresh::configured(w.clone(), local, now));
            }
        }
        self.attempts.retain(|&peer, attempt| {
            now < attempt.deadline
                && endpoint.configured_udp_peer(peer)
                && endpoint.session_id(peer) == Some(attempt.session)
        });
        self.samples.retain(|&(peer, _), sample| {
            now < sample.expires
                && endpoint.configured_udp_peer(peer)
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
            self.attempts.remove(&peer);
            if let (Some(local), Ok(NativeRoute::Udp(observer))) =
                (local, endpoint.peer_route(peer))
            {
                if address.is_ipv4() == local.is_ipv4() && admissible_observed_address(address) {
                    self.samples.insert(
                        (peer, address),
                        Sample {
                            session,
                            observer,
                            expires: now + SAMPLE_LIFETIME,
                        },
                    );
                }
            }
            false
        });

        let mut addresses = BTreeMap::<SocketAddr, BTreeMap<std::net::IpAddr, Instant>>::new();
        for (&(_, address), sample) in &self.samples {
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
                .filter_map(|(address, observers)| {
                    let minimum = if is_public_observed_endpoint_v2(address) {
                        2
                    } else {
                        1
                    };
                    let independent_observers = observers.len();
                    let mut leases = observers.into_values().collect::<Vec<_>>();
                    leases.sort_unstable_by(|a, b| b.cmp(a));
                    let expires = *leases.get(minimum - 1)?;
                    Some(ObservedUdpAddressV1 {
                        address,
                        independent_observers,
                        expires_at_ms: wall_ms.saturating_add(
                            expires.saturating_duration_since(now).as_millis() as u64,
                        ),
                    })
                })
                .collect();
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
            let Some(session) = endpoint.session_id(peer) else {
                continue;
            };
            let challenge = EndpointObservationProbeV2::default();
            if endpoint
                .try_send(peer, &challenge.request(session))
                .is_ok_and(|sent| sent)
            {
                self.attempts.insert(
                    peer,
                    Attempt {
                        challenge,
                        session,
                        deadline: now + ATTEMPT,
                    },
                );
            }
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
        shared.install_observers_v1([pin(2), pin(3)], resolve.clone())?;
        endpoint.poll(wall, now, 16)?;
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
