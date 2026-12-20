//! High-round setup uses signed fixture history only. The new height's first
//! proposal, body retrieval, voting, AOEM commits and publication all run through
//! the four original socket owners. Only the idle history uses a shifted clock.
use super::*;
use crate::native_pipeline::consensus::{
    bodies::{BodyLimits, CandidateBodies},
    native_lifecycle::{DeliveryLimits, NativeLifecycle},
};
use novovm_consensus::round_bft::test_vectors::sign_vote;

#[test]
#[ignore = "real AOEM; 4 UDP owners and stores, verified high-round wake"]
fn resident_idle_high_round_first_body_reaches_all_four() -> Result<()> {
    first_after_idle(444, false)
}

#[test]
#[ignore = "real AOEM; measure 45 seconds with R77 proposer offline"]
fn resident_idle_offline_proposer_r77() -> Result<()> {
    first_after_idle(77, true)
}

#[test]
#[ignore = "real AOEM; measure 45 seconds with R444 proposer offline"]
fn resident_idle_offline_proposer_r444() -> Result<()> {
    first_after_idle(444, true)
}

#[test]
#[ignore = "real AOEM; measure 45 seconds with R88 proposer offline"]
fn resident_idle_offline_proposer_r88() -> Result<()> {
    first_after_idle(88, true)
}

#[test]
#[ignore = "real AOEM; initial round offline"]
fn resident_idle_offline_proposer_r0() -> Result<()> {
    first_after_idle(0, true)
}

#[test]
#[ignore = "real AOEM; far round offline"]
fn resident_idle_offline_proposer_r100000() -> Result<()> {
    first_after_idle(100_000, true)
}

fn first_after_idle(round: u64, offline: bool) -> Result<()> {
    run_case(round, offline, false, false, false, false)
}

// Retain the original leader-only body retrieval regression. This separate
// component case does not measure RPC admission or failover.
#[test]
#[ignore = "real AOEM; leader-only body fetch component"]
fn resident_idle_leader_only_body_fetch() -> Result<()> {
    run_case(444, false, true, false, false, false)
}

#[test]
#[ignore = "real AOEM; two unavailable voters, late successor"]
fn resident_idle_partition_restores_quorum() -> Result<()> {
    run_case(444, true, false, true, false, false)
}

#[test]
#[ignore = "real AOEM; failed proposer and late next proposer"]
fn resident_idle_two_failed_rounds() -> Result<()> {
    run_case(444, true, false, false, true, false)
}

#[test]
#[ignore = "real AOEM, four stores, rebuild ingress after durable NUAP admission"]
fn resident_nuap_ingress_reopen() -> Result<()> {
    run_case(0, false, false, false, false, true)
}

fn run_case(
    round: u64,
    offline: bool,
    leader_only: bool,
    partition: bool,
    delayed: bool,
    reopen_ingress: bool,
) -> Result<()> {
    use super::grants::{config, inputs};
    use novovm_consensus::round_bft::crypto::ConsensusSigner;
    let input = inputs(1, 1)?;
    let limits = input.limits;
    let context = input.context;
    let raw = input.batches[0].clone();
    let crypto = consensus_crypto()?;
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
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/runtime-rebuild/consensus-tests")
        .join(format!(
            "signed-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    let fixture = keyed_fixture(
        &directory,
        ExecutionBackend::CpuCallbacks,
        limits,
        |p| input.install(p),
        config,
        signing,
        validators,
    )?;
    let replay = directory.join("public-replay");
    ensure!(input.install(&replay)? == fixture.anchor.state_root);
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
    } = fixture;
    let mut nodes = Vec::new();
    let prior_wait = Duration::from_secs(5);
    let start = Instant::now() - Duration::from_secs(3600) - prior_wait;
    let boundary = start + prior_wait;
    let wake = boundary + Duration::from_secs(3600);
    let deadline = wake + DEADLINE;
    for (i, (mut progress, channel)) in drivers.into_iter().zip(mesh.channels).enumerate() {
        let pipeline = &services.0[i];
        progress.observe_resident_demand(false);
        if let Some(prev) = round.checked_sub(1) {
            let mut votes = keys
                .iter()
                .enumerate()
                .filter(|(n, _)| *n != i)
                .map(|(_, key)| sign_vote(genesis, prev, Phase::Precommit, None, &set, key))
                .collect::<Result<Vec<_>>>()?;
            votes.sort_by_key(|vote| vote.validator_id);
            progress.receive(ids[(i + 1) % 4], &Message::FarRoundWitness(votes))?;
            progress.poll_after_receive(pipeline, start)?;
            while progress.round() != prev {
                ensure!(Instant::now() < deadline, "catch-up ACK timeout");
                progress.poll_acknowledgements(pipeline)?;
            }
            progress.poll_after_receive(pipeline, start)?;
            let precommit = progress.consensus_diagnostic(start);
            ensure!(precommit["precommit"]["remaining_us"] == prior_wait.as_micros() as u64);
            progress.poll_after_receive(pipeline, boundary)?;
            while progress.round() != round {
                ensure!(Instant::now() < deadline, "round ACK timeout");
                progress.poll_acknowledgements(pipeline)?;
            }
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
            ensure!(state["business_failures"] == 0 && state["business_active"] == false);
            ensure!(state["propose"]["waiting_for_first_work"] == true);
            ensure!(state["propose"]["timer_armed"] == false);
            ensure!(state["pending_journal"].is_null() && progress.pending_message().is_none());
            ensure!(progress.round() == round && progress.head().is_none());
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
    let proposer = set.leader(1, round)?;
    let leader = ids
        .iter()
        .position(|id| *id == proposer)
        .context("missing leader")?;

    if leader_only {
        let sender = (leader + 1) % 4;
        let sent = Instant::now();
        let tx = nodes[sender].transactions_message(raw.clone())?;
        let mask = nodes[sender].transactions_available_recipients();
        ensure!(nodes[sender]
            .try_submit_transactions_to(&tx, &mask)?
            .is_some());
        let received = loop {
            ensure!(sent.elapsed() < DEADLINE, "gossip timeout");
            for (i, node) in nodes.iter_mut().enumerate() {
                node.poll_io(1000 + sent.elapsed().as_millis() as u64, Instant::now())?;
                node.poll(&services.0[i], wake + sent.elapsed())?;
            }
            if let Some(
                crate::native_pipeline::consensus::native_lifecycle::TransactionSource::Raw {
                    message,
                    ..
                },
            ) = nodes[leader].take_transactions()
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
                    ensure!(node.progress.round() == round, "unexpected round change");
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
            "round={round} idle_seconds=3600 durable_heads=4 elapsed_ms={}",
            sent.elapsed().as_millis()
        );

        return Ok(());
    }
    use crate::native_fresh_rpc::{DeferredRpcHandler, DeferredRpcReply};
    use crate::native_pipeline::service::{resident_idle_fixture, rpc::hex};
    use novovm_protocol::uca_application::{ApplicationGrantReceiptV1, SignedApplicationGrantV1};

    let expected_round = round + u64::from(offline) + u64::from(delayed);
    let successor = set.leader(1, round + 1)?;
    let next = set.leader(1, expected_round)?;
    let sender = ids
        .iter()
        .position(|id| *id != proposer && *id != next && (!delayed || *id != successor))
        .context("no non-proposer ingress")?;
    let mut owners = nodes
        .into_iter()
        .zip(services.0.drain(..))
        .enumerate()
        .map(|(i, (controller, pipeline))| {
            resident_idle_fixture::lifecycle(
                controller,
                pipeline,
                context,
                set.clone(),
                component_transport_key(i),
                paths[i].to_path_buf(),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let intent = SignedApplicationGrantV1::decode(&raw[0])?.intent;
    let command = intent.command_id()?;
    let request = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"nov_sendRawTransaction","params":[hex(&raw[0])]});
    let online = |i: usize| !offline || i != leader;
    let gate = Duration::from_secs(45);
    let members: Vec<_> = set
        .members()
        .iter()
        .map(|m| (m.public_key().to_vec(), m.weight()))
        .collect();
    let sent = Instant::now();
    let token = match DeferredRpcHandler::start(&mut owners[sender], request) {
        DeferredRpcReply::Pending(token) => token,
        DeferredRpcReply::Ready(reply) => anyhow::bail!("admission failed: {reply}"),
    };
    let mut accepted = false;
    if reopen_ingress {
        // No peer polls, RPC retry or manual proposal. Drop all admission
        // state while retaining the real controller, socket and AOEM owner.
        loop {
            ensure!(sent.elapsed() < gate, "admission deadline");
            let ingress = &mut owners[sender];
            ingress.poll(Instant::now())?;
            if let Some(reply) = DeferredRpcHandler::poll(ingress, token) {
                ensure!(reply["result"]["tx_hash"] == hex(&command));
                ensure!(reply["result"]["admission_durable"] == true);
                break;
            }
        }
        let node = owners.remove(sender).node;
        let mut fresh = crate::native_pipeline::service::rpc::RpcLifecycle::new(node, 8)?;
        ensure!(fresh.status()["nuap_recovery_queued"] == 1);
        while fresh.status()["nuap_recovery_active"] == true {
            ensure!(sent.elapsed() < gate, "recovery deadline");
            fresh.poll(Instant::now())?;
        }
        ensure!(fresh.status()["pending"] == 1);
        owners.insert(sender, fresh);
        accepted = true;
    }
    let mut switched = [None; 4];
    let mut stages = [None; 4];
    loop {
        if sent.elapsed() >= gate {
            for (i, rpc) in owners.iter_mut().enumerate() {
                println!(
                    "voter={i} state={}",
                    rpc.node
                        .controller
                        .progress
                        .consensus_diagnostic(Instant::now())
                );
            }
            anyhow::bail!("R{round} proposer={leader} admission={accepted} missed 45s");
        }
        for (i, rpc) in owners.iter_mut().enumerate() {
            // Initially only two voters can poll. The third resumes after
            // the base proposal timeout. A minority must never finalize.
            if partition && sent.elapsed() < Duration::from_secs(7) {
                ensure!(rpc.node.controller.progress.head().is_none());
                if ids[i] == next {
                    continue;
                }
            }
            // Stall the successor after its first precommit, without
            // injecting votes, offers or manipulating consensus clocks.
            if delayed
                && ids[i] == successor
                && (Duration::from_secs(8)..Duration::from_secs(22)).contains(&sent.elapsed())
            {
                continue;
            }
            if !online(i) {
                continue;
            }
            rpc.poll(Instant::now())?;
            if i == sender && !accepted {
                if let Some(reply) = DeferredRpcHandler::poll(rpc, token) {
                    ensure!(
                        reply["result"]["tx_hash"] == hex(&command),
                        "admission: {reply}"
                    );
                    accepted = true;
                    println!("ingress={i} admitted_ms={}", sent.elapsed().as_millis());
                }
            }
            let node = &rpc.node.controller;
            ensure!(
                !node.is_frozen() && node.rejected_execution() == 0,
                "node {i} execution failed"
            );
            let stage = (
                node.progress.context().height,
                node.progress.round(),
                node.progress.step(),
            );
            if stages[i] != Some(stage) {
                stages[i] = Some(stage);
                let state = node.progress.consensus_diagnostic(Instant::now());
                println!(
                    "{}",
                    serde_json::json!({"event":"stage","node":i,"at_us":sent.elapsed().as_micros(),"state":state})
                );
                if stage.0 == 1 && stage.1 != round {
                    ensure!(
                        state["business_failures"] == stage.1 - round,
                        "unexpected backoff at takeover: {state}"
                    );
                }
            }
            if node.progress.context().height == 1 {
                let current = node.progress.round();
                ensure!(
                    (round..=expected_round).contains(&current),
                    "unexpected R{current}"
                );
                if current != round && switched[i].is_none() {
                    switched[i] = Some(sent.elapsed().as_millis());
                }
            }
        }
        if accepted
            && owners
                .iter()
                .enumerate()
                .all(|(i, rpc)| !online(i) || rpc.node.controller.progress.context().height == 2)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let head = owners[sender]
        .node
        .controller
        .progress
        .head()
        .context("missing durable head")?;
    ensure!(head.height == 1);
    let durable_ms = sent.elapsed().as_millis();
    let mut evidence = None;
    // Independently read the committed archive from each online store, verify
    // its quorum against the original validator set and bind the exact NUAP.
    for (i, rpc) in owners.iter_mut().enumerate() {
        let node = &rpc.node.controller;
        if !online(i) {
            ensure!(node.progress.head().is_none() && node.progress.round() == round);
            continue;
        }
        println!(
            "archive voter={i} speculative_executions={} requests={} durable_ms={durable_ms}",
            node.executed(),
            node.requested_bodies
        );
        ensure!(
            node.progress.head() == Some(head)
                && (1..=1 + u64::from(offline) + u64::from(delayed)).contains(&node.executed())
        );
        let mut read = ArchiveRead::new(1, head, genesis, set.clone())?;
        let archived = loop {
            ensure!(sent.elapsed() < gate, "archive deadline");
            // Keep servicing the owner of the bounded projection read slot.
            rpc.poll(Instant::now())?;
            if let Some(block) = read.poll(&rpc.node.pipeline)? {
                break block.context("missing archived grant")?;
            }
            std::thread::yield_now();
        };
        use sha2::{Digest, Sha256};
        if i == sender {
            evidence = Some(
                crate::native_pipeline::consensus::statement::finalized_header::encode(&archived)?,
            );
        }
        archived.proposal().verify(&set)?;
        ensure!(
            archived.proposal().proposer_id == next
                && archived.proposal().round == expected_round
                && archived.proposal().value == head.block_hash
        );
        let qc = archived.certificate().verify(&set)?;
        let digest = Sha256::digest(novovm_consensus::round_bft::wire::encode_quorum(
            archived.certificate(),
        )?);
        println!(
            "{}",
            serde_json::json!({"event":"archive","node":i,"qc_sha256":hex(&digest),"weight":qc.signed_weight(),"round":qc.round(),"proposer":hex(&next)})
        );
        ensure!(
            qc.round() == expected_round
                && qc.phase() == Phase::Precommit
                && qc.value() == Some(head.block_hash)
        );
        ensure!(archived.point() == head && archived.stored().raw_transactions() == raw.as_slice());
        let receipts = archived.stored().receipt_bytes();
        ensure!(receipts.len() == 1);
        let receipt = ApplicationGrantReceiptV1::decode(&receipts[0])?;
        ensure!(
            receipt.command_id == command
                && receipt.grant_id == intent.selector.grant_id()?
                && receipt.previous_revision == 0
                && !receipt.revoked
        );
    }
    let witness = |path: &Path, encoded: Option<Vec<u8>>| -> Result<()> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let case = format!(
            "{}::cold_archive_witness",
            module_path!().split_once("::").unwrap().1
        );
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--ignored", "--exact", &case, "--nocapture"])
            .env("NOVOVM_WITNESS_PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("witness pipe")?
            .write_all(&postcard::to_allocvec(&(
                &members,
                genesis,
                anchor,
                head,
                expected_round,
                raw.clone(),
                encoded,
            ))?)?;
        let result = child.wait_with_output()?;
        let output = String::from_utf8(result.stdout)?;
        ensure!(
            result.status.success()
                && output.contains("verified cold archive")
                && output.contains("1 passed"),
            "witness: {output}"
        );
        Ok(())
    };
    witness(&replay, Some(evidence.context("missing certified bytes")?))?;
    let verified = sent.elapsed();
    println!(
        "{}",
        serde_json::json!({"event":"verified","round":round,"offline":offline,"proposer":leader,"sender":sender,"switched_ms":switched,"qc_round":expected_round,"durable_ms":durable_ms,"verified_us":verified.as_micros(),"command":hex(&command),"block":hex(&head.block_hash)})
    );
    ensure!(verified < gate, "independent finality missed 45s");
    if offline {
        let rejoined = Instant::now();
        while owners[leader].node.controller.progress.context().height == 1 {
            ensure!(
                rejoined.elapsed() < DEADLINE,
                "offline proposer did not catch up"
            );
            for rpc in &mut owners {
                rpc.poll(Instant::now())?;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("rejoin_ms={}", rejoined.elapsed().as_millis());
    }
    for rpc in owners {
        ensure!(rpc.node.controller.progress.head() == Some(head));
        rpc.node.shutdown()?;
    }
    witness(&paths[sender], None)?;
    let elapsed = sent.elapsed();
    println!(
        "cold_verified round={round} offline={offline} partition={partition} delayed={delayed} total_us={}",
        elapsed.as_micros()
    );
    ensure!(elapsed < gate, "cold verification missed 45s");
    if reopen_ingress {
        ensure!(paths.len() == 4 && head.height == 1);
        let started = Instant::now();
        for (i, path) in paths.iter().enumerate() {
            let reopened = CandidatePipeline::start(config(path)?, OpenMode::Existing)?;
            let journal = open_journal(
                ValidatorJournal::open(&reopened, genesis, anchor, set.clone(), keys[i].clone())?,
                &reopened,
            )?;
            let recovered = super::progress(journal, &reopened, set.clone())?;
            ensure!(
                recovered.head() == Some(head),
                "cold head mismatch at store {i}"
            );
            ensure!(
                recovered.context().height == 2,
                "wrong next height at store {i}"
            );
            drop(recovered);
            reopened.shutdown()?;
            println!("post_finality store={i} full_head_equal=true next_height=2");
        }
        println!(
            "post_finality stores=4 cold_us={} head={}",
            started.elapsed().as_micros(),
            serde_json::to_string(&head)?
        );
    }
    Ok(())
}

fn consensus_crypto() -> Result<Arc<crate::native_pipeline::consensus::crypto::AoemConsensusCrypto>>
{
    let facade = novovm_exec::AoemExecFacade::open(&library()?, Default::default())?;
    Ok(Arc::new(
        crate::native_pipeline::consensus::crypto::AoemConsensusCrypto::new(&facade)?,
    ))
}

// Only the test harness invokes this with public fixture inputs. No signer,
// signing journal or validator secret is required by this process.
#[test]
#[ignore = "child process for a closed qualification store"]
fn cold_archive_witness() -> Result<()> {
    use crate::native_pipeline::consensus::statement::finalized_header;
    use novovm_protocol::uca_application::{ApplicationGrantReceiptV1, SignedApplicationGrantV1};
    use std::io::Read;
    let path =
        PathBuf::from(std::env::var_os("NOVOVM_WITNESS_PATH").context("missing closed store")?);
    let mut bytes = Vec::new();
    std::io::stdin().take(65536).read_to_end(&mut bytes)?;
    type Input = (
        Vec<(Vec<u8>, u64)>,
        ConsensusContext,
        ParentPoint,
        ParentPoint,
        u64,
        Vec<Vec<u8>>,
        Option<Vec<u8>>,
    );
    let (members, genesis, anchor, head, expected_round, rows, evidence): Input =
        postcard::from_bytes(&bytes)?;
    ensure!(members.len() == 4 && members.iter().all(|(_, w)| *w == 1));
    ensure!(rows.len() == 1);
    let raw = rows[0].clone();
    let set = Arc::new(ValidatorSet::new_with_verifier(
        CHAIN,
        1,
        1,
        members
            .into_iter()
            .map(|(pk, w)| Validator::new(pk, w))
            .collect::<Result<Vec<_>>>()?,
        consensus_crypto()?,
    )?);
    ensure!(
        genesis.validator_set_hash == set.hash()
            && genesis.chain_id == CHAIN
            && genesis.height == 1
            && head.height == 1
    );
    let pipeline = CandidatePipeline::start(super::grants::config(&path)?, OpenMode::Existing)?;
    if let Some(bytes) = evidence {
        let (header, _) = finalized_header::verify_with_decision(&bytes, &set, genesis, &anchor)?;
        ensure!(header.point() == head && header.transaction_count() == 1);
        let request = BatchRequest::from_application(rows, *header.execution_context(), policy())?;
        let deadline = Instant::now() + DEADLINE;
        let mut ticket = submit_request(&pipeline, request, deadline)?;
        loop {
            ensure!(Instant::now() < deadline, "independent replay deadline");
            if let Some(done) = ticket.try_take()? {
                header.check_replayed_candidate(done.candidate().packet())?;
                ensure!(!done.persisted.already_present);
                break;
            }
            std::thread::yield_now();
        }
        pipeline.shutdown()?;
        println!("verified cold archive by independent execution");
        return Ok(());
    }
    let mut read = ArchiveRead::new(1, head, genesis, set.clone())?;
    let deadline = Instant::now() + DEADLINE;
    let block = loop {
        ensure!(Instant::now() < deadline, "cold archive deadline");
        if let Some(block) = read.poll(&pipeline)? {
            break block.context("missing cold archive")?;
        }
        std::thread::yield_now();
    };
    let encoded = finalized_header::encode(&block)?;
    let (header, _) = finalized_header::verify_with_decision(&encoded, &set, genesis, &anchor)?;
    ensure!(header.point() == head && block.certificate().verify(&set)?.round() == expected_round);
    #[cfg(feature = "iroh-transport")]
    {
        use crate::native_pipeline::persistence::StoredCandidate;
        use sha2::{Digest, Sha256};
        header.check_recovered_candidate(block.stored())?;
        let execution = header.execution_context();
        finalized_header::check_spend_tip(execution, &anchor)?;
        let mut fork = anchor;
        fork.block_hash[0] ^= 1;
        ensure!(finalized_header::check_spend_tip(execution, &fork).is_err());
        let mut stale = anchor;
        stale.state_root[0] ^= 1;
        ensure!(finalized_header::check_spend_tip(execution, &stale).is_err());
        let digest = Sha256::digest(&encoded).into();
        finalized_header::indexed_candidate(&encoded, digest, |_, _| {
            Ok(Some(block.stored().as_ref()))
        })?;
        ensure!(finalized_header::indexed_candidate::<&StoredCandidate>(
            &encoded,
            digest,
            |_, _| Ok(None)
        )
        .is_err());
        ensure!(
            finalized_header::indexed_candidate(&[], digest, |_, _| Ok(Some(
                block.stored().as_ref()
            )))
            .is_err()
        );
        let mut foreign = genesis;
        foreign.chain_id ^= 1;
        ensure!(finalized_header::verify_with_decision(&encoded, &set, foreign, &anchor).is_err());
        let mut changed = encoded.clone();
        *changed.last_mut().context("missing signed evidence")? ^= 1;
        ensure!(
            finalized_header::indexed_candidate(&changed, digest, |_, _| Ok(Some(
                block.stored().as_ref()
            )))
            .is_err()
        );
    }
    ensure!(block.stored().raw_transactions() == std::slice::from_ref(&raw));
    let intent = SignedApplicationGrantV1::decode(&raw)?.intent;
    let receipts = block.stored().receipt_bytes();
    ensure!(receipts.len() == 1);
    let receipt = ApplicationGrantReceiptV1::decode(&receipts[0])?;
    ensure!(
        receipt.command_id == intent.command_id()?
            && receipt.grant_id == intent.selector.grant_id()?
            && receipt.previous_revision == 0
            && !receipt.revoked
    );
    let mut tampered = encoded;
    *tampered.last_mut().context("empty header")? ^= 1;
    ensure!(finalized_header::verify_with_decision(&tampered, &set, genesis, &anchor).is_err());
    pipeline.shutdown()?;
    println!("verified cold archive");
    Ok(())
}
