//! Coordination for a pinned application session over native UDP and an
//! authenticated carrier. Transport selection, lane ownership and timing live
//! here. The application retains its grant, worker and subscription checks.
use super::recovery::{
    self, native_io_error, NativePathUnavailable, Readiness, RecoveryFlight, CACHED_OFFER_WINDOW,
};
use super::{NativeApplicationClientV1, DEADLINE, MAX_WIRE_BYTES, PULSE_INTERVAL};
use crate::{
    bound_session::peer_time::{authenticate_mailbox_native_v8, PendingPeerTimeV8},
    carrier_stream::CarrierStreamV1,
    duplex::HandshakeReplayCacheV1,
    novorudp::{
        carrier_io::ScopedCarrierPump,
        object_link::{NativeLinkPoll, NativeObjectLink, NativeSendPolicy},
    },
    product_overlay::{peer_id_from_mldsa65_public_key_v1, TransportIdentity},
};
use anyhow::{ensure, Context, Result};
use std::{
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

pub fn renewed_native(
    record: &crate::product_directory::PeerSignedRelayRecordV1,
    sequence: u64,
    now: u64,
) -> Result<Option<SocketAddr>> {
    use crate::product_service_lease::NativeMailboxEndpointV7;
    if record.sequence <= sequence || record.expires_at_ms <= now {
        return Ok(None);
    }
    Ok(NativeMailboxEndpointV7::from_record(record)?.map(|route| route.address))
}

// A failed, stale or duplicate lookup cannot invalidate a still-current hint.
// A newer signed carrier-only record, however, withdraws its UDP candidate.
pub fn recovery_update(
    record: &crate::product_directory::PeerSignedRelayRecordV1,
    sequence: u64,
    now: u64,
) -> Result<Option<(u64, u64, Option<SocketAddr>)>> {
    if record.sequence <= sequence || record.expires_at_ms <= now {
        return Ok(None);
    }
    Ok(Some((
        record.sequence,
        record.expires_at_ms,
        renewed_native(record, sequence, now)?,
    )))
}

pub async fn locator_woke(
    wake: &mut tokio::sync::watch::Receiver<()>,
    delay: std::pin::Pin<&mut tokio::time::Sleep>,
) -> bool {
    tokio::select! {
        result = wake.changed() => result.is_ok(),
        _ = delay => false,
    }
}

pub fn promotion_fresh(
    current_route: bool,
    timeout: Option<Duration>,
    pulse_age: Option<Duration>,
) -> bool {
    current_route && matches!((timeout, pulse_age), (Some(limit), Some(age)) if age < limit)
}

// Only replace a private probe hint with a fresh, independently observed
// identical endpoint. Never renew a directory record or reuse the old timer.
pub fn renewed_private_expiry(
    original: SocketAddr,
    refreshed: Option<SocketAddr>,
    age: Duration,
    now: u64,
) -> Option<u64> {
    if refreshed != Some(original) {
        return None;
    }
    let left = PRIVATE_TTL.checked_sub(age)?.as_millis() as u64;
    (left > 0).then(|| now.saturating_add(left))
}

type Transport<'a> = (NativeObjectLink, NativeApplicationClientV1, Readiness<'a>);

/// Local progress only. A completed write does not prove peer receipt.
#[derive(Debug, thiserror::Error)]
#[error("last observed carrier handshake stage: {0:?}")]
pub struct CarrierHandshakeProgress(pub Option<crate::bound_session::BoundSessionStage>);

/// The peer-time handshake continues the selected stream under its original
/// deadline. A failure cannot silently select another identity or carrier.
pub async fn open_carrier<'a>(
    mut stream: CarrierStreamV1<'a>,
    identity: &TransportIdentity,
    pin: &[u8],
    pending: Option<PendingPeerTimeV8>,
    stream_id: u64,
    domain: [u8; 32],
) -> Result<Transport<'a>> {
    let mut last = None;
    let mut observe = |stage: crate::bound_session::BoundSessionStage, _: &'static str| {
        last = Some(stage);
        Ok(())
    };
    let (channel, _) = if let Some(selection) = pending {
        crate::bound_session::peer_time::finish_mailbox_native_v8(
            &mut stream,
            identity,
            pin.to_vec(),
            selection,
            &mut HandshakeReplayCacheV1::new(8),
            &mut observe,
        )
        .await
    } else {
        authenticate_mailbox_native_v8(
            &mut stream,
            identity,
            pin.to_vec(),
            Instant::now() + DEADLINE,
            &mut HandshakeReplayCacheV1::new(8),
            &mut observe,
        )
        .await
    }
    .with_context(|| CarrierHandshakeProgress(last))
    .context("carrier transport authentication failed")?;
    let lanes = super::dedicated_lanes(stream_id, domain, MAX_WIRE_BYTES * 2)?;
    let streams = lanes.iter().map(|lane| lane.stream).collect();
    let (endpoint, pump) = ScopedCarrierPump::attach(stream, channel, streams).await?;
    let mut link = NativeObjectLink::new(
        endpoint,
        lanes,
        NativeSendPolicy::reliable_carrier_v1(DEADLINE),
    )?;
    ensure!(
        link.peer_id(0)? == peer_id_from_mldsa65_public_key_v1(pin),
        "discovered A node pin differs"
    );
    let application = NativeApplicationClientV1::attach(&mut link, 0, stream_id, domain)?;

    Ok((link, application, Readiness::Carrier(pump)))
}

/// Open a native lane on the socket that was measured. The host may supply
/// its physical-interface binding policy but cannot bypass peer verification.
#[allow(clippy::too_many_arguments)]
pub async fn open_native(
    local: SocketAddr,
    bind_udp: impl Fn(SocketAddr) -> std::io::Result<UdpSocket>,
    key: TransportIdentity,
    pin: Vec<u8>,
    address: SocketAddr,
    stream: u64,
    domain: [u8; 32],
    budget: Duration,
    discovery: bool,
    mut recovery: Option<&mut RecoveryFlight>,
    temporary_first: bool,
    retry: &mut Option<tokio::sync::oneshot::Sender<()>>,
    mut observe: impl FnMut(u16, &NativeLinkPoll, Duration),
) -> Result<Transport<'static>> {
    if let Some(flight) = recovery.as_deref_mut() {
        flight.started();
    }
    let mut bind = local;
    if bind.ip().is_unspecified() && bind.is_ipv4() != address.is_ipv4() {
        bind = if address.is_ipv4() {
            SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), bind.port())
        } else {
            SocketAddr::new(std::net::Ipv6Addr::UNSPECIFIED.into(), bind.port())
        };
    }
    ensure!(
        bind.is_ipv4() == address.is_ipv4(),
        "native discovery bind family differs"
    );
    // Preserve explicit bindings. A matching port lets the listener owner
    // open a return path before an ephemeral client has sent its first offer.
    let socket = if bind.port() == 0
        && address.is_ipv6()
        && address.port() >= 1024
        && crate::endpoint_observation::is_public_observed_endpoint_v2(address)
    {
        #[cfg(all(windows, feature = "iroh-transport"))]
        let source = if bind.ip().is_unspecified() {
            // On a changed destination keep the source learned by the remote
            // listener. Rotate only after silence from the same destination.
            crate::endpoint_observation::native_ipv6_source_preference(address, temporary_first)
                .unwrap_or(bind.ip())
        } else {
            bind.ip()
        };
        #[cfg(not(all(windows, feature = "iroh-transport")))]
        let source = bind.ip();
        let primary = UdpSocket::bind(SocketAddr::new(source, address.port()));
        eprintln!(
            "ASAS native source preference={} bind={}",
            if temporary_first {
                "temporary"
            } else {
                "stable"
            },
            if primary.is_ok() {
                "preferred"
            } else {
                "alternate-required"
            }
        );
        // A local address can disappear between interface selection and
        // bind. Prefer another public source on the same observed port.
        #[cfg(all(windows, feature = "iroh-transport"))]
        let primary = primary.or_else(|error| {
            if bind.ip().is_unspecified()
                && matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::AddrInUse
                )
            {
                if let Some(next) = crate::endpoint_observation::native_ipv6_source_excluding(
                    address,
                    temporary_first,
                    Some(source),
                ) {
                    return UdpSocket::bind(SocketAddr::new(next, address.port()));
                }
            }
            Err(error)
        });
        primary.or_else(|_| bind_udp(bind))
    } else if let Some(flight) = recovery
        .as_deref_mut()
        .filter(|_| bind.is_ipv4() && bind.port() == 0)
    {
        // A fresh port per offer would invalidate a return path while
        // the authenticated carrier is waiting for a new signed locator.
        if flight.ipv4.is_none() {
            flight.ipv4 = Some(bind_udp(bind).map_err(|error| native_io_error(error.into()))?);
        }
        flight
            .ipv4
            .as_ref()
            .context("missing recovery socket")?
            .try_clone()
    } else {
        bind_udp(bind)
    }
    .map_err(|error| native_io_error(error.into()))?;
    socket.set_nonblocking(true)?;
    let readiness = tokio::net::UdpSocket::from_std(socket.try_clone()?)?;

    let port = readiness.local_addr()?.port();
    let mut link = recovery::connect_pinned(
        socket,
        key,
        pin,
        address,
        stream,
        domain,
        budget,
        discovery,
        address.is_ipv4() && bind.port() == 0,
        recovery,
        retry,
        |report, age| observe(port, report, age),
    )
    .await?;
    let application = NativeApplicationClientV1::attach(&mut link, 0, stream, domain)?;
    Ok((link, application, Readiness::Udp(readiness)))
}

/// One attempt per selected route. The planner feeds on verified completions
/// and classified transport failures only, never on raw handshake datagrams.
pub async fn dial_cached<T>(
    candidates: &[SocketAddr],
    race_stale: bool,
    mut cached_flight: RecoveryFlight,
    retry_tx: tokio::sync::oneshot::Sender<()>,
    mut dial: impl AsyncFnMut(
        SocketAddr,
        Duration,
        Option<&mut RecoveryFlight>,
        &mut Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<T>,
) -> Result<(T, SocketAddr)> {
    let mut retry = Some(retry_tx);
    use crate::{
        adaptive::*,
        policy::{Policy, RouteGate},
    };
    // The validated application profile allows direct dialing of this pinned server.
    // Only local ordinals enter the planner. Never train on a UDP reply.
    let mut gate = RouteGate::default();
    let generation = gate.reconfigure(Policy::DirectAllowed)?;
    let context = NetworkContext {
        scope: ScopeId::new()?,
        generation,
        kind: NetworkKind::Unknown,
    };
    let routes: Vec<_> = (0..candidates.len())
        .map(|i| Candidate {
            id: i as u32,
            strategy: Strategy::UdpDirect,
        })
        .collect();
    let mut history = History::default();
    let mut planner = Planner::new(context, &routes, CACHED_OFFER_WINDOW * 2, Instant::now())?;
    while let Some(attempt) = planner.next(&mut history, &gate, Instant::now())? {
        let addr = candidates[attempt.candidate.id as usize];

        let result = dial(
            addr,
            CACHED_OFFER_WINDOW.min(attempt.remaining),
            race_stale.then_some(&mut cached_flight),
            &mut retry,
        )
        .await;
        match result {
            Ok(client) => return Ok((client, addr)),
            Err(error) if error.is::<NativePathUnavailable>() => {
                if cached_flight
                    .changed
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    break;
                }
                if Instant::now() >= attempt.deadline {
                    break;
                }
                planner.finish(
                    &mut history,
                    &gate,
                    attempt.token,
                    Feedback::TransportFailure,
                    Instant::now(),
                )?;
            }
            Err(error) => return Err(error),
        }
    }
    Err(anyhow::Error::new(NativePathUnavailable))
}

/// Overlap a signed native probe with physical carrier setup. Neither future
/// may issue an application login. A ready stream is retained, not redialled,
/// while the bounded native handshake resolves any challenged denial.
pub enum TransportChoice<N, C> {
    Native(N),
    Carrier(C),
}

/// Distinguish a terminal invitation error from unavailable relay I/O.
#[derive(Debug, thiserror::Error)]
#[error("paired invitation rejected")]
pub struct RejectedInvitation;

pub async fn select_paths<N, C>(
    native: impl std::future::Future<Output = Result<Option<N>>>,
    carrier: impl std::future::Future<Output = Result<C>>,
) -> Result<TransportChoice<N, C>> {
    tokio::pin!(native, carrier);
    tokio::select! {
        biased;
        direct = &mut native => match direct? {
            Some(path) => Ok(TransportChoice::Native(path)),
            None => carrier.await.map(TransportChoice::Carrier),
        },
        stream = &mut carrier => {
            if stream.as_ref().is_err_and(|e| e.is::<RejectedInvitation>()) {
                return stream.map(TransportChoice::Carrier);
            }
            match native.await? {
                Some(path) => Ok(TransportChoice::Native(path)),
                None => stream.map(TransportChoice::Carrier),
            }
        },
    }
}

/// Race transport work only. No login, subscription or user request is
/// started by this selector. A late denial is never converted to fallback.
pub enum Selected<T, U> {
    Native(Result<T>),
    Locator(Result<U>),
}

pub async fn race_route<T, U>(
    probe: impl std::future::Future<Output = Result<T>>,
    lookup: impl std::future::Future<Output = Result<U>>,
    changed: &std::sync::atomic::AtomicBool,
    signed_pair: impl FnOnce(&U) -> bool,
) -> Selected<T, U> {
    tokio::pin!(probe, lookup);
    let (result, resolved) = tokio::select! {
        biased;
        result = &mut probe => (result, None),
        record = &mut lookup => {
            if record.as_ref().is_ok_and(signed_pair) {
                changed.store(true, std::sync::atomic::Ordering::Release);
            }
            // The transport can stop a silent flight but must finish a
            // challenged handshake before another path is eligible.
            (probe.await, Some(record))
        }
    };
    match result {
        Err(e) if e.is::<NativePathUnavailable>() => Selected::Locator(match resolved {
            Some(r) => r,
            None => lookup.await,
        }),
        other => Selected::Native(other),
    }
}

pub type PrivateRefresh = (
    SocketAddr,
    Instant,
    tokio::sync::oneshot::Sender<Option<SocketAddr>>,
);
pub const PRIVATE_TTL: Duration = Duration::from_secs(15);

/// Only a fresh exchange on this same carrier can supply a private candidate.
/// Reserve the previous tuple through the exchange; never dial from a
/// different socket than the one whose STUN transaction succeeded.
pub async fn renew_private(
    flight: &mut RecoveryFlight,
    bind: SocketAddr,
    bind_udp: impl Fn(SocketAddr) -> std::io::Result<UdpSocket>,
    tx: &tokio::sync::mpsc::Sender<PrivateRefresh>,
) -> Result<Option<(SocketAddr, Instant)>> {
    use crate::novorudp::stun;
    flight.handoff = None;
    let automatic = bind.port() == 0 && bind.ip().is_unspecified();
    let measured = if let Some(socket) = flight.ipv4.as_ref().filter(|_| automatic) {
        stun::replace_paired_path(socket, || bind_udp(SocketAddr::from(([0; 4], 0))), tx)
            .await
            .map(|(fresh, addr, at, handoff)| {
                flight.ipv4 = Some(fresh);
                (addr, at, handoff)
            })
    } else {
        if flight.ipv4.is_none() {
            ensure!(
                bind.port() == 0 && (bind.is_ipv4() || bind.ip().is_unspecified()),
                "unavailable private binding"
            );
            let socket = bind_udp(if bind.is_ipv4() {
                bind
            } else {
                SocketAddr::from(([0; 4], 0))
            })?;
            socket.set_nonblocking(true)?;
            flight.ipv4 = Some(socket);
        }
        stun::refresh_paired_path(flight.ipv4.as_ref().context("missing private socket")?, tx).await
    };
    Ok(measured
        .filter(|(_, at, _)| at.elapsed() < PRIVATE_TTL)
        .map(|(addr, at, handoff)| {
            flight.handoff = Some(handoff);
            (addr, at)
        }))
}

// The short private address lease is not the authentication RPC budget.
// Retire an expired path without treating it as a peer rejection. A protocol
// error, an actual denial or an exhausted RPC must never enter this path.
fn private_lease_ended(paired: bool, expires: Option<u64>, now: u64, budget: Duration) -> bool {
    paired && !budget.is_zero() && expires.is_some_and(|until| now >= until)
}

/// A single control exchange must never park the native handshake or let two
/// readers consume the candidate. Only an identified transport loss may enter
/// idle recovery. Protocol and authorization errors stay terminal.
pub async fn refresh_control<T, V>(
    exchange: impl std::future::Future<Output = Result<T>>,
    candidate: impl std::future::Future<Output = V>,
    ready: &mut Option<V>,
    transport_error: &mut Option<anyhow::Error>,
) -> Result<Option<T>> {
    tokio::pin!(exchange);
    let result = tokio::select! {
        result = &mut exchange => result,
        value = candidate, if ready.is_none() => {
            *ready = Some(value);
            exchange.await
        }
    };
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if recovery::standby_io_loss(&error) => {
            *transport_error = Some(error);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

async fn fresh_private_pair(
    observed: crate::novorudp::stun::Mapping,
    at: Instant,
    address: SocketAddr,
    refresh_tx: &tokio::sync::mpsc::Sender<PrivateRefresh>,
) -> Option<(SocketAddr, Instant)> {
    let delay = (PRIVATE_TTL / 3).saturating_sub(at.elapsed());
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let start = Instant::now();
    let own = observed.refresh_local_candidate().await?;
    if own.ip() == address.ip() || !own.is_ipv4() || own.port() < 1024 {
        return None;
    }
    let (reply, answer) = tokio::sync::oneshot::channel();
    refresh_tx.try_send((own, start, reply)).ok()?;
    Some((answer.await.ok()??, start))
}

/// The mapping can already be several seconds old when the carrier finishes
/// login. Start the single refresh while the original socket handles a slow
/// UDP handshake. This never dials, authorizes, or polls a second reader.
pub struct PrivateProbe {
    observed: crate::novorudp::stun::Mapping,
    address: SocketAddr,
    at: Instant,
    expires: u64,
}

impl PrivateProbe {
    pub fn from_flight(
        flight: &RecoveryFlight,
        address: SocketAddr,
        sequence: u64,
        expires: Option<u64>,
        hint: Option<(SocketAddr, u64, Instant)>,
    ) -> Option<Self> {
        let (peer, seq, at) = hint?;
        if !flight.private_path || address != peer || sequence != seq || at.elapsed() >= PRIVATE_TTL
        {
            return None;
        }
        Some(Self {
            observed: flight.handoff.as_ref()?.mapping(),
            address,
            at,
            expires: expires?,
        })
    }

    pub async fn run<T>(
        self,
        refresh_tx: &tokio::sync::mpsc::Sender<PrivateRefresh>,
        handshake: impl std::future::Future<Output = Result<T>>,
    ) -> Result<(T, Option<u64>)> {
        let refresh = fresh_private_pair(self.observed, self.at, self.address, refresh_tx);
        overlap_private_refresh(self.address, self.expires, handshake, refresh).await
    }
}

async fn overlap_private_refresh<T>(
    address: SocketAddr,
    expires: u64,
    handshake: impl std::future::Future<Output = Result<T>>,
    refresh: impl std::future::Future<Output = Option<(SocketAddr, Instant)>>,
) -> Result<(T, Option<u64>)> {
    tokio::pin!(handshake);
    let observed = tokio::select! {
        biased;
        result = &mut handshake => return Ok((result?, None)),
        value = refresh => value,
    };
    let clock = crate::product_rendezvous_daemon::now_ms();
    // Complete any challenged exchange even when the route changed. Never
    // mask a denial, resurrect an expired tuple, or renew a different one.
    let transport = handshake.await?;
    let now = clock?;
    let Some((next, measured)) = observed.filter(|_| now < expires) else {
        return Ok((transport, None));
    };
    let until = renewed_private_expiry(
        address,
        Some(next),
        measured.elapsed(),
        crate::product_rendezvous_daemon::now_ms()?,
    )
    .context("changed private binding")?;
    Ok((transport, Some(until)))
}

/// One lease for a transport candidate. The owner supplies just the service
/// authorization future. STUN shares the handshaking socket's reader, and a
/// matching, fresh observation may renew only the original private mapping.
pub struct CandidateLease {
    paired: bool,
    address: SocketAddr,
    expires: Option<u64>,
    measurement: Option<(crate::novorudp::stun::Mapping, Instant)>,
}

impl CandidateLease {
    pub fn new(
        link: &mut NativeObjectLink,
        paired: bool,
        address: SocketAddr,
        sequence: u64,
        expires: Option<u64>,
        hint: Option<(SocketAddr, u64, Instant)>,
    ) -> Self {
        let measurement = hint.and_then(|(target, seq, at)| {
            if target != address || sequence != seq || at.elapsed() >= PRIVATE_TTL {
                return None;
            }
            let observed = crate::novorudp::stun::Mapping::default();
            link.enable_binding_hints(observed.clone()).ok()?;
            Some((observed, at))
        });
        Self {
            paired,
            address,
            expires,
            measurement,
        }
    }

    pub async fn authorize<T>(
        self,
        refresh_tx: &tokio::sync::mpsc::Sender<PrivateRefresh>,
        authorization: impl std::future::Future<Output = Result<T>>,
    ) -> Result<Option<(T, Option<u64>)>> {
        use crate::product_rendezvous_daemon::now_ms;
        let Self {
            paired,
            address,
            mut expires,
            measurement,
        } = self;
        let renew = async {
            let (observed, at) = measurement?;
            fresh_private_pair(observed, at, address, refresh_tx).await
        };
        tokio::pin!(authorization, renew);
        let deadline = Instant::now() + DEADLINE;
        let mut refreshing = true;
        loop {
            let budget = deadline.saturating_duration_since(Instant::now());
            let now = now_ms()?;
            if private_lease_ended(paired, expires, now, budget) {
                return Ok(None);
            }
            let remaining = expires
                .map(|until| Duration::from_millis(until.saturating_sub(now)))
                .unwrap_or(budget)
                .min(budget);
            ensure!(!remaining.is_zero(), "candidate expired during login");
            tokio::select! {
                biased;
                _ = tokio::time::sleep(remaining) => {
                    if private_lease_ended(paired, expires, now_ms()?,deadline.saturating_duration_since(Instant::now())) {
                        return Ok(None);
                    }
                    anyhow::bail!("candidate expired during login");
                }
                renewed = &mut renew, if refreshing => {
                    refreshing = false;
                    if let Some((next,start)) = renewed {
                        let now = now_ms()?;
                        ensure!(expires.is_some_and(|until| now < until), "expired private binding");
                        expires=Some(renewed_private_expiry(address,Some(next),start.elapsed(),now)
                            .context("changed private binding")?);
                    }
                }
                result = &mut authorization => return Ok(Some((result?,expires))),
            }
        }
    }
}

pub struct ProbeSchedule {
    started: Instant,
    wait: Duration,
}
impl ProbeSchedule {
    pub fn new(started: Instant) -> Self {
        Self {
            started,
            wait: PULSE_INTERVAL / 4,
        }
    }
    pub fn reset(&mut self) {
        self.wait = PULSE_INTERVAL / 4;
    }
    pub fn absent(&mut self) {
        self.wait = (self.wait * 2).min(Duration::from_secs(30));
    }
    pub fn unavailable(&mut self) {
        if self.started.elapsed() >= PULSE_INTERVAL * 4 {
            self.wait = (self.wait * 2).min(Duration::from_secs(60));
        }
    }
    pub fn wake_delay(&self, expires: Option<u64>, now: u64) -> Duration {
        expires.map_or(self.wait, |until| {
            self.wait
                .min(Duration::from_millis(until.saturating_sub(now)))
        })
    }
    pub fn next_refresh(&self) -> Instant {
        Instant::now() + PULSE_INTERVAL.max(self.wait)
    }
    pub async fn pace_rebind(&self) {
        tokio::time::sleep(
            recovery::native_probe_budget(true).saturating_sub(self.started.elapsed()),
        )
        .await;
    }
}

/// Race one fresh, authenticated selection with a control-only check on a
/// silent carrier. Keep an in-progress direct flight serviced throughout.
/// A healthy old session wins, including when it answers after selection.
/// The selected lane has NO application grant until its owner rechecks it.
pub async fn recover_idle<T, U, V>(
    paired: bool,
    peer: &super::AuthenticatedApplicationPeerV1,
    check: impl std::future::Future<Output = Result<T>>,
    select: impl std::future::Future<Output = Result<U>>,
    candidate: impl std::future::Future<Output = V>,
    ready: &mut Option<V>,
    probing: bool,
) -> Result<recovery::Standby<T, U>> {
    let drive = async {
        *ready = Some(candidate.await);
        // continue the selection and the original check, even if the
        // alternate transport completes first.
        std::future::pending::<Result<()>>().await
    };
    recovery::confirm_or_select(
        paired,
        probing,
        DEADLINE,
        recovery::Confirmation::Pulse(peer),
        check,
        select,
        drive,
    )
    .await
}

/// A mapped private route is valid only within the original observation
/// window. An expired control stream cannot supply the replacement tuple.
pub async fn reopen_peer<'s>(
    discovery: &crate::discovery_control::NativeLocatorDiscoveryV1,
    scope: &'s crate::iroh_transport::IrohScopeV1,
    key: [u8; 32],
    pin: &[u8],
    identity: &TransportIdentity,
    urgent: bool,
    stream: u64,
    domain: [u8; 32],
) -> Result<(
    NativeObjectLink,
    NativeApplicationClientV1,
    Readiness<'s>,
    crate::iroh_transport::IrohPathObserverV1,
)> {
    use crate::product_rendezvous_daemon::now_ms;
    use crate::product_service_lease::NativeCarrierMailboxEndpointV8;
    ensure!(
        scope.is_relay_only(),
        "paired recovery requires approved relay"
    );
    let selecting = discovery.request_paired_invitation_v1(
        scope,
        Instant::now() + DEADLINE,
        key,
        pin,
        identity,
    );
    let (offer, channel, observer, pending) = if urgent {
        recovery::replacement_invitation(selecting).await?
    } else {
        selecting.await?
    };
    let address = NativeCarrierMailboxEndpointV8::from_record(&offer)?
        .context("paired carrier missing")?
        .iroh
        .address;
    ensure!(
        address.endpoint_key == key
            && !address.relays.is_empty()
            && now_ms()? < offer.expires_at_ms,
        "invalid paired carrier"
    );
    let (link, application, ready) =
        open_carrier(channel, identity, pin, Some(pending), stream, domain).await?;
    ensure!(now_ms()? < offer.expires_at_ms, "expired paired carrier");
    Ok((link, application, ready, observer))
}

/// Control state belongs to a pair of channels, not to the desktop or a task.
#[derive(Default)]
pub struct SessionWatch {
    carrier: super::CarrierPulseWatch,
    reverse: super::ReversePulseWake,
    armed: Option<Instant>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum NativeDecision {
    Healthy,
    AuthorizeReverse(Instant),
    CheckStandby { both: bool, mutual: bool },
}
impl SessionWatch {
    pub fn changed_path(&mut self) {
        self.reverse = Default::default();
        self.armed = None;
    }
    pub fn changed_carrier(&mut self) {
        self.carrier = Default::default();
    }
    pub fn carrier_expired(&mut self, changes: u8, link: &NativeObjectLink, now: Instant) -> bool {
        self.carrier
            .expired(changes, link.peer_last_authenticated(0), now)
    }
    /// Only advancing authenticated traffic counts as proof of life. Neither
    /// local sends nor stale peer notices reset this decision.
    #[allow(clippy::too_many_arguments)]
    pub fn native(
        &mut self,
        client: &mut NativeApplicationClientV1,
        link: &mut NativeObjectLink,
        identity: Option<&TransportIdentity>,
        timeout: Duration,
        io_failed: bool,
        standby: Option<(u8, Option<Instant>)>,
        now: Instant,
    ) -> Result<NativeDecision> {
        let last = link.peer_last_authenticated(0);
        let live = last.is_some_and(|t| now.saturating_duration_since(t) < timeout);
        let quiet = !io_failed
            && standby.is_some_and(|(bits, t)| self.carrier.both_idle(bits, t, last, now));
        if !io_failed && live {
            if let (Some(key), Some(at)) = (identity, last) {
                let age = now.saturating_duration_since(at);
                if age >= PULSE_INTERVAL
                    && self.armed != Some(at)
                    && client.listen_reverse(link, key, now).is_ok()
                {
                    self.armed = Some(at);
                }
                // A fresh pinned reverse Finished is stronger than a second
                // missed pulse. A healthy carrier need not be silent too.
                // take_reverse still requires the complete handshake and
                // only authorizes a new login, never a business operation.
                if age >= PULSE_INTERVAL
                    && self.armed == Some(at)
                    && link.reverse_offer_received(now)
                    && client.take_reverse(link, now)?
                {
                    self.changed_path();
                    return Ok(NativeDecision::AuthorizeReverse(at));
                }
            }
            let _ = client.probe_idle_subscription(link, now);
        }
        let both = quiet && !(link.reverse_offer_received(now) && live);
        let mutual = standby.is_some_and(|(bits, _)| self.reverse.observe_notices(bits, last, now));
        if io_failed || both || (mutual && !quiet) || !live {
            Ok(NativeDecision::CheckStandby { both, mutual })
        } else {
            Ok(NativeDecision::Healthy)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_handoff_requires_a_new_matching_observation() {
        let addr = SocketAddr::from(([192, 0, 2, 7], 3000));
        let other = SocketAddr::from(([192, 0, 2, 7], 3001));
        let age = Duration::from_secs(7);
        assert_eq!(
            renewed_private_expiry(addr, Some(addr), age, 100),
            Some(8100)
        );
        assert_eq!(renewed_private_expiry(addr, None, age, 100), None);
        assert_eq!(renewed_private_expiry(addr, Some(other), age, 100), None);
        assert_eq!(
            renewed_private_expiry(addr, Some(addr), Duration::from_secs(15), 100),
            None
        );
    }

    #[test]
    fn private_lease_loss_never_rearms_public_or_expired_login_budget() {
        let live = Duration::from_secs(1);
        assert!(private_lease_ended(true, Some(15_000), 15_000, live));
        assert!(!private_lease_ended(true, Some(15_000), 14_999, live));
        assert!(!private_lease_ended(true, None, 15_000, live));
        assert!(!private_lease_ended(false, Some(15_000), 15_001, live));
        assert!(!private_lease_ended(
            true,
            Some(15_000),
            15_001,
            Duration::ZERO
        ));
    }

    #[tokio::test]
    async fn private_probe_never_waits_for_a_refresh_or_masks_denial() -> Result<()> {
        let addr = "192.0.2.14:4600".parse()?;
        let fast = overlap_private_refresh(addr, u64::MAX, async { Ok(7) }, async {
            panic!("completed handshake must not wait for STUN")
        });
        assert_eq!(fast.await?, (7, None));
        let (tx, rx) = tokio::sync::oneshot::channel();
        let denied = overlap_private_refresh(
            addr,
            u64::MAX,
            async {
                rx.await?;
                Err::<(), _>(anyhow::anyhow!("rejected"))
            },
            async {
                tx.send(()).unwrap();
                Some((addr, Instant::now()))
            },
        );
        assert_eq!(denied.await.unwrap_err().to_string(), "rejected");
        Ok(())
    }

    #[tokio::test]
    async fn private_probe_renews_only_a_matching_live_pair() -> Result<()> {
        let addr = "192.0.2.14:4600".parse()?;
        let moved = "192.0.2.14:4601".parse()?;
        let run = async |expires, next| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            overlap_private_refresh(addr, expires, async { Ok(rx.await?) }, async {
                tx.send(7).unwrap();
                Some((next, Instant::now()))
            })
            .await
        };
        let now = crate::product_rendezvous_daemon::now_ms()?;
        let (transport, expiry) = run(now + 5000, addr).await?;
        assert_eq!(transport, 7);
        assert!(expiry.is_some_and(|until| until > now + 5000));
        assert_eq!(run(0, addr).await?, (7, None));
        assert!(run(u64::MAX, moved).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn refresh_interruption_preserves_the_probe_but_not_an_auth_error() {
        let mut ready = None;
        let mut failure = None;
        let first = async {
            tokio::task::yield_now().await;
            Err::<(), _>(
                crate::novorudp::carrier::NativeCarrierIoFailure(
                    std::io::ErrorKind::BrokenPipe.into(),
                )
                .into(),
            )
        };
        let result = refresh_control(first, async { 7 }, &mut ready, &mut failure)
            .await
            .unwrap();
        assert!(result.is_none() && failure.as_ref().is_some_and(recovery::standby_io_loss));
        assert_eq!(ready, Some(7));
        failure = None;
        let denied = async { Err::<(), _>(anyhow::anyhow!("revoked")) };
        assert!(
            refresh_control(denied, std::future::pending(), &mut ready, &mut failure)
                .await
                .is_err()
        );
        assert!(failure.is_none());
    }

    #[test]
    fn withdrawal_expiry_and_backoff_share_one_schedule() {
        let mut s = ProbeSchedule::new(Instant::now());
        assert_eq!(s.wake_delay(Some(800), 750), Duration::from_millis(50));
        assert_eq!(s.wake_delay(Some(750), 760), Duration::ZERO);
        for _ in 0..10 {
            s.absent();
        }
        assert_eq!(s.wake_delay(None, 0), Duration::from_secs(30));
        s.reset();
        assert_eq!(s.wake_delay(None, 0), PULSE_INTERVAL / 4);
    }
    #[tokio::test]
    async fn physical_dial_overlaps_probe_and_is_consumed_once() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let paths = select_paths(
            async {
                rx.await?;
                Ok(None::<()>)
            },
            async {
                tx.send(()).unwrap();
                Ok(42)
            },
        );
        let selected = tokio::time::timeout(Duration::from_secs(1), paths)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(selected, TransportChoice::Carrier(42)));
    }

    #[tokio::test]
    async fn carrier_cannot_mask_denial_or_delay_a_native_winner() {
        let rejected = select_paths::<(), ()>(
            async {
                tokio::task::yield_now().await;
                Ok(Some(()))
            },
            async { Err(RejectedInvitation.into()) },
        )
        .await;
        assert!(matches!(rejected, Err(e) if e.is::<RejectedInvitation>()));
        let denied = select_paths::<(), ()>(
            async {
                tokio::task::yield_now().await;
                anyhow::bail!("denied")
            },
            async { Ok(()) },
        )
        .await;
        assert!(matches!(denied, Err(e) if e.to_string() == "denied"));
        let selected = select_paths(
            async { Ok(Some(7)) },
            std::future::poll_fn(|_| -> std::task::Poll<Result<()>> { panic!("unexpected dial") }),
        )
        .await
        .unwrap();
        assert!(matches!(selected, TransportChoice::Native(7)));
    }

    #[tokio::test]
    async fn invitation_cannot_override_a_challenged_rejection() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let changed = AtomicBool::new(false);
        let probe = async {
            tokio::task::yield_now().await;
            assert!(changed.load(Ordering::Acquire));
            Err::<(), _>(anyhow::anyhow!("authorization denied"))
        };
        let selected = race_route(probe, async { Ok(()) }, &changed, |_| true).await;
        assert!(matches!(selected, Selected::Native(Err(_))));
    }

    #[tokio::test]
    async fn cached_planner_does_not_try_a_second_address_after_a_denial() {
        let mut dials = 0;
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let result = dial_cached::<()>(
            &[
                "127.0.0.1:11001".parse().unwrap(),
                "127.0.0.1:11002".parse().unwrap(),
            ],
            true,
            RecoveryFlight::default(),
            tx,
            async |_, _, _, _| {
                dials += 1;
                anyhow::bail!("revoked")
            },
        )
        .await;
        assert_eq!(dials, 1);
        assert_eq!(result.unwrap_err().to_string(), "revoked");
    }
}
