//! Wallet-local proof preparation for native and mobile Rust hosts.
use crate::{AssetSpendIntentV3, NovNoteViewingKeyV1};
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

impl PrivateNovPaymentApproval<'_> {
    /// Verify the protected signer's response against the exact local openings.
    /// State membership and controller authorization require a trusted parent.
    /// This consumes private data locally and yields no public payment proof.
    pub fn verify_local(
        &self,
        verifier: &novovm_exec::pq_signature::MldsaRuntime,
        public: &PrivateNovPublicInputsV1,
        fee: &PrivateNovFeePolicyV1,
        witness: &PrivateNovPaymentWitnessV1<'_>,
    ) -> Result<()> {
        use novovm_exec::pq_signature::AoemMldsaParameterSet;
        use novovm_protocol::{
            private_nov::PRIVATE_NOV_SPEND_CONTEXT_V1, uca_spend::spend_key_ref_v1,
        };

        ensure!(
            verifier.parameters() == AoemMldsaParameterSet::MlDsa65
                && spend_key_ref_v1(self.public_key)? == self.intent.spend_key_ref,
            "NOV spend approval requires the selected ML-DSA-65 key"
        );
        fee.check_allocations(self.intent.amount, witness.fee_outputs)?;
        let message = Zeroizing::new(public.checked_private_signing_bytes(self.intent, witness)?);
        verifier.verify(
            self.public_key,
            &message,
            PRIVATE_NOV_SPEND_CONTEXT_V1,
            self.signature,
        )?;
        Ok(())
    }
}

/// Wallet-local paths returned by the host's authenticated state reader.
pub struct PrivateNovProofPaths<'a> {
    pub notes: &'a [Vec<Option<NovWalletPathBranch>>],
    pub controller_length: &'a [Option<NovWalletPathBranch>],
    pub controller_page: &'a [Option<NovWalletPathBranch>],
    pub controller_recovery: Option<[u8; 32]>,
}

/// Private payment openings and the protected viewing key that recovers them.
pub struct LocalPrivateNovWitness<'a> {
    pub payment: &'a PrivateNovPaymentWitnessV1<'a>,
    pub viewing_key: &'a NovNoteViewingKeyV1,
}

/// Prove an approved payment with the host's local AOEM runtime. The host
/// must authenticate the finalized anchor and the execution profile before
/// calling. Only proof bytes leave this API. It neither signs nor submits.
pub fn prove_local_private_payment(
    prover: &mut NovPaymentProofSession,
    public: &PrivateNovPublicInputsV1,
    profile: (&NovPaymentVerificationGeometry<'_>, &PrivateNovFeePolicyV1),
    approval: &PrivateNovPaymentApproval<'_>,
    witness: &LocalPrivateNovWitness<'_>,
    paths: &PrivateNovProofPaths<'_>,
    column_bytes: NonZeroUsize,
) -> Result<Vec<u8>> {
    prover.require_wallet_prover()?;
    let payment = witness.payment;
    profile
        .1
        .check_allocations(approval.intent.amount, payment.fee_outputs)?;
    let signed_message =
        Zeroizing::new(public.checked_private_signing_bytes(approval.intent, payment)?);
    ensure!(
        paths.notes.len() == payment.input_nullifier_keys.len(),
        "private NOV note path count differs from the approved input count"
    );
    for (note, &key) in payment.consumed.iter().zip(payment.input_nullifier_keys) {
        let derived = witness.viewing_key.nullifier_key(
            public.chain_id,
            &public.genesis,
            &note.opening.owner,
        )?;
        ensure!(
            &*derived == key,
            "NOV viewing key does not match the approved input"
        );
    }
    let seed = witness.viewing_key.protected_seed();
    let inputs: Vec<_> = paths
        .notes
        .iter()
        .map(|state_path| NovWalletInputPath {
            nullifier_seed: &seed,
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
