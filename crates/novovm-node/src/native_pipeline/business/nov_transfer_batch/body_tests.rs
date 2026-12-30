//! Parent-independent preparation is not state admission. The pure tests use
//! real Ed25519 authentication but do not claim native AOEM execution.

use super::*;
use crate::native_pipeline::ingress::batch::{authenticate_batch_for_proof, AuthenticationBudget};
use crate::native_pipeline::ingress::wire::{
    decode_transfer_v3, encode_transfer_v3, signing_message, FeePolicy, TransferV3,
};
use crate::native_pipeline::state::tree::{empty_root, stage_state_update};
use ed25519_dalek::{Signer, SigningKey};

const CHAIN: u64 = 717;

#[derive(Default)]
struct Memory(BTreeMap<NodeHash, Vec<u8>>);

impl StateNodeReader for Memory {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(hash).cloned())
    }
}

pub(super) fn policy() -> DirectNovFeePolicy {
    DirectNovFeePolicy {
        amount_fee_v3: None,
        quote_ttl_ms: 15_000,
        policy_version: 1,
        policy_source: "default".into(),
        resolution_source: "runtime_state".into(),
        reserve_share_bps: 7000,
        fee_share_bps: 2000,
        risk_buffer_share_bps: 1000,
        min_reserve_bucket_nov: 0,
        min_fee_bucket_nov: 0,
        min_risk_buffer_nov: 1,
        settlement_paused: false,
        redeem_paused: false,
        clearing_enabled: true,
        clearing_daily_nov_hard_limit: 1_000_000,
        clearing_require_healthy_risk_buffer: false,
        clearing_constrained_max_slippage_bps: 500,
        clearing_constrained_daily_usage_bps: 8000,
        clearing_constrained_strategy: "daily_volume_only".into(),
        mapped_asset_auto_heal_rollback_enabled: false,
        mapped_asset_reorg_response_policy: "report_only".into(),
    }
}

fn signed_with(seed: u8, nonce: u64, edit: impl FnOnce(&mut TransferV3)) -> Vec<u8> {
    let signer = SigningKey::from_bytes(&[seed; 32]);
    let public = signer.verifying_key().to_bytes();
    let mut tx = TransferV3 {
        chain_id: CHAIN,
        from: Sha256::digest(public)[12..].to_vec(),
        to: vec![90; 20],
        asset: "NOV".into(),
        amount: 10,
        nonce,
        fee_policy: FeePolicy {
            pay_asset: "NOV".into(),
            max_pay_amount: 0,
            slippage_bps: 0,
        },
        signature: Vec::new(),
    };
    edit(&mut tx);
    let signature = signer.sign(&signing_message(&tx).unwrap());
    tx.signature = public.to_vec();
    tx.signature.extend_from_slice(&signature.to_bytes());
    encode_transfer_v3(&tx).unwrap()
}

fn signed(seed: u8, nonce: u64) -> Vec<u8> {
    signed_with(seed, nonce, |_| {})
}

fn auth_budget() -> AuthenticationBudget {
    AuthenticationBudget {
        transactions: 16,
        transaction_bytes: 4096,
        body_bytes: 65_536,
    }
}

fn budget() -> PlanBudget {
    PlanBudget {
        transactions: 16,
        transaction_bytes: 4096,
        body_bytes: 65_536,
        access_keys: 4096,
    }
}

fn capture_budget() -> CaptureBudget {
    CaptureBudget {
        keys: 4096,
        nodes: 4096,
        bytes: 1 << 20,
    }
}

fn checked(raw: &[Vec<u8>]) -> SignatureCheckedBatch {
    authenticate_batch_for_proof(CHAIN, raw.to_vec(), auth_budget()).unwrap()
}

fn body(raw: &[Vec<u8>]) -> NovTransferBody {
    NovTransferBody::prepare(checked(raw), policy(), budget()).unwrap()
}

fn context(root: NodeHash) -> BatchContext {
    BatchContext {
        chain_id: CHAIN,
        genesis_config_commitment: [1; 32],
        protocol_commitment: [2; 32],
        business_program: program_id(),
        semantic_version: SEMANTIC_VERSION,
        effect_contract: effect_contract(&policy()).unwrap(),
        parent_block_hash: [0; 32],
        parent_height: 0,
        parent_state_root: root,
        parent_receipt_root: empty_root(),
        parent_state_version: 17,
        receipt_codec: receipt_codec(),
        height: 1,
        slot: 1,
        timestamp_unix_ms: 172_800_123,
    }
}

fn parent(raw: &[Vec<u8>], balance: u128, nonce_offset: u64) -> (Memory, NodeHash) {
    let mut changes = fee_record_changes(&policy(), &FeeState::default()).unwrap();
    let mut seen = BTreeSet::new();
    for tx in checked(raw).transactions() {
        if seen.insert(tx.nonce_identity()) {
            let payer = Account::try_from(tx.transfer().from).unwrap();
            changes.push(StateChange::Put {
                key: balance_key(&payer),
                value: balance.to_le_bytes().to_vec(),
            });
            changes.push(StateChange::Put {
                key: nonce_key(&tx.nonce_identity()),
                value: (tx.transfer().nonce + nonce_offset).to_le_bytes().to_vec(),
            });
        }
    }
    let update = stage_state_update(&Memory::default(), empty_root(), &changes).unwrap();
    (Memory(update.nodes().clone()), update.root())
}

// Test-only oracle copied from main@0bca25d's compiler before the split. It
// deliberately does not call NovTransferBody or the new compatibility wrapper.
fn original_compile(
    batch: SignatureCheckedBatch,
    context: BatchContext,
    policy: DirectNovFeePolicy,
    budget: PlanBudget,
) -> Result<NovTransferPlan> {
    ensure!(
        context.business_program == program_id(),
        "unsupported NOV business program"
    );
    ensure!(
        context.semantic_version == SEMANTIC_VERSION,
        "unsupported NOV semantic version"
    );
    ensure!(
        context.receipt_codec == receipt_codec(),
        "unsupported NOV receipt codec"
    );
    ensure!(
        context.effect_contract == effect_contract(&policy)?,
        "fee/effect policy commitment mismatch"
    );
    let mut keys = BTreeSet::new();
    let mut requests = Vec::with_capacity(batch.transactions().len());
    for authenticated in batch.transactions() {
        let tx = authenticated.transfer();
        ensure!(
            is_nov(tx.asset) && is_nov(tx.fee_policy.pay_asset),
            "NOV direct profile does not support this asset or fee asset"
        );
        let payer = Account::try_from(tx.from).map_err(anyhow::Error::msg)?;
        let recipient = Account::try_from(tx.to).map_err(anyhow::Error::msg)?;
        keys.insert(balance_key(&payer));
        keys.insert(balance_key(&recipient));
        keys.insert(nonce_key(&authenticated.nonce_identity()));
        requests.push(TransferFeeRequest {
            tx_hash: authenticated.tx_hash(),
            payer,
            recipient,
            asset: tx.asset.to_owned(),
            amount: tx.amount,
            pay_asset: tx.fee_policy.pay_asset.to_owned(),
            max_pay_amount: tx.fee_policy.max_pay_amount,
            slippage_bps: tx.fee_policy.slippage_bps,
        });
    }
    let mut declarations: Vec<_> = keys
        .into_iter()
        .map(|key| DeclaredAccess {
            key,
            may_put: true,
            may_delete: false,
        })
        .collect();
    declarations.extend(record_pages::declarations(
        POLICY_PREFIX,
        POLICY_BYTES,
        false,
    )?);
    declarations.extend(record_pages::declarations(FEE_PREFIX, FEE_BYTES, true)?);
    ensure!(
        declarations.len() <= 4096,
        "NOV effect key budget exceeds tree bound"
    );
    Ok(NovTransferPlan {
        plan: PlanInput::Reference(batch.bind(context, declarations, budget)?),
        policy,
        requests,
    })
}

fn access(plan: &NovTransferPlan) -> Vec<(&[u8], bool, bool)> {
    plan.plan()
        .declared_access()
        .iter()
        .map(|item| (item.key.as_slice(), item.may_put, item.may_delete))
        .collect()
}

fn assert_same_plan(left: &NovTransferPlan, right: &NovTransferPlan) {
    assert_eq!(left.commitment(), right.commitment());
    assert_eq!(left.plan().context(), right.plan().context());
    assert_eq!(
        left.plan().canonical_transactions_for_test(),
        right.plan().canonical_transactions_for_test()
    );
    assert_eq!(access(left), access(right));
    assert_eq!(left.requests, right.requests);
    assert_eq!(left.policy, right.policy);
}

fn assert_same_execution(left: &ExecutedNovBatch, right: &ExecutedNovBatch) {
    assert_eq!(
        left.effects().plan_commitment(),
        right.effects().plan_commitment()
    );
    assert_eq!(
        left.effects().update().root(),
        right.effects().update().root()
    );
    assert_eq!(
        left.effects().update().nodes(),
        right.effects().update().nodes()
    );
    assert_eq!(left.receipts(), right.receipts());
    assert_eq!(left.fees(), right.fees());
    assert_eq!(
        left.receipt_batch_commitment(),
        right.receipt_batch_commitment()
    );
    assert_eq!(left.statement_commitment(), right.statement_commitment());
}

#[test]
fn body_bind_and_compatibility_compile_match_original_plan_and_complete_effects() {
    let raw = vec![signed(21, 3), signed(22, 5), signed(21, 4)];
    for balance in [0, 10_000] {
        let (memory, root) = parent(&raw, balance, 0);
        let context = context(root);
        let original = original_compile(checked(&raw), context, policy(), budget()).unwrap();
        let split = body(&raw).bind(context).unwrap();
        let compatibility =
            NovTransferPlan::compile(checked(&raw), context, policy(), budget()).unwrap();
        assert_same_plan(&original, &split);
        assert_same_plan(&original, &compatibility);
        let original = original
            .capture(&memory, capture_budget())
            .unwrap()
            .execute_for_proof()
            .unwrap();
        let split = split
            .capture(&memory, capture_budget())
            .unwrap()
            .execute_for_proof()
            .unwrap();
        let compatibility = compatibility
            .capture(&memory, capture_budget())
            .unwrap()
            .execute_for_proof()
            .unwrap();
        assert_same_execution(&original, &split);
        assert_same_execution(&original, &compatibility);
        assert_eq!(split.receipts()[0].delta.nonce_after, 4);
        assert_eq!(split.receipts()[2].delta.nonce_after, 5);
    }
}

#[test]
fn bind_preserves_all_original_domain_shape_rejections() {
    let raw = vec![signed(21, 0)];
    let base = context(empty_root());
    let mutations: &[fn(&mut BatchContext)] = &[
        |c| c.chain_id = 0,
        |c| c.chain_id += 1,
        |c| c.business_program = [9; 32],
        |c| c.semantic_version += 1,
        |c| c.receipt_codec = [9; 32],
        |c| c.effect_contract = [9; 32],
        |c| c.genesis_config_commitment = [0; 32],
        |c| c.protocol_commitment = [0; 32],
        |c| c.parent_state_root = [0; 32],
        |c| c.parent_receipt_root = [0; 32],
        |c| c.height += 1,
        |c| c.parent_block_hash = [9; 32],
        |c| {
            c.parent_height = 1;
            c.height = 2;
        },
        |c| {
            c.parent_height = u64::MAX;
            c.height = 0;
        },
        |c| c.parent_state_version = u64::MAX,
    ];
    for (index, mutation) in mutations.iter().enumerate() {
        let mut invalid = base;
        mutation(&mut invalid);
        assert!(
            original_compile(checked(&raw), invalid, policy(), budget()).is_err(),
            "original {index}"
        );
        assert!(body(&raw).bind(invalid).is_err(), "split {index}");
        assert!(
            NovTransferPlan::compile(checked(&raw), invalid, policy(), budget()).is_err(),
            "compatibility {index}"
        );
    }
}

use crate::native_pipeline::business::nov_privacy::note_state::{
    payment_program_id, payment_receipt_codec, PrivateNovBatchStatePlan,
};
use novovm_protocol::private_nov::{
    private_note_state_key_v1, private_nullifier_state_key_v1, PrivateNovTransactionV1,
};

// Public UCA payment packet + corresponding respend, pinned to independent verifier evidence.
// Planning is not cryptographic admission. No private inputs, state or prover in this fixture.
fn private_packets() -> Result<Vec<(BatchContext, Vec<u8>)>> {
    let base = std::path::PathBuf::from(
        std::env::var_os("NOV_PRIVATE_BATCH_EVIDENCE")
            .context("set NOV_PRIVATE_BATCH_EVIDENCE to the UCA offline-vector-pair directory")?,
    );
    let mut packets = Vec::new();
    for (file, hash) in [
        (
            "offline-only.nvnpay",
            "1cb48abc4ab31dd88d616cca842307318c2539f57fcaa3845f934570ce5fae31",
        ),
        (
            "respend/offline-only.nvnpay",
            "a853a244a1faf002b2a3643f2492a7ad5c3f96447dc7ab62f26c720368e81f55",
        ),
    ] {
        let raw = std::fs::read(base.join(file))?;
        ensure!(
            format!("{:x}", Sha256::digest(&raw)) == hash,
            "wrong UCA payment packet"
        );
        let tx = PrivateNovTransactionV1::decode(&raw, raw.len())?;
        assert_eq!(tx.encode(raw.len())?, raw);
        let p = &tx.public;
        assert_eq!((p.nullifiers.len(), p.outputs.len()), (1, 3));
        let ctx = BatchContext {
            chain_id: p.chain_id,
            genesis_config_commitment: p.genesis,
            business_program: payment_program_id(),
            receipt_codec: payment_receipt_codec(),
            effect_contract: p.effect_contract,
            parent_block_hash: p.anchor_block_hash,
            parent_state_root: p.anchor_state_root,
            parent_height: p.anchor_height,
            height: p
                .anchor_height
                .checked_add(1)
                .context("parent height overflow")?,
            ..context(p.anchor_state_root)
        };
        packets.push((ctx, raw));
    }
    Ok(packets)
}

// Exercise access planning only. No signature or proof is admitted here.
#[test]
fn b2_controller_reuse_reserves_inputs_not_signers() -> Result<()> {
    use novovm_protocol::{
        private_nov::{recovery_digest, PrivateNovOutputV1, PrivateNovPublicInputsV1},
        private_nov_b2 as b2,
        uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
    };
    let ctx = BatchContext {
        business_program: payment_program_id(),
        receipt_codec: payment_receipt_codec(),
        parent_block_hash: [3; 32],
        parent_height: 1,
        height: 2,
        slot: 2,
        ..context([4; 32])
    };
    let receipt = vec![0; b2::proof_bytes_for_depth(16).unwrap()];
    let auth = b2::Authorization {
        public_key: &[7; MLDSA65_PUBLIC_KEY_BYTES],
        signature: &[0; MLDSA65_SIGNATURE_BYTES],
        receipt: &receipt,
    }
    .encode_controller()
    .map_err(anyhow::Error::msg)?;
    let packet = |nullifier: u8, first: u8| {
        let public = PrivateNovPublicInputsV1 {
            chain_id: ctx.chain_id,
            genesis: ctx.genesis_config_commitment,
            anchor_height: ctx.parent_height,
            anchor_block_hash: ctx.parent_block_hash,
            anchor_state_root: ctx.parent_state_root,
            effect_contract: ctx.effect_contract,
            nullifiers: vec![[nullifier; 32]],
            outputs: (first..first + 3)
                .map(|id| PrivateNovOutputV1 {
                    note_commitment: [id; 32],
                    recovery_ciphertext_digest: recovery_digest(&[8]),
                })
                .collect(),
        };
        PrivateNovTransactionV1 {
            public,
            proof: &auth,
            recovery_ciphertexts: vec![&[8]; 3],
        }
        .encode(usize::MAX)
    };
    let first = packet(1, 10)?;
    let budget = PlanBudget {
        transactions: 2,
        access_keys: 8,
        transaction_bytes: first.len(),
        body_bytes: 2 * first.len(),
    };
    let (plan, forward) =
        PrivateNovBatchStatePlan::new(ctx, vec![first.clone(), packet(2, 20)?], budget)?;
    let (_, reverse) =
        PrivateNovBatchStatePlan::new(ctx, vec![packet(2, 20)?, first.clone()], budget)?;
    assert_ne!(forward.commitment(), reverse.commitment());
    plan.check_b2_receipt_widths(16)?;
    assert!(plan.check_b2_receipt_widths(8).is_err());
    assert!(PrivateNovBatchStatePlan::new(ctx, vec![first, packet(1, 20)?], budget).is_err());
    Ok(())
}

fn exact_private_budget(raw: &[u8]) -> PlanBudget {
    PlanBudget {
        transactions: 1,
        transaction_bytes: raw.len(),
        body_bytes: raw.len(),
        access_keys: 4,
    }
}

fn private_plan(ctx: BatchContext, raw: &[u8]) -> Result<BatchPlan> {
    Ok(PrivateNovBatchStatePlan::new(ctx, vec![raw.to_vec()], exact_private_budget(raw))?.1)
}

#[test]
fn private_parent_is_fixed_and_remaining_context_changes_commitment() -> Result<()> {
    for (ctx, raw) in private_packets()? {
        let original = private_plan(ctx, &raw)?.commitment();
        let changes: &[fn(&mut BatchContext)] = &[
            |c| c.protocol_commitment[0] ^= 1,
            |c| c.parent_receipt_root[0] ^= 1,
            |c| c.parent_state_version += 1,
            |c| c.slot += 1,
            |c| c.timestamp_unix_ms += 1,
        ];
        for change in changes {
            let mut other = ctx;
            change(&mut other);
            assert_ne!(private_plan(other, &raw)?.commitment(), original);
        }
        let forbidden: &[fn(&mut BatchContext)] = &[
            |c| c.chain_id ^= 1,
            |c| c.genesis_config_commitment[0] ^= 1,
            |c| c.parent_block_hash[0] ^= 1,
            |c| {
                c.parent_height += 1;
                c.height += 1;
            },
            |c| c.parent_state_root[0] ^= 1,
        ];
        for change in forbidden {
            let mut other = ctx;
            change(&mut other);
            assert!(private_plan(other, &raw).is_err());
        }
    }
    Ok(())
}

#[test]
fn plan_budget_boundaries_match_canonical_constructor_without_relaxation() -> Result<()> {
    for (ctx, raw) in private_packets()? {
        let tx = PrivateNovTransactionV1::decode(&raw, raw.len())?;
        let p = tx.public;
        let mut keys = vec![private_nullifier_state_key_v1(
            p.chain_id,
            &p.genesis,
            &p.nullifiers[0],
        )?];
        for output in p.outputs {
            keys.push(private_note_state_key_v1(
                p.chain_id,
                &p.genesis,
                &output.note_commitment,
            )?);
        }
        let access: Vec<_> = keys
            .into_iter()
            .map(|key| DeclaredAccess {
                key,
                may_put: true,
                may_delete: false,
            })
            .collect();
        let exact = exact_private_budget(&raw);
        let reference = |budget| BatchPlan::new(ctx, vec![raw.clone()], access.clone(), budget);
        assert_eq!(
            reference(exact)?.commitment(),
            private_plan(ctx, &raw)?.commitment()
        );
        for tight in [
            PlanBudget {
                transactions: 0,
                ..exact
            },
            PlanBudget {
                transaction_bytes: raw.len() - 1,
                ..exact
            },
            PlanBudget {
                body_bytes: raw.len() - 1,
                ..exact
            },
            PlanBudget {
                access_keys: 3,
                ..exact
            },
        ] {
            assert!(reference(tight).is_err());
            assert!(PrivateNovBatchStatePlan::new(ctx, vec![raw.clone()], tight).is_err());
        }
    }
    Ok(())
}

#[test]
fn signed_fields_cannot_be_replaced_before_independent_preparation() {
    let valid = signed(21, 0);
    let tx = decode_transfer_v3(&valid, 4096).unwrap();
    let mutations: &[fn(&mut TransferV3)] = &[
        |tx| tx.chain_id += 1,
        |tx| tx.from[0] ^= 1,
        |tx| tx.to[0] ^= 1,
        |tx| tx.amount += 1,
        |tx| tx.nonce += 1,
        |tx| tx.asset = "ETH".into(),
        |tx| tx.fee_policy.pay_asset = "ETH".into(),
        |tx| tx.fee_policy.max_pay_amount += 1,
        |tx| tx.fee_policy.slippage_bps += 1,
        |tx| tx.signature[40] ^= 1,
    ];
    for mutate in mutations {
        let mut invalid = tx.clone();
        mutate(&mut invalid);
        assert!(authenticate_batch_for_proof(
            CHAIN,
            vec![encode_transfer_v3(&invalid).unwrap()],
            auth_budget()
        )
        .is_err());
    }
    assert!(
        authenticate_batch_for_proof(CHAIN, vec![valid.clone(), valid], auth_budget()).is_err()
    );
    assert!(authenticate_batch_for_proof(CHAIN, Vec::new(), auth_budget()).is_err());
    let raw = vec![signed(21, 0), signed(22, 0)];
    for tight in [
        AuthenticationBudget {
            transactions: 1,
            ..auth_budget()
        },
        AuthenticationBudget {
            transaction_bytes: raw[0].len() - 1,
            ..auth_budget()
        },
        AuthenticationBudget {
            body_bytes: raw.iter().map(Vec::len).sum::<usize>() - 1,
            ..auth_budget()
        },
    ] {
        assert!(authenticate_batch_for_proof(CHAIN, raw.clone(), tight).is_err());
    }
}

#[test]
fn private_policy_mismatch_and_foreign_asset_wire_cannot_bind() -> Result<()> {
    let retired = body(&[signed(21, 0)]);
    assert!(retired.requests.is_empty() && retired.declarations.is_empty());
    assert!(retired.bind(context(empty_root())).is_err());
    for (ctx, raw) in private_packets()? {
        let plan = private_plan(ctx, &raw)?;
        assert_eq!(plan.context(), &ctx);
        for foreign in [
            signed_with(21, 0, |tx| tx.asset = "ETH".into()),
            signed_with(21, 0, |tx| tx.fee_policy.pay_asset = "ETH".into()),
            signed(21, 0),
        ] {
            assert!(private_plan(ctx, &foreign).is_err());
        }
        let mut changed = ctx;
        changed.effect_contract[0] ^= 1;
        assert!(private_plan(changed, &raw).is_err());
        assert!(private_plan(
            BatchContext {
                business_program: program_id(),
                ..ctx
            },
            &raw
        )
        .is_err());
        assert!(private_plan(
            BatchContext {
                receipt_codec: receipt_codec(),
                ..ctx
            },
            &raw
        )
        .is_err());
    }
    Ok(())
}

#[test]
fn each_parent_requires_new_exact_capture_and_nonce_is_not_preapproved() {
    let raw = [signed(21, 3)];
    let prepared_a = body(&raw);
    let prepared_b = body(&raw);
    let (memory_a, root_a) = parent(&raw, 10_000, 0);
    let (memory_b, root_b) = parent(&raw, 0, 0);
    assert_ne!(root_a, root_b);
    let a = prepared_a
        .bind(context(root_a))
        .unwrap()
        .capture(&memory_a, capture_budget())
        .unwrap();
    let b = prepared_b
        .bind(context(root_b))
        .unwrap()
        .capture(&memory_b, capture_budget())
        .unwrap();
    let payer = a.prepared.requests[0].payer.clone();
    assert_eq!(a.prepared.balances[&payer], Some(10_000));
    assert_eq!(b.prepared.balances[&payer], Some(0));
    assert!(body(&raw)
        .bind(context(root_b))
        .unwrap()
        .capture(&memory_a, capture_budget())
        .is_err());
    let a = a.execute_for_proof().unwrap();
    let b = b.execute_for_proof().unwrap();
    assert!(a.receipts()[0].failure.is_none());
    assert!(b.receipts()[0].failure.is_some());
    assert_eq!(a.receipts()[0].delta.nonce_after, 4);
    assert_eq!(b.receipts()[0].delta.nonce_after, 4);
    assert_ne!(a.effects().update().root(), b.effects().update().root());
    let (replayed, root) = parent(&raw, 10_000, 1);
    let plan = body(&raw).bind(context(root)).unwrap();
    assert!(
        plan.capture(&replayed, capture_budget()).is_err(),
        "only exact capture checks nonce"
    );
}

#[test]
fn private_compiler_owns_original_contract_and_proof_bytes_and_is_send() -> Result<()> {
    fn is_send<T: Send>() {}
    is_send::<PrivateNovBatchStatePlan>();
    is_send::<BatchPlan>();
    for (mut ctx, mut raw) in private_packets()? {
        let original = raw.clone();
        let original_ctx = ctx;
        let plan = private_plan(ctx, &raw)?;
        *raw.last_mut().unwrap() ^= 1;
        ctx.effect_contract[0] ^= 1;
        assert_eq!(plan.canonical_transactions_for_test(), vec![original]);
        assert_eq!(plan.context(), &original_ctx);
        assert_ne!(plan.context(), &ctx);
        assert_ne!(
            plan.commitment(),
            private_plan(original_ctx, &raw)?.commitment()
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires explicit NOVOVM_AOEM_TEST_LIBRARY; parent-bound economic component, not chain TPS"]
fn native_body_capture_matches_original_compiler_for_each_exact_parent() -> Result<()> {
    use crate::native_pipeline::ingress::batch::authenticate_batch;
    use novovm_exec::resident::ComputeSession;
    use std::time::Duration;
    let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
        .context("explicit trusted NOVOVM_AOEM_TEST_LIBRARY required")?;
    let mut session = ComputeSession::open(&std::path::PathBuf::from(library), 4)?;
    let raw = vec![signed(21, 3), signed(22, 5), signed(21, 4)];
    for balance in [0, 10_000] {
        let authenticated = authenticate_batch(
            &mut session,
            CHAIN,
            raw.clone(),
            auth_budget(),
            Duration::from_secs(10),
        )?;
        assert!(authenticated.peak_callbacks() > 0);
        let independent = NovTransferBody::prepare(authenticated, policy(), budget())?;
        let (memory, root) = parent(&raw, balance, 0);
        let context = context(root);
        let expected = original_compile(checked(&raw), context, policy(), budget())?
            .capture(&memory, capture_budget())?
            .execute_for_proof()?;
        let actual = independent
            .bind(context)?
            .capture(&memory, capture_budget())?
            .execute(&mut session, Duration::from_secs(10))?;
        assert!(actual.observation().peak_callbacks > 0);
        assert_same_execution(&expected, &actual);
    }
    Ok(())
}

#[test]
#[ignore = "requires explicit NOVOVM_AOEM_TEST_LIBRARY; structured input parity, not TPS"]
fn native_apfl_views_match_raw_execution_failures_fees_nonce_and_proof_input() -> Result<()> {
    use crate::native_pipeline::ingress::apfl::{ApflLimits, ApflTransferBatch};
    use crate::native_pipeline::ingress::batch::{authenticate_source_batch, BatchSource};
    use novovm_exec::resident::ComputeSession;
    use std::sync::Arc;
    use std::time::Duration;
    let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
        .context("explicit trusted NOVOVM_AOEM_TEST_LIBRARY required")?;
    let mut session = ComputeSession::open(&std::path::PathBuf::from(library), 4)?;
    // Independent senders, repeated signer, mixed account widths and complete
    // signed fees; no fixed amount/recipient/nonce arithmetic template.
    let raw = vec![
        signed_with(21, 3, |tx| {
            tx.amount = 71;
            tx.fee_policy.slippage_bps = 7;
        }),
        signed_with(22, 5, |tx| {
            tx.to = vec![81; 32];
            tx.amount = 123;
            tx.fee_policy.max_pay_amount = 1;
        }),
        signed_with(21, 4, |tx| {
            tx.to = vec![82; 20];
            tx.amount = 11;
        }),
        signed_with(23, 2, |tx| {
            tx.from = SigningKey::from_bytes(&[23; 32])
                .verifying_key()
                .to_bytes()
                .to_vec();
            tx.amount = 20_000;
        }),
    ];
    let limits = ApflLimits {
        transactions: 16,
        transaction_bytes: 4096,
        body_bytes: 65_536,
    };
    let batch = ApflTransferBatch::from_raw(&raw, limits)?;
    let batch = Arc::new(ApflTransferBatch::decode(&batch.encode()?, limits)?);
    for balance in [0, 10_000] {
        let checked = authenticate_source_batch(
            &mut session,
            CHAIN,
            BatchSource::Apfl(batch.clone()),
            auth_budget(),
            Duration::from_secs(10),
        )?;
        assert!(checked.transactions().iter().all(|tx| tx.is_apfl_view()));
        let (memory, root) = parent(&raw, balance, 0);
        let ctx = context(root);
        let expected_plan = body(&raw).bind(ctx)?;
        let actual_plan = NovTransferBody::prepare(checked, policy(), budget())?.bind(ctx)?;
        assert_same_plan(&expected_plan, &actual_plan);
        // Binding retains the same APFL structure; only explicit codec/test
        // projection produces original bytes, never a second live raw body.
        assert!(actual_plan
            .plan()
            .raw_transactions_if_materialized()
            .is_none());
        assert_eq!(actual_plan.plan().canonical_transactions_for_test(), raw);
        let expected_input = expected_plan.capture(&memory, capture_budget())?;
        let actual_input = actual_plan.capture(&memory, capture_budget())?;
        assert_eq!(
            expected_input.execution_proof_input()?,
            actual_input.execution_proof_input()?
        );
        let expected = expected_input.execute_for_proof()?;
        let actual = actual_input.execute(&mut session, Duration::from_secs(10))?;
        assert!(actual
            .effects()
            .plan()
            .raw_transactions_if_materialized()
            .is_none());
        assert_eq!(actual.observation().apfl_view_transactions, raw.len());
        assert_eq!(expected.observation().apfl_view_transactions, 0);
        assert_same_execution(&expected, &actual);
        assert!(actual
            .receipts()
            .iter()
            .any(|r| r.failure.is_some() || r.fee_failure.is_some()));
        if balance > 0 {
            assert!(actual
                .receipts()
                .iter()
                .any(|r| r.failure.is_none() && r.fee_failure.is_none()));
        }
    }
    // A bad signature and duplicate intent must reject the whole batch without
    // poisoning the resident owner; then the same owner accepts the good batch.
    let mut bad = raw.clone();
    *bad[0].last_mut().unwrap() ^= 1;
    for invalid in [bad, vec![raw[0].clone(), raw[0].clone()]] {
        let invalid = Arc::new(ApflTransferBatch::from_raw(&invalid, limits)?);
        assert!(authenticate_source_batch(
            &mut session,
            CHAIN,
            BatchSource::Apfl(invalid),
            auth_budget(),
            Duration::from_secs(10)
        )
        .is_err());
    }
    let checked = authenticate_source_batch(
        &mut session,
        CHAIN,
        BatchSource::Apfl(batch),
        auth_budget(),
        Duration::from_secs(10),
    )?;
    let (stale_memory, stale_root) = parent(&raw, 10_000, 1);
    assert!(NovTransferBody::prepare(checked, policy(), budget())?
        .bind(context(stale_root))?
        .capture(&stale_memory, capture_budget())
        .is_err());
    Ok(())
}

#[test]
#[ignore = "requires explicit NOVOVM_AOEM_TEST_LIBRARY and Vulkan; complete mixed-backend effects, not TPS"]
fn resident_integer_matches_cpu_complete_effects_and_global_fee_dependency_repair() -> Result<()> {
    use crate::native_pipeline::business::direct_nov_fee::{FeeAccounting, FeeFailureCode};
    use novovm_exec::resident::ComputeSession;
    use std::time::Duration;
    let library = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
            .context("explicit trusted NOVOVM_AOEM_TEST_LIBRARY required")?,
    );
    let mut session = ComputeSession::open(&library, 4)?;
    // One bounded candidate plan across all parents/batches. Dependent tails
    // execute inside AOEM; smaller candidates reuse the same physical shape.
    let mut resources = ResidentTransferResources::new(&library, 4, 7)?;
    let raw = vec![
        signed(21, 3),
        signed(22, 5),
        signed(23, 0),
        signed_with(21, 4, |tx| {
            tx.amount = u128::MAX;
            tx.to = vec![82; 20];
        }),
        signed_with(24, 0, |tx| tx.fee_policy.max_pay_amount = 1),
        signed_with(25, 0, |tx| {
            tx.amount = 0;
            tx.to = tx.from.clone();
        }),
        signed_with(26, 0, |tx| {
            tx.to = vec![81; 32];
            tx.amount = 0;
        }),
    ];
    for balance in [10_000, 0, u128::MAX, 10_000] {
        let (memory, root) = parent(&raw, balance, 0);
        let cpu = body(&raw)
            .bind(context(root))?
            .capture(&memory, capture_budget())?
            .execute(&mut session, Duration::from_secs(10))?;
        let gpu = body(&raw)
            .bind(context(root))?
            .capture(&memory, capture_budget())?
            .execute_with_integer_resources(
                &mut session,
                &mut resources,
                Duration::from_secs(10),
            )?;
        assert_same_execution(&cpu, &gpu);
        assert_eq!(gpu.observation().gpu_rows, raw.len());
        assert_eq!(gpu.observation().gpu_waves, 1);
        assert_eq!(gpu.observation().recomputed_transactions, 0);
        assert_eq!(cpu.observation().gpu_rows, 0);
        assert_eq!(cpu.observation().gpu_waves, 0);
        assert_eq!(gpu.observation().peak_callbacks, 0);
    }

    // Four dependent rows in ONE candidate: incoming funds, consecutive nonce,
    // business failure consuming nonce, then another spend. The node does not
    // receive any intermediate result to choose or submit these successors.
    let b =
        Sha256::digest(SigningKey::from_bytes(&[22; 32]).verifying_key().to_bytes())[12..].to_vec();
    let raw = vec![
        signed_with(21, 0, |tx| {
            tx.to = b.clone();
            tx.amount = 500;
        }),
        signed_with(22, 0, |tx| tx.amount = 1),
        signed_with(22, 1, |tx| tx.amount = u128::MAX),
        signed_with(22, 2, |tx| tx.amount = 1),
    ];
    let (mut memory, root) = parent(&raw, 10_000, 0);
    let update = stage_state_update(
        &memory,
        root,
        &[StateChange::Put {
            key: balance_key(&Account::try_from(b).unwrap()),
            value: 0u128.to_le_bytes().to_vec(),
        }],
    )?;
    let root = update.root();
    memory.0.extend(update.nodes().clone());
    let cpu = body(&raw)
        .bind(context(root))?
        .capture(&memory, capture_budget())?
        .execute(&mut session, Duration::from_secs(10))?;
    let gpu = body(&raw)
        .bind(context(root))?
        .capture(&memory, capture_budget())?
        .execute_with_integer_resources(&mut session, &mut resources, Duration::from_secs(10))?;
    assert_same_execution(&cpu, &gpu);
    assert_eq!(gpu.observation().gpu_waves, 1);
    assert_eq!(gpu.observation().gpu_rows, 4);
    assert_eq!(gpu.observation().recomputed_transactions, 0);
    assert_eq!(gpu.receipts()[2].delta.nonce_after, 2);
    assert_eq!(gpu.receipts()[3].delta.nonce_after, 3);

    let b =
        Sha256::digest(SigningKey::from_bytes(&[22; 32]).verifying_key().to_bytes())[12..].to_vec();
    let raw = vec![
        signed_with(21, 0, |tx| {
            tx.to = b.clone();
            tx.amount = 100;
        }),
        signed_with(22, 0, |tx| tx.amount = 1),
    ];
    let (mut memory, root) = parent(&raw, 1000, 0);
    let fees = FeeState {
        accounting: FeeAccounting {
            treasury_reserve_nov: Some(u128::MAX),
            ..FeeAccounting::default()
        },
        ..FeeState::default()
    };
    let mut changes = fee_record_changes(&policy(), &fees)?;
    changes.push(StateChange::Put {
        key: balance_key(&Account::try_from(b).unwrap()),
        value: 0u128.to_le_bytes().to_vec(),
    });
    let update = stage_state_update(&memory, root, &changes)?;
    let root = update.root();
    memory.0.extend(update.nodes().clone());
    let cpu = body(&raw)
        .bind(context(root))?
        .capture(&memory, capture_budget())?
        .execute(&mut session, Duration::from_secs(10))?;
    let gpu = body(&raw)
        .bind(context(root))?
        .capture(&memory, capture_budget())?
        .execute_with_integer_resources(&mut session, &mut resources, Duration::from_secs(10))?;
    assert_same_execution(&cpu, &gpu);
    assert_eq!(gpu.observation().components, 1);
    assert_eq!(gpu.observation().gpu_rows, 2);
    assert_eq!(gpu.observation().gpu_waves, 1);
    assert_eq!(gpu.observation().recomputed_transactions, 0);
    assert_eq!(
        gpu.receipts()[0].fee_failure.as_ref().unwrap().code,
        FeeFailureCode::AmountOverflow
    );
    assert_eq!(
        gpu.receipts()[1].fee_failure.as_ref().unwrap().code,
        FeeFailureCode::InsufficientUserBalance
    );
    for receipt in gpu.receipts() {
        assert_eq!(receipt.delta.nonce_after, 1);
        assert_eq!(receipt.delta.payer.before, receipt.delta.payer.after);
        assert_eq!(
            receipt.delta.recipient.before,
            receipt.delta.recipient.after
        );
        assert_eq!(receipt.delta.fee_funding_delta, 0);
        assert!(receipt.journal.is_none());
    }

    // Per-transaction integer rounding, not a split of aggregate charged fees.
    // Discriminating capacity counterexample: A's fee is 46, B's fee is 45.
    // With only 45 units of capacity A cannot credit B, but B CAN pay its own
    // fee. Its transfer fails only because A's speculative incoming funds did
    // not become effective. This cannot pass merely because both fees fail.
    let b =
        Sha256::digest(SigningKey::from_bytes(&[22; 32]).verifying_key().to_bytes())[12..].to_vec();
    let raw = vec![
        signed_with(21, 0, |tx| {
            tx.to = b.clone();
            tx.amount = 10_000;
        }),
        signed_with(22, 0, |tx| tx.amount = 1),
    ];
    for capacity in [45u128, 91] {
        let (mut memory, root) = parent(&raw, 100_000, 0);
        let initial = FeeState {
            accounting: FeeAccounting {
                treasury_reserve_nov: Some(u128::MAX - capacity),
                ..FeeAccounting::default()
            },
            ..FeeState::default()
        };
        let mut changes = fee_record_changes(&policy(), &initial)?;
        changes.push(StateChange::Put {
            key: balance_key(&Account::try_from(b.clone()).unwrap()),
            value: 45u128.to_le_bytes().to_vec(),
        });
        let update = stage_state_update(&memory, root, &changes)?;
        let root = update.root();
        memory.0.extend(update.nodes().clone());
        let cpu = body(&raw)
            .bind(context(root))?
            .capture(&memory, capture_budget())?
            .execute_for_proof()?;
        let gpu = body(&raw)
            .bind(context(root))?
            .capture(&memory, capture_budget())?
            .execute_with_integer_resources(
                &mut session,
                &mut resources,
                Duration::from_secs(10),
            )?;
        assert_same_execution(&cpu, &gpu);
        let a = &gpu.receipts()[0];
        let b = &gpu.receipts()[1];
        assert_eq!(a.quote.as_ref().unwrap().nov_amount, 46);
        assert_eq!(b.quote.as_ref().unwrap().nov_amount, 45);
        assert!(b.fee_failure.is_none());
        assert_eq!(b.delta.fee_funding_delta, 45);
        assert!(b.journal.is_some());
        assert_eq!((a.delta.nonce_after, b.delta.nonce_after), (1, 1));
        if capacity == 45 {
            assert_eq!(
                a.fee_failure.as_ref().unwrap().code,
                FeeFailureCode::AmountOverflow
            );
            assert_eq!(a.delta.recipient.after, 45);
            assert!(matches!(b.failure, Some(crate::native_pipeline::business::quoted_transfer::TransferFailure::Business(crate::native_pipeline::business::quoted_transfer::TransferError::InsufficientFunds { available: 45, required: 46 }))));
            assert_eq!(b.delta.payer.after, 0);
            assert_eq!(gpu.fees().accounting.settlements, 1);
            // Refused credit propagates inside the plan without node repair.
            assert_eq!(gpu.observation().recomputed_transactions, 0);
        } else {
            assert!(a.failure.is_none() && b.failure.is_none());
            assert_eq!(b.delta.payer.after, 9999);
            assert_eq!(gpu.fees().accounting.settlements, 2);
            assert_eq!(gpu.observation().recomputed_transactions, 0);
        }
    }

    // Per-transaction integer rounding, not a split of aggregate charged fees.
    let raw = vec![signed(21, 0), signed(22, 0)];
    let (memory, root) = parent(&raw, 1000, 0);
    let cpu = body(&raw)
        .bind(context(root))?
        .capture(&memory, capture_budget())?
        .execute_for_proof()?;
    let gpu = body(&raw)
        .bind(context(root))?
        .capture(&memory, capture_budget())?
        .execute_with_integer_resources(&mut session, &mut resources, Duration::from_secs(10))?;
    assert_same_execution(&cpu, &gpu);
    assert_eq!(
        (
            gpu.fees().accounting.reserve_bucket_nov,
            gpu.fees().accounting.fee_bucket_nov,
            gpu.fees().accounting.risk_buffer_nov
        ),
        (62, 18, 10)
    );
    Ok(())
}

#[test]
#[ignore = "requires trusted AOEM and Vulkan; full-plan windows/diagnostics parity"]
fn resident_complete_plan_windows_diagnostics_and_capacity_edges() -> Result<()> {
    use crate::native_pipeline::business::direct_nov_fee::{
        ClearingFailure, FeeFailure, FeeFailureCode,
    };
    use novovm_exec::resident::ComputeSession;
    use std::time::Duration;
    let library = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM library required")?,
    );
    let mut session = ComputeSession::open(&library, 4)?;
    let mut resources = ResidentTransferResources::new(&library, 4, 7)?;
    for case in 0..9 {
        let mut policy = policy();
        policy.resolution_source = "default_fallback_test".into();
        policy.settlement_paused = case == 0;
        policy.clearing_require_healthy_risk_buffer = true;
        policy.min_reserve_bucket_nov = 40;
        policy.min_fee_bucket_nov = 10;
        if case == 6 {
            policy.clearing_daily_nov_hard_limit = u128::MAX;
        }
        let raw = vec![
            signed_with(21, 0, |tx| {
                if case <= 2 {
                    tx.fee_policy.max_pay_amount = 1;
                }
            }),
            signed_with(21, 1, |tx| {
                if case == 2 {
                    tx.fee_policy.max_pay_amount = 1;
                }
            }),
        ];
        let (mut memory, root) = parent(&raw, if case == 1 { 0 } else { 1000 }, 0);
        let mut initial = FeeState::default();
        initial.accounting.daily_window_day = if case == 6 { 2 } else { 1 };
        initial.accounting.daily_nov_used = u128::MAX;
        if case == 3 {
            initial.accounting.settlements = u64::MAX;
        }
        if case == 4 {
            initial.accounting.reserve_bucket_nov = u128::MAX;
            initial.accounting.risk_buffer_nov = 1;
        }
        if case == 7 {
            initial.accounting.journal_next_seq = u64::MAX - 1;
        }
        if case == 8 {
            initial.accounting.settled_by_asset_nov = Some(u128::MAX - 45);
        }
        let d = &mut initial.diagnostics;
        d.quote_max_pay_exceeded = u64::MAX;
        d.settlement_policy_fallback = u64::MAX - 1;
        d.settlement_paused = u64::MAX;
        d.settlement_amount_overflow = u64::MAX;
        d.clearing_quote_expired = u64::MAX;
        d.clearing_insufficient_user_balance = u64::MAX;
        d.last_clearing_failure = Some(ClearingFailure {
            unix_ms: 17,
            failure: FeeFailure {
                code: FeeFailureCode::QuoteExpired,
                reason: "fee.clearing.quote_expired: historical".into(),
            },
        });
        let update = stage_state_update(&memory, root, &fee_record_changes(&policy, &initial)?)?;
        let root = update.root();
        memory.0.extend(update.nodes().clone());
        let mut ctx = context(root);
        ctx.effect_contract = effect_contract(&policy)?;
        let make = || {
            NovTransferBody::prepare(checked(&raw), policy.clone(), budget())?
                .bind(ctx)?
                .capture(&memory, capture_budget())
        };
        let cpu = make()?.execute_for_proof()?;
        let gpu = make()?.execute_with_integer_resources(
            &mut session,
            &mut resources,
            Duration::from_secs(10),
        )?;
        assert_same_execution(&cpu, &gpu);
        assert_eq!(gpu.observation().recomputed_transactions, 0, "case {case}");
        assert_eq!(gpu.observation().peak_callbacks, 0, "case {case}");
        assert_eq!(gpu.observation().gpu_waves, 1, "case {case}");
        assert_eq!(gpu.receipts()[1].delta.nonce_after, 2);
        if case == 2 {
            assert_eq!(gpu.fees().accounting.daily_window_day, 1);
        } else {
            assert_eq!(gpu.fees().accounting.daily_window_day, 2);
        }
    }
    Ok(())
}
