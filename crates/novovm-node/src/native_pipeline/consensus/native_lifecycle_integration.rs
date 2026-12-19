//! Fixtures supply local business bodies only: one leader input in the original
//! lifecycle test, or independently prepared follower inputs in the overlap test.
//! They do not forward protocol messages, construct votes/QCs or register results.
//! All remote body requests, native delivery and AOEM execution are node code.
use super::grants::{config, grants, Grants};
use super::*;
use crate::native_pipeline::consensus::{
    bodies::{BodyLimits, CandidateBodies},
    native_lifecycle::{DeliveryLimits, NativeLifecycle},
};
use novovm_protocol::uca_application::{ApplicationGrantReceiptV1, SignedApplicationGrantV1};

#[test]
#[ignore = "real AOEM; four native sockets, exact-body retrieval and autonomous execution"]
fn native_lifecycle_single_body_three_heights_cpu() -> Result<()> {
    run_lifecycle(ExecutionBackend::CpuCallbacks)
}
#[test]
#[ignore = "real AOEM full algebraic backend; not a performance measurement"]
fn native_lifecycle_single_body_three_heights_algebraic() -> Result<()> {
    run_lifecycle(ExecutionBackend::AoemIntegerV7)
}

#[test]
#[ignore = "real AOEM; follower preparation before a real native leader proposal"]
fn native_lifecycle_follower_preparation_cpu() -> Result<()> {
    follower_preparation(ExecutionBackend::CpuCallbacks)
}

#[test]
#[ignore = "real AOEM algebraic execution; no synthetic proposal or QC"]
fn native_lifecycle_follower_preparation_algebraic() -> Result<()> {
    follower_preparation(ExecutionBackend::AoemIntegerV7)
}

fn follower_preparation(backend: ExecutionBackend) -> Result<()> {
    let Fixture {
        ids,
        set,
        mut mesh,
        mut services,
        anchor,
        drivers,
        ..
    } = fixture(backend)?;
    let context = batch_context(anchor.state_root);
    let raw = super::super::chain_integration::raw_at(1)?;
    let body = Arc::new(Message::ApflBody {
        context,
        batch: Arc::new(ApflTransferBatch::from_raw(
            &raw,
            ApflLimits {
                transactions: 8,
                transaction_bytes: 1024,
                body_bytes: 8192,
            },
        )?),
    });
    let mut reversed = raw;
    reversed.reverse();
    let alternative = Arc::new(Message::ApflBody {
        context,
        batch: Arc::new(ApflTransferBatch::from_raw(
            &reversed,
            ApflLimits {
                transactions: 8,
                transaction_bytes: 1024,
                body_bytes: 8192,
            },
        )?),
    });
    let leader = ids
        .iter()
        .position(|id| *id == set.leader(1, 0).unwrap())
        .unwrap();
    let different = (leader + 1) % ids.len();
    let mut nodes = Vec::new();
    for (i, (driver, channel)) in drivers
        .into_iter()
        .zip(std::mem::take(&mut mesh.channels))
        .enumerate()
    {
        nodes.push(NativeLifecycle::new(
            driver,
            CandidateBodies::new(
                &services.0[i],
                context,
                policy(),
                codec(),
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
            codec(),
        )?);
    }
    // Only followers receive local input here. Actual AOEM verification and
    // execution must finish without any leader proposal or fixture registration.
    for (i, node) in nodes.iter_mut().enumerate() {
        if i != leader {
            ensure!(node.offer(if i == different { &alternative } else { &body })?);
        }
    }
    let now = Instant::now();
    let deadline = Instant::now() + DEADLINE;
    loop {
        ensure!(
            Instant::now() < deadline,
            "followers did not prepare without leader"
        );
        for (i, node) in nodes.iter_mut().enumerate() {
            // Freeze protocol time only in this functional setup: slow GPU
            // initialization must not turn the no-proposal assertion into a
            // timer test. The finite wall-clock deadline still bounds execution.
            node.poll(&services.0[i], now)?;
            ensure!(!node.is_frozen());
            ensure!(
                node.progress.head().is_none(),
                "preparation published state"
            );
            ensure!(
                node.progress.step() == TimeoutStep::Propose,
                "preparation alone advanced signing phase"
            );
            // Recovery legitimately queues unsigned RequestDecision probes.
            // It must not emit any candidate/vote/decision while preparing.
            node.assert_only_initial_archive_probes_for_test()?;
        }
        if nodes
            .iter()
            .enumerate()
            .all(|(i, node)| i == leader || node.executed() == 1)
        {
            break;
        }
        std::thread::yield_now();
    }
    ensure!(nodes[leader].executed() == 0);
    ensure!(nodes[leader].offer(&body)?);
    let deadline = Instant::now() + DEADLINE;
    loop {
        ensure!(
            Instant::now() < deadline,
            "prepared followers failed native consensus"
        );
        for (i, node) in nodes.iter_mut().enumerate() {
            node.poll_io(1000 + now.elapsed().as_millis() as u64, Instant::now())?;
            node.poll(&services.0[i], now)?;
            ensure!(!node.is_frozen());
        }
        if nodes
            .iter()
            .all(|node| node.progress.head().is_some_and(|head| head.height == 1))
        {
            break;
        }
        std::thread::yield_now();
    }
    let head = nodes[leader].progress.head().unwrap();
    for (i, node) in nodes.iter().enumerate() {
        ensure!(
            node.progress.head() == Some(head),
            "local alternative replaced leader value"
        );
        ensure!(
            node.executed() == if i == different { 2 } else { 1 },
            "matching candidate reran or different body bypassed independent execution"
        );
        if i == different {
            ensure!(
                node.requested_bodies > 0,
                "different candidate bypassed exact-body request"
            );
        } else {
            ensure!(
                node.requested_bodies == 0,
                "matching preparation was not reused"
            );
        }
    }
    drop(nodes);
    services.shutdown()
}

fn run_lifecycle(backend: ExecutionBackend) -> Result<()> {
    let Grants {
        fixture,
        limits,
        context: initial_context,
        batches,
    } = grants(backend, 3, 2)?;
    let Fixture {
        paths,
        keys,
        ids,
        set,
        genesis,
        mut mesh,
        mut services,
        anchor,
        drivers,
        ..
    } = fixture;
    let lifecycle = |pipeline: &CandidatePipeline, driver, channel| {
        let bodies = CandidateBodies::new(
            pipeline,
            initial_context,
            policy(),
            limits,
            BodyLimits {
                bodies: 8,
                bytes: 256 * 1024,
                inflight: 2,
            },
        )?;
        NativeLifecycle::new(
            driver,
            bodies,
            channel,
            &set,
            DeliveryLimits {
                messages_per_peer: 32,
                bytes_per_peer: 512 * 1024,
            },
            policy(),
            limits,
        )
    };
    let mut nodes = Vec::new();
    for (i, (driver, channel)) in drivers
        .into_iter()
        .zip(std::mem::take(&mut mesh.channels))
        .enumerate()
    {
        nodes.push(lifecycle(&services.0[i], driver, channel)?);
    }
    use novovm_protocol::native_query::{ProposalJournalAction, ProposalStep};
    let start = Instant::now();
    let mut final_head = None;
    for height in 1..=3 {
        let parent = nodes[0].progress.parent();
        ensure!(parent.height == height - 1, "height did not advance");
        let mut context = initial_context;
        context.parent_state_root = parent.state_root;
        context.height = height;
        context.parent_height = parent.height;
        context.parent_block_hash = parent.block_hash;
        context.parent_receipt_root = parent.receipt_batch_commitment;
        context.parent_state_version = parent.state_version;
        context.slot = height - 1;
        context.timestamp_unix_ms += height;
        let raw = batches[(height - 1) as usize].clone();
        let hash = SignedApplicationGrantV1::decode(&raw[0])?
            .intent
            .command_id()?;
        let body = Arc::new(Message::Body {
            context,
            raw_transactions: raw.clone(),
        });
        let leader = ids
            .iter()
            .position(|id| *id == set.leader(height, 0).unwrap())
            .unwrap();
        let laggard = (leader + 1) % 4;
        assert!(nodes[leader].current_local_proposal(hash)?.is_none());
        let initial_progress = nodes[leader].proposal_progress();
        assert_eq!(initial_progress.step, ProposalStep::Propose);
        assert!(initial_progress.pending_journal.is_none());
        assert!(initial_progress.proposed_round.is_none());
        assert!(initial_progress.prevote_qc.is_none());
        let mut awaiting_proposal_ack = false;
        let mut saw_prevote_qc = false;
        let mut proposed_value = None;
        let mut sent = false;
        if height == 1 {
            let mut bounded = CandidateBodies::new(
                &services.0[leader],
                context,
                policy(),
                limits,
                BodyLimits {
                    bodies: 1,
                    bytes: 32768,
                    inflight: 1,
                },
            )?;
            ensure!(
                bounded
                    .offer(&body, false, &nodes[leader].progress)
                    .is_err(),
                "unsolicited body bypassed proposal demand"
            );
            ensure!(
                bounded.offer(&body, true, &nodes[leader].progress)?,
                "bounded first body rejected"
            );
            let mut reversed = raw.clone();
            reversed.reverse();
            let alternative = Arc::new(Message::Body {
                context,
                raw_transactions: reversed,
            });
            let before = bounded.retained();
            ensure!(
                !bounded.offer(&alternative, true, &nodes[leader].progress)?,
                "body count limit bypassed"
            );
            ensure!(
                Arc::strong_count(&alternative) == 1 && bounded.retained() == before,
                "backpressure consumed caller input"
            );
            ensure!(
                bounded
                    .poll(&services.0[laggard], &mut nodes[leader].progress)
                    .is_err()
                    && bounded.is_frozen(),
                "foreign execution owner accepted"
            );
            let mut invalid = raw.clone();
            *invalid[0].last_mut().unwrap() ^= 1;
            ensure!(
                nodes[leader].offer(&Arc::new(Message::Body {
                    context,
                    raw_transactions: invalid,
                }))?,
                "invalid-signature input not queued for independent validation"
            );
        }
        ensure!(nodes[leader].offer(&body)?, "local input was backpressured");
        // Same bytes do not create another execution; stale parent never enters.
        ensure!(nodes[leader].offer(&body)?, "idempotent body offer failed");
        let mut wrong = context;
        wrong.parent_state_root = [9; 32];
        ensure!(
            nodes[leader]
                .offer(&Arc::new(Message::Body {
                    context: wrong,
                    raw_transactions: raw
                }))
                .is_err(),
            "wrong parent accepted"
        );
        let deadline = Instant::now() + DEADLINE;
        let mut released = height != 1;
        let mut last_transition = vec![None; nodes.len()];
        let height_start = Instant::now();
        loop {
            ensure!(
                Instant::now() < deadline,
                "native lifecycle timeout h{height} leader={leader} laggard={laggard} released={released} sent={sent} journal_ack_pending_seen={awaiting_proposal_ack} prevote_qc_seen={saw_prevote_qc}: {:?}",
                nodes
                    .iter()
                    .map(|n| (
                        n.progress.context().height,
                        n.progress.round(),
                        n.progress.step(),
                        n.progress.head().map(|h| h.height),
                        n.executed(),
                        n.requested_bodies,
                        n.served_bodies,
                        n.rejected_messages,
                        n.pending_deliveries()
                    ))
                    .collect::<Vec<_>>()
            );
            if !released
                && nodes
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != laggard)
                    .all(|(_, n)| n.progress.head().is_some_and(|h| h.height == height))
            {
                released = true;
            }
            for (i, node) in nodes.iter_mut().enumerate() {
                // The fourth node's socket still receives/ACKs only after its
                // application takes custody. Three honest nodes must decide
                // without waiting for its missing execution or delivery.
                node.poll_io(1000 + start.elapsed().as_millis() as u64, Instant::now())?;
                if i != laggard || released {
                    node.poll(&services.0[i], Instant::now())?;
                }
                ensure!(!node.is_frozen(), "healthy lifecycle froze");
                let proposal = node.proposal_progress();
                let transition = (
                    node.progress.round(),
                    proposal.step,
                    proposal.pending_journal.is_some(),
                    proposal.proposed_round,
                    proposal.prevote_qc.map(|qc| (qc.round, qc.candidate_ready)),
                    node.executed(),
                    node.progress.head().map(|head| head.height),
                );
                if last_transition[i] != Some(transition) {
                    last_transition[i] = Some(transition);
                    eprintln!(
                        "NUAP h={height} ms={} node={i} paused={} round={} step={:?} journal={} proposed={:?} qc_round_ready={:?} executed={} published={:?} requested={} served={} rejected={} rejected_execution={} queued={}",
                        height_start.elapsed().as_millis(),
                        i == laggard && !released,
                        transition.0, transition.1, transition.2, transition.3, transition.4,
                        transition.5, transition.6, node.requested_bodies, node.served_bodies,
                        node.rejected_messages, node.rejected_execution(), node.pending_deliveries(),
                    );
                }
            }
            let node = &nodes[leader];
            let progress = node.proposal_progress();
            if node.progress.context().height == height {
                if let Some(qc) = progress.prevote_qc {
                    assert_eq!(qc.round, 0);
                    assert_eq!(Some(qc.value), proposed_value);
                    assert!(qc.candidate_ready);
                    saw_prevote_qc = true;
                }
            }
            assert!(node.current_local_proposal([0xff; 32])?.is_none());
            if let Some(observed) = node.current_local_proposal(hash)? {
                if let Some(transition) = progress.pending_journal {
                    if let ProposalJournalAction::Proposal { round, value } = transition.action {
                        assert_eq!(round, 0);
                        assert_eq!(value, observed.value);
                        assert_eq!(progress.step, ProposalStep::Propose);
                        assert!(progress.proposed_round.is_none());
                        assert!(observed.signed_proposal.is_none());
                        awaiting_proposal_ack |= transition.submitted;
                    }
                }
                if let Some(signed) = &observed.signed_proposal {
                    assert_eq!(progress.proposed_round, Some(0));
                    use crate::native_pipeline::consensus::wire::decode_proposal;
                    use novovm_protocol::native_query::ProposalDispatch;
                    let proposal = decode_proposal(&signed.wire)?;
                    proposal.verify(&set)?;
                    assert_eq!(proposal.value, observed.value);
                    assert_eq!(proposal.proposer_id, ids[leader]);
                    assert_eq!(proposal.context.height, height);
                    assert_eq!(proposal.round, 0);
                    assert_eq!(signed.proposer, ids[leader]);
                    if proposed_value.is_none() {
                        use novovm_protocol::native_query::{
                            self, Answer, ConsensusProposalStatus, Frame, ProposalObservation,
                            Query, Request, Response,
                        };
                        let request = Request {
                            session: [1; 32],
                            sequence: 1,
                            query: Query::ConsensusProposalProgress {
                                height,
                                round: 0,
                                hash,
                            },
                        };
                        let reply = Response {
                            request: request.clone(),
                            answer: Answer::ConsensusProposalProgress {
                                status: ConsensusProposalStatus {
                                    current_height: height,
                                    current_round: 0,
                                    observation: Some(ProposalObservation {
                                        in_pending_pool: true,
                                        selection_gate: Some("body_owner_accepted".into()),
                                        in_local_offer: Some(true),
                                        candidate: Some(observed.clone()),
                                    }),
                                },
                                progress: Some(progress),
                            },
                        };
                        let bytes = native_query::encode(Frame::Response(reply.clone()))
                            .map_err(anyhow::Error::msg)?;
                        assert_eq!(
                            native_query::decode_response(&bytes, &request),
                            Ok(Some(reply))
                        );
                    }
                    proposed_value = Some(observed.value);
                    sent |= matches!(
                        signed.dispatch,
                        ProposalDispatch::Sent | ProposalDispatch::Delivered
                    );
                }
            }
            if nodes.iter().all(|n| {
                n.progress.head().is_some_and(|h| h.height == height)
                    && n.progress.context().height == height + 1
            }) {
                break;
            }
            std::thread::yield_now();
        }
        let head = nodes[0].progress.head().unwrap();
        assert_eq!(proposed_value, Some(head.block_hash));
        assert!(
            awaiting_proposal_ack,
            "no private signed proposal awaiting ACK was observed"
        );
        assert!(
            saw_prevote_qc,
            "no valid-value prevote QC with its candidate was observed"
        );
        assert!(sent, "no exact local proposal send was observed");
        assert!(nodes[leader].current_local_proposal(hash)?.is_none());
        ensure!(
            nodes.iter().all(|n| n.progress.head() == Some(head)),
            "different published heads"
        );
        ensure!(
            nodes.iter().all(|n| n.executed() == height),
            "duplicate execution or fixture bypass"
        );
        final_head = Some(head);
    }
    ensure!(
        nodes.iter().map(|n| n.requested_bodies).sum::<u64>() >= 9,
        "missing remote exact-body requests"
    );
    ensure!(
        nodes.iter().map(|n| n.served_bodies).sum::<u64>() >= 9,
        "missing native body responses"
    );
    let head = final_head.unwrap();
    ensure!(
        nodes
            .iter()
            .map(NativeLifecycle::rejected_execution)
            .sum::<u64>()
            == 1,
        "bad signature was not rejected exactly once"
    );
    drop(nodes);
    services.shutdown()?;
    use crate::native_pipeline::service::{
        resident_idle_fixture,
        rpc::{hex, StartupProjection},
    };
    let cold = Mesh::with_codec(
        &keys,
        MessageDomain {
            chain_id: genesis.chain_id,
            genesis: genesis.genesis_config_commitment,
            protocol: genesis.protocol_commitment,
            validators: set.clone(),
        },
        limits,
    )?;
    assert_eq!(cold.channels.len(), paths.len());
    for (i, channel) in cold.channels.into_iter().enumerate() {
        let path = &paths[i];
        let mut p = CandidatePipeline::start(config(path)?, OpenMode::Existing)?;
        // Same empty handoff as resident reopen. Only ChainRecovery can fill it.
        p.startup_projection = Some(Box::new(std::sync::Mutex::new(StartupProjection::new(
            None,
        ))));
        let journal = open_journal(
            ValidatorJournal::open(&p, genesis, anchor, set.clone(), keys[i].clone())?,
            &p,
        )?;
        ensure!(journal.head() == Some(head), "cold published head differs");
        let driver = super::progress(journal, &p, set.clone())?;
        let mut rpc = resident_idle_fixture::lifecycle(
            lifecycle(&p, driver, channel)?,
            p,
            initial_context,
            set.clone(),
            component_transport_key(i),
            path.clone(),
        )?;
        // Before any lifecycle poll, the hash-only index must already cover
        // every recovered grant. Independently read and verify each block below.
        let status = rpc.status();
        assert_eq!(status["rpc_indexed_height"], head.height);
        assert_eq!(status["archive_projection_blocks"], head.height);
        assert_eq!(status["warm_projection_blocks"], 0);
        assert!(status["projection_error"].is_null());
        for height in 1..=3 {
            let mut read = ArchiveRead::new(height, head, genesis, set.clone())?;
            let deadline = Instant::now() + DEADLINE;
            let archived = loop {
                if let Some(block) = read.poll(&rpc.node.pipeline)? {
                    break block.context("missing archived grant batch")?;
                }
                ensure!(Instant::now() < deadline, "archive deadline");
                std::thread::yield_now();
            };
            ensure!(
                archived.certificate().verify(&set)?.value() == Some(archived.point().block_hash),
                "invalid cold QC"
            );
            ensure!(
                archived.stored().receipt_bytes().len() == 2,
                "receipt count differs"
            );
            for (receipt, raw) in archived
                .stored()
                .receipt_bytes()
                .iter()
                .zip(&batches[(height - 1) as usize])
            {
                let receipt = ApplicationGrantReceiptV1::decode(receipt)?;
                let intent = SignedApplicationGrantV1::decode(raw)?.intent;
                ensure!(
                    receipt.command_id == intent.command_id()?
                        && receipt.grant_id == intent.selector.grant_id()?
                        && receipt.previous_revision == height - 1
                        && !receipt.revoked,
                    "cold grant receipt mismatch"
                );
                let hash = hex(&receipt.command_id);
                let answer = rpc.handle(serde_json::json!({
                    "jsonrpc":"2.0", "id":1, "method":"nov_getTransactionStatus", "params":[hash]
                }));
                let point = archived.point();
                assert_eq!(
                    answer["result"],
                    serde_json::json!({
                        "tx_hash":hash, "state":"finalized_application",
                        "finalized":true, "executed":true, "proof_verified":false,
                        "finality_kind":"BFT_durable", "grant_id":hex(&receipt.grant_id),
                        "previous_revision":receipt.previous_revision, "revision":receipt.revision,
                        "revoked":receipt.revoked, "block_height":height,
                        "not_before_height":receipt.not_before_height,
                        "expires_at_height":receipt.expires_at_height,
                        "state_root":hex(&point.state_root), "block_hash":hex(&point.block_hash)
                    })
                );
            }
        }
        rpc.node.shutdown()?;
    }
    Ok(())
}
