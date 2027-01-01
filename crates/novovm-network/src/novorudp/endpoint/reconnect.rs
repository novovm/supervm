//! Client lifecycle v1 and pinned-validator recovery. Reuses the unchanged
//! signed handshake and AEAD frame. A signed offer alone cannot replace an
//! established connection: the peer must prove the fresh channel's secret.
use super::*;

pub(super) struct PendingReconnect {
    pub(super) source: NativeRoute,
    pub(super) handshake: NativeHandshake,
    pub(super) recovery_locator: Option<NativeRecoveryLocatorV1>,
    pub(super) session: Option<NativeUdpSession>,
    pub(super) deadline: Instant,
}

impl NativeEndpoint {
    /// Explicit pinned-peer lifecycle v1, not open-client admission. Install
    /// before any poll/send. Failed attempts get fresh transcripts; either peer
    /// may initiate and responders require ordinary AEAD application traffic.
    /// Thus receive-only adapters retain their original readiness semantics
    /// unless their owner deliberately adopts this bidirectional lifecycle.
    pub fn enable_configured_reconnect_v1(&mut self) -> Result<()> {
        ensure!(
            !self.traffic_started,
            "configured recovery requires an unstarted endpoint"
        );
        let policy = self
            .configured
            .as_mut()
            .context("configured peers missing")?;
        ensure!(!policy.reconnect_v1, "configured recovery already enabled");
        ensure!(
            self.peers.values().all(|peer| peer.configured_key.is_none()
                || (peer.session.is_none() && peer.reconnect.is_none())),
            "configured peer already active"
        );
        policy.reconnect_v1 = true;
        for peer in self.peers.values_mut() {
            if peer.configured_key.is_some() {
                // The first poll creates fresh offers with its current clocks.
                // No old credential is extended or reset to look current.
                peer.handshake = None;
            }
        }
        Ok(())
    }

    /// Learn a configured identity's actual UDP source only after the original
    /// signed handshake and fresh-secret AEAD confirmation. This is an explicit
    /// routing policy, not open admission or permission to replace a pinned key.
    /// The old source/session remains authoritative until confirmation.
    pub fn enable_configured_route_learning_v1(&mut self) -> Result<()> {
        ensure!(
            !self.traffic_started,
            "configured route learning requires an unstarted endpoint"
        );
        let policy = self
            .configured
            .as_mut()
            .context("configured peers missing")?;
        ensure!(
            policy.reconnect_v1,
            "configured route learning requires configured recovery"
        );
        ensure!(
            !policy.route_learning_v1,
            "configured route learning already enabled"
        );
        policy.route_learning_v1 = true;
        Ok(())
    }

    /// Opt in on an explicit open-client listener. Configured validator peers
    /// remain pinned. This is a lifecycle policy, not a wire/credential rewrite.
    /// One pending attempt per existing client, bounded by the original slots.
    pub fn enable_client_reconnect_v1(&mut self) -> Result<()> {
        self.open
            .as_mut()
            .context("client admission disabled")?
            .reconnect_v1 = true;
        Ok(())
    }

    /// Renew one bounded attempt, not its expired credentials. This never
    /// touches a healthy session, the replay cache, identity, route or budget.
    /// A late/restarted peer in either identity order can initiate a new offer.
    pub(super) fn renew_configured_handshakes(&mut self, wall_ms: u64, now: Instant) -> Result<()> {
        let Some(policy) = &self.configured else {
            return Ok(());
        };
        if !policy.reconnect_v1 {
            return Ok(());
        }
        for (&index, peer) in &mut self.peers {
            let Some(key) = &peer.configured_key else {
                continue;
            };
            if peer.session.is_some()
                || peer.reconnect.is_some()
                || peer.handshake.as_ref().is_some_and(|h| !h.is_expired(now))
            {
                continue;
            }
            let route = *self
                .sources
                .iter()
                .find_map(|(route, bound)| (*bound == index).then_some(route))
                .context("configured peer lost its route")?;
            let mut attempt = NativeHandshake::start_role(
                policy.identity.clone(),
                key.clone(),
                route,
                wall_ms,
                now,
                policy.budget.lifetime,
                policy.budget.retry,
                Some(true),
            )?;
            // Keep the original election and inbound responder live, including
            // when an outgoing Init is waiting for the shared budget to refill.
            if self.wire_budget.is_some()
                && self.configured_observation.is_some()
                && self.open.as_ref().is_some_and(|open| {
                    open.streams.len() == 1
                        && open
                            .streams
                            .contains(&crate::endpoint_observation::ENDPOINT_OBSERVATION_STREAM)
                })
            {
                attempt.witness_pacing = Some(handshake_continuation::WitnessPacing::new(
                    now,
                    policy.budget.retry,
                ));
            }
            peer.handshake = Some(attempt);
        }
        Ok(())
    }

    pub(super) fn reconnect_source_in_use(&self, source: NativeRoute) -> bool {
        self.peers
            .values()
            .chain(self.waiting_clients.iter())
            .any(|p| p.reconnect.as_ref().is_some_and(|r| r.source == source))
    }

    // Restricted to a single outbound application dial. No inbound admission,
    // routing authority, new peer slot or extra handshake lifetime.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn listen_for_crossed_dial(&mut self, now: Instant) -> Result<()> {
        ensure!(
            self.open.is_none() && self.configured.is_none() && self.peers.len() == 1,
            "startup listener requires one pinned client"
        );
        let source = self
            .sources
            .iter()
            .find_map(|(&route, &index)| (index == 0).then_some(route))
            .context("missing pinned application route")?;
        let peer = self.peers.get_mut(&0).context("missing application peer")?;
        ensure!(
            matches!(source, NativeRoute::Udp(_))
                && peer.session.is_none()
                && peer.reconnect.is_none()
                && peer.streams.is_none(),
            "startup listener requires a fresh UDP dial"
        );
        let (handshake, deadline) = peer
            .handshake
            .as_ref()
            .context("missing outbound flight")?
            .startup_listener(now)?;
        peer.reconnect = Some(PendingReconnect {
            source,
            handshake,
            deadline,
            session: None,
            recovery_locator: None,
        });
        Ok(())
    }

    // One in-flight exchange on the last authenticated tuple. No address
    // input, routing authority, replay cache or peer quota is created here.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn reverse_application(
        &mut self,
        index: usize,
        client: Option<&TransportIdentity>,
        now: Instant,
        lifetime: Duration,
    ) -> Result<()> {
        let source = self.peer_route(index)?;
        ensure!(
            matches!(source, NativeRoute::Udp(_))
                && self.configured.is_none()
                && self.recovery_authority.is_none(),
            "reverse dial requires application UDP"
        );
        let peer = self.peers.get_mut(&index).context("missing peer")?;
        ensure!(
            peer.session.is_some()
                && !peer.observation_only
                && peer.configured_key.is_none()
                && peer.reconnect.is_none(),
            "reverse dial unavailable"
        );
        let identity = if let Some(identity) = client {
            ensure!(
                self.open.is_none()
                    && peer.streams.is_none()
                    && identity.public_key() == self.local_key,
                "reverse listener mismatch"
            );
            identity
        } else {
            let open = self.open.as_ref().context("missing admission policy")?;
            ensure!(
                open.reconnect_v1 && peer.streams.is_some(),
                "reverse reconnect disabled"
            );
            &open.identity
        };
        let handshake = NativeHandshake::for_peer(
            identity.clone(),
            peer.id.to_string(),
            source,
            now,
            lifetime,
            lifetime / 8,
            Some(client.is_none()),
        )?;
        peer.reconnect = Some(PendingReconnect {
            source,
            handshake,
            recovery_locator: None,
            session: None,
            deadline: now + lifetime,
        });
        Ok(())
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn reverse_offer_received(&self, now: Instant) -> bool {
        self.open.is_none()
            && self.configured.is_none()
            && self
                .peers
                .get(&0)
                .and_then(|peer| peer.reconnect.as_ref())
                .is_some_and(|p| now < p.deadline && p.handshake.verified_inbound_offer())
    }

    // Only the single-peer application client may take the responder
    // side. The service still requires the first allowed encrypted frame.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn finish_reverse_application(
        &mut self,
        now: Instant,
    ) -> Option<NativeSessionChange> {
        if self.open.is_some() || self.configured.is_some() || self.peers.len() != 1 {
            return None;
        }
        let peer = self.peers.get_mut(&0)?;
        let previous = peer.session.as_ref()?.session_id();
        let pending = peer.reconnect.as_mut()?;
        if now >= pending.deadline || self.sources.get(&pending.source) != Some(&0) {
            return None;
        }
        let current = pending.session.as_ref()?.session_id();
        if previous == current || !pending.handshake.is_ready() {
            return None;
        }
        let pending = peer.reconnect.take()?;
        peer.handshake = Some(pending.handshake);
        peer.session = pending.session;
        peer.last_authenticated = now;
        Some(NativeSessionChange {
            peer: 0,
            previous,
            current,
        })
    }

    pub(super) fn expire_reconnects(&mut self, now: Instant) {
        // Unconfirmed first contact cannot occupy a listener slot forever.
        // Handles remain monotonic; established/configured peers are untouched.
        self.peers.retain(|_, peer| {
            !(peer.configured_key.is_none()
                && peer.handshake.is_none()
                && peer.session.is_none()
                && peer.reconnect.as_ref().is_some_and(|p| now >= p.deadline))
        });
        for (&index, peer) in &mut self.peers {
            if peer.reconnect.as_ref().is_some_and(|r| now >= r.deadline) {
                if peer
                    .session
                    .as_ref()
                    .is_some_and(NativeUdpSession::is_bound_reliable_carrier)
                {
                    if let Some(observer) = &self.recovery_diagnostics {
                        observer.udp_recovery(
                            index,
                            UdpRecoveryEvent::PendingExpired,
                            peer.session.as_ref().map(NativeUdpSession::session_id),
                            now,
                            None,
                        );
                    }
                }
                peer.reconnect = None;
            }
        }
    }

    pub(super) fn receive_handshake(
        &mut self,
        source: NativeRoute,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        // A cold client and a service's reverse recovery may both initiate.
        // Keep the outbound attempt alive even after a signed reverse offer:
        // neither an offer nor a replay may displace it. Only a mutually
        // Finished channel wins. Established and configured peers never enter.
        #[cfg(feature = "iroh-transport")]
        if self.open.is_none() && self.configured.is_none() && self.sources.get(&source) == Some(&0)
        {
            let peer = self.peers.get_mut(&0).context("missing application peer")?;
            if peer.session.is_none() {
                if let (Some(dial), Some(reverse)) = (&mut peer.handshake, &mut peer.reconnect) {
                    ensure!(
                        reverse.source == source && now < reverse.deadline,
                        "startup dial expired"
                    );
                    if let Err(original) =
                        dial.receive_route(source, wire, wall_ms, now, &mut self.replay)
                    {
                        reverse
                            .handshake
                            .receive_route(source, wire, wall_ms, now, &mut self.replay)
                            .map_err(|_| original)?;
                    }
                    return Ok(());
                }
            }
        }
        // A pending responder must receive Finished before exposing any channel.
        // Match the original source/slot first; never allocate for a Finished.
        if let Some(pending) = self
            .peers
            .values_mut()
            .chain(self.waiting_clients.iter_mut())
            .filter_map(|p| p.reconnect.as_mut())
            .find(|p| p.source == source && now < p.deadline)
        {
            pending
                .handshake
                .receive_route(source, wire, wall_ms, now, &mut self.replay)?;
            if pending.session.is_none() {
                pending.session = pending.handshake.take_session();
            }
            return Ok(());
        }
        if let Some(index) = self.recovery_attempt_owner(source) {
            if let Some(handshake) = self
                .peers
                .get_mut(&index)
                .and_then(|peer| peer.handshake.as_mut())
            {
                if handshake
                    .receive_route(source, wire, wall_ms, now, &mut self.replay)
                    .is_ok()
                {
                    return Ok(());
                }
            }
        }
        if let Some(&index) = self.sources.get(&source) {
            let peer = self.peers.get_mut(&index).context("unknown native peer")?;
            // Old transcript retries keep their original replay semantics.
            if let Some(handshake) = peer.handshake.as_mut() {
                if handshake
                    .receive_route(source, wire, wall_ms, now, &mut self.replay)
                    .is_ok()
                {
                    if peer.session.is_none() {
                        peer.session = handshake.take_session();
                    }
                    return Ok(());
                }
            }
            if peer.configured_key.is_some()
                && self
                    .configured
                    .as_ref()
                    .is_some_and(|policy| policy.reconnect_v1)
            {
                return self.receive_configured_handshake(index, source, wire, wall_ms, now);
            }
        }
        if !self.sources.contains_key(&source)
            && matches!(source, NativeRoute::Udp(_))
            && self
                .configured
                .as_ref()
                .is_some_and(|policy| policy.route_learning_v1 || self.recovery_authority.is_some())
        {
            use crate::product_overlay::handshake_wire::{decode, HandshakeMessage};
            if let HandshakeMessage::Offer(offer) = decode(wire)? {
                if let Some(index) = self
                    .peers
                    .iter()
                    .find_map(|(&index, peer)| {
                        (peer.configured_key.as_deref()
                            == Some(offer.initiator_identity_public_key.as_slice()))
                        .then_some(index)
                    })
                    .filter(|&index| {
                        self.requires_recovery_locator(index)
                            || self
                                .configured
                                .as_ref()
                                .is_some_and(|p| p.route_learning_v1)
                    })
                {
                    // A NAT-only initiator may be either side of the key-order
                    // election. Its unknown source cannot receive our original
                    // configured offer; authenticate its responder flight instead.
                    // Existing cookie assembly and one pending slot per peer are
                    // retained. A signed offer alone does not install this route.
                    return self.prepare_reconnect(index, source, wire, wall_ms, now);
                }
            }
        }
        self.accept_client(source, wire, wall_ms, now)
    }

    fn receive_configured_handshake(
        &mut self,
        index: usize,
        source: NativeRoute,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        use crate::product_overlay::handshake_wire::{decode, HandshakeMessage};
        let HandshakeMessage::Offer(offer) = decode(wire)? else {
            anyhow::bail!(crate::novorudp::diagnostics::HandshakeFailure::ResponseUnmatched)
        };
        let peer = &self.peers[&index];
        ensure!(
            peer.configured_key.as_deref() == Some(offer.initiator_identity_public_key.as_slice()),
            crate::novorudp::diagnostics::HandshakeFailure::IdentityMismatch
        );
        if peer.session.is_some() {
            return self.prepare_reconnect(index, source, wire, wall_ms, now);
        }
        // If both endpoints are starting, retain the lower peer's offer.
        // The higher peer validates a responder transcript BEFORE replacing
        // its local attempt; invalid input cannot suppress our outgoing offer.
        let local = peer_id_from_mldsa65_public_key_v1(&self.local_key);
        if local.as_str() < peer.id.as_ref() {
            return self
                .peers
                .get_mut(&index)
                .context("configured peer missing")?
                .handshake
                .as_mut()
                .context("configured attempt missing")?
                .receive_election_offer(wire, &offer, wall_ms, &mut self.replay);
        }
        self.prepare_reconnect(index, source, wire, wall_ms, now)?;
        // Initial responders also require fresh-secret confirmation. Otherwise
        // replaying a still-signed pre-restart offer could install an orphaned
        // session and permanently suppress retries. The bounded pending attempt
        // expires normally; an unsuccessful attempt then gets a NEW offer.
        // Keep the existing bounded initiator flight until confirmation. With
        // a continued transcript, abandoning its last parts would leave the
        // remote source's assembly occupied and block this response. Election
        // still selects the lower peer's offer; only fresh AEAD confirmation
        // installs the pending responder and replaces this initiator state.
        Ok(())
    }

    pub(super) fn prepare_reconnect(
        &mut self,
        index: usize,
        source: NativeRoute,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        use crate::product_overlay::handshake_wire::{decode, HandshakeMessage};
        self.expire_reconnects(now);
        let peer = &self.peers[&index];
        let recovery_locator = if self.requires_recovery_locator(index)
            && (peer.session.is_some() || self.sources.get(&source) != Some(&index))
        {
            Some(
                self.current_recovery_locator(index, wall_ms)
                    .filter(|lease| NativeRoute::Udp(lease.address) == source)
                    .context("reconnect source has no current recovery locator")?,
            )
        } else {
            None
        };
        ensure!(
            !peer.observation_only,
            "observation peer cannot accept inbound work"
        );
        let (identity, budget) = if peer.configured_key.is_some() {
            let policy = self
                .configured
                .as_ref()
                .context("configured policy missing")?;
            ensure!(
                policy.reconnect_v1,
                "configured reconnect policy not enabled"
            );
            ensure!(
                self.sources.get(&source) == Some(&index)
                    || ((policy.route_learning_v1 || self.requires_recovery_locator(index))
                        && matches!(source, NativeRoute::Udp(_))),
                "configured reconnect source changed"
            );
            (policy.identity.clone(), policy.budget.clone())
        } else {
            let open = self.open.as_ref().context("client admission disabled")?;
            ensure!(open.reconnect_v1, "native reconnect policy not enabled");
            ensure!(peer.streams.is_some(), "only open clients may reconnect");
            (open.identity.clone(), open.budget.clone())
        };
        ensure!(
            peer.session.is_some()
                || peer.configured_key.is_some()
                || self
                    .open
                    .as_ref()
                    .is_some_and(|open| open.retire_clients && peer.streams.is_some()),
            "only established clients may reconnect"
        );
        ensure!(
            self.sources.get(&source).is_none_or(|i| *i == index),
            "source belongs to another peer"
        );
        if let Some(pending) = &mut self
            .peers
            .get_mut(&index)
            .context("unknown native peer")?
            .reconnect
        {
            // Only the identical transcript can retry; no deadline/slot reset.
            return pending
                .handshake
                .receive_route(source, wire, wall_ms, now, &mut self.replay);
        }
        ensure!(
            !self.reconnect_source_in_use(source),
            crate::novorudp::diagnostics::HandshakeFailure::Pending
        );
        let HandshakeMessage::Offer(offer) = decode(wire)? else {
            anyhow::bail!("client must initiate")
        };
        ensure!(
            Some(offer.session_id) != self.session_id(index),
            crate::novorudp::diagnostics::HandshakeFailure::Reused
        );
        ensure!(
            self.peers[&index]
                .configured_key
                .as_deref()
                .is_none_or(|key| { key == offer.initiator_identity_public_key.as_slice() }),
            crate::novorudp::diagnostics::HandshakeFailure::IdentityMismatch
        );
        ensure!(
            peer_id_from_mldsa65_public_key_v1(&offer.initiator_identity_public_key)
                == self
                    .peers
                    .get_mut(&index)
                    .context("unknown native peer")?
                    .id
                    .as_ref(),
            "reconnect changed peer identity"
        );
        let mut handshake = NativeHandshake::start_role(
            identity,
            offer.initiator_identity_public_key.clone(),
            source,
            wall_ms,
            now,
            budget.lifetime,
            budget.retry,
            Some(false),
        )?;
        handshake.receive_route(source, wire, wall_ms, now, &mut self.replay)?;
        if let Some(lease) = recovery_locator {
            self.recovery_highest.insert(index, lease);
        }
        let session = handshake.take_session();
        self.peers
            .get_mut(&index)
            .context("unknown native peer")?
            .reconnect = Some(PendingReconnect {
            source,
            handshake,
            recovery_locator,
            session,
            deadline: now
                .checked_add(budget.lifetime)
                .context("reconnect deadline overflow")?,
        });
        if self.peer_uses_reliable_carrier(index) {
            self.observe_udp_recovery(index, UdpRecoveryEvent::AwaitingConfirmation, now);
        }
        Ok(())
    }

    pub(super) fn confirm_reconnect(
        &mut self,
        source: NativeRoute,
        wire: &[u8],
        wall_ms: u64,
        now: Instant,
    ) -> Option<(NativeReceivedFrame, Option<NativeSessionChange>)> {
        // A manually armed client commits at its idle boundary only.
        if self.open.is_none() && self.configured.is_none() {
            return None;
        }
        let index = self.peers.iter().find_map(|(&i, p)| {
            p.reconnect
                .as_ref()
                .is_some_and(|r| r.source == source && now < r.deadline)
                .then_some(i)
        })?;
        if self
            .sources
            .get(&source)
            .is_some_and(|bound| *bound != index)
        {
            return None;
        }
        let pending = self.peers.get(&index)?.reconnect.as_ref()?;
        if pending
            .recovery_locator
            .is_some_and(|lease| self.current_recovery_locator(index, wall_ms) != Some(lease))
        {
            self.peers.get_mut(&index)?.reconnect = None;
            return None;
        }
        let peer = self.peers.get_mut(&index)?;
        let frame = peer
            .reconnect
            .as_mut()?
            .session
            .as_mut()?
            .open_route(source, wire)
            .ok()?;
        // Authenticated but forbidden streams do not activate a connection.
        if peer
            .streams
            .as_ref()
            .is_some_and(|streams| !streams.contains(&frame.stream_id))
        {
            return None;
        }
        #[cfg(any(feature = "iroh-transport", feature = "tls-transport"))]
        if self.peer_uses_reliable_carrier(index) {
            self.retire_peer_pending_send(index, now).ok()?;
        }
        let peer = self.peers.get_mut(&index)?;
        let mut pending = peer.reconnect.take()?;
        let recovered_carrier = peer
            .session
            .as_ref()
            .is_some_and(NativeUdpSession::is_bound_reliable_carrier);
        let previous = peer.session.as_ref().map(NativeUdpSession::session_id);
        let session = pending.session.take()?;
        let current = session.session_id();
        pending.handshake.confirm_peer_data(current);
        peer.last_authenticated = now;
        peer.session = Some(session);
        if let Some(previous) = peer.handshake.as_mut() {
            pending.handshake.retain_replaced_flight(previous);
        }
        peer.handshake = Some(pending.handshake);
        self.sources.retain(|_, i| *i != index);
        self.sources.insert(source, index);
        self.recovery_attempts.remove(&index);
        if recovered_carrier {
            if let Some(observer) = &self.recovery_diagnostics {
                observer.udp_recovery(
                    index,
                    UdpRecoveryEvent::UdpActivated,
                    Some(current),
                    now,
                    None,
                );
            }
        }
        Some((
            NativeReceivedFrame {
                peer: index,
                identity: peer.id.clone(),
                frame,
                wire_bytes: wire.len(),
            },
            previous.map(|previous| NativeSessionChange {
                peer: index,
                previous,
                current,
            }),
        ))
    }
}
