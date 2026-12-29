//! Native state keys and effects used by NOV note proofs. Admission must
//! authenticate the complete payment proof before staging these effects.

use crate::native_pipeline::{
    business::{
        direct_nov_fee::{DirectNovFeePolicy, FeeRoundingV2},
        nov_transfer_batch,
        quoted_transfer::Account,
        uca_spend_state::read_account_authority_with,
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
use novovm_protocol::private_nov_b2 as b2;
use novovm_protocol::uca_spend::{AssetSpendAuthorityV3, AssetSpendIntentV3};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub fn payment_program_id() -> NodeHash {
    Sha256::digest(b"novovm/native-nov/private-note-payment-program/v1\0").into()
}

pub fn payment_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/native-nov/private-note-payment-receipt/v1\0").into()
}

pub(crate) fn is_payment_profile(context: &BatchContext) -> bool {
    context.business_program == payment_program_id()
        && context.receipt_codec == payment_receipt_codec()
}

// Reconstruct exact domain-bound keys with the protocol codec. The
// transaction verifier independently checks the contents and freshness.
pub(crate) fn payment_leaf(ctx: &BatchContext, key: &[u8], value: Option<&[u8]>) -> bool {
    let Some(id) = key.last_chunk::<32>() else {
        return false;
    };
    let domain = &ctx.genesis_config_commitment;
    (b2::used_key_slot(ctx.chain_id, domain, id) == key
        && *id != [0; 32]
        && value.is_none_or(|v| v == [1]))
        || (private_note_state_key_v1(ctx.chain_id, domain, id).is_ok_and(|k| k == key)
            && value.is_none_or(|v| v.len() == 32 && v != [0; 32]))
        || (private_nullifier_state_key_v1(ctx.chain_id, domain, id).is_ok_and(|k| k == key)
            && value.is_none_or(|v| v == [1]))
}

/// Resolved rules for the private payment program. The authenticated execution
/// context must commit these same rules before any candidate can use them.
pub struct PrivateNovPaymentRules<'a> {
    delegated_b2: bool,
    capacity: Capacity,
    effect_contract: NodeHash,
    fee: PrivateNovFeePolicyV1,
    geometry: NovPaymentVerificationGeometry<'a>,
}

/// The approved family and its per-parent resolution have distinct roles.
/// The maximum in an activation profile is never itself an execution choice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Capacity {
    Fixed,
    Unresolved,
    Verified(NodeHash),
}

fn capacity_slice(depth: u16) -> Result<&'static [u16]> {
    static DEPTHS: [u16; 5] = b2::ADAPTIVE_DEPTHS;
    let i = DEPTHS
        .iter()
        .position(|&d| d == depth)
        .context("unknown B2 capacity")?;
    Ok(&DEPTHS[i..=i])
}

impl<'a> PrivateNovPaymentRules<'a> {
    pub fn new(
        direct_policy: &DirectNovFeePolicy,
        vault: &AccountId,
        geometry: NovPaymentVerificationGeometry<'a>,
    ) -> Result<Self> {
        // The existing effect contract already binds every field of the
        // resolved fee policy, including economic parameters outside the proof.
        let direct_effect = nov_transfer_batch::effect_contract(direct_policy)?;
        let amount = direct_policy
            .amount_fee_v3
            .as_ref()
            .context("private NOV payments require the proportional amount policy")?;
        ensure!(
            matches!(vault, AccountId::Bytes32(id) if *id != [0; 32])
                && geometry.payer_bytes == 32
                && geometry.recipient_bytes == 32
                && (1..=32).contains(&geometry.input_path_depths.len())
                && (1..=16).contains(&geometry.outputs)
                && geometry
                    .input_path_depths
                    .iter()
                    .chain(&geometry.controller_depths)
                    .all(|&depth| depth <= 256),
            "unsupported private NOV payment proof geometry"
        );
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
            .chain_update(payment_receipt_codec())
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
            delegated_b2: false,
            capacity: Capacity::Fixed,
            effect_contract: digest.finalize().into(),
            fee,
            geometry,
        })
    }

    pub(crate) fn with_delegated_b2(mut self) -> Result<Self> {
        ensure!(
            matches!(
                self.geometry.input_path_depths,
                [5] | [b2::MAX_PATH_DEPTH] | [b2::ADAPTIVE_MAX_DEPTH]
            ) && self.geometry.controller_depths == [self.geometry.input_path_depths[0]; 2]
                && self.geometry.outputs == 3,
            "B2 requires a supported one-input UCA32 profile"
        );
        // Never interpret an already signed generic activation as authorizing B2.
        let mut digest = Sha256::new().chain_update(self.effect_contract);
        if self.geometry.input_path_depths == [b2::ADAPTIVE_MAX_DEPTH] {
            self.capacity = Capacity::Unresolved;
            digest.update(b2::ADAPTIVE_FRAME);
            digest.update(b2::ADAPTIVE_FAMILY);
            // The original effect binds all fee, asset and output rules. Bind
            // every permitted geometry and its canonical receipt width once.
            for depth in b2::ADAPTIVE_DEPTHS {
                let k = b2::controller_domain_k(depth).context("missing B2 domain")?;
                digest.update([k]);
                digest.update(depth.to_be_bytes());
                let bytes = b2::proof_bytes_for_depth(depth).context("incomplete B2 suite")?;
                digest.update(u32::try_from(bytes)?.to_be_bytes());
            }
            digest.update(b2::CONTROLLER_ENVELOPE);
            digest.update(b2::PAYMENT_CONTEXT);
        } else {
            digest.update(b"AONB0001");
            digest.update(b2::SPEND_CONTEXT);
            digest.update(b2::APPROVAL_CONTEXT);
        }
        self.effect_contract = digest.finalize().into();
        self.delegated_b2 = true;
        Ok(self)
    }

    pub fn uses_b2(&self) -> bool {
        self.delegated_b2
    }

    pub(crate) fn uses_path8(&self) -> bool {
        self.delegated_b2 && self.geometry.input_path_depths == [b2::MAX_PATH_DEPTH]
    }

    pub(crate) fn adaptive_b2(&self) -> bool {
        self.capacity != Capacity::Fixed
    }

    /// Certified capacity of each private membership path.
    pub fn b2_capacity(&self) -> Option<u16> {
        (self.delegated_b2 && self.capacity != Capacity::Unresolved)
            .then(|| self.geometry.input_path_depths[0])
    }

    pub(crate) fn require_capacity_root(&self, root: NodeHash) -> Result<()> {
        ensure!(
            self.capacity == Capacity::Fixed || self.capacity == Capacity::Verified(root),
            "B2 capacity is not certified for this parent"
        );
        Ok(())
    }

    /// Wallet and detached recovery derive the tier from the authenticated
    /// parent of the selected block, even if the current tip has since grown.
    pub(crate) fn for_parent(
        &self,
        index: &mut crate::native_pipeline::state::tree::capacity::BranchIndex,
        reader: &dyn StateNodeReader,
        root: NodeHash,
        cache_bytes: usize,
    ) -> Result<Self> {
        let (capacity, input_path_depths, controller_depths) =
            if self.adaptive_b2() && self.capacity != Capacity::Verified(root) {
                let depth = index.capacity(reader, root, cache_bytes)?;
                (Capacity::Verified(root), capacity_slice(depth)?, [depth; 2])
            } else {
                (
                    self.capacity,
                    self.geometry.input_path_depths,
                    self.geometry.controller_depths,
                )
            };
        Ok(Self {
            capacity,
            delegated_b2: self.delegated_b2,
            effect_contract: self.effect_contract,
            fee: PrivateNovFeePolicyV1 { ..self.fee },
            geometry: NovPaymentVerificationGeometry {
                input_path_depths,
                controller_depths,
                ..self.geometry
            },
        })
    }

    pub fn effect_contract(&self) -> NodeHash {
        self.effect_contract
    }

    pub(crate) fn verifier_fee_policy(&self) -> &PrivateNovFeePolicyV1 {
        &self.fee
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
        self.require_capacity_root(public.anchor_state_root)?;
        Ok((&self.geometry, &self.fee))
    }

    pub(crate) fn bind_execution(
        &self,
        context: BatchContext,
    ) -> Result<BoundPrivateNovPaymentRules> {
        if self.capacity != Capacity::Unresolved {
            self.require_capacity_root(context.parent_state_root)?;
        }
        self.bind_with_capacity(context, self.capacity)
    }

    /// A finality-verified historical header may precede the wallet's current
    /// state. Recompute the tier in the pipeline from that exact parent.
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn bind_certified_replay(
        &self,
        context: BatchContext,
    ) -> Result<BoundPrivateNovPaymentRules> {
        self.bind_with_capacity(
            context,
            if self.adaptive_b2() {
                Capacity::Unresolved
            } else {
                Capacity::Fixed
            },
        )
    }

    fn bind_with_capacity(
        &self,
        context: BatchContext,
        capacity: Capacity,
    ) -> Result<BoundPrivateNovPaymentRules> {
        Ok(BoundPrivateNovPaymentRules {
            delegated_b2: self.delegated_b2,
            capacity,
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
            is_payment_profile(context) && context.effect_contract == self.effect_contract,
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
    delegated_b2: bool,
    capacity: Capacity,
    context: BatchContext,
    fee_digest: NodeHash,
    payer_bytes: u8,
    recipient_bytes: u8,
    input_path_depths: Box<[u16]>,
    outputs: u8,
    controller_depths: [u16; 2],
}

impl BoundPrivateNovPaymentRules {
    pub(crate) fn needs_b2_capacity(&self) -> bool {
        self.capacity == Capacity::Unresolved
    }

    pub(crate) fn bind_b2_capacity(&mut self, root: NodeHash, depth: u16) -> Result<()> {
        ensure!(
            self.needs_b2_capacity() && root == self.context.parent_state_root,
            "unexpected B2 capacity root or duplicate resolution"
        );
        self.input_path_depths = capacity_slice(depth)?.into();
        self.controller_depths = [depth; 2];
        self.capacity = Capacity::Verified(root);
        Ok(())
    }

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

/// Only the controller pages for the signed issuers may be read. No other
/// payment or management operation may share a grant batch.
pub(crate) fn grant_access(
    ctx: &BatchContext,
    rows: &[Vec<u8>],
    limit: usize,
) -> Result<Vec<DeclaredAccess>> {
    let mut access = std::collections::BTreeMap::new();
    for raw in rows {
        let grant = b2::NoteGrant::decode(raw, ctx.chain_id, &ctx.genesis_config_commitment)
            .map_err(anyhow::Error::msg)?;
        let payer = Account::try_from(grant.payer.as_slice()).map_err(anyhow::Error::msg)?;
        for read in super::super::uca_spend_state::account_read_declarations(
            ctx.chain_id,
            &ctx.genesis_config_commitment,
            &payer,
        )? {
            ensure!(
                !read.may_put && !read.may_delete,
                "B2 issuer must be read only"
            );
            access.entry(read.key.clone()).or_insert(read);
        }
        let key = grant.key();
        ensure!(
            access
                .insert(
                    key.clone(),
                    DeclaredAccess {
                        key,
                        may_put: true,
                        may_delete: false
                    }
                )
                .is_none(),
            "duplicate grant"
        );
        ensure!(access.len() <= limit, "B2 grant access budget");
    }
    Ok(access.into_values().collect())
}

fn verify_note_grant(
    input: &OwnedBatchInput,
    verifier: &mut NovPaymentProofSession,
    raw: &[u8],
) -> Result<(StateChange, NodeHash)> {
    let ctx = input.plan().context();
    let domain = &ctx.genesis_config_commitment;
    let grant = b2::NoteGrant::decode(raw, ctx.chain_id, domain).map_err(anyhow::Error::msg)?;
    let payer = Account::try_from(grant.payer.as_slice()).map_err(anyhow::Error::msg)?;
    let record = read_account_authority_with(ctx.chain_id, domain, &payer, |key| input.read(key))?;
    ensure!(
        record.active
            && record.current_spend_epoch == grant.epoch
            && record.management_key_ref
                == novovm_protocol::uca_spend::spend_key_ref_v1(&grant.controller)?,
        "stale or unauthorized B2 issuer"
    );
    let key = grant.key();
    ensure!(input.read(&key)?.is_none(), "B2 delegation already exists");
    let value = verifier.verify_note_grant_signature(&grant, ctx.chain_id, domain)?;
    Ok((
        StateChange::Put {
            key,
            value: value.to_vec(),
        },
        value,
    ))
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

/// Use the same insertion-only checks for issuance and spending.
fn reserve_fresh(taken: &mut BTreeSet<Vec<u8>>, key: &[u8]) -> Result<()> {
    ensure!(
        taken.insert(key.to_vec()),
        "duplicate private NOV state key in batch"
    );
    Ok(())
}

fn require_absent(prior: &[Option<Vec<u8>>]) -> Result<()> {
    ensure!(
        prior.iter().all(Option::is_none),
        "private NOV batch spends an existing identifier or overwrites an output"
    );
    Ok(())
}

#[path = "issued_recovery.rs"]
pub mod issued_recovery;
#[path = "private_allocations.rs"]
pub mod private_allocations;
#[path = "private_economy.rs"]
pub mod private_economy;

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

pub(crate) fn verify_persisted_payment(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    tx: &PrivateNovTransactionV1<'_>,
) -> Result<()> {
    verify_private_nov_persisted_writes(reader, root, &tx.public)?;
    if tx.proof.starts_with(b2::ENVELOPE) {
        let auth = b2::Authorization::decode(tx.proof).map_err(anyhow::Error::msg)?;
        let id = novovm_protocol::uca_spend::spend_key_ref_v1(auth.public_key)?;
        let slot = b2::used_key_slot(tx.public.chain_id, &tx.public.genesis, &id);
        let (marker, _) = read_state_value_with_path(reader, root, &slot)?;
        ensure!(
            marker.as_deref() == Some(&[1][..]),
            "missing B2 one-time key marker"
        );
    }
    Ok(())
}

/// Read the replay exclusion markers and new notes at a recovered poststate.
pub(crate) fn verify_private_nov_persisted_writes(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    public: &PrivateNovPublicInputsV1,
) -> Result<()> {
    let keys = private_nov_state_keys(public)?;
    let values = read_state_values(reader, root, &keys)?;
    ensure!(
        values
            .into_iter()
            .eq(private_nov_state_values(public).map(Some)),
        "recovered private NOV poststate is missing a spent identifier or output"
    );
    Ok(())
}

fn reserve_payment(
    context: &BatchContext,
    payment: &PrivateNovPublicInputsV1,
    taken: &mut BTreeSet<Vec<u8>>,
    access_keys: usize,
) -> Result<Vec<Vec<u8>>> {
    ensure!(
        payment.chain_id == context.chain_id
            && payment.genesis == context.genesis_config_commitment
            && payment.anchor_height == context.parent_height
            && payment.anchor_block_hash == context.parent_block_hash
            && payment.anchor_state_root == context.parent_state_root
            && payment.effect_contract == context.effect_contract,
        "private NOV payment does not match the batch parent and effect contract"
    );
    let keys = private_nov_state_keys(payment)?;
    ensure!(
        keys.len() <= access_keys.saturating_sub(taken.len()),
        "private NOV access budget exceeded"
    );
    for key in &keys {
        reserve_fresh(taken, key)?;
    }
    Ok(keys)
}

/// Read-only wallet/archive diagnostics. Cannot produce a write set, receipt
/// or admission. Execution separately requires the exact captured proof bytes.
pub fn check_private_nov_batch_parent(
    reader: &dyn StateNodeReader,
    context: &BatchContext,
    payments: &[&PrivateNovPublicInputsV1],
    access_keys: usize,
) -> Result<()> {
    ensure!(
        is_payment_profile(context) && !payments.is_empty(),
        "invalid payment profile"
    );
    let mut taken = BTreeSet::new();
    for payment in payments {
        reserve_payment(context, payment, &mut taken, access_keys)?;
    }
    let keys: Vec<_> = taken.into_iter().collect();
    require_absent(&read_state_values(
        reader,
        context.parent_state_root,
        &keys,
    )?)
}

// Shared by the native plan and the isolated storage qualification.
// Callers must reserve the exact keys first. This is not an admission token.
fn payment_changes(
    keys: Vec<Vec<u8>>,
    payment: &PrivateNovPublicInputsV1,
) -> Result<Vec<StateChange>> {
    ensure!(
        keys.len() == payment.nullifiers.len() + payment.outputs.len(),
        "incomplete private payment write set"
    );
    Ok(keys
        .into_iter()
        .zip(private_nov_state_values(payment))
        .map(|(key, value)| StateChange::Put { key, value })
        .collect())
}

/// Ordered state writes for the public half of private payments. Plans are
/// prepared before spending GPU resources on proofs. They certify neither the
/// wallet's authorization nor the derivation of its nullifiers.
pub struct PrivateNovBatchStatePlan {
    batch_commitment: NodeHash,
    payments: Vec<PlannedPayment>,
    writes: Vec<StateChange>,
}

struct PlannedPayment {
    signer_key: Option<NodeHash>,
    // Direct controller and fixed grant proofs can have the same length.
    b2_receipt: Option<(bool, usize)>,
    digest: NodeHash,
    proof_offset: usize,
    inputs: usize,
    outputs: usize,
}

impl PrivateNovBatchStatePlan {
    /// Only the authenticated parent selects the tier. A V17 batch must carry payments.
    pub(crate) fn check_b2_receipt_widths(&self, depth: u16) -> Result<()> {
        ensure!(
            !self.payments.is_empty() || !b2::is_adaptive_depth(depth),
            "standalone B2 authorization is retired"
        );
        let expected = b2::proof_bytes_for_depth(depth).context("invalid B2 capacity")?;
        ensure!(
            self.payments
                .iter()
                .all(|payment| payment.b2_receipt == Some((b2::is_adaptive_depth(depth), expected))),
            "B2 proof width differs from the authenticated parent capacity"
        );
        Ok(())
    }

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
        if b2::NoteGrant::tagged(&transactions[0]) {
            ensure!(
                b2::NoteGrant::WIRE_BYTES <= budget.transaction_bytes
                    && transactions.len() <= budget.body_bytes / b2::NoteGrant::WIRE_BYTES,
                "B2 grant byte budget"
            );
            let declarations = grant_access(&context, &transactions, budget.access_keys)?;
            let batch = BatchPlan::new(context, transactions, declarations, budget)?;
            return Ok((
                Self {
                    batch_commitment: batch.commitment(),
                    payments: Vec::new(),
                    writes: Vec::new(),
                },
                batch,
            ));
        }
        let mut writes = Vec::new();
        let mut taken = BTreeSet::new();
        let mut payments = Vec::with_capacity(transactions.len());
        let mut remaining_body_bytes = budget.body_bytes;
        for raw in &transactions {
            remaining_body_bytes = remaining_body_bytes
                .checked_sub(raw.len())
                .context("private NOV batch exceeds its body byte budget")?;
            let transaction = PrivateNovTransactionV1::decode(raw, budget.transaction_bytes)?;
            let payment = &transaction.public;
            let keys = reserve_payment(&context, payment, &mut taken, budget.access_keys)?;
            let direct = transaction.proof.starts_with(b2::CONTROLLER_ENVELOPE);
            let (signer_key, b2_receipt) = if direct || transaction.proof.starts_with(b2::ENVELOPE)
            {
                let auth =
                    b2::Authorization::decode(transaction.proof).map_err(anyhow::Error::msg)?;
                ensure!(
                    b2::valid_receipt_width(auth.receipt.len()),
                    "invalid B2 proof size"
                );
                let id = novovm_protocol::uca_spend::spend_key_ref_v1(auth.public_key)?;
                // The controller can sign multiple payments. reserve_payment already
                // reserves each input nullifier and output, including within a batch.
                if !direct {
                    ensure!(taken.len() < budget.access_keys, "B2 key budget");
                    let key = b2::used_key_slot(
                        context.chain_id,
                        &context.genesis_config_commitment,
                        &id,
                    );
                    reserve_fresh(&mut taken, &key)?;
                    writes.push(StateChange::Put {
                        key,
                        value: vec![1],
                    });
                }
                (Some(id), Some((direct, auth.receipt.len())))
            } else {
                (None, None)
            };
            payments.push(PlannedPayment {
                signer_key,
                b2_receipt,
                digest: payment.digest()?,
                proof_offset: raw.len() - transaction.proof.len(),
                inputs: payment.nullifiers.len(),
                outputs: payment.outputs.len(),
            });
            writes.extend(payment_changes(keys, payment)?);
        }
        let declarations = writes
            .iter()
            .map(|change| DeclaredAccess {
                key: insert_key(change).to_vec(),
                may_put: true,
                may_delete: false,
            })
            .collect();
        let batch = BatchPlan::new(context, transactions, declarations, budget)?;
        Ok((
            Self {
                batch_commitment: batch.commitment(),
                payments,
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
        rules.require_capacity_root(input.plan().context().parent_state_root)?;
        let fee_digest = rules.fee_digest_for(input.plan().context())?;
        // Detached archive replay independently reconstructs the committed root.
        self.verify_and_stage_with(
            input,
            verifier,
            &rules.geometry,
            fee_digest,
            rules.delegated_b2,
            None,
        )
    }

    pub(crate) fn verify_and_stage_bound(
        self,
        input: OwnedBatchInput,
        verifier: &mut NovPaymentProofSession,
        rules: &BoundPrivateNovPaymentRules,
        runtime: &novovm_exec::AoemExecFacade,
    ) -> Result<ExecutedPrivatePayments> {
        ensure!(
            input.plan().context() == &rules.context && !rules.needs_b2_capacity(),
            "private NOV captured context differs from the bound proof profile"
        );
        self.verify_and_stage_with(
            input,
            verifier,
            &rules.geometry(),
            rules.fee_digest,
            rules.delegated_b2,
            Some(runtime),
        )
    }

    fn verify_and_stage_with(
        self,
        input: OwnedBatchInput,
        verifier: &mut NovPaymentProofSession,
        geometry: &NovPaymentVerificationGeometry<'_>,
        fee_digest: NodeHash,
        delegated_b2: bool,
        runtime: Option<&novovm_exec::AoemExecFacade>,
    ) -> Result<ExecutedPrivatePayments> {
        ensure!(
            input.plan().commitment() == self.batch_commitment,
            "private NOV capture differs from the admitted ordered batch"
        );
        if self.payments.is_empty() {
            ensure!(delegated_b2, "grant requires certified B2 rules");
            ensure!(
                matches!(geometry.input_path_depths, [5] | [b2::MAX_PATH_DEPTH]),
                "standalone B2 authorization is retired"
            );
            let rows = input
                .plan()
                .raw_transactions_if_materialized()
                .context("missing grant body")?;
            ensure!(!rows.is_empty(), "empty grant body");
            let mut changes = Vec::with_capacity(rows.len());
            let mut payment_receipts = Vec::with_capacity(rows.len());
            for raw in rows {
                let (change, receipt) = verify_note_grant(&input, verifier, raw)?;
                changes.push(change);
                payment_receipts.push(receipt);
            }
            return Ok(ExecutedPrivatePayments {
                effects: input.stage_with(&changes, runtime)?,
                payment_receipts,
            });
        }
        ensure!(
            self.payments
                .iter()
                .all(|payment| payment.inputs == geometry.input_path_depths.len()
                    && payment.outputs == usize::from(geometry.outputs)),
            "private NOV payment does not match the authenticated proof profile"
        );
        let keys: Vec<_> = self
            .writes
            .iter()
            .map(|write| insert_key(write).to_vec())
            .collect();
        let prior = input.read_many(&keys)?;
        require_absent(&prior)?;
        let rows = input
            .plan()
            .raw_transactions_if_materialized()
            .context("private NOV capture requires its immutable raw transaction rows")?;
        ensure!(
            rows.len() == self.payments.len()
                && self
                    .payments
                    .iter()
                    .all(|payment| payment.signer_key.is_some() == delegated_b2),
            "payment authorization differs from certified rules"
        );
        if delegated_b2 {
            let depth = geometry.input_path_depths[0];
            verifier.require_b2_depth(depth)?;
            for (payment, raw) in self.payments.iter().zip(rows.iter()) {
                let tx = PrivateNovTransactionV1::decode(raw, raw.len())?;
                ensure!(
                    tx.public.digest()? == payment.digest
                        && Some(verifier.verify_b2_at(&tx, &fee_digest, depth)?)
                            == payment.signer_key,
                    "B2 payment or signer differs"
                );
            }
        } else {
            let proofs = self
                .payments
                .iter()
                .enumerate()
                .map(|(index, payment)| {
                    let raw = rows.get(index).context("private NOV proof row missing")?;
                    let proof = raw
                        .get(payment.proof_offset..)
                        .context("private NOV proof outside the captured transaction")?;
                    Ok((payment.digest, proof))
                })
                .collect::<Result<Vec<_>>>()?;
            verifier.verify_batch(geometry, fee_digest, &proofs)?;
        }
        let effects = input.stage_with(&self.writes, runtime)?;
        Ok(ExecutedPrivatePayments {
            effects,
            payment_receipts: self
                .payments
                .into_iter()
                .map(|payment| payment.digest)
                .collect(),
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

pub(crate) fn require_new_b2_grant(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    intent: &AssetSpendIntentV3,
    note: &NodeHash,
    one_time: &NodeHash,
    salt: &NodeHash,
) -> Result<()> {
    let key = b2::grant_key(intent, note, one_time, salt).map_err(anyhow::Error::msg)?;
    let used = b2::used_key_slot(intent.chain_id, &intent.genesis, one_time);
    let values = read_state_values(reader, root, &[key, used])?;
    ensure!(
        matches!(values.as_slice(), [None, None]),
        "B2 grant already exists or delegated key spent"
    );
    Ok(())
}

pub(crate) fn read_b2_grant(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    intent: &AssetSpendIntentV3,
    note: &NodeHash,
    one_time: &NodeHash,
    salt: &NodeHash,
    depth: u16,
) -> Result<Vec<Option<NovWalletPathBranch>>> {
    let key = b2::grant_key(intent, note, one_time, salt).map_err(anyhow::Error::msg)?;
    let (value, path) = read_state_value_with_path(reader, root, &key)?;
    ensure!(
        value.as_deref() == Some(b2::grant_value(intent, &key).as_slice()),
        "missing or unauthorized B2 grant"
    );
    let used = b2::used_key_slot(intent.chain_id, &intent.genesis, one_time);
    ensure!(
        read_state_value_with_path(reader, root, &used)?.0.is_none(),
        "B2 key already spent"
    );
    pad_proof_path(path, depth)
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
    fn b2_receipt_width_must_match_the_parent_tier_for_every_payment() -> Result<()> {
        let mut plan = PrivateNovBatchStatePlan {
            batch_commitment: [0; 32],
            payments: Vec::new(),
            writes: Vec::new(),
        };
        assert!(plan.check_b2_receipt_widths(16).is_err());
        for depth in [16, 32] {
            let width = b2::proof_bytes_for_depth(depth).unwrap();
            assert!(b2::valid_receipt_width(width));
            plan.payments.push(PlannedPayment {
                signer_key: Some([1; 32]),
                b2_receipt: Some((true, width)),
                digest: [0; 32],
                proof_offset: 0,
                inputs: 1,
                outputs: 3,
            });
            if depth == 16 {
                plan.check_b2_receipt_widths(16)?;
                assert!(plan.check_b2_receipt_widths(8).is_err());
                plan.payments[0].b2_receipt = Some((false, width));
                assert!(plan.check_b2_receipt_widths(16).is_err());
                plan.payments[0].b2_receipt = Some((true, width));
                assert!(plan.check_b2_receipt_widths(32).is_err());
            }
        }
        assert!(plan.check_b2_receipt_widths(16).is_err());
        assert!(plan.check_b2_receipt_widths(32).is_err());
        Ok(())
    }

    #[test]
    fn genesis3_payment_profile_requires_three_uca32_roles() -> Result<()> {
        use crate::native_pipeline::{
            business::direct_nov_fee::{ProportionalFeeV3, SplitRemainderV2},
            pipeline::test_fee_policy,
        };
        let mut policy = test_fee_policy();
        policy.policy_version = 3;
        policy.reserve_share_bps = 0;
        policy.fee_share_bps = 0;
        policy.risk_buffer_share_bps = 0;
        policy.min_risk_buffer_nov = 0;
        policy.clearing_enabled = false;
        policy.redeem_paused = true;
        policy.amount_fee_v3 = Some(ProportionalFeeV3 {
            minimum_fee_units: 0,
            maximum_fee_units: u64::MAX.into(),
            rate_bps: 10,
            rounding: FeeRoundingV2::Ceil,
            service_share_bps: 6234,
            network_share_bps: 3766,
            split_remainder: SplitRemainderV2::Service,
        });
        let rules = |vault, payer_bytes, recipient_bytes| {
            PrivateNovPaymentRules::new(
                &policy,
                &vault,
                NovPaymentVerificationGeometry {
                    payer_bytes,
                    recipient_bytes,
                    input_path_depths: &[6],
                    outputs: 3,
                    controller_depths: [6, 6],
                },
            )
        };
        let vault = AccountId::Bytes32([3; 32]);
        rules(vault, 32, 32)?;
        assert!(rules(vault, 20, 32).is_err());
        assert!(rules(vault, 32, 20).is_err());
        assert!(rules(AccountId::Bytes20([3; 20]), 32, 32).is_err());
        assert!(rules(AccountId::Bytes32([0; 32]), 32, 32).is_err());
        Ok(())
    }

    #[test]
    fn fresh_b2_grant_requires_both_absences_at_one_authenticated_root() -> Result<()> {
        let intent = AssetSpendIntentV3 {
            authority: AssetSpendAuthorityV3::Controller,
            chain_id: 97,
            genesis: [1; 32],
            payer: vec![2; 32],
            authorization_epoch: 1,
            spend_key_ref: [3; 32],
            recipient: vec![4; 32],
            asset: novovm_protocol::uca_spend::NATIVE_NOV_ASSET,
            amount: 1,
            max_fee: 1,
            nonce: 0,
            not_before_height: 1,
            expires_at_height: 2,
            authority_update: None,
            recipient_creation: None,
        };
        let check = |nodes: &Nodes, root| {
            require_new_b2_grant(nodes, root, &intent, &[5; 32], &[6; 32], &[7; 32])
        };
        let key = b2::grant_key(&intent, &[5; 32], &[6; 32], &[7; 32]).unwrap();
        let used = b2::used_key_slot(intent.chain_id, &intent.genesis, &[6; 32]);
        for (slot, fresh) in [(key, false), (used, false), (vec![8], true)] {
            let changes = [StateChange::Put {
                key: slot,
                value: vec![1],
            }];
            let update = stage_state_update(&Nodes(None), empty_root(), &changes)?;
            let root = update.root();
            assert!(check(&Nodes(None), root).is_err());
            assert_eq!(check(&Nodes(Some(update)), root).is_ok(), fresh);
        }
        Ok(())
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
                // An undersized profile must never silently truncate an authenticated branch.
                let (_, short) = read_state_value_with_path(&nodes, root, &key)?;
                assert!(pad_proof_path(short, 1).is_err());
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
