//! Wallet-facing types for private note openings and authenticated state paths.
use super::*;
use novovm_protocol::{
    private_nov::{PrivateNovFeePolicyV1, PrivateNovPaymentWitnessV1, PrivateNovPublicInputsV1},
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use std::num::NonZeroUsize;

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
    /// The historical AOEM library may advertise opcode 102. New wallets
    /// must reject it before requesting a signature or serializing openings.
    pub fn require_wallet_prover(&self) -> Result<()> {
        anyhow::bail!("no qualified non-Halo2 NOV payment prover installed")
    }

    pub fn prove_wallet(
        &mut self,
        _geometry: &NovPaymentVerificationGeometry<'_>,
        _public: &PrivateNovPublicInputsV1,
        _fee: &PrivateNovFeePolicyV1,
        _witness: &NovWalletProofWitness<'_>,
        _column_bytes: NonZeroUsize,
    ) -> Result<Vec<u8>> {
        anyhow::bail!("legacy NOV payment proving interface retired")
    }
}
