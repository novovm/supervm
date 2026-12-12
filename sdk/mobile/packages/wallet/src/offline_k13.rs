use anyhow::Result;
use novovm_exec::nov_payment_proof::{
    NovK13WalletApproval, NovPaymentProofSession, NovWalletInputPath,
};
use novovm_protocol::{
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovPaymentWitnessV1, PrivateNovPublicInputsV1,
        PrivateNovTransactionV1,
    },
    private_nov_k13::{statement, SPEND_CONTEXT},
    uca_spend::{AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use zeroize::Zeroizing;

/// Input from an isolated host's reviewed intent and authenticated parent state.
/// The host keeps openings and signing keys local.
pub struct K13OfflinePayment<'a> {
    pub public: PrivateNovPublicInputsV1,
    pub intent: &'a AssetSpendIntentV3,
    pub fee: &'a PrivateNovFeePolicyV1,
    pub witness: &'a PrivateNovPaymentWitnessV1<'a>,
    pub input: &'a NovWalletInputPath<'a>,
    pub one_time_public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
}

/// Export a proof-bearing candidate for isolated verification.
/// This API carries no submission or asset admission authority.
pub fn export_k13_offline_payment(
    prover: &mut NovPaymentProofSession,
    payment: K13OfflinePayment<'_>,
    max_bytes: usize,
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<Vec<u8>> {
    prover.require_k13_prover()?;
    let approved = Zeroizing::new(
        payment
            .public
            .checked_private_signing_bytes(payment.intent, payment.witness)?,
    );
    drop(approved);
    payment
        .fee
        .check_allocations(payment.intent.amount, payment.witness.fee_outputs)?;
    let fee_digest = payment.fee.digest(
        payment.public.chain_id,
        &payment.public.genesis,
        &payment.public.effect_contract,
    )?;
    let signed = statement(&payment.public, &fee_digest, payment.one_time_public_key)?;
    let signature = Zeroizing::new(sign(payment.one_time_public_key, SPEND_CONTEXT, &signed)?);
    let approval = NovK13WalletApproval {
        intent: payment.intent,
        public_key: payment.one_time_public_key,
        signature: &signature,
    };
    #[cfg(all(target_os = "android", feature = "k13-android-profile", not(test)))]
    let t = std::time::Instant::now();
    let proof = prover.prove_k13_offline(
        &payment.public,
        payment.fee,
        &approval,
        payment.witness,
        payment.input,
    )?;
    #[cfg(all(target_os = "android", feature = "k13-android-profile", not(test)))]
    crate::android_k13::profile::record("prover_call_us", t);
    #[cfg(all(target_os = "android", feature = "k13-android-profile", not(test)))]
    let enc = std::time::Instant::now();
    let bytes = PrivateNovTransactionV1 {
        public: payment.public,
        recovery_ciphertexts: payment
            .witness
            .produced
            .iter()
            .map(|note| note.recovery_ciphertext)
            .collect(),
        proof: &proof,
    }
    .encode(max_bytes)?;
    #[cfg(all(target_os = "android", feature = "k13-android-profile", not(test)))]
    crate::android_k13::profile::record("encode_us", enc);
    Ok(bytes)
}
