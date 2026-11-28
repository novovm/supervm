//! Bounded registration intake on the existing native input and candidate owners.
use super::*;
use crate::native_pipeline::{
    business::uca_registration,
    pipeline::{PipelineTicket, Submission},
};
use novovm_protocol::{
    native_query::{RegistrationStatusV1, UcaIdentityIdV1},
    uca_registration::SignedUcaRegistrationV1,
};
use sha2::{Digest, Sha256};

pub(super) const MAX_IN_FLIGHT: usize = 16;
const MAX_RECENT_OUTCOMES: usize = 256;
const FANOUT_RETRY_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct RegistrationQueue {
    entries: VecDeque<RegistrationIntake>,
    queued_bytes: usize,
    // Retain at least a full recent block, including a larger valid peer proposal.
    observed_batch_size: usize,
    outcomes: BTreeMap<Hash, RegistrationStatusV1>,
    recent: VecDeque<Hash>,
    gathering: Option<(Position, Instant)>,
}

struct RegistrationIntake {
    hash: Hash,
    identity: UcaIdentityIdV1,
    raw: Vec<u8>,
    valid_until_height: u64,
    broadcast: bool,
    fanout: Option<(Arc<Message>, Vec<bool>)>,
    last_fanout: Option<Instant>,
    parent: Option<ParentPoint>,
    ticket: Option<PipelineTicket>,
    verified: bool,
}

impl RegistrationQueue {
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

    pub(super) fn publish(&mut self, raws: &[Vec<u8>], point: ParentPoint) -> Result<()> {
        let mut winners = BTreeMap::new();
        let mut ordered = Vec::with_capacity(raws.len());
        for raw in raws {
            let (signed, _) = SignedUcaRegistrationV1::decode_command(raw)?;
            let hash: Hash = Sha256::digest(raw).into();
            winners.insert(signed.intent.identity.as_str().to_owned(), hash);
            ordered.push(hash);
        }
        self.observed_batch_size = self.observed_batch_size.max(ordered.len());
        for _ in 0..self.entries.len() {
            let entry = self.pop();
            match winners.get(entry.identity.as_str()) {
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
        let (signed, command) = SignedUcaRegistrationV1::decode_command(raw)?;
        ensure!(
            signed.intent.chain_id == vote.chain_id
                && signed.intent.genesis == vote.genesis_config_commitment,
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
                novovm_protocol::uca_registration::RegistrationCommand::Register => true,
                novovm_protocol::uca_registration::RegistrationCommand::ClaimNumber =>
                    uca_registration::supports_numbered_registration(&context),
                novovm_protocol::uca_registration::RegistrationCommand::ClaimOrigin =>
                    uca_registration::supports_origin_registration(&context),
            },
            "number claims are not active"
        );
        if !(signed.intent.valid_from_height..signed.intent.valid_until_height)
            .contains(&vote.height)
        {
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
        let origin_enabled = uca_registration::supports_origin_registration(&context);
        let capacity = if origin_enabled {
            self.batch_size.max(MAX_IN_FLIGHT)
        } else {
            MAX_IN_FLIGHT
        };
        let full_bytes = origin_enabled
            && raw.len() + queue.queued_bytes
                > super::super::uca_body_byte_limit(super::super::NATIVE_ASSET_MAX_ROWS);
        if queue.entries.len() >= capacity || full_bytes {
            queue.record(hash, RegistrationStatusV1::RetryQueueFull);
            anyhow::bail!("registration queue full; retry the same signed request");
        }
        queue.push(RegistrationIntake {
            hash,
            identity: signed.intent.identity,
            raw: raw.to_vec(),
            valid_until_height: signed.intent.valid_until_height,
            broadcast,
            fanout: None,
            last_fanout: None,
            parent: None,
            ticket: None,
            verified: false,
        });
        Ok(())
    }

    pub(super) fn poll_registration(&mut self, now: Instant) -> Result<bool> {
        if self.registrations.entries.is_empty() {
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
        // The original pipeline offers exactly one background permit.
        let mut may_verify = !self
            .registrations
            .entries
            .iter()
            .any(|entry| entry.ticket.is_some());
        let batch = uca_registration::supports_origin_registration(&context);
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
            if work.broadcast {
                self.poll_registration_fanout(&mut work, now)?;
            }
            self.registrations.push(work);
        }
        if !may_offer {
            return Ok(false);
        }
        let limit = if batch {
            self.batch_size.min(
                self.node.pipeline.capture_budget().keys
                    / uca_registration::ORIGIN_REGISTRATION_ROW_KEYS,
            )
        } else {
            1
        };
        if limit == 0 {
            return Ok(false);
        }
        let mut identities = std::collections::BTreeSet::new();
        let mut selected = Vec::new();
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
        // Under backlog, give the existing verification worker a short chance to
        // finish the next distinct identity. A lone ready request never waits.
        if batch
            && selected.len() < limit
            && self
                .registrations
                .entries
                .iter()
                .any(|row| !row.verified && !identities.contains(row.identity.as_str()))
        {
            let gathering = &mut self.registrations.gathering;
            if gathering.is_none_or(|(seen, _)| seen != position) {
                *gathering = Some((position, now));
            }
            if gathering.is_some_and(|(_, since)| {
                now.saturating_duration_since(since) < Duration::from_millis(50)
            }) {
                return Ok(false);
            }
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
        self.registrations.gathering = None;
        Ok(true)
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
            || !self
                .node
                .pipeline
                .business_schedule
                .as_ref()
                .is_some_and(|schedule| schedule.matches(&context, vote, parent))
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
            Ok(Submission::Accepted(ticket)) => work.ticket = Some(ticket),
            Ok(Submission::Backpressured(_)) => (),
            Err(_) => {
                self.gossip_rejected += 1;
                self.registrations
                    .record(work.hash, RegistrationStatusV1::RetryVerification);
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn poll_registration_fanout(
        &mut self,
        work: &mut RegistrationIntake,
        now: Instant,
    ) -> Result<()> {
        if work.fanout.is_none() {
            let peers = self
                .node
                .controller
                .transactions_available_recipients()
                .len();
            work.fanout = Some((
                self.node
                    .controller
                    .transactions_message(vec![work.raw.clone()])?,
                vec![true; peers],
            ));
        }
        let (message, requested) = work.fanout.as_mut().expect("prepared registration gossip");
        if requested.iter().any(|peer| *peer) {
            if let Some(accepted) = self
                .node
                .controller
                .try_submit_transactions_to(message, requested)?
            {
                for (wanted, accepted) in requested.iter_mut().zip(accepted) {
                    *wanted &= !accepted;
                }
            }
        }
        if !requested.iter().any(|peer| *peer) {
            work.broadcast = false;
            work.fanout = None;
            work.last_fanout = Some(now);
        }
        Ok(())
    }
}
