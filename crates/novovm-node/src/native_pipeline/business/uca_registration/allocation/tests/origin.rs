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
        let policy = test_fee_policy();
        let context = BatchContext {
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
        let rows = raws.len();
        let budget = PlanBudget {
            transactions: 4,
            transaction_bytes: 8192,
            body_bytes: 32768,
            access_keys: 4 * ORIGIN_REGISTRATION_ROW_KEYS,
        };
        let plan = RegistrationPlan::prepare_batch(raws, context, &policy, budget, owner, None)?;
        assert_eq!(
            plan.plan().declared_access().len(),
            rows * ORIGIN_REGISTRATION_ROW_KEYS
        );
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
