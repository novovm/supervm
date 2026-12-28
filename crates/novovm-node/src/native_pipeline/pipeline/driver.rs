use super::compute::{
    AuthenticateRequest, BindRequest, ComputeConfig, ComputeOwner, ComputeTicket,
    ComputedCandidate, PrepareRequest,
};
use super::seed::{SeedCache, SeedSlot};
use super::*;
use crate::native_pipeline::business::native_business::{
    Body as NovTransferBody, Capture as NovTransferCapture, Captured as NovCapturedInput,
    Plan as NovTransferPlan,
};
use crate::native_pipeline::ingress::batch::AdmissionRows;
use crate::native_pipeline::persistence::io::{CapacityLane, NodeReadReply};
use crate::native_pipeline::profile::application_stage;
use crate::native_pipeline::state::frontier::CaptureStep;
use crate::native_pipeline::state::frontier::StateReadSeed;
use std::collections::VecDeque;

pub(super) fn start(
    config: PipelineConfig,
    (mode, initial): (OpenMode, Option<StagedStateUpdate>),
    receiver: mpsc::Receiver<DriverMessage>,
    ready: mpsc::SyncSender<Result<Arc<IoService>>>,
    identity: Arc<()>,
    signatures: Arc<SignatureWork>,
    seed_and_control: (SeedSlot, thread::Thread),
) -> Result<()> {
    let (seed, control) = seed_and_control;
    let startup = (|| {
        let notify = Some(thread::current());
        let io = IoService::start_with_notify(
            config.store.clone(),
            mode,
            config.io,
            [notify.clone(), Some(control.clone())],
            initial,
        )?;
        let compute = match ComputeOwner::start(
            ComputeConfig {
                library: config.store.library.clone(),
                workers: config.workers,
                execution_backend: config.execution_backend,
                signature_backend: config.signature_backend,
                prepare_asset_signatures: config.prepare_asset_signatures,
                queue_capacity: config.max_batches,
                authentication: config.authentication,
                plan: config.plan,
                packet: config.store.packet_budget,
                capture: config.capture,
                timeout: config.compute_timeout,
                domain: config.store.domain,
                signatures,
            },
            notify,
        ) {
            Ok(compute) => compute,
            Err(error) => {
                io.shutdown()?;
                return Err(error);
            }
        };
        Ok::<_, anyhow::Error>((Arc::new(io), compute))
    })();
    let (io, compute) = match startup {
        Ok(owners) => owners,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Ok(());
        }
    };
    if ready.send(Ok(io.clone())).is_err() {
        return compute.shutdown();
    }
    run(&config, &io, &compute, receiver, &identity, &seed, &control);
    // I/O shutdown belongs to CandidatePipeline after this coordinator releases
    // its Arc. All admitted jobs (including lost replies) have drained here.
    compute.shutdown()
}

enum Stage {
    Admission(Vec<AdmissionInput>),
    Admitting(ComputeTicket<AdmissionRows>),
    Authenticate(Box<AuthenticateRequest>),
    Authenticating(ComputeTicket<NovTransferBody>),
    Bind(Box<BindRequest>),
    Prepare(Box<PrepareRequest>),
    Preparing(ComputeTicket<NovTransferPlan>),
    Capture(Box<NovTransferCapture>),
    Reading {
        capture: Box<NovTransferCapture>,
        ticket: IoTicket<NodeReadReply>,
    },
    B2Capacity {
        input: Box<NovCapturedInput>,
        ticket: Option<IoTicket<u16>>,
    },
    CheckB2Width {
        input: Box<NovCapturedInput>,
        depth: u16,
    },
    Execute(Box<NovCapturedInput>),
    Executing(ComputeTicket<ComputedCandidate>),
    Persist {
        packet: Arc<PreparedCandidate>,
        observation: ExecutionObservation,
        seed: Option<StateReadSeed>,
    },
    Persisting {
        packet: Arc<PreparedCandidate>,
        observation: ExecutionObservation,
        ticket: IoTicket<PersistedCandidate>,
        seed: Option<StateReadSeed>,
    },
}

impl Stage {
    fn label(&self) -> FailureStage {
        match self {
            Self::Admission(_)
            | Self::Admitting(_)
            | Self::Authenticate(_)
            | Self::Authenticating(_)
            | Self::Bind(_)
            | Self::Prepare(_)
            | Self::CheckB2Width { .. }
            | Self::Preparing(_) => FailureStage::Prepare,
            Self::Capture(_) | Self::Reading { .. } | Self::B2Capacity { .. } => {
                FailureStage::Capture
            }
            Self::Execute(_) | Self::Executing(_) => FailureStage::Execute,
            Self::Persist { .. } | Self::Persisting { .. } => FailureStage::Persist,
        }
    }
}

struct Job {
    stage: Stage,
    candidate_id: Option<NodeHash>,
    reply: Reply,
    _permit: Arc<Permit>,
    background: bool,
    capture: CaptureObservation,
    certified_replay:
        Option<Box<super::super::consensus::statement::finalized_header::VerifiedHeader>>,
}

enum Reply {
    Admission(mpsc::Sender<Result<SignatureAdmissionOutput>>),
    Durable(mpsc::Sender<Result<DurableBatch>>),
    Authenticated(mpsc::Sender<Result<AuthenticatedBody>>),
}

impl Reply {
    fn fail(self, error: anyhow::Error) {
        match self {
            Self::Admission(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Durable(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Authenticated(reply) => {
                let _ = reply.send(Err(error));
            }
        }
    }
}

impl Job {
    fn receive(message: DriverMessage, jobs: &mut VecDeque<Self>, _compute: &ComputeOwner) {
        if let Some(job) = Self::dispatch(
            message,
            #[cfg(feature = "iroh-transport")]
            |request| _compute.schedule_b2(request),
        ) {
            enqueue(jobs, job);
        }
    }

    fn dispatch(
        message: DriverMessage,
        #[cfg(feature = "iroh-transport")] schedule: impl FnOnce(compute::B2Schedule),
    ) -> Option<Self> {
        Some(match message {
            #[cfg(feature = "iroh-transport")]
            DriverMessage::ScheduleB2(request) => {
                schedule(request);
                return None;
            }
            DriverMessage::Admission(command) => Self {
                certified_replay: None,
                capture: CaptureObservation::default(),
                stage: Stage::Admission(command.request.inputs),
                candidate_id: None,
                reply: Reply::Admission(command.reply),
                _permit: command.permit,
                background: true,
            },
            DriverMessage::Batch(command) => Self {
                certified_replay: command.request.certified_replay,
                capture: CaptureObservation::default(),
                stage: Stage::Prepare(command.request.request),
                candidate_id: None,
                reply: Reply::Durable(command.reply),
                _permit: command.permit,
                background: command.background,
            },
            DriverMessage::Authenticate(command) => Self {
                certified_replay: None,
                capture: CaptureObservation::default(),
                stage: Stage::Authenticate(command.request.request),
                candidate_id: None,
                reply: Reply::Authenticated(command.reply),
                _permit: command.permit,
                background: true,
            },
            DriverMessage::Bind(command) => Self {
                certified_replay: None,
                capture: CaptureObservation::default(),
                stage: Stage::Bind(Box::new(BindRequest {
                    body: *command.request.body.body,
                    context: *command.request.context,
                })),
                candidate_id: None,
                reply: Reply::Durable(command.reply),
                _permit: command.request.body.permit,
                background: command.background,
            },
        })
    }
}

enum Advancement {
    Admitted(AdmissionRows),
    Pending { stage: Stage, progressed: bool },
    Complete(DurableBatch),
    Authenticated(NovTransferBody),
}

fn pending(stage: Stage, progressed: bool) -> Advancement {
    Advancement::Pending { stage, progressed }
}

fn advance(
    stage: Stage,
    progress: (
        &mut Option<NodeHash>,
        &mut CaptureObservation,
        Option<&super::super::consensus::statement::finalized_header::VerifiedHeader>,
    ),
    config: &PipelineConfig,
    storage: (&IoService, &CapacityLane),
    compute: &ComputeOwner,
    identity: &Arc<()>,
    locality: (&SeedSlot, &Arc<Mutex<Usage>>),
) -> Result<Advancement> {
    let (id, capture_observation, certified_replay) = progress;
    let (io, capacity) = storage;
    let (cache, usage) = locality;
    use super::compute::Submission as ComputeSubmission;
    let _span = matches!(stage, Stage::Capture(_)).then(|| {
        crate::native_pipeline::profile::span(crate::native_pipeline::profile::Phase::Capture)
    });
    match stage {
        Stage::Admission(inputs) => Ok(match compute.try_admit_signatures(inputs)? {
            ComputeSubmission::Accepted(ticket) => pending(Stage::Admitting(ticket), true),
            ComputeSubmission::Backpressured(inputs) => pending(Stage::Admission(inputs), false),
        }),
        Stage::Admitting(mut ticket) => {
            if let Some(rows) = ticket.try_take()? {
                Ok(Advancement::Admitted(rows))
            } else {
                Ok(pending(Stage::Admitting(ticket), false))
            }
        }
        Stage::Authenticate(request) => Ok(match compute.try_authenticate(*request)? {
            ComputeSubmission::Accepted(ticket) => pending(Stage::Authenticating(ticket), true),
            ComputeSubmission::Backpressured(request) => {
                pending(Stage::Authenticate(Box::new(request)), false)
            }
        }),
        Stage::Authenticating(mut ticket) => {
            if let Some(body) = ticket.try_take()? {
                Ok(Advancement::Authenticated(body))
            } else {
                Ok(pending(Stage::Authenticating(ticket), false))
            }
        }
        Stage::Bind(request) => Ok(match compute.try_bind(*request)? {
            ComputeSubmission::Accepted(ticket) => pending(Stage::Preparing(ticket), true),
            ComputeSubmission::Backpressured(request) => {
                pending(Stage::Bind(Box::new(request)), false)
            }
        }),
        Stage::Prepare(request) => Ok(match compute.try_prepare(*request)? {
            ComputeSubmission::Accepted(ticket) => pending(Stage::Preparing(ticket), true),
            ComputeSubmission::Backpressured(request) => {
                pending(Stage::Prepare(Box::new(request)), false)
            }
        }),
        Stage::Preparing(mut ticket) => {
            if let Some(plan) = ticket.try_take()? {
                *id = plan.known_commitment();
                if let (Some(header), Some(id)) = (certified_replay, *id) {
                    ensure!(
                        header.candidate_id() == id,
                        "prepared block body differs from the certified candidate"
                    );
                }
                if let NovTransferPlan::Application(application) = &plan {
                    application_stage("nuap_plan_ready", application.plan().context().height);
                }
                Ok(pending(
                    Stage::Capture(Box::new(plan.begin_capture(config.capture)?)),
                    true,
                ))
            } else {
                Ok(pending(Stage::Preparing(ticket), false))
            }
        }
        Stage::Capture(mut capture) => {
            let seed = cache.try_lock().ok().and_then(|slot| slot.clone());
            match capture.advance_with_seed(
                config.capture_edge_quantum,
                seed.as_ref()
                    .and_then(|cache| cache.for_context(capture.context())),
            )? {
                CaptureStep::More => Ok(pending(Stage::Capture(capture), true)),
                CaptureStep::Complete => {
                    capture_observation.seed_nodes = capture.seed_hits();
                    let input = capture.finish()?;
                    let captured_id = input.plan().commitment();
                    if let Some(header) = certified_replay {
                        ensure!(
                            header.candidate_id() == captured_id,
                            "authenticated block body differs from the certified candidate"
                        );
                    }
                    ensure!(
                        id.is_none_or(|known| known == captured_id),
                        "capture belongs to another prepared plan"
                    );
                    *id = Some(captured_id);
                    if let NovCapturedInput::Application(application) = &input {
                        application_stage("nuap_capture_done", application.plan().context().height);
                    }
                    let input = Box::new(input);
                    let next = match input.as_ref() {
                        NovCapturedInput::PrivatePayment(_, prepared)
                            if prepared.verification.rules.needs_b2_capacity() =>
                        {
                            Stage::B2Capacity {
                                input,
                                ticket: None,
                            }
                        }
                        _ => Stage::Execute(input),
                    };
                    Ok(pending(next, true))
                }
                CaptureStep::NeedRead => {
                    let hashes = capture
                        .next_request()?
                        .context("capture needs a read without requested hashes")?;
                    // The response ticket never leaves this exact capture state.
                    // There is only one outstanding frontier request per job.
                    let count = hashes.len();
                    if let Some(ticket) = io.try_read_nodes(hashes)? {
                        capture_observation.storage_requests += 1;
                        capture_observation.storage_nodes += count;
                        Ok(pending(Stage::Reading { capture, ticket }, true))
                    } else {
                        Ok(pending(Stage::Capture(capture), false))
                    }
                }
            }
        }
        Stage::Reading {
            mut capture,
            mut ticket,
        } => {
            if let Some(values) = ticket.try_take()? {
                capture.accept(values)?;
                // A consumed reply has released its I/O permit. Resume just
                // one bounded frontier quantum now, with no extra job rotation.
                // Capture can enqueue a read, never poll it recursively.
                advance(
                    Stage::Capture(capture),
                    (id, capture_observation, certified_replay),
                    config,
                    storage,
                    compute,
                    identity,
                    (cache, usage),
                )
            } else {
                Ok(pending(Stage::Reading { capture, ticket }, false))
            }
        }
        Stage::B2Capacity {
            mut input,
            mut ticket,
        } => {
            // The captured plan stays with the ticket across backpressure.
            // Never resolve this from a moving head or a candidate's seed.
            let root = input.plan().context().parent_state_root;
            let Some(read) = &mut ticket else {
                let ticket = io.try_b2_capacity(capacity, root)?;
                let accepted = ticket.is_some();
                if accepted {
                    capture_observation.storage_requests += 1;
                }
                return Ok(pending(Stage::B2Capacity { input, ticket }, accepted));
            };
            let Some(depth) = read.try_take()? else {
                return Ok(pending(Stage::B2Capacity { input, ticket }, false));
            };
            let NovCapturedInput::PrivatePayment(_, prepared) = input.as_mut() else {
                anyhow::bail!("unexpected B2 capacity reply for non-payment input");
            };
            prepared.verification.rules.bind_b2_capacity(root, depth)?;
            Ok(pending(Stage::CheckB2Width { input, depth }, true))
        }
        Stage::CheckB2Width { input, depth } => {
            // Only the row shape is an input rejection. Reading and binding
            // the parent above and verifying proofs below keep their own errors.
            let NovCapturedInput::PrivatePayment(_, prepared) = input.as_ref() else {
                anyhow::bail!("unexpected B2 width check for non-payment input");
            };
            prepared.payments.check_b2_receipt_widths(depth)?;
            Ok(pending(Stage::Execute(input), true))
        }
        Stage::Execute(input) => Ok(match compute.try_execute(*input)? {
            ComputeSubmission::Accepted(ticket) => pending(Stage::Executing(ticket), true),
            ComputeSubmission::Backpressured(input) => {
                pending(Stage::Execute(Box::new(input)), false)
            }
        }),
        Stage::Executing(mut ticket) => {
            if let Some(computed) = ticket.try_take()? {
                ensure!(
                    *id == Some(computed.packet.candidate_id()),
                    "computed packet belongs to another pipeline plan"
                );
                if let Some(header) = certified_replay {
                    header.check_replayed_candidate(&computed.packet)?;
                }
                Ok(pending(
                    Stage::Persist {
                        packet: Arc::new(computed.packet),
                        observation: computed.observation,
                        seed: computed.seed,
                    },
                    true,
                ))
            } else {
                Ok(pending(Stage::Executing(ticket), false))
            }
        }
        Stage::Persist {
            packet,
            observation,
            seed,
        } => {
            if let Some(ticket) = io.try_persist(packet.clone())? {
                Ok(pending(
                    Stage::Persisting {
                        packet,
                        observation,
                        ticket,
                        seed,
                    },
                    true,
                ))
            } else {
                Ok(pending(
                    Stage::Persist {
                        packet,
                        observation,
                        seed,
                    },
                    false,
                ))
            }
        }
        Stage::Persisting {
            packet,
            observation,
            mut ticket,
            seed,
        } => {
            if let Some(persisted) = ticket.try_take()? {
                ensure!(
                    persisted.candidate_id == packet.candidate_id()
                        && persisted.state_root == packet.state_root()
                        && persisted.statement_commitment == packet.statement_commitment()
                        && persisted.document_digest == packet.document_digest(),
                    "stored reply differs from executed packet"
                );
                // Successful content completion, not head finality. Replacing
                // this one optional byte source never retains a parent slot.
                let retired = cache.try_lock().ok().and_then(|mut slot| slot.take());
                drop(retired);
                if let Some(seed) = seed {
                    if let Some(next) = SeedCache::try_install(seed, &packet, config, usage)? {
                        if let Ok(mut slot) = cache.try_lock() {
                            *slot = Some(Arc::new(next));
                        }
                    }
                }
                Ok(Advancement::Complete(DurableBatch {
                    candidate: DurableCandidate {
                        owner: identity.clone(),
                        packet: packet.clone(),
                    },
                    packet,
                    persisted,
                    observation,
                    capture: *capture_observation,
                }))
            } else {
                Ok(pending(
                    Stage::Persisting {
                        packet,
                        observation,
                        ticket,
                        seed,
                    },
                    false,
                ))
            }
        }
    }
}

pub(super) fn run(
    config: &PipelineConfig,
    io: &IoService,
    compute: &ComputeOwner,
    receiver: mpsc::Receiver<DriverMessage>,
    identity: &Arc<()>,
    cache: &SeedSlot,
    control: &thread::Thread,
) {
    let mut jobs = VecDeque::<Job>::new();
    let capacity = CapacityLane::default();
    let mut connected = true;
    while connected || !jobs.is_empty() {
        if jobs.is_empty() && connected {
            match receiver.recv() {
                Ok(command) => Job::receive(command, &mut jobs, compute),
                Err(_) => {
                    connected = false;
                    continue;
                }
            }
        }
        // Candidate quota is unchanged. One separately byte-charged ingress
        // request may coexist without occupying its current/background slots.
        while connected && jobs.len() < config.max_batches + 1 {
            match receiver.try_recv() {
                Ok(command) => Job::receive(command, &mut jobs, compute),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => connected = false,
            }
        }
        let mut progressed = false;
        let mut completed = false;
        // One bounded transition per job per round. Large frontiers do not
        // restart from the root or monopolize already-computed persistence.
        for _ in 0..jobs.len() {
            let Job {
                stage,
                mut candidate_id,
                reply,
                _permit,
                background,
                mut capture,
                certified_replay,
            } = jobs.pop_front().expect("fixed round length");
            let label = stage.label();
            match advance(
                stage,
                (&mut candidate_id, &mut capture, certified_replay.as_deref()),
                config,
                (io, &capacity),
                compute,
                identity,
                (cache, &_permit.usage),
            ) {
                Ok(Advancement::Admitted(rows)) => {
                    if let Reply::Admission(reply) = reply {
                        let _ = reply.send(Ok(SignatureAdmissionOutput {
                            rows,
                            _permit,
                            owner: identity.clone(),
                        }));
                    } else {
                        reply.fail(anyhow::anyhow!("signature rows for candidate request"));
                    }
                    progressed = true;
                    completed = true;
                }
                Ok(Advancement::Pending {
                    stage,
                    progressed: made_progress,
                }) => {
                    progressed |= made_progress;
                    jobs.push_back(Job {
                        stage,
                        candidate_id,
                        reply,
                        _permit,
                        background,
                        capture,
                        certified_replay,
                    });
                }
                Ok(Advancement::Complete(output)) => {
                    if let Reply::Durable(reply) = reply {
                        let _ = reply.send(Ok(output));
                    } else {
                        reply.fail(anyhow::anyhow!(
                            "durable result for authentication-only request"
                        ));
                    }
                    progressed = true;
                    completed = true;
                }
                Ok(Advancement::Authenticated(body)) => {
                    if let Reply::Authenticated(reply) = reply {
                        let _ = reply.send(Ok(AuthenticatedBody {
                            body: Box::new(body),
                            owner: identity.clone(),
                            permit: _permit,
                        }));
                    } else {
                        reply.fail(anyhow::anyhow!("authentication result for durable request"));
                    }
                    progressed = true;
                    completed = true;
                }
                Err(error) => {
                    let failure = PipelineFailure {
                        stage: label,
                        candidate_id,
                        message: format!("{error:#}"),
                    };
                    reply.fail(error.context(failure));
                    progressed = true;
                    completed = true;
                }
            }
        }
        if completed {
            control.unpark();
        }
        if !progressed && !jobs.is_empty() {
            // Normal completions and submissions unpark immediately. This is
            // only a bounded watchdog for a disconnected/panicked owner that
            // cannot notify, NOT a per-batch delay or a throughput timer.
            thread::park_timeout(Duration::from_millis(100));
        }
    }
}

fn enqueue(jobs: &mut VecDeque<Job>, job: Job) {
    // Do not cancel or restart a background native operation already in flight.
    // On each bounded round ordinary jobs get their transition first; complete
    // round rotation preserves this order, including after a job completes.
    let index = if job.background {
        jobs.len()
    } else {
        jobs.iter()
            .position(|pending| pending.background)
            .unwrap_or(jobs.len())
    };
    jobs.insert(index, job);
}

#[cfg(test)]
mod tests;
