//! Explicit experimental profile; no fixture accounts, signer, chain or AOEM path.
use crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy;
use crate::native_pipeline::business::nov_transfer_batch::{
    program_id, receipt_codec, SEMANTIC_VERSION,
};
use crate::native_pipeline::business::quoted_transfer::Account;
use crate::native_pipeline::consensus::native::ValidatorTransportBindings;
use crate::native_pipeline::consensus::wire::{Hash, Validator, ValidatorSet};
use crate::native_pipeline::state::tree::{StagedStateUpdate, StateChange};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type ValidatedGenesisAllocations = Vec<(Account, u128)>;

#[cfg(test)]
pub(crate) mod test_asset_genesis;
#[cfg(test)]
pub(crate) mod test_custody;
pub mod uca_genesis;

pub const PROFILE: &str = "native-resident-udp-v1";
/// Existing original node tick mode, not another bootstrap/runtime mode.
pub const ORIGINAL_PROFILE: &str = "native_execution_tick";

/// Bounded local JSON document, not canonical wire or an economic capacity
/// limit. Large initialization material uses bounded external pages instead of
/// enlarging this deployment document or imposing a total-account ceiling.
pub const MAX_STARTUP_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

/// Local deployment settings do not enter the genesis commitment.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentConfig {
    pub profile: String,
    pub library: PathBuf,
    pub database: PathBuf,
    /// Historical test observer only. The native release needs no HTTP address.
    #[serde(default)]
    pub rpc_addr: Option<SocketAddr>,
    pub signing_key_file: PathBuf,
    pub transport_key_file: PathBuf,
    pub key_storage: NodeKeyStorage,
    pub udp_addr: SocketAddr,
    pub peers: Vec<NativePeerConfig>,
    /// Local NOVONET policy for NAT peers whose full transport identity is
    /// already genesis-bound. Only fresh authenticated traffic may install a
    /// changed source; omission retains strict configured-address pinning.
    #[serde(default)]
    pub learn_authenticated_peer_routes: bool,
    /// Local NOVONET routing settings, shared by console and SCM.
    /// Required for V14 runtime startup. Offline initialization and historical
    /// protocols do not need a NOVONET configuration.
    #[serde(default)]
    pub novonet_config_file: Option<PathBuf>,
    /// Explicit bounded key-possession admission, never a client allowlist.
    /// Zero preserves the old validator-only deployment contract.
    #[serde(default)]
    pub native_client_limit: usize,
    /// Enables disclosure of the complete ordered asset receipts in a block.
    #[serde(default)]
    pub public_asset_receipt_proofs: bool,
    /// Publish ordered signed bodies from the durable original-chain archive.
    #[serde(default)]
    pub public_finalized_bodies: bool,
    /// Local disclosure authority for exact finalized bodies. These recipients
    /// never affect NOVONET admission, discovery, voting or ordinary reads.
    #[serde(default)]
    pub scoped_finalized_body_reads: BTreeMap<u64, ScopedFinalizedBodyRead>,
    /// Scoped NUAP disclosure in an isolated qualification domain only.
    #[serde(default)]
    pub qualification_body_read: Option<QualificationBodyRead>,
    /// Enables export of raw native tree data reachable from the published state root.
    #[serde(default)]
    pub public_state_sync: bool,
    pub genesis: GenesisConfig,
    /// Explicitly pinned new-domain UCA initialization, not an asset ingress
    /// switch. Omission preserves the original development reference contract.
    #[serde(default)]
    pub uca_initialization: Option<uca_genesis::UcaInitializationConfigV2>,
    #[serde(default)]
    pub business_activation:
        Option<crate::native_pipeline::consensus::business_activation::BusinessActivationConfig>,
    /// AOEM ingress workers, not the V2 semantic callback pool size. The latter
    /// uses AOEM_SEMANTIC_GRAPH_V2_WORKERS (or available parallelism) at context
    /// creation. Co-located validators need an explicit process resource budget;
    /// changing this field alone does not partition their compute pools.
    pub workers: u32,
    /// Local explicit backend; old configurations preserve the measured CPU path.
    #[serde(default)]
    pub execution_backend: crate::native_pipeline::pipeline::ExecutionBackend,
    /// Signature execution policy, independent of business execution. Auto
    /// keeps AOEM's qualified default; explicit GPU is required, never fallback.
    #[serde(default)]
    pub signature_backend: novovm_exec::pq_signature::MldsaVerificationBackendV1,
    pub batch_size: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedFinalizedBodyRead {
    pub block_hash: Hash,
    pub readers: BTreeSet<String>,
}

impl ScopedFinalizedBodyRead {
    fn validate(&self, height: u64) -> Result<()> {
        ensure!(
            height > 0 && self.block_hash != [0; 32] && !self.readers.is_empty(),
            "scoped body disclosure requires an exact finalized block and recipients"
        );
        ensure!(
            self.readers.iter().all(|peer| canonical_body_reader(peer)),
            "scoped body disclosure requires canonical ML-DSA-65 transport peer IDs"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationBodyRead {
    pub chain_id: u64,
    pub genesis: Hash,
    pub reader: String,
    pub first_height: u64,
    pub last_height: u64,
    pub valid_from_ms: u64,
    pub expires_ms: u64,
}

impl QualificationBodyRead {
    fn validate(
        &self,
        domain: &GenesisConfig,
        public: bool,
        scoped: &BTreeMap<u64, ScopedFinalizedBodyRead>,
    ) -> Result<()> {
        ensure!(
            ((domain.identity_only() && domain.allocations.is_empty())
                || (domain.isolated_v4() && !domain.allocations.is_empty()))
                && domain.chain_id == self.chain_id
                && domain.genesis_config_commitment == self.genesis
                && !public
                && self.first_height > 0
                && self.last_height >= self.first_height
                && self.valid_from_ms > 0
                && self.expires_ms > self.valid_from_ms
                && canonical_body_reader(&self.reader)
                && scoped
                    .range(self.first_height..=self.last_height)
                    .next()
                    .is_none(),
            "invalid or overlapping NUAP qualification disclosure"
        );
        Ok(())
    }

    pub(super) fn permits(&self, peer: Option<&str>, height: u64, now_ms: u64) -> bool {
        peer == Some(self.reader.as_str())
            && (self.first_height..=self.last_height).contains(&height)
            && (self.valid_from_ms..self.expires_ms).contains(&now_ms)
    }
}

fn canonical_body_reader(peer: &str) -> bool {
    peer.strip_prefix("novovm-mldsa65:").is_some_and(|id| {
        id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

/// Test-driver input only; the running node reads the typed configuration,
/// never this environment variable. Does not select an algorithm or bypass.
#[cfg(test)]
pub(crate) fn test_signature_backend(
) -> Result<novovm_exec::pq_signature::MldsaVerificationBackendV1> {
    let value =
        std::env::var("NOVOVM_RESIDENT_TEST_SIGNATURE_BACKEND").unwrap_or_else(|_| "auto".into());
    serde_json::from_value(serde_json::Value::String(value))
        .context("invalid explicit resident test signature backend")
}

/// Explicit key custody, never a fallback after protected-key failure. Raw
/// material is retained only for existing development/test tooling; managed
/// deployment requires ProtectedV1 under its actual runtime account.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeKeyStorage {
    RawDevelopment,
    ProtectedV1,
}

/// Local pinned validator routes for this development profile, not a global
/// NOVONET admission list. Transport endpoints do not enter consensus hashes.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativePeerConfig {
    /// ML-DSA-65 validator identity, not the independent UDP transport key.
    pub public_key: Vec<u8>,
    pub address: SocketAddr,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenesisConfig {
    pub chain_id: u64,
    pub validator_epoch: u64,
    pub protocol_commitment: Hash,
    pub genesis_config_commitment: Hash,
    pub timestamp_unix_ms: u64,
    pub validators: Vec<GenesisValidator>,
    pub allocations: Vec<GenesisAllocation>,
    pub policy: DirectNovFeePolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenesisValidator {
    pub public_key: Vec<u8>,
    pub transport_public_key: Vec<u8>,
    pub weight: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenesisAllocation {
    pub account_hex: String,
    /// Canonical base-10 NOV base units, avoiding JSON floating-point loss.
    pub amount: String,
}

/// Changes to this selected protocol require an explicit version/pin, never a
/// re-labelled old V3 certificate or an arbitrary supplied commitment.
pub fn protocol_commitment() -> Hash {
    let mut hash = Sha256::new();
    hash.update(
        b"novovm/native-resident-v1/round-bft-v2-mldsa65/candidate-store-v1/transport-binding-v3-mldsa65/handshake-v2-mldsa65/fixed-nov-1e17/asset-accounts-nuas-v2\0",
    );
    hash.update(program_id());
    hash.update(SEMANTIC_VERSION.to_be_bytes());
    hash.update(receipt_codec());
    hash.finalize().into()
}

/// Domain of the approved two-allocation genesis. The legacy domain remains
/// available for independent verification of certificates already produced.
pub fn economic_genesis_protocol_commitment() -> Hash {
    use novovm_protocol::native_economics::{GENESIS_ALLOCATION_ATOMS, USD_MICROS_PER_DOLLAR};

    let mut hash = Sha256::new();
    hash.update(b"novovm/native-resident/economic-genesis-uca-proof-position-v2\0");
    hash.update(b"economic-enrollment-owner-device-grants-v1\0");
    hash.update(b"economic-enrollment-canonical-voucher-v1\0");
    hash.update(protocol_commitment());
    hash.update(GENESIS_ALLOCATION_ATOMS.to_be_bytes());
    hash.update(USD_MICROS_PER_DOLLAR.to_be_bytes());
    hash.finalize().into()
}

/// New economic genesis profile. Past V12 chains keep their original protocol
/// and application effects, even when read by a newer binary.
pub fn phone_replacement_genesis_protocol_commitment() -> Hash {
    let mut hash = Sha256::new();
    hash.update(b"novovm/native-resident/economic-genesis-phone-replacement/v1\0");
    hash.update(economic_genesis_protocol_commitment());
    hash.finalize().into()
}

pub fn phone_recovery_genesis_protocol_commitment() -> Hash {
    let mut hash = Sha256::new();
    hash.update(b"novovm/native-resident/economic-genesis-phone-recovery/v1\0");
    hash.update(phone_replacement_genesis_protocol_commitment());
    hash.finalize().into()
}

pub fn is_economic_genesis_protocol(protocol: Hash) -> bool {
    protocol == economic_genesis_protocol_commitment()
        || protocol == phone_replacement_genesis_protocol_commitment()
        || protocol == phone_recovery_genesis_protocol_commitment()
}

impl ResidentConfig {
    pub(crate) fn historical_http_addr(&self) -> Result<Option<SocketAddr>> {
        ensure!(self.rpc_addr.is_none() || cfg!(feature = "historical-http"),
            "HTTP/JSON-RPC is excluded from the native release; remove rpc_addr (historical comparisons require historical-http)");
        Ok(self.rpc_addr)
    }
    pub fn load(path: &Path) -> Result<Self> {
        let config = Self::read_config(path)?;
        config.validate()?;
        Ok(config)
    }

    pub(super) fn read_config(path: &Path) -> Result<Self> {
        Self::read_config_with_pin(path, None)
    }

    pub fn load_pinned(path: &Path, sha256: [u8; 32]) -> Result<Self> {
        let config = Self::read_config_with_pin(path, Some(sha256))?;
        config.validate()?;
        Ok(config)
    }

    pub(super) fn read_config_with_pin(path: &Path, sha256: Option<[u8; 32]>) -> Result<Self> {
        let path = path
            .canonicalize()
            .context("resolve resident configuration")?;
        let mut bytes = Vec::new();
        std::fs::File::open(&path)?
            .take((MAX_STARTUP_DOCUMENT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_STARTUP_DOCUMENT_BYTES,
            "resident configuration exceeds bounded startup document size"
        );
        if let Some(expected) = sha256 {
            ensure!(
                <[u8; 32]>::from(Sha256::digest(&bytes)) == expected,
                "resident configuration SHA-256 mismatch"
            );
        }
        let mut config: Self =
            serde_json::from_slice(&bytes).context("decode resident configuration")?;
        let base = path.parent().context("configuration has no directory")?;
        for target in [
            &mut config.library,
            &mut config.database,
            &mut config.signing_key_file,
            &mut config.transport_key_file,
        ] {
            resolve_relative(base, target);
        }
        if let Some(network) = &mut config.novonet_config_file {
            resolve_relative(base, network);
        }
        if let Some(initialization) = &mut config.uca_initialization {
            initialization.hydrate_pages_with_genesis(base, &mut config.genesis)?;
        }
        config.normalize_native_paths();
        Ok(config)
    }

    pub(super) fn normalize_native_paths(&mut self) {
        for target in [
            &mut self.library,
            &mut self.database,
            &mut self.signing_key_file,
            &mut self.transport_key_file,
        ] {
            *target = native_path(target);
        }
        if let Some(network) = &mut self.novonet_config_file {
            *network = native_path(network);
        }
    }

    /// The original startup check for all resident and managed node entry points.
    /// An offline initializer continues to use the ordinary config validation.
    pub fn validate_node_startup(&self) -> Result<()> {
        self.v14_node_startup().map(|_| ())
    }

    pub(super) fn v14_node_startup(&self) -> Result<Option<super::node_admission::V14NodeStartup>> {
        if self.genesis.protocol_commitment != phone_recovery_genesis_protocol_commitment() {
            return Ok(None);
        }
        ensure!(
            self.profile == ORIGINAL_PROFILE && self.rpc_addr.is_none(),
            "V14 requires the original native tick without the historical HTTP adapter"
        );
        #[cfg(feature = "iroh-transport")]
        {
            use super::node_admission::V14NodeStartup;
            let network = self
                .novonet_config_file
                .as_deref()
                .context("V14 requires NOVONET identity or bootstrap configuration")?;
            let network = super::network::Config::load(network)?;
            let address = network.publication_uca(self.genesis.protocol_commitment)?;
            Ok(Some(address.map_or(
                V14NodeStartup::Bootstrap,
                V14NodeStartup::Authorized,
            )))
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("V14 requires the NOVONET transport feature");
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_manifest()?;
        ensure!(
            self.signing_key_file.is_file() && self.transport_key_file.is_file(),
            "explicit AOEM library or purpose-key file missing"
        );
        Ok(())
    }

    // A detached certificate verifier has no signer. All node/initializer
    // entry points additionally require the two protected custody files.
    pub(super) fn validate_manifest(&self) -> Result<()> {
        if let Some(grant) = &self.qualification_body_read {
            ensure!(
                !self.genesis.isolated_v4() || self.business_activation.is_none(),
                "isolated V4 NUAP qualification requires the original V14 business profile"
            );
            grant.validate(
                &self.genesis,
                self.public_finalized_bodies,
                &self.scoped_finalized_body_reads,
            )?;
        }
        for (&height, access) in &self.scoped_finalized_body_reads {
            access.validate(height)?;
        }
        if let Some(network) = &self.novonet_config_file {
            ensure!(
                cfg!(feature = "iroh-transport"),
                "NOVONET fallback config requires the qualified iroh-transport build"
            );
            ensure!(
                self.profile == ORIGINAL_PROFILE && network.is_absolute() && network.is_file(),
                "NOVONET config requires original native profile and an explicit existing file"
            );
        }
        ensure!(self.key_storage == NodeKeyStorage::ProtectedV1,
            "ML-DSA-65 node startup requires protected purpose custody; raw development keys are retired");
        ensure!(
            self.profile == ORIGINAL_PROFILE || self.profile == PROFILE,
            "configuration must select native_execution_tick or the historical native-resident-udp-v1 profile"
        );
        ensure!(
            self.rpc_addr
                .is_none_or(|address| address.ip().is_loopback()),
            "resident RPC must bind loopback; public authentication is not configured"
        );
        ensure!(
            (1..=256).contains(&self.workers) && (1..=1024).contains(&self.batch_size),
            "resident worker/batch limits out of range"
        );
        ensure!(
            self.library.is_file(),
            "explicit AOEM library or purpose-key file missing"
        );
        ensure!(
            self.database.is_absolute()
                && self.library.is_absolute()
                && self.signing_key_file.is_absolute()
                && self.transport_key_file.is_absolute(),
            "load resident paths relative to their configuration file first"
        );
        ensure!(
            self.signing_key_file != self.transport_key_file,
            "validator and transport custody paths must be distinct"
        );
        ensure!(
            !self.udp_addr.ip().is_multicast(),
            "invalid native bind address"
        );
        ensure!(
            self.peers.len() + 1 == self.genesis.validators.len(),
            "every remote validator route required"
        );
        ensure!(
            !self.learn_authenticated_peer_routes || !self.peers.is_empty(),
            "authenticated route learning requires configured validator peers"
        );
        let mut addresses = BTreeSet::new();
        let mut keys = BTreeSet::new();
        ensure!(
            self.native_client_limit <= 64usize.saturating_sub(self.peers.len()),
            "native client slot bound"
        );
        for peer in &self.peers {
            ensure!(
                peer.address.port() != 0
                    && !peer.address.ip().is_unspecified()
                    && !peer.address.ip().is_multicast(),
                "invalid native remote address"
            );
            ensure!(
                addresses.insert(peer.address) && keys.insert(peer.public_key.clone()),
                "duplicate native peer route"
            );
            ensure!(
                self.genesis
                    .validators
                    .iter()
                    .any(|v| v.public_key == peer.public_key),
                "unconfigured native peer key"
            );
        }
        ensure!(
            !is_economic_genesis_protocol(self.genesis.protocol_commitment)
                || self.uca_initialization.as_ref().is_some_and(|init| {
                    self.business_activation.is_none() || (init.version == 4
                        && self.business_activation.as_ref().is_some_and(|cert|
                            matches!(cert.activation.next.semantic_version, crate::native_pipeline::business::uca_registration::DEFERRED_ENROLLMENT_VERSION | crate::native_pipeline::consensus::business_activation::B2_CAPACITY_VERSION)))
                }),
            "economic genesis requires approved founder initialization and its native first-block rules"
        );
        if self.genesis.identity_only() {
            ensure!(
                self.uca_initialization
                    .as_ref()
                    .is_some_and(|i| i.version == 3)
                    && self.business_activation.is_none(),
                "identity-only qualification requires signed v3 initialization and no activation"
            );
        }
        if let Some(initialization) = &self.uca_initialization {
            initialization.validate_manifest(&self.genesis)?;
        } else {
            self.genesis.validate()?;
        }
        Ok(())
    }
}

fn resolve_relative(base: &Path, path: &mut PathBuf) {
    if path.is_relative() {
        *path = base.join(&*path);
    }
}

// The packaged RocksDB provider joins an ordinary '/LOG' suffix, which must
// not be mixed with Windows canonicalization's verbatim prefix. Preserve the
// exact disk/UNC target with ordinary Win32 syntax; never choose another DB.
pub(crate) fn native_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut parts = path.components();
        let prefix = match parts.next() {
            Some(Component::Prefix(prefix)) => prefix.kind(),
            _ => return path.to_owned(),
        };
        let mut result = match prefix {
            Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", char::from(drive))),
            Prefix::VerbatimUNC(server, share) => {
                let mut unc = PathBuf::from(r"\\");
                unc.push(server);
                unc.push(share);
                unc
            }
            _ => return path.to_owned(),
        };
        for part in parts {
            if part != Component::RootDir {
                result.push(part.as_os_str());
            }
        }
        result
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

/// Separate domain for four-host qualification. Never a legacy or NOV issuance profile.
pub fn identity_only_protocol() -> Hash {
    Sha256::digest(b"NOVOVM/qualification/ml-dsa-65/nuap-only/v1").into()
}

impl GenesisConfig {
    pub(crate) fn isolated_v4(&self) -> bool {
        use novovm_protocol::nov_network as net;
        cfg!(feature = "consensus-qualification")
            && net::ISOLATED_V4
            && self.protocol_commitment == net::PROTOCOL
            && self.chain_id == net::CHAIN_ID
            && self.genesis_config_commitment == net::GENESIS
    }

    pub(crate) fn identity_only(&self) -> bool {
        cfg!(feature = "consensus-qualification")
            && self.protocol_commitment == identity_only_protocol()
    }

    /// Call when authoring the genesis file, then independently distribute/pin
    /// this value on every node. The claimed genesis field is excluded from its
    /// own derivation; validator weights, policy and every allocation are bound.
    pub fn derive_commitment(&self) -> Result<Hash> {
        let (set, state) = self.prepare()?;
        self.commitment(&set, &state)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.genesis_config_commitment == self.derive_commitment()?,
            "resident genesis commitment differs from configured allocations/policy/validators"
        );
        Ok(())
    }

    fn commitment(&self, set: &ValidatorSet, state: &StagedStateUpdate) -> Result<Hash> {
        let mut hash = Sha256::new();
        hash.update(b"novovm/native-resident-v1/genesis\0");
        hash.update(self.chain_id.to_be_bytes());
        hash.update(self.validator_epoch.to_be_bytes());
        hash.update(self.protocol_commitment);
        hash.update(self.timestamp_unix_ms.to_be_bytes());
        hash.update(set.hash());
        hash.update(self.transport_bindings(set)?.canonical_commitment());
        hash.update(state.root());
        Ok(hash.finalize().into())
    }

    pub fn transport_bindings(&self, set: &ValidatorSet) -> Result<ValidatorTransportBindings> {
        ValidatorTransportBindings::new(
            set,
            self.validators
                .iter()
                .map(|v| (v.public_key.clone(), v.transport_public_key.clone())),
        )
    }

    // No historical commitment can authorize a fresh balance tree.
    pub(super) fn prepare(&self) -> Result<(Arc<ValidatorSet>, StagedStateUpdate)> {
        self.validated_allocations()
            .context("direct NOV allocations forbidden on invalid manifest")?;
        anyhow::bail!("direct NOV allocations forbidden; private genesis proof required")
    }

    pub(super) fn economic_genesis_state(&self) -> Result<Option<StateChange>> {
        use novovm_protocol::native_economics::{INITIAL_SUPPLY_ATOMS, USD_MICROS_PER_DOLLAR};

        if !is_economic_genesis_protocol(self.protocol_commitment) {
            return Ok(None);
        }
        // For this protocol domain the manifest orders the founder first and
        // the native treasury second. Both positions are signed below.
        let [founder, treasury] = self.allocations.as_slice() else {
            anyhow::bail!("economic genesis requires exactly two allocations");
        };
        let value = postcard::to_allocvec(&(
            decode_hex(&founder.account_hex)?,
            decode_hex(&treasury.account_hex)?,
            INITIAL_SUPPLY_ATOMS,
            USD_MICROS_PER_DOLLAR,
        ))?;
        Ok(Some(StateChange::Put {
            key: b"novovm/native-economics/genesis/v1".to_vec(),
            value,
        }))
    }

    pub fn economic_treasury_account(
        &self,
    ) -> Result<Option<novovm_protocol::native_query::AccountId>> {
        use novovm_protocol::native_query::AccountId;

        if !is_economic_genesis_protocol(self.protocol_commitment) {
            return Ok(None);
        }
        let [_, treasury] = self.allocations.as_slice() else {
            anyhow::bail!("economic genesis requires exactly two allocations");
        };
        let bytes = decode_hex(&treasury.account_hex)?;
        let treasury = match bytes.len() {
            20 => AccountId::Bytes20(bytes.as_slice().try_into()?),
            32 => AccountId::Bytes32(bytes.as_slice().try_into()?),
            _ => anyhow::bail!("invalid native treasury account"),
        };
        Ok(Some(treasury))
    }

    /// Shared pure validation for manifest commitments and actual staging.
    /// Reviewing a manifest must not construct the entire allocation tree.
    pub(super) fn validated_allocations(
        &self,
    ) -> Result<(Arc<ValidatorSet>, ValidatedGenesisAllocations)> {
        let economic_genesis = is_economic_genesis_protocol(self.protocol_commitment);
        ensure!(self.identity_only() || economic_genesis || self.protocol_commitment == protocol_commitment(), "resident protocol pin mismatch; old V3 and arbitrary protocol domains are not accepted");
        ensure!(
            self.chain_id != 0 && self.validator_epoch != 0 && self.timestamp_unix_ms > 0,
            "invalid resident genesis domain/time"
        );
        ensure!(
            (4..=64).contains(&self.validators.len()),
            "resident profile requires 4..64 explicitly configured validators"
        );
        ensure!(
            self.identity_only() || !self.allocations.is_empty(),
            "resident genesis allocations missing"
        );
        self.policy.validate()?;
        let set = Arc::new(ValidatorSet::new(
            self.chain_id,
            self.validator_epoch,
            1,
            self.validators
                .iter()
                .map(|v| Validator::new(&v.public_key, v.weight))
                .collect::<Result<Vec<_>>>()?,
        )?);
        self.transport_bindings(&set)?;
        if self.identity_only() {
            ensure!(
                (7_000_000_000..8_000_000_000).contains(&self.chain_id)
                    && self.validator_epoch == 1
                    && self.allocations.is_empty()
                    && self.validators.len() == 4
                    && self.validators.iter().all(|v| v.weight == 1),
                "expected four equal qualification validators and zero allocations"
            );
            return Ok((set, Vec::new()));
        }
        let mut allocations = Vec::with_capacity(self.allocations.len());
        let mut accounts = BTreeSet::new();
        let mut supply = 0u128;
        for allocation in &self.allocations {
            let account = Account::try_from(decode_hex(&allocation.account_hex)?)
                .map_err(anyhow::Error::msg)?;
            ensure!(
                accounts.insert(account.clone()),
                "duplicate genesis allocation account"
            );
            let amount: u128 = allocation
                .amount
                .parse()
                .context("genesis amount must be base-10 u128")?;
            ensure!(
                amount > 0 && amount.to_string() == allocation.amount,
                "genesis amount must be positive canonical base-10 units"
            );
            supply = supply
                .checked_add(amount)
                .context("genesis allocation supply overflow")?;
            allocations.push((account, amount));
        }
        if economic_genesis {
            use novovm_protocol::native_economics::{
                GENESIS_ALLOCATION_ATOMS, INITIAL_SUPPLY_ATOMS,
            };

            ensure!(
                allocations.len() == 2
                    && supply == INITIAL_SUPPLY_ATOMS
                    && allocations
                        .iter()
                        .all(|(_, amount)| *amount == GENESIS_ALLOCATION_ATOMS),
                "economic genesis requires 100000000 NOV each for founder and treasury"
            );
        } else {
            crate::native_pipeline::business::fixed_supply::validate_genesis_supply([supply])?;
        }
        Ok((set, allocations))
    }
}

pub(super) fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let text = text.strip_prefix("0x").unwrap_or(text);
    ensure!(
        !text.is_empty() && text.len() <= 64 && text.len().is_multiple_of(2) && text.is_ascii(),
        "expected bounded hexadecimal account/key"
    );
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digit = |b: u8| {
                (b as char)
                    .to_digit(16)
                    .context("invalid hexadecimal account/key")
            };
            Ok(((digit(pair[0])? << 4) | digit(pair[1])?) as u8)
        })
        .collect()
}

#[cfg(test)]
#[path = "config/uca_startup_tests.rs"]
pub(super) mod uca_startup_tests;
#[cfg(all(test, feature = "consensus-qualification"))]
pub(crate) use uca_startup_tests::signed_identity_material;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "consensus-qualification")]
    fn qualification_reads_are_domain_recipient_height_and_time_bound() {
        let mut domain = genesis();
        let reader = format!("novovm-mldsa65:{}", "a".repeat(64));
        let grant = QualificationBodyRead {
            chain_id: domain.chain_id,
            genesis: domain.genesis_config_commitment,
            reader: reader.clone(),
            first_height: 137,
            last_height: 140,
            valid_from_ms: 100,
            expires_ms: 200,
        };
        let mut scoped = BTreeMap::new();
        assert!(grant.validate(&domain, false, &scoped).is_err());
        domain.protocol_commitment = identity_only_protocol();
        domain.allocations.clear();
        assert!(grant.validate(&domain, false, &scoped).is_ok());
        assert!(grant.validate(&domain, true, &scoped).is_err());
        assert!(grant.permits(Some(&reader), 137, 100));
        assert!(grant.permits(Some(&reader), 140, 199));
        assert!(!grant.permits(None, 137, 100));
        assert!(!grant.permits(Some("other"), 137, 100));
        for (height, now) in [(136, 100), (141, 100), (137, 99), (137, 200)] {
            assert!(!grant.permits(Some(&reader), height, now));
        }
        domain.chain_id ^= 1;
        assert!(grant.validate(&domain, false, &scoped).is_err());
        domain.chain_id ^= 1;
        domain.genesis_config_commitment[0] ^= 1;
        assert!(grant.validate(&domain, false, &scoped).is_err());
        domain.genesis_config_commitment[0] ^= 1;
        scoped.insert(
            138,
            ScopedFinalizedBodyRead {
                block_hash: [1; 32],
                readers: [reader].into_iter().collect(),
            },
        );
        assert!(grant.validate(&domain, false, &scoped).is_err());
    }

    pub(super) fn genesis() -> GenesisConfig {
        let policy = DirectNovFeePolicy {
            amount_fee_v3: None,
            quote_ttl_ms: 15_000,
            policy_version: 1,
            policy_source: "default".into(),
            resolution_source: "runtime_state".into(),
            reserve_share_bps: 7000,
            fee_share_bps: 2000,
            risk_buffer_share_bps: 1000,
            min_reserve_bucket_nov: 0,
            min_fee_bucket_nov: 0,
            min_risk_buffer_nov: 1,
            settlement_paused: false,
            redeem_paused: false,
            clearing_enabled: true,
            clearing_daily_nov_hard_limit: 1_000_000,
            clearing_require_healthy_risk_buffer: false,
            clearing_constrained_max_slippage_bps: 500,
            clearing_constrained_daily_usage_bps: 8000,
            clearing_constrained_strategy: "daily_volume_only".into(),
            mapped_asset_auto_heal_rollback_enabled: false,
            mapped_asset_reorg_response_policy: "report_only".into(),
        };
        GenesisConfig {
            chain_id: 71,
            validator_epoch: 1,
            protocol_commitment: protocol_commitment(),
            genesis_config_commitment: [0; 32],
            timestamp_unix_ms: 123,
            policy,
            validators: (1..=4)
                .map(|seed| GenesisValidator {
                    transport_public_key: vec![100 + seed; 1952],
                    // Encoding-only fixture; this is never a qualified signer.
                    public_key: vec![seed; 1952],
                    weight: 1,
                })
                .collect(),
            allocations: vec![
                GenesisAllocation {
                    account_hex: "01".repeat(20),
                    amount: "1000".into(),
                },
                GenesisAllocation {
                    account_hex: "02".repeat(20),
                    amount:
                        (crate::native_pipeline::business::fixed_supply::NOV_FIXED_SUPPLY_BASE_UNITS
                            - 1000)
                            .to_string(),
                },
            ],
        }
    }

    #[test]
    fn genesis3_unknown_protocol_cannot_use_direct_allocations() {
        let mut g = genesis();
        g.protocol_commitment = [255; 32];
        assert!(g
            .prepare()
            .err()
            .unwrap()
            .to_string()
            .contains("direct NOV allocations forbidden"));
    }

    #[test]
    fn pre_amount_fee_protocol_cannot_be_reinterpreted_as_current_genesis() {
        for (version, program, codec) in [
            (
                1u32,
                "novovm/replacement/nov-transfer-complete-effects/v1",
                "novovm/replacement/nov-transfer-receipt/postcard/v1",
            ),
            (
                2u32,
                "novovm/replacement/nov-transfer-complete-effects/v2-amount-fee",
                "novovm/replacement/nov-transfer-receipt/postcard/v2-amount-fee",
            ),
        ] {
            let mut old = Sha256::new();
            old.update(b"novovm/native-resident-v1/round-bft-v2-mldsa65/candidate-store-v1/transport-binding-v3-mldsa65/handshake-v2-mldsa65/fixed-nov-1e17/asset-accounts-nuas-v2\0");
            old.update(Sha256::digest(program.as_bytes()));
            old.update(version.to_be_bytes());
            old.update(Sha256::digest(codec.as_bytes()));
            let mut g = genesis();
            g.protocol_commitment = old.finalize().into();
            assert_ne!(g.protocol_commitment, protocol_commitment());
            assert!(format!("{:#}", g.derive_commitment().unwrap_err())
                .contains("protocol pin mismatch"));
        }
    }

    #[test]
    fn retired_direct_risc0_proof_config_is_never_silently_accepted() {
        let base = serde_json::json!({
            "profile": PROFILE,
            "library": "not-opened-library",
            "database": "not-opened-database",
            "rpc_addr": "127.0.0.1:0",
            "signing_key_file": "not-read-key",
            "transport_key_file": "not-read-transport-key",
            "key_storage": "raw_development",
            "udp_addr": "127.0.0.1:0",
            "peers": [],
            "genesis": genesis(),
            "workers": 1,
            "batch_size": 2
        });
        // Decode only: no key, library, network or database is opened here.
        let config: ResidentConfig = serde_json::from_value(base.clone()).unwrap();
        assert_eq!(config.profile, PROFILE);
        assert_eq!(config.batch_size, 2);
        assert_eq!(
            config.historical_http_addr().is_ok(),
            cfg!(feature = "historical-http")
        );
        let mut native_only = base.clone();
        native_only.as_object_mut().unwrap().remove("rpc_addr");
        let native_only: ResidentConfig = serde_json::from_value(native_only).unwrap();
        assert_eq!(native_only.historical_http_addr().unwrap(), None);
        assert_eq!(
            native_only.native_client_limit, 0,
            "omitted policy must not silently open admission"
        );
        for retired in [
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!({
                "library": "retired-proof-library",
                "guest": "retired-guest.bin",
                "image_id": [1, 2, 3, 4, 5, 6, 7, 8]
            }),
        ] {
            let mut value = base.clone();
            value["proof"] = retired;
            let error = serde_json::from_value::<ResidentConfig>(value).unwrap_err();
            assert!(
                error.to_string().contains("unknown field `proof`"),
                "retired direct-proof configuration must fail, even when null: {error}"
            );
        }
    }

    fn private_launch() -> uca_genesis::UcaGenesisManifestV2 {
        // Encoding-only keys. Real approvals are exercised separately with AOEM.
        uca_genesis::tests::private_manifest(&[61; 1952], &[62; 1952]).unwrap()
    }

    #[test]
    fn genesis_derivation_binds_economics_validator_weights_and_protocol() {
        let base = private_launch();
        let domain = base.signing_domain().unwrap();
        let mut reordered = base.clone();
        reordered.genesis.validators.reverse();
        assert_eq!(reordered.signing_domain().unwrap(), domain);
        for mutate in [
            |c: &mut GenesisConfig| c.chain_id += 1,
            |c: &mut GenesisConfig| c.validator_epoch += 1,
            |c: &mut GenesisConfig| c.timestamp_unix_ms += 1,
            |c: &mut GenesisConfig| c.validators[0].weight += 1,
            |c: &mut GenesisConfig| c.allocations[0].amount = "1001".into(),
            |c: &mut GenesisConfig| c.policy.quote_ttl_ms += 1,
        ] {
            let mut changed = base.clone();
            mutate(&mut changed.genesis);
            assert_ne!(changed.signing_domain().ok(), Some(domain));
        }
        let mut old_protocol = base;
        old_protocol.genesis.protocol_commitment = [7; 32];
        assert!(old_protocol.signing_domain().is_err());
    }

    #[test]
    fn economic_genesis_requires_two_equal_allocations_and_binds_their_roles() {
        use novovm_protocol::native_economics::{GENESIS_ALLOCATION_ATOMS, INITIAL_SUPPLY_ATOMS};

        let launch = private_launch();
        let domain = launch.signing_domain().unwrap();
        let mut swapped = launch.clone();
        swapped.genesis.allocations.swap(0, 1);
        assert!(swapped.signing_domain().is_err());
        swapped.accounts[0].asset_account = vec![2; 32];
        assert_ne!(swapped.signing_domain().unwrap(), domain);

        let mut config = launch.genesis;
        let mut unequal = config.clone();
        unequal.allocations[0].amount = (GENESIS_ALLOCATION_ATOMS - 1).to_string();
        unequal.allocations[1].amount = (GENESIS_ALLOCATION_ATOMS + 1).to_string();
        assert!(unequal.validated_allocations().is_err());

        let mut lump_sum = config.clone();
        lump_sum.allocations.truncate(1);
        lump_sum.allocations[0].amount = INITIAL_SUPPLY_ATOMS.to_string();
        assert!(lump_sum.validated_allocations().is_err());

        config.protocol_commitment = protocol_commitment();
        assert!(config.validated_allocations().is_err());
    }

    #[test]
    fn duplicate_allocations_bad_numbers_and_missing_quorum_profile_are_rejected() {
        let mut config = private_launch().genesis;
        config.allocations[1] = config.allocations[0].clone();
        assert!(config.validated_allocations().is_err());
        for amount in [
            "0",
            "01",
            "-1",
            "1.0",
            "340282366920938463463374607431768211456",
        ] {
            let mut config = private_launch().genesis;
            config.allocations[0].amount = amount.into();
            assert!(config.validated_allocations().is_err());
        }
        let mut config = private_launch().genesis;
        config.validators.pop();
        assert!(config.validated_allocations().is_err());
        let mut config = private_launch().genesis;
        config.validators[1] = config.validators[0].clone();
        assert!(config.validated_allocations().is_err());
    }

    #[test]
    fn genesis_commits_transport_binding_and_rejects_same_key_or_partial_mapping() {
        let launch = private_launch();
        let mut changed = launch.clone();
        let first = changed.genesis.validators[0].transport_public_key.clone();
        changed.genesis.validators[0].transport_public_key =
            changed.genesis.validators[1].transport_public_key.clone();
        changed.genesis.validators[1].transport_public_key = first;
        assert_ne!(
            launch.signing_domain().unwrap(),
            changed.signing_domain().unwrap(),
            "old approved pin must reject swapped bindings"
        );
        let base = launch.genesis;
        let mut bad = base.clone();
        bad.validators[0].public_key = base.validators[1].transport_public_key.to_vec();
        assert!(bad.validated_allocations().is_err());
        bad = base.clone();
        bad.validators[0].transport_public_key = base.validators[1].transport_public_key.clone();
        assert!(bad.validated_allocations().is_err());
        for key in [
            vec![7; 32],
            vec![0; 1952],
            base.validators[0].public_key.clone(),
        ] {
            let mut bad = base.clone();
            bad.validators[0].transport_public_key = key;
            assert!(
                bad.validated_allocations().is_err(),
                "old, empty or shared-purpose key accepted"
            );
        }
        let mut encoded = serde_json::to_value(base).unwrap();
        encoded["validators"][0]
            .as_object_mut()
            .unwrap()
            .remove("transport_public_key");
        assert!(
            serde_json::from_value::<GenesisConfig>(encoded).is_err(),
            "no same-key default for retired configurations"
        );
    }
    #[test]
    fn relative_paths_follow_configuration_directory() {
        let base = Path::new("task-config-root");
        let mut path = PathBuf::from("keys/signer.key");
        resolve_relative(base, &mut path);
        assert_eq!(path, base.join("keys/signer.key"));
    }
    #[cfg(windows)]
    #[test]
    fn windows_native_paths_preserve_disk_and_unc_targets() {
        assert_eq!(
            native_path(Path::new(r"\\?\D:\work\state.rocksdb")),
            PathBuf::from(r"D:\work\state.rocksdb")
        );
        assert_eq!(
            native_path(Path::new(r"\\?\UNC\server\share\state.rocksdb")),
            PathBuf::from(r"\\server\share\state.rocksdb")
        );
        assert_eq!(
            native_path(Path::new("relative/state")),
            PathBuf::from("relative/state")
        );
    }
    #[test]
    fn hex_is_bounded_and_not_lossily_decoded() {
        assert_eq!(decode_hex("0x00aF").unwrap(), vec![0, 175]);
        for text in ["", "x0", "000", "🦀"] {
            assert!(decode_hex(text).is_err());
        }
        assert!(decode_hex(&"ab".repeat(33)).is_err());
    }

    #[test]
    fn execution_backend_is_explicit_and_never_auto_falls_back() {
        use crate::native_pipeline::pipeline::ExecutionBackend;
        #[derive(Deserialize)]
        struct Selection {
            #[serde(default)]
            execution_backend: ExecutionBackend,
        }
        let default: Selection = serde_json::from_str("{}").unwrap();
        assert_eq!(default.execution_backend, ExecutionBackend::CpuCallbacks);
        let gpu: Selection =
            serde_json::from_str(r#"{"execution_backend":"aoem_integer_v7"}"#).unwrap();
        assert_eq!(gpu.execution_backend, ExecutionBackend::AoemIntegerV7);
        for value in ["auto", "gpu", "cuda", "aoem_integer_v5"] {
            assert!(serde_json::from_value::<Selection>(
                serde_json::json!({"execution_backend": value}),
            )
            .is_err());
        }
    }

    #[test]
    fn signature_backend_is_independent_explicit_and_defaults_to_auto() {
        use novovm_exec::pq_signature::MldsaVerificationBackendV1 as Backend;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selection {
            #[serde(default)]
            signature_backend: Backend,
        }
        let default: Selection = serde_json::from_str("{}").unwrap();
        assert_eq!(default.signature_backend, Backend::Auto);
        for (name, expected) in [
            ("auto", Backend::Auto),
            ("cpu", Backend::Cpu),
            ("gpu_required", Backend::GpuRequired),
        ] {
            let actual: Selection =
                serde_json::from_value(serde_json::json!({"signature_backend": name})).unwrap();
            assert_eq!(actual.signature_backend, expected);
        }
        for value in [
            "gpu",
            "ed25519",
            "cpu_callbacks",
            "fallback",
            "GPU_REQUIRED",
        ] {
            assert!(serde_json::from_value::<Selection>(
                serde_json::json!({"signature_backend": value}),
            )
            .is_err());
        }
        assert!(serde_json::from_str::<Selection>(r#"{"signatures_backend":"cpu"}"#).is_err());
    }

    #[test]
    #[ignore = "requires explicit trusted NOVOVM_AOEM_TEST_LIBRARY; opens a real fresh AOEM database"]
    fn real_resident_startup_reopen_preserves_genesis_and_refuses_recreate() -> Result<()> {
        use super::super::{ResidentNode, StartMode};
        let library = PathBuf::from(
            std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
                .context("explicit trusted NOVOVM_AOEM_TEST_LIBRARY required")?,
        )
        .canonicalize()?;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../artifacts/audit/resident-startup")
            .join(format!("{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&root)?;
        let root = root.canonicalize()?;
        let _credential = test_custody::TestCredentialGuard::new(&root)?;
        let runtime = novovm_exec::AoemExecFacade::open(&library, Default::default())?;
        let crypto =
            runtime.mldsa_runtime_v1(novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65)?;
        let key_file = root.join("signer.sealed");
        let validator = novovm_relay::purpose_keys::generate_validator(
            &key_file,
            71,
            || {
                let pair = crypto.generate_keypair()?;
                novovm_relay::purpose_keys::ValidatorKeyMaterialV2::new(
                    pair.public_key,
                    pair.expanded_secret_key,
                )
            },
            |public, secret, message| {
                crypto
                    .sign(
                        public,
                        secret,
                        message,
                        novovm_relay::purpose_keys::VALIDATOR_PAIR_CONTEXT,
                    )
                    .map(|_| ())
                    .map_err(Into::into)
            },
        )?;
        let transport_file = root.join("test-only-transport.key");
        let transport = novovm_relay::purpose_keys::generate_mldsa(
            &transport_file,
            novovm_relay::purpose_keys::PurposeV1::Transport,
            71,
            || {
                let pair = crypto.generate_keypair()?;
                novovm_relay::purpose_keys::PurposeKeyMaterialV3::new(
                    pair.public_key,
                    pair.expanded_secret_key,
                )
            },
            |public, secret, message| {
                crypto
                    .sign(
                        public,
                        secret,
                        message,
                        novovm_relay::purpose_keys::PurposeV1::Transport.pair_context(),
                    )
                    .map(|_| ())
                    .map_err(Into::into)
            },
        )?;
        let mut genesis = genesis();
        genesis.validators[0].public_key = validator.public_key;
        genesis.validators[0].transport_public_key = transport.public_key;
        let (manifest, material) = uca_startup_tests::private_startup_material(
            &runtime,
            genesis,
            &crypto.generate_keypair()?,
            &crypto.generate_keypair()?,
            &crypto.generate_keypair()?,
        )?;
        let mut genesis = manifest.genesis;
        genesis.genesis_config_commitment = material.expected_signing_domain;
        let config = ResidentConfig {
            native_client_limit: 0,
            public_asset_receipt_proofs: false,
            public_finalized_bodies: false,
            scoped_finalized_body_reads: Default::default(),
            qualification_body_read: None,
            public_state_sync: false,
            learn_authenticated_peer_routes: false,
            novonet_config_file: Some(uca_startup_tests::local_bootstrap(&root)?),
            profile: ORIGINAL_PROFILE.into(),
            library,
            database: root.join("state.rocksdb"),
            rpc_addr: None,
            signing_key_file: key_file,
            transport_key_file: transport_file,
            key_storage: NodeKeyStorage::ProtectedV1,
            udp_addr: "127.0.0.1:0".parse()?,
            peers: genesis
                .validators
                .iter()
                .skip(1)
                .enumerate()
                .map(|(i, v)| NativePeerConfig {
                    public_key: v.public_key.clone(),
                    address: std::net::SocketAddr::from(([127, 0, 0, 1], 31002 + i as u16)),
                })
                .collect(),
            genesis,
            uca_initialization: Some(material),
            business_activation: None,
            workers: 2,
            execution_backend: Default::default(),
            signature_backend: Default::default(),
            batch_size: 2,
        };
        let first = ResidentNode::start(config.clone(), StartMode::CreateNew)?;
        let parent = first.controller.parent();
        assert!(first.controller.head().is_none());
        assert_eq!(first.controller.context().height, 1);
        first.shutdown()?;
        assert!(ResidentNode::start(config.clone(), StartMode::CreateNew).is_err());
        let reopened = ResidentNode::start(config.clone(), StartMode::Existing)?;
        assert_eq!(reopened.controller.parent(), parent);
        assert!(reopened.controller.head().is_none());
        reopened.shutdown()?;
        let mut changed = config;
        changed.genesis.allocations[0].amount = "1001".into();
        assert!(ResidentNode::start(changed, StartMode::Existing).is_err());
        // Retain the DB and test key as explicitly test-only evidence. No blocks
        // were voted/finalized, and no real-network success is asserted here.
        Ok(())
    }
}
