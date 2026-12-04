//! Non-voting replay of the original finalized prefix.
use super::*;
use crate::native_pipeline::{
    business::{
        native_business::PrivatePaymentVerification, nov_privacy::note_state::is_payment_profile,
    },
    consensus::{
        business_activation::{BusinessSchedule, PrivateNovPaymentActivationProfileV1},
        proposal_time,
        statement::finalized_header::VerifiedHeader,
        transport,
    },
    execution::plan::BatchContext,
    persistence::OpenMode,
    pipeline::{BatchRequest, CandidatePipeline, Submission},
    service::{
        config::{self, ResidentConfig},
        native_business_template, native_decode_limits, native_genesis_anchor, pipeline_config,
        registration_origin_trust, AoemConsensusCrypto,
    },
};
use novovm_protocol::native_query::QueryError;

pub(super) struct ExecutionFollower {
    pipeline: Arc<CandidatePipeline>,
    policy: crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy,
    limits: transport::DecodeLimits,
    template: BatchContext,
    schedule: Option<BusinessSchedule>,
    private_payment_profile: Option<PrivateNovPaymentActivationProfileV1>,
    runtime: Arc<novovm_exec::AoemExecFacade>,
    library_sha256: String,
    timestamp: u64,
    cache_root: PathBuf,
    pub(super) tip: ParentPoint,
}

impl ExecutionFollower {
    pub(super) fn open(
        config_path: &Path,
        profile_path: &Path,
        profile: &Profile,
        chain: &VerifiedHeaders,
        domain: &MessageDomain,
        anchor: ParentPoint,
    ) -> Result<Self> {
        let mut config = ResidentConfig::read_config(config_path)?;
        ensure!(
            config.profile == config::ORIGINAL_PROFILE && anchor.height == 0,
            "full execution requires the original genesis configuration and a genesis trust anchor"
        );
        let initialization = config
            .uca_initialization
            .as_ref()
            .context("original UCA genesis initialization is required")?;
        config.library = profile_base(profile_path)?
            .join(&profile.library)
            .canonicalize()?;
        config.database = chain.root.join("executed-candidates");
        config.workers = u32::try_from(std::thread::available_parallelism()?.get())?;
        let (runtime, _) = novovm_relay::transport_identity::load_qualified_facade_and_verifier(
            &config.library,
            &profile.library_sha256,
        )?;
        let initial = initialization
            .verify(&config.genesis, &runtime)?
            .into_state();
        let template = native_business_template(&config, initial.root())?;
        let (validators, _) = config.genesis.validated_allocations()?;
        let validators = Arc::new(
            (*validators)
                .clone()
                .with_verifier(Arc::new(AoemConsensusCrypto::new(&runtime)?)),
        );
        let (genesis, original_anchor) =
            native_genesis_anchor(&template, config.genesis.validator_epoch, &validators);
        ensure!(
            original_anchor == anchor
                && genesis.chain_id == domain.chain_id
                && genesis.genesis_config_commitment == domain.genesis
                && genesis.protocol_commitment == domain.protocol
                && validators.hash() == domain.validators.hash(),
            "execution genesis differs from the installed original chain"
        );
        let mode = if config.database.try_exists()? {
            OpenMode::Existing
        } else {
            OpenMode::CreateNew
        };
        let schedule = config
            .business_activation
            .as_ref()
            .map(|activation| {
                BusinessSchedule::verify_for_execution_follower(
                    activation,
                    &template,
                    &config.genesis.policy,
                    &validators,
                )
            })
            .transpose()?;
        let private_payment_profile = config
            .business_activation
            .as_ref()
            .and_then(|activation| activation.private_payment_profile.clone());
        let cache_root = chain.root.join("state-nodes");
        let cache = StateCache::open(cache_root.clone())?;
        for (hash, bytes) in initial.nodes() {
            cache.store_executed_node(hash, bytes)?;
        }
        let mut pipeline =
            CandidatePipeline::start_with_initial_state(pipeline_config(&config), mode, initial)?;
        pipeline.origin_trust = registration_origin_trust(&config, &template, &validators);
        Ok(Self {
            pipeline: Arc::new(pipeline),
            policy: config.genesis.policy,
            limits: native_decode_limits(config.batch_size, true),
            template,
            schedule,
            private_payment_profile,
            runtime: Arc::new(runtime),
            library_sha256: profile.library_sha256.to_ascii_lowercase(),
            timestamp: config.genesis.timestamp_unix_ms,
            cache_root,
            tip: anchor,
        })
    }

    /// Return a completion only if local execution or durable readback exactly
    /// reproduces the next certified statement. Header sync can remain ahead.
    pub(super) async fn next(
        &mut self,
        chain: &VerifiedHeaders,
        session: &mut QuerySession<'_>,
    ) -> Result<Option<(ParentPoint, bool)>> {
        if self.tip == chain.tip {
            return Ok(None);
        }
        let height = self
            .tip
            .height
            .checked_add(1)
            .context("execution height exhausted")?;
        ensure!(
            height <= chain.tip.height,
            "execution head is ahead of finality"
        );
        let path = chain.root.join(format!("{height:020}.proof"));
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take((finalized_header::MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        let header = chain.verifier.verify_header(&bytes, &self.tip)?;
        let context = header.execution_context();
        ensure!(
            proposal_time::follows_parent(context, Some(self.timestamp)),
            "certified execution timestamp conflicts with its parent"
        );
        ensure!(
            self.schedule.as_ref().map_or_else(
                || context.business_program == self.template.business_program
                    && context.semantic_version == self.template.semantic_version
                    && context.effect_contract == self.template.effect_contract
                    && context.receipt_codec == self.template.receipt_codec,
                |schedule| schedule.matches(context, header.consensus_context(), self.tip),
            ),
            "certified block has no matching original business activation"
        );
        let timestamp = context.timestamp_unix_ms;
        let point = header.point();
        let private_payment = is_payment_profile(context);
        let (header, stored) = {
            let pipeline = self.pipeline.clone();
            tokio::task::spawn_blocking(move || {
                let ticket = if private_payment {
                    pipeline.try_recover_finalized_private_payment(&header)?
                } else {
                    pipeline.try_recover_consensus_candidate(header.candidate_id())?
                };
                let stored = ticket.context("execution archive reader is busy")?.wait()?;
                Ok::<_, anyhow::Error>((header, stored))
            })
            .await??
        };
        let recovered = stored.is_some();
        let cache_root = self.cache_root.clone();
        if let Some(stored) = stored {
            header.check_recovered_candidate(&stored)?;
            tokio::task::spawn_blocking(move || -> Result<()> {
                let cache = StateCache::open(cache_root)?;
                for (hash, bytes) in stored.nodes() {
                    cache.store_executed_node(hash, bytes)?;
                }
                Ok(())
            })
            .await??;
        } else {
            let (limits, verification) = if private_payment {
                let profile = self
                    .private_payment_profile
                    .as_ref()
                    .context("certified private payment has no approved replay profile")?;
                let rules = profile
                    .payment_rules(&self.policy)?
                    .bind_execution(*header.execution_context())?;
                (
                    finalized_header::private_payment_body_limits(),
                    Some(PrivatePaymentVerification {
                        rules,
                        facade: self.runtime.clone(),
                        library_sha256: self.library_sha256.clone(),
                    }),
                )
            } else {
                (self.limits, None)
            };
            let body = fetch_body(session, height, limits.message_bytes).await?;
            let pipeline = self.pipeline.clone();
            let policy = self.policy.clone();
            tokio::task::spawn_blocking(move || {
                let request = match verification {
                    Some(verification) => {
                        let rows = finalized_header::decode_private_payment_body(&header, &body)?;
                        BatchRequest::from_certified_private_payment(
                            rows,
                            policy,
                            verification,
                            header,
                        )?
                    }
                    None => ordinary_replay_request(header, &body, limits, &policy)?,
                };
                execute_request(&pipeline, request, cache_root)
            })
            .await??;
        }
        self.tip = point;
        self.timestamp = timestamp;
        Ok(Some((point, recovered)))
    }
}

async fn fetch_body(
    session: &mut QuerySession<'_>,
    height: u64,
    maximum: usize,
) -> Result<Vec<u8>> {
    let mut deadline = query_deadline();
    let mut download = Download::body(height, maximum);
    loop {
        let answer = session.query_until(download.selector()?, deadline).await?;
        if matches!(answer, Answer::Error(QueryError::Busy)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        } else {
            deadline = query_deadline();
        }
        if let Some(bytes) = download.accept(answer)? {
            return Ok(bytes);
        }
    }
}

fn ordinary_replay_request(
    header: VerifiedHeader,
    bytes: &[u8],
    limits: transport::DecodeLimits,
    policy: &crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy,
) -> Result<BatchRequest> {
    let message = transport::decode(bytes, limits)?;
    let (context, count) = match &message {
        transport::Message::Body {
            context,
            raw_transactions,
        } => (context, raw_transactions.len()),
        transport::Message::ApflBody { context, batch } => (context, batch.len()),
        transport::Message::AssetBody { context, batch } => (context, batch.len()),
        _ => anyhow::bail!("finalized archive does not contain a block body"),
    };
    ensure!(
        context == header.execution_context()
            && u64::try_from(count)? == header.transaction_count(),
        "downloaded body context or transaction count differs from the certified block"
    );
    transport::candidate_request(&message, policy)?.require_certified_replay(header)
}

fn execute_request(
    pipeline: &CandidatePipeline,
    request: BatchRequest,
    cache_root: PathBuf,
) -> Result<()> {
    let Submission::Accepted(ticket) = pipeline.try_submit(request)? else {
        anyhow::bail!("local execution owner is busy");
    };
    let executed = ticket.wait()?;
    let cache = StateCache::open(cache_root)?;
    for (hash, bytes) in executed.candidate().packet().state_node_records() {
        cache.store_executed_node(hash, bytes)?;
    }
    Ok(())
}
