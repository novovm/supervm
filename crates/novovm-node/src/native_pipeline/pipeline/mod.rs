//! Original-node resident candidate pipeline, migrated from a7db795. Signature/compilation and real
//! AOEM business work share a resident compute owner; frontier bulk reads and
//! atomic persistence share a separate resident I/O owner. The coordinator only
//! advances bounded capture cursors and passes owned messages. No per-key RPC,
//! per-batch engine initialization, live DB in callbacks, or legacy slots.
//!
//! This service does not choose a canonical parent, reserve a global nonce,
//! create a mempool ACK, vote, prove execution validity or finalize a block.
//! Callers supply independently authorized parent/domain policy. Different jobs
//! may deliberately be competing local candidates, not a selected chain.

mod admission;
mod authentication;
mod compute;
#[cfg(test)]
pub(crate) use compute::tests::policy as test_fee_policy;
mod driver;
mod seed;
pub use crate::native_pipeline::ingress::batch::{AdmissionInput, AdmissionRow};
#[cfg(test)]
pub(crate) use admission::{admitted_apfl_for_test, admitted_uca_for_test};
pub use admission::{
    AdmittedBatch, AdmittedRow, AdmittedTransfer, RejectedSignatureAdmissionSubmission,
    SignatureAdmissionOutput, SignatureAdmissionRequest, SignatureAdmissionSubmission,
    SignatureAdmissionTicket,
};
pub use authentication::{
    AuthenticatedBody, AuthenticatedRequest, AuthenticatedSubmission, AuthenticationRequest,
    AuthenticationSubmission, AuthenticationTicket, RejectedAuthenticatedSubmission,
    RejectedAuthenticationSubmission,
};
pub(crate) use seed::ReadSeedLease;

use crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy;
use crate::native_pipeline::business::nov_transfer_batch::ExecutionObservation;
use crate::native_pipeline::execution::plan::{BatchContext, PlanBudget};
use crate::native_pipeline::ingress::apfl::ApflTransferBatch;
use crate::native_pipeline::ingress::batch::{AuthenticationBudget, BatchSource};
use crate::native_pipeline::persistence::io::{
    IoBudget, IoMetadataClient, IoReadClient, IoService, IoTicket,
};
use crate::native_pipeline::persistence::metadata::{
    MetaKey, MetaOutcome, MetaTransition, MetadataSnapshot,
};
use crate::native_pipeline::persistence::{
    OpenMode, PersistedCandidate, PreparedCandidate, StoreConfig,
};
use crate::native_pipeline::state::frontier::CaptureBudget;
use crate::native_pipeline::state::tree::{NodeHash, StagedStateUpdate};
use anyhow::{ensure, Context, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Local operational bounds, not production protocol activation parameters.
/// Backends must implement the same signed business relation. Selecting GPU is
/// explicit and fails closed on missing resources; it never changes finality.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionBackend {
    #[default]
    CpuCallbacks,
    AoemIntegerV7,
}

#[derive(Clone)]
pub struct PipelineConfig {
    pub store: StoreConfig,
    pub workers: u32,
    pub execution_backend: ExecutionBackend,
    pub signature_backend: novovm_exec::pq_signature::MldsaVerificationBackendV1,
    /// Required capability of this consumer, qualified before startup readiness.
    /// Reference V3 pipelines do not open an unused asset verifier.
    pub prepare_asset_signatures: bool,
    pub max_batches: usize,
    pub max_retained_bytes: usize,
    pub authentication: AuthenticationBudget,
    pub plan: PlanBudget,
    pub capture: CaptureBudget,
    /// AOEM CPU graph deadline. The v7 synchronous Vulkan ABI has no cancel
    /// contract; this does not invent a GPU deadline or permit session restart.
    pub compute_timeout: Duration,
    /// Internal capture/write quota. Public queries use a separate quota of
    /// `requests` tickets and at most `requests * 545` logical bytes, sharing the
    /// same native owner and database. Consensus metadata has another `io`
    /// quota so retained metadata replies cannot consume capture reservations.
    /// These are logical-content budgets, not a total allocator memory cap.
    pub io: IoBudget,
    pub capture_edge_quantum: usize,
}

impl PipelineConfig {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=1024).contains(&self.max_batches) && self.max_retained_bytes > 0,
            "invalid pipeline admission budget"
        );
        ensure!(
            (1..=4096).contains(&self.capture_edge_quantum),
            "invalid capture scheduling quantum"
        );
        ensure!(
            self.workers > 0 && !self.compute_timeout.is_zero(),
            "invalid computation configuration"
        );
        ensure!(
            self.execution_backend != ExecutionBackend::AoemIntegerV7
                || self.plan.transactions <= 4096,
            "GPU business batch exceeds the existing integer resource row bound"
        );
        ensure!(
            self.capture.keys > 0 && self.capture.nodes > 0 && self.capture.bytes > 0,
            "invalid capture resource bounds"
        );
        ensure!(
            self.authentication.transactions > 0
                && self.authentication.transaction_bytes > 0
                && self.authentication.body_bytes > 0
                && self.plan.transactions > 0
                && self.plan.transaction_bytes > 0
                && self.plan.body_bytes > 0
                && self.plan.access_keys > 0,
            "invalid input admission bounds"
        );
        Ok(())
    }
}

/// Construct on the ingress/assembly owner, not inside a latency-sensitive
/// network poll: counting an entire incoming body is intentionally done ONCE.
/// This is unverified input, not an authenticated transaction or nonce lease.
pub struct BatchRequest {
    request: Box<compute::PrepareRequest>,
    certified_replay: Option<Box<super::consensus::statement::finalized_header::VerifiedHeader>>,
    body_bytes: usize,
    max_transaction_bytes: usize,
    transaction_count: usize,
}

impl BatchRequest {
    pub(crate) fn from_registration(
        raw_transactions: Vec<Vec<u8>>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        ensure!(
            raw_transactions.len() == 1 || (!raw_transactions.is_empty()
                && crate::native_pipeline::business::uca_registration::supports_origin_registration(&context)),
            "registration count does not match active business rules"
        );
        Self::from_input(
            compute::CandidateInput::Registration(BatchSource::Raw(raw_transactions)),
            context,
            policy,
        )
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn from_certified_private_payment(
        raw_transactions: Vec<Vec<u8>>,
        policy: DirectNovFeePolicy,
        verification: super::business::native_business::PrivatePaymentVerification,
        header: super::consensus::statement::finalized_header::VerifiedHeader,
    ) -> Result<Self> {
        let context = *header.execution_context();
        Self::from_private_payment(raw_transactions, context, policy, verification)?
            .require_certified_replay(header)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn from_private_payment(
        raw_transactions: Vec<Vec<u8>>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
        verification: super::business::native_business::PrivatePaymentVerification,
    ) -> Result<Self> {
        Self::from_input(
            compute::CandidateInput::PrivatePayment {
                source: BatchSource::Raw(raw_transactions),
                verification: Box::new(verification),
            },
            context,
            policy,
        )
    }

    pub fn from_application(
        raw_transactions: Vec<Vec<u8>>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_input(
            compute::CandidateInput::Application {
                source: BatchSource::Raw(raw_transactions),
                admitted: None,
            },
            context,
            policy,
        )
    }

    /// Keep signature evidence on this node only. The worker still binds
    /// every ordered signed row before it can construct a plan.
    pub(crate) fn attach_application_admission(
        &mut self,
        pipeline: &CandidatePipeline,
        rows: &[&AdmittedTransfer],
    ) -> Result<usize> {
        let compute::CandidateInput::Application { source, admitted } =
            &mut self.request.raw_transactions
        else {
            anyhow::bail!("admission attached to non-application body")
        };
        ensure!(
            source.len() == rows.len() && admitted.is_none(),
            "wrong application admission count or duplicate attachment"
        );
        let mut charge = 0usize;
        let mut facts = Vec::with_capacity(rows.len());
        for row in rows {
            ensure!(
                pipeline.owns_admitted(row),
                "foreign application verifier owner"
            );
            charge = charge
                .checked_add(row.retained_metadata_bytes())
                .context("application evidence charge overflow")?;
            facts.push(
                row.checked_application()
                    .context("missing application signature fact")?
                    .clone(),
            );
        }
        *admitted = Some((pipeline.identity.clone(), facts));
        Ok(charge)
    }
    /// Preserve the immutable structural batch until the resident verifier
    /// consumes each canonical row, including its signed asset accounts.
    pub fn from_uca_batch(
        batch: Arc<novovm_protocol::uca_spend_batch::AssetSpendBatchV3>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_input(
            compute::CandidateInput::Uca {
                source: BatchSource::Uca(batch),
            },
            context,
            policy,
        )
    }
    /// Typed NUAS candidate input on the original bounded preparation/capture
    /// owner. This does not activate a public native listener or grant authority.
    pub fn from_uca(
        raw_transactions: Vec<Vec<u8>>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_input(
            compute::CandidateInput::Uca {
                source: BatchSource::Raw(raw_transactions),
            },
            context,
            policy,
        )
    }
    pub fn from_authenticated(
        batch: AdmittedBatch,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_input(compute::CandidateInput::Admitted(batch), context, policy)
    }
    pub fn new(
        raw_transactions: Vec<Vec<u8>>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_source(BatchSource::Raw(raw_transactions), context, policy)
    }

    pub fn from_apfl(
        batch: Arc<ApflTransferBatch>,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_source(BatchSource::Apfl(batch), context, policy)
    }

    fn from_source(
        raw_transactions: BatchSource,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        Self::from_input(
            compute::CandidateInput::Unverified(raw_transactions),
            context,
            policy,
        )
    }

    fn from_input(
        raw_transactions: compute::CandidateInput,
        context: BatchContext,
        policy: DirectNovFeePolicy,
    ) -> Result<Self> {
        if super::business::uca_registration::supports_founder_enrollment(&context) {
            ensure!(
                context.height == 1
                    && matches!(&raw_transactions, compute::CandidateInput::Registration(_)),
                "economic genesis can only execute its founder registration at height one"
            );
        }
        ensure!(
            !raw_transactions.source().is_empty(),
            "empty pipeline request"
        );
        policy.validate()?;
        let (body_bytes, max_transaction_bytes) = raw_transactions.source().sizes()?;
        let transaction_count = raw_transactions.source().len();
        Ok(Self {
            request: Box::new(compute::PrepareRequest {
                origin_trust: None,
                raw_transactions,
                context,
                policy,
            }),
            certified_replay: None,
            body_bytes,
            max_transaction_bytes,
            transaction_count,
        })
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn require_certified_replay(
        mut self,
        header: super::consensus::statement::finalized_header::VerifiedHeader,
    ) -> Result<Self> {
        ensure!(
            header.execution_context() == &self.request.context
                && header.transaction_count() == u64::try_from(self.transaction_count)?,
            "replay request differs from the certified context or row count"
        );
        self.certified_replay = Some(Box::new(header));
        Ok(self)
    }

    fn reservation(&self, config: &PipelineConfig) -> Result<usize> {
        let c = &self.request.context;
        let domain = config.store.domain;
        ensure!(
            c.chain_id == domain.chain_id
                && c.genesis_config_commitment == domain.genesis_config_commitment
                && c.protocol_commitment == domain.protocol_commitment,
            "pipeline request/store domain mismatch"
        );
        let private_payment = matches!(
            &self.request.raw_transactions,
            compute::CandidateInput::PrivatePayment { .. }
        );
        let plan = if private_payment {
            config.store.packet_budget.private_payment_plan(config.plan)
        } else {
            config.plan
        };
        let row_limit = if private_payment {
            plan.transaction_bytes
        } else {
            config
                .authentication
                .transaction_bytes
                .min(plan.transaction_bytes)
        };
        let expanded_rows_fit = self.max_transaction_bytes > row_limit
            && super::business::uca_registration::supports_origin_registration(c)
            && matches!(&self.request.raw_transactions, compute::CandidateInput::Registration(BatchSource::Raw(rows))
                if rows.iter().all(|row| row.len() <= row_limit ||
                    super::business::uca_registration::permits_expanded_registration_row(c, row)));
        ensure!(
            self.transaction_count <= config.authentication.transactions.min(plan.transactions)
                && (self.max_transaction_bytes <= row_limit || expanded_rows_fit)
                && self.body_bytes <= config.authentication.body_bytes.min(plan.body_bytes),
            "pipeline request exceeds input budget"
        );
        // Reserve the maximum retained logical batch content through all stages,
        // including an unconsumed completed reply. This is not a total allocator
        // or native-engine memory cap. No data-dependent widening after admission.
        Self::retained_reservation(self.body_bytes, config)
    }

    fn retained_reservation(body_bytes: usize, config: &PipelineConfig) -> Result<usize> {
        body_bytes
            .checked_mul(3)
            .and_then(|n| n.checked_add(config.capture.bytes))
            .and_then(|n| {
                config
                    .capture
                    .keys
                    .checked_mul(256)
                    .and_then(|keys| n.checked_add(keys))
            })
            .and_then(|n| {
                config
                    .store
                    .packet_budget
                    .max_bytes
                    .checked_mul(2)
                    .and_then(|packet| n.checked_add(packet))
            })
            .and_then(|n| n.checked_add(4096))
            .context("pipeline retained-content budget overflow")
    }
}

pub enum Submission {
    Accepted(PipelineTicket),
    /// Not accepted; the exact owned request is returned unchanged.
    Backpressured(BatchRequest),
}

/// Admission failed BEFORE acceptance. The exact owned allocation is returned
/// so a latency-sensitive caller can retire it on its body/assembly owner.
/// Moving this value is O(1); dropping it may destroy a complete large body.
/// Deliberately not an `Error`: callers must explicitly handle the request
/// rather than silently discarding it through an error conversion.
pub struct RejectedSubmission {
    pub request: BatchRequest,
    pub error: anyhow::Error,
}

impl std::fmt::Debug for RejectedSubmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RejectedSubmission")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// Durable LOCAL content only. The packet cannot be substituted after execution
/// or promoted to finality by obtaining this reply.
pub struct DurableBatch {
    pub packet: Arc<PreparedCandidate>,
    pub persisted: PersistedCandidate,
    pub observation: ExecutionObservation,
    /// Read-locality counters, not proof, parallelism or throughput claims.
    pub capture: CaptureObservation,
    candidate: DurableCandidate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureObservation {
    pub seed_nodes: usize,
    pub storage_requests: usize,
    pub storage_nodes: usize,
}

impl DurableBatch {
    /// Immutable content completion, independent of the public diagnostic fields.
    pub fn candidate(&self) -> &DurableCandidate {
        &self.candidate
    }
}

/// Local content verified by this resident pipeline after atomic persistence.
/// Not a cached permission to sign or publish. Consensus still checks the live
/// signing state, configured parent and round on EVERY action. A new pipeline
/// (including restart) cannot reuse this completion. No public constructor.
///
/// ```compile_fail
/// use novovm_node::native_pipeline::{persistence::PreparedCandidate, pipeline::DurableCandidate};
/// use std::sync::Arc;
/// fn forge(packet: Arc<PreparedCandidate>) -> DurableCandidate {
///     DurableCandidate { owner: Arc::new(()), packet }
/// }
/// ```
#[derive(Clone)]
pub struct DurableCandidate {
    owner: Arc<()>,
    packet: Arc<PreparedCandidate>,
}

impl DurableCandidate {
    pub fn packet(&self) -> &PreparedCandidate {
        &self.packet
    }

    pub(crate) fn bind_to(&self, owner: &Arc<()>) -> Result<&PreparedCandidate> {
        ensure!(
            Arc::ptr_eq(&self.owner, owner),
            "durable candidate belongs to another pipeline; recover content explicitly"
        );
        Ok(&self.packet)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureStage {
    Prepare,
    Capture,
    Execute,
    Persist,
}

/// Kept on errors after a plan is known, especially for explicit recovery of an
/// ambiguous persistence result. Never automatically re-execute a failed write.
#[derive(Debug)]
pub struct PipelineFailure {
    pub stage: FailureStage,
    pub candidate_id: Option<NodeHash>,
    pub message: String,
}
impl std::fmt::Display for PipelineFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "candidate pipeline {:?} failed (candidate {:?}): {}",
            self.stage, self.candidate_id, self.message
        )
    }
}
impl std::error::Error for PipelineFailure {}

#[derive(Default)]
struct Usage {
    batches: usize,
    bytes: usize,
    background: usize,
    ingress: usize,
    authority: usize,
}
const ADMISSION_INGRESS: u8 = 0;
const ADMISSION_AUTHORITY: u8 = 1;
const ADMISSION_SOURCE: u8 = 2;

struct Permit {
    usage: Arc<Mutex<Usage>>,
    bytes: usize,
    background: bool,
    ingress: bool,
    admission_role: AtomicU8,
}
impl Permit {
    fn park_for_authority(&self) -> Result<()> {
        ensure!(
            self.ingress && !self.background,
            "non-ingress authority permit"
        );
        let mut usage = self
            .usage
            .lock()
            .map_err(|_| anyhow::anyhow!("pipeline admission accounting poisoned"))?;
        ensure!(
            self.admission_role.load(Ordering::Relaxed) == ADMISSION_INGRESS,
            "signature output already parked for authority"
        );
        ensure!(usage.authority == 0, "authority admission slot occupied");
        ensure!(usage.ingress == 1, "signature admission slot not owned");
        // The immutable ingress role still owns every retained byte. Only its
        // scheduling phase changes, under the same mutex as issuance and drop.
        usage.ingress -= 1;
        usage.authority += 1;
        self.admission_role
            .store(ADMISSION_AUTHORITY, Ordering::Relaxed);
        Ok(())
    }

    fn park_for_source(&self) -> Result<()> {
        ensure!(
            self.ingress && !self.background,
            "non-ingress source permit"
        );
        let mut usage = self
            .usage
            .lock()
            .map_err(|_| anyhow::anyhow!("pipeline admission accounting poisoned"))?;
        match self.admission_role.load(Ordering::Relaxed) {
            ADMISSION_INGRESS => {
                ensure!(usage.ingress == 1, "signature admission slot not owned");
                usage.ingress -= 1;
            }
            ADMISSION_AUTHORITY => {
                ensure!(usage.authority == 1, "authority admission slot not owned");
                usage.authority -= 1;
            }
            ADMISSION_SOURCE => return Ok(()),
            _ => unreachable!("private admission role"),
        }
        self.admission_role
            .store(ADMISSION_SOURCE, Ordering::Relaxed);
        Ok(())
    }

    fn resume_authority(&self) -> Result<bool> {
        ensure!(
            self.ingress && !self.background,
            "non-ingress authority resume"
        );
        let mut usage = self
            .usage
            .lock()
            .map_err(|_| anyhow::anyhow!("pipeline admission accounting poisoned"))?;
        ensure!(
            self.admission_role.load(Ordering::Relaxed) == ADMISSION_SOURCE,
            "authority resume requires a parked source"
        );
        if usage.authority != 0 {
            return Ok(false);
        }
        usage.authority += 1;
        self.admission_role
            .store(ADMISSION_AUTHORITY, Ordering::Relaxed);
        Ok(true)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut usage = self.usage.lock().unwrap_or_else(|error| error.into_inner());
        usage.batches -= usize::from(!self.ingress);
        usage.bytes -= self.bytes;
        usage.background -= usize::from(self.background);
        if self.ingress {
            match self.admission_role.load(Ordering::Relaxed) {
                ADMISSION_INGRESS => usage.ingress -= 1,
                ADMISSION_AUTHORITY => usage.authority -= 1,
                ADMISSION_SOURCE => {}
                _ => unreachable!("private admission role"),
            }
        }
    }
}

/// A lost/dropped reply is not cancellation. It also does not prove that no
/// candidate was stored. Query/recover the known candidate explicitly.
pub struct PipelineTicket {
    receiver: mpsc::Receiver<Result<DurableBatch>>,
    permit: Option<Arc<Permit>>,
}
impl PipelineTicket {
    pub fn try_take(&mut self) -> Result<Option<DurableBatch>> {
        ensure!(self.permit.is_some(), "pipeline ticket already consumed");
        match self.receiver.try_recv() {
            Ok(result) => {
                self.permit.take();
                result.map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.permit.take();
                anyhow::bail!(
                    "candidate coordinator disconnected; accepted request outcome unknown"
                )
            }
        }
    }
    /// Explicit blocking startup/test operation, never the control loop.
    pub fn wait(self) -> Result<DurableBatch> {
        self.receiver
            .recv()
            .context("candidate coordinator disconnected; accepted request outcome unknown")?
    }
}

struct Command {
    request: BatchRequest,
    reply: mpsc::Sender<Result<DurableBatch>>,
    permit: Arc<Permit>,
    background: bool,
}

enum DriverMessage {
    #[cfg(feature = "iroh-transport")]
    ScheduleB2(compute::B2Schedule),
    Batch(Command),
    Authenticate(authentication::AuthenticationCommand),
    Bind(authentication::BindCommand),
    Admission(admission::AdmissionCommand),
}

#[derive(Default)]
pub(crate) struct SignatureWork {
    strict_verified: Arc<AtomicU64>,
    reused: AtomicU64,
    uca_batch_calls: AtomicU64,
    application_batch_calls: AtomicU64,
    asset_prepared_at_startup: AtomicBool,
    asset_startup_us: AtomicU64,
}

pub struct CandidatePipeline {
    pub(crate) origin_trust: Option<
        Arc<crate::native_pipeline::business::uca_registration_origin::RegistrationOriginTrust>,
    >,
    config: PipelineConfig,
    pub(crate) business_schedule:
        Option<Arc<super::consensus::business_activation::BusinessSchedule>>,
    pub(super) native_genesis_timestamp_ms: Option<u64>,
    // Installed only for resident reopen. The RPC owner takes this once after
    // the original journal has finished checking the complete local prefix.
    pub(super) startup_projection: Option<Box<Mutex<super::service::rpc::StartupProjection>>>,
    sender: Option<mpsc::SyncSender<DriverMessage>>,
    worker: Option<JoinHandle<Result<()>>>,
    io: Option<Arc<IoService>>,
    queries: Option<IoReadClient>,
    metadata: Option<IoMetadataClient>,
    identity: Arc<()>,
    usage: Arc<Mutex<Usage>>,
    seed: seed::SeedSlot,
    signatures: Arc<SignatureWork>,
}

impl CandidatePipeline {
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn try_parent_capacity(
        &self,
        lane: &super::persistence::io::CapacityLane,
        root: NodeHash,
    ) -> Result<Option<IoTicket<u16>>> {
        self.io
            .as_ref()
            .context("pipeline I/O missing")?
            .try_b2_capacity(lane, root)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn schedule_b2(
        &self,
        runtime: &Arc<novovm_exec::AoemExecFacade>,
        pin: &str,
        depth: u16,
    ) -> mpsc::Receiver<Result<()>> {
        let (reply, receipt) = mpsc::channel();
        if let (Some(sender), Some(worker)) = (&self.sender, &self.worker) {
            let request = compute::B2Schedule {
                runtime: Arc::clone(runtime),
                pin: pin.to_owned(),
                depth,
                reply,
            };
            if sender.try_send(DriverMessage::ScheduleB2(request)).is_ok() {
                worker.thread().unpark();
            }
        }
        receipt
    }

    pub(super) fn genesis_parent_timestamp_ms(&self) -> Option<u64> {
        self.business_schedule
            .as_ref()
            .map(|schedule| schedule.genesis_timestamp_ms)
            .or(self.native_genesis_timestamp_ms)
    }

    /// Process-local observations only, never part of any signed commitment.
    /// Counts successful strict row checks and actual candidate-row reuse.
    pub fn signature_counts(&self) -> (u64, u64) {
        (
            self.signatures.strict_verified.load(Ordering::Relaxed),
            self.signatures.reused.load(Ordering::Relaxed),
        )
    }
    /// Asset business verification calls only, excluding qualification/KAT.
    /// A failed call is counted; this is neither successful rows nor finality.
    pub fn signature_batch_calls(&self) -> u64 {
        self.signatures.uca_batch_calls.load(Ordering::Relaxed)
    }
    /// Application-purpose batches, not published grants or logins.
    pub fn application_signature_batch_calls(&self) -> u64 {
        self.signatures
            .application_batch_calls
            .load(Ordering::Relaxed)
    }
    /// Startup qualification is separate from timed business verification calls.
    pub fn signature_startup(&self) -> (bool, u64) {
        (
            self.signatures
                .asset_prepared_at_startup
                .load(Ordering::Relaxed),
            self.signatures.asset_startup_us.load(Ordering::Relaxed),
        )
    }
    pub fn execution_backend(&self) -> ExecutionBackend {
        self.config.execution_backend
    }

    /// Blocking startup before network activation. Each native session is opened
    /// once inside its dedicated owner. No engine is initialized in try_submit.
    pub fn start(config: PipelineConfig, mode: OpenMode) -> Result<Self> {
        Self::start_inner(config, mode, None)
    }

    /// Verify pinned genesis content on the eventual I/O owner before readiness,
    /// retaining that same open store for all later reads and durable writes.
    pub(crate) fn start_with_initial_state(
        config: PipelineConfig,
        mode: OpenMode,
        initial: StagedStateUpdate,
    ) -> Result<Self> {
        Self::start_inner(config, mode, Some(initial))
    }

    fn start_inner(
        config: PipelineConfig,
        mode: OpenMode,
        initial: Option<StagedStateUpdate>,
    ) -> Result<Self> {
        config.validate()?;
        let (sender, receiver) = mpsc::sync_channel(config.max_batches + 1);
        let (ready, ready_receiver) = mpsc::sync_channel(1);
        let worker_config = config.clone();
        let identity = Arc::new(());
        let worker_identity = identity.clone();
        let seed = Arc::new(Mutex::new(None));
        let worker_seed = seed.clone();
        let signatures = Arc::new(SignatureWork::default());
        let worker_signatures = signatures.clone();
        let control = thread::current();
        let worker = thread::Builder::new()
            .name("novovm-candidate-pipeline".into())
            .spawn(move || {
                driver::start(
                    worker_config,
                    (mode, initial),
                    receiver,
                    ready,
                    worker_identity,
                    worker_signatures,
                    (worker_seed, control),
                )
            })
            .context("start candidate pipeline")?;
        let io = ready_receiver
            .recv()
            .context("candidate pipeline failed during startup")??;
        let queries = io.read_client()?;
        let metadata = io.metadata_client()?;
        Ok(Self {
            config,
            business_schedule: None,
            native_genesis_timestamp_ms: None,
            startup_projection: None,
            origin_trust: None,
            sender: Some(sender),
            worker: Some(worker),
            io: Some(io),
            queries: Some(queries),
            metadata: Some(metadata),
            identity,
            usage: Arc::new(Mutex::new(Usage::default())),
            seed,
            signatures,
        })
    }

    /// Compatibility admission for synchronous callers/tests. Unlike
    /// `try_submit_owned`, this wrapper destroys rejected input on the caller;
    /// do not use it inside a latency-sensitive control loop.
    pub fn try_submit(&self, request: BatchRequest) -> Result<Submission> {
        self.try_submit_owned(request)
            .map_err(|rejected| rejected.error)
    }

    /// Every non-accepted path returns the exact original request, including
    /// invalid domain/limits, closed service, poisoned accounting and a broken
    /// channel. Successful enqueue ALWAYS returns an accepted ticket: a later
    /// coordinator failure has an unknown outcome, never permission to resubmit.
    pub fn try_submit_owned(
        &self,
        request: BatchRequest,
    ) -> std::result::Result<Submission, RejectedSubmission> {
        self.try_submit_with_priority(request, false)
    }

    /// At most one optional background job, reserving one whole ordinary job's
    /// maximum logical content and admission slot. This is scheduling only,
    /// never authority to use a speculative parent or publish its result.
    // Retained and regression-tested for successor integration; the original
    // native tick does not yet activate cross-height speculative scheduling.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn try_submit_background_owned(
        &self,
        request: BatchRequest,
    ) -> std::result::Result<Submission, RejectedSubmission> {
        self.try_submit_with_priority(request, true)
    }

    fn try_submit_with_priority(
        &self,
        mut request: BatchRequest,
        background: bool,
    ) -> std::result::Result<Submission, RejectedSubmission> {
        if let Err(error) = request
            .request
            .raw_transactions
            .ensure_owner(&self.identity)
        {
            return Err(RejectedSubmission { request, error });
        }
        request.request.origin_trust = self.origin_trust.clone();
        let bytes = match request.reservation(&self.config) {
            Ok(bytes) => bytes,
            Err(error) => return Err(RejectedSubmission { request, error }),
        };
        // Check all fallible local service prerequisites BEFORE reserving or
        // enqueueing. The worker cannot be looked up with `?` after try_send.
        let Some(sender) = self.sender.as_ref() else {
            return Err(RejectedSubmission {
                request,
                error: anyhow::anyhow!("pipeline closed"),
            });
        };
        let Some(worker) = self.worker.as_ref() else {
            return Err(RejectedSubmission {
                request,
                error: anyhow::anyhow!("pipeline worker unavailable"),
            });
        };
        let permit = match self.reserve(bytes, background) {
            Ok(Some(permit)) => permit,
            Ok(None) => return Ok(Submission::Backpressured(request)),
            Err(error) => return Err(RejectedSubmission { request, error }),
        };
        let (reply, receiver) = mpsc::channel();
        let command = Command {
            request,
            reply,
            permit: permit.clone(),
            background,
        };
        match sender.try_send(DriverMessage::Batch(command)) {
            Ok(()) => {
                worker.thread().unpark();
                Ok(Submission::Accepted(PipelineTicket {
                    receiver,
                    permit: Some(permit),
                }))
            }
            Err(mpsc::TrySendError::Full(DriverMessage::Batch(command))) => {
                Ok(Submission::Backpressured(command.request))
            }
            Err(mpsc::TrySendError::Disconnected(DriverMessage::Batch(command))) => {
                Err(RejectedSubmission {
                    request: command.request,
                    error: anyhow::anyhow!("pipeline unavailable; request not accepted"),
                })
            }
            Err(_) => unreachable!("typed pipeline command changed while sending"),
        }
    }

    fn reserve(&self, bytes: usize, background: bool) -> Result<Option<Arc<Permit>>> {
        ensure!(
            bytes <= self.config.max_retained_bytes,
            "one batch exceeds pipeline retained-content budget"
        );
        let current_reserve = if background {
            BatchRequest::retained_reservation(
                self.config
                    .authentication
                    .body_bytes
                    .min(self.config.plan.body_bytes),
                &self.config,
            )?
        } else {
            0
        };
        let mut usage = match self.usage.try_lock() {
            Ok(usage) => usage,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => {
                anyhow::bail!("pipeline admission accounting poisoned");
            }
        };
        if usage.batches >= self.config.max_batches
            || bytes > self.config.max_retained_bytes.saturating_sub(usage.bytes)
            || (background
                && (usage.background != 0
                    || usage.batches >= self.config.max_batches.saturating_sub(1)
                    || current_reserve
                        > self
                            .config
                            .max_retained_bytes
                            .saturating_sub(usage.bytes)
                            .saturating_sub(bytes)))
        {
            return Ok(None);
        }
        usage.batches += 1;
        usage.bytes += bytes;
        usage.background += usize::from(background);
        drop(usage);
        Ok(Some(Arc::new(Permit {
            usage: self.usage.clone(),
            bytes,
            background,
            ingress: false,
            admission_role: AtomicU8::new(ADMISSION_INGRESS),
        })))
    }

    pub fn try_read_value(
        &self,
        root: NodeHash,
        key: Vec<u8>,
    ) -> Result<Option<IoTicket<Option<Vec<u8>>>>> {
        self.queries
            .as_ref()
            .context("pipeline I/O closed")?
            .try_read_value(root, key)
    }

    pub(crate) fn capture_budget(&self) -> CaptureBudget {
        self.config.capture
    }

    pub(crate) fn ingress_work_budget(&self, proposal_bytes: usize) -> (usize, usize) {
        let available_workers = std::thread::available_parallelism().map_or(1, |n| n.get());
        let workers = available_workers.min(self.config.workers as usize);
        // Size queued input for the work this node can feed, within its
        // existing retained-content budget. This does not reserve execution.
        let bytes = proposal_bytes
            .saturating_mul(workers)
            .saturating_mul(self.config.max_batches)
            .min(self.config.max_retained_bytes);
        (workers, bytes)
    }

    /// Read-only frontier capture uses the same immutable-tree I/O owner and
    /// bounded query lane, without reserving candidate publication permits.
    pub(crate) fn try_read_state_nodes(
        &self,
        hashes: Vec<NodeHash>,
    ) -> Result<Option<IoTicket<crate::native_pipeline::persistence::io::NodeReadReply>>> {
        self.queries
            .as_ref()
            .context("pipeline I/O closed")?
            .try_read_nodes(hashes)
    }

    pub(crate) fn try_read_consensus_metadata(
        &self,
        keys: Vec<MetaKey>,
    ) -> Result<Option<IoTicket<MetadataSnapshot>>> {
        self.metadata
            .as_ref()
            .context("pipeline metadata closed")?
            .try_read(keys)
    }

    /// Only a local journal locator (or the validated decision outbox's
    /// chain record) supplies this digest. Callers must still bind the block
    /// statement, parent and active schedule before using a recovered body.
    pub(crate) fn try_recover_journal_candidate(
        &self,
        candidate: NodeHash,
        document_digest: NodeHash,
        height: u64,
    ) -> Result<Option<IoTicket<Option<crate::native_pipeline::persistence::StoredCandidate>>>>
    {
        #[cfg(feature = "iroh-transport")]
        if self
            .business_schedule
            .as_ref()
            .and_then(|s| s.genesis_payment_at(height))
            .is_some()
        {
            return self
                .metadata
                .as_ref()
                .context("pipeline metadata closed")?
                .try_recover(
                    candidate,
                    super::persistence::io::RecoveryProfile::Journal { document_digest },
                );
        }
        #[cfg(not(feature = "iroh-transport"))]
        let _ = (height, document_digest);
        self.try_recover_consensus_candidate(candidate)
    }

    pub(crate) fn try_recover_consensus_candidate(
        &self,
        candidate: NodeHash,
    ) -> Result<Option<IoTicket<Option<crate::native_pipeline::persistence::StoredCandidate>>>>
    {
        self.metadata
            .as_ref()
            .context("pipeline metadata closed")?
            .try_recover(
                candidate,
                super::persistence::io::RecoveryProfile::Consensus,
            )
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn try_recover_finalized_private_payment(
        &self,
        header: &super::consensus::statement::finalized_header::VerifiedHeader,
    ) -> Result<Option<IoTicket<Option<crate::native_pipeline::persistence::StoredCandidate>>>>
    {
        ensure!(
            super::business::nov_privacy::note_state::is_payment_profile(
                header.execution_context()
            ),
            "private archive recovery requires a certified private payment"
        );
        self.metadata
            .as_ref()
            .context("pipeline metadata closed")?
            .try_recover(
                header.candidate_id(),
                super::persistence::io::RecoveryProfile::PrivatePayment,
            )
    }

    pub(crate) fn storage_domain(&self) -> crate::native_pipeline::persistence::StorageDomain {
        self.config.store.domain
    }

    pub(crate) fn owner_identity(&self) -> Arc<()> {
        self.identity.clone()
    }

    pub(crate) fn try_apply_consensus_metadata(
        &self,
        transition: MetaTransition,
    ) -> Result<Option<IoTicket<MetaOutcome>>> {
        self.metadata
            .as_ref()
            .context("pipeline metadata closed")?
            .try_apply(transition)
    }

    /// Administrative drain, not a network tick. A caller abandoning tickets
    /// does not abandon accepted work. Drop itself only disconnects/wakes.
    pub fn shutdown(mut self) -> Result<()> {
        self.sender.take();
        self.queries.take();
        self.metadata.take();
        let worker = self.worker.take().context("pipeline already shut down")?;
        worker.thread().unpark();
        let result = worker
            .join()
            .map_err(|_| anyhow::anyhow!("candidate coordinator panicked; outcome unknown"))?;
        let io = self.io.take().context("pipeline I/O missing")?;
        Arc::try_unwrap(io)
            .map_err(|_| anyhow::anyhow!("pipeline retained an I/O client after drain"))?
            .shutdown()?;
        result
    }
}

impl Drop for CandidatePipeline {
    fn drop(&mut self) {
        self.sender.take();
        self.queries.take();
        self.metadata.take();
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
}

#[cfg(test)]
mod application_input_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod uca_input_tests;
