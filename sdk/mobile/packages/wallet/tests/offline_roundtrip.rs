use anyhow::{Context, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet};
use novovm_wallet::{
    parse_nov_decimal, verify_signed_transfer, AssetSpendAuthorityV3, TransferRequest,
};
use novovm_wallet_cold::{
    PrivateNovOutputV1, PrivateNovPublicInputsV1, ReviewScope, ReviewedPayment,
    PRIVATE_NOV_SPEND_CONTEXT_V1,
};
use std::{env, path::Path};

#[test]
fn nine_decimal_places_are_exact() -> Result<()> {
    assert_eq!(parse_nov_decimal("100.000000001")?, 100_000_000_001);
    assert_eq!(parse_nov_decimal("0.09")?, 90_000_000);
    for invalid in ["1.0000000001", "1e9", "-1", "1.", "", "1,2", "NaN", "1.2.3"] {
        assert!(parse_nov_decimal(invalid).is_err());
    }
    Ok(())
}

fn digest(name: &str) -> Result<[u8; 32]> {
    let hex = env::var(name)?;
    anyhow::ensure!(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut digest = [0; 32];
    for (i, item) in digest.iter_mut().enumerate() {
        *item = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)?;
    }
    Ok(digest)
}

#[test]
#[ignore = "requires approved AOEM runtime and original genesis pin"]
fn isolated_online_prepare_offline_review_sign_online_verify() -> Result<()> {
    let path = env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("approved runtime path")?;
    let pin = digest("NOVOVM_AOEM_TEST_LIBRARY_SHA256")?;
    let genesis = digest("NOVOVM_UCA_TEST_GENESIS_HEX")?;
    let path = Path::new(&path);
    assert!(AoemCrypto::open(path, [0; 32]).is_err());
    let runtime = AoemCrypto::open(path, pin)?;
    let signer = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let key = signer.generate_keypair()?;
    let receiver = signer.generate_keypair()?;
    let payer = novovm_protocol::uca_spend::spend_key_ref_v1(&key.public_key)?;
    let recipient = novovm_protocol::uca_spend::spend_key_ref_v1(&receiver.public_key)?;
    let chain_id = 91129655606029;
    let amount = parse_nov_decimal("1.000000001")?;
    let fee = parse_nov_decimal("0.000000009")?;
    let intent = TransferRequest {
        chain_id,
        genesis,
        authority: AssetSpendAuthorityV3::Controller,
        payer: payer.to_vec(),
        recipient: recipient.to_vec(),
        authorization_epoch: 1,
        amount_base_units: amount,
        max_fee_base_units: fee,
        nonce: 0,
        not_before_height: 5,
        expires_at_height: 6,
    }
    .into_intent(&key.public_key)?;
    let wire = intent.signing_bytes()?;
    let review = || {
        ReviewedPayment::import(
            &wire,
            ReviewScope {
                chain_id,
                genesis,
                payer: &payer,
                public_key: &key.public_key,
            },
        )
    };
    assert_eq!(review()?.details().amount_base_units, amount.to_string());
    assert!(review()?.approve(&recipient, amount + 1, fee).is_err());
    assert!(review()?.approve(&payer, amount, fee).is_err());
    assert!(review()?.approve(&recipient, amount, fee + 1).is_err());
    assert!(ReviewedPayment::import(
        &wire,
        ReviewScope {
            chain_id,
            genesis: [0; 32],
            payer: &payer,
            public_key: &key.public_key,
        }
    )
    .is_err());
    let approved = review()?.approve(&recipient, amount, fee)?;
    let (context, transcript) = approved.signing_request();
    let signature = signer.sign(
        &key.public_key,
        &key.expanded_secret_key,
        transcript,
        context,
    )?;
    let signed = approved.assemble(signature)?;
    let verifier = runtime.asset_spend_verifier()?;
    assert_eq!(
        verify_signed_transfer(&verifier, &intent, &signed)?
            .signed()
            .encode()?,
        signed
    );
    let mut substituted = intent.clone();
    substituted.recipient = payer.to_vec();
    assert!(verify_signed_transfer(&verifier, &substituted, &signed).is_err());
    let mut inputs = PrivateNovPublicInputsV1 {
        chain_id,
        genesis,
        anchor_height: 4,
        anchor_block_hash: [1; 32],
        anchor_state_root: [2; 32],
        effect_contract: [3; 32],
        nullifiers: vec![[4; 32]],
        outputs: vec![PrivateNovOutputV1 {
            note_commitment: [5; 32],
            recovery_ciphertext_digest: [6; 32],
        }],
    };
    let approved = review()?.approve(&recipient, amount, fee)?;
    let (private_context, private_message) = approved.private_signing_request(&inputs)?;
    assert_eq!(private_context, PRIVATE_NOV_SPEND_CONTEXT_V1);
    let private_signature = signer.sign(
        &key.public_key,
        &key.expanded_secret_key,
        &private_message,
        private_context,
    )?;
    signer.verify(
        &key.public_key,
        &private_message,
        private_context,
        &private_signature,
    )?;
    assert!(verify_signed_transfer(
        &verifier,
        &intent,
        &approved.assemble(private_signature.clone())?
    )
    .is_err());
    inputs.anchor_state_root = [7; 32];
    let other_root_message = inputs.private_signing_bytes(&intent)?;
    assert!(signer
        .verify(
            &key.public_key,
            &other_root_message,
            private_context,
            &private_signature
        )
        .is_err());
    inputs.anchor_state_root = [2; 32];
    inputs.outputs[0].recovery_ciphertext_digest = [8; 32];
    let changed_recovery_message = inputs.private_signing_bytes(&intent)?;
    assert!(signer
        .verify(
            &key.public_key,
            &changed_recovery_message,
            private_context,
            &private_signature
        )
        .is_err());
    inputs.nullifiers.push(inputs.nullifiers[0]);
    assert!(inputs.private_signing_bytes(&intent).is_err());
    let mut tampered = signed;
    *tampered
        .last_mut()
        .context("signed payment cannot be empty")? ^= 1;
    assert!(verify_signed_transfer(&verifier, &intent, &tampered).is_err());
    Ok(())
}
