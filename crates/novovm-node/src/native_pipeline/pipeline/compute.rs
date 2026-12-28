//! One resident computation owner, separate from storage and control. A bounded
//! command carries owned data only. Signatures/business callbacks run on AOEM;
//! capture decoding, compilation and packet encoding run here, not on control.
//! This module neither changes AOEM's domain-neutral ABI nor publishes a head.

use crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy;
use crate::native_pipeline::business::native_business::{
    Body as NovTransferBody, Captured as NovCapturedInput, Plan as NovTransferPlan,
    PreparedPrivatePayment, PrivatePaymentVerification,
};
use crate::native_pipeline::business::nov_privacy::note_state::PrivateNovBatchStatePlan;
use crate::native_pipeline::business::nov_transfer_batch::{
    ExecutionObservation, ResidentTransferResources,
};
use crate::native_pipeline::execution::plan::{BatchContext, PlanBudget};
use crate::native_pipeline::ingress::batch::{
    admission_retained_bytes, admission_sizes, authenticate_admission_rows,
    authenticate_source_batch_observed, AdmissionInput, AdmissionRow, AdmissionRows,
    AuthenticationBudget, BatchSource, CheckedAdmission,
};
use crate::native_pipeline::persistence::{PacketBudget, PreparedCandidate, StorageDomain};
use crate::native_pipeline::profile;
use anyhow::{ensure, Context, Result};
use novovm_exec::resident::ComputeSession;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

pub(crate) struct ComputeConfig {
    pub library: PathBuf,
    pub workers: u32,
    pub execution_backend: super::ExecutionBackend,
    pub signature_backend: novovm_exec::pq_signature::MldsaVerificationBackendV1,
    pub prepare_asset_signatures: bool,
    pub queue_capacity: usize,
    pub authentication: AuthenticationBudget,
    pub plan: PlanBudget,
    pub packet: PacketBudget,
    pub capture: crate::native_pipeline::state::frontier::CaptureBudget,
    pub timeout: Duration,
    pub domain: StorageDomain,
    pub signatures: Arc<super::SignatureWork>,
}

/// All forms use the existing compute command and bounded preparation,
/// capture and execution. UCA is an explicitly typed input contract, not a
/// V3 reinterpretation. The admitted form is not externally constructible.
pub(crate) enum CandidateInput {
    Unverified(BatchSource),
    Admitted(super::AdmittedBatch),
    Uca {
        source: BatchSource,
    },
    Application {
        source: BatchSource,
        admitted: Option<(
            Arc<()>,
            Vec<novovm_exec::uca_application::ApplicationGrantSignatureFactV1>,
        )>,
    },
    Registration(BatchSource),
    PrivatePayment {
        source: BatchSource,
        verification: Box<PrivatePaymentVerification>,
    },
}

impl CandidateInput {
    pub(super) fn source(&self) -> &BatchSource {
        match self {
            Self::Unverified(source) => source,
            Self::Admitted(batch) => batch.source(),
            Self::Uca { source, .. }
            | Self::Application { source, .. }
            | Self::Registration(source)
            | Self::PrivatePayment { source, .. } => source,
        }
    }
    pub(super) fn ensure_owner(&self, owner: &Arc<()>) -> Result<()> {
        match self {
            Self::Unverified(_)
            | Self::Uca { .. }
            | Self::Application { admitted: None, .. }
            | Self::Registration(_)
            | Self::PrivatePayment { .. } => Ok(()),
            Self::Application {
                admitted: Some((origin, _)),
                ..
            } => {
                ensure!(
                    Arc::ptr_eq(origin, owner),
                    "foreign application verifier owner"
                );
                Ok(())
            }
            Self::Admitted(batch) => batch.ensure_owner(owner),
        }
    }
    #[cfg(test)]
    pub(crate) fn into_raw(self) -> Result<Vec<Vec<u8>>> {
        match self {
            Self::Unverified(source) => source.into_raw(),
            Self::Admitted(_) => anyhow::bail!("raw-only allocation fixture"),
            Self::Uca { .. } => anyhow::bail!("raw-only allocation fixture"),
            Self::Application { .. } => anyhow::bail!("typed application input"),
            Self::Registration(_) => anyhow::bail!("typed registration input"),
            Self::PrivatePayment { .. } => anyhow::bail!("typed private NOV payment input"),
        }
    }
}

impl From<Vec<Vec<u8>>> for CandidateInput {
    fn from(raw: Vec<Vec<u8>>) -> Self {
        Self::Unverified(BatchSource::Raw(raw))
    }
}

// Preserve allocation/backpressure fixture access, not a mutable product API.
#[cfg(test)]
impl std::ops::Deref for CandidateInput {
    type Target = BatchSource;
    fn deref(&self) -> &Self::Target {
        self.source()
    }
}
#[cfg(test)]
impl std::ops::DerefMut for CandidateInput {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Unverified(source) => source,
            Self::Admitted(_) => panic!("authenticated input is immutable"),
            Self::Uca { .. } => panic!("typed UCA input is immutable"),
            Self::Application { .. } => panic!("typed application input is immutable"),
            Self::Registration(_) => panic!("typed registration input is immutable"),
            Self::PrivatePayment { .. } => panic!("typed private NOV payment input is immutable"),
        }
    }
}
#[cfg(test)]
impl PartialEq<Vec<Vec<u8>>> for CandidateInput {
    fn eq(&self, other: &Vec<Vec<u8>>) -> bool {
        self.source() == other
    }
}
#[cfg(test)]
impl std::fmt::Debug for CandidateInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CandidateInput")
            .field(self.source())
            .finish()
    }
}

pub(crate) struct PrepareRequest {
    pub origin_trust: Option<
        Arc<crate::native_pipeline::business::uca_registration_origin::RegistrationOriginTrust>,
    >,
    pub raw_transactions: CandidateInput,
    pub context: BatchContext,
    pub policy: DirectNovFeePolicy,
}

pub(crate) struct AuthenticateRequest {
    pub raw_transactions: CandidateInput,
    pub policy: DirectNovFeePolicy,
}

pub(crate) struct BindRequest {
    pub body: NovTransferBody,
    pub context: BatchContext,
}

pub(crate) struct ComputedCandidate {
    pub packet: PreparedCandidate,
    pub observation: ExecutionObservation,
    pub seed: Option<crate::native_pipeline::state::frontier::StateReadSeed>,
}

/// Full means not admitted: return the exact owned input for a later attempt.
/// Dropping Accepted's ticket abandons a reply, never cancels an accepted graph.
pub(crate) enum Submission<R, T> {
    Accepted(ComputeTicket<T>),
    Backpressured(R),
}

pub(crate) struct ComputeTicket<T> {
    receiver: mpsc::Receiver<Result<T>>,
    consumed: bool,
}

impl<T> ComputeTicket<T> {
    pub(crate) fn try_take(&mut self) -> Result<Option<T>> {
        ensure!(!self.consumed, "compute ticket already consumed");
        match self.receiver.try_recv() {
            Ok(result) => {
                self.consumed = true;
                result.map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.consumed = true;
                anyhow::bail!("compute owner disconnected; no execution result available")
            }
        }
    }

    #[cfg(test)]
    fn wait(self) -> Result<T> {
        self.receiver
            .recv()
            .context("compute owner disconnected; no execution result available")?
    }
}

enum Command {
    #[cfg(feature = "iroh-transport")]
    ScheduleB2(B2Schedule),
    Admission {
        queued: Option<Instant>,
        inputs: Vec<AdmissionInput>,
        reply: mpsc::Sender<Result<AdmissionRows>>,
    },
    Authenticate {
        queued: Option<Instant>,
        request: Box<AuthenticateRequest>,
        reply: mpsc::Sender<Result<NovTransferBody>>,
    },
    Bind {
        queued: Option<Instant>,
        request: Box<BindRequest>,
        reply: mpsc::Sender<Result<NovTransferPlan>>,
    },
    Prepare {
        queued: Option<Instant>,
        request: Box<PrepareRequest>,
        reply: mpsc::Sender<Result<NovTransferPlan>>,
    },
    Execute {
        queued: Option<Instant>,
        input: Box<NovCapturedInput>,
        reply: mpsc::Sender<Result<ComputedCandidate>>,
    },
    #[cfg(test)]
    Hold {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    },
}

pub(crate) struct ComputeOwner {
    sender: lanes::Sender,
    worker: JoinHandle<()>,
    integer: Option<lanes::IntegerLane>,
}

#[cfg(feature = "iroh-transport")]
pub(super) struct B2Schedule {
    pub(super) runtime: Arc<novovm_exec::AoemExecFacade>,
    pub(super) pin: String,
    pub(super) depth: u16,
    pub(super) reply: mpsc::Sender<Result<()>>,
}

#[cfg(feature = "iroh-transport")]
impl B2Schedule {
    fn dispatch(self, owner: &mut Option<PrivatePaymentVerifier>, failed: &AtomicBool) {
        // Only enqueue public parameter work. Never transfer the session
        // between threads or publish a verification result.
        let result = lanes::checked(failed, || {
            let (_, _, verifier) = payment_verifier(owner, self.runtime, self.pin)?;
            verifier.schedule_b2_verifier(self.depth)
        });
        let _ = self.reply.send(result);
    }
}

mod lanes;

impl ComputeOwner {
    #[cfg(feature = "iroh-transport")]
    pub(super) fn schedule_b2(&self, request: B2Schedule) {
        // A full queue drops the sender. The resident can retry without
        // holding a candidate permit or waiting for this owner.
        let _ = self.sender.try_send(Command::ScheduleB2(request));
    }

    pub(crate) fn try_admit_signatures(
        &self,
        inputs: Vec<AdmissionInput>,
    ) -> Result<Submission<Vec<AdmissionInput>, AdmissionRows>> {
        let (reply, receiver) = mpsc::channel();
        match self.sender.try_send(Command::Admission {
            queued: profile::mark(),
            inputs,
            reply,
        }) {
            Ok(()) => Ok(Submission::Accepted(ComputeTicket {
                receiver,
                consumed: false,
            })),
            Err(mpsc::TrySendError::Full(Command::Admission { inputs, .. })) => {
                Ok(Submission::Backpressured(inputs))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("compute owner unavailable"),
            Err(mpsc::TrySendError::Full(_)) => unreachable!("typed command changed while sending"),
        }
    }

    pub(crate) fn try_authenticate(
        &self,
        request: AuthenticateRequest,
    ) -> Result<Submission<AuthenticateRequest, NovTransferBody>> {
        let (reply, receiver) = mpsc::channel();
        match self.sender.try_send(Command::Authenticate {
            queued: profile::mark(),
            request: Box::new(request),
            reply,
        }) {
            Ok(()) => Ok(Submission::Accepted(ComputeTicket {
                receiver,
                consumed: false,
            })),
            Err(mpsc::TrySendError::Full(Command::Authenticate { request, .. })) => {
                Ok(Submission::Backpressured(*request))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("compute owner unavailable"),
            Err(mpsc::TrySendError::Full(_)) => unreachable!("typed command changed while sending"),
        }
    }

    pub(crate) fn try_bind(
        &self,
        request: BindRequest,
    ) -> Result<Submission<BindRequest, NovTransferPlan>> {
        let (reply, receiver) = mpsc::channel();
        match self.sender.try_send(Command::Bind {
            queued: profile::mark(),
            request: Box::new(request),
            reply,
        }) {
            Ok(()) => Ok(Submission::Accepted(ComputeTicket {
                receiver,
                consumed: false,
            })),
            Err(mpsc::TrySendError::Full(Command::Bind { request, .. })) => {
                Ok(Submission::Backpressured(*request))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("compute owner unavailable"),
            Err(mpsc::TrySendError::Full(_)) => unreachable!("typed command changed while sending"),
        }
    }

    /// Startup only. The native session is constructed AND destroyed on this
    /// thread, never transferred or reopened between batches. The pipeline owns
    /// end-to-end logical byte/request permits, including unconsumed replies.
    pub(crate) fn start(config: ComputeConfig, notify: Option<Thread>) -> Result<Self> {
        ensure!(
            (1..=65_536).contains(&config.queue_capacity)
                && !config.timeout.is_zero()
                && config.domain.chain_id != 0
                && config.domain.genesis_config_commitment != [0; 32]
                && config.domain.protocol_commitment != [0; 32],
            "invalid compute owner configuration"
        );
        let config = Arc::new(config);
        let failed = Arc::new(AtomicBool::new(false));
        let (sender, receiver, integer) = match config.execution_backend {
            super::ExecutionBackend::CpuCallbacks => {
                let (sender, receiver) =
                    lanes::single_channel(config.queue_capacity, Arc::clone(&failed));
                (sender, receiver, None)
            }
            super::ExecutionBackend::AoemIntegerV7 => {
                let budget = lanes::Budget::new(config.queue_capacity);
                let (sender, receiver) = lanes::channel(Arc::clone(&budget), Arc::clone(&failed));
                let integer = lanes::IntegerLane::start(
                    Arc::clone(&config),
                    budget,
                    Arc::clone(&failed),
                    notify.clone(),
                )?;
                (sender, receiver, Some(integer))
            }
        };
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("novovm-compute-owner".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                // Unexpected unwinding/disconnection must wake control as well.
                let notification = Notification(notify);
                let _fault = lanes::UnwindLatch(Arc::clone(&failed));
                let initialized = (|| {
                    let session = ComputeSession::open(&config.library, config.workers)?;
                    let mut facade = None;
                    if config.prepare_asset_signatures {
                        let started = Instant::now();
                        ensure_uca_facade(&mut facade, &config)?;
                        config.signatures.asset_startup_us.store(
                            started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
                            Ordering::Relaxed,
                        );
                        config
                            .signatures
                            .asset_prepared_at_startup
                            .store(true, Ordering::Relaxed);
                    }
                    Ok::<_, anyhow::Error>((session, facade))
                })();
                match initialized {
                    Ok((mut session, facade)) => {
                        if ready_tx.send(Ok(())).is_ok() {
                            run_owner(
                                &mut session,
                                facade,
                                &config,
                                receiver,
                                &notification,
                                &failed,
                            );
                        }
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }
            })
            .context("start resident compute owner");
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                if let Some(integer) = integer {
                    let _ = integer.shutdown();
                }
                return Err(error);
            }
        };
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                sender,
                worker,
                integer,
            }),
            Ok(Err(error)) => {
                let _ = worker.join();
                if let Some(integer) = integer {
                    let _ = integer.shutdown();
                }
                Err(error.context("initialize resident compute owner"))
            }
            Err(error) => {
                let _ = worker.join();
                if let Some(integer) = integer {
                    let _ = integer.shutdown();
                }
                Err(error).context("compute owner failed during initialization")
            }
        }
    }

    pub(crate) fn try_prepare(
        &self,
        request: PrepareRequest,
    ) -> Result<Submission<PrepareRequest, NovTransferPlan>> {
        let (reply, receiver) = mpsc::channel();
        match self.sender.try_send(Command::Prepare {
            queued: profile::mark(),
            request: Box::new(request),
            reply,
        }) {
            Ok(()) => Ok(Submission::Accepted(ComputeTicket {
                receiver,
                consumed: false,
            })),
            Err(mpsc::TrySendError::Full(Command::Prepare { request, .. })) => {
                Ok(Submission::Backpressured(*request))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("compute owner unavailable"),
            Err(mpsc::TrySendError::Full(_)) => unreachable!("typed command changed while sending"),
        }
    }

    pub(crate) fn try_execute(
        &self,
        input: NovCapturedInput,
    ) -> Result<Submission<NovCapturedInput, ComputedCandidate>> {
        let (reply, receiver) = mpsc::channel();
        let sender = self
            .integer
            .as_ref()
            .filter(|_| input.is_asset())
            .map_or(&self.sender, |lane| &lane.sender);
        match sender.try_send(Command::Execute {
            queued: profile::mark(),
            input: Box::new(input),
            reply,
        }) {
            Ok(()) => Ok(Submission::Accepted(ComputeTicket {
                receiver,
                consumed: false,
            })),
            Err(mpsc::TrySendError::Full(Command::Execute { input, .. })) => {
                Ok(Submission::Backpressured(*input))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("compute owner unavailable"),
            Err(mpsc::TrySendError::Full(_)) => unreachable!("typed command changed while sending"),
        }
    }

    /// Deterministic control-isolation fixture only. Holds the actual owner
    /// between jobs, never an AOEM callback; dropping release also unblocks it.
    #[cfg(test)]
    pub(crate) fn hold_for_test(&self) -> Result<(mpsc::Receiver<()>, mpsc::Sender<()>)> {
        let (entered, observed) = mpsc::channel();
        let (release, held) = mpsc::channel();
        match self.sender.try_send(Command::Hold {
            entered,
            release: held,
        }) {
            Ok(()) => Ok((observed, release)),
            Err(mpsc::TrySendError::Full(_)) => anyhow::bail!("compute test hold queue full"),
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("compute owner unavailable"),
        }
    }

    /// Explicit administrative drain. Ordinary Drop disconnects the sender and
    /// detaches the thread; it does not block control or cancel accepted work.
    pub(crate) fn shutdown(self) -> Result<()> {
        drop(self.sender);
        let cpu = self.worker.join();
        let integer = self.integer.map(lanes::IntegerLane::shutdown).transpose();
        cpu.map_err(|_| anyhow::anyhow!("compute owner panicked"))?;
        integer?;
        Ok(())
    }
}

struct Notification(Option<Thread>);
impl Notification {
    fn wake(&self) {
        if let Some(thread) = &self.0 {
            thread.unpark();
        }
    }
}
impl Drop for Notification {
    fn drop(&mut self) {
        self.wake();
    }
}

fn domain_matches(domain: StorageDomain, context: &BatchContext) -> Result<()> {
    ensure!(
        domain.chain_id == context.chain_id
            && domain.genesis_config_commitment == context.genesis_config_commitment
            && domain.protocol_commitment == context.protocol_commitment,
        "compute request differs from configured chain domain"
    );
    Ok(())
}

fn prepare(
    session: &mut ComputeSession,
    uca_facade: &mut Option<novovm_exec::uca_spend::AssetSpendVerifierV3>,
    application_facade: &mut Option<novovm_exec::uca_application::ApplicationGrantVerifierV1>,
    config: &ComputeConfig,
    request: PrepareRequest,
    registration_facade: &mut Option<novovm_exec::AoemExecFacade>,
) -> Result<NovTransferPlan> {
    domain_matches(config.domain, &request.context)?;
    if let CandidateInput::PrivatePayment {
        source,
        verification,
    } = request.raw_transactions
    {
        let BatchSource::Raw(rows) = source else {
            anyhow::bail!("private NOV payment requires canonical transaction rows");
        };
        let (payments, plan) = PrivateNovBatchStatePlan::new(
            request.context,
            rows,
            config.packet.private_payment_plan(config.plan),
        )?;
        return Ok(NovTransferPlan::PrivatePayment(
            plan,
            Box::new(PreparedPrivatePayment {
                payments,
                verification: *verification,
            }),
        ));
    }
    if let CandidateInput::Registration(BatchSource::Raw(raw)) = request.raw_transactions {
        if registration_facade.is_none() {
            let library = novovm_exec::resident::AoemLibrarySelection::new(
                &config.library,
                novovm_exec::AoemExecOpenOptions {
                    ingress_workers: Some(config.workers),
                },
            )?;
            *registration_facade = Some(library.open_wire_facade()?);
        }
        return crate::native_pipeline::business::uca_registration::RegistrationPlan::prepare_batch(
            raw,
            request.context,
            &request.policy,
            config.plan,
            registration_facade
                .as_ref()
                .context("registration verifier unavailable")?,
            request.origin_trust.as_deref(),
        );
    }
    let body = authenticate(
        session,
        uca_facade,
        application_facade,
        config,
        AuthenticateRequest {
            raw_transactions: request.raw_transactions,
            policy: request.policy,
        },
    )?;
    body.bind(request.context)
}

fn authenticate(
    session: &mut ComputeSession,
    uca_facade: &mut Option<novovm_exec::uca_spend::AssetSpendVerifierV3>,
    application_facade: &mut Option<novovm_exec::uca_application::ApplicationGrantVerifierV1>,
    config: &ComputeConfig,
    request: AuthenticateRequest,
) -> Result<NovTransferBody> {
    let _span = crate::native_pipeline::profile::span(
        crate::native_pipeline::profile::Phase::Authentication,
    );
    let batch = match request.raw_transactions {
        CandidateInput::Registration(_) => anyhow::bail!("registration requires a bound context"),
        CandidateInput::PrivatePayment { .. } => {
            anyhow::bail!("private NOV payment requires a certified context")
        }
        CandidateInput::Application { source, admitted } => {
            use crate::native_pipeline::business::uca_application::ApplicationGrantBodyV1;
            let BatchSource::Raw(raw) = source else {
                anyhow::bail!("application body requires its own raw command contract");
            };
            let inputs: Vec<_> = raw.into_iter().map(AdmissionInput::Application).collect();
            let commands = if let Some((_, facts)) = admitted {
                check_application_budget(config, &inputs)?;
                ensure!(
                    inputs.len() == facts.len(),
                    "application evidence count mismatch"
                );
                let checked = inputs
                    .into_iter()
                    .zip(facts)
                    .map(|(input, fact)| {
                        let signed =
                            novovm_protocol::uca_application::SignedApplicationGrantV1::decode(
                                &input.into_raw()?,
                            )?;
                        ensure!(
                            signed.intent.selector.chain_id == config.domain.chain_id
                                && signed.intent.selector.genesis
                                    == config.domain.genesis_config_commitment,
                            "application authentication domain mismatch"
                        );
                        fact.reattach(signed)
                    })
                    .collect::<Result<Vec<_>>>()?;
                config
                    .signatures
                    .reused
                    .fetch_add(checked.len() as u64, Ordering::Relaxed);
                checked
            } else {
                verify_application_rows(application_facade, config, &inputs)?
                    .into_iter()
                    .collect::<Result<Vec<_>>>()?
            };
            return ApplicationGrantBodyV1::prepare_verified(
                commands,
                &request.policy,
                config.plan,
            )
            .map(NovTransferBody::Application);
        }
        CandidateInput::Uca { source } => {
            let (bytes, max) = source.sizes()?;
            ensure!(
                !source.is_empty()
                    && source.len() <= config.authentication.transactions
                    && max <= config.authentication.transaction_bytes
                    && bytes <= config.authentication.body_bytes,
                "UCA authentication input budget"
            );
            ensure_uca_facade(uca_facade, config)?;
            // The resident owner's qualified verifier retains the same loaded
            // AOEM. Qualification is not repeated per row or per candidate.
            let verifier = uca_facade.as_ref().context("UCA verifier unavailable")?;
            ensure!(
                !matches!(source, BatchSource::Apfl(_)),
                "UCA input cannot use V3 APFL projection"
            );
            let mut signed = Vec::with_capacity(source.len());
            for index in 0..source.len() {
                let tx = match &source {
                    BatchSource::Raw(raw) => {
                        novovm_protocol::uca_spend::SignedAssetSpendV3::decode(&raw[index])?
                    }
                    BatchSource::Uca(batch) => batch.row(index)?,
                    BatchSource::Apfl(_) => unreachable!(),
                };
                ensure!(
                    tx.intent.chain_id == config.domain.chain_id
                        && tx.intent.genesis == config.domain.genesis_config_commitment,
                    "UCA authentication domain mismatch"
                );
                signed.push(tx);
            }
            let count = signed.len();
            config
                .signatures
                .uca_batch_calls
                .fetch_add(1, Ordering::Relaxed);
            let signed = verifier.verify_batch(signed)?;
            ensure!(signed.len() == count, "UCA batch verification result count");
            config.signatures.strict_verified.fetch_add(
                signed.iter().filter(|row| row.is_ok()).count() as u64,
                Ordering::Relaxed,
            );
            let signed = signed.into_iter().collect::<Result<Vec<_>>>()?;
            return match source {
                BatchSource::Uca(batch) => NovTransferBody::prepare_asset_spend_from_uca(
                    batch,
                    signed,
                    request.policy,
                    config.plan,
                ),
                BatchSource::Raw(_) => {
                    NovTransferBody::prepare_asset_spend(signed, request.policy, config.plan)
                }
                BatchSource::Apfl(_) => unreachable!(),
            };
        }
        CandidateInput::Unverified(source) => authenticate_source_batch_observed(
            session,
            config.domain.chain_id,
            source,
            config.authentication,
            config.timeout,
            Some(config.signatures.strict_verified.clone()),
        )?,
        CandidateInput::Admitted(batch) => {
            match batch.into_checked(
                config.domain.chain_id,
                config.domain.genesis_config_commitment,
                config.authentication,
            )? {
                super::admission::AdmittedSignatures::V3(checked) => {
                    config
                        .signatures
                        .reused
                        .fetch_add(checked.transactions().len() as u64, Ordering::Relaxed);
                    checked
                }
                super::admission::AdmittedSignatures::Uca {
                    source: BatchSource::Uca(source),
                    transactions,
                } => {
                    config
                        .signatures
                        .reused
                        .fetch_add(transactions.len() as u64, Ordering::Relaxed);
                    // Only signatures are reused. This original body compiler
                    // still captures the new exact parent and checks its UCA
                    // revocation, nonce, budget, balance and fee effects.
                    return NovTransferBody::prepare_asset_spend_from_uca(
                        source,
                        transactions,
                        request.policy,
                        config.plan,
                    );
                }
                super::admission::AdmittedSignatures::Uca { .. } => {
                    anyhow::bail!("admitted UCA source contract mismatch")
                }
            }
        }
    };
    NovTransferBody::prepare(batch, request.policy, config.plan)
}

fn ensure_uca_facade(
    facade: &mut Option<novovm_exec::uca_spend::AssetSpendVerifierV3>,
    config: &ComputeConfig,
) -> Result<()> {
    if facade.is_none() {
        let selection = novovm_exec::resident::AoemLibrarySelection::new(
            &config.library,
            novovm_exec::AoemExecOpenOptions {
                ingress_workers: Some(config.workers),
            },
        )?;
        // Owned verification-only qualification retains this exact library;
        // neither a second loader nor signing/key-generation authority is used.
        *facade = Some(
            selection
                .open_wire_facade()?
                .asset_spend_verifier_with_backend_v3(config.signature_backend)?,
        );
    }
    Ok(())
}

/// Reuses the candidate verifier on this resident owner. A bad external row is
/// a row rejection, never an execution/session failure or an asset permission.
fn admit_uca_rows(
    facade: &mut Option<novovm_exec::uca_spend::AssetSpendVerifierV3>,
    config: &ComputeConfig,
    inputs: Vec<AdmissionInput>,
) -> Result<AdmissionRows> {
    let (bytes, max) = admission_sizes(&inputs)?;
    ensure!(
        !inputs.is_empty()
            && inputs.len() <= config.authentication.transactions
            && max <= config.authentication.transaction_bytes
            && bytes <= config.authentication.body_bytes
            && admission_retained_bytes(&inputs)? <= config.authentication.body_bytes,
        "UCA signature admission exceeds input budget"
    );
    ensure!(
        inputs
            .iter()
            .all(|input| matches!(input, AdmissionInput::Uca { .. })),
        "mixed UCA and V3 signature admission is forbidden"
    );
    ensure_uca_facade(facade, config)?;
    let verifier = facade.as_ref().context("UCA verifier unavailable")?;
    // Decode/domain failures stay at their original row. Only eligible rows go
    // through one bounded AOEM batch; no bad-row scalar retry or fallback.
    let mut errors = Vec::with_capacity(inputs.len());
    let mut signed = Vec::with_capacity(inputs.len());
    for input in &inputs {
        let decoded: Result<_> = (|| {
            let AdmissionInput::Uca { batch, index } = input else {
                unreachable!("checked contract");
            };
            let signed = batch.row(*index)?;
            ensure!(
                signed.intent.chain_id == config.domain.chain_id
                    && signed.intent.genesis == config.domain.genesis_config_commitment,
                "UCA authentication domain mismatch"
            );
            Ok(signed)
        })();
        match decoded {
            Ok(value) => {
                signed.push(value);
                errors.push(None);
            }
            Err(error) => errors.push(Some(error)),
        }
    }
    let count = signed.len();
    let verified = if count == 0 {
        Vec::new()
    } else {
        config
            .signatures
            .uca_batch_calls
            .fetch_add(1, Ordering::Relaxed);
        verifier.verify_batch(signed)?
    };
    ensure!(
        verified.len() == count,
        "UCA batch verification result count"
    );
    let mut verified = verified.into_iter();
    let mut rows = std::collections::VecDeque::with_capacity(inputs.len());
    for (input, error) in inputs.into_iter().zip(errors) {
        let result = if let Some(error) = error {
            Err(error)
        } else {
            verified
                .next()
                .context("UCA verification row missing")?
                .and_then(|checked| {
                    let AdmissionInput::Uca { batch, index } = &input else {
                        unreachable!("checked contract");
                    };
                    config
                        .signatures
                        .strict_verified
                        .fetch_add(1, Ordering::Relaxed);
                    Ok(CheckedAdmission::Uca {
                        checked: checked.into_signature_fact()?,
                        batch: batch.clone(),
                        index: *index,
                    })
                })
        };
        rows.push_back(AdmissionRow { input, result });
    }
    ensure!(verified.next().is_none(), "extra UCA verification row");
    Ok(AdmissionRows {
        rows,
        peak_callbacks: 0,
    })
}

fn admit_application_rows(
    facade: &mut Option<novovm_exec::uca_application::ApplicationGrantVerifierV1>,
    config: &ComputeConfig,
    inputs: Vec<AdmissionInput>,
) -> Result<AdmissionRows> {
    let verified = verify_application_rows(facade, config, &inputs)?;
    let rows = inputs
        .into_iter()
        .zip(verified)
        .map(|(input, checked)| {
            let result = checked.and_then(|row| {
                Ok(CheckedAdmission::Application(Box::new(
                    row.into_signature_fact()?,
                )))
            });
            AdmissionRow { input, result }
        })
        .collect();
    Ok(AdmissionRows {
        rows,
        peak_callbacks: 0,
    })
}

fn check_application_budget(config: &ComputeConfig, inputs: &[AdmissionInput]) -> Result<()> {
    let (bytes, max) = admission_sizes(inputs)?;
    ensure!(
        !inputs.is_empty()
            && inputs.len() <= config.authentication.transactions
            && inputs.len() <= novovm_exec::pq_signature::MLDSA_VERIFY_BATCH_MAX_ITEMS
            && max <= config.authentication.transaction_bytes
            && bytes <= config.authentication.body_bytes
            && admission_retained_bytes(inputs)? <= config.authentication.body_bytes,
        "application signature admission exceeds input budget"
    );
    ensure!(
        inputs
            .iter()
            .all(|input| matches!(input, AdmissionInput::Application(_))),
        "application signature admission requires application rows only"
    );
    Ok(())
}

fn verify_application_rows(
    facade: &mut Option<novovm_exec::uca_application::ApplicationGrantVerifierV1>,
    config: &ComputeConfig,
    inputs: &[AdmissionInput],
) -> Result<Vec<Result<novovm_exec::uca_application::CheckedApplicationGrantV1>>> {
    use novovm_protocol::uca_application::SignedApplicationGrantV1;
    check_application_budget(config, inputs)?;
    // Keep malformed/wrong-domain rows in place. Only eligible commands reach
    // the original AOEM batch owner, without scalar retries on rejected rows.
    let mut errors = Vec::with_capacity(inputs.len());
    let mut signed = Vec::with_capacity(inputs.len());
    for input in inputs {
        let decoded: Result<_> = (|| {
            let AdmissionInput::Application(raw) = input else {
                unreachable!("checked contract");
            };
            let signed = SignedApplicationGrantV1::decode(raw)?;
            ensure!(
                signed.intent.selector.chain_id == config.domain.chain_id
                    && signed.intent.selector.genesis == config.domain.genesis_config_commitment,
                "application authentication domain mismatch"
            );
            Ok(signed)
        })();
        match decoded {
            Ok(value) => {
                signed.push(value);
                errors.push(None);
            }
            Err(error) => errors.push(Some(error)),
        }
    }
    let count = signed.len();
    let verified = if count == 0 {
        Vec::new()
    } else {
        if facade.is_none() {
            let selection = novovm_exec::resident::AoemLibrarySelection::new(
                &config.library,
                novovm_exec::AoemExecOpenOptions {
                    ingress_workers: Some(config.workers),
                },
            )?;
            *facade = Some(
                selection
                    .open_wire_facade()?
                    .application_grant_verifier_with_backend_v1(config.signature_backend)?,
            );
        }
        config
            .signatures
            .application_batch_calls
            .fetch_add(1, Ordering::Relaxed);
        facade
            .as_ref()
            .context("application verifier unavailable")?
            .verify_batch(signed)?
    };
    ensure!(
        verified.len() == count,
        "application batch verification result count"
    );
    let mut verified = verified.into_iter();
    let mut rows = Vec::with_capacity(inputs.len());
    for error in errors {
        let result = match error {
            Some(error) => Err(error),
            None => verified
                .next()
                .context("application verification row missing")?,
        };
        if result.is_ok() {
            config
                .signatures
                .strict_verified
                .fetch_add(1, Ordering::Relaxed);
        }
        rows.push(result);
    }
    ensure!(
        verified.next().is_none(),
        "extra application verification row"
    );
    Ok(rows)
}

fn registration_result(
    executed: crate::native_pipeline::business::uca_registration::ExecutedRegistration,
    config: &ComputeConfig,
    rows: usize,
) -> Result<ComputedCandidate> {
    Ok(ComputedCandidate {
        packet: PreparedCandidate::from_registration_executed(executed, config.packet)?,
        observation: ExecutionObservation {
            apfl_view_transactions: 0,
            components: rows,
            credit_only_accounts: 0,
            recomputed_transactions: rows,
            gpu_rows: 0,
            gpu_waves: 0,
            peak_callbacks: 0,
        },
        seed: None,
    })
}

// Keep the AOEM owner paired with its cached verifier across requests.
type PrivatePaymentVerifier = (
    String,
    Arc<novovm_exec::AoemExecFacade>,
    novovm_exec::nov_payment_proof::NovPaymentProofSession,
);

fn payment_verifier(
    owner: &mut Option<PrivatePaymentVerifier>,
    facade: Arc<novovm_exec::AoemExecFacade>,
    pin: String,
) -> Result<&mut PrivatePaymentVerifier> {
    if owner.as_ref().is_none_or(|(digest, _, _)| digest != &pin) {
        let session = novovm_exec::nov_payment_proof::NovPaymentProofSession::new(&facade)?;
        *owner = Some((pin, facade, session));
    }
    owner.as_mut().context("private NOV verifier unavailable")
}

fn execute(
    session: &mut ComputeSession,
    config: &ComputeConfig,
    input: NovCapturedInput,
    wire: &mut Option<novovm_exec::AoemExecFacade>,
    grants: &mut crate::native_pipeline::business::uca_application::GrantResources,
    private_verifier: &mut Option<PrivatePaymentVerifier>,
) -> Result<ComputedCandidate> {
    domain_matches(config.domain, input.plan().context())?;
    let rows = input.plan().transaction_count();
    let input = match input {
        NovCapturedInput::PrivatePayment(input, prepared) => {
            let PreparedPrivatePayment {
                payments,
                verification,
            } = *prepared;
            let (_, runtime, verifier) = payment_verifier(
                private_verifier,
                verification.facade,
                verification.library_sha256,
            )?;
            let executed =
                payments.verify_and_stage_bound(input, verifier, &verification.rules, runtime)?;
            return Ok(ComputedCandidate {
                packet: PreparedCandidate::from_private_payment_executed(&executed, config.packet)?,
                observation: ExecutionObservation {
                    apfl_view_transactions: 0,
                    components: 1,
                    credit_only_accounts: 0,
                    recomputed_transactions: rows,
                    gpu_rows: 0,
                    gpu_waves: 0,
                    peak_callbacks: 1,
                },
                seed: None,
            });
        }
        NovCapturedInput::Registration(row) => {
            return registration_result(row.execute()?, config, rows)
        }
        NovCapturedInput::OriginRegistration(batch) => {
            return registration_result(batch.execute()?, config, rows)
        }
        other => other,
    };
    if let NovCapturedInput::Application(input) = input {
        let executed = {
            let _span = profile::span(profile::Phase::ExecuteInteger);
            if wire.is_none() {
                *wire = Some(
                    novovm_exec::resident::AoemLibrarySelection::new(
                        &config.library,
                        novovm_exec::AoemExecOpenOptions {
                            ingress_workers: Some(config.workers),
                        },
                    )?
                    .open_wire_facade()?,
                );
            }
            input.execute_resident(
                wire.as_ref().context("missing AOEM execution facade")?,
                grants,
            )?
        };
        let rows = executed.receipts().len();
        let effect_rows = executed.effect_rows;
        profile::application_stage("nuap_packet_begin", executed.effects().context().height);
        let _span = profile::span(profile::Phase::Packet);
        let (packet, seed) = PreparedCandidate::from_application_executed_with_seed(
            executed,
            config.packet,
            config.capture,
        )?;
        profile::application_stage("nuap_packet_ready", packet.context().height);
        return Ok(ComputedCandidate {
            packet,
            observation: ExecutionObservation {
                apfl_view_transactions: 0,
                components: 0,
                credit_only_accounts: 0,
                recomputed_transactions: rows,
                gpu_rows: effect_rows,
                gpu_waves: 1,
                peak_callbacks: 0,
            },
            seed,
        });
    }
    let input = {
        let _span = crate::native_pipeline::profile::span(
            crate::native_pipeline::profile::Phase::FinalizeCapture,
        );
        input.finalize_capture()?
    };
    let executed = input.execute(session, config.timeout)?;
    packet(config, executed)
}

fn packet(
    config: &ComputeConfig,
    executed: crate::native_pipeline::business::nov_transfer_batch::ExecutedNovBatch,
) -> Result<ComputedCandidate> {
    let observation = *executed.observation();
    let _span =
        crate::native_pipeline::profile::span(crate::native_pipeline::profile::Phase::Packet);
    let (packet, seed) =
        PreparedCandidate::from_executed_with_seed(executed, config.packet, config.capture)?;
    Ok(ComputedCandidate {
        packet,
        observation,
        seed,
    })
}

fn run_owner(
    session: &mut ComputeSession,
    mut uca_facade: Option<novovm_exec::uca_spend::AssetSpendVerifierV3>,
    config: &ComputeConfig,
    receiver: mpsc::Receiver<lanes::Queued>,
    notification: &Notification,
    failed: &AtomicBool,
) {
    let mut application_facade = None;
    let mut registration_facade = None;
    let mut grants =
        crate::native_pipeline::business::uca_application::GrantResources::for_plan(config.plan);
    let mut private_verifier = None;
    // The required verifier was qualified on this same owner before ready.
    // Reference-only pipelines retain lazy qualification if a test submits UCA.
    while let Ok(queued) = receiver.recv() {
        let command = queued.into_command();
        match command {
            #[cfg(feature = "iroh-transport")]
            Command::ScheduleB2(request) => request.dispatch(&mut private_verifier, failed),
            Command::Admission {
                queued,
                inputs,
                reply,
            } => {
                profile::elapsed(profile::Phase::QueueAdmission, queued);
                let admission_profile = profile::asset_enabled()
                    .then(|| super::admission::admission_input_profile(&inputs, false))
                    .flatten();
                if let Some(detail) = &admission_profile {
                    profile::asset_event("signature_compute_begin", 0, || detail.clone());
                }
                let _span = crate::native_pipeline::profile::span(
                    crate::native_pipeline::profile::Phase::Admission,
                );
                let result = lanes::checked(failed, || {
                    if inputs
                        .iter()
                        .any(|input| matches!(input, AdmissionInput::Application(_)))
                    {
                        return admit_application_rows(&mut application_facade, config, inputs);
                    }
                    if inputs
                        .iter()
                        .any(|input| matches!(input, AdmissionInput::Uca { .. }))
                    {
                        return admit_uca_rows(&mut uca_facade, config, inputs);
                    }
                    authenticate_admission_rows(
                        session,
                        config.domain.chain_id,
                        inputs,
                        config.authentication,
                        config.timeout,
                        Some(config.signatures.strict_verified.clone()),
                    )
                });
                if let Some(mut detail) = admission_profile {
                    detail["ok"] = serde_json::json!(result.is_ok());
                    profile::asset_event("signature_compute_reply_ready", 0, || detail);
                }
                let _ = reply.send(result);
            }
            Command::Authenticate {
                queued,
                request,
                reply,
            } => {
                profile::elapsed(profile::Phase::QueueCandidate, queued);
                let result = lanes::checked(failed, || {
                    authenticate(
                        session,
                        &mut uca_facade,
                        &mut application_facade,
                        config,
                        *request,
                    )
                });
                let _ = reply.send(result);
            }
            Command::Bind {
                queued,
                request,
                reply,
            } => {
                profile::elapsed(profile::Phase::QueueCandidate, queued);
                let _span = crate::native_pipeline::profile::span(
                    crate::native_pipeline::profile::Phase::Bind,
                );
                let result = lanes::checked(failed, || {
                    domain_matches(config.domain, &request.context)?;
                    request.body.bind(request.context)
                });
                let _ = reply.send(result);
            }
            Command::Prepare {
                queued,
                request,
                reply,
            } => {
                profile::elapsed(profile::Phase::QueueCandidate, queued);
                let result = lanes::checked(failed, || {
                    prepare(
                        session,
                        &mut uca_facade,
                        &mut application_facade,
                        config,
                        *request,
                        &mut registration_facade,
                    )
                });
                let _ = reply.send(result);
            }
            Command::Execute {
                queued,
                input,
                reply,
            } => {
                profile::elapsed(profile::Phase::QueueCandidate, queued);
                let result = lanes::checked(failed, || {
                    execute(
                        session,
                        config,
                        *input,
                        &mut registration_facade,
                        &mut grants,
                        &mut private_verifier,
                    )
                });
                let _ = reply.send(result);
            }
            #[cfg(test)]
            Command::Hold { entered, release } => {
                if entered.send(()).is_ok() {
                    let _ = release.recv();
                }
            }
        }
        notification.wake();
    }
}

fn run_checked<T>(panicked: &mut bool, operation: impl FnOnce() -> Result<T>) -> Result<T> {
    ensure!(
        !*panicked,
        "compute owner previously panicked; explicit recovery required"
    );
    match catch_unwind(AssertUnwindSafe(operation)) {
        Ok(result) => result,
        Err(payload) => {
            // Dropping an arbitrary panic payload can itself panic. Preserve
            // this one exceptional payload and permanently reject later work.
            std::mem::forget(payload);
            *panicked = true;
            anyhow::bail!("compute owner panicked; no replacement session will be opened")
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
