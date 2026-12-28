//! Native candidate records for an independently verified private payment batch.
use super::*;
use crate::native_pipeline::{
    business::nov_privacy::note_state::{
        ExecutedPrivatePayments, PrivateNovBatchStatePlan, PrivateNovPaymentRules,
    },
    state::{frontier::CaptureBudget, tree::StateNodeReader},
};
use novovm_exec::nov_payment_proof::NovPaymentProofSession;
use novovm_protocol::{private_nov::PrivateNovTransactionV1, private_nov_b2::NoteGrant};

/// Prepared proof-verified records. This archive grants no voting or finality
/// capability and can be persisted through the store's existing atomic write.
pub struct StagedPrivatePaymentArchive(PreparedCandidate);

impl PreparedCandidate {
    pub(in crate::native_pipeline) fn from_private_payment_executed(
        batch: &ExecutedPrivatePayments,
        budget: PacketBudget,
    ) -> Result<Self> {
        let (effects, payments) = batch.parts();
        ensure!(
            note_state::is_payment_profile(effects.context())
                && effects.update().parent_root() == effects.context().parent_state_root,
            "private payment effects differ from the pinned parent or profile"
        );
        let receipts: Vec<_> = payments.iter().map(|payment| payment.to_vec()).collect();
        let root = effects.update().root();
        let receipt_commitment = receipt_hash(effects.context().receipt_codec, &receipts);
        prepare_with_spend(
            effects.plan(),
            root,
            &receipts,
            effects.update().nodes(),
            receipt_commitment,
            statement_hash(effects.plan_commitment(), root, receipt_commitment),
            budget,
            None,
        )
    }
}

impl StagedPrivatePaymentArchive {
    pub fn from_executed(batch: &ExecutedPrivatePayments, budget: PacketBudget) -> Result<Self> {
        PreparedCandidate::from_private_payment_executed(batch, budget).map(Self)
    }

    pub fn candidate_id(&self) -> NodeHash {
        self.0.candidate_id()
    }

    pub(in crate::native_pipeline::persistence) fn packet(&self) -> &PreparedCandidate {
        &self.0
    }
}

/// Content-checked archive. A fresh replay is required to establish that the
/// stored proof, receipt and state transition are valid.
pub struct RecoveredPrivatePaymentArchive(StoredCandidate);

#[cfg(feature = "iroh-transport")]
impl StoredCandidate {
    /// A journal locator pins the immutable document, but does not say which
    /// business produced it. Decode once, without retrying a failed payment
    /// as an ordinary candidate or admitting staged confidential history.
    pub(in crate::native_pipeline::persistence) fn load_journaled(
        id: NodeHash,
        document_digest: NodeHash,
        budget: PacketBudget,
        read: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
        archive: &dyn StateNodeReader,
    ) -> Result<Option<Self>> {
        let Some(stored) = Self::load_checked_records(id, budget, read, |kind, digest| {
            digest == document_digest
                && matches!(
                    kind,
                    CandidateKind::Consensus | CandidateKind::PrivatePayment
                )
        })?
        else {
            return Ok(None);
        };
        if note_state::is_payment_profile(stored.context()) {
            let payment = RecoveredPrivatePaymentArchive(stored);
            payment.verify_persisted_writes(archive, budget)?;
            return Ok(Some(payment.into_stored()));
        }
        Ok(Some(stored))
    }
}

impl RecoveredPrivatePaymentArchive {
    #[cfg(feature = "iroh-transport")]
    pub(in crate::native_pipeline::persistence) fn into_stored(self) -> StoredCandidate {
        self.0
    }

    pub(in crate::native_pipeline::persistence) fn load(
        candidate_id: NodeHash,
        budget: PacketBudget,
        read_batch: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
    ) -> Result<Option<Self>> {
        Ok(StoredCandidate::load_records(
            candidate_id,
            budget,
            read_batch,
            CandidateKind::PrivatePayment,
        )?
        .map(Self))
    }

    pub fn context(&self) -> &BatchContext {
        self.0.context()
    }

    pub fn state_root(&self) -> NodeHash {
        self.0.state_root()
    }

    pub fn receipt_commitment(&self) -> NodeHash {
        self.0.receipt_batch_commitment()
    }

    pub fn receipt(&self, index: usize) -> Option<NodeHash> {
        self.0
            .receipt_bytes()
            .get(index)?
            .as_slice()
            .try_into()
            .ok()
    }

    /// Read the proof and ordered encrypted outputs from the stored body.
    /// Wallets still require replay and a certified header for chain inclusion.
    pub fn payment(
        &self,
        index: usize,
        max_transaction_bytes: usize,
    ) -> Result<Option<PrivateNovTransactionV1<'_>>> {
        self.0
            .raw_transactions()
            .get(index)
            .map(|raw| PrivateNovTransactionV1::decode(raw, max_transaction_bytes))
            .transpose()
            .map_err(Into::into)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn bind_certified_header(
        &self,
        header: &crate::native_pipeline::consensus::statement::finalized_header::VerifiedHeader,
    ) -> Result<()> {
        header.check_recovered_candidate(&self.0)
    }

    /// Check that the actual reopened database can serve the writes which make
    /// each payment non-replayable. The cached parent is not used for this read.
    pub(crate) fn verify_persisted_writes(
        &self,
        archive: &dyn StateNodeReader,
        budget: PacketBudget,
    ) -> Result<()> {
        for raw in self.0.raw_transactions() {
            if NoteGrant::tagged(raw) {
                let ctx = self.context();
                ensure!(raw.len() <= budget.max_transaction_bytes, "oversized grant");
                let grant = NoteGrant::decode(raw, ctx.chain_id, &ctx.genesis_config_commitment)
                    .map_err(anyhow::Error::msg)?;
                let value = grant
                    .issuer_message(ctx.chain_id, &ctx.genesis_config_commitment)
                    .map_err(anyhow::Error::msg)?;
                let (stored, _) = crate::native_pipeline::state::tree::read_state_value_with_path(
                    archive,
                    self.state_root(),
                    &grant.key(),
                )?;
                ensure!(
                    stored.as_deref() == Some(value.as_slice()),
                    "missing persisted B2 grant"
                );
                continue;
            }
            let payment = PrivateNovTransactionV1::decode(raw, budget.max_transaction_bytes)?;
            note_state::verify_persisted_payment(archive, self.state_root(), &payment)?;
        }
        Ok(())
    }

    /// Execute from independently authenticated parent nodes using the same
    /// native proof and atomic note write path as first execution.
    pub fn verify_replay(
        &self,
        parent: &dyn StateNodeReader,
        verifier: &mut NovPaymentProofSession,
        rules: &PrivateNovPaymentRules<'_>,
        packet_budget: PacketBudget,
        capture_budget: CaptureBudget,
    ) -> Result<()> {
        let (payments, plan) = PrivateNovBatchStatePlan::new(
            *self.context(),
            self.0.raw_transactions().to_vec(),
            packet_budget.plan(),
        )?;
        ensure!(
            plan.commitment() == self.0.plan_commitment(),
            "private payment replay has a different ordered plan"
        );
        let rules = rules.for_parent(
            &mut Default::default(),
            parent,
            self.context().parent_state_root,
            packet_budget.max_bytes,
        )?;
        let input = plan.capture(parent, capture_budget)?;
        let executed = payments.verify_and_stage(input, verifier, &rules)?;
        let replay = StagedPrivatePaymentArchive::from_executed(&executed, packet_budget)?;
        ensure!(
            replay.0.matches(&self.0),
            "private payment replay differs from the stored receipts or state"
        );
        Ok(())
    }
}

pub(super) fn validate_receipts(
    plan: &BatchPlan,
    receipts: &[Vec<u8>],
    budget: PacketBudget,
) -> Result<()> {
    ensure!(
        receipts.len() == plan.transaction_count(),
        "private payment batch receipt count mismatch"
    );
    for (index, receipt) in receipts.iter().enumerate() {
        let raw = plan.canonical_transaction(index)?;
        if NoteGrant::tagged(raw.as_ref()) {
            let ctx = plan.context();
            ensure!(
                raw.as_ref().len() <= budget.max_transaction_bytes,
                "oversized grant"
            );
            let grant =
                NoteGrant::decode(raw.as_ref(), ctx.chain_id, &ctx.genesis_config_commitment)
                    .map_err(anyhow::Error::msg)?;
            let value = grant
                .issuer_message(ctx.chain_id, &ctx.genesis_config_commitment)
                .map_err(anyhow::Error::msg)?;
            ensure!(receipt.as_slice() == value, "B2 grant receipt mismatch");
            continue;
        }
        let payment = PrivateNovTransactionV1::decode(raw.as_ref(), budget.max_transaction_bytes)?;
        ensure!(
            receipt.as_slice() == payment.public.digest()?,
            "private payment receipt does not match the ordered body"
        );
    }
    Ok(())
}
