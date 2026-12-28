//! Immutable execution output packaging, not a second executor or a finality proof.
//!
//! Only complete typed asset/application execution enters the preparation API. The complete
//! original plan/body, output roots, ordered receipts and new-node manifest are
//! bound together. Recovery creates `StoredCandidate`, never an authenticated or
//! executed capability. It validates this packet's content, not all inherited
//! parent history. The store owns scope isolation, trusted parent checks and the
//! single durable atomic write containing ALL records including the marker.

use crate::native_pipeline::business::direct_nov_fee::{FeeFailure, FeeQuote, ThresholdState};
use crate::native_pipeline::business::nov_privacy;
use crate::native_pipeline::business::nov_privacy::note_state;
use crate::native_pipeline::business::nov_transfer_batch::{
    program_id, receipt_codec, ExecutedNovBatch, SpendOutput, SEMANTIC_VERSION,
};
use crate::native_pipeline::execution::plan::{
    executed_statement_commitment as statement_hash, ordered_receipt_commitment as receipt_hash,
};
use crate::native_pipeline::execution::plan::{BatchContext, BatchPlan, PlanBudget};
use crate::native_pipeline::ingress::wire::{canonical_tx_hash, decode_transfer_v3};
use crate::native_pipeline::state::frontier::DeclaredAccess;
use crate::native_pipeline::state::tree::{
    validate_state_node_bytes, NodeHash, MAX_BATCH_READ_KEYS,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND01";
// UCA extends the same candidate document, never re-labels a V3 body/receipt.
const UCA_DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND03";
const APPLICATION_DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND04";
const V4_ASSET_DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND05";
const REGISTRATION_DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND06";
const STAGED_CONFIDENTIAL_DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND07";
const STAGED_PRIVATE_PAYMENT_DOCUMENT_MAGIC: &[u8; 8] = b"NVCAND08";
mod application;
mod confidential;
mod private_payment;
mod registration;
mod uca;
pub use confidential::{
    RecoveredConfidentialArchive, ReplayedConfidentialArchive, ReplayedConfidentialOutput,
    StagedConfidentialArchive,
};
pub use private_payment::{RecoveredPrivatePaymentArchive, StagedPrivatePaymentArchive};
pub(crate) use uca::receipt_hash_with_spend;
const MARKER_MAGIC: &[u8; 8] = b"NVCOMP01";
const MARKER_BYTES: usize = 8 + 32 + 8 + 4 + 32;
const CHUNK_BYTES: usize = 64 * 1024;
const READ_BATCH_KEYS: usize = 64;
const TREE_MAX_NODES: usize = 65_536;

/// Local resource limits, not protocol activation parameters. Chunk layout is
/// fixed independently of these limits so replay under a larger budget is exact.
#[derive(Clone, Copy, Debug)]
pub struct PacketBudget {
    pub max_bytes: usize,
    pub max_value_bytes: usize,
    pub max_nodes: usize,
    pub max_transactions: usize,
    pub max_transaction_bytes: usize,
    pub max_access_keys: usize,
    pub max_receipt_bytes: usize,
}

impl Default for PacketBudget {
    fn default() -> Self {
        Self {
            max_bytes: 32 * 1024 * 1024,
            max_value_bytes: 1024 * 1024,
            max_nodes: TREE_MAX_NODES,
            max_transactions: 1024,
            max_transaction_bytes: 1024 * 1024,
            max_access_keys: MAX_BATCH_READ_KEYS,
            max_receipt_bytes: 1024 * 1024,
        }
    }
}

impl PacketBudget {
    /// Private proofs use the packet row bound while sharing the native
    /// candidate's aggregate body, access and retention budgets.
    pub(crate) fn private_payment_plan(self, local: PlanBudget) -> PlanBudget {
        let packet = self.plan();
        let body_bytes = local.body_bytes.min(packet.body_bytes);
        PlanBudget {
            transactions: local.transactions.min(packet.transactions),
            transaction_bytes: packet.transaction_bytes.min(body_bytes),
            body_bytes,
            access_keys: local.access_keys.min(packet.access_keys),
        }
    }

    pub(crate) fn plan(self) -> PlanBudget {
        PlanBudget {
            transactions: self.max_transactions,
            transaction_bytes: self.max_transaction_bytes,
            body_bytes: self.max_bytes,
            access_keys: self.max_access_keys,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Summary {
    context: BatchContext,
    candidate_id: NodeHash,
    state_root: NodeHash,
    receipt_batch_commitment: NodeHash,
    statement_commitment: NodeHash,
    document_digest: NodeHash,
}

/// Private, immutable records. There is no decoder/constructor from arbitrary
/// staged tree patches or caller-paired receipt/body metadata.
pub struct PreparedCandidate {
    summary: Summary,
    records: BTreeMap<Vec<u8>, Vec<u8>>,
    resources: Resources,
    // Read-only query/selection view of actual executed receipts, in original
    // order. Bounded by transaction_count; actual allocation capacity is
    // charged below against the existing 2x maximum-packet reservation.
    // Not serialized or added to any business/consensus commitment.
    receipt_projection: Vec<ReceiptProjection>,
    // A NUAP packet carries typed NUAR rows instead of asset/nonce effects.
    // The RPC reader shares the allocation for one projection turn only.
    application_projection: Option<Arc<Vec<ApplicationReceiptProjection>>>,
    // Same verified receipt facts, indexed once for repeated local selection.
    nonce_projection: Arc<BTreeMap<NodeHash, u64>>,
}

struct Resources {
    transactions: usize,
    max_transaction_bytes: usize,
    access_keys: usize,
    nodes: usize,
    max_receipt_bytes: usize,
    max_value_bytes: usize,
    total_bytes: usize,
    retained_bytes: usize,
}

impl PreparedCandidate {
    pub fn from_registration_executed(
        batch: crate::native_pipeline::business::uca_registration::ExecutedRegistration,
        budget: PacketBudget,
    ) -> Result<Self> {
        let (effects, receipts) = batch.parts();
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

    /// Only complete typed application execution enters; never caller patches.
    /// Persisting this candidate still does not publish or authorize a login.
    pub fn from_application_executed(
        batch: crate::native_pipeline::business::uca_application::ExecutedApplicationGrantBatchV1,
        budget: PacketBudget,
    ) -> Result<Self> {
        Self::prepare_application(&batch, budget)
    }

    pub(crate) fn from_application_executed_with_seed(
        batch: crate::native_pipeline::business::uca_application::ExecutedApplicationGrantBatchV1,
        budget: PacketBudget,
        capture: crate::native_pipeline::state::frontier::CaptureBudget,
    ) -> Result<(
        Self,
        Option<crate::native_pipeline::state::frontier::StateReadSeed>,
    )> {
        let packet = Self::prepare_application(&batch, budget)?;
        let seed = batch.into_poststate_seed(capture)?;
        Ok((packet, seed))
    }

    fn prepare_application(
        batch: &crate::native_pipeline::business::uca_application::ExecutedApplicationGrantBatchV1,
        budget: PacketBudget,
    ) -> Result<Self> {
        let effects = batch.effects();
        ensure!(
            effects.update().parent_root() == effects.context().parent_state_root,
            "application executed candidate parent mismatch"
        );
        let receipts = batch
            .receipts()
            .iter()
            .map(novovm_protocol::uca_application::ApplicationGrantReceiptV1::encode)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        prepare_with_spend(
            effects.plan(),
            effects.update().root(),
            &receipts,
            effects.update().nodes(),
            batch.receipt_batch_commitment(),
            batch.statement_commitment(),
            budget,
            None,
        )
    }

    pub fn from_executed(batch: ExecutedNovBatch, budget: PacketBudget) -> Result<Self> {
        Self::prepare_executed(&batch, budget)
    }

    pub(crate) fn from_executed_with_seed(
        batch: ExecutedNovBatch,
        budget: PacketBudget,
        capture: crate::native_pipeline::state::frontier::CaptureBudget,
    ) -> Result<(
        Self,
        Option<crate::native_pipeline::state::frontier::StateReadSeed>,
    )> {
        let packet = Self::prepare_executed(&batch, budget)?;
        let seed = batch.into_poststate_seed(capture)?;
        Ok((packet, seed))
    }

    fn prepare_executed(batch: &ExecutedNovBatch, budget: PacketBudget) -> Result<Self> {
        let effects = batch.effects();
        ensure!(
            effects.update().parent_root() == effects.context().parent_state_root,
            "executed candidate parent root mismatch"
        );
        let receipts = batch
            .receipts()
            .iter()
            .map(postcard::to_allocvec)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        prepare_with_spend(
            effects.plan(),
            effects.update().root(),
            &receipts,
            effects.update().nodes(),
            batch.receipt_batch_commitment(),
            batch.statement_commitment(),
            budget,
            batch.spend_outputs(),
        )
    }

    /// Keys are storage-neutral. The store MUST prepend its configured scope;
    /// `n` node keys share immutable content while `d`/`c` keys bind a candidate.
    pub fn records(&self) -> &BTreeMap<Vec<u8>, Vec<u8>> {
        &self.records
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn state_node_records(&self) -> impl Iterator<Item = (&NodeHash, &[u8])> {
        self.records.iter().filter_map(|(key, value)| {
            let hash = key.strip_prefix(b"n")?.try_into().ok()?;
            Some((hash, value.as_slice()))
        })
    }
    /// Storage-neutral keys plus values; a store must additionally account for
    /// any prefix bytes that it adds to each key.
    pub fn record_bytes(&self) -> usize {
        self.resources.total_bytes
    }
    /// Logical records, receipt capacity and conservatively charged nonce index.
    /// Runtime owners use this for retention, not storage encoding or exact RSS.
    pub(crate) fn retained_bytes(&self) -> usize {
        self.resources.retained_bytes
    }
    pub fn transaction_count(&self) -> usize {
        self.resources.transactions
    }
    pub(crate) fn receipt_projection(&self) -> &[ReceiptProjection] {
        &self.receipt_projection
    }
    pub(crate) fn application_projection(&self) -> Option<&Arc<Vec<ApplicationReceiptProjection>>> {
        self.application_projection.as_ref()
    }
    pub(crate) fn nonce_projection(&self) -> &Arc<BTreeMap<NodeHash, u64>> {
        &self.nonce_projection
    }
    pub fn context(&self) -> &BatchContext {
        &self.summary.context
    }
    pub fn candidate_id(&self) -> NodeHash {
        self.summary.candidate_id
    }
    pub fn plan_commitment(&self) -> NodeHash {
        self.summary.candidate_id
    }
    pub fn state_root(&self) -> NodeHash {
        self.summary.state_root
    }
    pub fn parent_state_root(&self) -> NodeHash {
        self.summary.context.parent_state_root
    }
    pub fn receipt_batch_commitment(&self) -> NodeHash {
        self.summary.receipt_batch_commitment
    }
    pub fn statement_commitment(&self) -> NodeHash {
        self.summary.statement_commitment
    }
    pub fn document_digest(&self) -> NodeHash {
        self.summary.document_digest
    }
    pub fn matches(&self, stored: &StoredCandidate) -> bool {
        self.summary == stored.summary
    }
    /// Recheck a store's potentially stricter limits without decoding, executing
    /// or rehashing immutable content. Counts were measured during preparation.
    pub fn validate_budget(&self, budget: PacketBudget) -> Result<()> {
        let r = &self.resources;
        ensure!(
            r.transactions <= budget.max_transactions
                && r.max_transaction_bytes <= budget.max_transaction_bytes
                && r.access_keys <= budget.max_access_keys
                && r.nodes <= budget.max_nodes.min(TREE_MAX_NODES)
                && r.max_receipt_bytes <= budget.max_receipt_bytes
                && r.max_value_bytes <= budget.max_value_bytes
                && r.total_bytes <= budget.max_bytes,
            "prepared candidate exceeds store budget"
        );
        Ok(())
    }
}

/// Independently read local content, not proof of business execution or current
/// chain authority. No API turns this into ExecutedNovBatch/SignatureCheckedInput.
pub struct StoredCandidate {
    summary: Summary,
    plan: BatchPlan,
    receipts: Vec<Vec<u8>>,
    spend_outputs: Option<Vec<SpendOutput>>,
    nodes: BTreeMap<NodeHash, Vec<u8>>,
    record_bytes: usize,
}

impl StoredCandidate {
    /// Fresh bulk reads (at most 64 keys per callback); no per-key thread RPC,
    /// cached readback, whole-history scan, repair or business re-execution.
    /// None means no marker only. A present marker with missing content is Err.
    pub fn load(
        candidate_id: NodeHash,
        budget: PacketBudget,
        read_batch: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
    ) -> Result<Option<Self>> {
        Self::load_records(candidate_id, budget, read_batch, CandidateKind::Consensus)
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn load_finalized_body(
        candidate_id: NodeHash,
        context: &BatchContext,
        budget: PacketBudget,
        read_batch: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
    ) -> Result<Option<Self>> {
        let kind = if note_state::is_payment_profile(context) {
            CandidateKind::PrivatePayment
        } else {
            CandidateKind::Consensus
        };
        Self::load_records(candidate_id, budget, read_batch, kind)
    }

    fn load_records(
        candidate_id: NodeHash,
        budget: PacketBudget,
        read_batch: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
        expected: CandidateKind,
    ) -> Result<Option<Self>> {
        Self::load_checked_records(candidate_id, budget, read_batch, |kind, _| kind == expected)
    }

    fn load_checked_records(
        candidate_id: NodeHash,
        budget: PacketBudget,
        mut read_batch: impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
        accept: impl FnOnce(CandidateKind, NodeHash) -> bool,
    ) -> Result<Option<Self>> {
        let key = marker_key(candidate_id);
        let mut read = read_exact_batch(&mut read_batch, std::slice::from_ref(&key))?;
        let Some(marker) = read.pop().flatten() else {
            return Ok(None);
        };
        let header = Marker::decode(&marker, candidate_id, budget)?;
        let mut total = 0;
        account_record(&mut total, &key, &marker, budget)?;
        let keys: Vec<_> = (0..header.chunks)
            .map(|index| document_key(candidate_id, index))
            .collect();
        let mut document = Vec::with_capacity(header.len);
        for batch in keys.chunks(READ_BATCH_KEYS) {
            for (key, value) in batch.iter().zip(read_exact_batch(&mut read_batch, batch)?) {
                let value = value.context("completed candidate document chunk missing")?;
                ensure!(
                    value.len() == CHUNK_BYTES.min(header.len - document.len()),
                    "candidate chunk length mismatch"
                );
                account_record(&mut total, key, &value, budget)?;
                document.extend_from_slice(&value);
            }
        }
        ensure!(
            document.len() == header.len && document_hash(&document) == header.digest,
            "candidate document length/digest mismatch"
        );
        // A candidate's immutable namespace cannot contain an unbound tail page.
        let tail = document_key(candidate_id, header.chunks);
        ensure!(
            read_exact_batch(&mut read_batch, &[tail])?
                .pop()
                .flatten()
                .is_none(),
            "candidate document has an unexpected tail chunk"
        );
        let decoded = decode_document(&document, candidate_id, budget)?;
        ensure!(
            accept(
                CandidateKind::for_context(decoded.plan.context()),
                header.digest
            ),
            "candidate archive does not match the requested execution stage"
        );
        let mut nodes = BTreeMap::new();
        for hashes in decoded.node_hashes.chunks(READ_BATCH_KEYS) {
            let keys: Vec<_> = hashes.iter().map(|hash| node_key(*hash)).collect();
            for ((hash, key), value) in hashes
                .iter()
                .zip(&keys)
                .zip(read_exact_batch(&mut read_batch, &keys)?)
            {
                let bytes = value.context("completed candidate state node missing")?;
                validate_state_node_bytes(hash, &bytes)?;
                account_record(&mut total, key, &bytes, budget)?;
                nodes.insert(*hash, bytes);
            }
        }
        Ok(Some(Self {
            summary: Summary {
                context: *decoded.plan.context(),
                candidate_id,
                state_root: decoded.state_root,
                receipt_batch_commitment: decoded.receipt_commitment,
                statement_commitment: decoded.statement_commitment,
                document_digest: header.digest,
            },
            plan: decoded.plan,
            receipts: decoded.receipts,
            spend_outputs: decoded.spend_outputs,
            nodes,
            record_bytes: total,
        }))
    }

    pub fn context(&self) -> &BatchContext {
        &self.summary.context
    }
    pub fn candidate_id(&self) -> NodeHash {
        self.summary.candidate_id
    }
    pub fn plan_commitment(&self) -> NodeHash {
        self.summary.candidate_id
    }
    pub fn state_root(&self) -> NodeHash {
        self.summary.state_root
    }
    pub fn parent_state_root(&self) -> NodeHash {
        self.summary.context.parent_state_root
    }
    pub fn receipt_batch_commitment(&self) -> NodeHash {
        self.summary.receipt_batch_commitment
    }
    pub fn statement_commitment(&self) -> NodeHash {
        self.summary.statement_commitment
    }
    pub fn document_digest(&self) -> NodeHash {
        self.summary.document_digest
    }
    pub fn raw_transactions(&self) -> &[Vec<u8>] {
        // Only `load` constructs this type, through `decode_plan` of the
        // canonical archive. That decoder always owns raw rows. Live APFL plans
        // are never installed here or silently materialized for this accessor.
        self.plan
            .raw_transactions_if_materialized()
            .expect("stored candidate is constructed from a decoded raw archive")
    }
    pub fn declared_access(&self) -> &[DeclaredAccess] {
        self.plan.declared_access()
    }
    pub fn receipt_bytes(&self) -> &[Vec<u8>] {
        &self.receipts
    }

    pub(crate) fn is_registration(&self) -> bool {
        registration::is_profile(self.context())
            && self
                .raw_transactions()
                .first()
                .is_some_and(|raw| raw.starts_with(b"NUIR"))
    }

    pub(crate) fn is_application_grant(&self) -> bool {
        (application::is_profile(self.context()) || registration::is_profile(self.context()))
            && self.spend_outputs.is_none()
            && !self.is_registration()
    }

    pub fn application_receipt(
        &self,
        index: usize,
    ) -> Result<novovm_protocol::uca_application::ApplicationGrantReceiptV1> {
        ensure!(self.is_application_grant(), "not an application candidate");
        Ok(
            novovm_protocol::uca_application::ApplicationGrantReceiptV1::decode(
                self.receipts
                    .get(index)
                    .context("application receipt index out of bounds")?,
            )?,
        )
    }
    /// Content-checked UCA receipt effects, not authorization or finality proof.
    pub fn spend_outputs(&self) -> Option<&[SpendOutput]> {
        self.spend_outputs.as_deref()
    }
    /// Query-only view of an already content-checked stored receipt. This cannot
    /// construct an executed batch, durable candidate or signing permission.
    pub fn receipt_view(&self, index: usize) -> Result<ReceiptView> {
        ensure!(
            CandidateKind::for_context(self.context()) == CandidateKind::Consensus
                && (!(application::is_profile(self.context())
                    || registration::is_profile(self.context()))
                    || self.spend_outputs.is_some()),
            "non-asset receipt cannot be projected as an asset receipt"
        );
        let bytes = self
            .receipts
            .get(index)
            .context("receipt index out of bounds")?;
        decode_asset_receipt_view(bytes)
    }
    pub fn nodes(&self) -> &BTreeMap<NodeHash, Vec<u8>> {
        &self.nodes
    }
    /// Cached sum of the independently loaded record keys and values. This
    /// conservative logical-content accounting is not allocator/RSS usage.
    /// Retaining or retiring an archive need not rescan every raw transaction,
    /// receipt and state node on a control thread.
    pub fn record_bytes(&self) -> usize {
        self.record_bytes
    }
}

#[derive(PartialEq, Eq)]
enum CandidateKind {
    Consensus,
    ConfidentialHistory,
    PrivatePayment,
}

impl CandidateKind {
    fn for_context(context: &BatchContext) -> Self {
        if note_state::is_payment_profile(context) {
            Self::PrivatePayment
        } else if nov_privacy::is_spend_profile(context) {
            Self::ConfidentialHistory
        } else {
            Self::Consensus
        }
    }
}

pub fn marker_key(candidate_id: NodeHash) -> Vec<u8> {
    [b"c".as_slice(), &candidate_id].concat()
}
pub fn node_key(hash: NodeHash) -> Vec<u8> {
    [b"n".as_slice(), &hash].concat()
}
pub(crate) fn document_key(candidate_id: NodeHash, index: u32) -> Vec<u8> {
    [b"d".as_slice(), &candidate_id, &index.to_be_bytes()].concat()
}

fn read_exact_batch(
    read: &mut impl FnMut(&[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>>,
    keys: &[Vec<u8>],
) -> Result<Vec<Option<Vec<u8>>>> {
    ensure!(
        keys.len() <= READ_BATCH_KEYS,
        "candidate read exceeds bulk key bound"
    );
    let values = read(keys)?;
    ensure!(
        values.len() == keys.len(),
        "candidate bulk read result count mismatch"
    );
    Ok(values)
}

fn account_record(total: &mut usize, key: &[u8], value: &[u8], budget: PacketBudget) -> Result<()> {
    ensure!(
        value.len() <= budget.max_value_bytes,
        "candidate record exceeds value budget"
    );
    *total = total
        .checked_add(key.len())
        .and_then(|n| n.checked_add(value.len()))
        .context("candidate record byte count overflow")?;
    ensure!(
        *total <= budget.max_bytes,
        "candidate records exceed total byte budget"
    );
    Ok(())
}

struct Marker {
    len: usize,
    chunks: u32,
    digest: NodeHash,
}

impl Marker {
    fn encode(&self, candidate_id: NodeHash) -> Vec<u8> {
        let mut bytes = MARKER_MAGIC.to_vec();
        bytes.extend_from_slice(&candidate_id);
        bytes.extend_from_slice(&(self.len as u64).to_be_bytes());
        bytes.extend_from_slice(&self.chunks.to_be_bytes());
        bytes.extend_from_slice(&self.digest);
        bytes
    }
    fn decode(bytes: &[u8], id: NodeHash, budget: PacketBudget) -> Result<Self> {
        ensure!(
            bytes.len() == MARKER_BYTES && bytes.starts_with(MARKER_MAGIC),
            "invalid candidate completion codec"
        );
        let mut reader = Reader::new(&bytes[8..]);
        ensure!(
            reader.hash()? == id,
            "candidate completion identity mismatch"
        );
        let len = usize::try_from(reader.u64()?)?;
        let chunks = reader.u32()?;
        let digest = reader.hash()?;
        ensure!(
            len > 0
                && len <= budget.max_bytes
                && usize::try_from(chunks)? == len.div_ceil(CHUNK_BYTES),
            "candidate completion length/chunk bounds mismatch"
        );
        ensure!(
            CHUNK_BYTES.min(len) <= budget.max_value_bytes,
            "candidate document chunk exceeds value budget"
        );
        reader.finish()?;
        Ok(Self {
            len,
            chunks,
            digest,
        })
    }
}

fn document_hash(bytes: &[u8]) -> NodeHash {
    let mut hash = Sha256::new();
    hash.update(b"novovm/replacement/candidate-document/v1\0");
    hash.update(bytes);
    hash.finalize().into()
}

#[cfg(test)]
fn prepare(
    plan: &BatchPlan,
    root: NodeHash,
    receipts: &[Vec<u8>],
    nodes: &BTreeMap<NodeHash, Vec<u8>>,
    receipt_commitment: NodeHash,
    statement_commitment: NodeHash,
    budget: PacketBudget,
) -> Result<PreparedCandidate> {
    prepare_with_spend(
        plan,
        root,
        receipts,
        nodes,
        receipt_commitment,
        statement_commitment,
        budget,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_with_spend(
    plan: &BatchPlan,
    root: NodeHash,
    receipts: &[Vec<u8>],
    nodes: &BTreeMap<NodeHash, Vec<u8>>,
    receipt_commitment: NodeHash,
    statement_commitment: NodeHash,
    budget: PacketBudget,
    spend_outputs: Option<&[SpendOutput]>,
) -> Result<PreparedCandidate> {
    let composite =
        application::is_profile(plan.context()) || registration::is_profile(plan.context());
    let registration = registration_body(plan)?;
    let confidential = nov_privacy::is_spend_profile(plan.context());
    let private_payment = note_state::is_payment_profile(plan.context());
    let is_uca = spend_outputs.is_some();
    ensure!(
        (composite || uca::is_profile(plan.context()) == is_uca) && !(registration && is_uca),
        "candidate UCA output/profile mismatch"
    );
    ensure!(
        nodes.len() <= budget.max_nodes.min(TREE_MAX_NODES),
        "candidate node count exceeds budget"
    );
    let mut document = Encoder::new(budget.max_bytes);
    document.put(if private_payment {
        STAGED_PRIVATE_PAYMENT_DOCUMENT_MAGIC
    } else if confidential {
        STAGED_CONFIDENTIAL_DOCUMENT_MAGIC
    } else if registration {
        REGISTRATION_DOCUMENT_MAGIC
    } else if composite && is_uca {
        V4_ASSET_DOCUMENT_MAGIC
    } else if is_uca {
        UCA_DOCUMENT_MAGIC
    } else if composite {
        APPLICATION_DOCUMENT_MAGIC
    } else {
        DOCUMENT_MAGIC
    })?;
    document.put(&plan.commitment())?;
    encode_plan(&mut document, plan, budget)?;
    document.put(&root)?;
    document.put(&receipt_commitment)?;
    document.put(&statement_commitment)?;
    document.u64(nodes.len() as u64)?;
    for (hash, bytes) in nodes {
        validate_state_node_bytes(hash, bytes)?;
        document.put(hash)?;
    }
    document.u64(receipts.len() as u64)?;
    ensure!(
        receipts.len() == plan.transaction_count(),
        "candidate receipt count mismatch"
    );
    for bytes in receipts {
        ensure!(
            !bytes.is_empty()
                && bytes
                    .len()
                    .checked_add(if is_uca { 32 } else { 0 })
                    .is_some_and(|len| len <= budget.max_receipt_bytes),
            "candidate receipt exceeds budget"
        );
        document.frame(bytes)?;
    }
    if let Some(outputs) = spend_outputs {
        encode_spend_outputs(&mut document, outputs, receipts.len())?;
    }
    let document = document.bytes;
    // The immutable plan already owns its canonical body/access commitment.
    // Validate the same receipt/economic relations as cold recovery without
    // decoding a second full plan from bytes that this function just encoded.
    let mut projections = ReceiptProjections::default();
    if !private_payment && !confidential && (!composite || is_uca) {
        projections.assets.reserve_exact(receipts.len());
    } else if composite && !is_uca && !registration {
        projections.application.reserve_exact(receipts.len());
    }
    validate_effects(
        plan,
        root,
        receipts,
        spend_outputs,
        (receipt_commitment, statement_commitment),
        budget,
        Some(&mut projections),
    )?;
    let receipt_projection = projections.assets;
    let application_projection =
        (!projections.application.is_empty()).then(|| Arc::new(projections.application));
    let digest = document_hash(&document);
    let mut records = BTreeMap::new();
    for (hash, bytes) in nodes {
        records.insert(node_key(*hash), bytes.clone());
    }
    for (index, bytes) in document.chunks(CHUNK_BYTES).enumerate() {
        records.insert(
            document_key(plan.commitment(), u32::try_from(index)?),
            bytes.to_vec(),
        );
    }
    records.insert(
        marker_key(plan.commitment()),
        Marker {
            len: document.len(),
            chunks: u32::try_from(document.len().div_ceil(CHUNK_BYTES))?,
            digest,
        }
        .encode(plan.commitment()),
    );
    let mut total = 0;
    for (key, value) in &records {
        account_record(&mut total, key, value, budget)?;
    }
    let nonce_projection = last_nonces(&receipt_projection);
    // Match the existing successor's conservative logical per-entry charge.
    // Map/Arc headers are included; this is not allocator-exact RSS accounting.
    let nonce_projection_bytes = nonce_projection
        .len()
        .checked_mul(96)
        .and_then(|bytes| bytes.checked_add(std::mem::size_of::<BTreeMap<NodeHash, u64>>()))
        .and_then(|bytes| bytes.checked_add(2 * std::mem::size_of::<usize>()))
        .context("nonce projection size overflow")?;
    let application_bytes = match &application_projection {
        Some(rows) => rows
            .capacity()
            .checked_mul(std::mem::size_of::<ApplicationReceiptProjection>())
            .and_then(|bytes| bytes.checked_add(std::mem::size_of_val(rows.as_ref())))
            .and_then(|bytes| bytes.checked_add(2 * std::mem::size_of::<usize>()))
            .context("application projection size overflow")?,
        None => 0,
    };
    let projection_bytes = receipt_projection
        .capacity()
        .checked_mul(std::mem::size_of::<ReceiptProjection>())
        .and_then(|bytes| bytes.checked_add(nonce_projection_bytes))
        .and_then(|bytes| bytes.checked_add(application_bytes))
        .context("receipt projection size overflow")?;
    // Existing pipeline reservation contains 2 * maximum packet bytes. The
    // extra projection cannot silently widen that admitted memory contract.
    ensure!(
        projection_bytes <= total,
        "receipt projection exceeds reserved packet allowance"
    );
    let retained_bytes = total
        .checked_add(projection_bytes)
        .context("packet retention overflow")?;
    let resources = Resources {
        transactions: plan.transaction_count(),
        max_transaction_bytes: plan.max_transaction_bytes(),
        access_keys: plan.declared_access().len(),
        nodes: nodes.len(),
        max_receipt_bytes: receipts
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .checked_add(if is_uca { 32 } else { 0 })
            .context("receipt resource overflow")?,
        max_value_bytes: records.values().map(Vec::len).max().unwrap_or(0),
        total_bytes: total,
        retained_bytes,
    };
    Ok(PreparedCandidate {
        summary: Summary {
            context: *plan.context(),
            candidate_id: plan.commitment(),
            state_root: root,
            receipt_batch_commitment: receipt_commitment,
            statement_commitment,
            document_digest: digest,
        },
        records,
        resources,
        receipt_projection,
        application_projection,
        nonce_projection,
    })
}

fn last_nonces(rows: &[ReceiptProjection]) -> Arc<BTreeMap<NodeHash, u64>> {
    // Include failed rows with unchanged nonces. One allocation shared by selectors.
    Arc::new(
        rows.iter()
            .map(|r| (r.signer_identity, r.nonce_after))
            .collect(),
    )
}

fn encode_spend_outputs(
    document: &mut Encoder,
    outputs: &[SpendOutput],
    receipts: usize,
) -> Result<()> {
    ensure!(
        outputs.len() == receipts,
        "candidate UCA effect count mismatch"
    );
    document.u64(outputs.len() as u64)?;
    for output in outputs {
        document.put(&uca::authorization_code(output.failure).to_be_bytes())?;
        document.put(&output.remaining.to_be_bytes())?;
    }
    Ok(())
}

fn decode_spend_outputs(
    input: &mut Reader<'_>,
    budget: PacketBudget,
    receipts: usize,
) -> Result<Vec<SpendOutput>> {
    let count = input.count(budget.max_transactions, 32)?;
    ensure!(count == receipts, "candidate UCA output count mismatch");
    let mut outputs = Vec::with_capacity(count);
    for _ in 0..count {
        outputs.push(SpendOutput {
            failure: uca::authorization_error(u128::from_be_bytes(input.take(16)?.try_into()?))?,
            remaining: u128::from_be_bytes(input.take(16)?.try_into()?),
        });
    }
    Ok(outputs)
}

struct Encoder {
    bytes: Vec<u8>,
    limit: usize,
}
impl Encoder {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.bytes
                .len()
                .checked_add(bytes.len())
                .is_some_and(|len| len <= self.limit),
            "candidate document exceeds budget"
        );
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn u64(&mut self, value: u64) -> Result<()> {
        self.put(&value.to_be_bytes())
    }
    fn frame(&mut self, bytes: &[u8]) -> Result<()> {
        self.u64(u64::try_from(bytes.len())?)?;
        self.put(bytes)
    }
}

struct Reader<'a> {
    remaining: &'a [u8],
}
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        ensure!(len <= self.remaining.len(), "candidate document truncated");
        let (bytes, remaining) = self.remaining.split_at(len);
        self.remaining = remaining;
        Ok(bytes)
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn hash(&mut self) -> Result<NodeHash> {
        Ok(self.take(32)?.try_into()?)
    }
    fn count(&mut self, bound: usize, minimum_bytes: usize) -> Result<usize> {
        let count = usize::try_from(self.u64()?)?;
        ensure!(
            count <= bound && count <= self.remaining.len() / minimum_bytes,
            "candidate count exceeds budget or remaining content"
        );
        Ok(count)
    }
    fn frame(&mut self, bound: usize) -> Result<&'a [u8]> {
        let len = usize::try_from(self.u64()?)?;
        ensure!(
            len > 0 && len <= bound,
            "candidate field length exceeds budget or empty"
        );
        self.take(len)
    }
    fn finish(&self) -> Result<()> {
        ensure!(
            self.remaining.is_empty(),
            "candidate document trailing bytes"
        );
        Ok(())
    }
}

// Receipt and framing checks can also be applied to historical, untrusted
// rows. This read-only view cannot produce a BatchPlan or a store capability.
// Admission, preparation and cold reconstruction still require BatchPlan.
trait ReceiptBody {
    fn context(&self) -> &BatchContext;
    fn transaction_count(&self) -> usize;
    fn canonical_transaction(&self, index: usize) -> Result<std::borrow::Cow<'_, [u8]>>;
    fn declared_access(&self) -> &[DeclaredAccess];
}

impl ReceiptBody for BatchPlan {
    fn context(&self) -> &BatchContext {
        self.context()
    }
    fn transaction_count(&self) -> usize {
        self.transaction_count()
    }
    fn canonical_transaction(&self, index: usize) -> Result<std::borrow::Cow<'_, [u8]>> {
        self.canonical_transaction(index)
    }
    fn declared_access(&self) -> &[DeclaredAccess] {
        self.declared_access()
    }
}

fn encode_plan(out: &mut Encoder, plan: &BatchPlan, budget: PacketBudget) -> Result<()> {
    ensure!(
        plan.transaction_count() <= budget.max_transactions
            && plan.declared_access().len() <= budget.max_access_keys,
        "candidate plan counts exceed budget"
    );
    ensure!(
        plan.max_transaction_bytes() <= budget.max_transaction_bytes
            && plan.canonical_body_bytes() <= budget.max_bytes,
        "candidate transaction bytes exceed budget"
    );
    encode_body(out, plan)
}

fn encode_body(out: &mut Encoder, plan: &impl ReceiptBody) -> Result<()> {
    let c = plan.context();
    out.u64(c.chain_id)?;
    for hash in [
        c.genesis_config_commitment,
        c.protocol_commitment,
        c.business_program,
    ] {
        out.put(&hash)?;
    }
    out.put(&c.semantic_version.to_be_bytes())?;
    out.put(&c.effect_contract)?;
    out.put(&c.parent_block_hash)?;
    out.u64(c.parent_height)?;
    out.put(&c.parent_state_root)?;
    out.put(&c.parent_receipt_root)?;
    out.u64(c.parent_state_version)?;
    out.put(&c.receipt_codec)?;
    out.u64(c.height)?;
    out.u64(c.slot)?;
    out.u64(c.timestamp_unix_ms)?;
    out.u64(plan.transaction_count() as u64)?;
    for index in 0..plan.transaction_count() {
        // The existing archive requires canonical bytes. Project one row at
        // this codec boundary, not an expanded batch during candidate binding.
        let raw = plan.canonical_transaction(index)?;
        out.frame(raw.as_ref())?;
    }
    out.u64(plan.declared_access().len() as u64)?;
    for access in plan.declared_access() {
        out.frame(&access.key)?;
        out.put(&[u8::from(access.may_put) | (u8::from(access.may_delete) << 1)])?;
    }
    Ok(())
}

fn decode_plan(input: &mut Reader<'_>, budget: PacketBudget) -> Result<BatchPlan> {
    let context = BatchContext {
        chain_id: input.u64()?,
        genesis_config_commitment: input.hash()?,
        protocol_commitment: input.hash()?,
        business_program: input.hash()?,
        semantic_version: input.u32()?,
        effect_contract: input.hash()?,
        parent_block_hash: input.hash()?,
        parent_height: input.u64()?,
        parent_state_root: input.hash()?,
        parent_receipt_root: input.hash()?,
        parent_state_version: input.u64()?,
        receipt_codec: input.hash()?,
        height: input.u64()?,
        slot: input.u64()?,
        timestamp_unix_ms: input.u64()?,
    };
    ensure!(
        (context.business_program == program_id()
            && context.receipt_codec == receipt_codec()
            && context.semantic_version == SEMANTIC_VERSION)
            || uca::is_profile(&context)
            || application::is_profile(&context)
            || registration::is_profile(&context)
            || nov_privacy::is_spend_profile(&context)
            || note_state::is_payment_profile(&context),
        "unsupported candidate business/receipt profile"
    );
    let count = input.count(budget.max_transactions, 9)?;
    let mut raw = Vec::with_capacity(count);
    for _ in 0..count {
        raw.push(input.frame(budget.max_transaction_bytes)?.to_vec());
    }
    let count = input.count(budget.max_access_keys, 10)?;
    let mut access = Vec::with_capacity(count);
    for _ in 0..count {
        let key = input.frame(256)?.to_vec();
        if let Some(previous) = access.last() {
            let previous: &DeclaredAccess = previous;
            ensure!(
                previous.key < key,
                "candidate access keys not canonical unique order"
            );
        }
        let flags = input.take(1)?[0];
        ensure!(flags & !3 == 0, "candidate access flags invalid");
        access.push(DeclaredAccess {
            key,
            may_put: flags & 1 != 0,
            may_delete: flags & 2 != 0,
        });
    }
    // Archives carry the complete canonical plan, including the system
    // non-membership read. Verify its exact permissions before letting
    // BatchPlan rederive it. Never normalize a missing or writable guard.
    if crate::native_pipeline::business::uca_registration::supports_paid_enrollment(&context)
        && raw
            .iter()
            .any(|r| novovm_protocol::native_economics::reward::packet::is_packet(r) ||
            (crate::native_pipeline::business::uca_registration::supports_deferred_enrollment(&context) &&
            novovm_protocol::native_economics::reward::packet::is_economic_wire(r)))
    {
        take_reward_guard(&mut access)?;
        return BatchPlan::from_archived_origin(context, raw, access, budget.plan());
    }
    BatchPlan::new(context, raw, access, budget.plan())
}

fn take_reward_guard(access: &mut Vec<DeclaredAccess>) -> Result<()> {
    let key = novovm_protocol::native_economics::NativeEconomicStateV1::STATE_KEY;
    let i = access
        .binary_search_by(|d| d.key.as_slice().cmp(key))
        .map_err(|_| anyhow::anyhow!("missing archived reward non-membership guard"))?;
    ensure!(
        !access[i].may_put && !access[i].may_delete,
        "writable archived reward non-membership guard"
    );
    access.remove(i);
    Ok(())
}

#[test]
fn archived_reward_guard_requires_exact_read_only_access() {
    let key = novovm_protocol::native_economics::NativeEconomicStateV1::STATE_KEY;
    for (may_put, may_delete) in [(true, false), (false, true), (true, true), (false, false)] {
        let mut access = vec![DeclaredAccess {
            key: key.to_vec(),
            may_put,
            may_delete,
        }];
        assert_eq!(
            take_reward_guard(&mut access).is_ok(),
            !may_put && !may_delete
        );
        assert_eq!(access.is_empty(), !may_put && !may_delete);
    }
    assert!(take_reward_guard(&mut Vec::new()).is_err());
}

struct Decoded {
    plan: BatchPlan,
    state_root: NodeHash,
    receipt_commitment: NodeHash,
    statement_commitment: NodeHash,
    node_hashes: Vec<NodeHash>,
    receipts: Vec<Vec<u8>>,
    spend_outputs: Option<Vec<SpendOutput>>,
}

fn decode_document(bytes: &[u8], id: NodeHash, budget: PacketBudget) -> Result<Decoded> {
    ensure!(
        bytes.len() <= budget.max_bytes,
        "candidate document exceeds budget"
    );
    let mut input = Reader::new(bytes);
    let magic = input.take(8)?;
    ensure!(
        magic == DOCUMENT_MAGIC
            || magic == UCA_DOCUMENT_MAGIC
            || magic == APPLICATION_DOCUMENT_MAGIC
            || magic == V4_ASSET_DOCUMENT_MAGIC
            || magic == REGISTRATION_DOCUMENT_MAGIC
            || magic == STAGED_CONFIDENTIAL_DOCUMENT_MAGIC
            || magic == STAGED_PRIVATE_PAYMENT_DOCUMENT_MAGIC,
        "unsupported candidate document codec"
    );
    ensure!(input.hash()? == id, "candidate document identity mismatch");
    let plan = decode_plan(&mut input, budget)?;
    let composite =
        application::is_profile(plan.context()) || registration::is_profile(plan.context());
    let is_uca = magic == UCA_DOCUMENT_MAGIC || magic == V4_ASSET_DOCUMENT_MAGIC;
    ensure!(
        if note_state::is_payment_profile(plan.context()) {
            magic == STAGED_PRIVATE_PAYMENT_DOCUMENT_MAGIC
        } else if nov_privacy::is_spend_profile(plan.context()) {
            magic == STAGED_CONFIDENTIAL_DOCUMENT_MAGIC
        } else if registration_body(&plan)? {
            magic == REGISTRATION_DOCUMENT_MAGIC
        } else if composite {
            magic == APPLICATION_DOCUMENT_MAGIC || magic == V4_ASSET_DOCUMENT_MAGIC
        } else {
            (magic == UCA_DOCUMENT_MAGIC && uca::is_profile(plan.context()))
                || (magic == DOCUMENT_MAGIC && !uca::is_profile(plan.context()))
        },
        "candidate document/profile mismatch"
    );
    ensure!(
        plan.commitment() == id,
        "candidate reconstructed plan commitment mismatch"
    );
    let state_root = input.hash()?;
    ensure!(
        state_root != [0; 32],
        "candidate output root must be nonzero"
    );
    let receipt_commitment = input.hash()?;
    let statement_commitment = input.hash()?;
    let count = input.count(budget.max_nodes.min(TREE_MAX_NODES), 32)?;
    let mut node_hashes = Vec::with_capacity(count);
    for _ in 0..count {
        let hash = input.hash()?;
        ensure!(
            node_hashes.last().is_none_or(|previous| *previous < hash),
            "candidate node manifest is not sorted unique"
        );
        node_hashes.push(hash);
    }
    let count = input.count(budget.max_transactions, 9)?;
    ensure!(
        count == plan.transaction_count(),
        "candidate receipt/body count mismatch"
    );
    let mut receipts = Vec::with_capacity(count);
    for _ in 0..count {
        let limit = budget
            .max_receipt_bytes
            .checked_sub(if is_uca { 32 } else { 0 })
            .context("UCA receipt budget too small")?;
        receipts.push(input.frame(limit)?.to_vec());
    }
    let spend_outputs = if is_uca {
        Some(decode_spend_outputs(&mut input, budget, receipts.len())?)
    } else {
        None
    };
    input.finish()?;
    validate_effects(
        &plan,
        state_root,
        &receipts,
        spend_outputs.as_deref(),
        (receipt_commitment, statement_commitment),
        budget,
        None,
    )?;
    Ok(Decoded {
        plan,
        state_root,
        receipt_commitment,
        statement_commitment,
        node_hashes,
        receipts,
        spend_outputs,
    })
}

fn registration_body(plan: &BatchPlan) -> Result<bool> {
    Ok(registration::is_profile(plan.context())
        && plan.canonical_transaction(0)?.starts_with(b"NUIR"))
}

// Shared structural/economic checks, not signature verification or authority.
// Recovery reaches this only after independently decoding and hashing the plan;
// preparation carries the original immutable plan produced by execution.
fn validate_effects(
    plan: &BatchPlan,
    state_root: NodeHash,
    receipts: &[Vec<u8>],
    spend_outputs: Option<&[SpendOutput]>,
    commitments: (NodeHash, NodeHash),
    budget: PacketBudget,
    projection: Option<&mut ReceiptProjections>,
) -> Result<()> {
    let context = plan.context();
    let is_uca = uca::is_profile(context);
    let composite = application::is_profile(context) || registration::is_profile(context);
    let registration = registration_body(plan)?;
    let confidential = nov_privacy::is_spend_profile(context);
    let private_payment = note_state::is_payment_profile(context);
    ensure!(
        private_payment
            || confidential
            || is_uca
            || composite
            || (context.business_program == program_id()
                && context.receipt_codec == receipt_codec()
                && context.semantic_version == SEMANTIC_VERSION),
        "unsupported candidate business/receipt profile"
    );
    ensure!(
        (composite || is_uca == spend_outputs.is_some())
            && !(registration && spend_outputs.is_some()),
        "candidate document/profile mismatch"
    );
    ensure!(
        state_root != [0; 32],
        "candidate output root must be nonzero"
    );
    if private_payment {
        private_payment::validate_receipts(plan, receipts, budget)?;
    } else if confidential {
        confidential::validate_receipts(plan, receipts)?;
    } else if let Some(outputs) = spend_outputs {
        uca::validate_receipts(
            plan,
            receipts,
            outputs,
            budget,
            projection.map(|p| &mut p.assets),
        )?;
    } else if registration {
        registration::validate_receipts(plan, receipts)?;
    } else if composite {
        application::validate_receipts(
            plan,
            receipts,
            budget,
            projection.map(|p| &mut p.application),
        )?;
    } else {
        validate_receipts(plan, receipts, budget, projection.map(|p| &mut p.assets))?;
    }
    verify_commitments(
        plan.commitment(),
        state_root,
        context.receipt_codec,
        receipts,
        spend_outputs,
        commitments,
    )
}

fn verify_commitments(
    plan_id: NodeHash,
    state_root: NodeHash,
    codec: NodeHash,
    receipts: &[Vec<u8>],
    spend_outputs: Option<&[SpendOutput]>,
    (receipt_commitment, statement_commitment): (NodeHash, NodeHash),
) -> Result<()> {
    ensure!(
        uca::receipt_hash_with_spend(codec, receipts, spend_outputs) == receipt_commitment,
        "candidate ordered receipt commitment mismatch"
    );
    ensure!(
        statement_hash(plan_id, state_root, receipt_commitment) == statement_commitment,
        "candidate execution statement mismatch"
    );
    Ok(())
}

#[derive(Default)]
struct ReceiptProjections {
    assets: Vec<ReceiptProjection>,
    application: Vec<ApplicationReceiptProjection>,
}

/// Exact decoded receipt only. A packet cannot establish finality or an active grant.
pub(crate) struct ApplicationReceiptProjection {
    pub(crate) receipt: novovm_protocol::uca_application::ApplicationGrantReceiptV1,
    #[cfg(feature = "consensus-qualification")]
    pub(crate) raw_hash: NodeHash,
}

/// Read-only projection; never execution, publication or signing authority.
/// Retains no strings or separate nonce vector. Amounts preserve all 128 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReceiptProjection {
    pub tx_hash: NodeHash,
    pub signer_identity: NodeHash,
    pub nonce_after: u64,
    pub success: bool,
    pub charged_fee: u128,
}
impl ReceiptProjection {
    #[cfg(test)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        let (receipt, tail): (ReceiptRef<'_>, _) = postcard::take_from_bytes(bytes)?;
        ensure!(tail.is_empty(), "trailing executed receipt bytes");
        Ok(Self::from_receipt(&receipt))
    }

    fn from_receipt(receipt: &ReceiptRef<'_>) -> Self {
        Self {
            tx_hash: receipt.tx_hash,
            signer_identity: receipt.signer_identity,
            nonce_after: receipt.delta.nonce_after,
            success: receipt.failure.is_none() && receipt.fee_failure.is_none(),
            charged_fee: receipt.delta.fee_funding_delta,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ReceiptView {
    pub tx_hash: NodeHash,
    pub signer_identity: NodeHash,
    pub nonce_after: u64,
    pub success: bool,
    pub charged_fee: String,
}

pub(crate) fn decode_asset_receipt_view(bytes: &[u8]) -> Result<ReceiptView> {
    let (receipt, tail): (ReceiptRef<'_>, _) = postcard::take_from_bytes(bytes)?;
    ensure!(tail.is_empty(), "trailing receipt bytes");
    Ok(ReceiptView {
        tx_hash: receipt.tx_hash,
        signer_identity: receipt.signer_identity,
        nonce_after: receipt.delta.nonce_after,
        success: receipt.failure.is_none() && receipt.fee_failure.is_none(),
        charged_fee: receipt.delta.fee_funding_delta.to_string(),
    })
}

// Borrow the variable-length account/string fields before allocating them.
// These private mirrors describe the explicit nov-receipt v1 codec only; they
// cannot construct public executed/authenticated capabilities.
#[derive(Serialize, Deserialize)]
struct BalanceRef<'a> {
    #[serde(borrow)]
    account: &'a [u8],
    before: u128,
    after: u128,
}
#[derive(Serialize, Deserialize)]
struct DeltaRef<'a> {
    tx_hash: NodeHash,
    #[serde(borrow)]
    payer: BalanceRef<'a>,
    #[serde(borrow)]
    recipient: BalanceRef<'a>,
    #[serde(borrow)]
    nonce_identity: &'a str,
    nonce_before: u64,
    nonce_after: u64,
    fee_funding_delta: u128,
}
#[derive(Serialize, Deserialize)]
enum ErrorRef {
    MissingNonceIdentity,
    NonceMismatch { expected: u64, provided: u64 },
    NonceExhausted,
    FeeCapExceeded { approved_fee: u128, fee_cap: u128 },
    DebitOverflow,
    InsufficientFunds { available: u128, required: u128 },
    RecipientOverflow,
    InconsistentSelfBalance,
    FeeFundingOverflow,
}
#[derive(Serialize, Deserialize)]
enum FailureRef<'a> {
    Fee(#[serde(borrow)] &'a str),
    Business(ErrorRef),
    Authorization(#[serde(borrow)] &'a str),
}
#[derive(Serialize, Deserialize)]
struct JournalRef<'a> {
    seq: u64,
    unix_ms: u128,
    tx_hash: NodeHash,
    #[serde(borrow)]
    payer: &'a [u8],
    source_amount: u128,
    settled_nov: u128,
    reserve_bucket_delta_nov: u128,
    fee_bucket_delta_nov: u128,
    risk_buffer_delta_nov: u128,
    policy_version: u32,
    #[serde(borrow)]
    policy_source: &'a str,
    #[serde(borrow)]
    policy_contract_id: &'a str,
    policy_threshold_state: ThresholdState,
    #[serde(borrow)]
    policy_constrained_strategy: &'a str,
}
#[derive(Serialize, Deserialize)]
struct ReceiptRef<'a> {
    tx_hash: NodeHash,
    signer_identity: NodeHash,
    #[serde(borrow)]
    delta: DeltaRef<'a>,
    #[serde(borrow)]
    failure: Option<FailureRef<'a>>,
    quote: Option<FeeQuote>,
    fee_failure: Option<FeeFailure>,
    #[serde(borrow)]
    journal: Option<JournalRef<'a>>,
    clear_clearing_candidates: bool,
}

fn identity_hex(identity: &NodeHash) -> String {
    use std::fmt::Write;
    let mut value = String::with_capacity(64);
    for byte in identity {
        write!(&mut value, "{byte:02x}").expect("String write cannot fail");
    }
    value
}

fn validate_receipts(
    plan: &impl ReceiptBody,
    receipts: &[Vec<u8>],
    budget: PacketBudget,
    mut projection: Option<&mut Vec<ReceiptProjection>>,
) -> Result<()> {
    let mut hashes = BTreeSet::new();
    let mut nonces = BTreeMap::new();
    let mut journal_seq: Option<u64> = None;
    ensure!(
        receipts.len() == plan.transaction_count(),
        "candidate receipt/body count mismatch"
    );
    for (index, bytes) in receipts.iter().enumerate() {
        let raw = plan.canonical_transaction(index)?;
        let transaction = decode_transfer_v3(raw.as_ref(), budget.max_transaction_bytes)?;
        ensure!(
            transaction.chain_id == plan.context().chain_id,
            "candidate transaction chain mismatch"
        );
        for asset in [&transaction.asset, &transaction.fee_policy.pay_asset] {
            ensure!(
                asset.trim().is_empty() || asset.trim().eq_ignore_ascii_case("NOV"),
                "unsupported persisted candidate asset"
            );
        }
        let tx_hash = canonical_tx_hash(&transaction)?;
        ensure!(
            hashes.insert(tx_hash),
            "candidate duplicate canonical transaction"
        );
        let public_key = &transaction.signature[..32];
        ensure!(
            if transaction.from.len() == 20 {
                transaction.from == Sha256::digest(public_key)[12..]
            } else {
                transaction.from == public_key
            },
            "candidate signer/account relation mismatch"
        );
        let mut identity = Sha256::new();
        identity.update(b"novovm-native-auth-nonce-identity-v1");
        identity.update(transaction.chain_id.to_be_bytes());
        identity.update(b"novovm-native-auth/ed25519-public-key/v2\0");
        identity.update(public_key);
        let identity: NodeHash = identity.finalize().into();
        let (receipt, trailing): (ReceiptRef<'_>, _) =
            postcard::take_from_bytes(bytes).context("decode candidate receipt")?;
        ensure!(
            trailing.is_empty() && postcard::to_allocvec(&receipt)? == *bytes,
            "noncanonical candidate receipt bytes"
        );
        ensure!(
            !matches!(&receipt.failure, Some(FailureRef::Authorization(_))),
            "UCA authorization result cannot use the V3 receipt contract"
        );
        ensure!(
            receipt.tx_hash == tx_hash
                && receipt.delta.tx_hash == tx_hash
                && receipt.signer_identity == identity
                && receipt.delta.nonce_identity == identity_hex(&identity),
            "candidate receipt transaction/signer binding mismatch"
        );
        ensure!(
            receipt.delta.payer.account == transaction.from
                && receipt.delta.recipient.account == transaction.to,
            "candidate receipt account binding mismatch"
        );
        let after = transaction
            .nonce
            .checked_add(1)
            .context("candidate signer nonce exhausted")?;
        ensure!(
            receipt.delta.nonce_before == transaction.nonce && receipt.delta.nonce_after == after,
            "candidate receipt nonce transition mismatch"
        );
        if let Some(expected) = nonces.insert(identity, after) {
            ensure!(
                expected == transaction.nonce,
                "candidate signer nonce order mismatch"
            );
        }
        validate_fee_receipt(
            &receipt,
            tx_hash,
            &transaction.from,
            transaction.amount,
            plan.context(),
            &mut journal_seq,
        )?;
        if let Some(projection) = projection.as_deref_mut() {
            projection.push(ReceiptProjection::from_receipt(&receipt));
        }
    }
    Ok(())
}

fn validate_fee_receipt(
    receipt: &ReceiptRef<'_>,
    tx_hash: NodeHash,
    payer: &[u8],
    amount: u128,
    context: &BatchContext,
    journal_seq: &mut Option<u64>,
) -> Result<()> {
    if let Some(quote) = &receipt.quote {
        quote.validate()?;
        ensure!(
            quote.amount_fee_v3.is_none() || quote.basis_amount == Some(amount),
            "candidate proportional quote basis differs from signed amount"
        );
    }
    match (&receipt.failure, &receipt.fee_failure) {
        (Some(FailureRef::Fee(reason)), Some(fee)) => {
            ensure!(
                *reason == fee.reason && reason.len() <= 512,
                "candidate fee rejection mismatch"
            );
        }
        (Some(FailureRef::Fee(_)), None) | (_, Some(_)) => {
            anyhow::bail!("candidate fee rejection incomplete")
        }
        _ => {}
    }
    ensure!(
        receipt.clear_clearing_candidates == receipt.journal.is_some(),
        "candidate fee journal/clear mismatch"
    );
    if let Some(journal) = &receipt.journal {
        ensure!(
            receipt.fee_failure.is_none()
                && journal.tx_hash == tx_hash
                && journal.payer == payer
                && journal.unix_ms == u128::from(context.timestamp_unix_ms)
                && journal.seq > 0
                && journal.policy_version > 0,
            "candidate journal identity mismatch"
        );
        ensure!(
            journal.policy_source.len() <= 128
                && journal.policy_constrained_strategy.len() <= 128
                && journal.policy_contract_id.len() <= 2048,
            "candidate journal metadata exceeds bound"
        );
        ensure!(
            journal.source_amount == journal.settled_nov
                && journal.settled_nov == receipt.delta.fee_funding_delta
                && receipt
                    .quote
                    .as_ref()
                    .is_some_and(|quote| quote.nov_amount == journal.settled_nov),
            "candidate journal fee amount mismatch"
        );
        ensure!(
            journal
                .reserve_bucket_delta_nov
                .checked_add(journal.fee_bucket_delta_nov)
                .and_then(|sum| sum.checked_add(journal.risk_buffer_delta_nov))
                == Some(journal.settled_nov),
            "candidate journal split mismatch"
        );
        if let Some(previous) = *journal_seq {
            ensure!(
                previous.checked_add(1) == Some(journal.seq),
                "candidate fee journal sequence mismatch"
            );
        }
        *journal_seq = Some(journal.seq);
    } else {
        ensure!(
            receipt.delta.fee_funding_delta == 0 && receipt.fee_failure.is_some(),
            "candidate missing charged-fee journal or rejection"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "packet/tests/native_v4.rs"]
mod native_v4;
