//! Synthetic archive content only, not checked signatures or executed capability.
use super::*;
use crate::native_pipeline::business::{
    direct_nov_fee::FeeFailureCode,
    nov_transfer_batch::{
        balance_key, nonce_key, uca_program_id, uca_receipt_codec, NovTransferReceipt,
    },
    quoted_transfer::{Account, BalanceDelta, TransferDelta, TransferFailure},
    uca_application::{
        application_command_id, application_program_id_v1, application_receipt_codec_v1,
        ApplicationGrantAccessV1, APPLICATION_SEMANTIC_VERSION_V1,
    },
};
use crate::native_pipeline::ingress::batch::BatchSource;
use crate::native_pipeline::ingress::wire::{
    encode_transfer_v3, signing_message, FeePolicy, TransferV3,
};
use crate::native_pipeline::state::tree::empty_root;
use ed25519_dalek::{Signer, SigningKey};
use novovm_adapter_api::uca_spend_policy::SpendPolicyError;
use novovm_protocol::{
    native_query::UcaIdentityIdV1,
    uca_application::{
        ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantReceiptV1,
        ApplicationGrantSelectorV1, SignedApplicationGrantV1,
    },
    uca_spend::{
        spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, SignedAssetSpendV3,
        MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES,
    },
};

pub(super) struct CodecFixture {
    pub(super) plan: BatchPlan,
    pub(super) receipts: Vec<Vec<u8>>,
    outputs: Option<Vec<SpendOutput>>,
}

impl CodecFixture {
    fn packet(&self, budget: PacketBudget) -> Result<PreparedCandidate> {
        let receipt = uca::receipt_hash_with_spend(
            self.plan.context().receipt_codec,
            &self.receipts,
            self.outputs.as_deref(),
        );
        prepare_with_spend(
            &self.plan,
            empty_root(),
            &self.receipts,
            &BTreeMap::new(),
            receipt,
            statement_hash(self.plan.commitment(), empty_root(), receipt),
            budget,
            self.outputs.as_deref(),
        )
    }

    fn rebind(&mut self, context: BatchContext) -> Result<()> {
        self.plan = BatchPlan::new(
            context,
            self.plan.canonical_transactions_for_test(),
            self.plan.declared_access().to_vec(),
            PacketBudget::default().plan(),
        )?;
        Ok(())
    }
}

fn context() -> BatchContext {
    BatchContext {
        chain_id: 9,
        genesis_config_commitment: [1; 32],
        protocol_commitment: [2; 32],
        business_program: application_program_id_v1(),
        semantic_version: APPLICATION_SEMANTIC_VERSION_V1,
        // Like the existing packet fixtures, this is content, not a policy proof.
        effect_contract: [3; 32],
        parent_block_hash: [0; 32],
        parent_height: 0,
        parent_state_root: empty_root(),
        parent_receipt_root: [4; 32],
        parent_state_version: 0,
        receipt_codec: application_receipt_codec_v1(),
        height: 1,
        slot: 1,
        timestamp_unix_ms: 1234,
    }
}

fn rejected_receipt(
    hash: NodeHash,
    identity: NodeHash,
    payer: Account,
    recipient: Account,
) -> NovTransferReceipt {
    NovTransferReceipt {
        tx_hash: hash,
        signer_identity: identity,
        delta: TransferDelta {
            tx_hash: hash,
            payer: BalanceDelta {
                account: payer,
                before: 100,
                after: 100,
            },
            recipient: BalanceDelta {
                account: recipient,
                before: 0,
                after: 0,
            },
            nonce_identity: identity_hex(&identity),
            nonce_before: 0,
            nonce_after: 0,
            fee_funding_delta: 0,
        },
        failure: Some(TransferFailure::Authorization("WrongEpoch".into())),
        quote: None,
        fee_failure: None,
        journal: None,
        clear_clearing_candidates: false,
    }
}

// Only construct hostile archive content with the application declarations.
// The original balance and nonce declarations must never reach a packet.
fn rejected_asset_fixture(context: BatchContext) -> Result<CodecFixture> {
    let public_key = vec![7; MLDSA65_PUBLIC_KEY_BYTES];
    let intent = AssetSpendIntentV3 {
        authority: AssetSpendAuthorityV3::Controller,
        asset: 1,
        authority_update: None,
        recipient_creation: None,
        chain_id: 9,
        genesis: [1; 32],
        payer: vec![7; 32],
        authorization_epoch: 1,
        spend_key_ref: spend_key_ref_v1(&public_key)?,
        recipient: vec![8; 32],
        amount: 5,
        max_fee: 1,
        nonce: 0,
        not_before_height: 0,
        expires_at_height: 100,
    };
    let hash = Sha256::digest(intent.signing_bytes()?).into();
    let identity = intent.nonce_identity()?;
    let payer = Account::try_from(intent.payer.clone()).map_err(anyhow::Error::msg)?;
    let recipient = Account::try_from(intent.recipient.clone()).map_err(anyhow::Error::msg)?;
    let receipt = rejected_receipt(hash, identity, payer.clone(), recipient.clone());
    let signed = SignedAssetSpendV3 {
        intent,
        public_key,
        signature: vec![11; MLDSA65_SIGNATURE_BYTES],
    };
    let raw = signed.encode()?;
    let mut access: Vec<_> = [
        balance_key(&payer),
        balance_key(&recipient),
        nonce_key(&identity),
    ]
    .into_iter()
    .map(|key| DeclaredAccess {
        key,
        may_put: true,
        may_delete: false,
    })
    .collect();
    access.sort_by(|a, b| a.key.cmp(&b.key));
    let body = tests::HistoricalBody {
        context,
        source: BatchSource::Raw(vec![raw.clone()]),
        access,
    };
    for declaration in &body.access {
        tests::HistoricalBody {
            context,
            source: BatchSource::Raw(vec![raw.clone()]),
            access: vec![declaration.clone()],
        }
        .assert_retired("retired NOV ledger cannot be used in a batch plan");
    }
    let receipts = vec![postcard::to_allocvec(&receipt)?];
    let outputs = vec![SpendOutput {
        failure: Some(SpendPolicyError::WrongEpoch),
        remaining: 0,
    }];
    let mut projection = Vec::new();
    let budget = PacketBudget::default();
    uca::validate_receipts(&body, &receipts, &outputs, budget, Some(&mut projection))?;
    assert_eq!(projection, [ReceiptProjection::decode(&receipts[0])?]);
    let mut tampered = outputs.clone();
    tampered[0].remaining = 1;
    assert_eq!(
        uca::validate_receipts(&body, &receipts, &tampered, budget, None)
            .unwrap_err()
            .to_string(),
        "controller cannot report delegated spend budget"
    );
    Ok(CodecFixture {
        plan: BatchPlan::new(
            context,
            vec![raw],
            application_fixture()?.plan.declared_access().to_vec(),
            PacketBudget::default().plan(),
        )?,
        receipts,
        outputs: Some(outputs),
    })
}

pub(super) fn application_fixture() -> Result<CodecFixture> {
    application_fixture_for(4)
}

pub(super) fn application_fixture_for(device: u8) -> Result<CodecFixture> {
    let public_key = vec![7; MLDSA65_PUBLIC_KEY_BYTES];
    let issuer_key_ref =
        novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1(
            novovm_adapter_api::UcaKeyAlgo::Mldsa65,
            &public_key,
        )
        .try_into()
        .map_err(|_| anyhow::anyhow!("key reference length"))?;
    let selector = ApplicationGrantSelectorV1 {
        chain_id: 9,
        genesis: [1; 32],
        identity: UcaIdentityIdV1::new("uca:archive").map_err(anyhow::Error::msg)?,
        application: [2; 32],
        service: [3; 32],
        device: [device; 32],
    };
    let intent = ApplicationGrantIntentV1 {
        selector: selector.clone(),
        issuer_key_ref,
        expected_revision: 0,
        valid_from_height: 1,
        valid_until_height: 20,
        action: ApplicationGrantActionV1::Authorize {
            not_before_height: 1,
            expires_at_height: 50,
        },
    };
    let receipt = ApplicationGrantReceiptV1 {
        command_id: application_command_id(&intent)?,
        grant_id: selector.grant_id()?,
        issuer_key_ref,
        previous_revision: 0,
        revision: 1,
        revoked: false,
        not_before_height: 1,
        expires_at_height: 50,
    };
    let signed = SignedApplicationGrantV1 {
        intent,
        public_key,
        signature: vec![9; MLDSA65_SIGNATURE_BYTES],
    };
    Ok(CodecFixture {
        plan: BatchPlan::new(
            context(),
            vec![signed.encode()?],
            ApplicationGrantAccessV1::new(selector)?
                .declarations()
                .to_vec(),
            PacketBudget::default().plan(),
        )?,
        receipts: vec![receipt.encode()?],
        outputs: None,
    })
}

fn legacy_v3_fixture() -> Result<CodecFixture> {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let public = signer.verifying_key().to_bytes();
    let mut tx = TransferV3 {
        chain_id: 9,
        from: public.to_vec(),
        to: vec![8; 32],
        asset: "NOV".into(),
        amount: 5,
        nonce: 0,
        fee_policy: FeePolicy {
            pay_asset: "NOV".into(),
            max_pay_amount: 1,
            slippage_bps: 0,
        },
        signature: Vec::new(),
    };
    tx.signature = [
        public.as_slice(),
        signer.sign(&signing_message(&tx)?).to_bytes().as_slice(),
    ]
    .concat();
    let mut identity = Sha256::new();
    identity.update(b"novovm-native-auth-nonce-identity-v1");
    identity.update(9u64.to_be_bytes());
    identity.update(b"novovm-native-auth/ed25519-public-key/v2\0");
    identity.update(public);
    let identity: NodeHash = identity.finalize().into();
    let hash = canonical_tx_hash(&tx)?;
    let mut fixture = application_fixture()?;
    let mut receipt = rejected_receipt(
        hash,
        identity,
        Account::try_from(tx.from.clone()).map_err(anyhow::Error::msg)?,
        Account::try_from(tx.to.clone()).map_err(anyhow::Error::msg)?,
    );
    receipt.delta.nonce_after = 1;
    receipt.failure = Some(TransferFailure::Fee("fixture fee cap".into()));
    receipt.fee_failure = Some(FeeFailure {
        code: FeeFailureCode::MaxPayExceeded,
        reason: "fixture fee cap".into(),
    });
    let raw = encode_transfer_v3(&tx)?;
    for (program, codec) in [
        (program_id(), receipt_codec()),
        (program_id(), context().receipt_codec),
        (context().business_program, receipt_codec()),
    ] {
        let result = BatchPlan::new(
            BatchContext {
                business_program: program,
                receipt_codec: codec,
                semantic_version: SEMANTIC_VERSION,
                ..context()
            },
            vec![raw.clone()],
            fixture.plan.declared_access().to_vec(),
            PacketBudget::default().plan(),
        );
        assert_eq!(
            result
                .err()
                .context("retired profile admitted")?
                .to_string(),
            "retired NOV transfer program or receipt codec"
        );
    }
    // Test a relabelled body separately from rejection of the retired profile.
    fixture.plan = BatchPlan::new(
        context(),
        vec![raw],
        fixture.plan.declared_access().to_vec(),
        PacketBudget::default().plan(),
    )?;
    fixture.receipts = vec![postcard::to_allocvec(&receipt)?];
    fixture.outputs = None;
    Ok(fixture)
}

fn document(packet: &PreparedCandidate) -> Result<Vec<u8>> {
    let marker = Marker::decode(
        &packet.records()[&marker_key(packet.candidate_id())],
        packet.candidate_id(),
        PacketBudget::default(),
    )?;
    Ok((0..marker.chunks)
        .flat_map(|index| packet.records()[&document_key(packet.candidate_id(), index)].clone())
        .collect())
}

fn cold(packet: &PreparedCandidate) -> Result<StoredCandidate> {
    StoredCandidate::load(packet.candidate_id(), PacketBudget::default(), |keys| {
        Ok(keys
            .iter()
            .map(|key| packet.records().get(key).cloned())
            .collect())
    })?
    .context("missing archive")
}

// Construct malformed input for the cold decoder only. No PreparedCandidate
// can be produced for an old asset body after ledger retirement.
fn rejected_document(fixture: &CodecFixture, magic: &[u8; 8]) -> Result<Vec<u8>> {
    let budget = PacketBudget::default();
    let mut bytes = Encoder::new(budget.max_bytes);
    let id = fixture.plan.commitment();
    bytes.put(magic)?;
    bytes.put(&id)?;
    encode_plan(&mut bytes, &fixture.plan, budget)?;
    bytes.put(&empty_root())?;
    let hash = uca::receipt_hash_with_spend(
        fixture.plan.context().receipt_codec,
        &fixture.receipts,
        fixture.outputs.as_deref(),
    );
    bytes.put(&hash)?;
    bytes.put(&statement_hash(id, empty_root(), hash))?;
    bytes.u64(0)?;
    bytes.u64(1)?;
    bytes.frame(&fixture.receipts[0])?;
    if let Some(outputs) = &fixture.outputs {
        encode_spend_outputs(&mut bytes, outputs, fixture.receipts.len())?;
    }
    Ok(bytes.bytes)
}

fn check_archive_profile(context: BatchContext) -> Result<()> {
    let mut fixture = application_fixture()?;
    fixture.rebind(context)?;
    let exact = PacketBudget {
        max_receipt_bytes: fixture.receipts[0].len(),
        ..PacketBudget::default()
    };
    let packet = fixture.packet(exact)?;
    let bytes = document(&packet)?;
    assert_eq!(&bytes[..8], APPLICATION_DOCUMENT_MAGIC);
    let stored = cold(&packet)?;
    assert!(packet.matches(&stored));
    assert_eq!(stored.context(), &context);
    assert_eq!(
        stored.raw_transactions(),
        fixture.plan.canonical_transactions_for_test()
    );
    assert_eq!(stored.receipt_bytes(), fixture.receipts);
    assert_eq!(stored.spend_outputs(), None);
    let rows = packet
        .application_projection()
        .context("missing NUAP projection")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].receipt, stored.application_receipt(0)?);
    assert_eq!(
        stored.application_receipt(0)?.encode()?,
        fixture.receipts[0]
    );
    assert!(stored.receipt_view(0).is_err());
    assert!(packet.nonce_projection().is_empty());
    decode_document(&bytes, packet.candidate_id(), exact)?;
    let too_small = PacketBudget {
        max_receipt_bytes: exact.max_receipt_bytes - 1,
        ..exact
    };
    assert!(fixture.packet(too_small).is_err());
    assert!(packet.validate_budget(too_small).is_err());
    assert!(decode_document(&bytes, packet.candidate_id(), too_small).is_err());

    // Preserve the historical denied spend's projection and nonce invariants
    // using the read-only codecs. Neither profile can archive the asset itself.
    let asset = rejected_asset_fixture(context)?;
    let receipt = &asset.receipts[0];
    let hot = ReceiptProjection::decode(receipt)?;
    let view = decode_asset_receipt_view(receipt)?;
    let signed = SignedAssetSpendV3::decode(asset.plan.canonical_transaction(0)?.as_ref())?;
    let hash: NodeHash = Sha256::digest(signed.intent.signing_bytes()?).into();
    assert_eq!(hot.tx_hash, hash);
    assert_eq!(hot.signer_identity, signed.intent.nonce_identity()?);
    assert_eq!(hot.nonce_after, signed.intent.nonce);
    assert_eq!(hot.tx_hash, view.tx_hash);
    assert_eq!(hot.signer_identity, view.signer_identity);
    assert_eq!(hot.nonce_after, view.nonce_after);
    assert_eq!(hot.success, view.success);
    assert_eq!(hot.charged_fee.to_string(), view.charged_fee);
    assert!(!view.success);
    assert_eq!(hot.charged_fee, 0);
    assert!(ApplicationGrantReceiptV1::decode(receipt).is_err());
    let bytes = rejected_document(&asset, V4_ASSET_DOCUMENT_MAGIC)?;
    let exact = PacketBudget {
        max_receipt_bytes: receipt.len() + 32,
        ..exact
    };
    let too_small = PacketBudget {
        max_receipt_bytes: exact.max_receipt_bytes - 1,
        ..exact
    };
    let decode_error = |budget| {
        decode_document(&bytes, asset.plan.commitment(), budget)
            .err()
            .map(|e| e.to_string())
    };
    for budget in [exact, too_small] {
        let hot_error = asset
            .packet(budget)
            .err()
            .context("retired spend prepared")?;
        if budget.max_receipt_bytes == exact.max_receipt_bytes {
            assert_eq!(
                hot_error.to_string(),
                "UCA receipt balance outside declared state"
            );
            assert_eq!(decode_error(budget), Some(hot_error.to_string()));
        } else {
            assert_eq!(hot_error.to_string(), "candidate receipt exceeds budget");
            assert_eq!(
                decode_error(budget).as_deref(),
                Some("candidate field length exceeds budget or empty")
            );
        }
    }
    Ok(())
}

#[test]
fn v4_cold_codec_preserves_typed_receipts_and_rejects_retired_asset_projections() -> Result<()> {
    check_archive_profile(context())
}

#[test]
fn v5_archive_binds_receipt_and_rejects_retired_asset_nonce() -> Result<()> {
    use crate::native_pipeline::business::uca_registration;
    check_archive_profile(BatchContext {
        business_program: uca_registration::program_id(),
        semantic_version: uca_registration::REGISTRATION_SEMANTIC_VERSION,
        receipt_codec: uca_registration::receipt_codec(),
        ..context()
    })
}

#[test]
fn v4_application_keeps_no_asset_outputs_or_projections() -> Result<()> {
    let fixture = application_fixture()?;
    let packet = fixture.packet(PacketBudget::default())?;
    assert_eq!(&document(&packet)?[..8], APPLICATION_DOCUMENT_MAGIC);
    let stored = cold(&packet)?;
    assert!(packet.matches(&stored));
    assert_eq!(
        stored.application_receipt(0)?,
        ApplicationGrantReceiptV1::decode(&fixture.receipts[0])?
    );
    assert!(stored.receipt_view(0).is_err());
    assert!(stored.spend_outputs().is_none());
    assert!(packet.receipt_projection().is_empty());
    assert!(packet.nonce_projection().is_empty());
    Ok(())
}

#[test]
fn all_document_headers_reject_false_profile_or_branch_relabels() -> Result<()> {
    for (fixture, magic) in [
        (legacy_v3_fixture()?, DOCUMENT_MAGIC),
        (
            rejected_asset_fixture(BatchContext {
                business_program: uca_program_id(),
                receipt_codec: uca_receipt_codec(),
                semantic_version: SEMANTIC_VERSION,
                ..context()
            })?,
            UCA_DOCUMENT_MAGIC,
        ),
        (application_fixture()?, APPLICATION_DOCUMENT_MAGIC),
        (rejected_asset_fixture(context())?, V4_ASSET_DOCUMENT_MAGIC),
    ] {
        let id = fixture.plan.commitment();
        let bytes = if magic == APPLICATION_DOCUMENT_MAGIC {
            let packet = fixture.packet(PacketBudget::default())?;
            assert!(packet.matches(&cold(&packet)?));
            document(&packet)?
        } else {
            let bytes = rejected_document(&fixture, magic)?;
            let rejection = decode_document(&bytes, id, PacketBudget::default())
                .err()
                .context("retired archive accepted")?;
            assert_eq!(
                rejection.to_string(),
                if magic == DOCUMENT_MAGIC {
                    "candidate document/profile mismatch"
                } else {
                    "UCA receipt balance outside declared state"
                }
            );
            bytes
        };
        assert_eq!(&bytes[..8], magic);
        for other in [
            DOCUMENT_MAGIC,
            UCA_DOCUMENT_MAGIC,
            APPLICATION_DOCUMENT_MAGIC,
            V4_ASSET_DOCUMENT_MAGIC,
            REGISTRATION_DOCUMENT_MAGIC,
            STAGED_CONFIDENTIAL_DOCUMENT_MAGIC,
            STAGED_PRIVATE_PAYMENT_DOCUMENT_MAGIC,
            b"NVCAND02",
        ] {
            if other == magic {
                continue;
            }
            let mut relabeled = bytes.clone();
            relabeled[..8].copy_from_slice(other);
            assert!(
                decode_document(&relabeled, id, PacketBudget::default()).is_err(),
                "{magic:?} -> {other:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn v4_branch_selection_and_homogeneity_do_not_follow_relabelled_bodies() -> Result<()> {
    let mut asset = rejected_asset_fixture(context())?;
    asset.outputs = None;
    assert!(asset.packet(PacketBudget::default()).is_err());
    let mut application = application_fixture()?;
    application.outputs = Some(vec![SpendOutput {
        failure: None,
        remaining: 0,
    }]);
    assert!(application.packet(PacketBudget::default()).is_err());
    let mut v3 = legacy_v3_fixture()?;
    assert!(v3.packet(PacketBudget::default()).is_err());
    v3.outputs = Some(vec![SpendOutput {
        failure: None,
        remaining: 0,
    }]);
    assert!(v3.packet(PacketBudget::default()).is_err());
    for asset_branch in [false, true] {
        let mut fixture = if asset_branch {
            rejected_asset_fixture(context())?
        } else {
            application_fixture()?
        };
        let other = if asset_branch {
            application_fixture()?
        } else {
            rejected_asset_fixture(context())?
        };
        let mut raw = fixture.plan.canonical_transactions_for_test();
        raw.extend(other.plan.canonical_transactions_for_test());
        // In the asset branch, decode the application before any retired account access.
        if asset_branch {
            raw.swap(0, 1);
        }
        fixture.plan = BatchPlan::new(
            *fixture.plan.context(),
            raw,
            fixture.plan.declared_access().to_vec(),
            PacketBudget::default().plan(),
        )?;
        fixture.receipts.extend(other.receipts);
        if let Some(outputs) = &mut fixture.outputs {
            fixture.receipts.swap(0, 1);
            outputs.insert(
                0,
                SpendOutput {
                    failure: None,
                    remaining: 0,
                },
            );
        }
        let err = fixture
            .packet(PacketBudget::default())
            .err()
            .context("mixed packet accepted")?;
        assert_eq!(
            err.to_string(),
            if asset_branch {
                "invalid ML-DSA-65 asset spend encoding, key binding or bounds"
            } else {
                "invalid UCA application authority encoding or bounds"
            }
        );
    }
    Ok(())
}

#[test]
fn v4_asset_tail_requires_exact_count_known_codes_and_bound_effects() -> Result<()> {
    let fixture = rejected_asset_fixture(context())?;
    let original = rejected_document(&fixture, V4_ASSET_DOCUMENT_MAGIC)?;
    let len = original.len();
    let rejection = |bytes: &[u8]| -> Result<String> {
        Ok(
            decode_document(bytes, fixture.plan.commitment(), PacketBudget::default())
                .err()
                .context("invalid archive admitted")?
                .to_string(),
        )
    };
    assert_eq!(
        rejection(&original)?,
        "UCA receipt balance outside declared state"
    );
    for cut in [1, 32, 40] {
        assert_eq!(
            rejection(&original[..len - cut])?,
            if cut == 40 {
                "candidate document truncated"
            } else {
                "candidate count exceeds budget or remaining content"
            }
        );
    }
    for (case, expected) in [
        "candidate UCA output count mismatch",
        "candidate count exceeds budget or remaining content",
        "unknown UCA authorization result",
        "candidate document trailing bytes",
    ]
    .into_iter()
    .enumerate()
    {
        let mut bytes = original.clone();
        match case {
            0 => bytes[len - 40..len - 32].copy_from_slice(&0u64.to_be_bytes()),
            1 => bytes[len - 40..len - 32].copy_from_slice(&2u64.to_be_bytes()),
            2 => bytes[len - 32..len - 16].copy_from_slice(&999u128.to_be_bytes()),
            _ => bytes.push(0),
        }
        assert_eq!(rejection(&bytes)?, expected, "tail case {case}");
    }
    // A modified budget must also change the receipt commitment even though
    // the archive now rejects retired accesses before it checks the digest.
    let mut altered = original.clone();
    altered[len - 1] = 1;
    let parse_tail = |bytes: &[u8]| -> Result<Vec<SpendOutput>> {
        let mut tail = Reader::new(&bytes[len - 40..]);
        let outputs = decode_spend_outputs(&mut tail, PacketBudget::default(), 1)?;
        tail.finish()?;
        Ok(outputs)
    };
    let output = parse_tail(&original)?;
    assert_eq!(fixture.outputs.as_deref(), Some(output.as_slice()));
    let commitment = |effects: &[SpendOutput]| {
        uca::receipt_hash_with_spend(
            fixture.plan.context().receipt_codec,
            &fixture.receipts,
            Some(effects),
        )
    };
    assert_ne!(commitment(&output), commitment(&parse_tail(&altered)?));
    assert_eq!(
        rejection(&altered)?,
        "UCA receipt balance outside declared state"
    );
    // Even deleting the entire asset tail cannot turn NUAS into NUAP.
    let mut stripped = original[..len - 40].to_vec();
    stripped[..8].copy_from_slice(APPLICATION_DOCUMENT_MAGIC);
    assert_eq!(
        rejection(&stripped)?,
        "invalid UCA application authority encoding or bounds"
    );
    Ok(())
}
