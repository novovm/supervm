use super::*;
use crate::native_pipeline::business::native_business::Captured;
use crate::native_pipeline::business::uca_registration::origin_batch::row_declarations;
use novovm_protocol::uca_number::UcaOriginV1;

impl IsolatedParent {
    fn stage_origins(
        &self,
        owner: &AoemExecFacade,
        raws: Vec<Vec<u8>>,
    ) -> Result<ExecutedRegistration> {
        self.stage_origin_rules(owner, raws, false)
    }

    fn stage_origin_rules(
        &self,
        owner: &AoemExecFacade,
        raws: Vec<Vec<u8>>,
        first_enrollment: bool,
    ) -> Result<ExecutedRegistration> {
        let policy = test_fee_policy();
        let mut context = BatchContext {
            chain_id: CHAIN,
            genesis_config_commitment: GENESIS,
            protocol_commitment: [4; 32],
            business_program: origin_program_id(),
            semantic_version: ORIGIN_REGISTRATION_SEMANTIC_VERSION,
            effect_contract: origin_effect_contract(&policy)?,
            parent_block_hash: [5; 32],
            parent_height: self.height,
            parent_state_root: self.root,
            parent_receipt_root: [6; 32],
            parent_state_version: self.height,
            receipt_codec: origin_receipt_codec(),
            height: self.height + 1,
            slot: self.height + 1,
            timestamp_unix_ms: 20 + self.height,
        };
        let mut row_keys = ORIGIN_REGISTRATION_ROW_KEYS;
        if first_enrollment {
            context.business_program = first_enrollment_program_id();
            context.semantic_version = FIRST_ENROLLMENT_SEMANTIC_VERSION;
            context.effect_contract = first_enrollment_effect_contract(&policy)?;
            context.receipt_codec = first_enrollment_receipt_codec();
            row_keys = origin_batch::FIRST_ENROLLMENT_ROW_KEYS;
        }
        let rows = raws.len();
        let budget = PlanBudget {
            transactions: 4,
            transaction_bytes: 8192,
            body_bytes: 32768,
            access_keys: 4 * row_keys,
        };
        let plan = RegistrationPlan::prepare_batch(raws, context, &policy, budget, owner, None)?;
        assert_eq!(plan.plan().declared_access().len(), rows * row_keys);
        let mut capture = plan.begin_capture(CaptureBudget {
            keys: budget.access_keys,
            nodes: 8192,
            bytes: 8 * 1024 * 1024,
        })?;
        loop {
            match capture.advance(256)? {
                CaptureStep::Complete => break,
                CaptureStep::More => (),
                CaptureStep::NeedRead => {
                    let hashes = capture.next_request()?.unwrap();
                    capture.accept(
                        hashes
                            .iter()
                            .map(|hash| self.read_node(hash))
                            .collect::<Result<_>>()?,
                    )?;
                }
            }
        }
        let Captured::OriginRegistration(input) = capture.finish()? else {
            anyhow::bail!("wrong capture type for V8")
        };
        input.execute()
    }

    fn execute_origins(
        &mut self,
        owner: &AoemExecFacade,
        raws: Vec<Vec<u8>>,
    ) -> Result<Vec<UcaOriginV1>> {
        let rows = raws.len();
        let executed = self.stage_origins(owner, raws)?;
        let nodes = executed.effects.update().nodes().clone();
        let packet =
            PreparedCandidate::from_registration_executed(executed, PacketBudget::default())?;
        let stored =
            StoredCandidate::load(packet.candidate_id(), PacketBudget::default(), |keys| {
                Ok(keys
                    .iter()
                    .map(|key| packet.records().get(key).cloned())
                    .collect())
            })?
            .unwrap();
        assert!(packet.matches(&stored));
        let mut origins = Vec::new();
        for receipt in stored.receipt_bytes() {
            assert_eq!(&receipt[..5], b"NUIE\x03");
            origins.push(UcaOriginV1::from_bytes(&receipt[37..])?);
        }
        assert_eq!(origins.len(), rows);
        self.nodes.extend(nodes);
        self.root = packet.state_root();
        self.height += 1;
        Ok(origins)
    }
}

#[test]
#[ignore = "requires qualified AOEM ML-DSA library"]
fn atomic_first_enrollment_rolls_back_grant_conflicts_and_preserves_both_number_generations(
) -> Result<()> {
    use crate::native_pipeline::business::{
        uca_application::ApplicationGrantAccessV1, uca_identity::IdentityAccessV1,
    };
    use novovm_exec::uca_enrollment::first_enrollment_selector;
    use novovm_protocol::uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    };

    let owner = owner()?;
    let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let legacy = runtime.generate_keypair()?;
    let (old_identity, old_wire) = wire(&owner, &legacy, None, RegistrationCommand::Register, 31)?;
    let make_enrollment = || -> Result<_> {
        let root = runtime.generate_keypair()?;
        let device = runtime.generate_keypair()?;
        let (_, legacy_form) = wire(&owner, &root, None, RegistrationCommand::Register, 31)?;
        let registration = SignedUcaRegistrationV1::decode(&legacy_form)?.intent;
        let scope = first_enrollment_selector(
            CHAIN,
            GENESIS,
            registration.identity.clone(),
            [7; 32],
            [8; 32],
            &device.public_key,
        )?;
        let intent = UcaFirstEnrollmentIntentV1 {
            registration,
            device_scope: scope,
            expires_at_height: 0,
        };
        let message = intent.signing_bytes()?;
        let root_signature = runtime.sign(
            &root.public_key,
            &root.expanded_secret_key,
            &message,
            FIRST_ENROLLMENT_ROOT_CONTEXT,
        )?;
        let device_signature = runtime.sign(
            &device.public_key,
            &device.expanded_secret_key,
            &message,
            FIRST_ENROLLMENT_DEVICE_CONTEXT,
        )?;
        Ok(SignedUcaFirstEnrollmentV1 {
            intent,
            root_public_key: root.public_key,
            device_public_key: device.public_key,
            root_signature,
            device_signature,
        })
    };

    let first = make_enrollment()?;
    let second = make_enrollment()?;
    let raw = first.encode()?;
    let second_raw = second.encode()?;
    let first_grant = ApplicationGrantAccessV1::new(first.intent.device_scope.clone())?;
    let second_grant = ApplicationGrantAccessV1::new(second.intent.device_scope.clone())?;
    let conflict = IsolatedParent::new(&[StateChange::Put {
        key: second_grant.first_enrollment_declarations()[1].key.clone(),
        value: vec![1],
    }])?;
    let blocked_root = conflict.root;
    assert!(conflict
        .stage_origin_rules(&owner, vec![raw.clone(), second_raw], true)
        .err()
        .expect("overlapping grant must reject the whole capture")
        .to_string()
        .contains("grant pages already exist"));
    assert_eq!(conflict.root, blocked_root);
    for key in first_grant.declarations() {
        assert!(conflict.read(&key.key)?.is_none());
    }
    let failed_origin = UcaOriginV1 {
        height: 2,
        index: 0,
    };
    let identity = first.intent.registration.identity.as_str();
    assert!(conflict
        .read(&identity_origin_key(CHAIN, &GENESIS, identity)?)?
        .is_none());
    assert!(conflict
        .read(&origin_identity_key(CHAIN, &GENESIS, failed_origin)?)?
        .is_none());
    assert!(conflict.read(&next_key(CHAIN, &GENESIS)?)?.is_none());
    let initial_root = conflict.root;
    assert!(conflict.stage_origins(&owner, vec![raw.clone()]).is_err());
    assert_eq!(conflict.root, initial_root);
    assert!(conflict
        .stage_origin_rules(&owner, vec![old_wire.clone()], true)
        .is_err());

    let mut chain = IsolatedParent::new(&[])?;
    let legacy_number = chain.execute(&owner, &old_wire)?;
    let original_origin = UcaOriginV1 {
        height: 3,
        index: 0,
    };
    let mut bad_signature = first.clone();
    bad_signature.device_signature[0] ^= 1;
    let before = chain.root;
    assert!(chain
        .stage_origin_rules(&owner, vec![bad_signature.encode()?], true)
        .is_err());
    assert_eq!(chain.root, before);
    let mut wrong_receipt = chain.stage_origin_rules(&owner, vec![raw.clone()], true)?;
    wrong_receipt.receipts[0][5] ^= 1;
    assert!(
        PreparedCandidate::from_registration_executed(wrong_receipt, PacketBudget::default())
            .is_err()
    );
    let effects = chain.stage_origin_rules(&owner, vec![raw.clone()], true)?;
    let nodes = effects.effects.update().nodes().clone();
    let packet = PreparedCandidate::from_registration_executed(effects, PacketBudget::default())?;
    let stored = StoredCandidate::load(packet.candidate_id(), PacketBudget::default(), |keys| {
        Ok(keys
            .iter()
            .map(|key| packet.records().get(key).cloned())
            .collect())
    })?
    .unwrap();
    assert!(packet.matches(&stored));
    assert_eq!(&stored.receipt_bytes()[0][..5], b"NUIE\x04");
    assert_eq!(
        &stored.receipt_bytes()[0][5..37],
        Sha256::digest(&raw).as_slice()
    );
    chain.nodes.extend(nodes);
    chain.root = packet.state_root();
    chain.height = original_origin.height;
    let finalized = chain.root;
    let reloaded = IsolatedParent {
        root: chain.root,
        nodes: chain.nodes.clone(),
        height: chain.height,
    };
    assert!(reloaded
        .stage_origin_rules(&owner, vec![raw.clone()], true)
        .err()
        .expect("the exact request cannot issue a second number")
        .downcast_ref::<IdentityAlreadyRegistered>()
        .is_some());
    assert_eq!(reloaded.root, finalized);
    assert_eq!(
        reloaded.read(&identity_origin_key(CHAIN, &GENESIS, identity)?)?,
        Some(original_origin.to_bytes().to_vec())
    );
    assert_eq!(
        reloaded.read(&origin_identity_key(CHAIN, &GENESIS, original_origin)?)?,
        Some(identity.as_bytes().to_vec())
    );
    assert!(reloaded
        .read(&origin_identity_key(
            CHAIN,
            &GENESIS,
            UcaOriginV1 {
                height: 4,
                index: 0
            }
        )?)?
        .is_none());
    assert_eq!(
        reloaded.read(&identity_number_key(CHAIN, &GENESIS, &old_identity)?)?,
        Some(legacy_number.to_be_bytes().to_vec())
    );
    assert_eq!(
        reloaded.read(&number_identity_key(CHAIN, &GENESIS, legacy_number)?)?,
        Some(old_identity.as_bytes().to_vec())
    );

    let proof = owner.verify_first_enrollment(first, CHAIN, GENESIS, original_origin.height)?;
    let budget = CaptureBudget {
        keys: 38,
        nodes: 8192,
        bytes: 1024 * 1024,
    };
    let input = OwnedStateInput::capture(&reloaded, finalized, first_grant.declarations(), budget)?;
    let transferred = input.encode_witness(budget)?;
    let verified =
        OwnedStateInput::from_witness(finalized, first_grant.declarations(), &transferred, budget)?;
    first_grant.verify_first_enrollment_grant(
        &verified,
        &proof.intent().first_grant()?,
        proof.height(),
    )?;
    let access = IdentityAccessV1::new(
        CHAIN,
        &GENESIS,
        proof.intent().registration.identity.as_str(),
    )?;
    access.verify_first_enrollment_binding(
        &verified,
        proof.root_public_key(),
        Sha256::digest(&raw).into(),
    )?;
    assert!(access
        .verify_first_enrollment_binding(&verified, proof.root_public_key(), [0; 32])
        .is_err());
    Ok(())
}

#[test]
#[ignore = "requires qualified AOEM ML-DSA library"]
fn origin_batch_publishes_ordered_positions_and_retries_preserve_original_registration(
) -> Result<()> {
    let owner = owner()?;
    let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let a = runtime.generate_keypair()?;
    let b = runtime.generate_keypair()?;
    let (alice, txa) = wire(&owner, &a, None, RegistrationCommand::Register, 31)?;
    let (bob, txb) = wire(&owner, &b, None, RegistrationCommand::Register, 31)?;
    let mut chain = IsolatedParent::new(&[])?;
    let original_root = chain.root;
    let (_, resigned) = wire(&owner, &a, None, RegistrationCommand::Register, 32)?;
    assert!(chain
        .execute_origins(&owner, vec![txa.clone(), resigned.clone()])
        .is_err());
    assert_eq!(chain.root, original_root);
    let mut swapped = chain.stage_origins(&owner, vec![txa.clone(), txb.clone()])?;
    swapped.receipts.swap(0, 1);
    assert!(
        PreparedCandidate::from_registration_executed(swapped, PacketBudget::default()).is_err()
    );
    let mut wrong_index = chain.stage_origins(&owner, vec![txa.clone(), txb.clone()])?;
    wrong_index.receipts[0][48] = 1;
    assert!(
        PreparedCandidate::from_registration_executed(wrong_index, PacketBudget::default())
            .is_err()
    );
    let origins = chain.execute_origins(&owner, vec![txa.clone(), txb.clone()])?;
    let zero = UcaOriginV1 {
        height: 2,
        index: 0,
    };
    let one = UcaOriginV1 {
        height: 2,
        index: 1,
    };
    assert_eq!(origins, vec![zero, one]);
    for (name, origin) in [(&alice, zero), (&bob, one)] {
        assert_eq!(
            chain.read(&identity_origin_key(CHAIN, &GENESIS, name)?)?,
            Some(origin.to_bytes().to_vec())
        );
        assert_eq!(
            chain.read(&origin_identity_key(CHAIN, &GENESIS, origin)?)?,
            Some(name.as_bytes().to_vec())
        );
        assert!(chain
            .read(&identity_number_key(CHAIN, &GENESIS, name)?)?
            .is_none());
    }
    assert!(chain.read(&next_key(CHAIN, &GENESIS)?)?.is_none());
    let published_root = chain.root;
    let mut reversed = IsolatedParent::new(&[])?;
    assert_eq!(
        reversed.execute_origins(&owner, vec![txb, txa.clone()])?,
        vec![zero, one]
    );
    assert_eq!(
        reversed.read(&origin_identity_key(CHAIN, &GENESIS, one)?)?,
        Some(alice.as_bytes().to_vec())
    );
    assert_ne!(published_root, reversed.root);
    for raw in [txa, resigned] {
        let error = chain.execute_origins(&owner, vec![raw]).unwrap_err();
        assert!(
            error.downcast_ref::<IdentityAlreadyRegistered>().is_some(),
            "{error}"
        );
        assert_eq!(chain.root, published_root);
        assert_eq!(chain.height, 2);
    }
    Ok(())
}

#[test]
#[ignore = "requires qualified AOEM ML-DSA library"]
fn origin_batch_preserves_preexisting_sequential_number_and_fails_on_occupied_position(
) -> Result<()> {
    let owner = owner()?;
    let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let key = runtime.generate_keypair()?;
    let (identity, raw) = wire(&owner, &key, None, RegistrationCommand::Register, 31)?;
    let mut old = IsolatedParent::new(&[])?;
    let number = old.execute(&owner, &raw)?;
    let previous_root = old.root;
    let (_, claim) = wire(&owner, &key, None, RegistrationCommand::ClaimNumber, 32)?;
    assert!(old.execute_origins(&owner, vec![claim]).is_err());
    assert!(old
        .execute_origins(&owner, vec![raw.clone()])
        .unwrap_err()
        .downcast_ref::<IdentityAlreadyRegistered>()
        .is_some());
    assert_eq!(
        old.read(&number_identity_key(CHAIN, &GENESIS, number)?)?,
        Some(identity.as_bytes().to_vec())
    );
    assert!(old
        .read(&identity_origin_key(CHAIN, &GENESIS, &identity)?)?
        .is_none());
    assert_eq!(old.root, previous_root);

    let occupied = UcaOriginV1 {
        height: 2,
        index: 1,
    };
    let mut conflict = IsolatedParent::new(&[StateChange::Put {
        key: origin_identity_key(CHAIN, &GENESIS, occupied)?,
        value: b"prior-owner".to_vec(),
    }])?;
    let untouched_root = conflict.root;
    let spare = runtime.generate_keypair()?;
    let (_, other) = wire(&owner, &spare, None, RegistrationCommand::Register, 31)?;
    assert!(conflict.execute_origins(&owner, vec![raw, other]).is_err());
    assert_eq!(conflict.root, untouched_root);
    assert!(conflict
        .read(&identity_origin_key(CHAIN, &GENESIS, &identity)?)?
        .is_none());
    Ok(())
}

#[test]
fn origin_batch_has_bounded_disjoint_access_and_cannot_write_a_claimed_identity() -> Result<()> {
    let sealed = UcaRegistrationIntentV1 {
        chain_id: CHAIN,
        genesis: GENESIS,
        identity: UcaIdentityIdV1::new("existing-identity").unwrap(),
        primary_key_ref: [7; 32],
        valid_from_height: 1,
        valid_until_height: 31,
    };
    let origin = UcaOriginV1 {
        height: 2,
        index: 0,
    };
    let identity = identity_prefix(CHAIN, &GENESIS, sealed.identity.as_str())?;
    let legacy = identity_number_key(CHAIN, &GENESIS, sealed.identity.as_str())?;
    let counter = next_key(CHAIN, &GENESIS)?;
    for command in [
        RegistrationCommand::Register,
        RegistrationCommand::ClaimOrigin,
    ] {
        let rows = row_declarations(&sealed, command, origin)?;
        assert_eq!(rows.len(), ORIGIN_REGISTRATION_ROW_KEYS);
        assert_eq!(
            rows.iter().filter(|r| r.key.starts_with(&identity)).count(),
            33
        );
        assert!(rows
            .iter()
            .filter(|r| r.key.starts_with(&identity))
            .all(|r| r.may_put == (command == RegistrationCommand::Register)));
        assert!(rows.iter().any(|r| r.key == legacy && !r.may_put));
        assert!(rows.iter().all(|r| r.key != counter
            && (!r.may_delete
                || (command == RegistrationCommand::Register && r.key.starts_with(&identity)))));
    }
    Ok(())
}
