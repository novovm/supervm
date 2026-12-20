//! Typed application branch of the native business contract. Not a publisher.
use super::*;
use crate::native_pipeline::{
    business::{direct_nov_fee::DirectNovFeePolicy, nov_transfer_batch, uca_registration},
    execution::plan::{
        encode_ordered_receipts, executed_statement_bytes, BatchContext, BatchPlan,
        BoundBatchCapture, OwnedBatchInput, PlanBudget, UnpublishedBatchEffects,
    },
    state::{
        frontier::{CaptureBudget, CaptureStep},
        tree::StateNodeReader,
    },
};
use novovm_exec::resident::{
    AoemInteger1024V1, AoemIntegerOutcomeKindV1, AoemIntegerResourceSessionV7,
};
use novovm_protocol::uca_application::ApplicationGrantReceiptV1;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const APPLICATION_SEMANTIC_VERSION_V1: u32 = 4;

// Explicit initialization approvals select these composite pins. They bind
// application and asset semantics without relabelling old packets.
pub fn application_program_id_v1() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-asset-and-application/v4").into()
}
pub fn application_receipt_codec_v1() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-asset-and-application/receipt/v4").into()
}
pub fn application_effect_contract_v1(policy: &DirectNovFeePolicy) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/native-asset-and-application/effects/v4\0");
    hash.update(nov_transfer_batch::uca_effect_contract(policy)?);
    hash.update(application_program_id_v1());
    hash.update(application_receipt_codec_v1());
    hash.update(b"application:NUAP1-NUAR1;MLDSA65-current-initialized-identity;distinct-grants-per-batch;atomic-all-or-reject;revision-CAS;revoke-tombstone;only-application-pages-writable;no-asset-debit\0");
    Ok(hash.finalize().into())
}

/// Private verified commands and compiler-derived access. Preparation reads no state.
pub struct ApplicationGrantBodyV1 {
    checked: Vec<CheckedApplicationGrantV1>,
    raw: Vec<Vec<u8>>,
    accesses: Vec<ApplicationGrantAccessV1>,
    declarations: Vec<DeclaredAccess>,
    policy: DirectNovFeePolicy,
    budget: PlanBudget,
}
impl ApplicationGrantBodyV1 {
    pub fn prepare(
        signed: Vec<novovm_protocol::uca_application::SignedApplicationGrantV1>,
        facts: &[novovm_exec::uca_application::ApplicationGrantSignatureFactV1],
        policy: &DirectNovFeePolicy,
        budget: PlanBudget,
    ) -> Result<Self> {
        ensure!(
            !signed.is_empty()
                && signed.len() <= budget.transactions
                && signed.len() <= novovm_exec::pq_signature::MLDSA_VERIFY_BATCH_MAX_ITEMS
                && signed.len() == facts.len(),
            "application body count exceeds budget or facts"
        );
        let commands = signed
            .into_iter()
            .zip(facts)
            .map(|(signed, fact)| fact.reattach(signed))
            .collect::<Result<Vec<_>>>()?;
        Self::prepare_verified(commands, policy, budget)
    }

    pub(crate) fn prepare_verified(
        checked: Vec<CheckedApplicationGrantV1>,
        policy: &DirectNovFeePolicy,
        budget: PlanBudget,
    ) -> Result<Self> {
        ensure!(
            !checked.is_empty()
                && checked.len() <= budget.transactions
                && checked.len() <= novovm_exec::pq_signature::MLDSA_VERIFY_BATCH_MAX_ITEMS,
            "application body count exceeds budget or facts"
        );
        let mut raw = Vec::with_capacity(checked.len());
        let mut accesses = Vec::with_capacity(checked.len());
        // Own each key once while merging the per-effect write permissions.
        let mut declarations = BTreeMap::<Vec<u8>, (bool, bool)>::new();
        let mut grants = BTreeSet::new();
        let mut bytes = 0usize;
        for command in &checked {
            let encoded = command.canonical_bytes()?;
            bytes = bytes
                .checked_add(encoded.len())
                .context("application body bytes overflow")?;
            ensure!(
                encoded.len() <= budget.transaction_bytes && bytes <= budget.body_bytes,
                "application body byte budget exceeded"
            );
            let access = ApplicationGrantAccessV1::new(command.intent().selector.clone())?;
            for effect in command.intent().state_effects() {
                let other;
                let target = if effect.selector == access.selector {
                    &access
                } else {
                    other = ApplicationGrantAccessV1::new(effect.selector.clone())?;
                    &other
                };
                ensure!(
                    grants.insert(target.grant_id),
                    "application batch contains repeated grant selector"
                );
                for declaration in target.declarations() {
                    let (may_put, may_delete) =
                        declarations.entry(declaration.key.clone()).or_default();
                    *may_put |= declaration.may_put;
                    *may_delete |= declaration.may_delete;
                }
            }
            ensure!(
                declarations.len() <= budget.access_keys
                    && declarations.len()
                        <= crate::native_pipeline::state::tree::MAX_BATCH_READ_KEYS,
                "application access budget exceeded"
            );
            raw.push(encoded);
            accesses.push(access);
        }
        Ok(Self {
            checked,
            raw,
            accesses,
            declarations: declarations
                .into_iter()
                .map(|(key, (may_put, may_delete))| DeclaredAccess {
                    key,
                    may_put,
                    may_delete,
                })
                .collect(),
            policy: policy.clone(),
            budget,
        })
    }

    pub fn bind(mut self, context: BatchContext) -> Result<ApplicationGrantPlanV1> {
        ensure!(
            if uca_registration::is_profile(&context) {
                uca_registration::matches_profile(&context, &self.policy)?
            } else {
                context.business_program == application_program_id_v1()
                    && context.semantic_version == APPLICATION_SEMANTIC_VERSION_V1
                    && context.receipt_codec == application_receipt_codec_v1()
                    && context.effect_contract == application_effect_contract_v1(&self.policy)?
            },
            "application native business contract mismatch"
        );
        ensure!(
            uca_registration::supports_device_replacement(&context)
                || self
                    .checked
                    .iter()
                    .all(|checked| !checked.intent().action.is_device_replacement()),
            "application device replacement is outside its activated business contract"
        );
        ensure!(
            uca_registration::supports_phone_replacement(&context)
                || self
                    .checked
                    .iter()
                    .all(|checked| !checked.intent().action.is_phone_replacement()),
            "phone replacement is outside its activated business contract"
        );
        ensure!(
            uca_registration::supports_persistent_device_grants(&context)
                || self
                    .checked
                    .iter()
                    .all(|checked| !checked.intent().action.creates_grant_without_expiry()),
            "persistent application device grant is outside its activated business contract"
        );
        ensure!(
            self.checked.iter().all(|checked| {
                checked.intent().selector.chain_id == context.chain_id
                    && checked.intent().selector.genesis == context.genesis_config_commitment
            }),
            "application body domain mismatch"
        );
        if uca_registration::supports_phone_recovery(&context) {
            let mut additions = BTreeMap::new();
            for checked in &self.checked {
                if checked.intent().action.is_phone_replacement() {
                    let declaration = phone_recovery::replacement_declaration(checked.intent())?;
                    additions.insert(declaration.key.clone(), declaration);
                }
            }
            self.declarations.extend(additions.into_values());
        }
        Ok(ApplicationGrantPlanV1 {
            plan: BatchPlan::new(context, self.raw, self.declarations, self.budget)?,
            checked: self.checked,
            accesses: self.accesses,
        })
    }
}

pub struct ApplicationGrantPlanV1 {
    plan: BatchPlan,
    checked: Vec<CheckedApplicationGrantV1>,
    accesses: Vec<ApplicationGrantAccessV1>,
}
impl ApplicationGrantPlanV1 {
    pub fn plan(&self) -> &BatchPlan {
        &self.plan
    }
    pub fn capture(
        self,
        reader: &dyn StateNodeReader,
        budget: CaptureBudget,
    ) -> Result<ApplicationGrantInputV1> {
        Ok(ApplicationGrantInputV1 {
            input: self.plan.capture(reader, budget)?,
            checked: self.checked,
            accesses: self.accesses,
        })
    }
    pub fn begin_capture(self, budget: CaptureBudget) -> Result<ApplicationGrantCaptureV1> {
        Ok(ApplicationGrantCaptureV1 {
            capture: self.plan.begin_capture(budget)?,
            checked: self.checked,
            accesses: self.accesses,
        })
    }
}

pub struct ApplicationGrantCaptureV1 {
    capture: BoundBatchCapture,
    checked: Vec<CheckedApplicationGrantV1>,
    accesses: Vec<ApplicationGrantAccessV1>,
}
impl ApplicationGrantCaptureV1 {
    pub(crate) fn context(&self) -> &BatchContext {
        self.capture.context()
    }
    pub(crate) fn seed_hits(&self) -> usize {
        self.capture.seed_hits()
    }
    pub(crate) fn advance_with_seed(
        &mut self,
        steps: usize,
        seed: Option<&crate::native_pipeline::state::frontier::StateReadSeed>,
    ) -> Result<CaptureStep> {
        self.capture.advance_with_seed(steps, seed)
    }
    pub fn advance(&mut self, steps: usize) -> Result<CaptureStep> {
        self.capture.advance(steps)
    }
    pub fn next_request(&mut self) -> Result<Option<Vec<NodeHash>>> {
        self.capture.next_request()
    }
    pub fn accept(&mut self, values: Vec<Option<Vec<u8>>>) -> Result<()> {
        self.capture.accept(values)
    }
    pub fn finish(self) -> Result<ApplicationGrantInputV1> {
        Ok(ApplicationGrantInputV1 {
            input: self.capture.finish()?,
            checked: self.checked,
            accesses: self.accesses,
        })
    }
}

pub struct ApplicationGrantInputV1 {
    input: OwnedBatchInput,
    checked: Vec<CheckedApplicationGrantV1>,
    accesses: Vec<ApplicationGrantAccessV1>,
}

/// One compute owner. Only the pinned programs and their AOEM capacity
/// survive a call. No authenticated observations or row results are reused.
pub(crate) struct GrantResources {
    effects: ProgramSlot,
    lineage: ProgramSlot,
}

impl Default for GrantResources {
    fn default() -> Self {
        use nov_transfer_batch::checked_integer_asset::{grant_effects, phone_lineage};
        Self {
            effects: ProgramSlot::new(grant_effects, 11, 5),
            lineage: ProgramSlot::new(phone_lineage, 7, 3),
        }
    }
}

impl GrantResources {
    /// Reserve the owner's admitted one-effect workload on the first real call.
    /// Replacement successors can need more rows. Lineage remains demand-only.
    pub(crate) fn for_plan(plan: PlanBudget) -> Self {
        let mut resources = Self::default();
        resources.effects.reserve = plan
            .transactions
            .min(novovm_exec::pq_signature::MLDSA_VERIFY_BATCH_MAX_ITEMS)
            .min(AoemIntegerResourceSessionV7::ROW_LIMIT);
        resources
    }
}

// A slot cannot be asked to run a different program on a still-live handle.
pub(super) struct ProgramSlot {
    asset: fn() -> Vec<u8>,
    inputs: usize,
    outputs: usize,
    reserve: usize,
    #[cfg(test)]
    opens: usize,
    active: Option<(
        AoemIntegerResourceSessionV7,
        novovm_exec::AoemIntegerResourceV7,
        usize,
    )>,
}

impl Drop for ProgramSlot {
    fn drop(&mut self) {
        if let Some((mut session, handle, _)) = self.active.take() {
            // Session destruction also releases resources on teardown failure.
            let _ = session.close(&handle);
        }
    }
}

impl ProgramSlot {
    fn new(asset: fn() -> Vec<u8>, inputs: usize, outputs: usize) -> Self {
        Self {
            asset,
            inputs,
            outputs,
            reserve: 0,
            #[cfg(test)]
            opens: 0,
            active: None,
        }
    }

    fn open_rows(&self, rows: usize, dataflow: bool) -> Result<usize> {
        let limit = AoemIntegerResourceSessionV7::ROW_LIMIT;
        ensure!((1..=limit).contains(&rows), "application V7 row bound");
        if !dataflow {
            return Ok(rows);
        }
        // Grow past the one-effect reservation only in response to real demand.
        // No padding or splitting of the signed input occurs in NOVOVM.
        Ok(if rows <= self.reserve {
            self.reserve
        } else {
            rows.next_power_of_two().min(limit)
        })
    }

    pub(super) fn run(
        &mut self,
        runtime: &novovm_exec::AoemExecFacade,
        inputs: &[Vec<AoemInteger1024V1>],
        height: u64,
    ) -> Result<novovm_exec::AoemIntegerOutcomeBatchV1> {
        use crate::native_pipeline::profile::application_stage;
        // Take ownership across every fallible operation. A failed wire or
        // invalid shape discards the session rather than replaying the call.
        let previous = self.active.take();
        ensure!(!inputs.is_empty(), "missing grant rows");
        ensure!(
            inputs.iter().all(|row| row.len() == self.inputs),
            "application V7 input width mismatch"
        );
        if let Some((session, _, _)) = &previous {
            ensure!(
                session.belongs_to(runtime),
                "application V7 runtime changed"
            );
        }
        let (mut session, handle, capacity) = match previous {
            Some((session, handle, rows))
                if rows == inputs.len()
                    || (rows > inputs.len() && session.supports_dataflow_v1()) =>
            {
                application_stage("nuap_v7_reuse", height);
                (session, handle, rows)
            }
            previous => {
                let mut session = match previous {
                    Some((mut session, handle, _)) => {
                        session.close(&handle)?;
                        session
                    }
                    None => runtime.create_integer_resource_session_v7("novovm/nuap")?,
                };
                application_stage("nuap_v7_open", height);
                let capacity = self.open_rows(inputs.len(), session.supports_dataflow_v1())?;
                let program = (self.asset)();
                let handle = session.open(&program, self.inputs, self.outputs, capacity)?;
                #[cfg(test)]
                {
                    self.opens += 1;
                }
                (session, handle, capacity)
            }
        };
        application_stage("nuap_v7_run", height);
        let result = if inputs.len() == capacity {
            if session.supports_binary_result_v1() {
                session.run_binary_v1(&handle, inputs)?
            } else {
                session.run(&handle, inputs)?
            }
        } else {
            // AOEM owns unused lanes. Only real rows enter the result or the ledger.
            let rows = inputs
                .iter()
                .map(|row| {
                    row.iter()
                        .copied()
                        .map(novovm_exec::AoemIntegerInputV1::Literal)
                        .collect()
                })
                .collect::<Vec<_>>();
            session.run_dataflow_v1(&handle, &rows)?
        };
        ensure!(
            result.rows.len() == inputs.len(),
            "application V7 result count mismatch"
        );
        self.active = Some((session, handle, capacity));
        Ok(result)
    }
}

impl ApplicationGrantInputV1 {
    pub fn plan(&self) -> &BatchPlan {
        self.input.plan()
    }

    #[cfg(all(feature = "consensus-qualification", feature = "iroh-transport"))]
    pub(crate) fn witness_inputs(&self) -> Result<Vec<(&CheckedApplicationGrantV1, u64)>> {
        let ctx = self.plan().context();
        ensure!(
            self.checked.len() == self.accesses.len(),
            "wrong access count"
        );
        self.checked
            .iter()
            .zip(&self.accesses)
            .map(|(command, access)| {
                let intent = command.intent();
                ensure!(
                    matches!(intent.action, ApplicationGrantActionV1::Authorize { .. })
                        && intent.selector == access.selector,
                    "authorization only"
                );
                let state = access.read_under_rules(
                    self.input.state_input(),
                    ctx.parent_state_root,
                    ctx.parent_height,
                    uca_registration::is_profile(ctx),
                )?;
                let identity = state.current_identity(ctx.parent_state_root)?;
                ensure!(
                    identity.height == ctx.parent_height
                        && identity.primary_key_ref == intent.issuer_key_ref
                        && intent.issuer_key_ref != intent.selector.device,
                    "issuer mismatch"
                );
                Ok((command, state.revision()))
            })
            .collect()
    }

    /// Encode only the verified authorization outputs for the detached tree.
    #[cfg(all(feature = "consensus-qualification", feature = "iroh-transport"))]
    pub(crate) fn witness_root(
        &self,
        runtime: &novovm_exec::AoemExecFacade,
        records: &[ApplicationGrantReceiptV1],
    ) -> Result<(NodeHash, usize)> {
        ensure!(
            records.len() == self.accesses.len(),
            "incorrect output count"
        );
        let mut changes = Vec::new();
        for (access, row) in self.accesses.iter().zip(records) {
            ensure!(
                row.grant_id == access.selector.grant_id()? && !row.revoked,
                "incorrect grant binding"
            );
            let record = GrantRecordV1 {
                grant_id: row.grant_id,
                issuer_key_ref: row.issuer_key_ref,
                revision: row.revision,
                revoked: row.revoked,
                not_before_height: row.not_before_height,
                expires_at_height: row.expires_at_height,
            };
            changes.extend(record_pages::record_changes(
                &access.prefix,
                &postcard::to_allocvec(&record)?,
                GRANT_BYTES,
            )?);
        }
        let tree = self
            .input
            .state_input()
            .stage_on_runtime(&changes, runtime)?;
        Ok((tree.root(), tree.nodes().len()))
    }

    /// One V7 composition over all state effects, including replacement successors.
    /// No publication capability is constructed until the whole result is checked.
    pub fn execute(
        self,
        runtime: &novovm_exec::AoemExecFacade,
    ) -> Result<ExecutedApplicationGrantBatchV1> {
        self.execute_resident(runtime, &mut GrantResources::default())
    }

    pub(crate) fn execute_resident(
        self,
        runtime: &novovm_exec::AoemExecFacade,
        resources: &mut GrantResources,
    ) -> Result<ExecutedApplicationGrantBatchV1> {
        use crate::native_pipeline::profile::application_stage;
        let context = *self.input.plan().context();
        ensure!(
            !self.checked.is_empty()
                && self.checked.len() == self.accesses.len()
                && self.checked.len() == self.input.plan().transaction_count(),
            "application plan row mismatch"
        );
        application_stage("nuap_projection", context.height);
        let mut parent = state::GrantParent::new(
            self.input.state_input(),
            context.parent_state_root,
            context.parent_height,
            uca_registration::is_profile(&context),
        )
        .share_identities();
        let mut groups = self
            .accesses
            .iter()
            .zip(&self.checked)
            .map(|(access, checked)| {
                access.execution_rows(
                    &mut parent,
                    checked,
                    context.height,
                    state::GrantIdSource::Execution(runtime),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        drop(parent);
        let inputs = groups
            .iter()
            .flatten()
            .map(|row| {
                row.input
                    .into_iter()
                    .chain([
                        row.action,
                        row.previous.0,
                        row.previous.1,
                        row.record.not_before_height,
                        u64::from(row.previous.2),
                    ])
                    .map(|v| AoemInteger1024V1::from_u128(v.into()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        ensure!(!inputs.is_empty(), "missing application effects");
        application_stage("nuap_v7_begin", context.height);
        let batch = resources.effects.run(runtime, &inputs, context.height)?;
        // A replacement may produce more than one effect per signed command.
        let effect_rows = batch.rows.len();
        for (effect, result) in groups.iter_mut().flatten().zip(batch.rows) {
            ensure!(
                result.outcome == AoemIntegerOutcomeKindV1::Value
                    && result.fault == 0
                    && result.component.is_none()
                    && result.failed_instruction.is_none(),
                "application V7 execution fault"
            );
            let [status, next, revoked, from, until] = result.values.as_slice() else {
                anyhow::bail!("invalid application V7 output shape")
            };
            match status.try_to_u128()? {
                0 => {}
                1 => anyhow::bail!("application grant revision mismatch"),
                2 => anyhow::bail!("application revision overflow"),
                3 => anyhow::bail!("application command expired or not yet valid"),
                4 => anyhow::bail!("application grant already expired"),
                5 => anyhow::bail!("replacement device must be active at execution height"),
                6 => anyhow::bail!("application grant already revoked"),
                _ => anyhow::bail!("invalid application V7 status"),
            }
            effect.record.revoked = match revoked.try_to_u128()? {
                0 => false,
                1 => true,
                _ => anyhow::bail!("invalid grant tombstone"),
            };
            effect.record.not_before_height = u64::try_from(from.try_to_u128()?)?;
            effect.record.expires_at_height = u64::try_from(until.try_to_u128()?)?;
            effect.record.revision = u64::try_from(next.try_to_u128()?)?;
            ensure!(effect.record.revision != 0, "invalid application revision");
        }
        application_stage("nuap_v7_done", context.height);
        let mut changes = Vec::new();
        let mut receipts = Vec::with_capacity(self.checked.len());
        let mut replacements = if uca_registration::supports_phone_recovery(&context) {
            phone_recovery::execute(
                self.input.state_input(),
                &self.checked,
                runtime,
                &mut resources.lineage,
                context.height,
            )?
        } else {
            BTreeMap::new()
        };
        for (index, (group, checked)) in groups.into_iter().zip(&self.checked).enumerate() {
            let mut rows = group
                .into_iter()
                .map(|row| (row.access, row.input[1], row.record));
            let (primary, previous_revision, record) =
                rows.next().context("application effect missing")?;
            // Keep the original successor-before-primary update order.
            for (access, _, successor) in rows {
                changes.extend(record_pages::record_changes(
                    &access.prefix,
                    &postcard::to_allocvec(&successor)?,
                    GRANT_BYTES,
                )?);
            }
            changes.extend(replacements.remove(&index));
            let receipt = ApplicationGrantReceiptV1 {
                command_id: runtime.sha256_v1(&checked.intent().command_id_bytes()?)?,
                grant_id: record.grant_id,
                issuer_key_ref: record.issuer_key_ref,
                previous_revision,
                revision: record.revision,
                revoked: record.revoked,
                not_before_height: record.not_before_height,
                expires_at_height: record.expires_at_height,
            };
            receipt.validate()?;
            changes.extend(record_pages::record_changes(
                &primary.prefix,
                &postcard::to_allocvec(&record)?,
                GRANT_BYTES,
            )?);
            receipts.push(receipt);
        }
        let encoded = receipts
            .iter()
            .map(ApplicationGrantReceiptV1::encode)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut wire = Vec::new();
        encode_ordered_receipts(context.receipt_codec, &encoded, |part| {
            wire.extend_from_slice(part)
        });
        let receipt_batch_commitment = runtime.sha256_v1(&wire)?;
        crate::native_pipeline::profile::application_stage("nuap_tree_begin", context.height);
        let effects = self.input.stage_with(&changes, Some(runtime))?;
        crate::native_pipeline::profile::application_stage("nuap_tree_done", context.height);
        let statement_commitment = runtime.sha256_v1(&executed_statement_bytes(
            effects.plan_commitment(),
            effects.update().root(),
            receipt_batch_commitment,
        ))?;
        Ok(ExecutedApplicationGrantBatchV1 {
            effect_rows,
            effects,
            receipts,
            receipt_batch_commitment,
            statement_commitment,
        })
    }
}

pub(crate) fn application_command_id(
    intent: &novovm_protocol::uca_application::ApplicationGrantIntentV1,
) -> Result<NodeHash> {
    Ok(intent.command_id()?)
}

/// Created only by the complete pinned compiler, never from caller StateChange.
/// This is tentative execution, not a packet, durable grant or finality proof.
///
/// ```compile_fail
/// use novovm_node::native_pipeline::business::uca_application::ExecutedApplicationGrantBatchV1;
/// use novovm_node::native_pipeline::execution::plan::UnpublishedBatchEffects;
/// fn forge(effects: UnpublishedBatchEffects) -> ExecutedApplicationGrantBatchV1 {
///     ExecutedApplicationGrantBatchV1 {
///         effects, receipts: vec![], receipt_batch_commitment: [1; 32], statement_commitment: [2; 32]
///     }
/// }
/// ```
pub struct ExecutedApplicationGrantBatchV1 {
    pub(crate) effect_rows: usize,
    effects: UnpublishedBatchEffects,
    receipts: Vec<ApplicationGrantReceiptV1>,
    receipt_batch_commitment: NodeHash,
    statement_commitment: NodeHash,
}
impl ExecutedApplicationGrantBatchV1 {
    pub(crate) fn into_poststate_seed(
        self,
        budget: CaptureBudget,
    ) -> Result<Option<crate::native_pipeline::state::frontier::StateReadSeed>> {
        self.effects.into_poststate_seed(budget)
    }

    pub fn effects(&self) -> &UnpublishedBatchEffects {
        &self.effects
    }
    pub fn receipts(&self) -> &[ApplicationGrantReceiptV1] {
        &self.receipts
    }
    pub fn receipt_batch_commitment(&self) -> NodeHash {
        self.receipt_batch_commitment
    }
    pub fn statement_commitment(&self) -> NodeHash {
        self.statement_commitment
    }
}

#[cfg(test)]
mod tests;
