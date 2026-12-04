//! Wallet-local counterpart of AOEM's AONP0001 proving frame.
use super::*;
use novovm_protocol::{
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovNoteWitnessV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1,
    },
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use std::num::NonZeroUsize;
use zeroize::Zeroizing;

const WALLET_SEMANTIC: &[u8] = b"compute.zk.nov_payment_prove_v1";
const WALLET_REQUEST: &str = "novovm-nov-wallet-proof";

#[derive(Clone, Copy)]
pub struct NovWalletPathBranch {
    pub bit: u8,
    pub sibling: [u8; 32],
}

pub struct NovWalletInputPath<'a> {
    /// The wallet-owned recovery seed for this note, never the signing key.
    pub nullifier_seed: &'a [u8; 32],
    pub state_path: &'a [Option<NovWalletPathBranch>],
}

/// All fields are local to the wallet process. The ML-DSA signature is over
/// the reviewed private payment message and is itself part of the witness.
pub struct NovWalletProofWitness<'a> {
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
    pub signed_message: &'a [u8],
    pub payment: &'a PrivateNovPaymentWitnessV1<'a>,
    pub inputs: &'a [NovWalletInputPath<'a>],
    pub controller_recovery: Option<[u8; 32]>,
    pub controller_length_path: &'a [Option<NovWalletPathBranch>],
    pub controller_page_path: &'a [Option<NovWalletPathBranch>],
}

impl NovPaymentProofSession {
    pub fn prove_wallet(
        &mut self,
        geometry: &NovPaymentVerificationGeometry<'_>,
        public: &PrivateNovPublicInputsV1,
        fee: &PrivateNovFeePolicyV1,
        witness: &NovWalletProofWitness<'_>,
        column_bytes: NonZeroUsize,
    ) -> Result<Vec<u8>> {
        let payment_digest = public.digest()?;
        let fee_digest = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV proof sequence exhausted")?;
        let sequence = self.sequence;
        let payload = make_frame(sequence, geometry, public, fee, witness, column_bytes)?;
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: 102,
            flags: 0,
            reserved: 0,
            key: if self.unified_nov_transfer {
                CONFIDENTIAL_TRANSFER
            } else {
                WALLET_SEMANTIC
            },
            value: &payload,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let wire = Zeroizing::new(wire.finish().bytes);
        drop(payload);
        let result = self.runtime.execute_ops_wire_v1(&wire)?;
        drop(wire);
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "AOEM rejected private NOV payment proving"
        );
        let result = self.runtime.handle.compute_result_take_v1(
            WALLET_REQUEST,
            sequence,
            64 + MAX_TRANSCRIPT,
        )?;
        ensure!(
            result.len() > 64 && result[..32] == payment_digest && result[32..64] == fee_digest,
            "AOEM wallet proof result differs from the requested public bindings"
        );
        Ok(result[64..].to_vec())
    }
}

fn make_frame(
    sequence: u64,
    geometry: &NovPaymentVerificationGeometry<'_>,
    public: &PrivateNovPublicInputsV1,
    fee: &PrivateNovFeePolicyV1,
    witness: &NovWalletProofWitness<'_>,
    column_bytes: NonZeroUsize,
) -> Result<Zeroizing<Vec<u8>>> {
    let inputs = public.nullifiers.len();
    let outputs = public.outputs.len();
    let payment = witness.payment;
    let depth = |path: &[Option<NovWalletPathBranch>]| u16::try_from(path.len());
    ensure!(
        matches!(geometry.payer_bytes, 20 | 32)
            && matches!(geometry.recipient_bytes, 20 | 32)
            && geometry.input_path_depths.len() == inputs
            && witness.inputs.len() == inputs
            && payment.consumed.len() == inputs
            && usize::from(geometry.outputs) == outputs
            && payment.produced.len() == outputs
            && payment.recipient_index < outputs
            && depth(witness.controller_length_path)? == geometry.controller_depths[0]
            && depth(witness.controller_page_path)? == geometry.controller_depths[1],
        "private NOV wallet witness differs from the payment geometry"
    );
    let mut path_elements =
        witness.controller_length_path.len() + witness.controller_page_path.len();
    ensure!(
        geometry.controller_depths.iter().all(|&size| size <= 256),
        "NOV controller path too deep"
    );
    for (input, &expected) in witness.inputs.iter().zip(geometry.input_path_depths) {
        ensure!(
            expected <= 256 && depth(input.state_path)? == expected,
            "private NOV input path differs from the proof geometry"
        );
        path_elements += usize::from(expected);
    }
    let signed_width = u16::try_from(witness.signed_message.len())?;
    let mut roles = vec![1u8; outputs];
    roles[payment.recipient_index] = 0;
    for fee in payment.fee_outputs {
        let role = roles
            .get_mut(fee.index)
            .context("private NOV fee output index")?;
        ensure!(*role == 1, "private NOV output has multiple roles");
        *role = 2;
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(
        6_000 + usize::from(signed_width) + 34 * path_elements + 220 * (inputs + outputs),
    ));
    bytes.extend_from_slice(b"AONP0001");
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend_from_slice(&u64::try_from(column_bytes.get())?.to_le_bytes());
    bytes.extend_from_slice(&[
        geometry.payer_bytes,
        geometry.recipient_bytes,
        u8::try_from(inputs)?,
        geometry.outputs,
    ]);
    for depth in geometry
        .controller_depths
        .iter()
        .chain(geometry.input_path_depths)
    {
        bytes.extend_from_slice(&depth.to_le_bytes());
    }
    bytes.extend_from_slice(&public.chain_id.to_be_bytes());
    bytes.extend_from_slice(&public.genesis);
    bytes.extend_from_slice(&public.anchor_height.to_be_bytes());
    bytes.extend_from_slice(&public.anchor_block_hash);
    bytes.extend_from_slice(&public.anchor_state_root);
    bytes.extend_from_slice(&public.effect_contract);
    for nullifier in &public.nullifiers {
        bytes.extend_from_slice(nullifier);
    }
    for output in &public.outputs {
        bytes.extend_from_slice(&output.note_commitment);
        bytes.extend_from_slice(&output.recovery_ciphertext_digest);
    }
    bytes.extend_from_slice(&fee.vault);
    bytes.extend_from_slice(&fee.rate_bps.to_be_bytes());
    bytes.push(u8::from(fee.round_up));
    bytes.extend_from_slice(&fee.minimum.to_be_bytes());
    bytes.extend_from_slice(&fee.maximum.to_be_bytes());
    bytes.extend_from_slice(witness.public_key);
    bytes.extend_from_slice(witness.signature);
    bytes.extend_from_slice(&signed_width.to_le_bytes());
    bytes.extend_from_slice(witness.signed_message);
    bytes.push(u8::from(witness.controller_recovery.is_some()));
    if let Some(key) = &witness.controller_recovery {
        bytes.extend_from_slice(key);
    }
    write_path(&mut bytes, witness.controller_length_path);
    write_path(&mut bytes, witness.controller_page_path);
    for (note, path) in payment.consumed.iter().zip(witness.inputs) {
        write_note(&mut bytes, note);
        bytes.extend_from_slice(path.nullifier_seed);
        write_path(&mut bytes, path.state_path);
    }
    for ((note, output), role) in payment.produced.iter().zip(&public.outputs).zip(roles) {
        ensure!(
            note.output == *output,
            "private NOV output differs from the wallet witness"
        );
        bytes.push(role);
        write_note(&mut bytes, note);
    }
    Ok(bytes)
}

fn write_note(bytes: &mut Vec<u8>, note: &PrivateNovNoteWitnessV1<'_>) {
    bytes.extend_from_slice(&note.opening.owner_reference());
    bytes.extend_from_slice(&note.opening.amount.to_be_bytes());
    bytes.extend_from_slice(&note.opening.blinding);
    bytes.extend_from_slice(&note.output.recovery_ciphertext_digest);
    bytes.extend_from_slice(&note.opening.nullifier_key_commitment);
}

fn write_path(bytes: &mut Vec<u8>, path: &[Option<NovWalletPathBranch>]) {
    for branch in path {
        if let Some(branch) = branch {
            bytes.extend_from_slice(&[1, branch.bit]);
            bytes.extend_from_slice(&branch.sibling);
        } else {
            bytes.push(0);
        }
    }
}
