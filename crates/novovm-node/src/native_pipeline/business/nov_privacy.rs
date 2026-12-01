//! Resolve and verify confidential NOV spends against the original parent's
//! immutable state. The native candidate owner authenticates the parent and
//! supplies the fees authorized by its active business policy.

use crate::native_pipeline::execution::plan::{
    BatchContext, BatchPlan, OwnedBatchInput, PlanBudget,
};
use crate::native_pipeline::state::{
    frontier::{CaptureBudget, DeclaredAccess},
    tree::{NodeHash, StateNodeReader},
};
use anyhow::{ensure, Context, Result};
use novovm_exec::resident::classic_privacy::{
    PublicTransaction, RingMember, TrustedRing, VerificationContext, VerifiedTransaction,
    MAX_BATCH_TRANSACTIONS, MAX_INPUTS, MAX_TRANSACTION_BYTES, RING_SIZE,
};
use novovm_exec::AoemExecFacade;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const SPEND_DOMAIN: &[u8] = b"novovm/native-nov/confidential-spend/v1\0";
const OUTPUT_KEY: &[u8] = b"novovm/native-nov/confidential-output/v1\0";
const SPENT_KEY: &[u8] = b"novovm/native-nov/confidential-spent/v1\0";

/// Hints for locating parent inputs. AOEM checks the indices against the signed
/// transaction, and the host checks the images against AOEM's verified results.
pub struct SpendInputHint {
    pub output_indices: [u64; RING_SIZE],
    pub key_image: NodeHash,
}

pub struct SpendCandidate {
    pub signed_transaction: Vec<u8>,
    pub inputs: Vec<SpendInputHint>,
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

/// A plan can only read state needed to verify its exact ordered transactions.
pub struct SpendPlan {
    batch: BatchPlan,
    domain: NodeHash,
    inputs: Vec<Vec<SpendInputHint>>,
}

impl SpendPlan {
    pub fn new(
        context: BatchContext,
        candidates: Vec<SpendCandidate>,
        budget: PlanBudget,
    ) -> Result<Self> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&candidates.len())
                && candidates.len() <= budget.transactions,
            "confidential NOV batch count is outside the verification bounds"
        );
        let domain = spend_domain(context.chain_id, context.genesis_config_commitment);
        let mut read_keys = BTreeSet::new();
        let mut images = BTreeSet::new();
        for candidate in &candidates {
            ensure!(
                (1..=MAX_TRANSACTION_BYTES).contains(&candidate.signed_transaction.len())
                    && (1..=MAX_INPUTS).contains(&candidate.inputs.len()),
                "confidential NOV transaction size or input count is outside the verification bounds"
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
                read_keys.insert(spent_key(&domain, &input.key_image));
                read_keys.extend(
                    input
                        .output_indices
                        .iter()
                        .map(|&index| output_key(&domain, index)),
                );
                ensure!(
                    read_keys.len() <= budget.access_keys,
                    "confidential NOV read budget exceeded"
                );
            }
        }
        let declarations = read_keys
            .into_iter()
            .map(|key| DeclaredAccess {
                key,
                may_put: false,
                may_delete: false,
            })
            .collect();
        let (transactions, inputs) = candidates
            .into_iter()
            .map(|row| (row.signed_transaction, row.inputs))
            .unzip();
        let batch = BatchPlan::new(context, transactions, declarations, budget)?;
        Ok(Self {
            batch,
            domain,
            inputs,
        })
    }

    pub fn capture(
        self,
        source: &dyn StateNodeReader,
        budget: CaptureBudget,
    ) -> Result<CapturedSpends> {
        Ok(CapturedSpends {
            input: self.batch.capture(source, budget)?,
            domain: self.domain,
            hints: self.inputs,
        })
    }
}

pub struct CapturedSpends {
    input: OwnedBatchInput,
    domain: NodeHash,
    hints: Vec<Vec<SpendInputHint>>,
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
    pub fn verify(self, runtime: &AoemExecFacade, expected_fees: &[u64]) -> Result<VerifiedSpends> {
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
        for (proof, inputs) in verified.iter().zip(self.hints) {
            ensure!(
                proof
                    .key_images()
                    .iter()
                    .copied()
                    .eq(inputs.into_iter().map(|input| input.key_image)),
                "confidential NOV key images differ from the checked parent reads"
            );
        }
        Ok(VerifiedSpends {
            input: self.input,
            verified,
        })
    }
}

pub struct VerifiedSpends {
    input: OwnedBatchInput,
    verified: Vec<VerifiedTransaction>,
}

impl VerifiedSpends {
    pub fn plan(&self) -> &BatchPlan {
        self.input.plan()
    }

    pub fn transactions(&self) -> &[VerifiedTransaction] {
        &self.verified
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::state::tree::{empty_root, stage_state_update, StateChange};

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
            business_program: [3; 32],
            semantic_version: 1,
            effect_contract: [4; 32],
            parent_block_hash: [5; 32],
            parent_height: 1,
            parent_state_root: empty_root(),
            parent_receipt_root: [6; 32],
            parent_state_version: 1,
            receipt_codec: [7; 32],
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
        }
    }

    fn resolve_parent(missing: Option<u64>, spent: bool) -> Result<Vec<Vec<TrustedRing>>> {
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
        drop(source);
        capture.resolve_rings()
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
    fn missing_outputs_and_previously_spent_key_images_are_rejected() {
        assert!(matches!(resolve_parent(Some(7), false), Err(error)
            if error.to_string().contains("absent from the authenticated parent")));
        assert!(matches!(resolve_parent(None, true), Err(error)
            if error.to_string().contains("key image is spent")));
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
