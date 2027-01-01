//! Nonblocking native carrier lifecycle around the existing overlay handshake.
//! One bounded attempt per configured peer. No per-object handshake, background
//! thread, registry or license. The caller retains its replay cache across retry
//! attempts. Healthy channels are owned separately and never expire with this
//! startup handshake. Reconnection is an explicit lifecycle operation.

use super::carrier::{NativeDatagramIo, NativeRoute};
use super::datagram::{NativeUdpSession, MAX_DATAGRAM_BYTES};
use super::handshake_continuation;
use super::wire_budget::{try_send_datagram, NativeWireBudget};
use crate::product_overlay::TransportIdentity;
use crate::product_overlay::{
    handshake_wire::{self, HandshakeMessage},
    *,
};
use anyhow::{ensure, Context, Result};
use std::{
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};
mod finished;

pub struct NativeHandshake {
    identity: TransportIdentity,
    remote_peer: String,
    remote: NativeRoute,
    initiator: Option<NodeHandshakeInitiatorV1>,
    is_initiator: bool,
    cached_offer: Option<Vec<u8>>,
    cached_response: Option<Vec<u8>>,
    outgoing: Option<Vec<u8>>,
    continuation: Option<handshake_continuation::Sender>,
    pub(super) witness_pacing: Option<handshake_continuation::WitnessPacing>,
    retired_continuation: Option<(handshake_continuation::Sender, Instant)>,
    next_send: Instant,
    deadline: Instant,
    ttl_ms: u64,
    retry: Duration,
    reverse_init_retry: u8,
    finished_retry: u8,
    pending_finished: Option<finished::Pending>,
    cached_finished: Option<Vec<u8>>,
    ready: bool,
    awaiting_peer_data: Option<[u8; 16]>,
    session: Option<NativeUdpSession>,
}

// Once the signed peer transcript has been checked, a lost small control
// datagram must not consume the entire residual budget one fixed RTO at
// a time. Redistribute existing sends; no extra slot or deadline extension.
fn control_retry(step: &mut u8, now: Instant, deadline: Instant, retry: Duration) -> Instant {
    const QUARTERS: [u32; 6] = [1, 2, 3, 4, 6, 8];
    if *step == 0 {
        let slots = deadline.saturating_duration_since(now).as_nanos() / retry.as_nanos();
        if slots < QUARTERS.len() as u128 || retry < Duration::from_millis(4) {
            *step = QUARTERS.len() as u8;
        }
    }
    let Some(&quarters) = QUARTERS.get(*step as usize) else {
        return now + retry;
    };
    *step += 1;
    let nanos = (retry.as_nanos() * u128::from(quarters)).div_ceil(4);
    now + Duration::from_nanos(nanos as u64)
}

impl NativeHandshake {
    pub fn start(
        identity: TransportIdentity,
        remote_key: Vec<u8>,
        remote: SocketAddr,
        wall_ms: u64,
        now: Instant,
        ttl: Duration,
        retry: Duration,
    ) -> Result<Self> {
        Self::start_role(identity, remote_key, remote, wall_ms, now, ttl, retry, None)
    }

    /// Client/server roles reuse the exact signed ML-DSA-65 transcript. Validator
    /// peers keep deterministic election; an application always initiates.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_role(
        identity: TransportIdentity,
        remote_key: Vec<u8>,
        remote: impl Into<NativeRoute>,
        _wall_ms: u64,
        now: Instant,
        ttl: Duration,
        retry: Duration,
        initiate: Option<bool>,
    ) -> Result<Self> {
        ensure!(
            remote_key.len() == crate::product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
            "native handshake requires an ML-DSA-65 public key"
        );
        Self::for_peer(
            identity,
            peer_id_from_mldsa65_public_key_v1(&remote_key),
            remote.into(),
            now,
            ttl,
            retry,
            initiate,
        )
    }

    /// Only a previously authenticated peer slot can supply this pin.
    pub(super) fn for_peer(
        identity: TransportIdentity,
        remote_peer: String,
        remote: NativeRoute,
        now: Instant,
        ttl: Duration,
        retry: Duration,
        initiate: Option<bool>,
    ) -> Result<Self> {
        remote.validate()?;
        ensure!(
            !retry.is_zero() && retry < ttl && ttl <= Duration::from_secs(60),
            "invalid native handshake budget"
        );
        let ttl_ms = u64::try_from(ttl.as_millis())?;
        ensure!(ttl_ms > 0, "submillisecond handshake lifetime");
        let local = identity.peer_id();
        ensure!(local != remote_peer, "native self handshake");
        // One deterministic initiator, not two competing sessions per peer.
        let initiator = if initiate.unwrap_or(local < remote_peer) {
            Some(NodeHandshakeInitiatorV1::start_native_session(
                &identity,
                remote_peer.clone(),
                ttl_ms,
            )?)
        } else {
            None
        };
        let outgoing = initiator
            .as_ref()
            .map(|i| handshake_wire::encode_offer(i.offer()))
            .transpose()?;
        Ok(Self {
            identity,
            remote_peer,
            remote,
            is_initiator: initiator.is_some(),
            initiator,
            cached_offer: None,
            cached_response: None,
            outgoing,
            continuation: None,
            witness_pacing: None,
            retired_continuation: None,
            next_send: now,
            deadline: now
                .checked_add(ttl)
                .context("handshake deadline overflow")?,
            ttl_ms,
            retry,
            reverse_init_retry: 0,
            finished_retry: 0,
            pending_finished: None,
            cached_finished: None,
            ready: false,
            awaiting_peer_data: None,
            session: None,
        })
    }

    /// Poll a bounded retry without waiting for a response. A full socket does
    /// not advance the retry timer and does not pretend the packet was sent.
    pub fn try_send(&mut self, socket: &UdpSocket, wall_ms: u64, now: Instant) -> Result<bool> {
        self.try_send_limited(socket, wall_ms, now, None)
    }

    pub(crate) fn try_send_limited(
        &mut self,
        io: &dyn NativeDatagramIo,
        _wall_ms: u64,
        now: Instant,
        budget: Option<&mut NativeWireBudget>,
    ) -> Result<bool> {
        if now >= self.deadline {
            ensure!(
                self.ready || self.outgoing.is_none(),
                "native handshake expired"
            );
            return Ok(false);
        }
        if now < self.next_send {
            return Ok(false);
        }
        let Some(wire) = &self.outgoing else {
            return Ok(false);
        };
        if wire.len() > MAX_DATAGRAM_BYTES {
            ensure!(
                matches!(self.remote, NativeRoute::Udp(_)),
                "continuation requires UDP"
            );
            if self.continuation.is_none() {
                self.continuation = Some(handshake_continuation::Sender::new(wire)?);
            }
            let sender = self
                .continuation
                .as_mut()
                .expect("initialized continuation");
            let mut budget = budget;
            if let (Some(pacing), Some(meter)) = (&self.witness_pacing, budget.as_deref_mut()) {
                if !pacing.allows(sender, now, meter.usage(now)) {
                    return Ok(false);
                }
            }
            let datagram = sender.datagram(wire)?;
            if !try_send_datagram(io, &datagram, self.remote, now, budget)? {
                return Ok(false);
            }
            self.next_send = sender.accepted_at(now, self.retry);
            if let Some(pacing) = &mut self.witness_pacing {
                self.next_send =
                    self.next_send
                        .max(pacing.accepted(sender, now, self.retry, self.deadline));
            }
            if !self.is_initiator && self.pending_finished.is_some() && sender.waiting_for_cookie()
            {
                self.next_send =
                    control_retry(&mut self.reverse_init_retry, now, self.deadline, self.retry);
            }
            return Ok(true);
        }
        if try_send_datagram(io, wire, self.remote, now, budget)? {
            self.next_send = now + self.retry;
            if wire.starts_with(finished::MAGIC) {
                self.next_send =
                    control_retry(&mut self.finished_retry, now, self.deadline, self.retry);
                if let Some(pending) = &mut self.pending_finished {
                    pending.sent();
                }
                self.finish_if_complete()?;
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Observe the existing result, never run a second admission or IO decision.
    pub(crate) fn try_send_observed(
        &mut self,
        io: &dyn NativeDatagramIo,
        wall_ms: u64,
        now: Instant,
        budget: Option<&mut NativeWireBudget>,
        observer: Option<(&super::diagnostics::NativeTransferDiagnosticsV1, usize)>,
    ) -> Result<bool> {
        let Some((observer, peer)) = observer else {
            return self.try_send_limited(io, wall_ms, now, budget);
        };
        use super::diagnostics::UdpRecoveryEvent as Event;
        let before = budget.as_deref().map(NativeWireBudget::send_deferred_count);
        let mut budget = budget;
        let result = self.try_send_limited(io, wall_ms, now, budget.as_deref_mut());
        let after = budget.as_deref().map(NativeWireBudget::send_deferred_count);
        let event = match &result {
            Ok(true) => Event::DatagramSent,
            _ if now >= self.deadline => Event::AttemptDeadline,
            Err(_) => Event::SendFailed,
            Ok(false) if now < self.next_send => Event::RetryWait,
            Ok(false) if self.outgoing.is_none() => Event::NoTranscript,
            Ok(false) if before != after => Event::BudgetDeferred,
            Ok(false) => Event::IoWouldBlock,
        };
        let os_error = result
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<std::io::Error>())
            .and_then(std::io::Error::raw_os_error);
        observer.udp_recovery(peer, event, None, now, os_error);
        result
    }

    pub(super) fn receive_continuation_challenge(
        &mut self,
        source: NativeRoute,
        wire: &[u8],
        now: Instant,
    ) -> Result<()> {
        ensure!(
            source == self.remote && now < self.deadline,
            crate::novorudp::diagnostics::HandshakeFailure::ChallengeSourceOrExpiry
        );
        let newly_accepted = match self
            .continuation
            .as_mut()
            .context("no large outgoing handshake")
            .and_then(|sender| sender.challenge(wire))
        {
            Ok(accepted) => accepted,
            Err(error) => {
                // Election can replace our Init with the peer's authenticated
                // response while the Init's cookie is still in flight. Only
                // that exact former flight, within its ORIGINAL deadline, is
                // harmless; it never resumes a sender or changes the session.
                if self
                    .retired_continuation
                    .as_mut()
                    .is_some_and(|(sender, deadline)| {
                        now < *deadline && sender.challenge(wire).is_ok()
                    })
                {
                    return Ok(());
                }
                return Err(error);
            }
        };
        // The challenge unlocks the current cached flight, not a new transcript
        // or peer; it does not extend either signed expiry or attempt deadline.
        if newly_accepted {
            self.next_send = now;
        }
        Ok(())
    }

    // A paired service can still be dialing the previous occupant of this
    // same socket. Listen on the exact pinned route for the remaining flight
    // only. This role is silent until an authenticated offer arrives.
    #[cfg(feature = "iroh-transport")]
    pub(super) fn startup_listener(&self, now: Instant) -> Result<(Self, Instant)> {
        ensure!(
            self.initiator.is_some() && !self.ready,
            "not a starting dial"
        );
        let remaining = self.deadline.saturating_duration_since(now);
        let listener = Self::for_peer(
            self.identity.clone(),
            self.remote_peer.clone(),
            self.remote,
            now,
            remaining,
            self.retry.min(remaining / 2),
            Some(false),
        )?;
        Ok((listener, self.deadline))
    }

    pub(super) fn retain_replaced_flight(&mut self, previous: &mut Self) {
        if self.remote == previous.remote && self.remote_peer == previous.remote_peer {
            // One previous flight, not a transcript/session history. A later
            // replacement overwrites the slot without extending its expiry.
            self.retired_continuation = previous
                .continuation
                .take()
                .map(|sender| (sender, previous.deadline));
        }
    }

    pub(super) fn receive_election_offer(
        &mut self,
        wire: &[u8],
        offer: &NodeHandshakeOfferV1,
        _wall_ms: u64,
        replay: &mut HandshakeReplayCacheV1,
    ) -> Result<()> {
        ensure!(
            offer.responder_peer_id == self.identity.peer_id(),
            "configured offer target mismatch"
        );
        validate_native_session_offer(offer, replay, &self.identity)?;
        // Reuse the original exact-offer retry slot. Losing election does not
        // make an already verified transcript a new reconnect on its next retry.
        self.cached_offer = Some(wire.to_vec());
        Ok(())
    }

    pub fn receive(
        &mut self,
        source: SocketAddr,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
        replay: &mut HandshakeReplayCacheV1,
    ) -> Result<()> {
        self.receive_route(NativeRoute::Udp(source), wire, wall_ms, now, replay)
    }

    pub(crate) fn receive_route(
        &mut self,
        source: NativeRoute,
        wire: &[u8],
        _wall_ms: u64,
        now: Instant,
        replay: &mut HandshakeReplayCacheV1,
    ) -> Result<()> {
        ensure!(source == self.remote, "native handshake source mismatch");
        ensure!(now < self.deadline, "native handshake attempt expired");
        if wire.starts_with(finished::MAGIC) {
            if self.ready {
                ensure!(
                    self.cached_finished.as_deref() == Some(wire),
                    "different native Finished after activation"
                );
                return Ok(());
            }
            let pending = self
                .pending_finished
                .as_mut()
                .context("no pending native Finished")?;
            pending.receive(wire)?;
            self.outgoing = Some(pending.wire()?);
            self.next_send = now;
            return self.finish_if_complete();
        }
        match handshake_wire::decode(wire)? {
            HandshakeMessage::Offer(offer) => {
                ensure!(
                    offer.version == NATIVE_SESSION_VERSION,
                    "native session profile required"
                );
                if self.cached_offer.as_deref() == Some(wire) {
                    // Only the responder retries its authenticated response;
                    // a losing offer cannot accelerate the elected initiator.
                    // Retry cadence is unchanged even under duplicate floods.
                    return Ok(());
                }
                ensure!(
                    self.initiator.is_none(),
                    "unexpected simultaneous native offer"
                );
                ensure!(
                    offer.initiator_peer_id == self.remote_peer,
                    "unexpected native identity"
                );
                ensure!(
                    !self.ready && self.pending_finished.is_none(),
                    "different/expired offer cannot replace live session"
                );
                let responder = NodeHandshakeResponderV1::respond_native_session(
                    &offer,
                    &self.identity,
                    self.ttl_ms.min(offer.expires_at_ms),
                    replay,
                )?;
                self.deadline = self
                    .deadline
                    .min(now + Duration::from_millis(offer.expires_at_ms));
                self.outgoing = Some(handshake_wire::encode_response(responder.response())?);
                self.continuation = None;
                let transcript = handshake_transcript_hash_v1(&offer, responder.response());
                self.pending_finished = Some(finished::Pending::new(
                    responder.into_channel(),
                    transcript,
                    false,
                ));
                self.cached_offer = Some(wire.to_vec());
                self.next_send = now;
            }
            HandshakeMessage::Response(response) => {
                ensure!(
                    response.version == NATIVE_SESSION_VERSION,
                    "native session profile required"
                );
                ensure!(
                    response.responder_peer_id == self.remote_peer,
                    "unexpected responder identity"
                );
                if self.ready || self.pending_finished.is_some() {
                    ensure!(
                        self.cached_response.as_deref() == Some(wire),
                        "different/expired response cannot replace live session"
                    );
                    return Ok(());
                }
                let initiator = self.initiator.take().context("no pending native offer")?;
                let transcript = handshake_transcript_hash_v1(initiator.offer(), &response);
                match initiator.complete_native_session(&response, replay) {
                    Ok(channel) => {
                        self.deadline = self
                            .deadline
                            .min(now + Duration::from_millis(response.expires_at_ms));
                        let mut pending = finished::Pending::new(channel, transcript, true);
                        self.outgoing = Some(pending.wire()?);
                        self.pending_finished = Some(pending);
                        self.cached_response = Some(wire.to_vec());
                        self.next_send = now;
                        // Retain this one flight's bounded metadata so a delayed
                        // Init reply still checks its original commitment and
                        // deadline. No transcript remains queued for sending.
                    }
                    Err(failure) => {
                        let (initiator, error) = *failure;
                        self.initiator = Some(initiator);
                        return Err(error.into());
                    }
                }
            }
        }
        Ok(())
    }
    fn finish_if_complete(&mut self) -> Result<()> {
        if self
            .pending_finished
            .as_ref()
            .is_some_and(finished::Pending::complete)
        {
            let (channel, remote) = self.pending_finished.take().expect("complete").into_parts();
            self.session = Some(NativeUdpSession::new_route(channel, self.remote)?);
            self.cached_finished = Some(remote);
            self.ready = true;
            if self.is_initiator {
                self.outgoing = None;
            } else {
                self.awaiting_peer_data = self.session.as_ref().map(NativeUdpSession::session_id);
            }
        }
        Ok(())
    }
    // The peer could only send an authenticated application frame after
    // receiving our Finished. Keep the transcript and replay state intact.
    pub(super) fn confirm_peer_data(&mut self, session: [u8; 16]) {
        if self.awaiting_peer_data == Some(session) {
            self.awaiting_peer_data = None;
            // Keep the wire for delayed challenge correlation until its original expiry.
            self.next_send = self.deadline;
        }
    }
    pub fn take_session(&mut self) -> Option<NativeUdpSession> {
        self.session.take()
    }
    #[cfg(test)]
    pub(super) fn outgoing_wire_for_test(&self) -> Option<&[u8]> {
        self.outgoing.as_deref()
    }
    #[cfg(feature = "iroh-transport")]
    pub(super) fn verified_inbound_offer(&self) -> bool {
        !self.is_initiator && self.cached_offer.is_some()
    }
    #[cfg(feature = "iroh-transport")]
    pub(super) fn observation_wait(&self) -> &'static str {
        if self.pending_finished.is_some() {
            "finished"
        } else if let Some(sender) = &self.continuation {
            if sender.waiting_for_cookie() {
                "cookie"
            } else {
                "response"
            }
        } else {
            "initial"
        }
    }
    pub fn is_ready(&self) -> bool {
        self.ready
    }
    pub(super) fn pending_send(&self, now: Instant) -> Option<Instant> {
        (self.next_send > now && self.next_send < self.deadline && self.continuation.is_some())
            .then_some(self.next_send)
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        !self.ready && now >= self.deadline
    }
}

#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;
