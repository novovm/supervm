//! Native state keys and effects used by NOV note proofs. Admission must
//! authenticate the complete payment proof before staging these effects.

use crate::native_pipeline::{
    execution::plan::{BatchContext, OwnedBatchInput},
    state::{
        frontier::DeclaredAccess,
        tree::{
            read_state_membership_v1, read_state_values, NodeHash, StateChange,
            StateMembershipBranchV1, StateNodeReader,
        },
    },
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::private_nov::{
    private_note_state_key_v1, private_nullifier_state_key_v1, PrivateNovNoteWitnessV1,
    PrivateNovPublicInputsV1,
};
use std::collections::BTreeSet;

/// Confirm that the declared public identifiers and new commitments are free
/// at the authenticated parent. This does not prove that a nullifier was
/// derived from a legitimate note. Consensus still has to check the proof
/// and consume the identifiers atomically in the ordered batch.
pub fn check_private_nov_parent(
    reader: &dyn StateNodeReader,
    parent_root: NodeHash,
    public: &PrivateNovPublicInputsV1,
) -> Result<()> {
    let keys = private_nov_state_keys(public)?;
    let values = read_state_values(reader, parent_root, &keys)?;
    let (spent, existing) = values.split_at(public.nullifiers.len());
    ensure!(
        spent.iter().all(Option::is_none),
        "private NOV identifier already spent"
    );
    ensure!(
        existing.iter().all(Option::is_none),
        "private NOV output already exists"
    );
    Ok(())
}

fn private_nov_state_keys(public: &PrivateNovPublicInputsV1) -> Result<Vec<Vec<u8>>> {
    public.digest()?;
    let mut keys = Vec::with_capacity(public.nullifiers.len() + public.outputs.len());
    for nullifier in &public.nullifiers {
        keys.push(private_nullifier_state_key_v1(
            public.chain_id,
            &public.genesis,
            nullifier,
        )?);
    }
    for output in &public.outputs {
        keys.push(private_note_state_key_v1(
            public.chain_id,
            &public.genesis,
            &output.note_commitment,
        )?);
    }
    Ok(keys)
}

/// Ordered state writes for the public half of private payments. Plans are
/// prepared before spending GPU resources on proofs. They certify neither the
/// wallet's authorization nor the derivation of its nullifiers.
pub struct PrivateNovBatchStatePlan {
    context: BatchContext,
    writes: Vec<StateChange>,
}

impl PrivateNovBatchStatePlan {
    pub fn new(
        context: BatchContext,
        payments: &[&PrivateNovPublicInputsV1],
        access_keys: usize,
    ) -> Result<Self> {
        ensure!(!payments.is_empty(), "private NOV batch is empty");
        let mut writes = Vec::new();
        let mut taken = BTreeSet::new();
        for payment in payments {
            ensure!(
                payment.chain_id == context.chain_id
                    && payment.genesis == context.genesis_config_commitment
                    && payment.anchor_height == context.parent_height
                    && payment.anchor_block_hash == context.parent_block_hash
                    && payment.anchor_state_root == context.parent_state_root
                    && payment.effect_contract == context.effect_contract,
                "private NOV payment does not match the batch parent and effect contract"
            );
            let keys = private_nov_state_keys(payment)?;
            ensure!(
                keys.len() <= access_keys.saturating_sub(writes.len()),
                "private NOV batch exceeds its access key budget"
            );
            let values = std::iter::repeat_n(vec![1], payment.nullifiers.len()).chain(
                payment
                    .outputs
                    .iter()
                    .map(|output| output.recovery_ciphertext_digest.to_vec()),
            );
            for (key, value) in keys.into_iter().zip(values) {
                ensure!(
                    taken.insert(key.clone()),
                    "duplicate private NOV state key in batch"
                );
                writes.push(StateChange::Put { key, value });
            }
        }
        Ok(Self { context, writes })
    }

    fn keys(&self) -> impl Iterator<Item = &[u8]> {
        self.writes.iter().map(|change| match change {
            StateChange::Put { key, .. } => key.as_slice(),
            StateChange::Delete { .. } => unreachable!("private NOV effects only insert"),
        })
    }

    pub fn declarations(&self) -> Vec<DeclaredAccess> {
        self.keys()
            .map(|key| DeclaredAccess {
                key: key.to_vec(),
                may_put: true,
                may_delete: false,
            })
            .collect()
    }

    /// Check the shared captured parent and return the entire ordered write
    /// set together. The caller still has to bind these public inputs to the
    /// exact fully verified proofs before calling the native batch owner.
    pub fn checked_changes(&self, input: &OwnedBatchInput) -> Result<&[StateChange]> {
        ensure!(
            input.plan().context() == &self.context,
            "private NOV batch supplied a different captured parent"
        );
        let keys: Vec<_> = self.keys().map(<[u8]>::to_vec).collect();
        let prior = input.read_many(&keys)?;
        ensure!(
            prior.iter().all(Option::is_none),
            "private NOV batch spends an existing identifier or overwrites an output"
        );
        Ok(&self.writes)
    }
}

/// Prepare private note paths in input order against the authenticated
/// anchor. These paths are witness material and must stay with the prover.
pub fn read_private_nov_input_paths(
    reader: &dyn StateNodeReader,
    public: &PrivateNovPublicInputsV1,
    consumed: &[PrivateNovNoteWitnessV1<'_>],
) -> Result<Vec<Vec<StateMembershipBranchV1>>> {
    public.digest()?;
    ensure!(
        consumed.len() == public.nullifiers.len(),
        "private NOV note count does not match public input count"
    );
    let mut seen = BTreeSet::new();
    let mut paths = Vec::with_capacity(consumed.len());
    for input in consumed {
        let output = input.output;
        ensure!(
            seen.insert(output.note_commitment)
                && input.opening.output(
                    public.chain_id,
                    &public.genesis,
                    input.recovery_ciphertext
                )? == output,
            "invalid or repeated private NOV note opening"
        );
        let key =
            private_note_state_key_v1(public.chain_id, &public.genesis, &output.note_commitment)?;
        let path = read_state_membership_v1(
            reader,
            public.anchor_state_root,
            &key,
            &output.recovery_ciphertext_digest,
        )?
        .context("private NOV input note is absent from the authenticated anchor")?;
        paths.push(path);
    }
    Ok(paths)
}
