//! Native mailbox transport borrowed by the existing node owner. No task spawn,
//! runtime, new store or parallel service protocol. Watch work is polled beside
//! packet progress, so it cannot hold the transport receive loop hostage.
use crate::endpoint_observation::ObservationSourcesV2;
use crate::native_application::{
    timing::HandshakeIo, NativeApplicationDispatcherV1, NativeApplicationRouteV1,
};
use crate::product_overlay::TransportIdentity;
use crate::service_concurrency::{
    AdaptiveAdmissionV1, ServiceConcurrencyV1, ServiceRequestBodyPermitV1,
    ServiceTransportPermitV1, ServiceWorkPermitV1,
};
use crate::{
    bound_session::{authenticate_structured_service_client_observed, ServicePeerPolicyV1},
    bound_session::{
        peer_time::send_peer_time_v8,
        session_clock::{authenticate_scoped_client_v2, mailbox_permitted},
    },
    carrier_stream::CarrierStreamV1,
    duplex::HandshakeReplayCacheV1,
    mailbox_rpc::MailboxServiceV1,
    mailbox_structured::{
        native_session::{
            domain, MailboxResponse, MailboxWork, NativeMailboxServer, REQUEST_DEADLINE, SLOTS,
        },
        BULK_LIMITS as LIMITS, STREAM,
    },
    network_time::ClockAnchorV1,
    novorudp::{
        carrier::{NativeCarrierIoFailure, NativeDatagramIo},
        carrier_io::NativeCarrierPump,
        endpoint::{observer_refresh::Observation, NativeEndpoint, NativeHandshakeBudget},
        fragments::ReassemblyLimits,
        object_link::{NativeLaneConfig, NativeObjectLink, NativeSendLimits, NativeSendPolicy},
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
    product_rendezvous_daemon::now_ms,
    product_service_lease::{NativeMailboxEndpointV7, ServiceLeaseHostV1},
};
use anyhow::{ensure, Context, Result};
use futures_util::{
    future::{AbortHandle, Abortable, Aborted, LocalBoxFuture},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::OwnedSemaphorePermit;

const WORK_LIMIT: usize = 8;
const WAITING_WATCH_LIMIT: usize = 2;
const QUANTUM: usize = 32;
type WorkResult = (u64, std::result::Result<Result<MailboxResponse>, Aborted>);
struct Job {
    peer: usize,
    waiting_watch: bool,
    abort: AbortHandle,
    permit: Arc<OwnedSemaphorePermit>,
    work_permit: Option<ServiceWorkPermitV1>,
}
struct HeldWork {
    peer: usize,
    work: MailboxWork,
    permit: Arc<OwnedSemaphorePermit>,
    body: ServiceRequestBodyPermitV1,
}

struct Pending {
    peer: usize,
    response: MailboxResponse,
    permit: Option<Arc<OwnedSemaphorePermit>>,
    work_permit: Option<ServiceWorkPermitV1>,
}

enum Readiness<'a> {
    Udp(tokio::net::UdpSocket, Option<tokio::net::UdpSocket>),
    Carrier(NativeCarrierPump<'a>),
}

/// Local memory observation only. It carries no peer text and cannot relax
/// identity, permissions, protocol validity or storage guarantees.
#[derive(Debug, thiserror::Error)]
#[error("native mailbox resources temporarily unavailable")]
pub struct NativeMailboxResourcesUnavailableV1;

fn require_mailbox_frame_budget(bytes: usize) -> Result<()> {
    if bytes < LIMITS.wire_bytes {
        return Err(NativeMailboxResourcesUnavailableV1.into());
    }
    Ok(())
}

/// Applied only at the UDP IO boundary, never to authority or storage errors.
#[derive(Debug, thiserror::Error)]
#[error("native UDP listener unavailable: {0:?}")]
struct ListenerIoUnavailable(std::io::ErrorKind);

fn mark_udp_io_failure(error: anyhow::Error) -> anyhow::Error {
    let kind = error
        .downcast_ref::<std::io::Error>()
        .map(std::io::Error::kind)
        .or_else(|| {
            error
                .downcast_ref::<NativeCarrierIoFailure>()
                .map(|e| e.0.kind())
        });
    match kind {
        Some(
            kind @ (std::io::ErrorKind::NetworkUnreachable
            | std::io::ErrorKind::HostUnreachable
            | std::io::ErrorKind::NetworkDown
            | std::io::ErrorKind::AddrNotAvailable
            | std::io::ErrorKind::NotConnected
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::TimedOut),
        ) => error.context(ListenerIoUnavailable(kind)),
        _ => error,
    }
}

pub(super) fn listener_io_unavailable(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ListenerIoUnavailable>().is_some()
}

impl Readiness<'_> {
    fn link_error(&self, error: anyhow::Error) -> anyhow::Error {
        match self {
            Self::Udp(..) => mark_udp_io_failure(error),
            Self::Carrier(_) => error,
        }
    }

    fn poll_carrier(&mut self) -> Result<()> {
        if let Self::Carrier(pump) = self {
            // Also poll during the bounded fast path: queued replies and busy
            // Watch work must not defer carrier IO until the next idle wait.
            if let Some(result) = pump.progress().now_or_never() {
                result?;
            }
        }
        Ok(())
    }

    async fn ready(&mut self, peek: &mut [u8]) -> Result<()> {
        match self {
            Self::Udp(readiness, paired) => {
                // Windows may surface stale UDP ICMP errors on this clone;
                // NativeEndpoint classifies/consumes the transport condition.
                // Share the full-size peek buffer. A short buffer can cause
                // WSAEMSGSIZE on a perfectly valid handshake fragment.
                let ready = std::future::poll_fn(|cx| {
                    let mut buf = tokio::io::ReadBuf::new(peek);
                    let first = readiness.poll_peek_from(cx, &mut buf);
                    if first.is_pending() {
                        if let Some(ipv4) = paired.as_ref() {
                            return ipv4.poll_peek_from(cx, &mut buf);
                        }
                    }
                    first
                })
                .await;
                if let Err(error) = ready {
                    match error.kind() {
                        std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::Interrupted => {}
                        _ => return Err(mark_udp_io_failure(error.into())),
                    }
                }
                Ok(())
            }
            Self::Carrier(pump) => pump.progress().await,
        }
    }
}

enum Admission {
    Udp {
        slots: Arc<AdaptiveAdmissionV1>,
        wire_ceiling: Option<u64>,
    },
    Carrier(Arc<OwnedSemaphorePermit>),
}
impl Admission {
    fn acquire(&self) -> Option<Arc<OwnedSemaphorePermit>> {
        match self {
            Self::Udp { slots, .. } => slots.clone().try_acquire_owned().ok().map(Arc::new),
            // The existing node selector already reserved this connection.
            Self::Carrier(permit) => Some(permit.clone()),
        }
    }
}

#[cfg(test)]
fn mailbox_link(endpoint: NativeEndpoint, reliable_carrier: bool) -> Result<NativeObjectLink> {
    mailbox_link_with_resources(endpoint, reliable_carrier, None, None)
}
#[cfg(test)]
pub(crate) fn mailbox_link_with_resources(
    endpoint: NativeEndpoint,
    reliable_carrier: bool,
    concurrency: Option<&Arc<ServiceConcurrencyV1>>,
    transport: Option<&ServiceTransportPermitV1>,
) -> Result<NativeObjectLink> {
    mailbox_link_with_application(endpoint, reliable_carrier, concurrency, transport, None)
}
fn reserve_link_transport(
    owner: &Arc<ServiceConcurrencyV1>,
    application: Option<&NativeApplicationRouteV1>,
) -> Result<ServiceTransportPermitV1> {
    let minimum = if application.is_some() {
        let bytes = crate::native_application::MAX_WIRE_BYTES;
        #[cfg(all(feature="virtual-nic",windows,target_arch="x86_64"))]
        let bytes = if application.is_some_and(|a| a.stream == u64::from_be_bytes(*b"NVASAS01")) {
            bytes + crate::virtual_nic::LIMIT
        } else { bytes };
        LIMITS.wire_bytes + bytes
    } else {
        0
    };
    owner
        .try_reserve_transport_frames(minimum)
        .context(NativeMailboxResourcesUnavailableV1)
}

pub(crate) fn mailbox_link_with_application(
    endpoint: NativeEndpoint,
    reliable_carrier: bool,
    concurrency: Option<&Arc<ServiceConcurrencyV1>>,
    transport: Option<&ServiceTransportPermitV1>,
    application: Option<&NativeApplicationRouteV1>,
) -> Result<NativeObjectLink> {
    let work_limit = concurrency
        .map_or(WORK_LIMIT, |c| {
            crate::mailbox_structured::native_session::adaptive_request_slot_ceiling_v1(c)
        })
        .min(4096);
    let peer_limit = if concurrency.is_some() {
        work_limit
    } else {
        SLOTS
    };
    let retained_bytes = concurrency.map_or(work_limit.saturating_mul(LIMITS.wire_bytes), |c| {
        c.snapshot()
            .retained_bytes
            .max(LIMITS.wire_bytes)
            .min(work_limit.saturating_mul(LIMITS.wire_bytes))
    });
    let mut retained_bytes = transport.map_or(retained_bytes, |p| {
        retained_bytes.min(p.bytes_per_direction())
    });
    let mut lanes = Vec::new();
    if let Some(application) = application {
        let bytes = retained_bytes
            .saturating_sub(LIMITS.wire_bytes)
            .min(crate::native_application::MAX_WIRE_BYTES * crate::native_application::MAX_JOBS);
        if reliable_carrier {
            lanes.extend(crate::native_application::dedicated_lanes(
                application.stream, application.domain, bytes,
            )?);
        } else {
            lanes.push(crate::native_application::lane(
                application.stream, application.domain, bytes,
            )?);
        }
        retained_bytes -= bytes;
    }
    if concurrency.is_some() {
        require_mailbox_frame_budget(retained_bytes)?;
    }
    let peer_bytes = retained_bytes.min(peer_limit.saturating_mul(LIMITS.wire_bytes));
    lanes.push(NativeLaneConfig {
        stream: STREAM,
        domain: domain(),
        receive: ReassemblyLimits {
            max_message_bytes: LIMITS.wire_bytes,
            messages: work_limit,
            bytes: retained_bytes,
            peer_messages: peer_limit,
            peer_bytes,
            ttl: REQUEST_DEADLINE,
        },
        send: NativeSendLimits {
            messages: work_limit,
            bytes: retained_bytes,
            peer_messages: peer_limit,
            peer_bytes,
        },
    });
    NativeObjectLink::new(
        endpoint,
        lanes,
        if reliable_carrier {
            NativeSendPolicy::reliable_carrier_v1(REQUEST_DEADLINE)
        } else {
            NativeSendPolicy {
                window: NovoRudpWindowConfig::default(),
                pacing: NovoRudpPacingProfile::default(),
                ttl: REQUEST_DEADLINE,
            }
        },
    )
}

#[derive(Clone, Copy)]
pub(super) enum NativeCarrierHandshake {
    UtcV7,
    SessionClockV8 {
        received: Option<ClockAnchorV1>,
        deadline: Instant,
    },
}

/// The owner has explicitly selected NVMBOX07/08 and reserved its existing slot.
/// Reuse the carrier scope's resource bounds and the mailbox/lane quotas; the
/// UDP listener's signed wire budget is not a global cross-carrier rate limit.
// One common owner/pump for both explicit handshake versions.
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "tls-transport")]
pub(super) async fn serve_carrier(
    stream: &mut CarrierStreamV1<'_>,
    key: &TransportIdentity,
    policy: ServicePeerPolicyV1<'_>,
    service: &MailboxServiceV1,
    stop: Arc<AtomicBool>,
    permit: Arc<OwnedSemaphorePermit>,
    concurrency: Option<Arc<ServiceConcurrencyV1>>,
    authority: impl Fn() -> Result<()> + Copy + Sync,
    handshake: NativeCarrierHandshake,
    admission: Option<&super::admission::PrivateMailboxAdmission>,
) -> Result<()> {
    serve_carrier_with_application(
        stream,
        key,
        policy,
        service,
        stop,
        permit,
        concurrency,
        authority,
        handshake,
        admission,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_carrier_with_application(
    stream: &mut CarrierStreamV1<'_>,
    key: &TransportIdentity,
    policy: ServicePeerPolicyV1<'_>,
    service: &MailboxServiceV1,
    stop: Arc<AtomicBool>,
    permit: Arc<OwnedSemaphorePermit>,
    concurrency: Option<Arc<ServiceConcurrencyV1>>,
    authority: impl Fn() -> Result<()> + Copy + Sync,
    handshake: NativeCarrierHandshake,
    admission: Option<&super::admission::PrivateMailboxAdmission>,
    application: Option<NativeApplicationRouteV1>,
) -> Result<()> {
    ensure!(
        key.public_key().to_vec() == service.identity_public_key(),
        "native carrier and mailbox signer differ"
    );
    let check = || {
        ensure!(!stop.load(Ordering::Acquire), "service stopped by owner");
        authority()
    };
    check()?;
    if let Some(owner) = admission {
        owner.authenticate_at(Instant::now())?;
    }
    let (mut channel, peer) = match handshake {
        NativeCarrierHandshake::UtcV7 => {
            authenticate_structured_service_client_observed(
                stream,
                key,
                policy,
                &mut HandshakeReplayCacheV1::new(8),
                &mut |_, _| check(),
            )
            .await?
        }
        NativeCarrierHandshake::SessionClockV8 { deadline, .. } => {
            authenticate_scoped_client_v2(
                stream,
                key,
                policy,
                deadline,
                &mut HandshakeReplayCacheV1::new(8),
                &mut |_, _| check(),
                |pin| {
                    admission.is_none()
                        && application.as_ref().is_some_and(|route| {
                            route.stream != STREAM
                                && route.handler.permits_application_carrier(
                                    &crate::product_overlay::peer_id_from_mldsa65_public_key_v1(
                                        pin,
                                    ),
                                )
                        })
                },
            )
            .await?
        }
    };
    let grant = admission
        .map(|owner| owner.grant_at(&peer, Instant::now()))
        .transpose()?;
    let check = || {
        check()?;
        if let Some(grant) = &grant {
            grant.check_at(Instant::now())?;
        }
        Ok(())
    };
    if let NativeCarrierHandshake::SessionClockV8 { received, deadline } = handshake {
        send_peer_time_v8(stream, &mut channel, received, deadline, check).await?;
    }
    check()?;
    // The Finished channel is bound to this exact carrier; do not establish a
    // second UDP handshake or substitute another peer's authentication result.
    // Only the verified key decides which authenticated streams the endpoint accepts.
    let streams = carrier_streams(
        policy,
        &peer,
        application.as_ref().map(|route| route.stream),
    )?;
    let dispatcher = application.as_ref().map(|route| {
        NativeApplicationDispatcherV1::borrowed(route.clone())
            .with_path_observer(stream.iroh_path_observer())
    });
    let (endpoint, pump) = NativeCarrierPump::attach_continuous_v7(stream, channel, streams)?;
    let transport = concurrency
        .as_ref()
        .map(|c| reserve_link_transport(c, application.as_ref()))
        .transpose()?;
    serve_link_with_application(
        mailbox_link_with_application(
            endpoint,
            true,
            concurrency.as_ref(),
            transport.as_ref(),
            application.as_ref(),
        )?,
        Readiness::Carrier(pump),
        service,
        &stop,
        Admission::Carrier(permit),
        concurrency,
        check,
        dispatcher,
        grant.as_ref(),
    )
    .await
}

pub struct NativeMailboxListenerV7 {
    link: NativeObjectLink,
    readiness: tokio::net::UdpSocket,
    paired_readiness: Option<tokio::net::UdpSocket>,
    route: NativeMailboxEndpointV7,
    bound_address: SocketAddr,
    observation: Option<Observation>,
    pub(super) observers: Option<crate::discovery_control::ListenerObservers>,
    stop: Arc<AtomicBool>,
    concurrency: Option<Arc<ServiceConcurrencyV1>>,
    connection_ceiling: u16,
    wire_ceiling: Option<u64>,
    transport: Option<ServiceTransportPermitV1>,
    application: Option<NativeApplicationDispatcherV1>,
    discovery: Option<(
        crate::discovery_control::NativeLocatorDiscoveryV1,
        Option<novovm_protocol::uca_number::ProofPositionV2>,
    )>,
}
impl NativeMailboxListenerV7 {
    /// Bind the owner's selected IPv4 interface for paired traversal. Only the
    /// primary endpoint is advertised by default. A paired address requires
    /// two authorized observations, never a local bind or a STUN hint.
    pub fn enable_paired_ipv4(
        &mut self,
        ip: std::net::Ipv4Addr,
        previous_port: Option<u16>,
        handle: crate::novorudp::stun::Mapping,
    ) -> Result<SocketAddr> {
        ensure!(
            self.application.is_some()
                && self.paired_readiness.is_none()
                && self.bound_address.is_ipv6()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && !ip.is_multicast()
                && !ip.is_link_local()
                && ip.is_loopback() == self.bound_address.ip().is_loopback(),
            "invalid paired IPv4 listener"
        );
        let socket = crate::novorudp::stun::bind_after_restart(
            SocketAddr::new(ip.into(), 0),
            previous_port,
            |addr| Ok(UdpSocket::bind(addr)?),
        )?;
        let bound = socket.local_addr()?;
        socket.set_nonblocking(true)?;
        let readiness = tokio::net::UdpSocket::from_std(socket.try_clone()?)?;
        self.link.attach_paired_ipv4(socket, handle)?;
        self.paired_readiness = Some(readiness);
        Ok(bound)
    }

    /// One local owner may replace only the paired IPv4 interface. This
    /// does not change the primary locator, grant, carrier, or session.
    pub fn paired_address_updates(
        &mut self,
    ) -> Result<tokio::sync::mpsc::Sender<crate::novorudp::object_link::PairedUpdate>> {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        self.link.watch_paired(rx)?;
        Ok(tx)
    }

    pub fn enable_binding_hints(&mut self, handle: crate::novorudp::stun::Mapping) -> Result<()> {
        ensure!(
            self.paired_readiness.is_none(),
            "paired binding already active"
        );
        self.link.enable_binding_hints(handle)
    }
    /// Optional locally provisioned public destinations for stateful IPv6 edges.
    /// Not a peer allowlist. The original handshake and grants remain mandatory.
    pub fn set_return_paths(&mut self, paths: Vec<SocketAddr>) -> Result<()> {
        ensure!(
            paths.iter().all(|addr| self.bound_address.is_ipv6()
                && addr.is_ipv6()
                && addr.port() >= 1024
                && crate::endpoint_observation::is_public_observed_endpoint_v2(*addr)),
            "invalid native return path"
        );
        self.link.set_return_paths(paths, None);
        Ok(())
    }

    /// Authenticated owner updates only supply expiring public UDP hints.
    /// They never establish a session or change admission policy.
    pub fn follow_return_paths(
        &mut self,
        updates: tokio::sync::watch::Receiver<Vec<(SocketAddr, u64)>>,
    ) -> Result<()> {
        // The link checks the running socket family and public address at use.
        // IPv4 NAT hints are short-lived and never service advertisements.
        self.link.return_updates = Some((updates, 0));
        Ok(())
    }

    /// Previously authenticated routes are only hints during startup. Normal
    /// session traffic keeps an established path open thereafter.
    pub fn resume_return_paths(&mut self, paths: Vec<SocketAddr>) -> Result<()> {
        self.set_return_paths(paths.clone())?;
        self.link
            .set_return_paths(paths, Some(Instant::now() + Duration::from_secs(60)));
        Ok(())
    }

    /// The caller advertises its actually reachable address. Binding does not
    /// establish NAT reachability. The explicit capacity is local owner policy,
    /// independent of the number of clients served over the listener's lifetime.
    pub fn bind(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_connections: u16,
    ) -> Result<Self> {
        Self::bind_with_wire_budget(
            listen,
            advertised,
            key,
            stop,
            max_connections,
            64 * 1024 * 1024,
        )
    }

    /// One explicit node resource budget is both signed and enforced by the
    /// original socket owner. It is not a permission to join the network.
    pub fn bind_with_wire_budget(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_connections: u16,
        max_bytes_per_minute: u64,
    ) -> Result<Self> {
        Self::bind_with_resources(
            listen,
            advertised,
            key,
            stop,
            max_connections,
            max_bytes_per_minute,
            None,
        )
    }
    /// Advertise current capacity. Later observations govern admission and
    /// normal signed-record renewal; this startup value is not a permanent cap.
    pub fn bind_adaptive(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_bytes_per_minute: u64,
        concurrency: Arc<ServiceConcurrencyV1>,
    ) -> Result<Self> {
        Self::bind_adaptive_route(
            listen,
            advertised,
            key,
            stop,
            max_bytes_per_minute,
            concurrency,
            None,
        )
    }

    fn bind_adaptive_route(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_bytes_per_minute: u64,
        concurrency: Arc<ServiceConcurrencyV1>,
        application: Option<NativeApplicationRouteV1>,
    ) -> Result<Self> {
        let mut listener = Self::bind_with_application(
            listen,
            advertised,
            key,
            stop,
            u16::MAX,
            max_bytes_per_minute,
            Some(concurrency),
            application,
        )?;
        listener.wire_ceiling = None;
        Ok(listener)
    }

    /// Add periodic address observation to the original adaptive mailbox owner.
    pub fn bind_adaptive_observed_v2(
        listen: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_bytes_per_minute: u64,
        concurrency: Arc<ServiceConcurrencyV1>,
        peers: ObservationSourcesV2,
    ) -> Result<Self> {
        Self::bind_adaptive(listen, listen, key, stop, max_bytes_per_minute, concurrency)?
            .with_listener_observation(peers)
    }

    /// Attach an opt-in application route without losing the mailbox owner's
    /// adaptive admission, address observation or shared carrier.
    pub fn bind_adaptive_observed_with_application_v2(
        listen: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_bytes_per_minute: u64,
        concurrency: Arc<ServiceConcurrencyV1>,
        peers: ObservationSourcesV2,
        application: NativeApplicationRouteV1,
    ) -> Result<Self> {
        Self::bind_adaptive_route(
            listen,
            listen,
            key,
            stop,
            max_bytes_per_minute,
            concurrency,
            Some(application),
        )?
        .with_listener_observation(peers)
    }

    fn with_listener_observation(mut self, peers: ObservationSourcesV2) -> Result<Self> {
        self.observation = Some(self.link.observe_listener_mapping(peers)?);
        Ok(self)
    }

    /// Explicit local ceilings constrain the same adaptive owner. Omitted
    /// limits retain its resource-derived capacity and wire-budget growth.
    pub fn bind_adaptive_with_limits(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_connections: Option<u16>,
        max_bytes_per_minute: Option<u64>,
        concurrency: Arc<ServiceConcurrencyV1>,
    ) -> Result<Self> {
        let mut listener = Self::bind_with_resources(
            listen,
            advertised,
            key,
            stop,
            max_connections.unwrap_or(u16::MAX),
            max_bytes_per_minute.unwrap_or(64 * 1024 * 1024),
            Some(concurrency),
        )?;
        listener.wire_ceiling = max_bytes_per_minute;
        let route = listener.current_route();
        listener
            .link
            .update_wire_budget_v1(route.max_bytes_per_minute, Instant::now())?;
        listener.route = route;
        Ok(listener)
    }
    fn bind_with_resources(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_connections: u16,
        max_bytes_per_minute: u64,
        concurrency: Option<Arc<ServiceConcurrencyV1>>,
    ) -> Result<Self> {
        Self::bind_with_application(
            listen,
            advertised,
            key,
            stop,
            max_connections,
            max_bytes_per_minute,
            concurrency,
            None,
        )
    }

    /// Opt-in application lane on this SAME node listener and reservation.
    pub fn bind_adaptive_with_application(
        listen: SocketAddr,
        advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        limits: (Option<u16>, Option<u64>),
        concurrency: Arc<ServiceConcurrencyV1>,
        application: NativeApplicationRouteV1,
    ) -> Result<Self> {
        let mut listener = Self::bind_with_application(
            listen,
            advertised,
            key,
            stop,
            limits.0.unwrap_or(u16::MAX),
            limits.1.unwrap_or(64 * 1024 * 1024),
            Some(concurrency),
            Some(application),
        )?;
        listener.wire_ceiling = limits.1;
        listener.route = listener.current_route();
        listener
            .link
            .update_wire_budget_v1(listener.route.max_bytes_per_minute, Instant::now())?;
        Ok(listener)
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_with_application(
        listen: SocketAddr,
        mut advertised: SocketAddr,
        key: TransportIdentity,
        stop: Arc<AtomicBool>,
        max_connections: u16,
        max_bytes_per_minute: u64,
        concurrency: Option<Arc<ServiceConcurrencyV1>>,
        application: Option<NativeApplicationRouteV1>,
    ) -> Result<Self> {
        ensure!(max_connections > 0, "native connection bounds");
        let socket = UdpSocket::bind(listen)?;
        socket.set_nonblocking(true)?;
        let bound_address = socket.local_addr()?;
        if advertised.port() == 0 {
            advertised.set_port(socket.local_addr()?.port());
        }
        let route = NativeMailboxEndpointV7 {
            address: advertised,
            max_connections: concurrency.as_ref().map_or(max_connections, |c| {
                c.snapshot()
                    .inbound_connections()
                    .min(usize::from(max_connections)) as u16
            }),
            max_bytes_per_minute,
        };
        route.endpoint()?;
        // The clone ONLY observes readiness through peek. NativeEndpoint remains
        // the sole receiver/sender and owns all datagram/session verification.
        let readiness = tokio::net::UdpSocket::from_std(socket.try_clone()?)?;
        let io: Arc<dyn NativeDatagramIo> = match application
            .as_ref()
            .filter(|route| route.stream == u64::from_be_bytes(*b"NVASAS01"))
            .and_then(|_| HandshakeIo::peer())
        {
            Some(peer) => Arc::new(HandshakeIo::new(socket, peer)),
            None => Arc::new(socket),
        };
        let mut endpoint = NativeEndpoint::listen_clients_with_io(
            io,
            key,
            usize::from(route.max_connections),
            std::iter::once(STREAM)
                .chain(application.iter().map(|route| route.stream))
                .collect(),
            NativeHandshakeBudget {
                lifetime: REQUEST_DEADLINE,
                retry: Duration::from_millis(500),
            },
        )?;
        endpoint.set_wire_budget_v1(max_bytes_per_minute, Instant::now())?;
        endpoint.enable_client_reconnect_v1()?;
        if application.as_ref().is_none_or(|route| {
            route.stream != crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM
        }) {
            endpoint.enable_endpoint_observer_v2()?;
        }
        let transport = concurrency
            .as_ref()
            .map(|c| reserve_link_transport(c, application.as_ref()))
            .transpose()?;
        let link = mailbox_link_with_application(
            endpoint,
            false,
            concurrency.as_ref(),
            transport.as_ref(),
            application.as_ref(),
        )?;
        Ok(Self {
            link,
            readiness,
            paired_readiness: None,
            route,
            bound_address,
            observation: None,
            observers: None,
            stop,
            concurrency,
            connection_ceiling: max_connections,
            wire_ceiling: Some(max_bytes_per_minute),
            transport,
            application: application.map(NativeApplicationDispatcherV1::new),
            discovery: None,
        })
    }

    pub(super) fn concurrency(&self) -> Option<Arc<ServiceConcurrencyV1>> {
        self.concurrency.clone()
    }

    pub fn with_application_discovery(
        mut self,
        config: crate::discovery_control::NativeLocatorDiscoveryV1,
    ) -> Result<Self> {
        ensure!(
            self.application.is_some(),
            "discovery requires the owner's application route"
        );
        config.validate_application_transport()?;
        if self.observation.is_none() {
            let pool = crate::discovery_control::ListenerObservers::new(self.bound_address);
            self.observers = Some(pool.clone());
            self = self.with_listener_observation(Arc::new(move || pool.sources(true)))?;
        }
        self.discovery = Some((config, None));
        Ok(self)
    }

    /// Authorize directory referrals in addition to release-pinned seeds.
    /// The callback must verify the current device grant at the discovery domain.
    /// Explicit caller-supplied observation sources remain untouched.
    pub fn with_observation_authority_v2(
        mut self,
        check: Arc<crate::discovery_control::UcaLocatorAuthorityV2>,
    ) -> Self {
        if let Some(pool) = &mut self.observers {
            pool.authority = Some(check);
        }
        self
    }

    /// Owner-approved hints for independent observation only. Do not expose
    /// these as service addresses or replace a signed locator.
    pub fn with_pinned_observation_probes(
        mut self,
        pins: [(String, Vec<u8>, std::net::SocketAddr); 2],
    ) -> Result<Self> {
        let pool = self
            .observers
            .as_mut()
            .context("missing observation pool")?;
        ensure!(
            pool.authority.is_some()
                && pins[0].0 != pins[1].0
                && pins[0].1 != pins[1].1
                && pins[0].2.ip() != pins[1].2.ip(),
            "independent authorized probes required"
        );
        for (number, key, addr) in &pins {
            novovm_protocol::uca_number::parse_identity_number(number)?;
            ensure!(
                key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES
                    && key.iter().any(|b| *b != 0)
                    && crate::endpoint_observation::is_public_observed_endpoint_v2(*addr),
                "invalid pinned observation hint"
            );
        }
        // Only an explicit pair of IPv4 witnesses opts a dual-stack listener
        // into observing its IPv4 socket. Keep the primary route for fallback.
        if self.bound_address.is_ipv6() && pins.iter().all(|(_, _, addr)| addr.is_ipv4()) {
            if let Some(ready) = self.paired_readiness.as_ref() {
                let local = ready.local_addr()?;
                self.link.observe_paired_socket(local)?;
                pool.select_paired_socket(local);
            }
        }
        pool.pinned = pins.into();
        Ok(self)
    }

    /// Give the existing application listener a certified logical address. The
    /// directory checks this very device's current grant before indexing it.
    pub fn with_uca_application_discovery(
        self,
        config: crate::discovery_control::NativeLocatorDiscoveryV1,
        address: novovm_protocol::uca_number::ProofPositionV2,
    ) -> Result<Self> {
        crate::discovery_control::uca_node_locator_id_v2(config.pins(), address)?;
        let mut listener = self.with_application_discovery(config)?;
        if let Some((_, position)) = &mut listener.discovery {
            *position = Some(address);
        }
        Ok(listener)
    }

    pub(super) fn locator_wake(&self) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        self.application.as_ref()?.locator_wake()
    }
    pub(super) fn application_route(&mut self) -> Option<NativeApplicationRouteV1> {
        self.application
            .as_mut()
            .map(NativeApplicationDispatcherV1::share_route)
    }
    #[cfg(windows)]
    pub(super) fn paired_source(&self) -> Option<Arc<std::sync::atomic::AtomicU32>> {
        self.link.paired_source()
    }

    pub(super) fn discovery(
        &self,
    ) -> Option<(
        crate::discovery_control::NativeLocatorDiscoveryV1,
        Option<novovm_protocol::uca_number::ProofPositionV2>,
    )> {
        self.discovery.clone()
    }

    pub(super) fn uses_stop(&self, stop: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.stop, stop)
    }

    pub fn identity(&self) -> &[u8] {
        self.link.local_identity()
    }

    pub fn route(&self) -> &NativeMailboxEndpointV7 {
        &self.route
    }
    pub(super) fn bound_address(&self) -> SocketAddr {
        self.bound_address
    }

    pub(super) fn current_route(&self) -> NativeMailboxEndpointV7 {
        let mut route = self.route.clone();
        if let Some(c) = &self.concurrency {
            let snapshot = c.snapshot();
            route.max_connections = snapshot
                .inbound_connections()
                .min(usize::from(self.connection_ceiling))
                as u16;
            if snapshot.wire_bytes_per_minute != 0 {
                route.max_bytes_per_minute = snapshot
                    .wire_bytes_per_minute
                    .min(self.wire_ceiling.unwrap_or(u64::MAX));
            }
        }
        route
    }

    pub(super) fn observation(&self) -> Option<Observation> {
        self.observation.clone()
    }

    pub(super) fn admission_ceiling(&self) -> usize {
        usize::from(self.connection_ceiling)
    }

    pub(super) fn wire_ceiling(&self) -> Option<u64> {
        self.wire_ceiling
    }

    pub(super) async fn serve(
        self,
        host: &ServiceLeaseHostV1,
        service: &MailboxServiceV1,
        slots: Arc<AdaptiveAdmissionV1>,
    ) -> Result<()> {
        let Self {
            link,
            readiness,
            paired_readiness,
            stop,
            transport: _transport,
            application,
            ..
        } = self;
        let authority = || {
            ensure!(!stop.load(Ordering::Acquire), "service stopped by owner");
            host.check_continuous_native_peer_v7(now_ms()?)
        };
        let concurrency = slots.controller().or_else(|| self.concurrency.clone());
        serve_link_with_application(
            link,
            Readiness::Udp(readiness, paired_readiness),
            service,
            &stop,
            Admission::Udp {
                slots,
                wire_ceiling: self.wire_ceiling,
            },
            concurrency,
            authority,
            application,
            None,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
async fn serve_link(
    link: NativeObjectLink,
    readiness: Readiness<'_>,
    service: &MailboxServiceV1,
    stop: &AtomicBool,
    admission: Admission,
    concurrency: Option<Arc<ServiceConcurrencyV1>>,
    authority: impl Fn() -> Result<()> + Copy,
    grant: Option<&super::admission::PrivateMailboxGrant<'_>>,
) -> Result<()> {
    serve_link_with_application(
        link,
        readiness,
        service,
        stop,
        admission,
        concurrency,
        authority,
        None,
        grant,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_link_with_application(
    mut link: NativeObjectLink,
    mut readiness: Readiness<'_>,
    service: &MailboxServiceV1,
    stop: &AtomicBool,
    admission: Admission,
    concurrency: Option<Arc<ServiceConcurrencyV1>>,
    authority: impl Fn() -> Result<()> + Copy,
    mut application: Option<NativeApplicationDispatcherV1>,
    grant: Option<&super::admission::PrivateMailboxGrant<'_>>,
) -> Result<()> {
    ensure!(
        link.local_identity() == service.identity_public_key(),
        "native listener and mailbox signer differ"
    );
    if let Some(d) = service.native_diagnostics_v1() {
        link.set_diagnostics_v1(d);
    }
    let mut servers = BTreeMap::<usize, NativeMailboxServer>::new();
    let mut application_faulted = false;
    let mut jobs = BTreeMap::<u64, Job>::new();
    let mut active: FuturesUnordered<LocalBoxFuture<'_, WorkResult>> = FuturesUnordered::new();
    let mut pending = Vec::<Pending>::new();
    let mut next_job = 0u64;
    let mut outbound = 0usize;
    // Waiting work shares the owner's retained-body budget and each peer's
    // negotiated window. It cannot block polling other peers' completed objects.
    let mut held = VecDeque::<HeldWork>::new();
    let mut capacity_changed = concurrency.as_ref().map(|c| c.subscribe_work_capacity());
    // Retain each response with its reservation until that response completes.
    // An unrelated continuously busy connection must not retain finished work.
    let mut sending = Vec::<(usize, MailboxResponse, ServiceWorkPermitV1)>::new();
    // Full datagram buffer avoids WSAEMSGSIZE on Windows when peeking.
    let mut peek = vec![0u8; 65_536];
    loop {
        // Network input cannot starve already admitted disk/Watch work or
        // the enclosing Application owner during a continuous packet flood.
        tokio::task::consume_budget().await;
        if let Some(Some((id, result))) = active.next().now_or_never() {
            if let Some(mut job) = jobs.remove(&id) {
                if let Ok(Ok(response)) = result {
                    if let Some(p) = &mut job.work_permit {
                        p.completed();
                    }
                    pending.push(Pending {
                        peer: job.peer,
                        response,
                        permit: Some(job.permit),
                        work_permit: job.work_permit,
                    });
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        authority()?;
        if let Readiness::Udp(_, Some(paired)) = &mut readiness {
            link.poll_paired(paired);
        }
        readiness.poll_carrier()?;
        let now = Instant::now();
        if let Some(changes) = &mut capacity_changed {
            changes.borrow_and_update();
        }
        held.retain(|item| now < item.work.deadline());
        if let Admission::Udp { slots, .. } = &admission {
            // The transport cannot see a database job or waiting Watch. Protect
            // those handles until their actual work and response have drained.
            // Reclaim idle clients only under capacity pressure, inside this
            // existing owner; custody data is not peer transport state.
            let protected: BTreeSet<_> = jobs
                .values()
                .map(|job| job.peer)
                .chain(pending.iter().map(|item| item.peer))
                .chain(sending.iter().map(|(peer, _, _)| *peer))
                .chain(held.iter().map(|item| item.peer))
                .chain(application.iter().flat_map(|route| route.protected_peers()))
                .collect();
            for retired in
                link.retire_idle_clients(now, REQUEST_DEADLINE, &protected, slots.limit())?
            {
                servers.remove(&retired.peer);
            }
        }
        let report = link
            .poll(now_ms()?, now, QUANTUM)
            .map_err(|error| readiness.link_error(error))?;
        if let (Some(controller), Some(snapshot)) =
            (concurrency.as_ref(), link.client_admission_snapshot_v1(now))
        {
            controller.observe_native_admission(
                snapshot.peer_count,
                snapshot.capacity,
                snapshot.authenticated_waiting,
            );
        }
        // The node-wide wire allowance follows the same resource owner: lower
        // under pressure, higher while it is the only limiting resource.
        if let Some(controller) = concurrency.as_ref() {
            if let Some(usage) = link.wire_usage_v1(now) {
                let mut limit = controller.observe_native_wire(usage, now);
                if let Admission::Udp {
                    wire_ceiling: Some(ceiling),
                    ..
                } = &admission
                {
                    limit = limit.min(*ceiling);
                }
                if limit != usage.limit {
                    link.update_wire_budget_v1(limit, now)?;
                }
            }
        }
        outbound = outbound.saturating_sub(
            report
                .completed
                .iter()
                .filter(|item| item.stream == STREAM)
                .count(),
        );
        for completed in &report.completed {
            sending.retain(|(_, response, _permit)| !response.transport_complete(completed));
        }
        // Retire application bindings BEFORE accepting completed new-session
        // objects. An old committed operation has an unknown remote outcome;
        // cancellation must never undo its persistent custody obligation.
        // A confirmed replacement already invalidated the old generation in
        // NativeObjectLink. Do not discard the listener's dispatcher permanently
        // because one generation failed. Keep its sequence/claim tables intact.
        if !report.session_changes.is_empty() && application_faulted {
            application_faulted = false;
            crate::native_application::timing::record(
                "application",
                format_args!("new-session-rearm"),
            );
        }
        for changed in report.session_changes {
            servers.remove(&changed.peer);
            for job in jobs.values().filter(|job| job.peer == changed.peer) {
                job.abort.abort();
            }
            pending.retain(|item| item.peer != changed.peer);
            // A held request belongs to the retired session; never run it later.
            held.retain(|item| item.peer != changed.peer);
        }
        // Consuming a completed deferred write frees the carrier's sole slot.
        // Give the existing loop another turn to enqueue data/ACKs; otherwise
        // an inbound-only service sleeps its idle 200 ms after each frame.
        // No-progress/pacing/blocked writes still use the bounded wait below.
        let mut progress =
            report.data_sent > 0 || report.feedback_sent > 0 || report.handshakes_sent > 0;
        if let Some(route) = application.as_mut().filter(|_| !application_faulted) {
            match route.poll_with_admission(&mut link, now, concurrency.as_ref(), || {
                grant
                    .map_or(Ok(()), |grant| grant.charge_at(1, now))
                    .context(PrivateApplicationAdmissionDenied)
            }) {
                Ok(advanced) => progress |= advanced,
                Err(error) if error.is::<PrivateApplicationAdmissionDenied>() => {
                    return Err(error);
                }
                // Never retry failed work or reset a sequence on the current
                // session. A dedicated carrier has no replacement UDP peers.
                Err(error) => {
                    let phase = error
                        .downcast_ref::<crate::native_application::DispatchStep>()
                        .map_or("dispatch", |step| step.0);
                    crate::native_application::timing::record(
                        "application",
                        format_args!("fault {phase}"),
                    );
                    if matches!(admission, Admission::Udp { .. }) {
                        application_faulted = true;
                    } else {
                        application = None;
                    }
                }
            }
        }
        let mut index = 0;
        while index < pending.len() {
            match pending[index].response.try_send(&mut link, now, authority) {
                Ok(false) => index += 1,
                Ok(true) => {
                    let mut completed = pending.swap_remove(index);
                    if let Some(permit) = completed.work_permit.take() {
                        sending.push((completed.peer, completed.response, permit));
                    }
                    outbound += 1;
                    progress = true;
                }
                Err(_) => {
                    pending.swap_remove(index);
                }
            }
        }
        // Never take an assembled object without capacity for its work AND
        // eventual response. Native receive/send retention has separate bounds.
        let limits = concurrency.as_ref().map(|c| c.snapshot());
        let work_limit = limits.map_or(WORK_LIMIT, |s| {
            s.work_limit.saturating_add(s.waiting_watch_limit)
        });
        let waiting_watch_limit = limits.map_or(WAITING_WATCH_LIMIT, |s| s.waiting_watch_limit);
        if active.len() + pending.len() >= work_limit {
            if let Some(c) = &concurrency {
                c.note_demand();
            }
        }
        // Rotate waiting peers once per turn. All bytes and connection ownership
        // remain reserved; no new operation deadline is manufactured here.
        let mut ready = None;
        for _ in 0..held.len() {
            let mut item = held.pop_front().expect("queued work");
            if now >= item.work.deadline() {
                continue;
            }
            if ready.is_none() {
                if let Some(work_permit) = item.body.try_start_work() {
                    ready = Some((item.peer, item.work, Some(item.permit), Some(work_permit)));
                    continue;
                }
            }
            held.push_back(item);
        }
        if let Some((peer, _, _, _)) = &ready {
            // Move this peer's remaining head entries behind other peers. A
            // single large negotiated window cannot monopolize execution.
            for _ in 0..held.len() {
                if held.front().is_none_or(|item| item.peer != *peer) {
                    break;
                }
                let item = held.pop_front().expect("queued work");
                held.push_back(item);
            }
        }
        let next = if let Some(item) = ready {
            progress = true;
            Some(item)
        } else if active.len() + pending.len() < work_limit {
            let (complete, hash_progress) =
                link.poll_complete_with_progress(STREAM, now, QUANTUM)?;
            progress |= hash_progress;
            match complete {
                Some(body) => {
                    progress = true;
                    let peer = link
                        .peer_indices()
                        .find(|&p| link.peer_id(p).is_ok_and(|id| id == body.peer))
                        .context("native completed unknown peer")?;
                    if let std::collections::btree_map::Entry::Vacant(entry) = servers.entry(peer) {
                        let attached = if let Some(controller) = &concurrency {
                            NativeMailboxServer::attach_adaptive(
                                &mut link,
                                peer,
                                controller.clone(),
                            )
                        } else {
                            NativeMailboxServer::attach(&mut link, peer)
                        };
                        if let Ok(server) = attached {
                            entry.insert(server);
                        }
                    }
                    let work = servers
                        .get_mut(&peer)
                        .and_then(|server| server.admit(&link, body, now, authority).ok());
                    if let (Some(grant), Some(work)) = (grant, &work) {
                        grant.charge_at(work.admission_cost(), now)?;
                    }
                    work.map(|work| (peer, work, None, None))
                }
                None => None,
            }
        } else {
            None
        };
        if let Some((peer, work, held_connection, held_execution)) = next {
            let waiting_watch = work.has_waiting_watch();
            let watch_saturated = waiting_watch
                && (jobs.values().filter(|job| job.waiting_watch).count() >= waiting_watch_limit
                    || jobs
                        .values()
                        .any(|job| job.peer == peer && job.waiting_watch));
            let permit = held_connection.or_else(|| {
                jobs.values()
                    .find(|job| job.peer == peer)
                    .map(|job| job.permit.clone())
                    .or_else(|| {
                        pending
                            .iter()
                            .find(|item| item.peer == peer && item.permit.is_some())
                            .and_then(|item| item.permit.clone())
                    })
                    .or_else(|| {
                        held.iter()
                            .find(|item| item.peer == peer)
                            .map(|item| item.permit.clone())
                    })
                    .or_else(|| admission.acquire())
            });
            // Reserve a queued body's bytes BEFORE retaining it. Transfer the
            // same reservation into execution, so it cannot escape accounting.
            let mut body = None;
            let work_permit = held_execution.or_else(|| {
                concurrency.as_ref().and_then(|c| {
                    let bytes = work.retained_bytes_estimate();
                    if waiting_watch {
                        c.try_acquire_watch(bytes)
                    } else {
                        if let Some(work) = c.try_acquire_ready_work(bytes) {
                            return Some(work);
                        }
                        body = c.try_reserve_request_body(bytes);
                        body.as_mut()
                            .and_then(ServiceRequestBodyPermitV1::try_start_work)
                    }
                })
            });
            let execution_full = !waiting_watch && concurrency.is_some() && work_permit.is_none();
            // Dedicated capacity exchange is separate from the negotiated
            // business slots. Retained byte reservations bound the whole queue.
            let queue_limit = servers
                .get(&peer)
                .map_or(0, |server| server.slot_capacity().saturating_add(1));
            if execution_full
                && permit.is_some()
                && body.is_some()
                && held.iter().filter(|item| item.peer == peer).count() < queue_limit
                && now < work.deadline()
            {
                let (Some(permit), Some(body)) = (permit, body) else {
                    unreachable!("queued work requires both checked reservations");
                };
                held.push_back(HeldWork {
                    peer,
                    work,
                    permit,
                    body,
                });
            } else if watch_saturated
                || permit.is_none()
                || (concurrency.is_some() && work_permit.is_none())
            {
                if execution_full {
                    if let Some(controller) = &concurrency {
                        controller.note_work_admission_rejection();
                    }
                }
                if watch_saturated && work_permit.is_some() {
                    if let Some(controller) = &concurrency {
                        controller.note_watch_admission_rejection();
                    }
                }
                if let Ok(response) = work.reject_quota(service, authority) {
                    pending.push(Pending {
                        peer,
                        response,
                        permit: None,
                        work_permit: None,
                    });
                }
            } else if let Some(permit) = permit {
                next_job = next_job
                    .checked_add(1)
                    .context("native job sequence exhausted")?;
                let id = next_job;
                let (abort, registration) = AbortHandle::new_pair();
                let timing = work_permit
                    .as_ref()
                    .map(ServiceWorkPermitV1::execution_timing);
                jobs.insert(
                    id,
                    Job {
                        peer,
                        waiting_watch,
                        abort,
                        permit,
                        work_permit,
                    },
                );
                active.push(
                    async move {
                        (
                            id,
                            Abortable::new(
                                work.execute_timed(service, authority, timing.as_ref()),
                                registration,
                            )
                            .await,
                        )
                    }
                    .boxed_local(),
                );
            }
        }
        // Flush newly queued responses/ACKs immediately. This bounded progress
        // path is not a retry spin; idle work goes through socket/timer wakeup.
        if progress {
            continue;
        }
        let maintenance = if outbound == 0
            && (application_faulted || !application.as_ref().is_some_and(|route| route.busy()))
        {
            Duration::from_millis(200)
        } else {
            Duration::from_millis(10)
        };
        tokio::select! {
            biased;
            Some((id, result)) = active.next(), if !active.is_empty() => {
                if let Some(mut job) = jobs.remove(&id) {
                    if let Ok(Ok(response)) = result {
                        if let Some(p) = &mut job.work_permit { p.completed(); }
                        pending.push(Pending { peer: job.peer, response, permit: Some(job.permit), work_permit: job.work_permit });
                    }
                }
            }
            _ = async { match capacity_changed.as_mut() {
                Some(changes) => { let _ = changes.changed().await; }
                None => std::future::pending::<()>().await,
            } }, if !held.is_empty() => {}
            readable = readiness.ready(&mut peek) => { readable?; }
            // Do not sleep through paced fragments when the application is idle.
            _ = tokio::time::sleep(report.next_handshake_send.map_or(maintenance, |due| {
                maintenance.min(due.saturating_duration_since(Instant::now()))
            })) => {}
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("private APFL application request denied")]
struct PrivateApplicationAdmissionDenied;

#[cfg(test)]
#[path = "product_rendezvous_native_failure_tests.rs"]
mod failure_tests;

#[cfg(test)]
#[path = "product_rendezvous_native_progress_tests.rs"]
mod progress_tests;

#[cfg(test)]
#[path = "native_application_owner_tests.rs"]
mod application_tests;

fn carrier_streams(
    policy: ServicePeerPolicyV1<'_>,
    peer: &[u8],
    app: Option<u64>,
) -> Result<Vec<u64>> {
    let mailbox = mailbox_permitted(policy, peer);
    ensure!(
        app != Some(STREAM) && (mailbox || app.is_some()),
        "invalid application-only scope"
    );
    let streams = mailbox.then_some(STREAM).into_iter().chain(app);
    #[cfg(all(feature="virtual-nic",windows,target_arch="x86_64"))]
    let streams = streams.chain(
        (app == Some(u64::from_be_bytes(*b"NVASAS01"))).then_some(crate::virtual_nic::STREAM),
    );
    Ok(streams.collect())
}

#[cfg(test)]
mod resource_boundary_tests {
    use super::*;
    #[test]
    fn application_carrier_excludes_unpinned_mailbox() -> Result<()> {
        let pins = [vec![1; 1952]];
        let policy = ServicePeerPolicyV1::Pinned(&pins);
        let app = STREAM ^ 1;
        assert_eq!(carrier_streams(policy, &pins[0], Some(app))?, [STREAM, app]);
        let other = vec![2; 1952];
        assert_eq!(carrier_streams(policy, &other, Some(app))?, [app]);
        assert!(carrier_streams(policy, &other, None).is_err());
        assert!(carrier_streams(policy, &other, Some(STREAM)).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn omitted_native_limits_do_not_freeze_startup_defaults() -> Result<()> {
        use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
        let controller = ServiceConcurrencyV1::new(ResourceSnapshotV1 {
            cpu_parallelism: 64,
            available_memory_bytes: 16 * 1024 * 1024 * 1024,
            pressure: ResourcePressureV1::Normal,
        });
        let listener = NativeMailboxListenerV7::bind_adaptive_with_limits(
            "127.0.0.1:0".parse()?,
            "127.0.0.1:0".parse()?,
            TransportIdentity::from_bytes(&[19; 32]),
            Arc::new(AtomicBool::new(false)),
            None,
            None,
            controller,
        )?;
        assert!(listener.current_route().max_connections > 64);
        assert_eq!(listener.admission_ceiling(), usize::from(u16::MAX));
        assert_eq!(listener.wire_ceiling(), None);
        Ok(())
    }
    #[tokio::test]
    async fn explicit_native_limits_bound_advertisement_and_original_socket() -> Result<()> {
        use crate::novorudp::wire_budget::NativeWireUsage;
        use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
        let resources = ResourceSnapshotV1 {
            cpu_parallelism: 64,
            available_memory_bytes: 16 * 1024 * 1024 * 1024,
            pressure: ResourcePressureV1::Normal,
        };
        let controller = ServiceConcurrencyV1::new(resources);
        let wire = 64 * 1024 * 1024;
        let mut listener = NativeMailboxListenerV7::bind_adaptive_with_limits(
            "127.0.0.1:0".parse()?,
            "127.0.0.1:0".parse()?,
            TransportIdentity::from_bytes(&[18; 32]),
            Arc::new(AtomicBool::new(false)),
            Some(8),
            Some(wire),
            controller.clone(),
        )?;
        assert!(Arc::ptr_eq(&listener.concurrency().unwrap(), &controller));
        assert_eq!(listener.route().max_connections, 8);
        assert_eq!(listener.admission_ceiling(), 8);
        let now = Instant::now();
        assert_eq!(
            listener
                .link
                .client_admission_snapshot_v1(now)
                .unwrap()
                .capacity,
            8
        );
        assert_eq!(listener.link.wire_usage_v1(now).unwrap().limit, wire);
        controller.observe_network_cost(true);
        controller.observe_native_wire(
            NativeWireUsage {
                limit: wire,
                ..Default::default()
            },
            now,
        );
        let grown = controller.observe_native_wire(
            NativeWireUsage {
                limit: wire,
                send_deferred: 1,
                ..Default::default()
            },
            now + Duration::from_secs(3),
        );
        assert!(grown > wire);
        assert_eq!(listener.current_route().max_bytes_per_minute, wire);
        controller.update_resources(ResourceSnapshotV1 {
            pressure: ResourcePressureV1::Severe,
            ..resources
        });
        let slots = AdaptiveAdmissionV1::new(
            8,
            Some(controller.clone()),
            crate::service_concurrency::AdmissionKind::Inbound,
            listener.admission_ceiling(),
        );
        assert_eq!(slots.limit(), 2);
        listener.link.retire_idle_clients(
            now,
            REQUEST_DEADLINE,
            &BTreeSet::new(),
            slots.limit(),
        )?;
        assert_eq!(
            listener
                .link
                .client_admission_snapshot_v1(now)
                .unwrap()
                .capacity,
            2
        );
        assert_eq!(listener.current_route().max_connections, 2);
        controller.update_resources(resources);
        listener.link.retire_idle_clients(
            now,
            REQUEST_DEADLINE,
            &BTreeSet::new(),
            slots.limit(),
        )?;
        assert_eq!(
            listener
                .link
                .client_admission_snapshot_v1(now)
                .unwrap()
                .capacity,
            8
        );
        assert_eq!(listener.current_route().max_connections, 8);
        Ok(())
    }
    #[test]
    fn insufficient_link_memory_is_typed_resource_deferral() {
        let error = require_mailbox_frame_budget(LIMITS.wire_bytes - 1).unwrap_err();
        assert!(error.is::<NativeMailboxResourcesUnavailableV1>());
        require_mailbox_frame_budget(LIMITS.wire_bytes).unwrap();
    }
    #[tokio::test]
    async fn advertisement_tracks_live_resource_wire_allowance() -> Result<()> {
        use crate::novorudp::wire_budget::NativeWireUsage;
        use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
        let c = ServiceConcurrencyV1::new(ResourceSnapshotV1 {
            cpu_parallelism: 4,
            available_memory_bytes: 1024 * 1024 * 1024,
            pressure: ResourcePressureV1::Normal,
        });
        let startup = 64 * 1024 * 1024;
        let listener = NativeMailboxListenerV7::bind_adaptive(
            "127.0.0.1:0".parse()?,
            "127.0.0.1:0".parse()?,
            TransportIdentity::from_bytes(&[17; 32]),
            Arc::new(AtomicBool::new(false)),
            startup,
            c.clone(),
        )?;
        assert_eq!(listener.current_route().max_bytes_per_minute, startup);
        c.observe_network_cost(true);
        let now = Instant::now();
        c.observe_native_wire(
            NativeWireUsage {
                limit: startup,
                ..Default::default()
            },
            now,
        );
        let grown = c.observe_native_wire(
            NativeWireUsage {
                limit: startup,
                send_deferred: 1,
                ..Default::default()
            },
            now + Duration::from_secs(3),
        );
        assert!(grown > startup);
        assert_eq!(listener.current_route().max_bytes_per_minute, grown);
        c.observe_network_cost(false);
        assert_eq!(listener.current_route().max_bytes_per_minute, startup);
        Ok(())
    }
}
