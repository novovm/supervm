//! First-run consumer of the same public NOVONET locator service as validators.
use super::*;
use crate::native_pipeline::{
    consensus::{
        native::{MessageDomain, ValidatorTransportBindings},
        statement::ParentPoint,
        wire::{Validator, ValidatorSet},
    },
    service::{
        client::operator::receipt_proof::{
            transaction_hash, validate_parent, FinalityVerifier, ProofTarget,
        },
        GenesisValidator,
    },
};
use novovm_network::{
    iroh_transport::{HttpsNameserverV1, IrohControlV1},
    product_directory::verify_relay_record_authenticity_v1,
};
use novovm_relay::transport_identity::{
    load_transport_identity, load_transport_verifier, provision_transport_identity,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Write};
mod acode_pairing_client;
pub use acode_pairing_client::run_installed_acode_pairing;
pub(crate) mod chain_sync;
mod genesis_profile;
mod locator_publisher;
pub use genesis_profile::write_economic_genesis_discovery_profile;
mod read_snapshot_service;
pub use chain_sync::{
    export_activation_parent, follow_and_serve_installed_state, follow_installed_execution,
    follow_installed_first_enrollment, follow_installed_registration, follow_installed_state,
    prepare_uca_authority_transfer, prove_installed_uca_authority, sync_installed_chain,
    sync_installed_chain_observed, sync_installed_chain_with_identity, sync_installed_state,
    sync_installed_state_from_validator, sync_installed_state_with_identity, uca_number_proof,
    verify_installed_registration_evidence, verify_installed_uca_authority,
    verify_installed_uca_execution, verify_transferred_uca_authority, verify_uca_authority_object,
    InstalledUcaAuthority, NativeNodeEnrollment, NativeNodeEnrollmentCustody,
    NativeNodeEnrollmentMode, ResolvedReceivingV2, ResolvedUcaAddressV2, UcaAuthorityReviewV1,
    VerifiedEnrollmentVoucher, VerifiedFirstEnrollment, VerifiedFounderReceiving,
    VerifiedNativeEconomics, VerifiedPaidReceiving, MAX_UCA_AUTHORITY_PROOF_BYTES,
};
pub use chain_sync::{
    replay_discovered_private_payment_body, replay_installed_private_payment_body,
    verify_installed_private_payment_archive, CertifiedNovRecipientAuthority,
    CertifiedNovSpendPaths, InstalledNovRecipientState, PreparedPrivatePaymentProposal,
};
#[cfg(test)]
pub(in crate::native_pipeline::service) use locator_publisher::validated_uca_node_locator;
pub(super) use locator_publisher::{lock_native_uca_locator, sign_uca_node_coordinates};
pub use locator_publisher::{
    run_installed_native_locator_publisher, run_installed_native_uca_locator_publisher,
};
pub use read_snapshot_service::{
    run_installed_public_read_archive, run_installed_public_read_snapshot,
    serve_installed_public_read_snapshot, serve_installed_read_snapshot,
};

#[cfg(test)]
mod tests;

const INSTALLED_SOURCE_BUDGET: Duration = Duration::from_secs(8);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    chain_id: u64,
    genesis: [u8; 32],
    protocol: [u8; 32],
    library: PathBuf,
    library_sha256: String,
    nameserver: IpAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secondary_nameserver: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    https_nameservers: Vec<HttpsNameserverV1>,
    relays: Vec<String>,
    /// Independently operated entry points for the original signed locator service.
    seeds: [SeedPin; 2],
    // Additional independently operated peers may introduce signed records.
    // They cannot add validator pins or turn a public reader into a submitter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    discovery_peers: Vec<PeerContact>,
    /// Release-pinned read services. Their signatures authenticate coordinates,
    /// while the validator set certifies the blocks supplied by those services.
    lookup_transport_keys: Vec<Vec<u8>>,
    /// Native query routes pinned by the same installed release as the bootstrap keys.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    native_query_peers: Vec<NativeQueryPeer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification: Option<VerificationPins>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NativeQueryPeer {
    address: SocketAddr,
    transport_key: Vec<u8>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VerificationPins {
    validator_epoch: u64,
    validator_set_hash: [u8; 32],
    validators: Vec<GenesisValidator>,
    trusted_parent: ParentPoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    minimum_finalized_checkpoint: Option<MinimumFinalizedCheckpoint>,
}

/// The issuer pins an independently known block. Its hash binds the state,
/// ordered receipt root and the exact execution statement.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MinimumFinalizedCheckpoint {
    height: u64,
    block_hash: [u8; 32],
    valid_until_unix_ms: u64,
}

impl MinimumFinalizedCheckpoint {
    fn validate(self, anchor: ParentPoint) -> Result<()> {
        ensure!(
            self.height >= anchor.height
                && self.height != 0
                && self.block_hash != [0; 32]
                && self.valid_until_unix_ms != 0,
            "invalid minimum finalized checkpoint in the installed profile"
        );
        self.check(anchor)
    }

    fn check(self, point: ParentPoint) -> Result<()> {
        ensure!(
            point.height != self.height || point.block_hash == self.block_hash,
            "finalized header conflicts with the installed minimum checkpoint at height {}",
            self.height
        );
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PeerContact {
    transport_key: Vec<u8>,
    contact: IrohAddressV1,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SeedPin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locator: Option<PathBuf>,
    /// A release-pinned dial route. The remote still proves possession of
    /// transport_key and returns only currently valid signed locator records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contact: Option<IrohAddressV1>,
    transport_key: Vec<u8>,
}

impl Profile {
    fn carrier_config(&self) -> Result<IrohConfigV1> {
        let config = IrohConfigV1::new(&self.relays, self.nameserver)?
            .with_https_nameservers(&self.https_nameservers)?;
        match self.secondary_nameserver {
            Some(address) => config.with_secondary_nameserver(address),
            None => Ok(config),
        }
    }

    fn pins(&self) -> Pins {
        (self.chain_id, self.genesis, self.protocol)
    }

    fn public_read_referrals(&self) -> bool {
        self.verification.is_some() && !self.relays.is_empty()
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.chain_id != 0 && self.genesis != [0; 32] && self.protocol != [0; 32],
            "installed NOVONET chain pins missing"
        );
        ensure!(
            self.lookup_transport_keys.len() <= 28
                && (!self.lookup_transport_keys.is_empty() || self.public_read_referrals())
                && self.lookup_transport_keys.iter().all(|key| is_transport_key(key))
                && self.lookup_transport_keys.iter().collect::<BTreeSet<_>>().len()
                    == self.lookup_transport_keys.len(),
            "installed NOVONET lookup pins must be unique ML-DSA-65 keys within the discovery request budget"
        );
        ensure!(
            self.seeds[0].transport_key != self.seeds[1].transport_key
                && self
                    .seeds
                    .iter()
                    .all(|seed| is_transport_key(&seed.transport_key)),
            "installed discovery requires distinct bootstrap transport pins"
        );
        if let Some(verification) = &self.verification {
            for key in self
                .lookup_transport_keys
                .iter()
                .chain(self.seeds.iter().map(|seed| &seed.transport_key))
            {
                ensure!(
                    verification.validators.iter().all(|v| &v.public_key != key),
                    "discovery transport key overlaps a validator signing key"
                );
            }
        }
        let mut endpoint_keys = BTreeSet::new();
        let mut keys = self
            .seeds
            .iter()
            .map(|s| &s.transport_key)
            .collect::<BTreeSet<_>>();
        for peer in &self.discovery_peers {
            IrohServiceEndpointV1::validate_address(&peer.contact)?;
            ensure!(
                is_transport_key(&peer.transport_key)
                    && keys.insert(&peer.transport_key)
                    && self.verification.as_ref().is_none_or(|v| v
                        .validators
                        .iter()
                        .all(|member| member.public_key != peer.transport_key))
                    && endpoint_keys.insert(peer.contact.endpoint_key)
                    && peer
                        .contact
                        .relays
                        .iter()
                        .all(|relay| self.relays.contains(relay)),
                "invalid or duplicate discovery peer"
            );
        }
        for seed in &self.seeds {
            ensure!(
                seed.locator
                    .as_ref()
                    .is_some_and(|path| !path.as_os_str().is_empty())
                    || seed.contact.is_some(),
                "installed bootstrap requires a locator or pinned contact"
            );
            if let Some(contact) = &seed.contact {
                IrohServiceEndpointV1::validate_address(contact)?;
                ensure!(
                    endpoint_keys.insert(contact.endpoint_key)
                        && contact
                            .relays
                            .iter()
                            .all(|relay| self.relays.contains(relay)),
                    "installed bootstrap contacts require distinct endpoints and approved relays"
                );
            }
        }
        ensure!(
            self.native_query_peers.len() <= self.lookup_transport_keys.len()
                && self.native_query_peers.iter().all(|peer| {
                    peer.address.port() != 0
                        && !peer.address.ip().is_unspecified()
                        && !peer.address.ip().is_multicast()
                        && peer.address.ip() != IpAddr::from([255, 255, 255, 255])
                        && self.lookup_transport_keys.contains(&peer.transport_key)
                })
                && self
                    .native_query_peers
                    .iter()
                    .map(|peer| &peer.transport_key)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == self.native_query_peers.len(),
            "invalid installed native query routes"
        );
        // Reject a substituted trust profile before discovery can contact a peer.
        self.verification_domain()?;
        self.carrier_config()?;
        Ok(())
    }

    fn verification_domain(&self) -> Result<(MessageDomain, ParentPoint)> {
        let pins = self
            .verification
            .as_ref()
            .context("installed proof pins missing")?;
        ensure!(
            (1..=64).contains(&pins.validators.len()),
            "installed validator set size"
        );
        let validators = ValidatorSet::new(
            self.chain_id,
            pins.validator_epoch,
            1,
            pins.validators
                .iter()
                .map(|v| Validator::new(&v.public_key, v.weight))
                .collect::<Result<Vec<_>>>()?,
        )?;
        ensure!(
            validators.hash() == pins.validator_set_hash,
            "installed validator set commitment differs"
        );
        let bindings = ValidatorTransportBindings::new(
            &validators,
            pins.validators
                .iter()
                .map(|v| (v.public_key.clone(), v.transport_public_key.clone())),
        )?;
        ensure!(
            novovm_protocol::nov_network::matches_genesis(
                self.chain_id,
                self.genesis,
                self.protocol,
                validators.hash(),
                bindings.canonical_commitment()
            ),
            "client configuration does not match the NOV public genesis"
        );
        ensure!(
            pins.trusted_parent
                == crate::native_pipeline::service::native_genesis_parent(
                    novovm_protocol::nov_network::INITIAL_ROOT
                ),
            "installed parent is not the NOV public genesis"
        );
        if let Some(minimum) = pins.minimum_finalized_checkpoint {
            minimum.validate(pins.trusted_parent)?;
        }
        Ok((
            MessageDomain {
                chain_id: self.chain_id,
                genesis: self.genesis,
                protocol: self.protocol,
                validators: Arc::new(validators),
            },
            pins.trusted_parent,
        ))
    }
}

fn is_transport_key(key: &[u8]) -> bool {
    key.len() == novovm_relay::purpose_keys::VALIDATOR_PUBLIC_BYTES
        && key.iter().any(|byte| *byte != 0)
}

/// Read the installed trust profile and authenticate to available bootstrap
/// sources using a local transport-purpose identity. Advertise no device locator.
pub fn discover_installed(path: &Path) -> Result<serde_json::Value> {
    discover_installed_from_profile(path, None)
}

pub fn discover_installed_from_profile(
    path: &Path,
    profile_sha256: Option<&str>,
) -> Result<serde_json::Value> {
    let (profile, identity) = pinned_installed_profile(path, profile_sha256)?;
    let seeds = read_seeds(profile_base(path)?, &profile);
    let carrier = profile.carrier_config()?;
    let report = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(discover(carrier, identity.clone(), &profile, seeds))?;
    let read_id = novovm_network::discovery_control::public_read_locator_id_v1(profile.pins());
    let mut result = serde_json::json!({
        "chain_id": profile.chain_id,
        "transport_identity_sha256": fingerprint(identity.public_key()),
        "authenticated_discovery_sources": report.sources,
        "discovery_paths_at_authentication_by_source": report.paths_at_authentication,
        "signed_locators_by_source": report.locators_by_source,
        "signed_locator_candidates": report.records.values().map(|record| LocatorSummary::new(record, &read_id)).collect::<Vec<_>>(),
    });
    if !report.referral_status.is_empty() {
        result["public_read_status_by_source"] = serde_json::json!(report.referral_status);
    }
    if let Some(pin) = profile_sha256 {
        result["profile_sha256"] = pin.to_ascii_lowercase().into();
    }
    Ok(result)
}

/// Discovery and proof requests authenticate with the same local identity.
/// Referrals use a relay-only connection. Proof pins come from the installed profile.
pub fn discover_verified_receipt(path: &Path, hash: &str) -> Result<serde_json::Value> {
    discover_verified_receipt_from_profile(path, hash, None)
}

/// Check a release profile pin before loading custody or opening either stream.
pub fn discover_verified_receipt_from_profile(
    path: &Path,
    hash: &str,
    profile_sha256: Option<&str>,
) -> Result<serde_json::Value> {
    discover_verified_receipt_at(path, hash, profile_sha256, ReceiptLocation::AnchorSuccessor)
}

#[cfg(test)]
mod historical_receipt_tests;
#[cfg(test)]
pub(in crate::native_pipeline::service) use historical_receipt_tests::test_slow_cached_receipt;

/// Only QueryByHash discloses the transaction hash to the authenticated archive.
#[derive(Clone, Copy)]
pub enum ReceiptLocation {
    AnchorSuccessor,
    Height(u64),
    QueryByHash,
}

pub fn discover_verified_receipt_at(
    path: &Path,
    hash: &str,
    profile_sha256: Option<&str>,
    location: ReceiptLocation,
) -> Result<serde_json::Value> {
    verified_receipt_at(path, hash, profile_sha256, location, true, None)
}

/// An installed-device receipt query may only use custody established on that device.
pub fn discover_existing_verified_receipt_at(
    path: &Path,
    hash: &str,
    profile_sha256: &str,
    location: ReceiptLocation,
) -> Result<serde_json::Value> {
    verified_receipt_at(path, hash, Some(profile_sha256), location, false, None)
}

pub fn export_discovered_receipt_proof(
    path: &Path,
    hash: &str,
    profile_sha256: &str,
    location: ReceiptLocation,
    existing_identity: bool,
    output: &Path,
) -> Result<serde_json::Value> {
    verified_receipt_at(
        path,
        hash,
        Some(profile_sha256),
        location,
        !existing_identity,
        Some(output),
    )
}

fn installed_receipt_verifier(
    data: &Path,
    path: &Path,
    profile_sha256: &str,
    transaction: [u8; 32],
) -> Result<(chain_sync::ReceiptSearch, Arc<FinalityVerifier>)> {
    ensure!(transaction != [0; 32], "missing transaction pin");
    let (profile, domain, anchor) = installed_chain_profile(path, Some(profile_sha256))?;
    let search = chain_sync::ReceiptSearch::open(data, &profile, anchor, transaction)?;
    let library = profile_base(path)?.join(&profile.library);
    let verifier = Arc::new(FinalityVerifier::new(
        &domain,
        load_transport_verifier(&library, &profile.library_sha256)?,
    ));
    Ok((search, verifier))
}

/// For a transaction requiring the exact parent reviewed by its owner. All
/// pins must come from local review, never the peer's receipt. Verification
/// includes failed executions. Check receipt().success before showing success.
pub fn verify_installed_receipt_at_parent(
    path: &Path,
    profile_sha256: &str,
    transaction: [u8; 32],
    reviewed: &ParentPoint,
    bytes: &[u8],
) -> Result<crate::native_pipeline::consensus::statement::VerifiedReceiptFinality> {
    verify_installed_receipt_at_parent_in(
        path,
        profile_sha256,
        &installed_state_base()?,
        transaction,
        reviewed,
        bytes,
    )
}

/// Use the authenticated application owner's cache, never a path from a receipt.
pub fn verify_installed_receipt_at_parent_in(
    path: &Path,
    profile_sha256: &str,
    state_dir: &Path,
    transaction: [u8; 32],
    reviewed: &ParentPoint,
    bytes: &[u8],
) -> Result<crate::native_pipeline::consensus::statement::VerifiedReceiptFinality> {
    ensure!(
        state_dir.is_absolute(),
        "absolute receipt state directory required"
    );
    use novovm_protocol::native_query::MAX_ARCHIVE_PROOF_BYTES;
    ensure!(
        (1..=MAX_ARCHIVE_PROOF_BYTES).contains(&bytes.len()),
        "receipt proof byte limit"
    );
    let height = reviewed
        .height
        .checked_add(1)
        .context("receipt height exhausted")?;
    let (search, verifier) =
        installed_receipt_verifier(state_dir, path, profile_sha256, transaction)?;
    search
        .prepare(height, &verifier)?
        .verify_reviewed(bytes, verifier, reviewed)
}

pub fn verify_installed_receipt_proof(
    path: &Path,
    profile_sha256: &str,
    hash: &str,
    height: u64,
    proof: &Path,
) -> Result<serde_json::Value> {
    use novovm_protocol::native_query::MAX_ARCHIVE_PROOF_BYTES;
    use std::io::Read;

    let (search, verifier) = installed_receipt_verifier(
        &installed_state_base()?,
        path,
        profile_sha256,
        transaction_hash(hash)?,
    )?;
    ensure!(
        fs::metadata(proof)?.is_file(),
        "receipt proof must be a regular file"
    );
    let file = fs::File::open(proof)?;
    let mut bytes = Vec::new();
    file.take((MAX_ARCHIVE_PROOF_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_ARCHIVE_PROOF_BYTES,
        "receipt proof byte limit"
    );
    search
        .prepare(height, &verifier)?
        .verify_offline(&bytes, verifier)
}

fn verified_receipt_at(
    path: &Path,
    hash: &str,
    profile_sha256: Option<&str>,
    location: ReceiptLocation,
    provision: bool,
    output: Option<&Path>,
) -> Result<serde_json::Value> {
    let transaction = transaction_hash(hash)?;
    let (profile, domain, anchor) = installed_chain_profile(path, profile_sha256)?;
    let data = installed_state_base()?;
    let search = chain_sync::ReceiptSearch::open(&data, &profile, anchor, transaction)?;
    let base = profile_base(path)?;
    let identity = client_identity(&data, base, &profile, provision)?;
    let verifier = Arc::new(FinalityVerifier::new(&domain, identity.clone()));
    search.execute(
        base, &profile, &identity, &domain, location, verifier, output,
    )
}

/// Validate the pinned release's chain and discovery inputs without accessing
/// device custody or allocating a transport endpoint.
pub fn check_installed_profile(path: &Path, sha256: &str) -> Result<serde_json::Value> {
    let (profile, domain, anchor) = installed_chain_profile(path, Some(sha256))?;
    validate_release_bootstraps(profile_base(path)?, &profile)?;
    Ok(serde_json::json!({
        "kind": "validated-installed-discovery-profile",
        "chain_id": domain.chain_id,
        "trusted_height": anchor.height,
    }))
}

fn validate_release_bootstraps(base: &Path, profile: &Profile) -> Result<()> {
    if profile.seeds.iter().all(|seed| seed.locator.is_none()) {
        // Profile::validate already checks both fixed contacts.
        return Ok(());
    }

    let verifier = load_transport_verifier(&base.join(&profile.library), &profile.library_sha256)?;
    validate_release_bootstraps_with(base, profile, &verifier)
}

fn validate_release_bootstraps_with(
    base: &Path,
    profile: &Profile,
    verifier: &dyn novovm_network::product_overlay::TransportVerifier,
) -> Result<()> {
    let now = wall_ms()?;
    let mut endpoints = [BTreeSet::new(), BTreeSet::new()];
    for (index, (seed, keys)) in profile.seeds.iter().zip(&mut endpoints).enumerate() {
        if let Some(contact) = &seed.contact {
            keys.insert(contact.endpoint_key);
        }
        if let Some(locator) = &seed.locator {
            let record: PeerSignedRelayRecordV1 = read_document(&base.join(locator))
                .with_context(|| format!("read installed bootstrap locator {}", index + 1))?;
            ensure!(
                record.relay_public_key == seed.transport_key
                    && record.record_id == native_locator_id_v1(profile.pins()),
                "bootstrap locator signer or chain domain differs from installed pin"
            );
            verify_relay_record_authenticity_v1(&record, verifier)
                .context("verify installed bootstrap locator signature")?;
            ensure!(
                record.issued_at_ms <= now,
                "future installed bootstrap locator"
            );
            let route = IrohServiceEndpointV1::from_record(&record)?.address;
            // An authenticated historical address can only start a new handshake.
            // If an endpoint rotated, do not resurrect it over the installed contact.
            if record.expires_at_ms > now || seed.contact.is_none() {
                ensure!(
                    route
                        .relays
                        .iter()
                        .all(|relay| profile.relays.contains(relay)),
                    "installed bootstrap locator uses an unapproved relay"
                );
                keys.insert(route.endpoint_key);
            }
        }
    }
    ensure!(
        endpoints[0].is_disjoint(&endpoints[1]),
        "installed discovery requires distinct source identities and endpoints"
    );
    Ok(())
}

fn installed_chain_profile(
    path: &Path,
    sha256: Option<&str>,
) -> Result<(Profile, MessageDomain, ParentPoint)> {
    let profile = read_installed_profile(path, sha256)?;
    let (domain, anchor) = profile.verification_domain()?;
    validate_parent(&anchor)?;
    Ok((profile, domain, anchor))
}

fn pinned_installed_profile(
    path: &Path,
    expected_sha256: Option<&str>,
) -> Result<(Profile, TransportIdentity)> {
    let data = installed_state_base()?;
    let profile = read_installed_profile(path, expected_sha256)?;
    let identity = local_identity(&data, profile_base(path)?, &profile)?;
    Ok((profile, identity))
}

pub(super) fn installed_locator_pins(path: &Path, sha256: &str) -> Result<Pins> {
    Ok(read_installed_profile(path, Some(sha256))?.pins())
}

fn read_installed_profile(path: &Path, expected_sha256: Option<&str>) -> Result<Profile> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((MAX_CONFIG + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_CONFIG,
        "installed profile exceeds configuration budget"
    );
    if let Some(expected) = expected_sha256 {
        ensure!(
            fingerprint(&bytes).eq_ignore_ascii_case(expected),
            "installed profile SHA-256 differs from its release pin"
        );
    }
    let profile: Profile = serde_json::from_slice(&bytes)?;
    profile.validate()?;
    Ok(profile)
}

fn profile_base(path: &Path) -> Result<&Path> {
    path.parent().context("installed profile directory missing")
}

type SeedInputs = [Result<PeerSignedRelayRecordV1>; 2];

fn read_seeds(base: &Path, profile: &Profile) -> SeedInputs {
    profile.seeds.each_ref().map(|seed| {
        let path = seed
            .locator
            .as_ref()
            .context("bootstrap locator file is not configured")?;
        read_document(&base.join(path))
    })
}

fn installed_state_base() -> Result<PathBuf> {
    #[cfg(windows)]
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let data = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/state")));
    let data = data.context("user state directory unavailable")?;
    ensure!(data.is_absolute(), "absolute user state directory required");
    Ok(data)
}

fn fingerprint(key: &[u8]) -> String {
    format!("{:x}", Sha256::digest(key))
}

fn state_path(data: &Path, profile: &Profile) -> PathBuf {
    data.join("NOVOVM").join("native-discovery").join(format!(
        "{}-{}-{}",
        profile.chain_id,
        super::super::super::rpc::hex(&profile.genesis),
        super::super::super::rpc::hex(&profile.protocol),
    ))
}

fn local_identity(data: &Path, base: &Path, profile: &Profile) -> Result<TransportIdentity> {
    client_identity(data, base, profile, true)
}

fn client_identity(
    data: &Path,
    base: &Path,
    profile: &Profile,
    provision: bool,
) -> Result<TransportIdentity> {
    let root = state_path(data, profile);
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if provision {
        builder.create(&root)?;
    }
    let key = root.join("transport.protected");
    let pin = root.join("transport.sha256");
    let library = base.join(&profile.library);
    let identity = match fs::symlink_metadata(&pin) {
        Ok(metadata) => {
            ensure!(metadata.is_file(), "invalid local NOVONET identity pin");
            load_transport_identity(&key, profile.chain_id, &library, &profile.library_sha256)
                .context("established local NOVONET custody missing or invalid")?
        }
        Err(error) if provision && error.kind() == std::io::ErrorKind::NotFound => {
            let identity = provision_transport_identity(
                &key,
                profile.chain_id,
                &library,
                &profile.library_sha256,
            )?;
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&pin)
            {
                Ok(mut file) => {
                    file.write_all(fingerprint(identity.public_key()).as_bytes())?;
                    file.sync_all()?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
            identity
        }
        Err(error) if !provision && error.kind() == std::io::ErrorKind::NotFound => {
            return Err(error).context("installed NOVONET identity pin is missing");
        }
        Err(error) => return Err(error.into()),
    };
    let mut stored = Vec::new();
    fs::File::open(pin)?.take(65).read_to_end(&mut stored)?;
    ensure!(
        stored == fingerprint(identity.public_key()).as_bytes(),
        "local NOVONET transport identity differs from first-run pin"
    );
    Ok(identity)
}

#[derive(Default)]
struct DiscoveryReport {
    sources: Vec<String>,
    paths_at_authentication: BTreeMap<String, AuthenticatedDiscoveryPath>,
    locators_by_source: BTreeMap<String, Vec<LocatorSummary>>,
    referral_status: BTreeMap<String, &'static str>,
    conflicting_locator_keys: BTreeMap<Vec<u8>, u64>,
    records: BTreeMap<Vec<u8>, PeerSignedRelayRecordV1>,
}

impl DiscoveryReport {
    fn record_locator(&mut self, source: &str, record: PeerSignedRelayRecordV1, public_id: &str) {
        use std::collections::btree_map::Entry;

        if self
            .conflicting_locator_keys
            .contains_key(&record.relay_public_key)
        {
            return;
        }
        self.locators_by_source
            .entry(source.to_owned())
            .or_default()
            .push(LocatorSummary::new(&record, public_id));
        match self.records.entry(record.relay_public_key.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(record);
            }
            Entry::Occupied(mut entry) if entry.get().sequence < record.sequence => {
                entry.insert(record);
            }
            Entry::Occupied(entry)
                if entry.get().sequence == record.sequence && entry.get() != &record =>
            {
                self.conflicting_locator_keys
                    .insert(record.relay_public_key, record.sequence);
                entry.remove();
            }
            Entry::Occupied(_) => {}
        }
    }
}

#[derive(PartialEq, Eq, Serialize)]
struct LocatorSummary {
    transport_identity_sha256: String,
    sequence: u64,
    expires_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    purpose: Option<&'static str>,
}

impl LocatorSummary {
    fn new(record: &PeerSignedRelayRecordV1, public_read_id: &str) -> Self {
        Self {
            purpose: (record.record_id == public_read_id).then_some("public_read"),
            transport_identity_sha256: fingerprint(&record.relay_public_key),
            sequence: record.sequence,
            expires_at_ms: record.expires_at_ms,
        }
    }
}

async fn discover(
    carrier: IrohConfigV1,
    identity: TransportIdentity,
    profile: &Profile,
    seeds: SeedInputs,
) -> Result<DiscoveryReport> {
    let owner = bind_carrier(carrier).await?;
    let report = collect(&owner, identity, profile, seeds).await;
    let closed = owner.close().await;
    let report = report?;
    closed?;
    Ok(report)
}

/// Use release-pinned validator identities and the normal signed locator directory
/// to choose a native registration endpoint. Resolve again for each invocation,
/// so a mobility or NAT change does not retain the former address.
pub fn run_installed_uca_registration(
    path: &Path,
    profile_sha256: &str,
    signed: &Path,
    submit: bool,
) -> Result<serde_json::Value> {
    run_installed_uca_command(path, profile_sha256, signed, submit, false, None)
}

/// Submit or observe an existing signed application grant using the same
/// verified validator locators as installed UCA registration.
pub fn run_installed_uca_application(
    path: &Path,
    profile_sha256: &str,
    signed: &Path,
    submit: bool,
) -> Result<serde_json::Value> {
    run_installed_uca_command(path, profile_sha256, signed, submit, true, None)
}

/// Discover registered validator transports on the retained NOVONET owner.
pub async fn discover_acode_pairing_routes_v1(
    profile_path: &Path,
    profile_sha256: &str,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
) -> Result<super::super::acode_pairing::AcodePairingRoutesV1> {
    use super::super::acode_pairing::{AcodePairingRouteV1, AcodePairingRoutesV1};
    use novovm_network::product_service_lease::IrohServiceEndpointV1;

    let (mut profile, domain, _) = installed_chain_profile(profile_path, Some(profile_sha256))?;
    let verification = profile
        .verification
        .as_ref()
        .context("installed validator pins")?;
    let mut keys = verification
        .validators
        .iter()
        .map(|validator| validator.transport_public_key.clone())
        .collect::<Vec<_>>();
    keys.sort_unstable();
    ensure!(
        !keys.iter().any(|key| key == identity.public_key()),
        "pairing requires a device transport"
    );
    profile.lookup_transport_keys = keys.clone();
    profile.native_query_peers.clear();
    profile.validate()?;
    let seeds = read_seeds(profile_base(profile_path)?, &profile);
    let report = collect(owner, identity, &profile, seeds).await?;
    let now = wall_ms()?;
    let routes = keys
        .into_iter()
        .enumerate()
        .filter_map(|(slot, key)| {
            let record = report.records.get(&key)?;
            if record.expires_at_ms <= now || IrohServiceEndpointV1::from_record(record).is_err() {
                return None;
            }
            Some(AcodePairingRouteV1 {
                slot,
                record: record.clone(),
            })
        })
        .collect::<Vec<_>>();
    ensure!(!routes.is_empty(), "no authenticated pairing route");
    Ok(AcodePairingRoutesV1 {
        pins: (domain.chain_id, domain.genesis, domain.protocol),
        routes,
    })
}

/// Resolve the existing writable validator routes with the application's
/// retained endpoint and transport signer. This function only reads discovery.
pub async fn discover_uca_command_routes(
    profile_path: &Path,
    profile_sha256: &str,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
) -> Result<Vec<crate::native_pipeline::service::client::operator::ClientConfig>> {
    discover_command_routes(
        profile_path,
        profile_sha256,
        owner,
        identity,
        None,
        &mut DiscoveryReport::default(),
    )
    .await
}

/// A device can rediscover validators through previously authenticated peers.
/// The state directory belongs to this installed application, not a node database.
pub async fn discover_uca_command_routes_in(
    profile_path: &Path,
    profile_sha256: &str,
    state_dir: &Path,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
) -> Result<Vec<crate::native_pipeline::service::client::operator::ClientConfig>> {
    discover_command_routes(
        profile_path,
        profile_sha256,
        owner,
        identity,
        Some(state_dir),
        &mut DiscoveryReport::default(),
    )
    .await
}

// Keep the signed carrier portion even when the same announcement has no
// usable native address. The report never leaves this command invocation.
async fn discover_command_routes(
    profile_path: &Path,
    profile_sha256: &str,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
    state_dir: Option<&Path>,
    report: &mut DiscoveryReport,
) -> Result<Vec<crate::native_pipeline::service::client::operator::ClientConfig>> {
    use crate::native_pipeline::service::{client::operator::ClientConfig, NativePeerConfig};
    use novovm_network::discovery_control::native_chain_query_address;

    let (mut profile, domain, _) = installed_chain_profile(profile_path, Some(profile_sha256))?;
    let base = profile_base(profile_path)?;
    let verification = profile
        .verification
        .as_ref()
        .context("installed validator pins")?;
    let validators = verification.validators.clone();
    let validator_epoch = verification.validator_epoch;
    let library = base.join(&profile.library);
    ensure!(
        validators
            .iter()
            .all(|member| member.public_key != identity.public_key()
                && member.transport_public_key != identity.public_key()),
        "ordinary UCA commands require a nonvalidator transport identity"
    );

    // Derive writable targets from the installed validator set, not from public
    // reader referrals or arbitrary transport addresses supplied by an app.
    profile.lookup_transport_keys = validators
        .iter()
        .map(|member| member.transport_public_key.clone())
        .collect();
    // A locally delivered announcement is subject to the same signed domain
    // and lifetime as discovery, plus an exact match to a pinned query peer.
    // A profile address alone never authorizes a write route.
    let local_path = base.join("signed-validator-locator.json");
    let local = if local_path.try_exists()? {
        let record: PeerSignedRelayRecordV1 = read_document(&local_path)?;
        let now = wall_ms()?;
        ensure!(
            record.record_id == native_locator_id_v1(profile.pins())
                && record.issued_at_ms <= now
                && profile
                    .lookup_transport_keys
                    .contains(&record.relay_public_key),
            "invalid signed validator locator"
        );
        verify_relay_record_authenticity_v1(&record, &identity)?;
        let address =
            native_chain_query_address(&record)?.context("missing validator query route")?;
        ensure!(
            profile
                .native_query_peers
                .iter()
                .any(
                    |peer| peer.transport_key == record.relay_public_key && peer.address == address
                ),
            "validator locator differs from pinned query peer"
        );
        (now < record.expires_at_ms).then_some(record)
    } else {
        None
    };
    profile.native_query_peers.clear();
    profile.validate()?;
    let seeds = read_seeds(base, &profile);
    let peers = state_dir
        .map(|data| chain_sync::application_peers(data, &mut profile, &identity))
        .transpose()?;
    *report = match collect_routes(owner, identity.clone(), &profile, seeds, true).await {
        Ok(report) => report,
        Err(_) if local.is_some() => DiscoveryReport::default(),
        Err(error) => return Err(error),
    };
    if let Some(record) = local {
        let public_id =
            novovm_network::discovery_control::public_read_locator_id_v1(profile.pins());
        report.record_locator("signed validator locator", record, &public_id);
    }
    if let Some(peers) = peers {
        peers.refresh(&profile, identity.public_key(), report)?;
    }
    let now = wall_ms()?;
    let mut routes = Vec::new();

    for member in &validators {
        let Some(record) = report.records.get(&member.transport_public_key) else {
            continue;
        };
        if record.expires_at_ms <= now {
            continue;
        }
        let Some(address) = native_chain_query_address(record)? else {
            continue;
        };
        routes.push(ClientConfig {
            chain_id: domain.chain_id,
            genesis: domain.genesis,
            protocol: domain.protocol,
            validator_epoch,
            validators: validators.clone(),
            node: Some(NativePeerConfig {
                public_key: member.public_key.clone(),
                address,
            }),
            bind_addr: if address.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            }
            .parse()?,
            transport_key_file: PathBuf::new(),
            library: library.clone(),
            library_sha256: profile.library_sha256.clone(),
            timeout_ms: 8_000,
        });
    }
    ensure!(
        !routes.is_empty(),
        "no authenticated signed native UCA command route"
    );
    Ok(routes)
}

type BeforeSend = Box<dyn FnOnce() -> Result<()>>;

/// Use the observed validator once. Persist the local delivery fence before
/// the first possible write, never on a failed read or retry suggestion.
pub fn submit_reviewed_registration(
    path: &Path,
    profile_sha256: &str,
    signed: &Path,
    before_send: impl FnOnce() -> Result<()> + 'static,
) -> Result<serde_json::Value> {
    run_installed_uca_command(
        path,
        profile_sha256,
        signed,
        true,
        false,
        Some(Box::new(before_send)),
    )
}

fn run_installed_uca_command(
    path: &Path,
    profile_sha256: &str,
    signed: &Path,
    submit: bool,
    application: bool,
    before_send: Option<BeforeSend>,
) -> Result<serde_json::Value> {
    use crate::native_pipeline::service::client::operator::run_discovered_uca_command;
    let (status_action, submit_action, answer_key) = if application {
        (
            "application-status",
            "submit-application",
            "UcaApplicationCommand",
        )
    } else {
        (
            "registration-status",
            "submit-registration",
            "UcaRegistration",
        )
    };
    let profile = read_installed_profile(path, Some(profile_sha256))?;
    let base = profile_base(path)?;
    let identity = local_identity(&installed_state_base()?, base, &profile)?;
    let mut command_report = DiscoveryReport::default();
    let routes = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let owner = bind_carrier(profile.carrier_config()?).await?;
            let routes = discover_command_routes(
                path,
                profile_sha256,
                &owner,
                identity.clone(),
                None,
                &mut command_report,
            )
            .await;
            let closed = owner.close().await;
            let routes = routes?;
            closed?;
            Ok::<_, anyhow::Error>(routes)
        });
    let mut last = None;
    let native_routes = match routes {
        Ok(routes) => routes,
        Err(error) => {
            last = Some(error);
            Vec::new()
        }
    };
    let mut pending = None;
    let mut retryable = None;
    for config in native_routes {
        let observed = match run_discovered_uca_command(
            &config,
            identity.clone(),
            status_action,
            Some(signed),
        ) {
            Ok(status) => status,
            Err(error) => {
                last = Some(error);
                continue;
            }
        };
        let status = &observed["result"]["answer"][answer_key];
        if status.get("Finalized").is_some() {
            return Ok(observed);
        }
        match (application, status.as_str()) {
            (true, Some("Received" | "Rejected")) => {
                pending.get_or_insert(observed);
            }
            (true, Some("NotRecent")) => {
                retryable.get_or_insert((config, observed));
            }
            (
                false,
                Some(
                    "Received" | "Verified" | "IdentityAlreadyRegistered" | "OutsideValidityWindow",
                ),
            ) => {
                pending.get_or_insert(observed);
            }
            (false, Some("NotRecent" | "RetryQueueFull" | "RetryVerification")) => {
                retryable.get_or_insert((config, observed));
            }
            _ => anyhow::bail!("invalid UCA command observation from authenticated validator"),
        }
    }
    if let Some(observed) = pending {
        return Ok(observed);
    }
    if let Some((config, observed)) = retryable {
        if !submit {
            return Ok(observed);
        }
        if let Some(commit) = before_send {
            if observed["result"]["answer"][answer_key].as_str() != Some("NotRecent") {
                return Ok(observed);
            }
            commit()?;
        }
        // Once submission starts, report its outcome unchanged. After a
        // disconnect the caller can query the same signed request on a freshly
        // resolved route; never silently transmit to another node.
        return run_discovered_uca_command(&config, identity, submit_action, Some(signed));
    }
    if super::super::uca_write::supports_command(profile.protocol, application) {
        return run_installed_uca_carrier_command(
            path,
            profile_sha256,
            identity,
            signed,
            submit,
            application,
            before_send,
            command_report,
        );
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no authenticated signed native UCA command route")))
}

/// Try the same pinned validators over their signed NOVONET carrier routes when
/// native datagram discovery or the read-only datagram probes cannot reach one.
fn run_installed_uca_carrier_command(
    path: &Path,
    profile_sha256: &str,
    identity: TransportIdentity,
    signed: &Path,
    submit: bool,
    application: bool,
    before_send: Option<BeforeSend>,
    mut report: DiscoveryReport,
) -> Result<serde_json::Value> {
    use super::super::uca_write::{self, Outcome};
    use novovm_protocol::native_query::Answer;

    let (mut profile, domain, _) = installed_chain_profile(path, Some(profile_sha256))?;
    ensure!(
        super::super::uca_write::supports_command(profile.protocol, application),
        "UCA command carrier is unavailable for this protocol"
    );
    let validators = &profile
        .verification
        .as_ref()
        .context("installed validator pins")?
        .validators;
    let validator_keys: Vec<_> = validators
        .iter()
        .map(|validator| validator.transport_public_key.clone())
        .collect();
    ensure!(
        !validators.iter().any(|validator| {
            validator.public_key == identity.public_key()
                || validator.transport_public_key == identity.public_key()
        }),
        "ordinary UCA commands require a nonvalidator transport identity"
    );
    profile.lookup_transport_keys = validator_keys.clone();
    profile.native_query_peers.clear();
    profile.validate()?;
    let base = profile_base(path)?;
    use std::io::Read as _;
    let mut raw = Vec::new();
    fs::File::open(signed)?
        .take(novovm_protocol::native_economics::reward::packet::MAX_PACKET as u64 + 1)
        .read_to_end(&mut raw)?;
    let pins = (domain.chain_id, domain.genesis, domain.protocol);
    uca_write::command_query(&raw, application, pins)?;
    let seeds = read_seeds(base, &profile);
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let owner = bind_carrier(profile.carrier_config()?).await?;
            let result = async {
                let retained =
                    chain_sync::retained_command_locators(&profile, &identity).unwrap_or_default();
                let public_id = novovm_network::discovery_control::public_read_locator_id_v1(pins);
                let now = wall_ms()?;
                let reusable = report.records.values().any(|record| {
                    record.record_id == native_locator_id_v1(pins)
                        && validator_keys.contains(&record.relay_public_key)
                        && record.issued_at_ms <= now && now < record.expires_at_ms
                        && IrohServiceEndpointV1::from_record(record).is_ok()
                });
                if !reusable {
                    match collect_routes(&owner, identity.clone(), &profile, seeds, true).await {
                        Ok(next) => {
                            report.conflicting_locator_keys.extend(next.conflicting_locator_keys);
                            for key in report.conflicting_locator_keys.keys() {
                                report.records.remove(key);
                            }
                            for record in next.records.into_values() {
                                report.record_locator("carrier lookup", record, &public_id);
                            }
                        }
                        Err(_) if !retained.is_empty() => {}
                        Err(error) => return Err(error),
                    }
                }
                for record in retained {
                    report.record_locator("verified checkpoint", record, &public_id);
                }
                let records = report.records;
                owner
                    .with_continuous_service_v4(
                        || Ok(()),
                        |scope| {
                            Box::pin(async move {
                                let mut terminal = None;
                                let mut eligible = None;
                                for key in &validator_keys {
                                    let now = wall_ms()?;
                                    let Some(record) = records.get(key).filter(|r| {
                                        r.issued_at_ms <= now && now < r.expires_at_ms
                                            && r.record_id == native_locator_id_v1(pins)
                                    }) else {
                                        continue;
                                    };
                                    let Ok(Outcome::Status(status)) = uca_write::exchange(
                                        scope,
                                        record,
                                        &identity,
                                        pins,
                                        &raw,
                                        application,
                                        false,
                                    )
                                    .await
                                    else {
                                        continue;
                                    };
                                    if uca_write::finalized(&status) || uca_write::pending(&status)
                                    {
                                        return Ok(Outcome::Status(status));
                                    }
                                    if uca_write::may_submit(&status) {
                                        eligible.get_or_insert((record, status));
                                    } else {
                                        terminal.get_or_insert(status);
                                    }
                                }
                                if let Some(status) = terminal {
                                    return Ok(Outcome::Status(status));
                                }
                                let (record, status) = eligible
                                    .context("no authenticated signed NOVONET UCA command route")?;
                                if submit {
                                    ensure!(wall_ms()? < record.expires_at_ms, "expired UCA command locator");
                                    if let Some(commit) = before_send {
                                        if !matches!(&*status, Answer::UcaRegistration(novovm_protocol::native_query::RegistrationStatusV1::NotRecent)) {
                                            return Ok(Outcome::Status(status));
                                        }
                                        commit()?;
                                    }
                                    // One attempt only. An ambiguous stream closure never causes a second send.
                                    uca_write::exchange(
                                        scope,
                                        record,
                                        &identity,
                                        pins,
                                        &raw,
                                        application,
                                        true,
                                    )
                                    .await
                                } else {
                                    Ok(Outcome::Status(status))
                                }
                            })
                        },
                    )
                    .await
            }
            .await;
            let closed = owner.close().await;
            let outcome = result?;
            closed?;
            Ok::<_, anyhow::Error>(outcome)
        })?;
    let result = match result {
        Outcome::DeliveryOnly => serde_json::json!({
            "kind":"transport_delivery_only", "finalized":false, "retain_signed_input":true,
        }),
        Outcome::Status(status) => match *status {
            Answer::UcaRegistration(value) => serde_json::json!({
                "kind":"node_observation", "answer":{"UcaRegistration":value},
                "independently_verified_finality":false,
            }),
            Answer::UcaApplicationCommand(value) => serde_json::json!({
                "kind":"node_observation", "answer":{"UcaApplicationCommand":value},
                "independently_verified_finality":false,
            }),
            _ => anyhow::bail!("unexpected signed UCA command status"),
        },
        Outcome::Busy => anyhow::bail!("authenticated NOVONET UCA command route is backpressured"),
        Outcome::Unavailable => {
            anyhow::bail!("authenticated NOVONET UCA command route is unavailable")
        }
    };
    Ok(serde_json::json!({
        "scope":"native_sdk_operator_v1", "chain_id":pins.0, "genesis":pins.1, "protocol":pins.2,
        "transport":"novonet_bound_carrier", "result":result,
    }))
}

async fn bind_carrier(carrier: IrohConfigV1) -> Result<IrohEndpointOwnerV1> {
    tokio::time::timeout(
        Duration::from_secs(8),
        IrohEndpointOwnerV1::bind(carrier, || Ok(())),
    )
    .await
    .context("NOVONET carrier start deadline")?
}

async fn collect(
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
    profile: &Profile,
    seeds: SeedInputs,
) -> Result<DiscoveryReport> {
    collect_routes(owner, identity, profile, seeds, false).await
}

async fn collect_routes(
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
    profile: &Profile,
    seeds: SeedInputs,
    validator_only: bool,
) -> Result<DiscoveryReport> {
    let candidates = prepare_seed_candidates(profile, &identity, seeds)?;
    let mut lookups = InstalledLookups::new(profile);
    // Command admission accepts validator pins only. Still collect BOTH
    // signed sources for conflict handling and pre-submit status checks.
    if validator_only {
        lookups.approved_relays.clear();
    }
    let source_budget = INSTALLED_SOURCE_BUDGET * 2;
    owner
        .with_operation(
            IrohControlV1::new(
                Instant::now() + source_budget + Duration::from_secs(2),
                || Ok(()),
            )?,
            |scope| {
                Box::pin(lookup_sources(
                    scope,
                    identity,
                    lookups,
                    candidates,
                    source_budget,
                ))
            },
        )
        .await
}

struct SeedCandidates {
    preferred: DialCandidate,
    fallback: Option<DialCandidate>,
}

impl SeedCandidates {
    fn routes(&self) -> impl Iterator<Item = &DialCandidate> {
        std::iter::once(&self.preferred).chain(&self.fallback)
    }
}

fn prepare_seed_candidates(
    profile: &Profile,
    identity: &TransportIdentity,
    seeds: SeedInputs,
) -> Result<[Result<SeedCandidates>; 2]> {
    ensure!(
        profile
            .lookup_transport_keys
            .iter()
            .all(|key| key != identity.public_key()),
        "ordinary device custody overlaps an installed service pin"
    );
    prepare_directory_sources(profile, identity, seeds)
}

fn prepare_directory_sources(
    profile: &Profile,
    identity: &TransportIdentity,
    seeds: SeedInputs,
) -> Result<[Result<SeedCandidates>; 2]> {
    let pins = profile.pins();
    let wall = wall_ms()?;
    let accept = |record: Result<PeerSignedRelayRecordV1>, seed: &SeedPin| {
        let installed = |route: &IrohAddressV1| DialCandidate {
            key: seed.transport_key.clone(),
            route: route.clone(),
            source: "installed_contact",
            sequence: 0,
        };
        record
            .and_then(|record| {
                ensure!(
                    record.relay_public_key == seed.transport_key,
                    "bootstrap locator signer differs from installed pin"
                );
                let expired = record.expires_at_ms <= wall;
                let mut preferred = seed_candidate(record, pins, identity, wall)?;
                ensure!(
                    preferred
                        .route
                        .relays
                        .iter()
                        .all(|r| profile.relays.contains(r)),
                    "bootstrap locator uses an unapproved relay"
                );
                if expired {
                    if let Some(contact) = &seed.contact {
                        // Keep the installed endpoint and prefer its coordinates.
                        // Never renew a service lease or dial a superseded endpoint key.
                        let mut current = installed(contact);
                        if let Some(merged) = merge_installed_contact(contact, &preferred.route) {
                            current.route = merged;
                        }
                        return Ok(SeedCandidates {
                            preferred: current,
                            fallback: None,
                        });
                    }
                }
                let fallback = seed.contact.as_ref().and_then(|contact| {
                    if let Some(route) = merge_installed_contact(&preferred.route, contact) {
                        preferred.route = route;
                        None
                    } else {
                        Some(installed(contact))
                    }
                });
                Ok(SeedCandidates {
                    preferred,
                    fallback,
                })
            })
            .or_else(|error| {
                let Some(contact) = &seed.contact else {
                    return Err(error);
                };
                Ok(SeedCandidates {
                    preferred: installed(contact),
                    fallback: None,
                })
            })
    };
    let [first, second] = seeds;
    let (first, second) = (
        accept(first, &profile.seeds[0]),
        accept(second, &profile.seeds[1]),
    );
    if let (Ok(first), Ok(second)) = (&first, &second) {
        ensure!(
            first.routes().all(|left| second
                .routes()
                .all(|right| left.route.endpoint_key != right.route.endpoint_key)),
            "installed discovery requires distinct source identities and endpoints"
        );
    }
    ensure!(
        profile
            .seeds
            .iter()
            .all(|seed| seed.transport_key != identity.public_key()),
        "directory client custody overlaps a bootstrap service pin"
    );
    Ok([first, second])
}

/// Pair coordinates for the same endpoint when they all fit in a single dial.
/// Keep the original routes available for bounded fallback on overflow.
fn merge_installed_contact(
    route: &IrohAddressV1,
    contact: &IrohAddressV1,
) -> Option<IrohAddressV1> {
    if route.endpoint_key != contact.endpoint_key {
        return None;
    }
    Some(IrohAddressV1 {
        endpoint_key: route.endpoint_key,
        direct: merge_coordinates(&route.direct, &contact.direct, 8)?,
        relays: merge_coordinates(&route.relays, &contact.relays, 4)?,
    })
}

fn merge_coordinates<T: Clone + PartialEq>(
    signed: &[T],
    installed: &[T],
    limit: usize,
) -> Option<Vec<T>> {
    let mut merged = Vec::with_capacity(limit);
    for address in signed.iter().chain(installed) {
        if merged.contains(address) {
            continue;
        }
        if merged.len() == limit {
            return None;
        }
        merged.push(address.clone());
    }
    Some(merged)
}

fn seed_candidate(
    record: PeerSignedRelayRecordV1,
    pins: Pins,
    identity: &TransportIdentity,
    wall: u64,
) -> Result<DialCandidate> {
    let mut seed = Seed::new(PathBuf::new(), Instant::now(), 0);
    Discovery::update_seed(&mut seed, &record, pins, identity, wall)?;
    seed.dial_candidate(wall)?
        .context("installed bootstrap is unavailable")
}

struct InstalledLookups {
    pins: Pins,
    fixed: Vec<Vec<u8>>,
    approved_relays: Vec<String>,
    voting_keys: BTreeSet<Vec<u8>>,
    peers: Vec<DialCandidate>,
}

impl InstalledLookups {
    fn new(profile: &Profile) -> Self {
        Self {
            pins: profile.pins(),
            fixed: profile.lookup_transport_keys.clone(),
            peers: profile
                .discovery_peers
                .iter()
                .map(|p| DialCandidate {
                    key: p.transport_key.clone(),
                    route: p.contact.clone(),
                    source: "installed_peer",
                    sequence: 0,
                })
                .collect(),
            approved_relays: if profile.public_read_referrals() {
                profile.relays.clone()
            } else {
                Vec::new()
            },
            voting_keys: profile
                .verification
                .iter()
                .flat_map(|v| &v.validators)
                .map(|v| v.public_key.clone())
                .collect(),
        }
    }

    fn accepts_public_reader(&self, record: &PeerSignedRelayRecordV1, client_key: &[u8]) -> bool {
        let peer = &record.relay_public_key;
        peer != client_key
            && !self.voting_keys.contains(peer)
            && !self.fixed.contains(peer)
            && IrohServiceEndpointV1::from_record(record).is_ok_and(|endpoint| {
                endpoint
                    .address
                    .relays
                    .iter()
                    .any(|relay| chain_sync::approved_read_relay(&self.approved_relays, relay))
            })
    }
}

async fn lookup_sources(
    scope: &IrohScopeV1,
    identity: TransportIdentity,
    plan: InstalledLookups,
    [first, second]: [Result<SeedCandidates>; 2],
    source_budget: Duration,
) -> Result<DiscoveryReport> {
    let failures = Arc::new(NetworkFailures::default());
    let pins = plan.pins;
    let sample = !plan.approved_relays.is_empty();
    let client_key = identity.public_key().to_vec();
    let lookup = |candidate: Result<SeedCandidates>, identity, lookups, failures| async move {
        let SeedCandidates {
            preferred,
            fallback,
        } = candidate?;
        let source = fingerprint(&preferred.key);
        // Give the installed fallback time within the same source deadline.
        // Only the first successful authenticated lookup supplies records.
        let source_deadline = Instant::now() + source_budget;
        let reader = || Exchange::Reader {
            source_deadline,
            sample,
        };
        let records = tokio::time::timeout_at(source_deadline.into(), async {
            let Some(fallback) = fallback else {
                return query(
                    scope,
                    identity,
                    preferred,
                    pins,
                    reader(),
                    lookups,
                    failures,
                )
                .await;
            };
            let mut preferred = std::pin::pin!(query(
                scope,
                identity.clone(),
                preferred,
                pins,
                reader(),
                lookups.clone(),
                failures.clone(),
            ));
            let mut fallback = std::pin::pin!(query(
                scope,
                identity,
                fallback,
                pins,
                reader(),
                lookups,
                failures,
            ));
            // Expiring the head start leaves the preferred future alive.
            let (result, remaining, finished) = match tokio::time::timeout(
                source_budget.min(INSTALLED_SOURCE_BUDGET) / 2,
                &mut preferred,
            )
            .await
            {
                Ok(result) => (result, fallback.as_mut(), "signed locator"),
                Err(_) => tokio::select! {
                    result = &mut preferred => (result, fallback.as_mut(), "signed locator"),
                    result = &mut fallback => (result, preferred.as_mut(), "fixed contact"),
                },
            };
            match result {
                Ok(records) => Ok(records),
                Err(error) => remaining.await.with_context(|| {
                    format!("remaining bootstrap route after {finished} failed: {error:#}")
                }),
            }
        })
        .await
        .with_context(|| format!("bootstrap {source} exceeded its lookup deadline"))?
        .with_context(|| format!("bootstrap {source}"))?;
        Ok::<_, anyhow::Error>((source, records))
    };
    let observed = async |name, future| {
        let result = future.await;
        chain_sync::recovery::mark(name);
        result
    };
    // An independent peer can answer even when neither original source is
    // reachable. Share the existing deadline, without multiplying timeouts.
    let neighbors = async {
        let deadline = Instant::now() + source_budget;
        let mut replies = Vec::new();
        for (index, peer) in plan.peers.iter().enumerate() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            if peer.key == client_key {
                continue;
            }
            let budget = remaining / (plan.peers.len() - index) as u32;
            let attempt = lookup(
                Ok(SeedCandidates {
                    preferred: peer.clone(),
                    fallback: None,
                }),
                identity.clone(),
                plan.fixed.clone(),
                failures.clone(),
            );
            if let Ok(result) = tokio::time::timeout(budget, attempt).await {
                let complete = result.as_ref().is_ok_and(|(_, r)| {
                    r.records.iter().any(|record| {
                        record.record_id == native_locator_id_v1(pins)
                            && plan.fixed.contains(&record.relay_public_key)
                            && (sample
                                || novovm_network::discovery_control::native_chain_query_address(
                                    record,
                                )
                                .is_ok_and(|address| address.is_some()))
                    })
                });
                replies.push(result);
                if complete {
                    break;
                }
            }
        }
        replies
    };
    let (primary, secondary, additional) = tokio::join!(
        observed(
            "primary_end",
            lookup(
                first,
                identity.clone(),
                plan.fixed.clone(),
                failures.clone()
            )
        ),
        observed(
            "secondary_end",
            lookup(
                second,
                identity.clone(),
                plan.fixed.clone(),
                failures.clone()
            )
        ),
        neighbors,
    );
    let mut report = DiscoveryReport::default();
    let mut errors = Vec::new();
    let public_id = novovm_network::discovery_control::public_read_locator_id_v1(pins);
    let wall = wall_ms()?;
    for result in [primary, secondary].into_iter().chain(additional) {
        let (source, records) = match result {
            Ok(found) => found,
            Err(error) => {
                errors.push(format!("{error:#}"));
                continue;
            }
        };
        report.sources.push(source.clone());
        if let Some(path) = records.path_at_authentication {
            report.paths_at_authentication.insert(source.clone(), path);
        }
        if let Some(status) = records.referral_status {
            report.referral_status.insert(source.clone(), status);
        }
        report.locators_by_source.entry(source.clone()).or_default();
        for record in records
            .records
            .into_iter()
            .filter(|record| record.expires_at_ms > wall)
        {
            if record.record_id == public_id && !plan.accepts_public_reader(&record, &client_key) {
                continue;
            }
            report.record_locator(&source, record, &public_id);
        }
    }
    ensure!(
        !report.sources.is_empty(),
        "no authenticated NOVONET bootstrap: {}",
        errors.join("; ")
    );
    Ok(report)
}
