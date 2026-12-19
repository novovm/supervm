//! Signature coverage only. These are transcript test vectors, not issued
//! assets, a certified H2, a proof verdict or an admission test.
#![cfg(feature = "k13-uca32")]

use anyhow::{ensure, Context, Result};
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, PqVerificationError::InvalidSignature},
    AoemExecFacade, AoemExecOpenOptions,
};
use novovm_protocol::{
    native_economics::NOV_ATOMS_PER_NOV,
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovOutputV1, PrivateNovPublicInputsV1,
        PRIVATE_NOV_SPEND_CONTEXT_V1,
    },
    private_nov_k13::{statement, ten_qualification, SPEND_CONTEXT},
    uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, NATIVE_NOV_ASSET},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

#[test]
#[ignore = "requires a pinned AOEM ML-DSA-65 runtime, no wallet or node"]
fn h3_controller_and_one_time_signature_coverage() -> Result<()> {
    let path = std::fs::canonicalize(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("missing AOEM test library")?,
    )?;
    let pin = std::env::var("NOVOVM_AOEM_TEST_SHA256")?;
    ensure!(
        format!("{:X}", Sha256::digest(std::fs::read(&path)?)).eq_ignore_ascii_case(&pin),
        "unexpected AOEM test library"
    );
    let facade = AoemExecFacade::open(path, AoemExecOpenOptions::default())?;
    let runtime = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let controller = runtime.generate_keypair()?;
    let ephemeral = runtime.generate_keypair()?;
    let controller_context = PRIVATE_NOV_SPEND_CONTEXT_V1;
    let one_time_context = ten_qualification::CONTEXT;
    let intent = AssetSpendIntentV3 {
        authority: AssetSpendAuthorityV3::Controller,
        chain_id: 97,
        genesis: [1; 32],
        payer: vec![2; 32],
        recipient: vec![3; 32],
        asset: NATIVE_NOV_ASSET,
        amount: NOV_ATOMS_PER_NOV,
        max_fee: NOV_ATOMS_PER_NOV / 1000,
        nonce: 1,
        not_before_height: 3,
        expires_at_height: 4,
        authority_update: None,
        recipient_creation: None,
        authorization_epoch: 1,
        spend_key_ref: spend_key_ref_v1(&controller.public_key)?,
    };
    let public = PrivateNovPublicInputsV1 {
        chain_id: intent.chain_id,
        genesis: intent.genesis,
        anchor_height: 2,
        anchor_block_hash: [4; 32],
        anchor_state_root: [5; 32],
        effect_contract: [6; 32],
        nullifiers: vec![[7; 32]],
        outputs: [8, 9, 10]
            .map(|i| PrivateNovOutputV1 {
                note_commitment: [i; 32],
                recovery_ciphertext_digest: [i + 10; 32],
            })
            .to_vec(),
    };
    let fee = PrivateNovFeePolicyV1 {
        vault: [11; 32],
        rate_bps: 10,
        round_up: true,
        minimum: 1,
        maximum: NOV_ATOMS_PER_NOV,
    };
    let request = Zeroizing::new(public.private_signing_bytes(&intent)?);
    let policy = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
    let approved = statement(&public, &policy, &ephemeral.public_key)?;
    let private_sig = Zeroizing::new(runtime.sign(
        &controller.public_key,
        &controller.expanded_secret_key,
        &request,
        controller_context,
    )?);
    let public_sig = runtime.sign(
        &ephemeral.public_key,
        &ephemeral.expanded_secret_key,
        &approved,
        one_time_context,
    )?;
    let check =
        |p: &PrivateNovPublicInputsV1, i: &AssetSpendIntentV3, policy: &PrivateNovFeePolicyV1| {
            let message = Zeroizing::new(p.private_signing_bytes(i).unwrap());
            let digest = policy
                .digest(p.chain_id, &p.genesis, &p.effect_contract)
                .unwrap();
            let stmt = statement(p, &digest, &ephemeral.public_key).unwrap();
            (
                runtime.verify(
                    &controller.public_key,
                    &message,
                    controller_context,
                    &private_sig,
                ),
                runtime.verify(&ephemeral.public_key, &stmt, one_time_context, &public_sig),
            )
        };
    let valid = Ok(());
    let invalid = Err(InvalidSignature);
    assert_eq!(check(&public, &intent, &fee), (valid, valid));
    let reject_both = |edit: fn(&mut PrivateNovPublicInputsV1)| {
        let mut other = public.clone();
        edit(&mut other);
        assert_eq!(check(&other, &intent, &fee), (invalid, invalid));
    };
    reject_both(|p| p.anchor_height += 1);
    reject_both(|p| p.anchor_block_hash[0] ^= 1);
    reject_both(|p| p.anchor_state_root[0] ^= 1);
    reject_both(|p| p.effect_contract[0] ^= 1);
    reject_both(|p| p.nullifiers[0][0] ^= 1);
    reject_both(|p| p.outputs.swap(0, 1));
    reject_both(|p| p.outputs[2].note_commitment[0] ^= 1);
    reject_both(|p| p.outputs[0].recovery_ciphertext_digest[0] ^= 1);

    // The public signer cannot vouch for the private controller epoch.
    // The fee schedule must come independently from the approved contract.
    let mut stale = intent.clone();
    stale.authorization_epoch += 1;
    assert_eq!(check(&public, &stale, &fee), (invalid, valid));
    let other_fee = PrivateNovFeePolicyV1 {
        rate_bps: fee.rate_bps + 1,
        ..fee
    };
    assert_eq!(check(&public, &intent, &other_fee), (valid, invalid));
    assert_eq!(
        runtime.verify(&ephemeral.public_key, &approved, SPEND_CONTEXT, &public_sig),
        invalid
    );
    assert_eq!(
        runtime.verify(
            &ephemeral.public_key,
            &request,
            controller_context,
            &private_sig
        ),
        invalid
    );
    assert_eq!(
        runtime.verify(
            &controller.public_key,
            &approved,
            one_time_context,
            &public_sig
        ),
        invalid
    );
    assert_eq!(check(&public, &intent, &fee), (valid, valid));
    Ok(())
}
