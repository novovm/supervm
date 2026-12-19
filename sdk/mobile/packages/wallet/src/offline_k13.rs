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
    anyhow::ensure!(
        novovm_protocol::private_nov_k13::UCA32,
        "UCA suite for 32-byte asset account identifiers required"
    );
    prover.require_k13_prover()?;
    NovPaymentProofSession::check_k13_wallet_shape(
        payment.intent,
        payment.one_time_public_key,
        payment.witness,
        payment.input,
    )?;
    let approved = Zeroizing::new(
        payment
            .public
            .checked_private_signing_bytes(payment.intent, payment.witness)?,
    );
    drop(approved);
    payment
        .fee
        .check_private_witness(payment.intent, payment.witness)?;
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
    let proof = prover.prove_k13_offline(
        &payment.public,
        payment.fee,
        &approval,
        payment.witness,
        payment.input,
    )?;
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
    check_export_binding(&bytes, max_bytes, payment.fee, &signed)?;
    Ok(bytes)
}

/// Compare the actual encoded transaction to the pre-sign request. A match
/// does not attest to the proof, signature, or the existence of funds.
fn check_export_binding(
    bytes: &[u8],
    limit: usize,
    fee: &PrivateNovFeePolicyV1,
    expected: &[u8; 96],
) -> Result<()> {
    let tx = PrivateNovTransactionV1::decode(bytes, limit)?;
    let auth = novovm_protocol::private_nov_k13::Authorization::decode(tx.proof)?;
    let public = &tx.public;
    let policy = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
    anyhow::ensure!(
        statement(public, &policy, auth.public_key)? == *expected,
        "NOV K13 wire differs from approved statement"
    );
    Ok(())
}

#[cfg(all(test, feature = "k13-uca32"))]
#[test]
#[ignore = "requires the frozen legacy 20-byte NOVOCHAT archives"]
fn reject_pre_uca32_packages() -> Result<()> {
    use novovm_protocol::private_nov_k13::Authorization;
    let root =
        std::path::PathBuf::from(std::env::var_os("NOV_K13_EVIDENCE").expect("missing evidence"));
    for device in ["PKL110-repeat", "R11st"] {
        let bytes = std::fs::read(root.join(device).join("halo2-k13.nvnpay"))?;
        let tx = PrivateNovTransactionV1::decode(&bytes, bytes.len())?;
        assert!(tx.proof.starts_with(b"NVK13A01"));
        assert!(Authorization::decode(tx.proof).is_err());
    }
    Ok(())
}
