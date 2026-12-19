use anyhow::{Context, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet};
use novovm_wallet::{
    parse_nov_decimal, verify_signed_transfer, AssetSpendAuthorityV3, TransferRequest,
};
use novovm_wallet_cold::{
    PrivateNovFeeOutputV1, PrivateNovNoteWitnessV1, PrivateNovPaymentWitnessV1,
    PrivateNovPublicInputsV1, ReviewScope, ReviewedPayment, PRIVATE_NOV_SPEND_CONTEXT_V1,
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

fn qualified_wallet_runtime() -> Result<(AoemCrypto, [u8; 32])> {
    let path = env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("approved runtime path")?;
    let pin = digest("NOVOVM_AOEM_TEST_LIBRARY_SHA256")?;
    let genesis = digest("NOVOVM_UCA_TEST_GENESIS_HEX")?;
    let path = Path::new(&path);
    assert!(AoemCrypto::open(path, [0; 32]).is_err());
    Ok((AoemCrypto::open(path, pin)?, genesis))
}

#[test]
#[ignore = "requires approved AOEM runtime and original genesis pin"]
fn isolated_online_prepare_offline_review_sign_online_verify() -> Result<()> {
    let (runtime, genesis) = qualified_wallet_runtime()?;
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
    let mut tampered = signed;
    *tampered
        .last_mut()
        .context("signed payment cannot be empty")? ^= 1;
    assert!(verify_signed_transfer(&verifier, &intent, &tampered).is_err());
    Ok(())
}

#[test]
#[ignore = "requires approved AOEM runtime and original genesis pin"]
fn private_payment_signs_only_the_reviewed_conserving_notes() -> Result<()> {
    use novovm_exec::pq_signature::MldsaKeyPair;
    use novovm_protocol::{native_query::AccountId, uca_spend::spend_key_ref_v1};
    use novovm_wallet::{
        prepare_private_note, ExpectedNovRecipientAuthority, NovNoteViewingKeyV1,
        NovViewingKeyClaimV2, SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
    };

    let (runtime, genesis) = qualified_wallet_runtime()?;
    let signer = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let chain_id = 91129655606029;
    let payer_key = signer.generate_keypair()?;
    let recipient_key = signer.generate_keypair()?;
    let collector_key = signer.generate_keypair()?;
    let account = |key: &MldsaKeyPair| spend_key_ref_v1(&key.public_key).map(AccountId::Bytes32);
    let payer = account(&payer_key)?;
    let recipient = account(&recipient_key)?;
    let collector = account(&collector_key)?;
    let view = NovNoteViewingKeyV1::generate()?;
    let note = |key: &MldsaKeyPair, amount: u128| {
        let owner = account(key)?;
        let claim = NovViewingKeyClaimV2 {
            chain_id,
            genesis,
            account: owner.clone(),
            authorization_epoch: 1,
            viewing_public_key: view.public_key(),
            nullifier_key_commitment: view.nullifier_key_commitment(chain_id, &genesis, &owner)?,
        };
        let signature = signer.sign(
            &key.public_key,
            &key.expanded_secret_key,
            &claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?;
        prepare_private_note(
            &signer,
            &ExpectedNovRecipientAuthority {
                chain_id,
                genesis: &genesis,
                account: &owner,
                active: true,
                authorization_epoch: 1,
                management_key_ref: spend_key_ref_v1(&key.public_key)?,
            },
            &SignedNovViewingKey {
                claim: &claim,
                controller_public_key: &key.public_key,
                signature: &signature,
            },
            amount,
        )
    };
    let source = note(&payer_key, 111)?;
    let incoming = note(&recipient_key, 100)?;
    let change = note(&payer_key, 9)?;
    let fee = note(&collector_key, 2)?;
    // The output order carries no public recipient or fee role.
    let produced = [change.witness(), fee.witness(), incoming.witness()];
    let spent = [source.witness()];
    let key = view.nullifier_key(chain_id, &genesis, &payer)?;
    let nullifier = |out| {
        novovm_protocol::private_nov::private_nov_note_nullifier_v1(chain_id, &genesis, out, &key)
    };
    let spending_keys = [&*key];
    let allocations = [PrivateNovFeeOutputV1 {
        index: 1,
        recipient: &collector,
        amount: 2,
    }];
    let witness = PrivateNovPaymentWitnessV1 {
        consumed: &spent,
        input_nullifier_keys: &spending_keys,
        produced: &produced,
        recipient_index: 2,
        fee_outputs: &allocations,
    };
    let mut inputs = PrivateNovPublicInputsV1 {
        chain_id,
        genesis,
        anchor_height: 4,
        anchor_block_hash: [1; 32],
        anchor_state_root: [2; 32],
        effect_contract: [3; 32],
        nullifiers: vec![nullifier(&source.output)],
        outputs: produced.iter().map(|note| note.output).collect(),
    };
    let mut intent = TransferRequest {
        chain_id,
        genesis,
        authority: AssetSpendAuthorityV3::Controller,
        payer: payer.as_bytes().to_vec(),
        recipient: recipient.as_bytes().to_vec(),
        authorization_epoch: 1,
        amount_base_units: 100,
        max_fee_base_units: 2,
        nonce: 0,
        not_before_height: 5,
        expires_at_height: 6,
    }
    .into_intent(&payer_key.public_key)?;

    let approved = ReviewedPayment::import(
        &intent.signing_bytes()?,
        ReviewScope {
            chain_id,
            genesis,
            payer: payer.as_bytes(),
            public_key: &payer_key.public_key,
        },
    )?
    .approve(recipient.as_bytes(), 100, 2)?;
    let (context, message) = approved.private_signing_request(&inputs, &witness)?;
    assert_eq!(context, PRIVATE_NOV_SPEND_CONTEXT_V1);
    let signature = signer.sign(
        &payer_key.public_key,
        &payer_key.expanded_secret_key,
        &message,
        context,
    )?;
    let independent_verifier = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    // Even a pinned historical FULLMAX with opcode 102 cannot select the retired writer.
    assert!(runtime.open_nov_payment_verifier().is_ok());
    assert!(runtime.open_nov_payment_proof().is_err());
    let policy = novovm_protocol::private_nov::PrivateNovFeePolicyV1 {
        vault: novovm_protocol::private_nov::private_nov_owner_reference(&collector),
        rate_bps: 200,
        round_up: false,
        minimum: 0,
        maximum: u128::MAX,
    };
    let approval = novovm_wallet::PrivateNovPaymentApproval {
        intent: &intent,
        public_key: payer_key.public_key.as_slice().try_into()?,
        signature: signature.as_slice().try_into()?,
    };
    approval.verify_local(&independent_verifier, &inputs, &policy, &witness)?;
    let other_key = novovm_wallet::PrivateNovPaymentApproval {
        public_key: recipient_key.public_key.as_slice().try_into()?,
        ..approval
    };
    assert!(other_key
        .verify_local(&independent_verifier, &inputs, &policy, &witness)
        .is_err());
    let mut wrong_signature = *approval.signature;
    wrong_signature[0] ^= 1;
    let changed = novovm_wallet::PrivateNovPaymentApproval {
        signature: &wrong_signature,
        ..approval
    };
    assert!(changed
        .verify_local(&independent_verifier, &inputs, &policy, &witness)
        .is_err());
    for other_height in [3, 5, u64::MAX] {
        inputs.anchor_height = other_height;
        assert!(inputs
            .checked_private_signing_bytes(&intent, &witness)
            .is_err());
    }
    inputs.anchor_height = 4;
    inputs.anchor_state_root[0] ^= 1;
    assert!(approval
        .verify_local(&independent_verifier, &inputs, &policy, &witness)
        .is_err());
    inputs.anchor_state_root[0] ^= 1;

    // The signature authority can change while the note's identifier stays
    // unchanged. This exercises the wallet contract without a chain write.
    let next_controller = signer.generate_keypair()?;
    let mut rotated = intent.clone();
    rotated.authorization_epoch += 1;
    rotated.spend_key_ref = spend_key_ref_v1(&next_controller.public_key)?;
    let replacement = ReviewedPayment::import(
        &rotated.signing_bytes()?,
        ReviewScope {
            chain_id,
            genesis,
            payer: payer.as_bytes(),
            public_key: &next_controller.public_key,
        },
    )?
    .approve(recipient.as_bytes(), 100, 2)?;
    let (rotated_context, rotated_message) =
        replacement.private_signing_request(&inputs, &witness)?;
    assert_ne!(rotated_message, message);
    let rotated_signature = signer.sign(
        &next_controller.public_key,
        &next_controller.expanded_secret_key,
        &rotated_message,
        rotated_context,
    )?;
    independent_verifier.verify(
        &next_controller.public_key,
        &rotated_message,
        rotated_context,
        &rotated_signature,
    )?;
    assert_eq!(inputs.nullifiers, [nullifier(&source.output)]);

    assert!(verify_signed_transfer(
        &runtime.asset_spend_verifier()?,
        &intent,
        &approved.assemble(signature.clone())?,
    )
    .is_err());

    let redirected = note(&collector_key, 9)?;
    let redirected_outputs = [redirected.witness(), fee.witness(), incoming.witness()];
    let original_change = std::mem::replace(&mut inputs.outputs[0], redirected.output);
    assert!(inputs
        .checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                produced: &redirected_outputs,
                ..witness
            }
        )
        .is_err());
    inputs.outputs[0] = original_change;

    let minted = note(&payer_key, 10)?;
    let minted_outputs = [minted.witness(), fee.witness(), incoming.witness()];
    inputs.outputs[0] = minted.output;
    assert!(matches!(
        inputs.checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                produced: &minted_outputs,
                ..witness
            }
        ),
        Err(novovm_protocol::private_nov::PrivateNovInputError::Value)
    ));
    inputs.outputs[0] = original_change;

    let original_nullifier = inputs.nullifiers[0];
    inputs.nullifiers[0] = [0xef; 32];
    assert!(matches!(
        inputs.checked_private_signing_bytes(&intent, &witness),
        Err(novovm_protocol::private_nov::PrivateNovInputError::Nullifier)
    ));
    inputs.nullifiers[0] = original_nullifier;
    let restored = NovNoteViewingKeyV1::restore(view.protected_seed())?;
    let restored_key = restored.nullifier_key(chain_id, &genesis, &payer)?;
    assert_eq!(&*restored_key, &*key);
    let wrong_view = NovNoteViewingKeyV1::generate()?;
    let wrong_key = wrong_view.nullifier_key(chain_id, &genesis, &payer)?;
    assert!(matches!(
        inputs.checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                input_nullifier_keys: &[&*wrong_key],
                ..witness
            }
        ),
        Err(novovm_protocol::private_nov::PrivateNovInputError::Nullifier)
    ));

    let oversized_source = note(&payer_key, u128::MAX)?;
    let wrapping_source = note(&payer_key, 112)?;
    let overflowing_spent = [oversized_source.witness(), wrapping_source.witness()];
    let both_keys = [&*key, &*key];
    inputs.nullifiers = vec![
        nullifier(&oversized_source.output),
        nullifier(&wrapping_source.output),
    ];
    // The exact sum is 2^128 + 111, while the produced value is 111.
    assert!(matches!(
        inputs.checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                consumed: &overflowing_spent,
                input_nullifier_keys: &both_keys,
                ..witness
            }
        ),
        Err(novovm_protocol::private_nov::PrivateNovInputError::Value)
    ));
    inputs.nullifiers[0] = original_nullifier;
    let repeated = [source.witness(), source.witness()];
    assert!(matches!(
        inputs.checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                consumed: &repeated,
                input_nullifier_keys: &both_keys,
                ..witness
            }
        ),
        Err(novovm_protocol::private_nov::PrivateNovInputError::Witness)
    ));
    inputs.nullifiers[1] = inputs.nullifiers[0];
    assert!(inputs.private_signing_bytes(&intent).is_err());
    inputs.nullifiers.pop();

    intent.max_fee = 1;
    assert!(matches!(
        inputs.checked_private_signing_bytes(&intent, &witness),
        Err(novovm_protocol::private_nov::PrivateNovInputError::Value)
    ));
    intent.max_fee = 2;

    let changed_recovery = [
        change.witness(),
        fee.witness(),
        PrivateNovNoteWitnessV1 {
            recovery_ciphertext: &change.recovery_ciphertext,
            ..incoming.witness()
        },
    ];
    assert!(inputs
        .checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                produced: &changed_recovery,
                ..witness
            }
        )
        .is_err());
    assert!(inputs
        .checked_private_signing_bytes(
            &intent,
            &PrivateNovPaymentWitnessV1 {
                recipient_index: 0,
                ..witness
            }
        )
        .is_err());
    inputs.anchor_state_root = [7; 32];
    let new_root = inputs.checked_private_signing_bytes(&intent, &witness)?;
    assert!(independent_verifier
        .verify(&payer_key.public_key, &new_root, context, &signature)
        .is_err());
    Ok(())
}

#[test]
fn recovery_opening_must_match_the_committed_note_and_selected_account() -> Result<()> {
    use novovm_protocol::native_query::AccountId;
    use novovm_wallet::{check_recovered_note, PrivateNovNoteOpeningV2};

    let chain_id = 7;
    let genesis = [0x11; 32];
    let account = AccountId::Bytes20([0x42; 20]);
    let mut opening = PrivateNovNoteOpeningV2 {
        owner: account.clone(),
        amount: 72,
        blinding: [0x73; 32],
        nullifier_key_commitment:
            novovm_protocol::private_nov::private_nov_nullifier_key_commitment_v1(&[0x34; 32]),
    };
    // The AOEM value proof checks the same byte-level vector.
    let ciphertext = b"NOV recovery fixture";
    let output = opening.output(chain_id, &genesis, ciphertext)?;
    let expected_commitment = [
        0x3a, 0xbb, 0x85, 0x9b, 0x00, 0x58, 0xa7, 0xdd, 0xc5, 0xcc, 0x42, 0x3c, 0x85, 0x50, 0xb4,
        0xb5, 0x92, 0xe2, 0x61, 0xd9, 0x97, 0x11, 0xdb, 0x8e, 0xb4, 0xb6, 0x03, 0x7e, 0x82, 0xfb,
        0xca, 0x74,
    ];
    let expected_recovery = [
        0x82, 0x7f, 0x02, 0x8b, 0xeb, 0xe1, 0x5f, 0xcf, 0xef, 0xb6, 0xbf, 0x42, 0x28, 0x4c, 0x9f,
        0x93, 0xac, 0x9b, 0x31, 0x71, 0xa6, 0x2e, 0xdc, 0x4e, 0x51, 0xcf, 0xbf, 0xe9, 0x36, 0xc5,
        0x2f, 0x9a,
    ];
    assert_eq!(output.note_commitment, expected_commitment);
    assert_eq!(output.recovery_ciphertext_digest, expected_recovery);
    assert_eq!(
        check_recovered_note(chain_id, &genesis, &account, &output, ciphertext, &opening)?,
        72
    );
    assert!(check_recovered_note(
        chain_id + 1,
        &genesis,
        &account,
        &output,
        ciphertext,
        &opening
    )
    .is_err());
    assert!(check_recovered_note(
        chain_id,
        &genesis,
        &AccountId::Bytes20([0x43; 20]),
        &output,
        ciphertext,
        &opening
    )
    .is_err());
    assert!(check_recovered_note(
        chain_id,
        &genesis,
        &account,
        &output,
        b"other ciphertext",
        &opening
    )
    .is_err());
    opening.amount += 1;
    assert!(
        check_recovered_note(chain_id, &genesis, &account, &output, ciphertext, &opening).is_err()
    );
    Ok(())
}

#[test]
#[ignore = "requires approved AOEM runtime and original genesis pin"]
fn private_note_recovery_requires_the_viewing_key_and_committed_output() -> Result<()> {
    use hpke::{kem::X25519HkdfSha256, Kem, Serializable};
    use novovm_protocol::{native_query::AccountId, uca_spend::spend_key_ref_v1};
    use novovm_wallet::{
        prepare_private_note, recover_private_note, ExpectedNovRecipientAuthority,
        NovNoteViewingKeyV1, NovViewingKeyClaimV2, SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
    };

    let chain_id = 91129655606029;
    let (runtime, genesis) = qualified_wallet_runtime()?;
    let controller = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let key = controller.generate_keypair()?;
    let management_key_ref = spend_key_ref_v1(&key.public_key)?;
    let view = NovNoteViewingKeyV1::generate()?;
    let sign_view = |claim: &NovViewingKeyClaimV2| {
        Ok::<_, anyhow::Error>(controller.sign(
            &key.public_key,
            &key.expanded_secret_key,
            &claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?)
    };
    let owner = AccountId::Bytes32([0x42; 32]);
    let expected = ExpectedNovRecipientAuthority {
        chain_id,
        genesis: &genesis,
        account: &owner,
        active: true,
        authorization_epoch: 1,
        management_key_ref,
    };
    let claim = NovViewingKeyClaimV2 {
        chain_id,
        genesis,
        account: owner.clone(),
        authorization_epoch: 1,
        viewing_public_key: view.public_key(),
        nullifier_key_commitment: view.nullifier_key_commitment(chain_id, &genesis, &owner)?,
    };
    let signature = sign_view(&claim)?;
    let signed = SignedNovViewingKey {
        claim: &claim,
        controller_public_key: &key.public_key,
        signature: &signature,
    };
    let outgoing = prepare_private_note(&controller, &expected, &signed, 72)?;
    let second = prepare_private_note(&controller, &expected, &signed, 72)?;
    let substituted_claim = NovViewingKeyClaimV2 {
        account: claim.account.clone(),
        viewing_public_key: NovNoteViewingKeyV1::generate()?.public_key(),
        ..claim
    };
    assert!(prepare_private_note(
        &controller,
        &expected,
        &SignedNovViewingKey {
            claim: &substituted_claim,
            ..signed
        },
        72
    )
    .is_err());
    assert!(prepare_private_note(
        &controller,
        &ExpectedNovRecipientAuthority {
            authorization_epoch: 2,
            ..expected
        },
        &signed,
        72
    )
    .is_err());
    let rotated_key = controller.generate_keypair()?;
    let forged_signature = controller.sign(
        &rotated_key.public_key,
        &rotated_key.expanded_secret_key,
        &substituted_claim.signing_bytes()?,
        NOV_VIEWING_KEY_CONTEXT_V2,
    )?;
    assert!(prepare_private_note(
        &controller,
        &expected,
        &SignedNovViewingKey {
            claim: &substituted_claim,
            controller_public_key: &rotated_key.public_key,
            signature: &forged_signature,
        },
        72
    )
    .is_err());

    assert!(prepare_private_note(
        &controller,
        &ExpectedNovRecipientAuthority {
            authorization_epoch: 2,
            management_key_ref: spend_key_ref_v1(&rotated_key.public_key)?,
            ..expected
        },
        &signed,
        72
    )
    .is_err());
    assert!(prepare_private_note(
        &controller,
        &ExpectedNovRecipientAuthority {
            active: false,
            ..expected
        },
        &signed,
        72
    )
    .is_err());
    assert!(prepare_private_note(
        &controller,
        &ExpectedNovRecipientAuthority {
            chain_id: chain_id + 1,
            ..expected
        },
        &signed,
        72
    )
    .is_err());

    assert_ne!(outgoing.output, second.output);
    assert_ne!(outgoing.opening().blinding, second.opening().blinding);
    assert_eq!(
        outgoing.recovery_ciphertext.len(),
        second.recovery_ciphertext.len()
    );
    let short_owner = AccountId::Bytes20([0x42; 20]);
    let short_claim = NovViewingKeyClaimV2 {
        account: short_owner.clone(),
        nullifier_key_commitment: view.nullifier_key_commitment(
            chain_id,
            &genesis,
            &short_owner,
        )?,
        ..claim
    };
    let short_signature = sign_view(&short_claim)?;
    assert!(prepare_private_note(
        &controller,
        &ExpectedNovRecipientAuthority {
            account: &short_owner,
            ..expected
        },
        &SignedNovViewingKey {
            claim: &short_claim,
            controller_public_key: &key.public_key,
            signature: &short_signature,
        },
        72,
    )
    .is_err());
    assert!(recover_private_note(
        chain_id,
        &genesis,
        &short_owner,
        &view,
        &outgoing.output,
        &outgoing.recovery_ciphertext,
    )
    .is_err());
    let restored = NovNoteViewingKeyV1::restore(view.protected_seed())?;
    let recovered = recover_private_note(
        chain_id,
        &genesis,
        &owner,
        &restored,
        &outgoing.output,
        &outgoing.recovery_ciphertext,
    )?;
    assert_eq!(recovered.amount, 72);
    assert_eq!(recovered.blinding, outgoing.opening().blinding);

    let wrong_key = NovNoteViewingKeyV1::generate()?;
    assert!(recover_private_note(
        chain_id,
        &genesis,
        &owner,
        &wrong_key,
        &outgoing.output,
        &outgoing.recovery_ciphertext,
    )
    .is_err());
    assert!(recover_private_note(
        chain_id + 1,
        &genesis,
        &owner,
        &view,
        &outgoing.output,
        &outgoing.recovery_ciphertext,
    )
    .is_err());
    assert!(recover_private_note(
        chain_id,
        &genesis,
        &owner,
        &view,
        &outgoing.output,
        &second.recovery_ciphertext,
    )
    .is_err());
    let mut tampered = outgoing.recovery_ciphertext.clone();
    *tampered.last_mut().context("nonempty NOV note envelope")? ^= 1;
    assert!(recover_private_note(
        chain_id,
        &genesis,
        &owner,
        &view,
        &outgoing.output,
        &tampered,
    )
    .is_err());

    let legacy_public = X25519HkdfSha256::derive_keypair(view.protected_seed().as_ref()).1;
    assert_ne!(legacy_public.to_bytes().as_slice(), &view.public_key());
    let mut foreign_envelope = outgoing.recovery_ciphertext.clone();
    foreign_envelope[..8].copy_from_slice(b"NVHPKE01");
    assert!(recover_private_note(
        chain_id,
        &genesis,
        &owner,
        &view,
        &outgoing.output,
        &foreign_envelope,
    )
    .is_err());
    Ok(())
}

#[cfg(feature = "native-client")]
#[test]
#[ignore = "requires the independently verified original-chain H4 cache"]
fn original_chain_recipient_authority_is_read_from_certified_state() -> Result<()> {
    use novovm_protocol::native_query::AccountId;
    use novovm_wallet::{
        native::{prepare_private_note_from_installed_state, InstalledNovRecipientState},
        NovNoteViewingKeyV1, NovViewingKeyClaimV2, SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
    };

    fn decode_hex(value: &str) -> Result<Vec<u8>> {
        anyhow::ensure!(value.len() % 2 == 0 && value.bytes().all(|b| b.is_ascii_hexdigit()));
        (0..value.len())
            .step_by(2)
            .map(|i| Ok(u8::from_str_radix(&value[i..i + 2], 16)?))
            .collect()
    }

    let fixture: serde_json::Value = serde_json::from_slice(&std::fs::read(
        env::var_os("NOVOVM_TEST_CERTIFIED_RECIPIENT").context("original-chain fixture")?,
    )?)?;
    let field = |name: &str| {
        fixture[name]
            .as_str()
            .with_context(|| format!("missing {name}"))
    };
    let profile = Path::new(field("profile")?);
    let profile_pin = field("profile_sha256")?;
    let state = Path::new(field("state_dir")?);
    let identity = decode_hex(field("account")?)?;
    let account = match identity.len() {
        20 => AccountId::Bytes20(identity.as_slice().try_into()?),
        32 => AccountId::Bytes32(identity.as_slice().try_into()?),
        _ => anyhow::bail!("invalid fixture account width"),
    };
    assert!(InstalledNovRecipientState::open(profile, &"0".repeat(64), state).is_err());
    let mut resolver = InstalledNovRecipientState::open(profile, profile_pin, state)?;
    let authority = resolver.read_account(&account)?;
    assert_eq!(authority.chain_id, 91129655606029);
    assert_eq!(
        authority.height,
        fixture["height"]
            .as_u64()
            .context("missing fixture height")?
    );
    assert_eq!(
        authority.state_root.as_slice(),
        decode_hex(field("state_root")?)?
    );
    assert_eq!(authority.account, account);
    assert!(authority.active);
    assert_eq!(
        authority.authorization_epoch,
        fixture["epoch"]
            .as_u64()
            .context("missing expected epoch")?
    );
    assert_eq!(
        authority.management_key_ref.as_slice(),
        decode_hex(field("key_ref")?)?
    );
    assert!(resolver
        .read_account(&AccountId::Bytes32([0xfe; 32]))
        .is_err());

    let mut altered =
        InstalledNovRecipientState::open(profile, profile_pin, Path::new(field("tampered_dir")?))?;
    assert!(altered.read_account(&account).is_err());

    let (runtime, _) = qualified_wallet_runtime()?;
    let verifier = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let other_controller = verifier.generate_keypair()?;
    let viewing = NovNoteViewingKeyV1::generate()?;
    let claim = NovViewingKeyClaimV2 {
        chain_id: authority.chain_id,
        genesis: authority.genesis,
        nullifier_key_commitment: viewing.nullifier_key_commitment(
            authority.chain_id,
            &authority.genesis,
            &account,
        )?,
        account,
        authorization_epoch: authority.authorization_epoch,
        viewing_public_key: viewing.public_key(),
    };
    let signature = verifier.sign(
        &other_controller.public_key,
        &other_controller.expanded_secret_key,
        &claim.signing_bytes()?,
        NOV_VIEWING_KEY_CONTEXT_V2,
    )?;
    let signed = SignedNovViewingKey {
        claim: &claim,
        controller_public_key: &other_controller.public_key,
        signature: &signature,
    };
    // Preserve the wrong-controller test independently of this older
    // snapshot's lack of an authenticated private view record.
    assert!(novovm_wallet::verify_receiving_viewing_key(
        &verifier,
        &novovm_wallet::ExpectedNovRecipientAuthority {
            chain_id: authority.chain_id,
            genesis: &authority.genesis,
            account: &account,
            active: authority.active,
            authorization_epoch: authority.authorization_epoch,
            management_key_ref: authority.management_key_ref,
        },
        &signed,
    )
    .is_err());
    let missing_pin = [0; 32];
    assert!(prepare_private_note_from_installed_state(
        &mut resolver,
        &verifier,
        missing_pin,
        authority.state_root,
        &claim.account,
        &signed,
        1
    )
    .is_err());
    let unrelated = AccountId::Bytes20([0xfd; 20]);
    let error = prepare_private_note_from_installed_state(
        &mut resolver,
        &verifier,
        missing_pin,
        authority.state_root,
        &unrelated,
        &signed,
        1,
    )
    .err()
    .context("wallet must reject a descriptor swapped for a different account")?;
    assert!(error.to_string().contains("different receiving account"));
    Ok(())
}

#[cfg(feature = "native-client")]
#[test]
#[ignore = "requires the independently verified original-chain H4 cache and pinned runtime"]
fn private_nov_paths_and_spent_keys_use_the_original_state_tree() -> Result<()> {
    use novovm_node::native_pipeline::{
        business::nov_privacy::note_state::{
            check_private_nov_batch_parent, check_private_nov_parent, payment_program_id,
            payment_receipt_codec, read_private_nov_input_paths,
        },
        execution::plan::BatchContext,
        state::tree::{
            read_state_value, stage_state_update, state_key_hash, validate_state_node_bytes,
            NodeHash, StateChange, StateNodeReader,
        },
    };
    use novovm_protocol::{
        native_query::AccountId,
        private_nov::{private_note_state_key_v1, private_nullifier_state_key_v1},
        uca_spend::spend_key_ref_v1,
    };
    use novovm_wallet::{
        native::InstalledNovRecipientState, prepare_private_note, ExpectedNovRecipientAuthority,
        NovNoteViewingKeyV1, NovViewingKeyClaimV2, SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
    };
    use std::{collections::BTreeMap, fs, io, path::PathBuf};

    struct ReadOnlyArchive {
        directory: PathBuf,
        overlay: BTreeMap<NodeHash, Vec<u8>>,
    }

    impl StateNodeReader for ReadOnlyArchive {
        fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
            if let Some(bytes) = self.overlay.get(hash) {
                return Ok(Some(bytes.clone()));
            }
            let id: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
            match fs::read(self.directory.join(format!("0x{id}.node"))) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            }
        }
    }

    let fixture: serde_json::Value = serde_json::from_slice(&fs::read(
        env::var_os("NOVOVM_TEST_CERTIFIED_RECIPIENT").context("original-chain fixture")?,
    )?)?;
    let field = |name: &str| {
        fixture[name]
            .as_str()
            .with_context(|| format!("missing {name}"))
    };
    let state = Path::new(field("state_dir")?);
    let mut wallet = InstalledNovRecipientState::open(
        Path::new(field("profile")?),
        field("profile_sha256")?,
        state,
    )?;
    let mut directories = vec![state.join("NOVOVM/native-discovery")];
    let mut leaves = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                if entry.file_name() == "state-nodes" {
                    if entry
                        .path()
                        .join(format!("0x{}.node", field("state_root")?))
                        .is_file()
                    {
                        leaves.push(entry.path());
                    }
                } else {
                    directories.push(entry.path());
                }
            }
        }
    }
    anyhow::ensure!(leaves.len() == 1, "expected one installed archive cache");

    let (runtime, genesis) = qualified_wallet_runtime()?;
    let controller = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let controller_key = controller.generate_keypair()?;
    let key_ref = spend_key_ref_v1(&controller_key.public_key)?;
    let owner = AccountId::Bytes32(key_ref);
    let viewing = NovNoteViewingKeyV1::generate()?;
    let claim = NovViewingKeyClaimV2 {
        chain_id: 91129655606029,
        genesis,
        account: owner.clone(),
        authorization_epoch: 1,
        viewing_public_key: viewing.public_key(),
        nullifier_key_commitment: viewing.nullifier_key_commitment(
            91129655606029,
            &genesis,
            &owner,
        )?,
    };
    let sign = controller.sign(
        &controller_key.public_key,
        &controller_key.expanded_secret_key,
        &claim.signing_bytes()?,
        NOV_VIEWING_KEY_CONTEXT_V2,
    )?;
    let expected = ExpectedNovRecipientAuthority {
        chain_id: claim.chain_id,
        genesis: &genesis,
        account: &owner,
        active: true,
        authorization_epoch: 1,
        management_key_ref: key_ref,
    };
    let signed = SignedNovViewingKey {
        claim: &claim,
        controller_public_key: &controller_key.public_key,
        signature: &sign,
    };
    let note = prepare_private_note(&controller, &expected, &signed, 72)?;
    let outgoing = prepare_private_note(&controller, &expected, &signed, 72)?;
    let as_hash = |s: &str| -> Result<NodeHash> {
        anyhow::ensure!(s.len() == 64);
        let mut hash = [0; 32];
        for (i, byte) in hash.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)?;
        }
        Ok(hash)
    };
    let mut public = PrivateNovPublicInputsV1 {
        chain_id: claim.chain_id,
        genesis,
        anchor_height: 4,
        anchor_block_hash: as_hash(
            "00cb379a3547af82ab61e1aebbab7b1d4cc6b966afdce887618876b2ce1411b7",
        )?,
        anchor_state_root: as_hash(field("state_root")?)?,
        effect_contract: [0x34; 32],
        nullifiers: vec![[0x35; 32]],
        outputs: vec![outgoing.output],
    };
    let witness = [note.witness()];
    let absent = match wallet.read_private_spend_inputs(&public, &witness) {
        Ok(_) => anyhow::bail!("new note cannot exist at original H4"),
        Err(error) => error,
    };
    assert_eq!(
        absent.to_string(),
        "private NOV input note is absent from the authenticated anchor"
    );
    public.anchor_block_hash[0] ^= 1;
    assert!(wallet.read_private_spend_inputs(&public, &witness).is_err());
    public.anchor_block_hash[0] ^= 1;

    // The overlay is an unpublished native tree result over the original
    // archive. The wallet will continue to trust only its signed H4.
    let mut archive = ReadOnlyArchive {
        directory: leaves.pop().context("missing archived nodes")?,
        overlay: BTreeMap::new(),
    };
    let alternate = prepare_private_note(&controller, &expected, &signed, 72)?;
    let mut second = PrivateNovPublicInputsV1 {
        nullifiers: vec![[0x39; 32]],
        outputs: vec![alternate.output],
        ..public
    };
    let context = BatchContext {
        chain_id: public.chain_id,
        genesis_config_commitment: public.genesis,
        protocol_commitment: [0x41; 32],
        business_program: payment_program_id(),
        semantic_version: 1,
        effect_contract: public.effect_contract,
        parent_block_hash: public.anchor_block_hash,
        parent_height: 4,
        parent_state_root: public.anchor_state_root,
        parent_receipt_root: [0x43; 32],
        parent_state_version: 4,
        receipt_codec: payment_receipt_codec(),
        height: 5,
        slot: 5,
        timestamp_unix_ms: 1,
    };
    // No proof is present in this archive test. Exercise the shared parent
    // checks, then build only an unpublished state-tree overlay for readback.
    let check = |ctx: &BatchContext, other: &PrivateNovPublicInputsV1, keys| {
        check_private_nov_batch_parent(&archive, ctx, &[&public, other], keys)
    };
    assert!(check(&context, &second, 3).is_err());
    second.nullifiers[0] = public.nullifiers[0];
    assert!(check(&context, &second, 4).is_err());
    second.nullifiers[0] = [0x39; 32];
    second.outputs[0] = outgoing.output;
    assert!(check(&context, &second, 4).is_err());
    second.outputs[0] = alternate.output;
    let wrong = BatchContext {
        effect_contract: [0x49; 32],
        ..context
    };
    assert!(check(&wrong, &second, 4).is_err());
    check(&context, &second, 4)?;
    let mut changes = Vec::new();
    for payment in [&public, &second] {
        changes.push(StateChange::Put {
            key: private_nullifier_state_key_v1(
                payment.chain_id,
                &genesis,
                &payment.nullifiers[0],
            )?,
            value: vec![1],
        });
        let out = payment.outputs[0];
        changes.push(StateChange::Put {
            key: private_note_state_key_v1(payment.chain_id, &genesis, &out.note_commitment)?,
            value: out.recovery_ciphertext_digest.to_vec(),
        });
    }
    let staged = stage_state_update(&archive, context.parent_state_root, &changes)?;
    let candidate_root = staged.root();
    assert_ne!(candidate_root, context.parent_state_root);
    archive.overlay.extend(staged.nodes().clone());
    for payment in [&public, &second] {
        let nullifier_key =
            private_nullifier_state_key_v1(payment.chain_id, &genesis, &payment.nullifiers[0])?;
        assert_eq!(
            read_state_value(&archive, candidate_root, &nullifier_key)?,
            Some(vec![1])
        );
        assert_eq!(
            read_state_value(&archive, public.anchor_state_root, &nullifier_key)?,
            None
        );
        let output = payment.outputs[0];
        let output_key =
            private_note_state_key_v1(payment.chain_id, &genesis, &output.note_commitment)?;
        assert_eq!(
            read_state_value(&archive, candidate_root, &output_key)?,
            Some(output.recovery_ciphertext_digest.to_vec()),
        );
    }
    let replay_context = BatchContext {
        parent_state_root: candidate_root,
        ..context
    };
    let original_root = public.anchor_state_root;
    public.anchor_state_root = candidate_root;
    assert!(check_private_nov_batch_parent(&archive, &replay_context, &[&public], 4).is_err());
    public.anchor_state_root = original_root;

    let note_key = |commitment| private_note_state_key_v1(claim.chain_id, &genesis, commitment);
    let source_key = note_key(&note.output.note_commitment)?;
    let mut insert = |root, key, value| {
        let stage = stage_state_update(&archive, root, &[StateChange::Put { key, value }])?;
        archive.overlay.extend(stage.nodes().clone());
        Ok::<_, anyhow::Error>(stage.root())
    };
    let with_note = insert(
        public.anchor_state_root,
        source_key.clone(),
        note.output.recovery_ciphertext_digest.to_vec(),
    )?;
    let with_wrong_digest = insert(with_note, source_key.clone(), vec![0xee; 32])?;
    let with_spent_identifier = insert(
        with_note,
        private_nullifier_state_key_v1(public.chain_id, &genesis, &public.nullifiers[0])?,
        vec![1],
    )?;
    let with_duplicate_output = insert(
        with_note,
        note_key(&outgoing.output.note_commitment)?,
        outgoing.output.recovery_ciphertext_digest.to_vec(),
    )?;

    public.anchor_state_root = with_note;
    assert!(wallet.read_private_spend_inputs(&public, &witness).is_err());
    check_private_nov_parent(&archive, with_note, &public)?;
    let paths = read_private_nov_input_paths(&archive, &public, &witness)?;
    let [path] = paths.as_slice() else {
        anyhow::bail!("expected one note path");
    };
    assert!(!path.is_empty());
    let key_hash = state_key_hash(&source_key)?;
    let mut current = with_note;
    for branch in path {
        let raw = archive.read_node(&current)?.context("missing branch")?;
        validate_state_node_bytes(&current, &raw)?;
        assert_eq!(raw[0], 2);
        assert_eq!(u16::from_be_bytes(raw[1..3].try_into()?), branch.bit);
        let right = key_hash[usize::from(branch.bit / 8)] & (0x80 >> (branch.bit % 8)) != 0;
        let (child, sibling) = if right {
            (&raw[67..99], &raw[35..67])
        } else {
            (&raw[35..67], &raw[67..99])
        };
        assert_eq!(sibling, branch.sibling);
        current = child.try_into()?;
    }
    let leaf = archive.read_node(&current)?.context("missing leaf")?;
    validate_state_node_bytes(&current, &leaf)?;
    assert_eq!(leaf[0], 1);
    assert_eq!(&leaf[1..33], &key_hash);
    assert_eq!(&leaf[35..], &note.output.recovery_ciphertext_digest);

    public.anchor_state_root = with_wrong_digest;
    assert!(read_private_nov_input_paths(&archive, &public, &witness).is_err());
    assert!(check_private_nov_parent(&archive, with_spent_identifier, &public).is_err());
    assert!(check_private_nov_parent(&archive, with_duplicate_output, &public).is_err());
    Ok(())
}
