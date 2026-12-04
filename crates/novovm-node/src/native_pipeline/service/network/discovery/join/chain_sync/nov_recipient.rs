//! Private wallet lookup against the installed, independently verified cache.
//! The account address is not sent to the synchronization peer.
use super::{
    cached_header_paths, checkpoint_root, checkpoint_root_in, installed_chain_profile,
    minimum_checkpoint, profile_base, read_installed_profile,
    read_snapshot::{plain_directory, read_cache_file, SnapshotNodes},
    state_tip_readiness, validate_parent, verify_cached_header, verify_through_minimum, wall_ms,
    FinalityVerifier, MinimumFinalizedCheckpoint, ParentPoint,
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
    consensus::statement::finalized_header,
    persistence::{DetachedCandidateArchive, PacketBudget, StorageDomain},
    pipeline::{BatchRequest, CandidatePipeline, Submission},
    service::rpc::hex,
    state::{
        frontier::CaptureBudget,
        tree::{read_state_value, StateMembershipBranchV1},
    },
};
use anyhow::{ensure, Context, Result};
use novovm_exec::nov_payment_proof::{NovPaymentProofSession, NovPaymentVerificationGeometry};
use novovm_protocol::{
    native_query::AccountId,
    private_nov::{PrivateNovNoteWitnessV1, PrivateNovPublicInputsV1},
    uca_spend::AssetSpendIntentV3,
};
use novovm_relay::transport_identity::{
    load_qualified_facade_and_verifier, load_transport_verifier,
};
use std::{
    io,
    path::{Path, PathBuf},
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
    let CertifiedPrivatePaymentHeader {
        store_domain,
        facade,
        header,
        library_sha256,
        ..
    } = certified_private_payment_header(profile_path, profile_sha256, height, rules)?;
    let evidence = private_payment_evidence(store_domain.chain_id, &header);
    let verification = PrivatePaymentVerification {
        rules: rules.bind_execution(*header.execution_context())?,
        facade,
        library_sha256,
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
    library_sha256: String,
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
            && header.execution_context().effect_contract == rules.effect_contract(),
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
        library_sha256: profile.library_sha256.to_ascii_lowercase(),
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

/// A retained read-only client. The existing follower remains the sole writer.
pub struct InstalledNovRecipientState {
    headers: PathBuf,
    nodes: SnapshotNodes,
    verifier: FinalityVerifier,
    minimum: Option<MinimumFinalizedCheckpoint>,
    chain_id: u64,
    genesis: [u8; 32],
    tip: ParentPoint,
}

/// The controller authorization as it appears at the certified cache head.
/// Newer headers not yet observed by the follower are outside this read's scope.
pub struct CertifiedNovRecipientAuthority {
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
        let verifier = FinalityVerifier::new(
            &domain,
            load_transport_verifier(&library, &profile.library_sha256)?,
        );
        let mut session = Self {
            headers,
            nodes,
            verifier,
            minimum: minimum_checkpoint(&profile),
            chain_id: domain.chain_id,
            genesis: domain.genesis,
            tip: anchor,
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
        let tip = self.verifier.verify_header(bytes, &self.tip)?.point();
        if let Some(minimum) = self.minimum {
            minimum.check(tip)?;
        }
        self.tip = tip;
        Ok(())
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

    /// Collect the notes and exact controller pages from the installed cache.
    pub fn read_private_spend_proof_paths(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        intent: &AssetSpendIntentV3,
        consumed: &[PrivateNovNoteWitnessV1<'_>],
        geometry: &NovPaymentVerificationGeometry<'_>,
    ) -> Result<CertifiedNovSpendPaths> {
        self.refresh_private_spend_anchor(public)?;
        read_private_nov_spend_proof_paths(&self.nodes, public, intent, consumed, geometry)
    }

    pub fn read_account(&mut self, account: &AccountId) -> Result<CertifiedNovRecipientAuthority> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        let address = Account::try_from(account.as_bytes()).map_err(anyhow::Error::msg)?;
        let record = read_account_authority_with(self.chain_id, &self.genesis, &address, |key| {
            read_state_value(&self.nodes, self.tip.state_root, key)
        })?;
        Ok(CertifiedNovRecipientAuthority {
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
