use super::*;
use crate::native_pipeline::{
    pipeline::test_fee_policy,
    service::config::economic_genesis_protocol_commitment,
    state::tree::{empty_root, read_state_value, stage_state_update, StateNodeReader},
};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, MldsaKeyPair, MldsaRuntime},
    AoemExecOpenOptions,
};
use novovm_protocol::{
    native_economics::{
        SignedEnrollmentSponsorV1, ENROLLMENT_RECEIVING_CONTEXT, ENROLLMENT_SPONSOR_CONTEXT,
    },
    native_query::UcaIdentityIdV1,
    uca_application::ApplicationGrantSelectorV1,
    uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_spend::spend_key_ref_v1,
};
use std::path::Path;

const CHAIN: u64 = 37;
const GENESIS: NodeHash = [7; 32];
const HEIGHT: u64 = 10_002;
const TREASURY: AccountId = AccountId::Bytes20([5; 20]);

#[derive(Default)]
struct Nodes(BTreeMap<NodeHash, Vec<u8>>);

impl StateNodeReader for Nodes {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(hash).cloned())
    }
}

#[test]
#[ignore = "requires AOEM ML-DSA; uses an isolated state at the reward cutoff"]
fn funded_direct_sponsor_and_voucher_cannot_reopen_retired_enrollment_after_cutoff() -> Result<()> {
    let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM runtime path")?;
    let runtime = AoemExecFacade::open(Path::new(&path), AoemExecOpenOptions::default())?;
    let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let coupon = signer.generate_keypair()?;
    let payer = signer.generate_keypair()?;
    let coupon_account = EnrollmentSponsorIntent::for_voucher(
        CHAIN,
        &GENESIS,
        spend_key_ref_v1(&coupon.public_key)?,
    )?
    .payer;
    let payer_account = AccountId::Bytes20([10; 20]);

    let mut ledger = NativeEconomicStateV1::genesis(TREASURY, 0);
    for _ in 0..10_000 {
        ledger.apply_enrollment(EnrollmentFeeSource::Reward)?;
    }
    let accrued = ledger.identity_fees_atoms;
    let mut state = vec![
        StateChange::Put {
            key: FounderReceivingRecordV1::state_key(CHAIN, &GENESIS),
            value: postcard::to_allocvec(&FounderReceivingRecordV1 {
                account: AccountId::Bytes20([19; 20]),
                asset_key_ref: spend_key_ref_v1(&signer.generate_keypair()?.public_key)?,
                enrollment_request_hash: [6; 32],
            })?,
        },
        StateChange::Put {
            key: NativeEconomicStateV1::STATE_KEY.to_vec(),
            value: postcard::to_allocvec(&ledger)?,
        },
        StateChange::Put {
            key: balance_key(&account(TREASURY)?),
            value: accrued.to_le_bytes().to_vec(),
        },
    ];
    for (id, key, amount) in [
        (coupon_account, &coupon, UCA_FEE_ATOMS),
        (payer_account, &payer, 2 * UCA_FEE_ATOMS),
    ] {
        state.extend(account_record_changes(
            CHAIN,
            &GENESIS,
            &AssetAccountAuthorityV2 {
                account: id.as_bytes().to_vec(),
                asset: NATIVE_NOV_ASSET,
                active: true,
                current_spend_epoch: 1,
                management_key_ref: spend_key_ref_v1(&key.public_key)?,
                recovery_key_ref: None,
            },
        )?);
        state.push(StateChange::Put {
            key: balance_key(&account(id)?),
            value: amount.to_le_bytes().to_vec(),
        });
        state.push(StateChange::Put {
            key: nonce_key(&novovm_protocol::uca_spend::asset_spend_nonce_identity(
                CHAIN,
                &GENESIS,
                id.as_bytes(),
            )),
            value: 0u64.to_le_bytes().to_vec(),
        });
    }
    let initial = stage_state_update(&Nodes::default(), empty_root(), &state)?;
    let nodes = Nodes(initial.nodes().clone());
    let policy = test_fee_policy();
    let context = BatchContext {
        chain_id: CHAIN,
        genesis_config_commitment: GENESIS,
        protocol_commitment: economic_genesis_protocol_commitment(),
        business_program: founder_enrollment_program_id(),
        semantic_version: FOUNDER_ENROLLMENT_SEMANTIC_VERSION,
        effect_contract: founder_enrollment_effect_contract(&policy)?,
        parent_block_hash: [2; 32],
        parent_height: HEIGHT - 1,
        parent_state_root: initial.root(),
        parent_receipt_root: [3; 32],
        parent_state_version: HEIGHT - 1,
        receipt_codec: founder_enrollment_receipt_codec(),
        height: HEIGHT,
        slot: HEIGHT,
        timestamp_unix_ms: 23,
    };
    let voucher = encode_signed(
        &signer,
        &coupon,
        coupon_account,
        EnrollmentSponsorKind::Voucher,
    )?;
    let replay = encode_signed(
        &signer,
        &coupon,
        coupon_account,
        EnrollmentSponsorKind::Voucher,
    )?;
    let sponsored = encode_signed(
        &signer,
        &payer,
        payer_account,
        EnrollmentSponsorKind::Direct,
    )?;
    let execute = |raws| -> Result<ExecutedRegistration> {
        let plan = super::super::origin_batch::OriginPlan::prepare(
            raws,
            context,
            &policy,
            PlanBudget {
                transactions: 4,
                transaction_bytes: 8192,
                body_bytes: 128 * 1024,
                access_keys: 4 * ROW_KEYS,
            },
            &runtime,
            None,
        )?;
        let budget = CaptureBudget {
            keys: 4 * ROW_KEYS,
            nodes: 8192,
            bytes: 4 * 1024 * 1024,
        };
        let (mut capture, rows) = plan.begin_capture(budget)?;
        loop {
            use crate::native_pipeline::state::frontier::CaptureStep;
            match capture.advance(256)? {
                CaptureStep::Complete => break,
                CaptureStep::More => (),
                CaptureStep::NeedRead => {
                    let keys = capture.next_request()?.context("missing capture reads")?;
                    capture.accept(
                        keys.iter()
                            .map(|key| nodes.read_node(key))
                            .collect::<Result<_>>()?,
                    )?;
                }
            }
        }
        rows.finish(capture.finish()?).execute()
    };

    // Verify the credentials separately so a malformed signature cannot
    // masquerade as the retired direct-ledger rejection.
    for raw in [&voucher, &replay, &sponsored] {
        let signed = SignedEconomicEnrollmentV1::decode(raw)?;
        let first = runtime.verify_paid_first_enrollment(&signed, CHAIN, GENESIS, HEIGHT)?;
        verify_archived_signatures(&runtime, &signed, &first)?;
    }
    for batch in [
        vec![voucher.clone()],
        vec![sponsored.clone()],
        vec![voucher.clone(), replay],
        vec![voucher, sponsored],
    ] {
        let error = execute(batch)
            .err()
            .context("retired funded enrollment accepted")?;
        assert_eq!(
            error.to_string(),
            "direct NOV enrollment retired; require private allocation evidence"
        );
    }
    // There is no successor root or receipt to apply. Check all original
    // balances, nonce slots and the complete supply record at the parent.
    for (id, expected) in [
        (coupon_account, UCA_FEE_ATOMS),
        (payer_account, 2 * UCA_FEE_ATOMS),
        (TREASURY, accrued),
    ] {
        let value = read_state_value(&nodes, initial.root(), &balance_key(&account(id)?))?
            .context("missing original balance")?;
        assert_eq!(value, expected.to_le_bytes());
        if id != TREASURY {
            let key = nonce_key(&novovm_protocol::uca_spend::asset_spend_nonce_identity(
                CHAIN,
                &GENESIS,
                id.as_bytes(),
            ));
            assert_eq!(
                read_state_value(&nodes, initial.root(), &key)?.context("missing nonce")?,
                0u64.to_le_bytes()
            );
        }
    }
    let value = read_state_value(&nodes, initial.root(), NativeEconomicStateV1::STATE_KEY)?
        .context("missing economic ledger")?;
    assert_eq!(value, postcard::to_allocvec(&ledger)?);
    Ok(())
}

fn encode_signed(
    signer: &MldsaRuntime,
    sponsor: &MldsaKeyPair,
    payer: AccountId,
    kind: EnrollmentSponsorKind,
) -> Result<Vec<u8>> {
    encode_for_treasury(signer, sponsor, payer, kind, TREASURY)
}

fn encode_for_treasury(
    signer: &MldsaRuntime,
    sponsor: &MldsaKeyPair,
    payer: AccountId,
    kind: EnrollmentSponsorKind,
    treasury: AccountId,
) -> Result<Vec<u8>> {
    let root = signer.generate_keypair()?;
    let device = signer.generate_keypair()?;
    let wallet = signer.generate_keypair()?;
    let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root.public_key);
    let identity = UcaIdentityIdV1::new(
        &novovm_exec::uca_registration::registration_identity_from_key_ref(&key_ref),
    )
    .map_err(anyhow::Error::msg)?;
    let mut first = SignedUcaFirstEnrollmentV1 {
        intent: UcaFirstEnrollmentIntentV1 {
            registration: UcaRegistrationIntentV1 {
                chain_id: CHAIN,
                genesis: GENESIS,
                identity: identity.clone(),
                primary_key_ref: key_ref.as_slice().try_into()?,
                valid_from_height: HEIGHT,
                valid_until_height: HEIGHT + 1,
            },
            device_scope: ApplicationGrantSelectorV1::novonet_self_device(
                CHAIN,
                GENESIS,
                identity,
                &device.public_key,
            ),
            expires_at_height: 0,
        },
        root_public_key: root.public_key.clone(),
        device_public_key: device.public_key.clone(),
        root_signature: Vec::new(),
        device_signature: Vec::new(),
    };
    let sign = |key: &MldsaKeyPair, message: &[u8], context: &[u8]| -> Result<Vec<u8>> {
        Ok(signer.sign(&key.public_key, &key.expanded_secret_key, message, context)?)
    };
    let binding = SignedEconomicEnrollmentV1::binding(&first, &wallet.public_key, None)?;
    let message = SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, treasury)?;
    first.root_signature = sign(&root, &message, FIRST_ENROLLMENT_ROOT_CONTEXT)?;
    first.device_signature = sign(&device, &message, FIRST_ENROLLMENT_DEVICE_CONTEXT)?;
    let fee = EnrollmentSponsorIntent {
        kind,
        payer,
        payer_key_ref: spend_key_ref_v1(&sponsor.public_key)?,
        authorization_epoch: 1,
        nonce: 0,
    };
    Ok(SignedEconomicEnrollmentV1 {
        first_enrollment: first.encode()?,
        treasury_account: treasury,
        founder_asset_account: None,
        receiving_signature: sign(
            &wallet,
            &binding.signing_bytes()?,
            ENROLLMENT_RECEIVING_CONTEXT,
        )?,
        receiving_public_key: wallet.public_key,
        sponsor: Some(SignedEnrollmentSponsorV1 {
            signature: sign(
                sponsor,
                &fee.signing_bytes(&binding)?,
                ENROLLMENT_SPONSOR_CONTEXT,
            )?,
            public_key: sponsor.public_key.clone(),
            intent: fee,
        }),
    }
    .encode()?)
}

#[test]
#[ignore = "requires AOEM ML-DSA-65, isolated enrollment signature and payment-intent binding only"]
fn private_sponsor_and_voucher_require_matching_uca_payment() -> Result<()> {
    use novovm_protocol::uca_spend::{AssetSpendAuthorityV3, AssetSpendIntentV3};
    let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM runtime path")?;
    let runtime = AoemExecFacade::open(Path::new(&path), AoemExecOpenOptions::default())?;
    let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let treasury = AccountId::Bytes32([5; 32]);
    for kind in [
        EnrollmentSponsorKind::Direct,
        EnrollmentSponsorKind::Voucher,
    ] {
        let key = signer.generate_keypair()?;
        let key_ref = spend_key_ref_v1(&key.public_key)?;
        let payer = match kind {
            EnrollmentSponsorKind::Direct => AccountId::Bytes32([10; 32]),
            EnrollmentSponsorKind::Voucher => {
                EnrollmentSponsorIntent::for_voucher(CHAIN, &GENESIS, key_ref)?.payer
            }
        };
        let raw = encode_for_treasury(&signer, &key, payer, kind, treasury)?;
        let signed = SignedEconomicEnrollmentV1::decode(&raw)?;
        let (_, binding) = signed.check_shape()?;
        let first = runtime.verify_paid_first_enrollment(&signed, CHAIN, GENESIS, HEIGHT)?;
        PaidEnrollment::verify_for_export(&runtime, &raw, binding, HEIGHT)?;
        let mut wrong_review = binding;
        wrong_review.enrollment_intent_digest[0] ^= 1;
        assert!(PaidEnrollment::verify_for_export(&runtime, &raw, wrong_review, HEIGHT).is_err());
        let mut bad = signed.clone();
        bad.receiving_signature[0] ^= 1;
        let altered = bad.encode()?;
        runtime.verify_paid_first_enrollment(&bad, CHAIN, GENESIS, HEIGHT)?;
        assert!(PaidEnrollment::verify_for_export(&runtime, &altered, binding, HEIGHT).is_err());
        let mut bad = signed.clone();
        bad.sponsor.as_mut().unwrap().signature[0] ^= 1;
        assert!(
            PaidEnrollment::verify_for_export(&runtime, &bad.encode()?, binding, HEIGHT).is_err()
        );
        assert!(PaidEnrollment::verify(&runtime, bad, &first, binding).is_err());
        let verified = PaidEnrollment::verify(&runtime, signed, &first, binding)?;
        let intent = AssetSpendIntentV3 {
            authority: AssetSpendAuthorityV3::Controller,
            chain_id: CHAIN,
            genesis: GENESIS,
            payer: payer.as_bytes().to_vec(),
            authorization_epoch: 1,
            spend_key_ref: key_ref,
            nonce: 0,
            recipient: treasury.as_bytes().to_vec(),
            asset: NATIVE_NOV_ASSET,
            amount: UCA_FEE_ATOMS,
            max_fee: 1,
            not_before_height: HEIGHT,
            expires_at_height: HEIGHT + 1,
            authority_update: None,
            recipient_creation: None,
        };
        let review =
            |n, tx: &AssetSpendIntentV3| verified.check_private_sponsor(treasury, n, HEIGHT, tx);
        review(10_000, &intent)?;
        assert!(review(9_999, &intent).is_err());
        for i in 0..7 {
            let mut changed = intent.clone();
            match i {
                0 => changed.amount += 1,
                1 => changed.recipient[0] ^= 1,
                2 => changed.payer[0] ^= 1,
                3 => changed.nonce += 1,
                4 => changed.genesis[0] ^= 1,
                5 => changed.authorization_epoch += 1,
                6 => changed.spend_key_ref[0] ^= 1,
                _ => unreachable!(),
            }
            assert!(review(10_000, &changed).is_err());
        }
    }
    Ok(())
}

#[test]
#[ignore = "uses the installed AOEM ML-DSA-65 runtime"]
fn historical_uca_proof_preserves_signatures_without_live_admission() -> Result<()> {
    let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM runtime path")?;
    let runtime = AoemExecFacade::open(Path::new(&path), AoemExecOpenOptions::default())?;
    let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let key = signer.generate_keypair()?;
    let raw = encode_signed(
        &signer,
        &key,
        AccountId::Bytes20([10; 20]),
        EnrollmentSponsorKind::Direct,
    )?;
    let signed = SignedEconomicEnrollmentV1::decode(&raw)?;
    let first = runtime.verify_paid_first_enrollment(&signed, CHAIN, GENESIS, HEIGHT)?;
    let (_, binding) = signed.check_shape()?;
    verify_archived_signatures(&runtime, &signed, &first)?;
    assert!(PaidEnrollment::verify(&runtime, signed.clone(), &first, binding).is_err());
    let mut changed = signed.clone();
    changed.receiving_signature[0] ^= 1;
    assert!(verify_archived_signatures(&runtime, &changed, &first).is_err());
    let mut changed = signed;
    changed.sponsor.as_mut().unwrap().signature[0] ^= 1;
    assert!(verify_archived_signatures(&runtime, &changed, &first).is_err());
    Ok(())
}
