//! Bounded pre-authentication transport for the original handshake owner.
//! A cookie proves return-routability only; a complete transcript still passes
//! the original identity, signature, replay and session-confirmation checks.
//! This is not a second handshake, peer registry or authenticated object channel.

use super::datagram::MAX_DATAGRAM_BYTES;
use anyhow::{ensure, Context, Result};
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(super) const MAGIC: &[u8; 8] = b"NVHCONT1";
const INIT: u8 = 1;
const CHALLENGE: u8 = 2;
const PART: u8 = 3;
// Share the active codec's exact bounds, including explicit version and suite.
pub(super) const MAX_TRANSCRIPT_BYTES: usize =
    crate::product_overlay::handshake_wire::RESPONSE_BYTES;
const MIN_TRANSCRIPT_BYTES: usize = crate::product_overlay::handshake_wire::OFFER_BYTES;
const HEADER: usize = 8 + 1 + 16 + 32 + 2 + 8 + 32;
const CHUNK: usize = 1024;
const MAX_PARTS: usize = MAX_TRANSCRIPT_BYTES.div_ceil(CHUNK);
const MAX_ASSEMBLIES: usize = 32;
const MAX_COMPLETIONS: usize = 256;
const MAX_PINNED_COMPLETIONS: usize = 16;
const LIFETIME: Duration = Duration::from_secs(10);
// Opaque to legacy senders. The receiver MACs all 64 bits; only the
// low 56 are elapsed milliseconds. Progress never moves the deadline.
const TIME_MASK: u64 = u64::MAX >> 8;
const COOKIE_DOMAIN: &[u8] = b"NOVORUDP/handshake-continuation/cookie/v1";

// Worst-case unfragmented controls, plus the actual continuation wire sizes.
// Each direction sends an Init, a challenge, a Finished and a probe/reply.
const fn flight_bytes(bytes: usize) -> usize {
    bytes + bytes.div_ceil(CHUNK) * (HEADER + 1) + 2 * HEADER
}
const CONTACT_BYTES: u64 = (flight_bytes(MIN_TRANSCRIPT_BYTES)
    + flight_bytes(MAX_TRANSCRIPT_BYTES)
    + 4 * MAX_DATAGRAM_BYTES) as u64;

/// Only the fixed witness dial of a shared, metered observation listener.
/// Never hold a reservation: actual ingress and egress still pay exactly once.
pub(super) struct WitnessPacing {
    next_init: Instant,
    delay: Duration,
    seen: u8,
}

impl WitnessPacing {
    pub(super) fn new(now: Instant, retry: Duration) -> Self {
        Self {
            next_init: now,
            delay: retry,
            seen: 0,
        }
    }

    pub(super) fn allows(
        &self,
        sender: &Sender,
        now: Instant,
        usage: super::wire_budget::NativeWireUsage,
    ) -> bool {
        // Complete an admitted flight. Only *starting* another one must
        // leave room for a client to authenticate on the same socket.
        // Small meters unable to cover two exchanges still use the original
        // per-datagram accounting and the same no-progress backoff.
        sender.cookie.is_some()
            || (now >= self.next_init
                && (usage.limit < CONTACT_BYTES * 2 || usage.remaining >= CONTACT_BYTES * 2))
    }

    pub(super) fn accepted(
        &mut self,
        sender: &Sender,
        now: Instant,
        retry: Duration,
        deadline: Instant,
    ) -> Instant {
        if sender.waiting_for_cookie() {
            self.next_init = now + self.delay.min(deadline.saturating_duration_since(now));
            self.delay = self.delay.saturating_mul(2);
        } else if let Some((expiry, _)) = sender.cookie {
            // An echoed cookie alone is not delivery progress. A new fragment
            // hint may relax pacing, never authenticate or extend anything.
            let seen = expiry.to_be_bytes()[0]
                & (u8::MAX >> 8usize.saturating_sub(sender.commitment.parts()));
            if seen & !self.seen != 0 {
                self.seen |= seen;
                self.delay = retry;
                self.next_init = now;
            }
        }
        if sender.cookie.is_none() {
            self.next_init
        } else {
            now
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Commitment {
    transfer: [u8; 16],
    digest: [u8; 32],
    length: u16,
}
impl Commitment {
    fn new(transcript: &[u8]) -> Result<Self> {
        ensure!(
            (MIN_TRANSCRIPT_BYTES..=MAX_TRANSCRIPT_BYTES).contains(&transcript.len()),
            "handshake continuation transcript budget"
        );
        let mut transfer = [0; 16];
        OsRng.fill_bytes(&mut transfer);
        Ok(Self {
            transfer,
            digest: Sha256::digest(transcript).into(),
            length: transcript.len() as u16,
        })
    }
    fn parts(&self) -> usize {
        usize::from(self.length).div_ceil(CHUNK)
    }
    fn header(&self, tag: u8, expiry: u64, cookie: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + 1 + CHUNK);
        out.extend_from_slice(MAGIC);
        out.push(tag);
        out.extend_from_slice(&self.transfer);
        out.extend_from_slice(&self.digest);
        out.extend_from_slice(&self.length.to_be_bytes());
        out.extend_from_slice(&expiry.to_be_bytes());
        out.extend_from_slice(cookie);
        out
    }
}

struct Packet<'a> {
    tag: u8,
    commitment: Commitment,
    expiry: u64,
    cookie: [u8; 32],
    body: &'a [u8],
}
impl<'a> Packet<'a> {
    fn parse(wire: &'a [u8]) -> Result<Self> {
        ensure!(
            (HEADER..=MAX_DATAGRAM_BYTES).contains(&wire.len()) && wire.starts_with(MAGIC),
            "invalid handshake continuation packet"
        );
        let packet = Self {
            tag: wire[8],
            commitment: Commitment {
                transfer: wire[9..25].try_into()?,
                digest: wire[25..57].try_into()?,
                length: u16::from_be_bytes(wire[57..59].try_into()?),
            },
            expiry: u64::from_be_bytes(wire[59..67].try_into()?),
            cookie: wire[67..99].try_into()?,
            body: &wire[HEADER..],
        };
        let length = usize::from(packet.commitment.length);
        ensure!(
            (MIN_TRANSCRIPT_BYTES..=MAX_TRANSCRIPT_BYTES).contains(&length),
            "handshake continuation length"
        );
        match packet.tag {
            INIT => ensure!(
                packet.body.is_empty() && packet.expiry == 0 && packet.cookie == [0; 32],
                "noncanonical handshake continuation init"
            ),
            CHALLENGE => ensure!(packet.body.is_empty(), "noncanonical handshake challenge"),
            PART => {
                let index = usize::from(*packet.body.first().context("missing handshake part")?);
                ensure!(index < packet.commitment.parts(), "handshake part index");
                ensure!(
                    packet.body.len() == 1 + CHUNK.min(length - index * CHUNK),
                    "noncanonical handshake part length"
                );
            }
            _ => anyhow::bail!("unknown handshake continuation tag"),
        }
        Ok(packet)
    }
}

/// One sender's cached transcript reference. The original owner retains bytes,
/// source pin, retry clock and deadline; no arbitrary remote can enqueue work.
pub(super) struct Sender {
    commitment: Commitment,
    cookie: Option<(u64, [u8; 32])>,
    next_part: usize,
    first_part: usize,
    retry_at: Option<Instant>,
    awaiting_cookie: bool,
}
impl Sender {
    pub(super) fn new(transcript: &[u8]) -> Result<Self> {
        Ok(Self {
            commitment: Commitment::new(transcript)?,
            cookie: None,
            next_part: 0,
            first_part: 0,
            retry_at: None,
            awaiting_cookie: false,
        })
    }
    pub(super) fn challenge(&mut self, wire: &[u8]) -> Result<bool> {
        let packet = Packet::parse(wire)?;
        ensure!(
            packet.tag == CHALLENGE && packet.commitment == self.commitment,
            crate::novorudp::diagnostics::HandshakeFailure::ChallengeMismatch
        );
        // Only an Init actually accepted by IO unlocks this state. Duplicate
        // challenges cannot rewind a flight or skip its owner's retry timer.
        if !self.awaiting_cookie {
            return Ok(false);
        }
        self.cookie = Some((packet.expiry, packet.cookie));
        self.awaiting_cookie = false;
        Ok(true)
    }
    pub(super) fn waiting_for_cookie(&self) -> bool {
        self.awaiting_cookie
    }
    pub(super) fn datagram(&self, transcript: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            transcript.len() == usize::from(self.commitment.length),
            "changed handshake transcript"
        );
        let Some((expiry, cookie)) = self.cookie else {
            return Ok(self.commitment.header(INIT, 0, &[0; 32]));
        };
        let mut out = self.commitment.header(PART, expiry, &cookie);
        // Interleave the short tail immediately after the head. Rotating one
        // slot then leads the first repair with the tail, not another full part.
        let count = self.commitment.parts();
        let rotated = (0..count).map(|n| match (self.first_part + n) % count {
            0 => 0,
            1 => count - 1,
            slot => slot - 1,
        });
        // A challenge is only a scheduling hint. On alternate repairs spend
        // the existing slots on holes, interleaved across the retry window.
        // Always retain full sweeps, including after stale/absent feedback.
        let seen = expiry.to_be_bytes()[0];
        let holes = rotated.clone().filter(|&i| seen & (1 << i) == 0);
        let index = if self.first_part % 2 == 1 && seen != 0 {
            holes.clone().cycle().take(count).nth(self.next_part)
        } else {
            None
        }
        // Even a full sweep should start with the reported holes. The mask
        // is only a hint: retain every other slot once, in rotated order.
        .or_else(|| {
            holes
                .chain(rotated.filter(|&i| seen & (1 << i) != 0))
                .nth(self.next_part)
        })
        .context("invalid handshake send slot")?;
        out.push(index as u8);
        let start = index * CHUNK;
        out.extend_from_slice(&transcript[start..transcript.len().min(start + CHUNK)]);
        Ok(out)
    }
    /// Keep the first flight fast. Spread repair fragments within the
    /// existing retry interval, without extending the flight's retry clock.
    pub(super) fn accepted_at(&mut self, now: Instant, retry: Duration) -> Instant {
        let repair = self.cookie.is_some() && self.first_part != 0;
        if self.sent() {
            return self.retry_at.take().unwrap_or(now + retry).max(now);
        }
        let count = self.commitment.parts() as u32;
        let due = *self.retry_at.get_or_insert(now + retry);
        if !repair {
            // Pace the initial burst within one repair slot. Retain the
            // original retry instant even when an IO wake runs late.
            let gap = retry / count / count;
            return (now + gap).min(due).max(now);
        }
        // Spread the repair over the existing flight, leaving one slot
        // before the next Init even if an earlier wake was delayed.
        now + due.saturating_duration_since(now) / (count + 1 - self.next_part as u32)
    }

    /// Only advance after the enclosing IO accepts the complete datagram.
    /// true means wait for the original retry timer before the next flight.
    pub(super) fn sent(&mut self) -> bool {
        if self.cookie.is_none() {
            self.awaiting_cookie = true;
            return true;
        }
        self.next_part += 1;
        if self.next_part < self.commitment.parts() {
            return false;
        }
        self.next_part = 0;
        // Rotate only after IO accepts the entire flight. A recurring loss
        // at the same burst position need not starve the same assembly slot.
        self.first_part = (self.first_part + 1) % self.commitment.parts();
        self.cookie = None;
        true
    }
}

struct Assembly {
    commitment: Commitment,
    expiry: u64,
    replay_until: u64,
    deadline: Instant,
    bytes: Vec<u8>,
    seen: u8,
}

pub(super) enum Received {
    Challenge,
    Reply(Vec<u8>),
    Pending,
    Complete(Vec<u8>),
}

/// Endpoint-local, no allocation on Init. Anonymous sources retain one flight;
/// locally configured routes can overlap an old and a fresh handshake flight.
/// Anonymous payload remains bounded to 32 assemblies (178,976 bytes).
/// Retries never extend an assembly deadline.
pub(super) struct Receiver {
    secret: Zeroizing<[u8; 32]>,
    epoch: Instant,
    pending: BTreeMap<(SocketAddr, [u8; 16]), Assembly>,
    // Only populated by local configuration, never by a cookie or wire field.
    // At most two reserved assemblies per configured route, separate from
    // anonymous load; the existing completion budget also reserves their slots.
    reserved: BTreeSet<SocketAddr>,
    // Retain only metadata until its original cookie expires. A delayed tail
    // cannot recreate a partial assembly after completion and block a new one.
    completed: Vec<(SocketAddr, Commitment, u64)>,
}
impl Receiver {
    pub(super) fn new(now: Instant) -> Self {
        let mut secret = Zeroizing::new([0; 32]);
        OsRng.fill_bytes(secret.as_mut());
        Self {
            secret,
            epoch: now,
            pending: BTreeMap::new(),
            reserved: BTreeSet::new(),
            completed: Vec::new(),
        }
    }
    pub(super) fn with_routes(now: Instant, routes: impl Iterator<Item = SocketAddr>) -> Self {
        let mut receiver = Self::new(now);
        receiver.reserved.extend(routes);
        receiver
    }
    fn ticks(&self, now: Instant) -> Result<u64> {
        u64::try_from(now.saturating_duration_since(self.epoch).as_millis()).map_err(Into::into)
    }
    fn mac(&self, source: SocketAddr, commitment: &Commitment, expiry: u64) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_ref()).expect("HMAC key");
        mac.update(COOKIE_DOMAIN);
        // Include address family and IPv6 scope; never accept a token on a new
        // source/port, owner generation, transcript or claimed total length.
        match source {
            SocketAddr::V4(a) => {
                mac.update(&[4]);
                mac.update(&a.ip().octets());
            }
            SocketAddr::V6(a) => {
                mac.update(&[6]);
                mac.update(&a.ip().octets());
                mac.update(&a.scope_id().to_be_bytes());
                mac.update(&a.flowinfo().to_be_bytes());
            }
        }
        mac.update(&source.port().to_be_bytes());
        mac.update(&commitment.transfer);
        mac.update(&commitment.digest);
        mac.update(&commitment.length.to_be_bytes());
        mac.update(&expiry.to_be_bytes());
        mac
    }
    pub(super) fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, value| now < value.deadline);
        let ticks = now.saturating_duration_since(self.epoch).as_millis();
        self.completed
            .retain(|(_, _, expiry)| ticks < u128::from(*expiry));
    }
    pub(super) fn receive(
        &mut self,
        source: SocketAddr,
        wire: &[u8],
        now: Instant,
    ) -> Result<Received> {
        let packet = Packet::parse(wire)?;
        self.expire(now);
        let ticks = self.ticks(now)?;
        let flight = (source, packet.commitment.transfer);
        match packet.tag {
            INIT => {
                // A lost response can make the initiator repeat its offer Init.
                // Do not mint a second expiry for a completed transfer: that
                // would re-open reassembly while the response is already in flight.
                if self.completed.iter().any(|(peer, commitment, _)| {
                    *peer == source && *commitment == packet.commitment
                }) {
                    return Ok(Received::Pending);
                }
                let expiry = if let Some(old) = self.pending.get(&flight) {
                    ensure!(
                        old.commitment == packet.commitment,
                        crate::novorudp::diagnostics::HandshakeFailure::FlightConflict
                    );
                    old.expiry | (u64::from(old.seen) << 56)
                } else {
                    let source_pending = self
                        .pending
                        .keys()
                        .filter(|(address, _)| *address == source)
                        .count();
                    ensure!(
                        source_pending
                            < if self.reserved.contains(&source) {
                                2
                            } else {
                                1
                            },
                        crate::novorudp::diagnostics::HandshakeFailure::FlightLimit
                    );
                    ticks
                        .checked_add(LIFETIME.as_millis() as u64)
                        .filter(|deadline| *deadline <= TIME_MASK)
                        .context("cookie deadline overflow")?
                };
                let cookie = self
                    .mac(source, &packet.commitment, expiry)
                    .finalize()
                    .into_bytes()
                    .into();
                // Exactly the size of Init: no reflection amplification and no
                // pre-cookie reassembly/identity/signature allocation or work.
                Ok(Received::Reply(
                    packet.commitment.header(CHALLENGE, expiry, &cookie),
                ))
            }
            CHALLENGE => Ok(Received::Challenge),
            PART => {
                let deadline_ticks = packet.expiry & TIME_MASK;
                ensure!(
                    ticks < deadline_ticks && deadline_ticks - ticks <= LIFETIME.as_millis() as u64,
                    crate::novorudp::diagnostics::HandshakeFailure::ExpiredCookie
                );
                self.mac(source, &packet.commitment, packet.expiry)
                    .verify_slice(&packet.cookie)
                    .map_err(|_| {
                        anyhow::anyhow!(crate::novorudp::diagnostics::HandshakeFailure::WrongCookie)
                    })?;
                if self.completed.iter().any(|(address, commitment, _)| {
                    *address == source && *commitment == packet.commitment
                }) {
                    return Ok(Received::Pending);
                }
                if let Some(old) = self.pending.get_mut(&flight) {
                    ensure!(
                        old.commitment == packet.commitment,
                        crate::novorudp::diagnostics::HandshakeFailure::FlightConflict
                    );
                    // Two Init packets can arrive before the first Part. Both
                    // cookies are independently MAC checked above. Only the
                    // tombstone covers both; never extend the active assembly.
                    old.replay_until = old.replay_until.max(deadline_ticks);
                } else {
                    let source_pending = self
                        .pending
                        .keys()
                        .filter(|(address, _)| *address == source)
                        .count();
                    ensure!(
                        source_pending
                            < if self.reserved.contains(&source) {
                                2
                            } else {
                                1
                            },
                        crate::novorudp::diagnostics::HandshakeFailure::FlightLimit
                    );
                    if self.reserved.contains(&source) {
                        ensure!(
                            self.completed
                                .iter()
                                .filter(|(address, _, _)| *address == source)
                                .count()
                                + source_pending
                                < MAX_PINNED_COMPLETIONS,
                            "pinned handshake completion budget full"
                        );
                    } else {
                        let anonymous_pending = self
                            .pending
                            .keys()
                            .filter(|(address, _)| !self.reserved.contains(address))
                            .count();
                        ensure!(
                            anonymous_pending < MAX_ASSEMBLIES,
                            crate::novorudp::diagnostics::HandshakeFailure::AssemblyLimit
                        );
                        // Reserve the eventual tombstone too; never evict a
                        // still-valid cookie's record. Anonymous demand cannot
                        // consume a configured route's assembly OR completion.
                        let anonymous_completed = self
                            .completed
                            .iter()
                            .filter(|(address, _, _)| !self.reserved.contains(address))
                            .count();
                        ensure!(
                            anonymous_completed + anonymous_pending < MAX_COMPLETIONS,
                            "handshake completion budget full"
                        );
                    }
                    let deadline = now
                        .checked_add(Duration::from_millis(deadline_ticks - ticks))
                        .context("assembly deadline overflow")?;
                    self.pending.insert(
                        flight,
                        Assembly {
                            bytes: vec![0; usize::from(packet.commitment.length)],
                            commitment: packet.commitment.clone(),
                            expiry: deadline_ticks,
                            replay_until: deadline_ticks,
                            deadline,
                            seen: 0,
                        },
                    );
                }
                let assembly = self.pending.get_mut(&flight).expect("inserted assembly");
                let index = usize::from(packet.body[0]);
                let start = index * CHUNK;
                let destination = &mut assembly.bytes[start..start + packet.body.len() - 1];
                if assembly.seen & (1 << index) != 0 {
                    ensure!(
                        destination == &packet.body[1..],
                        "conflicting handshake part"
                    );
                    return Ok(Received::Pending);
                }
                destination.copy_from_slice(&packet.body[1..]);
                assembly.seen |= 1 << index;
                if assembly.seen != (1 << assembly.commitment.parts()) - 1 {
                    return Ok(Received::Pending);
                }
                let complete = self.pending.remove(&flight).expect("complete assembly");
                self.completed
                    .push((source, complete.commitment.clone(), complete.replay_until));
                ensure!(
                    <[u8; 32]>::from(Sha256::digest(&complete.bytes)) == complete.commitment.digest,
                    "handshake continuation digest mismatch"
                );
                Ok(Received::Complete(complete.bytes))
            }
            _ => unreachable!("validated tag"),
        }
    }
}

const _: () = assert!(HEADER + 1 + CHUNK <= MAX_DATAGRAM_BYTES && MAX_PARTS <= 8);

#[cfg(test)]
mod tests;
