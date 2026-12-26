//! Read-only native query stream over the original Finished-bound NOVONET carrier.
use super::discovery::{AdmissionEvidence, NetworkUcaAdmission};
use super::*;
use crate::native_pipeline::{
    consensus::{
        native::{query_lane, MessageDomain},
        transport::fragment_domain,
    },
    service::client::{operator::receipt_proof::Download, NativeApplicationClient},
};
use novovm_network::transport_binding::BoundSecureChannelV1;
use novovm_network::{
    iroh_transport::{
        iroh_stream_failure_kind_v1, IrohConnectionFailureKindV1, IrohStreamFailureKindV1,
    },
    novorudp::{
        fragments::{FragmentProfile, OutgoingMessage},
        object_link::{NativeObjectLink, NativeSendPolicy},
    },
};
use novovm_protocol::native_query::{self as wire, Answer, Frame as QueryFrame, Request, Response};
use std::collections::BTreeMap;

#[cfg(test)]
use crate::native_pipeline::service::client::operator::receipt_proof::ProofTarget;

#[path = "query_admission_exchange.rs"]
mod query_admission_exchange;

pub(super) const ENTRY: &[u8; 8] = b"NVNETQR1";
const SELECTOR: &[u8; 8] = b"NVQUERY1";
pub(super) const UCA_PROTECTED_SELECTOR: &[u8; 8] = b"NVUCAAD2";
const IDLE: Duration = Duration::from_secs(30);

/// One response (or unchanged archive offset) can wait this long. A verified
/// chunk or state node starts the next independent request with a fresh budget.
pub(super) fn query_deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

pub(super) struct Read {
    pub(super) request: Request,
    pub(super) answer: oneshot::Sender<Answer>,
    pub(super) peer_id: Option<String>,
    pub(super) locator_authority: bool,
}

#[derive(Clone)]
pub(super) struct Ingress {
    pub(super) requests: mpsc::SyncSender<Read>,
    pub(super) slot: Option<Arc<QuerySlot>>,
    pub(super) peers: Option<Arc<[Vec<u8>]>>,
    pub(super) uca_admission: Option<Arc<NetworkUcaAdmission>>,
    pub(super) uca_writer: Option<super::uca_write::Ingress>,
}

impl Ingress {
    /// Use the resident node's finalized-state owner without expanding the
    /// externally accessible original-chain query profile.
    pub(super) async fn locator_authority_read(&self, query: wire::Query) -> Result<Answer> {
        let mut backoff = Duration::from_millis(15);
        loop {
            let (answer, waiting) = oneshot::channel();
            let response = match self.requests.try_send(Read {
                request: Request {
                    session: [0; 32],
                    sequence: 0,
                    query: query.clone(),
                },
                answer,
                peer_id: None,
                locator_authority: true,
            }) {
                Ok(()) => waiting.await?,
                Err(mpsc::TrySendError::Full(_)) => Answer::Error(wire::QueryError::Busy),
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    anyhow::bail!("node state owner stopped")
                }
            };
            if !matches!(
                response,
                Answer::Error(wire::QueryError::Busy)
                    | Answer::UcaOrigin(wire::UcaOriginStateV1::Pending)
                    | Answer::UcaIdentity(wire::IdentityStateV1::Pending)
                    | Answer::UcaApplicationGrant(wire::ApplicationGrantStateV1::Pending)
            ) {
                return Ok(response);
            }
            // The already bounded discovery session cancels this read on timeout.
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_millis(200));
        }
    }
}

/// Each authenticated identity may resume its read stream even when its
/// previous QUIC path has not closed yet. The owner sets the admission limit.
pub(super) struct QuerySlot {
    occupants: Mutex<BTreeMap<Vec<u8>, Occupant>>,
    limit: QuerySlotLimit,
}

enum QuerySlotLimit {
    Fixed(usize),
    Adaptive(Arc<novovm_network::service_concurrency::ServiceConcurrencyV1>),
}

struct Occupant {
    generation: Arc<()>,
    _lease: oneshot::Sender<()>,
}

struct Admission<'a> {
    slot: &'a QuerySlot,
    peer: Vec<u8>,
    generation: Arc<()>,
    revoked: oneshot::Receiver<()>,
}

impl Default for QuerySlot {
    fn default() -> Self {
        Self::with_capacity(1)
    }
}

impl QuerySlot {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            occupants: Mutex::new(BTreeMap::new()),
            limit: QuerySlotLimit::Fixed(capacity),
        }
    }

    pub(super) fn with_controller(
        controller: Arc<novovm_network::service_concurrency::ServiceConcurrencyV1>,
    ) -> Self {
        Self {
            occupants: Mutex::new(BTreeMap::new()),
            limit: QuerySlotLimit::Adaptive(controller),
        }
    }

    fn enter(&self, peer: Vec<u8>) -> Result<Admission<'_>> {
        let mut active = self
            .occupants
            .lock()
            .map_err(|_| anyhow::anyhow!("carrier query slot poisoned"))?;
        let capacity = match &self.limit {
            QuerySlotLimit::Fixed(capacity) => *capacity,
            QuerySlotLimit::Adaptive(controller) => controller.snapshot().inbound_connections(),
        };
        ensure!(
            active.len() < capacity || active.contains_key(&peer),
            "carrier query slots at capacity"
        );
        let (lease, revoked) = oneshot::channel();
        let generation = Arc::new(());
        active.insert(
            peer.clone(),
            Occupant {
                generation: generation.clone(),
                _lease: lease,
            },
        );
        Ok(Admission {
            slot: self,
            peer,
            generation,
            revoked,
        })
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.slot.occupants.lock() {
            if active
                .get(&self.peer)
                .is_some_and(|current| Arc::ptr_eq(&current.generation, &self.generation))
            {
                active.remove(&self.peer);
            }
        }
    }
}

#[cfg(test)]
mod admission_tests {
    use super::QuerySlot;
    use tokio::sync::oneshot::error::TryRecvError;

    #[test]
    fn native_query_fallback_preserves_direct_and_private_routes() {
        use std::net::IpAddr;
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let peer = "12.1.1.1:41050".parse().unwrap();
        let lan = ip("192.168.1.9");
        let tunnel = ip("198.18.0.1");
        let sources = [
            (false, ip("10.0.0.1")),
            (true, ip("169.254.1.2")),
            (true, ip("127.0.0.1")),
            (true, ip("fe80::1")),
            (true, ip("2606:4700::1")),
            (true, lan),
            (true, lan),
        ];
        assert_eq!(super::query_sources(peer, tunnel, sources), vec![lan]);
        assert!(super::query_sources(peer, lan, sources).is_empty());
        assert!(super::query_sources("192.168.1.2:1".parse().unwrap(), tunnel, sources).is_empty());
        assert_eq!(
            super::query_sources("[2606:4700::2]:1".parse().unwrap(), ip("fd00::1"), sources),
            vec![ip("2606:4700::1")],
        );
    }

    #[test]
    fn query_admission_reserves_one_identity_by_default() {
        let slots = QuerySlot::default();
        let first = slots.enter(vec![1]).unwrap();
        assert!(slots.enter(vec![2]).is_err());
        drop(first);
        assert!(slots.enter(vec![2]).is_ok());
    }

    #[test]
    fn query_admission_reconnect_retires_only_that_identity() {
        let slots = QuerySlot::with_capacity(2);
        let mut first = slots.enter(vec![1]).unwrap();
        let mut second = slots.enter(vec![2]).unwrap();
        assert!(slots.enter(vec![3]).is_err());

        let replacement = slots.enter(vec![1]).unwrap();
        assert_eq!(first.revoked.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(second.revoked.try_recv(), Err(TryRecvError::Empty));
        drop(first);
        assert!(slots.enter(vec![3]).is_err());

        drop(replacement);
        assert!(slots.enter(vec![3]).is_ok());
        assert_eq!(second.revoked.try_recv(), Err(TryRecvError::Empty));
    }
}

fn policy() -> NativeSendPolicy {
    NativeSendPolicy {
        window: novovm_network::novorudp::NovoRudpWindowConfig::default(),
        pacing: novovm_network::novorudp::NovoRudpPacingProfile::default(),
        ttl: Duration::from_secs(10),
    }
}

pub(super) async fn accept(
    mut stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    pins: (u64, [u8; 32], [u8; 32]),
    ingress: Ingress,
) -> Result<()> {
    let slot = ingress.slot.context("carrier queries disabled")?;
    let peer_policy = ingress.peers.as_deref().map_or(
        ServicePeerPolicyV1::AnyAuthenticated,
        ServicePeerPolicyV1::Pinned,
    );
    let (mut channel, remote) = tokio::time::timeout(Duration::from_secs(8), async {
        authenticate_structured_service_client_observed(
            &mut stream,
            &identity,
            peer_policy,
            &mut HandshakeReplayCacheV1::new(8),
            &mut |_, _| Ok(()),
        )
        .await
    })
    .await??;
    let selector = if ingress.uca_admission.is_some() {
        UCA_PROTECTED_SELECTOR
    } else {
        SELECTOR
    };
    tokio::time::timeout(
        Duration::from_secs(5),
        select_chain_service(&mut stream, &mut channel, selector, pins, false),
    )
    .await??;
    let uca_session = if let Some(policy) = ingress.uca_admission {
        let remote = tokio::time::timeout(
            Duration::from_secs(5),
            query_admission_exchange::receive_identity(&mut stream, &mut channel),
        )
        .await??;
        let policy_for_proof = policy.clone();
        let (authorized, evidence) = tokio::task::spawn_blocking(move || {
            let evidence = policy_for_proof.prove_devices(&channel, pins, remote);
            (channel, evidence)
        })
        .await?;
        channel = authorized;
        let (remote, local) = match evidence {
            Ok(evidence) => evidence,
            Err(error) => {
                let _ = query_admission_exchange::send_denied(&mut stream, &mut channel).await;
                let _ = stream.finish().await;
                return Err(error);
            }
        };
        let height = local.height.get();
        tokio::time::timeout(
            IDLE,
            query_admission_exchange::send_evidence(&mut stream, &mut channel, remote, local),
        )
        .await??;
        Some((policy, height))
    } else {
        None
    };
    let (endpoint, mut pump) =
        NativeCarrierPump::attach_continuous_v7(&mut stream, channel, vec![wire::STREAM])?;
    let domain = fragment_domain(pins.0, pins.1, pins.2);
    let mut link = NativeObjectLink::new(endpoint, vec![query_lane(domain)], policy())?;
    let peer_id = novovm_network::product_overlay::peer_id_from_mldsa65_public_key_v1(&remote);
    let mut admission = slot.enter(remote)?;
    // Observe revocation even during an outstanding read and release the old
    // receiver before serving more of that stream. The RPC queue stays bounded.
    tokio::select! {
        biased;
        _ = &mut admission.revoked => Ok(()),
        _ = async {
            if let Some((policy, height)) = uca_session {
                policy.wait_for_successor(height).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => Ok(()),
        result = serve(&mut link, &mut pump, domain, &peer_id, &ingress.requests) => result,
    }
}

async fn serve(
    link: &mut NativeObjectLink,
    pump: &mut NativeCarrierPump<'_>,
    domain: [u8; 32],
    peer_id: &str,
    requests: &mpsc::SyncSender<Read>,
) -> Result<()> {
    let mut expires = Instant::now() + IDLE;
    let mut reply = None;
    loop {
        let now = Instant::now();
        if now >= expires {
            return Ok(());
        }
        let _ = link.poll(wall_ms()?, now, 32)?;
        if let Some(object) = &reply {
            if link.try_send(0, wire::STREAM, object, now)? {
                reply = None;
            }
        } else if let Some(complete) = link.poll_complete(wire::STREAM, now, 8)? {
            let mut bytes = Vec::new();
            for chunk in complete.chunks {
                ensure!(
                    chunk.len() <= wire::MAX_BYTES.saturating_sub(bytes.len()),
                    "carrier query size"
                );
                bytes.extend_from_slice(&chunk);
            }
            let QueryFrame::Request(request) = wire::decode(&bytes).map_err(anyhow::Error::msg)?
            else {
                anyhow::bail!("carrier accepts only native query requests");
            };
            expires = now + IDLE;
            let (answer, waiting) = oneshot::channel();
            let answer = match requests.try_send(Read {
                peer_id: matches!(
                    &request.query,
                    wire::Query::FinalizedBody(_) | wire::Query::FinalizedApplicationReference(_)
                )
                .then(|| peer_id.to_owned()),
                request: request.clone(),
                answer,
                locator_authority: false,
            }) {
                Ok(()) => tokio::time::timeout(Duration::from_secs(2), waiting).await??,
                Err(mpsc::TrySendError::Full(_)) => Answer::Error(wire::QueryError::Busy),
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    anyhow::bail!("carrier query owner stopped")
                }
            };
            reply = Some(Arc::new(OutgoingMessage::with_profile(
                domain,
                wire::encode(QueryFrame::Response(Response { request, answer }))
                    .map_err(anyhow::Error::msg)?,
                wire::MAX_BYTES,
                FragmentProfile::NativeUdpV2,
            )?));
        }
        if let Err(error) = tick(pump).await {
            if iroh_stream_failure_kind_v1(&error)
                == Some(IrohStreamFailureKindV1::Connection(
                    IrohConnectionFailureKindV1::RemoteGracefulClose,
                ))
            {
                return Ok(());
            }
            return Err(error);
        }
    }
}

#[cfg(test)]
pub(super) async fn connect<'a>(
    scope: &'a IrohScopeV1,
    locator: &PeerSignedRelayRecordV1,
    identity: TransportIdentity,
    domain: &MessageDomain,
) -> Result<(
    CarrierStreamV1<'a>,
    novovm_network::transport_binding::BoundSecureChannelV1,
)> {
    let route = IrohServiceEndpointV1::from_record(locator)?.address;
    connect_route(scope, &route, &locator.relay_public_key, identity, domain).await
}

pub(crate) async fn connect_route<'a>(
    scope: &'a IrohScopeV1,
    route: &IrohAddressV1,
    peer: &[u8],
    identity: TransportIdentity,
    domain: &MessageDomain,
) -> Result<(CarrierStreamV1<'a>, BoundSecureChannelV1)> {
    connect_route_observed(scope, route, peer, identity, domain, |_| {}).await
}

pub(crate) async fn connect_route_observed<'a>(
    scope: &'a IrohScopeV1,
    route: &IrohAddressV1,
    peer: &[u8],
    identity: TransportIdentity,
    domain: &MessageDomain,
    observe: impl Fn(&'static str) + Send + Sync,
) -> Result<(CarrierStreamV1<'a>, BoundSecureChannelV1)> {
    connect_selected_route(scope, route, peer, identity, domain, SELECTOR, observe).await
}

pub(super) async fn connect_selected_route<'a>(
    scope: &'a IrohScopeV1,
    route: &IrohAddressV1,
    peer: &[u8],
    identity: TransportIdentity,
    domain: &MessageDomain,
    selector: &[u8; 8],
    observe: impl Fn(&'static str) + Send + Sync,
) -> Result<(CarrierStreamV1<'a>, BoundSecureChannelV1)> {
    use novovm_network::iroh_transport::IrohConnectProgressV1;
    let pins = (domain.chain_id, domain.genesis, domain.protocol);
    let mut stream: CarrierStreamV1<'_> = scope
        .connect_observed(route, |progress| {
            observe(match progress {
                IrohConnectProgressV1::Started => "carrier_started",
                IrohConnectProgressV1::DialStarted => "quic_dial_started",
                IrohConnectProgressV1::AddressReady => "quic_candidate_resolved",
                IrohConnectProgressV1::QuicReady => "quic_ready",
                IrohConnectProgressV1::StreamReady => "carrier_stream_ready",
                IrohConnectProgressV1::Retained => "carrier_stream_retained",
                IrohConnectProgressV1::RelayConnected => "local_relay_connected",
                IrohConnectProgressV1::RelayBackoff => "local_relay_backoff",
                IrohConnectProgressV1::RelayUnavailable => "local_relay_unavailable",
            });
        })
        .await
        .context("connecting native query carrier")?
        .into();
    stream
        .write_frame(ENTRY)
        .await
        .context("writing native query entry")?;
    observe("query_entry_written");
    let mut channel = authenticate_structured_bound_session_observed(
        &mut stream,
        &identity,
        peer.to_vec(),
        true,
        &mut HandshakeReplayCacheV1::new(8),
        &mut |_, _| Ok(()),
    )
    .await
    .context("authenticating native query peer")?;
    observe("peer_authenticated");
    select_chain_service(&mut stream, &mut channel, selector, pins, true)
        .await
        .context("selecting native query chain domain")?;
    observe("chain_selected");
    Ok((stream, channel))
}

pub(super) async fn prove_novonet_device_pair(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    identity: &wire::UcaIdentityIdV1,
) -> Result<(AdmissionEvidence, AdmissionEvidence)> {
    query_admission_exchange::exchange(stream, channel, identity).await
}

pub(crate) struct QuerySession<'a> {
    client: NativeApplicationClient,
    pump: Option<NativeCarrierPump<'a>>,
    initial_route: Option<Box<NativeQueryRoute>>,
}

struct NativeQueryRoute {
    identity: TransportIdentity,
    node: novovm_network::novorudp::endpoint::NativePeer,
    domain: MessageDomain,
}

fn query_sources(
    target: std::net::SocketAddr,
    default: std::net::IpAddr,
    interfaces: impl IntoIterator<Item = (bool, std::net::IpAddr)>,
) -> Vec<std::net::IpAddr> {
    use novovm_network::endpoint_observation::is_public_observed_endpoint_v2 as public;
    use std::net::{IpAddr, SocketAddr};
    if !public(target) {
        return Vec::new();
    }
    let mut sources = Vec::new();
    for (running, ip) in interfaces {
        if ip == default {
            return Vec::new();
        }
        if !running
            || ip.is_ipv4() != target.is_ipv4()
            || ip == target.ip()
            || sources.contains(&ip)
        {
            continue;
        }
        if public(SocketAddr::new(ip, 1)) || matches!(ip, IpAddr::V4(v4) if v4.is_private()) {
            sources.push(ip);
        }
    }
    sources
}

impl QuerySession<'static> {
    /// Hand the selected native socket to the synchronous operator. Its normal
    /// query validation and request deadline still apply after route selection.
    pub(crate) async fn into_native_reader(
        mut self,
        deadline: Instant,
    ) -> Result<NativeApplicationClient> {
        ensure!(self.pump.is_none(), "cannot detach a bound carrier");
        if let Some(route) = self.initial_route.take() {
            self.begin_native_query(*route, deadline).await?;
        }
        Ok(self.client)
    }

    pub(crate) fn connect_native(
        identity: TransportIdentity,
        node: novovm_network::novorudp::endpoint::NativePeer,
        domain: MessageDomain,
    ) -> Result<Self> {
        let bind = if node.address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        // Only for the already selected direct native read path. Never alter
        // explicit operator binds, LAN routes or attached privacy carriers.
        let initial_route = (cfg!(any(windows, target_os = "linux"))
            && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(node.address))
        .then(|| {
            Box::new(NativeQueryRoute {
                identity: identity.clone(),
                node: node.clone(),
                domain: domain.clone(),
            })
        });
        let client = NativeApplicationClient::connect_udp_query(
            std::net::UdpSocket::bind(bind)?,
            identity,
            node,
            domain,
            policy(),
            wall_ms()?,
        )?;
        Ok(Self {
            client,
            pump: None,
            initial_route,
        })
    }
}

impl<'a> QuerySession<'a> {
    pub(crate) fn attach(
        stream: &'a mut CarrierStreamV1<'_>,
        channel: novovm_network::transport_binding::BoundSecureChannelV1,
        domain: MessageDomain,
    ) -> Result<Self> {
        let (endpoint, pump) =
            NativeCarrierPump::attach_continuous_v7(stream, channel, vec![wire::STREAM])?;
        let client = NativeApplicationClient::from_query_endpoint(endpoint, domain, policy())?;
        Ok(Self {
            client,
            pump: Some(pump),
            initial_route: None,
        })
    }

    async fn begin_native_query(
        &mut self,
        route: NativeQueryRoute,
        deadline: Instant,
    ) -> Result<()> {
        use std::net::{SocketAddr, UdpSocket};
        let target = route.node.address;
        // Give the default route several ordinary handshake retries. Only one
        // endpoint is polled at a time; no read frame exists until selection ends.
        let mut alternatives = None;
        let mut next = Instant::now() + Duration::from_millis(250);
        loop {
            let now = Instant::now();
            ensure!(now < deadline, "native query handshake deadline elapsed");
            let progress = self.client.poll(wall_ms()?, now, 32)?;
            // A matching continuation means the datagram path works. Let the
            // existing client finish authentication on this socket. A challenge
            // alone never authorizes a request or establishes a session.
            if self.client.query_peer_authenticated() || progress.handshake_challenge_received {
                return Ok(());
            }
            if now >= next {
                if alternatives.is_none() {
                    let scan = tokio::task::spawn_blocking(move || {
                        // UDP connect resolves the kernel's selected source without
                        // sending a packet. Never change system routes or adapters.
                        let bind = if target.is_ipv4() {
                            "0.0.0.0:0"
                        } else {
                            "[::]:0"
                        };
                        let probe = UdpSocket::bind(bind).ok()?;
                        probe.connect(target).ok()?;
                        let source = probe.local_addr().ok()?.ip();
                        Some(query_sources(
                            target,
                            source,
                            super::scan_native_publication_addresses(),
                        ))
                    });
                    let Ok(Ok(Some(sources))) =
                        tokio::time::timeout_at(deadline.into(), scan).await
                    else {
                        return Ok(());
                    };
                    alternatives = Some(sources.into_iter());
                    // A reply can arrive while the interface snapshot is collected.
                    continue;
                }
                let Some(source) = alternatives.as_mut().and_then(Iterator::next) else {
                    return Ok(());
                };
                let Ok(socket) = UdpSocket::bind(SocketAddr::new(source, 0)) else {
                    continue;
                };
                self.client = NativeApplicationClient::connect_udp_query(
                    socket,
                    route.identity.clone(),
                    route.node.clone(),
                    route.domain.clone(),
                    policy(),
                    wall_ms()?,
                )?;
                next = Instant::now() + Duration::from_millis(250);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    pub(crate) async fn query(&mut self, selector: wire::Query) -> Result<Answer> {
        self.query_until(selector, query_deadline()).await
    }

    pub(super) async fn query_until(
        &mut self,
        selector: wire::Query,
        deadline: Instant,
    ) -> Result<Answer> {
        if let Some(route) = self.initial_route.take() {
            self.begin_native_query(*route, deadline).await?;
        }
        let request = self.client.prepare_query(selector)?;
        let mut sent = false;
        loop {
            let now = Instant::now();
            ensure!(
                now < deadline,
                "authenticated read made no progress before its deadline"
            );
            let _ = self.client.poll(wall_ms()?, now, 32)?;
            if !sent {
                sent = self.client.try_send_query(&request, now)?;
            }
            if let Some(response) = self.client.poll_query_response(&request, now)? {
                return Ok(response.answer);
            }
            if let Some(pump) = &mut self.pump {
                tick(pump).await?;
            } else {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    }

    pub(super) async fn fetch(&mut self, mut download: Download) -> Result<Vec<u8>> {
        let mut deadline = query_deadline();
        loop {
            let answer = self.query_until(download.selector()?, deadline).await?;
            let busy = matches!(answer, Answer::Error(wire::QueryError::Busy));
            if let Some(bytes) = download.accept(answer)? {
                return Ok(bytes);
            }
            if busy {
                tokio::time::sleep(Duration::from_millis(25)).await;
            } else {
                deadline = query_deadline();
            }
        }
    }
}

async fn tick(pump: &mut NativeCarrierPump<'_>) -> Result<()> {
    tokio::select! {
        result = pump.progress() => result,
        _ = tokio::time::sleep(Duration::from_millis(1)) => Ok(()),
    }
}

#[cfg(test)]
pub(in crate::native_pipeline::service) fn test_same_identity_reconnect(
    locator: PeerSignedRelayRecordV1,
    domain: MessageDomain,
    identity: TransportIdentity,
    another: TransportIdentity,
    target: ProofTarget,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let config = || IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
            .with_bind_address("127.0.0.1:0".parse()?);
        let first = IrohEndpointOwnerV1::bind(config()?, || Ok(())).await?;
        let second = IrohEndpointOwnerV1::bind(config()?, || Ok(())).await?;
        let (ready, ready_receipt) = oneshot::channel();
        let (request_old, mut requests) = tokio::sync::mpsc::channel::<oneshot::Sender<Result<serde_json::Value>>>(1);
        let old_locator = locator.clone();
        let old_identity = identity.clone();
        let old_domain = domain.clone();
        let target = Arc::new(target);
        let old_target = target.clone();

        let old_session = first.with_continuous_service_v4(|| Ok(()), |scope| Box::pin(async move {
            let (mut stream, channel) = connect(scope, &old_locator, old_identity, &old_domain).await?;
            let mut client = QuerySession::attach(&mut stream, channel, old_domain)?;
            let original = test_receipt(&mut client, &old_target).await?;
            ready.send(original).map_err(|_| anyhow::anyhow!("reconnect fixture stopped"))?;
            while let Some(reply) = requests.recv().await {
                let _ = reply.send(test_receipt(&mut client, &old_target).await);
            }
            Ok(())
        }));
        let replacement = second.with_continuous_service_v4(|| Ok(()), |scope| Box::pin(async move {
            let original = ready_receipt.await?;
            ensure!(original["independently_verified_finality"] == true && original["success"] == true
                && original["height"] == 1 && original["nonce_after"] == 1,
                "old session did not receive the original finalized receipt");

            let foreign = tokio::time::timeout(Duration::from_secs(4), async {
                let (mut stream, channel) = connect(scope, &locator, another, &domain).await?;
                let mut client = QuerySession::attach(&mut stream, channel, domain.clone())?;
                client.query(wire::Query::Status).await
            }).await;
            ensure!(!matches!(foreign, Ok(Ok(Answer::Status(_)))), "another identity acquired the live slot");

            let mut wrong_domain = domain.clone();
            wrong_domain.genesis[0] ^= 1;
            let wrong = tokio::time::timeout(Duration::from_secs(4), connect(scope, &locator, identity.clone(), &wrong_domain)).await;
            ensure!(!matches!(wrong, Ok(Ok(_))), "wrong-chain connection was admitted");
            ensure!(test_previous_receipt(&request_old).await? == original,
                "another identity or chain displaced the original session");

            let started = Instant::now();
            let (mut stream, channel) = tokio::time::timeout(
                Duration::from_secs(4), connect(scope, &locator, identity, &domain),
            ).await??;
            let mut client = QuerySession::attach(&mut stream, channel, domain)?;
            ensure!(test_receipt(&mut client, &target).await? == original,
                "same-identity reconnect did not return the original finalized receipt");
            let elapsed = started.elapsed();
            ensure!(test_previous_receipt(&request_old).await.is_err(),
                "retired stream served another receipt");
            drop(request_old);
            ensure!(test_receipt(&mut client, &target).await? == original,
                "retiring the old stream released the new slot");
            println!("same authenticated identity recovered the original receipt on another Iroh socket in {} ms, retired stream and foreign identity refused",
                elapsed.as_millis());
            Ok(())
        }));
        let test = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::try_join!(old_session, replacement).map(|_| ())
        }).await;
        let closed_first = first.close().await;
        let closed_second = second.close().await;
        test?.and(closed_first).and(closed_second)
    })
}

#[cfg(test)]
async fn test_receipt(
    client: &mut QuerySession<'_>,
    target: &ProofTarget,
) -> Result<serde_json::Value> {
    let bytes = tokio::time::timeout(
        Duration::from_secs(5),
        client.fetch(Download::new(target.height())),
    )
    .await??;
    target.verify(&bytes)
}

#[cfg(test)]
async fn test_previous_receipt(
    requests: &tokio::sync::mpsc::Sender<oneshot::Sender<Result<serde_json::Value>>>,
) -> Result<serde_json::Value> {
    let (reply, response) = oneshot::channel();
    requests.send(reply).await?;
    response.await?
}
