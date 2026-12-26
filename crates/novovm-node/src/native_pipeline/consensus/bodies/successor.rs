//! One optional successor on the ORIGINAL body/pipeline owner.
//! Adapted from controller/{early_body,successor}; no old controller, sender,
//! journal or authority is activated. A durable parent is a computation basis,
//! not a decided parent. Only the existing journal ACK permits promotion.
use super::*;
use crate::native_pipeline::consensus::{
    chain::decision_id,
    statement::{BlockStatement, ParentPoint},
    wire::{Context as VoteContext, ValidatorSet},
};
use crate::native_pipeline::pipeline::{
    AuthenticatedRequest, AuthenticatedSubmission, AuthenticationRequest, AuthenticationSubmission,
    AuthenticationTicket,
};
use crate::native_pipeline::profile;

/// Local selection hint. Its nonce overrides are read from real executed
/// receipts, never projected from pending transactions. Not a signing permit.
#[derive(Clone, Debug)]
pub struct SuccessorSelection {
    pub source: VoteContext,
    pub source_round: u64,
    pub parent: ParentPoint,
    pub nonce_after: Arc<BTreeMap<Hash, u64>>,
    // Only local execution supplies this recipe. It carries neither an asset
    // nonce interpretation for grants nor authority to publish the child.
    pub(crate) basis: Option<(Hash, BatchContext)>,
}

impl SuccessorSelection {
    /// An unfinished selector has no body ticket yet. Use the very same
    /// durable boundary as the body owner before retaining its read cursor.
    pub(crate) fn matches_ack(
        source: VoteContext,
        source_round: u64,
        parent: ParentPoint,
        progress: &RoundProgress,
    ) -> bool {
        Pin {
            source,
            source_round,
            parent,
        }
        .promoted(
            progress.context(),
            progress.round(),
            progress.parent(),
            progress.head(),
            progress.is_recovering(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pin {
    source: VoteContext,
    source_round: u64,
    parent: ParentPoint,
}
impl Pin {
    fn from_selection(selection: &SuccessorSelection) -> Self {
        Self {
            source: selection.source,
            source_round: selection.source_round,
            parent: selection.parent,
        }
    }
    fn next(self) -> Result<VoteContext> {
        Ok(VoteContext {
            height: self
                .parent
                .height
                .checked_add(1)
                .context("successor height overflow")?,
            parent_block_hash: self.parent.block_hash,
            parent_decision_hash: self.parent.decision_hash,
            ..self.source
        })
    }
    fn live(self, context: VoteContext, round: u64, recovering: bool) -> bool {
        !recovering && context == self.source && round == self.source_round
    }
    fn promoted(
        self,
        context: VoteContext,
        round: u64,
        parent: ParentPoint,
        head: Option<ParentPoint>,
        recovering: bool,
    ) -> bool {
        !recovering
            && round == 0
            && self.next().ok() == Some(context)
            && parent == self.parent
            && head == Some(self.parent)
    }
}

enum Phase {
    Authenticate(Option<AuthenticationRequest>),
    Authenticating(AuthenticationTicket),
    Bind(Option<AuthenticatedRequest>),
    Running(PipelineTicket),
    Ready(DurableCandidate),
}
pub(super) struct Lookahead {
    selection: SuccessorSelection,
    id: Hash,
    message: Arc<Message>,
    context: BatchContext,
    charge: usize,
    phase: Phase,
    retired: bool,
    local_origin: bool,
    parent_qualified: bool,
    signature_reused: bool,
}

impl CandidateBodies {
    #[cfg(test)]
    pub(crate) fn stale_application_dependency_for_test(&mut self, round: bool) -> Result<()> {
        let work = self.successor.as_mut().context("missing private result")?;
        ensure!(
            work.local_origin
                && matches!(work.message.as_ref(), Message::Body { .. })
                && matches!(work.phase, Phase::Ready(_))
                && !work.retired
        );
        if round {
            work.selection.source_round ^= 1;
        } else {
            work.selection.parent.state_root[0] ^= 1;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn remote_successor_waiting_for_test(&self, id: Hash) -> bool {
        self.successor.as_ref().is_some_and(|work| {
            !work.local_origin
                && work.id == id
                && !work.retired
                && !work.parent_qualified
                && matches!(work.phase, Phase::Authenticate(_))
        })
    }

    pub(super) fn successor_inflight(&self) -> bool {
        self.successor
            .as_ref()
            .is_some_and(|w| matches!(w.phase, Phase::Authenticating(_) | Phase::Running(_)))
    }
    pub(super) fn retains_promoting_successor(&self, id: Hash, progress: &RoundProgress) -> bool {
        self.successor.as_ref().is_some_and(|work| {
            !work.retired
                && work.id == id
                && Pin::from_selection(&work.selection).promoted(
                    progress.context(),
                    progress.round(),
                    progress.parent(),
                    progress.head(),
                    progress.is_recovering(),
                )
        })
    }

    pub(crate) fn successor_response(
        &self,
        id: Hash,
        progress: &RoundProgress,
    ) -> Option<Arc<Message>> {
        self.successor
            .as_ref()
            .filter(|work| {
                let pin = Pin::from_selection(&work.selection);
                work.local_origin
                    && !matches!(work.message.as_ref(), Message::Body { .. })
                    && work.id == id
                    && !work.retired
                    && (pin.live(
                        progress.context(),
                        progress.round(),
                        progress.is_recovering(),
                    ) || pin.promoted(
                        progress.context(),
                        progress.round(),
                        progress.parent(),
                        progress.head(),
                        progress.is_recovering(),
                    ))
            })
            .map(|work| work.message.clone())
    }

    pub(crate) fn accepts_asset_reference(
        &self,
        context: &BatchContext,
        id: Hash,
        source: Hash,
        progress: &RoundProgress,
        validators: &ValidatorSet,
    ) -> Result<bool> {
        if self.frozen || progress.is_frozen() || progress.is_recovering() {
            return Ok(false);
        }
        if context.height == progress.context().height {
            return Ok(matches_context(context, &self.pin, progress)
                && progress
                    .missing_bodies()
                    .any(|(peer, wanted)| peer == source && wanted == id));
        }
        Ok(self
            .remote_successor_selection(context, source, progress, validators)?
            .is_some())
    }
    pub(crate) fn successor_metrics(&self) -> [u64; 5] {
        self.successor_metrics
    }

    pub(crate) fn remote_successor_authentication_input(
        &self,
        progress: &RoundProgress,
    ) -> Option<Arc<Message>> {
        self.successor
            .as_ref()
            .filter(|work| {
                !work.local_origin
                    && !work.signature_reused
                    && !work.retired
                    && !self.frozen
                    && !progress.is_frozen()
                    && matches!(work.phase, Phase::Authenticate(_))
                    && Pin::from_selection(&work.selection).live(
                        progress.context(),
                        progress.round(),
                        progress.is_recovering(),
                    )
            })
            .map(|work| work.message.clone())
    }

    pub(crate) fn reuse_remote_successor_admitted(
        &mut self,
        message: &Arc<Message>,
        pipeline: &CandidatePipeline,
        progress: &RoundProgress,
        admitted: &[&AdmittedTransfer],
    ) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&self.owner, &pipeline.owner_identity()),
            "successor execution owner changed"
        );
        let Some(input) = self.remote_successor_authentication_input(progress) else {
            return Ok(false);
        };
        if !Arc::ptr_eq(&input, message) {
            return Ok(false);
        }
        let Message::AssetBody { batch, .. } = input.as_ref() else {
            return Ok(false);
        };
        // Same owner/domain and every immutable intent/key/signature row are
        // checked by the original rebind. A hash or transport claim is not a
        // signature capability; authorization still uses the real parent.
        let checked = pipeline.rebind_admitted_uca(batch.clone(), admitted)?;
        let extra = checked.retained_metadata_bytes();
        let reserve = self.codec.message_bytes.saturating_mul(2);
        if extra
            .checked_add(reserve)
            .is_none_or(|n| n > self.limits.bytes.saturating_sub(self.bytes))
        {
            return Ok(false);
        }
        let request = AuthenticationRequest::from_authenticated(checked, self.policy.clone())?;
        if !pipeline.can_authenticate_background(&request)? {
            return Ok(false);
        }
        let work = self.successor.as_mut().expect("same pending successor");
        work.phase = Phase::Authenticate(Some(request));
        work.signature_reused = true;
        work.charge += extra;
        self.bytes += extra;
        Ok(true)
    }

    /// The executed packet already bound each receipt ID to its signed command.
    /// Borrow its projection for selection without pinning the parent in Lookahead.
    pub(crate) fn parent_application_ids(
        &self,
        selection: &SuccessorSelection,
    ) -> Result<std::collections::BTreeSet<Hash>> {
        let (id, basis) = selection.basis.context("missing local application basis")?;
        let body = self.bodies.get(&id).context("successor parent retired")?;
        let (Work::Ready(candidate) | Work::Registered(candidate)) = &body.work else {
            anyhow::bail!("successor parent execution unavailable");
        };
        let packet = candidate.bind_to(&self.owner)?;
        ensure!(
            *packet.context() == basis
                && packet.state_root() == selection.parent.state_root
                && packet.receipt_batch_commitment() == selection.parent.receipt_batch_commitment,
            "successor parent execution changed"
        );
        let Some(rows) = packet.application_projection() else {
            // Other transaction families can share the same program version.
            ensure!(
                !matches!(body.message.as_ref(), Message::Body { raw_transactions, .. }
                    if raw_transactions.iter().any(|raw| raw.starts_with(b"NUAP"))),
                "missing application receipt projection"
            );
            return Ok(Default::default());
        };
        ensure!(
            rows.len() == packet.transaction_count(),
            "incomplete application receipts"
        );
        Ok(rows.iter().map(|row| row.receipt.command_id).collect())
    }

    pub(crate) fn successor_selection(
        &self,
        progress: &RoundProgress,
        validators: &ValidatorSet,
    ) -> Result<Option<SuccessorSelection>> {
        if self.frozen
            || progress.is_frozen()
            || progress.is_recovering()
            || self.limits.inflight < 2
            || self.limits.bodies < 2
        {
            return Ok(None);
        }
        let Some(height) = progress.context().height.checked_add(1) else {
            return Ok(None);
        };
        if validators.leader(height, 0)? != progress.local_validator() {
            return Ok(None);
        }
        if let Some(work) = &self.successor {
            return Ok((!work.retired
                && Pin::from_selection(&work.selection).live(
                    progress.context(),
                    progress.round(),
                    progress.is_recovering(),
                ))
            .then(|| work.selection.clone()));
        }
        if self.successor_attempt.is_some_and(|pin| {
            pin.live(
                progress.context(),
                progress.round(),
                progress.is_recovering(),
            )
        }) {
            return Ok(None);
        }
        self.executed_successor_selection(progress, validators, None)
    }

    fn executed_successor_selection(
        &self,
        progress: &RoundProgress,
        validators: &ValidatorSet,
        expected: Option<ParentPoint>,
    ) -> Result<Option<SuccessorSelection>> {
        // Prefer the real proposal's registered execution if it is available.
        let registered = self.bodies.iter().filter_map(|(id, body)| {
            if let Work::Registered(candidate) = &body.work {
                progress.retains_body(*id).then_some((*id, body, candidate))
            } else {
                None
            }
        });
        // Like the original controller's successor_basis, private preparation
        // may use this owner's completed local execution BEFORE a proposal
        // names it. Follower registration remains proposal-gated in bodies.rs;
        // this does not register the parent/child or grant a vote. The exact
        // decided parent and journal ACK are still required by Pin::promoted.
        let prepared = self.bodies.iter().filter_map(|(id, body)| {
            if let Work::Ready(candidate) = &body.work {
                (body.local_round == Some(progress.round())).then_some((*id, body, candidate))
            } else {
                None
            }
        });
        for (id, body, candidate) in registered.chain(prepared) {
            if !matches_context(&body.context, &self.pin, progress) {
                continue;
            }
            let packet = candidate.bind_to(&self.owner)?;
            let statement = BlockStatement::from_executed(
                packet,
                progress.context(),
                validators,
                &progress.parent(),
            )?;
            let parent = ParentPoint {
                height: progress.context().height,
                block_hash: statement.hash(),
                state_root: packet.state_root(),
                receipt_batch_commitment: packet.receipt_batch_commitment(),
                state_version: statement.state_version(),
                decision_hash: decision_id(&progress.context(), statement.hash()),
            };
            if expected.is_some_and(|wanted| wanted != parent) {
                continue;
            }
            return Ok(Some(SuccessorSelection {
                source: progress.context(),
                source_round: progress.round(),
                parent,
                basis: Some((id, *packet.context())),
                // Repeated signer entries intentionally keep the LAST actual
                // receipt nonce; failure need not mean unchanged nonce.
                // UCA stages nonce writes only for these executed subjects;
                // rejected authority rows retain the current prefix nonce.
                // Unmentioned published nonces are unchanged. This remains a
                // local selection hint, never a grant/balance state overlay.
                nonce_after: if expected.is_some() {
                    // Remote qualification does not select transactions. Do
                    // not rebuild a nonce-selection map that it never uses.
                    Arc::new(BTreeMap::new())
                } else {
                    Arc::clone(packet.nonce_projection())
                },
            }));
        }
        Ok(None)
    }

    /// A future AssetBody is only a computation input from the scheduled next
    /// proposer. Its declared parent is NOT trusted until this owner's durable
    /// execution independently reproduces every field. One original Lookahead
    /// slot owns the input even while the parent body has not arrived yet.
    pub(crate) fn offer_remote_successor(
        &mut self,
        message: &Arc<Message>,
        source: Hash,
        pipeline: &CandidatePipeline,
        progress: &RoundProgress,
        validators: &ValidatorSet,
    ) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&self.owner, &pipeline.owner_identity()),
            "successor execution owner changed"
        );
        let Message::AssetBody { context, .. } = message.as_ref() else {
            return Ok(false);
        };
        let Some(selection) =
            self.remote_successor_selection(context, source, progress, validators)?
        else {
            return Ok(false);
        };
        self.retain_successor(message, selection, pipeline, None, false)
    }

    fn remote_successor_selection(
        &self,
        context: &BatchContext,
        source: Hash,
        progress: &RoundProgress,
        validators: &ValidatorSet,
    ) -> Result<Option<SuccessorSelection>> {
        if self.frozen
            || progress.is_frozen()
            || progress.is_recovering()
            || self.limits.inflight < 2
            || self.limits.bodies < 2
            || progress.context().height.checked_add(1) != Some(context.height)
            || validators.leader(context.height, 0)? != source
            || source == progress.local_validator()
        {
            return Ok(None);
        }
        let selection = SuccessorSelection {
            source: progress.context(),
            // The wire body is not a vote and carries no source-round claim.
            // This pin belongs to the receiving owner's CURRENT generation;
            // it is retired on a round change, never promoted across rounds.
            source_round: progress.round(),
            parent: ParentPoint {
                height: context.parent_height,
                block_hash: context.parent_block_hash,
                state_root: context.parent_state_root,
                receipt_batch_commitment: context.parent_receipt_root,
                state_version: context.parent_state_version,
                decision_hash: decision_id(&progress.context(), context.parent_block_hash),
            },
            nonce_after: Arc::new(BTreeMap::new()),
            basis: None,
        };
        let pin = Pin::from_selection(&selection);
        if context.parent_height != progress.context().height
            || !(self.pin.business_program == uca_program_id()
                || transport::native_v4_policy(&self.pin, &self.policy)?)
            || !matches_successor_context(context, &self.pin, pin)?
        {
            return Ok(None);
        }
        if self.successor.is_none()
            && self
                .successor_attempt
                .is_some_and(|previous| previous.live(progress.context(), progress.round(), false))
        {
            return Ok(None);
        }
        Ok(Some(selection))
    }

    pub(crate) fn qualify_remote_successor(
        &mut self,
        progress: &RoundProgress,
        validators: &ValidatorSet,
    ) -> Result<()> {
        let Some(work) = &self.successor else {
            return Ok(());
        };
        let pin = Pin::from_selection(&work.selection);
        if work.retired
            || work.parent_qualified
            || !pin.live(
                progress.context(),
                progress.round(),
                progress.is_recovering(),
            )
            || progress.is_frozen()
        {
            return Ok(());
        }
        if self
            .executed_successor_selection(progress, validators, Some(pin.parent))?
            .is_some()
        {
            self.successor
                .as_mut()
                .expect("retained successor")
                .parent_qualified = true;
        }
        Ok(())
    }

    /// Only the next proposer publishes its chosen immutable input; receivers
    /// never independently select or re-fanout another speculative candidate.
    pub(crate) fn successor_announcement(
        &self,
        progress: &RoundProgress,
    ) -> Option<(Hash, Arc<Message>)> {
        self.successor
            .as_ref()
            .filter(|work| {
                work.local_origin
                    && !work.retired
                    && !self.frozen
                    && !progress.is_frozen()
                    && matches!(work.message.as_ref(), Message::AssetBody { .. })
                    && Pin::from_selection(&work.selection).live(
                        progress.context(),
                        progress.round(),
                        progress.is_recovering(),
                    )
            })
            .map(|work| (work.id, work.message.clone()))
    }

    pub(crate) fn offer_successor(
        &mut self,
        message: &Arc<Message>,
        selection: &SuccessorSelection,
        pipeline: &CandidatePipeline,
        progress: &RoundProgress,
        validators: &ValidatorSet,
    ) -> Result<bool> {
        self.offer_successor_inner(message, selection, pipeline, progress, validators, None)
    }

    pub(crate) fn offer_successor_admitted(
        &mut self,
        message: &Arc<Message>,
        selection: &SuccessorSelection,
        pipeline: &CandidatePipeline,
        progress: &RoundProgress,
        validators: &ValidatorSet,
        admitted: &[&AdmittedTransfer],
    ) -> Result<bool> {
        self.offer_successor_inner(
            message,
            selection,
            pipeline,
            progress,
            validators,
            Some(admitted),
        )
    }

    fn offer_successor_inner(
        &mut self,
        message: &Arc<Message>,
        selection: &SuccessorSelection,
        pipeline: &CandidatePipeline,
        progress: &RoundProgress,
        validators: &ValidatorSet,
        admitted: Option<&[&AdmittedTransfer]>,
    ) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&self.owner, &pipeline.owner_identity()),
            "successor execution owner changed"
        );
        ensure!(
            !self.frozen && !progress.is_frozen(),
            "successor owner frozen"
        );
        let Some(actual) = self.successor_selection(progress, validators)? else {
            return Ok(false);
        };
        let pin = Pin::from_selection(&actual);
        ensure!(
            pin == Pin::from_selection(selection),
            "stale successor selection pin"
        );
        let context = match message.as_ref() {
            Message::ApflBody { context, .. } | Message::AssetBody { context, .. } => context,
            Message::Body { context, .. } if admitted.is_some() => {
                // No speculative business upgrade. Bind to the actual executed
                // source profile and time, not the older published head.
                let (_, basis) = actual.basis.context("missing executed successor basis")?;
                ensure!(
                    matches_successor_context(context, &basis, pin)?
                        && super::super::proposal_time::follows_parent(
                            context,
                            Some(basis.timestamp_unix_ms)
                        )
                        && progress
                            .business_schedule
                            .as_ref()
                            .is_none_or(|schedule| pin
                                .next()
                                .is_ok_and(|next| schedule.matches(context, next, pin.parent))),
                    "application successor context mismatch"
                );
                // One assembly attempt per source pin. If even the input
                // reserve does not fit, keep the pool intact for the foreground.
                // Once accepted, the same Lookahead owns all temporary retries.
                let retained = self.retain_successor(message, actual, pipeline, admitted, true)?;
                if retained {
                    // RPC offers after the controller turn. Give the existing
                    // background permit a chance now, before the next journal
                    // poll can promote this private input to foreground.
                    self.poll_successor(pipeline, progress, true)?;
                } else if self.successor.is_none() {
                    self.successor_attempt = Some(pin);
                }
                return Ok(retained);
            }
            _ => anyhow::bail!("successor requires a supported structured or admitted body"),
        };
        ensure!(
            matches!(message.as_ref(), Message::AssetBody { .. })
                == (self.pin.business_program == uca_program_id()
                    || transport::native_v4_policy(&self.pin, &self.policy)?),
            "successor body wire/profile mismatch"
        );
        ensure!(
            matches_successor_context(context, &self.pin, pin)?,
            "successor parent/business pins mismatch"
        );
        self.retain_successor(message, actual, pipeline, admitted, true)
    }

    fn retain_successor(
        &mut self,
        message: &Arc<Message>,
        selection: SuccessorSelection,
        pipeline: &CandidatePipeline,
        admitted: Option<&[&AdmittedTransfer]>,
        local_origin: bool,
    ) -> Result<bool> {
        let pin = Pin::from_selection(&selection);
        let context = match message.as_ref() {
            Message::ApflBody { context, .. } | Message::AssetBody { context, .. } => *context,
            Message::Body { context, .. } if local_origin && admitted.is_some() => *context,
            _ => unreachable!("structured successor checked"),
        };
        let identity_started = profile::mark();
        let (id, encoded_wire_len) =
            transport::candidate_body_id_and_wire_len(message, self.codec)?;
        if let Message::AssetBody { batch, .. } = message.as_ref() {
            profile::asset_event("body_identified", context.height, || {
                serde_json::json!({
                    "source_ref":Arc::as_ptr(batch) as usize,"body":id,"rows":batch.len(),"local":local_origin
                })
            });
        }
        profile::work(
            profile::Phase::BodyIdentity,
            identity_started,
            context.height,
            Some(id),
            None,
        );
        if let Some(work) = &self.successor {
            return Ok(!work.retired
                && work.id == id
                && Pin::from_selection(&work.selection) == pin);
        }
        let (request, metadata) = match (message.as_ref(), admitted) {
            (Message::ApflBody { batch, .. }, Some(rows)) => {
                let checked = pipeline.rebind_admitted_apfl(batch.clone(), rows)?;
                let bytes = checked.retained_metadata_bytes();
                (
                    AuthenticationRequest::from_authenticated(checked, self.policy.clone())?,
                    bytes,
                )
            }
            (Message::ApflBody { batch, .. }, None) => (
                AuthenticationRequest::from_apfl(batch.clone(), self.policy.clone())?,
                0,
            ),
            (Message::AssetBody { batch, .. }, Some(rows)) => {
                let checked = pipeline.rebind_admitted_uca(batch.clone(), rows)?;
                let bytes = checked.retained_metadata_bytes();
                (
                    AuthenticationRequest::from_authenticated(checked, self.policy.clone())?,
                    bytes,
                )
            }
            (Message::AssetBody { batch, .. }, None) => (
                AuthenticationRequest::from_uca_batch(batch.clone(), self.policy.clone())?,
                0,
            ),
            (Message::Body { .. }, Some(rows)) if local_origin => {
                AuthenticationRequest::from_admitted_application(
                    transport::candidate_request(message, &self.policy)?,
                    pipeline,
                    rows,
                )?
            }
            _ => unreachable!("structured successor profile checked above"),
        };
        if !pipeline.can_authenticate_background(&request)? {
            return Ok(false);
        }
        let charge_started = profile::mark();
        let wire_bytes = match encoded_wire_len {
            Some(len) => len,
            None => transport::encode(message, self.codec)?.len(),
        };
        profile::work(
            profile::Phase::BodyCharge,
            charge_started,
            context.height,
            Some(id),
            None,
        );
        let mut charge = wire_bytes
            .checked_mul(2)
            .and_then(|n| n.checked_add(selection.nonce_after.len().checked_mul(96)?))
            .and_then(|n| n.checked_add(metadata))
            .context("successor retained charge overflow")?;
        // Match ordinary NUAS retention: the original structural dictionary and
        // expanded locator pairs remain owned while authentication/bind runs.
        if let Message::AssetBody { batch, .. } = message.as_ref() {
            charge = charge
                .checked_add(batch.canonical_bytes())
                .and_then(|n| batch.len().checked_mul(64).and_then(|h| n.checked_add(h)))
                .context("NUAS successor retained charge overflow")?;
        }
        // Reserve one worst-case ordinary body. Optional work must never occupy
        // the last current-height input slot or its logical retained bytes.
        let reserve = self
            .codec
            .message_bytes
            .checked_mul(2)
            .context("body reserve overflow")?;
        if self.bodies.len() + 1 >= self.limits.bodies
            || charge
                .checked_add(reserve)
                .is_none_or(|n| n > self.limits.bytes.saturating_sub(self.bytes))
        {
            return Ok(false);
        }
        self.bytes += charge;
        self.successor_attempt = Some(pin);
        profile::consensus_stage("successor_retained", context.height, 0, None, Some(id));
        self.successor = Some(Lookahead {
            selection,
            id,
            message: message.clone(),
            context,
            charge,
            phase: Phase::Authenticate(Some(request)),
            retired: false,
            local_origin,
            parent_qualified: local_origin,
            signature_reused: admitted.is_some(),
        });
        Ok(true)
    }

    pub(crate) fn has_successor_target(&self, height: u64, progress: &RoundProgress) -> bool {
        if self.frozen || progress.is_frozen() || progress.is_recovering() {
            return false;
        }
        let active = self.successor.as_ref().is_some_and(|work| {
            let pin = Pin::from_selection(&work.selection);
            !work.retired
                && work.context.height == height
                && (pin.live(progress.context(), progress.round(), false)
                    || pin.promoted(
                        progress.context(),
                        progress.round(),
                        progress.parent(),
                        progress.head(),
                        false,
                    ))
        });
        active
            || (height == progress.context().height && progress.certified_candidate_ready())
            || self.bodies.values().any(|body| {
                body.context.height == height
                    && body.local_round == Some(progress.round())
                    && matches_context(&body.context, &self.pin, progress)
                    && !matches!(body.work, Work::Failed)
            })
    }

    pub(super) fn poll_successor(
        &mut self,
        pipeline: &CandidatePipeline,
        progress: &RoundProgress,
        allow_submit: bool,
    ) -> Result<()> {
        let Some(mut work) = self.successor.take() else {
            return Ok(());
        };
        let pin = Pin::from_selection(&work.selection);
        let live = pin.live(
            progress.context(),
            progress.round(),
            progress.is_recovering(),
        );
        let promoted = pin.promoted(
            progress.context(),
            progress.round(),
            progress.parent(),
            progress.head(),
            progress.is_recovering(),
        );
        // A local grant is never a peer-authorized future body. Recheck the
        // final business schedule, timestamp and leader after the exact ACK.
        let invalid_grant = promoted
            && matches!(work.message.as_ref(), Message::Body { .. })
            && (!progress.is_local_proposer()?
                || !matches_context(&work.context, &self.pin, progress)
                || !super::super::proposal_time::timely_for_proposal(&work.context));
        if !work.retired && (!live && !promoted || progress.is_frozen() || invalid_grant) {
            work.retired = true;
            self.successor_metrics[4] += 1;
        }
        let result = self.advance_successor(&mut work, pipeline, live, promoted, allow_submit);
        match result {
            Ok(true) => {
                self.bytes -= work.charge;
            }
            Ok(false) => {
                self.successor = Some(work);
            }
            Err(error) => {
                // Preserve any ticket/owner on an invariant or unknown write
                // outcome; the existing frozen lifecycle performs shutdown.
                self.successor = Some(work);
                return Err(error);
            }
        }
        Ok(())
    }

    /// true releases this optional owner. Accepted tickets are always drained;
    /// a stale completion cannot become input for a new generation/body ID.
    fn advance_successor(
        &mut self,
        work: &mut Lookahead,
        pipeline: &CandidatePipeline,
        live: bool,
        promoted: bool,
        allow_submit: bool,
    ) -> Result<bool> {
        if let Phase::Authenticating(ticket) = &mut work.phase {
            match ticket.try_take() {
                Ok(None) => return Ok(false),
                Ok(Some(body)) => {
                    if work.retired {
                        return Ok(true);
                    }
                    work.phase = Phase::Bind(Some(body.bind(work.context)));
                }
                Err(_) => {
                    if !work.retired {
                        self.successor_metrics[4] += 1;
                    }
                    return Ok(true);
                }
            }
        }
        if let Phase::Running(ticket) = &mut work.phase {
            match ticket.try_take() {
                Ok(None) => {
                    if !work.retired && promoted {
                        return self.promote_successor(work);
                    }
                    return Ok(false);
                }
                Ok(Some(done)) => {
                    self.executed += 1;
                    self.integer_rows += done.observation.gpu_rows as u64;
                    self.integer_plans += done.observation.gpu_waves as u64;
                    self.apfl_rows += done.observation.apfl_view_transactions as u64;
                    crate::native_pipeline::profile::critical_event(
                        crate::native_pipeline::profile::CriticalEvent::CandidateExecutionDone,
                        work.context.height,
                        0,
                        None,
                        Some(work.id),
                    );
                    if work.retired {
                        return Ok(true);
                    }
                    if live {
                        self.successor_metrics[2] += 1;
                    }
                    // A future result is not yet in RoundProgress's candidate
                    // budget. Charge its actual retained records until promoted.
                    let extra = done.candidate().packet().retained_bytes();
                    let reserve = self.codec.message_bytes.saturating_mul(2);
                    if extra
                        .checked_add(reserve)
                        .is_none_or(|n| n > self.limits.bytes.saturating_sub(self.bytes))
                    {
                        self.successor_metrics[4] += 1;
                        return Ok(true);
                    }
                    self.bytes += extra;
                    work.charge += extra;
                    work.phase = Phase::Ready(done.candidate().clone());
                }
                Err(error) => {
                    if error
                        .downcast_ref::<PipelineFailure>()
                        .is_none_or(|f| !matches!(f.stage, FailureStage::Prepare))
                    {
                        return Err(error.context("successor execution/storage owner failed"));
                    }
                    self.rejected_execution += 1;
                    if !work.retired {
                        self.successor_metrics[4] += 1;
                    }
                    return Ok(true);
                }
            }
        }
        if work.retired {
            return Ok(true);
        }
        // An exact real parent ACK is also sufficient. Otherwise a peer's root
        // claim alone must never start capture, authentication or execution.
        if !work.parent_qualified && !promoted {
            return Ok(false);
        }
        // Once current, an unsubmitted grant cannot wait for the background
        // permit (registration may be holding it). Move its original evidence
        // to the normal foreground queue. No ticket has been issued yet.
        if promoted
            && (!matches!(work.phase, Phase::Authenticate(_))
                || matches!(work.message.as_ref(), Message::Body { .. }))
        {
            return self.promote_successor(work);
        }
        if !allow_submit {
            return Ok(false);
        }
        let running = self
            .bodies
            .values()
            .filter(|b| matches!(b.work, Work::Running(_)))
            .count();
        // Authentication is real queued work too. Both optional submissions
        // leave one local slot for current-height work, in addition to the
        // pipeline's independent atomic byte/batch reservation.
        if !background_slot_available(running, self.limits.inflight) {
            return Ok(false);
        }
        if let Phase::Authenticate(request) = &mut work.phase {
            let request = request
                .take()
                .context("successor authentication input lost")?;
            match pipeline.try_authenticate_owned(request) {
                Ok(AuthenticationSubmission::Accepted(ticket)) => {
                    self.successor_metrics[0] += 1;
                    work.phase = Phase::Authenticating(ticket);
                }
                Ok(AuthenticationSubmission::Backpressured(returned)) => {
                    work.phase = Phase::Authenticate(Some(returned));
                }
                Err(rejected) => {
                    work.phase = Phase::Authenticate(Some(rejected.request));
                    return Err(rejected.error);
                }
            }
        } else if let Phase::Bind(request) = &mut work.phase {
            let request = request.take().context("successor bound input lost")?;
            match pipeline.try_submit_authenticated_background_owned(request) {
                Ok(AuthenticatedSubmission::Accepted(ticket)) => {
                    if matches!(work.message.as_ref(), Message::Body { .. }) {
                        profile::consensus_stage(
                            "body_submitted",
                            work.context.height,
                            0,
                            None,
                            Some(work.id),
                        );
                    }
                    self.successor_metrics[1] += 1;
                    work.phase = Phase::Running(ticket);
                }
                Ok(AuthenticatedSubmission::Backpressured(returned)) => {
                    work.phase = Phase::Bind(Some(returned));
                }
                Err(rejected) => {
                    work.phase = Phase::Bind(Some(rejected.request));
                    return Err(rejected.error);
                }
            }
        }
        Ok(false)
    }

    fn promote_successor(&mut self, work: &mut Lookahead) -> Result<bool> {
        ensure!(
            !self.bodies.contains_key(&work.id),
            "successor would replace existing body ownership"
        );
        let old = std::mem::replace(&mut work.phase, Phase::Authenticate(None));
        let promoted = match old {
            Phase::Authenticate(Some(request))
                if matches!(work.message.as_ref(), Message::Body { .. }) =>
            {
                Work::Pending(Some(request.into_foreground(work.context)?))
            }
            Phase::Bind(request) => Work::Authenticated(request),
            Phase::Running(ticket) => Work::Running(ticket),
            Phase::Ready(candidate) => Work::Ready(candidate),
            other => {
                work.phase = other;
                anyhow::bail!("successor promotion before authentication");
            }
        };
        self.bodies.insert(
            work.id,
            Body {
                message: work.message.clone(),
                context: work.context,
                charge: work.charge,
                local_round: Some(0),
                requested_round: None,
                lookup_local_grants: false,
                work: promoted,
            },
        );
        // Transfer the same retained charge; poll_successor releases only zero.
        work.charge = 0;
        self.successor_metrics[3] += 1;
        Ok(true)
    }
}

fn background_slot_available(current: usize, limit: usize) -> bool {
    current < limit.saturating_sub(1)
}

fn matches_successor_context(body: &BatchContext, pin: &BatchContext, basis: Pin) -> Result<bool> {
    let next = basis.next()?;
    let parent = basis.parent;
    Ok(body.chain_id == next.chain_id
        && body.genesis_config_commitment == next.genesis_config_commitment
        && body.protocol_commitment == next.protocol_commitment
        && body.height == next.height
        && body.parent_height == parent.height
        && body.parent_block_hash == parent.block_hash
        && body.parent_state_root == parent.state_root
        && body.parent_receipt_root == parent.receipt_batch_commitment
        && body.parent_state_version == parent.state_version
        && body.business_program == pin.business_program
        && body.semantic_version == pin.semantic_version
        && body.effect_contract == pin.effect_contract
        && body.receipt_codec == pin.receipt_codec)
}

#[cfg(test)]
mod tests;
