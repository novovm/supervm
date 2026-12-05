//! Native state keys and effects used by NOV note proofs. Admission must
//! authenticate the complete payment proof before staging these effects.

use crate::native_pipeline::{
    business::{
        direct_nov_fee::{DirectNovFeePolicy, FeeRoundingV2},
        nov_transfer_batch,
        quoted_transfer::Account,
        uca_spend_state::{account_read_declarations, read_account_authority_with},
    },
    execution::plan::{
        BatchContext, BatchPlan, OwnedBatchInput, PlanBudget, UnpublishedBatchEffects,
    },
    state::{
        frontier::DeclaredAccess,
        tree::{
            read_state_membership_v1, read_state_value_with_path, read_state_values, NodeHash,
            StateChange, StateMembershipBranchV1, StateNodeReader,
        },
    },
};
use anyhow::{ensure, Context, Result};
use novovm_exec::nov_payment_proof::{
    NovPaymentProofSession, NovPaymentVerificationGeometry, NovWalletPathBranch,
};
use novovm_protocol::native_query::AccountId;
use novovm_protocol::private_nov::{
    private_note_state_key_v1, private_nov_owner_reference, private_nullifier_state_key_v1,
    PrivateNovFeePolicyV1, PrivateNovNoteWitnessV1, PrivateNovPublicInputsV1,
    PrivateNovTransactionV1,
};
use novovm_protocol::private_nov_b2::{
    self, Authorization, GrantIntent, PrivateNovRow, MAX_PATH_DEPTH,
};
use novovm_protocol::uca_spend::{AssetSpendAuthorityV3, AssetSpendIntentV3};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug)]
struct PrivateInputRejected(&'static str);

impl std::fmt::Display for PrivateInputRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PrivateInputRejected {}

pub(crate) fn private_input_rejected(error: &anyhow::Error) -> bool {
    error.is::<PrivateInputRejected>()
        || matches!(
            error.downcast_ref::<novovm_exec::pq_signature::PqVerificationError>(),
            Some(novovm_exec::pq_signature::PqVerificationError::InvalidSignature)
        )
        || error
            .downcast_ref::<aoem_bindings::AoemWireExecutionError>()
            .is_some_and(|failure| failure.code == -2)
}

pub fn payment_program_id() -> NodeHash {
    Sha256::digest(b"novovm/native-nov/private-note-payment-program/v1\0").into()
}

pub fn payment_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/native-nov/private-note-payment-receipt/v1\0").into()
}

pub(crate) fn b2_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/native-nov/private-note-payment-receipt/halo2-b2-k15/v1\0").into()
}

pub(crate) fn is_payment_profile(context: &BatchContext) -> bool {
    context.business_program == payment_program_id()
        && (context.receipt_codec == payment_receipt_codec()
            || context.receipt_codec == b2_receipt_codec())
}

/// Resolved rules for the private payment program. The authenticated execution
/// context must commit these same rules before any candidate can use them.
pub struct PrivateNovPaymentRules<'a> {
    effect_contract: NodeHash,
    fee: PrivateNovFeePolicyV1,
    geometry: NovPaymentVerificationGeometry<'a>,
    halo2_b2: bool,
}

impl<'a> PrivateNovPaymentRules<'a> {
    pub fn new(
        direct_policy: &DirectNovFeePolicy,
        vault: &AccountId,
        geometry: NovPaymentVerificationGeometry<'a>,
    ) -> Result<Self> {
        Self::with_proof_suite(direct_policy, vault, geometry, false)
    }

    pub(crate) fn with_proof_suite(
        direct_policy: &DirectNovFeePolicy,
        vault: &AccountId,
        geometry: NovPaymentVerificationGeometry<'a>,
        halo2_b2: bool,
    ) -> Result<Self> {
        // The existing effect contract already binds every field of the
        // resolved fee policy, including economic parameters outside the proof.
        let direct_effect = nov_transfer_batch::effect_contract(direct_policy)?;
        let amount = direct_policy
            .amount_fee_v3
            .as_ref()
            .context("private NOV payments require the proportional amount policy")?;
        ensure!(
            matches!(geometry.payer_bytes, 20 | 32)
                && matches!(geometry.recipient_bytes, 20 | 32)
                && (1..=32).contains(&geometry.input_path_depths.len())
                && (1..=16).contains(&geometry.outputs)
                && geometry
                    .input_path_depths
                    .iter()
                    .chain(&geometry.controller_depths)
                    .all(|&depth| depth <= 256),
            "unsupported private NOV payment proof geometry"
        );
        if halo2_b2 {
            ensure!(
                geometry.payer_bytes == 32
                    && geometry.recipient_bytes == 20
                    && geometry.outputs == 3
                    && geometry.input_path_depths.len() == 1
                    && geometry
                        .input_path_depths
                        .iter()
                        .chain(&geometry.controller_depths)
                        .all(|&depth| depth <= MAX_PATH_DEPTH),
                "unsupported NOV B2 proof geometry"
            );
        }
        let fee = PrivateNovFeePolicyV1 {
            vault: private_nov_owner_reference(vault),
            rate_bps: amount.rate_bps.try_into()?,
            round_up: amount.rounding == FeeRoundingV2::Ceil,
            minimum: amount.minimum_fee_units,
            maximum: amount.maximum_fee_units,
        };
        let mut digest = Sha256::new()
            .chain_update(b"novovm/native-nov/private-note-payment-effects/v1\0")
            .chain_update(payment_program_id())
            .chain_update(if halo2_b2 {
                b2_receipt_codec()
            } else {
                payment_receipt_codec()
            })
            .chain_update(direct_effect)
            .chain_update(fee.vault)
            .chain_update([
                geometry.payer_bytes,
                geometry.recipient_bytes,
                geometry.input_path_depths.len() as u8,
                geometry.outputs,
            ]);
        for depth in geometry
            .input_path_depths
            .iter()
            .chain(&geometry.controller_depths)
        {
            digest.update(depth.to_be_bytes());
        }
        Ok(Self {
            effect_contract: digest.finalize().into(),
            fee,
            geometry,
            halo2_b2,
        })
    }

    pub fn effect_contract(&self) -> NodeHash {
        self.effect_contract
    }

    pub fn uses_halo2_b2(&self) -> bool {
        self.halo2_b2
    }

    pub(crate) fn receipt_codec(&self) -> NodeHash {
        if self.halo2_b2 {
            b2_receipt_codec()
        } else {
            payment_receipt_codec()
        }
    }

    /// Resolve wallet parameters from the same rules used for native verification.
    /// The caller obtains these rules from the authenticated execution profile.
    pub fn wallet_parameters(
        &self,
        public: &PrivateNovPublicInputsV1,
    ) -> Result<(&NovPaymentVerificationGeometry<'a>, &PrivateNovFeePolicyV1)> {
        ensure!(
            public.effect_contract == self.effect_contract,
            "private NOV payment differs from the configured effect contract"
        );
        Ok((&self.geometry, &self.fee))
    }

    pub(crate) fn bind_execution(
        &self,
        context: BatchContext,
    ) -> Result<BoundPrivateNovPaymentRules> {
        Ok(BoundPrivateNovPaymentRules {
            fee_digest: self.fee_digest_for(&context)?,
            context,
            payer_bytes: self.geometry.payer_bytes,
            recipient_bytes: self.geometry.recipient_bytes,
            input_path_depths: self.geometry.input_path_depths.into(),
            outputs: self.geometry.outputs,
            controller_depths: self.geometry.controller_depths,
        })
    }

    fn fee_digest_for(&self, context: &BatchContext) -> Result<NodeHash> {
        ensure!(
            context.business_program == payment_program_id()
                && context.receipt_codec == self.receipt_codec()
                && context.effect_contract == self.effect_contract,
            "private NOV proof rules differ from the authenticated effect contract"
        );
        Ok(self.fee.digest(
            context.chain_id,
            &context.genesis_config_commitment,
            &self.effect_contract,
        )?)
    }
}

/// Owned profile resolved against the exact certified execution context.
pub(crate) struct BoundPrivateNovPaymentRules {
    context: BatchContext,
    fee_digest: NodeHash,
    payer_bytes: u8,
    recipient_bytes: u8,
    input_path_depths: Box<[u16]>,
    outputs: u8,
    controller_depths: [u16; 2],
}

impl BoundPrivateNovPaymentRules {
    fn geometry(&self) -> NovPaymentVerificationGeometry<'_> {
        NovPaymentVerificationGeometry {
            payer_bytes: self.payer_bytes,
            recipient_bytes: self.recipient_bytes,
            input_path_depths: &self.input_path_depths,
            outputs: self.outputs,
            controller_depths: self.controller_depths,
        }
    }
}

/// Receipt contains the public payment commitment only. The enclosing ordered
/// candidate binds its complete wire body, poststate and receipt position.
pub struct ExecutedPrivatePayments {
    effects: UnpublishedBatchEffects,
    payment_receipts: Vec<NodeHash>,
}

impl ExecutedPrivatePayments {
    pub(crate) fn parts(&self) -> (&UnpublishedBatchEffects, &[NodeHash]) {
        (&self.effects, &self.payment_receipts)
    }
}

/// Confirm that the declared public identifiers and new commitments are free
/// at the authenticated parent. This does not prove that a nullifier was
/// derived from a legitimate note. Consensus still has to check the proof
/// and consume the identifiers atomically in the ordered batch.
pub fn check_private_nov_parent(
    reader: &dyn StateNodeReader,
    parent_root: NodeHash,
    public: &PrivateNovPublicInputsV1,
) -> Result<()> {
    let keys = private_nov_state_keys(public)?;
    let values = read_state_values(reader, parent_root, &keys)?;
    let (spent, existing) = values.split_at(public.nullifiers.len());
    ensure!(
        spent.iter().all(Option::is_none),
        "private NOV identifier already spent"
    );
    ensure!(
        existing.iter().all(Option::is_none),
        "private NOV output already exists"
    );
    Ok(())
}

fn private_nov_state_keys(public: &PrivateNovPublicInputsV1) -> Result<Vec<Vec<u8>>> {
    public.digest()?;
    let mut keys = Vec::with_capacity(public.nullifiers.len() + public.outputs.len());
    for nullifier in &public.nullifiers {
        keys.push(private_nullifier_state_key_v1(
            public.chain_id,
            &public.genesis,
            nullifier,
        )?);
    }
    for output in &public.outputs {
        keys.push(private_note_state_key_v1(
            public.chain_id,
            &public.genesis,
            &output.note_commitment,
        )?);
    }
    Ok(keys)
}

fn private_nov_state_values(
    public: &PrivateNovPublicInputsV1,
) -> impl Iterator<Item = Vec<u8>> + '_ {
    std::iter::repeat_n(vec![1], public.nullifiers.len()).chain(
        public
            .outputs
            .iter()
            .map(|output| output.recovery_ciphertext_digest.to_vec()),
    )
}

/// Read the replay exclusion markers and new notes at a recovered poststate.
pub(crate) fn verify_private_nov_persisted_writes(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    transaction: &PrivateNovTransactionV1<'_>,
    context: &BatchContext,
) -> Result<()> {
    let public = &transaction.public;
    let mut keys = private_nov_state_keys(public)?;
    let b2 = context.receipt_codec == b2_receipt_codec();
    if b2 {
        let authorization = Authorization::decode(transaction.proof)?;
        keys.push(private_nov_b2::used_key_slot(
            public,
            authorization.public_key,
        )?);
    }
    let values = read_state_values(reader, root, &keys)?;
    ensure!(
        values.into_iter().eq(private_nov_state_values(public)
            .chain(b2.then(|| vec![1]))
            .map(Some)),
        "recovered private NOV poststate is missing a spent identifier or output"
    );
    Ok(())
}

/// Ordered state writes for the public half of private payments. Plans are
/// prepared before spending GPU resources on proofs. They certify neither the
/// wallet's authorization nor the derivation of its nullifiers.
pub struct PrivateNovBatchStatePlan {
    batch_commitment: NodeHash,
    rows: Vec<PlannedRow>,
    writes: Vec<StateChange>,
}

struct PlannedPayment {
    digest: NodeHash,
    proof_offset: usize,
    inputs: usize,
    outputs: usize,
}

enum PlannedRow {
    Payment(PlannedPayment),
    Grant(NodeHash),
}

impl PlannedRow {
    fn digest(self) -> NodeHash {
        match self {
            Self::Payment(payment) => payment.digest,
            Self::Grant(digest) => digest,
        }
    }
}

fn grant_controller(intent: &GrantIntent) -> Result<Account> {
    Account::try_from(intent.account.as_slice()).map_err(anyhow::Error::msg)
}

impl PrivateNovBatchStatePlan {
    pub fn new(
        context: BatchContext,
        transactions: Vec<Vec<u8>>,
        budget: PlanBudget,
    ) -> Result<(Self, BatchPlan)> {
        ensure!(
            is_payment_profile(&context),
            "private NOV payment program or receipt codec differs from the batch context"
        );
        ensure!(
            (1..=budget.transactions).contains(&transactions.len()),
            "private NOV batch count exceeds its execution budget or is empty"
        );
        let mut writes = Vec::new();
        let mut taken = BTreeSet::new();
        let mut rows = Vec::with_capacity(transactions.len());
        let mut controller_reads = BTreeSet::new();
        let b2 = context.receipt_codec == b2_receipt_codec();
        let mut remaining_body_bytes = budget.body_bytes;
        for raw in &transactions {
            remaining_body_bytes = remaining_body_bytes
                .checked_sub(raw.len())
                .context("private NOV batch exceeds its body byte budget")?;
            let row = PrivateNovRow::decode(raw, budget.transaction_bytes)?;
            let transaction = match row {
                PrivateNovRow::Payment(transaction) => transaction,
                PrivateNovRow::Grant(grant) => {
                    let intent = &grant.intent;
                    ensure!(
                        b2 && intent.chain_id == context.chain_id
                            && intent.genesis == context.genesis_config_commitment
                            && intent.anchor_height == context.parent_height
                            && intent.anchor_block == context.parent_block_hash
                            && intent.anchor_root == context.parent_state_root
                            && intent.effect == context.effect_contract,
                        "NOV B2 grant does not match the authenticated suite and parent"
                    );
                    let controller = grant_controller(intent)?;
                    for access in
                        account_read_declarations(intent.chain_id, &intent.genesis, &controller)?
                    {
                        controller_reads.insert(access.key);
                    }
                    let (key, value) = intent.state_entry();
                    ensure!(
                        taken.insert(key.clone()),
                        "duplicate NOV B2 grant state key"
                    );
                    writes.push(StateChange::Put {
                        key,
                        value: value.to_vec(),
                    });
                    rows.push(PlannedRow::Grant(
                        Sha256::digest(intent.signing_bytes()?).into(),
                    ));
                    continue;
                }
            };
            let payment = &transaction.public;
            ensure!(
                payment.chain_id == context.chain_id
                    && payment.genesis == context.genesis_config_commitment
                    && payment.anchor_height == context.parent_height
                    && payment.anchor_block_hash == context.parent_block_hash
                    && payment.anchor_state_root == context.parent_state_root
                    && payment.effect_contract == context.effect_contract,
                "private NOV payment does not match the batch parent and effect contract"
            );
            let mut keys = private_nov_state_keys(payment)?;
            if b2 {
                let authorization = Authorization::decode(transaction.proof)?;
                keys.push(private_nov_b2::used_key_slot(
                    payment,
                    authorization.public_key,
                )?);
            }
            rows.push(PlannedRow::Payment(PlannedPayment {
                digest: payment.digest()?,
                proof_offset: raw.len() - transaction.proof.len(),
                inputs: payment.nullifiers.len(),
                outputs: payment.outputs.len(),
            }));
            ensure!(
                keys.len() <= budget.access_keys.saturating_sub(writes.len()),
                "private NOV batch exceeds its access key budget"
            );
            let values = private_nov_state_values(payment).chain(b2.then(|| vec![1]));
            for (key, value) in keys.into_iter().zip(values) {
                ensure!(
                    taken.insert(key.clone()),
                    "duplicate private NOV state key in batch"
                );
                writes.push(StateChange::Put { key, value });
            }
        }
        let declarations = writes
            .iter()
            .map(|change| DeclaredAccess {
                key: insert_key(change).to_vec(),
                may_put: true,
                may_delete: false,
            })
            .chain(controller_reads.into_iter().map(|key| DeclaredAccess {
                key,
                may_put: false,
                may_delete: false,
            }))
            .collect();
        let batch = BatchPlan::new(context, transactions, declarations, budget)?;
        Ok((
            Self {
                batch_commitment: batch.commitment(),
                rows,
                writes,
            },
            batch,
        ))
    }

    /// Verify the exact captured transaction bytes before staging any writes.
    /// Geometry and fee policy come from the authenticated execution profile.
    pub fn verify_and_stage(
        self,
        input: OwnedBatchInput,
        verifier: &mut NovPaymentProofSession,
        rules: &PrivateNovPaymentRules<'_>,
    ) -> Result<ExecutedPrivatePayments> {
        let fee_digest = rules.fee_digest_for(input.plan().context())?;
        self.verify_and_stage_with(input, verifier, &rules.geometry, fee_digest)
    }

    pub(crate) fn verify_and_stage_bound(
        self,
        input: OwnedBatchInput,
        verifier: &mut NovPaymentProofSession,
        rules: &BoundPrivateNovPaymentRules,
    ) -> Result<ExecutedPrivatePayments> {
        ensure!(
            input.plan().context() == &rules.context,
            "private NOV captured context differs from the bound proof profile"
        );
        self.verify_and_stage_with(input, verifier, &rules.geometry(), rules.fee_digest)
    }

    fn verify_and_stage_with(
        self,
        input: OwnedBatchInput,
        verifier: &mut NovPaymentProofSession,
        geometry: &NovPaymentVerificationGeometry<'_>,
        fee_digest: NodeHash,
    ) -> Result<ExecutedPrivatePayments> {
        ensure!(
            input.plan().commitment() == self.batch_commitment,
            "private NOV capture differs from the admitted ordered batch"
        );
        ensure!(
            self.rows.iter().all(|row| match row {
                PlannedRow::Payment(payment) =>
                    payment.inputs == geometry.input_path_depths.len()
                        && payment.outputs == usize::from(geometry.outputs),
                PlannedRow::Grant(_) => true,
            }),
            PrivateInputRejected(
                "private NOV payment does not match the authenticated proof profile"
            )
        );
        let keys: Vec<_> = self
            .writes
            .iter()
            .map(|write| insert_key(write).to_vec())
            .collect();
        let prior = input.read_many(&keys)?;
        ensure!(
            prior.iter().all(Option::is_none),
            PrivateInputRejected(
                "private NOV batch spends an existing identifier or overwrites an output"
            )
        );
        let rows = input
            .plan()
            .raw_transactions_if_materialized()
            .context("private NOV capture requires its immutable raw transaction rows")?;
        if input.plan().context().receipt_codec == b2_receipt_codec() {
            for raw in rows {
                match PrivateNovRow::decode(raw, raw.len())? {
                    PrivateNovRow::Payment(transaction) => {
                        verifier.verify_b2(&transaction, fee_digest)?
                    }
                    PrivateNovRow::Grant(grant) => {
                        let intent = &grant.intent;
                        let controller = grant_controller(intent)?;
                        let authority = read_account_authority_with(
                            intent.chain_id,
                            &intent.genesis,
                            &controller,
                            |key| input.read(key),
                        ).map_err(|error| {
                            if error.is::<crate::native_pipeline::business::record_pages::MissingRecordHeader>() {
                                error.context(PrivateInputRejected("NOV B2 grant issuer missing at the certified parent"))
                            } else {
                                error
                            }
                        })?;
                        ensure!(authority.active && authority.current_spend_epoch == intent.epoch
                            && authority.management_key_ref == intent.controller,
                            PrivateInputRejected("NOV B2 grant issuer is not the active controller at the certified parent"));
                        verifier.verify_b2_grant(&grant)?;
                    }
                }
            }
            let effects = input.stage(&self.writes)?;
            return Ok(ExecutedPrivatePayments {
                effects,
                payment_receipts: self.rows.into_iter().map(PlannedRow::digest).collect(),
            });
        }
        let proofs = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, payment)| {
                let PlannedRow::Payment(payment) = payment else {
                    anyhow::bail!("NOV B2 grant cannot use the legacy verification profile");
                };
                let raw = rows.get(index).context("private NOV proof row missing")?;
                let proof = raw
                    .get(payment.proof_offset..)
                    .context("private NOV proof outside the captured transaction")?;
                Ok((payment.digest, proof))
            })
            .collect::<Result<Vec<_>>>()?;
        verifier.verify_batch(geometry, fee_digest, &proofs)?;
        let effects = input.stage(&self.writes)?;
        Ok(ExecutedPrivatePayments {
            effects,
            payment_receipts: self.rows.into_iter().map(PlannedRow::digest).collect(),
        })
    }
}

fn insert_key(change: &StateChange) -> &[u8] {
    match change {
        StateChange::Put { key, .. } => key,
        StateChange::Delete { .. } => unreachable!("private NOV effects only insert"),
    }
}

/// Prepare private note paths in input order against the authenticated
/// anchor. These paths are witness material and must stay with the prover.
pub fn read_private_nov_input_paths(
    reader: &dyn StateNodeReader,
    public: &PrivateNovPublicInputsV1,
    consumed: &[PrivateNovNoteWitnessV1<'_>],
) -> Result<Vec<Vec<StateMembershipBranchV1>>> {
    public.digest()?;
    ensure!(
        consumed.len() == public.nullifiers.len(),
        "private NOV note count does not match public input count"
    );
    let mut seen = BTreeSet::new();
    let mut paths = Vec::with_capacity(consumed.len());
    for input in consumed {
        let output = input.output;
        ensure!(
            seen.insert(output.note_commitment)
                && input.opening.output(
                    public.chain_id,
                    &public.genesis,
                    input.recovery_ciphertext
                )? == output,
            "invalid or repeated private NOV note opening"
        );
        let key =
            private_note_state_key_v1(public.chain_id, &public.genesis, &output.note_commitment)?;
        let path = read_state_membership_v1(
            reader,
            public.anchor_state_root,
            &key,
            &output.recovery_ciphertext_digest,
        )?
        .context("private NOV input note is absent from the authenticated anchor")?;
        paths.push(path);
    }
    Ok(paths)
}

/// Wallet-local paths at one caller-verified state root, padded to the proof profile.
pub struct PrivateNovSpendPaths {
    pub notes: Vec<Vec<Option<NovWalletPathBranch>>>,
    pub controller_length: Vec<Option<NovWalletPathBranch>>,
    pub controller_page: Vec<Option<NovWalletPathBranch>>,
    pub controller_recovery: Option<[u8; 32]>,
}

/// Read all wallet witnesses against the caller's authenticated state root.
/// Chain and finality verification belong to the caller. This reads only the
/// declared note and controller paths and keeps the result in local memory.
pub fn read_private_nov_spend_proof_paths(
    reader: &dyn StateNodeReader,
    public: &PrivateNovPublicInputsV1,
    intent: &AssetSpendIntentV3,
    consumed: &[PrivateNovNoteWitnessV1<'_>],
    geometry: &NovPaymentVerificationGeometry<'_>,
) -> Result<PrivateNovSpendPaths> {
    intent.validate()?;
    ensure!(
        intent.authority == AssetSpendAuthorityV3::Controller
            && intent.chain_id == public.chain_id
            && intent.genesis == public.genesis
            && intent.payer.len() == usize::from(geometry.payer_bytes)
            && intent.recipient.len() == usize::from(geometry.recipient_bytes)
            && consumed.len() == geometry.input_path_depths.len()
            && public.outputs.len() == usize::from(geometry.outputs)
            && consumed
                .iter()
                .all(|note| note.opening.owner.as_bytes() == intent.payer),
        "private NOV spend inputs differ from the controller or proof profile"
    );
    check_private_nov_parent(reader, public.anchor_state_root, public)?;
    let notes = read_private_nov_input_paths(reader, public, consumed)?
        .into_iter()
        .zip(geometry.input_path_depths)
        .map(|(path, &depth)| pad_proof_path(path, depth))
        .collect::<Result<_>>()?;

    let payer = Account::try_from(intent.payer.as_slice()).map_err(anyhow::Error::msg)?;
    let mut controller_paths = Vec::new();
    let record = read_account_authority_with(public.chain_id, &public.genesis, &payer, |key| {
        let (value, path) = read_state_value_with_path(reader, public.anchor_state_root, key)?;
        if value.is_some() {
            controller_paths.push(path);
        }
        Ok(value)
    })?;
    ensure!(
        record.active
            && record.current_spend_epoch == intent.authorization_epoch
            && record.management_key_ref == intent.spend_key_ref,
        "private NOV controller does not match the authorization at the verified head"
    );
    let [length, page] = <[_; 2]>::try_from(controller_paths)
        .ok()
        .context("private NOV controller does not use the one-page record format")?;
    Ok(PrivateNovSpendPaths {
        notes,
        controller_length: pad_proof_path(length, geometry.controller_depths[0])?,
        controller_page: pad_proof_path(page, geometry.controller_depths[1])?,
        controller_recovery: record.recovery_key_ref,
    })
}

fn pad_proof_path(
    path: Vec<StateMembershipBranchV1>,
    depth: u16,
) -> Result<Vec<Option<NovWalletPathBranch>>> {
    ensure!(
        depth <= 256 && path.len() <= usize::from(depth),
        "authenticated private NOV state path exceeds the proof profile"
    );
    let mut branches = Vec::with_capacity(usize::from(depth));
    // The state reader walks from the root. AOEM rebuilds it from the leaf.
    for branch in path.into_iter().rev() {
        branches.push(Some(NovWalletPathBranch {
            bit: branch.bit.try_into()?,
            sibling: branch.sibling,
        }));
    }
    branches.resize(usize::from(depth), None);
    Ok(branches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::state::tree::{empty_root, stage_state_update, StagedStateUpdate};

    struct Nodes(Option<StagedStateUpdate>);

    impl StateNodeReader for Nodes {
        fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
            Ok(self
                .0
                .as_ref()
                .and_then(|update| update.nodes().get(hash))
                .cloned())
        }
    }

    #[test]
    fn wallet_paths_rebuild_the_state_tree_leaf_first() -> Result<()> {
        let keys = [vec![1], vec![2], vec![3]];
        let changes = keys.each_ref().map(|key| StateChange::Put {
            key: key.clone(),
            value: vec![9],
        });
        let update = stage_state_update(&Nodes(None), empty_root(), &changes)?;
        let root = update.root();
        let nodes = Nodes(Some(update));
        for key in keys {
            let (_, path) = read_state_value_with_path(&nodes, root, &key)?;
            if path.len() == 2 {
                let [rootward, leafward] = [
                    (path[0].bit as u8, path[0].sibling),
                    (path[1].bit as u8, path[1].sibling),
                ];
                assert!(rootward.0 < leafward.0);
                let proof = pad_proof_path(path, 3)?;
                let slots: Vec<_> = proof
                    .iter()
                    .map(|branch| branch.as_ref().map(|branch| (branch.bit, branch.sibling)))
                    .collect();
                assert_eq!(slots, [Some(leafward), Some(rootward), None]);
                return Ok(());
            }
        }
        anyhow::bail!("three populated leaves must include a two-branch membership path")
    }
}
