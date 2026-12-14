//! High-round setup uses signed fixture history only. The new height's first
//! proposal, body retrieval, voting, AOEM commits and publication all run through
//! the four original socket owners. Consensus time advances locally in the test.
use super::*;
use crate::native_pipeline::consensus::{
    bodies::{BodyLimits, CandidateBodies},
    native_lifecycle::{DeliveryLimits, NativeLifecycle},
};
use novovm_consensus::round_bft::test_vectors::sign_vote;

#[test]
#[ignore = "real AOEM; 4 UDP owners and stores, verified high-round wake"]
fn resident_idle_high_round_first_body_reaches_all_four() -> Result<()> {
    use crate::native_pipeline::business::{
        uca_application::*, uca_spend_state::identity_record_changes,
    };
    use novovm_adapter_api::{
        uca_key_binding::derive_primary_key_ref_from_binding_v1,
        unified_account::{
            UcaAccount, UcaKeyAlgo, UcaKeyProofType, UcaPrimaryKeyBinding, UcaStatus,
        },
    };
    use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade, AoemExecOpenOptions};
    use novovm_protocol::{
        native_query::UcaIdentityIdV1,
        uca_application::{
            ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
        },
    };
    fn config(path: &Path) -> Result<PipelineConfig> {
        let mut c = pipeline_config(path)?;
        c.authentication.transaction_bytes = 8192;
        c.plan.transaction_bytes = 8192;
        c.authentication.body_bytes = 65536;
        c.plan.body_bytes = 65536;
        Ok(c)
    }
    let limits = transport::DecodeLimits {
        transaction_bytes: 8192,
        body_bytes: 65536,
        message_bytes: 128 * 1024,
        ..codec()
    };
    let facade = AoemExecFacade::open(&library()?, AoemExecOpenOptions::default())?;
    let key = facade
        .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
        .generate_keypair()?;

    let identity = UcaAccount {
        uca_id: "uca:alice".into(),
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
    let initial = stage_state_update(
        &Memory::default(),
        empty_root(),
        &identity_record_changes(CHAIN, &GENESIS, &identity)?,
    )?;

    let signed = facade.application_grant_signer_v1()?.sign(
        ApplicationGrantIntentV1 {
            selector: ApplicationGrantSelectorV1 {
                chain_id: CHAIN,
                genesis: GENESIS,
                identity: UcaIdentityIdV1::new("uca:alice").map_err(anyhow::Error::msg)?,
                application: [2; 32],
                service: [3; 32],
                device: [4; 32],
            },
            issuer_key_ref: identity.primary_key_ref.as_slice().try_into()?,
            expected_revision: 0,
            valid_from_height: 1,
            valid_until_height: 20,
            action: ApplicationGrantActionV1::Authorize {
                not_before_height: 1,
                expires_at_height: 100,
            },
        },
        &key.public_key,
        &key.expanded_secret_key,
    )?;
    let raw = vec![signed.encode()?];
    let Fixture {
        keys,
        ids,
        set,
        genesis,
        mesh,
        mut services,
        paths,
        anchor,
        drivers,
        ..
    } = fixture_with(
        ExecutionBackend::CpuCallbacks,
        limits,
        |path| {
            fs::create_dir_all(path)?;
            let store = CandidateStore::open(store_config(path)?, OpenMode::CreateNew)?;
            store.install_unpublished_state(&initial)?;
            Ok(initial.root())
        },
        config,
    )?;
    let mut context = batch_context(anchor.state_root);
    context.business_program = application_program_id_v1();
    context.semantic_version = APPLICATION_SEMANTIC_VERSION_V1;
    context.effect_contract = application_effect_contract_v1(&policy())?;
    context.receipt_codec = application_receipt_codec_v1();
    let mut nodes = Vec::new();
    let start = Instant::now() - Duration::from_secs(4048);
    let boundary = start + Duration::from_secs(448);
    let wake = boundary + Duration::from_secs(3600);
    let deadline = wake + DEADLINE;
    for (i, (mut progress, channel)) in drivers.into_iter().zip(mesh.channels).enumerate() {
        let pipeline = &services.0[i];
        progress.observe_resident_demand(false);
        let mut votes = keys
            .iter()
            .enumerate()
            .filter(|(n, _)| *n != i)
            .map(|(_, key)| sign_vote(genesis, 443, Phase::Precommit, None, &set, key))
            .collect::<Result<Vec<_>>>()?;
        votes.sort_by_key(|vote| vote.validator_id);
        progress.receive(ids[(i + 1) % 4], &Message::FarRoundWitness(votes))?;
        progress.poll_after_receive(pipeline, start)?;
        while progress.round() != 443 {
            ensure!(Instant::now() < deadline, "catch-up ACK timeout");
            progress.poll_acknowledgements(pipeline)?;
        }
        progress.poll_after_receive(pipeline, start)?;
        let precommit = progress.consensus_diagnostic(start);
        ensure!(precommit["precommit"]["remaining_us"] == 448_000_000);
        progress.poll_after_receive(pipeline, boundary)?;
        while progress.round() != 444 {
            ensure!(Instant::now() < deadline, "round ACK timeout");
            progress.poll_acknowledgements(pipeline)?;
        }
        // Reopen one participant's actual store at the acknowledged round.
        // Retired nil votes must not start the successor timer on warm or cold paths.
        if i == 0 {
            drop(progress);
            services.0.remove(i).shutdown()?;
            services.0.insert(
                i,
                CandidatePipeline::start(config(&paths[i])?, OpenMode::Existing)?,
            );
            let reopened = &services.0[i];
            progress = super::progress(
                open_journal(
                    ValidatorJournal::open(
                        reopened,
                        genesis,
                        anchor,
                        set.clone(),
                        keys[i].clone(),
                    )?,
                    reopened,
                )?,
                reopened,
                set.clone(),
            )?;
            progress.observe_resident_demand(false);
        }
        let pipeline = &services.0[i];
        for at in [boundary, wake] {
            progress.poll_after_receive(pipeline, at)?;
            let state = progress.consensus_diagnostic(at);
            ensure!(state["propose"]["waiting_for_first_work"] == true);
            ensure!(state["propose"]["timer_armed"] == false);
            ensure!(state["pending_journal"].is_null() && progress.pending_message().is_none());
            ensure!(progress.round() == 444 && progress.head().is_none());
        }
        nodes.push(NativeLifecycle::new(
            progress,
            CandidateBodies::new(
                pipeline,
                context,
                policy(),
                limits,
                BodyLimits {
                    bodies: 8,
                    bytes: 256 * 1024,
                    inflight: 2,
                },
            )?,
            channel,
            &set,
            DeliveryLimits {
                messages_per_peer: 32,
                bytes_per_peer: 512 * 1024,
            },
            policy(),
            limits,
        )?);
    }
    println!("high-round idle checked on four stores, including cold reopen");
    let proposer = set.leader(1, 444)?;
    let leader = ids
        .iter()
        .position(|id| *id == proposer)
        .context("missing leader")?;

    let sender = (leader + 1) % 4;
    let tx = nodes[sender].transactions_message(raw.clone())?;
    let mask = nodes[sender].transactions_available_recipients();
    ensure!(nodes[sender]
        .try_submit_transactions_to(&tx, &mask)?
        .is_some());
    let sent = Instant::now();
    let received = loop {
        ensure!(sent.elapsed() < DEADLINE, "gossip timeout");
        for (i, node) in nodes.iter_mut().enumerate() {
            node.poll_io(1000 + sent.elapsed().as_millis() as u64, Instant::now())?;
            node.poll(&services.0[i], wake + sent.elapsed())?;
        }
        if let Some(crate::native_pipeline::consensus::native_lifecycle::TransactionSource::Raw {
            message,
            ..
        }) = nodes[leader].take_transactions()
        {
            let Message::Transactions {
                raw_transactions, ..
            } = message.as_ref()
            else {
                anyhow::bail!("unexpected gossip")
            };
            ensure!(raw_transactions == &raw);
            break raw_transactions.clone();
        }
    };
    let body = Arc::new(Message::Body {
        context,
        raw_transactions: received,
    });
    nodes[leader].progress.observe_resident_demand(true);
    ensure!(nodes[leader].offer(&body)?);
    loop {
        ensure!(
            sent.elapsed() < DEADLINE,
            "first post-idle block did not finalize"
        );
        for (i, node) in nodes.iter_mut().enumerate() {
            node.poll_io(1000 + sent.elapsed().as_millis() as u64, Instant::now())?;
            node.poll(&services.0[i], wake + sent.elapsed())?;
            ensure!(!node.is_frozen());
            ensure!(
                node.rejected_execution() == 0,
                "candidate rejected by the active execution path at node {i}"
            );
            if node.progress.context().height == 1 {
                ensure!(node.progress.round() == 444, "unexpected round change");
            }
        }
        if nodes.iter().all(|node| node.progress.context().height == 2) {
            break;
        }
        std::thread::yield_now();
    }
    ensure!(
        sent.elapsed() < Duration::from_secs(45),
        "first finality missed 45s"
    );
    let head = nodes[leader].progress.head().context("no durable head")?;
    ensure!(head.height == 1);
    ensure!(nodes
        .iter()
        .all(|node| node.progress.head() == Some(head) && node.executed() == 1));
    ensure!(nodes.iter().map(|node| node.requested_bodies).sum::<u64>() >= 3);
    println!(
        "round=444 idle_seconds=3600 durable_heads=4 elapsed_ms={}",
        sent.elapsed().as_millis()
    );
    Ok(())
}
