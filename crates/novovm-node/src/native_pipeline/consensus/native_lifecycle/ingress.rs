//! Existing input-gossip protocol on the native lanes. No second mempool,
//! authentication engine or delivery/finality acknowledgement is introduced.
use super::*;
use crate::native_pipeline::consensus::{
    statement::ParentPoint,
    transport::{self, TransactionsScope},
    wire::Context as VoteContext,
};
use crate::native_pipeline::ingress::apfl::ApflTransferBatch;
use crate::native_pipeline::pipeline::{
    AdmissionInput, AdmittedTransfer, SignatureAdmissionOutput,
};
use novovm_protocol::uca_spend_batch::AssetSpendBatchV3;

pub(super) const CLIENT_SOURCE_SLOTS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransactionOrigin {
    Client,
    Peer(usize),
}

/// The original source handoff may retain signature facts, never parent-state
/// authority. Its output permit keeps every byte charged while queued.
/// The boxed carrier fits the original signature reservation's 4096-byte
/// reply/header allowance; row/source storage keeps that same byte permit.
pub(crate) struct CheckedTransactionSource {
    pub output: SignatureAdmissionOutput,
    pub rows: VecDeque<(AdmissionInput, AdmittedTransfer)>,
    pub complete_body: bool,
    pub detached_body: bool,
    pub broadcast: bool,
    pub waiting_parent: Option<ParentPoint>,
    pub waiting_pool: Option<(usize, usize, usize)>,
}

pub(crate) enum TransactionSource {
    Raw {
        message: Arc<Message>,
        origin: TransactionOrigin,
    },
    Checked {
        checked: Box<CheckedTransactionSource>,
        origin: TransactionOrigin,
    },
}

/// The cheap availability hint retains its existing conservative bounds. Only
/// this exact, prepared-message check grants the final local reservation; the
/// auxiliary/control split can be tighter than the half-budget hint.
fn fitting_recipients(
    mut reserved: Vec<bool>,
    mut fits: impl FnMut(usize) -> bool,
) -> Option<Vec<bool>> {
    for (peer, reserve) in reserved.iter_mut().enumerate() {
        *reserve = *reserve && fits(peer);
    }
    reserved.iter().any(|reserve| *reserve).then_some(reserved)
}

// Do not build a second backlog behind an input awaiting native admission.
// Once the link takes ownership, its per-peer credit and completion feedback
// govern concurrency. Every retained byte still counts against the peer budget.
fn input_waiting_for_link(queue: &VecDeque<Delivery>) -> bool {
    queue
        .iter()
        .any(|d| !d.admitted && !d.retiring && d.prepared.lane() == 2)
}

impl NativeLifecycle {
    pub fn take_client_query(
        &mut self,
        now: Instant,
    ) -> Option<(usize, novovm_protocol::native_query::Request)> {
        match self.channel.poll_query(now) {
            Ok(query) => query,
            Err(_) => {
                self.rejections
                    .record(&mut self.rejected_messages, |r| &mut r.query_receive);
                None
            }
        }
    }
    pub(crate) fn client_query_peer_id(&self, peer: usize) -> Option<&str> {
        self.channel.peer_id(peer).ok()
    }

    pub fn reply_client_query(
        &mut self,
        peer: usize,
        response: novovm_protocol::native_query::Response,
        now: Instant,
    ) -> Result<()> {
        self.channel.reply_query(peer, response, now)
    }
    /// Untrusted application input, not a validator message or signed vote.
    /// The product's existing admission owner must independently authenticate
    /// each transaction and disseminate accepted input to validator peers.
    pub(crate) fn take_client_transactions(&mut self) -> Option<TransactionSource> {
        self.client_transactions.pop_front()
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn next_client_payment(&self) -> Option<&[u8]> {
        let TransactionSource::Raw {
            message,
            origin: TransactionOrigin::Client,
        } = self.client_transactions.front()?
        else {
            return None;
        };
        let Message::Transactions {
            raw_transactions, ..
        } = message.as_ref()
        else {
            return None;
        };
        let [row] = raw_transactions.as_slice() else {
            return None;
        };
        Some(row)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn payment_limits(&self) -> DecodeLimits {
        self.codec
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn payment_preparation(
        &mut self,
        offered: &std::sync::Weak<Message>,
    ) -> std::task::Poll<bool> {
        self.bodies.payment_preparation(offered)
    }

    /// Reuse the native client's ordinary bounded source handoff. The input
    /// still needs independent signature/state admission by the product owner.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn try_queue_uca_carrier_input(&mut self, signed: Vec<u8>) -> Result<bool> {
        if self.client_transactions.len() >= CLIENT_SOURCE_SLOTS {
            return Ok(false);
        }
        let message = self.transactions_message(vec![signed])?;
        self.client_transactions.push_back(TransactionSource::Raw {
            message,
            origin: TransactionOrigin::Client,
        });
        Ok(true)
    }

    /// Return to the SAME two-slot source queue. A full queue exchanges its
    /// oldest source into the caller's existing incoming/authority handoff.
    /// No accepted row or checked fact is discarded to make room.
    pub(crate) fn return_checked_transactions(
        &mut self,
        origin: TransactionOrigin,
        mut checked: Box<CheckedTransactionSource>,
    ) -> std::result::Result<
        Option<TransactionSource>,
        (Box<CheckedTransactionSource>, anyhow::Error),
    > {
        let queue = match origin {
            TransactionOrigin::Client => &mut self.client_transactions,
            TransactionOrigin::Peer(peer) => match self.transactions.get_mut(peer) {
                Some(queue) => queue,
                None => {
                    return Err((
                        checked,
                        anyhow::anyhow!("unknown original transaction source"),
                    ))
                }
            },
        };
        if let Err(error) = checked.output.park_for_source() {
            return Err((checked, error));
        }
        let next = if queue.len() == 2 {
            queue.pop_front()
        } else {
            None
        };
        queue.push_back(TransactionSource::Checked { checked, origin });
        Ok(next)
    }

    pub(crate) fn rotate_taken_checked_transactions(
        &mut self,
        origin: TransactionOrigin,
        checked: Box<CheckedTransactionSource>,
    ) {
        let queue = match origin {
            TransactionOrigin::Client => &mut self.client_transactions,
            TransactionOrigin::Peer(peer) => &mut self.transactions[peer],
        };
        // The caller just removed this exact source; no receive call occurs
        // between removal and rotation, so its original slot remains free.
        assert!(queue.len() < 2, "taken source slot must remain free");
        queue.push_back(TransactionSource::Checked { checked, origin });
    }

    #[cfg(test)]
    pub(crate) fn queue_client_transactions_for_test(
        &mut self,
        message: Arc<Message>,
    ) -> Result<()> {
        ensure!(self.client_transactions.len() < 2, "test source queue full");
        self.client_transactions.push_back(TransactionSource::Raw {
            message,
            origin: TransactionOrigin::Client,
        });
        Ok(())
    }
    pub fn context(&self) -> VoteContext {
        self.progress.context()
    }
    pub fn parent(&self) -> ParentPoint {
        self.progress.parent()
    }
    pub(crate) fn parent_timestamp_ms(&self) -> Option<u64> {
        self.progress.parent_timestamp_ms()
    }
    pub fn head(&self) -> Option<ParentPoint> {
        self.progress.head()
    }
    pub fn round(&self) -> u64 {
        self.progress.round()
    }
    pub fn is_recovering(&self) -> bool {
        self.progress.is_recovering()
    }
    pub fn is_local_leader(&self) -> Result<bool> {
        self.progress.is_local_proposer()
    }

    pub(crate) fn current_leader_peer(&self) -> Result<Option<usize>> {
        let leader = self
            .validators
            .leader(self.context().height, self.round())?;
        Ok(self.peers.iter().position(|id| *id == leader))
    }

    pub fn apfl_transactions_message(
        &mut self,
        batch: Arc<ApflTransferBatch>,
    ) -> Result<Arc<Message>> {
        Ok(Arc::new(Message::ApflTransactions {
            scope: self.next_transactions_scope()?,
            batch,
        }))
    }

    pub(crate) fn transactions_message(
        &mut self,
        raw_transactions: Vec<Vec<u8>>,
    ) -> Result<Arc<Message>> {
        let message = Message::Transactions {
            scope: self.next_transactions_scope()?,
            raw_transactions,
        };
        // Reuse the original raw-input envelope limits before fanout admission.
        transport::encode(&message, self.codec)?;
        Ok(Arc::new(message))
    }

    pub fn uca_transactions_message(
        &mut self,
        batch: Arc<AssetSpendBatchV3>,
    ) -> Result<Arc<Message>> {
        Ok(Arc::new(Message::AssetTransactions {
            scope: self.next_transactions_scope()?,
            batch,
        }))
    }

    fn next_transactions_scope(&mut self) -> Result<TransactionsScope> {
        ensure!(!self.is_frozen(), "native lifecycle frozen");
        self.transaction_sequence = self
            .transaction_sequence
            .checked_add(1)
            .context("input sequence exhausted")?;
        let c = self.context();
        Ok(TransactionsScope {
            chain_id: c.chain_id,
            genesis: c.genesis_config_commitment,
            protocol: c.protocol_commitment,
            epoch: c.epoch,
            validator_set_hash: c.validator_set_hash,
            session: self.transaction_session,
            sequence: self.transaction_sequence,
        })
    }

    /// Same peer, same live delivery. These IDs are not evidence of receipt.
    pub(crate) fn inflight_application_ids(&self, peer: usize) -> BTreeSet<Hash> {
        self.deliveries[peer]
            .iter()
            .filter(|delivery| delivery.realtime && !delivery.retiring)
            .flat_map(|delivery| delivery.unfinalized_commands.iter().copied())
            .collect()
    }

    /// Only authoritative projected receipts can discharge a gossip obligation.
    /// A retired send keeps its byte charge and drains under its original TTL.
    pub(crate) fn retire_finalized_gossip(
        &mut self,
        finalized: impl Fn(&Hash) -> bool,
    ) -> Result<()> {
        let mut retired = false;
        for delivery in self.deliveries.iter_mut().flatten() {
            if delivery.unfinalized_commands.is_empty() {
                continue;
            }
            delivery.unfinalized_commands.retain(|id| !finalized(id));
            if delivery.unfinalized_commands.is_empty() {
                delivery.realtime = false;
                retired = true;
            }
        }
        if retired {
            self.retire_realtime()?;
        }
        Ok(())
    }

    pub(crate) fn input_offer_bytes(&self, peer: usize) -> usize {
        self.channel.input_offer_bytes(peer)
    }

    pub fn transactions_available_recipients(&self) -> Vec<bool> {
        self.deliveries
            .iter()
            .enumerate()
            .map(|(peer, queue)| {
                !self.is_frozen() && !input_waiting_for_link(queue)
                && self.input_offer_bytes(peer) > 0
                // Reserve delivery capacity for control and exact-body traffic.
                && queue.len() < self.limits.messages_per_peer.saturating_sub(4)
                && self.bytes[peer] + self.codec.message_bytes <= self.limits.bytes_per_peer / 2
            })
            .collect()
    }

    /// One observation per retained caller offer, not one per failed poll.
    pub(crate) fn profile_transactions_wait(&self, message: &Message, requested: &[bool]) {
        if crate::native_pipeline::profile::asset_enabled() {
            self.profile_transactions_reservation(
                "input_fanout_wait",
                message,
                requested,
                &self.transactions_available_recipients(),
                None,
                None,
            );
        }
    }

    fn profile_transactions_reservation(
        &self,
        event: &'static str,
        message: &Message,
        requested: &[bool],
        available: &[bool],
        reserved: Option<&[bool]>,
        fragment: Option<Hash>,
    ) {
        let Message::AssetTransactions { scope, .. } = message else {
            return;
        };
        crate::native_pipeline::profile::asset_event(event, self.context().height, || {
            let peers: Vec<_> = self
                .deliveries
                .iter()
                .enumerate()
                .map(|(peer, queue)| {
                    let input_waiting = input_waiting_for_link(queue) || self.input_offer_bytes(peer) == 0;
                    let is_reserved = reserved.is_some_and(|mask| mask[peer]);
                    let handles: Vec<_> = queue
                        .iter()
                        .map(|delivery| {
                            serde_json::json!({
                                "fragment":delivery.prepared.fragment_id(),
                                "lane":delivery.prepared.lane(),
                                "bytes":delivery.prepared.byte_len(),
                                "admitted":delivery.admitted,"retiring":delivery.retiring,
                                "realtime":delivery.realtime,"archive":delivery.archive,
                                "auxiliary":delivery.auxiliary
                            })
                        })
                        .collect();
                    serde_json::json!({
                        "peer":peer,"validator":self.peers[peer],
                        "requested":requested[peer],"available":available[peer],
                        "reserved":is_reserved,"frozen":self.is_frozen(),
                        "input_slots_full":input_waiting,
                        "delivery_count_full":queue.len()>=self.limits.messages_per_peer.saturating_sub(4),
                        "delivery_bytes_full":self.bytes[peer]+self.codec.message_bytes>self.limits.bytes_per_peer/2,
                        "exact_fit_omitted":reserved.map(|mask| requested[peer]&&available[peer]&&!mask[peer]),
                        "charged_bytes":self.bytes[peer],"max_message_bytes":self.codec.message_bytes,
                        "peer_byte_limit":self.limits.bytes_per_peer,
                        "control_reserve_messages":self.control_reserve_messages,
                        "control_reserve_bytes":self.control_reserve_bytes,"handles":handles
                    })
                })
                .collect();
            serde_json::json!({"session":scope.session,"sequence":scope.sequence,
                "fragment":fragment,"peers":peers})
        });
    }

    /// Return an exact local reservation mask. Full peers are omitted from this
    /// best-effort fanout; existing RPC hints retain their original signed input.
    /// None transfers no ownership. Completed transport is not wallet admission.
    pub fn try_submit_transactions_to(
        &mut self,
        message: &Arc<Message>,
        requested: &[bool],
    ) -> Result<Option<Vec<bool>>> {
        self.reserve_transactions(
            message,
            requested,
            &[],
            #[cfg(feature = "consensus-qualification")]
            None,
        )
    }

    pub(crate) fn reserve_transactions(
        &mut self,
        message: &Arc<Message>,
        requested: &[bool],
        application_commands: &[Hash],
        #[cfg(feature = "consensus-qualification")] fragment: Option<&mut [u8; 32]>,
    ) -> Result<Option<Vec<bool>>> {
        ensure!(!self.is_frozen(), "native lifecycle frozen");
        ensure!(
            application_commands.is_empty()
                || matches!(message.as_ref(), Message::Transactions { raw_transactions, .. }
                    if raw_transactions.len() == application_commands.len()),
            "application gossip row count mismatch"
        );
        ensure!(
            requested.len() == self.peers.len(),
            "native recipient mask mismatch"
        );
        ensure!(
            matches!(
                message.as_ref(),
                Message::Transactions { .. }
                    | Message::ApflTransactions { .. }
                    | Message::AssetTransactions { .. }
            ),
            "expected signed-input dissemination"
        );
        let available = self.transactions_available_recipients();
        let reserved: Vec<_> = requested
            .iter()
            .zip(&available)
            .map(|(r, a)| *r && *a)
            .collect();
        if !reserved.iter().any(|r| *r) {
            return Ok(None);
        }
        let prepared = self.channel.prepare(message)?;
        ensure!(
            prepared.lane() == 2,
            "native input routed outside ingress lane"
        );
        // The signed-control/drain reservation can leave less auxiliary room
        // than the cheap half-budget hint. Backpressure retains the caller's
        // original Arc, not a fatal reservation mismatch. Other independently
        // available peers continue.
        let Some(reserved) = fitting_recipients(reserved, |peer| self.fits(peer, &prepared, false))
        else {
            return Ok(None);
        };
        self.profile_transactions_reservation(
            "input_fanout_reserved",
            message,
            requested,
            &available,
            Some(&reserved),
            Some(prepared.fragment_id()),
        );
        for (peer, reserve) in reserved.iter().enumerate() {
            if *reserve {
                ensure!(
                    self.enqueue(peer, prepared.clone()),
                    "native input reservation lost"
                );
                if !application_commands.is_empty() {
                    let delivery = self.deliveries[peer]
                        .iter_mut()
                        .rev()
                        .find(|d| d.prepared.fragment_id() == prepared.fragment_id())
                        .expect("reserved input has a delivery owner");
                    if delivery.unfinalized_commands.is_empty() {
                        delivery
                            .unfinalized_commands
                            .extend_from_slice(application_commands);
                    }
                }
            }
        }
        #[cfg(feature = "consensus-qualification")]
        if let Some(fragment) = fragment {
            *fragment = prepared.fragment_id();
        }
        Ok(Some(reserved))
    }

    /// Fair, bounded handoff to the existing independent authentication owner.
    pub(crate) fn take_transactions(&mut self) -> Option<TransactionSource> {
        for _ in 0..self.transactions.len() {
            let peer = self.transaction_turn;
            self.transaction_turn = (peer + 1) % self.transactions.len();
            if let Some(input) = self.transactions[peer].pop_front() {
                return Some(input);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::consensus::tests::progress_integration::{
        with_delivery_live_body_for_test, with_delivery_peer_lifecycle_for_test,
    };

    #[test]
    #[ignore = "real AOEM lifecycle; per-peer input reservation and height retirement"]
    fn native_input_fanout_omits_only_full_peer_and_survives_height_advance() -> Result<()> {
        with_delivery_live_body_for_test(|node, _, body| {
            let Message::ApflBody { batch, .. } = body.as_ref() else {
                anyhow::bail!("expected original APFL delivery fixture");
            };
            let only_first = [true, false, false];
            let start = Instant::now();
            for index in 0..2 {
                if index != 0 {
                    node.poll_io(1000, start)?;
                    ensure!(node.deliveries[0][0].admitted);
                }
                let message = node.apfl_transactions_message(batch.clone())?;
                ensure!(
                    node.try_submit_transactions_to(&message, &only_first)?
                        == Some(only_first.to_vec())
                );
            }
            let retained: Vec<_> = node.deliveries[0]
                .iter()
                .map(|delivery| delivery.prepared.fragment_id())
                .collect();
            let charged = node.bytes[0];
            let third = node.apfl_transactions_message(batch.clone())?;
            ensure!(
                node.try_submit_transactions_to(&third, &[true; 3])?
                    == Some(vec![false, true, true]),
                "one full peer prevented independently available fanout"
            );
            ensure!(node.deliveries[0].len() == 2);
            ensure!(node.deliveries[1].len() == 1 && node.deliveries[2].len() == 1);
            node.height += 1;
            node.round += 1;
            node.retire_realtime()?;
            ensure!(node.bytes[0] == charged);
            ensure!(
                node.deliveries[0]
                    .iter()
                    .map(|delivery| delivery.prepared.fragment_id())
                    .eq(retained),
                "input reservation vanished on control-context advance"
            );
            ensure!(node.deliveries[0]
                .iter()
                .all(|delivery| delivery.realtime && !delivery.retiring));
            ensure!(node
                .try_submit_transactions_to(&third, &only_first)?
                .is_none());
            Ok(())
        })
    }

    #[test]
    #[ignore = "isolated real UDP lifecycle and trusted AOEM fixture"]
    fn finalized_gossip_drains_without_retry_and_preserves_mixed_input() -> Result<()> {
        with_delivery_peer_lifecycle_for_test(|node, _, _| {
            // Transport ownership only. No fixture row is submitted to admission.
            let target = [true, false, false];
            let enqueue = |node: &mut NativeLifecycle, id: u8| -> Result<()> {
                let msg = Arc::new(Message::Transactions {
                    scope: node.next_transactions_scope()?,
                    raw_transactions: vec![vec![id; 512]; 2],
                });
                let reserved = node.reserve_transactions(
                    &msg,
                    &target,
                    &[[id; 32], [id + 1; 32]],
                    #[cfg(feature = "consensus-qualification")]
                    None,
                )?;
                ensure!(reserved == Some(target.to_vec()));
                Ok(())
            };
            enqueue(node, 1)?;
            let start = Instant::now();
            node.poll_io(1000, start)?;
            ensure!(node.deliveries[0][0].admitted);
            let charge = node.bytes[0];
            enqueue(node, 3)?;
            ensure!(
                node.inflight_application_ids(0)
                    == BTreeSet::from([[1; 32], [2; 32], [3; 32], [4; 32]])
            );
            ensure!(node.inflight_application_ids(1).is_empty());
            ensure!(!node.transactions_available_recipients()[0]);
            node.retire_finalized_gossip(|id| *id == [1; 32] || *id == [3; 32])?;
            ensure!(!node.transactions_available_recipients()[0]);
            ensure!(node.deliveries[0].iter().all(|d| d.realtime && !d.retiring));
            node.retire_finalized_gossip(|id| *id == [2; 32])?;
            ensure!(node.inflight_application_ids(0) == BTreeSet::from([[4; 32]]));
            ensure!(node.deliveries[0][0].retiring && node.bytes[0] > charge);
            ensure!(!node.transactions_available_recipients()[0]);
            node.poll_io(1001, start + Duration::from_millis(1))?;
            ensure!(node.transactions_available_recipients()[0]);
            enqueue(node, 5)?;
            node.retire_finalized_gossip(|id| *id == [4; 32])?;
            ensure!(node.deliveries[0].len() == 3);
            ensure!(node.deliveries[0][1].retiring);
            ensure!(node.deliveries[0][2].unfinalized_commands == [[5; 32], [6; 32]]);
            // No receiver polling: the expired original must never be re-admitted.
            node.poll_io(121000, start + Duration::from_secs(120))?;
            ensure!(node.deliveries[0].len() == 1);
            let live = &node.deliveries[0][0];
            ensure!(live.unfinalized_commands == [[5; 32], [6; 32]]);
            ensure!(live.realtime && !live.retiring && node.bytes[0] == live.prepared.byte_len());
            Ok(())
        })
    }

    #[test]
    #[ignore = "real native UDP/DONE releases input reservation; no transaction authorization claim"]
    fn native_input_full_peer_reopens_only_after_original_transport_done() -> Result<()> {
        with_delivery_peer_lifecycle_for_test(|node, remote, _| {
            let only_first = [true, false, false];
            // Transport-only payloads never enter signature or spend admission.
            // The original scope, lane, fragmentation and DONE owner are real.
            let mut messages = Vec::new();
            for value in 1..=3 {
                messages.push(Arc::new(Message::Transactions {
                    scope: node.next_transactions_scope()?,
                    raw_transactions: vec![vec![value; 512]; 3],
                }));
            }
            let start = Instant::now();
            for (index, message) in messages[..2].iter().enumerate() {
                if index != 0 {
                    node.poll_io(1000, start)?;
                }
                ensure!(
                    node.try_submit_transactions_to(message, &only_first)?
                        == Some(only_first.to_vec())
                );
            }
            ensure!(node
                .try_submit_transactions_to(&messages[2], &only_first)?
                .is_none());
            node.poll_io(1001, start + Duration::from_millis(1))?;
            ensure!(node.deliveries[0].iter().all(|delivery| delivery.admitted));
            ensure!(node.transactions_available_recipients()[0]);
            node.height += 1;
            node.retire_realtime()?;
            ensure!(node.deliveries[0].len() == 2);
            ensure!(node.deliveries[0]
                .iter()
                .all(|delivery| delivery.realtime && !delivery.retiring));
            let deadline = start + Duration::from_secs(3);
            let mut received = BTreeSet::new();
            while received.len() < 2 || !node.deliveries[0].is_empty() {
                ensure!(
                    Instant::now() < deadline,
                    "original input delivery did not complete"
                );
                node.poll_io(1001 + start.elapsed().as_millis() as u64, Instant::now())?;
                let report = remote.channel.poll_io(1001, Instant::now(), 64)?;
                ensure!(report.rejected == 0 && report.backpressured == 0);
                if let Some(event) = remote.channel.poll_receive_lane(2, Instant::now(), 64)? {
                    match event {
                        ReceiveEvent::Message(value) => {
                            ensure!(messages[..2]
                                .iter()
                                .any(|message| **message == value.message));
                            ensure!(
                                received.insert(value.fragment_id),
                                "duplicate application handoff"
                            );
                        }
                        ReceiveEvent::Rejected { error, .. } => anyhow::bail!(error),
                    }
                }
                std::thread::yield_now();
            }
            ensure!(node.bytes[0] == 0 && node.expired_sends == 0);
            ensure!(
                node.try_submit_transactions_to(&messages[2], &only_first)?
                    == Some(only_first.to_vec()),
                "returned DONE did not release the original peer reservation"
            );
            Ok(())
        })
    }

    #[test]
    fn auxiliary_full_is_backpressure_not_a_reservation() {
        let maximum_message = 1024usize;
        let signed_control = maximum_message / 2;
        let control_reserve = 8 * signed_control;
        let budget = 5 * maximum_message;
        let auxiliary_used = maximum_message;
        let prepared_bytes = maximum_message / 4;
        // This is the old cheap preflight: it can legitimately report true
        // while fits()'s reserved-control auxiliary ceiling is already full.
        let available = auxiliary_used + maximum_message <= budget / 2;
        assert!(available);
        let auxiliary_budget = budget - control_reserve;
        let requested = [true];
        let reserved = requested.iter().map(|r| *r && available).collect();
        let mut checked = 0;
        let result = fitting_recipients(reserved, |_| {
            checked += 1;
            prepared_bytes <= auxiliary_budget.saturating_sub(auxiliary_used)
        });
        assert_eq!(
            result, None,
            "full auxiliary budget must retain caller input"
        );
        assert_eq!(checked, 1);
        assert_eq!(
            requested,
            [true],
            "caller request was not consumed or changed"
        );
    }

    #[test]
    fn exact_auxiliary_backpressure_isolated_to_that_recipient() {
        let maximum_message = 1024usize;
        let signed_control = maximum_message / 2;
        let control_reserve = 8 * signed_control;
        let budget = 5 * maximum_message;
        let used = [maximum_message, 0];
        let available: Vec<_> = used
            .iter()
            .map(|bytes| bytes + maximum_message <= budget / 2)
            .collect();
        assert_eq!(available, [true, true]);
        let reserved = fitting_recipients(available, |peer| {
            maximum_message / 4 <= (budget - control_reserve).saturating_sub(used[peer])
        });
        assert_eq!(reserved, Some(vec![false, true]));
        assert_eq!(
            fitting_recipients(vec![false], |_| panic!("unrequested peer checked")),
            None
        );
    }
}
