//! Structural fixtures only: deliberately synthetic signatures cannot confer
//! signature-checked or executed capabilities. Actual AOEM tests use the public
//! PreparedCandidate::from_executed constructor with real verified signatures.
use super::*;
use crate::native_pipeline::business::nov_transfer_batch::{
    balance_key, nonce_key, uca_program_id, uca_receipt_codec,
};
use novovm_adapter_api::uca_spend_policy::SpendPolicyError;
use novovm_protocol::uca_spend::{
    spend_key_ref_v1, AssetSpendIntentV3, SignedAssetSpendV3, MLDSA65_PUBLIC_KEY_BYTES,
    MLDSA65_SIGNATURE_BYTES,
};

struct UcaFixture {
    base: Fixture,
    signed: Vec<SignedAssetSpendV3>,
    outputs: Vec<SpendOutput>,
}

impl UcaFixture {
    fn new() -> Self {
        let mut base = Fixture::historical(&[0, 0]);
        let key = vec![7; MLDSA65_PUBLIC_KEY_BYTES];
        let mut signed = Vec::new();
        let payer = Account::try_from(vec![7; 32]).unwrap();
        let recipient = Account::try_from(vec![8; 32]).unwrap();
        for index in 0..2 {
            let intent = AssetSpendIntentV3 {
                authority: novovm_protocol::uca_spend::AssetSpendAuthorityV3::DelegatedGrant,
                asset: 1,
                authority_update: None,
                recipient_creation: None,
                chain_id: 9,
                genesis: [1; 32],
                payer: payer.as_bytes().to_vec(),
                authorization_epoch: index + 1,
                spend_key_ref: spend_key_ref_v1(&key).unwrap(),
                recipient: recipient.as_bytes().to_vec(),
                amount: 5,
                max_fee: 1,
                nonce: 0,
                not_before_height: 0,
                expires_at_height: 100,
            };
            let hash = Sha256::digest(intent.signing_bytes().unwrap()).into();
            let identity = intent.nonce_identity().unwrap();
            let receipt = &mut base.receipts[index as usize];
            receipt.tx_hash = hash;
            receipt.signer_identity = identity;
            receipt.delta.tx_hash = hash;
            receipt.delta.nonce_identity = identity_hex(&identity);
            receipt.delta.payer.account = payer.clone();
            receipt.delta.recipient.account = recipient.clone();
            if index == 0 {
                receipt.failure = Some(TransferFailure::Authorization("WrongEpoch".into()));
                receipt.fee_failure = None;
                receipt.delta.nonce_after = 0;
            }
            signed.push(SignedAssetSpendV3 {
                intent,
                public_key: key.clone(),
                signature: vec![11; MLDSA65_SIGNATURE_BYTES],
            });
        }
        let mut context = *base.plan.context();
        context.business_program = uca_program_id();
        context.receipt_codec = uca_receipt_codec();
        context.semantic_version = SEMANTIC_VERSION;
        let mut access: Vec<_> = [
            balance_key(&payer),
            balance_key(&recipient),
            nonce_key(&signed[0].intent.nonce_identity().unwrap()),
        ]
        .into_iter()
        .map(|key| DeclaredAccess {
            key,
            may_put: true,
            may_delete: false,
        })
        .collect();
        access.sort_by(|a, b| a.key.cmp(&b.key));
        base.plan = HistoricalBody {
            context,
            source: BatchSource::Raw(signed.iter().map(|s| s.encode().unwrap()).collect()),
            access,
        };
        Self {
            base,
            signed,
            outputs: vec![
                SpendOutput {
                    failure: Some(SpendPolicyError::WrongEpoch),
                    remaining: 100,
                },
                SpendOutput {
                    failure: None,
                    remaining: 100,
                },
            ],
        }
    }
    fn update_plan(&mut self) {
        self.base.plan.source =
            BatchSource::Raw(self.signed.iter().map(|s| s.encode().unwrap()).collect());
    }
    fn receipts(&self) -> Vec<Vec<u8>> {
        self.base
            .receipts
            .iter()
            .map(|r| postcard::to_allocvec(r).unwrap())
            .collect()
    }
    fn check_contents(&self) -> Result<Vec<ReceiptProjection>> {
        let mut rows = Vec::new();
        uca::validate_receipts(
            &self.base.plan,
            &self.receipts(),
            &self.outputs,
            PacketBudget::default(),
            Some(&mut rows),
        )?;
        Ok(rows)
    }

    fn tail(&self) -> Vec<u8> {
        let mut out = Encoder::new(PacketBudget::default().max_bytes);
        encode_spend_outputs(&mut out, &self.outputs, self.base.receipts.len()).unwrap();
        out.bytes
    }

    fn decode_tail(&self, bytes: &[u8]) -> Result<Vec<SpendOutput>> {
        let mut reader = Reader::new(bytes);
        let outputs = decode_spend_outputs(
            &mut reader,
            PacketBudget::default(),
            self.base.receipts.len(),
        )?;
        reader.finish()?;
        Ok(outputs)
    }
}

#[test]
fn controller_packet_cannot_claim_a_delegated_budget() {
    let mut f = UcaFixture::new();
    for signed in &mut f.signed {
        signed.intent.authority = novovm_protocol::uca_spend::AssetSpendAuthorityV3::Controller;
    }
    for (signed, receipt) in f.signed.iter().zip(&mut f.base.receipts) {
        let hash = Sha256::digest(signed.intent.signing_bytes().unwrap()).into();
        receipt.tx_hash = hash;
        receipt.delta.tx_hash = hash;
    }
    f.update_plan();
    assert!(f.check_contents().is_err());
    for output in &mut f.outputs {
        output.remaining = 0;
    }
    assert!(f.check_contents().is_ok());
}

#[test]
fn proportional_packet_binds_quote_basis_even_when_rounded_fee_is_unchanged() {
    use crate::native_pipeline::business::direct_nov_fee::{
        FeeQuote, FeeRoundingV2, ProportionalFeeV3, SplitRemainderV2,
    };
    let mut f = UcaFixture::new();
    // Structural rejected-fee receipt only, like this module's other fixtures;
    // a stored quote is not proof of successful economic execution.
    f.base.receipts[1].quote = Some(FeeQuote {
        quote_id: "q-000000000000-4d2".into(),
        pay_asset: "NOV".into(),
        nov_amount: 1,
        quoted_pay_amount: 1,
        quoted_pay_amount_with_slippage: 1,
        max_pay_amount: 1,
        slippage_bps: 0,
        quoted_at_unix_ms: 1234,
        expires_at_unix_ms: 1235,
        rate_ppm: 1_000_000,
        oracle_updated_at_unix_ms: 1234,
        route: "direct_nov".into(),
        quote_contract: "novovm-exec-fee-quote/amount-bounded-v3".into(),
        price_source: "direct_nov".into(),
        amount_fee_v3: Some(ProportionalFeeV3 {
            minimum_fee_units: 0,
            maximum_fee_units: u128::MAX,
            rate_bps: 10,
            rounding: FeeRoundingV2::Ceil,
            service_share_bps: 6234,
            network_share_bps: 3766,
            split_remainder: SplitRemainderV2::Service,
        }),
        basis_amount: Some(5),
    });
    assert!(f.check_contents().is_ok());
    f.base.receipts[1].quote.as_mut().unwrap().basis_amount = Some(6);
    f.base.receipts[1]
        .quote
        .as_ref()
        .unwrap()
        .validate()
        .unwrap();
    assert!(format!("{:#}", f.check_contents().err().unwrap())
        .contains("basis differs from signed amount"));
}

#[test]
fn uca_archive_preserves_authorization_budget_and_unchanged_nonce_without_readmission() {
    let f = UcaFixture::new();
    let projections = f.check_contents().unwrap();
    assert_eq!(f.decode_tail(&f.tail()).unwrap(), f.outputs);
    assert_eq!(projections[0].nonce_after, 0);
    assert_eq!(projections[1].nonce_after, 1);
    assert!(!projections[0].success);
    for (hot, bytes) in projections.iter().zip(f.receipts()) {
        let cold = decode_asset_receipt_view(&bytes).unwrap();
        assert_eq!(hot.tx_hash, cold.tx_hash);
        assert_eq!(hot.signer_identity, cold.signer_identity);
        assert_eq!(hot.nonce_after, cold.nonce_after);
        assert_eq!(hot.success, cold.success);
        assert_eq!(hot.charged_fee.to_string(), cold.charged_fee);
    }
    f.base
        .plan
        .assert_retired("retired NOV ledger cannot be used in a batch plan");
}

#[test]
fn asset_structural_rows_reuse_body_and_fail_closed_in_both_admission_paths() {
    use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
    let mut f = UcaFixture::new();
    let expected = f.base.plan.encoded();
    let projections = f.check_contents().unwrap();
    let BatchSource::Raw(raw) = &f.base.plan.source else {
        unreachable!()
    };
    let budget = PacketBudget::default();
    let batch = Arc::new(
        AssetSpendBatchV3::from_raw(
            raw,
            AssetSpendBatchLimitsV3 {
                transactions: budget.max_transactions,
                transaction_bytes: budget.max_transaction_bytes,
                body_bytes: budget.max_bytes,
            },
        )
        .unwrap(),
    );
    f.base.plan.source = BatchSource::Uca(Arc::clone(&batch));
    assert_eq!(f.base.plan.encoded(), expected);
    assert_eq!(f.check_contents().unwrap(), projections);
    assert_eq!(Arc::strong_count(&batch), 2);
    let why = "retired NOV ledger cannot be used in a batch plan";
    f.base.plan.assert_retired(why);
    let body = f.base.plan;
    assert_eq!(
        BatchPlan::from_source(body.context, body.source, body.access, budget.plan())
            .err()
            .unwrap()
            .to_string(),
        why
    );
}

#[test]
fn typed_asset_preparation_keeps_commitment_root_and_writable_access_checks() {
    // The current application profile still exercises the real preparation API.
    let app = ApplicationFixture::new(1, 1);
    let good = app.packet(PacketBudget::default()).unwrap();
    let check = |root, receipt, statement| {
        prepare(
            &app.plan,
            root,
            &app.receipts,
            &app.nodes,
            receipt,
            statement,
            PacketBudget::default(),
        )
    };
    assert!(check(
        [0; 32],
        good.receipt_batch_commitment(),
        good.statement_commitment()
    )
    .is_err());
    assert!(check(app.root, [91; 32], good.statement_commitment()).is_err());
    assert!(check(app.root, good.receipt_batch_commitment(), [92; 32]).is_err());
    let mut f = UcaFixture::new();
    for entry in &mut f.base.plan.access {
        entry.may_put = false;
    }
    assert!(f.check_contents().is_err());
    f.base
        .plan
        .assert_retired("retired NOV ledger cannot be used in a batch plan");
    let mut f = UcaFixture::new();
    f.base.receipts[1].delta.recipient.after = 1;
    assert!(f.check_contents().is_err());
}

#[test]
fn uca_packet_rejects_authorization_effects_and_budget_prefix_changes() {
    let mut f = UcaFixture::new();
    f.base.receipts[0].delta.nonce_after = 1;
    assert!(f.check_contents().is_err());
    let mut f = UcaFixture::new();
    f.base.receipts[0].delta.fee_funding_delta = 1;
    assert!(f.check_contents().is_err());
    let mut f = UcaFixture::new();
    f.outputs[1].remaining = 99;
    assert!(f.check_contents().is_err());
    let mut f = UcaFixture::new();
    f.outputs[0].failure = Some(SpendPolicyError::Revoked);
    assert!(f.check_contents().is_err());
    let mut f = UcaFixture::new();
    f.base.receipts[1].delta.nonce_before = 1;
    f.base.receipts[1].delta.nonce_after = 2;
    assert!(f.check_contents().is_err());
}

#[test]
fn uca_packet_rejects_domain_relabel_old_document_and_missing_outputs() {
    let mut f = UcaFixture::new();
    f.signed[0].intent.genesis = [99; 32];
    f.update_plan();
    assert!(f.check_contents().is_err());
    let f = UcaFixture::new();
    let packet = ApplicationFixture::new(1, 1)
        .packet(PacketBudget::default())
        .unwrap();
    let mut bytes = document(&packet);
    for magic in [DOCUMENT_MAGIC, UCA_DOCUMENT_MAGIC, b"NVCAND02"] {
        bytes[..8].copy_from_slice(magic);
        assert!(decode_document(&bytes, packet.candidate_id(), PacketBudget::default()).is_err());
    }
    let tail = f.tail();
    assert!(f.decode_tail(&tail[..tail.len() - 1]).is_err());
    let mut f = UcaFixture::new();
    f.outputs.clear();
    assert!(f.check_contents().is_err());
}

#[test]
fn uca_packet_commitment_covers_effect_tail_and_rejects_unknown_codes() {
    let f = UcaFixture::new();
    let codec = f.base.plan.context.receipt_codec;
    let receipts = f.receipts();
    let commitment = uca::receipt_hash_with_spend(codec, &receipts, Some(&f.outputs));
    let id: NodeHash = Sha256::digest(f.base.plan.encoded()).into();
    let root = empty_root();
    let check = |outputs: &[SpendOutput]| {
        verify_commitments(
            id,
            root,
            codec,
            &receipts,
            Some(outputs),
            (commitment, statement_hash(id, root, commitment)),
        )
    };
    check(&f.outputs).unwrap();
    let mut bytes = f.tail();
    let n = bytes.len();
    bytes[n - 33] ^= 1;
    bytes[n - 1] ^= 1;
    let changed = f.decode_tail(&bytes).unwrap();
    uca::validate_receipts(
        &f.base.plan,
        &receipts,
        &changed,
        PacketBudget::default(),
        None,
    )
    .unwrap();
    assert!(check(&changed)
        .unwrap_err()
        .to_string()
        .contains("ordered receipt commitment"));
    let mut bytes = f.tail();
    bytes[n - 32..n - 16].copy_from_slice(&999u128.to_be_bytes());
    assert!(f.decode_tail(&bytes).is_err());
    let mut bytes = f.tail();
    bytes.push(0);
    assert!(f.decode_tail(&bytes).is_err());
}

#[test]
fn uca_packet_enforces_signed_reservation_even_when_actual_fee_is_zero() {
    let mut f = UcaFixture::new();
    f.outputs[0].remaining = 5;
    f.outputs[1].remaining = 5;
    assert!(f.check_contents().is_err()); // amount 5 + signed cap 1 needs reserve 6.
}

#[test]
fn asset_management_packet_rejects_budget_nonce_fee_and_signed_account_tampering() {
    use novovm_protocol::uca_spend::AssetAuthorityUpdateV2;
    let rejected_management = || {
        let mut f = UcaFixture::new();
        f.signed.truncate(1);
        f.outputs.truncate(1);
        f.base.receipts.truncate(1);
        let intent = &mut f.signed[0].intent;
        intent.recipient = intent.payer.clone();
        intent.amount = 0;
        intent.authority = novovm_protocol::uca_spend::AssetSpendAuthorityV3::Controller;
        intent.authority_update = Some(AssetAuthorityUpdateV2 {
            use_recovery: false,
            next_epoch: intent.authorization_epoch + 1,
            active: true,
            management_key_ref: [21; 32],
            recovery_key_ref: None,
            grants: vec![],
        });
        let hash = Sha256::digest(intent.signing_bytes().unwrap()).into();
        let receipt = &mut f.base.receipts[0];
        receipt.tx_hash = hash;
        receipt.delta.tx_hash = hash;
        receipt.delta.recipient = receipt.delta.payer.clone();
        f.outputs[0].remaining = 0;
        f.update_plan();
        f
    };
    // Structural fixture only: a rejected action has no grant/nonce/money
    // effects. Actual manager cryptography is tested by the original pipeline.
    assert!(rejected_management().check_contents().is_ok());
    let mut f = rejected_management();
    f.outputs[0].remaining = 1;
    assert!(f.check_contents().is_err());
    let mut f = rejected_management();
    f.base.receipts[0].delta.nonce_after += 1;
    assert!(f.check_contents().is_err());
    let mut f = rejected_management();
    f.base.receipts[0].delta.fee_funding_delta = 1;
    assert!(f.check_contents().is_err());
    let mut f = rejected_management();
    f.signed[0].intent.payer[0] ^= 1;
    f.signed[0].intent.recipient = f.signed[0].intent.payer.clone();
    f.update_plan();
    assert!(f.check_contents().is_err());
}
