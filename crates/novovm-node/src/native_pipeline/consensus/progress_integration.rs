//! Four real UDP sockets/AOEM stores. The fixture supplies business input and
//! pumps I/O; it never calls propose/vote/observe_prevotes/observe_decision,
//! constructs a QC, clears a lock, or advances a journal height. The separately
//! named delivery-ownership wrapper below uses explicit fixture votes/QC solely
//! to test object identities and custody, never to establish execution/finality.
use super::*;
use crate::native_pipeline::consensus::{
    collector::CollectorLimits,
    native::{
        tests::{codec, component_transport_key, Mesh},
        MessageDomain, PreparedMessage, ReceiveEvent,
    },
    pacemaker::TimeoutPolicy,
    progress::{ProgressLimits, RoundProgress},
    transport::{self, Message},
    ArchiveRead,
};
use crate::native_pipeline::ingress::apfl::{ApflLimits, ApflTransferBatch};
use crate::native_pipeline::pipeline::ExecutionBackend;
use std::collections::VecDeque;

#[path = "native_successor_application_integration.rs"]
mod application_successor;
#[path = "native_deadline_integration.rs"]
mod deadline;
#[path = "native_early_height_integration.rs"]
mod early_height;
#[path = "native_early_vote_integration.rs"]
mod early_vote;
#[path = "native_grants_fixture.rs"]
pub(super) mod grants;
#[path = "native_lifecycle_integration.rs"]
mod lifecycle;
#[path = "published_projection_integration.rs"]
mod published_projection;
#[path = "resident_idle_integration.rs"]
mod resident_idle;
#[path = "progress_split_integration.rs"]
mod split;
#[path = "native_successor_integration.rs"]
mod successor;

pub(super) fn progress(
    journal: ValidatorJournal,
    pipeline: &CandidatePipeline,
    set: Arc<ValidatorSet>,
) -> Result<RoundProgress> {
    RoundProgress::new(
        journal,
        pipeline,
        set,
        ProgressLimits {
            candidates: 5,
            candidate_bytes: 32 * 1024 * 1024,
            votes: CollectorLimits {
                max_retained_rounds: 4,
                max_future_round_span: 32,
                max_votes: 44,
            },
        },
        TimeoutPolicy::production(),
    )
}

#[test]
#[ignore = "real AOEM; autonomous rounds over four UDP sockets/stores, not independent processes/TPS"]
fn native_progress_three_heights_with_unresolved_restart() -> Result<()> {
    run(ExecutionBackend::CpuCallbacks)
}

#[test]
#[ignore = "real AOEM integer backend; autonomous native rounds, not performance acceptance"]
fn native_progress_algebraic_three_heights_with_unresolved_restart() -> Result<()> {
    run(ExecutionBackend::AoemIntegerV7)
}

#[test]
#[ignore = "real AOEM journal; fresh idle height, admission wake and verified peer recovery"]
fn resident_idle_height_keeps_initial_round_until_real_work() -> Result<()> {
    use crate::native_pipeline::consensus::message_evidence;
    use novovm_consensus::round_bft::test_vectors::sign_vote;

    let mut f = fixture(ExecutionBackend::CpuCallbacks)?;
    let start = Instant::now();
    let wake = start + Duration::from_secs(3600);
    let journal = &mut f.drivers[0];
    let pipeline = &f.services.0[0];
    journal.observe_resident_demand(false);
    journal.poll_after_receive(pipeline, start)?;
    journal.poll_after_receive(pipeline, wake)?;
    let idle = journal.consensus_diagnostic(wake);
    ensure!(idle["propose"]["waiting_for_first_work"] == true);
    ensure!(idle["propose"]["timer_armed"] == false);
    ensure!(idle["pending_journal"].is_null() && journal.round() == 0);
    journal.observe_resident_demand(true);
    journal.poll_after_receive(pipeline, wake)?;
    let active = journal.consensus_diagnostic(wake);
    ensure!(active["propose"]["remaining_us"] == 5_000_000);
    journal.observe_resident_demand(false);
    journal.poll_after_receive(pipeline, wake + Duration::from_secs(5))?;
    ensure!(!journal.consensus_diagnostic(wake)["pending_journal"].is_null());
    ensure!(journal.pending_message().is_none());

    // A different replica with no local transactions still follows real votes.
    let peer = &mut f.drivers[1];
    peer.observe_resident_demand(false);
    let domain = MessageDomain {
        chain_id: f.genesis.chain_id,
        genesis: f.genesis.genesis_config_commitment,
        protocol: f.genesis.protocol_commitment,
        validators: f.set.clone(),
    };
    for signer in [2, 3] {
        let vote = sign_vote(f.genesis, 1, Phase::Prevote, None, &f.set, &f.keys[signer])?;
        let message = Message::Vote(vote.clone());
        let evidence = message_evidence::verify(&message, &domain)?;
        peer.receive_verified(vote.validator_id, &message, evidence)?;
    }
    peer.poll_after_receive(&f.services.0[1], wake)?;
    ensure!(!peer.consensus_diagnostic(wake)["pending_journal"].is_null());
    ensure!(peer.round() == 0 && peer.pending_message().is_none());
    Ok(())
}

#[test]
#[ignore = "real AOEM journal; exercise exact nil recovery through the original round timer and ACK"]
fn native_nil_precommit_recovery_requires_quorum_and_advances_only_after_ack() -> Result<()> {
    use crate::native_pipeline::consensus::{
        message_evidence, progress::VoteAdmission, wire::Vote,
    };
    use novovm_consensus::round_bft::{test_vectors::sign_vote, wire::Quorum};

    let mut f = grants::grants(ExecutionBackend::AoemIntegerV7, 1, 1)?.fixture;
    let journal = &mut f.drivers[0];
    let pipeline = &f.services.0[0];
    let round = journal.round();
    let prevote = |at_round| {
        sign_vote(
            f.genesis,
            at_round,
            Phase::Prevote,
            None,
            &f.set,
            &f.keys[1],
        )
    };
    let domain = MessageDomain {
        chain_id: f.genesis.chain_id,
        genesis: f.genesis.genesis_config_commitment,
        protocol: f.genesis.protocol_commitment,
        validators: f.set.clone(),
    };
    let receive = |driver: &mut RoundProgress, vote: &Vote| {
        let message = Message::Vote(vote.clone());
        let evidence = message_evidence::verify(&message, &domain)?;
        driver.receive_verified(f.ids[1], &message, evidence)
    };
    let current = prevote(round)?;
    ensure!(receive(journal, &current)? == Some(VoteAdmission::Counted));
    ensure!(receive(journal, &current)? == Some(VoteAdmission::Duplicate));
    ensure!(journal.consensus_diagnostic(Instant::now())["prevote"]["verified_weight"] == 1);
    ensure!(receive(journal, &prevote(round + 1)?)? == Some(VoteAdmission::RetainedRound));
    ensure!(journal.consensus_diagnostic(Instant::now())["prevote"]["verified_weight"] == 1);
    let certificate = |at_round| {
        Quorum::from_votes(
            &f.set,
            f.keys[..3]
                .iter()
                .map(|key| sign_vote(f.genesis, at_round, Phase::Precommit, None, &f.set, key))
                .collect::<Result<_>>()?,
        )
    };
    let exact = certificate(round)?;
    let leader = f.set.leader(f.genesis.height, round + 1)?;
    let signer = f
        .ids
        .iter()
        .position(|id| *id == leader)
        .context("leader")?;
    let future_id = [0x42; 32];
    let proposal = Message::Proposal {
        proposal: novovm_consensus::round_bft::test_vectors::sign_proposal(
            f.genesis,
            round + 1,
            [0x43; 32],
            None,
            &f.set,
            &f.keys[signer],
        )?,
        valid_quorum: None,
        body_id: future_id,
    };
    journal.receive(leader, &proposal)?;
    ensure!(!journal.wants_application_body(leader, future_id));
    ensure!(journal
        .recover_nil_precommit(&certificate(round + 1)?)
        .is_err());
    ensure!(journal
        .recover_nil_precommit(&Quorum {
            votes: exact.votes[..2].to_vec()
        })
        .is_err());
    ensure!(journal.recover_nil_precommit(&exact)? == 3);
    ensure!(journal.recover_nil_precommit(&exact)? == 3);
    let now = Instant::now();
    let unopened = journal.consensus_diagnostic(now);
    ensure!(unopened["propose"]["timer_eligible"] == true);
    ensure!(unopened["propose"]["timer_armed"] == false);
    ensure!(unopened["propose"]["remaining_us"].is_null());
    journal.poll_after_receive(pipeline, now)?;
    let snapshot = journal.consensus_diagnostic(now);
    ensure!(snapshot["propose"]["timer_armed"] == true);
    ensure!(snapshot["propose"]["timer_elapsed"] == false);
    let propose_wait = Duration::from_secs(5);
    ensure!(snapshot["propose"]["remaining_us"] == propose_wait.as_micros() as u64);
    let deadline_snapshot = journal.consensus_diagnostic(now + propose_wait);
    ensure!(deadline_snapshot["propose"]["timer_elapsed"] == true);
    ensure!(deadline_snapshot["propose"]["remaining_us"] == 0);
    ensure!(snapshot["precommit"]["verified_weight"] == 3);
    ensure!(snapshot["precommit"]["timer_armed"] == true);
    journal.poll_after_receive(pipeline, now + Duration::from_secs(6))?;
    ensure!(
        journal.round() == round,
        "unacknowledged round was published"
    );
    let deadline = Instant::now() + DEADLINE;
    while journal.round() == round {
        ensure!(Instant::now() < deadline, "original journal ACK timed out");
        journal.poll_acknowledgements(pipeline)?;
        std::thread::yield_now();
    }
    ensure!(journal.round() == round + 1 && journal.head().is_none());
    ensure!(journal.wants_application_body(leader, future_id));
    ensure!(!journal.wants_application_body(f.ids[(signer + 1) % f.ids.len()], future_id));
    ensure!(!journal.wants_application_body(leader, [0x44; 32]));
    ensure!(receive(journal, &current).is_err());
    ensure!(journal.vote_rejection_event(&current) == "vote_rejected_retired_round");
    let next_round = journal.consensus_diagnostic(now + Duration::from_secs(6));
    ensure!(next_round["propose"]["timer_armed"] == false);
    ensure!(next_round["propose"]["remaining_us"].is_null());
    ensure!(
        journal.pending_message().is_none(),
        "nil recovery emitted a vote"
    );
    Ok(())
}

struct Fixture<K = novovm_consensus::round_bft::test_vectors::FixtureSigningKey> {
    paths: Vec<PathBuf>,
    keys: Vec<K>,
    ids: Vec<Hash>,
    set: Arc<ValidatorSet>,
    genesis: ConsensusContext,
    peer_ids: Vec<String>,
    mesh: Mesh,
    services: Services,
    anchor: ParentPoint,
    drivers: Vec<RoundProgress>,
}
fn fixture(backend: ExecutionBackend) -> Result<Fixture> {
    fixture_with(backend, codec(), initialize, pipeline_config)
}

fn fixture_with(
    backend: ExecutionBackend,
    codec: transport::DecodeLimits,
    initialize: impl Fn(&Path) -> Result<Hash>,
    configure: impl Fn(&Path) -> Result<PipelineConfig>,
) -> Result<Fixture> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/runtime-rebuild/consensus-tests")
        .join(format!(
            "progress-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    fixture_at(&directory, backend, codec, initialize, configure)
}

fn fixture_at(
    directory: &Path,
    backend: ExecutionBackend,
    codec: transport::DecodeLimits,
    initialize: impl Fn(&Path) -> Result<Hash>,
    configure: impl Fn(&Path) -> Result<PipelineConfig>,
) -> Result<Fixture> {
    let keys: Vec<_> = (0..4).map(component_validator_key).collect();
    let members: Vec<_> = keys
        .iter()
        .map(|key| Validator::new(key.verifying_key().to_bytes(), 1))
        .collect::<Result<_>>()?;

    let set = Arc::new(ValidatorSet::new_for_test(CHAIN, 1, 1, members)?);

    keyed_fixture(directory, backend, codec, initialize, configure, keys, set)
}

fn keyed_fixture<K: novovm_consensus::round_bft::crypto::ConsensusSigner + Clone + 'static>(
    directory: &Path,
    backend: ExecutionBackend,
    codec: transport::DecodeLimits,
    initialize: impl Fn(&Path) -> Result<Hash>,
    configure: impl Fn(&Path) -> Result<PipelineConfig>,
    keys: Vec<K>,
    set: Arc<ValidatorSet>,
) -> Result<Fixture<K>> {
    let ids: Vec<_> = keys
        .iter()
        .map(|key| Validator::new(key.public_key(), 1).map(|v| v.id()))
        .collect::<Result<_>>()?;
    let paths: Vec<_> = (0..4)
        .map(|i| directory.join(format!("node-{i}")))
        .collect();
    let genesis = ConsensusContext {
        chain_id: CHAIN,
        genesis_config_commitment: GENESIS,
        protocol_commitment: PROTOCOL,
        epoch: 1,
        validator_set_hash: set.hash(),
        height: 1,
        parent_block_hash: [0; 32],
        parent_decision_hash: [0; 32],
    };
    let peer_ids: Vec<_> = (0..keys.len())
        .map(|index| {
            novovm_network::product_overlay::peer_id_from_mldsa65_public_key_v1(
                component_transport_key(index).public_key(),
            )
        })
        .collect();
    let mesh = Mesh::with_codec(
        &keys,
        MessageDomain {
            chain_id: CHAIN,
            genesis: GENESIS,
            protocol: PROTOCOL,
            validators: set.clone(),
        },
        codec,
    )?;
    let mut services = Services::default();
    let mut anchor = None;
    for path in &paths {
        let root = initialize(path)?;
        anchor.get_or_insert(ParentPoint {
            height: 0,
            block_hash: [0; 32],
            state_root: root,
            receipt_batch_commitment: empty_root(),
            state_version: 0,
            decision_hash: [0; 32],
        });
        ensure!(
            anchor.unwrap().state_root == root,
            "different fixture genesis"
        );
        let mut config = configure(path)?;
        config.execution_backend = backend;
        services
            .0
            .push(CandidatePipeline::start(config, OpenMode::Existing)?);
    }
    let anchor = anchor.unwrap();
    let mut drivers = Vec::new();
    for (i, p) in services.0.iter().enumerate() {
        drivers.push(progress(
            open_journal(
                ValidatorJournal::open(p, genesis, anchor, set.clone(), keys[i].clone())?,
                p,
            )?,
            p,
            set.clone(),
        )?);
    }
    Ok(Fixture {
        paths,
        keys,
        ids,
        set,
        genesis,
        peer_ids,
        mesh,
        services,
        anchor,
        drivers,
    })
}

/// Reuse the real store/journal/socket fixture for delivery ownership tests.
/// The signed proposal below is explicitly fixture material, not evidence of
/// execution or finality. The callback controls delivery timing only.
pub(crate) fn with_delivery_lifecycle_for_test(
    check: impl FnOnce(
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        Message,
    ) -> Result<()>,
) -> Result<()> {
    with_delivery_fixture_for_test(|node, message, _| check(node, message))
}

pub(crate) fn with_delivery_live_body_for_test(
    check: impl FnOnce(
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        &CandidatePipeline,
        Arc<Message>,
    ) -> Result<()>,
) -> Result<()> {
    with_delivery_fixture_for_test(|node, _, pipeline| {
        let raw = super::chain_integration::raw_at(1)?;
        let body = Arc::new(Message::ApflBody {
            context: batch_context(node.progress.parent().state_root),
            batch: Arc::new(ApflTransferBatch::from_raw(
                &raw,
                ApflLimits {
                    transactions: 8,
                    transaction_bytes: 1024,
                    body_bytes: 8192,
                },
            )?),
        });
        check(node, pipeline, body)
    })
}

/// Delivery-only fixture: a correctly signed Decision wire with a canonical
/// matching body ID. Its value is NOT an independently executed block statement;
/// callers must not feed it to publication or claim a genuine decided block.
pub(crate) fn with_archive_lifecycle_for_test(
    check: impl FnOnce(
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        Message,
        Arc<Message>,
    ) -> Result<()>,
) -> Result<()> {
    with_delivery_live_body_for_test(|node, _, body| {
        let keys: Vec<_> = (0..4).map(component_validator_key).collect();
        let members = keys
            .iter()
            .map(|key| Validator::new(key.verifying_key().to_bytes(), 1))
            .collect::<Result<Vec<_>>>()?;
        let set = ValidatorSet::new_for_test(CHAIN, 1, 1, members)?;
        let context = node.progress.context();
        ensure!(set.hash() == context.validator_set_hash);
        let leader = set.leader(context.height, 0)?;
        let key = keys
            .iter()
            .find(|key| {
                Validator::new(key.verifying_key().to_bytes(), 1)
                    .is_ok_and(|validator| validator.id() == leader)
            })
            .context("missing archive fixture leader")?;
        let body_id = transport::candidate_body_id(&body, codec())?;
        let proposal = novovm_consensus::round_bft::test_vectors::sign_proposal(
            context, 0, body_id, None, &set, key,
        )?;
        let votes = keys
            .iter()
            .take(3)
            .map(|key| {
                novovm_consensus::round_bft::test_vectors::sign_vote(
                    context,
                    0,
                    Phase::Precommit,
                    Some(proposal.value),
                    &set,
                    key,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let certificate = Quorum::from_votes(&set, votes)?;
        certificate.verify(&set)?;
        check(
            node,
            Message::Decision {
                proposal,
                certificate,
                body_id,
            },
            body,
        )
    })
}

fn with_delivery_fixture_for_test(
    check: impl FnOnce(
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        Message,
        &CandidatePipeline,
    ) -> Result<()>,
) -> Result<()> {
    with_delivery_nodes_for_test(|nodes, leader, message, pipelines| {
        check(&mut nodes[leader], message, &pipelines[leader])
    })
}

/// Publish through the original four-node sockets, independent execution and
/// actual journal ACK before exposing an archive poll fixture. Unlike the
/// delivery-only wrapper, no fixture-signed proposal/QC establishes this head.
pub(crate) fn with_published_archive_lifecycle_for_test(
    check: impl FnOnce(
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        &CandidatePipeline,
        ConsensusContext,
    ) -> Result<()>,
) -> Result<()> {
    let grants::Grants {
        fixture,
        context: application,
        limits,
        mut batches,
    } = grants::grants(ExecutionBackend::CpuCallbacks, 1, 1)?;
    delivery_nodes_from_fixture(
        fixture,
        application,
        limits,
        |nodes, leader, _, pipelines| {
            let now = Instant::now();
            let deadline = now + DEADLINE;
            // This fixture isolates archive work AFTER actual publication. Reuse
            // the existing discovery deadline instead of starting and discarding
            // setup archive reads/caches or fabricating a journal head.
            for node in nodes.iter_mut() {
                node.defer_archive_discovery_until_for_test(deadline);
            }
            let context = nodes[leader].progress.context();
            let body = Arc::new(Message::Body {
                context: application,
                raw_transactions: batches.pop().context("missing NUAP input")?,
            });
            ensure!(nodes[leader].offer(&body)?, "archive fixture input full");
            loop {
                ensure!(Instant::now() < deadline, "archive fixture did not publish");
                for (index, node) in nodes.iter_mut().enumerate() {
                    node.poll_io(1000 + now.elapsed().as_millis() as u64, Instant::now())?;
                    // This is not a deadline test: keep protocol time fixed while
                    // actual I/O/execution/journal work completes under the finite
                    // wall-clock guard, as in the existing preparation fixture.
                    node.poll(&pipelines[index], now)?;
                    ensure!(!node.is_frozen());
                }
                if nodes.iter().all(|node| {
                    node.progress.head().is_some_and(|head| head.height == 1)
                        && node.pending_deliveries() == 0
                }) {
                    break;
                }
                std::thread::yield_now();
            }
            let head = nodes[leader].progress.head();
            ensure!(nodes.iter().all(|node| node.progress.head() == head));
            check(&mut nodes[leader], &pipelines[leader], context)
        },
    )
}

/// Expose only the original sender and its first configured peer, so retirement
/// tests can stop after one actual received fragment without fabricating ACKs.
pub(crate) fn with_delivery_peer_lifecycle_for_test(
    check: impl FnOnce(
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        &mut crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle,
        Message,
    ) -> Result<()>,
) -> Result<()> {
    with_delivery_nodes_for_test(|nodes, leader, message, _| {
        if leader == 0 {
            let (sender, peers) = nodes.split_at_mut(1);
            check(&mut sender[0], &mut peers[0], message)
        } else {
            let (peers, sender) = nodes.split_at_mut(leader);
            check(&mut sender[0], &mut peers[0], message)
        }
    })
}

pub(crate) fn with_delivery_nodes_for_test(
    check: impl FnOnce(
        &mut [crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle],
        usize,
        Message,
        &[CandidatePipeline],
    ) -> Result<()>,
) -> Result<()> {
    let fixture = fixture(ExecutionBackend::CpuCallbacks)?;
    let context = batch_context(fixture.anchor.state_root);
    delivery_nodes_from_fixture(fixture, context, codec(), check)
}

fn delivery_nodes_from_fixture(
    fixture: Fixture,
    context: BatchContext,
    limits: transport::DecodeLimits,
    check: impl FnOnce(
        &mut [crate::native_pipeline::consensus::native_lifecycle::NativeLifecycle],
        usize,
        Message,
        &[CandidatePipeline],
    ) -> Result<()>,
) -> Result<()> {
    use crate::native_pipeline::consensus::{
        bodies::{BodyLimits, CandidateBodies},
        native_lifecycle::{DeliveryLimits, NativeLifecycle},
    };
    let Fixture {
        keys,
        ids,
        set,
        genesis,
        mut mesh,
        mut services,
        drivers,
        ..
    } = fixture;
    let leader_id = set.leader(1, 0)?;
    let leader = ids
        .iter()
        .position(|id| *id == leader_id)
        .context("missing fixture leader")?;
    let message = Message::Proposal {
        proposal: novovm_consensus::round_bft::test_vectors::sign_proposal(
            genesis,
            0,
            [0x43; 32],
            None,
            &set,
            &keys[leader],
        )?,
        valid_quorum: None,
        body_id: [0x42; 32],
    };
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
    check(&mut nodes, leader, message, &services.0)?;
    drop(nodes);
    services.shutdown()
}

fn run(backend: ExecutionBackend) -> Result<()> {
    let Fixture {
        paths,
        keys,
        ids,
        set,
        genesis,
        peer_ids,
        mut mesh,
        mut services,
        anchor,
        mut drivers,
    } = fixture(backend)?;
    let leader = ids
        .iter()
        .position(|id| *id == set.leader(1, 0).unwrap())
        .unwrap();
    let delayed = (leader + 1) % 4;
    let mut outbound: Vec<VecDeque<(PreparedMessage, u8)>> =
        (0..4).map(|_| VecDeque::new()).collect();
    let mut proposal_restarted = false;
    let mut saw_missing_body = false;
    let mut votes = 0;
    let mut phase_signers = BTreeMap::<(u64, u8), std::collections::BTreeSet<Hash>>::new();
    let mut decisions = 0;
    let mut last_head = None;
    let mut delayed_candidate = None;
    for height in 1..=3 {
        let parent = drivers[0].parent();
        let mut execution = batch_context(parent.state_root);
        execution.height = height;
        execution.parent_height = parent.height;
        execution.parent_block_hash = parent.block_hash;
        execution.parent_state_root = parent.state_root;
        execution.parent_receipt_root = parent.receipt_batch_commitment;
        execution.parent_state_version = parent.state_version;
        execution.slot = height - 1;
        execution.timestamp_unix_ms += height;
        let raw = super::chain_integration::raw_at(height)?;
        let batch = Arc::new(ApflTransferBatch::from_raw(
            &raw,
            ApflLimits {
                transactions: 8,
                transaction_bytes: 1024,
                body_bytes: 8192,
            },
        )?);
        let body = Message::ApflBody {
            context: execution,
            batch,
        };
        // Only input delivery is fixture-scheduled. All control below comes
        // from the real driver, after journal ACK, over independent sessions.
        let bodies = mesh.broadcast(0, &body)?;
        let body_id = transport::body_id(&execution, &raw, codec())?;
        let mut tickets = Vec::new();
        for (i, body) in bodies.into_iter().enumerate() {
            let Message::ApflBody { context, batch } = body else {
                bail!("wrong body")
            };
            let Submission::Accepted(ticket) =
                services.0[i].try_submit(BatchRequest::from_apfl(batch, context, policy())?)?
            else {
                bail!("fixture full")
            };
            tickets.push(Some(ticket));
        }
        let deadline = Instant::now() + DEADLINE;
        loop {
            ensure!(
                Instant::now() < deadline,
                "autonomous height {height} timed out: {:?}",
                drivers
                    .iter()
                    .map(|d| (d.context().height, d.round(), d.step(), d.head()))
                    .collect::<Vec<_>>()
            );
            mesh.pump()?;
            for i in 0..4 {
                if let Some(ticket) = &mut tickets[i] {
                    if let Some(done) = ticket.try_take()? {
                        if backend == ExecutionBackend::AoemIntegerV7 {
                            ensure!(
                                done.observation.peak_callbacks == 0
                                    && done.observation.recomputed_transactions == 0
                                    && done.observation.gpu_waves == 1,
                                "algebraic fallback"
                            );
                        }
                        if height == 1 && i == delayed {
                            delayed_candidate = Some(done.candidate().clone());
                        } else {
                            ensure!(
                                drivers[i].register_candidate(body_id, done.candidate(), true)?,
                                "candidate budget"
                            );
                        }
                        tickets[i] = None;
                    }
                }
                if let Some(event) = mesh.channels[i].poll_receive(Instant::now(), 64)? {
                    match event {
                        ReceiveEvent::Message(received) => {
                            let peer = peer_ids
                                .iter()
                                .position(|p| p == &received.peer)
                                .context("unknown peer")?;
                            drivers[i].receive(ids[peer], &received.message)?;
                        }
                        ReceiveEvent::Rejected { error, .. } => {
                            bail!("native control rejected: {error}")
                        }
                    }
                }
                if height == 1 && i == delayed && drivers[i].missing_bodies().next().is_some() {
                    saw_missing_body = true;
                    ensure!(drivers[i].head().is_none(), "body hint granted publication");
                }
                if height == 1 && i == delayed && drivers.iter().any(|d| d.head().is_some()) {
                    if let Some(candidate) = delayed_candidate.take() {
                        ensure!(
                            drivers[i].register_candidate(body_id, &candidate, true)?,
                            "late candidate budget"
                        );
                    }
                }
                drivers[i].poll(&services.0[i], Instant::now())?;
                // Crash after durable local proposal, before its first send.
                // Reopen the same store and reexecute its actual saved body.
                if height == 1 && i == leader && !proposal_restarted {
                    if let Some(message @ Message::Proposal { .. }) =
                        drivers[i].pending_message().cloned()
                    {
                        let bytes = transport::encode(&message, codec())?;
                        let old = services.0.remove(i);
                        old.shutdown()?;
                        let mut config = pipeline_config(&paths[i])?;
                        config.execution_backend = backend;
                        services
                            .0
                            .insert(i, CandidatePipeline::start(config, OpenMode::Existing)?);
                        let p = &services.0[i];
                        drivers[i] = progress(
                            open_journal(
                                ValidatorJournal::open(
                                    p,
                                    genesis,
                                    anchor,
                                    set.clone(),
                                    keys[i].clone(),
                                )?,
                                p,
                            )?,
                            p,
                            set.clone(),
                        )?;
                        ensure!(
                            drivers[i].is_recovering(),
                            "unresolved proposal bypassed replay"
                        );
                        for _ in 0..5 {
                            drivers[i].poll(p, Instant::now() + Duration::from_secs(3600))?;
                            ensure!(
                                drivers[i].pending_message().is_none()
                                    && drivers[i].round() == 0
                                    && drivers[i].head().is_none(),
                                "unreexecuted content authorized action"
                            );
                        }
                        let locators = drivers[i]
                            .recovery_candidates()
                            .copied()
                            .collect::<Vec<_>>();
                        ensure!(locators.len() == 1, "unexpected replay closure");
                        while drivers[i].pending_message().is_none() {
                            ensure!(Instant::now() < deadline, "cold replay deadline");
                            drivers[i].poll_recovery(p, &policy(), codec())?;
                            drivers[i].poll(p, Instant::now())?;
                            mesh.pump()?;
                            std::thread::yield_now();
                        }
                        ensure!(
                            transport::encode(
                                drivers[i]
                                    .pending_message()
                                    .context("missing exact replay")?,
                                codec()
                            )? == bytes,
                            "cold proposal re-signed/relabelled"
                        );
                        proposal_restarted = true;
                        let restored = drivers[i]
                            .candidate_body(body_id)
                            .context("replayed body missing")?;
                        ensure!(
                            restored.as_ref() == &body
                                && transport::candidate_body_id(&restored, codec())? == body_id,
                            "recovered body changed original APFL fields or exact identity"
                        );
                    }
                }
                // Bound the consumer queue. Holding the driver's one outbox
                // must prevent further transitions, not discard signed work.
                if outbound[i].len() < 8 {
                    if let Some(message) = drivers[i].pending_message().cloned() {
                        let head = drivers[i].head();
                        drivers[i].poll(&services.0[i], Instant::now())?;
                        ensure!(
                            drivers[i].pending_message() == Some(&message)
                                && drivers[i].head() == head,
                            "outbox backpressure lost signed work"
                        );
                        match &message {
                            Message::Vote(vote) => {
                                votes += 1;
                                if vote.value.is_some() {
                                    let phase = if vote.phase == Phase::Prevote { 0 } else { 1 };
                                    phase_signers
                                        .entry((vote.context.height, phase))
                                        .or_default()
                                        .insert(vote.validator_id);
                                }
                            }
                            Message::Decision { certificate, .. } => {
                                ensure!(
                                    certificate.verify(&set)?.value().is_some(),
                                    "bad generated QC"
                                );
                                decisions += 1;
                            }
                            _ => {}
                        }
                        let prepared = mesh.channels[i].prepare(&message)?;
                        drivers[i].take_message();
                        outbound[i].push_back((prepared, 0));
                    }
                }
                if let Some((prepared, sent)) = outbound[i].front_mut() {
                    for peer in 0..3 {
                        if *sent & (1 << peer) == 0
                            && mesh.channels[i].try_send(peer, prepared, Instant::now())?
                        {
                            *sent |= 1 << peer;
                        }
                    }
                    if *sent == 7 {
                        outbound[i].pop_front();
                    }
                }
            }
            if drivers.iter().all(|d| d.context().height == height + 1)
                && outbound.iter().all(VecDeque::is_empty)
            {
                break;
            }
            std::thread::yield_now();
        }
        let head = drivers[0].head().context("no published head")?;
        ensure!(
            head.height == height
                && head.state_version == height * 2
                && drivers
                    .iter()
                    .all(|d| d.head() == Some(head) && d.parent() == head),
            "head disagreement"
        );
        last_head = Some(head);
        // Drain residual delivered control before the next body-only fixture.
        for _ in 0..200 {
            mesh.pump()?;
            for (i, channel) in mesh.channels.iter_mut().enumerate() {
                if let Some(ReceiveEvent::Message(received)) =
                    channel.poll_receive(Instant::now(), 64)?
                {
                    let peer = peer_ids.iter().position(|p| p == &received.peer).unwrap();
                    drivers[i].receive(ids[peer], &received.message)?;
                }
            }
        }
    }
    // A node receiving an already-qualified decision after local execution
    // need not manufacture extra prevote/precommit votes. Require actual
    // three-distinct-signer phase quorums, not four votes from every node.
    ensure!(
        proposal_restarted
            && saw_missing_body
            && decisions == 12
            && (1..=3).all(|h| (0..=1).all(|phase| phase_signers
                .get(&(h, phase))
                .is_some_and(|signers| signers.len() >= 3))),
        "autonomous fault/phase coverage missing: votes {votes}, decisions {decisions}"
    );
    let head = last_head.unwrap();
    drop(drivers);
    services.shutdown()?;
    for (i, path) in paths.iter().enumerate() {
        let mut config = pipeline_config(path)?;
        config.execution_backend = backend;
        services
            .0
            .push(CandidatePipeline::start(config, OpenMode::Existing)?);
        let p = &services.0[i];
        let journal = open_journal(
            ValidatorJournal::open(p, genesis, anchor, set.clone(), keys[i].clone())?,
            p,
        )?;
        ensure!(
            journal.head() == Some(head) && journal.context().height == 4,
            "cold head recovery"
        );
        let mut read = ArchiveRead::new(3, head, journal.context(), set.clone())?;
        let deadline = Instant::now() + DEADLINE;
        let block = loop {
            ensure!(Instant::now() < deadline, "archive timeout");
            if let Some(done) = read.poll(p)? {
                break done.context("archive missing")?;
            }
            std::thread::yield_now();
        };
        ensure!(
            block.stored().state_root() == head.state_root
                && block.stored().raw_transactions() == super::chain_integration::raw_at(3)?,
            "cold body/roots changed"
        );
        let recipient =
            super::chain_integration::value(p, head.state_root, balance_key(&account(2)))?;
        ensure!(
            u128::from_le_bytes(recipient.try_into().unwrap()) == 350,
            "autonomous failed transfer credited recipient"
        );
        for raw in super::chain_integration::raw_at(3)? {
            let signed = crate::native_pipeline::ingress::authentication::authenticate_transfer_v3(
                &raw, CHAIN, 1024,
            )?;
            let key = crate::native_pipeline::business::nov_transfer_batch::nonce_key(
                &signed.nonce_identity(),
            );
            let nonce = super::chain_integration::value(p, head.state_root, key)?;
            ensure!(
                u64::from_le_bytes(nonce.try_into().unwrap()) == 3,
                "autonomous business failure nonce changed after restart"
            );
        }
    }
    services.shutdown()?;
    Ok(())
}
