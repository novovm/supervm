//! Bounded registration intake on the existing native input and candidate owners.
use super::*;
use crate::native_pipeline::{
    business::uca_registration,
    consensus::business_activation::matches_configured,
    pipeline::{PipelineTicket, Submission},
};
use novovm_protocol::{
    native_economics::reward::packet::is_packet,
    native_query::{RegistrationStatusV1, UcaIdentityIdV1},
    uca_enrollment::decode_registration_intake,
    uca_registration::RegistrationCommand,
};
use sha2::{Digest, Sha256};

const MAX_RECENT_OUTCOMES: usize = 256;
const FANOUT_RETRY_INTERVAL: Duration = Duration::from_secs(1);

#[cfg(test)]
#[derive(Default)]
pub(super) struct RegistrationLoadTrace {
    start: Option<Instant>,
    first: [Option<(u64, u64, u64)>; 4],
    pub(super) max_group_rows: usize,
}

#[cfg(test)]
impl RegistrationLoadTrace {
    pub(super) fn start(&mut self, start: Instant) {
        self.start = Some(start);
        self.first = [None; 4];
        self.max_group_rows = 0;
    }

    fn mark(&mut self, phase: usize, height: u64, round: u64) {
        if let Some(start) = self.start {
            self.first[phase]
                .get_or_insert_with(|| (start.elapsed().as_micros() as u64, height, round));
        }
    }

    pub(super) fn milestones(&self) -> [Option<(u64, u64, u64)>; 4] {
        self.first
    }
}

#[derive(Default)]
pub(super) struct RegistrationQueue {
    entries: VecDeque<RegistrationIntake>,
    queued_bytes: usize,
    byte_budget: usize,
    #[cfg(test)]
    pub(super) load_counts: [usize; 2],
    #[cfg(test)]
    pub(super) load_trace: RegistrationLoadTrace,
    // Retain at least a full recent block, including a larger valid peer proposal.
    observed_batch_size: usize,
    outcomes: BTreeMap<Hash, RegistrationStatusV1>,
    recent: VecDeque<Hash>,
    group: Option<RegistrationVerificationGroup>,
    smaller_group: Option<(ParentPoint, usize)>,
    feedback: RegistrationBatchFeedback,
    // Used only while this native transport is awaiting its own first grant.
    // Shared by live publication and the original verified archive replay.
    #[cfg(feature = "iroh-transport")]
    watch_device: Option<Vec<u8>>,
    #[cfg(feature = "iroh-transport")]
    pub(super) own_enrollment: Option<(
        novovm_protocol::uca_number::ProofPositionV2,
        UcaIdentityIdV1,
    )>,
}

#[derive(Default)]
struct RegistrationBatchFeedback {
    target_rows: usize,
    last_full_batch: Option<(usize, Duration)>,
}

impl RegistrationBatchFeedback {
    fn complete(&mut self, rows: usize, elapsed: Duration, row_budget: usize) {
        if let Some((previous_rows, previous_elapsed)) = self.last_full_batch {
            if rows > previous_rows
                && elapsed.as_nanos().saturating_mul(previous_rows as u128)
                    >= previous_elapsed.as_nanos().saturating_mul(rows as u128)
            {
                // Under backlog, keep the smaller dispatch when widening did
                // not improve throughput. Continue probing after real work.
                self.target_rows = previous_rows;
                return;
            }
        }
        self.last_full_batch = Some((rows, elapsed));
        self.target_rows = rows.saturating_mul(2).min(row_budget);
    }
}

/// One bounded request to the existing candidate owner, against one parent.
struct RegistrationVerificationGroup {
    parent: ParentPoint,
    hashes: std::collections::BTreeSet<Hash>,
    ticket: PipelineTicket,
    measure_from: Option<Instant>,
}

struct RegistrationIntake {
    hash: Hash,
    identity: UcaIdentityIdV1,
    raw: Vec<u8>,
    valid_until_height: u64,
    group_eligible: bool,
    broadcast: bool,
    fanout_remaining: Option<Vec<bool>>,
    last_fanout: Option<Instant>,
    parent: Option<ParentPoint>,
    ticket: Option<PipelineTicket>,
    verified: bool,
}

impl RegistrationQueue {
    pub(super) fn with_budget(self, workers: usize, byte_budget: usize) -> Self {
        Self {
            byte_budget,
            feedback: RegistrationBatchFeedback {
                target_rows: workers.max(2),
                last_full_batch: None,
            },
            ..self
        }
    }

    #[cfg(test)]
    pub(super) fn capacity_bytes(&self) -> usize {
        self.byte_budget
    }

    pub(super) fn verified_at(&self, parent: ParentPoint) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.verified && entry.parent == Some(parent))
    }

    pub(super) fn status(&self, hash: &Hash) -> RegistrationStatusV1 {
        if let Some(entry) = self.entries.iter().find(|entry| &entry.hash == hash) {
            return if entry.verified {
                RegistrationStatusV1::Verified
            } else {
                RegistrationStatusV1::Received
            };
        }
        self.outcomes
            .get(hash)
            .copied()
            .unwrap_or(RegistrationStatusV1::NotRecent)
    }

    fn record(&mut self, hash: Hash, status: RegistrationStatusV1) {
        if self.outcomes.insert(hash, status).is_none() {
            self.recent.push_back(hash);
        }
        if self.recent.len() > MAX_RECENT_OUTCOMES.max(self.observed_batch_size) {
            if let Some(oldest) = self.recent.pop_front() {
                self.outcomes.remove(&oldest);
            }
        }
    }

    fn push(&mut self, entry: RegistrationIntake) {
        self.queued_bytes += entry.raw.len();
        self.entries.push_back(entry);
    }

    fn pop(&mut self) -> RegistrationIntake {
        let entry = self.entries.pop_front().expect("registration entry");
        self.queued_bytes -= entry.raw.len();
        entry
    }

    #[cfg(feature = "iroh-transport")]
    pub(in crate::native_pipeline::service) fn watch_device(&mut self, public: &[u8]) {
        if self.own_enrollment.is_none() && self.watch_device.is_none() {
            self.watch_device = Some(public.to_vec());
        }
    }

    pub(super) fn publish(
        &mut self,
        stored: &crate::native_pipeline::persistence::StoredCandidate,
        point: ParentPoint,
    ) -> Result<()> {
        let raws = stored.raw_transactions();
        let mut winners = BTreeMap::new();
        let mut ordered = Vec::with_capacity(raws.len());
        #[cfg(feature = "iroh-transport")]
        let mut own = None;
        for raw in raws {
            let first = novovm_protocol::uca_enrollment::decode_first_enrollment(raw)?;
            let intent = if let Some(first) = first {
                #[cfg(feature = "iroh-transport")]
                if own.is_none()
                    && self.watch_device.as_deref() == Some(first.device_public_key.as_slice())
                    // Under V16 a reward packet only settles an earlier identity.
                    && !(is_packet(raw) && uca_registration::supports_deferred_enrollment(stored.context()))
                {
                    use novovm_protocol::uca_number::{ProofPositionV2, UcaOriginV1};
                    let registration = &first.intent.registration;
                    ensure!(
                        registration.chain_id == stored.context().chain_id
                            && registration.genesis == stored.context().genesis_config_commitment,
                        "local enrollment domain mismatch"
                    );
                    own = Some((
                        ProofPositionV2::identity(UcaOriginV1 {
                            height: point.height,
                            index: u32::try_from(ordered.len())?,
                        }),
                        registration.identity.clone(),
                    ));
                }
                first.intent.registration
            } else {
                decode_registration_intake(raw)?.0
            };
            let hash: Hash = Sha256::digest(raw).into();
            winners.insert((intent.identity.as_str().to_owned(), is_packet(raw)), hash);
            ordered.push(hash);
        }
        #[cfg(feature = "iroh-transport")]
        if own.is_some() {
            self.own_enrollment = own;
            self.watch_device = None;
        }
        self.observed_batch_size = self.observed_batch_size.max(ordered.len());
        for _ in 0..self.entries.len() {
            let entry = self.pop();
            match winners.get(&(entry.identity.as_str().to_owned(), is_packet(&entry.raw))) {
                None => self.push(entry),
                Some(winner) if winner != &entry.hash => {
                    self.record(entry.hash, RegistrationStatusV1::IdentityAlreadyRegistered)
                }
                _ => (),
            }
        }
        for hash in ordered {
            self.record(
                hash,
                RegistrationStatusV1::Finalized {
                    height: point.height,
                    block_hash: point.block_hash,
                },
            );
        }
        Ok(())
    }
}

impl RpcLifecycle {
    pub(super) fn receive_registration(
        &mut self,
        raw: &[u8],
        broadcast: bool,
        now: Instant,
    ) -> Result<()> {
        let vote = self.node.controller.context();
        let context = self.node.business_context(vote.height);
        ensure!(
            uca_registration::is_profile(&context),
            "native registration rules are not active"
        );
        let (intent, command) = decode_registration_intake(raw)?;
        ensure!(
            uca_registration::is_economic_enrollment_profile(&context)
                == novovm_protocol::native_economics::reward::packet::is_economic_wire(raw),
            "paid enrollment requires the economic command under the active rules"
        );
        ensure!(
            intent.chain_id == vote.chain_id && intent.genesis == vote.genesis_config_commitment,
            "registration command not valid for the current chain"
        );
        let hash = Sha256::digest(raw).into();
        let queue = &mut self.registrations;
        if matches!(
            queue.status(&hash),
            RegistrationStatusV1::Finalized { .. }
                | RegistrationStatusV1::IdentityAlreadyRegistered
        ) {
            return Ok(());
        }
        ensure!(
            match command {
                None => uca_registration::supports_first_enrollment(&context),
                Some(RegistrationCommand::Register) =>
                    !uca_registration::supports_first_enrollment(&context),
                Some(RegistrationCommand::ClaimNumber) =>
                    uca_registration::supports_numbered_registration(&context),
                Some(RegistrationCommand::ClaimOrigin) =>
                    uca_registration::supports_origin_registration(&context),
            },
            "registration command is not active under these rules"
        );
        // A settlement proves a historical registration at its original height.
        // Its proof is live only at this exact parent. Never extend identity validity.
        let (authorization_height, valid_until_height) =
            if uca_registration::supports_deferred_enrollment(&context) && is_packet(raw) {
                let parent = self.node.controller.parent();
                let mut captured = context;
                captured.parent_height = parent.height;
                captured.parent_state_root = parent.state_root;
                let packet = uca_registration::paid_enrollment::settlement::decode_settlement(
                    &captured, raw,
                )?;
                (
                    packet.context.position.height,
                    vote.height
                        .checked_add(1)
                        .ok_or_else(|| anyhow::anyhow!("settlement height overflow"))?,
                )
            } else {
                (vote.height, intent.valid_until_height)
            };
        if !(intent.valid_from_height..intent.valid_until_height).contains(&authorization_height) {
            queue.record(hash, RegistrationStatusV1::OutsideValidityWindow);
            anyhow::bail!("registration command not valid for the current height");
        }
        if let Some(entry) = queue.entries.iter_mut().find(|entry| entry.hash == hash) {
            // A fresh client request can repair fanout lost to peer backpressure.
            entry.broadcast |= broadcast
                && entry.last_fanout.is_none_or(|last| {
                    now.saturating_duration_since(last) >= FANOUT_RETRY_INTERVAL
                });
            return Ok(());
        }
        // A valid origin claim may exceed a small node's rolling byte budget.
        // It can use the empty queue by itself and follows the original wire bounds.
        if !queue.entries.is_empty()
            && raw.len() > queue.byte_budget.saturating_sub(queue.queued_bytes)
        {
            #[cfg(test)]
            {
                queue.load_counts[1] += 1;
            }
            queue.record(hash, RegistrationStatusV1::RetryQueueFull);
            anyhow::bail!("registration queue full; retry the same signed request");
        }
        #[cfg(test)]
        {
            queue.load_counts[0] += 1;
            queue
                .load_trace
                .mark(0, vote.height, self.node.controller.round());
        }
        queue.push(RegistrationIntake {
            hash,
            identity: intent.identity,
            raw: raw.to_vec(),
            valid_until_height,
            group_eligible: matches!(command, None | Some(RegistrationCommand::Register)),
            broadcast,
            fanout_remaining: None,
            last_fanout: None,
            parent: None,
            ticket: None,
            verified: false,
        });
        Ok(())
    }

    fn registration_batch_rows(&self) -> usize {
        let height = self.node.controller.context().height;
        let context = self.node.business_context(height);
        let row_keys = if uca_registration::supports_founder_enrollment(&context) {
            uca_registration::origin_batch::FOUNDER_ENROLLMENT_ROW_KEYS
        } else if uca_registration::supports_paid_enrollment(&context) {
            uca_registration::paid_enrollment::ROW_KEYS
        } else if uca_registration::supports_first_enrollment(&context) {
            uca_registration::origin_batch::FIRST_ENROLLMENT_ROW_KEYS
        } else {
            uca_registration::ORIGIN_REGISTRATION_ROW_KEYS
        };
        let row_keys = row_keys + usize::from(uca_registration::supports_phone_recovery(&context));
        self.batch_size
            .min(self.node.pipeline.capture_budget().keys / row_keys)
    }

    pub(super) fn poll_registration(&mut self, now: Instant) -> Result<bool> {
        if self.registrations.entries.is_empty() {
            self.registrations.group = None;
            self.registrations.smaller_group = None;
            return Ok(false);
        }
        let vote = self.node.controller.context();
        let parent = self.node.controller.parent();
        let Some(context) = self.body_context(vote.height, parent)? else {
            return Ok(false);
        };
        let position = Position {
            height: vote.height,
            parent,
            round: self.node.controller.round(),
            source: None,
        };
        let may_offer = self.offered != Some(position) && self.node.controller.is_local_leader()?;
        let batch = uca_registration::supports_origin_registration(&context)
            && !uca_registration::supports_founder_enrollment(&context);
        if batch {
            self.poll_registration_group(context, vote, parent, now)?;
        }
        // One background permit is shared by V8 groups and single-row fallback.
        let mut may_verify = self.registrations.group.is_none()
            && !self
                .registrations
                .entries
                .iter()
                .any(|entry| entry.ticket.is_some());
        for _ in 0..self.registrations.entries.len() {
            let mut work = self.registrations.pop();
            if vote.height >= work.valid_until_height {
                self.registrations
                    .record(work.hash, RegistrationStatusV1::OutsideValidityWindow);
                continue;
            }
            if !self.poll_registration_verification(
                &mut work,
                context,
                vote,
                parent,
                &mut may_verify,
            )? {
                self.registrations.push(work);
                continue;
            }
            if !work.verified {
                continue;
            }
            self.registrations.push(work);
        }
        self.poll_registration_fanout(batch, now)?;
        if !may_offer {
            return Ok(false);
        }
        let limit = if batch {
            self.registration_batch_rows()
        } else {
            1
        };
        if limit == 0 {
            return Ok(false);
        }
        let mut identities = std::collections::BTreeSet::new();
        let mut selected = Vec::new();
        let mut settlement = None;
        let mut hashes = Vec::new();
        let mut bytes = 0;
        let body_limit = super::super::uca_body_byte_limit(super::super::NATIVE_ASSET_MAX_ROWS);
        for row in &self.registrations.entries {
            if !row.verified
                || row.parent != Some(parent)
                || identities.contains(row.identity.as_str())
            {
                continue;
            }
            // Never propose a mixed identity/settlement batch even when both
            // groups have independently passed verification at the same parent.
            if uca_registration::supports_deferred_enrollment(&context) {
                let kind = is_packet(&row.raw);
                if *settlement.get_or_insert(kind) != kind {
                    continue;
                }
            }
            if bytes + row.raw.len() > body_limit || selected.len() == limit {
                break;
            }
            bytes += row.raw.len();
            identities.insert(row.identity.as_str());
            selected.push(&row.raw);
            hashes.push(row.hash);
        }
        if selected.is_empty() {
            return Ok(false);
        }
        let raw_transactions = selected.into_iter().cloned().collect();
        let Some(context) = self.proposal_context(position)? else {
            return Ok(false);
        };
        let message = Arc::new(Message::Body {
            context,
            raw_transactions,
        });
        if !self.node.controller.offer(&message)? {
            return Ok(false);
        }
        self.offer = Some(LocalOffer {
            position,
            message,
            hashes,
        });
        self.offered = Some(position);
        #[cfg(test)]
        self.registrations
            .load_trace
            .mark(3, position.height, position.round);
        Ok(true)
    }

    fn poll_registration_group(
        &mut self,
        context: crate::native_pipeline::execution::plan::BatchContext,
        vote: VoteContext,
        parent: ParentPoint,
        now: Instant,
    ) -> Result<()> {
        let row_budget = self.registration_batch_rows();
        if let Some(group) = self.registrations.group.as_mut() {
            let success = match group.ticket.try_take() {
                Ok(None) => return Ok(()),
                Ok(Some(_)) => true,
                Err(_) => false,
            };
            let group = self
                .registrations
                .group
                .take()
                .expect("completed registration group");
            if group.parent == parent {
                if !success && group.hashes.len() > 2 {
                    // Isolate failures without taking a full block's worth of
                    // compatible requests through individual verification.
                    self.registrations.smaller_group =
                        Some((parent, group.hashes.len().div_ceil(2)));
                } else {
                    self.registrations.smaller_group = None;
                    if let Some(started) = group.measure_from.filter(|_| success) {
                        self.registrations.feedback.complete(
                            group.hashes.len(),
                            now.saturating_duration_since(started),
                            row_budget,
                        );
                    }
                    for entry in &mut self.registrations.entries {
                        if !group.hashes.contains(&entry.hash) {
                            continue;
                        }
                        if success {
                            entry.parent = Some(parent);
                            entry.verified = true;
                            self.gossip_verified += 1;
                            #[cfg(test)]
                            self.registrations.load_trace.mark(
                                2,
                                vote.height,
                                self.node.controller.round(),
                            );
                        } else {
                            entry.group_eligible = false;
                        }
                    }
                }
            }
        }
        if self.registrations.entries.iter().any(|entry| {
            let verified_at_parent = entry.verified && entry.parent == Some(parent);
            entry.ticket.is_some()
                || (!(entry.group_eligible || verified_at_parent)
                    && entry.valid_until_height > vote.height)
        }) || !matches_configured(
            self.node.pipeline.business_schedule.as_deref(),
            &context,
            vote,
            parent,
        ) {
            return Ok(());
        }
        let target = row_budget.min(self.registrations.feedback.target_rows);
        let retry_rows = self
            .registrations
            .smaller_group
            .filter(|(group_parent, _)| *group_parent == parent)
            .map(|(_, rows)| rows);
        let limit = retry_rows.map_or(target, |rows| rows.min(target));
        let mut distinct = std::collections::BTreeSet::new();
        let mut settlement = None;
        let candidates: Vec<_> = self
            .registrations
            .entries
            .iter()
            .filter(|entry| {
                entry.group_eligible
                    && entry.valid_until_height > vote.height
                    && !(entry.verified && entry.parent == Some(parent))
                    && (!uca_registration::supports_deferred_enrollment(&context) || {
                        let kind = is_packet(&entry.raw);
                        *settlement.get_or_insert(kind) == kind
                    })
                    && distinct.insert(entry.identity.as_str())
            })
            .take(limit)
            .collect();
        if candidates.len() < 2 {
            return Ok(());
        }
        let group_rows = candidates.len();
        let hashes = candidates.iter().map(|entry| entry.hash).collect();
        let raw_transactions = candidates.iter().map(|entry| entry.raw.clone()).collect();
        let body = Message::Body {
            context,
            raw_transactions,
        };
        let request = self.node.controller.registration_candidate_request(&body)?;
        if let Ok(Submission::Accepted(ticket)) =
            self.node.pipeline.try_submit_background_owned(request)
        {
            #[cfg(test)]
            {
                let trace = &mut self.registrations.load_trace;
                trace.max_group_rows = trace.max_group_rows.max(group_rows);
                trace.mark(1, vote.height, self.node.controller.round());
            }
            self.registrations.group = Some(RegistrationVerificationGroup {
                parent,
                hashes,
                ticket,
                measure_from: (retry_rows.is_none() && group_rows == target).then_some(now),
            });
        }
        Ok(())
    }

    /// Return true when verification finished, including an unsuccessful result.
    fn poll_registration_verification(
        &mut self,
        work: &mut RegistrationIntake,
        context: crate::native_pipeline::execution::plan::BatchContext,
        vote: VoteContext,
        parent: ParentPoint,
        may_verify: &mut bool,
    ) -> Result<bool> {
        if let Some(ticket) = work.ticket.as_mut() {
            let result = ticket.try_take();
            if matches!(result, Ok(None)) {
                return Ok(false);
            }
            work.ticket = None;
            if work.parent == Some(parent) {
                if let Err(error) = result {
                    #[cfg(test)]
                    if std::env::var_os("NOVOVM_TEST_REGISTRATION_DIAGNOSTIC").is_some() {
                        eprintln!(
                            "registration candidate rejected at {}: {error:#}",
                            vote.height
                        );
                    }
                    self.gossip_rejected += 1;
                    let outcome = if error.is::<uca_registration::IdentityAlreadyRegistered>() {
                        RegistrationStatusV1::IdentityAlreadyRegistered
                    } else {
                        RegistrationStatusV1::RetryVerification
                    };
                    self.registrations.record(work.hash, outcome);
                    return Ok(true);
                }
                work.verified = true;
                self.gossip_verified += 1;
                #[cfg(test)]
                self.registrations
                    .load_trace
                    .mark(2, vote.height, self.node.controller.round());
            }
        }
        if work.parent != Some(parent) {
            work.parent = Some(parent);
            work.verified = false;
        }
        if work.verified {
            return Ok(true);
        }
        if !*may_verify
            || !matches_configured(
                self.node.pipeline.business_schedule.as_deref(),
                &context,
                vote,
                parent,
            )
        {
            return Ok(false);
        }
        *may_verify = false;
        let body = Message::Body {
            context,
            raw_transactions: vec![work.raw.clone()],
        };
        let request = self.node.controller.registration_candidate_request(&body)?;
        match self.node.pipeline.try_submit_background_owned(request) {
            Ok(Submission::Accepted(ticket)) => {
                work.ticket = Some(ticket);
                #[cfg(test)]
                self.registrations
                    .load_trace
                    .mark(1, vote.height, self.node.controller.round());
            }
            Ok(Submission::Backpressured(_)) => (),
            Err(_rejected) => {
                #[cfg(test)]
                if std::env::var_os("NOVOVM_TEST_REGISTRATION_DIAGNOSTIC").is_some() {
                    eprintln!(
                        "registration admission rejected at {}: {:#}",
                        vote.height, _rejected.error
                    );
                }
                self.gossip_rejected += 1;
                self.registrations
                    .record(work.hash, RegistrationStatusV1::RetryVerification);
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn poll_registration_fanout(&mut self, batch: bool, now: Instant) -> Result<()> {
        if !self
            .registrations
            .entries
            .iter()
            .any(|entry| entry.broadcast && entry.verified)
        {
            return Ok(());
        }
        let available = self.node.controller.transactions_available_recipients();
        let limit = if batch {
            self.registration_batch_rows()
        } else {
            1
        };
        let body_limit = super::super::native_decode_limits(self.batch_size, true).body_bytes;
        let mut groups = BTreeMap::<(bool, Vec<bool>), (Vec<usize>, usize)>::new();
        for (index, entry) in self.registrations.entries.iter_mut().enumerate() {
            if !entry.broadcast || !entry.verified {
                continue;
            }
            let remaining = entry
                .fanout_remaining
                .get_or_insert_with(|| vec![true; available.len()]);
            if remaining.is_empty() {
                entry.broadcast = false;
                entry.fanout_remaining = None;
                entry.last_fanout = Some(now);
                continue;
            }
            let requested: Vec<_> = remaining
                .iter()
                .zip(&available)
                .map(|(wanted, ready)| *wanted && *ready)
                .collect();
            if requested.iter().any(|peer| *peer) {
                let (rows, bytes) = groups
                    .entry((is_packet(&entry.raw), requested))
                    .or_default();
                if rows.len() < limit && entry.raw.len() <= body_limit.saturating_sub(*bytes) {
                    rows.push(index);
                    *bytes += entry.raw.len();
                }
            }
        }
        for ((_, requested), (indices, _)) in groups {
            if indices.is_empty() {
                continue;
            }
            let raw = indices
                .iter()
                .map(|&index| self.registrations.entries[index].raw.clone())
                .collect();
            let message = self.node.controller.transactions_message(raw)?;
            let Some(accepted) = self
                .node
                .controller
                .try_submit_transactions_to(&message, &requested)?
            else {
                continue;
            };
            for index in indices {
                let entry = &mut self.registrations.entries[index];
                let remaining = entry
                    .fanout_remaining
                    .as_mut()
                    .expect("registration fanout recipients");
                for (wanted, accepted) in remaining.iter_mut().zip(&accepted) {
                    *wanted &= !accepted;
                }
                if !remaining.iter().any(|peer| *peer) {
                    entry.broadcast = false;
                    entry.fanout_remaining = None;
                    entry.last_fanout = Some(now);
                }
            }
        }
        Ok(())
    }
}
