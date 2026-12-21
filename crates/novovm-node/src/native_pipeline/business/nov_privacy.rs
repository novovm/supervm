//! Resolve and verify confidential NOV spends against the original parent's
//! immutable state. The native candidate owner authenticates the parent and
//! supplies the fees authorized by its active business policy.

use crate::native_pipeline::execution::plan::{
    encode_ordered_receipts, executed_statement_bytes, BatchContext, BatchPlan, BoundBatchCapture,
    OwnedBatchInput, PlanBudget, UnpublishedBatchEffects,
};
use crate::native_pipeline::state::{
    frontier::{BulkCapture, CaptureBudget, CaptureStep, DeclaredAccess, StateReadSeed},
    tree::{NodeHash, StateChange, StateNodeReader},
};
use anyhow::{bail, ensure, Context, Result};
use novovm_exec::resident::classic_privacy::{
    PublicOutput, PublicTransaction, RingMember, SpendLocations, TrustedRing, VerificationContext,
    VerifiedTransaction, MAX_BATCH_TRANSACTIONS, MAX_INPUTS, MAX_OUTPUTS, MAX_TRANSACTION_BYTES,
    RING_SIZE,
};
use novovm_exec::AoemExecFacade;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "iroh-transport")]
mod custody;
#[cfg(feature = "iroh-transport")]
pub use custody::{ClassicOneTimeSignature, LocalSpendReview};
pub(crate) mod income_checkpoint;
pub mod note_state;
mod sealed_fee;
pub use sealed_fee::{
    CapturedFeeSealedSpends, FeeSealedSpend, FeeSealedSpendPlan, ResolvedFeeSealedSpend,
    ResolvedFeeSealedSpendWithOrigins, RingOriginStatementV1, VerifiedFeeSealedOriginBatch,
    VerifiedFeeSealedSpendWithOrigins,
};

const SPEND_DOMAIN: &[u8] = b"novovm/native-nov/confidential-spend/v1\0";
const OUTPUT_KEY: &[u8] = b"novovm/native-nov/confidential-output/v1\0";
const SPENT_KEY: &[u8] = b"novovm/native-nov/confidential-spent/v1\0";
const NEXT_OUTPUT_KEY: &[u8] = b"novovm/native-nov/confidential-next-output/v1\0";
const SPEND_PROGRAM: &[u8] = b"novovm/native-nov/confidential-spend-program/v1\0";
const RECEIPT_CODEC: &[u8] = b"novovm/native-nov/confidential-spend-receipt/v1\0";
const RECEIPT_BYTES: usize = 32 + 8 + 1;

pub fn program_id() -> NodeHash {
    Sha256::digest(SPEND_PROGRAM).into()
}

pub(crate) fn is_spend_profile(context: &BatchContext) -> bool {
    context.business_program == program_id() && context.receipt_codec == receipt_codec()
}

pub fn receipt_codec() -> NodeHash {
    Sha256::digest(RECEIPT_CODEC).into()
}

/// A staged receipt binds the proof-verified transaction and its output range.
/// Finality is established by the original-chain statement and certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpendReceipt {
    transaction_hash: NodeHash,
    first_output: u64,
    output_count: u8,
}

impl SpendReceipt {
    fn new(transaction_hash: NodeHash, first_output: u64, output_count: usize) -> Result<Self> {
        ensure!(
            (2..=MAX_OUTPUTS).contains(&output_count),
            "invalid confidential NOV receipt output count"
        );
        let output_count = u8::try_from(output_count)?;
        ensure!(
            first_output.checked_add(u64::from(output_count)).is_some(),
            "confidential NOV receipt output range overflows"
        );
        Ok(Self {
            transaction_hash,
            first_output,
            output_count,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let bytes: &[u8; RECEIPT_BYTES] = bytes
            .try_into()
            .context("invalid confidential NOV receipt length")?;
        let (hash, range) = bytes
            .split_first_chunk::<32>()
            .context("missing confidential NOV receipt transaction")?;
        let (first, count) = range
            .split_first_chunk::<8>()
            .context("missing confidential NOV receipt output range")?;
        Self::new(*hash, u64::from_be_bytes(*first), usize::from(count[0]))
    }

    pub fn encode(&self) -> [u8; RECEIPT_BYTES] {
        let mut bytes = [0; RECEIPT_BYTES];
        bytes[..32].copy_from_slice(&self.transaction_hash);
        bytes[32..40].copy_from_slice(&self.first_output.to_be_bytes());
        bytes[40] = self.output_count;
        bytes
    }

    pub fn transaction_hash(&self) -> NodeHash {
        self.transaction_hash
    }

    pub fn output_indices(&self) -> std::ops::Range<u64> {
        self.first_output..self.first_output + u64::from(self.output_count)
    }
}

/// Hints for locating parent inputs. AOEM checks the indices against the signed
/// transaction, and the host checks the images against AOEM's verified results.
pub struct SpendInputHint {
    pub output_indices: [u64; RING_SIZE],
    pub key_image: NodeHash,
}

pub struct SpendCandidate {
    pub signed_transaction: Vec<u8>,
    pub inputs: Vec<SpendInputHint>,
    /// Bounds state capture. The proof must confirm this exact count.
    pub output_count: usize,
}

impl SpendCandidate {
    fn from_inspected(signed_transaction: Vec<u8>, item: SpendLocations) -> Self {
        Self {
            signed_transaction,
            inputs: item
                .inputs
                .into_iter()
                .map(|input| SpendInputHint {
                    output_indices: input.output_indices,
                    key_image: input.key_image,
                })
                .collect(),
            output_count: item.output_count,
        }
    }
}

/// Chain-stable transaction domain. Bind genesis, not an individual block, so
/// a valid transaction can be proposed after a round or height has advanced.
pub fn spend_domain(chain_id: u64, genesis_config_commitment: NodeHash) -> NodeHash {
    let mut digest = Sha256::new();
    digest.update(SPEND_DOMAIN);
    digest.update(chain_id.to_be_bytes());
    digest.update(genesis_config_commitment);
    digest.finalize().into()
}

fn output_key(domain: &NodeHash, index: u64) -> Vec<u8> {
    [OUTPUT_KEY, domain.as_slice(), &index.to_be_bytes()].concat()
}

fn spent_key(domain: &NodeHash, image: &NodeHash) -> Vec<u8> {
    [SPENT_KEY, domain.as_slice(), image.as_slice()].concat()
}

fn next_output_key(domain: &NodeHash) -> Vec<u8> {
    [NEXT_OUTPUT_KEY, domain.as_slice()].concat()
}

fn read_next_output(bytes: Option<&[u8]>) -> Result<u64> {
    let bytes = bytes.context("confidential NOV output index is not initialized")?;
    Ok(u64::from_be_bytes(
        bytes
            .try_into()
            .context("invalid confidential NOV output index")?,
    ))
}

/// A plan can only read state needed to verify its exact ordered transactions.
pub struct SpendPlan {
    context: BatchContext,
    budget: PlanBudget,
    domain: NodeHash,
    candidates: Vec<SpendCandidate>,
    reads: BTreeSet<Vec<u8>>,
    images: BTreeSet<NodeHash>,
    output_count: usize,
}

impl SpendPlan {
    /// Take the original wallet wire bytes and derive all parent-state lookups
    /// through the same AOEM parser used for complete proof verification.
    pub fn from_signed_transactions(
        runtime: &AoemExecFacade,
        context: BatchContext,
        transactions: Vec<Vec<u8>>,
        budget: PlanBudget,
    ) -> Result<Self> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len())
                && transactions.len() <= budget.transactions,
            "confidential NOV batch count is outside the verification bounds"
        );
        let mut body_bytes = 0usize;
        for bytes in &transactions {
            ensure!(
                (1..=MAX_TRANSACTION_BYTES).contains(&bytes.len())
                    && bytes.len() <= budget.transaction_bytes,
                "confidential NOV transaction size is outside the verification bounds"
            );
            body_bytes = body_bytes
                .checked_add(bytes.len())
                .context("confidential NOV body size overflow")?;
            ensure!(
                body_bytes <= budget.body_bytes,
                "confidential NOV body budget exceeded"
            );
        }
        let domain = spend_domain(context.chain_id, context.genesis_config_commitment);
        let locations = runtime.inspect_classic_spend_locations(&transactions, domain)?;
        let candidates = transactions
            .into_iter()
            .zip(locations)
            .map(|(bytes, locations)| SpendCandidate::from_inspected(bytes, locations))
            .collect();
        Self::new(context, candidates, budget)
    }

    pub fn new(
        context: BatchContext,
        candidates: Vec<SpendCandidate>,
        budget: PlanBudget,
    ) -> Result<Self> {
        ensure!(
            is_spend_profile(&context),
            "confidential NOV spend program or receipt codec differs from the batch context"
        );
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&candidates.len())
                && candidates.len() <= budget.transactions,
            "confidential NOV batch count is outside the verification bounds"
        );
        let domain = spend_domain(context.chain_id, context.genesis_config_commitment);
        let mut read_keys = BTreeSet::new();
        let mut images = BTreeSet::new();
        let mut body_bytes = 0usize;
        let mut output_count = 0usize;
        for candidate in &candidates {
            ensure!(
                (1..=MAX_TRANSACTION_BYTES).contains(&candidate.signed_transaction.len())
                    && candidate.signed_transaction.len() <= budget.transaction_bytes
                    && (1..=MAX_INPUTS).contains(&candidate.inputs.len()),
                "confidential NOV transaction size or input count is outside the verification bounds"
            );
            ensure!(
                (2..=MAX_OUTPUTS).contains(&candidate.output_count),
                "invalid confidential NOV output count"
            );
            output_count += candidate.output_count;
            body_bytes = body_bytes
                .checked_add(candidate.signed_transaction.len())
                .context("confidential NOV body size overflow")?;
            ensure!(
                body_bytes <= budget.body_bytes,
                "confidential NOV body budget exceeded"
            );
            for input in &candidate.inputs {
                ensure!(
                    input
                        .output_indices
                        .windows(2)
                        .all(|pair| pair[0] < pair[1]),
                    "confidential NOV ring output indices must strictly increase"
                );
                ensure!(
                    images.insert(input.key_image),
                    "duplicate confidential NOV key image"
                );
                read_keys.extend(
                    input
                        .output_indices
                        .iter()
                        .map(|&index| output_key(&domain, index)),
                );
                ensure!(
                    read_keys.len() + images.len() + output_count < budget.access_keys,
                    "confidential NOV read budget exceeded"
                );
            }
        }
        Ok(Self {
            context,
            budget,
            domain,
            candidates,
            reads: read_keys,
            images,
            output_count,
        })
    }

    pub fn capture(
        self,
        source: &dyn StateNodeReader,
        budget: CaptureBudget,
    ) -> Result<CapturedSpends> {
        let mut capture = self.begin_capture(budget)?;
        loop {
            match capture.advance(usize::MAX)? {
                CaptureStep::More => {}
                CaptureStep::NeedRead => {
                    let hashes = capture
                        .next_request()?
                        .context("missing spend capture request")?;
                    let values = hashes
                        .iter()
                        .map(|hash| source.read_node(hash))
                        .collect::<Result<_>>()?;
                    capture.accept(values)?;
                }
                CaptureStep::Complete => return capture.finish(),
            }
        }
    }

    /// Start with the output cursor, then request the remaining paths from the
    /// same parent using the same I/O and resource budget.
    pub fn begin_capture(self, budget: CaptureBudget) -> Result<SpendCapture> {
        let cursor = BulkCapture::new(
            self.context.parent_state_root,
            &[DeclaredAccess {
                key: next_output_key(&self.domain),
                may_put: true,
                may_delete: false,
            }],
            budget,
        )?;
        Ok(SpendCapture {
            phase: Some(SpendCapturePhase::Cursor(self, cursor)),
        })
    }

    fn bind(self, first_output: u64) -> Result<(BatchPlan, SpendLayout)> {
        let end_output = first_output
            .checked_add(self.output_count as u64)
            .context("confidential NOV output index exhausted")?;
        ensure!(
            self.candidates
                .iter()
                .flat_map(|candidate| &candidate.inputs)
                .all(|hint| hint.output_indices[RING_SIZE - 1] < first_output),
            "confidential NOV ring index is outside the parent output range"
        );
        let writes = self
            .images
            .iter()
            .map(|image| spent_key(&self.domain, image))
            .chain((first_output..end_output).map(|index| output_key(&self.domain, index)))
            .chain(std::iter::once(next_output_key(&self.domain)));
        let declarations = self
            .reads
            .into_iter()
            .map(|key| DeclaredAccess {
                key,
                may_put: false,
                may_delete: false,
            })
            .chain(writes.map(|key| DeclaredAccess {
                key,
                may_put: true,
                may_delete: false,
            }))
            .collect();
        let mut transactions = Vec::with_capacity(self.candidates.len());
        let mut hints = Vec::with_capacity(self.candidates.len());
        let mut output_counts = Vec::with_capacity(self.candidates.len());
        for candidate in self.candidates {
            transactions.push(candidate.signed_transaction);
            hints.push(candidate.inputs);
            output_counts.push(candidate.output_count);
        }
        let batch = BatchPlan::new(self.context, transactions, declarations, self.budget)?;
        Ok((
            batch,
            SpendLayout {
                domain: self.domain,
                hints,
                output_counts,
                first_output,
                end_output,
            },
        ))
    }
}

struct SpendLayout {
    domain: NodeHash,
    hints: Vec<Vec<SpendInputHint>>,
    output_counts: Vec<usize>,
    first_output: u64,
    end_output: u64,
}

enum SpendCapturePhase {
    Cursor(SpendPlan, BulkCapture),
    Inputs(BoundBatchCapture, SpendLayout),
}

pub struct SpendCapture {
    phase: Option<SpendCapturePhase>,
}

impl SpendCapture {
    pub fn advance(&mut self, max_edge_steps: usize) -> Result<CaptureStep> {
        self.advance_with_seed(max_edge_steps, None)
    }

    pub(crate) fn advance_with_seed(
        &mut self,
        max_edge_steps: usize,
        seed: Option<&StateReadSeed>,
    ) -> Result<CaptureStep> {
        let phase = self
            .phase
            .as_mut()
            .context("spend capture already failed")?;
        match phase {
            SpendCapturePhase::Inputs(capture, _) => {
                return capture.advance_with_seed(max_edge_steps, seed);
            }
            SpendCapturePhase::Cursor(_, prefix) => {
                let step = prefix.advance_with_seed(max_edge_steps, seed)?;
                if step != CaptureStep::Complete {
                    return Ok(step);
                }
            }
        }
        // Consume the prefix before decoding the cursor. An invalid cursor or
        // plan leaves no phase that can later produce an execution input.
        let Some(SpendCapturePhase::Cursor(plan, prefix)) = self.phase.take() else {
            bail!("spend cursor phase missing");
        };
        let cursor = prefix.read_completed(&next_output_key(&plan.domain))?;
        let (plan, layout) = plan.bind(read_next_output(cursor.as_deref())?)?;
        self.phase = Some(SpendCapturePhase::Inputs(
            plan.continue_capture(prefix)?,
            layout,
        ));
        Ok(CaptureStep::More)
    }

    pub fn next_request(&mut self) -> Result<Option<Vec<NodeHash>>> {
        match self
            .phase
            .as_mut()
            .context("spend capture already failed")?
        {
            SpendCapturePhase::Cursor(_, capture) => capture.next_request(),
            SpendCapturePhase::Inputs(capture, _) => capture.next_request(),
        }
    }

    pub fn accept(&mut self, values: Vec<Option<Vec<u8>>>) -> Result<()> {
        match self
            .phase
            .as_mut()
            .context("spend capture already failed")?
        {
            SpendCapturePhase::Cursor(_, capture) => capture.accept(values),
            SpendCapturePhase::Inputs(capture, _) => capture.accept(values),
        }
    }

    pub fn finish(self) -> Result<CapturedSpends> {
        let Some(SpendCapturePhase::Inputs(capture, layout)) = self.phase else {
            bail!("spend capture has not bound its output cursor");
        };
        Ok(CapturedSpends {
            input: capture.finish()?,
            domain: layout.domain,
            hints: layout.hints,
            output_counts: layout.output_counts,
            first_output: layout.first_output,
            end_output: layout.end_output,
        })
    }
}

pub struct CapturedSpends {
    input: OwnedBatchInput,
    domain: NodeHash,
    hints: Vec<Vec<SpendInputHint>>,
    output_counts: Vec<usize>,
    first_output: u64,
    end_output: u64,
}

impl CapturedSpends {
    fn resolve_rings(&self) -> Result<Vec<Vec<TrustedRing>>> {
        let keys: Vec<_> = self
            .input
            .plan()
            .declared_access()
            .iter()
            .map(|access| access.key.clone())
            .collect();
        let values = self.input.read_many(&keys)?;
        let rows: BTreeMap<_, _> = keys.into_iter().zip(values).collect();
        for index in self.first_output..self.end_output {
            ensure!(
                matches!(rows.get(&output_key(&self.domain, index)), Some(None)),
                "confidential NOV next output index would overwrite a parent output"
            );
        }

        self.hints.iter().map(|transaction| {
            transaction.iter().map(|input| {
                ensure!(
                    matches!(rows.get(&spent_key(&self.domain, &input.key_image)), Some(None)),
                    "confidential NOV key image is spent or missing its parent read"
                );
                let members = input.output_indices.iter().map(|&index| {
                    let record = rows.get(&output_key(&self.domain, index))
                        .and_then(Option::as_deref)
                        .context("confidential NOV ring output is absent from the authenticated parent")?;
                    let (public_key, commitment) = record.split_first_chunk::<32>()
                        .context("invalid confidential NOV output record length")?;
                    let commitment = commitment.try_into().context("invalid confidential NOV output record length")?;
                    Ok(RingMember { output_index: index, public_key: *public_key, commitment })
                }).collect::<Result<Vec<_>>>()?;
                let members = members.try_into().map_err(|_| anyhow::anyhow!("invalid confidential NOV ring size"))?;
                Ok(TrustedRing { members })
            }).collect()
        }).collect()
    }

    /// `expected_fees` must be evaluated by the active host policy, in plan order.
    /// This is a proof and parent-state check. It does not stage or publish effects.
    pub fn verify<'r>(
        self,
        runtime: &'r AoemExecFacade,
        expected_fees: &[u64],
    ) -> Result<VerifiedSpends<'r>> {
        let plan = self.input.plan();
        ensure!(
            expected_fees.len() == plan.transaction_count(),
            "confidential NOV fees differ from the plan"
        );
        let rings = self.resolve_rings()?;
        let bytes = plan
            .raw_transactions_if_materialized()
            .context("confidential NOV plan has no signed transactions")?;
        let requests: Vec<_> = bytes
            .iter()
            .zip(&rings)
            .zip(expected_fees)
            .map(|((bytes, rings), &fee)| PublicTransaction {
                bytes,
                context: VerificationContext {
                    expected_domain: self.domain,
                    expected_exact_fee: fee,
                    rings,
                },
            })
            .collect();
        let verified = runtime.verify_classic_privacy(&requests)?;
        self.check_verified_spend_layout(&verified)?;
        Ok(VerifiedSpends {
            runtime,
            captured: self,
            verified,
            expected_fees: expected_fees.to_vec(),
        })
    }

    fn check_verified_spend_layout(&self, verified: &[VerifiedTransaction]) -> Result<()> {
        ensure!(
            verified.len() == self.hints.len() && verified.len() == self.output_counts.len(),
            "confidential NOV proof count differs from captured plan"
        );
        for ((proof, inputs), output_count) in
            verified.iter().zip(&self.hints).zip(&self.output_counts)
        {
            ensure!(
                proof
                    .key_images()
                    .iter()
                    .copied()
                    .eq(inputs.iter().map(|input| input.key_image)),
                "confidential NOV key images differ from the checked parent reads"
            );
            ensure!(
                proof.outputs().len() == *output_count,
                "confidential NOV verified output count differs from captured plan"
            );
        }
        Ok(())
    }

    fn stage_verified_records<'a>(
        self,
        runtime: Option<&AoemExecFacade>,
        verified: impl Iterator<Item = (NodeHash, &'a [NodeHash], &'a [PublicOutput])>,
    ) -> Result<StagedLedgerEffects> {
        let mut next = self.first_output;
        let mut changes = Vec::new();
        let mut receipts = Vec::with_capacity(self.output_counts.len());
        for (transaction_hash, images, outputs) in verified {
            ensure!(
                self.output_counts.get(receipts.len()) == Some(&outputs.len()),
                "confidential NOV output count changed during staging"
            );
            let receipt = SpendReceipt::new(transaction_hash, next, outputs.len())?;
            for image in images {
                changes.push(StateChange::Put {
                    key: spent_key(&self.domain, image),
                    value: transaction_hash.to_vec(),
                });
            }
            for (index, output) in receipt.output_indices().zip(outputs) {
                let key = output_key(&self.domain, index);
                let value = [output.public_key, output.commitment].concat();
                changes.push(StateChange::Put { key, value });
            }
            next = receipt.output_indices().end;
            receipts.push(receipt);
        }
        ensure!(
            receipts.len() == self.output_counts.len() && next == self.end_output,
            "confidential NOV output count changed during staging"
        );
        changes.push(StateChange::Put {
            key: next_output_key(&self.domain),
            value: next.to_be_bytes().to_vec(),
        });
        let effects = self.input.stage_with(&changes, runtime)?;
        let encoded: Vec<_> = receipts
            .iter()
            .map(|receipt| receipt.encode().to_vec())
            .collect();
        let mut wire = Vec::new();
        encode_ordered_receipts(effects.context().receipt_codec, &encoded, |part| {
            wire.extend_from_slice(part)
        });
        let hash = |bytes: &[u8]| -> Result<NodeHash> {
            #[cfg(test)]
            if runtime.is_none() {
                return Ok(Sha256::digest(bytes).into());
            }
            runtime
                .context("missing NOV verification runtime")?
                .sha256_v1(bytes)
        };
        let receipt_batch_commitment = hash(&wire)?;
        let statement_commitment = hash(&executed_statement_bytes(
            effects.plan_commitment(),
            effects.update().root(),
            receipt_batch_commitment,
        ))?;
        Ok(StagedLedgerEffects {
            effects,
            receipts,
            receipt_batch_commitment,
            statement_commitment,
        })
    }
}

/// One unpublished tree update. Cannot authorize publication or voting.
pub struct StagedLedgerEffects {
    effects: UnpublishedBatchEffects,
    receipts: Vec<SpendReceipt>,
    receipt_batch_commitment: NodeHash,
    statement_commitment: NodeHash,
}

impl StagedLedgerEffects {
    pub fn effects(&self) -> &UnpublishedBatchEffects {
        &self.effects
    }
    pub fn receipts(&self) -> &[SpendReceipt] {
        &self.receipts
    }
    pub fn receipt_batch_commitment(&self) -> NodeHash {
        self.receipt_batch_commitment
    }
    pub fn staged_statement_commitment(&self) -> NodeHash {
        self.statement_commitment
    }
}

pub struct VerifiedSpends<'r> {
    // Stage the state tree on the same AOEM instance that verified these spends.
    runtime: &'r AoemExecFacade,
    captured: CapturedSpends,
    verified: Vec<VerifiedTransaction>,
    expected_fees: Vec<u64>,
}

impl VerifiedSpends<'_> {
    pub fn plan(&self) -> &BatchPlan {
        self.captured.input.plan()
    }

    pub fn transactions(&self) -> &[VerifiedTransaction] {
        &self.verified
    }

    /// Stage spends, new commitments and the output cursor as one tree update.
    /// The original-chain owner still must account for the bound fees and obtain finality.
    pub fn stage(self) -> Result<StagedSpends> {
        let staged = self.captured.stage_verified_records(
            Some(self.runtime),
            self.verified
                .iter()
                .map(|tx| (tx.transaction_hash(), tx.key_images(), tx.outputs())),
        )?;
        Ok(StagedSpends {
            staged,
            verified: self.verified,
            expected_fees: self.expected_fees,
        })
    }
}

pub struct StagedSpends {
    staged: StagedLedgerEffects,
    verified: Vec<VerifiedTransaction>,
    expected_fees: Vec<u64>,
}

impl StagedSpends {
    pub fn effects(&self) -> &UnpublishedBatchEffects {
        &self.staged.effects
    }

    pub fn receipts(&self) -> &[SpendReceipt] {
        &self.staged.receipts
    }

    pub fn receipt_batch_commitment(&self) -> NodeHash {
        self.staged.receipt_batch_commitment
    }

    pub fn staged_statement_commitment(&self) -> NodeHash {
        self.staged.statement_commitment
    }

    pub fn transactions(&self) -> &[VerifiedTransaction] {
        &self.verified
    }

    pub fn expected_fees(&self) -> &[u64] {
        &self.expected_fees
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::execution::plan::{
        executed_statement_commitment, ordered_receipt_commitment,
    };
    use crate::native_pipeline::state::tree::{
        empty_root, read_state_value, stage_state_update, StateChange,
    };

    mod gpu_qualification;

    #[derive(Default)]
    struct Memory(BTreeMap<NodeHash, Vec<u8>>);

    impl StateNodeReader for Memory {
        fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(hash).cloned())
        }
    }

    fn context() -> BatchContext {
        BatchContext {
            chain_id: 7,
            genesis_config_commitment: [1; 32],
            protocol_commitment: [2; 32],
            business_program: program_id(),
            semantic_version: 1,
            effect_contract: [4; 32],
            parent_block_hash: [5; 32],
            parent_height: 1,
            parent_state_root: empty_root(),
            parent_receipt_root: [6; 32],
            parent_state_version: 1,
            receipt_codec: receipt_codec(),
            height: 2,
            slot: 2,
            timestamp_unix_ms: 1,
        }
    }

    fn plan_budget() -> PlanBudget {
        PlanBudget {
            transactions: 2,
            transaction_bytes: 4096,
            body_bytes: 8192,
            access_keys: 64,
        }
    }

    fn candidate() -> SpendCandidate {
        SpendCandidate {
            signed_transaction: vec![0x01],
            inputs: vec![SpendInputHint {
                output_indices: std::array::from_fn(|index| index as u64 + 1),
                key_image: [8; 32],
            }],
            output_count: 2,
        }
    }

    fn capture_parent(
        missing: Option<u64>,
        spent: bool,
        occupied: bool,
    ) -> Result<(CapturedSpends, Memory)> {
        let mut context = context();
        let domain = spend_domain(context.chain_id, context.genesis_config_commitment);
        let spend = candidate();
        let row = &spend.inputs[0];
        let mut writes: Vec<_> = row
            .output_indices
            .iter()
            .copied()
            .filter(|&index| Some(index) != missing)
            .map(|index| StateChange::Put {
                key: output_key(&domain, index),
                value: [[index as u8; 32], [0xa1; 32]].concat(),
            })
            .collect();
        let first_new = (RING_SIZE + 1) as u64;
        writes.push(StateChange::Put {
            key: next_output_key(&domain),
            value: first_new.to_be_bytes().to_vec(),
        });
        if occupied {
            writes.push(StateChange::Put {
                key: output_key(&domain, first_new),
                value: vec![1; 64],
            });
        }
        if spent {
            writes.push(StateChange::Put {
                key: spent_key(&domain, &row.key_image),
                value: vec![1],
            });
        }
        let tree = stage_state_update(&Memory::default(), context.parent_state_root, &writes)?;
        context.parent_state_root = tree.root();
        let source = Memory(tree.nodes().clone());
        let plan = SpendPlan::new(context, vec![spend], plan_budget())?;
        let capture = plan.capture(
            &source,
            CaptureBudget {
                keys: 64,
                nodes: 1024,
                bytes: 1024 * 1024,
            },
        )?;
        Ok((capture, source))
    }

    fn resolve_parent(missing: Option<u64>, spent: bool) -> Result<Vec<Vec<TrustedRing>>> {
        capture_parent(missing, spent, false)?.0.resolve_rings()
    }

    #[test]
    fn reads_ordered_ring_records_from_the_captured_parent() {
        let resolved = resolve_parent(None, false).unwrap();
        let members = &resolved[0][0].members;
        for (index, member) in (1..=RING_SIZE as u64).zip(members) {
            assert_eq!(member.output_index, index);
            assert_eq!(member.public_key, [index as u8; 32]);
            assert_eq!(member.commitment, [0xa1; 32]);
        }
    }

    #[test]
    fn output_cursor_and_ring_share_one_content_budget() -> Result<()> {
        let (baseline, source) = capture_parent(None, false, false)?;
        let context = *baseline.input.plan().context();
        let budget = CaptureBudget {
            keys: baseline.input.plan().declared_access().len(),
            nodes: baseline.input.state_input().captured_nodes(),
            bytes: baseline.input.state_input().captured_bytes(),
        };
        let plan = || SpendPlan::new(context, vec![candidate()], plan_budget());
        let mut capture = plan()?.begin_capture(budget)?;
        let mut seen = BTreeSet::new();
        loop {
            match capture.advance(3)? {
                CaptureStep::More => {}
                CaptureStep::NeedRead => {
                    let hashes = capture.next_request()?.context("missing request")?;
                    assert!(hashes.iter().all(|&hash| seen.insert(hash)));
                    capture.accept(
                        hashes
                            .iter()
                            .map(|hash| source.read_node(hash))
                            .collect::<Result<_>>()?,
                    )?;
                }
                CaptureStep::Complete => break,
            }
        }
        let completed = capture.finish()?;
        assert_eq!(seen.len(), budget.nodes);
        assert_eq!(
            completed.input.plan().commitment(),
            baseline.input.plan().commitment()
        );
        assert_eq!(completed.first_output, baseline.first_output);
        completed.resolve_rings()?;
        let insufficient = CaptureBudget {
            nodes: budget.nodes - 1,
            ..budget
        };
        assert!(matches!(
            plan()?.capture(&source, insufficient),
            Err(error) if error.to_string().contains("input capture node budget exceeded")
        ));
        Ok(())
    }

    #[test]
    fn missing_outputs_and_previously_spent_key_images_are_rejected() {
        assert!(matches!(resolve_parent(Some(7), false), Err(error)
            if error.to_string().contains("absent from the authenticated parent")));
        assert!(matches!(resolve_parent(None, true), Err(error)
            if error.to_string().contains("key image is spent")));
    }

    #[test]
    fn occupied_future_output_is_rejected() {
        let (input, _) = capture_parent(None, false, true).unwrap();
        assert!(matches!(input.resolve_rings(), Err(error)
            if error.to_string().contains("would overwrite a parent output")));
    }

    #[test]
    fn spend_markers_and_outputs_share_one_unpublished_root() {
        let (captured, mut source) = capture_parent(None, false, false).unwrap();
        captured.resolve_rings().unwrap();
        let domain = captured.domain;
        let first = captured.first_output;
        let image = captured.hints[0][0].key_image;
        let txhash = [0x3d; 32];
        let outputs = std::array::from_fn::<_, 2, _>(|index| PublicOutput {
            public_key: [0x1c + index as u8; 32],
            commitment: [0x2c + index as u8; 32],
            encrypted_amount: [0; 8],
            view_tag: 0,
        });
        let images = [image];
        let records = || std::iter::once((txhash, images.as_slice(), outputs.as_slice()));
        let staged = captured.stage_verified_records(None, records()).unwrap();
        // Compare the same writes with an explicitly supplied AOEM runtime.
        // This exercises state hashing only, without claiming to verify a spend.
        if let Some(path) = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY") {
            let runtime =
                AoemExecFacade::open(std::path::PathBuf::from(path), Default::default()).unwrap();
            let (input, _) = capture_parent(None, false, false).unwrap();
            let actual = input
                .stage_verified_records(Some(&runtime), records())
                .unwrap();
            assert_eq!(
                actual.effects.update().root(),
                staged.effects.update().root()
            );
            assert_eq!(
                actual.effects.update().nodes(),
                staged.effects.update().nodes()
            );
            assert_eq!(
                actual.receipt_batch_commitment,
                staged.receipt_batch_commitment
            );
            assert_eq!(actual.statement_commitment, staged.statement_commitment);
        }
        let update = staged.effects.update();
        source.0.extend(update.nodes().clone());
        let parent = update.parent_root();
        let post = update.root();
        assert_ne!(parent, post);
        let query = |root, key: &[u8]| read_state_value(&source, root, key).unwrap();
        assert_eq!(query(parent, &spent_key(&domain, &image)), None);
        assert_eq!(query(parent, &output_key(&domain, first)), None);
        assert_eq!(
            query(parent, &next_output_key(&domain)),
            Some(first.to_be_bytes().to_vec())
        );
        assert_eq!(
            query(post, &spent_key(&domain, &image)),
            Some(txhash.to_vec())
        );
        for (offset, output) in outputs.iter().enumerate() {
            assert_eq!(
                query(post, &output_key(&domain, first + offset as u64)),
                Some([output.public_key, output.commitment].concat())
            );
        }
        assert_eq!(
            query(post, &next_output_key(&domain)),
            Some((first + 2).to_be_bytes().to_vec())
        );
        assert_eq!(staged.receipts.len(), 1);
        let receipt = staged.receipts[0];
        assert_eq!(receipt.transaction_hash(), txhash);
        assert_eq!(receipt.output_indices(), first..first + 2);
        assert_eq!(SpendReceipt::decode(&receipt.encode()).unwrap(), receipt);
        let receipt_root =
            ordered_receipt_commitment(receipt_codec(), &[receipt.encode().to_vec()]);
        assert_eq!(staged.receipt_batch_commitment, receipt_root);
        let plan = staged.effects.plan_commitment();
        assert_eq!(
            staged.statement_commitment,
            executed_statement_commitment(plan, post, receipt_root)
        );
        assert_ne!(
            staged.statement_commitment,
            executed_statement_commitment(plan, parent, receipt_root)
        );
    }

    #[test]
    fn receipt_order_and_output_range_are_committed() {
        let first = SpendReceipt::new([1; 32], 19, 2).unwrap();
        let second = SpendReceipt::new([2; 32], 21, 2).unwrap();
        let commit = |first: SpendReceipt, second: SpendReceipt| {
            ordered_receipt_commitment(
                receipt_codec(),
                &[first.encode().to_vec(), second.encode().to_vec()],
            )
        };
        assert_ne!(commit(first, second), commit(second, first));
        let altered = SpendReceipt::new(second.transaction_hash(), 22, 2).unwrap();
        assert_ne!(commit(first, second), commit(first, altered));
    }

    #[test]
    fn receipt_rejects_wrong_codec_and_invalid_ranges() {
        let mut wrong = context();
        wrong.receipt_codec = [0x82; 32];
        assert!(
            matches!(SpendPlan::new(wrong, vec![candidate()], plan_budget()),
            Err(error) if error.to_string().contains("receipt codec differs"))
        );
        let receipt = SpendReceipt::new([1; 32], 19, 2).unwrap().encode();
        assert!(SpendReceipt::decode(&receipt[..RECEIPT_BYTES - 1]).is_err());
        let mut altered = receipt;
        altered[40] = 1;
        assert!(SpendReceipt::decode(&altered).is_err());
        altered = receipt;
        altered[32..40].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(SpendReceipt::decode(&altered).is_err());
    }

    #[test]
    fn duplicate_images_and_unordered_indices_are_rejected_before_capture() {
        let mut duplicate = candidate();
        duplicate.signed_transaction.push(2);
        assert!(
            matches!(SpendPlan::new(context(), vec![candidate(), duplicate], plan_budget()),
            Err(error) if error.to_string().contains("duplicate confidential NOV key image"))
        );
        let mut unordered = candidate();
        unordered.inputs[0].output_indices.swap(0, 1);
        assert!(
            matches!(SpendPlan::new(context(), vec![unordered], plan_budget()),
            Err(error) if error.to_string().contains("must strictly increase"))
        );
    }
}

impl income_checkpoint::Route<'_> {
    pub(crate) fn aoem_paired_changes(
        &self,
        fee: &income_checkpoint::Route<'_>,
        input: &crate::native_pipeline::state::frontier::OwnedStateInput,
        parent: NodeHash,
        serials: &[NodeHash],
        credits: &[u8],
        fees: &[u8],
        sequences: [u64; 2],
        aoem: &aoem_bindings::AoemSharedHandle,
    ) -> Result<Vec<StateChange>> {
        ensure!(
            sequences[0] != sequences[1],
            "duplicate AOEM request sequence"
        );
        let mut ids = sequences.into_iter();
        self.paired_changes(fee, input, parent, serials, credits, fees, |n, rows| {
            aoem.public_product_n2(
                ids.next().context("missing AOEM request sequence")?,
                n,
                rows,
            )
        })
    }

    pub(crate) fn aoem_changes(
        &self,
        input: &crate::native_pipeline::state::frontier::OwnedStateInput,
        parent: NodeHash,
        serials: &[NodeHash],
        credits: &[u8],
        sequence: u64,
        aoem: &aoem_bindings::AoemSharedHandle,
    ) -> Result<Vec<StateChange>> {
        self.changes(input, parent, serials, credits, |n, rows| {
            aoem.public_product_n2(sequence, n, rows)
        })
    }
}
