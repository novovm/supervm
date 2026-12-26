//! Repair omitted fanout recipients and answer session-bound asset pull hints
//! from the original bounded, non-durable pool. No new payload owner or
//! signing permission.
use super::*;

pub(super) struct RepairHints {
    counts: [usize; 64],
    mask: u64,
    peer_turn: usize,
    prefer_repair: bool,
    accepted_batches: u64,
    reserved_inputs: u64,
}

impl Default for RepairHints {
    fn default() -> Self {
        Self {
            counts: [0; 64],
            mask: 0,
            peer_turn: 0,
            prefer_repair: false,
            accepted_batches: 0,
            reserved_inputs: 0,
        }
    }
}

impl RepairHints {
    // A new proposer may have lost its pool. Re-offer only the proposal
    // window. Older omissions, including later heights, keep their own debt.
    fn repair_window(
        &mut self,
        peer: usize,
        window: VecDeque<Hash>,
        pending: &mut BTreeMap<Hash, Pending>,
        queued: &BTreeSet<Hash>,
        inflight: &BTreeSet<Hash>,
    ) {
        let bit = 1_u64 << peer;
        for hash in window {
            if queued.contains(&hash) || inflight.contains(&hash) {
                continue;
            }
            if let Some(entry) = pending.get_mut(&hash) {
                if entry.gossip_missing & bit == 0 {
                    self.replace(entry.gossip_missing, entry.gossip_missing | bit);
                    entry.gossip_missing |= bit;
                }
            }
        }
        if self.mask & bit != 0 {
            self.peer_turn = peer;
            self.prefer_repair = true;
        }
    }

    fn replace(&mut self, old: u64, new: u64) {
        for peer in 0..64 {
            let bit = 1_u64 << peer;
            if old & bit != 0 && new & bit == 0 {
                self.counts[peer] -= 1;
                if self.counts[peer] == 0 {
                    self.mask &= !bit;
                }
            } else if old & bit == 0 && new & bit != 0 {
                self.counts[peer] += 1;
                self.mask |= bit;
            }
        }
    }

    pub(super) fn remove(&mut self, old: u64) {
        if old != 0 {
            self.replace(old, 0);
        }
    }

    fn next_peer(&self, available: &[bool]) -> Option<usize> {
        (0..available.len())
            .map(|offset| (self.peer_turn + offset) % available.len())
            .find(|peer| available[*peer] && self.counts[*peer] != 0)
    }

    pub(super) fn status_snapshot(&self) -> impl serde::Serialize + Send + use<> {
        use crate::native_pipeline::report::record;
        record! {omitted_recipient_inputs:  self.counts.iter().sum::<usize>(),
        repair_batches_reserved:  self.accepted_batches,
        repair_inputs_reserved:  self.reserved_inputs,
        scope: "local omitted-recipient repair; inputs count shared rows, not peer copies; not remote or durable receipt"}
    }
}

fn bits(mask: &[bool]) -> u64 {
    debug_assert!(mask.len() <= 64);
    mask.iter()
        .enumerate()
        .fold(0, |value, (peer, set)| value | (u64::from(*set) << peer))
}

/// Select only retained originals omitted for this recipient. Preserve source
/// pool ordering and the original count/byte bound; never reconstruct signed
/// bytes from a receipt, speculative result or unsigned transaction hash.
#[cfg(test)]
fn select_repair(
    order: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    peer: usize,
    batch_size: usize,
) -> (Vec<Hash>, u64) {
    select_repair_with_credit(order, pending, peer, batch_size, usize::MAX)
}

fn select_repair_with_credit(
    order: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    peer: usize,
    batch_size: usize,
    offer_bytes: usize,
) -> (Vec<Hash>, u64) {
    let mut hashes = Vec::new();
    let mut bytes = 0;
    let mut missing = u64::MAX;
    for hash in order {
        let Some(entry) = pending.get(hash) else {
            continue;
        };
        if entry.gossip_missing & (1_u64 << peer) == 0 {
            continue;
        }
        if hashes.first().is_some_and(|hash| {
            matches!(pending[hash].position, PendingPosition::Application(_))
                != matches!(entry.position, PendingPosition::Application(_))
        }) {
            break;
        }
        // NUAP uses the same expanded UCA input budget as fresh fanout.
        // The legacy V3 byte budget can exclude even one legal signed grant.
        let limit = match entry.input {
            AdmissionInput::Uca { .. } | AdmissionInput::Application(_) => {
                super::super::uca_body_byte_limit(batch_size)
            }
            AdmissionInput::Raw(_) | AdmissionInput::Apfl { .. } => {
                super::super::body_byte_limit(batch_size)
            }
        };
        // Preserve the protocol limit and ordered prefix. A link hint cannot
        // strand the first legal row. Only reserved IDs clear their debt.
        if matches!(entry.input, AdmissionInput::Application(_))
            && (offer_bytes == 0
                || (!hashes.is_empty() && entry.canonical_len > offer_bytes.saturating_sub(bytes)))
        {
            break;
        }
        if hashes.len() == batch_size || entry.canonical_len > limit.saturating_sub(bytes) {
            break;
        }
        bytes += entry.canonical_len;
        hashes.push(*hash);
        missing &= entry.gossip_missing;
    }
    if hashes.is_empty() {
        missing = 0;
    }
    (hashes, missing)
}

/// One original fanout can repair the same complete ordered batch for every
/// available recipient that missed ALL its rows. A partial overlap is not a
/// reason to send that peer already-reserved inputs again.
fn repair_recipients(missing: u64, available: &[bool]) -> Vec<bool> {
    available
        .iter()
        .enumerate()
        .map(|(peer, ready)| *ready && missing & (1_u64 << peer) != 0)
        .collect()
}

// First offers and repairs share the same per-peer feedback. A positive
// window may carry one indivisible legal row but cannot admit an entire
// bulk message on a link that is still repairing an earlier object.
fn nuap_offer_fits(rows: usize, bytes: usize, credit: usize) -> bool {
    credit > 0 && (rows == 1 || bytes <= credit)
}

fn fresh_credit(available: &[bool], debt: u64, credit: impl Fn(usize) -> usize) -> usize {
    let ready = bits(available);
    let primary = if ready & !debt != 0 {
        ready & !debt
    } else {
        ready
    };
    (0..available.len())
        .filter(|peer| primary & (1u64 << peer) != 0)
        .map(credit)
        .max()
        .unwrap_or(0)
}

fn nuap_recipients(
    missing: u64,
    available: &[bool],
    rows: &[Vec<u8>],
    credit: impl Fn(usize) -> usize,
) -> Vec<bool> {
    let bytes = rows.iter().map(Vec::len).sum::<usize>();
    let mut recipients = repair_recipients(missing, available);
    for (peer, selected) in recipients.iter_mut().enumerate() {
        if *selected {
            let budget = credit(peer);
            *selected = nuap_offer_fits(rows.len(), bytes, budget);
        }
    }
    recipients
}

/// Leave newly reopened slots on lagging peers for their ordered backlog.
/// If every available peer has debt, preserve the alternating fresh turn.
/// A failed exact-fit attempt also retries with the full recipient set.
fn fresh_targets(available: &[bool], debt: u64, retry: bool) -> Vec<bool> {
    if !retry && bits(available) & !debt != 0 {
        return repair_recipients(!debt, available);
    }
    vec![true; available.len()]
}

impl RpcLifecycle {
    pub(super) fn poll_pending_asset_pull(&mut self, now: Instant) -> Result<()> {
        if !self.is_uca() || self.projection_error.is_some() {
            return Ok(());
        }
        let Some(peer) = self.node.controller.poll_pending_asset_pull(now)? else {
            return Ok(());
        };
        // A bounded prefix restores a small backlog without scanning an entire
        // live pool or turning a reconnect into an unbounded broadcast.
        const SCAN_LIMIT: usize = 128;
        const ROW_LIMIT: usize = 16;
        const BYTE_LIMIT: usize = 128 * 1024;
        let mut hashes = Vec::new();
        let mut remaining = self.input_body_limit().min(BYTE_LIMIT);
        for hash in self.order.iter().take(SCAN_LIMIT) {
            if hashes.len() == self.batch_size.min(ROW_LIMIT) {
                break;
            }
            let Some(entry) = self.pending.get(hash) else {
                continue;
            };
            if !matches!(entry.input, AdmissionInput::Uca { .. }) || entry.canonical_len > remaining
            {
                continue;
            }
            remaining -= entry.canonical_len;
            hashes.push(*hash);
        }
        if hashes.is_empty() {
            self.node.controller.finish_pending_asset_pull(peer, now);
            return Ok(());
        }
        let batch = self.selected_uca_batch(&hashes)?;
        let message = self.node.controller.uca_transactions_message(batch)?;
        let mut requested = self.node.controller.transactions_available_recipients();
        for (index, request) in requested.iter_mut().enumerate() {
            *request = index == peer;
        }
        if self
            .node
            .controller
            .try_submit_transactions_to(&message, &requested)?
            .is_some()
        {
            self.node.controller.finish_pending_asset_pull(peer, now);
        }
        Ok(())
    }

    /// A previous reservation does not establish that the new proposer still
    /// holds the row. Reuse the original per-peer repair mask once per ACK.
    pub(super) fn repair_application_leader(&mut self) -> Result<()> {
        if self.application_rows == 0 || self.projection_error.is_some() {
            return Ok(());
        }
        let Some(peer) = self.node.controller.current_leader_peer()? else {
            return Ok(());
        };
        ensure!(peer < 64, "leader outside RPC repair mask");
        let window = self.application_window(None);
        self.gossip_repair.repair_window(
            peer,
            window,
            &mut self.pending,
            &self.gossip_queued,
            &self.node.controller.inflight_application_ids(peer),
        );
        Ok(())
    }

    pub(super) fn poll_gossip(&mut self) -> Result<()> {
        if self.projection_error.is_some() {
            return Ok(());
        }
        if self.gossip_offer.is_none()
            && self.gossip_order.is_empty()
            && self.gossip_repair.mask == 0
        {
            return Ok(());
        }
        // Profile config already caps the set at 64 validators (63 remotes).
        // Do not use a validator-list index: these bits use the controller's
        // fixed peer order, including the exact order returned at admission.
        let available = self.node.controller.transactions_available_recipients();
        ensure!(
            available.len() <= 64,
            "RPC repair peer mask exceeds profile limit"
        );
        let repair_turn =
            self.gossip_repair.prefer_repair && self.gossip_repair.next_peer(&available).is_some();
        // One original object for the best available fresh destination.
        // Other peers retain ordered repair debt for any omitted rows.
        let offer_credit = fresh_credit(&available, self.gossip_repair.mask, |peer| {
            self.node.controller.input_offer_bytes(peer)
        });
        if self.gossip_offer.as_ref().is_some_and(|offer| {
            offer.repair_peer.is_none()
                && (repair_turn
                    || matches!(offer.message.as_ref(), Message::Transactions { raw_transactions, .. }
                        if !nuap_offer_fits(raw_transactions.len(), raw_transactions.iter().map(Vec::len).sum(), offer_credit))
                    || (available.iter().any(|ready| *ready)
                        && offer
                            .hashes
                            .iter()
                            .any(|hash| !self.pending.contains_key(hash))))
        }) {
            // This fresh offer has no channel reservation. Reconsider the
            // promised repair turn when its peer reopens, without losing or
            // duplicating the fresh rows already owned by the original queue.
            let offer = self.gossip_offer.take().expect("retained fresh offer");
            for hash in offer.hashes.into_iter().rev() {
                if self.pending.contains_key(&hash) {
                    self.gossip_order.push_front(hash);
                } else {
                    self.gossip_queued.remove(&hash);
                }
            }
        }
        if self.gossip_offer.as_ref().is_some_and(|offer| {
            offer.repair_peer.is_some_and(|peer| {
                !available[peer]
                    || offer
                        .hashes
                        .iter()
                        .any(|hash| !self.pending.contains_key(hash))
            })
        }) {
            // This offer has NEVER been accepted by the channel owner. Keep
            // its pool hints; do not let its recipient block fresh fanout.
            self.gossip_offer = None;
        }
        if self.gossip_offer.is_none() {
            let repair = self.gossip_repair.next_peer(&available);
            let use_repair = repair.is_some()
                && (self.gossip_repair.prefer_repair || self.gossip_order.is_empty());
            let (hashes, repair_peer, repair_missing) = if use_repair {
                let peer = repair.expect("eligible repair recipient");
                let (hashes, missing) = select_repair_with_credit(
                    &self.order,
                    &self.pending,
                    peer,
                    self.batch_size,
                    self.node.controller.input_offer_bytes(peer),
                );
                (hashes, Some(peer), missing)
            } else {
                // Under backpressure leave fresh NUAP rows in the original
                // queue. A frozen prefix would waste the next open slot on
                // a tiny stale batch even after more signed rows arrived.
                if offer_credit == 0
                    && self
                        .gossip_order
                        .front()
                        .and_then(|h| self.pending.get(h))
                        .is_some_and(|row| matches!(row.position, PendingPosition::Application(_)))
                {
                    return Ok(());
                }
                // Only coalesce the already resident, authenticated capture.
                // Do not hold an existing repair, a full credit window, or a
                // source boundary. No IO or future arrivals are awaited.
                if !self.ingress_batch_boundary
                    && self.admission.draining_application_capture()
                    && self.gossip_order.len() < self.batch_size
                    && self
                        .gossip_order
                        .front()
                        .and_then(|h| self.pending.get(h))
                        .is_some_and(|row| matches!(row.position, PendingPosition::Application(_)))
                {
                    let mut left = offer_credit.min(self.input_body_limit());
                    for row in self
                        .gossip_order
                        .iter()
                        .filter_map(|id| self.pending.get(id))
                    {
                        if !matches!(row.position, PendingPosition::Application(_))
                            || row.canonical_len >= left
                        {
                            left = 0;
                            break;
                        }
                        left -= row.canonical_len;
                    }
                    if left > 0 {
                        return Ok(());
                    }
                }
                let mut hashes = Vec::new();
                let mut bytes = 0;
                while let Some(hash) = self.gossip_order.front().copied() {
                    if let Some(entry) = self.pending.get(&hash) {
                        if hashes.first().is_some_and(|first| {
                            matches!(
                                self.pending[first].position,
                                PendingPosition::Application(_)
                            ) != matches!(entry.position, PendingPosition::Application(_))
                        }) {
                            break;
                        }
                        if hashes.len() == self.batch_size
                            || bytes + entry.canonical_len > self.input_body_limit()
                            || (matches!(entry.position, PendingPosition::Application(_))
                                && !nuap_offer_fits(
                                    hashes.len() + 1,
                                    bytes + entry.canonical_len,
                                    offer_credit,
                                ))
                        {
                            break;
                        }
                        bytes += entry.canonical_len;
                        hashes.push(hash);
                    } else {
                        self.gossip_queued.remove(&hash);
                    }
                    self.gossip_order.pop_front();
                }
                (hashes, None, 0)
            };
            if !hashes.is_empty() {
                let message = if matches!(
                    self.pending[&hashes[0]].position,
                    PendingPosition::Application(_)
                ) {
                    self.node
                        .controller
                        .transactions_message(self.selected_application_raw(&hashes)?)?
                } else if self.is_uca() {
                    self.node
                        .controller
                        .uca_transactions_message(self.selected_uca_batch(&hashes)?)?
                } else {
                    self.node
                        .controller
                        .apfl_transactions_message(selected_apfl_batch(
                            &hashes,
                            &self.pending,
                            self.batch_size,
                        )?)?
                };
                if let Message::AssetTransactions { scope, batch } = message.as_ref() {
                    crate::native_pipeline::profile::asset_event(
                        "gossip_batch_prepared",
                        self.node.controller.context().height,
                        || {
                            json!({"source_ref": Arc::as_ptr(batch) as usize,
                            "rows": hashes.len(), "session": hex(&scope.session),
                                "sequence": scope.sequence,
                                "ordered_ids": crate::native_pipeline::profile::asset_ids(&hashes),
                                "repair_peer": repair_peer})
                        },
                    );
                }
                self.gossip_offer = Some(GossipOffer {
                    hashes,
                    message,
                    repair_peer,
                    // Only this offer can change its rows' missing bits, on
                    // acceptance below. A retired row discards the offer above.
                    repair_missing,
                    profile_wait: false,
                });
            }
        }
        let Some(offer) = &mut self.gossip_offer else {
            return Ok(());
        };
        let requested = if offer.repair_peer.is_some() {
            if let Message::Transactions {
                raw_transactions, ..
            } = offer.message.as_ref()
            {
                let recipients =
                    nuap_recipients(offer.repair_missing, &available, raw_transactions, |peer| {
                        self.node.controller.input_offer_bytes(peer)
                    });
                if !recipients.iter().any(|ready| *ready) {
                    // A retained prefix may outgrow every peer's credit. No
                    // reservation occurred. Reselect from unchanged debt.
                    self.gossip_offer = None;
                    return Ok(());
                }
                recipients
            } else {
                repair_recipients(offer.repair_missing, &available)
            }
        } else {
            vec![true; available.len()]
        };
        let targets = match offer.message.as_ref() {
            Message::Transactions {
                raw_transactions, ..
            } if offer.repair_peer.is_none() => {
                let eligible =
                    fresh_targets(&available, self.gossip_repair.mask, offer.profile_wait);
                Some(nuap_recipients(
                    bits(&eligible),
                    &available,
                    raw_transactions,
                    |peer| self.node.controller.input_offer_bytes(peer),
                ))
            }
            _ => None,
        };
        #[cfg(feature = "consensus-qualification")]
        let mut fragment = [0; 32];
        let Some(reserved) = self.node.controller.reserve_transactions(
            &offer.message,
            targets.as_ref().unwrap_or(&requested),
            if matches!(offer.message.as_ref(), Message::Transactions { .. }) {
                &offer.hashes
            } else {
                &[]
            },
            #[cfg(feature = "consensus-qualification")]
            Some(&mut fragment),
        )?
        else {
            if !offer.profile_wait && crate::native_pipeline::profile::asset_enabled() {
                self.node
                    .controller
                    .profile_transactions_wait(&offer.message, &requested);
            }
            offer.profile_wait = true;
            return Ok(());
        };
        if let Message::AssetTransactions { scope, .. } = offer.message.as_ref() {
            crate::native_pipeline::profile::asset_event(
                "gossip_offer_reserved",
                self.node.controller.context().height,
                || {
                    json!({"session":scope.session,"sequence":scope.sequence,
                        "repair_peer":offer.repair_peer,"wait_observed":offer.profile_wait,
                        "requested":requested,"reserved":reserved,
                        "repair_mask_before":self.gossip_repair.mask,
                        "prefer_repair_before":self.gossip_repair.prefer_repair})
                },
            );
        }
        let reserved = bits(&reserved);
        // A deferred fresh recipient still owns a repair obligation for
        // every row. Only an actual reservation clears a missing bit.
        let omitted = bits(&requested) & !reserved;
        for hash in &offer.hashes {
            if let Some(entry) = self.pending.get_mut(hash) {
                let old = entry.gossip_missing;
                let new = (old | omitted) & !reserved;
                if new != old {
                    self.gossip_repair.replace(old, new);
                    entry.gossip_missing = new;
                }
            }
            if offer.repair_peer.is_none() {
                self.gossip_queued.remove(hash);
            }
        }
        if let Some(peer) = offer.repair_peer {
            self.gossip_repair.accepted_batches += 1;
            self.gossip_repair.reserved_inputs += offer.hashes.len() as u64;
            self.gossip_repair.peer_turn = peer + 1;
        }
        #[cfg(feature = "consensus-qualification")]
        if matches!(offer.message.as_ref(), Message::Transactions { .. }) {
            self.admission.trace_reservation(
                self.node.controller.context().height,
                self.node.controller.round(),
                fragment,
                reserved,
                offer,
            );
        }
        // At most one preparation per poll and only one retained offer, shared
        // by new fanout and repair. Neither class can starve the other.
        self.gossip_repair.prefer_repair = offer.repair_peer.is_none();
        self.gossip_offer = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_first_peer_slot(nodes: &mut [RpcLifecycle]) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !nodes[0].node.controller.transactions_available_recipients()[0] {
            ensure!(
                Instant::now() < deadline,
                "original UDP/DONE did not reopen peer slot"
            );
            // Only the first remote drains. Other recipients retain their real
            // original handles; no synthetic completion or queue removal.
            nodes[0].node.poll(Instant::now())?;
            nodes[1].node.poll(Instant::now())?;
            while nodes[1].node.controller.take_transactions().is_some() {}
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    #[test]
    #[ignore = "real signed asset pool, actual native authentication and UDP; run alone"]
    fn pending_pull_recovers_same_signed_asset_without_fanout() -> Result<()> {
        super::super::super::uca_native_tests::with_uca_gossip_service_fixture(|nodes, signed| {
            use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
            let raw = signed[0].encode()?;
            let hash = uca::hash(&signed[0])?;
            let batch = Arc::new(AssetSpendBatchV3::from_raw(
                std::slice::from_ref(&raw),
                AssetSpendBatchLimitsV3 {
                    transactions: 1,
                    transaction_bytes: 8192,
                    body_bytes: 8192,
                },
            )?);
            nodes[0].incoming_from_client = false;
            nodes[0].incoming =
                Some((nodes[0].node.controller.uca_transactions_message(batch)?, 0));
            let deadline = Instant::now() + Duration::from_secs(15);
            while !nodes[0].pending.contains_key(&hash) {
                ensure!(
                    Instant::now() < deadline,
                    "source did not authenticate retained input"
                );
                nodes[0].poll_admission()?;
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!nodes[1].pending.contains_key(&hash));
            assert_eq!(nodes[0].pending[&hash].gossip_missing, 0);
            assert!(nodes[0].gossip_order.is_empty());

            // No client submission or new-fanout repair. Drive the real native
            // channels, the pull turn and the same receiving admission owner.
            while !nodes[1].pending.contains_key(&hash) {
                let now = Instant::now();
                ensure!(
                    now < deadline,
                    "recipient did not recover the original hash"
                );
                for node in nodes.iter_mut() {
                    node.node.poll(now)?;
                    node.poll_pending_asset_pull(now)?;
                    node.poll_admission()?;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let restored = nodes[1].selected_uca_batch(&[hash])?;
            assert_eq!(restored.raw_transaction(0)?, raw);
            assert_eq!(nodes[1].pending.len(), 1);
            assert!(nodes[1].gossip_order.is_empty());
            assert_eq!(nodes[0].pending[&hash].gossip_missing, 0);
            Ok(())
        })
    }

    #[test]
    #[ignore = "real trusted AOEM; original asset admission, gossip owner and UDP/DONE, run alone"]
    fn retained_fresh_offer_yields_reopened_slot_to_older_missing_input() -> Result<()> {
        super::super::super::uca_native_tests::with_uca_gossip_service_fixture(|nodes, signed| {
            retained_fresh_offer_case(nodes, signed, false)
        })
    }

    #[test]
    #[ignore = "real signed asset pool and original multi-peer UDP fanout, run alone"]
    fn repair_shares_one_original_fanout_with_all_identically_missing_peers() -> Result<()> {
        super::super::super::uca_native_tests::with_uca_gossip_service_fixture(|nodes, signed| {
            use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
            let raw = signed[..2]
                .iter()
                .map(|row| row.encode())
                .collect::<Result<Vec<_>, _>>()?;
            let batch = Arc::new(AssetSpendBatchV3::from_raw(
                &raw,
                AssetSpendBatchLimitsV3 {
                    transactions: 2,
                    transaction_bytes: 8192,
                    body_bytes: 16384,
                },
            )?);
            let rpc = &mut nodes[0];
            rpc.incoming_from_client = false;
            rpc.incoming = Some((
                rpc.node
                    .controller
                    .uca_transactions_message(batch.clone())?,
                0,
            ));
            let deadline = Instant::now() + Duration::from_secs(10);
            while rpc.incoming.is_some() || rpc.admission.has_pending_native_admission() {
                ensure!(
                    Instant::now() < deadline,
                    "original asset admission timeout"
                );
                rpc.poll_admission()?;
                std::thread::yield_now();
            }
            let hashes = signed[..2]
                .iter()
                .map(uca::hash)
                .collect::<Result<Vec<_>>>()?;
            let retained = rpc.pending_retention.bytes;
            for _ in 0..2 {
                let blocker = rpc
                    .node
                    .controller
                    .uca_transactions_message(batch.clone())?;
                assert_eq!(
                    rpc.node
                        .controller
                        .try_submit_transactions_to(&blocker, &[true, true, false])?,
                    Some(vec![true, true, false])
                );
            }
            for hash in &hashes {
                rpc.queue_gossip(*hash);
            }
            rpc.poll_gossip()?;
            for hash in &hashes {
                assert_eq!(rpc.pending[hash].gossip_missing, 0b011);
            }
            let (repair_hashes, missing) = select_repair(&rpc.order, &rpc.pending, 0, 2);
            assert_eq!(repair_hashes, hashes);
            assert_eq!(missing, 0b011);
            assert_eq!(
                repair_recipients(missing, &[false, false, true]),
                vec![false; 3],
                "a prepared repair mask must not retain old peer availability"
            );
            // Only those two receivers drain. The third has already reserved
            // this exact body and must not receive another repair obligation.
            while !nodes[0].node.controller.transactions_available_recipients()[..2]
                .iter()
                .all(|v| *v)
            {
                ensure!(
                    Instant::now() < deadline,
                    "original peer slots did not reopen"
                );
                for node in nodes.iter_mut().take(3) {
                    node.node.poll(Instant::now())?;
                }
                for node in nodes.iter_mut().take(3).skip(1) {
                    while node.node.controller.take_transactions().is_some() {}
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let rpc = &mut nodes[0];
            rpc.poll_gossip()?;
            assert_eq!(rpc.gossip_repair.accepted_batches, 1);
            assert_eq!(rpc.gossip_repair.counts[..3], [0; 3]);
            for hash in &hashes {
                assert_eq!(rpc.pending[hash].gossip_missing, 0);
            }
            assert_eq!(rpc.pending_retention.bytes, retained);
            assert!(
                !rpc.gossip_repair.prefer_repair,
                "fresh input keeps the next turn"
            );
            assert!(
                rpc.node.controller.head().is_none(),
                "fanout is not finality"
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "real trusted AOEM; original pool retirement and UDP/DONE, no fabricated finality, run alone"]
    fn retained_fresh_offer_requeues_live_rows_in_order_without_reviving_retired_input(
    ) -> Result<()> {
        super::super::super::uca_native_tests::with_uca_gossip_service_fixture(|nodes, signed| {
            retained_fresh_offer_case(nodes, signed, true)
        })
    }

    fn retained_fresh_offer_case(
        nodes: &mut [RpcLifecycle],
        signed: &[novovm_protocol::uca_spend::SignedAssetSpendV3],
        retire_retained_row: bool,
    ) -> Result<()> {
        use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
        let hashes = signed.iter().map(uca::hash).collect::<Result<Vec<_>>>()?;
        let bytes = signed
            .iter()
            .map(|row| row.encode())
            .collect::<Result<Vec<_>, _>>()?;
        let mut sources = Vec::new();
        for raw in &bytes {
            let source = Arc::new(AssetSpendBatchV3::from_raw(
                std::slice::from_ref(raw),
                AssetSpendBatchLimitsV3 {
                    transactions: 1,
                    transaction_bytes: 8192,
                    body_bytes: 8192,
                },
            )?);
            let rpc = &mut nodes[0];
            rpc.ingress_batch_boundary = false;
            rpc.incoming_from_client = false;
            rpc.incoming = Some((
                rpc.node
                    .controller
                    .uca_transactions_message(source.clone())?,
                0,
            ));
            let deadline = Instant::now() + Duration::from_secs(10);
            while rpc.incoming.is_some() || rpc.admission.has_pending_native_admission() {
                ensure!(
                    Instant::now() < deadline,
                    "original signed asset admission timeout"
                );
                rpc.poll_admission()?;
                std::thread::yield_now();
            }
            sources.push(source);
        }
        let rpc = &mut nodes[0];
        assert_eq!(rpc.pending.len(), signed.len());
        assert!(rpc.gossip_order.is_empty());
        rpc.batch_size = 1; // Keep one old and one new obligation distinct.
        let mut retained_bytes = rpc.pending_retention.bytes;
        assert_eq!(
            rpc.node.controller.transactions_available_recipients(),
            vec![true; 3]
        );
        for _ in 0..2 {
            let blocker = rpc
                .node
                .controller
                .uca_transactions_message(sources[0].clone())?;
            assert_eq!(
                rpc.node
                    .controller
                    .try_submit_transactions_to(&blocker, &[true, false, false])?,
                Some(vec![true, false, false])
            );
        }
        for hash in &hashes[..2] {
            rpc.queue_gossip(*hash);
            rpc.poll_gossip()?;
            assert_eq!(rpc.pending[hash].gossip_missing, 1);
        }
        assert_eq!(rpc.gossip_repair.counts[0], 2);
        assert!(rpc.gossip_repair.prefer_repair);
        assert_eq!(
            rpc.node.controller.transactions_available_recipients(),
            vec![false; 3]
        );
        if retire_retained_row {
            rpc.batch_size = 2;
            rpc.queue_gossip(hashes[4]);
        }
        rpc.queue_gossip(hashes[2]);
        rpc.poll_gossip()?;
        let waiting = rpc
            .gossip_offer
            .as_ref()
            .expect("fresh offer retained while all peers full");
        assert_eq!(
            waiting.hashes,
            if retire_retained_row {
                vec![hashes[4], hashes[2]]
            } else {
                vec![hashes[2]]
            }
        );
        assert!(waiting.repair_peer.is_none());
        assert!(rpc.gossip_order.is_empty());
        assert!(rpc.gossip_queued.contains(&hashes[2]));

        if retire_retained_row {
            rpc.queue_gossip(hashes[2]); // Already owned by the retained offer.
            rpc.queue_gossip(hashes[3]);
            rpc.queue_gossip(hashes[3]);
            assert_eq!(rpc.gossip_order, VecDeque::from([hashes[3]]));
            // Model a changed published nonce projection, then exercise
            // the real cleanup. This is a pool lifecycle condition, not
            // a synthetic receipt, executed transaction or finality proof.
            let stale = &rpc.pending[&hashes[4]];
            let released = sources[4].retained_bytes()? + stale.retained_metadata_bytes();
            let (signer, nonce) = stale.asset_position().unwrap();
            rpc.nonces.published(signer, nonce + 1);
            rpc.retire_stale_pending();
            retained_bytes -= released;
            assert_eq!(rpc.pending_retention.bytes, retained_bytes);
            assert!(!rpc.pending.contains_key(&hashes[4]));
            assert!(!rpc.gossip_queued.contains(&hashes[4]));
        }

        open_first_peer_slot(nodes)?;
        let rpc = &mut nodes[0];
        assert_eq!(
            rpc.node.controller.transactions_available_recipients(),
            vec![true, false, false]
        );
        rpc.poll_gossip()?;
        assert_eq!(
            rpc.gossip_repair.accepted_batches, 1,
            "a retained fresh offer must not bypass the already selected repair turn"
        );
        assert_eq!(rpc.pending[&hashes[0]].gossip_missing, 0);
        assert_eq!(
            rpc.pending[&hashes[1]].gossip_missing,
            if retire_retained_row { 0 } else { 1 }
        );
        let resumed = if retire_retained_row {
            vec![hashes[2], hashes[3]]
        } else {
            vec![hashes[2]]
        };
        assert_eq!(rpc.gossip_order, VecDeque::from(resumed.clone()));
        assert_eq!(rpc.gossip_queued, resumed.into_iter().collect());
        assert!(rpc.gossip_offer.is_none());
        assert!(!rpc.gossip_repair.prefer_repair);

        // The next reopened opportunity belongs to new input even though
        // another old repair remains: preemption must not starve fanout.
        open_first_peer_slot(nodes)?;
        nodes[0].poll_gossip()?;
        let rpc = &mut nodes[0];
        assert_eq!(rpc.gossip_repair.accepted_batches, 1);
        assert!(rpc.gossip_queued.is_empty() && rpc.gossip_order.is_empty());
        assert_eq!(rpc.pending[&hashes[2]].gossip_missing, 0b110);
        assert_eq!(
            rpc.pending[&hashes[1]].gossip_missing,
            if retire_retained_row { 0 } else { 1 }
        );
        assert!(rpc.gossip_repair.prefer_repair);
        if !retire_retained_row {
            open_first_peer_slot(nodes)?;
            nodes[0].poll_gossip()?;
        }
        let rpc = &nodes[0];
        assert_eq!(
            rpc.gossip_repair.accepted_batches,
            if retire_retained_row { 1 } else { 2 }
        );
        assert_eq!(rpc.pending[&hashes[1]].gossip_missing, 0);
        assert_eq!(
            rpc.gossip_repair.counts[..3],
            if retire_retained_row {
                [0, 2, 2]
            } else {
                [0, 1, 1]
            }
        );
        let retained = signed.len() - usize::from(retire_retained_row);
        assert_eq!(rpc.pending.len(), retained);
        assert_eq!(rpc.reservations.len(), retained);
        assert_eq!(rpc.pending_retention.bytes, retained_bytes);
        for (index, hash) in hashes.iter().enumerate() {
            if retire_retained_row && index == 4 {
                assert!(!rpc.pending.contains_key(hash));
                continue;
            }
            let AdmissionInput::Uca { batch, index: row } = &rpc.pending[hash].input else {
                panic!("signed asset source changed");
            };
            assert!(Arc::ptr_eq(batch, &sources[index]));
            assert_eq!(batch.raw_transaction(*row)?, bytes[index]);
        }
        assert!(
            rpc.node.controller.head().is_none(),
            "delivery is not finality"
        );
        Ok(())
    }

    fn application_row(hash: Hash, gossip_missing: u64) -> Pending {
        Pending {
            input: AdmissionInput::Application(vec![0; 5513]),
            admitted: None,
            canonical_len: 5513,
            position: PendingPosition::Application(application::ApplicationPosition {
                checked_parent: [0; 32],
                grant_id: hash,
                additional_grant_ids: [None; 3],
                expected_revision: 0,
            }),
            gossip_missing,
        }
    }

    #[test]
    fn nuap_reopen_repairs_only_live_debt_after_two_heights_retire() {
        // H395..398 selection geometry only. No signature, receipt or delivery
        // is inferred from these row sizes or local reservations.
        let mut pending = BTreeMap::new();
        let mut order = VecDeque::new();
        let mut hints = RepairHints::default();
        let blocked = [true, false, true];
        let reopened = [false, true, false];
        for i in 0..(3 * 908 + 535_u32) {
            let mut hash = [0; 32];
            hash[..4].copy_from_slice(&i.to_le_bytes());
            let missing = if i < 59 { 0 } else { 0b010 };
            hints.replace(0, missing);
            order.push_back(hash);
            pending.insert(hash, application_row(hash, missing));
        }
        assert_eq!(hints.next_peer(&blocked), None);
        assert_eq!(hints.counts[1], 3200);
        // Earlier reopening would have selected the omitted H395 suffix
        // and the start of H396, without reoffering the reserved prefix.
        let (early, _) = select_repair(&order, &pending, 1, 1024);
        assert!(early
            .iter()
            .copied()
            .eq(order.iter().skip(59).take(1024).copied()));
        for hash in order.drain(..2 * 908) {
            hints.remove(pending.remove(&hash).unwrap().gossip_missing);
        }
        assert_eq!(hints.counts[1], 1443);
        let mut repaired = Vec::new();
        for expected in [1024, 419] {
            let peer = hints.next_peer(&reopened).unwrap();
            let (rows, missing) = select_repair(&order, &pending, peer, 1024);
            assert_eq!(rows.len(), expected);
            let reserved = bits(&repair_recipients(missing, &reopened));
            assert_eq!(reserved, 0b010);
            for hash in rows {
                let row = pending.get_mut(&hash).unwrap();
                let old = row.gossip_missing;
                row.gossip_missing &= !reserved;
                hints.replace(old, row.gossip_missing);
                repaired.push(hash);
            }
        }
        assert!(repaired.into_iter().eq(order));
        assert_eq!(hints.next_peer(&reopened), None);
        assert_eq!(hints.mask, 0);
    }

    #[test]
    fn nuap_round_change_repairs_only_one_window_and_keeps_real_debt() {
        // H469..472 geometry. This tests scheduling, not signature authority.
        let order: VecDeque<_> = (0..3078u32)
            .map(|i| {
                let mut h = [0; 32];
                h[..4].copy_from_slice(&i.to_le_bytes());
                h
            })
            .collect();
        let mut pending = order
            .iter()
            .map(|h| (*h, application_row(*h, 0)))
            .collect::<BTreeMap<_, _>>();
        let window = application::selection_window(&order, &pending, 1024, ASSET_PLAN_ACCESS_KEYS);
        assert_eq!(window.len(), 908);
        let mut hints = RepairHints::default();
        let tail = *order.back().unwrap();
        pending.get_mut(&tail).unwrap().gossip_missing = 0b11;
        hints.replace(0, 0b11);
        for _ in 0..2 {
            hints.repair_window(
                0,
                window.clone(),
                &mut pending,
                &BTreeSet::from([order[0]]),
                &BTreeSet::from([order[1]]),
            );
        }
        assert_eq!(hints.counts[..2], [907, 1]);
        let (rows, _) = select_repair(&order, &pending, 0, 1024);
        assert!(rows
            .into_iter()
            .eq(window.iter().copied().skip(2).chain([tail])));
        assert_eq!(pending[&tail].gossip_missing, 0b11);
        assert_eq!(hints.next_peer(&[true, true]), Some(0));
    }

    #[test]
    fn nuap_repair_uses_uca_budget_and_preserves_recipient_order() {
        // Selection-only sizes from the 5,513-byte grant workload, no signature facts.
        let mut pending = BTreeMap::new();
        let mut order = VecDeque::new();
        for n in 0..74_u8 {
            let hash = [n; 32];
            order.push_back(hash);
            pending.insert(hash, application_row(hash, if n == 1 { 0 } else { 0b100 }));
        }
        let expected = order
            .iter()
            .copied()
            .filter(|h| *h != [1; 32])
            .collect::<Vec<_>>();
        let row = pending[&[0; 32]].canonical_len;
        for (credit, count) in [(0, 0), (1, 1), (row * 2 - 1, 1), (row * 2, 2)] {
            let (prefix, mask) = select_repair_with_credit(&order, &pending, 2, 1024, credit);
            assert_eq!(prefix, expected[..count]);
            assert_eq!(mask, if count == 0 { 0 } else { 0b100 });
        }
        // The old 384 KiB cap stopped at 71 rows, and a small configured
        // batch could not repair a single row with the old per-row budget.
        assert_eq!(select_repair(&order, &pending, 2, 1024), (expected, 0b100));
        assert_eq!(
            select_repair(&order, &pending, 2, 2),
            (vec![[0; 32], [2; 32]], 0b100)
        );
        assert_eq!(select_repair(&order, &pending, 0, 1024), (vec![], 0));
    }

    #[test]
    fn shared_nuap_repair_preserves_low_credit_debt_and_turn() {
        let rows = vec![vec![0; 5513]; 9];
        let mut debt = RepairHints::default();
        for _ in &rows {
            debt.replace(0, 0b11);
        }
        let available = [true, true];
        let budgets = [rows.len() * 5513, 48 * 1024];
        let reserve =
            |batch: &[Vec<u8>]| bits(&nuap_recipients(0b11, &available, batch, |p| budgets[p]));
        assert_eq!(reserve(&rows[..8]), 0b11);
        let reserved = reserve(&rows);
        assert_eq!(reserved, 0b01);
        for _ in &rows {
            debt.replace(0b11, 0b11 & !reserved);
        }
        debt.peer_turn = 1;
        assert_eq!(debt.next_peer(&available), Some(1));
        assert_eq!(debt.counts[..2], [0, rows.len()]);
        // Shrinking credit cannot consume the retained offer. Positive
        // credit still permits one indivisible, protocol-checked row.
        for (batch, expected) in [(&rows[..], 0), (&rows[..1], 0b10)] {
            assert_eq!(
                bits(&nuap_recipients(0b11, &available, batch, |p| p)),
                expected
            );
        }
    }

    #[test]
    fn fresh_nuap_honors_each_links_credit_without_blocking_healthy_peers() {
        let rows = vec![vec![0; 5513]; 9];
        let bytes = rows.iter().map(Vec::len).sum();
        let credit = [bytes, 48 * 1024, 0];
        let all = [true, true, false];
        let fresh = fresh_credit(&all, 0, |p| credit[p]);
        assert!(nuap_offer_fits(rows.len(), bytes, fresh));
        let reserved = bits(&nuap_recipients(0b111, &all, &rows, |p| credit[p]));
        assert_eq!(reserved, 0b001);
        let mut debt = RepairHints::default();
        for _ in &rows {
            debt.replace(0, 0b111 & !reserved);
        }
        assert_eq!(debt.counts[..3], [0, 9, 9]);
        assert_eq!(debt.next_peer(&all), Some(1));
        // Only the recovering peer remains eligible for the next fresh
        // prefix. A retained larger message must be reselected in order.
        for (available, blocked) in [([false, true, false], 0), (all, 0b001)] {
            let next = fresh_credit(&available, blocked, |p| credit[p]);
            assert!(!nuap_offer_fits(rows.len(), bytes, next));
            assert!(nuap_offer_fits(8, 8 * 5513, next));
        }
        assert!(nuap_offer_fits(1, 5513, 1));
        assert!(!nuap_offer_fits(1, 5513, 0));
    }

    #[test]
    fn fresh_nuap_leaves_lagging_peer_open_for_ordered_repair() {
        let available = [true, true, false];
        let targets = fresh_targets(&available, 0b001, false);
        assert_eq!(targets, [false, true, false]);
        assert_eq!(bits(&[true; 3]) & !bits(&targets), 0b101);
        assert_eq!(fresh_targets(&available, 0b011, false), [true; 3]);
        assert_eq!(fresh_targets(&available, 0b001, true), [true; 3]);
    }

    #[test]
    fn hints_isolate_full_peer_without_retransmitting_reserved_recipients() {
        let mut hints = RepairHints::default();
        hints.replace(0, 0b101);
        assert_eq!(hints.next_peer(&[false, true, true]), Some(2));
        hints.replace(0b101, 0b001);
        assert_eq!(hints.next_peer(&[false, true, true]), None);
        assert_eq!(hints.next_peer(&[true, true, true]), Some(0));
        hints.remove(0b001);
        assert_eq!(hints.counts, [0; 64]);
    }

    #[test]
    fn repair_reuses_only_retained_originals_with_same_body_budget_and_order() {
        let mut pending = BTreeMap::new();
        let mut order = VecDeque::new();
        for n in 0..5_u8 {
            let hash = [n; 32];
            order.push_back(hash);
            pending.insert(
                hash,
                Pending {
                    input: AdmissionInput::Raw(vec![n; 8]),
                    admitted: None,
                    canonical_len: 8,
                    position: PendingPosition::Asset {
                        signer: [1; 32],
                        nonce: n as u64,
                    },
                    gossip_missing: if n == 0 { 0 } else { 0b101 },
                },
            );
        }
        let (hashes, missing) = select_repair(&order, &pending, 2, 2);
        assert_eq!(hashes, vec![[1; 32], [2; 32]]);
        assert_eq!(missing, 0b101);
        assert_eq!(
            repair_recipients(missing, &[true, true, true]),
            vec![true, false, true]
        );
        assert_eq!(
            repair_recipients(missing, &[false, true, true]),
            vec![false, false, true]
        );
        pending.get_mut(&[2; 32]).unwrap().gossip_missing = 0b100;
        let (partial_hashes, partial_missing) = select_repair(&order, &pending, 2, 2);
        assert_eq!(partial_hashes, hashes);
        assert_eq!(partial_missing, 0b100);
        assert_eq!(
            repair_recipients(partial_missing, &[true; 3]),
            vec![false, false, true],
            "partial overlap must not retransmit the peer's reserved row"
        );
        pending.get_mut(&[2; 32]).unwrap().gossip_missing = 0b101;
        assert_eq!(select_repair(&order, &pending, 1, 2), (vec![], 0));
        pending.remove(&[1; 32]); // finalized/stale data must not be resurrected
        let (live_hashes, live_missing) = select_repair(&order, &pending, 2, 2);
        assert_eq!(live_hashes, vec![[2; 32], [3; 32]]);
        assert_eq!(live_missing, 0b101);
        assert_eq!(pending.len(), 4);
        pending.clear();
        let (empty_hashes, empty_missing) = select_repair(&order, &pending, 2, 2);
        assert!(empty_hashes.is_empty());
        assert_eq!(empty_missing, 0);
        assert_eq!(repair_recipients(empty_missing, &[true; 3]), vec![false; 3]);
    }

    #[test]
    fn repair_selects_signed_structural_rows_without_raw_projection() -> Result<()> {
        let raws: Vec<_> = (0..4)
            .map(|nonce| super::super::super::tests::signed_raw(19, nonce))
            .collect();
        let source = apfl_batch(&raws, 8)?;
        let mut pending = BTreeMap::new();
        let mut order = VecDeque::new();
        for (index, raw) in raws.iter().enumerate() {
            let checked = authenticate_transfer_v3(raw, 71, 1024)?;
            let hash = checked.tx_hash();
            order.push_back(hash);
            pending.insert(
                hash,
                Pending {
                    input: AdmissionInput::Apfl {
                        batch: source.clone(),
                        index,
                    },
                    admitted: None,
                    canonical_len: raw.len(),
                    position: PendingPosition::Asset {
                        signer: checked.nonce_identity(),
                        nonce: checked.transfer().nonce,
                    },
                    gossip_missing: if index == 0 { 0 } else { 0b100 },
                },
            );
        }
        let (selected, missing) = select_repair(&order, &pending, 2, 2);
        assert_eq!(selected, vec![order[1], order[2]]);
        assert_eq!(missing, 0b100);
        let repair = selected_apfl_batch(&selected, &pending, 2)?;
        for (index, raw) in raws[1..3].iter().enumerate() {
            assert!(repair.row(index)?.matches_canonical_bytes(raw)?);
        }
        for entry in pending.values() {
            let AdmissionInput::Apfl { batch, .. } = &entry.input else {
                panic!("repair expanded pending source");
            };
            assert!(Arc::ptr_eq(batch, &source));
        }
        pending.remove(&order[1]);
        assert_eq!(
            select_repair(&order, &pending, 2, 2),
            (vec![order[2], order[3]], 0b100)
        );
        assert_eq!(select_repair(&order, &pending, 1, 2), (vec![], 0));
        Ok(())
    }

    #[test]
    fn hints_remain_bounded_by_pool_entries_and_round_robin_peers() {
        let mut hints = RepairHints::default();
        for _ in 0..MAX_POOL {
            hints.replace(0, 0b111);
        }
        hints.peer_turn = 2;
        assert_eq!(hints.next_peer(&[true, true, true]), Some(2));
        hints.peer_turn = 3;
        assert_eq!(hints.next_peer(&[true, true, true]), Some(0));
        assert_eq!(hints.counts[0], MAX_POOL);
        for _ in 0..MAX_POOL {
            hints.remove(0b111);
        }
        assert_eq!(hints.next_peer(&[true, true, true]), None);
        assert_eq!(bits(&[true; 64]), u64::MAX);
    }
}
