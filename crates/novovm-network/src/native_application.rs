//! Opaque off-chain application RPC on an owner's existing authenticated link.
//! No socket, identity, encryption, discovery or transport retry is created here.
pub mod paired;
pub mod recovery;
use crate::{
    novorudp::{
        fragments::{CompletedMessage, FragmentProfile, OutgoingMessage, ReassemblyLimits},
        object_link::{
            NativeApplicationRole, NativeLaneConfig, NativeLinkPoll, NativeObjectLink,
            NativeSendCancellation, NativeSendLimits, NativeSessionValidity,
        },
        object_sender::ObjectSendState,
    },
    product_overlay::{peer_id_from_mldsa65_public_key_v1, MLDSA65_PUBLIC_KEY_BYTES},
    service_concurrency::{ServiceConcurrencyV1, ServiceWorkPermitV1},
};
use anyhow::{ensure, Context, Result};
use futures_util::FutureExt;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

pub mod timing;

#[derive(Debug, thiserror::Error)]
#[error("native application {0}")]
pub(crate) struct DispatchStep(pub(crate) &'static str);

/// Lossless compact representation for the fixed-width fields of a V1
/// device challenge. Never substitute locally cached selector/session data.
pub fn compact_login_challenge(mut value: serde_json::Value) -> Result<serde_json::Value> {
    transform_login_challenge(&mut value, true)?;
    Ok(value)
}

pub fn decode_login_challenge(
    mut value: serde_json::Value,
) -> Result<novovm_protocol::asas_login::LoginChallengeV1> {
    transform_login_challenge(&mut value, false)?;
    Ok(serde_json::from_value(value)?)
}

fn transform_login_challenge(value: &mut serde_json::Value, encode: bool) -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    for (path, len) in [
        ("/selector/genesis", 32),
        ("/selector/application", 32),
        ("/selector/service", 32),
        ("/selector/device", 32),
        ("/session", 16),
        ("/nonce", 32),
    ] {
        let field = value.pointer_mut(path).context("missing challenge field")?;
        if encode {
            let bytes: Vec<u8> = serde_json::from_value(field.take())?;
            ensure!(bytes.len() == len, "challenge field length");
            *field = STANDARD.encode(bytes).into();
        } else {
            let text = field.as_str().context("expected compact challenge")?;
            ensure!(text.len() == len.div_ceil(3) * 4, "challenge encoding size");
            let bytes = STANDARD.decode(text)?;
            ensure!(bytes.len() == len, "challenge field length");
            *field = serde_json::to_value(bytes)?;
        }
    }
    Ok(())
}

/// The authenticated carrier already delivered the catalog. Handoff requires
/// fresh device authorization, the same worker and the reverse-pulse contract.
pub fn native_handoff_receipt(
    login: &serde_json::Value,
    mut capabilities: serde_json::Value,
) -> Result<serde_json::Value> {
    ensure!(
        login["status"] == "authenticated"
            && capabilities.get("ucaLogin") == Some(login)
            && capabilities["workerNodeId"].is_string()
            && capabilities["remoteRouteReady"] == true
            && capabilities["changeStream"] == 1
            && capabilities["nativeIdlePulse"] == 1,
        "unconfirmed native handoff"
    );
    capabilities
        .as_object_mut()
        .context("invalid capabilities")?
        .retain(|k, _| {
            matches!(
                k.as_str(),
                "workerNodeId"
                    | "remoteRouteReady"
                    | "changeStream"
                    | "nativeIdlePulse"
                    | "nativeReversePulse"
                    | "nativeIdlePulseMs"
                    | "ucaLogin"
            )
        });
    Ok(capabilities)
}

/// Control replies on an existing authenticated subscription. The initial
/// subscription and ordinary catalog reads must still return the full result.
pub fn carrier_continuity_receipt(mut caps: serde_json::Value) -> Result<serde_json::Value> {
    ensure!(
        caps["ucaLogin"]["status"] == "authenticated"
            && caps["workerNodeId"].is_string()
            && caps["remoteRouteReady"] == true
            && caps["changeStream"] == 1
            && caps["nativeIdlePulse"] == 1,
        "unconfirmed carrier subscription"
    );
    caps.as_object_mut()
        .context("invalid continuity reply")?
        .retain(|k, _| {
            matches!(
                k.as_str(),
                "workerNodeId"
                    | "remoteRouteReady"
                    | "changeStream"
                    | "ucaLogin"
                    | "privateBinding"
                    | "nativeIdlePulse"
                    | "nativeIdlePulseMs"
            )
        });
    Ok(caps)
}

pub const MAX_WIRE_BYTES: usize = 1_100_000;
pub const MAX_JOBS: usize = 4;
pub const DEADLINE: Duration = Duration::from_secs(35);
// Negotiated only for subscribed UDP clients. A pulse consumes a normal
// authenticated sequence and its ACK, but never invalidates business state.
pub const IDLE_PULSE: u8 = 0x80;
/// Authenticated standby control only. Keep separate from address changes:
/// a renewed locator says nothing about the live UDP session.
pub const REVERSE_PULSE_LOST: u8 = 0x20;
pub const PULSE_INTERVAL: Duration = Duration::from_millis(1500);

// Only during the initial bidirectional trial. Each of its two proof
// rounds can lose one control object. Gaps are legal for pulses, never
// for requests. The object window and its delivery deadline still apply.
const TRIAL_SEQUENCES: u64 = 2 * 2;

fn reverse_pulse_due(sequence: u64, age: Duration, trial: Option<bool>) -> bool {
    if sequence == 0 || age >= PULSE_INTERVAL {
        return true;
    }
    match trial {
        Some(true) if sequence == 1 => true,
        Some(_) if sequence < TRIAL_SEQUENCES => age >= PULSE_INTERVAL / 3,
        _ => false,
    }
}

#[test]
fn pulse_trial_can_repair_missed_confirmation_without_changing_idle_cadence() {
    assert!(reverse_pulse_due(1, Duration::ZERO, Some(true)));
    assert!(!reverse_pulse_due(1, Duration::ZERO, Some(false)));
    assert!(reverse_pulse_due(2, PULSE_INTERVAL / 3, Some(false)));
    assert!(!reverse_pulse_due(2, PULSE_INTERVAL / 3, None));
    assert!(!reverse_pulse_due(
        TRIAL_SEQUENCES,
        PULSE_INTERVAL / 3,
        Some(true)
    ));
    assert!(reverse_pulse_due(TRIAL_SEQUENCES, PULSE_INTERVAL, None));
}

/// A private mapping can expire without a public locator changing. Only an
/// authenticated pulse received *after* the backoff can rearm one exchange.
/// This gate owns no timer and cannot wake an offline or rejected session.
#[derive(Default)]
pub struct PairedPathRetry {
    last: Option<Instant>,
    delay: Duration,
    paced_repair: bool,
}
impl PairedPathRetry {
    /// Only a completed, pinned native handshake proves that a path was
    /// reachable. Neither a STUN response nor a relay pulse resets backoff.
    pub fn authenticated(&mut self) {
        self.delay = Duration::ZERO;
        self.paced_repair = false;
    }

    pub fn attempted(&mut self, now: Instant) {
        self.last = Some(now);
        // A full challenged flight has already occupied a repair interval.
        // Don't charge the next short NAT miss the accumulated penalty of
        // every earlier flight. Consecutive silent misses still back off.
        self.delay = if std::mem::take(&mut self.paced_repair) {
            PULSE_INTERVAL * 2
        } else {
            self.delay
                .saturating_mul(2)
                .clamp(PULSE_INTERVAL * 2, PULSE_INTERVAL * 16)
        };
    }

    pub fn permits(&self, failed_at: Instant, pulse: Instant) -> bool {
        pulse > failed_at
            && self
                .last
                .is_none_or(|at| pulse.saturating_duration_since(at) >= self.delay)
    }

    /// A paired flight that used its entire transport budget has already
    /// occupied the only repair slot. Count that time as pacing for the
    /// next exchange, without resetting exponential backoff for short misses.
    /// The owner must classify the failure as transport-only before calling.
    pub fn permits_after_flight(
        &mut self,
        failed_at: Instant,
        pulse: Instant,
        budget: Duration,
    ) -> bool {
        self.paced_repair = pulse > failed_at
            && self.last.is_some_and(|at| {
                failed_at.saturating_duration_since(at) >= budget.max(PULSE_INTERVAL * 2)
            });
        self.paced_repair || self.permits(failed_at, pulse)
    }
}

#[test]
fn paired_repair_consumes_only_a_fresh_live_pulse_after_backoff() {
    let mut retry = PairedPathRetry::default();
    let start = Instant::now();
    assert!(!retry.permits(start, start));
    assert!(retry.permits(start, start + PULSE_INTERVAL));
    retry.attempted(start);
    assert!(!retry.permits(start, start + PULSE_INTERVAL));
    let second = start + PULSE_INTERVAL * 2;
    assert!(retry.permits(start, second));
    retry.attempted(second);
    assert!(!retry.permits(second, second + PULSE_INTERVAL * 2));
    assert!(retry.permits(second, second + PULSE_INTERVAL * 4));
    // A pulse consumed during a challenged flight cannot cause another dial.
    assert!(!retry.permits(second + PULSE_INTERVAL * 6, second + PULSE_INTERVAL * 5));
    for _ in 0..4 {
        retry.attempted(second);
    }
    let budget = Duration::from_secs(10);
    let end = second + budget;
    assert!(!retry.permits_after_flight(end, end, budget));
    assert!(!retry.permits_after_flight(end - PULSE_INTERVAL, end, budget));
    assert!(retry.permits_after_flight(end, end + PULSE_INTERVAL, budget));
    assert!(!retry.permits(end, end + PULSE_INTERVAL));
    let repair = end + PULSE_INTERVAL;
    retry.attempted(repair);
    assert!(!retry.permits(repair, repair + PULSE_INTERVAL));
    assert!(retry.permits(repair, repair + PULSE_INTERVAL * 2));
    retry.attempted(repair + PULSE_INTERVAL * 2);
    assert!(!retry.permits(repair, repair + PULSE_INTERVAL * 4));
}

/// Only arm after a negotiated, authenticated pulse. Do not infer loss
/// from a local TCP proxy staying open or from an unconfirmed subscription.
#[derive(Default)]
pub struct CarrierPulseWatch {
    armed: bool,
}
impl CarrierPulseWatch {
    /// A pulse gap alone cannot retire a paired session. Drive exactly one
    /// owner-supplied authenticated control read, including any grace period.
    pub async fn confirm<T>(
        peer: &AuthenticatedApplicationPeerV1,
        check: impl std::future::Future<Output = T>,
    ) -> Result<T, tokio::time::error::Elapsed> {
        tokio::pin!(check);
        let first = tokio::time::timeout(PULSE_INTERVAL, &mut check).await;
        if first.is_err() && peer.carrier_pulse_pending() && peer.is_current() {
            tokio::time::timeout(PULSE_INTERVAL, check).await
        } else {
            first
        }
    }

    /// The same authenticated carrier remains subscribed during UDP promotion.
    /// Never retire a healthy native path for a silent standby alone.
    pub fn both_idle(
        &mut self,
        changes: u8,
        carrier: Option<Instant>,
        native: Option<Instant>,
        now: Instant,
    ) -> bool {
        self.expired(changes, carrier, now)
            && native.is_some_and(|at| now.saturating_duration_since(at) >= PULSE_INTERVAL * 2)
    }

    pub fn expired(&mut self, changes: u8, last: Option<Instant>, now: Instant) -> bool {
        self.armed |= changes & IDLE_PULSE != 0;
        self.armed && last.is_some_and(|at| now.saturating_duration_since(at) >= PULSE_INTERVAL * 2)
    }
}

#[test]
fn paired_idle_needs_a_proven_carrier_and_two_silent_paths() {
    let t = Instant::now();
    let mut watch = CarrierPulseWatch::default();
    let now = t + PULSE_INTERVAL * 2;
    assert!(!watch.both_idle(0, Some(t), Some(t), now));
    assert!(!watch.both_idle(IDLE_PULSE, Some(t), Some(now), now));
    assert!(!watch.both_idle(0, Some(now), Some(t), now));
    assert!(!watch.both_idle(0, Some(t), None, now));
    assert!(watch.both_idle(0, Some(t), Some(t), now));
}

#[test]
fn carrier_watch_requires_proven_pulse_and_fresh_input_resets_silence() {
    let t = Instant::now();
    let mut watch = CarrierPulseWatch::default();
    assert!(!watch.expired(1, Some(t), t + PULSE_INTERVAL * 4));
    assert!(!watch.expired(IDLE_PULSE, Some(t), t));
    assert!(!watch.expired(0, Some(t + PULSE_INTERVAL), t + PULSE_INTERVAL * 2));
    assert!(watch.expired(0, Some(t + PULSE_INTERVAL), t + PULSE_INTERVAL * 3));
}
const HEADER: usize = 32;
const REQUEST: &[u8; 8] = b"NVAPP01Q";
const CHANGED: &[u8; 8] = b"NVAPP01N";
// Negotiated UDP-only control. An expiring idle notice must not consume
// the sequence of a reliable change notification (or a business reply).
const PULSE: &[u8; 8] = b"NVAPP01P";
fn accept_idle_sequence(next: &mut u64, arrived: u64) -> bool {
    if !(*next..u64::MAX).contains(&arrived) {
        return false;
    }
    *next = arrived + 1;
    true
}

#[test]
fn expired_idle_is_skippable_without_replaying_changes_or_resetting_dial_budget() {
    let mut next = 0;
    assert!(accept_idle_sequence(&mut next, 0));
    assert!(accept_idle_sequence(&mut next, 2));
    assert!(!accept_idle_sequence(&mut next, 1));
    assert!(!accept_idle_sequence(&mut next, 2));
    assert!(!accept_idle_sequence(&mut next, u64::MAX));
    assert_eq!(next, 3);
    let mut retry = PairedPathRetry::default();
    let now = Instant::now();
    for _ in 0..5 {
        retry.attempted(now);
    }
    assert!(!retry.permits(now, now + PULSE_INTERVAL));
    retry.authenticated();
    assert!(!retry.permits(now, now));
    assert!(retry.permits(now, now + PULSE_INTERVAL));
    retry.attempted(now);
    assert!(!retry.permits(now, now + PULSE_INTERVAL));
}
const RESPONSE: &[u8; 8] = b"NVAPP01S";
const REJECTED: &[u8; 8] = b"NVAPP01E";

/// A response from the bound peer with the matching session and sequence.
/// This never carries the rejection payload and never grants retry permission.
#[derive(Debug, thiserror::Error)]
#[error("application request rejected; inspect original task, no replay")]
pub struct NativeApplicationRejected;

#[derive(Clone)]
pub struct AuthenticatedApplicationPeerV1 {
    selected_path: std::sync::Weak<crate::iroh_transport::IrohPathObserverV1>,
    id: String,
    session: [u8; 16],
    channel_binding: [u8; 32],
    pulse: Arc<std::sync::atomic::AtomicBool>,
    reverse_dial: Arc<std::sync::atomic::AtomicBool>,
    separate_pulses: Arc<std::sync::atomic::AtomicBool>,
    changes: Arc<std::sync::atomic::AtomicU8>,
    recovery: Arc<std::sync::OnceLock<RecoveryNotice>>,
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    nic_owner: (String, bool),
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    nic_grant: Arc<std::sync::OnceLock<(crate::virtual_nic::Pair, Vec<u8>)>>,
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    nic_state: Arc<std::sync::OnceLock<tokio::sync::watch::Sender<Option<bool>>>>,

    source: Option<std::net::SocketAddr>,
    validity: NativeSessionValidity,
}
struct RecoveryNotice {
    changes: std::sync::Weak<std::sync::atomic::AtomicU8>,
    validity: NativeSessionValidity,
    bit: u8,
}

/// Keep a one-shot standby wake across scheduler ticks, but only for the
/// uninterrupted silence in which it arrived. Never carry it across paths.
#[derive(Default)]
pub struct ReversePulseWake(Option<Instant>);

impl ReversePulseWake {
    pub fn observe_notices(&mut self, notices: u8, last: Option<Instant>, now: Instant) -> bool {
        self.corroborated(notices & REVERSE_PULSE_LOST != 0, last, now)
    }

    pub fn corroborated(&mut self, wake: bool, last: Option<Instant>, now: Instant) -> bool {
        if wake {
            self.0 = last;
        }
        if self.0 != last {
            self.0 = None;
        }
        lost_reverse_pulse(&mut self.0, now)
    }
}

#[test]
fn locator_renewal_cannot_report_reverse_loss() {
    let t = Instant::now();
    let mut signal = ReversePulseWake::default();
    let now = t + PULSE_INTERVAL * 2;
    assert!(!signal.observe_notices(0x40 | IDLE_PULSE | 3, Some(t), now));
    assert!(!signal.observe_notices(0, Some(t), now));
    assert!(signal.observe_notices(0x40 | REVERSE_PULSE_LOST, Some(t), now));
    assert!(!signal.observe_notices(0, Some(t), now));
}

#[test]
fn reverse_wake_survives_only_uninterrupted_silence() {
    let t = Instant::now();
    let mut signal = ReversePulseWake::default();
    assert!(!signal.corroborated(true, Some(t), t + PULSE_INTERVAL));
    assert!(signal.corroborated(false, Some(t), t + PULSE_INTERVAL * 2));
    assert!(!signal.corroborated(false, Some(t), t + PULSE_INTERVAL * 3));
    assert!(!signal.corroborated(true, Some(t), t + PULSE_INTERVAL));
    assert!(!signal.corroborated(false, Some(t + PULSE_INTERVAL), t + PULSE_INTERVAL * 4));
}

fn lost_reverse_pulse(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_some_and(|at| now.saturating_duration_since(at) >= PULSE_INTERVAL * 2) {
        // Rearm only on receipt of a newer authenticated reverse pulse.
        *last = None;
        return true;
    }
    false
}

impl AuthenticatedApplicationPeerV1 {
    /// Never retain a carrier after the owning dispatcher has exited.
    pub fn current_carrier_kind(&self) -> Option<&'static str> {
        if self.source.is_some() || !self.is_current() {
            return None;
        }
        self.selected_path.upgrade()?.selected_kind()
    }

    /// Only a locally provisioned, dedicated carrier can request a packet lane.
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn local_nic_configured(&self) -> bool {
        self.source.is_none()
            && self.is_current()
            && crate::virtual_nic::Pair::for_link(&self.nic_owner.0, self.id(), self.nic_owner.1).is_some()
    }

    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn authorize_local_nic(&self, approved: &[u8]) -> Result<()> {
        ensure!(
            self.source.is_none() && self.authenticates_mldsa65_key(approved),
            "invalid NIC carrier identity"
        );
        let pair =
            crate::virtual_nic::Pair::for_link(&self.nic_owner.0, self.id(), self.nic_owner.1).context("missing NIC policy")?;
        self.nic_state
            .get_or_init(|| tokio::sync::watch::channel(None).0);
        ensure!(
            self.nic_grant.set((pair, approved.to_vec())).is_ok(),
            "duplicate NIC grant"
        );
        Ok(())
    }

    /// Only a grant already matched against the two host-managed keys is
    /// optional. A failed key check, missing grant or explicit legacy policy
    /// is never treated as a driver availability failure.
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn managed_nic_granted(&self) -> bool {
        self.is_current() && self.nic_grant.get().is_some_and(|(pair, _)| pair.managed())
    }

    /// Retire the adapter on rejected admission or a revoked application grant.
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn retire_local_nic(&self) {
        if let Some(state) = self.nic_state.get() {
            state.send_replace(Some(false));
        }
    }

    /// Await the socket owner's actual adapter open outside the login queue.
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub async fn local_nic_ready(&self, client: bool) -> Result<()> {
        let mut status = self
            .nic_state
            .get()
            .context("missing NIC grant")?
            .subscribe();
        let opened = *tokio::time::timeout(PULSE_INTERVAL * 2, status.wait_for(Option::is_some))
            .await
            .context("NIC open deadline")??;
        ensure!(opened == Some(true) && self.is_current(), "NIC unavailable");
        let pair = self.nic_grant.get().context("missing NIC pair")?.0;
        tokio::time::timeout(
            PULSE_INTERVAL * 2,
            crate::virtual_nic::probe(pair, client, self.channel_binding()?),
        )
        .await
        .context("NIC roundtrip deadline")??;
        ensure!(
            self.is_current() && *status.borrow() == Some(true),
            "NIC retired"
        );
        Ok(())
    }

    /// Bind a live relay and a newly authenticated UDP lane in the same
    /// direction. This is a channel selector, never a bearer credential.
    /// Both peers must independently possess the same two live bindings.
    pub fn native_continuation(&self, carrier: &Self) -> Result<[u8; 32]> {
        ensure!(
            self.authenticated_udp_source().is_some()
                && carrier.source.is_none()
                && self.id == carrier.id
                && self.session != carrier.session,
            "unrelated continuation channels"
        );
        let mut hash = Sha256::new();
        hash.update(b"NOVOVM/NOVONET/native-continuation/v1\0");
        hash.update(carrier.channel_binding()?);
        hash.update(self.channel_binding()?);
        Ok(hash.finalize().into())
    }

    /// Pair subscriptions only after the service has authorized the same principal.
    /// No request bytes, credentials or private addresses cross this weak link.
    pub fn signal_loss_via(&self, standby: &Self, bit: u8) {
        if self.authenticated_udp_source().is_none()
            || !standby.is_current()
            || standby.source.is_some()
            || self.id != standby.id
            || self.session == standby.session
            || !bit.is_power_of_two()
            || bit == IDLE_PULSE
        {
            return;
        }
        let _ = self.recovery.set(RecoveryNotice {
            changes: Arc::downgrade(&standby.changes),
            validity: standby.validity.clone(),
            bit,
        });
    }

    /// Coalesced invalidation only. Data still requires a fresh authorized read.
    pub fn notify_change(&self, bits: u8) {
        self.changes
            .fetch_or(bits, std::sync::atomic::Ordering::Release);
    }
    /// Opt in only after the authenticated subscription negotiated reverse dialing.
    pub fn enable_reverse_dial(&self) {
        self.reverse_dial
            .store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn enable_separate_udp_pulses(&self) {
        if self.source.is_some() {
            self.separate_pulses
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
    pub fn enable_idle_pulse(&self) {
        self.pulse.store(true, std::sync::atomic::Ordering::Release);
    }
    fn take_changes(&self) -> u8 {
        self.changes.swap(0, std::sync::atomic::Ordering::AcqRel)
    }
    /// Transport observation only. Never take a return address from an application payload.
    pub fn authenticated_udp_source(&self) -> Option<std::net::SocketAddr> {
        self.source.filter(|_| self.is_current())
    }
    pub fn session_id(&self) -> [u8; 16] {
        self.session
    }
    /// The caller already drained changes before starting its confirmation.
    /// Observe, but never consume, the new authenticated subscription pulse.
    pub fn carrier_pulse_pending(&self) -> bool {
        self.source.is_none()
            && self.is_current()
            && self.changes.load(std::sync::atomic::Ordering::Acquire) & IDLE_PULSE != 0
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn is_current(&self) -> bool {
        self.validity.is_current()
    }

    /// Check that the presented public key belongs to this live, authenticated
    /// peer. The application still decides whether to trust this peer for its
    /// particular purpose.
    pub fn authenticates_mldsa65_key(&self, public_key: &[u8]) -> bool {
        self.is_current()
            && public_key.len() == MLDSA65_PUBLIC_KEY_BYTES
            && self.id == peer_id_from_mldsa65_public_key_v1(public_key)
    }

    /// Both sides of the current application lane derive the same value from
    /// the authenticated session, identities and application roles.
    pub fn channel_binding(&self) -> Result<[u8; 32]> {
        ensure!(self.is_current(), "application session retired");
        Ok(self.channel_binding)
    }
}
pub type ApplicationFutureV1 = Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send>>;
pub trait NativeApplicationHandlerV1: Send + Sync {
    /// Extra V8 transport admission for this lane only. Never a mailbox or login grant.
    fn permits_application_carrier(&self, _peer_id: &str) -> bool {
        false
    }
    fn request(&self, peer: AuthenticatedApplicationPeerV1, input: Vec<u8>) -> ApplicationFutureV1;
    /// Coalesced hint after directory acknowledgement. Never supplies a trusted address.
    fn locator_wake(&self) -> Option<Arc<tokio::sync::Notify>> {
        None
    }
    fn closed(&self) {}
}
#[derive(Clone)]
pub struct NativeApplicationRouteV1 {
    pub stream: u64,
    pub domain: [u8; 32],
    pub handler: Arc<dyn NativeApplicationHandlerV1>,
}
/// Partitions the existing transport reservation; never adds another allowance.
pub fn lane(stream: u64, domain: [u8; 32], bytes: usize) -> Result<NativeLaneConfig> {
    ensure!(
        bytes >= MAX_WIRE_BYTES,
        "native application transport budget"
    );
    let messages = (bytes / MAX_WIRE_BYTES).min(MAX_JOBS);
    Ok(NativeLaneConfig {
        stream,
        domain,
        receive: ReassemblyLimits {
            max_message_bytes: MAX_WIRE_BYTES,
            messages,
            bytes,
            peer_messages: 1,
            peer_bytes: MAX_WIRE_BYTES,
            ttl: DEADLINE,
        },
        send: NativeSendLimits {
            messages,
            bytes,
            peer_messages: 1,
            peer_bytes: MAX_WIRE_BYTES,
        },
    })
}
/// Dedicated ASAS carriers can partition their existing allocation for
/// virtual IPv4 packets. Shared public UDP listeners never accept this lane.
pub(crate) fn dedicated_lanes(
    stream: u64,
    domain: [u8; 32],
    bytes: usize,
) -> Result<Vec<NativeLaneConfig>> {
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    if stream == u64::from_be_bytes(*b"NVASAS01") {
        let reserve = crate::virtual_nic::reservation(bytes)?;
        return Ok(vec![
            lane(stream, domain, bytes - reserve)?,
            crate::virtual_nic::lane(reserve, DEADLINE)?,
        ]);
    }
    Ok(vec![lane(stream, domain, bytes)?])
}

fn encode(
    kind: &[u8; 8],
    session: [u8; 16],
    sequence: u64,
    payload: &[u8],
    domain: [u8; 32],
) -> Result<Arc<OutgoingMessage>> {
    ensure!(
        payload.len() <= MAX_WIRE_BYTES - HEADER,
        "native application payload bound"
    );
    let mut bytes = Vec::with_capacity(HEADER + payload.len());
    bytes.extend_from_slice(kind);
    bytes.extend_from_slice(&session);
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend_from_slice(payload);
    Ok(Arc::new(OutgoingMessage::with_profile(
        domain,
        bytes,
        MAX_WIRE_BYTES,
        FragmentProfile::NativeUdpV2,
    )?))
}
fn decode(body: CompletedMessage, session: [u8; 16], sequence: u64) -> Result<([u8; 8], Vec<u8>)> {
    let size = body.chunks.iter().try_fold(0usize, |sum, c| {
        sum.checked_add(c.len())
            .context("application size overflow")
    })?;
    ensure!(
        (HEADER..=MAX_WIRE_BYTES).contains(&size),
        "native application frame bound"
    );
    let bytes: Vec<u8> = body.chunks.into_iter().flatten().collect();
    ensure!(
        bytes[8..24] == session && bytes[24..32] == sequence.to_le_bytes(),
        "native application session/sequence mismatch"
    );
    Ok((bytes[..8].try_into()?, bytes[HEADER..].to_vec()))
}
struct Binding {
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    nic: Option<crate::virtual_nic::Adapter>,
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    nic_attempted: bool,
    peer: AuthenticatedApplicationPeerV1,
    session: [u8; 16],
    last_notice: Instant,
    reverse_sequence: u64,
    pulse_sequence: u64,
    last_reverse: Option<Instant>,
    reverse_attempted: bool,
    change_sequence: u64,
    next: u64,
    busy: bool,
}
impl Binding {
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    fn poll_nic(
        &mut self,
        link: &mut NativeObjectLink,
        role: NativeApplicationRole,
        now: Instant,
    ) -> bool {
        let Some((pair, key)) = self.peer.nic_grant.get() else {
            return false;
        };
        if self
            .peer
            .nic_state
            .get()
            .is_some_and(|state| *state.borrow() == Some(false))
        {
            return self.nic.take().is_some();
        }
        if !self.nic_attempted {
            self.nic_attempted = true;
            self.nic = crate::virtual_nic::Adapter::open(link, &self.peer, role, *pair, key).ok();
            if let Some(state) = self.peer.nic_state.get() {
                state.send_if_modified(|value| {
                    if value.is_some() {
                        return false;
                    }
                    *value = Some(self.nic.is_some());
                    true
                });
            }
            if self.nic.is_none() {
                timing::record("application", format_args!("virtual-interface-unavailable"));
            }
        }
        let Some(nic) = self.nic.as_mut() else {
            return false;
        };
        match nic.progress(link, now, 32, key) {
            Ok(progress) => progress,
            Err(_) => {
                self.nic.take();
                if let Some(state) = self.peer.nic_state.get() {
                    state.send_replace(Some(false));
                }
                timing::record("application", format_args!("virtual-interface-retired"));
                false
            }
        }
    }

    fn attach(
        link: &mut NativeObjectLink,
        peer: usize,
        stream: u64,
        domain: [u8; 32],
        role: NativeApplicationRole,
    ) -> Result<Self> {
        let session = link.claim_application_session(peer, stream, domain, role)?;
        let remote = link.peer_id(peer)?.to_owned();
        let local = peer_id_from_mldsa65_public_key_v1(link.local_identity());
        let (client, service) = match role {
            NativeApplicationRole::Client => (&local, &remote),
            NativeApplicationRole::Service => (&remote, &local),
        };
        let mut binding = Sha256::new();
        binding.update(b"NOVOVM/NOVONET/native-application-channel/v1\0");
        binding.update(session);
        binding.update(stream.to_be_bytes());
        binding.update(domain);
        binding.update(client.as_bytes());
        binding.update([0]);
        binding.update(service.as_bytes());
        Ok(Self {
            #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
            nic: None,
            #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
            nic_attempted: false,
            peer: AuthenticatedApplicationPeerV1 {
                selected_path: Default::default(),
                id: remote,
                #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                nic_owner: (local, role == NativeApplicationRole::Client),
                session,
                channel_binding: binding.finalize().into(),
                pulse: Arc::default(),
                reverse_dial: Arc::default(),
                separate_pulses: Arc::default(),
                changes: Arc::default(),
                recovery: Arc::default(),
                #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                nic_grant: Arc::default(),
                #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                nic_state: Arc::default(),
                source: match link.peer_route(peer)? {
                    crate::novorudp::carrier::NativeRoute::Udp(addr) => Some(addr),
                    _ => None,
                },
                validity: link.session_validity(peer)?,
            },
            session,
            last_notice: Instant::now(),
            reverse_sequence: 0,
            pulse_sequence: 0,
            last_reverse: None,
            reverse_attempted: false,
            change_sequence: 0,
            next: 0,
            busy: false,
        })
    }
}
struct Job {
    peer: usize,
    sequence: u64,
    session: [u8; 16],
    validity: NativeSessionValidity,
    deadline: Instant,
    future: Option<ApplicationFutureV1>,
    reply: Option<Arc<OutgoingMessage>>,
    permit: Option<ServiceWorkPermitV1>,
}
pub struct NativeApplicationDispatcherV1 {
    path_observer: Option<Arc<crate::iroh_transport::IrohPathObserverV1>>,
    route: NativeApplicationRouteV1,
    closes_route: bool,
    bindings: BTreeMap<usize, Binding>,
    jobs: Vec<Job>,
    admission_blocked: bool,
}
impl Drop for NativeApplicationDispatcherV1 {
    fn drop(&mut self) {
        if self.closes_route {
            self.route.handler.closed();
        }
    }
}
impl NativeApplicationDispatcherV1 {
    pub fn new(route: NativeApplicationRouteV1) -> Self {
        Self {
            route,
            path_observer: None,
            closes_route: true,
            bindings: BTreeMap::new(),
            jobs: Vec::new(),
            admission_blocked: false,
        }
    }
    pub(crate) fn with_path_observer(
        mut self,
        observer: Option<crate::iroh_transport::IrohPathObserverV1>,
    ) -> Self {
        self.path_observer = observer.map(Arc::new);
        self
    }
    pub(crate) fn borrowed(route: NativeApplicationRouteV1) -> Self {
        let mut dispatcher = Self::new(route);
        dispatcher.closes_route = false;
        dispatcher
    }
    pub(crate) fn locator_wake(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.route.handler.locator_wake()
    }
    pub(crate) fn share_route(&mut self) -> NativeApplicationRouteV1 {
        self.closes_route = false;
        self.route.clone()
    }
    pub fn protected_peers(&self) -> impl Iterator<Item = usize> + '_ {
        self.jobs.iter().map(|job| job.peer)
    }
    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }
    /// Bounded cooperative work, polled by the original socket owner. No await
    /// on application execution can block handshake/ACK/mailbox progress.
    pub fn poll(
        &mut self,
        link: &mut NativeObjectLink,
        now: Instant,
        controller: Option<&Arc<ServiceConcurrencyV1>>,
    ) -> Result<bool> {
        self.poll_with_admission(link, now, controller, || Ok(()))
    }

    /// Charge a valid application request against its enclosing session's
    /// allowance before handing the payload to the application.
    pub(crate) fn poll_with_admission(
        &mut self,
        link: &mut NativeObjectLink,
        now: Instant,
        controller: Option<&Arc<ServiceConcurrencyV1>>,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        self.bindings.retain(|_, b| b.peer.is_current());
        let mut progress = false;
        #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
        if self.route.stream == u64::from_be_bytes(*b"NVASAS01") {
            for binding in self.bindings.values_mut() {
                progress |= binding.poll_nic(link, NativeApplicationRole::Service, now);
            }
        }
        let mut index = 0;
        while index < self.jobs.len() {
            let job = &mut self.jobs[index];
            if !job.validity.is_current() || now >= job.deadline {
                // Keep a live binding busy after an ambiguous timeout. Only a
                // newly authenticated session can reclaim it; never replay.
                self.jobs.swap_remove(index);
                continue;
            }
            if let Some(future) = &mut job.future {
                if let Some(result) = future.as_mut().now_or_never() {
                    let payload = result.ok().filter(|v| v.len() <= MAX_WIRE_BYTES - HEADER);
                    job.reply = Some(encode(
                        if payload.is_some() {
                            RESPONSE
                        } else {
                            REJECTED
                        },
                        job.session,
                        job.sequence,
                        payload.as_deref().unwrap_or_default(),
                        self.route.domain,
                    )?);
                    job.future = None;
                    if let Some(permit) = &mut job.permit {
                        permit.completed();
                    }
                    progress = true;
                }
            }
            if let Some(reply) = &job.reply {
                if link
                    .try_send_until(job.peer, self.route.stream, reply, now, job.deadline)
                    .context(DispatchStep("reply"))?
                {
                    if let Some(binding) = self.bindings.get_mut(&job.peer) {
                        if job.sequence == 0 && binding.peer.authenticated_udp_source().is_some() {
                            timing::record(
                                "application",
                                format_args!("udp-first-reply-queued bytes={}", reply.byte_len()),
                            );
                        }
                        binding.busy = false;
                    }
                    self.jobs.swap_remove(index);
                    progress = true;
                    continue;
                }
            }
            index += 1;
        }
        for (&index, binding) in &mut self.bindings {
            if !binding.peer.is_current() {
                continue;
            }
            let pulse_enabled = binding
                .peer
                .pulse
                .load(std::sync::atomic::Ordering::Acquire);
            // Give the server one head start half a pulse before corroboration.
            // A failed dial never counts as liveness; only fresh authenticated
            // reverse input can rearm. No standby or directory is required.
            if !binding.busy
                && !binding.reverse_attempted
                && binding
                    .peer
                    .reverse_dial
                    .load(std::sync::atomic::Ordering::Acquire)
                && binding.last_reverse.is_some_and(|at| {
                    now.saturating_duration_since(at) >= PULSE_INTERVAL + PULSE_INTERVAL / 2
                })
                && link.peer_last_authenticated(index).is_some_and(|t| {
                    let age = now.saturating_duration_since(t);
                    age >= PULSE_INTERVAL && age < DEADLINE
                })
            {
                binding.reverse_attempted = true;
                if link.reverse_application(index, None, now).is_ok() {
                    timing::record("application", format_args!("reverse-dial-started"));
                }
            }
            if !binding.busy && lost_reverse_pulse(&mut binding.last_reverse, now) {
                if let Some(target) = binding
                    .peer
                    .recovery
                    .get()
                    .filter(|t| t.validity.is_current())
                {
                    if let Some(changes) = target.changes.upgrade() {
                        changes.fetch_or(target.bit, std::sync::atomic::Ordering::Release);
                    }
                }
            }
            // Hold business invalidations until the reply. Control pulses
            // have a separate sequence and must not wait for a worker.
            let mut bits = if binding.busy {
                0
            } else {
                binding.peer.take_changes()
            };
            if bits == 0
                && pulse_enabled
                && now.saturating_duration_since(binding.last_notice) >= PULSE_INTERVAL
                && link.peer_last_authenticated(index).is_some_and(|last| {
                    // A reverse ACK proves inbound liveness, not that the
                    // subscriber received our most recent forward notice.
                    now.saturating_duration_since(last) < DEADLINE
                })
            {
                bits = IDLE_PULSE;
            }
            if bits == 0 {
                continue;
            }
            let idle = pulse_enabled
                && bits == IDLE_PULSE
                && binding
                    .peer
                    .separate_pulses
                    .load(std::sync::atomic::Ordering::Acquire);
            let (kind, sequence, ttl) = if idle {
                (PULSE, &mut binding.pulse_sequence, PULSE_INTERVAL)
            } else {
                (CHANGED, &mut binding.change_sequence, DEADLINE)
            };
            let notice = encode(kind, binding.session, *sequence, &[bits], self.route.domain)?;
            if link
                .try_send_until(index, self.route.stream, &notice, now, now + ttl)
                .context(DispatchStep("notice"))?
            {
                binding.last_notice = now;
                *sequence = sequence
                    .checked_add(1)
                    .context("change sequence exhausted")?;
                progress = true;
            } else if !idle {
                binding.peer.notify_change(bits);
            }
        }
        if self.jobs.len() >= MAX_JOBS {
            return Ok(progress);
        }
        let pending = link.pending_messages(self.route.stream)?;
        if pending == 0 {
            self.admission_blocked = false;
            return Ok(progress);
        }
        let permit = controller.map(|c| c.try_acquire_ready_work(MAX_WIRE_BYTES * 2));
        if permit.as_ref().is_some_and(Option::is_none) {
            if !self.admission_blocked {
                timing::record("application", format_args!("work-backpressure"));
                self.admission_blocked = true;
            }
            return Ok(progress);
        }
        self.admission_blocked = false;
        let (body, hashing) = match link.poll_complete_with_progress(self.route.stream, now, 32) {
            // The reassembler removes a failed object before reporting a bad
            // digest. No handler, ACK of completion or sequence advance for it.
            Err(_) if link.pending_messages(self.route.stream)? < pending => {
                timing::record("application", format_args!("discarded-invalid-object"));
                return Ok(true);
            }
            result => result.context(DispatchStep("reassembly"))?,
        };
        progress |= hashing;
        let Some(body) = body else {
            return Ok(progress);
        };
        let peer = link
            .peer_indices()
            .find(|&p| link.peer_id(p).is_ok_and(|id| id == body.peer))
            .context("unknown application peer")?;
        if let std::collections::btree_map::Entry::Vacant(entry) = self.bindings.entry(peer) {
            let mut binding = Binding::attach(
                link,
                peer,
                self.route.stream,
                self.route.domain,
                NativeApplicationRole::Service,
            )
            .context(DispatchStep("attach"))?;
            if binding.peer.authenticated_udp_source().is_some() {
                timing::record("application", format_args!("udp-session-attached"));
            }
            if let Some(observer) = self.path_observer.as_ref() {
                binding.peer.selected_path = Arc::downgrade(observer);
            }
            entry.insert(binding);
        }
        let binding = self
            .bindings
            .get_mut(&peer)
            .expect("attached application peer");
        // Reverse pulses are control notices, never application requests. They
        // have their own sequence so a busy worker cannot consume a request ID.
        if body
            .chunks
            .iter()
            .flatten()
            .take(8)
            .copied()
            .eq(CHANGED.iter().copied())
        {
            // Enqueued probes can expire before delivery. Only this stateless
            // control signal may skip gaps, never repeat or move backwards.
            let mut sequence = [0; 8];
            for (byte, value) in sequence
                .iter_mut()
                .zip(body.chunks.iter().flatten().skip(24))
            {
                *byte = *value;
            }
            let sequence = u64::from_le_bytes(sequence);
            if binding.peer.authenticated_udp_source().is_some()
                && binding
                    .peer
                    .pulse
                    .load(std::sync::atomic::Ordering::Acquire)
                && decode(body, binding.session, sequence)
                    .is_ok_and(|(kind, data)| &kind == CHANGED && data == [IDLE_PULSE])
                && accept_idle_sequence(&mut binding.reverse_sequence, sequence)
            {
                binding.last_reverse = Some(now);
                binding.reverse_attempted = false;
                // A repair may follow a lost pulse or ACK. Only a new,
                // authenticated sequence can elicit a prompt trial response.
                if sequence < TRIAL_SEQUENCES
                    || now.saturating_duration_since(binding.last_notice) >= PULSE_INTERVAL
                {
                    binding.peer.notify_change(IDLE_PULSE);
                }
            }
            return Ok(true);
        }
        if binding.busy {
            return Ok(true);
        }
        let Ok((kind, payload)) = decode(body, binding.session, binding.next) else {
            timing::record("application", format_args!("session-or-sequence-rejected"));
            binding.busy = true;
            return Ok(true);
        };
        if &kind != REQUEST {
            binding.busy = true;
            return Ok(true);
        }
        admit()?;
        let sequence = binding.next;
        binding.next = binding
            .next
            .checked_add(1)
            .context("application sequence exhausted")?;
        binding.busy = true;
        self.jobs.push(Job {
            peer,
            sequence,
            session: binding.session,
            validity: binding.peer.validity.clone(),
            deadline: now + DEADLINE,
            future: Some(self.route.handler.request(binding.peer.clone(), payload)),
            reply: None,
            permit: permit.flatten(),
        });
        Ok(true)
    }
}
struct ClientPending {
    sequence: u64,
    body: Arc<OutgoingMessage>,
    deadline: Instant,
    sent: bool,
    cancel: NativeSendCancellation,
}
impl Drop for ClientPending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
/// This adapter borrows B's existing link. Its owner still performs network IO.
pub struct NativeApplicationClientV1 {
    binding: Binding,
    peer: usize,
    stream: u64,
    domain: [u8; 32],
    pending: Option<ClientPending>,
    failed: bool,
}

/// Evidence for one subscribed candidate only. Never count local enqueue,
/// an unrelated ACK, or a notification from before the trial as connectivity.
pub struct NativePulseTrial {
    session: [u8; 16],
    notice: u64,
    pending: Option<Arc<OutgoingMessage>>,
    acknowledged: Option<Instant>,
    previous: Option<Instant>,
    recovering: bool,
}

impl NativePulseTrial {
    fn observe(&mut self, report: &NativeLinkPoll, notice: u64, now: Instant) -> bool {
        if let Some(pending) = &self.pending {
            if let Some(done) = report
                .completed
                .iter()
                .find(|c| Arc::ptr_eq(&c.body, pending))
            {
                self.pending = None;
                self.acknowledged = (done.state == ObjectSendState::Delivered).then_some(now);
                if self.acknowledged.is_none() {
                    self.previous = None;
                    self.recovering = true;
                    self.notice = notice;
                }
            }
        }
        // A later send is not evidence that the previous ACK expired.
        // Pair one fresh delivery with one authenticated forward advance.
        if self
            .acknowledged
            .is_some_and(|at| now.saturating_duration_since(at) >= PULSE_INTERVAL)
        {
            self.acknowledged = None;
        }
        if self.acknowledged.is_none() || notice <= self.notice {
            return false;
        }
        self.acknowledged = None;
        self.notice = notice;
        let previous = self.previous.replace(now);
        !self.recovering
            || previous.is_some_and(|at| now.saturating_duration_since(at) < PULSE_INTERVAL * 2)
    }
}

impl NativeApplicationClientV1 {
    pub fn attach(
        link: &mut NativeObjectLink,
        peer: usize,
        stream: u64,
        domain: [u8; 32],
    ) -> Result<Self> {
        Ok(Self {
            binding: Binding::attach(link, peer, stream, domain, NativeApplicationRole::Client)?,
            peer,
            stream,
            domain,
            pending: None,
            failed: false,
        })
    }

    /// The remote identity established by the retained application session.
    pub fn authenticated_peer(&self) -> Result<&AuthenticatedApplicationPeerV1> {
        ensure!(
            !self.failed && self.binding.peer.is_current(),
            "application session retired"
        );
        Ok(&self.binding.peer)
    }

    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn open_local_nic(&mut self, link: &mut NativeObjectLink, key: &[u8]) -> Result<()> {
        ensure!(
            self.stream == u64::from_be_bytes(*b"NVASAS01"),
            "invalid NIC stream"
        );
        self.authenticated_peer()?.authorize_local_nic(key)?;
        self.binding
            .poll_nic(link, NativeApplicationRole::Client, Instant::now());
        ensure!(self.binding.nic.is_some(), "local NIC unavailable");
        Ok(())
    }

    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn try_managed_nic(&mut self, link: &mut NativeObjectLink, key: &[u8]) -> Result<bool> {
        let first = self.authenticated_peer()?.nic_grant.get().is_none();
        match self.open_local_nic(link, key) {
            Ok(()) => Ok(true),
            Err(_) if first && self.binding.peer.managed_nic_granted() && self.binding.nic_attempted
                && self.binding.nic.is_none() => {
                self.binding.peer.retire_local_nic();
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Arm a passive responder only for the original authenticated peer.
    /// No peer address or unverified key can be supplied by the caller.
    pub fn listen_reverse(
        &self,
        link: &mut NativeObjectLink,
        identity: &crate::product_overlay::TransportIdentity,
        now: Instant,
    ) -> Result<()> {
        ensure!(
            self.pending.is_none()
                && self.peer == 0
                && link.peer_count() == 1
                && self
                    .authenticated_peer()?
                    .authenticated_udp_source()
                    .is_some()
                && self
                    .binding
                    .peer
                    .pulse
                    .load(std::sync::atomic::Ordering::Acquire)
                && link.session_id(0) == Some(self.binding.session),
            "reverse listener not idle"
        );
        link.reverse_application(0, Some(identity), now)
    }

    /// A fresh Finished permits login only. Never inherit business permissions.
    pub fn take_reverse(&mut self, link: &mut NativeObjectLink, now: Instant) -> Result<bool> {
        ensure!(
            !self.failed
                && self.pending.is_none()
                && self.peer == 0
                && link.peer_count() == 1
                && self.binding.peer.is_current()
                && link.session_id(0) == Some(self.binding.session),
            "reverse handoff not idle"
        );
        if !link.finish_reverse_application(now)? {
            return Ok(false);
        }
        *self = Self::attach(link, 0, self.stream, self.domain)?;
        Ok(true)
    }

    /// Reopen a quiet UDP return path without resending any business frame.
    /// Only inbound authenticated traffic advances the owner's liveness clock.
    pub fn probe_idle_subscription(
        &mut self,
        link: &mut NativeObjectLink,
        now: Instant,
    ) -> Result<()> {
        self.send_pulse(link, now, None).map(|_| ())
    }

    pub fn begin_pulse_trial(&self, recovering: bool) -> Result<NativePulseTrial> {
        ensure!(
            self.pending.is_none()
                && self
                    .authenticated_peer()?
                    .authenticated_udp_source()
                    .is_some()
                && self
                    .binding
                    .peer
                    .pulse
                    .load(std::sync::atomic::Ordering::Acquire),
            "native trial requires an idle negotiated subscription"
        );
        Ok(NativePulseTrial {
            session: self.binding.session,
            notice: self
                .binding
                .change_sequence
                .saturating_add(self.binding.pulse_sequence),
            pending: None,
            acknowledged: None,
            previous: None,
            recovering,
        })
    }

    /// Call after poll_subscribed. Its validated sequence advances independently
    /// of outbound delivery. Leave real change bits queued for the owner.
    pub fn poll_pulse_trial(
        &mut self,
        link: &mut NativeObjectLink,
        trial: &mut NativePulseTrial,
        report: &NativeLinkPoll,
        now: Instant,
    ) -> Result<bool> {
        ensure!(
            self.pending.is_none()
                && self.authenticated_peer()?.session_id() == trial.session
                && link.application_session_id(self.peer) == Some(trial.session),
            "native trial retired"
        );
        let notices = self
            .binding
            .change_sequence
            .saturating_add(self.binding.pulse_sequence);
        if trial.observe(report, notices, now) {
            return Ok(true);
        }
        if trial.pending.is_none() {
            if let Some(sent) = self.send_pulse(link, now, Some(trial.previous.is_some()))? {
                trial.pending = Some(sent);
            }
        }
        Ok(false)
    }

    fn send_pulse(
        &mut self,
        link: &mut NativeObjectLink,
        now: Instant,
        trial: Option<bool>,
    ) -> Result<Option<Arc<OutgoingMessage>>> {
        let binding = &mut self.binding;
        if self.failed || !binding.peer.is_current()
            || !binding.peer.pulse.load(std::sync::atomic::Ordering::Acquire)
            || binding.peer.authenticated_udp_source().is_none()
            || !reverse_pulse_due(binding.reverse_sequence, now.saturating_duration_since(binding.last_notice), trial)
            // ACKs and inbound notices do not prove the reverse pulse arrived.
            // Pace independently, but never revive an expired peer.
            || !link.peer_last_authenticated(self.peer).is_some_and(|last|
                now.saturating_duration_since(last) < DEADLINE)
        {
            return Ok(None);
        }
        let notice = encode(
            CHANGED,
            binding.session,
            binding.reverse_sequence,
            &[IDLE_PULSE],
            self.domain,
        )?;
        if link.try_send_until(self.peer, self.stream, &notice, now, now + PULSE_INTERVAL)? {
            binding.last_notice = now;
            binding.reverse_sequence = binding
                .reverse_sequence
                .checked_add(1)
                .context("reverse pulse sequence exhausted")?;
            return Ok(Some(notice));
        }
        Ok(None)
    }

    pub fn begin(&mut self, payload: &[u8], now: Instant) -> Result<()> {
        ensure!(
            !self.failed && self.binding.peer.is_current() && self.pending.is_none(),
            "application client busy or requires recovery"
        );
        let sequence = self.binding.next;
        let body = encode(
            REQUEST,
            self.binding.session,
            sequence,
            payload,
            self.domain,
        )?;
        self.binding.next = sequence
            .checked_add(1)
            .context("application sequence exhausted")?;
        self.pending = Some(ClientPending {
            sequence,
            body,
            deadline: now + DEADLINE,
            sent: false,
            cancel: NativeSendCancellation::default(),
        });
        Ok(())
    }
    /// Multi-peer owners call progress, demultiplex their completed lane by
    /// authenticated peer, then call receive on the matching adapter.
    pub fn progress(&mut self, link: &mut NativeObjectLink, now: Instant) -> Result<()> {
        let result = self.progress_inner(link, now);
        if result.is_err() {
            self.failed = true;
            self.pending.take();
        }
        result
    }
    fn progress_inner(&mut self, link: &mut NativeObjectLink, now: Instant) -> Result<()> {
        ensure!(
            !self.failed && self.binding.peer.is_current(),
            "application session retired; inspect original task"
        );
        let Some(pending) = &mut self.pending else {
            return Ok(());
        };
        ensure!(
            now < pending.deadline,
            "application deadline; outcome unknown, no replay"
        );
        if !pending.sent {
            pending.sent = link.try_send_cancellable_until(
                self.peer,
                self.stream,
                &pending.body,
                now,
                pending.deadline,
                &pending.cancel,
            )?;
        }
        Ok(())
    }
    /// Only consumers negotiating notifications use this single-peer adapter.
    pub fn poll_subscribed(
        &mut self,
        link: &mut NativeObjectLink,
        now: Instant,
    ) -> Result<Option<Vec<u8>>> {
        ensure!(link.peer_count() == 1, "application peer count");
        self.progress(link, now)?;
        #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
        if self.stream == u64::from_be_bytes(*b"NVASAS01") {
            self.binding
                .poll_nic(link, NativeApplicationRole::Client, now);
        }
        let Some(body) = link.poll_complete(self.stream, now, 32)? else {
            return Ok(None);
        };
        if self
            .binding
            .peer
            .separate_pulses
            .load(std::sync::atomic::Ordering::Acquire)
            && body
                .chunks
                .iter()
                .flatten()
                .take(8)
                .copied()
                .eq(PULSE.iter().copied())
        {
            ensure!(
                body.peer == self.binding.peer.id
                    && link.application_session_id(self.peer) == Some(self.binding.session),
                "pulse peer mismatch"
            );
            let mut seq = [0; 8];
            for (byte, value) in seq.iter_mut().zip(body.chunks.iter().flatten().skip(24)) {
                *byte = *value;
            }
            let seq = u64::from_le_bytes(seq);
            let (kind, payload) = decode(body, self.binding.session, seq)?;
            ensure!(
                &kind == PULSE && payload == [IDLE_PULSE],
                "invalid idle pulse"
            );
            if accept_idle_sequence(&mut self.binding.pulse_sequence, seq) {
                self.binding.peer.notify_change(IDLE_PULSE);
            }
            return Ok(None);
        }
        if !body
            .chunks
            .iter()
            .flatten()
            .take(8)
            .copied()
            .eq(CHANGED.iter().copied())
        {
            return self.receive(link, body, now).map(Some);
        }
        ensure!(
            body.peer == self.binding.peer.id
                && link.application_session_id(self.peer) == Some(self.binding.session),
            "notification peer mismatch"
        );
        let (_, payload) = decode(body, self.binding.session, self.binding.change_sequence)?;
        ensure!(
            payload.len() == 1 && payload[0] != 0,
            "invalid notification"
        );
        self.binding.change_sequence = self
            .binding
            .change_sequence
            .checked_add(1)
            .context("change sequence exhausted")?;
        self.binding.peer.notify_change(payload[0]);
        Ok(None)
    }
    pub fn take_changes(&self) -> u8 {
        self.binding.peer.take_changes()
    }
    /// Convenience only for a single-peer link; never consumes another peer's response.
    pub fn poll(&mut self, link: &mut NativeObjectLink, now: Instant) -> Result<Option<Vec<u8>>> {
        ensure!(
            link.peer_count() == 1,
            "multi-peer owner must demultiplex application responses"
        );
        self.progress(link, now)?;
        if self.pending.is_none() {
            return Ok(None);
        }
        let Some(body) = link.poll_complete(self.stream, now, 32)? else {
            return Ok(None);
        };
        self.receive(link, body, now).map(Some)
    }
    pub fn receive(
        &mut self,
        link: &NativeObjectLink,
        body: CompletedMessage,
        now: Instant,
    ) -> Result<Vec<u8>> {
        let result = self.receive_inner(link, body, now);
        if result.is_err() {
            self.failed = true;
            self.pending.take();
        }
        result
    }
    fn receive_inner(
        &mut self,
        link: &NativeObjectLink,
        body: CompletedMessage,
        now: Instant,
    ) -> Result<Vec<u8>> {
        ensure!(
            !self.failed
                && self.binding.peer.is_current()
                && link.application_session_id(self.peer) == Some(self.binding.session)
                && link.peer_id(self.peer)? == self.binding.peer.id,
            "application response session retired"
        );
        let pending = self
            .pending
            .as_ref()
            .context("unsolicited application response")?;
        ensure!(
            pending.sent && now < pending.deadline,
            "late or unsent application response"
        );
        ensure!(
            body.peer == self.binding.peer.id,
            "application response peer mismatch"
        );
        let (kind, payload) = decode(body, self.binding.session, pending.sequence)?;
        if &kind == REJECTED {
            return Err(NativeApplicationRejected.into());
        }
        ensure!(&kind == RESPONSE, "unexpected application response kind");
        self.pending.take();
        Ok(payload)
    }
}

#[cfg(test)]
#[path = "native_application_tests.rs"]
mod tests;
