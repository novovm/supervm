//! Content and replay records for verified, staged NOV spends.
use super::*;
use crate::native_pipeline::business::nov_privacy::{SpendReceipt, StagedSpends};
use novovm_exec::resident::classic_privacy::{MAX_BATCH_TRANSACTIONS, MAX_TRANSACTION_BYTES};

/// Uses the native candidate record format but has no consensus or publication
/// capability. Fee settlement must complete before preparing a voting candidate.
pub struct StagedConfidentialArchive(PreparedCandidate);

impl StagedConfidentialArchive {
    pub fn from_verified_stage(batch: &StagedSpends, budget: PacketBudget) -> Result<Self> {
        let effects = batch.effects();
        ensure!(
            nov_privacy::is_spend_profile(effects.context())
                && effects.update().parent_root() == effects.context().parent_state_root,
            "confidential stage does not match its parent or business profile"
        );
        let receipts = batch
            .receipts()
            .iter()
            .map(|receipt| receipt.encode().to_vec())
            .collect::<Vec<_>>();
        prepare_with_spend(
            effects.plan(),
            effects.update().root(),
            &receipts,
            effects.update().nodes(),
            batch.receipt_batch_commitment(),
            batch.staged_statement_commitment(),
            budget,
            None,
        )
        .map(Self)
    }

    pub fn candidate_id(&self) -> NodeHash {
        self.0.candidate_id()
    }

    pub fn records(&self) -> &BTreeMap<Vec<u8>, Vec<u8>> {
        self.0.records()
    }
}

/// Cold, content-checked stage. The certified candidate loader rejects this
/// document kind, and this value cannot supply a publication or voting handle.
pub struct RecoveredConfidentialArchive(StoredCandidate);

impl RecoveredConfidentialArchive {
    pub fn load(
        candidate_id: NodeHash,
        budget: PacketBudget,
        read_batch: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
    ) -> Result<Option<Self>> {
        Ok(StoredCandidate::load_records(candidate_id, budget, read_batch, true)?.map(Self))
    }

    /// Compare a fresh replay's metadata after both archives checked their records.
    pub fn matches(&self, replayed: &StagedConfidentialArchive) -> bool {
        replayed.0.matches(&self.0)
    }

    pub fn context(&self) -> &BatchContext {
        self.0.context()
    }

    pub fn raw_transactions(&self) -> &[Vec<u8>] {
        self.0.raw_transactions()
    }

    pub fn receipt(&self, index: usize) -> Result<SpendReceipt> {
        let receipt = self
            .0
            .receipt_bytes()
            .get(index)
            .context("confidential receipt index out of bounds")?;
        SpendReceipt::decode(receipt)
    }
}

// Recovery checks framing, order and commitments. Matching the exact raw spend
// to its execution still requires replay through the original verifier.
pub(super) fn validate_receipts(plan: &BatchPlan, receipts: &[Vec<u8>]) -> Result<()> {
    ensure!(
        (1..=MAX_BATCH_TRANSACTIONS).contains(&receipts.len())
            && receipts.len() == plan.transaction_count(),
        "confidential candidate receipt/body count mismatch"
    );
    let mut hashes = BTreeSet::new();
    let mut next = None;
    for (index, bytes) in receipts.iter().enumerate() {
        ensure!(
            (1..=MAX_TRANSACTION_BYTES).contains(&plan.canonical_transaction(index)?.len()),
            "confidential candidate transaction exceeds bounds"
        );
        let receipt = SpendReceipt::decode(bytes)?;
        let range = receipt.output_indices();
        ensure!(
            next.is_none_or(|end| end == range.start),
            "confidential candidate receipt ranges are not contiguous"
        );
        ensure!(
            hashes.insert(receipt.transaction_hash()),
            "confidential candidate receipt repeats a transaction"
        );
        next = Some(range.end);
    }
    Ok(())
}
