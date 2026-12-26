use super::*;
use crate::native_pipeline::execution::plan::BatchContext;

fn context() -> BatchContext {
    BatchContext {
        chain_id: 71,
        genesis_config_commitment: [1; 32],
        protocol_commitment: [4; 32],
        height: 1,
        slot: 1,
        timestamp_unix_ms: 1,
        parent_height: 0,
        parent_block_hash: [0; 32],
        parent_state_root: [2; 32],
        parent_receipt_root: [0; 32],
        parent_state_version: 0,
        business_program: uca_application::application_program_id_v1(),
        receipt_codec: uca_application::application_receipt_codec_v1(),
        semantic_version: uca_application::APPLICATION_SEMANTIC_VERSION_V1,
        effect_contract: [3; 32],
    }
}

#[test]
fn application_dispatch_requires_all_three_native_v4_pins() {
    let original = context();
    assert!(is_application_context(&original));
    let mut changed = original;
    changed.business_program[0] ^= 1;
    assert!(!is_application_context(&changed));
    changed = original;
    changed.semantic_version = 3;
    assert!(!is_application_context(&changed));
    changed = original;
    changed.receipt_codec[0] ^= 1;
    assert!(!is_application_context(&changed));
}

#[test]
fn nuap_dispatch_never_relabels_legacy_or_nuas_bytes() {
    for raw in [b"NUAP\x01\x41".to_vec(), b"NUAPbad".to_vec()] {
        assert!(
            matches!(raw_input(false, raw.clone()), AdmissionInput::Raw(bytes) if bytes == raw)
        );
        assert!(
            matches!(raw_input(true, raw.clone()), AdmissionInput::Application(bytes) if bytes == raw)
        );
    }
    for raw in [b"NUAS".to_vec(), b"NUA".to_vec(), Vec::new()] {
        assert!(matches!(raw_input(true, raw.clone()), AdmissionInput::Raw(bytes) if bytes == raw));
    }
}

#[test]
fn application_retention_uses_same_capacity_and_metadata_limit() -> Result<()> {
    let mut raw = Vec::with_capacity(8192);
    raw.extend_from_slice(b"NUAPbad");
    let input = AdmissionInput::Application(raw);
    let bytes = crate::native_pipeline::ingress::batch::admission_retained_bytes(
        std::slice::from_ref(&input),
    )?;
    let mut retention = PoolRetention::default();
    assert!(retention.reserve(&input, 128, bytes + 127).is_err());
    assert_eq!(retention.bytes, 0);
    retention.reserve(&input, 128, bytes + 128)?;
    assert_eq!(retention.bytes, bytes + 128);
    retention.release(&input, 128);
    assert_eq!(retention.bytes, 0);
    assert!(retention.owners.is_empty());
    Ok(())
}

#[test]
fn application_revision_cannot_become_asset_nonce_credit() {
    let hash = [1; 32];
    let grant_id = [2; 32];
    let pending = BTreeMap::from([(
        hash,
        Pending {
            input: AdmissionInput::Application(b"NUAPbad".to_vec()),
            admitted: None,
            canonical_len: 7,
            position: PendingPosition::Application(ApplicationPosition {
                checked_parent: [0; 32],
                additional_grant_ids: [None; 3],
                grant_id,
                expected_revision: 9,
            }),
            gossip_missing: 0,
        },
    )]);
    assert_eq!(pending[&hash].asset_position(), None);
    let (selected, full, _) = super::super::select_pending_batch_with_budget(
        &VecDeque::from([hash]),
        &pending,
        &BTreeMap::from([(grant_id, 9)]),
        BTreeMap::from([(grant_id, 9)]),
        1,
    );
    assert!(selected.is_empty());
    assert!(!full);
}

#[test]
fn future_asset_nonce_cannot_block_bounded_application_revoke_window() {
    // Selection-only shapes, not fabricated signature facts or authorizations.
    let asset = [1; 32];
    let revoke = [2; 32];
    let other_application = [3; 32];
    let signer = [4; 32];
    let order = VecDeque::from([asset, revoke, other_application]);
    let mut pending = BTreeMap::new();
    pending.insert(
        asset,
        Pending {
            input: AdmissionInput::Raw(vec![0; 8]),
            admitted: None,
            canonical_len: 8,
            position: PendingPosition::Asset { signer, nonce: 77 },
            gossip_missing: 0,
        },
    );
    for (hash, revision) in [(revoke, 1), (other_application, 8)] {
        pending.insert(
            hash,
            Pending {
                input: AdmissionInput::Application(b"NUAPbad".to_vec()),
                admitted: None,
                canonical_len: 7,
                position: PendingPosition::Application(ApplicationPosition {
                    checked_parent: [0; 32],
                    additional_grant_ids: [None; 3],
                    grant_id: hash,
                    expected_revision: revision,
                }),
                gossip_missing: 0,
            },
        );
    }
    let known = BTreeMap::from([(signer, 0)]);
    let (asset_window, no_ready) = super::super::asset_nonce_selection_window(
        &order,
        &pending,
        &known,
        &BTreeMap::new(),
        0,
        3,
    );
    assert!(no_ready);
    assert_eq!(asset_window, VecDeque::from([asset]));
    assert_eq!(
        selection_window(&order, &pending, 3, ACCESS_KEYS_PER_ROW),
        VecDeque::from([revoke])
    );
    assert_eq!(
        selection_window(&order, &pending, 1, 1024),
        VecDeque::from([revoke])
    );
    assert_eq!(
        selection_window(&order, &pending, 3, 1024),
        VecDeque::from([revoke, other_application])
    );
    assert_eq!(pending.len(), 3);
    assert_eq!(order.front(), Some(&asset));
    assert_eq!(known[&signer], 0);
}

#[test]
fn application_selection_access_bound_matches_original_grant_compiler() -> Result<()> {
    let access = ApplicationGrantAccessV1::new(
        novovm_protocol::uca_application::ApplicationGrantSelectorV1 {
            chain_id: 71,
            genesis: [1; 32],
            identity: novovm_protocol::native_query::UcaIdentityIdV1::new("uca:alice")
                .map_err(anyhow::Error::msg)?,
            application: [2; 32],
            service: [3; 32],
            device: [4; 32],
        },
    )?;
    assert_eq!(access.declarations().len(), ACCESS_KEYS_PER_ROW);
    Ok(())
}

#[test]
fn nuap_successor_hint_advances_only_across_disjoint_single_grant_receipts() {
    use novovm_protocol::uca_application::ApplicationGrantReceiptV1;
    let row = |id: u8, revoked| ApplicationReceiptProjection {
        receipt: ApplicationGrantReceiptV1 {
            command_id: [id + 1; 32],
            grant_id: [id; 32],
            issuer_key_ref: [21; 32],
            previous_revision: 1,
            revision: 2,
            revoked,
            not_before_height: 4,
            expires_at_height: 31,
        },
        #[cfg(feature = "consensus-qualification")]
        raw_hash: [22; 32],
    };
    assert!(single_grant_writes(&[]).is_none());
    assert!(single_grant_writes(&[row(1, false), row(2, true)]).is_none());
    assert!(single_grant_writes(&[row(1, false), row(1, false)]).is_none());
    let writes = single_grant_writes(&[row(1, false), row(2, false)]).unwrap();
    let mut key = ApplicationPosition {
        grant_id: [5; 32],
        additional_grant_ids: [None; 3],
        expected_revision: 1,
        checked_parent: [7; 32],
    };
    let mut conflict = key;
    conflict.grant_id = [2; 32];
    let mut compound = key;
    compound.additional_grant_ids[1] = Some([6; 32]);
    for bad in [&mut conflict, &mut compound] {
        bad.advance_unchanged([7; 32], [8; 32], &writes);
        assert_eq!(bad.checked_parent, [7; 32]);
    }
    key.advance_unchanged([8; 32], [9; 32], &writes);
    assert_eq!(key.checked_parent, [7; 32]);
    key.advance_unchanged([7; 32], [8; 32], &writes);
    key.advance_unchanged([8; 32], [9; 32], &writes);
    assert_eq!(key.checked_parent, [9; 32]);
    assert_eq!(key.expected_revision, 1);
}

#[test]
fn nuap_successor_hint_requires_current_intake_disjoint_grants_and_live_window() -> Result<()> {
    use novovm_protocol::uca_application::{ApplicationGrantIntentV1, ApplicationGrantSelectorV1};
    let selector = ApplicationGrantSelectorV1 {
        chain_id: 71,
        genesis: [1; 32],
        identity: novovm_protocol::native_query::UcaIdentityIdV1::new("uca:alice")
            .map_err(anyhow::Error::msg)?,
        application: [2; 32],
        service: [3; 32],
        device: [4; 32],
    };
    let parent = [9; 32];
    let position = ApplicationPosition {
        grant_id: selector.grant_id()?,
        additional_grant_ids: [None; 3],
        expected_revision: 0,
        checked_parent: parent,
    };
    let mut other = selector.clone();
    other.device = [8; 32];
    let writes = BTreeSet::from([other.grant_id()?]);
    let mut child = ApplicationGrantIntentV1 {
        selector,
        issuer_key_ref: [5; 32],
        expected_revision: 0,
        valid_from_height: 7,
        valid_until_height: 11,
        action: ApplicationGrantActionV1::Authorize {
            not_before_height: 7,
            expires_at_height: 10,
        },
    };
    assert!(position.independent_authorization(parent, 9, &child, &BTreeSet::new()));
    assert!(position.independent_authorization(parent, 9, &child, &writes));
    assert!(!position.independent_authorization([0; 32], 9, &child, &writes));
    for height in [6, 10, 11] {
        assert!(!position.independent_authorization(parent, height, &child, &writes));
    }
    assert!(!position.independent_authorization(
        parent,
        9,
        &child,
        &BTreeSet::from([position.grant_id]),
    ));
    let mut compound = position;
    compound.additional_grant_ids[0] = Some([6; 32]);
    assert!(!compound.independent_authorization(parent, 9, &child, &writes));
    child.expected_revision = 1;
    assert!(!position.independent_authorization(parent, 9, &child, &writes));
    child.expected_revision = 0;
    child.action = ApplicationGrantActionV1::Revoke;
    assert!(!position.independent_authorization(parent, 9, &child, &writes));
    Ok(())
}

#[test]
fn nuap_nonce_scan_skips_only_pure_application_pool_without_asset_work() {
    assert!(skip_nonce_selection(4096, 4096, false, false));
    assert!(!skip_nonce_selection(4096, 4095, false, false));
    assert!(!skip_nonce_selection(4096, 0, false, false));
    assert!(!skip_nonce_selection(0, 0, false, false));
    assert!(!skip_nonce_selection(4096, 4096, true, false));
    assert!(!skip_nonce_selection(4096, 4096, false, true));
}
