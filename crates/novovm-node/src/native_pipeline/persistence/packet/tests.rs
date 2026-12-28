//! Pure packet codec tests. The private fixture constructor is deliberately not
//! an AOEM execution claim; integration tests construct the public packet only
//! from a real ExecutedNovBatch.

use super::*;
use crate::native_pipeline::business::direct_nov_fee::FeeFailureCode;
use crate::native_pipeline::business::nov_transfer_batch::NovTransferReceipt;
use crate::native_pipeline::business::quoted_transfer::{
    Account, BalanceDelta, TransferDelta, TransferFailure,
};
use crate::native_pipeline::ingress::wire::{
    encode_transfer_v3, signing_message, FeePolicy, TransferV3,
};
use crate::native_pipeline::state::tree::{
    empty_root, stage_state_update, StateChange, StateNodeReader,
};
use ed25519_dalek::{Signer, SigningKey};

#[path = "uca_tests.rs"]
mod uca_tests;

#[cfg(feature = "iroh-transport")]
mod b2_reopen;

#[test]
fn packet_access_capacity_matches_tree_without_widening_other_limits() {
    let budget = PacketBudget::default();
    assert_eq!(budget.max_access_keys, MAX_BATCH_READ_KEYS);
    assert_eq!(budget.max_access_keys, 32_768);
    assert_eq!(budget.plan().access_keys, MAX_BATCH_READ_KEYS);
    assert_eq!(budget.max_transactions, 1024);
    assert_eq!(budget.max_bytes, 32 * 1024 * 1024);
    assert_eq!(budget.max_nodes, 65_536);
    assert_eq!(budget.max_value_bytes, 1024 * 1024);
    assert_eq!(budget.max_transaction_bytes, 1024 * 1024);
    assert_eq!(budget.max_receipt_bytes, 1024 * 1024);
}

struct Empty;
impl StateNodeReader for Empty {
    fn read_node(&self, _: &NodeHash) -> Result<Option<Vec<u8>>> {
        anyhow::bail!("an empty parent must not read live state")
    }
}

use crate::native_pipeline::ingress::batch::BatchSource;

// No stage, capture, persist or execution capability. Only the production
// content validators and the rejection path ever see these historical rows.
pub(super) struct HistoricalBody {
    pub(super) context: BatchContext,
    pub(super) source: BatchSource,
    pub(super) access: Vec<DeclaredAccess>,
}

impl ReceiptBody for HistoricalBody {
    fn context(&self) -> &BatchContext {
        &self.context
    }
    fn transaction_count(&self) -> usize {
        self.source.len()
    }
    fn declared_access(&self) -> &[DeclaredAccess] {
        &self.access
    }
    fn canonical_transaction(&self, index: usize) -> Result<std::borrow::Cow<'_, [u8]>> {
        use std::borrow::Cow;
        match &self.source {
            BatchSource::Raw(raw) => Ok(Cow::Borrowed(raw.get(index).context("row index")?)),
            BatchSource::Apfl(batch) => Ok(Cow::Owned(batch.canonical_raw(index)?)),
            BatchSource::Uca(batch) => Ok(Cow::Owned(batch.raw_transaction(index)?)),
        }
    }
}

impl HistoricalBody {
    fn encoded(&self) -> Vec<u8> {
        let mut out = Encoder::new(PacketBudget::default().max_bytes);
        encode_body(&mut out, self).unwrap();
        out.bytes
    }

    pub(super) fn assert_retired(&self, why: &str) {
        let raw = (0..self.transaction_count())
            .map(|i| self.canonical_transaction(i).unwrap().into_owned())
            .collect();
        let budget = PacketBudget::default();
        let hot = BatchPlan::new(self.context, raw, self.access.clone(), budget.plan());
        assert_eq!(
            hot.err()
                .expect("hot plan admitted retired ledger")
                .to_string(),
            why
        );
        let bytes = self.encoded();
        let cold = decode_plan(&mut Reader::new(&bytes), budget);
        assert_eq!(
            cold.err()
                .expect("cold plan admitted retired ledger")
                .to_string(),
            why
        );
    }
}

struct Fixture {
    plan: HistoricalBody,
    receipts: Vec<NovTransferReceipt>,
}

impl Fixture {
    fn historical(nonces: &[u64]) -> Self {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = key.verifying_key().to_bytes();
        let mut identity = Sha256::new();
        identity.update(b"novovm-native-auth-nonce-identity-v1");
        identity.update(9u64.to_be_bytes());
        identity.update(b"novovm-native-auth/ed25519-public-key/v2\0");
        identity.update(public);
        let identity: NodeHash = identity.finalize().into();
        let mut raw = Vec::new();
        let mut receipts = Vec::new();
        for (index, nonce) in nonces.iter().copied().enumerate() {
            // The same signer has distinct 20/32-byte balance accounts but one
            // nonce identity. The receipt decoder must preserve that relation.
            let from = if index % 2 == 0 {
                Sha256::digest(public)[12..].to_vec()
            } else {
                public.to_vec()
            };
            let mut tx = TransferV3 {
                chain_id: 9,
                from,
                to: vec![8; 20],
                asset: "NOV".into(),
                amount: 5,
                nonce,
                fee_policy: FeePolicy {
                    pay_asset: "NOV".into(),
                    max_pay_amount: 1,
                    slippage_bps: 0,
                },
                signature: Vec::new(),
            };
            let signature = key.sign(&signing_message(&tx).unwrap());
            tx.signature = [public.as_slice(), signature.to_bytes().as_slice()].concat();
            let hash = canonical_tx_hash(&tx).unwrap();
            let failure = FeeFailure {
                code: FeeFailureCode::MaxPayExceeded,
                reason: "fixture fee cap".into(),
            };
            receipts.push(NovTransferReceipt {
                tx_hash: hash,
                signer_identity: identity,
                delta: TransferDelta {
                    tx_hash: hash,
                    payer: BalanceDelta {
                        account: Account::try_from(tx.from.clone()).unwrap(),
                        before: 100,
                        after: 100,
                    },
                    recipient: BalanceDelta {
                        account: Account::try_from(tx.to.clone()).unwrap(),
                        before: 0,
                        after: 0,
                    },
                    nonce_identity: identity_hex(&identity),
                    nonce_before: nonce,
                    nonce_after: nonce.checked_add(1).unwrap(),
                    fee_funding_delta: 0,
                },
                failure: Some(TransferFailure::Fee(failure.reason.clone())),
                quote: None,
                fee_failure: Some(failure),
                journal: None,
                clear_clearing_candidates: false,
            });
            raw.push(encode_transfer_v3(&tx).unwrap());
        }
        let context = BatchContext {
            chain_id: 9,
            genesis_config_commitment: [1; 32],
            protocol_commitment: [2; 32],
            business_program: program_id(),
            semantic_version: SEMANTIC_VERSION,
            effect_contract: [3; 32],
            parent_block_hash: [0; 32],
            parent_height: 0,
            parent_state_root: empty_root(),
            parent_receipt_root: [4; 32],
            parent_state_version: 0,
            receipt_codec: receipt_codec(),
            height: 1,
            slot: 3,
            timestamp_unix_ms: 1234,
        };
        let plan = HistoricalBody {
            context,
            source: BatchSource::Raw(raw),
            access: vec![DeclaredAccess {
                key: b"declared".to_vec(),
                may_put: true,
                may_delete: true,
            }],
        };
        Self { plan, receipts }
    }

    fn projections(&self) -> Result<Vec<ReceiptProjection>> {
        let receipts: Vec<_> = self
            .receipts
            .iter()
            .map(|r| postcard::to_allocvec(r).unwrap())
            .collect();
        let mut projections = Vec::new();
        validate_receipts(
            &self.plan,
            &receipts,
            PacketBudget::default(),
            Some(&mut projections),
        )?;
        Ok(projections)
    }
}

// Use the admitted application profile for all positive storage checks.
// Multiple distinct device grants exercise real document chunking.
struct ApplicationFixture {
    plan: BatchPlan,
    root: NodeHash,
    nodes: BTreeMap<NodeHash, Vec<u8>>,
    receipts: Vec<Vec<u8>>,
}

impl ApplicationFixture {
    fn new(count: u8, leaves: u32) -> Self {
        let changes: Vec<_> = (0..leaves)
            .map(|n| StateChange::Put {
                key: n.to_be_bytes().to_vec(),
                value: vec![3; 32],
            })
            .collect();
        let staged = stage_state_update(&Empty, empty_root(), &changes).unwrap();
        let mut raw = Vec::new();
        let mut access = BTreeMap::new();
        let mut receipts = Vec::new();
        for device in 1..=count {
            let grant = super::native_v4::application_fixture_for(device).unwrap();
            raw.extend(grant.plan.canonical_transactions_for_test());
            for item in grant.plan.declared_access() {
                access
                    .entry(item.key.clone())
                    .or_insert_with(|| item.clone());
            }
            receipts.extend(grant.receipts);
        }
        let context = *super::native_v4::application_fixture()
            .unwrap()
            .plan
            .context();
        let plan = BatchPlan::new(
            context,
            raw,
            access.into_values().collect(),
            PacketBudget::default().plan(),
        )
        .unwrap();
        Self {
            plan,
            root: staged.root(),
            nodes: staged.nodes().clone(),
            receipts,
        }
    }

    fn packet(&self, budget: PacketBudget) -> Result<PreparedCandidate> {
        let receipt = receipt_hash(self.plan.context().receipt_codec, &self.receipts);
        prepare(
            &self.plan,
            self.root,
            &self.receipts,
            &self.nodes,
            receipt,
            statement_hash(self.plan.commitment(), self.root, receipt),
            budget,
        )
    }
}

fn load(
    packet: &PreparedCandidate,
    records: &BTreeMap<Vec<u8>, Vec<u8>>,
    budget: PacketBudget,
) -> Result<Option<StoredCandidate>> {
    StoredCandidate::load(packet.candidate_id(), budget, |keys| {
        assert!(keys.len() <= READ_BATCH_KEYS);
        Ok(keys.iter().map(|key| records.get(key).cloned()).collect())
    })
}

fn document(packet: &PreparedCandidate) -> Vec<u8> {
    let marker = Marker::decode(
        &packet.records[&marker_key(packet.candidate_id())],
        packet.candidate_id(),
        PacketBudget::default(),
    )
    .unwrap();
    (0..marker.chunks)
        .flat_map(|index| packet.records[&document_key(packet.candidate_id(), index)].clone())
        .collect()
}

#[test]
fn exact_packet_roundtrip_keeps_body_access_receipts_nodes_and_all_commitments() {
    let fixture = ApplicationFixture::new(3, 3);
    let packet = fixture.packet(PacketBudget::default()).unwrap();
    let stored = load(&packet, packet.records(), PacketBudget::default())
        .unwrap()
        .unwrap();
    assert!(packet.matches(&stored));
    assert!(packet.receipt_projection().is_empty());
    assert!(packet.nonce_projection().is_empty());
    let rows = packet.application_projection().unwrap();
    assert_eq!(rows.len(), fixture.receipts.len());
    for (index, bytes) in fixture.receipts.iter().enumerate() {
        assert_eq!(
            rows[index].receipt,
            stored.application_receipt(index).unwrap()
        );
        #[cfg(feature = "consensus-qualification")]
        assert_eq!(
            rows[index].raw_hash,
            NodeHash::from(Sha256::digest(&stored.raw_transactions()[index]))
        );
        assert_eq!(
            stored.application_receipt(index).unwrap().encode().unwrap(),
            *bytes
        );
    }
    let projection_bytes = packet.receipt_projection.capacity()
        * std::mem::size_of::<ReceiptProjection>()
        + rows.capacity() * std::mem::size_of::<ApplicationReceiptProjection>()
        + std::mem::size_of_val(rows.as_ref())
        + 2 * std::mem::size_of::<usize>()
        + packet.nonce_projection.len() * 96
        + std::mem::size_of::<BTreeMap<NodeHash, u64>>()
        + 2 * std::mem::size_of::<usize>();
    assert_eq!(
        packet.retained_bytes(),
        packet.record_bytes() + projection_bytes
    );
    assert!(packet.retained_bytes() <= packet.record_bytes() * 2);
    assert_eq!(stored.record_bytes(), packet.record_bytes());
    assert_eq!(stored.context(), fixture.plan.context());
    assert_eq!(
        stored.raw_transactions(),
        fixture.plan.canonical_transactions_for_test()
    );
    let access = |items: &[DeclaredAccess]| {
        items
            .iter()
            .map(|item| (item.key.clone(), item.may_put, item.may_delete))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        access(stored.declared_access()),
        access(fixture.plan.declared_access())
    );
    assert_eq!(stored.nodes(), &fixture.nodes);
    assert_eq!(stored.state_root(), fixture.root);
    assert_eq!(stored.parent_state_root(), empty_root());
    assert_eq!(stored.plan_commitment(), fixture.plan.commitment());
    assert_eq!(
        stored.receipt_batch_commitment(),
        packet.receipt_batch_commitment()
    );
    assert_eq!(stored.statement_commitment(), packet.statement_commitment());
    assert_eq!(stored.receipt_bytes(), fixture.receipts);
    let repeated = fixture
        .packet(PacketBudget {
            max_bytes: 64 * 1024 * 1024,
            ..PacketBudget::default()
        })
        .unwrap();
    assert_eq!(packet.records(), repeated.records());
}

#[test]
fn immutable_nonce_projection_keeps_last_actual_receipt_and_one_allocation() {
    let fixture = Fixture::historical(&[4, 5, 6]);
    let rows = fixture.projections().unwrap();
    assert_eq!(rows.len(), fixture.receipts.len());
    let subject = fixture.receipts[0].signer_identity;
    let nonces = last_nonces(&rows);
    assert_eq!(nonces.len(), 1);
    assert!(rows.iter().all(|row| !row.success));
    let retained = Arc::clone(&nonces);
    for _ in 0..64 {
        assert!(Arc::ptr_eq(&retained, &nonces));
        assert_eq!(retained.get(&subject), Some(&7));
    }
    let other = last_nonces(&Fixture::historical(&[7]).projections().unwrap());
    assert!(!Arc::ptr_eq(&retained, &other));
    assert_eq!(other.get(&subject), Some(&8));
    assert_eq!(retained.get(&subject), Some(&7));
}

#[test]
fn receipt_projection_codec_preserves_u128_and_distinct_failure_conditions() {
    // Codec-only mirror test, not construction of an executed capability.
    let mut fixture = Fixture::historical(&[4]);
    let receipt = &mut fixture.receipts[0];
    receipt.delta.fee_funding_delta = u128::MAX;
    let bytes = postcard::to_allocvec(receipt).unwrap();
    let rejected = ReceiptProjection::decode(&bytes).unwrap();
    assert_eq!(rejected.charged_fee, u128::MAX);
    assert!(!rejected.success);
    receipt.fee_failure = None;
    assert!(
        !ReceiptProjection::decode(&postcard::to_allocvec(receipt).unwrap())
            .unwrap()
            .success
    );
    receipt.failure = None;
    assert!(
        ReceiptProjection::decode(&postcard::to_allocvec(receipt).unwrap())
            .unwrap()
            .success
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(ReceiptProjection::decode(&trailing).is_err());
    assert!(ReceiptProjection::decode(&bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn structured_apfl_rows_match_raw_archive_and_cannot_reenter_hot_or_cold_plans() {
    use crate::native_pipeline::ingress::apfl::{ApflLimits, ApflTransferBatch};
    let budget = PacketBudget::default();
    let mut fixture = Fixture::historical(&[4, 5, 6]);
    let why = "retired NOV transfer program or receipt codec";
    fixture.plan.assert_retired(why);
    let expected = fixture.plan.encoded();
    let projections = fixture.projections().unwrap();
    let BatchSource::Raw(raw) = &fixture.plan.source else {
        unreachable!()
    };
    let mut limits = ApflLimits {
        transactions: budget.max_transactions,
        transaction_bytes: raw.iter().map(Vec::len).max().unwrap(),
        body_bytes: budget.max_bytes,
    };
    let batch = Arc::new(ApflTransferBatch::from_raw(raw, limits).unwrap());
    limits.transaction_bytes -= 1;
    assert!(ApflTransferBatch::from_raw(raw, limits).is_err());
    fixture.plan.source = BatchSource::Apfl(Arc::clone(&batch));
    assert_eq!(fixture.plan.encoded(), expected);
    assert_eq!(fixture.projections().unwrap(), projections);
    fixture.plan.assert_retired(why);
    assert_eq!(Arc::strong_count(&batch), 2);
    let hot = BatchPlan::from_source(
        fixture.plan.context,
        BatchSource::Apfl(batch),
        fixture.plan.access,
        budget.plan(),
    );
    assert_eq!(hot.err().unwrap().to_string(), why);
}

#[test]
fn marker_absence_is_not_completion_but_completed_missing_records_never_repair() {
    let packet = ApplicationFixture::new(1, 2)
        .packet(PacketBudget::default())
        .unwrap();
    let mut records = packet.records.clone();
    records.remove(&marker_key(packet.candidate_id()));
    assert!(load(&packet, &records, PacketBudget::default())
        .unwrap()
        .is_none());
    for key in packet.records.keys().filter(|key| key[0] != b'c') {
        let mut missing = packet.records.clone();
        missing.remove(key);
        let before = missing.clone();
        assert!(load(&packet, &missing, PacketBudget::default()).is_err());
        assert_eq!(missing, before);
    }
}

#[test]
fn altered_marker_document_and_node_or_hidden_tail_are_rejected() {
    let packet = ApplicationFixture::new(1, 2)
        .packet(PacketBudget::default())
        .unwrap();
    for key in packet.records.keys() {
        let mut records = packet.records.clone();
        records.get_mut(key).unwrap()[0] ^= 1;
        assert!(load(&packet, &records, PacketBudget::default()).is_err());
    }
    let mut records = packet.records.clone();
    records
        .get_mut(&marker_key(packet.candidate_id()))
        .unwrap()
        .push(0);
    assert!(load(&packet, &records, PacketBudget::default()).is_err());
    let header = Marker::decode(
        &packet.records[&marker_key(packet.candidate_id())],
        packet.candidate_id(),
        PacketBudget::default(),
    )
    .unwrap();
    let mut records = packet.records.clone();
    records.insert(document_key(packet.candidate_id(), header.chunks), vec![1]);
    assert!(load(&packet, &records, PacketBudget::default()).is_err());
    assert!(
        StoredCandidate::load([9; 32], PacketBudget::default(), |keys| Ok(keys
            .iter()
            .map(|_| Some(packet.records[&marker_key(packet.candidate_id())].clone()))
            .collect()))
        .is_err()
    );
}

#[test]
fn reads_are_bounded_and_response_count_errors_never_become_absence() {
    let packet = ApplicationFixture::new(16, 80)
        .packet(PacketBudget::default())
        .unwrap();
    let mut lengths = Vec::new();
    let stored = StoredCandidate::load(packet.candidate_id(), PacketBudget::default(), |keys| {
        lengths.push(keys.len());
        Ok(keys
            .iter()
            .map(|key| packet.records.get(key).cloned())
            .collect())
    })
    .unwrap()
    .unwrap();
    assert!(packet.matches(&stored));
    assert!(lengths.contains(&64));
    assert!(lengths.iter().all(|count| *count <= 64));
    assert!(packet.records.keys().filter(|key| key[0] == b'd').count() >= 2);
    for response in [vec![], vec![None, None]] {
        assert!(
            StoredCandidate::load(packet.candidate_id(), PacketBudget::default(), |_| Ok(
                response.clone()
            ))
            .is_err()
        );
    }
    assert!(StoredCandidate::load(
        packet.candidate_id(),
        PacketBudget::default(),
        |_| anyhow::bail!("read failure")
    )
    .is_err());
}

#[test]
fn each_resource_boundary_is_measured_once_and_rechecked_at_store_admission() {
    let fixture = ApplicationFixture::new(2, 2);
    let packet = fixture.packet(PacketBudget::default()).unwrap();
    let r = &packet.resources;
    let exact = PacketBudget {
        max_bytes: r.total_bytes,
        max_value_bytes: r.max_value_bytes,
        max_nodes: r.nodes,
        max_transactions: r.transactions,
        max_transaction_bytes: r.max_transaction_bytes,
        max_access_keys: r.access_keys,
        max_receipt_bytes: r.max_receipt_bytes,
    };
    assert_eq!(
        packet.record_bytes(),
        packet
            .records
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum::<usize>()
    );
    packet.validate_budget(exact).unwrap();
    fixture.packet(exact).unwrap();
    load(&packet, &packet.records, exact).unwrap().unwrap();
    let mut rejected = Vec::new();
    let mut budget = exact;
    budget.max_bytes -= 1;
    rejected.push(budget);
    let mut budget = exact;
    budget.max_value_bytes -= 1;
    rejected.push(budget);
    let mut budget = exact;
    budget.max_nodes -= 1;
    rejected.push(budget);
    let mut budget = exact;
    budget.max_transactions -= 1;
    rejected.push(budget);
    let mut budget = exact;
    budget.max_transaction_bytes -= 1;
    rejected.push(budget);
    let mut budget = exact;
    budget.max_access_keys -= 1;
    rejected.push(budget);
    let mut budget = exact;
    budget.max_receipt_bytes -= 1;
    rejected.push(budget);
    for budget in rejected {
        assert!(packet.validate_budget(budget).is_err());
        assert!(fixture.packet(budget).is_err());
        assert!(load(&packet, &packet.records, budget).is_err());
    }
}

#[test]
fn malformed_counts_and_lengths_fail_before_allocating_declared_content() {
    let budget = PacketBudget::default();
    let bytes = u64::MAX.to_be_bytes();
    assert!(Reader::new(&bytes).count(usize::MAX, 1).is_err());
    assert!(Reader::new(&bytes).frame(usize::MAX).is_err());
    assert!(Reader::new(&0u64.to_be_bytes()).frame(10).is_err());
    let packet = ApplicationFixture::new(1, 1).packet(budget).unwrap();
    let mut bytes = document(&packet);
    // Full fixed context occupies 308 bytes after magic + candidate id.
    bytes[348..356].copy_from_slice(&u64::MAX.to_be_bytes());
    assert!(decode_document(&bytes, packet.candidate_id(), budget).is_err());
    let mut bytes = document(&packet);
    bytes.push(0);
    assert!(decode_document(&bytes, packet.candidate_id(), budget).is_err());
    let original = document(&packet);
    for end in [0, 7, 39, 348, original.len() - 1] {
        assert!(decode_document(&original[..end], packet.candidate_id(), budget).is_err());
    }
}

#[test]
fn independently_changed_context_body_or_commitments_are_rejected() {
    let packet = ApplicationFixture::new(1, 1)
        .packet(PacketBudget::default())
        .unwrap();
    let original = document(&packet);
    for offset in [
        8, 40, 48, 80, 112, 144, 148, 180, 212, 220, 252, 284, 292, 324, 332, 340,
    ] {
        let mut bytes = original.clone();
        bytes[offset] ^= 1;
        assert!(
            decode_document(&bytes, packet.candidate_id(), PacketBudget::default()).is_err(),
            "offset {offset}"
        );
    }
    let mut reader = Reader::new(&original[40..]);
    decode_plan(&mut reader, PacketBudget::default()).unwrap();
    let suffix = original.len() - reader.remaining.len();
    for offset in [suffix, suffix + 32, suffix + 64] {
        let mut bytes = original.clone();
        bytes[offset] ^= 1;
        assert!(decode_document(&bytes, packet.candidate_id(), PacketBudget::default()).is_err());
    }
}

#[test]
fn receipt_hash_accounts_signer_nonce_fee_and_journal_relations_are_checked() {
    for field in 0..11 {
        let mut fixture = Fixture::historical(&[3, 4]);
        let r = &mut fixture.receipts[0];
        match field {
            0 => r.tx_hash[0] ^= 1,
            1 => r.delta.tx_hash[0] ^= 1,
            2 => r.signer_identity[0] ^= 1,
            3 => r.delta.nonce_identity.push('a'),
            4 => r.delta.nonce_before += 1,
            5 => r.delta.nonce_after += 1,
            6 => r.delta.payer.account = [9; 20].into(),
            7 => r.delta.recipient.account = [9; 32].into(),
            8 => r.delta.fee_funding_delta = 1,
            9 => r.fee_failure = None,
            10 => r.clear_clearing_candidates = true,
            _ => unreachable!(),
        }
        assert!(fixture.projections().is_err(), "field {field}");
    }
    // Individually plausible receipt transitions cannot hide a skipped shared
    // signer nonce merely by using its other balance-account representation.
    assert!(Fixture::historical(&[3, 5]).projections().is_err());
}

#[test]
fn receipt_codec_refuses_trailing_bytes_and_unknown_variants() {
    let fixture = Fixture::historical(&[0]);
    let mut receipt = postcard::to_allocvec(&fixture.receipts[0]).unwrap();
    receipt.push(0);
    assert!(validate_receipts(&fixture.plan, &[receipt], PacketBudget::default(), None).is_err());
    assert!(validate_receipts(
        &fixture.plan,
        &[vec![255; 128]],
        PacketBudget::default(),
        None
    )
    .is_err());
}

#[test]
fn manifest_order_and_content_hash_are_not_accepted_on_trust() {
    let mut fixture = ApplicationFixture::new(1, 2);
    let hash = *fixture.nodes.keys().next().unwrap();
    fixture.nodes.get_mut(&hash).unwrap()[0] ^= 1;
    assert!(fixture.packet(PacketBudget::default()).is_err());
    let packet = ApplicationFixture::new(1, 2)
        .packet(PacketBudget::default())
        .unwrap();
    let mut bytes = document(&packet);
    let mut reader = Reader::new(&bytes[40..]);
    decode_plan(&mut reader, PacketBudget::default()).unwrap();
    let manifest = bytes.len() - reader.remaining.len() + 96 + 8;
    let first = bytes[manifest..manifest + 32].to_vec();
    bytes[manifest + 32..manifest + 64].copy_from_slice(&first);
    assert!(decode_document(&bytes, packet.candidate_id(), PacketBudget::default()).is_err());
}
