//! Original July node startup, reusing the reviewed genesis/store/RPC contracts.
//! Native NovoRUDP owns transport; no Relay controller or alternate chain head.
#[cfg(all(feature = "consensus-qualification", feature = "iroh-transport"))]
pub mod abcd_witness;
pub mod activation_replay;
#[cfg(feature = "iroh-transport")]
mod b2_preload;
pub mod client;
pub mod config;
#[cfg(feature = "iroh-transport")]
pub mod network;
mod node_admission;
#[cfg(test)]
pub(crate) mod resident_idle_fixture;
pub mod rpc;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod uca_native_tests;
use super::business::nov_transfer_batch::{
    effect_contract, program_id, receipt_codec, uca_effect_contract, uca_program_id,
    uca_receipt_codec, SEMANTIC_VERSION,
};
use super::business::uca_application::{
    application_effect_contract_v1, application_program_id_v1, application_receipt_codec_v1,
    APPLICATION_SEMANTIC_VERSION_V1,
};
use super::consensus::{
    bodies::{BodyLimits, CandidateBodies},
    collector::CollectorLimits,
    crypto::{AoemConsensusCrypto, AoemConsensusSigner},
    native::{LaneLimits, MessageDomain, NativeChannel, ValidatorTransportBindings},
    native_lifecycle::{DeliveryLimits, NativeLifecycle},
    pacemaker::TimeoutPolicy,
    progress::{ProgressLimits, RoundProgress},
    statement::ParentPoint,
    transport::DecodeLimits,
    wire::{Context as ConsensusContext, ValidatorSet},
    ValidatorJournal,
};
use super::execution::plan::{BatchContext, PlanBudget};
use super::ingress::batch::AuthenticationBudget;
use super::persistence::io::IoBudget;
use super::persistence::{OpenMode, PacketBudget, StorageDomain, StoreConfig};
use super::pipeline::{CandidatePipeline, PipelineConfig};
use super::state::frontier::CaptureBudget;
use super::state::tree::empty_root;
use anyhow::{ensure, Context, Result};
pub use config::{
    GenesisAllocation, GenesisConfig, GenesisValidator, NativePeerConfig, NodeKeyStorage,
    ResidentConfig,
};
use novovm_consensus::round_bft::crypto::ConsensusSigner;
use novovm_exec::resident::StorageConfig;
use novovm_network::novorudp::{
    endpoint::NativePeer,
    fragments::ReassemblyLimits,
    object_link::{NativeSendLimits, NativeSendPolicy},
    NovoRudpPacingProfile, NovoRudpWindowConfig,
};
use novovm_network::{product_overlay::TransportIdentity, UdpTransport};
use novovm_protocol::NodeId;
use novovm_relay::purpose_keys::{self, PurposeV1};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMode {
    CreateNew,
    Existing,
}

pub struct ResidentNode {
    #[cfg(feature = "iroh-transport")]
    b2_preload: b2_preload::Preload,
    application_store: Option<std::path::PathBuf>,
    pub profile: String,
    v14_node_startup: Option<node_admission::V14NodeStartup>,
    v14_device_authority: Option<node_admission::V14DeviceAuthority>,
    public_asset_receipt_proofs: bool,
    public_finalized_bodies: bool,
    qualification_body_read: Option<config::QualificationBodyRead>,
    scoped_finalized_body_reads: std::collections::BTreeMap<u64, config::ScopedFinalizedBodyRead>,
    public_state_sync: bool,
    #[cfg(feature = "iroh-transport")]
    native_client_limit: usize,
    #[cfg(feature = "iroh-transport")]
    native_udp_address: std::net::SocketAddr,
    pub controller: NativeLifecycle,
    pub pipeline: CandidatePipeline,
    pub template: BatchContext,
    pub validators: Arc<ValidatorSet>,
    #[cfg(feature = "iroh-transport")]
    transport_identity: TransportIdentity,
}

/// Local initial content only, not a chain head, signed vote or finality claim.
#[derive(Debug)]
pub struct OfflineInitialization {
    pub initial_state_root: super::state::tree::NodeHash,
}

/// Explicit first creation through the original startup and persistence owners.
/// All identity/approval/pin checks finish before CreateNew opens the store.
/// No socket, lifecycle controller or validator journal is constructed here.
pub fn initialize_persistent_state(mut config: ResidentConfig) -> Result<OfflineInitialization> {
    config.normalize_native_paths();
    ensure!(
        config.profile == config::ORIGINAL_PROFILE
            && config.key_storage == NodeKeyStorage::ProtectedV1
            && config.uca_initialization.is_some()
            && config.business_activation.is_none()
            && config.rpc_addr.is_none(),
        "offline initialization requires native_execution_tick, protected custody, approved UCA initialization and no RPC"
    );
    config.validate()?;
    match std::fs::symlink_metadata(&config.database) {
        Ok(_) => {
            anyhow::bail!("offline initialization database already exists; refusing overwrite")
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect new offline initialization path"),
    }
    let prepared = prepare_startup(&config)?;
    let initial_state_root = prepared.initial.root();
    let pipeline = CandidatePipeline::start_with_initial_state(
        pipeline_config(&config),
        OpenMode::CreateNew,
        prepared.initial,
    )?;
    // Success is reported only after the original computation/I/O owners drain.
    // A failed create remains on disk for diagnosis, never erased or resumed.
    pipeline.shutdown()?;
    Ok(OfflineInitialization { initial_state_root })
}

impl ResidentNode {
    pub(crate) fn business_context(&self, height: u64) -> BatchContext {
        business_context_at(
            self.template,
            self.pipeline.business_schedule.as_deref(),
            height,
        )
    }

    /// Historical convenience startup. Bind the original UDP owner exactly
    /// once, then use the same supplied-transport initialization as the node tick.
    /// The local route label is not a validator or client authentication identity.
    pub fn start(mut config: ResidentConfig, mode: StartMode) -> Result<Self> {
        config.normalize_native_paths();
        config.validate()?;
        if let Some(activation) = &config.business_activation {
            activation.check_node_image()?;
        }
        let v14_node_startup = node_admission::start_mode(&config, mode)?;
        let prepared = prepare_startup(&config)?;
        let public = prepared.identities.transport.public_key();
        let local_route = NodeId(u64::from_le_bytes(public[..8].try_into()?));
        let transport = UdpTransport::bind_for_chain(
            local_route,
            &config.udp_addr.to_string(),
            config.genesis.chain_id,
        )?;
        Self::start_prepared(config, mode, transport, prepared, v14_node_startup)
    }

    /// Blocking startup only. Existing mode verifies the complete pinned genesis
    /// content; never installs it, clears logs or repairs an interrupted create.
    /// Consumes the original node's socket owner; never binds another listener.
    pub fn start_on_transport(
        mut config: ResidentConfig,
        mode: StartMode,
        transport: UdpTransport,
    ) -> Result<Self> {
        config.normalize_native_paths();
        config.validate()?;
        if let Some(activation) = &config.business_activation {
            activation.check_node_image()?;
        }
        let v14_node_startup = node_admission::start_mode(&config, mode)?;
        let prepared = prepare_startup(&config)?;
        Self::start_prepared(config, mode, transport, prepared, v14_node_startup)
    }

    fn start_prepared(
        config: ResidentConfig,
        mode: StartMode,
        transport: UdpTransport,
        prepared: StartupPreparation,
        v14_node_startup: Option<node_admission::V14NodeStartup>,
    ) -> Result<Self> {
        let StartupPreparation {
            validators,
            initial,
            identities,
        } = prepared;
        let pipeline_config = pipeline_config(&config);
        // Local cache allowance only. Keep the default on unconfigured hosts.
        // Use the existing AOEM block cache, never cache validated votes or roots.
        #[cfg(feature = "iroh-transport")]
        let pipeline_config = {
            let mut cfg = pipeline_config;
            if mode == StartMode::Existing {
                if let Some(limit) = std::env::var_os("NOVOVM_STORAGE_CACHE_BUDGET_BYTES") {
                    let budget = limit
                        .to_str()
                        .context("invalid storage cache budget")?
                        .parse::<u64>()?;
                    let resources =
                        novovm_network::service_concurrency::ResourceSnapshotV1::from_host();
                    let cache = &mut cfg.store.storage.block_cache_bytes;
                    ensure!(budget >= *cache, "cache allowance below default");
                    // Leave at least half of available RAM for execution and the OS.
                    *cache = budget.min(resources.available_memory_bytes / 2).max(*cache);
                }
            }
            cfg
        };
        let template = native_business_template(&config, initial.root())?;
        #[cfg(feature = "iroh-transport")]
        let native_udp_address = transport.local_addr()?;
        let schedule = native_business_schedule(&config, mode, &template, &validators)?;
        let mut pipeline = CandidatePipeline::start_with_initial_state(
            pipeline_config,
            match mode {
                StartMode::CreateNew => OpenMode::CreateNew,
                StartMode::Existing => OpenMode::Existing,
            },
            initial,
        )?;
        pipeline.business_schedule = schedule;
        if mode == StartMode::Existing {
            let projection = rpc::StartupProjection::new(config.qualification_body_read.as_ref());
            #[cfg(feature = "iroh-transport")]
            let projection = {
                let mut projection = projection;
                if v14_node_startup == Some(node_admission::V14NodeStartup::Bootstrap) {
                    projection.watch_device(identities.transport.public_key());
                }
                projection
            };
            pipeline.startup_projection = Some(Box::new(std::sync::Mutex::new(projection)));
        }
        if super::business::uca_registration::supports_founder_enrollment(&template) {
            pipeline.native_genesis_timestamp_ms = Some(config.genesis.timestamp_unix_ms);
        }
        pipeline.origin_trust = registration_origin_trust(&config, &template, &validators);
        #[cfg(feature = "iroh-transport")]
        let transport_identity = identities.transport.clone();
        let result = start_native(
            &config,
            &pipeline,
            template,
            validators.clone(),
            identities,
            transport,
            v14_node_startup,
        );
        match result {
            Ok((controller, v14_device_authority)) => Ok(Self {
                #[cfg(feature = "iroh-transport")]
                b2_preload: Default::default(),
                application_store: Some(config.database.clone()),
                profile: config.profile.clone(),
                v14_node_startup,
                v14_device_authority,
                public_asset_receipt_proofs: config.public_asset_receipt_proofs,
                public_finalized_bodies: config.public_finalized_bodies,
                qualification_body_read: config.qualification_body_read.clone(),
                scoped_finalized_body_reads: config.scoped_finalized_body_reads.clone(),
                public_state_sync: config.public_state_sync,
                #[cfg(feature = "iroh-transport")]
                native_client_limit: config.native_client_limit,
                #[cfg(feature = "iroh-transport")]
                native_udp_address,
                controller,
                pipeline,
                template,
                validators,
                #[cfg(feature = "iroh-transport")]
                transport_identity,
            }),
            Err(error) => {
                let drain = pipeline.shutdown();
                Err(error.context(format!(
                    "resident startup failed (pipeline drain: {drain:?})"
                )))
            }
        }
    }

    pub fn poll(&mut self, now: Instant) -> Result<()> {
        let wall_ms = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
        {
            let _span = crate::native_pipeline::profile::span(
                crate::native_pipeline::profile::Phase::NativeIo,
            );
            self.controller.poll_io(wall_ms, now)?;
        }
        let _span = crate::native_pipeline::profile::span(
            crate::native_pipeline::profile::Phase::NativeAssembly,
        );
        self.controller.poll(&self.pipeline, now)?;
        #[cfg(feature = "iroh-transport")]
        if !self.controller.is_recovering() {
            self.poll_b2_preload();
        }
        if let Some(authority) = &mut self.v14_device_authority {
            if !self.controller.is_recovering() {
                authority.poll(&self.pipeline, self.controller.parent())?;
            }
        }
        Ok(())
    }

    fn bootstrap_limited(&self) -> bool {
        self.v14_node_startup.is_some()
            && (self.controller.is_recovering()
                || !self
                    .v14_device_authority
                    .as_ref()
                    .is_some_and(|authority| authority.is_current(self.controller.parent())))
    }

    #[cfg(feature = "iroh-transport")]
    fn authorized_node_address(&self) -> Option<novovm_protocol::uca_number::ProofPositionV2> {
        let authority = self.v14_device_authority.as_ref()?;
        (!self.bootstrap_limited()).then_some(authority.address)
    }

    /// Share the already qualified purpose signer with NOVONET. No private
    /// bytes, repeated custody read or second crypto runtime is introduced.
    #[cfg(feature = "iroh-transport")]
    pub fn transport_identity(&self) -> TransportIdentity {
        self.transport_identity.clone()
    }

    /// Administrative drain. Always drains pipeline even if network shutdown
    /// reports failure. Call this on normal exit, not inside a control poll.
    /// Under unwinding the contained owners retain their established Drop rules:
    /// channel stops/joins, pipeline disconnects/wakes without cancelling work.
    pub fn shutdown(self) -> Result<()> {
        drop(self.controller);
        self.pipeline.shutdown()
    }
}

struct NodeIdentities {
    validator: Arc<AoemConsensusSigner>,
    transport: TransportIdentity,
    bindings: ValidatorTransportBindings,
}

struct StartupPreparation {
    validators: Arc<ValidatorSet>,
    initial: super::state::tree::StagedStateUpdate,
    identities: NodeIdentities,
}

fn prepare_startup(config: &ResidentConfig) -> Result<StartupPreparation> {
    let (metadata, reference_initial) = if config.uca_initialization.is_some() {
        // The approved initializer below constructs the complete asset tree.
        // Validate the same allocations here without staging a discarded copy.
        (config.genesis.validated_allocations()?.0, None)
    } else {
        let (metadata, initial) = config.genesis.prepare()?;
        (metadata, Some(initial))
    };
    ensure!(
        config.key_storage == NodeKeyStorage::ProtectedV1,
        "node startup requires protected purpose custody; raw keys are retired"
    );
    let bindings = config.genesis.transport_bindings(&metadata)?;
    use novovm_protocol::nov_network;
    let genesis = &config.genesis;
    ensure!(
        nov_network::matches_genesis(
            genesis.chain_id,
            genesis.genesis_config_commitment,
            genesis.protocol_commitment,
            metadata.hash(),
            bindings.canonical_commitment()
        ) && config
            .uca_initialization
            .as_ref()
            .is_some_and(|init| init.version == 4
                && init.expected_initial_root == nov_network::INITIAL_ROOT
                && init.expected_final_commitment == nov_network::FINAL_COMMITMENT),
        "node configuration does not match the NOV public genesis"
    );
    let transport = purpose_keys::read_mldsa_material(
        &config.transport_key_file,
        PurposeV1::Transport,
        config.genesis.chain_id,
    )
    .context("read protected node purpose custody")?;
    let public = config
        .genesis
        .validators
        .iter()
        .find(|v| v.transport_public_key == transport.public_key)
        .context("local transport key differs from committed validator binding")?
        .public_key
        .as_slice();
    ensure!(
        config.peers.iter().all(|p| p.public_key != public)
            && metadata
                .members()
                .iter()
                .filter(|v| v.public_key() != public)
                .all(|v| config.peers.iter().any(|p| p.public_key == v.public_key())),
        "missing remote validator route or route targets local signer"
    );
    // One qualified crypto owner; no per-vote load/KAT or Ed25519 fallback.
    let runtime = novovm_exec::AoemExecFacade::open(
        &config.library,
        novovm_exec::AoemExecOpenOptions::default(),
    )?;
    let crypto = AoemConsensusCrypto::new(&runtime)?;
    let validators = Arc::new((*metadata).clone().with_verifier(Arc::new(crypto.clone())));
    ensure!(
        validators.has_verifier() && !validators.is_test_only(),
        "original node requires qualified ML-DSA-65 consensus verification"
    );
    let identities = read_identities(config, &validators, &crypto, transport, bindings)?;
    // All pins and management signatures precede opening the state owner.
    let initial = if let Some(material) = &config.uca_initialization {
        material.verify(&config.genesis, &runtime)?.into_state()
    } else {
        reference_initial.expect("reference initial state prepared with validator metadata")
    };
    ensure!(
        initial.root() == nov_network::INITIAL_ROOT,
        "wrong NOV initial state root"
    );
    Ok(StartupPreparation {
        validators,
        initial,
        identities,
    })
}

fn read_identities(
    config: &ResidentConfig,
    validators: &ValidatorSet,
    crypto: &AoemConsensusCrypto,
    transport: purpose_keys::PurposeKeyMaterialV3,
    bindings: ValidatorTransportBindings,
) -> Result<NodeIdentities> {
    ensure!(config.key_storage == NodeKeyStorage::ProtectedV1,
        "ML-DSA-65 validator requires protected purpose custody; raw Ed25519 keys are not a fallback");
    let material = purpose_keys::load_validator(
        &config.signing_key_file,
        config.genesis.chain_id,
        |public, secret, challenge| crypto.check_key_pair(public, secret, challenge),
    )?;
    let validator = crypto.signer(material)?;
    let transport = crypto.transport_identity(transport)?;
    let public = validator.public_key();
    ensure!(
        bindings.transport_public_key(public)? == transport.public_key(),
        "local transport key differs from committed validator binding"
    );
    ensure!(
        config.peers.iter().all(|p| p.public_key != public)
            && validators
                .members()
                .iter()
                .filter(|v| v.public_key() != public)
                .all(|v| config.peers.iter().any(|p| p.public_key == v.public_key())),
        "missing remote validator route or route targets local signer"
    );
    Ok(NodeIdentities {
        validator,
        transport,
        bindings,
    })
}

fn body_byte_limit(batch_size: usize) -> usize {
    (batch_size * 1024).min(384 * 1024)
}

// Expanded signed inputs, distinct from the APFL encoded network object.
const NATIVE_ASSET_MAX_ROWS: usize = 1024;
const NATIVE_ASSET_ROW_BYTES: usize = 8192;

fn uca_body_byte_limit(batch_size: usize) -> usize {
    batch_size * NATIVE_ASSET_ROW_BYTES
}

/// Shared original node/client acceptance capacity. An asset node's local
/// proposal target must not reject a larger valid candidate from another node.
/// The historical V3 reference keeps its configured bounds.
pub(crate) fn native_decode_limits(batch_size: usize, asset_accounts: bool) -> DecodeLimits {
    let rows = if asset_accounts {
        NATIVE_ASSET_MAX_ROWS
    } else {
        batch_size
    };
    let body_bytes = if asset_accounts {
        uca_body_byte_limit(rows)
    } else {
        body_byte_limit(rows)
    };
    DecodeLimits {
        transactions: rows,
        transaction_bytes: if asset_accounts {
            NATIVE_ASSET_ROW_BYTES
        } else {
            1024
        },
        body_bytes,
        // Fourteen APFL columns add at most two u32 fields per cell, plus
        // dictionary counts and the existing frame/context header. At 1024
        // rows that overhead is below 128 KiB, even without shared values.
        message_bytes: if asset_accounts {
            (body_bytes + 128 * 1024).max(512 * 1024)
        } else {
            512 * 1024
        },
    }
}

fn native_lane_limits(message_bytes: usize) -> LaneLimits {
    LaneLimits {
        receive: ReassemblyLimits {
            max_message_bytes: message_bytes,
            messages: 32,
            bytes: (16 * message_bytes).max(16 * 1024 * 1024),
            peer_messages: 4,
            peer_bytes: 4 * message_bytes,
            ttl: Duration::from_secs(30),
        },
        send: NativeSendLimits {
            messages: 32,
            bytes: (16 * message_bytes).max(16 * 1024 * 1024),
            peer_messages: 4,
            peer_bytes: 4 * message_bytes,
        },
    }
}

fn native_body_retention_limit(codec: DecodeLimits) -> usize {
    // Previous decided input + current body + successor retain encoded and
    // expanded inputs/signature facts. Keep the existing ordinary-body reserve
    // too; increasing wire capacity alone must not disable lookahead.
    (16 * codec.message_bytes).max(64 * 1024 * 1024)
}

pub(crate) fn native_asset_plan_budget() -> PlanBudget {
    // Ordinary account management fits 31 keys; policy and fees add 42 per
    // batch. Richer rows share this key budget and charge their actual access.
    PlanBudget {
        transactions: NATIVE_ASSET_MAX_ROWS,
        transaction_bytes: NATIVE_ASSET_ROW_BYTES,
        body_bytes: uca_body_byte_limit(NATIVE_ASSET_MAX_ROWS),
        access_keys: rpc::ASSET_PLAN_ACCESS_KEYS,
    }
}

fn pipeline_config(config: &ResidentConfig) -> PipelineConfig {
    let uca = config.uca_initialization.is_some();
    let plan = if uca {
        native_asset_plan_budget()
    } else {
        // Payer, recipient and signer nonce can be distinct in the legacy plan.
        PlanBudget {
            transactions: config.batch_size,
            transaction_bytes: 1024,
            body_bytes: config.batch_size * 1024,
            access_keys: 3 * config.batch_size + 128,
        }
    };
    PipelineConfig {
        store: StoreConfig {
            library: config.library.clone(),
            database: config.database.clone(),
            domain: StorageDomain {
                chain_id: config.genesis.chain_id,
                genesis_config_commitment: config.genesis.genesis_config_commitment,
                protocol_commitment: config.genesis.protocol_commitment,
            },
            storage: StorageConfig::default(),
            packet_budget: PacketBudget::default(),
        },
        workers: config.workers,
        execution_backend: config.execution_backend,
        signature_backend: config.signature_backend,
        prepare_asset_signatures: uca,
        max_batches: 2,
        max_retained_bytes: 256 * 1024 * 1024,
        authentication: AuthenticationBudget {
            transactions: plan.transactions,
            transaction_bytes: plan.transaction_bytes,
            body_bytes: plan.body_bytes,
        },
        plan,
        capture: CaptureBudget {
            keys: plan.access_keys,
            nodes: 65_536,
            bytes: 16 * 1024 * 1024,
        },
        compute_timeout: Duration::from_secs(30),
        io: IoBudget {
            requests: 1,
            ..IoBudget::default()
        },
        capture_edge_quantum: 64,
    }
}

// Call only after the initialization owner has verified the original material.
fn registration_origin_trust(
    config: &ResidentConfig,
    template: &BatchContext,
    validators: &Arc<ValidatorSet>,
) -> Option<Arc<super::business::uca_registration_origin::RegistrationOriginTrust>> {
    use sha2::{Digest, Sha256};
    let material = config.uca_initialization.as_ref()?;
    let (domain, genesis_parent) =
        native_genesis_anchor(template, config.genesis.validator_epoch, validators);
    let mut genesis_identities = material
        .identities
        .iter()
        .map(|entry| {
            (
                entry.uca_id.clone(),
                Sha256::digest(&entry.identity_public_key).into(),
            )
        })
        .collect::<Vec<_>>();
    genesis_identities.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Some(Arc::new(
        super::business::uca_registration_origin::RegistrationOriginTrust {
            domain,
            genesis_parent,
            validators: validators.clone(),
            policy: config.genesis.policy.clone(),
            genesis_identities,
        },
    ))
}

fn native_genesis_anchor(
    template: &BatchContext,
    validator_epoch: u64,
    validators: &ValidatorSet,
) -> (ConsensusContext, ParentPoint) {
    let context = ConsensusContext {
        chain_id: template.chain_id,
        genesis_config_commitment: template.genesis_config_commitment,
        protocol_commitment: template.protocol_commitment,
        epoch: validator_epoch,
        validator_set_hash: validators.hash(),
        height: 1,
        parent_block_hash: [0; 32],
        parent_decision_hash: [0; 32],
    };
    (context, native_genesis_parent(template.parent_state_root))
}

fn native_genesis_parent(state_root: [u8; 32]) -> ParentPoint {
    ParentPoint {
        height: 0,
        block_hash: [0; 32],
        state_root,
        receipt_batch_commitment: empty_root(),
        state_version: 0,
        decision_hash: [0; 32],
    }
}

/// Exercise existing recovery on a detached database without constructing
/// a transport or loading either of the resident purpose keys.
pub fn review_existing_activation(
    config: ResidentConfig,
    database_copy: &std::path::Path,
    validator_id: [u8; 32],
) -> Result<serde_json::Value> {
    review_detached_progress(config, database_copy, validator_id, None)
}

/// Compare detached recovery with a parent independently authenticated by the caller.
pub fn inspect_existing_progress(
    config: ResidentConfig,
    database_copy: &std::path::Path,
    validator_id: [u8; 32],
    expected_parent: ParentPoint,
) -> Result<serde_json::Value> {
    review_detached_progress(config, database_copy, validator_id, Some(expected_parent))
}

fn review_detached_progress(
    mut config: ResidentConfig,
    database_copy: &std::path::Path,
    validator_id: [u8; 32],
    expected_parent: Option<ParentPoint>,
) -> Result<serde_json::Value> {
    use super::consensus::crypto::AoemConsensusCrypto;

    config.normalize_native_paths();
    config.validate()?;
    let original = config.database.canonicalize()?;
    let detached = database_copy.canonicalize()?;
    ensure!(
        detached.is_dir() && !detached.starts_with(&original) && !original.starts_with(&detached),
        "offline review requires a detached database directory"
    );
    config.database = detached;
    config.normalize_native_paths();
    let activation = config
        .business_activation
        .as_ref()
        .context("missing verified activation certificate")?
        .activation;
    let initialization = config
        .uca_initialization
        .as_ref()
        .context("original UCA initialization required")?;
    let runtime = novovm_exec::AoemExecFacade::open(
        &config.library,
        novovm_exec::AoemExecOpenOptions::default(),
    )?;
    let meta = config.genesis.validated_allocations()?.0;
    let validators = Arc::new(
        (*meta)
            .clone()
            .with_verifier(Arc::new(AoemConsensusCrypto::new(&runtime)?)),
    );
    let member = validators
        .member(&validator_id)
        .context("offline validator is not in the original validator set")?;
    let signer = PublicOnlyValidator(member.public_key().to_vec());
    let initial = initialization
        .verify(&config.genesis, &runtime)?
        .into_state();
    let template = native_business_template(&config, initial.root())?;
    let schedule = native_business_schedule(&config, StartMode::Existing, &template, &validators)?
        .context("missing activation schedule")?;
    let mut pipeline = CandidatePipeline::start_with_initial_state(
        pipeline_config(&config),
        OpenMode::Existing,
        initial,
    )?;
    pipeline.business_schedule = Some(schedule.clone());
    pipeline.origin_trust = registration_origin_trust(&config, &template, &validators);
    let check = (|| {
        let mut progress = open_native_progress(&config, &pipeline, &template, validators, signer)?;
        let head = progress
            .head()
            .context("detached database has no published head")?;
        let position = progress.context();
        if let Some(expected) = expected_parent {
            ensure!(
                head == expected,
                "recovered head differs from the pinned authenticated parent"
            );
        } else {
            ensure!(
                position == activation.context
                    && head.state_root == activation.parent_state_root
                    && head.receipt_batch_commitment == activation.parent_receipt_root
                    && head.state_version == activation.parent_state_version,
                "recovered signer and head do not match the certified activation boundary"
            );
        }
        let recovery_candidates = progress.recovery_candidates().count();
        let limits = native_decode_limits(config.batch_size, true);
        let deadline = Instant::now() + Duration::from_secs(60);
        while progress.is_recovering() {
            ensure!(
                Instant::now() < deadline,
                "offline candidate recovery timed out"
            );
            progress.poll_recovery(&pipeline, &config.genesis.policy, limits)?;
            if progress.finish_recovery_if_ready()? {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        ensure!(
            progress.head() == Some(head) && progress.context() == position,
            "offline recovery changed the reviewed chain position"
        );
        let candidate = business_context_at(template, Some(schedule.as_ref()), position.height);
        ensure!(
            schedule.matches(&candidate, position, head),
            "recovered position did not select the certified business rules"
        );
        Ok(serde_json::json!({
            "head": head, "voting_height": position.height, "round": progress.round(),
            "step": format!("{:?}", progress.step()), "recovery_candidates": recovery_candidates,
            "semantic_version": candidate.semantic_version, "validator": validator_id,
        }))
    })();
    let drained = pipeline.shutdown();
    check.and_then(|report| drained.map(|()| report))
}

struct PublicOnlyValidator(Vec<u8>);

impl ConsensusSigner for PublicOnlyValidator {
    fn public_key(&self) -> &[u8] {
        &self.0
    }

    fn sign_mldsa65(&self, _message: &[u8]) -> Result<Vec<u8>> {
        anyhow::bail!("detached activation has no signing capability")
    }
}

fn business_context_at(
    mut context: BatchContext,
    schedule: Option<&super::consensus::business_activation::BusinessSchedule>,
    height: u64,
) -> BatchContext {
    context.height = height;
    if let Some(schedule) = schedule {
        schedule.apply(&mut context, height);
    }
    context
}

pub(super) fn native_business_template(
    config: &ResidentConfig,
    initial_root: [u8; 32],
) -> Result<BatchContext> {
    let application = config
        .uca_initialization
        .as_ref()
        .is_some_and(config::uca_genesis::UcaInitializationConfigV2::application_authority_enabled);
    let mut template = BatchContext {
        chain_id: config.genesis.chain_id,
        genesis_config_commitment: config.genesis.genesis_config_commitment,
        protocol_commitment: config.genesis.protocol_commitment,
        business_program: if application {
            application_program_id_v1()
        } else if config.uca_initialization.is_some() {
            uca_program_id()
        } else {
            program_id()
        },
        semantic_version: if application {
            APPLICATION_SEMANTIC_VERSION_V1
        } else {
            SEMANTIC_VERSION
        },
        effect_contract: if application {
            application_effect_contract_v1(&config.genesis.policy)?
        } else if config.uca_initialization.is_some() {
            uca_effect_contract(&config.genesis.policy)?
        } else {
            effect_contract(&config.genesis.policy)?
        },
        parent_block_hash: [0; 32],
        parent_height: 0,
        parent_state_root: initial_root,
        parent_receipt_root: empty_root(),
        parent_state_version: 0,
        receipt_codec: if application {
            application_receipt_codec_v1()
        } else if config.uca_initialization.is_some() {
            uca_receipt_codec()
        } else {
            receipt_codec()
        },
        height: 1,
        slot: 0,
        timestamp_unix_ms: config.genesis.timestamp_unix_ms,
    };
    if config::is_economic_genesis_protocol(config.genesis.protocol_commitment) {
        use super::business::uca_registration as enrollment;
        let phone = config.genesis.protocol_commitment
            == config::phone_replacement_genesis_protocol_commitment();
        if config.genesis.protocol_commitment
            == config::phone_recovery_genesis_protocol_commitment()
        {
            template.business_program = enrollment::phone_recovery_program_id();
            template.semantic_version = enrollment::PHONE_RECOVERY_SEMANTIC_VERSION;
            template.effect_contract =
                enrollment::phone_recovery_effect_contract(&config.genesis.policy)?;
        } else if phone {
            template.business_program = enrollment::phone_replacement_program_id();
            template.semantic_version = enrollment::PHONE_REPLACEMENT_SEMANTIC_VERSION;
            template.effect_contract =
                enrollment::phone_replacement_effect_contract(&config.genesis.policy)?;
        } else {
            template.business_program = enrollment::founder_enrollment_program_id();
            template.semantic_version = enrollment::FOUNDER_ENROLLMENT_SEMANTIC_VERSION;
            template.effect_contract =
                enrollment::founder_enrollment_effect_contract(&config.genesis.policy)?;
        }
        template.receipt_codec = enrollment::founder_enrollment_receipt_codec();
    }
    Ok(template)
}

fn native_business_schedule(
    config: &ResidentConfig,
    mode: StartMode,
    template: &BatchContext,
    validators: &ValidatorSet,
) -> Result<Option<Arc<super::consensus::business_activation::BusinessSchedule>>> {
    if config
        .uca_initialization
        .as_ref()
        .is_some_and(|i| i.version == 4)
    {
        #[cfg(feature = "iroh-transport")]
        return super::consensus::business_activation::BusinessSchedule::resident_b2(
            config, template, validators,
        )
        .map(Arc::new)
        .map(Some);
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("B2 initialization requires the resident verification runtime");
    }
    config
        .business_activation
        .as_ref()
        .map(|activation| {
            ensure!(
                mode == StartMode::Existing && config.uca_initialization.is_some(),
                "business activation requires the existing UCA chain database"
            );
            super::consensus::business_activation::BusinessSchedule::verify(
                activation,
                template,
                &config.genesis.policy,
                validators,
            )
        })
        .transpose()
        .map(|schedule| schedule.map(Arc::new))
}

fn open_native_progress(
    config: &ResidentConfig,
    pipeline: &CandidatePipeline,
    template: &BatchContext,
    validators: Arc<ValidatorSet>,
    signer: impl ConsensusSigner + 'static,
) -> Result<RoundProgress> {
    let (context, parent) =
        native_genesis_anchor(&template, config.genesis.validator_epoch, &validators);
    let mut opening =
        ValidatorJournal::open(pipeline, context, parent, validators.clone(), signer)?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let journal = loop {
        if let Some(journal) = opening.poll(pipeline)? {
            break journal;
        }
        ensure!(
            Instant::now() < deadline,
            "resident journal opening timeout; no signer activated"
        );
        std::thread::sleep(Duration::from_millis(1));
    };

    RoundProgress::new(
        journal,
        pipeline,
        validators.clone(),
        ProgressLimits {
            candidates: (validators.members().len() * 2 + 2).min(64),
            candidate_bytes: 256 * 1024 * 1024,
            votes: CollectorLimits {
                max_retained_rounds: 2,
                max_future_round_span: 64,
                max_votes: validators.members().len() * 7,
            },
        },
        TimeoutPolicy::production(),
    )
}

fn start_native(
    config: &ResidentConfig,
    pipeline: &CandidatePipeline,
    template: BatchContext,
    validators: Arc<ValidatorSet>,
    identities: NodeIdentities,
    transport: UdpTransport,
    v14_node_startup: Option<node_admission::V14NodeStartup>,
) -> Result<(NativeLifecycle, Option<node_admission::V14DeviceAuthority>)> {
    let progress = open_native_progress(
        config,
        pipeline,
        &template,
        validators.clone(),
        identities.validator,
    )?;
    let v14_device_authority =
        if let Some(node_admission::V14NodeStartup::Authorized(address)) = v14_node_startup {
            Some(node_admission::require_device(
                pipeline,
                progress.parent(),
                (template.chain_id, template.genesis_config_commitment),
                address,
                identities.transport.public_key(),
            )?)
        } else {
            None
        };
    let codec = native_decode_limits(config.batch_size, config.uca_initialization.is_some());
    let bodies = CandidateBodies::new(
        pipeline,
        template,
        config.genesis.policy.clone(),
        codec,
        BodyLimits {
            bodies: (validators.members().len() * 2 + 4).min(64),
            bytes: native_body_retention_limit(codec),
            inflight: 2,
        },
    )?;
    let domain = MessageDomain {
        chain_id: template.chain_id,
        genesis: template.genesis_config_commitment,
        protocol: template.protocol_commitment,
        validators: validators.clone(),
    };
    // Control evidence does not grow with transaction bodies. Keep its
    // original lane ceiling; body/ingress lanes share the larger policy.
    let lanes = std::array::from_fn(|lane| {
        native_lane_limits(if lane == 0 {
            512 * 1024
        } else {
            codec.message_bytes
        })
    });
    let policy = NativeSendPolicy {
        window: NovoRudpWindowConfig {
            packet_copies: 1,
            tail_packet_copies: 1,
            batch_size: 32,
            batch_pause_ms: 0,
            ack_wait_ms: 10,
            no_progress_backoff: false,
            ..Default::default()
        },
        pacing: NovoRudpPacingProfile {
            packet_copies: 1,
            tail_packet_copies: 1,
            batch_size: 32,
            batch_pause_ms: 0,
            ack_wait_ms: 10,
            no_progress_backoff: false,
        },
        ttl: Duration::from_secs(30),
    };
    let mut channel = NativeChannel::from_transport(
        transport,
        identities.transport,
        identities.bindings.clone(),
        config
            .peers
            .iter()
            .map(|p| {
                Ok(NativePeer {
                    key: identities.bindings.transport_public_key(&p.public_key)?,
                    address: p.address,
                })
            })
            .collect::<Result<Vec<_>>>()?,
        config.native_client_limit,
        domain,
        codec,
        lanes,
        policy,
    )?;
    if config.learn_authenticated_peer_routes {
        channel.enable_configured_route_learning_v1()?;
    }
    let lifecycle = NativeLifecycle::new(
        progress,
        bodies,
        channel,
        &validators,
        DeliveryLimits {
            messages_per_peer: 32,
            bytes_per_peer: 8 * codec.message_bytes,
        },
        config.genesis.policy.clone(),
        codec,
    )?;
    Ok((lifecycle, v14_device_authority))
}
