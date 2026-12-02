use super::{
    spend_domain, BatchContext, CaptureBudget, CapturedSpends, NodeHash, PlanBudget, RingMember,
    SpendCandidate, SpendPlan, StateNodeReader, TrustedRing, MAX_BATCH_TRANSACTIONS,
    MAX_TRANSACTION_BYTES, RING_SIZE,
};
use crate::native_pipeline::persistence::packet::{
    ReplayedConfidentialArchive, ReplayedConfidentialOutput,
};
use anyhow::{ensure, Context, Result};
use novovm_exec::{
    resident::classic_privacy::{FeeSealedStatement, FeeSealedTransaction, MAX_FEE_PROOF_BYTES},
    AoemExecFacade,
};
use std::collections::{BTreeMap, BTreeSet};

const MAGIC: &[u8; 8] = b"NOVFEE01";
const HEADER_BYTES: usize = MAGIC.len() + 4 + 2 + 7 * 32;

/// The canonical replay body retains the exact CLSAG transaction and fee
/// attachment. The packet is public and carries no wallet openings.
pub struct FeeSealedSpend<'a> {
    pub transaction: &'a [u8],
    pub fee_proof: &'a [u8],
    pub statement: FeeSealedStatement,
}

impl<'a> FeeSealedSpend<'a> {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let tx = self.as_aoem_input();
        let total = extent(tx.signed_transaction.len(), tx.fee_proof.len())?;
        let mut encoded = Vec::with_capacity(total);
        encoded.extend_from_slice(MAGIC);
        encoded.extend_from_slice(&(tx.signed_transaction.len() as u32).to_be_bytes());
        encoded.extend_from_slice(&(tx.fee_proof.len() as u16).to_be_bytes());
        for commitment in [
            tx.statement.spend_binding,
            tx.statement.transfer_amount,
            tx.statement.rounded_quote,
            tx.statement.charged_fee,
            tx.statement.authorized_cap,
            tx.statement.service_budget,
            tx.statement.network_budget,
        ] {
            encoded.extend_from_slice(&commitment);
        }
        encoded.extend_from_slice(tx.signed_transaction);
        encoded.extend_from_slice(tx.fee_proof);
        Ok(encoded)
    }

    fn as_aoem_input(&self) -> FeeSealedTransaction<'_> {
        FeeSealedTransaction {
            signed_transaction: self.transaction,
            statement: &self.statement,
            fee_proof: self.fee_proof,
        }
    }
}

fn extent(transaction: usize, proof: usize) -> Result<usize> {
    ensure!(
        (1..=MAX_TRANSACTION_BYTES).contains(&transaction)
            && (1..=MAX_FEE_PROOF_BYTES).contains(&proof),
        "sealed spend transaction or fee proof is outside the wire bounds"
    );
    let total = HEADER_BYTES + transaction + proof;
    ensure!(
        total <= MAX_TRANSACTION_BYTES,
        "sealed spend envelope is outside the NOV transaction byte limit"
    );
    Ok(total)
}

fn parse(envelope: &[u8]) -> Result<FeeSealedSpend<'_>> {
    ensure!(
        (HEADER_BYTES..=MAX_TRANSACTION_BYTES).contains(&envelope.len())
            && envelope.starts_with(MAGIC),
        "invalid sealed spend envelope"
    );
    let rest = &envelope[MAGIC.len()..];
    let (transaction_bytes, rest) = rest.split_first_chunk::<4>().context("sealed length")?;
    let (proof_bytes, rest) = rest
        .split_first_chunk::<2>()
        .context("sealed proof length")?;
    let transaction_bytes = u32::from_be_bytes(*transaction_bytes) as usize;
    let proof_bytes = usize::from(u16::from_be_bytes(*proof_bytes));
    ensure!(
        envelope.len() == extent(transaction_bytes, proof_bytes)?,
        "sealed spend has missing or trailing bytes"
    );
    let (statement, payload) = rest
        .split_first_chunk::<{ 7 * 32 }>()
        .context("missing sealed spend statement")?;
    let mut commitments = statement
        .chunks_exact(32)
        .map(|part| <[u8; 32]>::try_from(part).expect("one fixed-size commitment"));
    let mut next = || commitments.next().expect("seven statement commitments");
    let parsed = FeeSealedStatement {
        spend_binding: next(),
        transfer_amount: next(),
        rounded_quote: next(),
        charged_fee: next(),
        authorized_cap: next(),
        service_budget: next(),
        network_budget: next(),
    };
    let (transaction, proof) = payload.split_at(transaction_bytes);
    Ok(FeeSealedSpend {
        statement: parsed,
        transaction,
        fee_proof: proof,
    })
}

/// Resolve an inspected fee-sealed batch against an authenticated parent. This
/// type has no path to stage writes or emit a voting candidate.
pub struct FeeSealedSpendPlan(SpendPlan);

impl FeeSealedSpendPlan {
    pub fn from_transactions(
        runtime: &AoemExecFacade,
        context: BatchContext,
        transactions: Vec<Vec<u8>>,
        budget: PlanBudget,
    ) -> Result<Self> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len())
                && transactions.len() <= budget.transactions,
            "sealed NOV batch count is outside the verification bounds"
        );
        let mut body_bytes = 0usize;
        let parsed = transactions
            .iter()
            .map(|envelope| {
                body_bytes = body_bytes
                    .checked_add(envelope.len())
                    .context("sealed NOV body size overflow")?;
                ensure!(
                    envelope.len() <= budget.transaction_bytes && body_bytes <= budget.body_bytes,
                    "sealed NOV body budget exceeded"
                );
                parse(envelope)
            })
            .collect::<Result<Vec<_>>>()?;
        let requests: Vec<_> = parsed.iter().map(FeeSealedSpend::as_aoem_input).collect();
        let domain = spend_domain(context.chain_id, context.genesis_config_commitment);
        let locations = runtime.inspect_fee_sealed_spend_locations(&requests, domain)?;
        let candidates = transactions
            .into_iter()
            .zip(locations)
            .map(|(bytes, locations)| SpendCandidate::from_inspected(bytes, locations))
            .collect();
        Ok(Self(SpendPlan::new(context, candidates, budget)?))
    }

    pub fn capture(
        self,
        reader: &dyn StateNodeReader,
        budget: CaptureBudget,
    ) -> Result<CapturedFeeSealedSpends> {
        self.0.capture(reader, budget).map(CapturedFeeSealedSpends)
    }
}

pub struct CapturedFeeSealedSpends(CapturedSpends);

pub struct ResolvedFeeSealedSpend<'a> {
    pub spend: FeeSealedSpend<'a>,
    pub rings: Vec<TrustedRing>,
}

/// The original public rings and exact output records recovered by replay.
/// This contains no selected member, wallet opening, or finality proof.
pub struct ResolvedFeeSealedSpendWithOrigins<'a> {
    spend: ResolvedFeeSealedSpend<'a>,
    ring_origins: Vec<[ReplayedConfidentialOutput; RING_SIZE]>,
}

impl<'a> ResolvedFeeSealedSpendWithOrigins<'a> {
    pub fn spend(&self) -> &ResolvedFeeSealedSpend<'a> {
        &self.spend
    }

    pub fn ring_origins(&self) -> &[[ReplayedConfidentialOutput; RING_SIZE]] {
        &self.ring_origins
    }
}

impl CapturedFeeSealedSpends {
    pub fn resolve(&self) -> Result<(&NodeHash, Vec<ResolvedFeeSealedSpend<'_>>)> {
        let rings = self.0.resolve_rings()?;
        let transactions = self
            .0
            .input
            .plan()
            .raw_transactions_if_materialized()
            .context("sealed NOV plan has no materialized envelopes")?;
        ensure!(
            transactions.len() == rings.len(),
            "sealed NOV lookup count differs"
        );
        let resolved = transactions
            .iter()
            .zip(rings)
            .map(|(bytes, rings)| {
                Ok(ResolvedFeeSealedSpend {
                    spend: parse(bytes)?,
                    rings,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((&self.0.domain, resolved))
    }

    /// Add ordered source metadata to every member in every signed ring.
    /// The records are replay evidence and require certified history for
    /// admission. The same captured parent must supply the ring points.
    pub fn resolve_with_replayed_origins(
        &self,
        sources: &[&ReplayedConfidentialArchive<'_>],
    ) -> Result<(&NodeHash, Vec<ResolvedFeeSealedSpendWithOrigins<'_>>)> {
        let (domain, spends) = self.resolve()?;
        let indices = spends
            .iter()
            .flat_map(|spend| &spend.rings)
            .flat_map(|ring| &ring.members)
            .map(|member| member.output_index)
            .collect();
        let origins = collect_replayed_origins(self.0.input.plan().context(), sources, &indices)?;
        let spends = spends
            .into_iter()
            .map(|spend| {
                let ring_origins = spend
                    .rings
                    .iter()
                    .map(|ring| {
                        ring.members
                            .iter()
                            .map(|member| match_replayed_origin(member, &origins))
                            .collect::<Result<Vec<_>>>()?
                            .try_into()
                            .map_err(|_| anyhow::anyhow!("invalid replayed ring size"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(ResolvedFeeSealedSpendWithOrigins {
                    spend,
                    ring_origins,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((domain, spends))
    }
}

pub(super) fn collect_replayed_origins(
    context: &BatchContext,
    sources: &[&ReplayedConfidentialArchive<'_>],
    indices: &BTreeSet<u64>,
) -> Result<BTreeMap<u64, ReplayedConfidentialOutput>> {
    let mut origins = BTreeMap::new();
    for source in sources {
        for origin in source.output_origins_for_parent(context, indices)? {
            ensure!(
                origins.insert(origin.output_index, origin).is_none(),
                "multiple replayed sources for a confidential ring position"
            );
        }
    }
    ensure!(
        origins.len() == indices.len(),
        "replayed source is missing a confidential ring position"
    );
    Ok(origins)
}

pub(super) fn match_replayed_origin(
    member: &RingMember,
    origins: &BTreeMap<u64, ReplayedConfidentialOutput>,
) -> Result<ReplayedConfidentialOutput> {
    let origin = origins
        .get(&member.output_index)
        .context("replayed source is missing a confidential ring position")?;
    ensure!(
        origin.public_key == member.public_key && origin.commitment == member.commitment,
        "replayed confidential source differs from the captured ring member"
    );
    Ok(*origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_envelope_preserves_all_proof_bytes_and_checks_extent() -> Result<()> {
        // Framing test. AOEM authenticates the attachment on inspection.
        let statement = FeeSealedStatement {
            spend_binding: [1; 32],
            transfer_amount: [2; 32],
            rounded_quote: [3; 32],
            charged_fee: [4; 32],
            authorized_cap: [5; 32],
            service_budget: [6; 32],
            network_budget: [7; 32],
        };
        let mut bytes = FeeSealedSpend {
            transaction: &[10, 11, 12],
            statement,
            fee_proof: &[40, 41],
        }
        .encode()?;
        let decoded = parse(&bytes)?;
        assert_eq!(decoded.statement, statement);
        assert_eq!(decoded.transaction, &[10, 11, 12]);
        assert_eq!(decoded.fee_proof, &[40, 41]);
        assert!(parse(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(42);
        assert!(parse(&bytes).is_err());
        assert!(extent(MAX_TRANSACTION_BYTES, 1).is_err());
        assert!(extent(1, MAX_FEE_PROOF_BYTES + 1).is_err());
        Ok(())
    }
}
