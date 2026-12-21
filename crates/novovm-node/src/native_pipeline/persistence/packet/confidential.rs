//! Content and replay records for verified, staged NOV spends.
use super::*;
use crate::native_pipeline::business::nov_privacy::{SpendReceipt, StagedSpends};
use novovm_exec::resident::classic_privacy::{
    VerifiedTransaction, MAX_BATCH_TRANSACTIONS, MAX_TRANSACTION_BYTES,
};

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
        Ok(StoredCandidate::load_records(
            candidate_id,
            budget,
            read_batch,
            CandidateKind::ConfidentialHistory,
        )?
        .map(Self))
    }

    /// Compare a fresh replay's metadata after both archives checked their records.
    pub fn matches(&self, replayed: &StagedConfidentialArchive) -> bool {
        replayed.0.matches(&self.0)
    }

    /// Bind fresh proof verification and staging to the exact recovered packet.
    /// The packet comparison covers the parent, ordered body, receipts and effects.
    pub fn checked_replay<'a>(
        &'a self,
        replayed: &'a StagedSpends,
        budget: PacketBudget,
    ) -> Result<ReplayedConfidentialArchive<'a>> {
        let packet = StagedConfidentialArchive::from_verified_stage(replayed, budget)?;
        ensure!(
            self.matches(&packet),
            "verified confidential replay differs from the recovered archive"
        );
        ensure!(
            replayed.receipts().len() == replayed.transactions().len(),
            "verified confidential replay has inconsistent receipt and transaction counts"
        );
        Ok(ReplayedConfidentialArchive {
            replayed,
            recovered: self,
        })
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

/// Output source evidence from a matched, nonvoting replay. Finality requires
/// separate certification by the chain.
pub struct ReplayedConfidentialArchive<'a> {
    recovered: &'a RecoveredConfidentialArchive,
    replayed: &'a StagedSpends,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayedConfidentialOutput {
    /// Only the independently authenticated grant body can supply this
    /// account. Never infer it from a transaction destination or wallet hint.
    /// Local proof input only; not part of a submitted transaction.
    pub(crate) issuance_account: Option<NodeHash>,
    pub output_index: u64,
    pub transaction_hash: NodeHash,
    pub transaction_public_key: [u8; 32],
    pub output_ordinal: u8,
    pub public_key: [u8; 32],
    pub commitment: [u8; 32],
    pub encrypted_amount: [u8; 8],
    pub view_tag: u8,
}

impl ReplayedConfidentialArchive<'_> {
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn check_indexed_header(&self, bytes: &[u8], digest: NodeHash) -> Result<()> {
        crate::native_pipeline::consensus::statement::finalized_header::indexed_candidate(
            bytes,
            digest,
            |_, _| Ok(Some(&self.recovered.0)),
        )?;
        Ok(())
    }

    pub(crate) fn source_context(&self) -> &BatchContext {
        self.recovered.context()
    }

    pub fn output_origin(&self, output_index: u64) -> Result<ReplayedConfidentialOutput> {
        let (range, receipt, transaction) = self
            .replayed
            .receipts()
            .iter()
            .zip(self.replayed.transactions())
            .find_map(|(receipt, transaction)| {
                let range = receipt.output_indices();
                range
                    .contains(&output_index)
                    .then_some((range, receipt, transaction))
            })
            .context("confidential output index is outside the replayed archive")?;
        project_output_origin(output_index, range, receipt, transaction)
    }

    /// Reuse this matched replay for all requested public positions. The
    /// caller compares the projected records with its captured parent state.
    /// Earlier replay evidence still needs independent ancestry certification.
    pub(crate) fn output_origins_for_parent(
        &self,
        context: &BatchContext,
        indices: &BTreeSet<u64>,
    ) -> Result<Vec<ReplayedConfidentialOutput>> {
        let source = self.source_context();
        let end_version = source
            .parent_state_version
            .checked_add(u64::try_from(self.replayed.transactions().len())?)
            .context("replayed confidential source state version exhausted")?;
        ensure!(
            source.chain_id == context.chain_id
                && source.genesis_config_commitment == context.genesis_config_commitment
                && source.height <= context.parent_height
                && end_version <= context.parent_state_version,
            "replayed confidential source is outside the spend parent history"
        );
        if source.height == context.parent_height {
            ensure!(
                self.replayed.effects().update().root() == context.parent_state_root
                    && self.replayed.receipt_batch_commitment() == context.parent_receipt_root
                    && end_version == context.parent_state_version,
                "replayed confidential source differs from the spend parent frontier"
            );
        }
        let mut origins = Vec::new();
        for (receipt, transaction) in self
            .replayed
            .receipts()
            .iter()
            .zip(self.replayed.transactions())
        {
            let range = receipt.output_indices();
            for &index in indices.range(range.clone()) {
                origins.push(project_output_origin(
                    index,
                    range.clone(),
                    receipt,
                    transaction,
                )?);
            }
        }
        Ok(origins)
    }
}

fn project_output_origin(
    output_index: u64,
    range: std::ops::Range<u64>,
    receipt: &SpendReceipt,
    transaction: &VerifiedTransaction,
) -> Result<ReplayedConfidentialOutput> {
    let transaction_hash = transaction.transaction_hash();
    ensure!(
        range.contains(&output_index)
            && transaction_hash == receipt.transaction_hash()
            && u64::try_from(transaction.outputs().len())? == range.end - range.start,
        "confidential receipt differs from the verified transaction"
    );
    let output_ordinal = u8::try_from(output_index - range.start)?;
    let output = transaction
        .outputs()
        .get(usize::from(output_ordinal))
        .context("verified confidential output is absent")?;
    Ok(ReplayedConfidentialOutput {
        issuance_account: None,
        output_index,
        transaction_hash,
        transaction_public_key: transaction.transaction_public_key()?,
        output_ordinal,
        public_key: output.public_key,
        commitment: output.commitment,
        encrypted_amount: output.encrypted_amount,
        view_tag: output.view_tag,
    })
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
