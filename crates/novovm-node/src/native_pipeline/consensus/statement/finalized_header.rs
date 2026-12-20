//! Wire evidence for the original signed block statement and its state root.
use super::{BatchContext, BlockStatement, ConsensusContext, Hash, ParentPoint, ValidatorSet};
use crate::native_pipeline::consensus::{wire, ArchiveBlock};
use anyhow::{ensure, Context, Result};
use novovm_consensus::round_bft::VerifiedDecision;
use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 8] = b"NVFHDR01";
pub(crate) const MAX_BYTES: usize = 1024 + 2 * wire::MAX_WIRE_BYTES;

#[derive(Deserialize, Serialize)]
struct Header {
    execution: BatchContext,
    candidate_id: Hash,
    state_root: Hash,
    receipt_batch_commitment: Hash,
    execution_statement: Hash,
    document_digest: Hash,
    transaction_count: u64,
}

/// Produced only after authenticating the exact executed block against an
/// independently selected parent, validator set, proposal and Precommit QC.
pub(crate) struct VerifiedHeader {
    point: ParentPoint,
    statement: BlockStatement,
}

impl VerifiedHeader {
    pub(crate) fn transaction_count(&self) -> u64 {
        self.statement.transaction_count
    }

    pub(crate) fn point(&self) -> ParentPoint {
        self.point
    }

    pub(crate) fn execution_context(&self) -> &BatchContext {
        self.statement.execution_context()
    }

    #[cfg(any(test, feature = "iroh-transport"))]
    pub(crate) fn bind_execution_plan(
        &self,
        plan: &crate::native_pipeline::execution::plan::BatchPlan,
    ) -> Result<crate::native_pipeline::proof::ExecutionJournalV1> {
        let statement = &self.statement;
        ensure!(
            plan.context() == statement.execution_context()
                && plan.commitment() == statement.candidate_id
                && u64::try_from(plan.transaction_count())? == statement.transaction_count,
            "execution plan differs from the certified candidate"
        );
        Ok(self.execution_journal())
    }

    #[cfg(any(test, feature = "iroh-transport"))]
    fn execution_journal(&self) -> crate::native_pipeline::proof::ExecutionJournalV1 {
        let statement = &self.statement;
        crate::native_pipeline::proof::ExecutionJournalV1::from_certified_statement(
            statement.candidate_id,
            statement.state_root,
            statement.receipt_batch_commitment,
            statement.execution_statement,
            statement.transaction_count,
            statement.state_version,
        )
    }

    pub(crate) fn check_replayed_candidate(
        &self,
        candidate: &crate::native_pipeline::persistence::PreparedCandidate,
    ) -> Result<()> {
        ensure!(
            self.statement.matches_packet(candidate),
            "independent execution differs from the certified candidate"
        );
        Ok(())
    }

    pub(crate) fn candidate_id(&self) -> Hash {
        self.statement.candidate_id
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn consensus_context(&self) -> ConsensusContext {
        self.statement.consensus
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn check_recovered_candidate(
        &self,
        stored: &crate::native_pipeline::persistence::StoredCandidate,
    ) -> Result<()> {
        let statement = &self.statement;
        ensure!(
            self.execution_context() == stored.context()
                && statement.candidate_id == stored.candidate_id()
                && statement.state_root == stored.state_root()
                && statement.receipt_batch_commitment == stored.receipt_batch_commitment()
                && statement.execution_statement == stored.statement_commitment()
                && statement.document_digest == stored.document_digest()
                && self.transaction_count() == stored.raw_transactions().len() as u64,
            "locally replayed candidate differs from the certified block"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn timestamp_unix_ms(&self) -> u64 {
        self.statement.execution.timestamp_unix_ms
    }

    #[cfg(test)]
    pub(crate) fn direct_nov_expected_journal(
        &self,
        pinned_effect_contract: Hash,
    ) -> Result<crate::native_pipeline::proof::ExecutionJournalV1> {
        use crate::native_pipeline::business::nov_transfer_batch::{
            program_id, receipt_codec, SEMANTIC_VERSION,
        };
        let statement = &self.statement;
        let context = statement.execution_context();
        ensure!(
            context.business_program == program_id()
                && context.semantic_version == SEMANTIC_VERSION
                && context.receipt_codec == receipt_codec()
                && context.effect_contract == pinned_effect_contract,
            "certified block does not match the pinned direct NOV proof relation"
        );
        Ok(self.execution_journal())
    }
}

pub(crate) fn encode(block: &ArchiveBlock) -> Result<Vec<u8>> {
    let stored = block.stored();
    let header = Header {
        execution: *stored.context(),
        candidate_id: stored.candidate_id(),
        state_root: stored.state_root(),
        receipt_batch_commitment: stored.receipt_batch_commitment(),
        execution_statement: stored.statement_commitment(),
        document_digest: stored.document_digest(),
        transaction_count: u64::try_from(stored.raw_transactions().len())?,
    };
    encode_evidence(header, block.proposal(), block.certificate())
}

#[cfg(feature = "iroh-transport")]
pub(crate) fn check_spend_tip(spend: &BatchContext, tip: &ParentPoint) -> Result<()> {
    ensure!(
        tip.height.checked_add(1) == Some(spend.height)
            && tip.height == spend.parent_height
            && tip.block_hash == spend.parent_block_hash
            && tip.state_root == spend.parent_state_root
            && tip.receipt_batch_commitment == spend.parent_receipt_root
            && tip.state_version == spend.parent_state_version,
        "spend parent differs from the verified snapshot tip"
    );
    Ok(())
}

/// Only the independently verified snapshot index can supply this digest.
/// Compare a borrowed replay record without promoting it to a voting candidate.
#[cfg(feature = "iroh-transport")]
pub(crate) fn indexed_candidate<
    T: std::borrow::Borrow<crate::native_pipeline::persistence::StoredCandidate>,
>(
    bytes: &[u8],
    certified_digest: Hash,
    read: impl FnOnce(Hash, &BatchContext) -> Result<Option<T>>,
) -> Result<T> {
    use sha2::{Digest, Sha256};
    ensure!(
        Hash::from(Sha256::digest(bytes)) == certified_digest,
        "cached finalized header differs from its verified digest"
    );
    let (header, _): (Header, _) = postcard::take_from_bytes(
        bytes
            .strip_prefix(MAGIC)
            .context("unrecognized certified header")?,
    )?;
    let candidate = read(header.candidate_id, &header.execution)?
        .context("certified block body missing in archive")?;
    let stored = candidate.borrow();
    ensure!(
        &header.execution == stored.context()
            && header.candidate_id == stored.candidate_id()
            && header.state_root == stored.state_root()
            && header.receipt_batch_commitment == stored.receipt_batch_commitment()
            && header.execution_statement == stored.statement_commitment()
            && header.document_digest == stored.document_digest()
            && header.transaction_count == u64::try_from(stored.raw_transactions().len())?,
        "archived body differs from the verified header"
    );
    Ok(candidate)
}

/// The digest comes from the local read snapshot's independently verified
/// immutable header index. A body is servable only for that exact statement.
#[cfg(feature = "iroh-transport")]
pub(crate) fn archived_body(
    bytes: &[u8],
    certified_digest: Hash,
    read: impl FnOnce(
        Hash,
        &BatchContext,
    ) -> Result<Option<crate::native_pipeline::persistence::StoredCandidate>>,
) -> Result<Vec<u8>> {
    use crate::native_pipeline::{
        business::nov_privacy::note_state::is_payment_profile, consensus::transport,
        service::native_decode_limits,
    };
    let stored = indexed_candidate(bytes, certified_digest, read)?;
    if is_payment_profile(stored.context()) {
        return transport::encode(
            &transport::Message::Body {
                context: *stored.context(),
                raw_transactions: stored.raw_transactions().to_vec(),
            },
            private_payment_body_limits(),
        );
    }
    let limits = native_decode_limits(1, true);
    let body = transport::stored_body(&stored, limits)?;
    transport::encode(&body, limits)
}

#[cfg(feature = "iroh-transport")]
fn private_payment_plan_budget() -> crate::native_pipeline::execution::plan::PlanBudget {
    use crate::native_pipeline::{persistence::PacketBudget, service::native_asset_plan_budget};
    PacketBudget::default().private_payment_plan(native_asset_plan_budget())
}

#[cfg(feature = "iroh-transport")]
pub(crate) fn private_payment_body_limits() -> super::super::transport::DecodeLimits {
    use crate::native_pipeline::{
        consensus::transport::DecodeLimits,
        service::{native_asset_plan_budget, native_decode_limits},
    };
    use novovm_protocol::native_query::MAX_ARCHIVE_PROOF_BYTES;
    let plan = private_payment_plan_budget();
    let lane = native_decode_limits(native_asset_plan_budget().transactions, true);
    DecodeLimits {
        transactions: plan.transactions,
        transaction_bytes: plan.transaction_bytes,
        body_bytes: plan.body_bytes,
        message_bytes: lane.message_bytes.min(MAX_ARCHIVE_PROOF_BYTES),
    }
}

#[cfg(feature = "iroh-transport")]
pub(crate) fn decode_private_payment_body(
    header: &VerifiedHeader,
    bytes: &[u8],
) -> Result<Vec<Vec<u8>>> {
    use crate::native_pipeline::{
        business::nov_privacy::note_state::{is_payment_profile, PrivateNovBatchStatePlan},
        consensus::transport::{self, Message},
    };
    ensure!(
        is_payment_profile(header.execution_context()),
        "certified block does not use the private NOV payment profile"
    );
    let Message::Body {
        context,
        raw_transactions,
    } = transport::decode(bytes, private_payment_body_limits())?
    else {
        anyhow::bail!("certified private NOV block requires an ordered raw body");
    };
    ensure!(
        &context == header.execution_context()
            && u64::try_from(raw_transactions.len())? == header.transaction_count(),
        "downloaded private NOV body differs from the certified context or count"
    );
    // Reject bad bytes on the query side so another authenticated source can
    // be tried without submitting them to the execution owner.
    let (_, plan) =
        PrivateNovBatchStatePlan::new(context, raw_transactions, private_payment_plan_budget())?;
    header.bind_execution_plan(&plan)?;
    plan.into_raw_transactions()
}

fn encode_evidence(
    header: Header,
    proposal: &wire::Proposal,
    quorum: &wire::Quorum,
) -> Result<Vec<u8>> {
    let proposal = wire::encode_proposal(proposal)?;
    let precommits = wire::encode_quorum(quorum)?;
    let mut bytes = postcard::to_extend(&header, MAGIC.to_vec())?;
    bytes.extend_from_slice(&u32::try_from(proposal.len())?.to_be_bytes());
    bytes.extend(proposal);
    bytes.extend(precommits);
    ensure!(bytes.len() <= MAX_BYTES, "finalized header byte limit");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::{
        execution::plan::{BatchPlan, PlanBudget},
        persistence::{PacketBudget, PreparedCandidate},
        proof::{self, execute_to_journal},
    };
    use novovm_consensus::round_bft::test_vectors::{sign_proposal, sign_vote, FixtureSigningKey};

    #[test]
    fn certified_direct_nov_header_derives_the_exact_original_guest_journal() -> Result<()> {
        let fixture = proof::tests::fixture();
        let expected = execute_to_journal(&fixture.input)?;
        let executed_plan = fixture.executed.effects().plan();
        let execution = *executed_plan.context();
        let mut rows = executed_plan.canonical_transactions_for_test();
        let access = executed_plan.declared_access().to_vec();
        let budget = PlanBudget {
            transactions: rows.len(),
            transaction_bytes: executed_plan.max_transaction_bytes(),
            body_bytes: executed_plan.canonical_body_bytes(),
            access_keys: access.len(),
        };
        let exact_plan = BatchPlan::new(execution, rows.clone(), access.clone(), budget)?;
        rows.reverse();
        let reordered_plan = BatchPlan::new(execution, rows, access, budget)?;
        let packet = PreparedCandidate::from_executed(fixture.executed, PacketBudget::default())?;
        let key = FixtureSigningKey::from_bytes(&[46; 32]);
        let set = ValidatorSet::new_for_test(
            execution.chain_id,
            1,
            1,
            vec![wire::Validator::new(key.verifying_key().to_bytes(), 1)?],
        )?;
        let parent = ParentPoint {
            height: execution.parent_height,
            block_hash: execution.parent_block_hash,
            state_root: execution.parent_state_root,
            receipt_batch_commitment: execution.parent_receipt_root,
            state_version: execution.parent_state_version,
            decision_hash: [0; 32],
        };
        let context = ConsensusContext {
            chain_id: execution.chain_id,
            genesis_config_commitment: execution.genesis_config_commitment,
            protocol_commitment: execution.protocol_commitment,
            epoch: 1,
            validator_set_hash: set.hash(),
            height: execution.height,
            parent_block_hash: parent.block_hash,
            parent_decision_hash: parent.decision_hash,
        };
        let statement = BlockStatement::from_executed(&packet, context, &set, &parent)?;
        let proposal = sign_proposal(context, 0, statement.hash(), None, &set, &key)?;
        let vote = sign_vote(
            context,
            0,
            wire::Phase::Precommit,
            Some(statement.hash()),
            &set,
            &key,
        )?;
        let quorum = wire::Quorum::from_votes(&set, vec![vote])?;
        let header = |state_root| Header {
            execution,
            candidate_id: packet.candidate_id(),
            state_root,
            receipt_batch_commitment: packet.receipt_batch_commitment(),
            execution_statement: packet.statement_commitment(),
            document_digest: packet.document_digest(),
            transaction_count: u64::try_from(packet.transaction_count()).unwrap(),
        };
        let verified = verify(
            &encode_evidence(header(packet.state_root()), &proposal, &quorum)?,
            &set,
            context,
            &parent,
        )?;
        assert_eq!(
            verified
                .direct_nov_expected_journal(execution.effect_contract)?
                .encode(),
            expected.encode()
        );
        assert_eq!(
            verified.bind_execution_plan(&exact_plan)?.encode(),
            expected.encode()
        );
        assert!(verified.bind_execution_plan(&reordered_plan).is_err());
        assert_eq!(verified.timestamp_unix_ms(), execution.timestamp_unix_ms);
        assert!(verified.direct_nov_expected_journal([0x13; 32]).is_err());
        assert!(verify(
            &encode_evidence(header([0x75; 32]), &proposal, &quorum)?,
            &set,
            context,
            &parent
        )
        .is_err());
        Ok(())
    }
}

/// Neither the sender nor the wire can select the expected chain, set or parent.
pub(crate) fn verify(
    bytes: &[u8],
    set: &ValidatorSet,
    context: ConsensusContext,
    parent: &ParentPoint,
) -> Result<VerifiedHeader> {
    Ok(verify_with_decision(bytes, set, context, parent)?.0)
}

pub(crate) fn verify_with_decision(
    bytes: &[u8],
    set: &ValidatorSet,
    context: ConsensusContext,
    parent: &ParentPoint,
) -> Result<(VerifiedHeader, VerifiedDecision)> {
    ensure!(bytes.len() <= MAX_BYTES, "finalized header byte limit");
    ensure!(
        parent.height.checked_add(1) == Some(context.height),
        "header height skips verified parent"
    );
    let contents = bytes
        .strip_prefix(MAGIC)
        .context("unrecognized certified header")?;
    let (header, evidence): (Header, _) = postcard::take_from_bytes(contents)?;
    let (proposal_len, evidence) = evidence
        .split_first_chunk::<4>()
        .context("short header evidence")?;
    let (proposal, precommits) = evidence
        .split_at_checked(u32::from_be_bytes(*proposal_len) as usize)
        .context("short header proposal")?;
    ensure!(
        (1..=wire::MAX_WIRE_BYTES).contains(&proposal.len())
            && (1..=wire::MAX_WIRE_BYTES).contains(&precommits.len()),
        "header consensus evidence limit"
    );
    ensure!(
        header.transaction_count > 0
            && header.state_root != [0; 32]
            && header.receipt_batch_commitment != [0; 32]
            && header.document_digest != [0; 32],
        "invalid certified header fields"
    );
    let statement = BlockStatement {
        consensus: context,
        execution: header.execution,
        candidate_id: header.candidate_id,
        state_root: header.state_root,
        receipt_batch_commitment: header.receipt_batch_commitment,
        execution_statement: header.execution_statement,
        document_digest: header.document_digest,
        transaction_count: header.transaction_count,
        state_version: parent
            .state_version
            .checked_add(header.transaction_count)
            .context("header state version exhausted")?,
        hash: [0; 32],
    }
    .checked(set, parent)?;
    let (point, decision) = statement.verified_point(set, proposal, precommits)?;
    Ok((VerifiedHeader { point, statement }, decision))
}
