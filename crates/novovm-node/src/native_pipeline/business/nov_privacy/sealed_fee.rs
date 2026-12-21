use super::{
    spend_domain, BatchContext, CaptureBudget, CapturedSpends, NodeHash, PlanBudget, RingMember,
    SpendCandidate, SpendInputHint, SpendPlan, StateNodeReader, TrustedRing,
    MAX_BATCH_TRANSACTIONS, MAX_INPUTS, MAX_TRANSACTION_BYTES, RING_SIZE,
};
use crate::native_pipeline::persistence::packet::{
    ReplayedConfidentialArchive, ReplayedConfidentialOutput,
};
use anyhow::{ensure, Context, Result};
#[cfg(feature = "iroh-transport")]
use novovm_exec::resident::classic_privacy::{
    ClassicFeeSealedVerifier, PublicFeeSealedTransaction, VerifiedFeeSealedBatch,
};
use novovm_exec::{
    resident::classic_privacy::{
        FeeSealedStatement, FeeSealedTransaction, VerifiedTransaction, WalletBackend,
        WalletFeePolicy, MAX_FEE_PROOF_BYTES,
    },
    AoemExecFacade,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use crate::native_pipeline::business::direct_nov_fee::{
    DirectNovFeePolicy, FeeRoundingV2, SplitRemainderV2,
};
use novovm_exec::resident::classic_privacy::{WalletFeeRounding, WalletFeeSplitRemainder};

impl DirectNovFeePolicy {
    /// Both the local review and AOEM replay use the same resolved policy.
    /// The caller must authenticate the policy at the certified parent.
    pub fn classic_wallet_policy(&self) -> Result<WalletFeePolicy> {
        self.validate()?;
        ensure!(!self.settlement_paused, "NOV settlement paused");
        let amount = self
            .amount_fee_v3
            .as_ref()
            .context("Classic requires proportional fees")?;
        ensure!(
            amount.minimum_fee_units <= u128::from(u64::MAX),
            "Classic fee minimum exceeds amount width"
        );
        Ok(WalletFeePolicy {
            rate_bps: amount.rate_bps.try_into()?,
            rounding: match amount.rounding {
                FeeRoundingV2::Floor => WalletFeeRounding::Floor,
                FeeRoundingV2::Ceil => WalletFeeRounding::Ceil,
            },
            minimum: amount.minimum_fee_units,
            maximum: amount.maximum_fee_units,
            service_share_bps: amount.service_share_bps.try_into()?,
            split_remainder: match amount.split_remainder {
                SplitRemainderV2::Service => WalletFeeSplitRemainder::Service,
                SplitRemainderV2::Network => WalletFeeSplitRemainder::Network,
            },
        })
    }
}

const MAGIC: &[u8; 8] = b"NOVFEE01";
const HEADER_BYTES: usize = MAGIC.len() + 4 + 2 + 7 * 32;
const RING_ORIGIN_DOMAIN: &[u8] = b"novovm/native-nov/ring-origin-statement/v1\0";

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
    let mut commitments = statement.as_chunks::<32>().0.iter().copied();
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
/// plan cannot emit a voting candidate. Staging requires joint authorization.
pub struct FeeSealedSpendPlan(SpendPlan);

impl FeeSealedSpendPlan {
    /// Wallet construction in the isolated one-grant-per-height prefix.
    /// All destinations and the fee cap must come from the same local review.
    /// This plan cannot be submitted as a signed payment.
    #[cfg(all(feature = "iroh-transport", feature = "isolated-classic-reward"))]
    #[allow(clippy::too_many_arguments)]
    pub fn from_grant(
        runtime: &AoemExecFacade,
        context: BatchContext,
        history: &mut crate::native_pipeline::service::network::ReadSnapshot,
        policy: &DirectNovFeePolicy,
        payer: NodeHash,
        spend: &zeroize::Zeroizing<[u8; 32]>,
        view: &zeroize::Zeroizing<[u8; 32]>,
        destinations: [&novovm_exec::nov_payment_proof::ClassicDestination; 3],
        transfer: u64,
        cap: u64,
        budget: PlanBudget,
    ) -> Result<Self> {
        use novovm_protocol::native_economics::{enrollment_amounts, EnrollmentFeeSource};
        ensure!(
            super::is_spend_profile(&context) && transfer > 0,
            "invalid grant spend profile or amount"
        );
        let terms = policy.classic_wallet_policy()?;
        let fees = policy
            .amount_fee_v3
            .as_ref()
            .context("missing proportional fee")?
            .confidential_witness(transfer, cap)?;
        let mut members = Vec::with_capacity(RING_SIZE);
        let mut selected = None;
        let mut accounts = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for index in 0..RING_SIZE as u64 {
            let row = history.enrollment_origin(&context, index)?;
            let account = row.issuance_account.context("not a certified issuance")?;
            ensure!(
                row.output_ordinal == 0 && accounts.insert(account) && keys.insert(row.public_key),
                "invalid or repeated grant member"
            );
            members.push(RingMember {
                output_index: index,
                public_key: row.public_key,
                commitment: row.commitment,
            });
            if account == payer {
                selected = Some(row);
            }
        }
        let source = selected.context("spending account absent from certified ring")?;
        let ring = TrustedRing {
            members: members
                .try_into()
                .map_err(|_| anyhow::anyhow!("incomplete grant ring"))?,
        };
        let amount =
            enrollment_amounts(source.output_index, EnrollmentFeeSource::Reward)?.recipient_atoms;
        let out = runtime.build_classic_grant_transfer(
            spend,
            view,
            spend_domain(context.chain_id, context.genesis_config_commitment),
            &ring,
            u8::try_from(source.output_index)?,
            source.transaction_hash,
            source.transaction_public_key,
            source.encrypted_amount,
            source.view_tag,
            u64::try_from(amount)?,
            terms,
            cap,
            [
                (destinations[0], transfer),
                (destinations[1], fees.service_budget_units),
                (destinations[2], fees.network_budget_units),
            ],
        )?;
        // AOWR0002 / backend / device length / tx length / proof length / seven commitments.
        let header = out.get(..244).context("short sealed result")?;
        let name = usize::from(u16::from_le_bytes(header[12..14].try_into()?));
        let tx = u32::from_le_bytes(header[14..18].try_into()?) as usize;
        let proof = usize::from(u16::from_le_bytes(header[18..20].try_into()?));
        let total = extent(tx, proof)?;
        ensure!(
            name <= 256 && out.len() == 244 + name + tx + proof,
            "sealed result extent mismatch"
        );
        let mut envelope = Vec::with_capacity(total);
        envelope.extend_from_slice(MAGIC);
        envelope.extend((tx as u32).to_be_bytes());
        envelope.extend((proof as u16).to_be_bytes());
        envelope.extend_from_slice(&header[20..]);
        envelope.extend_from_slice(&out[244 + name..]);
        Self::from_transactions(runtime, context, vec![envelope], budget)
    }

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
        ensure!(
            locations.len() == transactions.len(),
            "sealed NOV inspection count differs"
        );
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
    origin_statement: RingOriginStatementV1,
}

impl<'a> ResolvedFeeSealedSpendWithOrigins<'a> {
    pub fn spend(&self) -> &ResolvedFeeSealedSpend<'a> {
        &self.spend
    }

    pub fn ring_origins(&self) -> &[[ReplayedConfidentialOutput; RING_SIZE]] {
        &self.ring_origins
    }

    pub fn origin_statement(&self) -> RingOriginStatementV1 {
        self.origin_statement
    }
}

/// Verifier-produced transaction facts paired with the exact captured ring evidence.
/// Use the verified fee ordinals to obtain output bytes for a separate ZK ownership proof.
pub struct VerifiedFeeSealedSpendWithOrigins<'a> {
    resolved: ResolvedFeeSealedSpendWithOrigins<'a>,
    verified: VerifiedTransaction,
    signed_transaction_sha256: NodeHash,
}

impl<'a> VerifiedFeeSealedSpendWithOrigins<'a> {
    pub fn resolved(&self) -> &ResolvedFeeSealedSpendWithOrigins<'a> {
        &self.resolved
    }

    pub fn verified(&self) -> &VerifiedTransaction {
        &self.verified
    }

    pub fn signed_transaction_sha256(&self) -> NodeHash {
        self.signed_transaction_sha256
    }
}

pub struct VerifiedFeeSealedOriginBatch<'a> {
    parent: &'a BatchContext,
    fee_policy: WalletFeePolicy,
    spends: Vec<VerifiedFeeSealedSpendWithOrigins<'a>>,
    pub backend: WalletBackend,
    pub device_name: Option<String>,
}

impl<'a> VerifiedFeeSealedOriginBatch<'a> {
    pub fn parent(&self) -> &'a BatchContext {
        self.parent
    }

    pub fn fee_policy(&self) -> WalletFeePolicy {
        self.fee_policy
    }

    pub fn spends(&self) -> &[VerifiedFeeSealedSpendWithOrigins<'a>] {
        &self.spends
    }
}

/// Commitment to replay-bound evidence. Chain finality and the ownership proof
/// have to be established independently.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RingOriginStatementV1(NodeHash);

impl RingOriginStatementV1 {
    pub fn commitment(self) -> NodeHash {
        self.0
    }

    fn from_replay(
        context: &BatchContext,
        envelope: &[u8],
        inputs: &[SpendInputHint],
        origins: &[[ReplayedConfidentialOutput; RING_SIZE]],
    ) -> Result<Self> {
        ensure!(
            (1..=MAX_INPUTS).contains(&inputs.len()) && inputs.len() == origins.len(),
            "confidential ring origin statement input count mismatch"
        );
        // The caller supplies the exact canonical envelope and input hints from
        // the same captured plan. Include the entire envelope, not its older
        // pre-seal spend binding. The statement binds the parent, so a new
        // proposal slot over that same parent does not alter the commitment.
        let mut digest = Sha256::new();
        digest.update(RING_ORIGIN_DOMAIN);
        digest.update(context.chain_id.to_be_bytes());
        digest.update(context.genesis_config_commitment);
        digest.update(context.protocol_commitment);
        digest.update(context.business_program);
        digest.update(context.semantic_version.to_be_bytes());
        digest.update(context.effect_contract);
        digest.update(context.receipt_codec);
        digest.update(context.parent_height.to_be_bytes());
        digest.update(context.parent_block_hash);
        digest.update(context.parent_state_root);
        digest.update(context.parent_receipt_root);
        digest.update(context.parent_state_version.to_be_bytes());
        digest.update(u32::try_from(envelope.len())?.to_be_bytes());
        digest.update(envelope);
        digest.update(u16::try_from(inputs.len())?.to_be_bytes());
        for (input, ring) in inputs.iter().zip(origins) {
            digest.update(input.key_image);
            for (&index, source) in input.output_indices.iter().zip(ring) {
                ensure!(
                    source.output_index == index,
                    "confidential ring origin differs from the signed index"
                );
                digest.update(index.to_be_bytes());
                digest.update(source.transaction_hash);
                digest.update(source.transaction_public_key);
                digest.update([source.output_ordinal]);
                digest.update(source.public_key);
                digest.update(source.commitment);
                digest.update(source.encrypted_amount);
                digest.update([source.view_tag]);
            }
        }
        Ok(Self(digest.finalize().into()))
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

    /// Independent post-signature check. Rebuild the transcript from the
    /// captured parent, never from wallet-provided transaction or origin hashes.
    /// Consume the capture only after all signatures and joint proofs verify.
    /// The staged update is unpublished. It is not a vote or a fee delivery receipt.
    #[cfg(feature = "iroh-transport")]
    #[allow(clippy::too_many_arguments)]
    pub fn verify_with_replayed_origins(
        self,
        owner: &AoemExecFacade,
        policy: &DirectNovFeePolicy,
        history: &mut crate::native_pipeline::service::network::ReadSnapshot,
        sources: &[&ReplayedConfidentialArchive<'_>],
        mldsa: &novovm_exec::pq_signature::OwnedMldsaVerifier,
        signatures: &[super::ClassicOneTimeSignature<'_>],
        controller_depths: [u16; 2],
        proofs: &[&[u8]],
    ) -> Result<super::StagedLedgerEffects> {
        ensure!(
            !signatures.is_empty() && signatures.len() == self.0.hints.len(),
            "invalid Classic signature count"
        );
        ensure!(
            proofs.len() == signatures.len() && proofs.iter().all(|p| !p.is_empty()),
            "missing joint authorization"
        );
        let mut verifier = owner.classic_fee_sealed_verifier()?;
        let batch = self.review_with_replayed_origins(&mut verifier, policy, history, sources)?;
        batch.verify_one_time_signatures(mldsa, signatures)?;
        let mut runtime = novovm_exec::nov_payment_proof::NovRewardSession::new(owner)?;
        batch.verify_grant_authorizations(&mut runtime, controller_depths, signatures, proofs)?;
        let verified: Vec<_> = batch.spends.into_iter().map(|s| s.verified).collect();
        self.0.stage_verified_records(
            Some(owner),
            verified
                .iter()
                .map(|tx| (tx.transaction_hash(), tx.key_images(), tx.outputs())),
        )
    }

    /// Pre-signing review only. This does not check the second signature.
    /// Check fee and CLSAG proofs for the exact replay-resolved envelopes and
    /// pair each result with its captured parent inputs. The caller supplies
    /// certified source history and the policy authorized for that parent.
    #[cfg(feature = "iroh-transport")]
    pub fn review_with_replayed_origins(
        &self,
        verifier: &mut ClassicFeeSealedVerifier<'_>,
        policy: &DirectNovFeePolicy,
        history: &mut crate::native_pipeline::service::network::ReadSnapshot,
        sources: &[&ReplayedConfidentialArchive<'_>],
    ) -> Result<VerifiedFeeSealedOriginBatch<'_>> {
        let fee_policy = policy.classic_wallet_policy()?;
        let members = self
            .0
            .hints
            .iter()
            .map(|inputs| inputs.len() * RING_SIZE)
            .sum::<usize>();
        ensure!(
            sources.len() <= members,
            "too many confidential source archives"
        );
        let parent = self.0.input.plan().context();
        #[cfg(feature = "isolated-classic-reward")]
        let (domain, resolved) = {
            if !sources.is_empty() {
                history.check_spend_sources(parent, sources)?;
            }
            self.resolve_from_origins(|indices| {
                // This domain starts with one full ring of certified grants.
                // Subsequent transfers still require their matched replay.
                let (issued, paid): (BTreeSet<_>, BTreeSet<_>) =
                    indices.into_iter().partition(|&i| i < RING_SIZE as u64);
                ensure!(!issued.is_empty() || !paid.is_empty(), "empty Classic ring");
                ensure!(
                    paid.is_empty() == sources.is_empty(),
                    "unexpected payment archives"
                );
                let mut origins = collect_replayed_origins(parent, sources, &paid)?;
                for index in issued {
                    let origin = history.enrollment_origin(parent, index)?;
                    ensure!(
                        origins.insert(index, origin).is_none(),
                        "duplicate issuance"
                    );
                }
                Ok(origins)
            })?
        };
        #[cfg(not(feature = "isolated-classic-reward"))]
        let (domain, resolved) = {
            history.check_spend_sources(parent, sources)?;
            self.resolve_with_replayed_origins(sources)?
        };
        let requests: Vec<_> = resolved
            .iter()
            .map(|resolved| PublicFeeSealedTransaction {
                transaction: resolved.spend.spend.as_aoem_input(),
                expected_domain: *domain,
                rings: &resolved.spend.rings,
            })
            .collect();
        let VerifiedFeeSealedBatch {
            transactions,
            backend,
            device_name,
        } = verifier.verify(&requests, fee_policy)?;
        self.0.check_verified_spend_layout(&transactions)?;
        let spends = resolved
            .into_iter()
            .zip(transactions)
            .map(|(resolved, verified)| {
                verified.transaction_public_key()?;
                ensure!(
                    verified.fee_sealed_output_ordinals().is_some(),
                    "sealed NOV proof result has no verified fee output order"
                );
                Ok(VerifiedFeeSealedSpendWithOrigins {
                    signed_transaction_sha256: Sha256::digest(resolved.spend.spend.transaction)
                        .into(),
                    resolved,
                    verified,
                })
            })
            .collect::<Result<_>>()?;
        Ok(VerifiedFeeSealedOriginBatch {
            parent: self.0.input.plan().context(),
            fee_policy,
            spends,
            backend,
            device_name,
        })
    }

    /// Add ordered source metadata to every member in every signed ring.
    /// The records are replay evidence and require certified history for
    /// admission. The same captured parent must supply the ring points.
    pub fn resolve_with_replayed_origins(
        &self,
        sources: &[&ReplayedConfidentialArchive<'_>],
    ) -> Result<(&NodeHash, Vec<ResolvedFeeSealedSpendWithOrigins<'_>>)> {
        self.resolve_from_origins(|indices| {
            collect_replayed_origins(self.0.input.plan().context(), sources, &indices)
        })
    }

    fn resolve_from_origins(
        &self,
        collect: impl FnOnce(BTreeSet<u64>) -> Result<BTreeMap<u64, ReplayedConfidentialOutput>>,
    ) -> Result<(&NodeHash, Vec<ResolvedFeeSealedSpendWithOrigins<'_>>)> {
        let (domain, spends) = self.resolve()?;
        let plan = self.0.input.plan();
        let envelopes = plan
            .raw_transactions_if_materialized()
            .context("sealed NOV plan has no materialized envelopes")?;
        ensure!(
            spends.len() == envelopes.len() && spends.len() == self.0.hints.len(),
            "sealed NOV origin statement spend count differs"
        );
        let indices = spends
            .iter()
            .flat_map(|spend| &spend.rings)
            .flat_map(|ring| &ring.members)
            .map(|member| member.output_index)
            .collect();
        let origins = collect(indices)?;
        let spends = spends
            .into_iter()
            .zip(envelopes.iter().zip(&self.0.hints))
            .map(|(spend, (envelope, inputs))| {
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
                let origin_statement = RingOriginStatementV1::from_replay(
                    plan.context(),
                    envelope,
                    inputs,
                    &ring_origins,
                )?;
                Ok(ResolvedFeeSealedSpendWithOrigins {
                    spend,
                    ring_origins,
                    origin_statement,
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

    const STATEMENT: FeeSealedStatement = FeeSealedStatement {
        spend_binding: [1; 32],
        transfer_amount: [2; 32],
        rounded_quote: [3; 32],
        charged_fee: [4; 32],
        authorized_cap: [5; 32],
        service_budget: [6; 32],
        network_budget: [7; 32],
    };

    fn envelope_fixture() -> Result<Vec<u8>> {
        FeeSealedSpend {
            transaction: &[10, 11, 12],
            statement: STATEMENT,
            fee_proof: &[40, 41],
        }
        .encode()
    }

    #[test]
    fn sealed_envelope_preserves_all_proof_bytes_and_checks_extent() -> Result<()> {
        // Framing test. AOEM authenticates the attachment on inspection.
        let mut bytes = envelope_fixture()?;
        let decoded = parse(&bytes)?;
        assert_eq!(decoded.statement, STATEMENT);
        assert_eq!(decoded.transaction, &[10, 11, 12]);
        assert_eq!(decoded.fee_proof, &[40, 41]);
        assert!(parse(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(42);
        assert!(parse(&bytes).is_err());
        assert!(extent(MAX_TRANSACTION_BYTES, 1).is_err());
        assert!(extent(1, MAX_FEE_PROOF_BYTES + 1).is_err());
        Ok(())
    }

    #[test]
    fn ring_origin_statement_binds_envelope_signed_input_order_and_every_replayed_field(
    ) -> Result<()> {
        let envelope = envelope_fixture()?;
        let context = BatchContext {
            chain_id: 21,
            genesis_config_commitment: [1; 32],
            protocol_commitment: [2; 32],
            business_program: [3; 32],
            semantic_version: 4,
            effect_contract: [5; 32],
            receipt_codec: [6; 32],
            parent_height: 8,
            parent_block_hash: [7; 32],
            parent_state_root: [8; 32],
            parent_receipt_root: [9; 32],
            parent_state_version: 15,
            height: 9,
            slot: 10,
            timestamp_unix_ms: 11,
        };
        let rings: [[ReplayedConfidentialOutput; RING_SIZE]; 2] = std::array::from_fn(|input| {
            std::array::from_fn(|ordinal| {
                let index = (input * RING_SIZE + ordinal + 1) as u8;
                ReplayedConfidentialOutput {
                    issuance_account: None,
                    output_index: u64::from(index),
                    transaction_hash: [20 + input as u8; 32],
                    transaction_public_key: [22 + input as u8; 32],
                    output_ordinal: ordinal as u8,
                    public_key: [index; 32],
                    commitment: [index + 40; 32],
                    encrypted_amount: [ordinal as u8; 8],
                    view_tag: input as u8,
                }
            })
        });
        let mut inputs: [SpendInputHint; 2] = std::array::from_fn(|i| SpendInputHint {
            output_indices: rings[i].map(|row| row.output_index),
            key_image: [70 + i as u8; 32],
        });
        let expected = RingOriginStatementV1::from_replay(&context, &envelope, &inputs, &rings)?;
        assert_eq!(
            expected.commitment(),
            [
                0x42, 0x40, 0xe3, 0x78, 0x5e, 0xd9, 0x47, 0x68, 0x9c, 0xbe, 0x42, 0xaa, 0x05, 0x38,
                0x89, 0xff, 0xb2, 0x0a, 0xb2, 0xb0, 0x98, 0x41, 0xb5, 0x6e, 0x9d, 0x3c, 0x0a, 0xde,
                0xf6, 0xc6, 0x5d, 0x45,
            ]
        );
        for changed in [
            BatchContext {
                chain_id: 22,
                ..context
            },
            BatchContext {
                genesis_config_commitment: [0; 32],
                ..context
            },
            BatchContext {
                protocol_commitment: [0; 32],
                ..context
            },
            BatchContext {
                effect_contract: [0; 32],
                ..context
            },
            BatchContext {
                parent_block_hash: [0; 32],
                ..context
            },
            BatchContext {
                parent_state_root: [0; 32],
                ..context
            },
            BatchContext {
                parent_receipt_root: [0; 32],
                ..context
            },
            BatchContext {
                parent_state_version: 14,
                ..context
            },
        ] {
            assert_ne!(
                RingOriginStatementV1::from_replay(&changed, &envelope, &inputs, &rings)?,
                expected
            );
        }
        let later_proposal = BatchContext {
            slot: 11,
            timestamp_unix_ms: 12,
            ..context
        };
        assert_eq!(
            RingOriginStatementV1::from_replay(&later_proposal, &envelope, &inputs, &rings)?,
            expected
        );
        for offset in [MAGIC.len() + 6, HEADER_BYTES, envelope.len() - 1] {
            let mut changed = envelope.clone();
            changed[offset] ^= 1;
            assert_ne!(
                RingOriginStatementV1::from_replay(&context, &changed, &inputs, &rings)?,
                expected
            );
        }
        let mutations: [fn(&mut ReplayedConfidentialOutput); 7] = [
            |row| row.transaction_hash[0] ^= 1,
            |row| row.transaction_public_key[0] ^= 1,
            |row| row.output_ordinal ^= 1,
            |row| row.public_key[0] ^= 1,
            |row| row.commitment[0] ^= 1,
            |row| row.encrypted_amount[0] ^= 1,
            |row| row.view_tag ^= 1,
        ];
        for mutate in mutations {
            let mut changed = rings;
            mutate(&mut changed[0][0]);
            assert_ne!(
                RingOriginStatementV1::from_replay(&context, &envelope, &inputs, &changed)?,
                expected
            );
        }
        let mut reordered = rings;
        reordered[0].swap(0, 1);
        assert!(
            RingOriginStatementV1::from_replay(&context, &envelope, &inputs, &reordered).is_err()
        );
        assert!(
            RingOriginStatementV1::from_replay(&context, &envelope, &inputs, &rings[..1]).is_err()
        );
        inputs[0].key_image[0] ^= 1;
        assert_ne!(
            RingOriginStatementV1::from_replay(&context, &envelope, &inputs, &rings)?,
            expected
        );
        inputs[0].key_image[0] ^= 1;
        inputs.swap(0, 1);
        reordered = rings;
        reordered.swap(0, 1);
        assert_ne!(
            RingOriginStatementV1::from_replay(&context, &envelope, &inputs, &reordered)?,
            expected
        );
        Ok(())
    }
}
