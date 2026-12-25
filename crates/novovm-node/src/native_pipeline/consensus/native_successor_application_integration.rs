//! Real AOEM grant and consensus signatures on four isolated stores. Only
//! transport identities use the existing component mesh. No direct offers,
//! votes, journal writes or clock shifts. Run the two cases independently.
use super::*;
use crate::native_fresh_rpc::{DeferredRpcHandler, DeferredRpcReply};
use crate::native_pipeline::{
    business::{uca_application, uca_spend_state::identity_record_changes},
    consensus::{
        bodies::{BodyLimits, CandidateBodies},
        crypto::AoemConsensusCrypto,
        native_lifecycle::{DeliveryLimits, NativeLifecycle},
    },
    service::{
        resident_idle_fixture,
        rpc::{hex, RpcLifecycle},
    },
};
use novovm_adapter_api::{
    uca_key_binding::derive_primary_key_ref_from_binding_v1,
    unified_account::{UcaAccount, UcaKeyAlgo, UcaKeyProofType, UcaPrimaryKeyBinding, UcaStatus},
};
use novovm_consensus::round_bft::crypto::ConsensusSigner;
use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade};
use novovm_protocol::{
    native_query::{ApplicationCommandStatusV1, UcaIdentityIdV1},
    uca_application::{
        ApplicationGrantActionV1 as Action, ApplicationGrantIntentV1, ApplicationGrantReceiptV1,
        ApplicationGrantSelectorV1, SignedApplicationGrantV1,
    },
};

#[test]
#[ignore = "real AOEM and four isolated validators, hold quorum until private completion"]
fn native_nuap_successor_exact_ack() -> Result<()> {
    run_grants(Scenario::ExactAck)
}

#[test]
#[ignore = "real AOEM, stale private parent and stale source round, original journal stays intact"]
fn native_nuap_successor_stale_inputs() -> Result<()> {
    run_grants(Scenario::Stale)
}

#[test]
#[ignore = "real AOEM and four isolated validators, natural journal progress"]
fn native_nuap_successor_progress() -> Result<()> {
    run_grants(Scenario::Natural)
}

#[test]
#[ignore = "real AOEM, keep one follower offline across two finalized heights"]
fn native_nuap_successor_quorum_continues_without_fourth() -> Result<()> {
    run_grants(Scenario::Lagging)
}

#[test]
#[ignore = "real AOEM, one issuer with adjacent grants and adjacent revocations"]
fn native_nuap_successor_same_issuer() -> Result<()> {
    run_grants(Scenario::SameIssuer)
}

#[test]
#[ignore = "real ML-DSA and AOEM, retained ingress credit and journal tail"]
fn native_nuap_admission_overlap() -> Result<()> {
    run_grants(Scenario::Admission)
}

enum Scenario {
    Lagging,
    Admission,
    ExactAck,
    Stale,
    Natural,
    SameIssuer,
}

fn submit(owner: &mut RpcLifecycle, signed: &SignedApplicationGrantV1) -> Result<u64> {
    let request = serde_json::json!({
        "jsonrpc":"2.0", "id":1, "method":"nov_sendRawTransaction",
        "params":[hex(&signed.encode()?)]
    });
    match DeferredRpcHandler::start(owner, request) {
        DeferredRpcReply::Pending(token) => Ok(token),
        DeferredRpcReply::Ready(reply) => bail!("grant admission failed: {reply}"),
    }
}

fn run_grants(scenario: Scenario) -> Result<()> {
    let hold = !matches!(scenario, Scenario::Natural | Scenario::Lagging);
    let stale = matches!(scenario, Scenario::Stale);
    let same_issuer = matches!(scenario, Scenario::SameIssuer);
    let serial = std::env::var_os("NOVOVM_TEST_NUAP_SERIAL").is_some();
    ensure!(
        !hold || !serial,
        "the private completion test needs overlap"
    );
    let facade = AoemExecFacade::open(&library()?, Default::default())?;
    let crypto = Arc::new(AoemConsensusCrypto::new(&facade)?);
    let signing = (0..4)
        .map(|_| crypto.signer(crypto.generate_test_key()?))
        .collect::<Result<Vec<_>>>()?;
    let members = signing
        .iter()
        .map(|key| Validator::new(key.public_key(), 1))
        .collect::<Result<Vec<_>>>()?;
    let validators = Arc::new(ValidatorSet::new_with_verifier(
        CHAIN, 1, 1, members, crypto,
    )?);

    // A selector cannot have two pending writes. Exercise two devices on
    // one issuer as well as the same device tag on independent issuers.
    // Revoke only after the corresponding authorization has become durable.
    let mut changes = Vec::new();
    let mut commands = BTreeMap::new();
    let runtime = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let issuers: &[&str] = if same_issuer {
        &["uca:alice"]
    } else {
        &["uca:alice", "uca:bravo"]
    };
    for (issuer, &name) in issuers.iter().enumerate() {
        let key = runtime.generate_keypair()?;
        let identity = UcaAccount {
            uca_id: name.into(),
            primary_key_ref: derive_primary_key_ref_from_binding_v1(
                UcaKeyAlgo::Mldsa65,
                &key.public_key,
            ),
            primary_key_binding: Some(UcaPrimaryKeyBinding {
                key_algo: UcaKeyAlgo::Mldsa65,
                public_key: key.public_key.clone(),
                proof_type: UcaKeyProofType::GenesisInitializationV1,
                proof_payload: vec![5; 32],
                verified_at: 0,
            }),
            status: UcaStatus::Active,
            created_at: 0,
            updated_at: 0,
        };
        changes.extend(identity_record_changes(CHAIN, &GENESIS, &identity)?);
        for device in 0..=usize::from(same_issuer) {
            for (revision, action) in [
                Action::Authorize {
                    not_before_height: 1,
                    expires_at_height: 100,
                },
                Action::Revoke,
                Action::Authorize {
                    not_before_height: 5,
                    expires_at_height: 150,
                },
            ]
            .into_iter()
            .take(if same_issuer { 3 } else { 2 })
            .enumerate()
            {
                let signed = facade.application_grant_signer_v1()?.sign(
                    ApplicationGrantIntentV1 {
                        selector: ApplicationGrantSelectorV1 {
                            chain_id: CHAIN,
                            genesis: GENESIS,
                            identity: UcaIdentityIdV1::new(name).map_err(anyhow::Error::msg)?,
                            application: [2; 32],
                            service: [3; 32],
                            device: [4 + device as u8; 32],
                        },
                        issuer_key_ref: identity.primary_key_ref.as_slice().try_into()?,
                        expected_revision: revision as u64,
                        valid_from_height: 1,
                        valid_until_height: 20,
                        action,
                    },
                    &key.public_key,
                    &key.expanded_secret_key,
                )?;
                let height = 1 + (issuer + device) as u64 + 2 * revision as u64;
                ensure!(commands.insert(height, signed).is_none());
            }
        }
    }
    let initial = stage_state_update(&Memory::default(), empty_root(), &changes)?;
    let mut context = batch_context(initial.root());
    context.business_program = uca_application::application_program_id_v1();
    context.semantic_version = uca_application::APPLICATION_SEMANTIC_VERSION_V1;
    context.effect_contract = uca_application::application_effect_contract_v1(&policy())?;
    context.receipt_codec = uca_application::application_receipt_codec_v1();
    let limits = transport::DecodeLimits {
        transaction_bytes: 8192,
        body_bytes: 65536,
        message_bytes: 128 * 1024,
        ..codec()
    };
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/runtime-rebuild/consensus-tests")
        .join(format!(
            "grant-overlap-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    let Fixture {
        paths,
        keys,
        ids,
        set,
        genesis,
        mesh,
        mut services,
        anchor,
        drivers,
        ..
    } = keyed_fixture(
        &directory,
        ExecutionBackend::CpuCallbacks,
        limits,
        |path| {
            fs::create_dir_all(path)?;
            let store = CandidateStore::open(store_config(path)?, OpenMode::CreateNew)?;
            store.install_unpublished_state(&initial)?;
            Ok(initial.root())
        },
        grants::config,
        signing,
        validators,
    )?;
    let mut owners = Vec::new();
    for (i, ((progress, channel), pipeline)) in drivers
        .into_iter()
        .zip(mesh.channels)
        .zip(services.0.drain(..))
        .enumerate()
    {
        // The existing idle fixture has only enough bytes for the foreground
        // reserve. Leave that reserve intact when the private result is held.
        let bodies = CandidateBodies::new(
            &pipeline,
            context,
            policy(),
            limits,
            BodyLimits {
                bodies: 8,
                bytes: 1024 * 1024,
                inflight: 2,
            },
        )?;
        let controller = NativeLifecycle::new(
            progress,
            bodies,
            channel,
            &set,
            DeliveryLimits {
                messages_per_peer: 32,
                bytes_per_peer: 512 * 1024,
            },
            policy(),
            limits,
        )?;
        owners.push(resident_idle_fixture::lifecycle(
            controller,
            pipeline,
            context,
            set.clone(),
            component_transport_key(i),
            paths[i].clone(),
        )?);
    }
    if matches!(scenario, Scenario::Admission) {
        let mut owner = owners.pop().context("missing grant owner")?;
        let tokens = [
            submit(&mut owner, &commands[&1])?,
            submit(&mut owner, &commands[&2])?,
        ];
        let ids = [
            commands[&1].intent.command_id()?,
            commands[&2].intent.command_id()?,
        ];
        owner.check_grant_overlap(ids, false)?;
        for (token, id) in tokens.into_iter().zip(ids) {
            let reply = DeferredRpcHandler::poll(&mut owner, token).context("missing admission")?;
            ensure!(
                reply["result"]["admission_durable"] == true
                    && reply["result"]["tx_hash"] == hex(&id)
            );
        }
        // Reconstruct the admission owner from its actual checkpoint, forcing
        // a two-batch replay without a new submission or any journal edits.
        let mut reopened = RpcLifecycle::new(owner.node, 1)?;
        reopened.check_grant_overlap(ids, true)?;
        reopened.node.shutdown()?;
        for rpc in owners {
            rpc.node.shutdown()?;
        }
        return Ok(());
    }
    let leader = |height| -> Result<usize> {
        let proposer = set.leader(height, 0)?;
        ids.iter()
            .position(|id| *id == proposer)
            .context("missing leader")
    };
    let gate = Duration::from_secs(45);
    let start = Instant::now();
    let mut head = anchor;
    let mut expected_points = BTreeMap::new();
    let mut discarded = [0_u64; 4];
    for height in (1..=commands.len() as u64).step_by(2) {
        let first = leader(height)?;
        let next = leader(height + 1)?;
        ensure!(first != next);
        // Do not poll this validator at all until the other three have both
        // journal ACKs. Its original store, transport and signer stay intact.
        let mut offline = if matches!(scenario, Scenario::Lagging) && height == 1 {
            Some(
                (0..owners.len())
                    .find(|&i| i != first && i != next)
                    .unwrap(),
            )
        } else {
            None
        };
        let previous = owners[next].node.controller.successor_metrics();
        let mut parent_token = Some(submit(&mut owners[next], &commands[&height])?);
        let mut child_token = None;
        let mut child_sent = false;
        let mut released = !hold;
        let mut predicted = None;
        loop {
            ensure!(
                start.elapsed() < gate,
                "missed H{height} deadline hold={hold} released={released} child_sent={child_sent} parent_pending={} metrics={:?} first={} next={}",
                parent_token.is_some(),
                owners[next].node.controller.successor_metrics(),
                owners[first].status(),
                owners[next].status()
            );
            for (i, rpc) in owners.iter_mut().enumerate() {
                if offline == Some(i) || (!released && i != first && i != next) {
                    continue;
                }
                rpc.poll(Instant::now())?;
                let node = &rpc.node.controller;
                ensure!(
                    !node.is_frozen()
                        && node.rejected_execution() == 0
                        && node.progress.round() == 0,
                    "unexpected round change, freeze or execution failure on {i}"
                );
            }
            for (slot, h) in [(&mut parent_token, height), (&mut child_token, height + 1)] {
                let Some(token) = *slot else { continue };
                let Some(reply) = DeferredRpcHandler::poll(&mut owners[next], token) else {
                    continue;
                };
                ensure!(
                    reply["result"]["tx_hash"] == hex(&commands[&h].intent.command_id()?)
                        && reply["result"]["admission_durable"] == true
                        && reply["result"]["signature_verified"] == true
                        && reply["result"]["finalized"] == false,
                    "H{h} admission: {reply}"
                );
                *slot = None;
            }
            // Submit only once the parent's transaction list is immutable.
            if !child_sent
                && owners[first]
                    .node
                    .controller
                    .proposal_progress()
                    .proposed_round
                    == Some(0)
            {
                child_token = Some(submit(&mut owners[next], &commands[&(height + 1)])?);
                child_sent = true;
            }
            let controller = &owners[next].node.controller;
            let metrics = controller.successor_metrics();
            if !released {
                ensure!(owners
                    .iter()
                    .all(|rpc| rpc.node.controller.progress.parent() == head));
                ensure!(metrics[3] == previous[3] && metrics[4] == previous[4]);
                if metrics[2] > previous[2] {
                    ensure!(metrics[..3]
                        .iter()
                        .zip(previous)
                        .all(|(new, old)| *new == old + 1));
                    for rpc in &owners {
                        ensure!(rpc.status()["rpc_indexed_height"] == head.height);
                        for h in [height, height + 1] {
                            let id = commands[&h].intent.command_id()?;
                            ensure!(
                                rpc.grant_projection_for_test(id).is_none(),
                                "unpublished grant exposure"
                            );
                        }
                    }
                    let pin = controller
                        .successor_selection()?
                        .context("lost parent candidate")?;
                    ensure!(pin.parent.height == height && pin.source_round == 0);
                    let excluded = controller.parent_application_ids(&pin)?;
                    ensure!(
                        excluded.len() == 1
                            && excluded.contains(&commands[&height].intent.command_id()?)
                    );
                    ensure!(!excluded.contains(&commands[&(height + 1)].intent.command_id()?));
                    let mut other = pin.clone();
                    other.parent.receipt_batch_commitment[0] ^= 1;
                    ensure!(controller.parent_application_ids(&other).is_err());
                    ensure!(controller.has_successor_target(height + 1));
                    // Check persistent authority while the child is ready and
                    // only two validators could possibly have voted.
                    let pipeline = &owners[next].node.pipeline;
                    let before = open_journal(
                        ValidatorJournal::open(
                            pipeline,
                            genesis,
                            anchor,
                            set.clone(),
                            keys[next].clone(),
                        )?,
                        pipeline,
                    )?;
                    ensure!(
                        before.context().height == height
                            && before.parent() == head
                            && before.head() == (height > 1).then_some(head),
                        "private work changed the durable journal"
                    );
                    if stale {
                        // Alter just the optional result's recorded dependency.
                        // No block, vote, chain cursor or durable state is edited.
                        owners[next]
                            .node
                            .controller
                            .stale_application_dependency_for_test(height == 3)?;
                        discarded[next] += 1;
                    }
                    predicted = Some(pin.parent);
                    released = true;
                    continue;
                }
            }
            if let Some(late) = offline {
                ensure!(owners[late].node.controller.progress.parent() == head);
                let decided = controller.progress.parent();
                if decided.height == height + 1
                    && owners.iter().enumerate().all(|(i, rpc)| {
                        i == late || rpc.node.controller.progress.head() == Some(decided)
                    })
                {
                    println!(
                        "three_durable={} offline={late} offline_height={} elapsed_us={}",
                        decided.height,
                        head.height,
                        start.elapsed().as_micros()
                    );
                    offline = None;
                }
                continue;
            }
            if child_sent
                && parent_token.is_none()
                && child_token.is_none()
                && owners
                    .iter()
                    .all(|rpc| rpc.node.controller.progress.parent().height == height + 1)
                && owners.iter().all(|rpc| {
                    let status = rpc.status();
                    status["rpc_indexed_height"] == height + 1
                        && status["pending"] == 0
                        && status["projection_error"].is_null()
                })
            {
                head = controller.progress.parent();
                ensure!(
                    released
                        && owners
                            .iter()
                            .all(|rpc| rpc.node.controller.progress.head() == Some(head))
                );
                if let Some(point) = predicted {
                    expected_points.insert(height, point);
                    ensure!(
                        metrics[3] == previous[3] + u64::from(!stale)
                            && metrics[4] == previous[4] + u64::from(stale),
                        "unexpected promotion or discard {metrics:?}"
                    );
                }
                if serial {
                    ensure!(metrics == [0; 5]);
                }
                println!(
                    "serial={serial} hold={hold} through={} elapsed_us={} next_metrics={metrics:?}",
                    head.height,
                    start.elapsed().as_micros()
                );
                break;
            }
            std::thread::yield_now();
        }
    }
    let mut warm = Vec::new();
    for (rpc, private_discards) in owners.into_iter().zip(discarded) {
        let mut projected = BTreeMap::new();
        for (&height, command) in &commands {
            let id = command.intent.command_id()?;
            projected.insert(
                height,
                rpc.grant_projection_for_test(id)
                    .context("missing warm receipt")?,
            );
        }
        warm.push(projected);
        // Discarded computation may run again. Only the original inputs are
        // eligible for publication and the cold archive must contain one each.
        ensure!(rpc.node.controller.executed() == head.height + private_discards);
        let status = rpc.status();
        ensure!(
            status["warm_projection_blocks"] == head.height
                && status["archive_projection_blocks"] == 0,
            "missed exact local decision projection"
        );
        rpc.node.shutdown()?;
    }
    // Independently open each original journal and verify that exactly one
    // signed command and one matching receipt survived at each height.
    for (i, path) in paths.iter().enumerate() {
        let pipeline = CandidatePipeline::start(grants::config(path)?, OpenMode::Existing)?;
        let journal = open_journal(
            ValidatorJournal::open(&pipeline, genesis, anchor, set.clone(), keys[i].clone())?,
            &pipeline,
        )?;
        ensure!(journal.head() == Some(head));
        drop(journal);
        let mut seen = std::collections::BTreeSet::new();
        for (&height, signed) in &commands {
            let mut read = ArchiveRead::new(height, head, genesis, set.clone())?;
            let block = loop {
                ensure!(start.elapsed() < gate, "cold archive deadline");
                if let Some(item) = read.poll(&pipeline)? {
                    break item.context("missing grant block")?;
                }
                std::thread::yield_now();
            };
            block.proposal().verify(&set)?;
            let qc = block.certificate().verify(&set)?;
            ensure!(
                qc.round() == 0
                    && qc.phase() == Phase::Precommit
                    && qc.value() == Some(block.point().block_hash)
            );
            if let Some(predicted) = expected_points.get(&height) {
                ensure!(*predicted == block.point(), "different parent promoted");
            }
            ensure!(block.stored().raw_transactions() == [signed.encode()?]);
            let [bytes] = block.stored().receipt_bytes() else {
                bail!("expected one receipt")
            };
            let receipt = ApplicationGrantReceiptV1::decode(bytes)?;
            ensure!(
                seen.insert(receipt.command_id)
                    && receipt.command_id == signed.intent.command_id()?
                    && receipt.grant_id == signed.intent.selector.grant_id()?
                    && receipt.previous_revision == signed.intent.expected_revision
                    && receipt.revision == signed.intent.expected_revision + 1
                    && receipt.revoked == matches!(signed.intent.action, Action::Revoke)
            );
            ensure!(
                warm[i][&height]
                    == ApplicationCommandStatusV1::Finalized {
                        receipt,
                        height,
                        block_hash: block.point().block_hash,
                        state_root: block.point().state_root,
                    },
                "hot and archived grant receipts disagree"
            );
        }
        ensure!(seen.len() == commands.len());
        pipeline.shutdown()?;
    }
    ensure!(start.elapsed() < gate, "reopen and verification missed 45s");
    println!(
        "serial={serial} hold={hold} verified_four_stores_us={}",
        start.elapsed().as_micros()
    );
    Ok(())
}
