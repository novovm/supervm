//! Issue the existing installed-client profile directly from verified genesis.
use super::*;
use crate::native_pipeline::service::{
    config::{
        is_economic_genesis_protocol, phone_recovery_genesis_protocol_commitment,
        uca_genesis::{UcaGenesisManifestV2, VerifiedUcaGenesisV2},
    },
    native_genesis_parent,
};
use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade};
use novovm_relay::transport_identity::QualifiedTransportVerifier;
use std::path::Component;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GenesisDiscoveryInput {
    library: PathBuf,
    library_sha256: String,
    nameserver: IpAddr,
    #[serde(default)]
    secondary_nameserver: Option<IpAddr>,
    #[serde(default)]
    https_nameservers: Vec<HttpsNameserverV1>,
    relays: Vec<String>,
    seeds: [SeedPin; 2],
    #[serde(default)]
    discovery_peers: Vec<PeerContact>,
    lookup_transport_keys: Vec<Vec<u8>>,
    #[serde(default)]
    native_query_peers: Vec<NativeQueryPeer>,
}

/// Write the same portable profile read by installed desktop and mobile clients.
/// Verify locator signatures using the qualified host library, and hash the actual
/// bundled target library as bytes so cross-platform issuance does not load it.
pub fn write_economic_genesis_discovery_profile(
    manifest: &UcaGenesisManifestV2,
    genesis: &VerifiedUcaGenesisV2,
    host: &AoemExecFacade,
    input: &Path,
    output: &Path,
) -> Result<[u8; 32]> {
    let config = &manifest.genesis;
    // Select the same transcript as native-genesis approval verification.
    // The legacy hash omits the B2 program pins and treasury controller.
    let version = if config.protocol_commitment == phone_recovery_genesis_protocol_commitment() {
        4
    } else {
        2
    };
    ensure!(
        is_economic_genesis_protocol(config.protocol_commitment)
            && manifest.signing_domain_for_version(version)? == genesis.signing_domain(),
        "discovery profile requires the same verified economic genesis"
    );
    let routes: GenesisDiscoveryInput = read_document(input)?;
    let (validators, _) = config.validated_allocations()?;
    let anchor = native_genesis_parent(genesis.state().root());
    let profile = Profile {
        chain_id: config.chain_id,
        genesis: genesis.signing_domain(),
        protocol: config.protocol_commitment,
        library: routes.library,
        library_sha256: routes.library_sha256,
        nameserver: routes.nameserver,
        secondary_nameserver: routes.secondary_nameserver,
        https_nameservers: routes.https_nameservers,
        relays: routes.relays,
        seeds: routes.seeds,
        discovery_peers: routes.discovery_peers,
        lookup_transport_keys: routes.lookup_transport_keys,
        native_query_peers: routes.native_query_peers,
        verification: Some(VerificationPins {
            validator_epoch: config.validator_epoch,
            validator_set_hash: validators.hash(),
            validators: config.validators.clone(),
            trusted_parent: anchor,
            minimum_finalized_checkpoint: None,
        }),
    };
    profile.validate()?;
    ensure!(
        profile.seeds.iter().all(|seed| seed.contact.is_some()),
        "bundled discovery requires two pinned contacts that survive locator expiry"
    );
    profile.verification_domain()?;
    validate_parent(&anchor)?;
    ensure!(
        portable_path(&profile.library)
            && profile
                .seeds
                .iter()
                .filter_map(|seed| seed.locator.as_deref())
                .all(|path| { portable_path(path) && path.components().count() == 1 }),
        "bundled library must use a relative path and seed locators must be local filenames"
    );
    let base = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let target = base.join(&profile.library);
    ensure!(
        fs::metadata(&target)?.is_file(),
        "bundled AOEM must be a regular file"
    );
    let mut target_sha256 = Sha256::new();
    std::io::copy(&mut fs::File::open(&target)?, &mut target_sha256)?;
    ensure!(
        format!("{:x}", target_sha256.finalize()) == profile.library_sha256,
        "bundled AOEM SHA-256 differs from its reviewed digest"
    );
    if profile.seeds.iter().any(|seed| seed.locator.is_some()) {
        let runtime = host.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let verifier = QualifiedTransportVerifier::from_runtime(&runtime)?;
        validate_release_bootstraps_with(base, &profile, &verifier)?;
    }

    let bytes = serde_json::to_vec(&profile)?;
    ensure!(
        bytes.len() <= MAX_CONFIG,
        "installed profile exceeds configuration budget"
    );
    let mut staged = tempfile::NamedTempFile::new_in(base)?;
    staged.write_all(&bytes)?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(output)?;
    Ok(Sha256::digest(&bytes).into())
}

fn portable_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
