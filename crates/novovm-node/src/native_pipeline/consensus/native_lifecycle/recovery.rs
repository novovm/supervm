//! Recovery adapters migrated from the preserved controller's request_archive,
//! poll_archives and request_missing. One bounded read/cache per configured peer;
//! the original RoundProgress/AOEM/journal still validates and applies each block.
use super::*;
use crate::native_pipeline::consensus::{transport, wire::Context as VoteContext, ArchiveRead};

struct Cached {
    context: VoteContext,
    body_id: Hash,
    body: PreparedMessage,
    decision: PreparedMessage,
    precommitters: Arc<[Hash]>,
    pull_only: bool,
    body_pending: bool,
}
impl Cached {
    fn charge(&self) -> usize {
        self.body.byte_len()
            + self.decision.byte_len()
            + std::mem::size_of_val(self.precommitters.as_ref())
    }

    fn for_peer(&self) -> Self {
        Self {
            context: self.context,
            body_id: self.body_id,
            body: self.body.clone(),
            decision: self.decision.clone(),
            precommitters: self.precommitters.clone(),
            pull_only: self.pull_only,
            // Immutable checked wire bytes are shared, never peer demand or credit.
            body_pending: false,
        }
    }
}
struct Reading {
    context: VoteContext,
    read: ArchiveRead,
}
// Per requester, never copied with a shared archive. A repeated Decision
// request can overlap an automatic body transfer. Only the actual Delivered
// of that continuation covers one overlapping reply in the same session.
#[derive(Default)]
enum Continuation {
    #[default]
    Idle,
    Sending([u8; 16]),
    Delivered([u8; 16]),
}
impl Continuation {
    fn requested(&mut self, changed: bool) {
        if changed || matches!(self, Self::Delivered(_)) {
            *self = Self::Idle;
        }
    }

    fn delivered(&mut self, session: Option<[u8; 16]>) {
        if let Self::Sending(start) = *self {
            *self = if Some(start) == session {
                Self::Delivered(start)
            } else {
                Self::Idle
            };
        }
    }

    fn covers_reply(&mut self, session: Option<[u8; 16]>) -> bool {
        if let Self::Delivered(start) = *self {
            *self = Self::Idle;
            return Some(start) == session;
        }
        false
    }
}

#[derive(Default)]
pub(super) struct ArchivePeer {
    continuation: Continuation,
    requested: Option<VoteContext>,
    reading: Option<Reading>,
    cached: Option<Cached>,
    decision_pending: bool,
    round_reply_due: Option<Instant>,
    body_request: Option<Hash>,
    // A future body requested before its parent ACK must not lose its reply
    // responsibility when an ordinary archive request refreshes the hint.
    successor_body_request: Option<Hash>,
}
impl ArchivePeer {
    #[cfg(test)]
    pub(super) fn charge(&self) -> usize {
        self.cached.as_ref().map_or(0, Cached::charge)
    }
}

impl NativeLifecycle {
    #[cfg(test)]
    pub(crate) fn defer_archive_discovery_until_for_test(&mut self, due: Instant) {
        self.decision_due = Some(due);
    }

    // Retire the business obligation, not an already-admitted transport send.
    // Local cancellation has no remote reassembly-release message: abandoning
    // a partial object strands the peer's bounded slot until TTL. The SAME
    // sender therefore drains under its ORIGINAL deadline; poll_io returns its
    // real terminal state. Unsent work can be reclaimed immediately.
    fn retire_peer(
        &mut self,
        peer: usize,
        archive: bool,
        keep_archive_height: Option<u64>,
    ) -> Result<()> {
        let mut index = 0;
        while index < self.deliveries[peer].len() {
            let delivery = &mut self.deliveries[peer][index];
            if archive {
                // A requested live body can precede RequestDecision for the
                // SAME height. Preserve it on that first/context refresh.
                if keep_archive_height.is_none_or(|keep| {
                    delivery
                        .prepared
                        .height()
                        .is_none_or(|height| height < keep)
                }) {
                    delivery.archive = false;
                }
            } else if delivery
                .prepared
                .superseded(self.height, self.round, delivery.height)
            {
                delivery.realtime = false;
            }
            if delivery.archive || delivery.realtime {
                index += 1;
                continue;
            }
            if !delivery.retiring {
                crate::native_pipeline::profile::delivery_event(
                    "retired",
                    delivery.prepared.height().unwrap_or(0),
                    self.peers[peer],
                    delivery.prepared.fragment_id(),
                    0,
                );
            }
            if delivery.admitted {
                if !delivery.retiring {
                    delivery.retiring = true;
                    self.retired_sends += 1;
                }
                index += 1;
            } else {
                let done = self.deliveries[peer]
                    .remove(index)
                    .expect("retired queued delivery");
                self.bytes[peer] -= done.prepared.byte_len();
                self.retired_sends += 1;
            }
        }
        Ok(())
    }

    pub(super) fn retire_realtime(&mut self) -> Result<()> {
        for peer in 0..self.peers.len() {
            self.retire_peer(peer, false, None)?;
        }
        Ok(())
    }

    pub(super) fn request_decisions(&mut self, now: Instant) -> Result<bool> {
        if self.progress.is_recovering() || self.decision_due.is_some_and(|due| now < due) {
            return Ok(false);
        }
        self.decision_due = Some(
            now.checked_add(Duration::from_millis(250))
                .context("request deadline overflow")?,
        );
        // Requests grant no signing or head authority. The exact locally pinned
        // next parent is sufficient; no remote head announcement is trusted.
        let prepared = self.channel.prepare(&Message::RequestDecision {
            context: self.progress.context(),
        })?;
        for peer in 0..self.peers.len() {
            self.enqueue(peer, prepared.clone());
        }
        // A transport DONE may precede the server's archive readiness. Repeat
        // exact missing-body requests under the same bounded periodic budget.
        // The caller rotates sources before releasing the previous requests.
        Ok(true)
    }

    pub(super) fn request_archive(&mut self, peer: usize, requested: VoteContext) -> Result<()> {
        // NativeChannel has checked the domain/set. Keep shape checking explicit
        // before remembering an untrusted peer's requested parent.
        if requested.validate(&self.validators).is_err() {
            self.rejections
                .record(&mut self.rejected_messages, |r| &mut r.archive_context);
            return Ok(());
        }
        // Object delivery is not ordered: an admitted request from an older
        // height may finish draining after the next request. Do not let it
        // replace the responsibility already retained for this peer. Exact
        // retries can be transport-deduplicated, so the newer owner must live
        // independently of another application delivery of that request.
        // Requesters derive this context from the ACKed durable journal; an
        // original-database restart cannot legitimately regress its height.
        // This is only the current per-peer hint, not a chain-head authority or
        // permanent watermark. Same-height parents still require ArchiveRead.
        if self.archives[peer]
            .requested
            .is_some_and(|current| requested.height < current.height)
        {
            return Ok(());
        }
        let changed = self.archives[peer].requested != Some(requested);
        self.archives[peer].continuation.requested(changed);
        if changed {
            self.retire_peer(peer, true, Some(requested.height))?;
            self.archives[peer].requested = Some(requested);
            self.archives[peer].cached = None;
        }
        if self.archives[peer]
            .cached
            .as_ref()
            .is_some_and(|cache| cache.context == requested)
        {
            self.archives[peer].decision_pending = true;
        }
        Ok(())
    }

    pub(super) fn poll_archives(&mut self, pipeline: &CandidatePipeline) -> Result<()> {
        if self.peers.is_empty() || self.progress.is_recovering() {
            return Ok(());
        }
        let peer = self.archive_turn;
        self.archive_turn = (peer + 1) % self.peers.len();
        if let (Some(context), Some(head)) = (self.archives[peer].requested, self.progress.head()) {
            if context.height <= head.height
                && !self.archives[peer]
                    .cached
                    .as_ref()
                    .is_some_and(|cached| cached.context == context)
            {
                // poll_inner has checked this lifecycle's pipeline owner. The
                // exact context binds chain/genesis/protocol/epoch/set/parents,
                // and the actual ACKed head still bounds the requested height.
                // Acquire BEFORE body response so an existing checked recovery
                // wrapper is not needlessly re-encoded from a live body.
                if let Some(cached) = self.archives.iter().find_map(|state| {
                    state
                        .cached
                        .as_ref()
                        .filter(|cached| cached.context == context)
                        .map(Cached::for_peer)
                }) {
                    self.archives[peer].cached = Some(cached);
                    self.archives[peer].decision_pending = true;
                    self.archive_cache_reused += 1;
                }
            }
        }
        self.poll_body_response(peer)?;
        if let Some(reading) = &mut self.archives[peer].reading {
            if let Some(result) = reading.read.poll(pipeline)? {
                let context = reading.context;
                self.archives[peer].reading = None;
                if let Some(block) = result {
                    if self
                        .archives
                        .iter()
                        .any(|state| state.requested == Some(context))
                    {
                        if block.context() != context {
                            // The peer's arbitrary parent is not our decided
                            // prefix. Never synthesize a response for it.
                            for state in &mut self.archives {
                                if state.requested == Some(context) {
                                    self.rejections.record(&mut self.rejected_messages, |r| {
                                        &mut r.archive_parent
                                    });
                                    state.requested = None;
                                }
                            }
                        } else {
                            let body = transport::stored_body(block.stored(), self.codec)?;
                            let body_id = transport::candidate_body_id(&body, self.codec)?;
                            let body = self.channel.prepare_recovery_reply(&body)?;
                            let decision =
                                self.channel.prepare_recovery_reply(&Message::Decision {
                                    proposal: block.proposal().clone(),
                                    certificate: block.certificate().clone(),
                                    body_id,
                                })?;
                            let cached = Cached {
                                context,
                                body_id,
                                body,
                                decision,
                                precommitters: block
                                    .certificate()
                                    .votes
                                    .iter()
                                    .map(|vote| vote.validator_id)
                                    .collect::<Vec<_>>()
                                    .into(),
                                // RequestDecision fans out. Only the receiver selects a
                                // body source, even without application references.
                                pull_only: block.stored().is_application_grant(),
                                body_pending: false,
                            };
                            // One cache per peer has a separate, explicit bound
                            // of two canonical wire messages. Delivery queues
                            // retain their original independent count/byte cap.
                            ensure!(
                                cached.charge() <= self.codec.message_bytes.saturating_mul(2),
                                "archive exceeds peer cache budget"
                            );
                            // The original requester may already have advanced.
                            // Its accepted read was still drained above; hand
                            // the checked result to every remaining exact-context
                            // waiter, without replacing another peer's ACK state
                            // or abandoning an already accepted read ticket.
                            for (index, state) in self.archives.iter_mut().enumerate() {
                                if state.requested == Some(context)
                                    && !state
                                        .cached
                                        .as_ref()
                                        .is_some_and(|existing| existing.context == context)
                                {
                                    state.cached = Some(cached.for_peer());
                                    state.decision_pending = true;
                                    if index != peer {
                                        self.archive_cache_reused += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if self.archives[peer].decision_pending {
            if let Some(prepared) = self.archives[peer]
                .cached
                .as_ref()
                .map(|c| c.decision.clone())
            {
                if self.enqueue_kind(peer, prepared, true) {
                    self.archives[peer].decision_pending = false;
                    self.archive_decisions += 1;
                }
            }
        }
        self.poll_archive_body(peer);
        let Some(context) = self.archives[peer].requested else {
            return Ok(());
        };
        let Some(head) = self.progress.head() else {
            return Ok(());
        };
        if context.height > head.height
            || self.archives[peer].reading.is_some()
            || self.archives[peer]
                .cached
                .as_ref()
                .is_some_and(|c| c.context == context)
        {
            return Ok(());
        }
        if self.archives.iter().any(|state| {
            state
                .reading
                .as_ref()
                .is_some_and(|reading| reading.context == context)
        }) {
            // No extra queue or ticket: this peer retains its original request,
            // and round-robin polling continues to drain the read's owner even
            // when that owner's requested context changes in the meantime.
            return Ok(());
        }
        self.archives[peer].reading = Some(Reading {
            context,
            read: ArchiveRead::new(
                context.height,
                head,
                self.progress.context(),
                Arc::new(self.validators.clone()),
            )?,
        });
        self.archive_reads_started += 1;
        Ok(())
    }

    pub(super) fn poll_round_recovery_reply(&mut self, now: Instant) {
        if self.peers.is_empty() || self.progress.is_recovering() {
            return;
        }
        let peer = (self.archive_turn + self.peers.len() - 1) % self.peers.len();
        let state = &mut self.archives[peer];
        if state.requested != Some(self.progress.context())
            || state.round_reply_due.is_some_and(|due| now < due)
        {
            return;
        }
        // Optional reply to an existing exact-parent recovery request. Share
        // auxiliary delivery limits and never reserve durable outbox capacity.
        state.round_reply_due = now.checked_add(Duration::from_secs(5));
        // An exact-parent request may come from a peer with an empty collector
        // after a restart. Reuse our original acknowledged votes for this round,
        // even when neither side has enough signers to build a far-round reply.
        for (slot, phase) in [Phase::Prevote, Phase::Precommit].into_iter().enumerate() {
            if self.round_recovery_votes[slot].is_none() {
                self.round_recovery_votes[slot] = self
                    .progress
                    .current_local_vote(phase)
                    .and_then(|vote| self.channel.prepare(&Message::Vote(vote)).ok());
            }
            if let Some(prepared) = self.round_recovery_votes[slot].clone() {
                self.enqueue_kind(peer, prepared, true);
            }
        }
        if let Some(reply) = self.progress.current_far_round_reply() {
            if let Ok(prepared) = self.channel.prepare(&reply) {
                self.enqueue(peer, prepared);
            }
        }
    }

    pub(super) fn remember_body_request(&mut self, peer: usize, body_id: Hash) {
        // Keep an exact archive pull on its checked owner even under queue
        // pressure. An unrelated later hint cannot overwrite this demand.
        let state = &mut self.archives[peer];
        if let Some(cached) = &mut state.cached {
            if cached.pull_only
                && cached.body_id == body_id
                && state.requested == Some(cached.context)
            {
                cached.body_pending = true;
                if state.body_request == Some(body_id) {
                    state.body_request = None;
                }
                return;
            }
        }
        // A hint is not an accepted transaction or durable evidence. Repeated
        // requests coalesce at one exact ID per configured peer; older missing
        // hints can be repeated by the requester's existing bounded retry.
        if self
            .bodies
            .successor_response(body_id, &self.progress)
            .is_some()
        {
            self.archives[peer].successor_body_request = Some(body_id);
        } else {
            self.archives[peer].body_request = Some(body_id);
        }
    }

    // Called ONLY for the original sender's actual Delivered completion.
    // A periodic RequestDecision reaches every peer. Its DONE acknowledges
    // the decision alone. Only the receiver knows whether it already has
    // the NUAP body from another source. Its existing missing-body
    // owner pulls from an authenticated source and rotates on failed repair.
    pub(super) fn archive_delivery_completed(&mut self, peer: usize, fragment: Hash) {
        let session = self.channel.session_id(peer);
        let state = &mut self.archives[peer];
        let Some(cached) = &mut state.cached else {
            return;
        };
        if state.requested != Some(cached.context) {
            return;
        }
        if fragment == cached.body.fragment_id() {
            state.continuation.delivered(session);
            cached.body_pending = false;
        } else if fragment == cached.decision.fragment_id() {
            if cached.pull_only {
                // Do not arm a speculative copy or clear an explicit pull.
                return;
            }
            // This exact checked PRECOMMIT proves the peer already persisted
            // the candidate before voting. Decision delivery alone proves no
            // such possession. Explicit RequestBody still serves full bytes,
            // including after a voter restarts and needs its original store.
            if cached.precommitters.contains(&self.peers[peer]) {
                return;
            }
            // Any new request after DONE reopens repair. Explicit RequestBody
            // is independent and never consumes this overlap credit.
            if state.continuation.covers_reply(session) {
                return;
            }
            cached.body_pending = true;
            crate::native_pipeline::profile::delivery_event(
                "archive_body_ready_after_decision_done",
                cached.context.height,
                self.peers[peer],
                cached.body.fragment_id(),
                2,
            );
        }
    }

    fn poll_archive_body(&mut self, peer: usize) {
        let prepared = self.archives[peer].cached.as_ref().and_then(|cached| {
            (cached.body_pending && Some(cached.context) == self.archives[peer].requested)
                .then(|| cached.body.clone())
        });
        if let Some(prepared) = prepared {
            let before = self.deliveries[peer].len();
            if self.enqueue_kind(peer, prepared, true) {
                self.archives[peer]
                    .cached
                    .as_mut()
                    .expect("retained archive")
                    .body_pending = false;
                // enqueue_kind may have merely attached an archive purpose
                // to a pre-existing send. Never credit such a send as fresh.
                if self.deliveries[peer].len() > before {
                    self.served_bodies += 1;
                    if !self.archives[peer]
                        .cached
                        .as_ref()
                        .is_some_and(|c| c.pull_only)
                        && self.legacy_application_hints_enabled()
                    {
                        if let Some(session) = self.channel.session_id(peer) {
                            self.archives[peer].continuation = Continuation::Sending(session);
                        }
                    }
                }
            }
        }
    }

    fn poll_body_response(&mut self, peer: usize) -> Result<()> {
        let successor = self.archives[peer].successor_body_request.is_some();
        let Some(body_id) = self.archives[peer]
            .successor_body_request
            .or(self.archives[peer].body_request)
        else {
            return Ok(());
        };
        let archive = self.archives[peer]
            .cached
            .as_ref()
            .filter(|c| c.body_id == body_id && Some(c.context) == self.archives[peer].requested)
            .map(|c| c.body.clone());
        let mut reply_source = None;
        let prepared = if let Some(prepared) = archive {
            prepared
        } else if let Some(body) = self.bodies.response(body_id, &self.progress) {
            // Several peers request the same full proposal independently.
            // Require the live owner above on every request. Reuse only the
            // recovery encoding for that exact immutable allocation on this
            // channel, never a diagnostic digest or an unverified peer ID.
            let source = Arc::downgrade(&body);
            let shared = self.deliveries.iter().flatten().find_map(|delivery| {
                delivery
                    .reply_source
                    .as_ref()
                    .filter(|other| other.ptr_eq(&source))
                    .map(|_| delivery.prepared.clone())
            });
            reply_source = Some(source);
            match shared {
                Some(prepared) => {
                    self.live_reply_encodes_saved = self.live_reply_encodes_saved.saturating_add(1);
                    prepared
                }
                None => self.channel.prepare_recovery_reply(&body)?,
            }
        } else {
            if successor {
                // A retired optional fork must not keep this peer's ordinary
                // archive request behind an input this owner no longer holds.
                self.archives[peer].successor_body_request = None;
                return self.poll_body_response(peer);
            }
            return Ok(());
        };
        // Purpose, not the source cache, owns the requested reply. Advancing
        // the local realtime height cannot cancel the peer's recovery work.
        let fragment = prepared.fragment_id();
        if self.enqueue_kind(peer, prepared, true) {
            // Acquiring a new peer still reserves all of its own bytes and
            // credits, even if the backing object was already prepared.
            if let Some(source) = reply_source {
                if let Some(delivery) = self.deliveries[peer]
                    .iter_mut()
                    .find(|delivery| delivery.prepared.fragment_id() == fragment)
                {
                    delivery.reply_source = Some(source);
                }
            }
            if successor {
                self.archives[peer].successor_body_request = None;
            } else {
                self.archives[peer].body_request = None;
            }
            self.served_bodies += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
