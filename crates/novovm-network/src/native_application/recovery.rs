//! Paired and mailbox transport recovery. The caller provides its existing
//! socket, authenticated peer pins and business authorization after transport.
//! Never reads application IPC or resends an application frame.
use super::{lane, NativeApplicationClientV1, DEADLINE, MAX_WIRE_BYTES, PULSE_INTERVAL};
use crate::{
    novorudp::{
        endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
        object_link::{NativeLinkPoll, NativeObjectLink, NativeSendPolicy},
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
    product_overlay::{peer_id_from_mldsa65_public_key_v1, TransportIdentity},
    product_rendezvous_daemon::now_ms as wall_ms,
};
use anyhow::{ensure, Context, Result};
use std::{
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

/// Single connection attempt scheduler for process adapters and resident owners.
/// A long blocked attempt already consumed its delay. No wake implies no retry.
#[derive(Default)]
pub struct TransportBackoff {
    failures: u32,
}
pub fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs(2u64.saturating_mul(1u64 << failures.min(5)).min(60))
}
impl TransportBackoff {
    pub fn transport_failed(&mut self) -> Duration {
        let wait = retry_delay(self.failures);
        self.failures = self.failures.saturating_add(1);
        wait
    }
    pub fn authenticated(&mut self) {
        self.failures = 0;
    }
    /// For a desktop IPC host only. Preserve the shorter crash-recovery
    /// ceiling. The process supervisor never constructs its own backoff.
    pub fn desktop_schedule_ms() -> [u64; 6] {
        std::array::from_fn(|i| (retry_delay(i as u32) / 2).as_millis() as u64)
    }
}

/// A single SDK entry for single-peer and multiplexed UDP owners. A contact's
/// own deadline and resource limits remain authoritative for each group member.
pub fn connect_peers(
    socket: UdpSocket,
    identity: TransportIdentity,
    peers: Vec<NativePeer>,
    lifetime: Duration,
    window: Duration,
    unix_ms: u64,
    now: Instant,
) -> Result<NativeEndpoint> {
    NativeEndpoint::connect_clients(
        socket,
        identity,
        peers,
        NativeHandshakeBudget {
            lifetime,
            retry: offer_retry(window.min(lifetime)),
        },
        unix_ms,
        now,
    )
}

// Keep the original nine-second budget for peers without a known cadence.
pub fn pulse_deadline(period: Option<u64>) -> Duration {
    if period == Some(PULSE_INTERVAL.as_millis() as u64) {
        // Leave room for ACK transit, scheduling jitter and missed pulses.
        PULSE_INTERVAL * 4
    } else {
        Duration::from_secs(9)
    }
}

#[derive(Default)]
pub struct RecoveryFlight {
    pub private_path: bool,
    racing_pair: bool,
    pub silent: bool,
    // The completed quiet window on a challenged, non-rejected flight.
    challenged_window: Option<Duration>,
    pub changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    // Duplicated handle only. The current handshake owns the only reader.
    pub ipv4: Option<UdpSocket>,
    pub handoff: Option<crate::novorudp::stun::Handoff>,
}

impl RecoveryFlight {
    /// Only the cached race sets this flag. A route change during an
    /// established session must not be interpreted as a ready paired stream.
    pub fn paired_ready_signal(&mut self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.racing_pair = true;
        self.changed.clone()
    }

    pub fn started(&mut self) {
        self.silent = false;
        self.challenged_window = None;
    }

    pub fn can_rebind(&self) -> bool {
        self.silent || self.challenged_window.is_some()
    }

    // Either the inner budget or the Tokio deadline can expire first.
    // A route change is a cancellation, never evidence of a silent peer.
    fn expired_without_challenge(&mut self, offers: usize, io_failed: bool) {
        self.silent =
            offers != 0 && !io_failed && !self.changed.load(std::sync::atomic::Ordering::Acquire);
    }
}

pub fn clean_challenge_timeout(timed_out: bool, challenged: bool, rejected: bool) -> bool {
    timed_out && challenged && !rejected
}

#[derive(Debug)]
pub struct NativePathUnavailable;
impl std::fmt::Display for NativePathUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("native UDP path unavailable before authentication")
    }
}
impl std::error::Error for NativePathUnavailable {}
pub fn native_io_error(error: anyhow::Error) -> anyhow::Error {
    let unavailable = error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::NetworkDown
                | std::io::ErrorKind::AddrNotAvailable
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionRefused
        )
    });
    if unavailable {
        error.context(NativePathUnavailable)
    } else {
        error
    }
}
// Allow a retransmitted offer a full return trip before changing endpoints.
// A challenged connection continues under the normal handshake lifetime.
pub const CACHED_OFFER_WINDOW: Duration = Duration::from_millis(1200);
pub const DISCOVERED_FLIGHT: Duration = Duration::from_secs(10);
pub fn offer_retry(budget: Duration) -> Duration {
    (budget / 3).clamp(Duration::from_millis(1), Duration::from_millis(800))
}
pub fn native_probe_budget(carrier_fallback: bool) -> Duration {
    Duration::from_secs(if carrier_fallback { 2 } else { 10 })
}

/// Bound a stalled private probe or a cached probe racing a signed invitation.
/// Keep the original hard deadline while fragments are arriving; no
/// shortening on direct-only links, explicit pins, or auth rejection.
struct FlightProgress {
    last_input: Instant,
    guard: Duration,
}
impl FlightProgress {
    fn new(now: Instant, window: Duration) -> Self {
        Self {
            last_input: now,
            guard: (offer_retry(window) * 4).max(PULSE_INTERVAL * 2),
        }
    }
    fn yield_to_pair(&self, now: Instant, flight: &RecoveryFlight, budget: Duration) -> bool {
        flight.racing_pair
            && flight.changed.load(std::sync::atomic::Ordering::Acquire)
            && now.saturating_duration_since(self.last_input) >= offer_retry(budget) * 2
    }

    fn stalled(&mut self, now: Instant, fresh_input: bool) -> bool {
        if fresh_input {
            self.last_input = now;
        }
        now.saturating_duration_since(self.last_input) >= self.guard
    }
}

/// Only for the initial pinned handshake, before there is an active session.
/// The endpoint has already rejected these non-handshake datagrams. They
/// cannot authenticate anything, reset the flight guard or veto a verified
/// fallback. Every other rejection (including an unclassified one) is fatal
/// if this handshake fails. Preserve all original counters for diagnostics.
fn handshake_input(report: &NativeLinkPoll) -> (bool, bool) {
    use crate::novorudp::diagnostics::NativeRejectReasonV1 as Reason;
    let reasons = &report.rejection_reasons;
    let ignored = reasons.counts[Reason::UnknownSource as usize]
        .saturating_add(reasons.counts[Reason::NoSession as usize]);
    let rejected = report.rejected as u64 != ignored || reasons.total() != ignored;
    (rejected, report.received_datagrams as u64 > ignored)
}

#[allow(clippy::too_many_arguments)]
pub async fn connect_pinned(
    socket: UdpSocket,
    key: TransportIdentity,
    pin: Vec<u8>,
    address: SocketAddr,
    stream: u64,
    domain: [u8; 32],
    budget: Duration,
    discovery: bool,
    handoff: bool,
    mut recovery: Option<&mut RecoveryFlight>,
    retry: &mut Option<tokio::sync::oneshot::Sender<()>>,
    mut observe: impl FnMut(&NativeLinkPoll, Duration),
) -> Result<NativeObjectLink> {
    let first_offer = Instant::now();
    let lifetime = if discovery {
        budget.max(DISCOVERED_FLIGHT)
    } else {
        budget
    };
    let mut endpoint = connect_peers(
        socket,
        key.clone(),
        vec![NativePeer {
            key: pin.clone(),
            address,
        }],
        lifetime,
        budget,
        wall_ms()?,
        Instant::now(),
    )?;
    endpoint.listen_for_crossed_dial(Instant::now())?;
    if let Some(handoff) = recovery
        .as_deref_mut()
        .filter(|_| handoff)
        .and_then(|flight| flight.handoff.take())
    {
        endpoint.accept_binding_handoff(handoff)?;
    }
    let mut link = NativeObjectLink::new(
        endpoint,
        vec![lane(stream, domain, MAX_WIRE_BYTES * 2)?],
        NativeSendPolicy {
            window: NovoRudpWindowConfig::default(),
            pacing: NovoRudpPacingProfile::default(),
            ttl: DEADLINE,
        },
    )?;
    let mut rejected = false;
    let mut challenged = false;
    let mut progress = FlightProgress::new(first_offer, budget);
    let mut stalled = None;
    let mut offers = 0usize;
    let mut io_failed = false;
    let attempt = tokio::time::timeout(lifetime, async {
            while link.session_id(0).is_none() {
                let report = link
                    .poll(wall_ms()?, Instant::now(), 64)
                    .map_err(native_io_error)?;
                observe(&report,first_offer.elapsed());
                let (denied, fresh) = handshake_input(&report);
                rejected |= denied;
                // Track progress even before the paired stream arrives. Never
                // abandon a live flight, a denial, or a completed session.
                let now = Instant::now();
                let quiet = progress.stalled(now, fresh);
                if !rejected && challenged && link.session_id(0).is_none()
                    && !io_failed && report.receive_errors == 0 && report.handshake_send_failures == 0
                    && recovery.as_ref().is_some_and(|f| {
                        (f.private_path && quiet) || progress.yield_to_pair(now, f, budget)
                    })
                {
                    stalled = Some(if quiet { progress.guard } else { offer_retry(budget) * 2 });
                    return Err(anyhow::Error::new(NativePathUnavailable));
                }
                if !challenged && report.handshake_challenge_received {
                    challenged = true;
                }
                io_failed |= report.receive_errors > 0 || report.handshake_send_failures > 0;
                offers = offers.saturating_add(report.handshakes_sent);
                if offers >= 2 && !challenged && !rejected && link.session_id(0).is_none() {
                    if let Some(tx) = retry.take() {
                        let _ = tx.send(());
                    }
                }
                let superseded = recovery.as_ref().is_some_and(|flight| flight.changed.load(std::sync::atomic::Ordering::Acquire));
                if !challenged && (superseded || first_offer.elapsed() >= budget) && link.session_id(0).is_none() {
                    if let Some(flight) = recovery.as_deref_mut() {
                        if !rejected {
                            flight.expired_without_challenge(offers, io_failed);
                        }
                    }
                    return Err(anyhow::Error::new(NativePathUnavailable));
                }
                if report.handshake_send_failures > 0 {
                    if report.handshake_transport_unavailable == report.handshake_send_failures {
                        if let Some(flight) = recovery.as_deref_mut() {
                            flight.ipv4 = None;
                        }
                        return Err(anyhow::Error::new(NativePathUnavailable));
                    }
                    anyhow::bail!("native send failed without a network-unavailable classification; no carrier downgrade");
                }
                if report.handshakes_sent == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await;
    if rejected && !matches!(attempt, Ok(Ok(()))) {
        anyhow::bail!("native handshake rejected; no carrier downgrade");
    }
    // The outer timer can fire during the socket poll sleep. Its cancelled
    // future will never execute the budget check inside the loop.
    if attempt.is_err() && !challenged && link.session_id(0).is_none() {
        if let Some(flight) = recovery.as_deref_mut() {
            flight.expired_without_challenge(offers, io_failed);
        }
    }
    // Only an expired transport flight, never a protocol or login error.
    if clean_challenge_timeout(stalled.is_some() || attempt.is_err(), challenged, rejected) {
        if let Some(flight) = recovery {
            // A stalled flight already consumed its full progress guard.
            // Charging the outer ten-second ceiling here incorrectly leaves
            // this path on the exponential *silent* backoff as well.
            flight.challenged_window = Some(stalled.unwrap_or(lifetime));
        }
    }
    attempt.map_err(|error| anyhow::Error::new(error).context(NativePathUnavailable))??;
    ensure!(
        link.peer_id(0)? == peer_id_from_mldsa65_public_key_v1(&pin),
        "native peer pin mismatch"
    );
    Ok(link)
}
pub enum Readiness<'a> {
    Udp(tokio::net::UdpSocket),
    Carrier(crate::novorudp::carrier_io::ScopedCarrierPump<'a>),
}
impl Readiness<'_> {
    pub async fn progress(&mut self, peek: &mut [u8]) -> Result<()> {
        match self {
            Self::Udp(socket) => {
                // Match the endpoint's handling of asynchronous UDP ICMP.
                // Never treat an error as a packet or reset the pulse deadline.
                if let Err(error) = socket.peek_from(peek).await {
                    use std::io::ErrorKind;
                    if !matches!(
                        error.kind(),
                        ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionRefused
                            | ErrorKind::Interrupted
                    ) {
                        return Err(error.into());
                    }
                }
            }
            Self::Carrier(pump) => pump.progress().await?,
        }
        Ok(())
    }
}

pub async fn qualify_native(
    application: &mut NativeApplicationClientV1,
    link: &mut NativeObjectLink,
    readiness: &mut Readiness<'_>,
    recovering: bool,
    timeout: Duration,
    current: impl Fn() -> Result<bool>,
) -> Result<bool> {
    let mut trial = application.begin_pulse_trial(recovering)?;
    let end = Instant::now() + timeout;
    let mut rejected = false;
    let mut peek = vec![0; 65536];
    loop {
        let now = Instant::now();
        if now >= end || !current()? {
            ensure!(!rejected, "candidate rejected traffic during qualification");
            return Ok(false);
        }
        let report = link.poll(wall_ms()?, now, 64)?;
        // Transport has already discarded unrelated sources and replayed
        // ciphertext. Neither counts as a pulse nor as a denial by this peer.
        use crate::novorudp::diagnostics::NativeRejectReasonV1 as Reason;
        let counts = &report.rejection_reasons.counts;
        let discarded = counts[Reason::UnknownSource as usize]
            .saturating_add(counts[Reason::SecureReplay as usize]);
        rejected |= report.rejected as u64 > discarded as u64;
        ensure!(
            application.poll_subscribed(link, now)?.is_none(),
            "unexpected candidate reply"
        );
        if application.poll_pulse_trial(link, &mut trial, &report, now)? {
            if link
                .peer_last_authenticated(0)
                .is_some_and(|t| t.elapsed() < PULSE_INTERVAL)
            {
                return Ok(true);
            }
        }
        tokio::select! {
            result = readiness.progress(&mut peek) => result?,
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn silent_deadline_needs_a_clean_offer_on_the_current_route() {
        let mut f = RecoveryFlight::default();
        f.expired_without_challenge(0, false);
        assert!(!f.can_rebind());
        f.expired_without_challenge(1, true);
        assert!(!f.can_rebind());
        f.expired_without_challenge(1, false);
        assert!(f.silent && f.can_rebind());
        f.started();
        f.changed.store(true, std::sync::atomic::Ordering::Release);
        f.expired_without_challenge(3, false);
        assert!(!f.can_rebind());
    }

    #[test]
    fn cached_challenge_only_yields_after_signed_pair_and_quiet_retries() {
        let start = Instant::now();
        let mut p = FlightProgress::new(start, CACHED_OFFER_WINDOW);
        let mut f = RecoveryFlight::default();
        let end = start + CACHED_OFFER_WINDOW;
        f.changed.store(true, std::sync::atomic::Ordering::Release);
        assert!(!p.yield_to_pair(end, &f, CACHED_OFFER_WINDOW));
        f.changed.store(false, std::sync::atomic::Ordering::Release);
        let ready = f.paired_ready_signal();
        assert!(!p.yield_to_pair(end, &f, CACHED_OFFER_WINDOW));
        ready.store(true, std::sync::atomic::Ordering::Release);
        assert!(p.yield_to_pair(end, &f, CACHED_OFFER_WINDOW));
        assert!(!p.stalled(end, true));
        assert!(!p.yield_to_pair(end, &f, CACHED_OFFER_WINDOW));
        assert!(p.yield_to_pair(end + CACHED_OFFER_WINDOW, &f, CACHED_OFFER_WINDOW));
    }

    #[test]
    fn shared_backoff_and_recovery_reset() {
        let mut b = TransportBackoff::default();
        assert_eq!(
            TransportBackoff::desktop_schedule_ms(),
            [1000, 2000, 4000, 8000, 16000, 30000]
        );
        for n in [2, 4, 8, 16, 32, 60, 60] {
            assert_eq!(b.transport_failed(), Duration::from_secs(n));
        }
        b.authenticated();
        assert_eq!(b.transport_failed(), Duration::from_secs(2));
    }
    #[test]
    fn retired_datagrams_never_veto_fallback_or_count_as_handshake_progress() {
        use crate::novorudp::diagnostics::NativeRejectReasonV1 as Reason;
        let mut poll = NativeLinkPoll::default();
        for reason in [Reason::NoSession, Reason::UnknownSource] {
            poll.rejection_reasons.record(reason);
            poll.rejected += 1;
            poll.received_datagrams += 1;
            assert_eq!(handshake_input(&poll), (false, false));
        }
        poll.received_datagrams += 1;
        assert_eq!(handshake_input(&poll), (false, true));
        poll.rejected += 1;
        assert!(handshake_input(&poll).0);
        for denial in [
            Reason::Handshake,
            Reason::SecureAuthentication,
            Reason::SecureReplay,
            Reason::SecureRoute,
            Reason::WireOrFrame,
            Reason::StreamDenied,
            Reason::WireBudget,
        ] {
            let old = poll.rejection_reasons;
            poll.rejection_reasons.record(denial);
            assert!(handshake_input(&poll).0);
            poll.rejection_reasons = old;
        }
    }

    #[test]
    fn challenged_stall_counts_its_actual_guard_without_relaxing_silent_backoff() {
        let start = Instant::now();
        let guard = FlightProgress::new(start, native_probe_budget(true)).guard;
        let mut retry = super::super::PairedPathRetry::default();
        for _ in 0..4 {
            retry.attempted(start);
        }
        let stalled = start + guard;
        let fresh = stalled + PULSE_INTERVAL;
        assert!(!retry.permits(stalled, fresh));
        assert!(!retry.permits_after_flight(stalled, stalled, guard));
        assert!(!retry.permits_after_flight(stalled, fresh, DISCOVERED_FLIGHT));
        assert!(retry.permits_after_flight(stalled, fresh, guard));
        retry.attempted(fresh);
        assert!(!retry.permits(fresh, fresh + PULSE_INTERVAL));
        assert!(!RecoveryFlight::default().can_rebind());
    }

    #[test]
    fn active_flight_keeps_budget_but_silence_releases_slot() {
        let t = Instant::now();
        let mut p = FlightProgress::new(t, PULSE_INTERVAL);
        for i in 1..=6 {
            assert!(!p.stalled(t + PULSE_INTERVAL * i, true));
        }
        assert!(!p.stalled(t + PULSE_INTERVAL * 7, false));
        assert!(p.stalled(t + PULSE_INTERVAL * 8, false));
        assert!(!clean_challenge_timeout(true, true, true));
    }
}

#[derive(Debug)]
pub struct IdleCarrierLost;
impl std::fmt::Display for IdleCarrierLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("authenticated idle carrier lost")
    }
}
pub fn standby_io_loss(error: &anyhow::Error) -> bool {
    crate::carrier_stream::is_carrier_io_failure(error)
        || error.is::<crate::novorudp::carrier::NativeCarrierIoFailure>()
}

/// An authenticated notification can wake a stalled private path. A pulse
/// may pace a new measurement but never proves a path or authorizes business.
#[derive(Default)]
pub struct PairedRepair {
    last_exchange: Option<Instant>,
    repair: super::PairedPathRetry,
}

impl PairedRepair {
    pub fn authenticated(&mut self) {
        self.repair.authenticated();
    }

    pub async fn wait_for_path(
        &mut self,
        wake: &mut tokio::sync::watch::Receiver<()>,
        pulses: &mut tokio::sync::watch::Receiver<Instant>,
        flight: &mut RecoveryFlight,
        notified: bool,
    ) -> Result<()> {
        let challenged_window = flight.challenged_window.take();
        let Self {
            last_exchange,
            repair,
        } = self;
        if !notified {
            let failed_at = Instant::now();
            loop {
                tokio::select! {
                    result = wake.changed() => {
                        result.context("paired carrier closed")?;
                        break;
                    }
                    result = pulses.changed() => {
                        result.context("paired pulse subscription ended")?;
                        let fresh = *pulses.borrow_and_update();
                        let allowed = if let Some(guard) = challenged_window {
                            repair.permits_after_flight(failed_at, fresh, guard)
                        } else {
                            repair.permits(failed_at, fresh)
                        };
                        if allowed {
                            break;
                        }
                    }
                }
            }
        }
        if let Some(last) = *last_exchange {
            tokio::time::sleep(
                retry_delay(0).saturating_sub(Instant::now().saturating_duration_since(last)),
            )
            .await;
        }
        let now = Instant::now();
        *last_exchange = Some(now);
        repair.attempted(now);

        Ok(())
    }
}

pub enum Standby<T, U> {
    Retained(T),
    Selected(U),
}

/// A pulse timeout lets a replacement win. It is not a cancellation of a
/// still-pending authenticated control read on the original link.
pub enum Confirmation<'a> {
    Pulse(&'a super::AuthenticatedApplicationPeerV1),
    Deadline(Duration),
}

/// One control request, one candidate and one UDP reader. A fresh selection
/// carries no application grant. Reject authentication errors on the original
/// path even if a replacement is ready. Never restart a completed request.
pub async fn confirm_or_select<T, U>(
    paired: bool,
    mut drain_udp: bool,
    budget: Duration,
    confirmation: Confirmation<'_>,
    check: impl std::future::Future<Output = Result<T>>,
    select: impl std::future::Future<Output = Result<U>>,
    drain: impl std::future::Future<Output = Result<()>>,
) -> Result<Standby<T, U>> {
    let prepare = tokio::time::timeout(budget, select);
    tokio::pin!(check, prepare, drain);
    let mut selection = None;
    let checked = {
        // Timeout borrows the pinned read, so an answer already in flight
        // remains receivable while the replacement is still opening.
        let window = async {
            match confirmation {
                Confirmation::Pulse(peer) => {
                    super::CarrierPulseWatch::confirm(peer, &mut check).await
                }
                Confirmation::Deadline(wait) => tokio::time::timeout(wait, &mut check).await,
            }
        };
        tokio::pin!(window);
        loop {
            tokio::select! {
                biased;
                r = &mut window => break r,
                result = &mut prepare, if paired && selection.is_none() => selection = Some(result),
                res = &mut drain, if drain_udp => { res?; drain_udp = false; }
            }
        }
    };
    let mut pending = match checked {
        Ok(Ok(current)) => return Ok(Standby::Retained(current)),
        Ok(Err(error)) if !paired || !standby_io_loss(&error) => return Err(error),
        Ok(Err(_)) => false,
        Err(_) if !paired => {
            return Err(anyhow::Error::new(NativePathUnavailable).context(IdleCarrierLost))
        }
        Err(_) => true,
    };
    // The original budget continues running. If the replacement already
    // finished, there is no additional wait. Keep polling the same UDP socket.
    while selection.is_none() {
        tokio::select! {
            biased;
            result = &mut check, if pending => match result {
                Ok(current) => {
                    if let Confirmation::Pulse(peer) = confirmation {
                        ensure!(peer.is_current(), "stale carrier confirmation");
                    }
                    return Ok(Standby::Retained(current));
                }
                Err(error) if !standby_io_loss(&error) => return Err(error),
                Err(_) => pending = false,
            },
            result = &mut prepare => selection = Some(result),
            res = &mut drain, if drain_udp => { res?; drain_udp = false; }
        }
    }
    Ok(Standby::Selected(
        selection.unwrap().context(IdleCarrierLost)??,
    ))
}

/// Before the peer has returned a signed invitation, a dead relay scope must
/// not consume a second full native timeout. Leave committed authentication
/// under its original deadline, including its rejection semantics.
pub async fn replacement_invitation<T>(
    select: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(PULSE_INTERVAL * 2, select)
        .await
        .context(IdleCarrierLost)?
}

#[cfg(test)]
mod standby_tests {
    use super::*;
    #[tokio::test]
    async fn failed_auth_never_selects_and_healthy_control_cancels_dial() {
        let rejected = async { Err::<(), _>(anyhow::anyhow!("revoked")) };
        assert!(confirm_or_select(
            true,
            false,
            DEADLINE,
            Confirmation::Deadline(PULSE_INTERVAL),
            rejected,
            async { Ok(()) },
            std::future::pending()
        )
        .await
        .is_err());
        let healthy = async { Ok(7) };
        let result = confirm_or_select(
            true,
            false,
            DEADLINE,
            Confirmation::Deadline(PULSE_INTERVAL),
            healthy,
            async {
                panic!("should not start a replacement");
                #[allow(unreachable_code)]
                Ok(())
            },
            std::future::pending(),
        )
        .await
        .unwrap();
        assert!(matches!(result, Standby::Retained(7)));
    }
    #[tokio::test]
    async fn late_confirmation_keeps_one_read_and_services_udp_until_selection() {
        for revoked in [false, true] {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let mut reads = 0;
            let check = async {
                reads += 1;
                rx.await?;
                ensure!(!revoked, "revoked");
                Ok(7)
            };
            let drain = async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                tx.send(()).unwrap();
                Ok(())
            };
            let result = confirm_or_select(
                true,
                true,
                Duration::from_secs(1),
                Confirmation::Deadline(Duration::ZERO),
                check,
                std::future::pending::<Result<()>>(),
                drain,
            )
            .await;
            assert_eq!(reads, 1);
            if revoked {
                assert!(matches!(result, Err(e) if e.to_string() == "revoked"));
            } else {
                assert!(matches!(result, Ok(Standby::Retained(7))));
            }
        }
    }

    #[tokio::test]
    async fn silent_check_allows_only_paired_replacement() {
        for paired in [true, false] {
            let lost = std::future::pending::<Result<()>>();
            let result = confirm_or_select(
                paired,
                false,
                DEADLINE,
                Confirmation::Deadline(Duration::ZERO),
                lost,
                async { Ok(9) },
                std::future::pending(),
            )
            .await;
            assert_eq!(matches!(result, Ok(Standby::Selected(9))), paired);
        }
    }
}
