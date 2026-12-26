//! NUAP consumes the existing signature permit, immutable-tree I/O and pool.
//! No application executor, grant database, asset nonce or fee lives here.
use super::*;
use crate::native_pipeline::consensus::business_activation::rules;
use crate::native_pipeline::consensus::native_lifecycle::SuccessorSelection;
use crate::native_pipeline::profile::{self, Phase as NuapPhase};
use crate::native_pipeline::{
    business::{
        uca_application::{self, ApplicationGrantAccessV1},
        uca_registration,
    },
    execution::plan::BatchContext,
    persistence::io::NodeReadReply,
    persistence::packet::ApplicationReceiptProjection,
    pipeline::{CandidatePipeline, ReadSeedLease, SignatureAdmissionOutput},
    state::frontier::{BulkCapture, CaptureStep, DeclaredAccess},
};
use novovm_protocol::uca_application::{
    application_grant_allows_height, ApplicationGrantActionV1, SignedApplicationGrantV1,
};

pub(super) const MAX_ROWS: usize = novovm_exec::pq_signature::MLDSA_VERIFY_BATCH_MAX_ITEMS;
const ACCESS_KEYS_PER_ROW: usize = 35;
const ROW_TURN: Duration = Duration::from_micros(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ApplicationPosition {
    pub(super) grant_id: Hash,
    pub(super) additional_grant_ids: [Option<Hash>; 3],
    pub(super) expected_revision: u64,
    // Decision at which the selector was checked or proved unchanged by
    // contiguous, published NUAP writes. Never authority for execution.
    pub(super) checked_parent: Hash,
}

impl ApplicationPosition {
    fn grant_ids(self) -> impl Iterator<Item = Hash> {
        std::iter::once(self.grant_id).chain(self.additional_grant_ids.into_iter().flatten())
    }

    fn advance_unchanged(&mut self, old: Hash, new: Hash, written: &BTreeSet<Hash>) {
        if self.checked_parent == old
            && self.additional_grant_ids == [None; 3]
            && !written.contains(&self.grant_id)
        {
            self.checked_parent = new;
        }
    }

    fn independent_authorization(
        &self,
        checked_parent: Hash,
        height: u64,
        intent: &novovm_protocol::uca_application::ApplicationGrantIntentV1,
        parent_grants: &BTreeSet<Hash>,
    ) -> bool {
        self.checked_parent == checked_parent
            && self.expected_revision == intent.expected_revision
            && self.additional_grant_ids == [None; 3]
            && !parent_grants.contains(&self.grant_id)
            && intent.valid_from_height <= height
            && height < intent.valid_until_height
            && matches!(intent.action, ApplicationGrantActionV1::Authorize {
                expires_at_height, ..
            } if application_grant_allows_height(expires_at_height, height))
    }
}

// The checked NUAR projection binds every Authorize to just its signed
// selector. Revoke and both replacement forms have revoked=true and the
// latter may change *additional* selectors. Never infer their write set.
fn single_grant_writes(rows: &[ApplicationReceiptProjection]) -> Option<BTreeSet<Hash>> {
    let mut writes = BTreeSet::new();
    for row in rows {
        if row.receipt.revoked || !writes.insert(row.receipt.grant_id) {
            return None;
        }
    }
    (!writes.is_empty()).then_some(writes)
}

pub(super) fn skip_nonce_selection(
    pending: usize,
    application_rows: usize,
    reading_nonces: bool,
    prepared_asset: bool,
) -> bool {
    application_rows != 0 && pending == application_rows && !reading_nonces && !prepared_asset
}

pub(crate) fn is_application_context(
    context: &crate::native_pipeline::execution::plan::BatchContext,
) -> bool {
    crate::native_pipeline::business::uca_registration::is_profile(context)
        || (context.business_program == uca_application::application_program_id_v1()
            && context.semantic_version == uca_application::APPLICATION_SEMANTIC_VERSION_V1
            && context.receipt_codec == uca_application::application_receipt_codec_v1())
}

/// Dispatch only; NUAP shape and signatures are checked by the original owner.
pub(super) fn raw_input(v4: bool, raw: Vec<u8>) -> AdmissionInput {
    if v4 && raw.starts_with(b"NUAP") {
        AdmissionInput::Application(raw)
    } else {
        AdmissionInput::Raw(raw)
    }
}

fn position(admitted: &AdmittedTransfer, checked_parent: Hash) -> Result<ApplicationPosition> {
    let intent = admitted
        .checked_application()
        .context("application fact missing")?
        .intent();
    let mut additional_grant_ids = [None; 3];
    for (index, effect) in intent.state_effects().skip(1).enumerate() {
        *additional_grant_ids
            .get_mut(index)
            .context("invalid number of application effects")? = Some(effect.selector.grant_id()?);
    }
    Ok(ApplicationPosition {
        grant_id: intent.selector.grant_id()?,
        additional_grant_ids,
        expected_revision: intent.expected_revision,
        checked_parent,
    })
}

pub(super) fn receipt_json(hash: Hash, status: &ApplicationCommandStatusV1) -> Value {
    let ApplicationCommandStatusV1::Finalized {
        receipt,
        height,
        block_hash,
        state_root,
    } = status
    else {
        return json!({"tx_hash":hex(&hash), "state":"rejected_application", "finalized":false, "proof_verified":false});
    };
    json!({"tx_hash":hex(&hash), "state":"finalized_application",
        "finalized":true, "executed":true, "proof_verified":false,
        "finality_kind":"BFT_durable", "grant_id":hex(&receipt.grant_id),
        "previous_revision":receipt.previous_revision, "revision":receipt.revision,
        "revoked":receipt.revoked, "block_height":height,
        "not_before_height":receipt.not_before_height, "expires_at_height":receipt.expires_at_height,
        "state_root":hex(state_root), "block_hash":hex(block_hash)})
}

pub(super) fn finalized_status(
    receipt: novovm_protocol::uca_application::ApplicationGrantReceiptV1,
    point: ParentPoint,
) -> ApplicationCommandStatusV1 {
    ApplicationCommandStatusV1::Finalized {
        receipt,
        height: point.height,
        block_hash: point.block_hash,
        state_root: point.state_root,
    }
}

// Keep an unavailable state reader distinct from a definitive grant rejection.
#[derive(Debug)]
struct StateReadFailed;

impl std::fmt::Display for StateReadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NUAP state capture unavailable")
    }
}

mod batch;
use batch::ApplicationRead;

fn reattach(
    input: &AdmissionInput,
    admitted: &AdmittedTransfer,
) -> Result<novovm_exec::uca_application::CheckedApplicationGrantV1> {
    let AdmissionInput::Application(raw) = input else {
        anyhow::bail!("application input required")
    };
    admitted
        .checked_application()
        .context("application signature fact required")?
        .reattach(SignedApplicationGrantV1::decode(raw)?)
}

pub(super) struct ApplicationWork {
    // Keep the SAME ingress byte/slot permit throughout authority I/O.
    _output: SignatureAdmissionOutput,
    rows: VecDeque<Result<(AdmissionInput, AdmittedTransfer)>>,
    pub(super) results: VecDeque<Result<Hash>>,
    read: Option<ApplicationRead>,
    parent: Option<ParentPoint>,
    pool_wait: Option<(usize, usize, usize)>,
}

impl ApplicationWork {
    pub(super) fn has_local_rows(&self) -> bool {
        self.read
            .as_ref()
            .is_some_and(ApplicationRead::has_local_rows)
    }

    pub(super) fn new(mut output: SignatureAdmissionOutput) -> Self {
        let mut rows = VecDeque::with_capacity(output.len());
        while let Some(row) = output.pop_admitted() {
            rows.push_back(row.result.map(|checked| (row.input, checked)));
        }
        Self {
            _output: output,
            rows,
            results: VecDeque::new(),
            read: None,
            parent: None,
            pool_wait: None,
        }
    }
}

pub(super) struct ApplicationSelection {
    position: Position,
    hashes: VecDeque<Hash>,
    selected: Vec<Hash>,
    revision: u64,
    read: Option<ApplicationRead>,
}

/// References only: missing facts or stale authority still fail in capture.
pub(super) fn selection_window<'a>(
    order: impl IntoIterator<Item = &'a Hash>,
    pending: &BTreeMap<Hash, Pending>,
    batch_size: usize,
    key_limit: usize,
) -> VecDeque<Hash> {
    let mut hashes = VecDeque::new();
    let mut bytes = 0;
    let mut access_keys = 0;
    for hash in order {
        let Some(entry) = pending.get(hash) else {
            continue;
        };
        let PendingPosition::Application(position) = entry.position else {
            continue;
        };
        let Some(row_bytes) = entry.selection_input_bytes() else {
            continue;
        };
        let grants = position.grant_ids().count();
        let row_keys = ACCESS_KEYS_PER_ROW * grants + usize::from(grants == 4);
        if hashes.len() == batch_size.min(MAX_ROWS)
            || row_bytes > super::super::uca_body_byte_limit(batch_size).saturating_sub(bytes)
            || row_keys > key_limit.saturating_sub(access_keys)
        {
            break;
        }
        bytes += row_bytes;
        access_keys += row_keys;
        hashes.push_back(*hash);
    }
    hashes
}

pub(super) fn remember_status(
    receipts: &mut BTreeMap<Hash, ApplicationCommandStatusV1>,
    recent: &mut VecDeque<Hash>,
    hash: Hash,
    status: ApplicationCommandStatusV1,
) {
    if matches!(
        receipts.get(&hash),
        Some(ApplicationCommandStatusV1::Finalized { .. })
    ) {
        return;
    }
    let finalized = matches!(status, ApplicationCommandStatusV1::Finalized { .. });
    if receipts.insert(hash, status).is_none() {
        recent.push_back(hash);
    } else if finalized {
        // A local rejection may be old. Retain the newly certified result
        // for the same interval as the other commands in its block.
        recent.retain(|previous| *previous != hash);
        recent.push_back(hash);
    }
}

pub(super) fn trim_recent(
    receipts: &mut BTreeMap<Hash, ApplicationCommandStatusV1>,
    recent: &mut VecDeque<Hash>,
    mut evict_asset: impl FnMut(&Hash),
) {
    while recent.len() > RECENT_RECEIPTS {
        let hash = recent.pop_front().expect("recent receipt");
        evict_asset(&hash);
        receipts.remove(&hash);
    }
}

impl RpcLifecycle {
    #[cfg(test)]
    pub(crate) fn grant_projection_for_test(&self, id: Hash) -> Option<ApplicationCommandStatusV1> {
        self.application_receipts.get(&id).cloned()
    }

    pub(super) fn record_application_status(
        &mut self,
        hash: Hash,
        status: ApplicationCommandStatusV1,
    ) {
        remember_status(
            &mut self.application_receipts,
            &mut self.recent,
            hash,
            status,
        );
        self.trim_recent_receipts();
    }

    pub(super) fn trim_recent_receipts(&mut self) {
        trim_recent(&mut self.application_receipts, &mut self.recent, |hash| {
            self.receipts.remove(hash);
        });
    }
    pub(crate) fn supports_application(&self) -> bool {
        is_application_context(
            &self
                .node
                .business_context(self.node.controller.context().height),
        )
    }

    pub(super) fn poll_application_admission(
        &mut self,
        work: &mut ApplicationWork,
        broadcast: bool,
    ) -> Result<bool> {
        // Decision publication can precede AdvanceHeight. A result from the
        // old parent must never reinsert a command the warm view just retired.
        if self.projection_error.is_none()
            && self.node.controller.head().is_some_and(|head| {
                head != self.node.controller.parent() || self.indexed_height != head.height
            })
        {
            return Ok(false);
        }
        // Drain local rows and terminal rejections in the same turn. A
        // pending reader or unchanged pool still yields immediately.
        let start = Instant::now();
        loop {
            let before = work.rows.len();
            let done = self.poll_application_row(work, broadcast, start)?;
            if done
                || work.rows.len() == before
                || (work.results.back().is_some_and(Result::is_ok) && !work.has_local_rows())
                || start.elapsed() >= ROW_TURN
            {
                return Ok(done);
            }
        }
    }

    fn poll_application_row(
        &mut self,
        work: &mut ApplicationWork,
        broadcast: bool,
        started: Instant,
    ) -> Result<bool> {
        let parent = self.node.controller.parent();
        let _timing = profile::span(NuapPhase::NuapAdmissionPoll);
        if work.parent != Some(parent) {
            work.parent = Some(parent);
            work.read = None;
            work.pool_wait = None;
        }
        if work.rows.is_empty() {
            return Ok(true);
        }
        let pool = (
            self.pending.len(),
            self.pending_bytes,
            self.pending_retention.bytes,
        );
        if work.pool_wait == Some(pool) {
            self.ingress_batch_boundary = true;
            return Ok(false);
        }
        work.pool_wait = None;
        let result = match work.rows.front().expect("application row") {
            Err(_) if self.application_journal.restoring => {
                anyhow::bail!("NUAP journal signature could not be verified")
            }
            Err(_) => Some(Err(anyhow::anyhow!("application signature rejected"))),
            Ok((input, admitted)) => {
                let result = (|| {
                    ensure!(
                        self.supports_application() && self.projection_error.is_none(),
                        "application rules unavailable"
                    );
                    let intent = admitted
                        .checked_application()
                        .context("application fact missing")?
                        .intent();
                    ensure!(
                        intent.selector.chain_id == self.node.template.chain_id
                            && intent.selector.genesis
                                == self.node.template.genesis_config_commitment,
                        "application domain mismatch"
                    );
                    if work.read.is_none() {
                        work.read = Some(ApplicationRead::new(
                            &self.node.pipeline,
                            parent,
                            &self.node.business_context(parent.height.saturating_add(1)),
                        )?);
                    }
                    if !work.read.as_mut().expect("application read").plan(
                        &self.node.pipeline,
                        &self.application_receipts,
                        work.rows.iter().map_while(|row| {
                            row.as_ref().ok().map(|(input, admitted)| (input, admitted))
                        }),
                        started,
                    )? {
                        self.admission.made_progress = true;
                        return Ok(None);
                    }
                    work.read.as_mut().expect("application read").poll(
                        &self.node.pipeline,
                        input,
                        admitted,
                        &mut self.admission.made_progress,
                        started,
                    )
                })();
                match result {
                    Ok(None) => None,
                    Ok(Some(id)) => Some(Ok(id)),
                    Err(e) if e.is::<StateReadFailed>() || self.projection_error.is_some() => {
                        return Err(e);
                    }
                    Err(e) => Some(Err(e)),
                }
            }
        };
        let Some(result) = result else {
            return Ok(false);
        };
        if result.is_err() || work.read.as_ref().is_some_and(ApplicationRead::exhausted) {
            work.read = None;
        }
        if result.is_ok() {
            let Ok((input, admitted)) = work.rows.front().expect("application row") else {
                unreachable!()
            };
            let metadata = admitted.retained_metadata_bytes();
            let bytes = input.encoded_len()?;
            if self.pending.len() >= MAX_POOL
                || bytes > MAX_POOL_BYTES.saturating_sub(self.pending_bytes)
                || crate::native_pipeline::ingress::batch::admission_retained_bytes(
                    std::slice::from_ref(input),
                )?
                .checked_add(metadata)
                .is_none_or(|n| n > MAX_POOL_BYTES.saturating_sub(self.pending_retention.bytes))
            {
                work.read = None;
                self.checkpoint_applications()?;
                work.pool_wait = Some(pool);
                self.ingress_batch_boundary = true;
                return Ok(false);
            }
        }
        let row = work.rows.pop_front().expect("application row");
        let command_id = result.as_ref().ok().copied().or_else(|| {
            row.as_ref().ok().and_then(|(_, admitted)| {
                admitted.checked_application()?.intent().command_id().ok()
            })
        });
        // No yield or queue mutation between preflight and taking this exact row.
        let result = result.and_then(|id| {
            let (input, admitted) = row?;
            self.admit_application_checked(input, admitted, id, broadcast)
        });
        if let Some(hash) =
            command_id.filter(|hash| result.is_err() && !self.pending.contains_key(hash))
        {
            self.record_application_status(hash, ApplicationCommandStatusV1::Rejected);
        }
        work.results.push_back(result);
        self.admission.made_progress = true;
        Ok(work.rows.is_empty())
    }

    fn admit_application_checked(
        &mut self,
        input: AdmissionInput,
        admitted: AdmittedTransfer,
        hash: Hash,
        broadcast: bool,
    ) -> Result<Hash> {
        ensure!(
            self.supports_application() && self.node.pipeline.owns_admitted(&admitted),
            "application owner/profile mismatch"
        );
        let key = position(&admitted, self.node.controller.parent().decision_hash)?;
        batch::ensure_unfinalized(&self.application_receipts, hash)?;
        if let Some(existing) = self.pending.get(&hash) {
            ensure!(
                matches!((&existing.input, &input), (AdmissionInput::Application(a), AdmissionInput::Application(b)) if a == b),
                "application duplicate signed bytes mismatch"
            );
            if broadcast {
                self.queue_gossip(hash);
            }
            return Ok(hash);
        }
        ensure!(
            !key.grant_ids()
                .any(|grant| self.pending_grants.contains(&grant)),
            "application grant already pending"
        );
        let canonical_len = input.encoded_len()?;
        ensure!(
            self.pending.len() < MAX_POOL
                && canonical_len <= MAX_POOL_BYTES.saturating_sub(self.pending_bytes),
            "application pool backpressure"
        );
        self.pending_retention.reserve(
            &input,
            admitted.retained_metadata_bytes(),
            MAX_POOL_BYTES,
        )?;
        self.pending_grants.extend(key.grant_ids());
        self.application_rows += 1;
        self.pending_bytes += canonical_len;
        self.pending.insert(
            hash,
            Pending {
                input,
                admitted: Some(admitted),
                canonical_len,
                position: PendingPosition::Application(key),
                gossip_missing: 0,
            },
        );
        self.application_journal.dirty = true;
        if self.application_receipts.remove(&hash).is_some() {
            self.recent.retain(|previous| *previous != hash);
        }
        self.order.push_back(hash);
        self.pool_revision = self.pool_revision.wrapping_add(1);
        if broadcast {
            self.queue_gossip(hash);
        }
        Ok(hash)
    }

    pub(super) fn selected_application_raw(&self, hashes: &[Hash]) -> Result<Vec<Vec<u8>>> {
        hashes
            .iter()
            .map(|hash| {
                match &self
                    .pending
                    .get(hash)
                    .context("application row missing")?
                    .input
                {
                    AdmissionInput::Application(raw) => Ok(raw.clone()),
                    _ => anyhow::bail!("mixed application and asset candidate"),
                }
            })
            .collect()
    }

    // A window can outlive the short interval between local parent
    // execution and its ACK. Only its source marker changes. Keep the
    // authenticated prefix, remaining IDs and any in-flight read together.
    pub(super) fn advance_application_selection(&mut self, source: VoteContext, round: u64) {
        self.advance_unchanged_grants(source, round);
        let Some(window) = self.application_selection.as_mut() else {
            return;
        };
        if window.position.source == Some((source, round))
            && (!window.hashes.is_empty() || !window.selected.is_empty())
            && SuccessorSelection::matches_ack(
                source,
                round,
                window.position.parent,
                &self.node.controller.progress,
            )
        {
            window.position.source = None;
        } else {
            self.application_selection = None;
        }
    }

    // Only an exact, local publication can extend a selection hint. Missing
    // packets, skipped heights or business transitions force a fresh read.
    fn advance_unchanged_grants(&mut self, source: VoteContext, round: u64) {
        let controller = &self.node.controller;
        let point = controller.parent();
        if self.application_rows == 0
            || point.height != source.height
            || !SuccessorSelection::matches_ack(source, round, point, &controller.progress)
        {
            return;
        }
        let Some(packet) = controller.published_packet(point) else {
            return;
        };
        let Some(rows) = packet.application_projection() else {
            return;
        };
        if packet.context().parent_block_hash != source.parent_block_hash
            || rows.len() != packet.transaction_count()
            || rules(packet.context())
                != rules(&self.node.business_context(controller.context().height))
        {
            return;
        }
        let Some(written) = single_grant_writes(rows) else {
            return;
        };
        for row in self.pending.values_mut() {
            if let PendingPosition::Application(key) = &mut row.position {
                key.advance_unchanged(source.parent_decision_hash, point.decision_hash, &written);
            }
        }
    }

    // The input is still owned by Lookahead. Announce it only when the same
    // Arc has passed the exact journal ACK and moved into the ordinary owner.
    pub(super) fn poll_application_promotion(&mut self) -> bool {
        let Some(offer) = self.offer.as_mut().filter(|o| {
            o.position.source.is_some() && matches!(o.message.as_ref(), Message::Body { .. })
        }) else {
            return false;
        };
        let controller = &mut self.node.controller;
        if controller.context().height < offer.position.height {
            return false;
        }
        if controller.parent() != offer.position.parent
            || controller.round() != offer.position.round
        {
            self.offer = None;
            return false;
        }
        if controller.promoted_application_ready(&offer.message) {
            controller.announce_application(&offer.message, &offer.hashes);
            offer.position.source = None;
            self.offered = Some(offer.position);
            self.prefer_application = false;
            self.ingress_batch_boundary = false;
        } else if !controller.has_successor_target(offer.position.height) {
            self.offer = None;
            return false;
        }
        true
    }

    fn application_successor(&self, height: u64) -> Result<Option<SuccessorSelection>> {
        #[cfg(test)]
        if std::env::var_os("NOVOVM_TEST_NUAP_SERIAL").is_some() {
            return Ok(None);
        }
        let Some(next) = height.checked_add(1) else {
            return Ok(None);
        };
        let controller = &self.node.controller;
        if self.pending.len() != self.application_rows
            || controller.has_successor_target(next)
            || self.registrations.verified_at(controller.parent())
            || rules(&self.node.business_context(height))
                != rules(&self.node.business_context(next))
        {
            return Ok(None);
        }
        controller.successor_selection()
    }

    pub(super) fn application_window(&self, excluded: Option<&BTreeSet<Hash>>) -> VecDeque<Hash> {
        let key_limit = self
            .node
            .pipeline
            .capture_budget()
            .keys
            .min(ASSET_PLAN_ACCESS_KEYS)
            .min(crate::native_pipeline::state::tree::MAX_BATCH_READ_KEYS);
        selection_window(
            self.order
                .iter()
                .filter(|id| excluded.is_none_or(|set| !set.contains(*id))),
            &self.pending,
            self.batch_size,
            key_limit,
        )
    }

    // Reuse current-parent admission for simple, live, disjoint grants.
    // A local, executed grant-only parent cannot change another single-grant
    // selector or its issuer identity. Missing execution evidence, compound
    // effects, stale intake or expiry require the usual selector read.
    // This hint only nominates original inputs. The exact child
    // capture, account checks and AOEM execution still run on the new root.
    fn independent_application_window(
        &self,
        parent_grants: &BTreeSet<Hash>,
        hashes: &VecDeque<Hash>,
        height: u64,
    ) -> bool {
        if hashes.is_empty() {
            return false;
        }
        let checked_parent = self.node.controller.parent().decision_hash;
        hashes.iter().all(|hash| {
            let Some(entry) = self.pending.get(hash) else {
                return false;
            };
            let PendingPosition::Application(key) = entry.position else {
                return false;
            };
            entry.admitted.as_ref().is_some_and(|fact| {
                self.node.pipeline.owns_admitted(fact)
                    && fact.checked_application().is_some_and(|grant| {
                        key.independent_authorization(
                            checked_parent,
                            height,
                            grant.intent(),
                            parent_grants,
                        )
                    })
            })
        })
    }

    /// Both heights use the same ordered grant selector. A speculative
    /// rejection can never evict a published row.
    pub(super) fn poll_application_selection(&mut self) -> Result<bool> {
        if !self.supports_application() {
            return Ok(false);
        }
        let _timing = profile::span(NuapPhase::NuapSelectionPoll);
        let has_application = !self.pending_grants.is_empty();
        if !has_application && self.application_selection.is_none() {
            return Ok(false);
        }
        if self.application_selection.is_none()
            && !self.prefer_application
            && self.pending.len() != self.application_rows
        {
            return Ok(false);
        }
        let current = self.node.controller.context().height;
        let successor = if self.node.controller.is_local_leader()?
            && !self.node.controller.has_successor_target(current)
        {
            None
        } else if let Some(next) = self.application_successor(current)? {
            Some(next)
        } else {
            self.application_selection = None;
            return Ok(false);
        };
        let parent = successor
            .as_ref()
            .map_or_else(|| self.node.controller.parent(), |s| s.parent);
        let position = Position {
            height: parent
                .height
                .checked_add(1)
                .context("application height exhausted")?,
            round: successor
                .as_ref()
                .map_or_else(|| self.node.controller.round(), |_| 0),
            parent,
            source: successor.as_ref().map(|s| (s.source, s.source_round)),
        };
        if self.offered == Some(position) {
            return Ok(true);
        }
        // A fresh leader otherwise freezes the first admitted row even when
        // the same bounded capture already has more local rows. Yield only
        // while that prefix is draining. At capture exhaustion the admission
        // loop returns before opening another read. Never wait on a peer,
        // a new signature batch, I/O, a full pool or an existing selection.
        if self.application_selection.is_none()
            && !self.ingress_batch_boundary
            && self.application_rows < self.batch_size.min(MAX_ROWS)
            && self.admission.draining_application_capture()
        {
            return Ok(true);
        }
        if self.application_selection.as_ref().is_none_or(|s| {
            s.position != position
                || (s.hashes.is_empty()
                    && s.selected.is_empty()
                    && s.revision != self.pool_revision)
        }) {
            crate::native_pipeline::profile::application_stage("nuap_window", position.height);
            let (excluded, parent_grants) = if let Some(s) = &successor {
                let rows = self.node.controller.parent_application_projection(s)?;
                let ids = rows.iter().map(|r| r.receipt.command_id).collect();
                (Some(ids), single_grant_writes(rows))
            } else {
                (None, Some(BTreeSet::new()))
            };
            let mut hashes = self.application_window(excluded.as_ref());
            if crate::native_pipeline::profile::asset_enabled() {
                self.record_selection_gate("nuap_window", Some(position), hashes.len(), None, None);
            }
            let selected = if parent_grants.as_ref().is_some_and(|writes| {
                self.independent_application_window(writes, &hashes, position.height)
            }) {
                std::mem::take(&mut hashes).into()
            } else {
                Vec::new()
            };
            self.application_selection = Some(ApplicationSelection {
                position,
                hashes,
                selected,
                revision: self.pool_revision,
                read: None,
            });
        }
        let mut selection = self
            .application_selection
            .take()
            .expect("application selection");
        let start = Instant::now();
        while let Some(hash) = selection.hashes.front().copied() {
            let result = (|| {
                let entry = self
                    .pending
                    .get(&hash)
                    .context("application selection row retired")?;
                let admitted = entry
                    .admitted
                    .as_ref()
                    .context("application selection fact missing")?;
                if selection.read.is_none() {
                    selection.read = Some(ApplicationRead::new(
                        &self.node.pipeline,
                        parent,
                        &self.node.business_context(parent.height.saturating_add(1)),
                    )?);
                }
                if !selection.read.as_mut().expect("application read").plan(
                    &self.node.pipeline,
                    &self.application_receipts,
                    selection.hashes.iter().map_while(|h| {
                        let row = self.pending.get(h)?;
                        Some((&row.input, row.admitted.as_ref()?))
                    }),
                    start,
                )? {
                    self.admission.made_progress = true;
                    return Ok(None);
                }
                selection
                    .read
                    .as_mut()
                    .expect("application selection read")
                    .poll(
                        &self.node.pipeline,
                        &entry.input,
                        admitted,
                        &mut self.admission.made_progress,
                        start,
                    )
            })();
            match result {
                Ok(None) => {
                    self.application_selection = Some(selection);
                    return Ok(true);
                }
                Ok(Some(id)) => {
                    ensure!(id == hash, "selected application changed");
                    selection.selected.push(hash);
                }
                Err(e) if e.is::<StateReadFailed>() => return Err(e),
                Err(_) if successor.is_some() => {
                    // A different decision may make this command valid.
                    selection.read = None;
                }
                Err(_) => {
                    selection.read = None;
                    self.detach_application_pending(hash);
                    self.order.retain(|h| *h != hash);
                    self.gossip_order.retain(|h| *h != hash);
                    self.record_application_status(hash, ApplicationCommandStatusV1::Rejected);
                    self.gossip_rejected += 1;
                }
            }
            // This row completed. Do not let the native tick park while
            // advancing a ready prefix. A pending I/O ticket returns above.
            self.admission.made_progress = true;
            selection.hashes.pop_front();
            if selection
                .read
                .as_ref()
                .is_some_and(ApplicationRead::exhausted)
            {
                selection.read = None;
            }
            if start.elapsed() >= ROW_TURN {
                self.application_selection = Some(selection);
                return Ok(true);
            }
        }
        selection
            .selected
            .retain(|hash| self.pending.contains_key(hash));
        if selection.selected.is_empty() {
            if successor.is_some() {
                // Do not repeatedly scan the same parent-only pool.
                self.application_selection = Some(selection);
            }
            return Ok(false);
        }
        let context = if let Some(s) = &successor {
            let Some(mut ctx) = self.body_context(position.height, parent)? else {
                self.application_selection = Some(selection);
                return Ok(true);
            };
            if proposal_time::enabled(&ctx) {
                let (_, basis) = s.basis.context("missing parent timestamp")?;
                let Some(time) = proposal_time::proposer_timestamp(basis.timestamp_unix_ms) else {
                    self.application_selection = Some(selection);
                    return Ok(true);
                };
                ctx.timestamp_unix_ms = time;
            }
            Some(ctx)
        } else {
            self.proposal_context(position)?
        };
        let Some(context) = context else {
            self.application_selection = Some(selection);
            return Ok(true);
        };
        let message = Arc::new(Message::Body {
            context,
            raw_transactions: self.selected_application_raw(&selection.selected)?,
        });
        let admitted = selection
            .selected
            .iter()
            .map(|hash| {
                self.pending
                    .get(hash)
                    .and_then(|entry| entry.admitted.as_ref())
                    .context("selected application missing signature evidence")
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some(s) = successor {
            if self.node.controller.offer_successor_admitted(
                &message,
                &s,
                &self.node.pipeline,
                &admitted,
            )? {
                self.offer = Some(LocalOffer {
                    position,
                    message,
                    hashes: selection.selected,
                });
            } else {
                self.application_selection = Some(selection);
            }
            return Ok(true);
        }
        if self
            .node
            .controller
            .offer_admitted(&message, &admitted, &self.node.pipeline)?
        {
            self.node
                .controller
                .announce_application(&message, &selection.selected);
            crate::native_pipeline::profile::application_stage("nuap_offered", position.height);
            if crate::native_pipeline::profile::asset_enabled() {
                self.record_selection_gate(
                    "nuap_offered",
                    Some(position),
                    selection.selected.len(),
                    None,
                    None,
                );
            }
            self.offer = Some(LocalOffer {
                position,
                message,
                hashes: selection.selected,
            });
            self.offered = Some(position);
            self.prefer_application = false;
            self.ingress_batch_boundary = false;
        } else {
            self.application_selection = Some(selection);
        }
        Ok(true)
    }

    /// Caller prunes order queues before returning control to gossip or selection.
    pub(super) fn detach_application_pending(&mut self, hash: Hash) {
        if let Some(entry) = self.pending.remove(&hash) {
            self.application_journal.dirty = true;
            self.application_rows -= 1;
            if let PendingPosition::Application(key) = entry.position {
                for grant in key.grant_ids() {
                    self.pending_grants.remove(&grant);
                }
            } else {
                unreachable!("not a pending application");
            }
            self.gossip_repair.remove(entry.gossip_missing);
            self.pending_bytes -= entry.canonical_len;
            self.pending_retention
                .release(&entry.input, entry.retained_metadata_bytes());
            self.pool_revision = self.pool_revision.wrapping_add(1);
        }
        self.gossip_queued.remove(&hash);
    }
}

#[cfg(test)]
mod tests;
