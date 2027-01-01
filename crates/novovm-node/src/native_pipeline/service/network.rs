//! Optional NOVONET fallback inside the original synchronous native tick.
//! One retained current-thread Iroh owner, no second node, listener thread,
//! executor, signing authority or business queue. UDP remains the primary IO.
use super::ResidentNode;
use crate::native_pipeline::consensus::{native::NativeChannel, native_lifecycle::NativeLifecycle};
use anyhow::{ensure, Context, Result};
use novovm_network::{
    bound_session::{
        authenticate_structured_bound_session_observed,
        authenticate_structured_service_client_observed, ServicePeerPolicyV1,
    },
    carrier_stream::CarrierStreamV1,
    duplex::{decode_iroh_envelope_v1, encode_iroh_envelope_v1, HandshakeReplayCacheV1},
    iroh_transport::{IrohAddressV1, IrohConfigV1, IrohEndpointOwnerV1, IrohScopeV1},
    novorudp::{
        carrier_io::NativeCarrierPump, diagnostics::NativeTransferDiagnosticsV1,
        endpoint::NativeEndpoint, NovoRudpTransportFrameKindV0 as Kind,
        NovoRudpTransportFrameV0 as Frame,
    },
    opaque_rendezvous::RENDEZVOUS_MAX_TTL_V1,
    product_directory::{
        sign_relay_record_v1, validate_relay_record_v1, PeerSignedRelayRecordV1,
        RelayCandidatePoolConfigV1, RelayCandidatePoolV1, RelayEndpointV1,
    },
    product_overlay::TransportIdentity,
    product_service_lease::{IrohServiceEndpointV1, SelfOwnedTrustV1, ServiceLeaseBookV1},
    service_concurrency::ServiceConcurrencyV1,
};
mod diagnostic;
mod discovery;
#[cfg(any(windows, target_os = "linux"))]
mod discovery_bootstrap;
mod native_tls;
#[cfg(test)]
pub(in crate::native_pipeline::service) use discovery::test_slow_cached_receipt;
#[cfg(test)]
pub(in crate::native_pipeline::service) use discovery::validated_uca_node_locator;
pub(crate) use discovery::ReadRoute;
pub use discovery::ReadSnapshot;
pub use discovery::{
    check_installed_profile, discover_acode_pairing_routes_v1,
    discover_existing_verified_receipt_at, discover_installed, discover_installed_from_profile,
    discover_uca_command_routes, discover_uca_command_routes_in, discover_verified_receipt,
    discover_verified_receipt_at, discover_verified_receipt_from_profile, export_activation_parent,
    export_discovered_receipt_proof, follow_and_serve_installed_state, follow_installed_execution,
    follow_installed_first_enrollment, follow_installed_registration, follow_installed_state,
    prepare_uca_authority_transfer, prove_installed_uca_authority, run_installed_acode_pairing,
    run_installed_native_locator_publisher, run_installed_native_uca_locator_publisher,
    run_installed_public_read_archive, run_installed_public_read_snapshot,
    run_installed_uca_application, run_installed_uca_registration,
    serve_installed_public_read_snapshot, serve_installed_read_snapshot,
    submit_reviewed_registration, sync_installed_chain, sync_installed_chain_observed,
    sync_installed_chain_with_identity, sync_installed_state, sync_installed_state_from_validator,
    sync_installed_state_with_identity, uca_number_proof, verify_installed_receipt_at_parent,
    verify_installed_receipt_at_parent_in, verify_installed_receipt_proof,
    verify_installed_registration_evidence, verify_installed_uca_authority,
    verify_installed_uca_execution, verify_transferred_uca_authority, verify_uca_authority_object,
    write_economic_genesis_discovery_profile, InstalledUcaAuthority, NativeNodeEnrollment,
    NativeNodeEnrollmentCustody, NativeNodeEnrollmentMode, ReceiptLocation, ResolvedReceivingV2,
    ResolvedUcaAddressV2, UcaAuthorityReviewV1, VerifiedEnrollmentVoucher, VerifiedFirstEnrollment,
    VerifiedFounderReceiving, VerifiedNativeEconomics, VerifiedPaidReceiving,
    MAX_UCA_AUTHORITY_PROOF_BYTES,
};
pub use discovery::{
    replay_discovered_private_payment_body, replay_installed_private_payment_body,
    verify_installed_private_payment_archive, CertifiedNovRecipientAuthority,
    CertifiedNovSpendPaths, InstalledNovRecipientState, PreparedPrivatePaymentProposal,
};
#[cfg(any(windows, target_os = "linux"))]
pub use discovery_bootstrap::run_discovery_bootstrap;
pub mod acode_pairing;
mod observation;
mod probe;
mod query_carrier;
mod uca_write;
#[cfg(test)]
pub(super) use query_carrier::test_same_identity_reconnect;
#[cfg(feature = "iroh-transport")]
pub(crate) use query_carrier::{connect_route, connect_route_observed, QuerySession};
pub(crate) use uca_write::{
    may_submit as uca_carrier_may_submit, Command as UcaCarrierCommand,
    Outcome as UcaCarrierOutcome,
};
mod relay;
#[cfg(test)]
pub(in crate::native_pipeline::service) use discovery::assert_resident_uca_publication;
use discovery::Discovery;
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::BTreeSet,
    future::{poll_fn, Future},
    io::{Read, Write},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    task::Poll,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

const MAX_CONFIG: usize = 1024 * 1024;
const SELECTOR: &[u8; 8] = b"NVCHAIN1";
const TLS_CONTINUITY_SELECTOR: &[u8; 8] = b"NVTLS002";
const OBJECT_ENTRY: &[u8; 8] = b"NVNETOB1";
const DISCOVERY_ENTRY: &[u8; 8] = novovm_network::discovery_control::NATIVE_DISCOVERY_ENTRY;
const RELAY_BYTES_PER_MINUTE: u64 =
    novovm_network::discovery_control::NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE;

// Sign and retry well inside the directory lease. An identical revision
// cannot extend the lease, even while its signed record is still valid.
const LOCATOR_PUBLICATION_INTERVAL: Duration =
    Duration::from_secs(RENDEZVOUS_MAX_TTL_V1.as_secs() / 3);

fn native_locator_renewal(protocol: [u8; 32], publishes_public_read: bool) -> Duration {
    if super::config::is_economic_genesis_protocol(protocol) {
        LOCATOR_PUBLICATION_INTERVAL
    } else if publishes_public_read {
        RENDEZVOUS_MAX_TTL_V1 / 2
    } else {
        Duration::from_secs(40)
    }
}

/// Local pin for the first reciprocal challenge. Never a locator or a business route.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::native_pipeline::service) struct ObserverProbePin {
    transport_sha256: String,
    uca: String,
    address: SocketAddr,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Local, opt-in bounded binary diagnostic commands; never remote input.
    #[serde(default)]
    pub probe_control_file: Option<PathBuf>,
    /// Existing approved Iroh relays, not automatically obtained from a peer.
    pub relays: Vec<String>,
    pub nameserver: IpAddr,
    pub bind_address: SocketAddr,
    /// Public signed locator; never a secret/custody file.
    pub public_record_file: PathBuf,
    /// Independent protected carrier seed; never the ML-DSA/asset secret.
    #[serde(default)]
    pub carrier_identity_file: Option<PathBuf>,
    /// This self-run validator set's public locator inputs, refreshed in place.
    /// Their keys MUST match the original genesis transport mapping.
    pub peer_records: Vec<PathBuf>,
    /// Explicitly provide/consume public routing metadata, not chat contacts.
    #[serde(default)]
    pub discovery: bool,
    /// Locally selected bootstrap coordinates; they grant no consensus rights.
    #[serde(default)]
    pub discovery_seeds: Vec<PathBuf>,
    #[serde(default)]
    pub(in crate::native_pipeline::service) observer_probe: Option<ObserverProbePin>,
    /// Permanent owner enrollment for publication through this carrier.
    #[serde(default)]
    pub uca_number: Option<String>,
    /// Restricted UCA V2 startup before the owner has a finalized enrollment.
    #[serde(default)]
    pub uca_bootstrap_only: bool,
    /// Publish the original native query socket's concrete bound address.
    #[serde(default)]
    pub publish_native_query_address: bool,
    /// Offer this node's public state service to clients that do not know its key.
    #[serde(default)]
    pub publish_public_read_provider: bool,
    /// Opt-in resource provision/consumption under the original hop contract.
    #[serde(default)]
    pub relay_forwarding: bool,
    #[serde(default)]
    pub(super) native_tls_relay: Option<native_tls::Config>,
    pub fallback_after_ms: u64,
    pub retry_ms: u64,
    pub udp_recovery_ms: u64,
}
impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config: Self = read_document(path)?;
        let base = path.parent().context("NOVONET config directory missing")?;
        for path in std::iter::once(&mut config.public_record_file)
            .chain(config.peer_records.iter_mut())
            .chain(config.discovery_seeds.iter_mut())
            .chain(config.carrier_identity_file.iter_mut())
            .chain(config.probe_control_file.iter_mut())
        {
            if path.is_relative() {
                *path = base.join(&*path);
            }
        }
        if let Some(native_tls) = &mut config.native_tls_relay {
            native_tls.resolve(base)?;
            let path = &native_tls.identity_file;
            ensure!(
                path != &config.public_record_file
                    && path
                        != &config
                            .public_record_file
                            .with_extension("discovery-cache.json")
                    && config.carrier_identity_file.as_ref() != Some(path)
                    && config.probe_control_file.as_ref() != Some(path)
                    && !config.peer_records.contains(path)
                    && !config.discovery_seeds.contains(path),
                "private TLS carrier file cannot alias other network inputs or outputs"
            );
        }
        ensure!(
            (100..=60_000).contains(&config.fallback_after_ms)
                && (100..=60_000).contains(&config.retry_ms)
                && (1000..=300_000).contains(&config.udp_recovery_ms),
            "NOVONET bounded timing settings"
        );
        ensure!(
            (!config.peer_records.is_empty() || config.discovery)
                && config.peer_records.len() <= 63
                && config.discovery_seeds.len() <= 2
                && (config.discovery || config.discovery_seeds.is_empty())
                && !config.peer_records.contains(&config.public_record_file)
                && !config.discovery_seeds.contains(&config.public_record_file),
            "NOVONET locator inventory"
        );
        ensure!(
            config.peer_records.iter().collect::<BTreeSet<_>>().len() == config.peer_records.len()
                && config.discovery_seeds.iter().collect::<BTreeSet<_>>().len()
                    == config.discovery_seeds.len(),
            "duplicate NOVONET locator source"
        );
        if config.iroh_enabled() {
            config.carrier()?;
        } else {
            ensure!(
                !config.publish_public_read_provider
                    && !config.relay_forwarding
                    && config.probe_control_file.is_none(),
                "Iroh forwarding, public read advertising and hop diagnostics require Iroh"
            );
        }
        ensure!(
            config.probe_control_file.as_ref().is_none_or(|path| path
                != &config.public_record_file
                && path
                    != &config
                        .public_record_file
                        .with_extension("discovery-cache.json")
                && config.carrier_identity_file.as_ref() != Some(path)
                && !config.peer_records.contains(path)
                && !config.discovery_seeds.contains(path)),
            "probe command cannot alias network identity or locator inputs"
        );
        ensure!(
            config.carrier_identity_file.as_ref().is_none_or(|path| path
                != &config.public_record_file
                && path
                    != &config
                        .public_record_file
                        .with_extension("discovery-cache.json")
                && !config.peer_records.contains(path)
                && !config.discovery_seeds.contains(path)),
            "private carrier file cannot be a public locator"
        );
        Ok(config)
    }
    pub fn validate_node_identity(&self, protocol: [u8; 32]) -> Result<()> {
        self.publication_uca(protocol).map(|_| ())
    }

    pub(super) fn publication_uca(
        &self,
        protocol: [u8; 32],
    ) -> Result<Option<novovm_protocol::uca_number::ProofPositionV2>> {
        use novovm_protocol::uca_number::ProofPositionV2;
        let requires_uca = protocol == super::config::phone_recovery_genesis_protocol_commitment();
        if let Some(pin) = &self.observer_probe {
            ensure!(
                requires_uca
                    && self.iroh_enabled()
                    && !self.uca_bootstrap_only
                    && self.publish_native_query_address
                    && self.discovery
                    && pin.transport_sha256.len() == 64
                    && pin.transport_sha256.bytes().all(|c| c.is_ascii_hexdigit())
                    && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(
                        pin.address
                    )
                    && pin.address.port() >= 1024,
                "invalid directory observation probe scope"
            );
            let owner = ProofPositionV2::identity(
                novovm_protocol::uca_number::parse_identity_number(&pin.uca)?,
            );
            ensure!(
                self.uca_number
                    .as_deref()
                    .map(str::parse::<ProofPositionV2>)
                    .transpose()?
                    != Some(owner),
                "own UCA cannot witness the local endpoint"
            );
        }
        if self.uca_bootstrap_only {
            ensure!(
                requires_uca && self.uca_number.is_none() && !self.relay_forwarding
                    && self.probe_control_file.is_none(),
                "UCA bootstrap cannot mix with a node identity, relay forwarding or diagnostic service"
            );
            return Ok(None);
        }
        let Some(number) = &self.uca_number else {
            ensure!(
                !requires_uca,
                "a V14 UCA node needs its UCA number or explicit bootstrap-only configuration"
            );
            return Ok(None);
        };
        let position: ProofPositionV2 = number.parse()?;
        self.check_locator_address(protocol, position)?;
        Ok(Some(position))
    }

    fn check_locator_address(
        &self,
        protocol: [u8; 32],
        position: novovm_protocol::uca_number::ProofPositionV2,
    ) -> Result<()> {
        ensure!(
            self.discovery && !self.discovery_seeds.is_empty()
                && InstalledUcaAuthority::supports_directory_protocol(protocol)
                && position.proof_index == novovm_protocol::uca_number::ProofPositionV2::IDENTITY
                && position.block_height != 0,
            "UCA locator requires a supported directory protocol, an identity number and discovery sources"
        );
        Ok(())
    }

    fn iroh_enabled(&self) -> bool {
        !self
            .native_tls_relay
            .as_ref()
            .is_some_and(|tls| tls.disable_iroh)
    }

    fn carrier(&self) -> Result<IrohConfigV1> {
        IrohConfigV1::new(&self.relays, self.nameserver)?.with_bind_address(self.bind_address)
    }
}
fn read_document<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take((MAX_CONFIG + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_CONFIG, "NOVONET local document size");
    serde_json::from_slice(&bytes).context("decode NOVONET local metadata")
}
fn wall_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

#[derive(Clone, Copy)]
struct PeerView {
    fallback: bool,
    session: Option<[u8; 16]>,
    logical_session: Option<[u8; 16]>,
    bound: bool,
}
struct TlsHandoff {
    authorization: native_tls::HandoffAuthorization,
    previous: Option<([u8; 16], [u8; 16])>,
    continuity: Option<novovm_network::bound_session::AuthenticatedObjectContinuityV1>,
}
struct Connected {
    peer: usize,
    endpoint: NativeEndpoint,
    accepted: oneshot::Sender<bool>,
    tls: Option<TlsHandoff>,
}
type Job<'a> = Pin<Box<dyn Future<Output = Result<()>> + 'a>>;
// Borrow the resident's current admission for one synchronous carrier turn.
// The address alone never authorizes publication; the locator still reads
// origin and device grant through the same finalized-state owner.
#[derive(Clone, Copy, Default)]
enum PublicationMode {
    #[default]
    Independent,
    Resident(Option<novovm_protocol::uca_number::ProofPositionV2>),
}
type LocalEnrollment = Rc<Cell<PublicationMode>>;
struct CarrierAttempt<'a> {
    future: Job<'a>,
    coordinates: Vec<(Vec<u8>, IrohAddressV1)>,
    adopted: Arc<AtomicBool>,
}

#[derive(Clone, Serialize)]
struct FailureDetail {
    ordinal: u64,
    stage: &'static str,
    peer: Option<usize>,
    error: String,
}
#[derive(Default, Serialize)]
struct FailureDetails {
    first: Option<FailureDetail>,
    last: Option<FailureDetail>,
}
#[derive(Default)]
struct NetworkFailures {
    carrier: observation::CarrierObservations,
    tls_lease_expiries: AtomicU64,
    tls_continuity_adoptions: AtomicU64,
    count: AtomicU64,
    omitted: AtomicU64,
    details: Mutex<FailureDetails>,
}
impl NetworkFailures {
    fn record(&self, stage: &'static str, peer: Option<usize>, error: &anyhow::Error) {
        let ordinal = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        // Only first/latest bounded control-plane errors. Never wait for the report writer.
        let Ok(mut details) = self.details.try_lock() else {
            self.omitted.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let detail = FailureDetail {
            ordinal,
            stage,
            peer,
            error: format!("{error:#}").chars().take(512).collect(),
        };
        if details.first.is_none() {
            details.first = Some(detail.clone());
        }
        details.last = Some(detail);
    }
    #[cfg(test)]
    fn observation(&self) -> serde_json::Value {
        serde_json::to_value(self.report_snapshot()).unwrap()
    }
    fn report_snapshot(&self) -> impl Serialize + Send + use<> {
        let details = self
            .details
            .try_lock()
            .ok()
            .map(|d| (d.first.clone(), d.last.clone()));
        let omitted = self.omitted.load(Ordering::Relaxed);
        crate::native_pipeline::report::Deferred(move || match &details {
            Some((first, last)) => {
                serde_json::json!({"available":true,"first":first,"last":last,"omitted":omitted})
            }
            None => serde_json::json!({"available":false,"omitted":omitted}),
        })
    }
}

/// The pinned future owns its scope/streams. No borrowed pump escapes into the
/// node struct, and no partial frame future is discarded between tick polls.
pub struct Driver {
    diagnostic: diagnostic::Shared,
    probe_control: Option<probe::Control>,
    work: Job<'static>,
    runtime: tokio::runtime::Runtime,
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::Receiver<Connected>,
    queries: mpsc::Receiver<query_carrier::Read>,
    uca_writes: mpsc::Receiver<uca_write::Command>,
    stop: Arc<AtomicBool>,
    started: Instant,
    config: Config,
    next_udp_probe: Vec<Instant>,
    native_tls_peers: Vec<bool>,
    recovery: Option<discovery::RecoveryDirectory>,
    closed: bool,
    finished: bool,
    activated: bool,
    allow_transport_scoped_reads: bool,
    uca_finality: tokio::sync::watch::Sender<Option<(u64, [u8; 32])>>,
    enrollment: LocalEnrollment,
    failures: Arc<NetworkFailures>,
    resources: Arc<ServiceConcurrencyV1>,
}
impl Driver {
    pub fn new(config: Config, node: &mut ResidentNode) -> Result<Self> {
        Self::new_with_query_peers(config, node, None)
    }

    pub(super) fn new_with_query_peers(
        config: Config,
        node: &mut ResidentNode,
        query_peers: Option<Arc<[Vec<u8>]>>,
    ) -> Result<Self> {
        ensure!(
            !config.publish_public_read_provider
                || (config.discovery && !config.relays.is_empty() && node.public_state_sync
                    && node.native_client_limit > 0 && query_peers.is_none()),
            "public read provider publication requires discovery, an approved relay and state queries open to authenticated clients"
        );
        let keys = (0..node.controller.peer_count())
            .map(|peer| node.controller.peer_transport_key(peer))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            (config.discovery && config.peer_records.len() <= keys.len())
                || keys.len() == config.peer_records.len(),
            "NOVONET locator inputs must cover original validator peers"
        );
        let identity = node.transport_identity();
        let pins = (
            node.template.chain_id,
            node.template.genesis_config_commitment,
            node.template.protocol_commitment,
        );
        if let Some(mode) = node.v14_node_startup {
            ensure!(
                config.publication_uca(pins.2)? == mode.address(),
                "V14 NOVONET configuration differs from the validated resident startup identity"
            );
        }
        if config.probe_control_file.is_some() {
            node.controller.enable_network_probe(Instant::now());
        }
        let observer = node.controller.network_probe_diagnostics();
        let enabled = config.probe_control_file.is_some() && config.relay_forwarding;
        let query_address = if config.publish_native_query_address {
            ensure!(
                config.discovery && node.native_client_limit > 0,
                "published native query requires discovery and a query lane"
            );
            Some(NativePublication {
                bound: node.native_udp_address,
                observations: node.controller.observe_configured_udp_v1()?,
            })
        } else {
            None
        };
        let driver = Self::with_material(
            config,
            identity,
            keys,
            pins,
            observer,
            query_address,
            node.native_client_limit > 0,
            query_peers,
        )?;
        if node.v14_node_startup.is_some()
            && driver.config.discovery
            && !driver.config.discovery_seeds.is_empty()
        {
            driver.enrollment.set(PublicationMode::Resident(None));
        }
        if let Some(directory) = driver.recovery.as_ref().filter(|d| !d.keys().is_empty()) {
            node.controller.set_recovery_authority_v1(
                directory.keys(),
                directory.authority(driver.uca_finality.subscribe()),
            )?;
        }
        if enabled {
            driver
                .diagnostic
                .lock()
                .map_err(|_| anyhow::anyhow!("diagnostic state poisoned"))?
                .identities = Some(node.controller.network_probe_identities());
        }
        Ok(driver)
    }
    fn with_material(
        config: Config,
        identity: TransportIdentity,
        keys: Vec<Vec<u8>>,
        pins: (u64, [u8; 32], [u8; 32]),
        observer: Option<Arc<NativeTransferDiagnosticsV1>>,
        query_address: Option<NativePublication>,
        queries_enabled: bool,
        query_peers: Option<Arc<[Vec<u8>]>>,
    ) -> Result<Self> {
        ensure!(
            !keys.is_empty()
                && ((config.discovery && config.peer_records.len() <= keys.len())
                    || keys.len() == config.peer_records.len()),
            "NOVONET peer inventory"
        );
        let uca = config.publication_uca(pins.2)?;
        let native_tls_peers = if let Some(relay) = &config.native_tls_relay {
            ensure!(
                uca.is_some()
                    && queries_enabled
                    && pins.2 == super::config::phone_recovery_genesis_protocol_commitment(),
                "native TLS relay requires formal V14 UCA authorization and local authority reads"
            );
            relay.configured_peers(&keys)?
        } else {
            vec![false; keys.len()]
        };
        let mut recovery = config
            .native_tls_relay
            .as_ref()
            .map(|tls| {
                tls.recovery_targets()
                    .map(discovery::RecoveryDirectory::new)
            })
            .transpose()?;
        let started = Instant::now();
        let views = Arc::new(Mutex::new(vec![
            PeerView {
                fallback: false,
                session: None,
                logical_session: None,
                bound: false
            };
            keys.len()
        ]));
        let stop = Arc::new(AtomicBool::new(false));
        let failures = Arc::new(NetworkFailures::default());
        let diagnostic = Arc::new(Mutex::new(diagnostic::State::default()));
        let resources = ServiceConcurrencyV1::from_host();
        // One result per configured connection, not a business/data send queue.
        let (sender, connected) = mpsc::sync_channel(keys.len());
        let (requests, queries) = mpsc::sync_channel(1);
        let (uca_write_tx, uca_writes) =
            mpsc::sync_channel(resources.snapshot().inbound_connections());
        let uca_writer = queries_enabled.then(|| uca_write::Ingress {
            writes: uca_write::supports_command(pins.2, false).then_some(uca_write_tx),
            resources: resources.clone(),
            pairing: Arc::default(),
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (uca_finality, uca_finality_reader) = tokio::sync::watch::channel(None);
        if let (Some(publication), Some(local)) = (&query_address, uca) {
            if queries_enabled
                && pins.2 == super::config::phone_recovery_genesis_protocol_commitment()
            {
                recovery
                    .get_or_insert_with(|| discovery::RecoveryDirectory::new(Vec::new()))
                    .discover_observers(local, publication.clone());
            }
        }
        let enrollment = LocalEnrollment::default();
        let work = Box::pin(run(
            config.clone(),
            identity,
            keys,
            pins,
            views.clone(),
            sender,
            query_carrier::Ingress {
                requests,
                slot: queries_enabled.then(|| Arc::new(query_carrier::QuerySlot::default())),
                peers: query_peers,
                uca_admission: None,
                uca_writer,
            },
            stop.clone(),
            failures.clone(),
            observer,
            diagnostic.clone(),
            resources.clone(),
            query_address,
            uca_finality_reader,
            enrollment.clone(),
            recovery.clone(),
        ));
        let next_udp_probe = vec![
            started;
            views
                .lock()
                .map_err(|_| anyhow::anyhow!("NOVONET views poisoned"))?
                .len()
        ];
        Ok(Self {
            diagnostic,
            probe_control: config.probe_control_file.clone().map(probe::Control::new),
            work,
            runtime,
            views,
            connected,
            queries,
            uca_writes,
            stop,
            started,
            config,
            next_udp_probe,
            native_tls_peers,
            recovery,
            closed: false,
            finished: false,
            activated: false,
            allow_transport_scoped_reads: pins.2
                != super::config::phone_recovery_genesis_protocol_commitment(),
            uca_finality,
            enrollment,
            failures,
            resources,
        })
    }
    pub fn step_product(
        &mut self,
        product: &mut super::rpc::RpcLifecycle,
        now: Instant,
    ) -> Result<()> {
        if matches!(self.enrollment.get(), PublicationMode::Resident(_)) {
            self.enrollment.set(PublicationMode::Resident(
                product.node.authorized_node_address(),
            ));
            let result = self.step(&mut product.node.controller, now);
            self.enrollment.set(PublicationMode::Resident(None));
            result?;
        } else {
            self.step(&mut product.node.controller, now)?;
        }
        if let Ok(command) = self.uca_writes.try_recv() {
            product.handle_uca_carrier_command(command, now)?;
        }
        if let Ok(read) = self.queries.try_recv() {
            if !read.answer.is_closed() {
                let answer = if read.locator_authority {
                    product.answer_locator_authority_query(&read.request.query, now)?
                } else {
                    // V2 transport-only streams support discovery and public synchronization.
                    // A transport key alone cannot turn them into a scoped service session.
                    let scoped_peer = read
                        .peer_id
                        .as_deref()
                        .filter(|_| self.allow_transport_scoped_reads);
                    product.answer_carrier_query(&read.request.query, scoped_peer, now)?
                };
                let _ = read.answer.send(answer);
            }
        }
        Ok(())
    }
    pub fn step(&mut self, node: &mut NativeLifecycle, now: Instant) -> Result<()> {
        let certified = (!node.is_recovering()).then(|| {
            let parent = node.parent();
            (parent.height, parent.state_root)
        });
        self.uca_finality.send_if_modified(|known| {
            if *known == certified {
                return false;
            }
            *known = certified;
            true
        });
        if let Some(control) = &mut self.probe_control {
            node.enable_network_probe(now);
            if let Some(command) = self
                .runtime
                .block_on(async { poll_fn(|cx| Poll::Ready(control.poll(cx, now))).await })
            {
                control.record(command.and_then(|command| {
                    use crate::native_pipeline::consensus::native_lifecycle::probe::ProbeCommand;
                    match command {
                        ProbeCommand::Start(_) | ProbeCommand::Cancel(_) => {
                            node.network_probe_command(command, wall_ms()?, now)
                        }
                        _ => self
                            .diagnostic
                            .lock()
                            .map_err(|_| anyhow::anyhow!("diagnostic state poisoned"))?
                            .command(command, wall_ms()?, now),
                    }
                }));
            }
        }
        {
            let mut views = self
                .views
                .lock()
                .map_err(|_| anyhow::anyhow!("NOVONET views poisoned"))?;
            for (peer, view) in views.iter_mut().enumerate() {
                let session = node.peer_session_id(peer);
                let bound = session.is_some() && node.peer_uses_bound_carrier(peer)?;
                let stale = node.peer_last_authenticated(peer).unwrap_or(self.started);
                *view = PeerView {
                    session,
                    logical_session: self.native_tls_peers[peer]
                        .then(|| node.peer_application_session_id(peer))
                        .flatten(),
                    bound,
                    fallback: !bound
                        && (self.native_tls_peers[peer] || node.peer_pending_deliveries(peer)? > 0)
                        && now.saturating_duration_since(stale)
                            >= Duration::from_millis(self.config.fallback_after_ms),
                };
                if bound && now >= self.next_udp_probe[peer] {
                    node.request_udp_recovery_v1(peer, wall_ms()?, now)?;
                    self.next_udp_probe[peer] =
                        now + Duration::from_millis(self.config.udp_recovery_ms);
                }
            }
        }
        self.poll_network()?;
        for _ in 0..node.peer_count() {
            let Ok(connection) = self.connected.try_recv() else {
                break;
            };
            let continuity = if self.native_tls_peers[connection.peer] {
                let current = node
                    .peer_application_session_id(connection.peer)
                    .zip(node.peer_session_id(connection.peer));
                let Some(tls) = connection.tls.filter(|tls| {
                    tls.previous == current
                        && !connection.accepted.is_closed()
                        && tls
                            .authorization
                            .permits(*self.uca_finality.borrow(), Instant::now())
                }) else {
                    let _ = connection.accepted.send(false);
                    continue;
                };
                tls.continuity
            } else {
                None
            };
            let resuming = continuity.is_some();
            let result = node.adopt_bound_carrier_if_needed(
                connection.peer,
                connection.endpoint,
                now,
                Duration::from_millis(self.config.fallback_after_ms),
                continuity,
            );
            let accepted = matches!(&result, Ok(true));
            if accepted {
                if resuming {
                    self.failures
                        .tls_continuity_adoptions
                        .fetch_add(1, Ordering::Relaxed);
                }
                self.views
                    .lock()
                    .map_err(|_| anyhow::anyhow!("NOVONET views poisoned"))?[connection.peer] =
                    PeerView {
                        session: node.peer_session_id(connection.peer),
                        logical_session: node.peer_application_session_id(connection.peer),
                        bound: true,
                        fallback: false,
                    };
                self.next_udp_probe[connection.peer] =
                    now + Duration::from_millis(self.config.udp_recovery_ms);
            }
            let _ = connection.accepted.send(accepted);
            result?;
        }
        Ok(())
    }
    fn poll_network(&mut self) -> Result<()> {
        ensure!(!self.finished, "NOVONET owner already exited");
        self.activated = true;
        let mut finished = false;
        let result = self.runtime.block_on(async {
            // Let the SAME retained reactor run its ready drivers. No new
            // thread, nested runtime, timed batch wait or full handshake wait.
            tokio::task::yield_now().await;
            poll_fn(|cx| match self.work.as_mut().poll(cx) {
                Poll::Ready(result) => {
                    finished = true;
                    Poll::Ready(result)
                }
                Poll::Pending => Poll::Ready(Ok(())),
            })
            .await
        });
        self.finished = finished;
        result
    }
    #[cfg(test)]
    pub fn observation(&self) -> serde_json::Value {
        serde_json::to_value(self.report_snapshot()).unwrap()
    }
    pub fn report_snapshot(&self) -> impl Serialize + Send + use<> {
        use crate::native_pipeline::report::record;
        let resources = self.resources.snapshot();
        let carrier_counts = self
            .views
            .try_lock()
            .map(|views| {
                if self.closed || self.finished {
                    (0, 0)
                } else {
                    let mut bound = 0;
                    let mut tls = 0;
                    for (view, use_tls) in views.iter().zip(&self.native_tls_peers) {
                        bound += usize::from(view.bound);
                        tls += usize::from(view.bound && *use_tls);
                    }
                    (bound, tls)
                }
            })
            .ok();
        let fallback = if self.config.native_tls_relay.is_some() {
            "native_tls_relay_for_pinned_peers"
        } else {
            "iroh"
        };
        record! { default: "native_novorudp", fallback: fallback,
            installed_bound_peer_routes: carrier_counts.map(|(bound, _)| bound),
            installed_native_tls_relay_peer_routes: carrier_counts.map(|(_, tls)| tls),
            native_tls_lease_expiries: self.failures.tls_lease_expiries.load(Ordering::Relaxed),
            native_tls_continuity_adoptions: self.failures.tls_continuity_adoptions.load(Ordering::Relaxed),
            carrier_resources: record! {
                effective_connection_limit: resources.connection_limit,
                admission_rejections: resources.connection_admission_rejections,
            },
            probe_control: self.probe_control.as_ref().map(|control| control.report_snapshot()),
            diagnostic_relay: self.diagnostic.try_lock().ok().map(|s| s.report_snapshot()),
            iroh_enabled: self.config.iroh_enabled(),
            peer_discovery_rpc: self.config.discovery && self.config.iroh_enabled(),
            connection_failures: self.failures.count.load(Ordering::Relaxed),
            failure_details: self.failures.report_snapshot(),
            carrier_observation: self.failures.carrier.report_snapshot(),
            global_auto_discovery: false, native_multihop_accepted: false,
        }
    }
    pub fn close(&mut self) -> Result<()> {
        if self.closed || self.finished || !self.activated {
            return Ok(());
        }
        self.stop.store(true, Ordering::Release);
        let mut finished = false;
        let result = self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let result = self.work.as_mut().await;
                finished = true;
                result
            })
            .await
            .context("NOVONET owner cleanup deadline")?
        });
        self.finished = finished;
        self.closed = result.is_ok();
        result
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            eprintln!("NOVONET owner cleanup failed: {error:#}");
        }
    }
}

#[derive(Clone)]
struct Candidate {
    key: Vec<u8>,
    route: IrohAddressV1,
    expires: u64,
    sequence: u64,
}
#[derive(Debug)]
struct ServiceSelectionMismatch;
impl std::fmt::Display for ServiceSelectionMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("native service selection or fixed chain pins rejected")
    }
}
impl std::error::Error for ServiceSelectionMismatch {}
fn terminal_session_rejection(error: &anyhow::Error) -> bool {
    error.is::<ServiceSelectionMismatch>()
        || error.is::<novovm_network::relay::hop::RelayProtocolRejected>()
        || matches!(
            error.downcast_ref::<novovm_network::bound_session::BoundSessionError>(),
            Some(
                novovm_network::bound_session::BoundSessionError::Authentication(_)
                    | novovm_network::bound_session::BoundSessionError::Local(_)
            )
        )
}
// Distinct existing owners are passed explicitly; no combined authority object.
#[allow(clippy::too_many_arguments)]
async fn run(
    config: Config,
    identity: TransportIdentity,
    keys: Vec<Vec<u8>>,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    queries: query_carrier::Ingress,
    stop: Arc<AtomicBool>,
    failures: Arc<NetworkFailures>,
    observer: Option<Arc<NativeTransferDiagnosticsV1>>,
    diagnostic: diagnostic::Shared,
    resources: Arc<ServiceConcurrencyV1>,
    query_address: Option<NativePublication>,
    uca_finality: tokio::sync::watch::Receiver<Option<(u64, [u8; 32])>>,
    enrollment: LocalEnrollment,
    recovery: Option<discovery::RecoveryDirectory>,
) -> Result<()> {
    if !config.iroh_enabled() {
        // Do not bind, generate Iroh custody, publish fictitious coordinates or
        // construct an alternate network loop. TLS admission owns both UCA watches.
        let (_, relay_checked) = tokio::sync::watch::channel(None);
        return serve(
            None,
            resources,
            &config,
            &identity,
            &keys,
            pins,
            &views,
            &connected,
            &queries,
            &stop,
            &failures,
            observer,
            diagnostic,
            query_address,
            uca_finality,
            enrollment,
            relay_checked,
            recovery,
        )
        .await;
    }
    let check_stop = stop.clone();
    let mut carrier = config
        .carrier()?
        .with_service_concurrency(resources.clone());
    // Same opt-in as the original delivery observer; no telemetry on normal IO.
    failures
        .carrier
        .enabled
        .store(observer.is_some(), Ordering::Relaxed);
    if observer.is_some() {
        let observations = failures.clone();
        carrier = carrier.with_inbound_observer(move |event| observations.carrier.inbound(event));
    }
    if let Some(path) = &config.carrier_identity_file {
        if !path.try_exists()? {
            ensure!(
                !config.public_record_file.try_exists()?,
                "carrier custody missing after locator publication; no silent regeneration"
            );
            novovm_relay::purpose_keys::carrier::create(path, pins.0, identity.public_key())?;
        }
        carrier = carrier.with_owned_service_identity(
            novovm_relay::purpose_keys::carrier::read(path, pins.0, identity.public_key())?,
        )?;
    }
    let owner = IrohEndpointOwnerV1::bind(carrier, move || {
        ensure!(!check_stop.load(Ordering::Acquire), "NOVONET owner stopped");
        Ok(())
    })
    .await?;
    let check_stop = stop.clone();
    let service_stop = stop.clone();
    let result = owner
        .with_continuous_service_v4(
            move || {
                ensure!(!check_stop.load(Ordering::Acquire), "NOVONET owner stopped");
                Ok(())
            },
            move |scope| {
                Box::pin(async move {
                    let address = config.publication_uca(pins.2)?.filter(|_| {
                        config.relay_forwarding
                            && pins.2 == super::config::phone_recovery_genesis_protocol_commitment()
                    });
                    let (verdict, relay_checked) = tokio::sync::watch::channel(None);
                    let authorization = relay::watch_local_uca(
                        address,
                        pins,
                        identity.public_key().to_vec(),
                        queries.clone(),
                        uca_finality.clone(),
                        verdict,
                    );
                    tokio::select! {
                        result = authorization => result,
                        result = serve(
                        Some(scope),
                        resources,
                        &config,
                        &identity,
                        &keys,
                        pins,
                        &views,
                        &connected,
                        &queries,
                        &service_stop,
                        &failures,
                        observer,
                        diagnostic,
                        query_address,
                        uca_finality,
                        enrollment,
                        relay_checked,
                        recovery,
                        ) => result,
                    }
                })
            },
        )
        .await;
    let close = owner.close().await;
    if stop.load(Ordering::Acquire) {
        close
    } else {
        result.and(close)
    }
}

// Both discovery namespaces are indexed by the same authenticated transport key.
/// A wildcard listener accepts packets at the host interface address and its
/// own bound port. Never infer a native public mapping from an Iroh endpoint.
#[derive(Clone)]
struct NativePublication {
    bound: SocketAddr,
    observations: novovm_network::novorudp::endpoint::ConfiguredUdpObservationsV1,
}

/// A publishable address is minted by the resident native listener owner only.
#[derive(Clone, Copy)]
struct QualifiedNativeEndpoint {
    address: SocketAddr,
    expires_at_ms: u64,
}

fn select_native_publication_address(
    bound: SocketAddr,
    previous: Option<SocketAddr>,
    interfaces: &[(bool, std::net::IpAddr)],
    evidence: impl IntoIterator<Item = novovm_network::novorudp::endpoint::ObservedUdpAddressV1>,
    wall_ms: u64,
) -> Option<novovm_network::novorudp::endpoint::ObservedUdpAddressV1> {
    use novovm_network::endpoint_observation::is_public_observed_endpoint_v2;
    evidence
        .into_iter()
        .filter_map(|witness| {
            let address = witness.address;
            if address.is_ipv4() != bound.is_ipv4()
                || witness.expires_at_ms <= wall_ms
                || address.port() == 0
                || address.ip().is_unspecified()
                || address.ip().is_loopback()
                || address.ip().is_multicast()
            {
                return None;
            }
            let public = is_public_observed_endpoint_v2(address);
            let local = (address.port() == bound.port()
                && (bound.ip().is_unspecified() || bound.ip() == address.ip()))
            .then(|| {
                interfaces
                    .iter()
                    .filter(|(_, ip)| *ip == address.ip())
                    .map(|(running, _)| *running)
                    .max()
            })
            .flatten();
            if (public && witness.independent_observers >= 2)
                || (!public && local.is_some() && witness.independent_observers > 0)
            {
                // Native-only publication requires a public witness. Keep affinity
                // within a reachability class, never pin LAN over qualified WAN.
                Some((
                    (
                        !public,
                        previous != Some(address),
                        local != Some(true),
                        address,
                    ),
                    witness,
                ))
            } else {
                None
            }
        })
        .min_by_key(|(order, _)| *order)
        .map(|(_, witness)| witness)
}

fn scan_native_publication_addresses() -> Vec<(bool, std::net::IpAddr)> {
    let mut addresses = Vec::new();
    for interface in netdev::get_interfaces() {
        if !interface.is_oper_up() || !interface.has_native_device() {
            continue;
        }
        let preferred = interface.is_running();
        addresses.extend(
            interface
                .ipv4
                .iter()
                .map(|network| (preferred, network.addr().into())),
        );
        addresses.extend(
            interface
                .ipv6
                .iter()
                .map(|network| (preferred, network.addr().into())),
        );
    }
    addresses
}

fn publication_endpoint(
    mut route: IrohServiceEndpointV1,
    public_read_relays: Option<&[String]>,
    query_address: Option<SocketAddr>,
) -> Result<Option<RelayEndpointV1>> {
    let mut endpoint = if let Some(approved) = public_read_relays {
        route.address.direct.clear();
        route
            .address
            .relays
            .retain(|relay| novovm_network::iroh_transport::approved_read_relay(approved, relay));
        if route.address.relays.is_empty() {
            return Ok(None);
        }
        route.endpoint()?
    } else if let Some(address) = query_address {
        novovm_network::discovery_control::native_chain_query_endpoint(&route, address)?
    } else {
        route.endpoint()?
    };
    endpoint.max_bytes_per_minute = RELAY_BYTES_PER_MINUTE;
    Ok(Some(endpoint))
}

#[allow(clippy::too_many_arguments)]
async fn serve<'a>(
    scope: Option<&'a IrohScopeV1>,
    resources: Arc<ServiceConcurrencyV1>,
    config: &Config,
    identity: &TransportIdentity,
    keys: &[Vec<u8>],
    pins: (u64, [u8; 32], [u8; 32]),
    views: &Arc<Mutex<Vec<PeerView>>>,
    connected: &mpsc::SyncSender<Connected>,
    queries: &query_carrier::Ingress,
    stop: &Arc<AtomicBool>,
    failures: &Arc<NetworkFailures>,
    observer: Option<Arc<NativeTransferDiagnosticsV1>>,
    diagnostic: diagnostic::Shared,
    query_address: Option<NativePublication>,
    uca_finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    enrollment: LocalEnrollment,
    relay_checked: tokio::sync::watch::Receiver<Option<relay::LocalUcaVerdict>>,
    recovery: Option<discovery::RecoveryDirectory>,
) -> Result<()> {
    // An isolated acceptance copy may serve an unregistered device while
    // keeping the test data restricted to that device's direct LAN path.
    #[cfg(test)]
    let isolated_peer = std::env::var_os("NOVOVM_QUERY_COPY_ISOLATED_IROH_PEER")
        .map(|value| value.to_string_lossy().parse::<std::net::Ipv4Addr>())
        .transpose()?;

    let local_uca = config
        .publication_uca(pins.2)?
        .filter(|_| pins.2 == super::config::phone_recovery_genesis_protocol_commitment());
    let tls = config
        .native_tls_relay
        .as_ref()
        .map(|relay| {
            let local = local_uca.context("native TLS relay requires a formal V14 UCA node")?;
            relay.open(keys, identity.public_key(), pins.0, local, stop.clone())
        })
        .transpose()?;
    let mut books = (0..keys.len())
        .map(|_| None)
        .collect::<Vec<Option<ServiceLeaseBookV1>>>();
    let mut candidates = (0..keys.len())
        .map(|_| None)
        .collect::<Vec<Option<Candidate>>>();
    let mut jobs = (0..keys.len())
        .map(|_| None)
        .collect::<Vec<Option<CarrierAttempt<'_>>>>();
    let mut pools = (0..keys.len())
        .map(|_| {
            RelayCandidatePoolV1::new(RelayCandidatePoolConfigV1 {
                cooldown_base_ms: config.retry_ms,
                cooldown_max_ms: 60_000,
            })
        })
        .collect::<Vec<_>>();
    let mut quarantined = vec![None; keys.len()];
    let mut tls_due = vec![Instant::now(); keys.len()];
    let routes = Arc::new(Mutex::new(vec![None; keys.len()]));
    // SAME advertised IrohServiceEndpointV1 allowance, shared across circuits,
    // not multiplied by peers, directions, retries or intermediate hops.
    // 2026-11-12: approved 128KiB/min candidate; two-relay authenticated time
    // coordination exhausted the previous 64KiB before the fixed probe send.
    let hop_budget = Arc::new(Mutex::new(
        novovm_network::novorudp::wire_budget::NativeWireBudget::new(
            RELAY_BYTES_PER_MINUTE,
            Instant::now(),
        )?,
    ));
    let mut attempts = vec![0usize; keys.len()];
    let record_kind = novovm_network::discovery_control::native_locator_id_v1(pins);
    let public_read_kind = config
        .publish_public_read_provider
        .then(|| novovm_network::discovery_control::public_read_locator_id_v1(pins));
    let renewal = native_locator_renewal(pins.2, public_read_kind.is_some());
    let mut discovery = config
        .discovery
        .then(|| {
            Discovery::with_owner(
                scope,
                resources.clone(),
                config,
                identity,
                keys,
                pins,
                failures.clone(),
                matches!(enrollment.get(), PublicationMode::Resident(_)),
            )
        })
        .transpose()?;
    if let (Some(discovery), Some(recovery)) = (&mut discovery, recovery) {
        discovery.enable_recovery(
            recovery,
            config.observer_probe.clone(),
            queries.clone(),
            uca_finality.clone(),
            Duration::from_millis(config.udp_recovery_ms),
        );
    }
    let mut instance = discovery
        .as_ref()
        .map(Discovery::instance)
        .transpose()?
        .unwrap_or_else(rand::random);
    let mut sequence = if config.public_record_file.exists() {
        let old: PeerSignedRelayRecordV1 = read_document(&config.public_record_file)?;
        novovm_network::product_directory::verify_relay_record_authenticity_v1(&old, identity)?;
        ensure!(
            old.relay_public_key == identity.public_key() && old.record_id == record_kind,
            "public locator file belongs to a different identity or chain domain"
        );
        old.sequence
    } else {
        0
    };
    let mut refresh = Instant::now();
    let mut publish_at = refresh;
    let mut native_address = None;
    // A reflector has no publication authority. Only use its short-lived
    // result to break a tie among independently qualified public addresses.
    let startup_hint = query_address.as_ref().and_then(|p| {
        (!p.bound.ip().is_loopback())
            .then(|| p.observations.request_binding_hint())
            .flatten()
    });
    let mut native_interfaces = Vec::new();
    let mut native_scan = None;
    let mut native_scan_at = refresh;
    let mut local_address = scope.map(|s| s.service_address()).transpose()?;
    let mut address_changed = scope
        .zip(local_address.as_ref())
        .map(|(s, addr)| Box::pin(s.service_address_changed(addr)));
    let mut accepting = scope.map(|s| Box::pin(s.accept_inbound()));
    let mut incoming: Vec<Job<'a>> = Vec::new();
    let mut diagnostic_job: Option<Job<'a>> = None;
    let mut updates = Vec::new();
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let now = Instant::now();
        // Bootstrap disallows TLS and relay forwarding. An authorized
        // enrollment enables only the originally configured discovery work.
        if let (Some(owner), PublicationMode::Resident(admitted)) =
            (&mut discovery, enrollment.get())
        {
            let active = owner.active_uca();
            // Stop a stale publication immediately. Retry a contested lock
            // on the usual refresh without interrupting the carrier.
            if active != admitted && (active.is_some() || now >= refresh) {
                match owner.bind_enrollment(config, admitted) {
                    Ok(Some(address)) => {
                        if let Some(publication) = query_address
                            .as_ref()
                            .filter(|_| config.uca_bootstrap_only && queries.slot.is_some())
                        {
                            let mut directory = discovery::RecoveryDirectory::new(Vec::new());
                            directory.discover_observers(address, publication.clone());
                            owner.enable_recovery(
                                directory,
                                None,
                                queries.clone(),
                                uca_finality.clone(),
                                Duration::from_millis(config.udp_recovery_ms),
                            );
                        }
                        refresh = now;
                        publish_at = now;
                    }
                    Ok(None) => {}
                    Err(error) => failures.record("discovery_local_uca_owner", None, &error),
                }
            }
        }
        if scope.is_some() && query_address.is_some() {
            if native_scan
                .as_ref()
                .is_some_and(tokio::task::JoinHandle::is_finished)
            {
                native_interfaces = native_scan
                    .take()
                    .expect("completed native address scan")
                    .await?;
                refresh = now;
            }
            if native_scan.is_none() && now >= native_scan_at {
                native_scan = Some(tokio::task::spawn_blocking(
                    scan_native_publication_addresses,
                ));
                native_scan_at = now + renewal;
            }
        }
        if diagnostic_job.is_some() && diagnostic::stop_requested(&diagnostic) {
            diagnostic_job = None;
            diagnostic::stopped(&diagnostic);
        }
        if now >= refresh {
            resources.refresh_host();
            let wall = wall_ms()?;
            let qualified = query_address.as_ref().and_then(|publication| {
                select_native_publication_address(
                    publication.bound,
                    native_address.or_else(|| startup_hint.as_ref()?.candidate()),
                    &native_interfaces,
                    publication.observations.current(wall),
                    wall,
                )
            });
            let address = qualified.map(|witness| witness.address);
            if native_address != address {
                native_address = address;
                publish_at = now;
            }
            if let Some(discovery) = &mut discovery {
                if discovery.rotate_if_due(now)? {
                    instance = discovery.instance()?;
                    publish_at = now;
                }
            }
            if scope.is_none() && now >= publish_at && config.publish_native_query_address {
                if let Some(owner) = &mut discovery {
                    if let Some(witness) = qualified.filter(|w| {
                        novovm_network::endpoint_observation::is_public_observed_endpoint_v2(
                            w.address,
                        )
                    }) {
                        sequence = sequence
                            .checked_add(1)
                            .context("NOVONET locator sequence exhausted")?;
                        owner.authorize_native_only(
                            queries,
                            QualifiedNativeEndpoint {
                                address: witness.address,
                                expires_at_ms: witness.expires_at_ms,
                            },
                            sequence,
                            wall,
                            query_address
                                .as_ref()
                                .is_some_and(|p| p.observations.responder_available_v1()),
                            config.public_record_file.clone(),
                        );
                    } else {
                        owner.suspend_local();
                    }
                }
                publish_at = now + renewal.min(LOCATOR_PUBLICATION_INTERVAL);
            }
            if let Some(scope) = scope.filter(|_| now >= publish_at) {
                let route = IrohServiceEndpointV1 {
                    instance,
                    address: if public_read_kind.is_some() {
                        scope.connected_relay_address()?
                    } else {
                        scope.address()?
                    },
                };
                if let Some(endpoint) = publication_endpoint(
                    route,
                    public_read_kind.as_ref().map(|_| config.relays.as_slice()),
                    native_address,
                )? {
                    sequence = sequence
                        .checked_add(1)
                        .context("NOVONET locator sequence exhausted")?;
                    let expires = wall
                        .checked_add(120_000)
                        .context("locator clock overflow")?;
                    let expires =
                        qualified.map_or(expires, |witness| expires.min(witness.expires_at_ms));
                    let sign = |kind: &str| {
                        sign_relay_record_v1(
                            identity,
                            kind,
                            vec![endpoint.clone()],
                            wall,
                            expires,
                            sequence,
                        )
                    };
                    let record = sign(&record_kind)?;
                    publish(&config.public_record_file, &record)?;
                    if let Some(discovery) = &mut discovery {
                        let public_read = public_read_kind.as_deref().map(sign).transpose()?;
                        let provider = discovery.active_uca().filter(|_| {
                            pins.2 == super::config::phone_recovery_genesis_protocol_commitment() && config.publish_native_query_address
                                && query_address.as_ref().is_some_and(|p| p.observations.responder_available_v1())
                                && address.is_some_and(novovm_network::endpoint_observation::is_public_observed_endpoint_v2)
                        });
                        discovery.set_local(&record, public_read.as_ref(), provider, now)?;
                        discovery.authorize_local_uca(
                            &record,
                            queries,
                            qualified.map(|witness| QualifiedNativeEndpoint {
                                address: witness.address,
                                expires_at_ms: witness.expires_at_ms,
                            }),
                        );
                    }
                    publish_at = now + renewal;
                } else {
                    if let Some(discovery) = &mut discovery {
                        discovery.suspend_local();
                    }
                    publish_at = now + Duration::from_secs(1);
                }
            }
            for path in &config.peer_records {
                let Ok(record) = read_document::<PeerSignedRelayRecordV1>(path) else {
                    continue;
                };
                updates.push(record);
            }
            if let Some(discovery) = &mut discovery {
                updates.extend(discovery.maintain(now, wall)?);
                discovery.update_bootstraps(&updates, wall);
                discovery.persist_bootstraps()?;
            }
            for record in updates.drain(..) {
                if record.record_id != record_kind {
                    continue;
                }
                let Some(peer) = keys.iter().position(|key| *key == record.relay_public_key) else {
                    continue;
                };
                let Ok(validated) = validate_relay_record_v1(&record, wall, identity) else {
                    continue;
                };
                let Ok(endpoint) = IrohServiceEndpointV1::from_record(&record) else {
                    continue;
                };
                let accepted = if let Some(book) = &mut books[peer] {
                    book.replace_self_owned_records(vec![record.clone()], wall)
                } else {
                    ServiceLeaseBookV1::new_self_owned(
                        SelfOwnedTrustV1 {
                            version: 2,
                            node_pins: BTreeSet::from([keys[peer].clone()]),
                        },
                        vec![record.clone()],
                        wall,
                        identity.clone(),
                    )
                    .map(|book| {
                        books[peer] = Some(book);
                    })
                };
                if accepted.is_ok() {
                    pools[peer].upsert_verified_record(validated)?;
                    for slot in &mut jobs {
                        if slot.as_ref().is_some_and(|job| {
                            !job.adopted.load(Ordering::Acquire)
                                && job.coordinates.iter().any(|(key, address)| {
                                    key == &keys[peer]
                                        && (address.endpoint_key != endpoint.address.endpoint_key
                                            || address.direct != endpoint.address.direct
                                            || address.relays != endpoint.address.relays)
                                })
                        }) {
                            // SAME signed-locator cancellation owner, now for
                            // every actual relay leg as well as direct targets.
                            // A connecting stale hop must not finish timing out
                            // against coordinates we already know were replaced.
                            // Healthy authenticated circuits are never torn down.
                            *slot = None;
                        }
                    }
                    candidates[peer] = Some(Candidate {
                        key: keys[peer].clone(),
                        route: endpoint.address,
                        expires: record.expires_at_ms,
                        sequence: record.sequence,
                    });
                    routes
                        .lock()
                        .map_err(|_| anyhow::anyhow!("NOVONET route view poisoned"))?[peer] =
                        candidates[peer].clone();
                }
            }
            if let Ok(mut state) = diagnostic.try_lock() {
                state.verified_locators = candidates
                    .iter()
                    .flatten()
                    .filter(|c| c.expires > wall)
                    .count();
            }
            refresh = now + Duration::from_secs(1);
        }
        if let Some(scope) = scope.filter(|_| diagnostic_job.is_none()) {
            if let Some(request) = diagnostic::take_request(&diagnostic) {
                diagnostic_job = Some(Box::pin(diagnostic::outgoing(
                    scope,
                    identity.clone(),
                    keys.to_vec(),
                    pins,
                    candidates.clone(),
                    hop_budget.clone(),
                    observer.clone(),
                    diagnostic.clone(),
                    request,
                )));
            }
        }
        let snapshot = views
            .lock()
            .map_err(|_| anyhow::anyhow!("NOVONET views poisoned"))?
            .clone();
        for peer in 0..keys.len() {
            if let Some(tls) = tls.as_ref().filter(|tls| tls.has_peer(peer)) {
                if jobs[peer].is_none()
                    && (snapshot[peer].fallback || snapshot[peer].bound)
                    && uca_finality.borrow().is_some()
                    && tls_due[peer] <= now
                {
                    tls_due[peer] = now + Duration::from_millis(config.retry_ms);
                    jobs[peer] = tls.attempt(
                        peer,
                        identity.clone(),
                        keys[peer].clone(),
                        pins,
                        queries.clone(),
                        uca_finality.clone(),
                        views.clone(),
                        connected.clone(),
                        stop.clone(),
                        discovery.as_mut(),
                    );
                }
                continue;
            }
            let Some(scope) = scope else { continue };
            if jobs[peer].is_none()
                && (snapshot[peer].fallback || snapshot[peer].bound)
                && pools[peer].select(wall_ms()?).is_some()
                && identity.public_key() < keys[peer].as_slice()
            {
                if let Some(candidate) = &candidates[peer] {
                    if quarantined[peer].is_some_and(|sequence| sequence >= candidate.sequence) {
                        continue;
                    }
                    if wall_ms()? >= candidate.expires {
                        continue;
                    }
                    let route = candidate.route.clone();
                    let key = candidate.key.clone();
                    let identity = identity.clone();
                    let connected = connected.clone();
                    let views = views.clone();
                    let adopted = Arc::new(AtomicBool::new(false));
                    let flag = adopted.clone();
                    let path = if config.relay_forwarding {
                        relay::fallback_path(peer, attempts[peer], &candidates, wall_ms()?)
                    } else {
                        Vec::new()
                    };
                    let budget = hop_budget.clone();
                    let observer = observer.clone();
                    let coordinates = if path.is_empty() {
                        vec![(key.clone(), route.clone())]
                    } else {
                        path.iter()
                            .map(|c| (c.key.clone(), c.route.clone()))
                            .collect()
                    };
                    jobs[peer] = Some(CarrierAttempt {
                        coordinates,
                        adopted,
                        future: Box::pin(async move {
                            if !path.is_empty() {
                                return relay::outgoing(
                                    scope, identity, key, peer, pins, views, connected, flag, path,
                                    budget, observer,
                                )
                                .await;
                            }
                            let stream = scope.connect(&route).await?;
                            connection(
                                stream.into(),
                                identity,
                                key,
                                peer,
                                true,
                                pins,
                                views,
                                connected,
                                flag,
                            )
                            .await
                        }),
                    });
                }
            }
        }
        // Futures own their streams/pumps across polls; polling a ready result
        // is never interpreted as business delivery or a vote.
        let poll_wall = wall_ms()?;
        poll_fn(|cx| {
            if let Some(job) = &mut diagnostic_job {
                if let Poll::Ready(result) = job.as_mut().poll(cx) {
                    if let Err(error) = result {
                        failures.record("diagnostic_relay", None, &error);
                    }
                    diagnostic_job = None;
                }
            }
            for peer in 0..jobs.len() {
                let Some(job) = &mut jobs[peer] else {
                    continue;
                };
                if let Poll::Ready(result) = job.future.as_mut().poll(cx) {
                    if let Err(error) = result {
                        if error.is::<native_tls::LeaseElapsed>()
                            && job.adopted.load(Ordering::Acquire)
                        {
                            // Release only the physical pump. The next turn rechecks
                            // UDP preference and both current grants before resuming
                            // the original owner through the usual continuity proof.
                            failures
                                .tls_lease_expiries
                                .fetch_add(1, Ordering::Relaxed);
                            tls_due[peer] = Instant::now();
                            jobs[peer] = None;
                            continue;
                        }
                        #[cfg(test)]
                        if failures.count.load(Ordering::Relaxed) < 16 {
                            eprintln!(
                                "NOVONET outbound peer={peer} turn={} adopted={} failed: {error:#}",
                                attempts[peer],
                                job.adopted.load(Ordering::Relaxed)
                            );
                        }
                        attempts[peer] = if job.adopted.load(Ordering::Acquire) {
                            // Reuse the authenticated working path first after
                            // a transport break, not a fresh round of failed
                            // alternatives. A failed new attempt still advances
                            // through the same bounded candidate turns below.
                            attempts[peer]
                        } else {
                            attempts[peer].saturating_add(1)
                        };
                        failures.record("object_outbound", Some(peer), &error);
                        pools[peer].record_failure(
                            &novovm_network::product_overlay::peer_id_from_mldsa65_public_key_v1(
                                &keys[peer],
                            ),
                            poll_wall,
                        );
                        if !job.coordinates.is_empty() && terminal_session_rejection(&error) {
                            quarantined[peer] = candidates[peer]
                                .as_ref()
                                .map(|candidate| candidate.sequence);
                        }
                    } else {
                        attempts[peer] = 0;
                    }
                    jobs[peer] = None;
                }
            }
            let mut index = 0;
            while index < incoming.len() {
                if let Poll::Ready(result) = incoming[index].as_mut().poll(cx) {
                    if let Err(error) = result {
                        #[cfg(test)]
                        if failures.count.load(Ordering::Relaxed) < 16 {
                            eprintln!(
                                "NOVONET inbound local={} failed: {error:#}",
                                identity.peer_id()
                            );
                        }
                        failures.record("inbound_session", None, &error);
                    }
                    drop(incoming.swap_remove(index));
                } else {
                    index += 1;
                }
            }
            if let Some(discovery) = &mut discovery {
                updates.extend(discovery.poll(cx));
            }
            let Some((scope, accepting)) = scope.zip(accepting.as_mut()) else {
                return Poll::Ready(());
            };
            match accepting.as_mut().poll(cx) {
                Poll::Ready(Ok(stream)) => {
                    #[cfg(not(test))]
                    let fixture_allows = true;
                    #[cfg(test)]
                    let fixture_allows = isolated_peer.is_none_or(|expected| {
                        matches!(
                            stream.selected_route_observation(),
                            Some(("direct", address)) if address.parse::<SocketAddr>().is_ok_and(
                                |address| address.ip().to_canonical() == std::net::IpAddr::V4(expected)
                            )
                        )
                    });
                    if fixture_allows && incoming.len() < scope.connection_capacity() {
                        incoming.push(Box::pin(incoming_connection(
                            stream.into(),
                            identity.clone(),
                            keys.to_vec(),
                            pins,
                            views.clone(),
                            connected.clone(),
                            queries.clone(),
                            discovery.as_ref().map(|d| d.store.clone()),
                            config.relay_forwarding.then(|| relay::Ingress {
                                scope,
                                routes: routes.clone(),
                                budget: hop_budget.clone(),
                                observer: observer.clone(),
                                diagnostic: diagnostic.clone(),
                                local_uca: local_uca.map(|_| relay::LocalUcaAdmission {
                                    finality: uca_finality.clone(),
                                    checked: relay_checked.clone(),
                                }),
                            }),
                        )));
                    }
                    *accepting = Box::pin(scope.accept_inbound());
                }
                Poll::Ready(Err(error)) => {
                    failures.record("carrier_accept", None, &error);
                    *accepting = Box::pin(scope.accept_inbound());
                }
                Poll::Pending => {}
            }
            Poll::Ready(())
        })
        .await;
        let Some(scope) = scope else {
            tokio::time::sleep(Duration::from_millis(1)).await;
            continue;
        };
        let changed = tokio::select! {
            update = address_changed.as_mut().context("missing address watcher")? => Some(update?),
            _ = tokio::time::sleep(Duration::from_millis(1)) => None,
        };
        if let Some(update) = changed {
            drop(address_changed);
            local_address = Some(update);
            address_changed = local_address
                .as_ref()
                .map(|addr| Box::pin(scope.service_address_changed(addr)));
            // The same owner renews signed coordinates without leaving active
            // streams or waiting for its normal lease refresh.
            refresh = Instant::now();
            publish_at = refresh;
            native_scan_at = refresh;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn connection(
    mut stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    expected: Vec<u8>,
    peer: usize,
    initiator: bool,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    adopted: Arc<AtomicBool>,
) -> Result<()> {
    ensure!(initiator, "outbound connection requires initiating role");
    stream.write_frame(OBJECT_ENTRY).await?;
    let channel = authenticate_structured_bound_session_observed(
        &mut stream,
        &identity,
        expected,
        initiator,
        &mut HandshakeReplayCacheV1::new(8),
        &mut |_, _| Ok(()),
    )
    .await?;
    object_connection(
        stream, channel, peer, initiator, pins, views, connected, adopted, None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn incoming_connection(
    mut stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    keys: Vec<Vec<u8>>,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    queries: query_carrier::Ingress,
    store: Option<Arc<Mutex<novovm_network::opaque_rendezvous::RendezvousStoreV1>>>,
    relay: Option<relay::Ingress<'_>>,
) -> Result<()> {
    // Only a bounded dispatcher precedes authentication. The selector confers
    // no authority; the actual Finished identity determines the object peer.
    let entry = stream.read_frame().await?;
    if entry == novovm_network::relay::hop::ENTRY {
        return relay::incoming(
            stream,
            identity,
            keys,
            pins,
            views,
            connected,
            relay.context("native relay forwarding disabled")?,
        )
        .await;
    }
    if entry == DISCOVERY_ENTRY {
        let authority = discovery::resident_locator_authority(queries, pins);
        return discovery::serve_with_uca(
            stream,
            identity,
            pins,
            store.context("node discovery disabled")?,
            authority.as_deref(),
        )
        .await;
    }
    if entry == uca_write::ENTRY {
        let writer = queries
            .uca_writer
            .clone()
            .context("UCA command carrier disabled")?;
        return uca_write::accept(stream, identity, pins, writer, &queries).await;
    }
    if entry == query_carrier::ENTRY {
        return query_carrier::accept(stream, identity, pins, queries).await;
    }
    ensure!(entry == OBJECT_ENTRY, "unknown NOVONET service entry");
    let (channel, remote) = tokio::time::timeout(
        Duration::from_secs(8),
        authenticate_structured_service_client_observed(
            &mut stream,
            &identity,
            ServicePeerPolicyV1::AnyAuthenticated,
            &mut HandshakeReplayCacheV1::new(8),
            &mut |_, _| Ok(()),
        ),
    )
    .await??;
    let peer = keys
        .iter()
        .position(|key| *key == remote)
        .context("authenticated identity has no native peer mapping")?;
    ensure!(
        remote.as_slice() < identity.public_key(),
        "native connection initiation role differs"
    );
    object_connection(
        stream,
        channel,
        peer,
        false,
        pins,
        views,
        connected,
        Arc::new(AtomicBool::new(false)),
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn object_connection(
    mut stream: CarrierStreamV1<'_>,
    mut channel: novovm_network::transport_binding::BoundSecureChannelV1,
    peer: usize,
    initiator: bool,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    adopted: Arc<AtomicBool>,
    tls_authorization: Option<native_tls::HandoffAuthorization>,
) -> Result<()> {
    let selector = if tls_authorization.is_some() {
        TLS_CONTINUITY_SELECTOR
    } else {
        SELECTOR
    };
    select_chain_service(&mut stream, &mut channel, selector, pins, initiator).await?;
    let tls = if let Some(authorization) = tls_authorization {
        let previous = {
            let view = views
                .lock()
                .map_err(|_| anyhow::anyhow!("NOVONET views poisoned"))?[peer];
            view.logical_session.zip(view.session)
        };
        let continuity = novovm_network::bound_session::negotiate_object_continuity_v1(
            &mut stream,
            &mut channel,
            previous,
        )
        .await?;
        Some(TlsHandoff {
            authorization,
            previous,
            continuity,
        })
    } else {
        None
    };
    let (endpoint, pump) = NativeCarrierPump::attach_continuous_v7(
        &mut stream,
        channel,
        NativeChannel::carrier_streams(),
    )?;
    run_native_pump(endpoint, pump, peer, views, connected, adopted, tls).await
}

async fn select_chain_service(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut novovm_network::transport_binding::BoundSecureChannelV1,
    selector: &[u8; 8],
    pins: (u64, [u8; 32], [u8; 32]),
    initiator: bool,
) -> Result<()> {
    // A versioned, AEAD-bound service selection under the original Finished
    // channel. No mailbox selector, chain override or JSON business payload.
    let mut payload = selector.to_vec();
    payload.extend_from_slice(&pins.0.to_be_bytes());
    payload.extend_from_slice(&pins.1);
    payload.extend_from_slice(&pins.2);
    let select = Frame::new(
        Kind::Data,
        channel.session_id(),
        0,
        u64::from_be_bytes(*selector),
        0,
        0,
        payload,
    );
    if initiator {
        stream
            .write_frame(&encode_iroh_envelope_v1(
                &channel.seal_novorudp_frame(&select)?,
            )?)
            .await?;
    }
    let received = stream.read_frame().await?;
    let envelope = decode_iroh_envelope_v1(&received).context(ServiceSelectionMismatch)?;
    let decoded = channel
        .open_novorudp_frame(&envelope)
        .context(ServiceSelectionMismatch)?;
    if decoded != select {
        return Err(ServiceSelectionMismatch.into());
    }
    if !initiator {
        stream
            .write_frame(&encode_iroh_envelope_v1(
                &channel.seal_novorudp_frame(&select)?,
            )?)
            .await?;
    }
    Ok(())
}
async fn run_native_pump(
    endpoint: NativeEndpoint,
    pump: NativeCarrierPump<'_>,
    peer: usize,
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    adopted: Arc<AtomicBool>,
    tls: Option<TlsHandoff>,
) -> Result<()> {
    let session = endpoint
        .session_id(0)
        .context("Finished carrier session missing")?;
    let deadline = tls.as_ref().map(|handoff| handoff.authorization.deadline);
    let (accepted, wait) = oneshot::channel();
    connected
        .try_send(Connected {
            peer,
            endpoint,
            accepted,
            tls,
        })
        .map_err(|_| anyhow::anyhow!("NOVONET connection handoff full or closed"))?;
    ensure!(wait.await?, "NOVONET connection not adopted");
    adopted.store(true, Ordering::Release);
    let running = drive_adopted_pump(pump, peer, session, views);
    match deadline {
        Some(deadline) => native_tls::during_lease(deadline, running).await,
        None => running.await,
    }
}

async fn drive_adopted_pump(
    mut pump: NativeCarrierPump<'_>,
    peer: usize,
    session: [u8; 16],
    views: Arc<Mutex<Vec<PeerView>>>,
) -> Result<()> {
    loop {
        let view = views
            .lock()
            .map_err(|_| anyhow::anyhow!("NOVONET views poisoned"))?[peer];
        if view.session.is_some_and(|current| current != session)
            || (view.session == Some(session) && !view.bound)
        {
            return Ok(());
        }
        tokio::select! {
            result=pump.progress()=>result?,
            _=tokio::time::sleep(Duration::from_millis(100))=>{},
        }
    }
}
fn publish<T: serde::Serialize>(path: &Path, record: &T) -> Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .context("missing NOVONET locator filename")?;
    let bytes = serde_json::to_vec(record).context("encode NOVONET locator")?;
    std::fs::create_dir_all(parent).context("create NOVONET locator directory")?;
    // Both names must use the same long-path-safe Windows prefix during replacement.
    let directory = parent
        .canonicalize()
        .context("resolve NOVONET locator directory")?;
    let mut staging = tempfile::Builder::new();
    staging.prefix(".locator-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Keep the public locator's existing mode, subject to the process umask.
        staging.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut staged = staging
        .tempfile_in(&directory)
        .context("stage NOVONET locator")?;
    staged.write_all(&bytes).context("write NOVONET locator")?;
    staged
        .as_file()
        .sync_all()
        .context("sync NOVONET locator")?;
    staged
        .persist(directory.join(name))
        .map_err(|error| error.error)
        .context("replace NOVONET locator")?;
    Ok(())
}

#[cfg(test)]
mod tests;
