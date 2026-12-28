//! Cold record checks only. No production wallet, voting key, header or network.
use super::*;
use crate::native_pipeline::{
    business::{
        nov_privacy::note_state::PrivateNovPaymentRules,
        uca_spend_state::{account_record_changes, AssetAccountAuthorityV2},
    },
    consensus::business_activation::private_payment_business_rules,
    persistence::{CandidateStore, OpenMode, StorageDomain, StoreConfig},
    state::frontier::CaptureBudget,
};
use novovm_exec::{
    nov_payment_proof::{NovPaymentProofSession, NovPaymentVerificationGeometry},
    pq_signature::AoemMldsaParameterSet,
    AoemExecFacade, AoemExecOpenOptions,
};
use novovm_protocol::{
    native_query::AccountId,
    private_nov_b2 as b2,
    uca_spend::{spend_key_ref_v1, MLDSA65_SIGNATURE_BYTES, NATIVE_NOV_ASSET},
};

fn delegated_rules(
    input: &'static [u16],
    controllers: [u16; 2],
) -> Result<PrivateNovPaymentRules<'static>> {
    let mut policy = crate::native_pipeline::pipeline::test_fee_policy();
    policy.policy_version = 3;
    policy.reserve_share_bps = 0;
    policy.fee_share_bps = 0;
    policy.risk_buffer_share_bps = 0;
    policy.min_risk_buffer_nov = 0;
    policy.clearing_enabled = false;
    policy.redeem_paused = true;
    policy.amount_fee_v3 = Some(serde_json::from_str(include_str!(
        "../../../business/direct_nov_fee/uca-v2-amount-fee.json"
    ))?);
    PrivateNovPaymentRules::new(
        &policy,
        &AccountId::Bytes32([3; 32]),
        NovPaymentVerificationGeometry {
            payer_bytes: 32,
            recipient_bytes: 32,
            input_path_depths: input,
            controller_depths: controllers,
            outputs: 3,
        },
    )?
    .with_delegated_b2()
}

#[test]
fn adaptive_b2_wallet_replay_and_execution_bind_one_parent_capacity() -> Result<()> {
    use crate::native_pipeline::state::tree::capacity::BranchIndex;
    use novovm_protocol::private_nov::PrivateNovPublicInputsV1;
    let family = delegated_rules(&[256], [256; 2])?;
    let fixed = delegated_rules(&[8], [8; 2])?;
    assert_eq!(family.b2_capacity(), None);
    assert_eq!(fixed.b2_capacity(), Some(8));
    assert_eq!(delegated_rules(&[5], [5; 2])?.b2_capacity(), Some(5));
    assert_ne!(fixed.effect_contract(), family.effect_contract());
    assert!(delegated_rules(&[9], [9; 2]).is_err());
    assert!(delegated_rules(&[256], [256, 8]).is_err());
    let mut ctx = *ApplicationFixture::new(1, 1).plan.context();
    let profile = private_payment_business_rules(&family, ctx.protocol_commitment);
    assert_eq!(profile.semantic_version, 17);
    ctx.business_program = profile.program;
    ctx.semantic_version = profile.semantic_version;
    ctx.receipt_codec = profile.receipts;
    ctx.effect_contract = profile.effects;
    ctx.parent_state_root = empty_root();
    let mut public = PrivateNovPublicInputsV1 {
        chain_id: ctx.chain_id,
        genesis: ctx.genesis_config_commitment,
        anchor_height: ctx.parent_height,
        anchor_block_hash: ctx.parent_block_hash,
        anchor_state_root: ctx.parent_state_root,
        effect_contract: ctx.effect_contract,
        nullifiers: Vec::new(),
        outputs: Vec::new(),
    };
    assert!(family.wallet_parameters(&public).is_err());
    let mut cache = BranchIndex::default();
    let selected = family.for_parent(&mut cache, &Empty, empty_root(), 0)?;
    assert_eq!(selected.b2_capacity(), Some(16));
    assert_eq!(selected.effect_contract(), family.effect_contract());
    let (geometry, _) = selected.wallet_parameters(&public)?;
    assert_eq!(geometry.input_path_depths, &[16]);
    assert_eq!(geometry.controller_depths, [16, 16]);
    assert_eq!(geometry.outputs, 3);
    let mut bound = family.bind_execution(ctx)?;
    assert!(bound.needs_b2_capacity());
    assert!(bound.bind_b2_capacity([9; 32], 16).is_err());
    assert!(bound.bind_b2_capacity(empty_root(), 9).is_err());
    bound.bind_b2_capacity(empty_root(), 16)?;
    assert!(!bound.needs_b2_capacity());
    assert!(bound.bind_b2_capacity(empty_root(), 32).is_err());
    public.anchor_state_root = [9; 32];
    ctx.parent_state_root = public.anchor_state_root;
    assert!(selected.wallet_parameters(&public).is_err());
    assert!(selected.bind_execution(ctx).is_err());
    let mut historical = selected.bind_certified_replay(ctx)?;
    assert!(historical.needs_b2_capacity());
    assert!(historical.bind_b2_capacity(empty_root(), 16).is_err());
    historical.bind_b2_capacity(ctx.parent_state_root, 32)?;
    assert!(selected
        .for_parent(&mut cache, &Empty, ctx.parent_state_root, 0)
        .is_err());
    Ok(())
}

#[test]
fn journal_reopen_checks_the_digest_for_ordinary_records_too() -> Result<()> {
    let budget = PacketBudget::default();
    let packet = ApplicationFixture::new(1, 1).packet(budget)?;
    let read = |digest| {
        StoredCandidate::load_journaled(
            packet.candidate_id(),
            digest,
            budget,
            |keys| {
                Ok(keys
                    .iter()
                    .map(|k| packet.records().get(k).cloned())
                    .collect())
            },
            &Empty,
        )
    };
    assert!(read([0; 32]).is_err());
    assert!(packet.matches(&read(packet.document_digest())?.unwrap()));
    Ok(())
}

#[test]
#[ignore = "requires the qualified AOEM ML-DSA and RocksDB runtime"]
fn signed_b2_grant_journal_reopen_requires_its_persisted_write() -> Result<()> {
    let library = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("missing AOEM test library")?,
    );
    let facade = AoemExecFacade::open(&library, AoemExecOpenOptions::default())?;
    let signing = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let key = signing.generate_keypair()?;
    let mut grant = b2::NoteGrant {
        payer: [9; 32],
        epoch: 1,
        commitment: [7; 32],
        controller: key.public_key.as_slice().try_into()?,
        signature: [0; MLDSA65_SIGNATURE_BYTES],
    };
    let authority = AssetAccountAuthorityV2 {
        account: grant.payer.to_vec(),
        asset: NATIVE_NOV_ASSET,
        active: true,
        current_spend_epoch: grant.epoch,
        management_key_ref: spend_key_ref_v1(&grant.controller)?,
        recovery_key_ref: None,
    };
    let mut ctx = *ApplicationFixture::new(1, 1).plan.context();
    let chain = ctx.chain_id;
    let genesis = ctx.genesis_config_commitment;
    let initial = stage_state_update(
        &Empty,
        empty_root(),
        &account_record_changes(chain, &genesis, &authority)?,
    )?;
    let digest = grant
        .issuer_message(chain, &genesis)
        .map_err(anyhow::Error::msg)?;
    let signature = signing.sign(
        &key.public_key,
        &key.expanded_secret_key,
        &digest,
        b2::APPROVAL_CONTEXT,
    )?;
    grant.signature = signature.as_slice().try_into()?;
    let row = grant.encode(chain, &genesis).map_err(anyhow::Error::msg)?;
    let rules = delegated_rules(&[5], [5; 2])?;
    let profile = private_payment_business_rules(&rules, ctx.protocol_commitment);
    ctx.business_program = profile.program;
    ctx.semantic_version = profile.semantic_version;
    ctx.receipt_codec = profile.receipts;
    ctx.effect_contract = profile.effects;
    ctx.height = 3;
    ctx.parent_height = 2;
    ctx.parent_block_hash = [4; 32];
    ctx.parent_state_root = initial.root();
    let dir = tempfile::tempdir()?;
    let budget = PacketBudget::default();
    let config = StoreConfig {
        library,
        database: dir.path().join("candidate.rocksdb"),
        domain: StorageDomain {
            chain_id: chain,
            genesis_config_commitment: genesis,
            protocol_commitment: ctx.protocol_commitment,
        },
        storage: Default::default(),
        packet_budget: budget,
    };
    let capture = CaptureBudget {
        keys: budget.max_access_keys,
        nodes: budget.max_nodes,
        bytes: budget.max_bytes,
    };
    let store = CandidateStore::open(config.clone(), OpenMode::CreateNew)?;
    store.install_unpublished_state(&initial)?;
    let mut proof = NovPaymentProofSession::new(&facade)?;
    let mut bad = row.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(store
        .verify_and_persist_private_payment_archive(ctx, vec![bad], &mut proof, &rules, capture)
        .is_err());
    let pin = store.verify_and_persist_private_payment_archive(
        ctx,
        vec![row.clone()],
        &mut proof,
        &rules,
        capture,
    )?;
    drop(store);
    let reopened = CandidateStore::open(config, OpenMode::Existing)?;
    let id = pin.candidate_id;
    assert!(reopened.recover(id).is_err());
    assert!(reopened.recover_journaled(id, [0; 32]).is_err());
    let stored = reopened
        .recover_journaled(id, pin.document_digest)?
        .context("missing grant")?;
    assert_eq!(stored.state_root(), pin.state_root);
    assert_eq!(stored.raw_transactions(), std::slice::from_ref(&row));
    assert_eq!(stored.receipt_bytes(), &[digest.to_vec()]);
    // An intact candidate document alone cannot substitute for trie writes.
    assert!(StoredCandidate::load_journaled(
        id,
        pin.document_digest,
        budget,
        |keys| reopened.read_relative(keys),
        &Empty,
    )
    .is_err());
    reopened
        .recover_private_payment_archive(id)?
        .context("missing B2 archive")?
        .verify_replay(&reopened, &mut proof, &rules, budget, capture)?;
    // Historical replay uses the old parent. At the recovered poststate
    // the very same signed grant must instead hit the existing entry.
    let next = BatchContext {
        parent_height: ctx.height,
        height: ctx.height + 1,
        parent_state_version: ctx.parent_state_version + 1,
        parent_state_root: stored.state_root(),
        parent_receipt_root: stored.receipt_batch_commitment(),
        slot: ctx.slot + 1,
        timestamp_unix_ms: ctx.timestamp_unix_ms + 1,
        ..ctx
    };
    let duplicate = reopened
        .verify_and_persist_private_payment_archive(next, vec![row], &mut proof, &rules, capture)
        .expect_err("a reopened grant must not be authorized twice");
    assert_eq!(
        duplicate.root_cause().to_string(),
        "B2 delegation already exists"
    );
    Ok(())
}
