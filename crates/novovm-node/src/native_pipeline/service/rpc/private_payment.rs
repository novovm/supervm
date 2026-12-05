//! Resident B2 intake and selection share the original body execution owner.
use super::*;
use crate::native_pipeline::{
    business::nov_privacy::note_state::{
        b2_receipt_codec, is_payment_profile, PrivateNovBatchStatePlan,
    },
    persistence::PacketBudget,
    pipeline::{FailureStage, PipelineFailure, PipelineTicket, Submission},
};
use sha2::{Digest, Sha256};

#[derive(Default)]
pub(super) struct Queue {
    parent: Option<ParentPoint>,
    entries: VecDeque<Entry>,
    bytes: usize,
}

struct Entry {
    hash: Hash,
    raw: Vec<u8>,
    writes: Vec<Vec<u8>>,
    keys: usize,
    charge: usize,
    verified: bool,
    ticket: Option<PipelineTicket>,
    fanout: Option<Vec<bool>>,
    client: bool,
}

impl Queue {
    pub(super) fn count_at(&self, parent: ParentPoint) -> usize {
        self.entries.len() * usize::from(self.parent == Some(parent))
    }

    pub(super) fn contains_at(&self, parent: ParentPoint, hash: Hash) -> bool {
        self.parent == Some(parent) && self.entries.iter().any(|entry| entry.hash == hash)
    }

    fn advance(&mut self, parent: ParentPoint) {
        if self.parent != Some(parent) {
            self.entries.clear();
            self.bytes = 0;
            self.parent = Some(parent);
        }
    }
}

impl RpcLifecycle {
    pub(super) fn receive_private_payment(&mut self, raw: &[u8], client: bool) -> Result<()> {
        let vote = self.node.controller.context();
        let parent = self.node.controller.parent();
        let context = self
            .body_context(vote.height, parent)?
            .context("private NOV intake requires an authenticated parent time")?;
        ensure!(
            !self.node.controller.is_recovering()
                && is_payment_profile(&context)
                && context.receipt_codec == b2_receipt_codec()
                && self.node.pipeline.private_payment.is_some()
                && self
                    .node
                    .pipeline
                    .business_schedule
                    .as_ref()
                    .is_some_and(|schedule| schedule.matches(&context, vote, parent)),
            "resident NOV B2 intake is not authorized at this parent"
        );
        let queue = &mut self.private_payments;
        queue.advance(parent);
        let hash = Sha256::digest(raw).into();
        if let Some(known) = queue.entries.iter_mut().find(|entry| entry.hash == hash) {
            known.client |= client;
            return Ok(());
        }
        let budget =
            PacketBudget::default().private_payment_plan(super::super::native_asset_plan_budget());
        ensure!(
            raw.len() <= budget.transaction_bytes,
            "private NOV row exceeds packet budget"
        );
        let (_, plan) = PrivateNovBatchStatePlan::new(context, vec![raw.to_vec()], budget)?;
        let writes = plan
            .declared_access()
            .iter()
            .filter(|key| key.may_put)
            .map(|key| key.key.clone())
            .collect::<Vec<_>>();
        let charge = raw
            .len()
            .saturating_add(std::mem::size_of::<Entry>())
            .saturating_add(
                writes
                    .iter()
                    .map(|key| key.len() + std::mem::size_of::<Vec<u8>>())
                    .sum(),
            );
        ensure!(
            self.pending.len().saturating_add(queue.entries.len()) < MAX_POOL
                && charge
                    <= MAX_POOL_BYTES
                        .saturating_sub(self.pending_bytes.saturating_add(queue.bytes)),
            "private NOV intake is at its retained pool budget"
        );
        queue.bytes += charge;
        queue.entries.push_back(Entry {
            hash,
            raw: raw.to_vec(),
            writes,
            keys: plan.declared_access().len(),
            charge,
            verified: false,
            ticket: None,
            fanout: None,
            client,
        });
        Ok(())
    }

    /// The approved private program owns this height even when its pool is empty.
    pub(super) fn poll_private_payments(&mut self) -> Result<bool> {
        let vote = self.node.controller.context();
        let parent = self.node.controller.parent();
        self.private_payments.advance(parent);
        let Some(context) = self.body_context(vote.height, parent)? else {
            return Ok(false);
        };
        if !is_payment_profile(&context) {
            return Ok(false);
        }
        if context.receipt_codec != b2_receipt_codec()
            || self.node.pipeline.private_payment.is_none()
            || !self
                .node
                .pipeline
                .business_schedule
                .as_ref()
                .is_some_and(|schedule| schedule.matches(&context, vote, parent))
        {
            return Ok(true);
        }

        let queue = &mut self.private_payments;
        if let Some(index) = queue
            .entries
            .iter()
            .position(|entry| entry.ticket.is_some())
        {
            let entry = &mut queue.entries[index];
            match entry.ticket.as_mut().expect("running private input").try_take() {
                Ok(None) => {}
                Ok(Some(_)) => {
                    entry.ticket = None;
                    entry.verified = true;
                    self.gossip_verified = self.gossip_verified.saturating_add(1);
                }
                Err(error) if crate::native_pipeline::business::nov_privacy::note_state::private_input_rejected(&error)
                    || error.downcast_ref::<PipelineFailure>().is_some_and(|failure|
                        failure.stage == FailureStage::Prepare) =>
                {
                    let rejected = queue.entries.remove(index).expect("running private input");
                    queue.bytes -= rejected.charge;
                    self.gossip_rejected = self.gossip_rejected.saturating_add(1);
                }
                Err(error) => return Err(error.context("private NOV admission execution owner failed")),
            }
        }
        if !queue.entries.iter().any(|entry| entry.ticket.is_some()) {
            if let Some(entry) = queue.entries.iter_mut().find(|entry| !entry.verified) {
                let body = Message::Body {
                    context,
                    raw_transactions: vec![entry.raw.clone()],
                };
                let request = self.node.controller.registration_candidate_request(&body)?;
                match self.node.pipeline.try_submit_background_owned(request) {
                    Ok(Submission::Accepted(ticket)) => entry.ticket = Some(ticket),
                    Ok(Submission::Backpressured(_)) => {}
                    Err(rejected) => return Err(rejected.error),
                }
            }
        }

        self.poll_private_fanout()?;
        let position = Position {
            height: vote.height,
            parent,
            round: self.node.controller.round(),
            source: None,
        };
        if self.offered == Some(position) || !self.node.controller.is_local_leader()? {
            return Ok(true);
        }
        let budget =
            PacketBudget::default().private_payment_plan(super::super::native_asset_plan_budget());
        let max_rows = budget.transactions.min(self.batch_size);
        let mut writes = BTreeSet::new();
        let mut bytes = 0;
        let mut keys = 0;
        let mut hashes = Vec::new();
        let mut rows = Vec::new();
        for entry in &self.private_payments.entries {
            if rows.len() == max_rows {
                break;
            }
            if !entry.verified
                || entry.writes.iter().any(|key| writes.contains(key))
                || entry.raw.len() > budget.body_bytes.saturating_sub(bytes)
                || entry.keys
                    > budget
                        .access_keys
                        .min(self.node.pipeline.capture_budget().keys)
                        .saturating_sub(keys)
            {
                continue;
            }
            writes.extend(entry.writes.iter().cloned());
            bytes += entry.raw.len();
            keys += entry.keys;
            rows.push(entry.raw.clone());
            hashes.push(entry.hash);
        }
        if !rows.is_empty() {
            if let Some(context) = self.proposal_context(position)? {
                let message = Arc::new(Message::Body {
                    context,
                    raw_transactions: rows,
                });
                if self.node.controller.offer(&message)? {
                    self.offer = Some(LocalOffer {
                        position,
                        message,
                        hashes,
                    });
                    self.offered = Some(position);
                }
            }
        }
        Ok(true)
    }

    fn poll_private_fanout(&mut self) -> Result<()> {
        let available = self.node.controller.transactions_available_recipients();
        let mut groups = BTreeMap::<Vec<bool>, (Vec<usize>, usize)>::new();
        let limits = super::super::native_decode_limits(self.batch_size, true);
        for (index, entry) in self.private_payments.entries.iter_mut().enumerate() {
            if !entry.client || !entry.verified {
                continue;
            }
            let remaining = entry
                .fanout
                .get_or_insert_with(|| vec![true; available.len()]);
            if !remaining.iter().any(|wanted| *wanted) {
                entry.client = false;
                continue;
            }
            let requested: Vec<_> = remaining
                .iter()
                .zip(&available)
                .map(|(wanted, ready)| *wanted && *ready)
                .collect();
            if requested.iter().any(|peer| *peer) {
                let (indices, bytes) = groups.entry(requested).or_default();
                if indices.len() < limits.transactions
                    && entry.raw.len() <= limits.body_bytes.saturating_sub(*bytes)
                {
                    indices.push(index);
                    *bytes += entry.raw.len();
                }
            }
        }
        for (requested, (indices, _)) in groups {
            if indices.is_empty() {
                continue;
            }
            let rows = indices
                .iter()
                .map(|&i| self.private_payments.entries[i].raw.clone())
                .collect();
            let message = self.node.controller.transactions_message(rows)?;
            if let Some(accepted) = self
                .node
                .controller
                .try_submit_transactions_to(&message, &requested)?
            {
                for index in indices {
                    let entry = &mut self.private_payments.entries[index];
                    let remaining = entry
                        .fanout
                        .as_mut()
                        .expect("private NOV fanout recipients");
                    for (wanted, accepted) in remaining.iter_mut().zip(&accepted) {
                        *wanted &= !accepted;
                    }
                }
            }
        }
        Ok(())
    }
}
