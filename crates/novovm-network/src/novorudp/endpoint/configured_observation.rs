use super::*;
use crate::endpoint_observation::{is_public_observed_endpoint_v2, EndpointObservationProbeV2};
use std::sync::Mutex;

// Observation cadence and lease, shared with the listener mapping protocol.
use super::observer_refresh::{ATTEMPT, INTERVAL, SAMPLE_LIFETIME};

#[derive(Clone, Copy)]
pub struct ObservedUdpAddressV1 {
    pub address: SocketAddr,
    pub expires_at_ms: u64,
    pub independent_observers: usize,
}

#[derive(Clone, Default)]
pub struct ConfiguredUdpObservationsV1(
    Arc<Mutex<Vec<ObservedUdpAddressV1>>>,
    Arc<std::sync::OnceLock<observer_refresh::Witnesses>>,
);

impl ConfiguredUdpObservationsV1 {
    /// Two non-business observer pins. Resolve their addresses only through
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
        self.1
            .set(observer_refresh::Witnesses {
                keys,
                authority,
                state: Default::default(),
            })
            .map_err(|_| anyhow::anyhow!("observation pins already installed"))
    }

    pub fn current(&self, wall_ms: u64) -> Vec<ObservedUdpAddressV1> {
        let mut current: Vec<_> = self
            .0
            .lock()
            .map(|observations| {
                observations
                    .iter()
                    .copied()
                    .filter(|entry| entry.expires_at_ms > wall_ms)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(w) = self.1.get() {
            if let Some(m) = w.state.current(wall_ms, Instant::now()) {
                if m.leases.is_some() && m.leases == w.leases(wall_ms) {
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
    attempts: BTreeMap<usize, Attempt>,
    samples: BTreeMap<(usize, SocketAddr), Sample>,
    next: Option<Instant>,
}

impl NativeEndpoint {
    pub fn observe_configured_udp_v1(&mut self) -> Result<ConfiguredUdpObservationsV1> {
        ensure!(
            self.configured.is_some()
                && !self.traffic_started
                && self.configured_observation.is_none(),
            "configured UDP observation requires an unstarted configured endpoint"
        );
        let shared = ConfiguredUdpObservationsV1::default();
        self.configured_observation = Some(ProbeState {
            shared: shared.clone(),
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
    pub(super) fn poll(
        &mut self,
        endpoint: &mut NativeEndpoint,
        frames: &mut Vec<NativeReceivedFrame>,
        wall_ms: u64,
        now: Instant,
    ) {
        if endpoint.observer_refresh.is_none() {
            if let Some(w) = self.shared.1.get() {
                if let Ok(local) = endpoint.local_addr() {
                    endpoint.observer_refresh =
                        Some(observer_refresh::Refresh::configured(w.clone(), local, now));
                }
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
        if let Ok(mut current) = self.shared.0.lock() {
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
