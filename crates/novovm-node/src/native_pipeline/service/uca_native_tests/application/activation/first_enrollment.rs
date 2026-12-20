#[cfg(feature = "genesis-pair-qualification")]
mod reward_spend;
#[cfg(all(windows, feature = "genesis-pair-qualification"))]
mod windows_wallet;
#[cfg(all(windows,feature="isolated-classic-reward"))]
pub(in super::super::super) use windows_wallet::resume_classic;
use super::*;
use crate::native_pipeline::{
    business::uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION,
    consensus::statement::ParentPoint, service::network::InstalledUcaAuthority,
};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::pq_signature::{MldsaKeyPair, MldsaRuntime};
use novovm_network::product_overlay::TransportIdentity;
use novovm_protocol::{
    uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_number::{ProofPositionV2, UcaOriginV1},
};
use std::fs;
use crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView as TreasuryGrant;

pub(in super::super::super) fn run_founder(
    owner: &AoemExecFacade,
    configs: &[ResidentConfig],
    keys: &[(Vec<u8>, zeroize::Zeroizing<Vec<u8>>)],
    mut nodes: Vec<rpc::RpcLifecycle>,
    mut clients: Vec<client::NativeApplicationClient>,
    client_identity: TransportIdentity,
    signed_founder: Option<Vec<u8>>,
    founder_notes: Option<(
        [novovm_wallet::PreparedPrivateNote; 2],
        [novovm_wallet::NovNoteViewingKeyV1; 2],
        TreasuryGrant,
    )>,
    flow: FixtureFlow,
) -> Result<()> {
    use novovm_protocol::native_economics::{
        SignedEconomicEnrollmentV1, ENROLLMENT_RECEIVING_CONTEXT, GENESIS_ALLOCATION_ATOMS,
    };
    use novovm_protocol::native_query::AccountId;
    let parent = nodes[0].node.controller.parent();
    assert_eq!(parent.height, 0);
    let context = nodes[0].node.controller.context();
    let v14 = context.protocol_commitment == config::phone_recovery_genesis_protocol_commitment();
    let crypto = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let sign_founder = |device: &MldsaKeyPair| -> Result<Vec<u8>> {
        let founder_root = &keys[4];
        let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &founder_root.0);
        let identity = UcaIdentityIdV1::new(
            &novovm_exec::uca_registration::registration_identity_from_key_ref(&key_ref),
        )
        .map_err(anyhow::Error::msg)?;
        let scope = ApplicationGrantSelectorV1::novonet_self_device(
            context.chain_id,
            context.genesis_config_commitment,
            identity.clone(),
            &device.public_key,
        );
        let intent = UcaFirstEnrollmentIntentV1 {
            registration: UcaRegistrationIntentV1 {
                chain_id: context.chain_id,
                genesis: context.genesis_config_commitment,
                identity,
                primary_key_ref: key_ref.as_slice().try_into()?,
                valid_from_height: 1,
                valid_until_height: 2,
            },
            device_scope: scope,
            expires_at_height: 0,
        };
        let asset = &keys[0];
        let treasury = AccountId::Bytes32([2; 32]);
        let founder_asset_account = Some(AccountId::Bytes32([1; 32]));
        let mut first = SignedUcaFirstEnrollmentV1 {
            root_signature: Vec::new(),
            device_signature: Vec::new(),
            root_public_key: founder_root.0.clone(),
            device_public_key: device.public_key.clone(),
            intent,
        };
        let binding = SignedEconomicEnrollmentV1::binding(&first, &asset.0, founder_asset_account)?;
        let message = SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, treasury)?;
        first.root_signature = crypto.sign(
            &founder_root.0,
            &founder_root.1,
            &message,
            FIRST_ENROLLMENT_ROOT_CONTEXT,
        )?;
        first.device_signature = sign(&crypto, device, &message, FIRST_ENROLLMENT_DEVICE_CONTEXT)?;
        Ok(SignedEconomicEnrollmentV1 {
            first_enrollment: first.encode()?,
            treasury_account: treasury,
            founder_asset_account,
            receiving_public_key: asset.0.clone(),
            receiving_signature: crypto.sign(
                &asset.0,
                &asset.1,
                &binding.signing_bytes()?,
                ENROLLMENT_RECEIVING_CONTEXT,
            )?,
            sponsor: None,
        }
        .encode()?)
    };
    let raw = if let Some(raw) = signed_founder {
        raw
    } else if v14 {
        use crate::native_pipeline::{
            business::uca_registration::origin_batch::OriginPlan, state::frontier::CaptureStep,
            state::tree::StateNodeReader,
        };
        let capture_budget = nodes[0].node.pipeline.capture_budget();
        let state = authority_proof::read_certified_state(
            &mut nodes,
            parent.state_root,
            Instant::now() + TIMEOUT,
        )?;
        // Run signed inputs through the same native candidate preparation,
        // authenticated capture and execution used by proposers and validators.
        for wrong_device in [
            crypto.generate_keypair()?,
            read_enrollment_device(&configs[1], context.chain_id)?,
        ] {
            let plan = OriginPlan::prepare(
                vec![sign_founder(&wrong_device)?],
                nodes[0].node.template,
                &configs[0].genesis.policy,
                crate::native_pipeline::execution::plan::PlanBudget {
                    transactions: 1,
                    transaction_bytes: 8192,
                    body_bytes: 128 * 1024,
                    access_keys: capture_budget.keys,
                },
                owner,
                None,
            )?;
            let (mut capture, rows) = plan.begin_capture(capture_budget)?;
            loop {
                match capture.advance(256)? {
                    CaptureStep::Complete => break,
                    CaptureStep::More => (),
                    CaptureStep::NeedRead => {
                        let keys = capture
                            .next_request()?
                            .context("missing H1 fixture reads")?;
                        capture.accept(
                            keys.iter()
                                .map(|key| state.read_node(key))
                                .collect::<Result<_>>()?,
                        )?;
                    }
                }
            }
            let error = rows
                .finish(capture.finish()?)
                .execute()
                .err()
                .context("H1 candidate executed with the wrong approved transport binding")?;
            ensure!(
                error
                    .to_string()
                    .contains("founder identity, device or receiving credential differs from H0"),
                "{error:#}"
            );
            assert!(nodes
                .iter()
                .all(|node| node.node.controller.parent() == parent));
        }
        println!("The native H1 executor rejected valid signatures by both an unrelated device and another genesis validator device at the certified H0 root");
        sign_founder(&read_enrollment_device(&configs[0], context.chain_id)?)?
    } else {
        sign_founder(&crypto.generate_keypair()?)?
    };
    let (first, _) = SignedEconomicEnrollmentV1::decode(&raw)?.check_shape()?;
    let device_public_key = first.device_public_key;
    submit(&mut nodes, &mut clients[0], &raw)?;
    submit(&mut nodes, &mut clients[1], &raw)?;
    let finalized = heads(&mut nodes, &mut clients, 1, 0)?;
    assert!(finalized.iter().all(|head| *head == finalized[0]));
    let state = authority_proof::read_certified_state(
        &mut nodes,
        finalized[0].state_root,
        Instant::now() + TIMEOUT,
    )?;
    let header = header_at(&mut nodes, &mut clients[0], 1)?;
    let (_offline_dir, producer, verifier) = offline_authorities(
        &configs[0],
        nodes[0].node.validators.hash(),
        parent,
        1,
        &header,
        &state,
    )?;
    let [enrollment_proof, receiving_proof] = producer
        .prove_economic_enrollment(&raw)?
        .context("founder origin missing from synchronized state")?;
    let enrollment = verifier.verify_first_enrollment(&raw, &enrollment_proof)?;
    let (_issued, issued_authority) = verify_issued_genesis_profile(owner, &configs[0], &nodes)?;
    assert_eq!(
        issued_authority
            .verify_first_enrollment(&raw, &enrollment_proof)?
            .number,
        enrollment.number,
    );
    let chat = ApplicationGrantSelectorV1::novochat_self_device(
        context.chain_id,
        context.genesis_config_commitment,
        enrollment.device_scope.identity.clone(),
        &device_public_key,
    );
    assert_eq!(enrollment.initial_device_scopes.len(), 2);
    assert!(enrollment.initial_device_scopes.contains(&chat));
    let receiving = verifier.verify_founder_receiving(&raw, &receiving_proof)?;
    assert_eq!(
        issued_authority
            .verify_founder_receiving(&raw, &receiving_proof)?
            .receiving_number,
        receiving.receiving_number,
    );
    println!("Issued H0 discovery profile from approved genesis and independently verified both H1 proofs");
    assert_eq!(receiving.owner_number, enrollment.number);
    let identity_position = enrollment
        .position
        .context("missing founder identity proof position")?;
    assert_eq!(
        identity_position.transaction(),
        receiving.position.transaction()
    );
    assert_eq!(identity_position.proof_index, 0);
    assert_eq!(receiving.position.proof_index, 1);
    assert_eq!(receiving.enrollment_id, enrollment.enrollment_id);

    assert_ne!(receiving.receiving_number, enrollment.number);
    assert_eq!(receiving.block_hash, enrollment.block_hash);
    assert_eq!(receiving.state_root, enrollment.state_root);
    assert_eq!(receiving.record.account, AccountId::Bytes32([1; 32]));
    assert_eq!(receiving.asset_public_key, keys[0].0);
    let node_receiving = producer.verify_node_enrollment(
        &enrollment.number,
        &device_public_key,
        &receiving.receiving_number,
    )?;
    assert_eq!(node_receiving.account, receiving.record.account);
    assert_eq!(node_receiving.state_root, receiving.state_root);
    assert_eq!(
        receiving.record.asset_key_ref,
        spend_key_ref_v1(&keys[0].0)?
    );
    let mut serving_configs = configs.to_vec();
    if v14 {
        use crate::native_pipeline::service::network::{Config, Driver};
        let private_query = Query::NovBalance {
            account: receiving.record.account,
        };
        assert_eq!(
            query(&mut nodes, &mut clients[0], private_query)?,
            Answer::Error(novovm_protocol::native_query::QueryError::Unavailable),
        );
        let directory_cfg = Config::load(
            configs[1]
                .novonet_config_file
                .as_deref()
                .context("fixture bootstrap config")?,
        )?;
        let seed = directory_cfg.public_record_file.clone();
        let mut directory = Driver::new(directory_cfg, &mut nodes[1].node)?;
        let deadline = Instant::now() + TIMEOUT;
        while !seed.is_file() {
            ensure!(
                Instant::now() < deadline,
                "V14 bootstrap locator publication timeout"
            );
            directory.step_product(&mut nodes[1], Instant::now())?;
            tick(&mut nodes)?;
        }
        directory.close()?;

        let formal_config = |source: &ResidentConfig| -> Result<ResidentConfig> {
            let bootstrap = source
                .novonet_config_file
                .as_deref()
                .context("fixture bootstrap path")?;
            let path = bootstrap.with_extension("formal.json");
            let mut network: serde_json::Value = serde_json::from_slice(&fs::read(bootstrap)?)?;
            network["uca_bootstrap_only"] = false.into();
            network["uca_number"] = enrollment.number.clone().into();
            network["discovery_seeds"] = serde_json::to_value([&seed])?;
            fs::write(&path, serde_json::to_vec(&network)?)?;
            let mut formal = source.clone();
            formal.novonet_config_file = Some(path);
            Ok(formal)
        };
        let wrong_device = formal_config(&configs[2])?;
        serving_configs[0] = formal_config(&configs[0])?;
        shutdown(nodes)?;
        let reason = ResidentNode::start(wrong_device, StartMode::Existing)
            .err()
            .context("different genesis-approved device acquired founder UCA service")?;
        ensure!(
            format!("{reason:#}").contains("no active finalized NOVONET grant"),
            "{reason:#}"
        );
        nodes = super::super::super::start(&serving_configs, StartMode::Existing)?;
        let validators = nodes[0].node.validators.clone();
        clients = serving_configs
            .iter()
            .map(|cfg| {
                super::super::super::connect(cfg, validators.clone(), client_identity.clone())
            })
            .collect::<Result<Vec<_>>>()?;
        let deadline = Instant::now() + TIMEOUT;
        while nodes[0].node.bootstrap_limited() {
            ensure!(
                Instant::now() < deadline,
                "formal resident could not restore its finalized grant"
            );
            tick(&mut nodes)?;
        }
        assert!(nodes[1].node.bootstrap_limited());
        println!("V14 restored its authorized founder device and refused a different genesis-approved device at the same H1 root");
    }
    let (notes, views, treasury_grant) =
        founder_notes.context("private H0 recovery evidence required")?;
    let state = authority_proof::read_certified_state(
        &mut nodes,
        receiving.state_root,
        Instant::now() + TIMEOUT,
    )?;
    let resolved = producer.resolve_receiving_number(&receiving.receiving_number)?;
    assert_eq!(resolved.account, receiving.record.account);
    assert_eq!(resolved.public_key, receiving.asset_public_key);
    assert_eq!(resolved.state_root, receiving.state_root);
    let mut total = 0u128;
    for (i, account) in [receiving.record.account, AccountId::Bytes32([2; 32])]
        .iter()
        .enumerate()
    {
        let issued = crate::native_pipeline::business::nov_privacy::note_state::private_economy::read_issued_recovery_v1(
            &state, receiving.state_root, context.chain_id, context.genesis_config_commitment,
            notes[i].output.note_commitment,
        )?;
        assert_eq!(issued.output, notes[i].output);
        let restored = novovm_wallet::recover_private_note(
            context.chain_id,
            &context.genesis_config_commitment,
            account,
            &views[i],
            &issued.output,
            &issued.recovery_ciphertext,
        )?;
        assert_eq!(restored.amount, GENESIS_ALLOCATION_ATOMS);
        total = total
            .checked_add(restored.amount)
            .context("H0 amount overflow")?;
        assert!(novovm_wallet::recover_private_note(
            context.chain_id,
            &context.genesis_config_commitment,
            account,
            &views[1 - i],
            &issued.output,
            &issued.recovery_ciphertext,
        )
        .is_err());
    }
    assert_eq!(
        total,
        novovm_protocol::native_economics::INITIAL_SUPPLY_ATOMS
    );
    let mut corrupted = receiving_proof;
    *corrupted.last_mut().context("empty receiving proof")? ^= 1;
    assert!(verifier.verify_founder_receiving(&raw, &corrupted).is_err());
    assert_eq!(heads(&mut nodes, &mut clients, 1, 0)?, finalized);
    println!("Founder block finalized on four validators with independent UCA and receiving proofs, two numbers, both authenticated private H0 notes recovered at H1");
    use novovm_protocol::private_nov::private_nov_owner_reference;
    let economic_pin =
        crate::native_pipeline::business::nov_privacy::note_state::private_economy::Domain {
            chain: context.chain_id,
            signing_domain: context.genesis_config_commitment,
            founder_binding: private_nov_owner_reference(&receiving.record.account),
            treasury_binding: private_nov_owner_reference(&AccountId::Bytes32([2; 32])),
        }
        .economic_domain()?;
    let h1 = producer.prove_native_economics(std::num::NonZeroU64::MIN, economic_pin)?;
    let checked = verifier.verify_native_economics(&h1, economic_pin)?;
    assert_eq!(checked.state_root, receiving.state_root);
    assert_eq!(checked.issued_atoms, total);
    assert_eq!(
        (
            checked.nonfounder_count,
            checked.identity_fees_atoms,
            checked.contribution_atoms
        ),
        (0, 0, 0)
    );
    let mut wrong_pin = economic_pin;
    wrong_pin[0] ^= 1;
    assert!(verifier.verify_native_economics(&h1, wrong_pin).is_err());
    for offset in [7, 23, h1.len() - 1] {
        let mut corrupt = h1.clone();
        corrupt[offset] ^= 1;
        assert!(verifier
            .verify_native_economics(&corrupt, economic_pin)
            .is_err());
    }
    println!(
        "H1 NVECON03 verified at the receiving root, wrong domain and mutated proofs rejected"
    );
    let consecutive = flow == FixtureFlow::RewardFinality
        && std::env::var_os("NOVOVM_TEST_CONSECUTIVE_REWARDS").is_some();
    let mut enrollment_snapshot = _offline_dir;
    let mut first_packet = None;
    let applicants = if cfg!(all(windows, feature = "isolated-classic-reward"))
        && std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS").as_deref() == Ok("retain-h2")
    {
        1
    } else {
        1 + u64::from(consecutive)
    };
    for prior_count in 0..applicants {
        run_paid_enrollment(
            prior_count,
            consecutive,
            &mut first_packet,
            owner,
            &crypto,
            &mut serving_configs,
            &client_identity,
            &mut nodes,
            &mut clients,
            &mut enrollment_snapshot,
            economic_pin,
            &treasury_grant,
            &views[1],
            flow,
            Some(FounderReview {
                genesis_outputs: [notes[0].output, notes[1].output],
                founder: receiving.record.account,
                founder_key: &keys[0],
                founder_view: &views[0],
            }),
        )?;
    }
    shutdown(nodes)
}

fn read_enrollment_device(config: &ResidentConfig, chain_id: u64) -> Result<MldsaKeyPair> {
    let key = purpose_keys::read_mldsa_material(
        &config.transport_key_file,
        PurposeV1::Transport,
        chain_id,
    )?;
    Ok(MldsaKeyPair {
        public_key: key.public_key,
        expanded_secret_key: key.expanded_secret_key,
    })
}

fn check_consecutive_sources(
    state: &dyn crate::native_pipeline::state::tree::StateNodeReader,
    certified: (u64, [u8; 32]),
    chain: u64,
    genesis: [u8; 32],
    account: novovm_protocol::native_query::AccountId,
    treasury: novovm_protocol::native_query::AccountId,
    previous: &[u8],
    raw: &[u8],
) -> Result<crate::native_pipeline::business::nov_privacy::note_state::private_economy::IssueOutput>
{
    use crate::native_pipeline::business::nov_privacy::note_state::private_economy;
    use novovm_protocol::native_query::AccountId;
    let (target, head) = certified;
    ensure!(target > 2, "expected subsequent enrollment");
    let position = UcaOriginV1 {
        height: target,
        index: 0,
    };
    let at = |who: &AccountId, expected, bytes: &[u8]| {
        private_economy::read_enrollment_reward_at(
            state, head, chain, genesis, who, expected, bytes,
        )
    };
    let authenticated = at(&account, position, raw)?;

    assert!(at(&treasury, position, raw).is_err());
    assert!(at(
        &account,
        UcaOriginV1 {
            index: 1,
            ..position
        },
        raw
    )
    .is_err());
    assert!(
        private_economy::read_first_reward(state, head, chain, genesis, &account, raw).is_err()
    );
    // Both packets are genuine and certified in this same history. Even a
    // correctly framed replacement of just the recovery proof must fail.
    use novovm_protocol::native_economics::reward::packet;
    let prev = packet::decode(previous)?;
    let first_account = prev.claims[0].account;
    assert_ne!(first_account, account);
    private_economy::read_first_reward(state, head, chain, genesis, &first_account, previous)?;
    assert!(at(&first_account, position, raw).is_err());
    assert!(at(&first_account, position, previous).is_err());
    let old_proof = prev.recovery_proofs.context("missing first proofs")?[0];
    let current = packet::decode(raw)?;
    let proof = current.recovery_proofs.context("missing second proofs")?[0];
    assert_ne!(old_proof, proof);
    let offset = raw.len() - current.request.len() - 2 * packet::RECOVERY_PROOF_BYTES;
    let mut substituted = raw.to_vec();
    substituted[offset..offset + proof.len()].copy_from_slice(old_proof);
    packet::decode(&substituted)?;
    let err = at(&account, position, &substituted)
        .err()
        .context("accepted substituted proof")?;
    ensure!(
        err.to_string()
            .contains("authenticated receiving credential"),
        "unexpected substitution rejection: {err}"
    );
    println!("H{target} both issuance sources matched at the cold root; wrong position, account and cross-packet proof rejected");

    Ok(authenticated)
}

struct FounderReview<'a> {
    genesis_outputs: [novovm_protocol::private_nov::PrivateNovOutputV1; 2],
    founder: novovm_protocol::native_query::AccountId,
    founder_key: &'a (Vec<u8>, zeroize::Zeroizing<Vec<u8>>),
    founder_view: &'a novovm_wallet::NovNoteViewingKeyV1,
}

fn run_paid_enrollment(
    prior_count: u64,
    consecutive: bool,
    first_packet: &mut Option<Vec<u8>>,
    owner: &AoemExecFacade,
    crypto: &MldsaRuntime,
    configs: &mut [ResidentConfig],
    client_identity: &TransportIdentity,
    nodes: &mut Vec<rpc::RpcLifecycle>,
    clients: &mut Vec<client::NativeApplicationClient>,
    snapshot: &mut tempfile::TempDir,
    economic_pin: [u8; 32],
    treasury_grant: &TreasuryGrant,
    treasury_view: &novovm_wallet::NovNoteViewingKeyV1,
    flow: FixtureFlow,
    review: Option<FounderReview<'_>>,
) -> Result<()> {
    use novovm_protocol::{
        native_economics::{
            SignedEconomicEnrollmentV1, ENROLLMENT_RECEIVING_CONTEXT, GENESIS_ALLOCATION_ATOMS,
            NOV_ATOMS_PER_NOV,
        },
        native_query::AccountId,
    };
    let parent = nodes[0].node.controller.parent();
    let enrollment_state = snapshot.path();
    let target = prior_count + 2;
    assert_eq!(parent.height, target - 1);
    let context = nodes[0].node.controller.context();
    let enrollment_started = Instant::now();
    // Use a separate protected transport device for the next ordinary node.
    // It remains bootstrap-only until its own grant is finalized and reopened.
    let enroll_node = consecutive && prior_count == 0;
    let treasury = AccountId::Bytes32([2; 32]);
    let operator = std::env::var_os("NOVOVM_UCA_TEST_NODE_ENROLLMENT_CTL");
    ensure!(
        !consecutive || operator.is_none(),
        "separate operator profile required"
    );
    let used_node_operator = operator.is_some();
    #[cfg(all(windows, feature = "genesis-pair-qualification"))]
    let wallet_dir = std::env::var_os(windows_wallet::DIR).map(|dir| {
        let path = std::path::PathBuf::from(dir);
        if prior_count == 0 {
            path
        } else {
            path.with_extension(format!("h{target}"))
        }
    });
    #[cfg(all(windows, feature = "genesis-pair-qualification"))]
    if std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_RECIPIENT").is_some() {
        ensure!(
            (prior_count == 0 || cfg!(feature = "isolated-classic-reward"))
                && wallet_dir.is_some()
                && std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_DESTINATION").is_some(),
            "recipient proof requires a new protected wallet and approved destination"
        );
    }
    let prepare = || -> Result<_> {
        let root = crypto.generate_keypair()?;
        let device = if enroll_node {
            read_enrollment_device(&configs[2], context.chain_id)?
        } else {
            crypto.generate_keypair()?
        };
        let wallet_key = crypto.generate_keypair()?;
        let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root.public_key);
        let identity = UcaIdentityIdV1::new(
            &novovm_exec::uca_registration::registration_identity_from_key_ref(&key_ref),
        )
        .map_err(anyhow::Error::msg)?;
        let signed = if let Some(ctl) = operator {
            sign_ordinary_node_operator(
                &ctl,
                enrollment_state,
                context.chain_id,
                crypto,
                [&root, &device, &wallet_key],
            )?
        } else {
            let intent = UcaFirstEnrollmentIntentV1 {
                registration: UcaRegistrationIntentV1 {
                    chain_id: context.chain_id,
                    genesis: context.genesis_config_commitment,
                    identity: identity.clone(),
                    primary_key_ref: key_ref.as_slice().try_into()?,
                    valid_from_height: target,
                    valid_until_height: target.checked_add(10).context("grant height overflow")?,
                },
                device_scope: ApplicationGrantSelectorV1::novochat_self_device(
                    context.chain_id,
                    context.genesis_config_commitment,
                    identity,
                    &device.public_key,
                ),
                expires_at_height: 0,
            };
            let mut first = SignedUcaFirstEnrollmentV1 {
                root_signature: Vec::new(),
                device_signature: Vec::new(),
                root_public_key: root.public_key.clone(),
                device_public_key: device.public_key.clone(),
                intent,
            };
            let binding =
                SignedEconomicEnrollmentV1::binding(&first, &wallet_key.public_key, None)?;
            let message =
                SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, treasury)?;
            first.root_signature = sign(crypto, &root, &message, FIRST_ENROLLMENT_ROOT_CONTEXT)?;
            first.device_signature =
                sign(crypto, &device, &message, FIRST_ENROLLMENT_DEVICE_CONTEXT)?;
            SignedEconomicEnrollmentV1 {
                first_enrollment: first.encode()?,
                treasury_account: treasury,
                receiving_signature: sign(
                    crypto,
                    &wallet_key,
                    &binding.signing_bytes()?,
                    ENROLLMENT_RECEIVING_CONTEXT,
                )?,
                receiving_public_key: wallet_key.public_key.clone(),
                founder_asset_account: None,
                sponsor: None,
            }
        };
        let (_, binding) = signed.check_shape()?;
        let user_view = novovm_wallet::NovNoteViewingKeyV1::generate()?;
        #[cfg(all(windows, feature = "genesis-pair-qualification"))]
        if let Some(dir) = &wallet_dir {
            ensure!(
                flow == FixtureFlow::RewardFinality,
                "isolated reward finality only"
            );
            windows_wallet::save(
                dir,
                context.chain_id,
                crypto,
                [&root, &device, &wallet_key],
                &user_view,
            )?;
            #[cfg(feature = "isolated-classic-reward")]
            if enroll_node {
                windows_wallet::retain_domain(dir, configs, &parent, economic_pin, treasury_view)?;
            }
        }
        #[cfg(not(feature = "genesis-pair-qualification"))]
        let (raw, [reward_note, fee_note]): (
            Vec<u8>,
            [novovm_wallet::PreparedPrivateNote; 2],
        ) = Err::<_, anyhow::Error>(anyhow::anyhow!(
            "H{target} requires a pinned reward prover and public encryption proof"
        ))?;
        #[cfg(feature = "genesis-pair-qualification")]
        let (raw, [reward_note, fee_note]) = {
            use novovm_protocol::{
                native_economics::reward::{packet, RewardContext},
                private_nov::{NovViewingKeyClaimV2, NOV_VIEWING_KEY_CONTEXT_V2},
                uca_spend::spend_key_ref_v1,
            };
            use novovm_wallet::{
                enrollment_reward::PreparedEnrollmentReward, ExpectedNovRecipientAuthority,
                SignedNovViewingKey,
            };
            use sha2::{Digest, Sha256};
            let request = signed.encode()?;
            let chain = context.chain_id;
            let genesis = context.genesis_config_commitment;
            let account = binding.receiving_account()?;
            let applicant = NovViewingKeyClaimV2 {
                chain_id: chain,
                genesis,
                account,
                authorization_epoch: 1,
                viewing_public_key: user_view.public_key(),
                nullifier_key_commitment: user_view
                    .nullifier_key_commitment(chain, &genesis, &account)?,
            };
            let vault = NovViewingKeyClaimV2 {
                chain_id: chain,
                genesis,
                account: treasury,
                authorization_epoch: 1,
                viewing_public_key: treasury_grant.viewing_public,
                nullifier_key_commitment: treasury_grant.nullifier_commitment,
            };
            let signature = sign(
                crypto,
                &wallet_key,
                &applicant.signing_bytes()?,
                NOV_VIEWING_KEY_CONTEXT_V2,
            )?;
            let claims = [&applicant, &vault];
            let keys = [
                wallet_key.public_key.as_slice(),
                treasury_grant.controller.as_slice(),
            ];
            let signatures = [signature.as_slice(), treasury_grant.signature.as_slice()];
            let authorities = [
                ExpectedNovRecipientAuthority {
                    chain_id: chain,
                    genesis: &genesis,
                    account: &account,
                    active: true,
                    authorization_epoch: 1,
                    management_key_ref: binding.receiving_key_ref,
                },
                ExpectedNovRecipientAuthority {
                    chain_id: chain,
                    genesis: &genesis,
                    account: &treasury,
                    active: true,
                    authorization_epoch: 1,
                    management_key_ref: spend_key_ref_v1(keys[1])?,
                },
            ];
            let certs: [_; 2] = std::array::from_fn(|i| SignedNovViewingKey {
                claim: claims[i],
                controller_public_key: keys[i],
                signature: signatures[i],
            });
            let pins = RewardContext {
                chain,
                genesis,
                parent: parent.state_root,
                position: UcaOriginV1 {
                    height: target,
                    index: 0,
                },
                prior_count,
                treasury,
            };
            let recovery = aoem_bindings::genesis_pair::RecoveryQualification::load()?;
            // The unprotected fixture remains available for tests without a Windows
            // wallet. Never run its prover when the protected SDK is selected.
            let fixture = |certs: [SignedNovViewingKey<'_>; 2]| -> Result<Vec<u8>> {
                let (prepared, proofs) = PreparedEnrollmentReward::prepare_with_recovery(
                    crypto,
                    &pins,
                    &request,
                    [(&authorities[0], &certs[0]), (&authorities[1], &certs[1])],
                    |public, witness| {
                        let start = Instant::now();
                        let proof = recovery.prove_checked(public, witness)?;
                        println!(
                            "H{target} serial HPKE prove_checked_us={}",
                            start.elapsed().as_micros()
                        );
                        Ok(proof)
                    },
                )?;
                let prover = aoem_bindings::genesis_pair::Qualification::load()?;
                let pair_start = Instant::now();
                let frame = prepared.with_local_witness(|public, epoch, witness| {
                    let mut proof = [0; 27968];
                    ensure!(
                        prover.prove_reward(public, epoch, witness, &mut proof)?,
                        "reward proof generation failed"
                    );
                    let mut frame = public.to_vec();
                    frame.extend(Sha256::digest(b"NOV-H2-pair-v1/qualification/k13"));
                    frame.extend((proof.len() as u32).to_be_bytes());
                    frame.extend(proof);
                    Ok(frame)
                })?;
                println!(
                    "H{target} pair_prove_frame_us={}",
                    pair_start.elapsed().as_micros()
                );
                let input = novovm_wallet::enrollment_reward::EnrollmentRewardPacket {
                    request: &request,
                    recipients: certs,
                    frame: &frame,
                    recovery_proofs: [&proofs[0], &proofs[1]],
                };
                input.assemble(
                    owner,
                    &pins,
                    economic_pin,
                    [&authorities[0], &authorities[1]],
                    |public, epoch, proof| prover.verify_reward(public, epoch, proof),
                    |instance, proof| recovery.verify(instance, proof),
                )
            };
            #[cfg(not(windows))]
            let raw = fixture(certs)?;
            #[cfg(windows)]
            let raw = if let Some(dir) = &wallet_dir {
                use novovm_wallet::enrollment_reward::{
                    reopen_windows_enrollment, EnrollmentRewardRequest,
                };
                let path = dir.join("enrollment.sealed");
                let make = |recipients| EnrollmentRewardRequest {
                    request: &request,
                    context: &pins,
                    economic_pin,
                    authorities: [&authorities[0], &authorities[1]],
                    recipients,
                };
                let wrong = novovm_wallet::NovNoteViewingKeyV1::generate()?;
                let wrong_certs = std::array::from_fn(|i| SignedNovViewingKey {
                    claim: claims[i],
                    controller_public_key: keys[i],
                    signature: signatures[i],
                });
                ensure!(
                    make(wrong_certs)
                        .prove_and_store_windows(owner, &wrong, &path)
                        .is_err()
                        && !path.try_exists()?,
                    "wrong key published the enrollment"
                );
                let start = Instant::now();
                let classic = (prior_count == 0 || cfg!(feature = "isolated-classic-reward"))
                    && std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_DESTINATION").is_some();
                let raw = if classic {
                    windows_wallet::check_first_destination(
                        make(certs),
                        owner,
                        crypto,
                        &user_view,
                        dir,
                        enrollment_state,
                    )?
                } else {
                    make(certs).prove_and_store_windows(owner, &user_view, &path)?
                };
                if classic {
                    println!("H{target} isolated enrollment with custody, verification and rejection checks total_us={} packet_bytes={}", start.elapsed().as_micros(), raw.len());
                } else {
                    println!(
                        "H{target} SDK prove_store_us={}",
                        start.elapsed().as_micros()
                    );
                }
                let reopened = reopen_windows_enrollment(&path, &request, &user_view)?;
                ensure!(
                    reopened.as_slice()
                        == packet::decode(&raw)?
                            .recipient
                            .as_ref()
                            .map_or(raw.as_slice(), |r| r.inner),
                    "SDK packet differs from protected readback"
                );
                if let Some(ctl) =
                    std::env::var_os("NOVOVM_UCA_VERIFY_REWARD_CTL").filter(|_| prior_count == 0)
                {
                    windows_wallet::check_installed_reward(
                        &ctl,
                        enrollment_state,
                        dir,
                        &request,
                        &reopened,
                        pins.parent,
                    )?;
                }
                raw
            } else {
                ensure!(
                    std::env::var_os("NOVOVM_UCA_VERIFY_REWARD_CTL").is_none(),
                    "protected wallet directory required"
                );
                fixture(certs)?
            };
            let decoded = packet::decode(&raw)?;
            let instances = decoded.recovery_instances(pins.prior_count)?;
            let pair = decoded.recovery_proofs.context("missing proof pair")?;
            println!(
                "H{target} enrollment_prepare_us={}",
                enrollment_started.elapsed().as_micros()
            );
            for i in 0..2 {
                let start = Instant::now();
                ensure!(
                    recovery.verify(&instances[i], pair[i])?,
                    "proof failed round trip"
                );
                println!(
                    "H{target} resident_verify_us={}",
                    start.elapsed().as_micros()
                );
                ensure!(
                    !recovery.verify(&instances[i], pair[1 - i])?,
                    "accepted swapped proof"
                );
                let mut bad = pair[i].to_vec();
                bad[0] ^= 1;
                ensure!(
                    !recovery.verify(&instances[i], &bad)?,
                    "accepted corrupt proof"
                );
            }
            println!(
                "H{target} signed enrollment with NVRWD001, two outputs and grants: {} bytes",
                raw.len()
            );
            let outputs: [_; 2] = std::array::from_fn(|i| {
                crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::IssueOutput {
                output: decoded.outputs[i],
                recovery_ciphertext: decoded.ciphertexts[i].to_vec(),
            }
            });
            (raw, outputs)
        };
        Ok((
            root,
            device,
            wallet_key,
            signed,
            user_view,
            raw,
            reward_note,
            fee_note,
        ))
    };
    #[cfg(all(windows, feature = "isolated-classic-reward"))]
    let prepared = if std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS").as_deref() == Ok("resume-h1")
    {
        ensure!(
            enroll_node && target == 2,
            "only the retained first applicant may resume"
        );
        windows_wallet::resume_approved(
            owner,
            crypto,
            wallet_dir.as_deref().context("missing original wallet")?,
            enrollment_state,
            &configs[2],
            context.chain_id,
            parent.state_root,
            economic_pin,
        )?
    } else {
        prepare()?
    };
    #[cfg(not(all(windows, feature = "isolated-classic-reward")))]
    let prepared = prepare()?;
    let (root, device, wallet_key, signed, user_view, raw, reward_note, fee_note) = prepared;
    let (first, binding) = signed.check_shape()?;
    let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root.public_key);
    let mut corrupted = signed.clone();
    corrupted.receiving_signature[0] ^= 1;
    let replacement = crypto.generate_keypair()?;
    let replacement_binding =
        SignedEconomicEnrollmentV1::binding(&first, &replacement.public_key, None)?;
    let mut redirected = signed.clone();
    redirected.receiving_signature = sign(
        crypto,
        &replacement,
        &replacement_binding.signing_bytes()?,
        ENROLLMENT_RECEIVING_CONTEXT,
    )?;
    redirected.receiving_public_key = replacement.public_key;
    for rejected in [corrupted.encode()?, redirected.encode()?] {
        submit(nodes, &mut clients[0], &rejected)?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(
                Instant::now() < deadline,
                "modified receiving authorization was not rejected"
            );
            let state = query(
                nodes,
                &mut clients[0],
                client::uca_registration_status_query(&rejected)?,
            )?;
            if state == Answer::UcaRegistration(RegistrationStatusV1::RetryVerification) {
                break;
            }
        }
    }
    assert!(nodes
        .iter()
        .all(|node| node.node.controller.parent().height == target - 1));
    let proposer_index = |round| -> Result<usize> {
        let id = nodes[0].node.validators.leader(target, round)?;
        for (i, member) in configs[0].genesis.validators.iter().enumerate() {
            if novovm_consensus::round_bft::wire::Validator::new(&member.public_key, member.weight)?
                .id()
                == id
            {
                return Ok(i);
            }
        }
        anyhow::bail!("proposer missing from validator roster")
    };
    for round in 0..4 {
        let index = proposer_index(round)?;
        println!(
            "H{target} R{round} proposer={index} bootstrap_only={}",
            nodes[index].node.bootstrap_limited()
        );
    }
    let bootstrap = nodes[1].node.bootstrap_limited();
    if bootstrap {
        let rejected = nodes[1].status()["gossip_rejected_inputs"]
            .as_u64()
            .unwrap_or_default();
        submit(nodes, &mut clients[1], &raw)?;
        println!("H{target} bootstrap carrier delivered reward envelope");
        let deadline = Instant::now() + TIMEOUT;
        while nodes[1].status()["gossip_rejected_inputs"]
            .as_u64()
            .unwrap_or_default()
            == rejected
        {
            ensure!(
                Instant::now() < deadline,
                "bootstrap did not reject ordinary enrollment after genesis"
            );
            tick(nodes)?;
        }
        assert_eq!(nodes[1].node.controller.parent().height, target - 1);
        println!("V14 bootstrap refused ordinary enrollment after founder activation at H1");
    }
    let start = Instant::now();
    let deadline = start + TIMEOUT;
    for node in nodes.iter_mut() {
        node.start_registration_load_trace(start);
    }
    if !bootstrap {
        submit(nodes, &mut clients[1], &raw)?;
    }
    if prior_count > 0 {
        ensure!(
            !nodes[2].node.bootstrap_limited(),
            "missing finalized H2 operator grant"
        );
        submit(nodes, &mut clients[2], &raw)?;
    }
    submit(nodes, &mut clients[0], &raw)?;
    // Transport success does not imply admission. Query the exact signed
    // request, not the global pending count (other registrations may race).
    let mut received = false;
    let mut verified = false;
    let mut observed_round = None;
    let finalized_hash = loop {
        let round = nodes[0].node.controller.round();
        if observed_round != Some(round) {
            observed_round = Some(round);
            for (i, node) in nodes.iter().enumerate() {
                println!("H{target} elapsed_us={} validator={i} round={} local_proposer={} bootstrap_only={}",start.elapsed().as_micros(),node.node.controller.round(),node.node.controller.is_local_leader()?,node.node.bootstrap_limited());
            }
        }
        if Instant::now() >= deadline {
            for (i, node) in nodes.iter().enumerate() {
                let controller = &node.node.controller;
                eprintln!("H{target} validator={i} height={} round={} leader={} bootstrap={} rejected={} phases_us_height_round={:?}",
                    controller.parent().height,controller.round(),controller.is_local_leader()?,
                    node.node.bootstrap_limited(),node.status()["gossip_rejected_inputs"],
                    node.registration_load_milestones());
            }
            anyhow::bail!("H{target} registration stalled before finality (received={received}, verified={verified})");
        }
        let status = match query(
            nodes,
            &mut clients[0],
            client::uca_registration_status_query(&raw)?,
        )? {
            Answer::UcaRegistration(status) => status,
            Answer::Error(
                novovm_protocol::native_query::QueryError::Busy
                | novovm_protocol::native_query::QueryError::Unavailable,
            ) => {
                // Retry only the read within the original deadline. Never resubmit.
                tick(nodes)?;
                continue;
            }
            _ => anyhow::bail!("unexpected H{target} registration response"),
        };
        match status {
            RegistrationStatusV1::NotRecent => {}
            RegistrationStatusV1::Received => received = true,
            RegistrationStatusV1::Verified => verified = true,
            RegistrationStatusV1::Finalized { height, block_hash } => {
                ensure!(height == target, "unexpected reward enrollment height");
                break block_hash;
            }
            failure => {
                ensure!(
                    nodes
                        .iter()
                        .all(|n| n.node.controller.parent().height == target - 1),
                    "H{target} head changed despite registration rejection"
                );
                anyhow::bail!("H{target} registration rejected before publication ({failure:?}, verified={verified})");
            }
        }
    };
    let paid_heads = heads(nodes, clients, target, 0)?;
    assert_eq!(paid_heads[0].block_hash, finalized_hash);
    assert!(paid_heads.iter().all(|head| head == &paid_heads[0]));
    let through_heads = start.elapsed();
    ensure!(
        through_heads < TIMEOUT,
        "reward finality exceeded the submission deadline"
    );
    let ingress_count = 1 + usize::from(!bootstrap) + usize::from(prior_count > 0);
    println!("H{target} identical_envelope_ingresses={ingress_count} accepted_submit_through_heads_us={}", through_heads.as_micros());
    println!(
        "H{target} four validators finalized the same reward block, root={:?}",
        paid_heads[0].state_root
    );
    for (index, node) in nodes.iter().enumerate() {
        let status = node.status();
        println!(
            "H{target} validator={index} cumulative archive={} warm={}",
            status["archive_projection_blocks"], status["warm_projection_blocks"]
        );
    }
    clients.clear();
    shutdown(std::mem::take(nodes))?;
    (*nodes, *clients) = reopen(configs, client_identity)?;
    assert_eq!(heads(nodes, clients, target, 0)?, paid_heads);
    println!("H{target} four Existing stores reopened at the same certified heads");
    // Replay the exact carrier at the new tip. A cached RPC success alone
    // would not exercise the certified parent and position check.
    let mut next = nodes[0].node.template;
    next.parent_state_root = paid_heads[0].state_root;
    next.height = target + 1;
    let replay =
        crate::native_pipeline::business::uca_registration::origin_batch::OriginPlan::prepare(
            vec![raw.clone()],
            next,
            &configs[0].genesis.policy,
            crate::native_pipeline::execution::plan::PlanBudget {
                transactions: 1,
                transaction_bytes: raw.len(),
                body_bytes: raw.len(),
                access_keys: nodes[0].node.pipeline.capture_budget().keys,
            },
            owner,
            None,
        )
        .err()
        .context("duplicate reward accepted at next tip")?;
    ensure!(
        replay
            .to_string()
            .contains("reward differs from certified enrollment position or parent"),
        "unexpected duplicate denial: {replay}"
    );
    assert_eq!(heads(nodes, clients, target, 0)?, paid_heads);
    println!("H{target} replay denied by certified parent and position");
    let state = authority_proof::read_certified_state(
        nodes,
        paid_heads[0].state_root,
        Instant::now() + TIMEOUT,
    )?;
    if prior_count != 0 {
        use crate::native_pipeline::{
            business::{
                nov_privacy::note_state::private_economy, uca_registration::paid_enrollment,
            },
            state::tree::read_state_value,
        };
        let head = paid_heads[0].state_root;
        let read = |k: &[u8]| read_state_value(&state, head, k);
        let account = binding.receiving_account()?;
        let (record, key) = paid_enrollment::read_current_credential(
            context.chain_id,
            &context.genesis_config_commitment,
            ProofPositionV2::receiving(UcaOriginV1 {
                height: target,
                index: 0,
            }),
            read,
        )?;
        assert_eq!(record.account, account);
        let authenticated = check_consecutive_sources(
            &state,
            (target, head),
            context.chain_id,
            context.genesis_config_commitment,
            account,
            treasury,
            first_packet
                .as_deref()
                .context("missing first enrollment")?,
            &raw,
        )?;
        assert_eq!(authenticated.output, reward_note.output);
        #[cfg(all(windows, feature = "isolated-classic-reward"))]
        windows_wallet::open_certified_recipient(
            owner,
            wallet_dir.as_deref().context("missing applicant custody")?,
            &raw,
            context.chain_id,
            context.genesis_config_commitment,
        )?;
        assert_eq!(
            record.enrollment_hash,
            <[u8; 32]>::from(Sha256::digest(&raw))
        );
        assert_eq!(key, signed.receiving_public_key);
        assert_eq!(
            private_economy::verified_supply(economic_pin, read)?,
            (
                prior_count + 1,
                2 * GENESIS_ALLOCATION_ATOMS
                    + novovm_protocol::native_economics::enrollment_issuance_atoms(
                        prior_count + 1
                    )?,
                u128::from(prior_count + 1) * NOV_ATOMS_PER_NOV,
                0
            )
        );
        for (note, recipient, view, amount, wrong) in [
            (
                &reward_note,
                account,
                &user_view,
                novovm_protocol::native_economics::enrollment_amounts(
                    prior_count,
                    novovm_protocol::native_economics::EnrollmentFeeSource::Reward,
                )?
                .recipient_atoms,
                treasury,
            ),
            (
                &fee_note,
                treasury,
                treasury_view,
                NOV_ATOMS_PER_NOV,
                account,
            ),
        ] {
            let issued = if recipient == account {
                &authenticated
            } else {
                &private_economy::read_issued_recovery_v1(
                    &state,
                    head,
                    context.chain_id,
                    context.genesis_config_commitment,
                    note.output.note_commitment,
                )?
            };
            assert_eq!(issued.output, note.output);
            let open = |who: &AccountId| {
                novovm_wallet::recover_private_note(
                    context.chain_id,
                    &context.genesis_config_commitment,
                    who,
                    view,
                    &issued.output,
                    &issued.recovery_ciphertext,
                )
            };
            assert_eq!(open(&recipient)?.amount, amount);
            assert!(open(&wrong).is_err());
        }
        println!("H{target} cold certified supply count={}, same packet credited once; reward, treasury, credential and wrong-owner rejection checked",prior_count+1);
        #[cfg(all(windows, feature = "isolated-classic-reward"))]
        if std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS").as_deref() == Ok("ring")
            && prior_count + 1 < novovm_exec::resident::classic_privacy::RING_SIZE as u64
        {
            let header = header_at(nodes, &mut clients[0], target)?;
            *snapshot = offline_authorities(
                &configs[0],
                nodes[0].node.validators.hash(),
                parent,
                target,
                &header,
                &state,
            )?
            .0;
        }
        return Ok(());
    }
    let header = header_at(nodes, &mut clients[0], 2)?;
    let (_offline_dir, producer, verifier) = offline_authorities(
        &configs[0],
        nodes[0].node.validators.hash(),
        parent,
        2,
        &header,
        &state,
    )?;
    let [enrollment, receiving] = producer
        .prove_economic_enrollment(&raw)?
        .context("paid enrollment origin missing from synchronized state")?;
    let identity = verifier.verify_first_enrollment(&raw, &enrollment)?;
    let network = ApplicationGrantSelectorV1::novonet_self_device(
        context.chain_id,
        context.genesis_config_commitment,
        identity.device_scope.identity.clone(),
        &device.public_key,
    );
    assert_eq!(
        identity.initial_device_scopes.len(),
        if used_node_operator { 1 } else { 2 }
    );
    assert!(identity.initial_device_scopes.contains(&network));
    let wallet = verifier.verify_paid_receiving(&raw, &receiving)?;
    assert_eq!(wallet.asset_public_key, signed.receiving_public_key);
    assert_eq!(wallet.owner_number, identity.number);
    let identity_position = identity
        .position
        .context("missing identity proof position")?;
    assert_eq!(
        identity_position.transaction(),
        wallet.position.transaction()
    );
    assert_eq!(identity_position.proof_index, 0);
    assert_eq!(wallet.position.proof_index, 1);
    assert_eq!(wallet.enrollment_id, identity.enrollment_id);
    let address = producer.resolve_uca_address(&identity.number)?;
    assert_eq!(address.identity, first.intent.registration.identity);
    let by_number = producer.resolve_receiving_number(&wallet.receiving_number)?;
    let by_key = producer.resolve_receiving_public_key(&wallet.asset_public_key)?;
    assert_eq!(by_number.account, by_key.account);
    assert_eq!(by_number.position, by_key.position);
    assert_eq!(by_number.account, wallet.account);
    let node_receiving = producer.verify_node_enrollment(
        &identity.number,
        &device.public_key,
        &wallet.receiving_number,
    )?;
    assert_eq!(node_receiving.account, wallet.account);
    assert_eq!(node_receiving.state_root, wallet.state_root);
    let unrelated_receiving =
        novovm_protocol::uca_receiving_number::UcaReceivingNumberV2::for_enrollment(
            novovm_protocol::native_economics::FOUNDER_UCA_ORIGIN,
        )
        .to_string();
    assert!(producer
        .verify_node_enrollment(&identity.number, &device.public_key, &unrelated_receiving)
        .is_err());
    assert!(producer
        .verify_node_enrollment(
            &identity.number,
            &wallet_key.public_key,
            &wallet.receiving_number
        )
        .is_err());
    let mut wrong_proof_index = receiving.clone();
    wrong_proof_index[24] = 0;
    assert!(verifier
        .verify_paid_receiving(&raw, &wrong_proof_index)
        .is_err());
    let mut wrong_transaction = receiving.clone();
    wrong_transaction[23] ^= 1;
    assert!(verifier
        .verify_paid_receiving(&raw, &wrong_transaction)
        .is_err());

    assert_eq!(wallet.state_root, identity.state_root);
    let height = std::num::NonZeroU64::new(2).unwrap();
    let economics_dir = tempfile::tempdir()?;
    let economics = economics_dir.path().join("economics.nvec");
    let exported = producer.export_native_economics_proof(height, economic_pin, &economics)?;
    assert!(producer
        .export_native_economics_proof(height, economic_pin, &economics)
        .is_err());
    let ledger = verifier.verify_native_economics_file(height, economic_pin, &economics)?;
    assert_eq!(ledger.block_hash, exported.block_hash);
    assert!(verifier
        .verify_native_economics_file(
            std::num::NonZeroU64::new(1).unwrap(),
            economic_pin,
            &economics
        )
        .is_err());
    let mut tampered = std::fs::read(&economics)?;
    *tampered.last_mut().context("empty economic proof")? ^= 1;
    std::fs::write(&economics, tampered)?;
    assert!(verifier
        .verify_native_economics_file(height, economic_pin, &economics)
        .is_err());
    assert_eq!(ledger.state_root, identity.state_root);
    assert_eq!(ledger.nonfounder_count, 1);
    assert_eq!(ledger.identity_fees_atoms, NOV_ATOMS_PER_NOV);
    assert_eq!(
        ledger.issued_atoms,
        2 * GENESIS_ALLOCATION_ATOMS + 50 * NOV_ATOMS_PER_NOV
    );
    assert_eq!(ledger.contribution_atoms, 0);
    assert_eq!(ledger.state_root, paid_heads[0].state_root);
    #[cfg(feature = "wallet-inventory-test")]
    {
        use novovm_wallet::{
            native::{
                funding::{view_existing_inventory, ExistingAccountView, LocalRecoveryBody},
                InstalledNovRecipientState,
            },
            SignedNovViewingKey,
        };
        let profile = _offline_dir.path().join("profile.json");
        let mut resolver = InstalledNovRecipientState::open(
            &profile,
            &format!("{:x}", Sha256::digest(fs::read(&profile)?)),
            &_offline_dir.path().join("producer"),
        )?;
        let envelope = novovm_protocol::native_economics::reward::packet::decode(&raw)?;
        let mut local = ExistingAccountView {
            chain_id: context.chain_id,
            genesis: &context.genesis_config_commitment,
            height: height.get(),
            state_root: &ledger.state_root,
            account: &wallet.account,
            viewing: &user_view,
            credential: SignedNovViewingKey {
                claim: &envelope.claims[0],
                controller_public_key: &wallet_key.public_key,
                signature: envelope.signatures[0],
            },
        };
        let reward = || LocalRecoveryBody::first_reward(&raw);
        let detached = || LocalRecoveryBody {
            output: reward_note.output,
            ciphertext: &reward_note.recovery_ciphertext,
        };
        if let Some(recipient) = &envelope.recipient {
            let certified = resolver.read_account(&wallet.account)?;
            ensure!(
                certified.state_root == ledger.state_root
                    && certified.height == 2
                    && certified.active,
                "wrong installed issuance head"
            );
            let item = resolver.read_local_first_reward(&certified, &raw)?;
            ensure!(
                item.output == reward_note.output
                    && item.recovery_ciphertext == reward_note.recovery_ciphertext,
                "installed recipient differs"
            );
            ensure!(
                resolver
                    .read_local_first_reward(&certified, recipient.inner)
                    .is_err(),
                "installed reader accepted stripped reward"
            );
        }
        let mut inventory = |v: &ExistingAccountView<'_>, rows: &[LocalRecoveryBody<'_>]| {
            view_existing_inventory(&mut resolver, crypto, v, rows)
        };
        if envelope.recipient.is_some() {
            for row in [reward()?, detached()] {
                ensure!(
                    inventory(&local, &[row]).is_err(),
                    "Classic issuance entered legacy inventory"
                );
            }
        } else {
            for row in [reward()?, detached()] {
                let seen = inventory(&local, &[row])?;
                assert_eq!(seen.certified_height, 2);
                assert_eq!(seen.state_root, ledger.state_root);
                assert_eq!(seen.note_count, 1);
                assert_eq!(seen.verified_atoms, 49 * NOV_ATOMS_PER_NOV);
            }
            for rows in [[reward()?, detached()], [detached(), reward()?]] {
                assert!(inventory(&local, &rows)
                    .is_err_and(|e| e.to_string() == "repeated local output"));
            }
        }
        let mut swapped = reward()?;
        swapped.output = fee_note.output;
        assert!(inventory(&local, &[swapped]).is_err());
        local.viewing = treasury_view;
        assert!(inventory(&local, &[reward()?]).is_err());
        local.viewing = &user_view;
        local.state_root = &parent.state_root;
        assert!(inventory(&local, &[reward()?]).is_err());
        if envelope.recipient.is_some() {
            println!("H2 certified Classic issuance checked, legacy inventory rejected");
        } else {
            println!("H2 Wallet SDK verified 49 NOV at finality, duplicate sources in either order, relabel, wrong view and stale root rejected");
        }
    }
    let reward_at = |account: &AccountId, domain| {
        crate::native_pipeline::business::nov_privacy::note_state::private_economy::read_first_reward(
            &state, ledger.state_root, context.chain_id, domain, account, &raw,
        )
    };
    let recovered = reward_at(&wallet.account, context.genesis_config_commitment)?;
    assert_eq!(recovered.output, reward_note.output);
    #[cfg(all(windows, feature = "isolated-classic-reward"))]
    windows_wallet::open_certified_recipient(
        owner,
        wallet_dir.as_deref().context("missing applicant custody")?,
        &raw,
        context.chain_id,
        context.genesis_config_commitment,
    )?;
    if let Some(r) = novovm_protocol::native_economics::reward::packet::decode(&raw)?.recipient {
        use crate::native_pipeline::business::nov_privacy::note_state::private_economy::read_first_reward;
        let read = |body: &[u8]| {
            read_first_reward(
                &state,
                ledger.state_root,
                context.chain_id,
                context.genesis_config_commitment,
                &wallet.account,
                body,
            )
        };
        ensure!(read(r.inner).is_err(), "stripped recipient accepted");
        let mut changed = raw.clone();
        changed[6] ^= 1;
        ensure!(
            read(&changed).is_err(),
            "altered recipient consent accepted"
        );
        let slot = raw.len() - r.inner.len() - r.evidence.len() + 256;
        changed[6] ^= 1;
        changed[slot] ^= 1;
        ensure!(
            read(&changed).is_err(),
            "substituted amount commitment accepted"
        );
    }
    assert!(reward_at(&treasury, context.genesis_config_commitment).is_err());
    let mut foreign = context.genesis_config_commitment;
    foreign[0] ^= 1;
    assert!(reward_at(&wallet.account, foreign).is_err());
    for (note, account, view, amount) in [
        (
            &reward_note,
            wallet.account,
            &user_view,
            49 * NOV_ATOMS_PER_NOV,
        ),
        (&fee_note, treasury, treasury_view, NOV_ATOMS_PER_NOV),
    ] {
        let by_commitment = || {
            crate::native_pipeline::business::nov_privacy::note_state::private_economy::read_issued_recovery_v1(
            &state, ledger.state_root, context.chain_id, context.genesis_config_commitment,
            note.output.note_commitment,
        )
        };
        let packet = novovm_protocol::native_economics::reward::packet::decode(&raw)?;
        let issued = if account == wallet.account && packet.recipient.is_some() {
            ensure!(
                by_commitment().is_err(),
                "Classic output accepted as a legacy note"
            );
            reward_at(&account, context.genesis_config_commitment)?
        } else {
            by_commitment()?
        };
        assert_eq!(issued.output, note.output);
        let restored = novovm_wallet::recover_private_note(
            context.chain_id,
            &context.genesis_config_commitment,
            &account,
            view,
            &issued.output,
            &issued.recovery_ciphertext,
        )?;
        assert_eq!(restored.amount, amount);
        #[cfg(all(windows, feature = "genesis-pair-qualification"))]
        if let Some(dir) = wallet_dir.as_ref().filter(|_| account == wallet.account) {
            windows_wallet::Check {
                chain: context.chain_id,
                genesis: context.genesis_config_commitment,
                account: account.as_bytes().to_vec(),
                keys: [&root, &device, &wallet_key]
                    .map(|key| Sha256::digest(&key.public_key).into()),
                commitment: issued.output.note_commitment,
                digest: issued.output.recovery_ciphertext_digest,
                ciphertext: issued.recovery_ciphertext,
                destination_packet: std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_DESTINATION").map(
                    |_| {
                        Sha256::digest(
                            packet
                                .recipient
                                .as_ref()
                                .map_or(raw.as_slice(), |r| r.inner),
                        )
                        .into()
                    },
                ),
                certified_recipient: packet
                    .recipient
                    .as_ref()
                    .map(|_| Sha256::digest(&raw).into()),
                destination_keys: packet.recipient.as_ref().map(|r| {
                    [
                        r.evidence[64..96].try_into().unwrap(),
                        r.evidence[128..160].try_into().unwrap(),
                    ]
                }),
            }
            .reopen(dir)?;
        }
    }
    println!("H2 finalized both proofs and both recipients recovered their private notes");
    if enroll_node {
        *snapshot = _offline_dir;
        *first_packet = Some(raw.clone());
        ensure!(
            nodes[2].node.bootstrap_limited(),
            "unregistered transport already serving"
        );
        let path = configs[2]
            .novonet_config_file
            .as_deref()
            .context("operator bootstrap config")?;
        let seed = configs[0]
            .novonet_config_file
            .as_deref()
            .context("founder network config")?;
        let formal: serde_json::Value = serde_json::from_slice(&fs::read(seed)?)?;
        let mut network: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        network["uca_bootstrap_only"] = false.into();
        network["uca_number"] = identity.number.clone().into();
        network["discovery_seeds"] = formal["discovery_seeds"].clone();
        let path = path.with_extension("enrolled.json");
        fs::write(&path, serde_json::to_vec(&network)?)?;
        configs[2].novonet_config_file = Some(path);
        clients.clear();
        shutdown(std::mem::take(nodes))?;
        (*nodes, *clients) = reopen(configs, client_identity)?;
        assert_eq!(heads(nodes, clients, 2, 0)?, paid_heads);
        ensure!(
            !nodes[2].node.bootstrap_limited() && nodes[1].node.bootstrap_limited(),
            "wrong H2 operator scope"
        );
        println!("H2 second protected transport restored its own finalized grant; bootstrap peer remained restricted");
    }
    #[cfg(feature = "genesis-pair-qualification")]
    if flow == FixtureFlow::RewardSpendReview {
        let FounderReview {
            genesis_outputs,
            founder,
            founder_key,
            founder_view,
        } = review.context("missing founder review materials")?;
        let result = reward_spend::review(
            crypto,
            &configs[0].genesis.policy,
            &state,
            economic_pin,
            ledger.state_root,
            ledger.block_hash,
            nodes[0].node.template,
            &raw,
            &wallet_key,
            &user_view,
            &device,
            founder,
            founder_key,
            founder_view,
            treasury_view,
        );
        assert_eq!(heads(nodes, clients, 2, 0)?, paid_heads);
        if let Some(bundle) = result? {
            let mut expected = None;
            for (i, head) in paid_heads.iter().enumerate() {
                let local = authority_proof::read_certified_state(
                    &mut nodes[i..=i],
                    head.state_root,
                    Instant::now() + TIMEOUT,
                )?;
                let directory = reward_spend::preview_directory(
                    &local,
                    head.state_root,
                    context.chain_id,
                    context.genesis_config_commitment,
                    [
                        genesis_outputs[0],
                        genesis_outputs[1],
                        reward_note.output,
                        fee_note.output,
                    ],
                )?;
                let pins = (
                    directory,
                    bundle.verify_at(
                        crypto,
                        &configs[i].genesis.policy,
                        &treasury,
                        &local,
                        head,
                        nodes[i].node.template,
                    )?,
                );
                if let Some(previous) = expected.replace(pins) {
                    ensure!(previous == pins, "inconsistent H3 review");
                }
                println!("H3 reopened validator={i} directory+parent+fee+signature+ten+delivery+plan verified admission=false");
            }
            ensure!(paid_heads.len() == 4, "expected four cold stores");
            assert_eq!(heads(nodes, clients, 2, 0)?, paid_heads);
        }
        return Ok(());
    }
    if flow == FixtureFlow::RewardFinality {
        return Ok(());
    }
    let key = crypto.generate_keypair()?;
    assert!(producer.verify_enrollment_voucher(&key.public_key).is_err());
    let voucher_key_ref = spend_key_ref_v1(&key.public_key)?;
    let voucher = novovm_protocol::native_economics::EnrollmentSponsorIntent::for_voucher(
        context.chain_id,
        &context.genesis_config_commitment,
        voucher_key_ref,
    )?;
    let third_parent = nodes[0].node.controller.parent();
    assert_eq!(third_parent.height, 2);
    let intent = novovm_protocol::uca_spend::AssetSpendIntentV3 {
        authority: novovm_protocol::uca_spend::AssetSpendAuthorityV3::Controller,
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        payer: wallet.account.as_bytes().to_vec(),
        authorization_epoch: 1,
        spend_key_ref: spend_key_ref_v1(&wallet.asset_public_key)?,
        recipient: voucher.payer.as_bytes().to_vec(),
        asset: novovm_protocol::uca_spend::NATIVE_NOV_ASSET,
        amount: NOV_ATOMS_PER_NOV,
        max_fee: NOV_ATOMS_PER_NOV,
        nonce: 0,
        not_before_height: 3,
        expires_at_height: 12,
        authority_update: None,
        recipient_creation: Some(
            novovm_protocol::native_economics::EnrollmentSponsorIntent::voucher_account_creation(
                voucher_key_ref,
            ),
        ),
    };
    let funded = owner.asset_spend_signer_v3()?.sign(
        intent,
        &wallet_key.public_key,
        &wallet_key.expanded_secret_key,
    )?;
    if nodes[1].node.bootstrap_limited() {
        let rejected = nodes[1].status()["gossip_rejected_inputs"]
            .as_u64()
            .unwrap_or_default();
        super::super::super::send(nodes, &mut clients[1], &funded, 0, 0)?;
        let deadline = Instant::now() + TIMEOUT;
        while nodes[1].status()["gossip_rejected_inputs"]
            .as_u64()
            .unwrap_or_default()
            == rejected
        {
            ensure!(
                Instant::now() < deadline,
                "bootstrap admitted or dropped the asset input silently"
            );
            tick(nodes)?;
        }
        assert_eq!(nodes[1].node.controller.parent().height, 2);
        println!(
            "V14 bootstrap refused a genuine client asset transfer before application admission"
        );

        use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
        let signed = funded.encode()?;
        let batch = Arc::new(AssetSpendBatchV3::from_raw(
            std::slice::from_ref(&signed),
            AssetSpendBatchLimitsV3 {
                transactions: 1,
                transaction_bytes: signed.len(),
                body_bytes: signed.len() + MAX_SIGNED_SPEND_BYTES,
            },
        )?);
        let recovery_dir = tempfile::tempdir()?;
        let recovery_path = recovery_dir.path().join("pending.nuas");
        let bytes = batch.encode()?;
        fs::write(&recovery_path, &bytes)?;
        let mut recovery = Some(rpc::PendingAssetRecovery::load(
            StartMode::Existing,
            &recovery_path,
            Sha256::digest(&bytes).into(),
        )?);
        let error = nodes[1]
            .poll_pending_asset_recovery(&mut recovery, Instant::now())
            .err()
            .context("bootstrap admitted a local pending asset recovery")?;
        ensure!(
            error
                .to_string()
                .contains("requires a formally authorized V14 device"),
            "{error:#}"
        );
        assert_eq!(nodes[1].node.controller.parent().height, 2);
        println!("V14 bootstrap refused the signed pending asset recovery input");

        let target = nodes[1].node.transport_identity();
        let requested = (0..nodes[2].node.controller.peer_count())
            .map(|peer| {
                Ok(nodes[2].node.controller.peer_transport_key(peer)? == target.public_key())
            })
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(requested.iter().filter(|selected| **selected).count(), 1);
        let message = nodes[2].node.controller.uca_transactions_message(batch)?;
        let rejected = nodes[1].status()["gossip_rejected_inputs"]
            .as_u64()
            .unwrap_or_default();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if nodes[2]
                .node
                .controller
                .try_submit_transactions_to(&message, &requested)?
                .is_some()
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "validator peer could not reserve the fixture submission"
            );
            tick(nodes)?;
        }
        while nodes[1].status()["gossip_rejected_inputs"]
            .as_u64()
            .unwrap_or_default()
            == rejected
        {
            ensure!(
                Instant::now() < deadline,
                "bootstrap did not reject an ordinary validator pool input"
            );
            tick(nodes)?;
        }
        assert_eq!(nodes[1].node.controller.parent().height, 2);
        println!("V14 bootstrap also refused the signed asset transfer on the authenticated validator transaction pool lane");
    }
    super::super::super::send(nodes, &mut clients[0], &funded, 0, 0)?;
    let finalized = heads(nodes, clients, 3, 0)?;
    assert!(finalized.iter().all(|head| *head == finalized[0]));
    let header = header_at(nodes, &mut clients[0], 3)?;
    let state = authority_proof::read_certified_state(
        nodes,
        finalized[0].state_root,
        Instant::now() + TIMEOUT,
    )?;
    let (_voucher_dir, funded_authority, _) = offline_authorities(
        &configs[0],
        nodes[0].node.validators.hash(),
        third_parent,
        3,
        &header,
        &state,
    )?;
    let ready = funded_authority.verify_enrollment_voucher(&key.public_key)?;
    assert_eq!(ready.account, voucher.payer);
    assert_eq!(ready.certified_height, 3);
    assert_eq!(ready.state_root, finalized[0].state_root);
    println!("H3 finalized a one-NOV funding transfer to the dedicated voucher; client confirmed funding at the same state root");

    let replacement_key = crypto.generate_keypair()?;
    let replacement_selector = ApplicationGrantSelectorV1::novonet_self_device(
        context.chain_id,
        context.genesis_config_commitment,
        identity.device_scope.identity.clone(),
        &replacement_key.public_key,
    );
    let parent = nodes[0].node.controller.parent();
    let replacement_height = parent.height + 1;
    let rules = nodes[0].node.business_context(replacement_height);
    let phone_recovery =
        crate::native_pipeline::business::uca_registration::supports_phone_recovery(&rules)
            && !used_node_operator;
    let phone_replacement =
        crate::native_pipeline::business::uca_registration::supports_phone_replacement(&rules)
            && !used_node_operator;
    let replacement_intent = if phone_recovery {
        let intent = funded_authority.prepare_recovered_phone_replacement(
            &identity.number,
            &replacement_key.public_key,
            replacement_height + 8,
        )?;
        assert_eq!(intent.selector, network);
        assert!(funded_authority
            .verify_phone_replacement_state(&identity.number, &intent)
            .is_err());
        intent
    } else if phone_replacement {
        assert!(funded_authority
            .prepare_recovered_phone_replacement(
                &identity.number,
                &replacement_key.public_key,
                replacement_height + 8,
            )
            .is_err());
        let intent = funded_authority.prepare_phone_replacement(
            &identity.number,
            &device.public_key,
            &replacement_key.public_key,
            replacement_height + 8,
        )?;
        assert!(funded_authority
            .verify_phone_replacement_state(&identity.number, &intent)
            .is_err());
        intent
    } else {
        ApplicationGrantIntentV1 {
            selector: network.clone(),
            issuer_key_ref: key_ref.as_slice().try_into()?,
            expected_revision: 1,
            valid_from_height: replacement_height,
            valid_until_height: replacement_height + 8,
            action: ApplicationGrantActionV1::Authorize {
                not_before_height: replacement_height,
                expires_at_height: novovm_protocol::uca_application::APPLICATION_GRANT_NO_EXPIRY,
            },
        }
        .into_device_replacement(replacement_selector.device, 0)?
    };
    let replacement = owner.application_grant_signer_v1()?.sign(
        replacement_intent,
        &root.public_key,
        &root.expanded_secret_key,
    )?;
    send_application(nodes, &mut clients[0], &replacement)?;
    let replaced = heads(nodes, clients, replacement_height, 0)?;
    assert!(replaced.iter().all(|head| *head == replaced[0]));
    let old_grants = grant_views(nodes, clients, &network, replacement_height)?;
    let new_grants = grant_views(nodes, clients, &replacement_selector, replacement_height)?;
    assert!(old_grants
        .iter()
        .all(|grant| grant.revoked && grant.revision == 2));
    assert!(new_grants.iter().all(|grant| !grant.revoked
        && grant.revision == 1
        && grant.state_root == replaced[0].state_root));
    let header = header_at(nodes, &mut clients[0], replacement_height)?;
    let state = authority_proof::read_certified_state(
        nodes,
        replaced[0].state_root,
        Instant::now() + TIMEOUT,
    )?;
    let (_dir, mut current, _) = offline_authorities(
        &configs[0],
        nodes[0].node.validators.hash(),
        parent,
        replacement_height,
        &header,
        &state,
    )?;
    assert!(current
        .verify_node_enrollment(
            &identity.number,
            &device.public_key,
            &wallet.receiving_number
        )
        .is_err());
    let recovered = current.verify_node_enrollment(
        &identity.number,
        &replacement_key.public_key,
        &wallet.receiving_number,
    )?;
    assert_eq!(recovered.number, wallet.receiving_number);
    assert_eq!(recovered.account, wallet.account);
    assert_eq!(recovered.certified_height, replacement_height);
    assert_eq!(recovered.state_root, replaced[0].state_root);
    if phone_replacement {
        let checked =
            current.verify_phone_replacement_state(&identity.number, &replacement.intent)?;
        assert_eq!(checked.certified_height, replacement_height);
        assert_eq!(checked.state_root, replaced[0].state_root);
        let old_chat = ApplicationGrantSelectorV1::novochat_self_device(
            context.chain_id,
            context.genesis_config_commitment,
            identity.device_scope.identity.clone(),
            &device.public_key,
        );
        let new_chat = ApplicationGrantSelectorV1::novochat_self_device(
            context.chain_id,
            context.genesis_config_commitment,
            identity.device_scope.identity.clone(),
            &replacement_key.public_key,
        );
        assert!(current.read_current_device_grant(old_chat).is_err());
        let new = current.read_current_device_grant(new_chat)?;
        assert_eq!(new.state_root, checked.state_root);
        assert_eq!(new.revision, 1);
        println!("Four validators finalized H4; offline client certified both revoked and both active grants at one root");
    }
    println!("H4 finalized atomic NOVONET device replacement; node enrollment rejects the old device and preserves the UCA and receiving account");

    check_native_uca_locator(
        owner,
        &current,
        (
            context.chain_id,
            context.genesis_config_commitment,
            context.protocol_commitment,
        ),
        identity_position,
        replacement_key,
        device,
        nodes,
    )?;
    if phone_recovery {
        let third = crypto.generate_keypair()?;
        let parent = nodes[0].node.controller.parent();
        let height = parent.height + 1;
        let second = current.prepare_recovered_phone_replacement(
            &identity.number,
            &third.public_key,
            height + 8,
        )?;
        assert_eq!(second.selector, replacement_selector);
        let signed = owner.application_grant_signer_v1()?.sign(
            second,
            &root.public_key,
            &root.expanded_secret_key,
        )?;
        send_application(nodes, &mut clients[0], &signed)?;
        let heads = heads(nodes, clients, height, 0)?;
        assert!(heads.iter().all(|head| *head == heads[0]));
        let header = header_at(nodes, &mut clients[0], height)?;
        let state = authority_proof::read_certified_state(
            nodes,
            heads[0].state_root,
            Instant::now() + TIMEOUT,
        )?;
        let (_dir, next, _) = offline_authorities(
            &configs[0],
            nodes[0].node.validators.hash(),
            parent,
            height,
            &header,
            &state,
        )?;
        let checked = next.verify_phone_replacement_state(&identity.number, &signed.intent)?;
        assert_eq!(checked.state_root, heads[0].state_root);
        let receiving = next.verify_node_enrollment(
            &identity.number,
            &third.public_key,
            &wallet.receiving_number,
        )?;
        assert_eq!(receiving.number, wallet.receiving_number);
        assert_eq!(receiving.account, wallet.account);
        println!("Four validators finalized both successive recovery replacements; cold client resolved the prior phone from certified state without any old key");
    }
    Ok(())
}

fn sign_ordinary_node_operator(
    ctl: &std::ffi::OsStr,
    state: &std::path::Path,
    chain: u64,
    crypto: &MldsaRuntime,
    keys: [&MldsaKeyPair; 3],
) -> Result<novovm_protocol::native_economics::SignedEconomicEnrollmentV1> {
    use novovm_relay::purpose_keys::{generate_mldsa, PurposeKeyMaterialV3, PurposeV1};
    use std::process::Command;

    let profile = state.join("profile.json");
    let pin = format!("{:x}", Sha256::digest(fs::read(&profile)?));
    let roles = [
        (PurposeV1::Identity, "--identity-key-file"),
        (PurposeV1::Transport, "--device-key-file"),
        (PurposeV1::AssetManagement, "--receiving-key-file"),
    ];
    let custody = state.join("node-enrollment-custody");
    let mut directory = fs::DirBuilder::new();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(&custody)?;
    let mut paths = Vec::new();
    for ((purpose, flag), key) in roles.into_iter().zip(keys) {
        let path = custody.join(format!("{purpose:?}.sealed"));
        generate_mldsa(
            &path,
            purpose,
            chain,
            || PurposeKeyMaterialV3::new(key.public_key.clone(), key.expanded_secret_key.clone()),
            |public, secret, message| {
                crypto.sign(public, secret, message, purpose.pair_context())?;
                Ok(())
            },
        )?;
        paths.push((flag, path));
    }
    let command = || {
        let mut cmd = Command::new(ctl);
        cmd.args(["native-genesis", "node-enrollment", "--treasury-account"])
            .arg("02".repeat(32))
            .arg("--profile")
            .arg(&profile)
            .arg("--profile-sha256")
            .arg(&pin)
            .arg("--state-dir")
            .arg(state.join("producer"));
        for (flag, path) in &paths {
            cmd.arg(flag).arg(path);
        }
        cmd
    };
    let planned = command().output()?;
    ensure!(
        planned.status.success(),
        "node enrollment review failed: {}",
        String::from_utf8_lossy(&planned.stderr)
    );
    let review: serde_json::Value = serde_json::from_slice(&planned.stdout)?;
    assert_eq!(review["data"]["enrollment"]["verified_height"], 1);
    assert_eq!(review["data"]["enrollment"]["reward_covers_fee"], true);
    assert!(review["data"]["signed_enrollment_sha256"].is_null());
    let output = state.join("signed-ordinary-node-enrollment.nuir");
    let produced = command().arg("--output").arg(&output).output()?;
    ensure!(
        produced.status.success(),
        "node enrollment signing failed: {}",
        String::from_utf8_lossy(&produced.stderr)
    );
    let raw = fs::read(&output)?;
    assert!(!command()
        .arg("--output")
        .arg(&output)
        .output()?
        .status
        .success());
    assert_eq!(fs::read(&output)?, raw);
    let signed = novovm_protocol::native_economics::SignedEconomicEnrollmentV1::decode(&raw)?;
    let (_, binding) = signed.check_shape()?;
    assert_eq!(
        review["data"]["enrollment"]["binding"],
        serde_json::to_value(binding)?
    );
    println!("Native operator signed the ordinary node request from a certified H1 cache and refused to replace the original");
    Ok(signed)
}

fn check_native_uca_locator(
    owner: &AoemExecFacade,
    authority: &InstalledUcaAuthority,
    pins: (u64, [u8; 32], [u8; 32]),
    position: ProofPositionV2,
    authorized: MldsaKeyPair,
    revoked: MldsaKeyPair,
    nodes: &mut [rpc::RpcLifecycle],
) -> Result<()> {
    use crate::native_pipeline::service::network::validated_uca_node_locator;
    use novovm_network::{
        discovery_control::{
            decode_uca_node_locator_v2, encode_uca_node_locator_v2, native_locator_id_v1,
            NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE,
        },
        iroh_transport::{IrohConfigV1, IrohControlV1, IrohEndpointOwnerV1},
        product_directory::sign_relay_record_v1,
        product_service_lease::IrohServiceEndpointV1,
    };
    use novovm_relay::{purpose_keys::PurposeKeyMaterialV3, transport_identity::from_mldsa};

    let transport = |key: MldsaKeyPair| {
        from_mldsa(
            owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?,
            PurposeKeyMaterialV3::new(key.public_key, key.expanded_secret_key)?,
        )
    };
    let authorized = transport(authorized)?;
    let revoked = transport(revoked)?;
    let routes = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut routes = Vec::with_capacity(2);
            for _ in 0..2 {
                let config = IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                    .with_bind_address("127.0.0.1:0".parse()?)?;
                let owner = IrohEndpointOwnerV1::bind(config, || Ok(())).await?;
                let control = IrohControlV1::new(Instant::now() + TIMEOUT, || Ok(()))?;
                let route = owner
                    .with_operation(control, |scope| {
                        Box::pin(async move {
                            Ok(IrohServiceEndpointV1 {
                                instance: rand::random(),
                                address: scope.address()?,
                            })
                        })
                    })
                    .await?;
                owner.close().await?;
                routes.push(route);
            }
            Ok::<_, anyhow::Error>(routes)
        })?;
    assert_ne!(routes[0].address, routes[1].address);

    let wall = wall_ms()?;
    let ordinary = |transport: &TransportIdentity, route: IrohServiceEndpointV1, sequence| {
        let mut endpoint = route.endpoint()?;
        endpoint.max_bytes_per_minute = NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE;
        sign_relay_record_v1(
            transport,
            native_locator_id_v1(pins),
            vec![endpoint],
            wall,
            wall + 60_000,
            sequence,
        )
        .map_err(anyhow::Error::from)
    };
    let first = ordinary(&authorized, routes[0].clone(), 1)?;
    let second = ordinary(&authorized, routes[1].clone(), 2)?;
    let revoked_source = ordinary(&revoked, routes[1].clone(), 2)?;
    let first_uca =
        validated_uca_node_locator(authority, &authorized, pins, position, &first, None)?;
    let resident = &nodes[0].node;
    let parent = resident.controller.parent();
    crate::native_pipeline::service::node_admission::require_device(
        &resident.pipeline,
        parent,
        (pins.0, pins.1),
        position,
        authorized.public_key(),
    )?;
    assert!(
        crate::native_pipeline::service::node_admission::require_device(
            &resident.pipeline,
            parent,
            (pins.0, pins.1),
            position,
            revoked.public_key(),
        )
        .is_err()
    );
    let mut wrong_genesis = pins.1;
    wrong_genesis[0] ^= 1;
    assert!(
        crate::native_pipeline::service::node_admission::require_device(
            &resident.pipeline,
            parent,
            (pins.0, wrong_genesis),
            position,
            authorized.public_key(),
        )
        .is_err()
    );

    let scratch = tempfile::tempdir()?;
    let checkpoint = scratch.path().join("uca-locator.json");
    fs::write(&checkpoint, serde_json::to_vec(&first_uca)?)?;
    let restarted = serde_json::from_slice(&fs::read(&checkpoint)?)?;
    let unchanged = validated_uca_node_locator(
        authority,
        &authorized,
        pins,
        position,
        &first,
        Some(&restarted),
    )?;
    assert_eq!(
        unchanged, first_uca,
        "restart changed an already published sequence"
    );
    let rebound = validated_uca_node_locator(
        authority,
        &authorized,
        pins,
        position,
        &second,
        Some(&restarted),
    )?;
    assert_eq!(rebound.record_id, first_uca.record_id);
    assert_ne!(rebound.endpoints, first_uca.endpoints);
    assert_eq!(rebound.sequence, 2);
    let wire = encode_uca_node_locator_v2(&rebound, pins, position)?;
    let decoded = decode_uca_node_locator_v2(
        &wire,
        authorized.public_key(),
        pins,
        position,
        wall,
        &authorized,
    )?;
    assert_eq!(decoded, rebound);

    assert!(
        validated_uca_node_locator(authority, &revoked, pins, position, &revoked_source, None,)
            .is_err()
    );
    assert!(validated_uca_node_locator(
        authority,
        &authorized,
        pins,
        position,
        &first,
        Some(&rebound),
    )
    .is_err());
    println!("Native UCA locator resumed identical signed bytes after restart, rebound real local Iroh coordinates, and refused the revoked publisher");
    crate::native_pipeline::service::network::assert_resident_uca_publication(
        nodes, pins, position, authorized, revoked,
    )
}

pub(super) fn run(
    owner: &AoemExecFacade,
    configs: Vec<ResidentConfig>,
    mut nodes: Vec<rpc::RpcLifecycle>,
    mut clients: Vec<client::NativeApplicationClient>,
    client_identity: TransportIdentity,
    prior_identity: &UcaIdentityIdV1,
    prior_number: numbered::Number,
) -> Result<()> {
    let v9 = approved_configs(owner, &configs, &mut nodes, &mut clients, 9)?;
    shutdown(nodes)?;
    (nodes, clients) = reopen(&v9, &client_identity)?;
    let crypto = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let old = crypto.generate_keypair()?;
    let legacy = intent(nodes[0].node.controller.context(), &old)?;
    let legacy_wire = owner
        .sign_uca_registration_v1(
            legacy.clone(),
            &old.public_key,
            &old.expanded_secret_key,
            legacy.chain_id,
            legacy.genesis,
            legacy.valid_from_height,
        )?
        .encode()?;
    submit(&mut nodes, &mut clients[0], &legacy_wire)?;
    let legacy_status = client::uca_registration_status_query(&legacy_wire)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "V9 enrollment candidate did not complete"
        );
        match query(&mut nodes, &mut clients[0], legacy_status.clone())? {
            Answer::UcaRegistration(RegistrationStatusV1::Finalized { .. }) => break,
            Answer::UcaRegistration(
                RegistrationStatusV1::NotRecent
                | RegistrationStatusV1::Received
                | RegistrationStatusV1::Verified,
            ) => (),
            other => anyhow::bail!(
                "V9 registration failed before first enrollment activation: {other:?}"
            ),
        }
    }
    heads(&mut nodes, &mut clients, legacy.valid_from_height, 0)?;
    let v11 = approved_configs(
        owner,
        &v9,
        &mut nodes,
        &mut clients,
        FIRST_ENROLLMENT_SEMANTIC_VERSION,
    )?;
    shutdown(nodes)?;
    (nodes, clients) = reopen(&v11, &client_identity)?;
    let parent = nodes[0].node.controller.parent();
    let root = crypto.generate_keypair()?;
    let device = crypto.generate_keypair()?;
    let registration = intent(nodes[0].node.controller.context(), &root)?;
    let scope = ApplicationGrantSelectorV1::novonet_self_device(
        registration.chain_id,
        registration.genesis,
        registration.identity.clone(),
        &device.public_key,
    );
    let intent = UcaFirstEnrollmentIntentV1 {
        registration,
        device_scope: scope.clone(),
        expires_at_height: 0,
    };
    let message = intent.signing_bytes()?;
    let signed = SignedUcaFirstEnrollmentV1 {
        root_signature: sign(&crypto, &root, &message, FIRST_ENROLLMENT_ROOT_CONTEXT)?,
        device_signature: sign(&crypto, &device, &message, FIRST_ENROLLMENT_DEVICE_CONTEXT)?,
        root_public_key: root.public_key,
        device_public_key: device.public_key,
        intent,
    };
    let raw = signed.encode()?;
    let mut rejected = signed.clone();
    rejected.device_signature[0] ^= 1;
    let rejected = rejected.encode()?;
    submit(&mut nodes, &mut clients[0], &rejected)?;
    let rejection = client::uca_registration_status_query(&rejected)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "invalid enrollment rejection deadline"
        );
        if query(&mut nodes, &mut clients[0], rejection.clone())?
            == Answer::UcaRegistration(RegistrationStatusV1::RetryVerification)
        {
            break;
        }
    }
    assert_eq!(nodes[0].node.controller.parent(), parent);
    submit(&mut nodes, &mut clients[0], &raw)?;
    submit(&mut nodes, &mut clients[1], &raw)?;
    let height = parent.height + 1;
    let finalized = heads(&mut nodes, &mut clients, height, 0)?;
    let origin = UcaOriginV1 { height, index: 0 };
    origin::check_all(
        &mut nodes,
        &mut clients,
        &scope.identity,
        origin,
        &finalized[0],
    )?;
    prior_number.check_all(&mut nodes, &mut clients, prior_identity, &finalized[0])?;
    let claim = client::uca_registration_status_query(&raw)?;
    let final_status = Answer::UcaRegistration(RegistrationStatusV1::Finalized {
        height,
        block_hash: finalized[0].block_hash,
    });
    assert_eq!(
        query(&mut nodes, &mut clients[0], claim.clone())?,
        final_status
    );
    let state = authority_proof::read_certified_state(
        &mut nodes,
        finalized[0].state_root,
        Instant::now() + TIMEOUT,
    )?;
    let header = header_at(&mut nodes, &mut clients[0], height)?;
    verify_offline(
        &v11[0],
        nodes[0].node.validators.hash(),
        parent,
        origin,
        &header,
        &state,
        &raw,
    )?;

    shutdown(nodes)?;
    (nodes, clients) = reopen(&v11, &client_identity)?;
    assert_eq!(heads(&mut nodes, &mut clients, height, 0)?, finalized);
    submit(&mut nodes, &mut clients[1], &raw)?;
    assert_eq!(query(&mut nodes, &mut clients[1], claim)?, final_status);
    assert_eq!(nodes[1].node.controller.parent().height, height);
    origin::check_all(
        &mut nodes,
        &mut clients,
        &scope.identity,
        origin,
        &finalized[0],
    )?;
    prior_number.check_all(&mut nodes, &mut clients, prior_identity, &finalized[0])?;
    println!("V11 finalized exactly once, recovery preserved the original number and prior UCA, origin {origin}");
    shutdown(nodes)
}

fn intent(
    context: crate::native_pipeline::consensus::wire::Context,
    key: &MldsaKeyPair,
) -> Result<UcaRegistrationIntentV1> {
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key);
    let reference_hex = rpc::hex(&reference);
    let name = format!("uca:{}", reference_hex.trim_start_matches("0x"));
    Ok(UcaRegistrationIntentV1 {
        chain_id: context.chain_id,
        genesis: context.genesis_config_commitment,
        identity: UcaIdentityIdV1::new(&name).map_err(anyhow::Error::msg)?,
        primary_key_ref: reference.as_slice().try_into()?,
        valid_from_height: context.height,
        valid_until_height: context.height + 20,
    })
}

fn sign(
    crypto: &MldsaRuntime,
    key: &MldsaKeyPair,
    message: &[u8],
    context: &[u8],
) -> Result<Vec<u8>> {
    Ok(crypto.sign(&key.public_key, &key.expanded_secret_key, message, context)?)
}

fn submit(
    nodes: &mut [rpc::RpcLifecycle],
    peer: &mut client::NativeApplicationClient,
    raw: &[u8],
) -> Result<()> {
    let input = peer.prepare_uca_registration(raw.to_vec())?;
    send_input(nodes, peer, &input)
}

fn shutdown(nodes: Vec<rpc::RpcLifecycle>) -> Result<()> {
    for node in nodes {
        node.node.shutdown()?;
    }
    Ok(())
}

fn verify_offline(
    config: &ResidentConfig,
    validator_set_hash: [u8; 32],
    parent: ParentPoint,
    origin: UcaOriginV1,
    header: &[u8],
    state: &authority_proof::StateNodes,
    raw: &[u8],
) -> Result<()> {
    let (_dir, producer, verifier) = offline_authorities(
        config,
        validator_set_hash,
        parent,
        origin.height,
        header,
        state,
    )?;
    assert_eq!(producer.first_enrollment_origin(raw)?, Some(origin));
    let proof = producer.prove_first_enrollment(raw, origin)?;
    let checked = verifier.verify_first_enrollment(raw, &proof)?;
    assert_eq!(checked.origin, origin);
    assert_eq!(checked.number, origin.to_string());
    assert_eq!(
        checked.request_hash.as_slice(),
        Sha256::digest(raw).as_slice()
    );
    let mut corrupted = proof.clone();
    *corrupted.last_mut().context("empty proof")? ^= 1;
    assert!(verifier.verify_first_enrollment(raw, &corrupted).is_err());
    let mut corrupted = proof;
    corrupted[23] ^= 1;
    assert!(verifier.verify_first_enrollment(raw, &corrupted).is_err());
    println!("Independent verifier checked finality, permanent UCA and first device scope at one certified root");
    Ok(())
}

fn verify_issued_genesis_profile(
    runtime: &AoemExecFacade,
    config: &ResidentConfig,
    nodes: &[rpc::RpcLifecycle],
) -> Result<(tempfile::TempDir, InstalledUcaAuthority)> {
    use crate::native_pipeline::service::network::{
        check_installed_profile, write_economic_genesis_discovery_profile,
    };
    use novovm_network::{
        discovery_control::{native_locator_id_v1, NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE},
        iroh_transport::{IrohConfigV1, IrohControlV1, IrohEndpointOwnerV1},
        product_directory::sign_relay_record_v1,
        product_service_lease::IrohServiceEndpointV1,
    };

    let dir = tempfile::tempdir()?;
    let base = dir.path();
    let input = base.join("mobile-routes.json");
    let output = base.join("installed-discovery.json");
    let library_relative = "runtime/libaoem_ffi.so";
    fs::create_dir(base.join("runtime"))?;
    let library = base.join(library_relative);
    if fs::hard_link(&config.library, &library).is_err() {
        fs::copy(&config.library, &library)?;
    }
    let library_sha = format!("{:x}", Sha256::digest(fs::read(library)?));
    let initialization = config
        .uca_initialization
        .as_ref()
        .context("approved initialization")?;
    let manifest = initialization.validate_manifest(&config.genesis)?;
    let verified = initialization.verify(&config.genesis, runtime)?;
    let pins = (
        config.genesis.chain_id,
        config.genesis.genesis_config_commitment,
        config.genesis.protocol_commitment,
    );
    let seeds = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut seeds = Vec::new();
            for (index, node) in nodes.iter().take(2).enumerate() {
                let owner = IrohEndpointOwnerV1::bind(
                    IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                        .with_bind_address("127.0.0.1:0".parse()?)?,
                    || Ok(()),
                )
                .await?;
                let address = owner
                    .with_operation(
                        IrohControlV1::new(Instant::now() + TIMEOUT, || Ok(()))?,
                        |scope| Box::pin(async move { scope.address() }),
                    )
                    .await?;
                owner.close().await?;
                let contact = address.clone();
                let mut endpoint = IrohServiceEndpointV1 {
                    instance: rand::random(),
                    address,
                }
                .endpoint()?;
                endpoint.max_bytes_per_minute = NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE;
                let device = node.node.transport_identity();
                let now = wall_ms()?;
                let record = sign_relay_record_v1(
                    &device,
                    native_locator_id_v1(pins),
                    vec![endpoint],
                    now,
                    now + 60_000,
                    1,
                )?;
                let locator = format!("bootstrap-{index}.json");
                fs::write(base.join(&locator), serde_json::to_vec(&record)?)?;
                seeds.push(serde_json::json!({
                    "locator": locator, "contact": contact, "transport_key": device.public_key()
                }));
            }
            Ok::<_, anyhow::Error>(seeds)
        })?;
    let routes = serde_json::json!({
        "library": library_relative, "library_sha256": library_sha,
        "nameserver": "127.0.0.1", "relays": [], "seeds": seeds,
        "lookup_transport_keys": [&config.genesis.validators[0].transport_public_key]
    });
    fs::write(&input, serde_json::to_vec(&routes)?)?;
    let pin =
        write_economic_genesis_discovery_profile(&manifest, &verified, runtime, &input, &output)?;
    let output_bytes = fs::read(&output)?;
    let digest = Sha256::digest(&output_bytes);
    let pin_hex = format!("{digest:x}");
    assert_eq!(pin, <[u8; 32]>::from(digest));
    let rendered: serde_json::Value = serde_json::from_slice(&output_bytes)?;
    assert_eq!(rendered["genesis"], serde_json::to_value(pins.1)?);
    assert_eq!(
        rendered["verification"]["trusted_parent"]["state_root"],
        serde_json::to_value(verified.state().root())?
    );
    assert!(rendered["verification"]
        .get("minimum_finalized_checkpoint")
        .is_none());
    assert_eq!(
        check_installed_profile(&output, &pin_hex)?["trusted_height"],
        0
    );
    if let Some(ctl) = std::env::var_os("NOVOVM_UCA_TEST_CTL") {
        let manifest_path = base.join("genesis-manifest.json");
        let approvals_path = base.join("genesis-approvals.json");
        let cli_profile = base.join("installed-via-cli.json");
        fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
        fs::write(
            &approvals_path,
            serde_json::to_vec(&initialization.approvals)?,
        )?;
        let domain = rpc::hex(&verified.signing_domain());
        let issue = |input: &std::path::Path, output: &std::path::Path| {
            std::process::Command::new(&ctl)
                .args(["native-genesis", "verify-approvals", "--manifest"])
                .arg(&manifest_path)
                .arg("--approvals")
                .arg(&approvals_path)
                .arg("--expected-domain")
                .arg(&domain[2..])
                .arg("--library")
                .arg(&config.library)
                .arg("--library-sha256")
                .arg(&library_sha)
                .arg("--discovery-input")
                .arg(input)
                .arg("--discovery-output")
                .arg(output)
                .output()
        };
        let result = issue(&input, &cli_profile)?;
        assert!(
            result.status.success(),
            "novovmctl failed: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert_eq!(fs::read(cli_profile)?, output_bytes);
        println!("Released novovmctl and native profile issuer produced identical bytes");

        if let Some(arm64_library) = std::env::var_os("NOVOVM_UCA_TEST_ANDROID_AOEM") {
            let expected = std::env::var("NOVOVM_UCA_TEST_ANDROID_AOEM_SHA256")?;
            let android_profile_dir = base.join("android/config/discovery");
            fs::create_dir_all(android_profile_dir.join("runtime"))?;
            let target = android_profile_dir.join(library_relative);
            fs::copy(arm64_library, &target)?;
            let bytes = fs::read(&target)?;
            assert_eq!(bytes.get(..6), Some(b"\x7fELF\x02\x01".as_slice()));
            assert_eq!(bytes.get(18..20), Some([0xb7, 0x00].as_slice()));
            assert_eq!(format!("{:x}", Sha256::digest(&bytes)), expected);
            for index in 0..2 {
                let locator = format!("bootstrap-{index}.json");
                fs::copy(base.join(&locator), android_profile_dir.join(locator))?;
            }
            let android_input = android_profile_dir.join("mobile-routes.json");
            let android_output = android_profile_dir.join("installed-discovery.json");
            let mut android_routes = routes.clone();
            android_routes["library_sha256"] = serde_json::json!(expected);
            fs::write(&android_input, serde_json::to_vec(&android_routes)?)?;
            let embedded = issue(&android_input, &android_output)?;
            assert!(
                embedded.status.success(),
                "Android profile issuance failed: {} {}",
                String::from_utf8_lossy(&embedded.stdout),
                String::from_utf8_lossy(&embedded.stderr),
            );
            let android_bytes = fs::read(&android_output)?;
            let android_report: serde_json::Value = serde_json::from_slice(&embedded.stdout)?;
            let android_digest = format!("{:x}", Sha256::digest(&android_bytes));
            assert_eq!(
                android_report["data"]["installed_discovery"]["sha256"],
                android_digest
            );
            let mut android: serde_json::Value = serde_json::from_slice(&android_bytes)?;
            assert_eq!(android["library_sha256"], expected);
            android["library_sha256"] = rendered["library_sha256"].clone();
            assert_eq!(android, rendered);
            println!("Released novovmctl issued the same certified H0 and signed contacts for Android ARM64 AOEM {expected}; profile SHA-256 {android_digest}");
        }
    }

    assert!(write_economic_genesis_discovery_profile(
        &manifest, &verified, runtime, &input, &output
    )
    .is_err());
    let bad = base.join("rejected.json");
    let mut without_contact = routes.clone();
    without_contact["seeds"][0]
        .as_object_mut()
        .context("bootstrap seed object")?
        .remove("contact");
    fs::write(&input, serde_json::to_vec(&without_contact)?)?;
    let error =
        write_economic_genesis_discovery_profile(&manifest, &verified, runtime, &input, &bad)
            .unwrap_err();
    assert!(error.to_string().contains("two pinned contacts"));
    assert!(!bad.exists());

    let mut tampered = routes;
    tampered["library_sha256"] = serde_json::json!("00".repeat(32));
    fs::write(&input, serde_json::to_vec(&tampered)?)?;
    let error =
        write_economic_genesis_discovery_profile(&manifest, &verified, runtime, &input, &bad)
            .unwrap_err();
    assert!(error.to_string().contains("bundled AOEM SHA-256"));
    assert!(!bad.exists());

    tampered["library_sha256"] = serde_json::json!(library_sha);
    fs::write(&input, serde_json::to_vec(&tampered)?)?;
    let path = base.join("bootstrap-1.json");
    let mut record: novovm_network::product_directory::PeerSignedRelayRecordV1 =
        serde_json::from_slice(&fs::read(&path)?)?;
    record.signature[0] ^= 1;
    fs::write(path, serde_json::to_vec(&record)?)?;
    let error =
        write_economic_genesis_discovery_profile(&manifest, &verified, runtime, &input, &bad)
            .unwrap_err();
    assert!(error.to_string().contains("bootstrap locator signature"));
    assert!(!bad.exists());
    record.signature[0] ^= 1;
    fs::write(base.join("bootstrap-1.json"), serde_json::to_vec(&record)?)?;

    let authority = InstalledUcaAuthority::open_with_state_dir(
        &output,
        &pin_hex,
        &base.join("fresh-mobile-state"),
    )?;
    Ok((dir, authority))
}

fn offline_authorities(
    config: &ResidentConfig,
    validator_set_hash: [u8; 32],
    parent: ParentPoint,
    height: u64,
    header: &[u8],
    state: &authority_proof::StateNodes,
) -> Result<(
    tempfile::TempDir,
    InstalledUcaAuthority,
    InstalledUcaAuthority,
)> {
    let dir = tempfile::tempdir()?;
    let library = config.library.canonicalize()?;
    let genesis = &config.genesis;
    let pin = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    let path = dir.path().join("profile.json");
    let profile = serde_json::to_vec(&serde_json::json!({
        "chain_id": genesis.chain_id, "genesis": genesis.genesis_config_commitment, "protocol": genesis.protocol_commitment,
        "library": library, "library_sha256": pin(&fs::read(&library)?), "nameserver": "127.0.0.1", "relays": [],
        "seeds": genesis.validators.iter().take(2).enumerate().map(|(i, v)| serde_json::json!({"locator":format!("fixture-{i}.locator"),"transport_key":v.transport_public_key})).collect::<Vec<_>>(),
        "lookup_transport_keys": [&genesis.validators[0].transport_public_key],
        "verification": {"validator_epoch": genesis.validator_epoch, "validator_set_hash": validator_set_hash, "validators": genesis.validators, "trusted_parent": parent}
    }))?;
    fs::write(&path, &profile)?;
    let producer = InstalledUcaAuthority::open_with_state_dir(
        &path,
        &pin(&profile),
        &dir.path().join("producer"),
    )?;
    let cache = producer.test_cache_path();
    let nodes = cache.join("state-nodes");
    fs::create_dir_all(&nodes)?;
    fs::write(cache.join(format!("{height:020}.proof")), header)?;
    for (hash, bytes) in &state.0 {
        fs::write(nodes.join(format!("{}.node", rpc::hex(hash))), bytes)?;
    }
    let verifier = InstalledUcaAuthority::open_with_state_dir(
        &path,
        &pin(&profile),
        &dir.path().join("cold-reader"),
    )?;
    Ok((dir, producer, verifier))
}
