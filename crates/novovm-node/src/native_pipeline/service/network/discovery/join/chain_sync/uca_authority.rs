//! Produce and independently verify a portable UCA authority receipt.
use super::{
    cached_header_paths, certify_cached_header, checkpoint_root, checkpoint_root_in,
    installed_state_base, minimum_checkpoint, profile_base, read_installed_profile,
    validate_parent, verify_cached_header, wall_ms, FinalityVerifier, ParentPoint,
};
use crate::native_pipeline::{
    consensus::statement::finalized_header,
    proof::uca_authority::{UcaAuthorityClaimV1, UcaAuthorityStatementV1},
    service::rpc::hex,
    state::tree::{NodeHash, StateNodeReader},
};
use anyhow::{ensure, Context, Result};
use novovm_exec::uca_authority::{UcaProofSession, MAX_RECEIPT_BYTES, RECEIPT_MAGIC};
use novovm_network::native_application::AuthenticatedApplicationPeerV1;
use novovm_network::novorudp::fragments::{CompletedMessage, FragmentProfile, OutgoingMessage};
use novovm_relay::transport_identity::{
    load_qualified_facade_and_verifier, QualifiedTransportVerifier,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::{
    io::Write,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use super::read_snapshot::{plain_directory, read_cache_file, SnapshotNodes};

#[derive(Debug)]
struct MissingGrantStateNode;

impl std::fmt::Display for MissingGrantStateNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("required finalized grant state node missing")
    }
}

// The follower can publish the certified header before its node files arrive.
// Only a missing content-addressed file in an intact cache is retryable. A
// proven absent grant is a completed tree read and never passes this branch.
struct GrantNodes {
    source: SnapshotNodes,
    followed_directory: Option<PathBuf>,
}

impl GrantNodes {
    fn open(directory: PathBuf, followed: bool) -> Result<Self> {
        Ok(Self {
            source: SnapshotNodes::proof_source(directory.clone())?,
            followed_directory: followed.then_some(directory),
        })
    }
}

impl StateNodeReader for GrantNodes {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        let node = self.source.read_node(hash)?;
        if node.is_none()
            && self
                .followed_directory
                .as_deref()
                .is_some_and(plain_directory)
        {
            return Err(anyhow::Error::msg(MissingGrantStateNode));
        }
        Ok(node)
    }
}

#[path = "uca_first_enrollment.rs"]
mod uca_first_enrollment;
#[path = "uca_number_proof.rs"]
pub mod uca_number_proof;
pub use uca_first_enrollment::{
    NativeNodeEnrollment, NativeNodeEnrollmentCustody, NativeNodeEnrollmentMode,
    ResolvedReceivingV2, ResolvedUcaAddressV2, VerifiedEnrollmentVoucher, VerifiedFirstEnrollment,
    VerifiedFounderReceiving, VerifiedNativeEconomics, VerifiedPaidReceiving,
};
use uca_number_proof::PublicNumber;
#[path = "uca_published.rs"]
pub(in super::super) mod published;
#[path = "uca_work.rs"]
mod work;

const PROOF_MAGIC: &[u8; 8] = b"NVUCAP02";
pub const MAX_UCA_AUTHORITY_PROOF_BYTES: usize =
    PROOF_MAGIC.len() + 4 + finalized_header::MAX_BYTES + MAX_RECEIPT_BYTES;
const REVIEW_BYTES: usize = 8 * 1024;

/// Values selected by the relying application under its own release/session policy.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UcaAuthorityReviewV1 {
    pub height: NonZeroU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<NonZeroU64>,
    pub claim: UcaAuthorityClaimV1,
}

#[derive(Clone, Copy)]
enum EvidencePolicy {
    Historical,
    Current(Option<NonZeroU64>),
}

impl EvidencePolicy {
    fn current(self) -> bool {
        matches!(self, Self::Current(_))
    }
}

impl UcaAuthorityReviewV1 {
    fn evidence_policy(&self) -> EvidencePolicy {
        match self.max_age_ms {
            None if matches!(&self.claim, UcaAuthorityClaimV1::Registration(_)) => {
                EvidencePolicy::Historical
            }
            age => EvidencePolicy::Current(age),
        }
    }
}

fn read_review<T: serde::de::DeserializeOwned>(path: &Path, sha256: &str) -> Result<T> {
    let bytes = read_cache_file(path, REVIEW_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == sha256,
        "UCA review SHA-256 mismatch"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(Clone, Copy)]
struct AcceptedHead {
    parent: ParentPoint,
    point: ParentPoint,
    timestamp_ms: u64,
    persistent_device_grants: bool,
    phone_replacement: bool,
    phone_recovery: bool,
    first_enrollment: bool,
    enrollment_rules: novovm_consensus::round_bft::wire::activation::BusinessRules,
    deferred_enrollment: bool,
    deferred_capable: bool,
    transaction_count: u64,
}

/// Context for one independently pinned installation. Keep it across application
/// requests to reuse Halo2 verification keys. Every request rechecks the header,
/// local high-water mark and exact relying-party claim. A review may explicitly
/// opt into an additional maximum age.
pub struct InstalledUcaAuthority {
    profile: super::Profile,
    cache: PathBuf,
    verifier: FinalityVerifier,
    anchor: ParentPoint,
    minimum: Option<super::MinimumFinalizedCheckpoint>,
    domain: (u64, [u8; 32]),
    protocol: [u8; 32],
    session: UcaProofSession,
    facade: Arc<novovm_exec::AoemExecFacade>,
    last_accepted: Option<AcceptedHead>,
    verified_proof: Option<([u8; 32], UcaAuthorityStatementV1)>,
}

impl InstalledUcaAuthority {
    pub fn open(profile_path: &Path, profile_sha256: &str) -> Result<Self> {
        Self::open_with_state_dir(profile_path, profile_sha256, &installed_state_base()?)
    }

    /// Open the same proof verifier in an application-owned absolute state directory.
    /// Supply the directory used for independent synchronization of this pinned profile.
    pub fn open_with_state_dir(
        profile_path: &Path,
        profile_sha256: &str,
        state_dir: &Path,
    ) -> Result<Self> {
        Self::open_using(profile_path, profile_sha256, state_dir, |library, pin| {
            let (facade, signatures) = load_qualified_facade_and_verifier(library, pin)?;
            Ok((Arc::new(facade), signatures))
        })
    }

    // One qualified runtime per directory owner. Never share a proof session,
    // accepted head, grant or decision across requests.
    pub(crate) fn directory_opener(
        path: PathBuf,
        pin: String,
    ) -> Result<impl Fn() -> Result<Self> + Send + Sync + 'static> {
        let profile = read_installed_profile(&path, Some(&pin))?;
        let library = profile_base(&path)?.join(&profile.library).canonicalize()?;
        let digest = profile.library_sha256;
        let (facade, signatures) = load_qualified_facade_and_verifier(&library, &digest)?;
        let facade = Arc::new(facade);
        Ok(move || {
            Self::open_using(&path, &pin, &installed_state_base()?, |current, hash| {
                ensure!(
                    current == library.as_path() && hash == digest.as_str(),
                    "directory runtime pin changed"
                );
                Ok((Arc::clone(&facade), signatures.clone()))
            })
        })
    }

    fn open_using(
        profile_path: &Path,
        profile_sha256: &str,
        state_dir: &Path,
        load: impl FnOnce(
            &Path,
            &str,
        )
            -> Result<(Arc<novovm_exec::AoemExecFacade>, QualifiedTransportVerifier)>,
    ) -> Result<Self> {
        let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
        let (domain, anchor) = profile.verification_domain()?;
        validate_parent(&anchor)?;
        let cache = checkpoint_root_in(state_dir, &profile, anchor)?;
        let minimum = minimum_checkpoint(&profile);
        let library = profile_base(profile_path)?
            .join(&profile.library)
            .canonicalize()?;
        let (facade, signatures) = load(&library, &profile.library_sha256)?;
        Ok(Self {
            profile,
            cache,
            verifier: FinalityVerifier::new(&domain, signatures),
            anchor,
            minimum,
            domain: (domain.chain_id, domain.genesis),
            protocol: domain.protocol,
            session: UcaProofSession::new(&facade)?,
            facade,
            last_accepted: None,
            verified_proof: None,
        })
    }

    /// Resolve a first contact without trusting a caller-supplied ASAS key.
    /// The installed profile owns both the directory pins and the local chain.
    pub async fn resolve_uca_peer(
        path: &Path,
        pin: &str,
        number: &str,
        transport: &Path,
    ) -> Result<(
        Vec<u8>,
        ResolvedUcaAddressV2,
        novovm_protocol::native_query::ApplicationGrantViewV1,
    )> {
        Self::resolve_uca_peer_for_dial(path, pin, number, transport, false).await
    }

    /// Opt in only for the immediate dial on the same local device.
    pub async fn resolve_uca_peer_for_dial(
        path: &Path,
        pin: &str,
        number: &str,
        transport: &Path,
        retain_route: bool,
    ) -> Result<(
        Vec<u8>,
        ResolvedUcaAddressV2,
        novovm_protocol::native_query::ApplicationGrantViewV1,
    )> {
        use novovm_network::discovery_control::{NativeLocatorDiscoveryV1, NativeLocatorSeedV1};
        use novovm_network::iroh_transport::IrohEndpointOwnerV1;
        let authority = Self::open(path, pin)?;
        let target = authority.resolve_uca_address(number)?;
        let profile = &authority.profile;
        let base = profile_base(path)?;
        let identity = novovm_relay::transport_identity::load_transport_identity(
            transport,
            profile.chain_id,
            &base.join(&profile.library).canonicalize()?,
            &profile.library_sha256,
        )?;
        let sources = super::super::prepare_seed_candidates(
            profile,
            &identity,
            super::super::read_seeds(base, profile),
        )?;
        let mut discovery = NativeLocatorDiscoveryV1 {
            chain_id: profile.chain_id,
            genesis: profile.genesis,
            protocol: profile.protocol,
            nameserver: profile.nameserver,
            secondary_nameserver: profile.secondary_nameserver,
            https_nameservers: profile.https_nameservers.clone(),
            relays: profile.relays.clone(),
            seeds: sources
                .iter()
                .flatten()
                .flat_map(|source| source.routes())
                .map(|candidate| NativeLocatorSeedV1 {
                    transport_key: candidate.key.clone(),
                    contact: candidate.route.clone(),
                    dynamic_probe: None,
                    observer_probe: None,
                })
                .collect(),
        };
        discovery.include_discovery_peers(
            profile
                .discovery_peers
                .iter()
                .filter(|p| p.transport_key.as_slice() != identity.public_key())
                .map(|p| (p.transport_key.clone(), p.contact.clone())),
        )?;
        let carrier = discovery.carrier_config()?;
        let pins = discovery.pins();
        let local = identity.public_key().to_vec();
        let endpoint = IrohEndpointOwnerV1::bind(carrier, || Ok(())).await?;
        let number_owned = number.to_owned();
        let result = endpoint
            .with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    Box::pin(async move {
                        let position = target.position;
                        let state = std::cell::RefCell::new((authority, None));
                        let record = discovery
                            .lookup_unique_uca_record(scope, &identity, position, |record| {
                                let mut state = state.borrow_mut();
                                let Some((address, grant)) = state
                                    .0
                                    .authorized_uca_peer(&number_owned, &record.relay_public_key)?
                                else {
                                    return Ok(false);
                                };
                                ensure!(
                                    address.identity == target.identity
                                        && address.position == target.position
                                        && address.certified_height == target.certified_height
                                        && address.state_root == target.state_root,
                                    "UCA head changed during discovery"
                                );
                                state.1 = Some((address, grant));
                                Ok(true)
                            })
                            .await?;
                        let (authority, proof) = state.into_inner();
                        let (address, grant) =
                            proof.context("missing verified directory device")?;
                        ensure!(
                            authority.latest_cached_height()?.get() == address.certified_height,
                            "UCA head changed during discovery"
                        );
                        Ok((address, grant, record))
                    })
                },
            )
            .await;
        let closed = endpoint.close_after_directory_read().await;
        let (address, grant, record) = result?;
        closed?;
        let key = record.relay_public_key.clone();
        if retain_route {
            novovm_relay::asas_client::remember_resolved_route(
                transport, &local, number, pins, &record,
            )?;
        }
        Ok((key, address, grant))
    }

    fn statement(
        &self,
        review: &UcaAuthorityReviewV1,
        header: &[u8],
    ) -> Result<(UcaAuthorityStatementV1, AcceptedHead)> {
        let domain = review.claim.domain();
        let policy = review.evidence_policy();
        let accepted = if matches!(review.claim, UcaAuthorityClaimV1::DeviceGrant { .. })
            && matches!(policy, EvidencePolicy::Current(None))
        {
            self.certified_grant_head(domain, review.height, header)?
        } else {
            self.certified_head(domain, review.height, policy, header)?
        };
        let point = accepted.point;
        Ok((
            UcaAuthorityStatementV1 {
                protocol: self.protocol,
                height: point.height,
                block_hash: point.block_hash,
                state_root: point.state_root,
                claim: review.claim.clone(),
            },
            accepted,
        ))
    }

    /// Reuse only the independently verified parent held by this reader.
    /// A repeat device check at the same tip still authenticates the supplied
    /// header and matches it to the latest local proof before and after use.
    /// A new height always takes the full certification path, including the
    /// prior high-water mark. No grant, age decision or login is cached here.
    fn certified_grant_head(
        &self,
        domain: (u64, [u8; 32]),
        height: NonZeroU64,
        header: &[u8],
    ) -> Result<AcceptedHead> {
        let policy = EvidencePolicy::Current(None);
        let Some(last) = self.last_accepted.filter(|h| h.point.height == height.get()) else {
            return self.certified_head(domain, height, policy, header);
        };
        ensure!(
            domain == self.domain,
            "UCA proof claim differs from the installed chain"
        );
        let verified = self.verifier.verify_header(header, &last.parent)?;
        ensure!(
            verified.point() == last.point,
            "UCA proof conflicts with a previously accepted finalized head"
        );
        if let Some(pin) = self.minimum {
            pin.check(last.point)?;
        }
        self.confirm_fresh_head(last, policy, header)?;
        Ok(last)
    }

    fn certified_head(
        &self,
        domain: (u64, [u8; 32]),
        height: NonZeroU64,
        policy: EvidencePolicy,
        header: &[u8],
    ) -> Result<AcceptedHead> {
        ensure!(
            domain == self.domain,
            "UCA proof claim differs from the installed chain"
        );
        let height = height.get();
        ensure!(
            height > self.anchor.height
                && (!policy.current()
                    || (self.minimum.is_none_or(|pin| height >= pin.height)
                        && self
                            .last_accepted
                            .is_none_or(|known| height >= known.point.height))),
            "UCA proof height is below the installed finality policy"
        );
        let history = cached_header_paths(&self.cache)?;
        if matches!(policy, EvidencePolicy::Current(None)) {
            ensure!(
                history.last_key_value().is_some_and(|(&known, _)| known == height),
                "current UCA device proof must match the latest independently synchronized finalized head"
            );
        }
        ensure!(
            !policy.current()
                || history
                    .last_key_value()
                    .is_none_or(|(&known, _)| known <= height),
            "UCA proof height precedes the locally known finalized head"
        );
        let mut parent = self.anchor;
        use crate::native_pipeline::consensus::business_activation::certified_deferred_capability;
        let mut capability = false;
        for (&number, path) in history.range(..height) {
            let verified =
                certify_cached_header(&self.verifier, parent, number, path, self.minimum)?;
            capability = certified_deferred_capability(capability, verified.execution_context());
            parent = verified.point();
            ensure!(
                self.last_accepted
                    .is_none_or(|last| last.point.height != number || last.point == parent),
                "UCA cached chain conflicts with a previously accepted finalized head"
            );
        }
        if let Some(last) = self
            .last_accepted
            .filter(|last| last.point.height <= height)
        {
            let prior = if last.point.height == height {
                last.parent
            } else {
                last.point
            };
            if prior.height > parent.height {
                capability = false;
                parent = prior;
            } else if prior.height == parent.height {
                ensure!(
                    prior == parent,
                    "UCA parent conflicts with accepted history"
                );
            }
        }
        ensure!(
            parent.height.checked_add(1) == Some(height),
            "UCA proof requires the independently certified preceding header"
        );
        let certified = self.verifier.verify_header(header, &parent)?;
        let point = certified.point();
        if let Some(pin) = self.minimum {
            pin.check(point)?;
        }
        ensure!(
            self.last_accepted
                .is_none_or(|last| last.point.height != point.height || last.point == point),
            "UCA proof conflicts with a previously accepted finalized head"
        );
        if let Some(path) = history.get(&height) {
            ensure!(
                self.verifier
                    .verify_header(
                        &read_cache_file(path, finalized_header::MAX_BYTES)?,
                        &parent
                    )?
                    .point()
                    == point,
                "UCA proof conflicts with the locally known finalized head"
            );
        }
        let accepted = AcceptedHead {
            enrollment_rules: crate::native_pipeline::consensus::business_activation::rules(certified.execution_context()),
            deferred_capable: certified_deferred_capability(capability, certified.execution_context()),
            deferred_enrollment: crate::native_pipeline::business::uca_registration::supports_deferred_enrollment(certified.execution_context()),
            parent,
            point,
            timestamp_ms: certified.execution_context().timestamp_unix_ms,
            persistent_device_grants: crate::native_pipeline::business::uca_registration::supports_persistent_device_grants(
                certified.execution_context(),
            ),
            phone_replacement: crate::native_pipeline::business::uca_registration::supports_phone_replacement(certified.execution_context()),
            phone_recovery: crate::native_pipeline::business::uca_registration::supports_phone_recovery(certified.execution_context()),
            first_enrollment: crate::native_pipeline::business::uca_registration::supports_first_enrollment(certified.execution_context()),
            transaction_count: certified.transaction_count(),
        };
        if !policy.current() {
            super::verify_through_minimum(
                &self.verifier,
                &history,
                point,
                self.minimum,
                "UCA registration proof",
            )?;
        }
        Self::check_review_age(accepted, policy)?;
        Ok(accepted)
    }

    fn check_review_age(accepted: AcceptedHead, policy: EvidencePolicy) -> Result<()> {
        if let EvidencePolicy::Current(Some(max_age_ms)) = policy {
            ensure!(
                wall_ms()?
                    .checked_sub(accepted.timestamp_ms)
                    .is_some_and(|age| age <= max_age_ms.get()),
                "UCA finalized header is outside the local freshness window"
            );
        }
        Ok(())
    }

    fn confirm_fresh_head(
        &self,
        accepted: AcceptedHead,
        policy: EvidencePolicy,
        header: &[u8],
    ) -> Result<()> {
        let history = cached_header_paths(&self.cache)?;
        if matches!(policy, EvidencePolicy::Current(None)) {
            ensure!(
                history.last_key_value().is_some_and(|(&known, _)| known == accepted.point.height),
                "current UCA device proof must match the latest independently synchronized finalized head"
            );
        }
        ensure!(
            !policy.current()
                || history
                    .last_key_value()
                    .is_none_or(|(&known, _)| known <= accepted.point.height),
            "UCA proof height precedes the locally known finalized head"
        );
        if let Some(path) = history.get(&accepted.point.height) {
            let cached = read_cache_file(path, finalized_header::MAX_BYTES)?;
            if cached != header {
                ensure!(
                    self.verifier
                        .verify_header(&cached, &accepted.parent)?
                        .point()
                        == accepted.point,
                    "UCA proof conflicts with the locally known finalized head"
                );
            }
        }
        Self::check_review_age(accepted, policy)
    }

    #[cfg(test)]
    pub(crate) fn test_cache_path(&self) -> &Path {
        &self.cache
    }

    fn local_header(&self, height: NonZeroU64) -> Result<Vec<u8>> {
        let history = cached_header_paths(&self.cache)?;
        let path = history
            .get(&height.get())
            .context("UCA proof producer has no certified local head")?;
        Ok(read_cache_file(path, finalized_header::MAX_BYTES)?)
    }

    /// Generate against the installed finalized-state cache and keep the local proving keys
    /// available for subsequent requests of this circuit shape.
    pub fn prove(&mut self, review: &UcaAuthorityReviewV1) -> Result<Vec<u8>> {
        self.prove_selected(review, None::<u64>)
    }

    fn prove_selected<N: PublicNumber>(
        &mut self,
        review: &UcaAuthorityReviewV1,
        number: Option<N>,
    ) -> Result<Vec<u8>> {
        let header = self.local_header(review.height)?;
        let (statement, accepted) = self.statement(review, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let mapping = number
            .map(|n| uca_number_proof::capture(&statement, n, &nodes))
            .transpose()?;
        let input = statement.capture_native_input(&nodes)?;
        let receipt = self
            .session
            .prove(&statement.normalized_review()?, &input)?;
        let mut bytes = Vec::with_capacity(12 + header.len() + receipt.len());
        bytes.extend_from_slice(PROOF_MAGIC);
        bytes.extend_from_slice(&u32::try_from(header.len())?.to_be_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&receipt);
        let policy = review.evidence_policy();
        self.confirm_fresh_head(accepted, policy, &header)?;
        if policy.current() {
            self.last_accepted = Some(accepted);
        }
        match mapping {
            Some(mapping) => uca_number_proof::encode::<N>(&bytes, &mapping),
            None => Ok(bytes),
        }
    }

    pub fn verify(
        &mut self,
        review: &UcaAuthorityReviewV1,
        bytes: &[u8],
    ) -> Result<UcaAuthorityStatementV1> {
        self.verify_selected(review, None::<u64>, bytes)
    }

    /// Verify a portable, owner-issued NOVONET device proof on an already
    /// authenticated application lane. The proof applies to the device across
    /// services. Application requests still enforce their own session challenge
    /// and resource policy.
    pub fn verify_novonet_application_peer(
        &mut self,
        peer: &AuthenticatedApplicationPeerV1,
        device_public_key: &[u8],
        review: &UcaAuthorityReviewV1,
        proof: &[u8],
    ) -> Result<UcaAuthorityStatementV1> {
        ensure!(
            peer.authenticates_mldsa65_key(device_public_key),
            "NOVONET device key differs from the authenticated application peer"
        );
        check_novonet_device_review(self.domain, device_public_key, review)?;
        let statement = self.verify(review, proof)?;
        ensure!(peer.is_current(), "NOVONET application session retired");
        Ok(statement)
    }

    pub(crate) fn knows_finalized_height(&self, height: NonZeroU64) -> Result<bool> {
        Ok(cached_header_paths(&self.cache)?.contains_key(&height.get()))
    }

    pub fn prove_current_device(
        &mut self,
        selector: novovm_protocol::uca_application::ApplicationGrantSelectorV1,
    ) -> Result<(UcaAuthorityReviewV1, Vec<u8>)> {
        let grant = self.read_current_device_grant(selector.clone())?;
        let review = UcaAuthorityReviewV1 {
            height: grant.height.try_into()?,
            max_age_ms: None,
            claim: UcaAuthorityClaimV1::DeviceGrant {
                selector,
                revision: grant.revision,
            },
        };
        let proof = self.prove(&review)?;
        Ok((review, proof))
    }

    /// Read a device owner's grant at the highest independently certified local
    /// header. A relying service must keep its original-chain sync current and
    /// verify its own session-bound device challenge before accepting access.
    pub fn read_current_device_grant(
        &mut self,
        selector: novovm_protocol::uca_application::ApplicationGrantSelectorV1,
    ) -> Result<novovm_protocol::native_query::ApplicationGrantViewV1> {
        self.read_local_device_grant(selector, false)
    }

    pub(crate) fn read_followed_device_grant(
        &mut self,
        selector: novovm_protocol::uca_application::ApplicationGrantSelectorV1,
    ) -> Result<novovm_protocol::native_query::ApplicationGrantViewV1> {
        self.read_local_device_grant(selector, true)
    }

    pub(crate) fn grant_state_syncing(error: &anyhow::Error) -> bool {
        error.is::<MissingGrantStateNode>()
    }

    fn read_local_device_grant(
        &mut self,
        selector: novovm_protocol::uca_application::ApplicationGrantSelectorV1,
        followed: bool,
    ) -> Result<novovm_protocol::native_query::ApplicationGrantViewV1> {
        let height = self.latest_cached_height()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let certified =
            self.certified_grant_head((selector.chain_id, selector.genesis), height, &header)?;
        let source = GrantNodes::open(self.cache.join("state-nodes"), followed)?;
        let grant = crate::native_pipeline::proof::uca_authority::current_device_grant(
            &source,
            certified.point.state_root,
            height.get(),
            selector,
        );
        // Never signal synchronization for a head that moved during capture.
        self.confirm_fresh_head(certified, policy, &header)?;
        let grant = grant?;
        self.last_accepted = Some(certified);
        Ok(grant)
    }

    pub(crate) fn followed_query_locators(
        &self,
        identity: &novovm_network::product_overlay::TransportIdentity,
    ) -> Result<
        Vec<(
            novovm_network::product_directory::PeerSignedRelayRecordV1,
            super::ReadRoute,
        )>,
    > {
        super::follow::signed_followed_query_locators(&self.cache, &self.profile, identity)
    }

    pub(crate) fn authenticated_grant_block_hash(&self) -> Option<[u8; 32]> {
        self.last_accepted.map(|head| head.point.block_hash)
    }

    pub(crate) fn latest_cached_height(&self) -> Result<NonZeroU64> {
        cached_header_paths(&self.cache)?
            .last_key_value()
            .and_then(|(&height, _)| NonZeroU64::new(height))
            .context("UCA requires a synchronized finalized header")
    }

    /// Use the newest independently certified business rules before signing a
    /// device grant with no expiry. An unverified peer version cannot enable it.
    pub fn supports_persistent_device_grants_at_latest_finalized(&self) -> Result<bool> {
        let height = self.latest_cached_height()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let accepted = self.certified_head(self.domain, height, policy, &header)?;
        self.confirm_fresh_head(accepted, policy, &header)?;
        Ok(accepted.persistent_device_grants)
    }

    fn verify_selected<N: PublicNumber>(
        &mut self,
        review: &UcaAuthorityReviewV1,
        number: Option<N>,
        bytes: &[u8],
    ) -> Result<UcaAuthorityStatementV1> {
        let proof = selected_parts(number, bytes)?;
        let (header, receipt) = decode_proof(proof.authority)?;
        let (statement, accepted) = self.statement(review, header)?;
        if let Some((expected, mapping)) = proof.number_mapping {
            uca_number_proof::check_mapping(&statement, expected, mapping)?;
        }
        let digest: [u8; 32] = Sha256::digest(receipt).into();
        let cached = self
            .verified_proof
            .as_ref()
            .is_some_and(|(known, claim)| *known == digest && claim == &statement);
        if !cached {
            self.session
                .verify(&statement.normalized_review()?, receipt)?;
        }
        let policy = review.evidence_policy();
        self.confirm_fresh_head(accepted, policy, header)?;
        if policy.current() {
            self.last_accepted = Some(accepted);
        }
        self.verified_proof = Some((digest, statement.clone()));
        Ok(statement)
    }
}

fn check_novonet_device_review(
    domain: (u64, [u8; 32]),
    device_public_key: &[u8],
    review: &UcaAuthorityReviewV1,
) -> Result<()> {
    let UcaAuthorityClaimV1::DeviceGrant { selector, .. } = &review.claim else {
        anyhow::bail!("NOVONET application admission requires a device grant");
    };
    ensure!(
        *selector
            == super::uca_network_admission::self_device_selector(
                domain.0,
                domain.1,
                selector.identity.clone(),
                device_public_key,
            )
            && review.max_age_ms.is_none(),
        "NOVONET application admission requires owner-issued device authority"
    );
    Ok(())
}

struct SelectedProof<'a, N> {
    authority: &'a [u8],
    number_mapping: Option<(N, &'a [u8])>,
}

fn selected_parts<N: PublicNumber>(
    number: Option<N>,
    bytes: &[u8],
) -> Result<SelectedProof<'_, N>> {
    if let Some(expected) = number {
        let (authority, mapping) = uca_number_proof::split::<N>(bytes)?;
        Ok(SelectedProof {
            authority,
            number_mapping: Some((expected, mapping)),
        })
    } else {
        Ok(SelectedProof {
            authority: bytes,
            number_mapping: None,
        })
    }
}

fn decode_proof(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    ensure!(
        (12..=MAX_UCA_AUTHORITY_PROOF_BYTES).contains(&bytes.len())
            && bytes.starts_with(PROOF_MAGIC),
        "invalid portable UCA proof envelope"
    );
    let len = usize::try_from(u32::from_be_bytes(bytes[8..12].try_into()?))?;
    ensure!(
        (1..=finalized_header::MAX_BYTES).contains(&len) && len < bytes.len() - 12,
        "invalid UCA proof header length"
    );
    let (header, receipt) = bytes[12..].split_at(len);
    ensure!(
        receipt.len() <= MAX_RECEIPT_BYTES && receipt.starts_with(RECEIPT_MAGIC),
        "invalid native UCA receipt"
    );
    Ok((header, receipt))
}

/// Prepare the opaque object on an existing NOVONET application lane.
pub fn prepare_uca_authority_transfer(
    bytes: Vec<u8>,
    lane_domain: [u8; 32],
    lane_max_bytes: usize,
    fragment_profile: FragmentProfile,
) -> Result<OutgoingMessage> {
    decode_proof(&bytes)?;
    OutgoingMessage::with_profile(
        lane_domain,
        bytes,
        lane_max_bytes.min(MAX_UCA_AUTHORITY_PROOF_BYTES),
        fragment_profile,
    )
}

/// Consume a completed object from that lane and establish authority offline.
/// Transport completion and the sender identity do not grant UCA authority.
pub fn verify_transferred_uca_authority(
    profile: &Path,
    profile_sha256: &str,
    review: UcaAuthorityReviewV1,
    message: CompletedMessage,
) -> Result<UcaAuthorityStatementV1> {
    verify_uca_authority_object(
        profile,
        profile_sha256,
        review,
        &collect_proof_chunks(message)?,
    )
}

fn collect_proof_chunks(message: CompletedMessage) -> Result<Vec<u8>> {
    collect_bounded_chunks(message, MAX_UCA_AUTHORITY_PROOF_BYTES)
}

fn collect_bounded_chunks(message: CompletedMessage, limit: usize) -> Result<Vec<u8>> {
    let size = message.chunks.iter().try_fold(0usize, |size, chunk| {
        size.checked_add(chunk.len())
            .filter(|size| *size <= limit)
            .context("transferred UCA proof byte limit")
    })?;
    let mut bytes = Vec::with_capacity(size);
    for chunk in message.chunks {
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn report<N: PublicNumber>(
    statement: &UcaAuthorityStatementV1,
    bytes: &[u8],
    number: Option<N>,
) -> serde_json::Value {
    let mut report = serde_json::json!({
        "verification": "independent_uca_finalized_state_authority",
        "proof_scheme": "aoem_native_uca_halo2_ipa_v1",
        "height": statement.height,
        "block_hash": hex(&statement.block_hash),
        "state_root": hex(&statement.state_root),
        "proof_sha256": format!("{:x}", Sha256::digest(bytes)),
    });
    if let Some(number) = number {
        report["verification"] = "independent_uca_finalized_number_authority".into();
        report["proof_scheme"] = "aoem_native_uca_halo2_ipa_v1_and_dual_patricia_v1".into();
        number.add_to_report(&mut report);
    }
    report
}

/// Works with the existing independently synchronized header and state cache.
pub fn prove_installed_uca_authority(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    output: &Path,
) -> Result<serde_json::Value> {
    prove_file(
        profile,
        profile_sha256,
        review,
        review_sha256,
        None::<u64>,
        output,
    )
}

fn prove_file<N: PublicNumber>(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: Option<N>,
    output: &Path,
) -> Result<serde_json::Value> {
    let review = read_review(review, review_sha256)?;
    let mut authority = InstalledUcaAuthority::open(profile, profile_sha256)?;
    let bytes = authority.prove_selected(&review, number)?;
    let file = staged_proof_file(output, &bytes)?;
    let selected = selected_parts(number, &bytes)?;
    let (header, _) = decode_proof(selected.authority)?;
    let (statement, _) = authority.statement(&review, header)?;
    file.persist_noclobber(output)?;
    Ok(report(&statement, &bytes, number))
}

fn staged_proof_file(output: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let directory = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Validate bytes received over an existing application carrier, or from a file.
/// No transport, custody key, prover executable, witness or state cache opens here.
pub fn verify_uca_authority_object(
    profile: &Path,
    profile_sha256: &str,
    review: UcaAuthorityReviewV1,
    bytes: &[u8],
) -> Result<UcaAuthorityStatementV1> {
    InstalledUcaAuthority::open(profile, profile_sha256)?.verify(&review, bytes)
}

pub fn verify_installed_uca_authority(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    proof: &Path,
) -> Result<serde_json::Value> {
    let review = read_review(review, review_sha256)?;
    let bytes = read_cache_file(proof, MAX_UCA_AUTHORITY_PROOF_BYTES)?;
    let statement = verify_uca_authority_object(profile, profile_sha256, review, &bytes)?;
    Ok(report(&statement, &bytes, None::<u64>))
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_network::novorudp::fragments::{Reassembler, ReassemblyLimits};
    use std::time::{Duration, Instant};

    #[test]
    fn followed_grant_syncing_only_for_missing_required_state_node() -> Result<()> {
        use crate::native_pipeline::{
            proof::uca_authority::current_device_grant,
            state::tree::{empty_root, stage_state_update, StateChange},
        };
        use novovm_protocol::{
            native_query::UcaIdentityIdV1, uca_application::ApplicationGrantSelectorV1,
        };
        let directory = tempfile::tempdir()?;
        let path = directory.path();
        let followed = GrantNodes::open(path.to_owned(), true)?;
        let ordinary = GrantNodes::open(path.to_owned(), false)?;
        let selector = ApplicationGrantSelectorV1 {
            chain_id: 7,
            genesis: [2; 32],
            identity: UcaIdentityIdV1::new("uca-owner").map_err(anyhow::Error::msg)?,
            application: [3; 32],
            service: [4; 32],
            device: [5; 32],
        };
        let tree = stage_state_update(
            &ordinary,
            empty_root(),
            &[StateChange::Put {
                key: b"unrelated".to_vec(),
                value: vec![1],
            }],
        )?;
        let root = tree.root();
        let node = path.join(format!("{}.node", hex(&root)));
        let syncing = |reader: &GrantNodes| {
            let error = current_device_grant(reader, root, 31, selector.clone()).unwrap_err();
            InstalledUcaAuthority::grant_state_syncing(&error)
        };
        assert!(syncing(&followed));
        assert!(!syncing(&ordinary));
        let mut invalid = selector.clone();
        invalid.device = [0; 32];
        let error = current_device_grant(&followed, root, 31, invalid).unwrap_err();
        assert!(!InstalledUcaAuthority::grant_state_syncing(&error));

        // Invalid file, content mismatch, then a complete tree proving absence.
        std::fs::write(&node, [])?;
        assert!(!syncing(&followed));
        std::fs::write(&node, b"corrupt")?;
        assert!(!syncing(&followed));
        std::fs::write(&node, &tree.nodes()[&root])?;
        assert!(!syncing(&followed));
        directory.close()?;
        assert!(!syncing(&followed));
        Ok(())
    }

    #[test]
    #[ignore = "requires an installed profile and its independently synchronized finalized history"]
    fn repeated_grant_head_reauthenticates_the_current_proof() -> Result<()> {
        let profile = PathBuf::from(std::env::var("NOVOVM_UCA_APP_PROFILE")?);
        let pin = std::env::var("NOVOVM_UCA_APP_PROFILE_SHA256")?;
        let state = PathBuf::from(std::env::var("NOVOVM_UCA_APP_STATE_DIR")?);
        let mut reader = InstalledUcaAuthority::open_with_state_dir(&profile, &pin, &state)?;
        let height = reader.latest_cached_height()?;
        let mut header = reader.local_header(height)?;
        let domain = reader.domain;
        let first = reader.certified_grant_head(domain, height, &header)?;
        reader.last_accepted = Some(first);
        let repeated = reader.certified_grant_head(domain, height, &header)?;
        assert_eq!(first.point, repeated.point);
        assert_eq!(first.parent, repeated.parent);
        let mut wrong = domain;
        wrong.1[0] ^= 1;
        assert!(reader.certified_grant_head(wrong, height, &header).is_err());
        if let Some(prior) = NonZeroU64::new(first.parent.height) {
            let old = reader.local_header(prior)?;
            assert!(reader.certified_grant_head(domain, prior, &old).is_err());
            assert!(reader.certified_grant_head(domain, height, &old).is_err());
        }
        *header.last_mut().context("missing header")? ^= 1;
        assert!(reader.certified_grant_head(domain, height, &header).is_err());
        assert_eq!(
            reader.authenticated_grant_block_hash(),
            Some(first.point.block_hash)
        );
        Ok(())
    }

    #[test]
    fn novonet_application_admission_uses_the_owner_scope_and_bound_device() -> Result<()> {
        let domain = (9, [5; 32]);
        let identity = novovm_protocol::native_query::UcaIdentityIdV1::new("fixture")
            .map_err(anyhow::Error::msg)?;
        let device = [7; 32];
        let selector = super::super::uca_network_admission::self_device_selector(
            domain.0, domain.1, identity, &device,
        );
        let mut review = UcaAuthorityReviewV1 {
            height: NonZeroU64::new(8).unwrap(),
            max_age_ms: None,
            claim: UcaAuthorityClaimV1::DeviceGrant {
                selector: selector.clone(),
                revision: 1,
            },
        };
        check_novonet_device_review(domain, &device, &review)?;
        assert!(check_novonet_device_review(domain, &[8; 32], &review).is_err());
        assert!(check_novonet_device_review((10, domain.1), &device, &review).is_err());
        review.max_age_ms = NonZeroU64::new(1);
        assert!(check_novonet_device_review(domain, &device, &review).is_err());
        review.max_age_ms = None;
        review.claim = UcaAuthorityClaimV1::DeviceGrant {
            selector: novovm_protocol::uca_application::ApplicationGrantSelectorV1 {
                service: [9; 32],
                ..selector
            },
            revision: 1,
        };
        assert!(check_novonet_device_review(domain, &device, &review).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires archived original-chain proof and already synchronized signed headers"]
    fn installed_uca_application_state_verifies_archived_registration() -> Result<()> {
        let profile = PathBuf::from(std::env::var("NOVOVM_UCA_APP_PROFILE")?);
        let profile_pin = std::env::var("NOVOVM_UCA_APP_PROFILE_SHA256")?;
        let state = PathBuf::from(std::env::var("NOVOVM_UCA_APP_STATE_DIR")?);
        let review = read_review::<UcaAuthorityReviewV1>(
            Path::new(&std::env::var("NOVOVM_UCA_APP_REVIEW")?),
            &std::env::var("NOVOVM_UCA_APP_REVIEW_SHA256")?,
        )?;
        let mut proof = read_cache_file(
            Path::new(&std::env::var("NOVOVM_UCA_APP_PROOF")?),
            MAX_UCA_AUTHORITY_PROOF_BYTES,
        )?;
        ensure!(matches!(review.claim, UcaAuthorityClaimV1::Registration(_)));
        assert!(InstalledUcaAuthority::open_with_state_dir(
            &profile,
            &profile_pin,
            Path::new("relative")
        )
        .is_err());
        let mut authority =
            InstalledUcaAuthority::open_with_state_dir(&profile, &profile_pin, &state)?;
        if let Ok(expected) = std::env::var("NOVOVM_UCA_APP_EXPECT_PERSISTENT_GRANTS") {
            assert_eq!(
                authority.supports_persistent_device_grants_at_latest_finalized()?,
                expected.parse::<bool>()?,
            );
        }
        let statement = authority.verify(&review, &proof)?;
        assert_eq!(statement.height, review.height.get());
        assert_eq!(statement.claim, review.claim);
        *proof.last_mut().context("missing proof bytes")? ^= 1;
        assert!(authority.verify(&review, &proof).is_err());
        eprintln!(
            "height={} block={} root={}",
            statement.height,
            hex(&statement.block_hash),
            hex(&statement.state_root)
        );
        Ok(())
    }

    #[test]
    fn uca_authority_distribution_preserves_opaque_bytes_across_carrier_fragments() -> Result<()> {
        // The carrier test uses framing bytes only. Finality and receipt verification
        // remain independently exercised against real isolated chain evidence.
        let header = [7; 128];
        let mut bytes = PROOF_MAGIC.to_vec();
        bytes.extend_from_slice(&(header.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&header);
        let mut receipt = RECEIPT_MAGIC.to_vec();
        receipt.resize(48 * 1024, 13);
        bytes.extend_from_slice(&receipt);
        let domain = [19; 32];
        let limit = 64 * 1024;
        let profile = FragmentProfile::NativeUdpV2;
        let outgoing = prepare_uca_authority_transfer(bytes.clone(), domain, limit, profile)?;
        assert!(prepare_uca_authority_transfer(bytes.clone(), domain, 1024, profile).is_err());
        let peer = "uca-proof-test-peer";
        let mut assembler = Reassembler::with_profile(
            domain,
            vec![peer.into()],
            ReassemblyLimits {
                max_message_bytes: limit,
                messages: 1,
                bytes: limit,
                peer_messages: 1,
                peer_bytes: limit,
                ttl: Duration::from_secs(5),
            },
            profile,
        )?;
        let now = Instant::now();
        for index in (0..outgoing.frame_count()).rev() {
            assembler.push(peer, &outgoing.frame(index)?, now)?;
        }
        let mut message = None;
        for _ in 0..outgoing.frame_count() {
            if let Some(complete) = assembler.poll_complete(now, 8)? {
                message = Some(complete);
                break;
            }
        }
        let message = message.context("opaque proof was not reassembled")?;
        assert_eq!(message.id, outgoing.id());
        assert_eq!(collect_proof_chunks(message)?, bytes);
        Ok(())
    }
}

#[cfg(test)]
#[path = "uca_authority_transfer_tests.rs"]
mod transfer_tests;
