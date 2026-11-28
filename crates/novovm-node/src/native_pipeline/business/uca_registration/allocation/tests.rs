mod origin;
use super::*;
use crate::native_pipeline::{
    persistence::{PacketBudget, PreparedCandidate, StoredCandidate},
    pipeline::test_fee_policy,
    state::tree::{empty_root, read_state_value, stage_state_update, StateNodeReader},
};
use novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1;
use novovm_exec::pq_signature::{AoemMldsaParameterSet, MldsaKeyPair};
use novovm_protocol::native_query::UcaIdentityIdV1;
use std::collections::BTreeMap;

struct IsolatedParent {
    nodes: BTreeMap<NodeHash, Vec<u8>>,
    root: NodeHash,
    height: u64,
}

impl StateNodeReader for IsolatedParent {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.nodes.get(hash).cloned())
    }
}

const GENESIS: NodeHash = [3; 32];
const CHAIN: u64 = 7;

impl IsolatedParent {
    fn new(changes: &[StateChange]) -> Result<Self> {
        let mut tree = Self {
            nodes: BTreeMap::new(),
            root: empty_root(),
            height: 1,
        };
        if !changes.is_empty() {
            let staged = stage_state_update(&tree, tree.root, changes)?;
            tree.root = staged.root();
            tree.nodes.extend(staged.nodes().clone());
        }
        Ok(tree)
    }
    fn read(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        read_state_value(self, self.root, key)
    }
    fn execute(&mut self, owner: &AoemExecFacade, raw: &[u8]) -> Result<u64> {
        let policy = test_fee_policy();
        let context = BatchContext {
            chain_id: CHAIN,
            genesis_config_commitment: GENESIS,
            protocol_commitment: [4; 32],
            business_program: numbered_program_id(),
            semantic_version: NUMBERED_REGISTRATION_SEMANTIC_VERSION,
            effect_contract: numbered_effect_contract(&policy)?,
            parent_block_hash: [5; 32],
            parent_height: self.height,
            parent_state_root: self.root,
            parent_receipt_root: [6; 32],
            parent_state_version: self.height,
            receipt_codec: numbered_receipt_codec(),
            height: self.height + 1,
            slot: self.height + 1,
            timestamp_unix_ms: 20 + self.height,
        };
        let plan = RegistrationPlan::prepare(
            raw.to_vec(),
            context,
            &policy,
            PlanBudget {
                transactions: 1,
                transaction_bytes: 8192,
                body_bytes: 8192,
                access_keys: 64,
            },
            owner,
        )?;
        let mut capture = plan.begin_capture(CaptureBudget {
            keys: 64,
            nodes: 4096,
            bytes: 4 * 1024 * 1024,
        })?;
        loop {
            match capture.advance_with_seed(256, None)? {
                CaptureStep::Complete => break,
                CaptureStep::More => (),
                CaptureStep::NeedRead => {
                    let keys = capture.next_request()?.unwrap();
                    capture.accept(
                        keys.iter()
                            .map(|k| self.read_node(k))
                            .collect::<Result<_>>()?,
                    )?;
                }
            }
        }
        let RegistrationInput {
            input,
            proof,
            number,
        } = capture.finish()?;
        let number = number.unwrap();
        if proof.command() == RegistrationCommand::ClaimNumber {
            let prefix = identity_prefix(CHAIN, &GENESIS, proof.intent().identity.as_str())?;
            assert!(input
                .plan()
                .declared_access()
                .iter()
                .filter(|d| d.key.starts_with(&prefix))
                .all(|d| !d.may_put && !d.may_delete));
        }
        let executed = execute_captured(proof, input, Some(number))?;
        let new_nodes = executed.effects.update().nodes().clone();
        let packet =
            PreparedCandidate::from_registration_executed(executed, PacketBudget::default())?;
        let stored =
            StoredCandidate::load(packet.candidate_id(), PacketBudget::default(), |keys| {
                Ok(keys
                    .iter()
                    .map(|k| packet.records().get(k).cloned())
                    .collect())
            })?
            .unwrap();
        ensure!(packet.matches(&stored), "archived numbered packet differs");
        assert_eq!(stored.receipt_bytes()[0][37..], number.to_be_bytes());
        self.nodes.extend(new_nodes);
        self.root = packet.state_root();
        self.height += 1;
        Ok(number)
    }
}

fn original(name: &str, key: &MldsaKeyPair, status: UcaStatus) -> Result<Vec<StateChange>> {
    identity_record_changes(
        CHAIN,
        &GENESIS,
        &UcaAccount {
            uca_id: name.into(),
            primary_key_ref: derive_primary_key_ref_from_binding_v1(
                UcaKeyAlgo::Mldsa65,
                &key.public_key,
            ),
            primary_key_binding: Some(UcaPrimaryKeyBinding {
                key_algo: UcaKeyAlgo::Mldsa65,
                public_key: key.public_key.to_vec(),
                proof_type: UcaKeyProofType::GenesisInitializationV1,
                proof_payload: vec![9; 32],
                verified_at: 17,
            }),
            status,
            created_at: 17,
            updated_at: 19,
        },
    )
}

fn wire(
    owner: &AoemExecFacade,
    key: &MldsaKeyPair,
    name: Option<&str>,
    command: RegistrationCommand,
    until: u64,
) -> Result<(String, Vec<u8>)> {
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key);
    let identity = name.map(str::to_owned).unwrap_or_else(|| {
        format!(
            "uca:{}",
            reference
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    });
    let intent = UcaRegistrationIntentV1 {
        chain_id: CHAIN,
        genesis: GENESIS,
        identity: UcaIdentityIdV1::new(&identity).unwrap(),
        primary_key_ref: reference.try_into().unwrap(),
        valid_from_height: 1,
        valid_until_height: until,
    };
    let signed = owner.sign_registration_command(
        command,
        intent,
        &key.public_key,
        &key.expanded_secret_key,
        CHAIN,
        GENESIS,
        2,
    )?;
    Ok((identity, signed.encode_command(command)?))
}

fn owner() -> Result<AoemExecFacade> {
    let lib = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").expect("set qualified library");
    AoemExecFacade::open(std::path::Path::new(&lib), Default::default())
}

#[test]
#[ignore = "requires qualified AOEM ML-DSA library"]
fn numbered_registration_preserves_legacy_state_and_skips_reserved_and_occupied_numbers(
) -> Result<()> {
    let owner = owner()?;
    let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let legacy = runtime.generate_keypair()?;
    let other = runtime.generate_keypair()?;
    let reserved = format!("uca:{ORDINARY_UCA_NUMBER_MIN}");
    let mut old_state = original(&reserved, &legacy, UcaStatus::Active)?;
    old_state.extend(original("legacy-secondary", &other, UcaStatus::Active)?);
    old_state.extend(original("suspended", &other, UcaStatus::Suspended)?);
    let mut ledger = IsolatedParent::new(&old_state)?;
    let occupied = ORDINARY_UCA_NUMBER_MIN + 1;
    // This forward and reverse pair was issued to an out-of-order historic claimant.
    let extra = [
        StateChange::Put {
            key: number_identity_key(CHAIN, &GENESIS, occupied)?,
            value: b"previous-owner".to_vec(),
        },
        StateChange::Put {
            key: identity_number_key(CHAIN, &GENESIS, "previous-owner")?,
            value: occupied.to_be_bytes().to_vec(),
        },
    ];
    let staged = stage_state_update(&ledger, ledger.root, &extra)?;
    ledger.root = staged.root();
    ledger.nodes.extend(staged.nodes().clone());
    let (new_identity, registration) =
        wire(&owner, &other, None, RegistrationCommand::Register, 31)?;
    assert_eq!(
        ledger.execute(&owner, &registration)?,
        ORDINARY_UCA_NUMBER_MIN + 2
    );
    assert_eq!(
        ledger.read(&number_identity_key(
            CHAIN,
            &GENESIS,
            ORDINARY_UCA_NUMBER_MIN + 2
        )?)?,
        Some(new_identity.as_bytes().to_vec())
    );
    let after_registration = ledger.root;
    assert!(ledger
        .execute(&owner, &registration)
        .unwrap_err()
        .is::<IdentityAlreadyRegistered>());
    assert_eq!(ledger.root, after_registration);
    let (_, wrong_owner) = wire(
        &owner,
        &other,
        Some(&reserved),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    let (_, inactive) = wire(
        &owner,
        &other,
        Some("suspended"),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    let (_, missing) = wire(
        &owner,
        &other,
        Some("not-on-chain"),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    for raw in [&wrong_owner, &inactive, &missing] {
        assert!(ledger.execute(&owner, raw).is_err());
    }
    assert_eq!(ledger.root, after_registration);
    let (_, claim) = wire(
        &owner,
        &legacy,
        Some(&reserved),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    let mut wrong_domain = claim.clone();
    wrong_domain[4] = 1;
    assert!(ledger.execute(&owner, &wrong_domain).is_err());
    let (_, resigned) = wire(
        &owner,
        &legacy,
        Some(&reserved),
        RegistrationCommand::ClaimNumber,
        31,
    )?;
    assert_ne!(claim, resigned);
    assert_eq!(ledger.execute(&owner, &claim)?, ORDINARY_UCA_NUMBER_MIN);
    let after_claim = ledger.root;
    for raw in [&claim, &resigned] {
        assert!(ledger
            .execute(&owner, raw)
            .unwrap_err()
            .is::<IdentityAlreadyRegistered>());
    }
    assert_eq!(ledger.root, after_claim);
    assert_eq!(
        ledger.read(&identity_number_key(CHAIN, &GENESIS, &reserved)?)?,
        Some(ORDINARY_UCA_NUMBER_MIN.to_be_bytes().to_vec())
    );
    for change in old_state {
        match change {
            StateChange::Put { key, value } => assert_eq!(ledger.read(&key)?, Some(value)),
            StateChange::Delete { key } => assert_eq!(ledger.read(&key)?, None),
        }
    }
    let (_, second_claim) = wire(
        &owner,
        &other,
        Some("legacy-secondary"),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    assert_eq!(
        ledger.execute(&owner, &second_claim)?,
        ORDINARY_UCA_NUMBER_MIN + 3
    );
    Ok(())
}

#[test]
#[ignore = "requires qualified AOEM ML-DSA library"]
fn numbered_registration_fails_closed_on_range_exhaustion_and_ambiguous_legacy_aliases(
) -> Result<()> {
    let owner = owner()?;
    let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let key = runtime.generate_keypair()?;
    let second = runtime.generate_keypair()?;
    let (_, raw) = wire(&owner, &key, None, RegistrationCommand::Register, 30)?;
    let (_, second_raw) = wire(&owner, &second, None, RegistrationCommand::Register, 30)?;
    let mut limit = IsolatedParent::new(&[StateChange::Put {
        key: next_key(CHAIN, &GENESIS)?,
        value: ORDINARY_UCA_NUMBER_MAX.to_be_bytes().to_vec(),
    }])?;
    assert_eq!(limit.execute(&owner, &raw)?, ORDINARY_UCA_NUMBER_MAX);
    let root = limit.root;
    assert!(limit.execute(&owner, &second_raw).is_err());
    assert_eq!(limit.root, root);
    let [plain, prefixed] = legacy_names(ORDINARY_UCA_NUMBER_MIN);
    let mut changes = original(&plain, &key, UcaStatus::Active)?;
    changes.extend(original(&prefixed, &second, UcaStatus::Active)?);
    let mut ambiguous = IsolatedParent::new(&changes)?;
    let (_, first) = wire(
        &owner,
        &key,
        Some(&plain),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    let (_, other) = wire(
        &owner,
        &second,
        Some(&prefixed),
        RegistrationCommand::ClaimNumber,
        30,
    )?;
    assert!(
        ambiguous.execute(&owner, &first).is_err() && ambiguous.execute(&owner, &other).is_err()
    );
    assert_eq!(
        ambiguous.execute(&owner, &raw)?,
        ORDINARY_UCA_NUMBER_MIN + 1
    );
    Ok(())
}
