//! Private wallet lookup against the installed, independently verified cache.
//! The account address is not sent to the synchronization peer.
use super::{
    bind_carrier, cached_header_paths, checkpoint_root, checkpoint_root_in, collect, fingerprint,
    installed_chain_profile, installed_state_base, local_identity, minimum_checkpoint,
    order_installed_candidates, profile_base, read_installed_profile, read_route, read_seeds,
    read_snapshot::{plain_directory, read_cache_file, SnapshotNodes},
    state_tip_readiness, validate_parent, verify_cached_header, verify_through_minimum, wall_ms,
    Download, FinalityVerifier, MessageDomain, MinimumFinalizedCheckpoint, ParentPoint, Profile,
};
pub use crate::native_pipeline::business::nov_privacy::note_state::PrivateNovSpendPaths as CertifiedNovSpendPaths;
use crate::native_pipeline::{
    business::{
        direct_nov_fee::DirectNovFeePolicy,
        native_business::PrivatePaymentVerification,
        nov_privacy::note_state::{
            check_private_nov_parent, is_payment_profile, read_private_nov_input_paths,
            read_private_nov_spend_proof_paths, PrivateNovPaymentRules,
        },
        quoted_transfer::Account,
        uca_spend_state::read_account_authority_with,
    },
    consensus::{
        business_activation::{
            private_payment_business_rules, rules as committed_business_rules,
            BusinessActivationConfig, PaymentAuthority, B2_CAPACITY_VERSION,
        },
        proposal_time,
        statement::finalized_header,
        transport,
    },
    execution::plan::BatchContext,
    persistence::{DetachedCandidateArchive, PacketBudget, StorageDomain},
    pipeline::{BatchRequest, CandidatePipeline, DurableBatch, Submission},
    service::rpc::hex,
    state::{
        frontier::CaptureBudget,
        tree::{read_state_value, StateMembershipBranchV1},
    },
};
use anyhow::{ensure, Context, Result};
use novovm_consensus::round_bft::wire::activation::{
    ActivationApproval, BusinessActivation, BusinessRules,
};
use novovm_exec::nov_payment_proof::NovPaymentProofSession;
use novovm_protocol::{
    native_query::AccountId,
    private_nov::{PrivateNovNoteWitnessV1, PrivateNovPublicInputsV1},
    uca_spend::AssetSpendIntentV3,
};
use novovm_relay::transport_identity::load_qualified_facade_and_verifier;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// Verify the private payment archive for one finalized height. Read the local
/// header cache and explicitly selected detached database without opening a
/// voting store or publishing a head.
pub fn verify_installed_private_payment_archive(
    profile_path: &Path,
    profile_sha256: &str,
    archive_path: &Path,
    height: u64,
    rules: &PrivateNovPaymentRules<'_>,
    packet_budget: PacketBudget,
    capture_budget: CaptureBudget,
) -> Result<serde_json::Value> {
    let CertifiedPrivatePaymentHeader {
        store_domain,
        cache,
        facade,
        header,
        ..
    } = certified_private_payment_header(profile_path, profile_sha256, height, rules)?;
    let store = DetachedCandidateArchive::open(archive_path, store_domain)?;
    let candidate = store
        .read_private_payment(header.candidate_id(), packet_budget)?
        .context("certified private payment candidate is missing from the archive")?;
    candidate.bind_certified_header(&header)?;
    let nodes = SnapshotNodes::proof_source(cache.join("state-nodes"))?;
    candidate.verify_replay(
        &nodes,
        &mut NovPaymentProofSession::new(&facade)?,
        rules,
        packet_budget,
        capture_budget,
    )?;
    candidate.verify_persisted_writes(&store, packet_budget)?;
    Ok(private_payment_evidence(store_domain.chain_id, &header))
}

/// Replay ordered private payment rows through the bounded native execution
/// pipeline. Its store must already contain the authenticated parent.
pub fn replay_installed_private_payment_body(
    profile_path: &Path,
    profile_sha256: &str,
    height: u64,
    transactions: Vec<Vec<u8>>,
    pipeline: &CandidatePipeline,
    policy: &DirectNovFeePolicy,
    rules: &PrivateNovPaymentRules<'_>,
) -> Result<serde_json::Value> {
    let certified = certified_private_payment_header(profile_path, profile_sha256, height, rules)?;
    apply_certified_private_payment(certified, transactions, pipeline, policy, rules)
}

/// Discover authenticated archive peers, download a certified private body and
/// replay it through the local pipeline. No wallet credential or witness is sent.
pub fn replay_discovered_private_payment_body(
    profile_path: &Path,
    profile_sha256: &str,
    height: u64,
    pipeline: &CandidatePipeline,
    policy: &DirectNovFeePolicy,
    rules: &PrivateNovPaymentRules<'_>,
) -> Result<serde_json::Value> {
    let certified = certified_private_payment_header(profile_path, profile_sha256, height, rules)?;
    let base = profile_base(profile_path)?;
    let (transactions, serving) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(read_route::boxed_read(|| {
            fetch_private_payment_body(base, &certified)
        }))?;
    let mut report =
        apply_certified_private_payment(certified, transactions, pipeline, policy, rules)?;
    report["serving_transport_sha256"] = serving.into();
    Ok(report)
}

async fn fetch_private_payment_body(
    base: &Path,
    certified: &CertifiedPrivatePaymentHeader,
) -> Result<(Vec<Vec<u8>>, String)> {
    let profile = &certified.profile;
    let identity = local_identity(&installed_state_base()?, base, profile)?;
    let carrier = profile.carrier_config()?;
    let owner = read_route::boxed_read(|| bind_carrier(carrier)).await?;
    let outcome = read_route::boxed_read(|| async {
        let discovered =
            collect(&owner, identity.clone(), profile, read_seeds(base, profile)).await?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let height = certified.header.point().height;
        let maximum = finalized_header::private_payment_body_limits().message_bytes;
        let mut last_error = None;
        for peer in order_installed_candidates(discovered.records.into_values(), profile) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let result = read_route::boxed_read(|| {
                read_route::query_archive(
                    &owner,
                    &peer,
                    identity.clone(),
                    certified.query_domain.clone(),
                    profile,
                    Duration::from_secs(10).min(remaining),
                    async move |session| session.fetch(Download::body(height, maximum)).await,
                )
            })
            .await
            .and_then(|bytes| {
                finalized_header::decode_private_payment_body(&certified.header, &bytes)
            });
            match result {
                Ok(transactions) => return Ok((transactions, fingerprint(&peer.relay_public_key))),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error
            .unwrap_or_else(|| anyhow::anyhow!("no authenticated private NOV body source")))
    })
    .await;
    let closed = read_route::boxed_read(|| owner.close()).await;
    let value = outcome?;
    closed?;
    Ok(value)
}

fn apply_certified_private_payment(
    certified: CertifiedPrivatePaymentHeader,
    transactions: Vec<Vec<u8>>,
    pipeline: &CandidatePipeline,
    policy: &DirectNovFeePolicy,
    rules: &PrivateNovPaymentRules<'_>,
) -> Result<serde_json::Value> {
    let CertifiedPrivatePaymentHeader {
        store_domain,
        facade,
        header,
        profile,
        ..
    } = certified;
    let evidence = private_payment_evidence(store_domain.chain_id, &header);
    let verification = PrivatePaymentVerification {
        rules: rules.bind_certified_replay(*header.execution_context())?,
        facade: Arc::new(facade),
        library_sha256: profile.library_sha256.to_ascii_lowercase(),
    };
    let request = BatchRequest::from_certified_private_payment(
        transactions,
        policy.clone(),
        verification,
        header,
    )?;
    let Submission::Accepted(ticket) = pipeline.try_submit(request)? else {
        anyhow::bail!("private NOV execution pipeline is busy");
    };
    ticket.wait()?;
    Ok(evidence)
}

struct CertifiedPrivatePaymentHeader {
    store_domain: StorageDomain,
    cache: PathBuf,
    facade: novovm_exec::AoemExecFacade,
    header: finalized_header::VerifiedHeader,
    profile: Profile,
    query_domain: MessageDomain,
}

fn certified_private_payment_header(
    profile_path: &Path,
    profile_sha256: &str,
    height: u64,
    rules: &PrivateNovPaymentRules<'_>,
) -> Result<CertifiedPrivatePaymentHeader> {
    let (profile, domain, anchor) = installed_chain_profile(profile_path, Some(profile_sha256))?;
    ensure!(
        height > anchor.height,
        "private payment height precedes cached successors"
    );
    let minimum = minimum_checkpoint(&profile);
    let cache = checkpoint_root(&profile, anchor)?;
    let history = cached_header_paths(&cache)?;
    let library = profile_base(profile_path)?
        .join(&profile.library)
        .canonicalize()?;
    let (facade, signatures) =
        load_qualified_facade_and_verifier(&library, &profile.library_sha256)?;
    let verifier = FinalityVerifier::new(&domain, signatures);
    let mut parent = anchor;
    for (&number, path) in history.range(..height) {
        parent = verify_cached_header(&verifier, parent, number, path, minimum)?;
    }
    ensure!(
        parent.height.checked_add(1) == Some(height),
        "private payment parent is not synchronized"
    );
    let path = history
        .get(&height)
        .context("private payment header is not synchronized")?;
    let header = verifier.verify_header(
        &read_cache_file(path, finalized_header::MAX_BYTES)?,
        &parent,
    )?;
    let point = header.point();
    if let Some(pin) = minimum {
        pin.check(point)?;
    }
    verify_through_minimum(
        &verifier,
        &history,
        point,
        minimum,
        "private NOV payment evidence",
    )?;
    ensure!(
        is_payment_profile(header.execution_context())
            && committed_business_rules(header.execution_context())
                == private_payment_business_rules(rules, domain.protocol),
        "certified block does not use these private NOV payment rules"
    );

    Ok(CertifiedPrivatePaymentHeader {
        store_domain: StorageDomain {
            chain_id: domain.chain_id,
            genesis_config_commitment: domain.genesis,
            protocol_commitment: domain.protocol,
        },
        cache,
        facade,
        header,
        profile,
        query_domain: domain,
    })
}

fn private_payment_evidence(
    chain_id: u64,
    header: &finalized_header::VerifiedHeader,
) -> serde_json::Value {
    let point = header.point();
    serde_json::json!({
        "kind": "certified_private_nov_execution",
        "chain_id": chain_id,
        "height": point.height,
        "block_hash": hex(&point.block_hash),
        "state_root": hex(&point.state_root),
        "receipt_batch_commitment": hex(&point.receipt_batch_commitment),
        "candidate_id": hex(&header.candidate_id()),
        "transaction_count": header.transaction_count(),
        "spent_markers_and_outputs_verified": true,
    })
}

/// Prepared proposal material and the native pipeline's atomic completion.
pub struct PreparedPrivatePaymentProposal {
    pub body_id: [u8; 32],
    pub body: Vec<u8>,
    pub completion: DurableBatch,
}

fn private_payment_proposal_context(
    parent: ParentPoint,
    executed: BatchContext,
    next: BusinessRules,
) -> Result<BatchContext> {
    let height = parent
        .height
        .checked_add(1)
        .context("private NOV proposal height exhausted")?;
    let timestamp_unix_ms = proposal_time::proposer_timestamp(executed.timestamp_unix_ms)
        .context("local UTC cannot propose after the certified private NOV parent")?;
    Ok(BatchContext {
        business_program: next.program,
        semantic_version: next.semantic_version,
        effect_contract: next.effects,
        receipt_codec: next.receipts,
        parent_block_hash: parent.block_hash,
        parent_height: parent.height,
        parent_state_root: parent.state_root,
        parent_receipt_root: parent.receipt_batch_commitment,
        parent_state_version: parent.state_version,
        height,
        slot: height,
        timestamp_unix_ms,
        ..executed
    })
}

mod payment_archive;
mod uca32_pins;

// Retain just the last certified step and the first adaptive payment step.
// Both the resident and historical paths require a verified QC and checkpoint.
#[derive(Clone)]
struct CertifiedStep {
    parent: ParentPoint,
    previous: Option<BusinessRules>,
    header: Arc<finalized_header::VerifiedHeader>,
}

/// A retained read-only state client. Candidate writes require an explicitly
/// supplied native execution pipeline.
pub struct InstalledNovRecipientState {
    headers: PathBuf,
    nodes: SnapshotNodes,
    branch_index: crate::native_pipeline::state::tree::capacity::BranchIndex,
    verifier: FinalityVerifier,
    minimum: Option<MinimumFinalizedCheckpoint>,
    chain_id: u64,
    genesis: [u8; 32],
    protocol_commitment: [u8; 32],
    runtime: Arc<novovm_exec::AoemExecFacade>,
    library_sha256: String,
    anchor: ParentPoint,
    tip: ParentPoint,
    latest: Option<CertifiedStep>,
    first_adaptive: Option<CertifiedStep>,
    approved_payment_activation: Option<(
        ParentPoint,
        BusinessActivation,
        Vec<ActivationApproval>,
        Option<crate::native_pipeline::consensus::business_activation::DirectorRelease>,
    )>,
}

/// The controller authorization as it appears at the certified cache head.
/// Newer headers not yet observed by the follower are outside this read's scope.
pub struct CertifiedNovRecipientAuthority {
    pub block_hash: [u8; 32],
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub account: AccountId,
    pub height: u64,
    pub state_root: [u8; 32],
    pub active: bool,
    pub authorization_epoch: u64,
    pub management_key_ref: [u8; 32],
}

impl InstalledNovRecipientState {
    pub fn open(profile_path: &Path, profile_sha256: &str, state_dir: &Path) -> Result<Self> {
        let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
        let (domain, anchor) = profile.verification_domain()?;
        validate_parent(&anchor)?;
        let headers = checkpoint_root_in(state_dir, &profile, anchor)?;
        ensure!(
            plain_directory(state_dir)
                && headers.strip_prefix(state_dir).is_ok()
                && headers
                    .ancestors()
                    .take_while(|path| *path != state_dir)
                    .all(plain_directory),
            "NOV recipient cache must use existing unlinked directories"
        );
        let headers = headers.canonicalize()?;
        ensure!(
            headers.starts_with(state_dir.canonicalize()?),
            "NOV recipient cache resolved outside the installed state directory"
        );
        let nodes = SnapshotNodes::proof_source(headers.join("state-nodes"))?;
        let library = profile_base(profile_path)?.join(&profile.library);
        let (runtime, transport_verifier) =
            load_qualified_facade_and_verifier(&library, &profile.library_sha256)?;
        let verifier = FinalityVerifier::new(&domain, transport_verifier);
        let mut session = Self {
            headers,
            nodes,
            branch_index: Default::default(),
            verifier,
            minimum: minimum_checkpoint(&profile),
            chain_id: domain.chain_id,
            genesis: domain.genesis,
            protocol_commitment: domain.protocol,
            runtime: Arc::new(runtime),
            library_sha256: profile.library_sha256.to_ascii_lowercase(),
            anchor,
            tip: anchor,
            latest: None,
            first_adaptive: None,
            approved_payment_activation: None,
        };
        // Check the complete local chain on startup, including gaps. Later
        // lookups read only newly published successors and the target leaf path.
        for (height, path) in cached_header_paths(&session.headers)? {
            let bytes = read_cache_file(&path, finalized_header::MAX_BYTES)?;
            session.accept_header(height, &bytes)?;
        }
        ensure!(
            session.tip.height > anchor.height,
            "NOV recipient lookup needs a finalized successor"
        );
        Ok(session)
    }

    fn accept_header(&mut self, height: u64, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.tip.height.checked_add(1) == Some(height),
            "NOV recipient header has a height gap"
        );
        let header = self.verifier.verify_header(bytes, &self.tip)?;
        let tip = header.point();
        if let Some(minimum) = self.minimum {
            minimum.check(tip)?;
        }
        let step = CertifiedStep {
            parent: self.tip,
            previous: self.tip_execution().as_ref().map(committed_business_rules),
            header: Arc::new(header),
        };
        let context = step.header.execution_context();
        if self.first_adaptive.is_none()
            && is_payment_profile(context)
            && context.semantic_version == B2_CAPACITY_VERSION
        {
            self.first_adaptive = Some(step.clone());
        }
        self.latest = Some(step);
        self.tip = tip;
        Ok(())
    }

    fn tip_execution(&self) -> Option<BatchContext> {
        self.latest
            .as_ref()
            .map(|step| *step.header.execution_context())
    }

    fn refresh(&mut self) -> Result<()> {
        // A resident reader must never fall back to a lower root if its
        // synchronized cache was replaced while it was open.
        ensure!(
            self.headers
                .join(format!("{:020}.proof", self.tip.height))
                .is_file(),
            "NOV recipient header cache changed"
        );
        loop {
            let height = self
                .tip
                .height
                .checked_add(1)
                .context("finalized height exhausted")?;
            let path = self.headers.join(format!("{height:020}.proof"));
            let bytes = match read_cache_file(&path, finalized_header::MAX_BYTES) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            self.accept_header(height, &bytes)?;
        }
    }

    /// Use only the installed verified cache. The selected note paths do not
    /// go to a synchronization or query peer.
    pub fn read_private_spend_inputs(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        consumed: &[PrivateNovNoteWitnessV1<'_>],
    ) -> Result<Vec<Vec<StateMembershipBranchV1>>> {
        self.refresh_private_spend_anchor(public)?;
        check_private_nov_parent(&self.nodes, self.tip.state_root, public)?;
        read_private_nov_input_paths(&self.nodes, public, consumed)
    }

    /// Read-only readiness check. It cannot authorize a spend or substitute
    /// for validating the activation certificate at this same parent.
    pub fn b2_parent_capacity(&mut self) -> Result<(ParentPoint, u16)> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        let depth = self.branch_index.capacity(
            &self.nodes,
            self.tip.state_root,
            PacketBudget::default().max_bytes,
        )?;
        Ok((self.tip, depth))
    }

    /// Open an independent session on the exact runtime already authenticated
    /// by this installed profile. The caller must still check prover capability
    /// and bind the certified parent before creating a proof.
    pub fn b2_proof_session(&self) -> Result<NovPaymentProofSession> {
        NovPaymentProofSession::require_adaptive_runtime(&self.runtime)?;
        NovPaymentProofSession::new(&self.runtime)
    }

    /// Authenticate the suite, then select the common capacity from the
    /// exact certified parent before inspecting any individual note or key.
    pub fn verified_b2_rules<'a>(
        &mut self,
        genesis: &crate::native_pipeline::consensus::business_activation::GenesisB2,
        certificate: &'a crate::native_pipeline::consensus::business_activation::BusinessActivationConfig,
    ) -> Result<PrivateNovPaymentRules<'a>> {
        self.verified_upgrade_rules(genesis, certificate, true)
    }

    /// Legacy fixed-profile reads cannot authorize an adaptive certificate.
    pub fn verified_path8_rules<'a>(
        &mut self,
        genesis: &crate::native_pipeline::consensus::business_activation::GenesisB2,
        certificate: &'a crate::native_pipeline::consensus::business_activation::BusinessActivationConfig,
    ) -> Result<PrivateNovPaymentRules<'a>> {
        self.verified_upgrade_rules(genesis, certificate, false)
    }

    fn verified_upgrade_rules<'a>(
        &mut self,
        genesis: &crate::native_pipeline::consensus::business_activation::GenesisB2,
        certificate: &'a crate::native_pipeline::consensus::business_activation::BusinessActivationConfig,
        adaptive: bool,
    ) -> Result<PrivateNovPaymentRules<'a>> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        ensure!(
            self.chain_id == genesis.chain
                && self.genesis == genesis.domain
                && self.protocol_commitment == genesis.protocol,
            "wallet domain differs from V17 manifest"
        );
        let rules = genesis.validate_payment_upgrade(certificate, adaptive)?;
        ensure!(
            adaptive || self.tip.height >= certificate.activation.context.height,
            "legacy fixed B2 profiles are restricted to finalized history"
        );
        self.verify_private_payment_activation(&rules, certificate)?;
        if adaptive {
            NovPaymentProofSession::require_adaptive_runtime(&self.runtime)?;
        }
        self.payment_rules_at(&rules, self.tip.state_root, PacketBudget::default())
    }

    fn payment_rules_at<'a>(
        &mut self,
        rules: &PrivateNovPaymentRules<'a>,
        root: [u8; 32],
        budget: PacketBudget,
    ) -> Result<PrivateNovPaymentRules<'a>> {
        rules.for_parent(&mut self.branch_index, &self.nodes, root, budget.max_bytes)
    }

    /// Return the complete certified parent for routing this exact spend.
    /// Never fill missing parent fields from a peer's status response.
    pub fn verified_payment_parent(
        &mut self,
        public: &PrivateNovPublicInputsV1,
    ) -> Result<ParentPoint> {
        self.refresh_private_spend_anchor(public)?;
        Ok(self.tip)
    }

    fn refresh_private_spend_anchor(&mut self, public: &PrivateNovPublicInputsV1) -> Result<()> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        ensure!(
            public.chain_id == self.chain_id
                && public.genesis == self.genesis
                && public.anchor_height == self.tip.height
                && public.anchor_block_hash == self.tip.block_hash
                && public.anchor_state_root == self.tip.state_root,
            "private NOV anchor does not match the latest verified local head"
        );
        Ok(())
    }

    /// Authenticate the payment program at the current wallet anchor before
    /// reading any secret note paths for the proof.
    pub fn read_private_spend_proof_paths(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        intent: &AssetSpendIntentV3,
        consumed: &[PrivateNovNoteWitnessV1<'_>],
        rules: &PrivateNovPaymentRules<'_>,
        activation: &dyn PaymentAuthority,
    ) -> Result<CertifiedNovSpendPaths> {
        self.verify_private_spend_profile(public, rules, activation)?;
        let (geometry, _) = rules.wallet_parameters(public)?;
        read_private_nov_spend_proof_paths(&self.nodes, public, intent, consumed, geometry)
    }

    /// Only authenticated absence permits a fresh grant. A failed lookup
    /// (including missing snapshot nodes) is never an absence proof.
    pub fn require_new_b2_grant(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        intent: &AssetSpendIntentV3,
        note: &[u8; 32],
        one_time: &[u8; 32],
        salt: &[u8; 32],
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    ) -> Result<()> {
        self.verify_b2_grant_profile(public, intent, profile)?;
        crate::native_pipeline::business::nov_privacy::note_state::require_new_b2_grant(
            &self.nodes,
            public.anchor_state_root,
            intent,
            note,
            one_time,
            salt,
        )
    }

    pub fn read_b2_grant_path(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        intent: &AssetSpendIntentV3,
        note: &[u8; 32],
        one_time: &[u8; 32],
        salt: &[u8; 32],
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    ) -> Result<Vec<Option<novovm_exec::nov_payment_proof::NovWalletPathBranch>>> {
        self.verify_b2_grant_profile(public, intent, profile)?;
        crate::native_pipeline::business::nov_privacy::note_state::read_b2_grant(
            &self.nodes,
            public.anchor_state_root,
            intent,
            note,
            one_time,
            salt,
            profile.0.wallet_parameters(public)?.0.input_path_depths[0],
        )
    }

    fn verify_b2_grant_profile(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        intent: &AssetSpendIntentV3,
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    ) -> Result<()> {
        ensure!(
            profile.0.uses_b2()
                && !profile.0.adaptive_b2()
                && intent.chain_id == public.chain_id
                && intent.genesis == public.genesis,
            "B2 grant profile mismatch"
        );
        self.verify_private_spend_profile(public, profile.0, profile.1)
    }

    /// Run before asking a wallet to sign. The approval is bound to the same
    /// original-chain parent and effect contract that the proof will use.
    pub fn verify_private_spend_profile(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        rules: &PrivateNovPaymentRules<'_>,
        activation: &dyn PaymentAuthority,
    ) -> Result<()> {
        self.refresh_private_spend_anchor(public)?;
        rules.wallet_parameters(public)?;
        self.require_current_payment_profile(rules)?;
        self.verify_private_payment_activation(rules, activation)
    }

    fn require_current_payment_profile(&self, rules: &PrivateNovPaymentRules<'_>) -> Result<()> {
        ensure!(
            !rules.uses_path8() && (self.first_adaptive.is_none() || rules.adaptive_b2()),
            "a superseded private payment profile cannot authorize a new spend"
        );
        rules.require_capacity_root(self.tip.state_root)
    }

    fn verify_private_payment_activation(
        &mut self,
        rules: &PrivateNovPaymentRules<'_>,
        activation: &dyn PaymentAuthority,
    ) -> Result<()> {
        if let Some(genesis) = activation.genesis_b2() {
            let parent = self.tip_execution().context("B2 needs a verified parent")?;
            ensure!(
                self.tip.height >= 2
                    && parent.height == self.tip.height
                    && self.chain_id == genesis.chain
                    && self.genesis == genesis.domain
                    && self.protocol_commitment == genesis.protocol
                    && rules.uses_b2()
                    && rules.effect_contract() == genesis.payment_rules()?.effect_contract(),
                "B2 genesis or wallet anchor mismatch"
            );
            return Ok(());
        }
        let activation = activation
            .certificate()
            .context("missing payment authority")?;
        let subject = activation.activation;
        let next = subject.next;
        ensure!(
            next == private_payment_business_rules(rules, subject.context.protocol_commitment),
            "approved activation does not select these private NOV payment rules"
        );
        let boundary = subject.context.height;
        let tip_rules = committed_business_rules(
            &self
                .tip_execution()
                .context("wallet needs a verified execution header")?,
        );
        if self.tip.height.checked_add(1) == Some(boundary) {
            ensure!(
                self.first_adaptive.is_none(),
                "payment boundary already finalized"
            );
            return self.verify_payment_approvals(activation, self.tip, tip_rules);
        }
        ensure!(
            boundary <= self.tip.height
                && (tip_rules == next
                    || (next.semantic_version == B2_CAPACITY_VERSION
                        && self.tip.height > boundary
                        && tip_rules == subject.previous)),
            "private NOV payment rules are not active at the wallet anchor"
        );
        let step = if next.semantic_version == B2_CAPACITY_VERSION {
            self.first_adaptive
                .clone()
                .context("missing certified V17 boundary")?
        } else {
            self.archive_header(boundary)?
        };
        ensure!(
            step.header.point().height == boundary
                && committed_business_rules(step.header.execution_context()) == next,
            "certified activation block uses different private NOV rules"
        );
        self.verify_payment_approvals(
            activation,
            step.parent,
            step.previous.context("missing pre-activation rules")?,
        )
    }

    // The verifier checks the parent, preceding rules, subject and votes.
    // Keep this result local to this installed domain and validator set.
    fn verify_payment_approvals(
        &mut self,
        certificate: &BusinessActivationConfig,
        parent: ParentPoint,
        previous: BusinessRules,
    ) -> Result<()> {
        if self
            .approved_payment_activation
            .as_ref()
            .is_some_and(|(at, subject, votes, release)| {
                *release == certificate.director_release
                    && *at == parent
                    && subject.previous == previous
                    && *subject == certificate.activation
                    && votes.len() == certificate.approvals.len()
                    && votes
                        .iter()
                        .zip(&certificate.approvals)
                        .all(|(a, b)| a.signer == b.signer && a.signature == b.signature)
            })
        {
            return Ok(());
        }
        self.verifier
            .verify_business_activation(certificate, &parent, previous)?;
        self.approved_payment_activation = Some((
            parent,
            certificate.activation,
            certificate.approvals.clone(),
            certificate.director_release.clone(),
        ));
        Ok(())
    }

    /// Build and independently execute the original wire body against the
    /// installed certified parent and the exact signed activation rules.
    pub fn prepare_private_payment_proposal(
        &mut self,
        pipeline: &CandidatePipeline,
        transactions: Vec<Vec<u8>>,
        policy: &DirectNovFeePolicy,
        rules: &PrivateNovPaymentRules<'_>,
        activation: &dyn PaymentAuthority,
    ) -> Result<PreparedPrivatePaymentProposal> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        self.verify_private_payment_activation(rules, activation)?;
        self.require_current_payment_profile(rules)?;
        let parent_execution = self
            .tip_execution()
            .context("certified proposal parent is missing")?;
        let context = private_payment_proposal_context(
            self.tip,
            parent_execution,
            private_payment_business_rules(rules, self.protocol_commitment),
        )?;
        let limits = finalized_header::private_payment_body_limits();
        let message = transport::Message::Body {
            context,
            raw_transactions: transactions,
        };
        let body = transport::encode(&message, limits)?;
        let body_id = transport::encoded_raw_body_id(&body)?;
        let transport::Message::Body {
            raw_transactions, ..
        } = message
        else {
            unreachable!("constructed an exact candidate body");
        };
        let verification = PrivatePaymentVerification {
            rules: rules.bind_execution(context)?,
            facade: self.runtime.clone(),
            library_sha256: self.library_sha256.clone(),
        };
        let request = BatchRequest::from_private_payment(
            raw_transactions,
            context,
            policy.clone(),
            verification,
        )?;
        let Submission::Accepted(ticket) = pipeline.try_submit(request)? else {
            anyhow::bail!("private NOV proposal execution pipeline is busy");
        };
        let completion = ticket.wait()?;
        Ok(PreparedPrivatePaymentProposal {
            body_id,
            body,
            completion,
        })
    }

    fn cached_execution_header(
        &self,
        height: u64,
        parent: &ParentPoint,
    ) -> Result<finalized_header::VerifiedHeader> {
        let path = self.headers.join(format!("{height:020}.proof"));
        let header = self.verifier.verify_header(
            &read_cache_file(&path, finalized_header::MAX_BYTES)?,
            parent,
        )?;
        if let Some(minimum) = self.minimum {
            minimum.check(header.point())?;
        }
        Ok(header)
    }

    fn check_issuance_head(&mut self, at: &CertifiedNovRecipientAuthority) -> Result<()> {
        let current = self.read_account(&at.account)?;
        ensure!(
            current.active
                && current.chain_id == at.chain_id
                && current.genesis == at.genesis
                && current.height == at.height
                && current.block_hash == at.block_hash
                && current.state_root == at.state_root
                && current.authorization_epoch == at.authorization_epoch
                && current.management_key_ref == at.management_key_ref,
            "certified issuance account changed"
        );
        Ok(())
    }

    /// Local read only. Require the same installed account and certified head
    /// that will be used for the unspent membership check.
    pub fn read_local_first_reward(
        &mut self,
        at: &CertifiedNovRecipientAuthority,
        raw: &[u8],
    ) -> Result<
        crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::IssueOutput,
    > {
        self.check_issuance_head(at)?;
        crate::native_pipeline::business::nov_privacy::note_state::private_economy::read_first_reward(
            &self.nodes, at.state_root, at.chain_id, at.genesis, &at.account, raw,
        )
    }

    /// The envelope supplies only a lookup hint. The certified credential
    /// binds its exact digest and position, and the issuance record binds
    /// the output and its original recovery ciphertext at the same root.
    pub fn read_local_enrollment_reward(
        &mut self,
        at: &CertifiedNovRecipientAuthority,
        raw: &[u8],
    ) -> Result<(
        crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::IssueOutput,
        u64,
    )> {
        use novovm_protocol::native_economics::reward::packet;
        self.check_issuance_head(at)?;
        ensure!(
            packet::is_packet(raw) && packet::bounded_wire(raw),
            "invalid enrollment envelope"
        );
        let parsed = packet::decode(raw)?;
        let ctx = &parsed.context;
        ensure!(
            parsed.recovery_proofs.is_some()
                && ctx.position.height >= 2
                && ctx.position.height <= at.height,
            "unconfirmed enrollment position or missing recovery proofs"
        );
        let item = crate::native_pipeline::business::nov_privacy::note_state::private_economy::read_enrollment_reward_at(
            &self.nodes, at.state_root, at.chain_id, at.genesis, &at.account, ctx.position, raw,
        )?;
        Ok((item, ctx.prior_count))
    }

    /// Local inventory only. The caller must still decrypt and verify the
    /// owner, opening and unspent path at this very same certified head.
    pub fn read_local_issuance_body(
        &mut self,
        at: &CertifiedNovRecipientAuthority,
        commitment: [u8; 32],
    ) -> Result<
        crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::IssueOutput,
    > {
        self.check_issuance_head(at)?;
        crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::read_issued_recovery_v1(
            &self.nodes, at.state_root, at.chain_id, at.genesis, commitment,
        )
    }

    /// Only for a locally recovered note. The wallet derives the nullifier.
    /// Re-read the tree, including the spent marker, on every call.
    pub fn read_unspent_note_path(
        &mut self,
        at: &CertifiedNovRecipientAuthority,
        output: &novovm_protocol::private_nov::PrivateNovOutputV1,
        nullifier: &[u8; 32],
    ) -> Result<Vec<StateMembershipBranchV1>> {
        use crate::native_pipeline::state::tree::read_state_membership_v1;
        use novovm_protocol::private_nov::{
            private_note_state_key_v1, private_nullifier_state_key_v1,
        };
        let current = self.read_account(&at.account)?;
        ensure!(
            current.chain_id == at.chain_id
                && current.genesis == at.genesis
                && current.height == at.height
                && current.block_hash == at.block_hash
                && current.state_root == at.state_root,
            "NOV certified head changed during recovery"
        );
        let key = private_note_state_key_v1(self.chain_id, &self.genesis, &output.note_commitment)?;
        let spent = private_nullifier_state_key_v1(self.chain_id, &self.genesis, nullifier)?;
        let path = read_state_membership_v1(
            &self.nodes,
            current.state_root,
            &key,
            &output.recovery_ciphertext_digest,
        )?
        .context("note or recovery digest absent from certified state")?;
        ensure!(
            read_state_value(&self.nodes, current.state_root, &spent)?.is_none(),
            "recovered NOV note already spent"
        );
        Ok(path)
    }

    /// Protected wallet only. Neither the private controller approval nor
    /// note openings may be sent over the network. Read the local authenticated
    /// parent independently of the exported proof and its verification result.
    #[allow(clippy::too_many_arguments)]
    pub fn review_uca32_export(
        &mut self,
        verifier: &novovm_exec::pq_signature::MldsaRuntime,
        packet: &[u8],
        intent: &AssetSpendIntentV3,
        controller_key: &[u8; novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES],
        signature: &[u8; novovm_protocol::uca_spend::MLDSA65_SIGNATURE_BYTES],
        payment: &novovm_protocol::private_nov::PrivateNovPaymentWitnessV1<'_>,
        rules: &PrivateNovPaymentRules<'_>,
        activation: &dyn PaymentAuthority,
    ) -> Result<()> {
        use novovm_protocol::private_nov::{independent::Parent, PrivateNovTransactionV1};
        let limit =
            crate::native_pipeline::persistence::PacketBudget::default().max_transaction_bytes;
        let tx = PrivateNovTransactionV1::decode(packet, limit)?;
        let payer: [u8; 32] = intent.payer.as_slice().try_into()?;
        let at = self.read_account(&AccountId::Bytes32(payer))?;
        self.verify_private_spend_profile(&tx.public, rules, activation)?;
        let (_, fee) = rules.wallet_parameters(&tx.public)?;
        let parent = Parent {
            chain_id: at.chain_id,
            genesis: at.genesis,
            height: at.height,
            block_hash: at.block_hash,
            root: at.state_root,
            effect_contract: rules.effect_contract(),
            controller_account: payer,
            active_controller: at
                .active
                .then_some((at.management_key_ref, at.authorization_epoch)),
            fee,
        };
        novovm_exec::nov_payment_proof::NovPaymentProofSession::review_k13_uca32_authorizations(
            verifier,
            &parent,
            packet,
            limit,
            intent,
            controller_key,
            signature,
            payment,
            |root, key| read_state_value(&self.nodes, *root, key),
        )?;
        Ok(())
    }

    /// Resolve the current view generation locally at an independently
    /// pinned root. Does not grant spending authority or authorize a signature.
    pub fn current_view_at(
        &mut self,
        economic_pin: [u8; 32],
        expected_root: [u8; 32],
        claim: &novovm_protocol::private_nov::NovViewingKeyClaimV2,
    ) -> Result<(CertifiedNovRecipientAuthority, u64, [u8; 32])> {
        use crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority;
        let at = self.read_account(&claim.account)?;
        ensure!(
            at.chain_id == claim.chain_id
                && at.genesis == claim.genesis
                && at.state_root == expected_root
                && at.active
                && at.authorization_epoch == claim.authorization_epoch,
            "view credential differs from current account or certified root"
        );
        let (epoch, digest) =
            view_authority::current_view_at(&self.nodes, at.state_root, economic_pin, claim)?;
        Ok((at, epoch, digest))
    }

    /// Only return a hidden witness for the same certified head as the income proof.
    pub fn current_controller_membership(
        &mut self,
        payer: &[u8; 32],
        head: (u64, [u8; 32], [u8; 32]),
        epoch: u64,
        key: [u8; 32],
    ) -> Result<crate::native_pipeline::business::uca_spend_state::ControllerMembership> {
        let at = self.read_account(&AccountId::Bytes32(*payer))?;
        ensure!(
            (at.height, at.block_hash, at.state_root) == head,
            "controller and income finality differ"
        );
        crate::native_pipeline::business::uca_spend_state::controller_membership(
            &self.nodes,
            at.state_root,
            at.chain_id,
            &at.genesis,
            payer,
            epoch,
            key,
        )
    }

    /// Reuse the verifier library pinned by this same installed profile.
    pub fn viewing_credential_runtime(&self) -> Result<novovm_exec::pq_signature::MldsaRuntime> {
        use novovm_exec::pq_signature::AoemMldsaParameterSet;
        Ok(self
            .runtime
            .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?)
    }

    pub fn read_account(&mut self, account: &AccountId) -> Result<CertifiedNovRecipientAuthority> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        let address = Account::try_from(account.as_bytes()).map_err(anyhow::Error::msg)?;
        let record = read_account_authority_with(self.chain_id, &self.genesis, &address, |key| {
            read_state_value(&self.nodes, self.tip.state_root, key)
        })?;
        Ok(CertifiedNovRecipientAuthority {
            block_hash: self.tip.block_hash,
            chain_id: self.chain_id,
            genesis: self.genesis,
            account: account.clone(),
            height: self.tip.height,
            state_root: self.tip.state_root,
            active: record.active,
            authorization_epoch: record.current_spend_epoch,
            management_key_ref: record.management_key_ref,
        })
    }
}
