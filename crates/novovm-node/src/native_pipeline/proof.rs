//! Complete direct-NOV business relation for a separately trusted zkVM image.
//!
//! This is NOT a second native executor or a proof/finality certificate. The
//! native path retains AOEM component scheduling. The guest checks signatures,
//! derives access declarations, authenticates the parent frontier and runs the
//! SAME economic reducer/tree update, exporting only public commitments.
//!
//! The verifier must independently choose both its trusted image and expected
//! journal (exact raw plan/config/authoritative parent and candidate outputs).
//! Proving a transition from a claimed parent cannot make that parent canonical.
//! This relation does not bind the physical candidate document or its location,
//! and does not by itself enable a mainchain proof policy.

use crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy;
use crate::native_pipeline::business::nov_transfer_batch::{ExecutedNovBatch, NovTransferPlan};
use crate::native_pipeline::execution::plan::{BatchContext, BatchPlan, PlanBudget};
use crate::native_pipeline::ingress::batch::{authenticate_batch_for_proof, AuthenticationBudget};
use crate::native_pipeline::state::frontier::CaptureBudget;
use crate::native_pipeline::state::tree::NodeHash;
use anyhow::{ensure, Context, Result};

// Preserve the direct-backend adapter and its counterexamples as diagnostics,
// not as a backend-specific product API or an implicit node service.
#[cfg(test)]
mod receipt;
pub mod uca_authority;
#[cfg(feature = "iroh-transport")]
#[path = "proof/uca_authority/native.rs"]
mod uca_native;
#[cfg(feature = "iroh-transport")]
pub(crate) mod uca_replay;
mod wire;
#[cfg(test)]
pub use receipt::{ExecutionProofPins, VerifiedExecutionReceipt};

/// Guest resource profile, NOT a production block-size or proof-mandatory rule.
/// Larger native batches are not silently split, accepted or claimed proven.
// Four bytes of guest stdin length framing also count toward the AOEM ABI cap.
pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024 - 4;
pub const MAX_TRANSACTIONS: usize = 1024;
pub const MAX_TRANSACTION_BYTES: usize = 64 * 1024;
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_POLICY_BYTES: usize = 2048;
pub const JOURNAL_BYTES: usize = 8 + 4 * 32 + 2 * 8;
const JOURNAL_MAGIC: &[u8; 8] = b"NVEXEC01";

pub(crate) fn capture_budget() -> CaptureBudget {
    CaptureBudget {
        keys: 4096,
        nodes: 16_384,
        bytes: 5 * 1024 * 1024,
    }
}

fn auth_budget() -> AuthenticationBudget {
    AuthenticationBudget {
        transactions: MAX_TRANSACTIONS,
        transaction_bytes: MAX_TRANSACTION_BYTES,
        body_bytes: MAX_BODY_BYTES,
    }
}

fn plan_budget() -> PlanBudget {
    PlanBudget {
        transactions: MAX_TRANSACTIONS,
        transaction_bytes: MAX_TRANSACTION_BYTES,
        body_bytes: MAX_BODY_BYTES,
        access_keys: capture_budget().keys,
    }
}

/// Expected public bytes, NOT evidence that a prover or AOEM was called.
/// No constructor accepts arbitrary caller-provided output roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionJournalV1 {
    plan: NodeHash,
    post_state: NodeHash,
    receipts: NodeHash,
    execution: NodeHash,
    transactions: u64,
    state_version: u64,
}

impl ExecutionJournalV1 {
    #[cfg(any(test, feature = "iroh-transport"))]
    pub(in crate::native_pipeline) fn from_certified_statement(
        plan: NodeHash,
        post_state: NodeHash,
        receipts: NodeHash,
        execution: NodeHash,
        transactions: u64,
        state_version: u64,
    ) -> Self {
        Self {
            plan,
            post_state,
            receipts,
            execution,
            transactions,
            state_version,
        }
    }

    /// Expected bytes from this pipeline's immutable, durably completed local
    /// candidate. This does not make its parent canonical or grant finality.
    pub fn from_candidate(
        candidate: &crate::native_pipeline::pipeline::DurableCandidate,
    ) -> Result<Self> {
        Self::from_packet(candidate.packet())
    }

    fn from_packet(
        packet: &crate::native_pipeline::persistence::PreparedCandidate,
    ) -> Result<Self> {
        let transactions = u64::try_from(packet.transaction_count())?;
        Ok(Self {
            plan: packet.plan_commitment(),
            post_state: packet.state_root(),
            receipts: packet.receipt_batch_commitment(),
            execution: packet.statement_commitment(),
            transactions,
            state_version: packet
                .context()
                .parent_state_version
                .checked_add(transactions)
                .context("execution proof state version overflow")?,
        })
    }

    pub fn from_executed(batch: &ExecutedNovBatch) -> Result<Self> {
        let transactions = u64::try_from(batch.receipts().len())?;
        let state_version = batch
            .effects()
            .context()
            .parent_state_version
            .checked_add(transactions)
            .context("execution proof state version overflow")?;
        Ok(Self {
            plan: batch.effects().plan_commitment(),
            post_state: batch.effects().update().root(),
            receipts: batch.receipt_batch_commitment(),
            execution: batch.statement_commitment(),
            transactions,
            state_version,
        })
    }

    pub fn encode(&self) -> [u8; JOURNAL_BYTES] {
        let mut out = [0; JOURNAL_BYTES];
        out[..8].copy_from_slice(JOURNAL_MAGIC);
        for (index, hash) in [self.plan, self.post_state, self.receipts, self.execution]
            .iter()
            .enumerate()
        {
            out[8 + index * 32..8 + (index + 1) * 32].copy_from_slice(hash);
        }
        out[136..144].copy_from_slice(&self.transactions.to_be_bytes());
        out[144..152].copy_from_slice(&self.state_version.to_be_bytes());
        out
    }
}

pub(crate) fn encode_input(
    plan: &BatchPlan,
    policy: &DirectNovFeePolicy,
    witness: &[u8],
) -> Result<Vec<u8>> {
    wire::encode(plan, policy, witness)
}

#[cfg(all(test, feature = "iroh-transport"))]
pub(crate) fn encode_uca_replay_input(
    plan: &BatchPlan,
    policy: &DirectNovFeePolicy,
    witness: &[u8],
) -> Result<Vec<u8>> {
    wire::encode_uca_replay(plan, policy, witness)
}

/// Run in the guest/proof worker only. It returns bytes, never an ExecutedNovBatch
/// that could masquerade as native AOEM execution in candidate persistence.
pub fn execute_to_journal(input: &[u8]) -> Result<ExecutionJournalV1> {
    let wire::Input {
        context,
        raw,
        policy,
        witness,
    } = wire::decode(input)?;
    let authenticated = authenticate_batch_for_proof(context.chain_id, raw, auth_budget())?;
    let plan = NovTransferPlan::compile(authenticated, context, policy, plan_budget())?;
    let batch = plan
        .capture_witness(witness, capture_budget())?
        .execute_for_proof()?;
    ExecutionJournalV1::from_executed(&batch)
}

#[cfg(test)]
pub(crate) mod tests;
