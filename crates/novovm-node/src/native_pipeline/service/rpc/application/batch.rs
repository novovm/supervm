//! Coalesce a contiguous authenticated prefix. Only immutable tree bytes are
//! shared. Per-command authority, admission outcomes and grants stay separate.
use super::*;
use crate::native_pipeline::business::uca_application::state::GrantParent;
use crate::native_pipeline::state::frontier::{CaptureBudget, OwnedStateInput};
use std::collections::BTreeSet;

pub(super) fn ensure_unfinalized(
    receipts: &BTreeMap<Hash, ApplicationCommandStatusV1>,
    id: Hash,
) -> Result<()> {
    ensure!(
        !matches!(
            receipts.get(&id),
            Some(ApplicationCommandStatusV1::Finalized { .. })
        ),
        "application command already finalized"
    );
    Ok(())
}

fn union_limit(budget: CaptureBudget) -> usize {
    // Patricia v1 read-only paths have at most one branch per hash bit and
    // one leaf. No deletion sibling. See tree.rs and frontier/witness.rs.
    let path = Hash::default().len() * u8::BITS as usize + 1;
    let max_node_bytes = 35 + 256;
    budget
        .keys
        .min(budget.nodes / path)
        .min(budget.bytes / path / max_node_bytes)
}

fn extend_keys(keys: &mut BTreeSet<Vec<u8>>, row: BTreeSet<Vec<u8>>, limit: usize) -> bool {
    // Always let the original capture validate one row under the actual
    // budget, including small profiles where the conservative bound is zero.
    // Only inspect overlap when distinct keys could overflow the budget.
    let remaining = limit.saturating_sub(keys.len());
    if !keys.is_empty() && row.len() > remaining && row.difference(keys).nth(remaining).is_some() {
        return false;
    }
    keys.extend(row);
    true
}

/// One bounded read-only capture, always anchored by the controller, not input.
pub(super) struct ApplicationRead {
    commands: VecDeque<Hash>,
    planning: Option<BTreeSet<Vec<u8>>>,
    state: Option<GrantParent<OwnedStateInput>>,
    capture: Option<BulkCapture>,
    ticket: Option<IoTicket<NodeReadReply>>,
    wait: Option<profile::Span>,
    parent: ParentPoint,
    context: BatchContext,
    seed: Option<ReadSeedLease>,
    native_registration: bool,
}

impl ApplicationRead {
    fn prepare(
        pipeline: &CandidatePipeline,
        parent: ParentPoint,
        candidate: &BatchContext,
        receipts: &BTreeMap<Hash, ApplicationCommandStatusV1>,
        input: &AdmissionInput,
        admitted: &AdmittedTransfer,
    ) -> Result<(Hash, BTreeSet<Vec<u8>>)> {
        ensure!(
            pipeline.owns_admitted(admitted),
            "foreign application verifier owner"
        );
        // Plan reads from the verifier's intent. Poll binds the actual signed
        // bytes before this row can pass preflight.
        ensure!(
            matches!(input, AdmissionInput::Application(_)),
            "application input required"
        );
        let checked = admitted
            .checked_application()
            .context("missing application fact")?;
        ensure!(
            checked.intent().selector.chain_id == candidate.chain_id
                && checked.intent().selector.genesis == candidate.genesis_config_commitment,
            "application domain mismatch"
        );
        let economic_genesis = uca_registration::is_economic_enrollment_profile(candidate);
        ensure!(
            economic_genesis
                || !checked.intent().action.is_device_replacement()
                || pipeline.business_schedule.as_ref().is_some_and(|schedule| {
                    schedule.supports_device_replacement_at(parent.height.saturating_add(1))
                }),
            "application device replacement is outside its activated business contract"
        );
        ensure!(
            !checked.intent().action.is_phone_replacement()
                || uca_registration::supports_phone_replacement(candidate),
            "phone replacement is outside its activated business contract"
        );
        ensure!(
            economic_genesis
                || !checked.intent().action.creates_grant_without_expiry()
                || pipeline.business_schedule.as_ref().is_some_and(|schedule| {
                    schedule.supports_persistent_device_grants_at(parent.height.saturating_add(1))
                }),
            "persistent application device grant is outside its activated business contract"
        );
        // A checked batch can wait behind an earlier capture across multiple
        // decisions. Stop the prefix before a terminal row and reject that row
        // in order, before allocating or reading another tree. The insertion
        // guard still handles parent changes during async I/O.
        let id = checked.intent().command_id()?;
        ensure_unfinalized(receipts, id)?;
        let mut keys = std::collections::BTreeSet::new();
        for effect in checked.intent().state_effects() {
            let target = ApplicationGrantAccessV1::new(effect.selector.clone())?;
            keys.extend(target.declarations().iter().map(|d| d.key.clone()));
        }
        Ok((id, keys))
    }

    pub(super) fn new(
        pipeline: &CandidatePipeline,
        parent: ParentPoint,
        candidate: &BatchContext,
    ) -> Result<Self> {
        let economic_genesis = uca_registration::is_economic_enrollment_profile(candidate);
        ensure!(
            parent.state_root != [0; 32],
            "published application root missing"
        );
        // Only authenticated tree nodes can be reused. Bind the template to
        // the controller's exact published parent, as for native UCA reads.
        let mut context = *candidate;
        context.height = parent
            .height
            .checked_add(1)
            .context("NUAP height overflow")?;
        context.parent_height = parent.height;
        context.parent_block_hash = parent.block_hash;
        context.parent_state_root = parent.state_root;
        context.parent_receipt_root = parent.receipt_batch_commitment;
        context.parent_state_version = parent.state_version;
        Ok(Self {
            context,
            seed: None,
            commands: VecDeque::new(),
            planning: Some(BTreeSet::new()),
            state: None,
            capture: None,
            ticket: None,
            wait: None,
            parent,
            native_registration: economic_genesis
                || pipeline
                    .business_schedule
                    .as_ref()
                    .is_some_and(|schedule| schedule.is_active_at(parent.height)),
        })
    }

    // A CPU turn is a yield point, never a batch boundary. Keep only
    // declarations and IDs for this exact immutable prefix. The existing
    // owner drops the entire read on parent change or admission failure.
    pub(super) fn plan<'a>(
        &mut self,
        pipeline: &CandidatePipeline,
        receipts: &BTreeMap<Hash, ApplicationCommandStatusV1>,
        rows: impl Iterator<Item = (&'a AdmissionInput, &'a AdmittedTransfer)>,
        started: Instant,
    ) -> Result<bool> {
        let Some(keys) = self.planning.as_mut() else {
            return Ok(true);
        };
        let commands = &mut self.commands;
        let resume = commands.len();
        let limit = union_limit(pipeline.capture_budget());
        for (input, admitted) in rows.take(MAX_ROWS).skip(resume) {
            // Respect the existing native UCA local-turn latency budget.
            if !commands.is_empty() && keys.len() >= limit {
                break;
            }
            if commands.len() > resume && started.elapsed() >= ROW_TURN {
                return Ok(false);
            }
            let (id, row) = match Self::prepare(
                pipeline,
                self.parent,
                &self.context,
                receipts,
                input,
                admitted,
            ) {
                Ok(pair) => pair,
                Err(error) if commands.is_empty() => return Err(error),
                // Leave this row at its original position for its own outcome.
                Err(_) => break,
            };
            if !extend_keys(keys, row, limit) {
                break;
            }
            commands.push_back(id);
        }
        ensure!(!commands.is_empty(), "empty NUAP capture");
        let declarations: Vec<_> = self
            .planning
            .take()
            .expect("in progress")
            .into_iter()
            .map(|key| DeclaredAccess {
                key,
                may_put: false,
                may_delete: false,
            })
            .collect();
        self.capture = Some(BulkCapture::new(
            self.parent.state_root,
            &declarations,
            pipeline.capture_budget(),
        )?);
        self.seed = pipeline.capture_read_seed(self.context, self.parent);
        Ok(true)
    }

    pub(super) fn poll(
        &mut self,
        pipeline: &CandidatePipeline,
        input: &AdmissionInput,
        admitted: &AdmittedTransfer,
        made_progress: &mut bool,
        started: Instant,
    ) -> Result<Option<Hash>> {
        if self.state.is_none() && !self.poll_capture(pipeline, made_progress, started)? {
            return Ok(None);
        }
        let checked = reattach(input, admitted)?;
        let id = checked.intent().command_id()?;
        ensure!(
            pipeline.owns_admitted(admitted) && self.commands.front() == Some(&id),
            "application capture order mismatch"
        );
        ApplicationGrantAccessV1::new(checked.intent().selector.clone())?
            .preflight(self.state.as_mut().context(StateReadFailed)?, &checked)?;
        self.commands.pop_front();
        if self.commands.is_empty() {
            pipeline
                .retain_capture_read_seed(
                    self.state.take().context(StateReadFailed)?.into_input(),
                    self.context,
                    self.parent,
                )
                .context(StateReadFailed)?;
        }
        Ok(Some(id))
    }

    pub(super) fn has_local_rows(&self) -> bool {
        self.state.is_some() && !self.commands.is_empty()
    }

    pub(super) fn exhausted(&self) -> bool {
        self.commands.is_empty()
    }

    fn poll_capture(
        &mut self,
        pipeline: &CandidatePipeline,
        made_progress: &mut bool,
        started: Instant,
    ) -> Result<bool> {
        let capture = self
            .capture
            .as_mut()
            .context("application capture consumed")?;
        if let Some(ticket) = self.ticket.as_mut() {
            let Some(nodes) = ticket.try_take().context(StateReadFailed)? else {
                return Ok(false);
            };
            self.wait = None;
            capture.accept(nodes).context(StateReadFailed)?;
            self.ticket = None;
            // Resume the verified frontier before yielding to another I/O ticket.
        }
        let seed = self
            .seed
            .as_ref()
            .and_then(|lease| pipeline.read_seed_material(lease, &self.context, &self.parent));
        // Drain available edges within the caller's turn. Never spin on I/O.
        let step = loop {
            let step = capture
                .advance_with_seed(64, seed)
                .context(StateReadFailed)?;
            if !matches!(step, CaptureStep::More) || started.elapsed() >= ROW_TURN {
                break step;
            }
        };
        match step {
            CaptureStep::More => {
                // A bounded frontier turn ran and left more local edges ready.
                // Yield to consensus, but do not classify it as an idle I/O wait.
                *made_progress = true;
                Ok(false)
            }
            CaptureStep::NeedRead => {
                let nodes = capture
                    .next_request()
                    .context(StateReadFailed)?
                    .context("application read nodes missing")?;
                self.ticket = pipeline
                    .try_read_state_nodes(nodes)
                    .context(StateReadFailed)?;
                if self.ticket.is_some() {
                    self.wait = Some(profile::span(NuapPhase::NuapStateWait));
                }
                Ok(false)
            }
            CaptureStep::Complete => {
                let state = self
                    .capture
                    .take()
                    .context(StateReadFailed)?
                    .finish()
                    .context(StateReadFailed)?;
                ensure!(
                    state.parent_root() == self.parent.state_root,
                    StateReadFailed
                );
                self.state = Some(GrantParent::admission(
                    state,
                    self.parent.height,
                    self.native_registration,
                ));
                self.seed = None;
                Ok(true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::state::tree::{self, StateChange, StateNodeReader};

    #[test]
    fn nuap_capture_skips_only_finalized_ids_after_authority_wait() -> Result<()> {
        use novovm_protocol::uca_application::ApplicationGrantReceiptV1;
        let id = [1; 32];
        let mut receipts = BTreeMap::new();
        ensure_unfinalized(&receipts, id)?;
        for status in [
            ApplicationCommandStatusV1::Received,
            ApplicationCommandStatusV1::Rejected,
            ApplicationCommandStatusV1::NotRecent,
        ] {
            receipts.insert(id, status);
            ensure_unfinalized(&receipts, id)?;
        }
        let status = ApplicationCommandStatusV1::Finalized {
            receipt: ApplicationGrantReceiptV1 {
                command_id: id,
                grant_id: [2; 32],
                issuer_key_ref: [3; 32],
                previous_revision: 0,
                revision: 1,
                revoked: false,
                not_before_height: 7,
                expires_at_height: 11,
            },
            height: 7,
            block_hash: [4; 32],
            state_root: [5; 32],
        };
        receipts.insert(id, status.clone());
        assert!(ensure_unfinalized(&receipts, id).is_err());
        ensure_unfinalized(&receipts, [6; 32])?;
        remember_status(
            &mut receipts,
            &mut VecDeque::new(),
            id,
            ApplicationCommandStatusV1::Rejected,
        );
        assert_eq!(receipts.get(&id), Some(&status));
        Ok(())
    }

    #[test]
    fn nuap_union_preserves_whole_rows_and_small_profile_fallback() {
        let mut keys = BTreeSet::new();
        assert!(extend_keys(
            &mut keys,
            BTreeSet::from([vec![1], vec![2]]),
            0
        ));
        let original = keys.clone();
        assert!(!extend_keys(
            &mut keys,
            BTreeSet::from([vec![2], vec![3], vec![4]]),
            3
        ));
        assert_eq!(keys, original);
        assert!(extend_keys(
            &mut keys,
            BTreeSet::from([vec![2], vec![3]]),
            3
        ));
        assert_eq!(keys.len(), 3);
        assert!(extend_keys(
            &mut keys,
            BTreeSet::from([vec![4], vec![5]]),
            5
        ));
        assert_eq!(keys.len(), 5);
        assert!(extend_keys(&mut keys, BTreeSet::from([vec![5]]), 5));
        assert!(!extend_keys(&mut keys, BTreeSet::from([vec![6]]), 5));
        assert_eq!(keys.len(), 5);
    }

    struct Empty;
    impl StateNodeReader for Empty {
        fn read_node(&self, _: &Hash) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
    }

    #[test]
    fn nuap_union_fetches_shared_paths_once_and_authenticates_distinct_values() -> Result<()> {
        let budget = CaptureBudget {
            keys: 3,
            nodes: 4096,
            bytes: 1024 * 1024,
        };
        let limit = union_limit(budget);
        assert_eq!(limit, 3);
        assert_eq!(union_limit(CaptureBudget { bytes: 0, ..budget }), 0);
        assert_eq!(union_limit(CaptureBudget { nodes: 0, ..budget }), 0);
        let mut keys = BTreeSet::new();
        for row in [1, 2] {
            assert!(extend_keys(
                &mut keys,
                BTreeSet::from([vec![0], vec![row]]),
                limit
            ));
        }
        let staged = tree::stage_state_update(
            &Empty,
            tree::empty_root(),
            &[
                StateChange::Put {
                    key: vec![0],
                    value: vec![42],
                },
                StateChange::Put {
                    key: vec![1],
                    value: vec![17],
                },
            ],
        )?;
        let declarations = keys
            .into_iter()
            .map(|key| DeclaredAccess {
                key,
                may_put: false,
                may_delete: false,
            })
            .collect::<Vec<_>>();
        let mut capture = BulkCapture::new(staged.root(), &declarations, budget)?;
        let mut seen = BTreeSet::new();
        loop {
            match capture.advance(1)? {
                CaptureStep::More => continue,
                CaptureStep::NeedRead => {
                    let request = capture.next_request()?.unwrap();
                    assert!(request.iter().all(|hash| seen.insert(*hash)));
                    capture.accept(
                        request
                            .iter()
                            .map(|hash| staged.nodes().get(hash).cloned())
                            .collect(),
                    )?;
                }
                CaptureStep::Complete => break,
            }
        }
        let state = capture.finish()?;
        assert!(seen.contains(&staged.root()));
        assert_eq!(state.read(&[0])?, Some(vec![42]));
        assert_eq!(state.read(&[1])?, Some(vec![17]));
        assert_eq!(state.read(&[2])?, None);
        assert!(state.read(&[3]).is_err());
        Ok(())
    }
}
