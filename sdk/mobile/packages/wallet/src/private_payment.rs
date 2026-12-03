//! Wallet-local proof preparation for native and mobile Rust hosts.
use crate::AssetSpendIntentV3;
use anyhow::{ensure, Result};
use novovm_exec::nov_payment_proof::{
    NovPaymentProofSession, NovPaymentVerificationGeometry, NovWalletInputPath,
    NovWalletPathBranch, NovWalletProofWitness,
};
use novovm_protocol::private_nov::{
    PrivateNovFeePolicyV1, PrivateNovPaymentWitnessV1, PrivateNovPublicInputsV1,
};
use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
use std::num::NonZeroUsize;
use zeroize::Zeroizing;

/// Approval from the protected wallet's private payment signing context.
pub struct PrivateNovPaymentApproval<'a> {
    pub intent: &'a AssetSpendIntentV3,
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
}

/// Wallet-local paths returned by the host's authenticated state reader.
pub struct PrivateNovProofPaths<'a> {
    pub notes: &'a [Vec<Option<NovWalletPathBranch>>],
    pub controller_length: &'a [Option<NovWalletPathBranch>],
    pub controller_page: &'a [Option<NovWalletPathBranch>],
    pub controller_recovery: Option<[u8; 32]>,
}

/// Prove an approved payment with the host's local AOEM runtime. The host
/// must authenticate the finalized anchor and the execution profile before
/// calling. Only proof bytes leave this API. It neither signs nor submits.
pub fn prove_local_private_payment(
    prover: &mut NovPaymentProofSession,
    public: &PrivateNovPublicInputsV1,
    profile: (&NovPaymentVerificationGeometry<'_>, &PrivateNovFeePolicyV1),
    approval: &PrivateNovPaymentApproval<'_>,
    payment: &PrivateNovPaymentWitnessV1<'_>,
    paths: &PrivateNovProofPaths<'_>,
    column_bytes: NonZeroUsize,
) -> Result<Vec<u8>> {
    let signed_message =
        Zeroizing::new(public.checked_private_signing_bytes(approval.intent, payment)?);
    ensure!(
        paths.notes.len() == payment.input_nullifier_keys.len(),
        "private NOV note path count differs from the approved input count"
    );
    let inputs: Vec<_> = payment
        .input_nullifier_keys
        .iter()
        .zip(paths.notes)
        .map(|(&nullifier_seed, state_path)| NovWalletInputPath {
            nullifier_seed,
            state_path,
        })
        .collect();
    prover.prove_wallet(
        profile.0,
        public,
        profile.1,
        &NovWalletProofWitness {
            public_key: approval.public_key,
            signature: approval.signature,
            signed_message: &signed_message,
            payment,
            inputs: &inputs,
            controller_recovery: paths.controller_recovery,
            controller_length_path: paths.controller_length,
            controller_page_path: paths.controller_page,
        },
        column_bytes,
    )
}
