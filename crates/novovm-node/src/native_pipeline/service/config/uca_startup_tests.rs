//! Actual original service startup pins and rejection of legacy asset carriers.
//! Native typed NUAS admission has a separate real-UDP service regression.
use super::uca_genesis::*;
use super::*;
use crate::native_pipeline::business::uca_registration as enrollment;
use crate::native_pipeline::service::{ResidentNode, StartMode};
use novovm_exec::pq_signature::AoemMldsaParameterSet;
use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};
use novovm_protocol::uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, NATIVE_NOV_ASSET};

// Bootstrap only, with no external resolver, relays or published UCA identity.
pub(super) fn local_bootstrap(root: &std::path::Path) -> Result<PathBuf> {
    let path = root.join("novonet.json");
    let config = serde_json::json!({
        "relays": [], "nameserver": "127.0.0.1", "bind_address": "127.0.0.1:0",
        "public_record_file": root.join("discovery.json"),
        "peer_records": [], "discovery": true, "uca_bootstrap_only": true,
        "fallback_after_ms": 1000, "retry_ms": 500, "udp_recovery_ms": 2000
    });
    std::fs::write(&path, serde_json::to_vec(&config)?)?;
    Ok(path)
}

#[cfg(not(feature = "genesis-pair-qualification"))]
#[test]
#[ignore = "requires trusted NOVOVM_AOEM_TEST_LIBRARY; verifies rejection before opening storage"]
fn actual_uca_startup_rejects_manifest_only_before_database_open() -> Result<()> {
    actual_uca_startup_with_custody(false)
}

#[cfg(feature = "genesis-pair-qualification")]
#[test]
#[ignore = "requires trusted NOVOVM_AOEM_TEST_LIBRARY; actual fresh original service and reopen, not asset activation"]
fn actual_uca_startup_three_pins_reopen_and_legacy_asset_rejection() -> Result<()> {
    actual_uca_startup_with_custody(false)
}

#[cfg(all(windows, feature = "genesis-pair-qualification"))]
#[test]
#[ignore = "requires trusted NOVOVM_AOEM_TEST_LIBRARY; real Windows DPAPI purpose custody through original fresh/reopen service, not deployment"]
fn actual_uca_startup_protected_windows_keys_and_cold_reopen() -> Result<()> {
    actual_uca_startup_with_custody(false)
}

#[cfg(feature = "consensus-qualification")]
#[test]
#[ignore = "real AOEM and protected custody"]
fn actual_identity_only_four_seat_reopen() -> Result<()> {
    actual_uca_startup_with_custody(true)
}

#[cfg(feature = "consensus-qualification")]
pub(crate) fn signed_identity_material(
    runtime: &AoemExecFacade,
    genesis: &GenesisConfig,
    identity: &novovm_exec::pq_signature::MldsaKeyPair,
) -> Result<(UcaGenesisManifestV2, UcaInitializationConfigV2)> {
    let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    use novovm_adapter_api::{
        uca_key_binding::derive_primary_key_ref_from_binding_v1, unified_account::UcaKeyAlgo,
    };
    let reference =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &identity.public_key);
    let manifest = UcaGenesisManifestV2 {
        treasury_controller: Vec::new(),
        genesis: genesis.clone(),
        accounts: vec![],
        identities: vec![UcaGenesisIdentityV2 {
            uca_id: novovm_exec::uca_registration::registration_identity_from_key_ref(&reference),
            identity_public_key: identity.public_key.clone(),
            founder_transport_public_key: None,
        }],
    };
    let plan = manifest.prepare_approvals_for_version(3)?;
    let (subject, public) = plan.subjects().next().unwrap();
    let approvals = vec![UcaGenesisApprovalV2 {
        subject: subject.clone(),
        signature: signer.sign(
            public,
            &identity.expanded_secret_key,
            &plan.signing_bytes(subject)?,
            plan.signing_context(),
        )?,
    }];
    let verified = manifest.verify_identity_only(runtime, plan.domain(), &approvals)?;
    let material = UcaInitializationConfigV2 {
        issuance: None,
        version: 3,
        identities: manifest.identities.clone(),
        accounts: vec![],
        approvals,
        pages: vec![],
        expected_signing_domain: plan.domain(),
        expected_initial_root: verified.state().root(),
        expected_final_commitment: verified.final_commitment(),
        #[cfg(feature = "genesis-pair-qualification")]
        qualification_pair: None,
    };
    Ok((manifest, material))
}

fn actual_uca_startup_with_custody(identity_only: bool) -> Result<()> {
    let library = PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
            .context("explicit trusted NOVOVM_AOEM_TEST_LIBRARY required")?,
    )
    .canonicalize()?;
    ensure!(
        aoem_bindings::default_host_dll_path().canonicalize()? == library,
        "test key generation must use the actual startup library"
    );
    let runtime = AoemExecFacade::open(&library, AoemExecOpenOptions::default())?;
    let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let identity = signer.generate_keypair()?;
    let management = signer.generate_keypair()?;
    let recovery = signer.generate_keypair()?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target/runtime-rebuild"));
    let target = if target.is_absolute() {
        target
    } else {
        workspace.join(target)
    };
    let root = target
        .join("consensus-tests/uca-startup")
        .join(format!("{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let root = native_path(&root.canonicalize()?);
    let _credential = super::test_custody::TestCredentialGuard::new(&root)?;
    let key = root.join("test-only-validator.key");
    let transport_key = root.join("test-only-transport.key");
    let mut genesis = super::tests::genesis();
    use novovm_relay::purpose_keys::{self, PurposeV1, ValidatorKeyMaterialV2};
    if identity_only {
        genesis.chain_id = 7_875_411_804;
        genesis.protocol_commitment = identity_only_protocol();
        genesis.allocations.clear();
    }
    let chain = genesis.chain_id;
    let generate_transport = |path: &Path| {
        purpose_keys::generate_mldsa(
            path,
            PurposeV1::Transport,
            chain,
            || {
                let pair = signer.generate_keypair()?;
                ValidatorKeyMaterialV2::new(pair.public_key, pair.expanded_secret_key)
            },
            |public, secret, challenge| {
                signer
                    .sign(
                        public,
                        secret,
                        challenge,
                        PurposeV1::Transport.pair_context(),
                    )
                    .map(|_| ())
                    .map_err(Into::into)
            },
        )
    };
    let validator = purpose_keys::generate_validator(
        &key,
        genesis.chain_id,
        || {
            let pair = signer.generate_keypair()?;
            ValidatorKeyMaterialV2::new(pair.public_key, pair.expanded_secret_key)
        },
        |public, secret, challenge| {
            signer
                .sign(
                    public,
                    secret,
                    challenge,
                    purpose_keys::VALIDATOR_PAIR_CONTEXT,
                )
                .map(|_| ())
                .map_err(Into::into)
        },
    )?;
    let transport = generate_transport(&transport_key)?;
    genesis.validators[0].public_key = validator.public_key;
    genesis.validators[0].transport_public_key = transport.public_key;
    for validator in &mut genesis.validators[1..] {
        validator.public_key = signer.generate_keypair()?.public_key;
    }
    let key_storage = NodeKeyStorage::ProtectedV1;
    let mut original_key_files = vec![
        (key.clone(), std::fs::read(&key)?),
        (transport_key.clone(), std::fs::read(&transport_key)?),
    ];
    let payment =
        || private_startup_material(&runtime, genesis.clone(), &identity, &management, &recovery);
    #[cfg(not(feature = "consensus-qualification"))]
    let (manifest, material) = payment()?;
    #[cfg(feature = "consensus-qualification")]
    let (manifest, material) = if identity_only {
        signed_identity_material(&runtime, &genesis, &identity)?
    } else {
        payment()?
    };
    let domain = material.expected_signing_domain;
    let expected_root = material.expected_initial_root;
    let mut genesis = manifest.genesis.clone();
    genesis.genesis_config_commitment = domain;
    let config = ResidentConfig {
        profile: ORIGINAL_PROFILE.into(),
        library,
        database: root.join("state.rocksdb"),
        rpc_addr: None,
        signing_key_file: key.clone(),
        transport_key_file: transport_key,
        key_storage,
        udp_addr: "127.0.0.1:0".parse()?,
        peers: genesis
            .validators
            .iter()
            .skip(1)
            .enumerate()
            .map(|(i, v)| NativePeerConfig {
                public_key: v.public_key.clone(),
                address: SocketAddr::from(([127, 0, 0, 1], 32002 + i as u16)),
            })
            .collect(),
        native_client_limit: 0,
        public_asset_receipt_proofs: false,
        public_finalized_bodies: false,
        scoped_finalized_body_reads: Default::default(),
        qualification_body_read: None,
        public_state_sync: false,
        learn_authenticated_peer_routes: false,
        novonet_config_file: Some(local_bootstrap(&root)?),
        genesis,
        uca_initialization: Some(material),
        business_activation: None,
        workers: 2,
        execution_backend: Default::default(),
        signature_backend: Default::default(),
        batch_size: 2,
    };
    let public_config_path = root.join("public-initialization.json");
    let public_config = serde_json::json!({
        "novonet_config_file": config.novonet_config_file,
        "profile": config.profile, "library": config.library,
        "database": config.database, "rpc_addr": config.rpc_addr,
        "signing_key_file": config.signing_key_file, "udp_addr": config.udp_addr,
        "transport_key_file": config.transport_key_file, "key_storage": config.key_storage,
        "peers": config.peers, "native_client_limit": config.native_client_limit,
        "genesis": config.genesis, "uca_initialization": config.uca_initialization,
        "workers": config.workers, "batch_size": config.batch_size,
    });
    std::fs::write(&public_config_path, serde_json::to_vec(&public_config)?)?;
    let config = ResidentConfig::load(&public_config_path)?;
    assert!(config
        .uca_initialization
        .as_ref()
        .unwrap()
        .accounts
        .iter()
        .all(|account| account.grants.is_empty()));
    assert_eq!(
        config
            .uca_initialization
            .as_ref()
            .unwrap()
            .expected_initial_root,
        expected_root
    );
    let mut unknown = public_config;
    unknown["uca_initialization"]["ignored_root"] = serde_json::json!(vec![0_u8; 32]);
    assert!(serde_json::from_value::<ResidentConfig>(unknown).is_err());
    // Each rejection must precede CandidateStore::open: even its directory may
    // not appear. The same invalid materials also cannot repair an existing DB.
    if identity_only {
        for case in 0..8 {
            let mut bad = config.clone();
            let init = bad.uca_initialization.as_mut().unwrap();
            match case {
                0 => init.approvals[0].signature[0] ^= 1,
                1 => init.expected_initial_root[0] ^= 1,
                2 => init.expected_final_commitment[0] ^= 1,
                3 => bad.genesis.chain_id = 71,
                4 => bad.genesis.allocations.push(GenesisAllocation {
                    account_hex: "01".into(),
                    amount: "1".into(),
                }),
                5 => bad.genesis.validators[0].weight = 2,
                6 => bad.genesis.protocol_commitment = protocol_commitment(),
                _ => init.version = 2,
            }
            assert!(ResidentNode::start(bad, StartMode::CreateNew).is_err());
            assert!(!config.database.exists());
        }
        for mode in [StartMode::CreateNew, StartMode::Existing] {
            let node = ResidentNode::start(config.clone(), mode)?;
            assert_eq!(node.template.parent_state_root, expected_root);
            assert_eq!(
                node.template.business_program,
                crate::native_pipeline::business::uca_application::application_program_id_v1()
            );
            node.shutdown()?;
        }
        for (path, original) in original_key_files {
            assert_eq!(std::fs::read(path)?, original);
        }
        return Ok(());
    }
    let mut invalid = Vec::new();
    for case in 0..if cfg!(feature = "genesis-pair-qualification") {
        21
    } else {
        13
    } {
        let mut bad = config.clone();
        let init = bad.uca_initialization.as_mut().unwrap();
        match case {
            0 => {
                init.expected_signing_domain[0] ^= 1;
                bad.genesis.genesis_config_commitment = init.expected_signing_domain;
            }
            1 => init.expected_initial_root[0] ^= 1,
            2 => init.expected_final_commitment[0] ^= 1,
            3 => init.accounts[0].management_public_key[0] ^= 1,
            4 => init.approvals[0].signature[0] ^= 1,
            5 => {
                let first = bad.genesis.validators[1].transport_public_key.clone();
                bad.genesis.validators[1].transport_public_key =
                    bad.genesis.validators[2].transport_public_key.clone();
                bad.genesis.validators[2].transport_public_key = first;
            }
            6 => {
                bad.transport_key_file = root.join("test-only-wrong-transport.key");
                let wrong = generate_transport(&bad.transport_key_file)?;
                assert_ne!(
                    wrong.public_key,
                    config.genesis.validators[0].transport_public_key
                );
                original_key_files.push((
                    bad.transport_key_file.clone(),
                    std::fs::read(&bad.transport_key_file)?,
                ));
            }
            7 => bad.key_storage = NodeKeyStorage::RawDevelopment,
            8 => {
                init.approvals.pop();
            }
            9 => init.approvals[1].signature = init.approvals[0].signature.clone(),
            10 => init.approvals[2].signature = init.approvals[1].signature.clone(),
            11 => {
                init.approvals[1].subject =
                    UcaGenesisApprovalSubjectV2::AssetManagement(vec![2; 32])
            }
            12 => {
                // Even a genuine manager signature over just the manifest is
                // not the account/purpose-bound v2 approval transcript.
                init.approvals[1].signature = signer.sign(
                    &management.public_key,
                    &management.expanded_secret_key,
                    &manifest.canonical_bytes()?,
                    INITIALIZATION_CONTEXT_V2,
                )?;
            }
            #[cfg(feature = "genesis-pair-qualification")]
            13 => init.qualification_pair.as_mut().unwrap().proof[0] ^= 1,
            #[cfg(feature = "genesis-pair-qualification")]
            14 => init.qualification_pair.as_mut().unwrap().public[217] ^= 1,
            #[cfg(feature = "genesis-pair-qualification")]
            15 => init.qualification_pair.as_mut().unwrap().grants.swap(0, 1),
            #[cfg(feature = "genesis-pair-qualification")]
            16 => init.qualification_pair = None,
            #[cfg(feature = "genesis-pair-qualification")]
            17 => {
                init.qualification_pair
                    .as_mut()
                    .unwrap()
                    .treasury_view
                    .signature[0] ^= 1
            }
            #[cfg(feature = "genesis-pair-qualification")]
            18 => {
                init.qualification_pair
                    .as_mut()
                    .unwrap()
                    .treasury_view
                    .viewing_public[0] ^= 1
            }
            #[cfg(feature = "genesis-pair-qualification")]
            19 => {
                init.qualification_pair
                    .as_mut()
                    .unwrap()
                    .founder_view
                    .signature[0] ^= 1
            }
            #[cfg(feature = "genesis-pair-qualification")]
            20 => {
                init.qualification_pair
                    .as_mut()
                    .unwrap()
                    .founder_view
                    .viewing_public[0] ^= 1
            }
            _ => unreachable!(),
        }
        invalid.push(bad.clone());
        bad.database = root.join(format!("must-not-exist-{case}.rocksdb"));
        let path = bad.database.clone();
        let error = ResidentNode::start(bad, StartMode::CreateNew)
            .err()
            .expect("invalid startup material must be rejected");
        if case == 5 {
            assert!(
                format!("{error:#}").contains("UCA initialization manifest/domain mismatch"),
                "case {case}: {error:#}"
            );
        } else if case == 6 {
            assert!(
                format!("{error:#}")
                    .contains("local transport key differs from committed validator binding"),
                "case {case}: {error:#}"
            );
        }
        assert!(!path.exists(), "rejected initializer opened a DB: {case}");
    }
    // Valid purpose approvals cannot substitute for a private allocation proof.
    // Both modes must reach precisely this gate before storage or transport.
    if !cfg!(feature = "genesis-pair-qualification") {
        for mode in [StartMode::CreateNew, StartMode::Existing] {
            let error = ResidentNode::start(config.clone(), mode)
                .err()
                .context("manifest-only startup unexpectedly succeeded")?;
            assert_eq!(
                error.root_cause().to_string(),
                "direct NOV genesis retired; manifest approval cannot issue notes",
                "unexpected startup failure: {error:#}"
            );
            assert!(!config.database.exists(), "rejection touched storage");
        }
        for (path, original) in original_key_files {
            assert_eq!(std::fs::read(path)?, original, "rejection changed custody");
        }
        return Ok(());
    }
    let database = config.database.clone();
    let log_generations = || -> Result<usize> {
        Ok(std::fs::read_dir(&database)?
            .collect::<std::io::Result<Vec<_>>>()?
            .iter()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name == "LOG" || name.starts_with("LOG.old.")
            })
            .count())
    };
    let first = ResidentNode::start(config.clone(), StartMode::CreateNew)?;
    // The real RocksDB logger rotates once per open. Initial verification must
    // not open/drop the store before the original pipeline opens it again.
    assert_eq!(log_generations()?, 1, "fresh startup opened the DB twice");
    assert_eq!(first.template.genesis_config_commitment, domain);
    assert_eq!(first.template.parent_state_root, expected_root);
    // V14 starts at the founder enrollment profile, not the retired batch profile.
    assert_eq!(
        first.template.business_program,
        enrollment::phone_recovery_program_id()
    );
    assert_eq!(
        first.template.semantic_version,
        enrollment::PHONE_RECOVERY_SEMANTIC_VERSION
    );
    assert_eq!(
        first.template.receipt_codec,
        enrollment::founder_enrollment_receipt_codec()
    );
    assert_eq!(
        first.template.effect_contract,
        enrollment::phone_recovery_effect_contract(&config.genesis.policy)?
    );
    let parent = first.controller.parent();
    let mut lifecycle = crate::native_pipeline::service::rpc::RpcLifecycle::new(first, 2)?;
    let signed = runtime
        .asset_spend_signer_v3()?
        .sign(
            novovm_protocol::uca_spend::AssetSpendIntentV3 {
                authority: AssetSpendAuthorityV3::Controller,
                chain_id: config.genesis.chain_id,
                genesis: domain,
                payer: vec![1; 20],
                authorization_epoch: 1,
                spend_key_ref: spend_key_ref_v1(&management.public_key)?,
                recipient: vec![1; 20],
                asset: NATIVE_NOV_ASSET,
                amount: 1,
                max_fee: 50,
                nonce: 0,
                not_before_height: 1,
                expires_at_height: 100,
                authority_update: None,
                recipient_creation: None,
            },
            &management.public_key,
            &management.expanded_secret_key,
        )?
        .encode()?;
    lifecycle.assert_uca_legacy_asset_rejection_for_test(signed)?;
    assert_eq!(lifecycle.node.controller.parent(), parent);
    lifecycle.node.shutdown()?;
    assert!(ResidentNode::start(config.clone(), StartMode::CreateNew).is_err());
    for bad in invalid {
        assert!(ResidentNode::start(bad, StartMode::Existing).is_err());
    }
    assert_eq!(log_generations()?, 1, "pre-open rejection opened the DB");
    let reopened = ResidentNode::start(config, StartMode::Existing)?;
    assert_eq!(log_generations()?, 2, "cold startup reopened the DB twice");
    assert_eq!(reopened.controller.parent(), parent);
    assert!(reopened.controller.head().is_none());
    assert_eq!(reopened.controller.context().height, 1);
    reopened.shutdown()?;
    for (path, original) in original_key_files {
        assert_eq!(
            std::fs::read(path)?,
            original,
            "custody changed during startup/reopen or rejection"
        );
    }
    println!("UCA startup: custody={key_storage:?}; real approvals + three pins before DB; fresh/reopen root retained; invalid fresh/Existing rejected; legacy Raw/APFL and HTTP asset carriers rejected");
    Ok(())
}

/// Prepare an isolated candidate only. Resident startup must still authenticate
/// the public issuance material itself. Never pass local openings to a node.
pub(super) fn private_startup_material(
    runtime: &AoemExecFacade,
    genesis: GenesisConfig,
    identity: &novovm_exec::pq_signature::MldsaKeyPair,
    management: &novovm_exec::pq_signature::MldsaKeyPair,
    recovery: &novovm_exec::pq_signature::MldsaKeyPair,
) -> Result<(UcaGenesisManifestV2, UcaInitializationConfigV2)> {
    use super::test_asset_genesis::approve_manifest;
    use super::uca_genesis::tests::{private_notes_with_views, review_notes};

    let manifest = EconomicGenesisInputsV1 {
        treasury_controller: Vec::new(),
        chain_id: genesis.chain_id,
        validator_epoch: genesis.validator_epoch,
        timestamp_unix_ms: genesis.timestamp_unix_ms,
        founder_transport_public_key: genesis.validators[0].transport_public_key.clone(),
        validators: genesis.validators,
        policy: genesis.policy,
        founder_identity_public_key: identity.public_key.clone(),
        founder_receiving_account_hex: "01".repeat(32),
        founder_receiving_public_key: management.public_key.clone(),
        founder_asset_recovery_public_key: Some(recovery.public_key.clone()),
        treasury_account_hex: "02".repeat(32),
    }
    .assemble()?;
    let approve = || {
        approve_manifest(
            runtime,
            &manifest,
            &[
                (&identity.public_key, &identity.expanded_secret_key),
                (&management.public_key, &management.expanded_secret_key),
                (&recovery.public_key, &recovery.expanded_secret_key),
            ],
        )
    };
    let approvals = approve()?;
    let domain = manifest.signing_domain()?;
    let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let treasury = signer.generate_keypair()?;
    let (notes, _views) = private_notes_with_views(
        &signer,
        manifest.genesis.chain_id,
        domain,
        management,
        &treasury,
    )?;
    let (_, first) = review_notes(&manifest, 2, runtime, domain, &approvals, &notes)?;
    let (_, second) = review_notes(&manifest, 2, runtime, domain, &approve()?, &notes)?;
    assert_eq!(first.proposed_root, second.proposed_root);
    assert_eq!(first.statement, second.statement);
    let material =
        private_material_for_notes(&manifest, domain, approvals, &first, &notes, &_views)?;
    Ok((manifest, material))
}

pub(in crate::native_pipeline::service) fn private_material_for_notes(
    manifest: &UcaGenesisManifestV2,
    domain: [u8; 32],
    approvals: Vec<UcaGenesisApprovalV2>,
    first: &crate::native_pipeline::business::nov_privacy::note_state::private_economy::Preview,
    notes: &super::uca_genesis::tests::TestNotes,
    _views: &[novovm_wallet::NovNoteViewingKeyV1; 2],
) -> Result<UcaInitializationConfigV2> {
    #[cfg(not(feature = "genesis-pair-qualification"))]
    let _ = notes;
    #[cfg(all(test, feature = "genesis-pair-qualification"))]
    let pair = {
        use novovm_protocol::{
            native_economics::INITIAL_SUPPLY_ATOMS,
            native_query::AccountId,
            private_nov::{private_nov_owner_reference, NovViewingKeyClaimV2},
        };
        use sha2::{Digest, Sha256};
        let chain = manifest.genesis.chain_id;
        let mut public = Vec::with_capacity(603);
        public.extend(chain.to_be_bytes());
        public.extend(domain);
        public.push(NATIVE_NOV_ASSET);
        public.extend(INITIAL_SUPPLY_ATOMS.to_be_bytes());
        public.extend(first.proposed_root);
        public.extend(first.statement);
        let mut grants = [([0u8; 32], 1u64); 2];
        let mut witness = zeroize::Zeroizing::new([0u8; 256]);
        for (i, view) in _views.iter().enumerate() {
            let account = AccountId::Bytes32([(i + 1) as u8; 32]);
            let note = &notes.0[i];
            let opening = novovm_wallet::recover_private_note(
                chain,
                &domain,
                &account,
                view,
                &note.output,
                &note.recovery_ciphertext,
            )?;
            let claim = NovViewingKeyClaimV2 {
                chain_id: chain,
                genesis: domain,
                account,
                authorization_epoch: 1,
                viewing_public_key: view.public_key(),
                nullifier_key_commitment: view
                    .nullifier_key_commitment(chain, &domain, &account)?,
            };
            grants[i].0 = Sha256::digest(claim.signing_bytes()?).into();
            public.extend(private_nov_owner_reference(&account));
            public.extend(grants[i].0);
            public.extend(note.output.note_commitment);
            public.extend(&note.recovery_ciphertext);
            public.extend(claim.authorization_epoch.to_be_bytes());
            let part = &mut witness[i * 128..(i + 1) * 128];
            part[..32].copy_from_slice(account.as_bytes());
            part[32..64].copy_from_slice(&claim.viewing_public_key);
            part[64..96].copy_from_slice(&opening.nullifier_key_commitment);
            part[96..].copy_from_slice(&opening.blinding);
        }
        let mut proof = [0; 27968];
        // Keep the native worker pool's code mapped through process exit.
        // Each load still verifies the operator-pinned library before use.
        static KEEP_ALIVE: std::sync::OnceLock<aoem_bindings::genesis_pair::Qualification> =
            std::sync::OnceLock::new();
        let library = aoem_bindings::genesis_pair::Qualification::load()?;
        if KEEP_ALIVE.get().is_none() {
            let _ = KEEP_ALIVE.set(aoem_bindings::genesis_pair::Qualification::load()?);
        }
        ensure!(
            library.prove(public.as_slice().try_into()?, &witness, &mut proof,)?,
            "H0 qualification proving failed"
        );
        QualificationPair {
            founder_view: notes.2.clone(),
            treasury_view: notes.1.clone(),
            public,
            grants,
            proof: proof.to_vec(),
        }
    };
    let material = UcaInitializationConfigV2 {
        issuance: None,
        #[cfg(all(test, feature = "genesis-pair-qualification"))]
        qualification_pair: Some(pair),
        version: 2,
        pages: vec![],
        identities: manifest.identities.clone(),
        accounts: manifest.accounts.clone(),
        approvals,
        expected_signing_domain: domain,
        expected_initial_root: first.proposed_root,
        expected_final_commitment: first.statement,
    };
    Ok(material)
}
