//! Native states used by NOV note proofs. These lookups own no writes, proof
//! admission, migration, or authority to publish any root.

use crate::native_pipeline::state::tree::{
    read_state_membership_v1, read_state_values, NodeHash, StateMembershipBranchV1, StateNodeReader,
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
