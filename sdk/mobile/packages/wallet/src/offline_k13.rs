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

#[cfg(all(test, feature = "k13-android-offline", not(feature = "k13-uca32")))]
#[test]
#[ignore = "requires archived NOVOCHAT device exports"]
fn check_device_export_binding() -> Result<()> {
    use novovm_protocol::private_nov_k13::Authorization;
    let root =
        std::path::PathBuf::from(std::env::var_os("NOV_K13_EVIDENCE").expect("missing evidence"));
    for device in ["PKL110-repeat", "R11st"] {
        let dir = root.join(device);
        let raw = std::fs::read(dir.join("halo2-k13.nvnpay"))?;
        let policy = std::fs::read(dir.join("policy.bin"))?;
        let (vault, rate_bps, round_up, minimum, maximum) = postcard::from_bytes(&policy)?;
        let fee = PrivateNovFeePolicyV1 {
            vault,
            rate_bps,
            round_up,
            minimum,
            maximum,
        };
        let n = raw.len();
        let tx = PrivateNovTransactionV1::decode(&raw, n)?;
        let p = &tx.public;
        let auth = Authorization::decode(tx.proof)?;
        let policy = fee.digest(p.chain_id, &p.genesis, &p.effect_contract)?;
        let expected = statement(p, &policy, auth.public_key)?;
        let check = |bytes: &[u8]| check_export_binding(bytes, n, &fee, &expected);
        check(&raw)?;
        for mutate in [
            (|p: &mut PrivateNovPublicInputsV1| p.anchor_state_root[0] ^= 1)
                as fn(&mut PrivateNovPublicInputsV1),
            |p| p.anchor_block_hash[0] ^= 1,
            |p| p.anchor_height ^= 1,
            |p| p.nullifiers[0][0] ^= 1,
            |p| p.outputs[0].note_commitment[0] ^= 1,
            |p| p.outputs[1].note_commitment[0] ^= 1,
            |p| p.outputs[2].note_commitment[0] ^= 1,
            |p| p.effect_contract[0] ^= 1,
        ] {
            let mut altered = PrivateNovTransactionV1::decode(&raw, n)?;
            mutate(&mut altered.public);
            assert!(check(&altered.encode(n)?).is_err());
        }
        for field in tx
            .recovery_ciphertexts
            .iter()
            .copied()
            .chain([auth.public_key.as_slice()])
        {
            let offset = field.as_ptr() as usize - raw.as_ptr() as usize;
            let mut altered = raw.clone();
            altered[offset] ^= 1;
            assert!(check(&altered).is_err());
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "k13-uca32"))]
#[test]
#[ignore = "requires the frozen pre-UCA32 NOVOCHAT archives"]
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
