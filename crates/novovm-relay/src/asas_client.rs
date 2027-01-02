//! B's SDK process adapter. Only the original NOVONET client owns network IO.
//! No ASAS worker, model executable, login, shell or agent loop is started here.
use crate::asas_route::{domain, NATIVE_CATALOG_V2, STREAM};
use anyhow::{ensure, Context, Result};
#[cfg(test)]
use novovm_network::native_application::paired::renewed_native;
use novovm_network::native_application::paired::{
    self, locator_woke, promotion_fresh, recovery_update,
};
use novovm_network::native_application::recovery::{
    self, native_io_error, native_probe_budget, pulse_deadline, standby_io_loss, IdleCarrierLost,
    NativePathUnavailable, Readiness, RecoveryFlight, Standby,
};
use novovm_network::{
    carrier_stream::CarrierStreamV1,
    discovery_control::NativeLocatorDiscoveryV1,
    iroh_transport::IrohEndpointOwnerV1,
    native_application::{NativeApplicationClientV1, DEADLINE, MAX_WIRE_BYTES},
    novorudp::object_link::NativeObjectLink,
    product_overlay::{
        peer_id_from_mldsa65_public_key_v1, MLDSA65_PUBLIC_KEY_BYTES,
        PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1,
    },
};
#[cfg(test)]
use novovm_network::{
    native_application::{
        lane,
        recovery::{clean_challenge_timeout, offer_retry},
    },
    novorudp::object_link::NativeSendPolicy,
    novorudp::{
        endpoint::{NativeEndpoint, NativeHandshakeBudget},
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::{SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub const IPC_LIMIT: usize = 1024 * 1024;
pub mod offline;

/// Public failure stages, never error chains containing profile or custody data.
#[derive(Debug)]
pub enum ClientFailureStage {
    Profile,
    Identity,
    Transport,
    Discovery,
    NativeUnavailable,
    LoginBegin,
    ChallengeDecode,
    ChallengeBinding,
    ProofSigning,
    LoginComplete,
    CompletionBinding,
    Stdio,
}
impl std::fmt::Display for ClientFailureStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Profile => "profile",
            Self::Identity => "identity",
            Self::Transport => "transport",
            Self::Discovery => "discovery",
            Self::NativeUnavailable => "native_unavailable",
            Self::LoginBegin => "login_begin",
            Self::ChallengeDecode => "challenge_decode",
            Self::ChallengeBinding => "challenge_binding",
            Self::ProofSigning => "proof_signing",
            Self::LoginComplete => "login_complete",
            Self::CompletionBinding => "completion_binding",
            Self::Stdio => "stdio",
        })
    }
}
impl std::error::Error for ClientFailureStage {}

pub fn public_failure_stage(error: &anyhow::Error) -> String {
    if error.is::<crate::asas_sync::AuthoritySyncing>() {
        return "authority_syncing".into();
    }
    error
        .downcast_ref::<ClientFailureStage>()
        .map(ToString::to_string)
        .unwrap_or_else(|| "unknown".into())
}

// Only classify typed errors. A peer or child process cannot choose the
// diagnostic by supplying matching text. The original error still propagates.
fn connection_outcome(error: &anyhow::Error) -> &'static str {
    if error.is::<crate::asas_sync::AuthoritySyncing>() {
        return "authority_syncing";
    }
    use novovm_network::bound_session::BoundSessionError;
    use novovm_network::iroh_transport::{
        iroh_stream_failure_kind_v1, IrohConnectionFailureKindV1 as Cause,
        IrohStreamFailureKindV1::*,
    };
    use novovm_network::native_application::NativeApplicationRejected;
    match error.downcast_ref::<BoundSessionError>() {
        Some(BoundSessionError::Transport(cause)) => match iroh_stream_failure_kind_v1(cause) {
            Some(Connection(cause)) => match cause {
                Cause::Timeout => "connection_timeout",
                Cause::Reset => "connection_reset",
                Cause::RemoteGracefulClose => "remote_closed",
                Cause::RemoteApplicationClose => "remote_app_closed",
                Cause::Protocol => "connection_protocol",
                Cause::Authentication => "connection_auth",
                Cause::LocalClosed => "local_closed",
                Cause::LocalRejected => "local_rejected",
                Cause::ResourceExhausted => "resources_exhausted",
                Cause::OtherConnect => "connection_lost",
            },
            Some(FinishedEarly) => "early_fin",
            Some(Reset) => "reset",
            Some(Stopped) => "stopped",
            Some(Closed) => "closed",
            Some(ZeroRttRejected) => "zero_rtt_rejected",
            None => "channel_io",
        },
        Some(BoundSessionError::Authentication(_)) => "channel_auth",
        Some(BoundSessionError::Local(_)) => "channel_local",
        None if error.is::<NativeApplicationRejected>() => "peer_rejected",
        None if error.is::<tokio::time::error::Elapsed>() => "deadline",
        None if error.is::<std::io::Error>() => "io",
        None => "unclassified",
    }
}

fn trace_connection_failure(error: &anyhow::Error) {
    if std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1")) {
        if let Some(last) = error.downcast_ref::<paired::CarrierHandshakeProgress>() {
            let stage = last.0.map_or("stream_selected", |stage| stage.as_str());
            eprintln!("ASAS carrier progress {stage}");
        }
        eprintln!("ASAS connection outcome {}", connection_outcome(error));
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfigV1 {
    pub version: u8,
    pub identity_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_directory: Option<PathBuf>,
    pub chain_id: u64,
    pub library: PathBuf,
    pub library_sha256: String,
    pub server_key: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<NativeLocatorDiscoveryV1>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub carrier_fallback: bool,
    /// Restrict only the fallback carrier, never the primary authenticated NovoRUDP path.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub carrier_relay_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_address: Option<SocketAddr>,
    pub bind_address: SocketAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uca: Option<ClientUcaV1>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClientUcaV1 {
    pub identity: novovm_protocol::native_query::UcaIdentityIdV1,
    pub genesis: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uca_number: Option<String>,
}
fn physical_udp_only() -> bool {
    cfg!(windows)
        && std::env::var_os("ACODE_PHYSICAL_UDP").as_deref() == Some(std::ffi::OsStr::new("1"))
}

impl ClientConfigV1 {
    fn uses_relay_only_fallback(&self, discovery: &NativeLocatorDiscoveryV1) -> bool {
        self.carrier_relay_only
            || (self.carrier_fallback
                && discovery.seeds.iter().all(|s| !s.contact.relays.is_empty()))
    }

    fn fallback_config(
        &self,
        discovery: &NativeLocatorDiscoveryV1,
    ) -> Result<novovm_network::iroh_transport::IrohConfigV1> {
        let config = discovery.carrier_config()?;
        // Reuse one relay-only owner for discovery and fallback whenever all
        // pinned seeds advertise an approved relay. Never infer a seed address
        // from the allow-list. Direct-only seeds can still serve discovery.
        if self.uses_relay_only_fallback(discovery) {
            config.with_relay_only()
        } else {
            Ok(config)
        }
    }

    // A direct-only discovery peer must not turn off a previously paired
    // carrier. Its lookup uses a separate scope in lookup_after_pairing_loss.
    fn service_config(
        &self,
        discovery: &NativeLocatorDiscoveryV1,
        paired: bool,
        physical_only: bool,
    ) -> Result<novovm_network::iroh_transport::IrohConfigV1> {
        if paired && self.carrier_fallback {
            discovery.carrier_config()?.with_relay_only()
        } else {
            self.directory_config(discovery, physical_only)
        }
    }

    // Directory queries may use a pinned direct contact even if every seed
    // also advertises a relay. A paired invitation still needs a relay-only
    // service scope and races its own independent directory lookup.
    fn directory_config(
        &self,
        discovery: &NativeLocatorDiscoveryV1,
        physical_only: bool,
    ) -> Result<novovm_network::iroh_transport::IrohConfigV1> {
        if !self.carrier_relay_only
            && !physical_only
            && discovery.seeds.iter().any(|s| !s.contact.direct.is_empty())
        {
            discovery.carrier_config()
        } else {
            self.fallback_config(discovery)
        }
    }

    /// Public enrollment details for the exact transport key used at ASAS login.
    pub fn public_asas_device(&self) -> Result<Value> {
        self.validate()?;
        let device = self.identity()?;
        let key = device.public_key();
        let uca = self.uca.as_ref().context("UCA required")?;
        let cached = direct_hint_path(self, key).and_then(|path| preferred_direct_hint(&path));
        Ok(json!({
            "kind": "acode-asas-public-device-v1",
            "uca_number": uca.uca_number,
            "chain_id": self.chain_id.to_string(),
            "genesis": uca.genesis,
            "device_public_key": key,
            "device_sha256": format!("{:x}", Sha256::digest(key)),
            "cached_server_address": cached,
        }))
    }

    /// Retrieve a signed directory candidate only. It cannot authorize a service.
    /// Acode must check the key against the certified UCA position before use.
    pub async fn directory_candidates(&self, number: &str) -> Result<Vec<Vec<u8>>> {
        use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
        self.validate()?;
        let position = ProofPositionV2::identity(parse_identity_number(number)?);
        let discovery = self
            .discovery
            .clone()
            .context("directory profile required")?;
        let physical = physical_udp_only();
        let carrier = self.directory_config(&discovery, physical)?;
        // Keep the same pinned CONNECT owner alive through the entire read as
        // during login. Relay-only alone does not select a Windows interface.
        #[cfg(windows)]
        let (carrier, _connector) = if physical && self.uses_relay_only_fallback(&discovery) {
            let mut carrier = carrier;
            let guard = physical_relay::start(&mut carrier).await?;
            (carrier, Some(guard))
        } else {
            (carrier, None)
        };
        Self::signed_directory_candidates(discovery, self.identity()?, position, carrier).await
    }

    /// Only signed locator candidates. The caller must check the current
    /// device grant before binding a service key, including on first use.
    pub async fn signed_directory_candidates(
        discovery: NativeLocatorDiscoveryV1,
        identity: novovm_network::product_overlay::TransportIdentity,
        position: novovm_protocol::uca_number::ProofPositionV2,
        carrier: novovm_network::iroh_transport::IrohConfigV1,
    ) -> Result<Vec<Vec<u8>>> {
        Ok(
            Self::signed_directory_records(discovery, identity, position, carrier)
                .await?
                .into_keys()
                .collect(),
        )
    }

    pub async fn signed_directory_records(
        discovery: NativeLocatorDiscoveryV1,
        identity: novovm_network::product_overlay::TransportIdentity,
        position: novovm_protocol::uca_number::ProofPositionV2,
        carrier: novovm_network::iroh_transport::IrohConfigV1,
    ) -> Result<
        std::collections::BTreeMap<
            Vec<u8>,
            novovm_network::product_directory::PeerSignedRelayRecordV1,
        >,
    > {
        discovery.validate()?;
        let endpoint = IrohEndpointOwnerV1::bind(carrier, || Ok(())).await?;
        let candidate = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
            Vec<u8>,
            novovm_network::product_directory::PeerSignedRelayRecordV1,
        >::new()));
        let output = candidate.clone();
        let conflict = std::sync::Arc::new(std::sync::OnceLock::new());
        let rejection = conflict.clone();
        let result = endpoint
            .with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    Box::pin(async move {
                        // Enumerate all seeds before the authority checks for
                        // ambiguous grants. Do not dial or trust the first reply.
                        let _ = discovery
                            .lookup_uca_record(scope, &identity, position, |record| {
                                let mut keys = output
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("directory lock"))?;
                                let key = &record.relay_public_key;
                                if let Some(old) = keys.get_mut(key) {
                                    match novovm_network::product_service_lease::service_lease_advances_v1(old, record) {
                                        Ok(true) => *old = record.clone(),
                                        Ok(false) => {},
                                        Err(error) => { let _ = rejection.set(error); }
                                    }
                                } else if keys.len()
                                    <= IPC_LIMIT / (MLDSA65_PUBLIC_KEY_BYTES * 4 + 2)
                                {
                                    keys.insert(key.clone(), record.clone());
                                }
                                Ok(false)
                            })
                            .await;
                        Ok(())
                    })
                },
            )
            .await;
        let closed = endpoint.close().await;
        result?;
        closed?;
        if let Some(error) = conflict.get() {
            anyhow::bail!("conflicting signed directory routes: {error}");
        }
        let mut keys = candidate
            .lock()
            .map_err(|_| anyhow::anyhow!("directory lock"))?;
        ensure!(
            keys.len() <= IPC_LIMIT / (MLDSA65_PUBLIC_KEY_BYTES * 4 + 2),
            "too many signed service candidates"
        );
        Ok(std::mem::take(&mut *keys))
    }

    fn identity(&self) -> Result<novovm_network::product_overlay::TransportIdentity> {
        self.check_custody_environment()?;
        crate::transport_identity::load_transport_identity(
            &self.identity_path,
            self.chain_id,
            &self.library,
            &self.library_sha256,
        )
    }
    fn check_custody_environment(&self) -> Result<()> {
        if let Some(directory) = &self.credentials_directory {
            ensure!(
                std::env::var_os("CREDENTIALS_DIRECTORY").as_deref() == Some(directory.as_os_str()),
                "custody environment differs from pinned B profile"
            );
        }
        Ok(())
    }
    pub fn uca_root_matches(&self, root: &Path) -> Result<bool> {
        self.validate_material()?;
        self.check_custody_environment()?;
        let uca = self.uca.as_ref().context("B UCA selection required")?;
        crate::transport_identity::matches_uca_identity(
            root,
            uca.identity.as_str(),
            self.chain_id,
            &self.library,
            &self.library_sha256,
        )
    }
    /// Public authorization target only; does not publish a grant or log in.
    pub fn uca_selector(
        &self,
    ) -> Result<novovm_protocol::uca_application::ApplicationGrantSelectorV1> {
        self.validate()?;
        let uca = self
            .uca
            .as_ref()
            .context("B UCA identity and genesis required")?;
        let key = self.identity()?;
        Ok(
            novovm_protocol::uca_application::ApplicationGrantSelectorV1 {
                chain_id: self.chain_id,
                genesis: uca.genesis,
                identity: uca.identity.clone(),
                application: novovm_protocol::asas_login::application_id(),
                service: crate::asas_route::auth::key_ref(&self.server_key)?,
                device: crate::asas_route::auth::key_ref(key.public_key())?,
            },
        )
    }
    pub fn validate(&self) -> Result<()> {
        self.validate_material()?;
        if self.carrier_relay_only {
            ensure!(
                self.carrier_fallback
                    && self
                        .discovery
                        .as_ref()
                        .is_some_and(|d| d.seeds.iter().all(|s| !s.contact.relays.is_empty())),
                "relay-only carrier requires approved bootstrap relays"
            );
        }
        if let Some(uca) = &self.uca {
            uca.uca_number.as_deref().context("numeric UCA required")?;
        }
        Ok(())
    }
    // Original custody must be verifiable before a number has been assigned.
    // Neither the network owner nor the login handshake accepts this alone.
    fn validate_material(&self) -> Result<()> {
        if let Some(directory) = &self.credentials_directory {
            ensure!(
                cfg!(target_os = "linux")
                    && directory.is_absolute()
                    && !directory
                        .components()
                        .any(|part| matches!(part, std::path::Component::ParentDir)),
                "explicit Linux custody directory required"
            );
        }
        ensure!(
            self.version == 1 && self.identity_path.is_absolute() && self.library.is_absolute(),
            "explicit B identity/runtime paths required"
        );
        ensure!(
            self.uca.as_ref().is_none_or(|uca| uca.genesis != [0; 32]),
            "pinned UCA genesis required"
        );
        if let Some(number) = self.uca.as_ref().and_then(|uca| uca.uca_number.as_deref()) {
            novovm_protocol::uca_number::parse_identity_number(number)?;
        }
        if let Some(discovery) = &self.discovery {
            discovery.validate_application_transport()?;
            ensure!(
                discovery.chain_id == self.chain_id
                    && self
                        .uca
                        .as_ref()
                        .is_some_and(|uca| uca.genesis == discovery.genesis),
                "ASAS discovery and UCA chain domains differ"
            );
        }
        ensure!(
            self.library_sha256.len() == 64
                && self
                    .library_sha256
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "qualified runtime digest required"
        );
        ensure!(
            self.server_key.len() == MLDSA65_PUBLIC_KEY_BYTES
                && self.server_key.iter().any(|&b| b != 0),
            "pinned A node key required"
        );
        ensure!(
            self.discovery.is_some() || self.server_address.is_some(),
            "A endpoint or automatic discovery required"
        );
        if let Some(address) = self.server_address {
            let ip = address.ip().to_canonical();
            ensure!(
                address.port() != 0
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && ip != std::net::Ipv4Addr::BROADCAST,
                "explicit A endpoint required"
            );
            ensure!(
                self.bind_address.ip().is_unspecified()
                    || address.is_ipv4() == self.bind_address.is_ipv4(),
                "address family mismatch"
            );
        }
        Ok(())
    }
    pub fn load(file: &Path, expected: &str) -> Result<Self> {
        ensure!(
            file.is_absolute() && expected.len() == 64,
            "pinned B profile required"
        );
        let metadata = std::fs::metadata(file)?;
        ensure!(
            metadata.is_file() && metadata.len() <= 64 * 1024,
            "B profile bounds"
        );
        let bytes = std::fs::read(file)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == expected,
            "B profile changed; explicit reconnect required"
        );
        let value: Self = serde_json::from_slice(&bytes)?;
        value.validate_material()?;
        Ok(value)
    }
    pub fn server_id(&self) -> String {
        peer_id_from_mldsa65_public_key_v1(&self.server_key)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u64,
    operation: String,
    #[serde(default)]
    input: Value,
}
impl Request {
    fn initial_health(&self) -> bool {
        self.id == 0 && self.catalog_read()
    }

    // Selection, tool replies and private-binding exchanges are NOT plain
    // catalog reads, even when carried by a capabilities envelope.
    fn catalog_read(&self) -> bool {
        self.operation == "capabilities" && self.input == catalog_subscription()
    }
}

fn catalog_subscription() -> Value {
    json!({"subscribeChanges":1,"acceptEditsCapability":1})
}

fn catalog_path_silent(
    started: Instant,
    last_authenticated: Option<Instant>,
    now: Instant,
    deadline: Duration,
) -> bool {
    now.saturating_duration_since(last_authenticated.unwrap_or(started).max(started)) >= deadline
}

// Inspect only a complete IPC frame already received during login_begin.
// The normal IPC reader retains the bytes and owns ordering and delivery.
fn queued_health(bytes: &[u8]) -> bool {
    bytes.iter().position(|b| *b == b'\n').is_some_and(|end| {
        end < IPC_LIMIT
            && serde_json::from_slice::<Request>(&bytes[..end])
                .is_ok_and(|request| request.initial_health())
    })
}

#[derive(Default)]
struct Startup {
    announced: bool,
    health: Option<Value>,
}
impl Startup {
    fn announce(&mut self) {
        self.announced = std::env::var_os("ASAS_DISCOVERY_PARK_V1").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        if self.announced {
            eprintln!("ASAS discovery ready v1");
        }
    }
}

// Older servers remove an unrecognized compactChallenge preference and
// return the complete V1 structure. Do not redial or repeat login_begin.
fn startup_challenge(
    mut reply: Value,
    requested_catalog: bool,
) -> Result<(novovm_protocol::asas_login::LoginChallengeV1, bool)> {
    let offer = reply
        .as_object_mut()
        .and_then(|v| v.remove("nativeCatalog"));
    if requested_catalog && offer.is_none() && reply["nonce"].is_array() {
        return Ok((serde_json::from_value(reply)?, false));
    }
    ensure!(
        offer.is_none() || (requested_catalog && offer == Some(NATIVE_CATALOG_V2.into())),
        "unexpected native catalog offer"
    );
    Ok((
        novovm_network::native_application::decode_login_challenge(reply)?,
        offer.is_some(),
    ))
}
#[derive(Clone, Copy, PartialEq)]
enum LoginPath {
    Initial,
    Standby,
    Native,
    NativeWithCarrierKey,
}
fn replacement_after_retirement(retired: SocketAddr, next: Option<SocketAddr>) -> bool {
    next.is_some_and(|address| address != retired)
}

// The authenticated UDP subscription expired with no live standby. Only
// when no IPC frame is pending can the discovery carrier skip its drain.
// Keep the terminal stdio error and never replay the desktop request.
fn no_native_standby(subscribed: bool, input_pending: bool) -> anyhow::Error {
    let error = anyhow::anyhow!("native unavailable; no replay");
    if subscribed && !input_pending {
        error.context(IdleCarrierLost)
    } else {
        error
    }
}

// Only read-only transport preparation can be rearmed. Never retry a
// rejected offer, a grant check, a login proof or a desktop operation.
async fn prepare_replacement<T>(
    deadline: tokio::time::Instant,
    prepare: impl std::future::Future<Output = Result<T>>,
) -> Result<Option<T>> {
    use novovm_network::iroh_transport::IrohConnectUnavailableV1;
    match tokio::time::timeout_at(deadline, prepare).await {
        Err(_) => Ok(None),
        Ok(Ok(prepared)) => Ok(Some(prepared)),
        Ok(Err(e))
            if !e.is::<paired::RejectedInvitation>()
                && (standby_io_loss(&e) || e.is::<IrohConnectUnavailableV1>()) =>
        {
            Ok(None)
        }
        Ok(Err(e)) => Err(e),
    }
}

fn spare_repair_ready(
    retry_at: Option<Instant>,
    last_authenticated: Option<Instant>,
    timeout: Option<Duration>,
    now: Instant,
) -> bool {
    retry_at.is_none_or(|at| {
        last_authenticated
            .zip(timeout)
            .is_some_and(|(last, ttl)| last >= at && last <= now && now.duration_since(last) < ttl)
    })
}

#[derive(Clone, Copy)]
struct NativeRecovery<'a> {
    config: &'a ClientConfigV1,
    identity: &'a novovm_network::product_overlay::TransportIdentity,
    scope: &'a novovm_network::iroh_transport::IrohScopeV1,
    address: Option<SocketAddr>,
    expires: Option<u64>,
    sequence: u64,
    alternate_address: Option<SocketAddr>,
    paired_lane: bool,
    paired_key: Option<[u8; 32]>,
    published_native: bool,
}

impl NativeRecovery<'_> {
    // A public UDP lease still needs directory refreshes. Its presence does
    // not prevent a verified pairing from providing a relay standby.
    fn can_reopen_standby(&self) -> bool {
        self.paired_key.is_some() && self.scope.is_relay_only() && self.config.carrier_fallback
    }

    // Only called with a verified service lookup. Keep the existing signed
    // locator current while the carrier is active, including UDP withdrawals.
    // Never reuse a login or write a UDP address before a successful handshake.
    fn refresh(
        &mut self,
        record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
    ) -> Result<bool> {
        let Some((sequence, until, next)) = recovery_update(record, self.sequence, wall_ms()?)?
        else {
            return Ok(false);
        };
        self.sequence = sequence;
        self.published_native = next.is_some();
        self.expires = Some(until);
        self.address = next;
        if let (Some(discovery), Some(path)) = (
            &self.config.discovery,
            direct_hint_path(self.config, self.identity.public_key()),
        ) {
            save_locator(path.with_extension("locator"), record, discovery.pins());
        }
        Ok(true)
    }

    fn current(&self) -> Result<bool> {
        match self.expires {
            Some(expiry) => Ok(wall_ms()? < expiry),
            None => Ok(true),
        }
    }
}

pub struct ClientOwnerV1<'a> {
    link: NativeObjectLink,
    application: NativeApplicationClientV1,
    readiness: Readiness<'a>,
    pulse_timeout: Option<Duration>,
    native_continuation: bool,
    // Session-local dial hint. Never part of login identity or desktop IPC.
    on_link: Option<SocketAddr>,
    // Moves with the actual owner, including replacement standbys. Never
    // sample an old connection after it has become idle or been retired.
    carrier_observer: Option<novovm_network::iroh_transport::IrohPathObserverV1>,
    login: Option<Value>,
}
#[derive(Default)]
struct ActiveCarrierTrace {
    last: Option<(&'static str, Instant)>,
}

impl ActiveCarrierTrace {
    fn sample(&mut self, now: Instant, selected: impl FnOnce() -> &'static str) -> Option<&'static str> {
        if self.last.is_some_and(|(_, at)| now.saturating_duration_since(at) < Duration::from_secs(2)) {
            return None;
        }
        let kind = selected();
        let prior = self.last.replace((kind, now));
        (prior.map(|(path, _)| path) != Some(kind)).then_some(kind)
    }
}

fn standby_matches(expected: &Value, actual: &Value, worker: &Value, caps: &Value) -> bool {
    same_authenticated_binding(expected, actual)
        && !worker.is_null()
        && caps["workerNodeId"] == *worker
        && caps["changeStream"] == 1
        && caps["remoteRouteReady"] == true
}
fn wall_ms() -> Result<u64> {
    novovm_network::product_rendezvous_daemon::now_ms()
}

fn challenge_fresh_at(now: u64, expires_at: u64) -> bool {
    // The authenticated server still enforces its one-use 30-second deadline.
    // Tolerate the existing NOVONET clock skew only on the future plausibility bound.
    now < expires_at && expires_at <= now.saturating_add(30_000 + PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1)
}

fn locator_covers_probe(now: u64, expires: u64, carrier_fallback: bool) -> bool {
    expires.saturating_sub(now) > native_probe_budget(carrier_fallback).as_millis() as u64
}

// A cached IPv4 socket may have lost its NAT binding even when the server
// has not moved. The signed probe uses open_native without RecoveryFlight,
// so an automatic bind gets a fresh socket. Never change an explicit binding.
fn probe_signed_route(
    address: SocketAddr,
    cached: Option<SocketAddr>,
    manual: Option<SocketAddr>,
    bind: SocketAddr,
    has_backup: bool,
) -> bool {
    !has_backup
        || (Some(address) != manual
            && (Some(address) != cached
                || (manual.is_none() && address.is_ipv4() && bind.port() == 0)))
}

// A reconnect after losing both carriers must not consume the old signed
// locator instead of consulting the live pairing and the approved directories.
// The direct address is still useful as a parallel, authenticated probe.
fn rediscover_on_loss(requested: bool, explicit: Option<SocketAddr>, uca: bool) -> bool {
    requested && explicit.is_none() && uca
}

fn reverse_subscription(input: &mut Value, native: bool) -> bool {
    if native && matches!(input["initialHealth"].as_u64(), Some(1 | NATIVE_CATALOG_V2)) {
        input["nativeReverseDial"] = 1.into();
        input["separateUdpPulses"] = 1.into();
        return true;
    }
    false
}

// The key comes from the separately verified pairing, never from a UDP
// address. Only a cache hit skips the live directory/invitation race.
fn cached_native_pair(
    config: &ClientConfigV1,
    record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
    paired: Option<[u8; 32]>,
    cached: bool,
    relay_only: bool,
) -> Result<Option<[u8; 32]>> {
    use novovm_network::product_service_lease::{
        NativeCarrierMailboxEndpointV8, NativeMailboxEndpointV7,
    };
    if cached
        && relay_only
        && config.carrier_fallback
        && paired.is_some()
        && NativeMailboxEndpointV7::from_record(record)?.is_some()
        && NativeCarrierMailboxEndpointV8::from_record(record)?.is_none()
    {
        return Ok(paired);
    }
    Ok(None)
}

fn carrier_fallback_route(
    config: &ClientConfigV1,
    record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
) -> Result<novovm_network::iroh_transport::IrohAddressV1> {
    ensure!(
        config.carrier_fallback,
        ClientFailureStage::NativeUnavailable
    );
    ensure!(
        wall_ms()? < record.expires_at_ms,
        ClientFailureStage::Discovery
    );
    let mut address =
        novovm_network::product_service_lease::NativeCarrierMailboxEndpointV8::from_record(record)?
            .context(ClientFailureStage::Discovery)?
            .iroh
            .address;
    ensure!(
        !address.relays.is_empty(),
        ClientFailureStage::NativeUnavailable
    );
    address.direct.clear();
    Ok(address)
}
// Only an address hint. Never persist a login, grant or reusable session token.
fn direct_hint_path(config: &ClientConfigV1, device: &[u8]) -> Option<PathBuf> {
    let uca = config.uca.as_ref()?;
    let id = Sha256::new()
        .chain_update(b"asas-direct-v1")
        .chain_update(config.chain_id.to_le_bytes())
        .chain_update(uca.genesis)
        .chain_update(serde_json::to_vec(&uca.identity).ok()?)
        .chain_update(device)
        .chain_update(&config.server_key)
        .finalize();
    Some(
        config
            .identity_path
            .with_file_name(format!("asas-direct-{id:x}.addr")),
    )
}

// Short-lived, one-use handoff between the number resolver and transport.
// No grant, pairing or login is created by this hint.
fn resolved_path(
    transport: &Path,
    device: &[u8],
    server: &[u8],
    pins: (u64, [u8; 32], [u8; 32]),
) -> PathBuf {
    let hash = Sha256::new()
        .chain_update(b"asas-uca-route-v2")
        .chain_update(pins.0.to_le_bytes())
        .chain_update(pins.1)
        .chain_update(pins.2)
        .chain_update(device)
        .chain_update(server)
        .finalize();
    transport.with_file_name(format!("asas-{hash:x}.uca-route"))
}

pub fn remember_resolved_route(
    transport: &Path,
    device: &[u8],
    number: &str,
    pins: (u64, [u8; 32], [u8; 32]),
    record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
) -> Result<()> {
    use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
    let position = ProofPositionV2::identity(parse_identity_number(number)?);
    let wire =
        novovm_network::discovery_control::encode_uca_node_locator_v2(record, pins, position)?;
    let mut bytes = number.as_bytes().to_vec();
    bytes.push(0);
    bytes.extend_from_slice(&wire);
    save_hint(
        resolved_path(transport, device, &record.relay_public_key, pins),
        &bytes,
    );
    Ok(())
}

fn uca_pairing_key(
    bytes: &[u8],
    config: &ClientConfigV1,
    discovery: &NativeLocatorDiscoveryV1,
    identity: &novovm_network::product_overlay::TransportIdentity,
) -> Option<[u8; 32]> {
    use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
    if !config.carrier_fallback || bytes.len() > MAX_WIRE_BYTES {
        return None;
    }
    let split = bytes.iter().position(|b| *b == 0)?;
    let number = std::str::from_utf8(&bytes[..split]).ok()?;
    let position = ProofPositionV2::identity(parse_identity_number(number).ok()?);
    discovery
        .paired_uca_transport_key_v2(&bytes[split + 1..], position, &config.server_key, identity)
        .ok()
}

fn take_resolved_route(
    config: &ClientConfigV1,
    discovery: &NativeLocatorDiscoveryV1,
    identity: &novovm_network::product_overlay::TransportIdentity,
    paired: &mut Option<[u8; 32]>,
) -> Option<novovm_network::product_directory::PeerSignedRelayRecordV1> {
    use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
    use std::io::Read;
    let path = resolved_path(
        &config.identity_path,
        identity.public_key(),
        &config.server_key,
        discovery.pins(),
    );
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .ok()?
        .take(MAX_WIRE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    std::fs::remove_file(path).ok()?;
    if bytes.len() > MAX_WIRE_BYTES {
        return None;
    }
    // The first authorization can outlast the short locator lease. Save
    // only a verifiable pairing in the same device-scoped proof slot as V1.
    if let Some(path) = direct_hint_path(config, identity.public_key()) {
        if let Some(key) = uca_pairing_key(&bytes, config, discovery, identity) {
            save_hint(path.with_extension("pairing"), &bytes);
            *paired = Some(key);
        }
    }
    let split = bytes.iter().position(|b| *b == 0)?;
    let number = std::str::from_utf8(&bytes[..split]).ok()?;
    let position = ProofPositionV2::identity(parse_identity_number(number).ok()?);
    let record = novovm_network::discovery_control::decode_uca_node_locator_v2(
        &bytes[split + 1..],
        &config.server_key,
        discovery.pins(),
        position,
        wall_ms().ok()?,
        identity,
    )
    .ok()?;
    discovery.validate_service_routes(&record).ok()?;
    locator_covers_probe(
        wall_ms().ok()?,
        record.expires_at_ms,
        config.carrier_fallback,
    )
    .then_some(record)
}

fn direct_hint(path: &Path) -> Option<SocketAddr> {
    direct_socket_hint(path).map(|(peer, _)| peer)
}

fn direct_socket_hint(path: &Path) -> Option<(SocketAddr, Option<u16>)> {
    use std::io::Read;
    let mut value = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(128)
        .read_to_string(&mut value)
        .ok()?;
    let mut lines = value.lines();
    let addr: SocketAddr = lines.next()?.parse().ok()?;
    let local = match lines.next() {
        Some(port) => Some(port.parse::<u16>().ok()?),
        None => None,
    };
    (lines.next().is_none()
        && addr.port() != 0
        && !addr.ip().is_unspecified()
        && !addr.ip().is_multicast())
    .then_some((addr, local))
}

fn preferred_direct_hint(path: &Path) -> Option<SocketAddr> {
    direct_hint(path).or_else(|| direct_hint(&path.with_extension("previous")))
}

// Keep the two-line .addr readable by older clients. This optional companion
// only ranks an existing hardware address for the exact authenticated tuple.
// It is never a source of peer addresses, local permissions or login state.
#[cfg(any(windows, test))]
fn egress_hint_key(path: &Path, peer: SocketAddr, port: u16, ip: std::net::Ipv4Addr) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"asas-bound-egress-v1")
        .chain_update(path.file_stem().unwrap_or_default().as_encoded_bytes())
        .chain_update(peer.to_string())
        .chain_update(port.to_be_bytes())
        .chain_update(ip.octets())
        .finalize()
        .into()
}

#[cfg(any(windows, test))]
fn cached_egress_hint(
    path: &Path,
    peer: SocketAddr,
    port: u16,
    policy: &PrivateEgress,
) -> Option<[u8; 32]> {
    use std::io::Read;
    if policy.attempt.is_none() || port < 1024 || !peer.is_ipv4()
        || !novovm_network::endpoint_observation::is_public_observed_endpoint_v2(peer)
    {
        return None;
    }
    let mut bytes = [0; 32];
    let mut file = std::fs::File::open(path.with_extension("egress")).ok()?;
    if file.metadata().ok()?.len() != bytes.len() as u64 {
        return None;
    }
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

// A previous authenticated dial may complete or release the cache while the
// paired invitation is in flight. Read it once more after carrier admission.
// Never replace a selected route or authorize a session from a local hint.
fn paired_recovery_hint(
    config: &ClientConfigV1,
    device: &[u8],
    cached: Option<SocketAddr>,
    allow_recheck: bool,
) -> Option<SocketAddr> {
    cached.or_else(|| {
        if !allow_recheck || config.server_address.is_some() {
            return None;
        }
        preferred_direct_hint(&direct_hint_path(config, device)?)
    })
}

fn direct_candidates(manual: Option<SocketAddr>, path: Option<&Path>) -> Vec<SocketAddr> {
    let mut addresses = Vec::new();
    for addr in [
        manual,
        path.and_then(direct_hint),
        path.and_then(|p| direct_hint(&p.with_extension("previous"))),
    ]
    .into_iter()
    .flatten()
    {
        if !addresses.contains(&addr) {
            addresses.push(addr);
        }
    }
    addresses
}

#[cfg(test)]
fn remember_direct(config: &ClientConfigV1, device: &[u8], addr: SocketAddr) {
    remember_socket(config, device, addr, None);
}

fn remember_socket(config: &ClientConfigV1, device: &[u8], addr: SocketAddr, local: Option<u16>) {
    let Some(path) = direct_hint_path(config, device) else {
        return;
    };
    if let Some((current, port)) = direct_socket_hint(&path) {
        if current == addr {
            if local.is_none() || port == local {
                return;
            }
        } else {
            // Previous addresses remain remote hints only, never a port pair.
            save_hint(
                path.with_extension("previous"),
                current.to_string().as_bytes(),
            );
        }
    }
    let value = match local {
        Some(port) => format!("{addr}\n{port}"),
        None => addr.to_string(),
    };
    save_hint(path, value.as_bytes());
}

fn save_locator(
    path: PathBuf,
    record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
    pins: (u64, [u8; 32], [u8; 32]),
) {
    if let Ok(bytes) = novovm_network::discovery_control::encode_node_locator_v1(record, pins) {
        save_hint(path, &bytes);
    }
}

fn save_hint(path: PathBuf, bytes: &[u8]) {
    write_hint(path, bytes, true);
}

fn write_hint(path: PathBuf, bytes: &[u8], replace: bool) {
    use std::io::Write;
    let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let Ok(mut file) = opts.open(&tmp) else {
        eprintln!("ASAS direct hint unavailable");
        return;
    };
    let written = file.write_all(bytes);
    drop(file);
    if !replace {
        // Publish complete bytes without replacing a concurrent renewal or withdrawal.
        if written.is_ok() {
            let _ = std::fs::hard_link(&tmp, &path);
        }
        let _ = std::fs::remove_file(tmp);
    } else if let Err(error) = written.and_then(|_| {
        // A short-lived Windows reader can deny replacement. Never unlink the
        // destination or retry a failed no-replace restore over a withdrawal.
        #[cfg(windows)]
        for ms in [2, 8, 20] {
            match std::fs::rename(&tmp, &path) {
                Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                    std::thread::sleep(Duration::from_millis(ms));
                }
                result => return result,
            }
        }
        std::fs::rename(&tmp, &path)
    }) {
        let _ = std::fs::remove_file(tmp);
        eprintln!("ASAS direct hint not saved: {:?}", error.raw_os_error());
    }
}

// Both sessions have completed login() independently. Only the two transport
// hints added by attach_listener may differ, including across IP families.
fn same_authenticated_binding(previous: &Value, current: &Value) -> bool {
    if previous["status"] != "authenticated"
        || current["status"] != "authenticated"
        || [
            "version",
            "identity",
            "revision",
            "service",
            "device",
            "uca_number",
        ]
        .iter()
        .any(|field| previous[*field].is_null())
    {
        return false;
    }
    let binding = |value: &Value| {
        let mut fields = value.as_object()?.clone();
        fields.remove("nativePort");
        fields.remove("nativeOverlayIp");
        Some(fields)
    };
    binding(previous) == binding(current)
}

// An authenticated service can also move between private overlay addresses.
// Never derive an IP from a relay, nor accept an unauthenticated redirect.
// The legacy nativePort describes the primary listener. An independently
// bound IPv6 socket (or a NAT mapping) may have a different port. Never
// replace an authenticated tuple outright with an unqualified port hint.
fn listener_probe_order(previous: SocketAddr, login: &Value) -> (SocketAddr, Option<SocketAddr>) {
    match moved_listener(previous, login) {
        None => (previous, None),
        Some(next) if login.get("nativeOverlayIp").is_some() => (next, None),
        Some(next) if previous.is_ipv6() => (previous, Some(next)),
        Some(next) => (next, Some(previous)),
    }
}

fn local_recovery_target(
    paired: bool,
    bind: SocketAddr,
    manual: Option<SocketAddr>,
    offered: Option<SocketAddr>,
    last: Option<SocketAddr>,
    eligible: impl Fn(SocketAddr) -> bool,
) -> Option<SocketAddr> {
    if !paired || !bind.ip().is_unspecified() || bind.port() != 0 {
        return None;
    }
    offered.into_iter().chain(last)
        .find(|&addr| manual.is_none_or(|fixed| fixed == addr) && eligible(addr))
}

fn bind_lan_udp(peer: SocketAddr) -> std::io::Result<UdpSocket> {
    #[cfg(windows)]
    if std::env::var_os("ACODE_PHYSICAL_UDP").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return bind_physical_ipv4_for(Some(peer), |ip| UdpSocket::bind((ip, 0)));
    }
    let _ = peer;
    UdpSocket::bind(SocketAddr::from(([0; 4], 0)))
}

// A reverse IPv4 probe can race a known-working dial tuple. Keep that
// tuple as a single independent alternative, not as a new observation.
fn displaced_dial_hint(
    private: SocketAddr,
    selected: Option<SocketAddr>,
    alternate: Option<SocketAddr>,
) -> Option<SocketAddr> {
    selected.filter(|addr| *addr != private).or_else(|| alternate.filter(|addr| *addr != private))
}

fn moved_listener(mut previous: SocketAddr, login: &Value) -> Option<SocketAddr> {
    if login["status"] != "authenticated" {
        return None;
    }
    let port = u16::try_from(login["nativePort"].as_u64()?).ok()?;
    if port == 0 {
        return None;
    }
    if let Some(ip) = login.get("nativeOverlayIp") {
        let ip = ip.as_str()?.parse().ok()?;
        if !crate::asas_route::overlay_ip(previous.ip()) || !crate::asas_route::overlay_ip(ip) {
            return None;
        }
        let addr = SocketAddr::new(ip, port);
        return (addr != previous).then_some(addr);
    }
    if port == previous.port() {
        return None;
    }
    previous.set_port(port);
    Some(previous)
}

type MeasuredBinding = (
    UdpSocket,
    SocketAddr,
    Instant,
    novovm_network::novorudp::stun::Handoff,
);

// Unset means STUN is still pending. A completed measurement may have
// returned no route, e.g. on an outbound TCP-only network.
type BindingReport = std::sync::OnceLock<Option<(SocketAddr, Instant)>>;

fn carrier_health_offer(queued: bool, report: Option<&BindingReport>) -> (Option<SocketAddr>, bool) {
    let completed = report.and_then(BindingReport::get);
    let address = completed
        .and_then(Option::as_ref)
        .filter(|(_, at)| at.elapsed() < paired::PRIVATE_TTL)
        .map(|(addr, _)| *addr);
    (address, queued && completed.is_some())
}

async fn measure_binding(bind: SocketAddr) -> Option<MeasuredBinding> {
    if bind.port() != 0 || (bind.is_ipv6() && !bind.ip().is_unspecified()) {
        return None;
    }
    let socket = bind_asas_udp(if bind.is_ipv4() {
        bind
    } else {
        SocketAddr::from(([0; 4], 0))
    })
    .ok()?;
    socket.set_nonblocking(true).ok()?;
    let result = novovm_network::novorudp::stun::before_handshake_with_handoff(&socket).await;
    if std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1")) {
        eprintln!(
            "ASAS binding {} {}",
            socket.local_addr().ok()?.port(),
            result.as_ref().map_or(0, |(a, _)| a.port())
        );
    }
    let (addr, handoff) = result?;
    let at = Instant::now();
    Some((socket, addr, at, handoff))
}

// Per authenticated recovery loop. Only a paired automatic route can try
// another adapter. Do not change TLS, discovery, explicit binds or login.
struct PrivateEgress {
    attempt: Option<usize>,
    #[cfg(windows)]
    destination: Option<SocketAddr>,
}

impl PrivateEgress {
    fn configured(config: &ClientConfigV1, paired: bool) -> Self {
        Self::new(
            cfg!(windows)
                && std::env::var_os("ACODE_PHYSICAL_UDP").as_deref()
                    == Some(std::ffi::OsStr::new("auto")),
            paired,
            config.bind_address,
            config.server_address,
        )
    }

    fn new(opt_in: bool, paired: bool, bind: SocketAddr, direct: Option<SocketAddr>) -> Self {
        let adaptive =
            opt_in && paired && bind.ip().is_unspecified() && bind.port() == 0 && direct.is_none();
        Self {
            attempt: adaptive.then_some(0),
            #[cfg(windows)]
            destination: None,
        }
    }

    #[cfg(windows)]
    fn after_carrier(&mut self, peer: Option<SocketAddr>) {
        use crate::asas_lan::{route_to, RouteKind};
        if self.attempt != Some(0) {
            return;
        }
        let Some(peer @ SocketAddr::V4(v4)) = peer.filter(|p| {
            novovm_network::endpoint_observation::is_public_observed_endpoint_v2(*p)
        }) else {
            return;
        };
        self.destination = Some(peer);
        // The system has already had the native dial opportunity. If it
        // selected a TUN, give hardware the next NAT measurement, then
        // alternate as usual. A route lookup alone never promotes a path.
        let label = match route_to(*v4.ip()).1 {
            RouteKind::Tunnel => {
                self.unavailable();
                "tunnel"
            }
            RouteKind::Hardware => "hardware",
            RouteKind::Virtual => "virtual",
            RouteKind::Unknown => "unknown",
        };
        eprintln!("ASAS probe system-route {label}");
    }

    fn unavailable(&mut self) {
        if let Some(n) = self.attempt.as_mut() {
            *n = n.wrapping_add(1);
        }
    }

    // Alternate system and hardware. Rotate through eligible interfaces on
    // successive physical turns, re-enumerating after network changes.
    fn physical_turn(&self) -> Option<usize> {
        self.attempt.filter(|n| n % 2 == 1).map(|n| n / 2)
    }

    fn bind(&self, addr: SocketAddr) -> std::io::Result<UdpSocket> {
        self.bind_with(addr, |turn| {
            #[cfg(windows)]
            return bind_physical_ipv4_turn(self.destination, Some(turn), |ip| {
                UdpSocket::bind((ip, 0))
            });
            #[cfg(not(windows))]
            {
                let _ = turn;
                Err(std::io::ErrorKind::Unsupported.into())
            }
        })
    }

    fn bind_with(
        &self,
        addr: SocketAddr,
        hardware: impl FnOnce(usize) -> std::io::Result<UdpSocket>,
    ) -> std::io::Result<UdpSocket> {
        if addr == SocketAddr::from(([0; 4], 0)) {
            if let Some(turn) = self.physical_turn() {
                if let Ok(socket) = hardware(turn) {
                    eprintln!("ASAS probe egress physical");
                    return Ok(socket);
                }
                eprintln!("ASAS probe egress unavailable");
            }
        }
        let socket = bind_asas_udp(addr)?;
        if self.attempt.is_some() {
            eprintln!("ASAS probe egress system");
        }
        Ok(socket)
    }
}

// Explicit process-local physical egress. Never override an explicit bind,
// silently fall back to a tunnel, or change the system forwarding table.
fn bind_asas_udp(bind: SocketAddr) -> std::io::Result<UdpSocket> {
    #[cfg(windows)]
    if bind == SocketAddr::from(([0; 4], 0))
        && std::env::var_os("ACODE_PHYSICAL_UDP").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        return bind_physical_ipv4(|ip| UdpSocket::bind((ip, 0)));
    }
    UdpSocket::bind(bind)
}

#[cfg(windows)]
fn bind_physical_ipv4<T: std::os::windows::io::AsRawSocket>(
    create: impl Fn(std::net::Ipv4Addr) -> std::io::Result<T>,
) -> std::io::Result<T> {
    bind_physical_ipv4_for(None, create)
}

#[cfg(windows)]
fn bind_physical_ipv4_for<T: std::os::windows::io::AsRawSocket>(
    destination: Option<SocketAddr>,
    create: impl Fn(std::net::Ipv4Addr) -> std::io::Result<T>,
) -> std::io::Result<T> {
    bind_physical_ipv4_turn(destination, None, create)
}

// Group addresses by interface so secondary addresses cannot consume the
// next adapter's turn. Keep every eligible source for local bind failures.
#[cfg(any(windows, test))]
fn order_egress(
    candidates: &mut [(u32, u32, std::net::Ipv4Addr, u8)],
    target: Option<std::net::Ipv4Addr>,
    preferred: Option<u32>,
    recovery: Option<usize>,
) {
    candidates.sort_unstable_by_key(|&(metric, index, ip, _)| {
        let default_nic = Some(index) == preferred;
        let defer = if recovery.is_some() { default_nic } else { Some(ip) != target };
        (defer, !default_nic, metric, index, ip)
    });
    if let Some(turn) = recovery {
        let starts: Vec<_> = (0..candidates.len())
            .filter(|&i| i == 0 || candidates[i].1 != candidates[i - 1].1)
            .collect();
        if !starts.is_empty() {
            candidates.rotate_left(starts[turn % starts.len()]);
        }
    }
}

#[cfg(windows)]
fn bind_physical_ipv4_turn<T: std::os::windows::io::AsRawSocket>(
    destination: Option<SocketAddr>,
    recovery: Option<usize>,
    create: impl Fn(std::net::Ipv4Addr) -> std::io::Result<T>,
) -> std::io::Result<T> {
    use std::io;
    let mut candidates = crate::asas_lan::interfaces()?;
    // Prefer the destination route only within the original eligible hardware
    // set. A virtual default route must not defeat physical-only mode.
    let target = destination.and_then(|addr| match addr {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        _ => None,
    });
    let preferred = target.and_then(|ip| crate::asas_lan::route_to(ip).0);
    order_egress(&mut candidates, target, preferred, recovery);
    let mut failure = io::Error::from(io::ErrorKind::AddrNotAvailable);
    for (_, index, ip, _) in candidates {
        match create(ip).and_then(|socket| pin_interface(socket, index)) {
            Ok(socket) => return Ok(socket),
            Err(e) => failure = e,
        }
    }
    Err(failure)
}

#[cfg(windows)]
fn pin_interface<T: std::os::windows::io::AsRawSocket>(
    socket: T,
    index: u32,
) -> std::io::Result<T> {
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, WSAGetLastError, IPPROTO_IP, IP_UNICAST_IF,
    };
    // SAFETY: live socket and a network-order DWORD valid throughout the call.
    unsafe {
        if setsockopt(
            socket.as_raw_socket() as _,
            IPPROTO_IP,
            IP_UNICAST_IF,
            index.to_be_bytes().as_ptr(),
            4,
        ) != 0 {
            return Err(std::io::Error::from_raw_os_error(WSAGetLastError()));
        }
    }
    Ok(socket)
}

#[cfg(windows)]
mod physical_relay;

// This marker is deliberately private to the pre-login selector. A valid
// signed locator can run out while its carrier handshake is in flight.
// A rejected invitation, failed transport auth or any UCA/stdio result must
// never be classified as an expiring route.
#[derive(Debug)]
struct SelectionElapsed;
impl std::fmt::Display for SelectionElapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("signed selection elapsed before login")
    }
}
impl std::error::Error for SelectionElapsed {}

fn selection_live(now: u64, expires: u64) -> Result<()> {
    ensure!(now < expires, SelectionElapsed);
    Ok(())
}

async fn serve_with_selection_refresh<F: std::future::Future<Output = Result<()>>>(
    mut attempt: impl FnMut() -> F,
) -> Result<()> {
    let started = Instant::now();
    let mut refreshed = false;
    loop {
        let result = attempt().await;
        if !result.as_ref().is_err_and(|e| e.is::<SelectionElapsed>()) {
            return result;
        }
        let elapsed = started.elapsed();
        eprintln!("route-ms selection-expired={}", elapsed.as_millis());
        if refreshed || elapsed >= DEADLINE {
            return result.context(ClientFailureStage::Discovery);
        }
        // The previous scope has closed. Reuse the device and pairing, but
        // obtain and authenticate a new offer. No IPC has been announced.
        refreshed = true;
        eprintln!("route-ms selection-refresh={}", elapsed.as_millis());
    }
}

pub async fn serve_client(config: &ClientConfigV1) -> Result<()> {
    serve_with_selection_refresh(|| serve_attempt(config)).await
}

async fn serve_attempt(config: &ClientConfigV1) -> Result<()> {
    config.validate().context(ClientFailureStage::Profile)?;
    let Some(discovery) = &config.discovery else {
        let client = ClientOwnerV1::connect(config).await?;
        eprintln!("ASAS B transport selected: native-udp");
        return client.serve_stdio().await;
    };
    let identity = config.identity().context(ClientFailureStage::Identity)?;
    let started = Instant::now();
    // A manual endpoint is a dial hint only. Try it ahead of the authenticated
    // cache, with the same pinned transport identity and mandatory UCA login.
    let path = direct_hint_path(config, identity.public_key());
    let last = path.as_deref().and_then(preferred_direct_hint);
    let mut candidates = direct_candidates(config.server_address, path.as_deref());
    let hint = path.map(|p| p.with_extension("locator"));
    // Service identity is separate from the short-lived route cache. A proof
    // is scoped by local UCA/device, domain and pinned service key.
    let proof = hint.as_ref().map(|path| path.with_extension("pairing"));
    let mut paired = None;
    if config.uca.is_some() && config.carrier_fallback {
        use std::io::Read;
        if let Some(path) = &proof {
            if let Ok(file) = std::fs::File::open(path) {
                let mut bytes = Vec::new();
                file.take(MAX_WIRE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                paired = discovery
                    .paired_transport_key_v1(&bytes, &config.server_key, &identity)
                    .ok()
                    .or_else(|| uca_pairing_key(&bytes, config, discovery, &identity));
            }
        }
    }
    let rediscover = rediscover_on_loss(
        std::env::var_os("ACODE_ASAS_REDISCOVER_V1").as_deref() == Some(std::ffi::OsStr::new("1")),
        config.server_address,
        config.uca.is_some(),
    );
    if rediscover {
        eprintln!("ASAS rediscovery after path loss");
    }
    let mut resolved = if config.uca.is_some() && paired.is_none() && candidates.is_empty() {
        // Retain its verified pair proof but never let a first-contact
        // number lease replace a fresh recovery lookup.
        take_resolved_route(config, discovery, &identity, &mut paired)
            .filter(|_| !rediscover)
    } else {
        None
    };
    // A number-scoped record may fit only the UDP route. Use that verified
    // endpoint immediately while fetching the full signed service locator.
    // Never invent a relay or persist the hint before successful UCA login.
    let compact = if let Some(record) = resolved.as_ref().filter(|r| {
        config.carrier_fallback && carrier_fallback_route(config, r).is_err()
    }) {
        novovm_network::product_service_lease::NativeMailboxEndpointV7::from_record(record)?
            .map(|route| route.address)
    } else {
        None
    };
    if let Some(addr) = compact {
        candidates.push(addr);
        resolved = None;
    }
    // Age is a scheduling hint only. An old private endpoint without recent
    // signed routing material need not block the start of discovery.
    let race_stale = compact.is_some() || (rediscover && last.is_some()) || config.carrier_fallback
        && config.server_address.is_none()
        && last.is_some()
        && hint.as_ref().is_some_and(|p| {
            // Set up the physical relay concurrently with a paired probe.
            // The file is only a scheduling hint; verify it before use.
            p.with_extension("pairing").is_file()
                || p.metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|time| time.elapsed().ok())
                    .is_none_or(|age| age >= Duration::from_secs(30))
        });
    // The shared UDP listener cannot own a virtual adapter. For a locally
    // provisioned peer explicitly requesting relay-only carrier setup, reserve
    // first contact for the dedicated lane. Keep native recovery after login.
    let dedicated = {
        #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
        {
            config.carrier_relay_only
                && novovm_network::virtual_nic::Pair::local_policy(&config.server_id()).is_some()
        }
        #[cfg(not(all(feature = "virtual-nic", windows, target_arch = "x86_64")))]
        { false }
    };
    if dedicated {
        candidates.clear();
    }
    let cached = last.or(config.server_address).or(compact).filter(|_| !dedicated);
    // Poll UDP first. Fresh or explicit routes keep the retransmission gate.
    let (retry_tx, retry_rx) = tokio::sync::oneshot::channel();
    let probe_config = config.clone();
    let probe_key = identity.clone();
    let mut cached_flight = RecoveryFlight::default();
    if race_stale && config.bind_address.is_ipv4() && config.bind_address.port() == 0 {
        let cached_path = direct_hint_path(config, identity.public_key());
        if let Some((_peer, Some(port))) = cached_path.as_deref().and_then(direct_socket_hint)
            .filter(|(peer, _)| peer.is_ipv4() && Some(*peer) == last)
        {
            #[cfg(windows)]
            let prior = cached_path.as_deref().and_then(|path| {
                let policy = PrivateEgress::configured(config, paired.is_some());
                cached_egress_hint(path, _peer, port, &policy).map(|key| (path, key))
            });
            cached_flight.ipv4 = novovm_network::novorudp::stun::bind_after_restart(
                config.bind_address,
                Some(port),
                |bind| {
                    #[cfg(windows)]
                    if let Some((path, key)) = prior.filter(|_| bind.port() == port) {
                        // Re-enumerate eligible NICs, never bind a raw cached IP.
                        // A changed network or busy port falls back to normal selection.
                        if let Ok(socket) = bind_physical_ipv4_for(last, |ip| {
                            if egress_hint_key(path, _peer, port, ip) != key {
                                return Err(std::io::ErrorKind::AddrNotAvailable.into());
                            }
                            UdpSocket::bind((ip, port))
                        }) {
                            return Ok(socket);
                        }
                    }
                    #[cfg(windows)]
                    if bind.ip().is_unspecified()
                        && std::env::var_os("ACODE_PHYSICAL_UDP").as_deref()
                            == Some(std::ffi::OsStr::new("1"))
                    {
                        return Ok(bind_physical_ipv4_for(last, |ip| {
                            UdpSocket::bind((ip, bind.port()))
                        })?);
                    }
                    Ok(bind_asas_udp(bind)?)
                },
            )
            .ok();
        }
    }
    let paired_ready_signal = cached_flight.paired_ready_signal();
    let mut probe = Box::pin(async move {
        paired::dial_cached(
            &candidates,
            race_stale,
            cached_flight,
            retry_tx,
            async |addr, budget, flight, retry| {
                let phase = if compact == Some(addr) {
                    "native-probe"
                } else if probe_config.server_address == Some(addr) {
                    "manual-probe"
                } else {
                    "cached-probe"
                };
                eprintln!("route-ms {phase}={}", started.elapsed().as_millis());
                ClientOwnerV1::probe_native_transport(
                    &probe_config,
                    probe_key.clone(),
                    addr,
                    budget,
                    flight,
                    false,
                    retry,
                )
                .await
            },
        )
        .await
    });
    let mut ready = None;
    tokio::select! {
        biased;
        result = &mut probe => match result {
            // Even a first-poll cache hit must keep the paired scope alive
            // for standby admission. Never poll a completed flight twice.
            Ok(path) if paired.is_some() => ready = Some(Ok(path)),
            Ok((mut client, addr)) => {
                let (stdin, startup) = client.native_startup(config, &identity).await?;
                client.remember_authenticated_native(config, identity.public_key());
                if Some(addr) == config.server_address {
                    eprintln!("ASAS B transport selected: native-udp (explicit authenticated route)");
                } else {
                    eprintln!("ASAS B transport selected: native-udp (cached authenticated route)");
                }
                return client.serve_io_upgrading(stdin, tokio::io::stdout(), None, None, startup)
                    .await.context(ClientFailureStage::Stdio);
            }
            Err(error) if error.is::<NativePathUnavailable>() => ready = Some(Err(error)),
            Err(error) => return Err(error.context(ClientFailureStage::Transport)),
        },
        _ = retry_rx => {},
        _ = std::future::ready(()), if race_stale => {}
    }
    eprintln!("route-ms cache-miss={}", started.elapsed().as_millis());
    use novovm_network::discovery_control::decode_node_locator_v1;
    // A signed locator is only a short-lived route hint. Never cache
    // login, device grants or transport state. Consume before use so a failed
    // connection returns to discovery. Only a successful login may restore it.
    let prior = hint.as_ref().filter(|_| compact.is_none()).and_then(|path| {
        use std::io::Read;
        let mut bytes = Vec::new();
        let file = std::fs::File::open(path).ok()?;
        file.take(MAX_WIRE_BYTES as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if paired.is_none() && config.uca.is_some() && config.carrier_fallback {
            if let Ok(key) =
                discovery.paired_transport_key_v1(&bytes, &config.server_key, &identity)
            {
                paired = Some(key);
                if let Some(path) = &proof {
                    save_hint(path.clone(), &bytes);
                }
            }
        }
        if rediscover || matches!(ready, Some(Ok(_))) {
            // Keep the old hint available to independent readers. A verified
            // live selection will supersede it after login.
            return None;
        }
        std::fs::remove_file(path).ok()?;
        let record = decode_node_locator_v1(
            &bytes,
            &config.server_key,
            discovery.pins(),
            wall_ms().ok()?,
            &identity,
        )
        .ok()?;
        discovery.validate_service_routes(&record).ok()?;
        // Reuse a signed hint only if it can survive a silent UDP probe.
        // A fresh lookup still races the prior authenticated endpoint.
        let now = wall_ms().ok()?;
        if !locator_covers_probe(now, record.expires_at_ms, config.carrier_fallback) {
            eprintln!(
                "ASAS signed cache too short for probe; remaining-ms={}",
                record.expires_at_ms.saturating_sub(now)
            );
            return None;
        }
        // A still-signed copy of the silent primary must not suppress
        // the last authenticated address and a fresh directory race.
        let pinned =
            novovm_network::product_service_lease::NativeMailboxEndpointV7::from_record(&record)
                .ok()?
                .map(|route| route.address);
        if cached.is_some() && pinned == cached && carrier_fallback_route(config, &record).is_err()
        {
            return None;
        }
        Some((record, bytes))
    });
    #[cfg(windows)]
    let mut connector = None;
    let physical_only = physical_udp_only();
    let allow_direct_directory = !config.carrier_relay_only && !physical_only;
    let endpoint = {
        let bind = async {
            // A first contact has no paired invitation. Keep the installed
            // directory's direct routes alongside its approved relay. The
            // service fallback below still binds its own relay-only carrier.
            let settings = config.service_config(discovery, paired.is_some(), physical_only)?;
            #[cfg(windows)]
            let settings = {
                let mut settings = settings;
                if physical_only {
                    connector = Some(physical_relay::start(&mut settings).await?);
                }
                settings
            };
            IrohEndpointOwnerV1::bind(settings, || Ok(())).await
        };
        tokio::pin!(bind);
        let bound = tokio::select! {
            biased;
            connected = &mut probe, if ready.is_none() => {
                let keep_standby = paired.is_some() && connected.is_ok();
                ready = Some(connected);
                // Retain a successful cached dial inside the owner scope.
                // A bind failure may never discard this authenticated path.
                if keep_standby { Some(bind.as_mut().await) } else { None }
            }
            result = &mut bind => Some(result),
        };
        // A verified 443 route can prepare its transport while the original
        // cached UDP flight runs. Keep explicit and UDP-only routes ordered.
        let overlap = race_stale && cached.is_some() && paired.is_some()
            && config.server_address.is_none() && config.carrier_fallback
            && prior.as_ref().is_some_and(|(record, _)| carrier_fallback_route(config, record).is_ok());
        if ready.is_none() && ((prior.is_some() && !overlap) || bound.as_ref().is_some_and(Result::is_err)) {
            ready = Some(probe.as_mut().await);
        }
        let paired_ready = paired.is_some()
            && (prior.is_none() || matches!(&ready, Some(Ok(_))))
            && config.carrier_fallback
            && bound.as_ref().is_some_and(Result::is_ok);
        if let Some(result) = if paired_ready { None } else { ready.take() } {
            match result {
                Ok((mut client, _)) => {
                    let (stdin, startup) = client.native_startup(config, &identity).await?;
                    client.remember_authenticated_native(config, identity.public_key());
                    eprintln!("ASAS B transport selected: native-udp (during carrier bind)");
                    return client.serve_io_upgrading(stdin, tokio::io::stdout(), None, None, startup)
                        .await.context(ClientFailureStage::Stdio);
                }
                Err(error) if error.is::<NativePathUnavailable>() => ready = Some(Err(error)),
                Err(error) => return Err(error.context(ClientFailureStage::Transport)),
            }
        }
        match bound {
            Some(result) => result,
            None => bind.await,
        }
        .context(ClientFailureStage::Discovery)?
    };
    let discovery = discovery.clone();
    let config = config.clone();
    let result = endpoint
        .with_continuous_service_v4(
            || Ok(()),
            move |scope| {
                Box::pin(async move {
                    let mut consumed = None;
                    eprintln!("route-ms scope-ready={}", started.elapsed().as_millis());
                    // A direct winner needs no lookup. Keep the signed pairing
                    // for its standby instead of dropping to UDP-only stdio.
                    let prior = prior.filter(|_| !matches!(&ready, Some(Ok(_))));
                    let resolved = resolved.filter(|r| wall_ms().is_ok_and(|now|locator_covers_probe(now,r.expires_at_ms,config.carrier_fallback)));
                    let contact = paired.filter(|_| scope.is_relay_only() && prior.is_none() && resolved.is_none());
                    let pairing_tls = novovm_network::iroh_transport::RelayTlsHistory::default();
                    let mut invited = false;
                    let mut selected = None;
                    let mut pending_offer = None;
                    let mut cached_probe = None;
                    let record = if let Some((record, bytes)) = prior {
                        if ready.is_none() {
                            cached_probe = Some(probe);
                        }
                        consumed = hint.map(|path| (path, bytes));
                        eprintln!("route-ms signed-cache={}", started.elapsed().as_millis());
                        record
                    } else if let Some(record) = resolved {
                        eprintln!("route-ms signed-uca={}", started.elapsed().as_millis());
                        record
                    } else {
                        let lookup = async {
                            if let Some(key) = contact {
                                let result = scope.observe_relay_failures(discovery.resolve_paired_routes_v1(
                                    scope, Instant::now() + DEADLINE, key, &config.server_key, &identity,
                                    allow_direct_directory,
                                ), |stage| {
                                    pairing_tls.observe(stage);
                                    eprintln!("route-ms pairing-home-{stage}={}", started.elapsed().as_millis());
                                }).await?;
                                eprintln!("route-ms paired-selection={}", started.elapsed().as_millis());
                                return Ok(result);
                            }
                            eprintln!("route-ms discovery-start={}", started.elapsed().as_millis());
                            // A cold relay-only session has no direct alternative.
                            // Give it the same bounded recovery as a stale dial hint.
                            discovery.lookup_service(scope, &identity, &config.server_key,
                                cached.is_some() || scope.is_relay_only()).await.map(|r| (r, None, None))
                        };
                        let (record, stream, pending) = if cached.is_some() {
                            // The owner may resume on its last address before a fresh
                            // locator propagates. Race only transport work, never login
                            // or application IPC.
                            let probe = async move {
                                match ready { Some(result) => result, None => probe.await }
                            };
                            match paired::race_route(probe, lookup, &paired_ready_signal,
                                |(_, lane, _)| race_stale && lane.is_some()).await {
                                paired::Selected::Native(Ok((mut client, addr))) => {
                                    let (stdin, startup) = client.native_startup(&config, &identity).await?;
                                    client.remember_authenticated_native(&config, identity.public_key());
                                    eprintln!("route-ms recovered-during-discovery={}", started.elapsed().as_millis());
                                    eprintln!("ASAS B transport selected: native-udp (cached authenticated route)");
                                    let route = paired.filter(|_| scope.is_relay_only()).map(|key| NativeRecovery {
                                        config: &config, identity: &identity, scope,
                                        address: Some(addr), expires: None, sequence: 0,
                                        alternate_address: None,
                                        paired_lane: true, paired_key: Some(key), published_native: false,
                                    });
                                    return client.serve_io_upgrading(stdin, tokio::io::stdout(), route, None, startup)
                                        .await.context(ClientFailureStage::Stdio);
                                }
                                paired::Selected::Locator(record) => record,
                                paired::Selected::Native(Err(err)) => return Err(err.context(ClientFailureStage::Transport)),
                            }
                        } else {
                            lookup.await
                        }.context(ClientFailureStage::Discovery)?;
                        selected = stream;
                        pending_offer = pending;
                        invited = selected.is_some();
                        if !invited {
                            if let Some(path) = hint {
                                save_locator(path, &record, discovery.pins());
                            }
                        }
                        record
                    };
                    // Only a verified, current service locator may replace the paired
                    // carrier key. Never learn a key from an address or a failed login.
                    let pairing_update = if !invited && config.uca.is_some() && config.carrier_fallback {
                        proof.as_ref().and_then(|path| {
                            let bytes = novovm_network::discovery_control::encode_node_locator_v1(&record, discovery.pins()).ok()?;
                            let key = discovery.paired_transport_key_v1(&bytes, &config.server_key, &identity).ok()?;
                            (Some(key) != paired).then_some((path.clone(), bytes, key))
                        })
                    } else { None };
                    let current_pair = pairing_update.as_ref().map(|(_,_,key)| *key).or(paired);
                    let cached_locator = consumed.is_some();
                    let restore_hint = || {
                        if let Some((path, bytes, _)) = pairing_update {
                            save_hint(path, &bytes);
                        }
                        if let Some((path, bytes)) = consumed {
                            if wall_ms().is_ok_and(|now| locator_covers_probe(now, record.expires_at_ms, config.carrier_fallback)) {
                                write_hint(path, &bytes, false);
                            }
                        }
                    };
                    selection_live(wall_ms()?, record.expires_at_ms)?;
                    eprintln!("route-ms verified-record={}", started.elapsed().as_millis());
                    let native = if invited { None } else { novovm_network::product_service_lease::NativeMailboxEndpointV7::from_record(&record)? };
                    // Use only the signed native endpoint, never infer UDP addresses from a carrier.
                    let signed_carrier = carrier_fallback_route(&config, &record);
                    // A compact locator can omit 443. Only a separately verified
                    // live invitation can supply that lane. A failed directory
                    // race must never start a second invitation.
                    let cached_pair = cached_native_pair(
                        &config, &record, current_pair, cached_locator, scope.is_relay_only(),
                    )?;
                    let has_backup = signed_carrier.is_ok() || pending_offer.is_some() || cached_pair.is_some();
                    let direct = native.as_ref().map(|route| route.address).filter(|addr| {
                        !dedicated && probe_signed_route(*addr, cached, config.server_address, config.bind_address, has_backup)
                    });
                    // An invitation timeout can leave the first relay socket in
                    // backoff. A verified directory fallback can use a fresh
                    // endpoint, but never replace an active offer or bypass an
                    // explicitly bound physical connector.
                    let fresh_relay = contact.is_some() && !invited && pending_offer.is_none()
                        && !physical_only && has_backup;
                    let relay_config = if signed_carrier.is_err() || (scope.is_relay_only() && !fresh_relay) {
                        None
                    } else {
                        if fresh_relay {
                            eprintln!("route-ms paired-rebind={}", started.elapsed().as_millis());
                        }
                        let retry = discovery.carrier_config()?.with_relay_only()?;
                        Some(if fresh_relay && pairing_tls.needs_fresh_resolution() {
                            retry.retry_with_approved_https_dns()
                        } else {
                            retry
                        })
                    };
                    let serve = async |carrier: &novovm_network::iroh_transport::IrohScopeV1| -> Result<()> {
                        selection_live(wall_ms()?, record.expires_at_ms)?;
                        // This is a different race from the cached invitation.
                        // Only a fully authenticated carrier can release this probe.
                        let mut discovered_flight = RecoveryFlight::default();
                        let carrier_ready = discovered_flight.paired_ready_signal();
                        let probe = async {
                            if let Some(flight) = cached_probe {
                                match flight.await {
                                    Ok(path) => return Ok(Some(path)),
                                    Err(error) if error.is::<NativePathUnavailable>() => {}
                                    Err(error) => return Err(error.context(ClientFailureStage::Transport)),
                                }
                            }
                            let Some(addr) = direct else { return Ok(None) };
                            eprintln!("route-ms native-probe={}", started.elapsed().as_millis());
                            Ok(ClientOwnerV1::try_discovered_native(
                                &config, &identity, addr, has_backup,
                                (has_backup && config.server_address.is_none()).then_some(&mut discovered_flight),
                            )
                                .await?.map(|client| (client, addr)))
                        };
                        let dial = async {
                            ensure!(config.carrier_fallback, ClientFailureStage::NativeUnavailable);
                            ensure!(carrier.is_relay_only(), ClientFailureStage::Transport);
                            eprintln!("route-ms carrier-dial={}", started.elapsed().as_millis());
                            let mut expires = record.expires_at_ms;
                            let selected = if let Some(offer) = pending_offer {
                                eprintln!("route-ms paired-retained={}", started.elapsed().as_millis());
                                match offer.await.context(paired::RejectedInvitation).context(ClientFailureStage::Discovery)? {
                                    Some((until, lane)) => {
                                        expires = expires.min(until);
                                        Some(lane)
                                    }
                                    None => None,
                                }
                            } else if let Some(key) = cached_pair {
                                eprintln!("route-ms paired-cache={}", started.elapsed().as_millis());
                                let fresh = discovery.bounded_paired_invitation_v1(
                                    scope, Instant::now() + DEADLINE, key, &config.server_key, &identity,
                                ).await.context(paired::RejectedInvitation).context(ClientFailureStage::Discovery)?;
                                fresh.map(|(invitation, lane)| {
                                    expires = expires.min(invitation.expires_at_ms);
                                    lane
                                })
                            } else {
                                // An already-selected lane must still carry its
                                // own verified service record.
                                if selected.is_some() { carrier_fallback_route(&config, &record)?; }
                                selected
                            };
                            selection_live(wall_ms()?, expires)?;
                            Ok(match selected {
                                Some((stream, path, pending)) => (stream, path, Some(pending), expires),
                                None => {
                                    let address = signed_carrier?;
                                    let lane = carrier.connect_observed(&address, |progress| {
                                        use novovm_network::iroh_transport::IrohConnectProgressV1::*;
                                        let phase = match progress {
                                            Started | Retained | StreamReady => return,
                                            DialStarted => "dialing",
                                            AddressReady => "address",
                                            QuicReady => "quic",
                                            RelayConnected => "connected",
                                            RelayBackoff => "backoff",
                                            RelayUnavailable => "unavailable",
                                        };
                                        eprintln!("route-ms relay-{phase}={}", started.elapsed().as_millis());
                                    }).await.context(ClientFailureStage::Transport)?;
                                    let path = lane.path_observer();
                                    (lane.into(), path, None, expires)
                                }
                            })
                        };
                        // Once a signed lane is available, overlap the V8 *transport*
                        // handshake with the outstanding UDP probe. The shared
                        // selector still finishes challenged UDP and propagates
                        // denial. Only the chosen transport may start a UCA login.
                        let mapping = BindingReport::new();
                        let measure = async {
                            let result = measure_binding(config.bind_address).await;
                            let _ = mapping.set(result.as_ref().map(|(_, addr, at, _)| (*addr, *at)));
                            result
                        };
                        tokio::pin!(measure);
                        let mut measured = None;
                        let prepare = async {
                            let (stream, path, pending, expires) = carrier.observe_relay_failures(
                                dial, |stage| eprintln!("route-ms service-home-{stage}={}", started.elapsed().as_millis())
                            ).await?;
                            selection_live(wall_ms()?, expires)?;
                            eprintln!("route-ms carrier-stream={}", started.elapsed().as_millis());
                            let auth = ClientOwnerV1::connect_carrier(&config, &identity, stream, pending);
                            tokio::pin!(auth);
                            let client = tokio::select! {
                                biased;
                                binding = &mut measure, if config.uca.is_some() => {
                                    measured = Some(binding);
                                    auth.await?
                                }
                                result = &mut auth => result?,
                            };
                            carrier_ready.store(true, std::sync::atomic::Ordering::Release);
                            paired_ready_signal.store(true, std::sync::atomic::Ordering::Release);
                            eprintln!("route-ms carrier-auth={}", started.elapsed().as_millis());
                            Ok((client, path, expires))
                        };
                        let transport = paired::select_paths(probe, prepare).await?;
                        selection_live(wall_ms()?, record.expires_at_ms)?;
                        let (mut client, path) = match transport {
                            paired::TransportChoice::Carrier((client, path, expires)) => {
                                selection_live(wall_ms()?, expires)?;
                                (client, path)
                            },
                            paired::TransportChoice::Native((mut client, addr)) => {
                                eprintln!("ASAS B transport selected: native-udp");
                                if config.uca.is_none() {
                                    return client.serve_stdio().await;
                                }
                                let (stdin, startup) = client.native_startup(&config, &identity).await?;
                                client.remember_authenticated_native(&config, identity.public_key());
                                restore_hint();
                                let route = current_pair.filter(|_| carrier.is_relay_only()).map(|key| NativeRecovery {
                                    config: &config, identity: &identity, scope: carrier,
                                    address: Some(addr), expires: Some(record.expires_at_ms), sequence: record.sequence,
                                    alternate_address: None,
                                    paired_lane: false, paired_key: Some(key), published_native: true,
                                });
                                return client.serve_io_upgrading(stdin, tokio::io::stdout(), route, None, startup)
                                    .await.context(ClientFailureStage::Stdio);
                            }
                        };
                        let mut recovery_hint = cached;
                        let mut alternate_address = None;
                        let mut stdin = BufReader::new(tokio::io::stdin());
                        let mut startup = Startup::default();
                        // Continue the very same pending socket measurement. An
                        // exhausted measurement (including None) is never polled twice.
                        let connect = async {
                            if let Some(uca) = &config.uca {
                                startup.announce();
                                startup.health = client.login_with_mapping(&config, uca, &identity, Some(&mapping),
                                    startup.announced.then_some(&mut stdin), LoginPath::Initial).await?;
                            }
                            Ok::<_, anyhow::Error>(client)
                        };
                        let (mut client, binding) = {
                            tokio::pin!(connect);
                            tokio::select! {
                                biased;
                                candidate = &mut measure, if config.uca.is_some() && measured.is_none() =>
                                    (connect.await?, candidate),
                                result = &mut connect => (result?, measured.flatten()),
                            }
                        };
                        if config.uca.is_some() {
                            restore_hint();
                            eprintln!("route-ms carrier-login={}", started.elapsed().as_millis());
                            // A port update is a probe hint, never a reason to hold up
                            // capabilities on an already authenticated connection.
                            recovery_hint = paired_recovery_hint(
                                &config, identity.public_key(), cached,
                                invited && current_pair.is_some() && !dedicated,
                            );
                            if let (Some(prev), Some(login)) = (recovery_hint, client.login.as_ref()) {
                                let (primary, alternate) = listener_probe_order(prev, login);
                                recovery_hint = Some(primary);
                                alternate_address = alternate;
                            }
                        }
                        eprintln!("ASAS B transport selected: authorized-carrier-fallback");
                        client.carrier_observer = Some(path);
                        client.serve_io_upgrading(
                            stdin, tokio::io::stdout(),
                            Some(NativeRecovery {
                                config: &config,
                                identity: &identity,
                                scope,
                                address: native.as_ref().map(|n| n.address).or(recovery_hint),
                                alternate_address: if invited { alternate_address } else { None },
                                expires: native.as_ref().map(|_| record.expires_at_ms),
                                sequence: if invited { 0 } else { record.sequence },
                                paired_lane: invited || (current_pair.is_some() && scope.is_relay_only() && native.is_none()),
                                paired_key: current_pair,
                                published_native: native.is_some(),
                            }),binding, startup,
                        ).await.context(ClientFailureStage::Stdio)
                    };
                    // Only mixed/direct-only discovery needs a separate carrier.
                    // The original scope still owns signed locator refreshes.
                    if let Some(settings) = relay_config {
                        let relay = IrohEndpointOwnerV1::bind(settings, || Ok(())).await?;
                        let result = relay.with_relay_only_service_v1(serve).await;
                        let closed = if result.as_ref().is_err_and(|e| e.is::<IdleCarrierLost>()) {
                            relay.close_after_idle_loss().await
                        } else {
                            relay.close().await
                        };
                        result?;
                        closed
                    } else {
                        serve(scope).await
                    }
                })
            },
        )
        .await;
    let closed = if result.as_ref().is_err_and(|e| {
        e.is::<SelectionElapsed>()
            || matches!(
                e.downcast_ref::<ClientFailureStage>(),
                Some(ClientFailureStage::Discovery)
            )
    }) {
        endpoint.close_after_failed_selection().await
    } else if result.as_ref().is_err_and(|e| e.is::<IdleCarrierLost>()) {
        endpoint.close_after_idle_loss().await
    } else {
        endpoint.close().await
    };
    result?;
    closed
}

impl ClientOwnerV1<'static> {
    pub async fn connect(config: &ClientConfigV1) -> Result<Self> {
        config.validate().context(ClientFailureStage::Profile)?;
        let key = config.identity().context(ClientFailureStage::Identity)?;
        Self::connect_with_identity(config, key)
            .await
            .map_err(|error| {
                if error.downcast_ref::<ClientFailureStage>().is_some() {
                    error
                } else {
                    error.context(ClientFailureStage::Transport)
                }
            })
    }
    pub(crate) async fn connect_with_identity(
        config: &ClientConfigV1,
        key: novovm_network::product_overlay::TransportIdentity,
    ) -> Result<Self> {
        ensure!(
            config.discovery.is_none(),
            "automatic discovery must use the native client owner entry"
        );
        let mut owner = Self::connect_native_transport(
            config,
            key.clone(),
            config
                .server_address
                .context("explicit A endpoint required")?,
            Duration::from_secs(10),
        )
        .await?;
        if let Some(uca) = &config.uca {
            owner.login(config, uca, &key).await?;
            owner.remember_authenticated_native(config, key.public_key());
        }
        Ok(owner)
    }
    async fn try_discovered_native(
        config: &ClientConfigV1,
        identity: &novovm_network::product_overlay::TransportIdentity,
        route: SocketAddr,
        has_backup: bool,
        recovery: Option<&mut RecoveryFlight>,
    ) -> Result<Option<Self>> {
        match Self::probe_native_transport(
            config,
            identity.clone(),
            route,
            native_probe_budget(has_backup),
            recovery,
            direct_hint_path(config, identity.public_key())
                .and_then(|path| preferred_direct_hint(&path))
                .is_none_or(|last| last.ip() == route.ip()),
            &mut None,
        )
        .await
        {
            Ok(client) => Ok(Some(client)),
            Err(error) if error.is::<NativePathUnavailable>() => Ok(None),
            Err(error) => Err(error.context(ClientFailureStage::Transport)),
        }
    }
    async fn connect_native_transport(
        config: &ClientConfigV1,
        key: novovm_network::product_overlay::TransportIdentity,
        address: SocketAddr,
        budget: Duration,
    ) -> Result<Self> {
        Self::probe_native_transport(config, key, address, budget, None, false, &mut None).await
    }

    async fn probe_native_transport(
        config: &ClientConfigV1,
        key: novovm_network::product_overlay::TransportIdentity,
        address: SocketAddr,
        budget: Duration,
        recovery: Option<&mut RecoveryFlight>,
        temporary_first: bool,
        retry: &mut Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<Self> {
        let trace =
            std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1"));
        let mut seen = false;
        let first_offer = Instant::now();
        let (link, application, readiness) = paired::open_native(
            config.bind_address,
            |bind| {
                #[cfg(windows)]
                if bind == SocketAddr::from(([0; 4], 0)) && address.is_ipv4()
                    && std::env::var_os("ACODE_PHYSICAL_UDP").as_deref()
                        == Some(std::ffi::OsStr::new("1"))
                {
                    return bind_physical_ipv4_for(Some(address), |ip| UdpSocket::bind((ip, 0)));
                }
                bind_asas_udp(bind)
            },
            key,
            config.server_key.clone(),
            address,
            STREAM,
            domain(),
            budget,
            config.discovery.is_some(),
            recovery,
            temporary_first,
            retry,
            |port, report, age| {
                if trace
                    && (report.handshakes_sent
                        + report.received_datagrams
                        + report.receive_errors
                        + report.handshake_send_failures
                        > 0)
                {
                    use novovm_network::novorudp::diagnostics::NativeRejectReasonV1;
                    if report.rejected > 0 {
                        // Only bounded counters, never packet contents or a peer address.
                        let h = &report.rejection_reasons.handshake;
                        if report.rejection_reasons.counts[NativeRejectReasonV1::Handshake as usize] > 0 {
                            eprintln!("ASAS udp-reject cookie={} conflict={} limit={} challenge={} unmatched={} identity={} pending={} reused={} missing={} other={}",
                                h.expired_cookie + h.wrong_cookie, h.flight_conflict,
                                h.flight_limit + h.assembly_limit, h.challenge_mismatch + h.challenge_source_or_expiry,
                                h.response_unmatched, h.identity_mismatch, h.pending, h.reused,
                                h.missing_attempt, h.direct_other + h.assembled_other + h.continuation_other);
                        }
                        let counts = &report.rejection_reasons.counts;
                        eprintln!(
                            "ASAS rejected {} {} {} {}",
                            counts[NativeRejectReasonV1::Handshake as usize],
                            counts[NativeRejectReasonV1::NoSession as usize],
                            counts[NativeRejectReasonV1::SecureAuthentication as usize],
                            counts[NativeRejectReasonV1::SecureReplay as usize]
                        );
                    }
                    eprintln!(
                        "ASAS udp {port} {} {} {} {} {} {} {} {}",
                        age.as_millis(),
                        report.handshakes_sent,
                        report.received_datagrams,
                        report.rejected,
                        report.rejection_reasons.counts
                            [NativeRejectReasonV1::UnknownSource as usize],
                        report.receive_errors,
                        report.handshake_send_failures,
                        u8::from(report.handshake_challenge_received)
                    );
                }
                if !seen && report.handshake_challenge_received {
                    seen = true;
                    eprintln!("route-ms udp-challenge={}", age.as_millis());
                }
            },
        )
        .await?;
        eprintln!(
            "route-ms udp-handshake={}",
            first_offer.elapsed().as_millis()
        );
        let owner = Self {
            link,
            application,
            readiness,
            pulse_timeout: None,
            native_continuation: false,
            on_link: None,
            carrier_observer: None,
            login: None,
        };
        Ok(owner)
    }
}
impl<'a> ClientOwnerV1<'a> {
    // A return handshake can replace the original dial target. Only the
    // authenticated receive owner knows the address that actually won.
    fn authenticated_udp_address(&self) -> Option<SocketAddr> {
        use novovm_network::novorudp::carrier::NativeRoute;
        match self.link.peer_route(0).ok()? {
            NativeRoute::Udp(addr) => Some(addr),
            NativeRoute::Carrier(_) => None,
        }
    }

    fn remember_authenticated_native(&self, config: &ClientConfigV1, device: &[u8]) {
        let Readiness::Udp(socket) = &self.readiness else { return };
        if self.login.is_none() {
            return;
        }
        let Some(addr) = self.authenticated_udp_address() else { return };
        let local = if addr.is_ipv4() && config.bind_address.port() == 0 {
            socket.local_addr().ok().filter(SocketAddr::is_ipv4).map(|a| a.port())
        } else {
            None
        };
        remember_socket(config, device, addr, local);
        #[cfg(windows)]
        if let (Some(port), Some(path)) = (local, direct_hint_path(config, device)) {
            let companion = path.with_extension("egress");
            if let Ok(SocketAddr::V4(src)) = socket.local_addr() {
                if !src.ip().is_unspecified()
                    && PrivateEgress::configured(config, true).attempt.is_some()
                    && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(addr)
                {
                    save_hint(companion, &egress_hint_key(&path, addr, port, *src.ip()));
                } else if companion.is_file() {
                    // A subsequent system-routed win supersedes an old NIC hint
                    // even when Windows reused the very same local port.
                    let _ = std::fs::remove_file(companion);
                }
            }
        }
    }

    async fn connect_carrier(
        config: &ClientConfigV1,
        identity: &novovm_network::product_overlay::TransportIdentity,
        stream: CarrierStreamV1<'a>,
        pending: Option<novovm_network::bound_session::peer_time::PendingPeerTimeV8>,
    ) -> Result<Self> {
        let (link, application, readiness) = paired::open_carrier(
            stream,
            identity,
            &config.server_key,
            pending,
            STREAM,
            domain(),
        )
        .await
        .inspect_err(trace_connection_failure)
        .context(ClientFailureStage::Transport)?;
        Ok(Self {
            link,
            application,
            readiness,
            pulse_timeout: None,
            native_continuation: false,
            on_link: None,
            carrier_observer: None,
            login: None,
        })
    }
    // A fresh, signed selection can overlap the final idle check. No
    // application request or grant enters this phase. In particular we
    // don't subscribe twice when the existing connection answers late.
    async fn prepare_standby(
        route: NativeRecovery<'a>,
        urgent: bool,
    ) -> Result<(Self, novovm_network::iroh_transport::IrohPathObserverV1)> {
        let cfg = route.config;
        ensure!(
            route.can_reopen_standby(),
            "standby requires a paired relay"
        );
        let key = route.paired_key.context("missing paired endpoint")?;
        let discovery = cfg.discovery.as_ref().context("missing paired discovery")?;
        let (link, application, readiness, observer) = paired::reopen_peer(
            discovery,
            route.scope,
            key,
            &cfg.server_key,
            route.identity,
            urgent,
            STREAM,
            domain(),
        )
        .await?;
        let next = Self {
            link,
            application,
            readiness,
            login: None,
            pulse_timeout: None,
            native_continuation: false,
            on_link: None,
            carrier_observer: None,
        };
        Ok((next, observer))
    }

    async fn admit_standby(
        route: NativeRecovery<'a>,
        (mut next, observer): (Self, novovm_network::iroh_transport::IrohPathObserverV1),
        expected: &Value,
        worker: &Value,
    ) -> Result<Self> {
        use novovm_network::iroh_transport::IrohSelectedPathV1;
        let cfg = route.config;
        let uca = cfg.uca.as_ref().context("standby requires UCA")?;
        // Request only the original fixed subscription on this new session.
        // The server binds its reply to login_complete after checking the grant.
        let caps = next
            .login_with_mapping(cfg, uca, route.identity, None, None, LoginPath::Standby)
            .await?
            .context("standby subscription missing")?;
        let login = next.login.as_ref().context("standby login missing")?;
        ensure!(
            caps.get("ucaLogin") == Some(login) && standby_matches(expected, login, worker, &caps),
            "standby binding changed"
        );
        ensure!(
            matches!(observer.selected(), Some(IrohSelectedPathV1::Relay { .. })),
            "standby is not relayed"
        );
        next.carrier_observer = Some(observer);
        Ok(next)
    }

    async fn replace_standby(
        route: NativeRecovery<'a>,
        expected: Value,
        worker: Value,
    ) -> Result<Option<Self>> {
        let deadline = tokio::time::Instant::now() + DEADLINE;
        let Some(prepared) =
            prepare_replacement(deadline, Self::prepare_standby(route, false)).await?
        else {
            return Ok(None);
        };
        tokio::time::timeout_at(
            deadline,
            Self::admit_standby(route, prepared, &expected, &worker),
        )
        .await
        .context("standby admission timed out")?
        .map(Some)
    }
    async fn native_startup(
        &mut self,
        config: &ClientConfigV1,
        key: &novovm_network::product_overlay::TransportIdentity,
    ) -> Result<(BufReader<tokio::io::Stdin>, Startup)> {
        let uca = config.uca.as_ref().context("native route requires UCA")?;
        let mut stdin = BufReader::new(tokio::io::stdin());
        let mut startup = Startup::default();
        startup.announce();
        startup.health = self
            .login_with_mapping(
                config,
                uca,
                key,
                None,
                startup.announced.then_some(&mut stdin),
                LoginPath::Initial,
            )
            .await?;
        Ok((stdin, startup))
    }

    async fn login(
        &mut self,
        config: &ClientConfigV1,
        uca: &ClientUcaV1,
        key: &novovm_network::product_overlay::TransportIdentity,
    ) -> Result<()> {
        self.login_with_mapping(config, uca, key, None, None, LoginPath::Initial)
            .await
            .map(|_| ())
    }
    #[cfg(test)]
    pub(crate) async fn test_native_catalog(
        &mut self,
        config: &ClientConfigV1,
        key: &novovm_network::product_overlay::TransportIdentity,
    ) -> Result<Value> {
        let frame = b"{\"id\":0,\"operation\":\"capabilities\",\"input\":{\"acceptEditsCapability\":1,\"subscribeChanges\":1}}\n";
        let mut input = BufReader::new(&frame[..]);
        let health = self
            .login_with_mapping(
                config,
                config.uca.as_ref().unwrap(),
                key,
                None,
                Some(&mut input),
                LoginPath::Initial,
            )
            .await?;
        ensure!(
            health.is_some() && self.pulse_timeout.is_some(),
            "missing native catalog or pulse"
        );
        let mut out = Vec::new();
        self.serve_io_upgrading(
            input,
            &mut out,
            None,
            None,
            Startup {
                announced: true,
                health,
            },
        )
        .await?;
        Ok(serde_json::from_slice(&out)?)
    }

    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    async fn attach_virtual_network(&mut self, service: &[u8], input: Value) -> Result<()> {
        if !self.application.try_managed_nic(&mut self.link, service)? {
            eprintln!("ASAS local optional adapter unavailable");
            return Ok(());
        }
        eprintln!("ASAS network adapter open");
        let peer = self.application.authenticated_peer()?.clone();
        // Complete the one outstanding exchange even if the local kernel is
        // unavailable. Never lose a denial or retry the request on another path.
        let exchange = self.request("network_attach", input);
        let probe = peer.local_nic_ready(true);
        tokio::pin!(exchange, probe);
        let (reply, proof) = tokio::select! {
            biased;
            // A denial or adapter-unavailable reply retires the probe immediately.
            reply = &mut exchange => (reply?, None),
            proof = &mut probe => (exchange.await?, Some(proof)),
        };
        if peer.managed_nic_granted() && reply == json!({"networkAttached":0}) {
            peer.retire_local_nic();
            eprintln!("ASAS local optional adapter unavailable");
            return Ok(());
        }
        ensure!(reply == json!({"networkAttached":1}), "NIC admission failed");
        match proof {
            Some(result) => result?,
            None => probe.await?,
        }
        eprintln!("ASAS network interface ready before login");
        Ok(())
    }

    async fn login_with_mapping(
        &mut self,
        config: &ClientConfigV1,
        uca: &ClientUcaV1,
        key: &novovm_network::product_overlay::TransportIdentity,
        mapping: Option<&BindingReport>,
        stdin: Option<&mut (dyn tokio::io::AsyncBufRead + Unpin + Send)>,
        path: LoginPath,
    ) -> Result<Option<Value>> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use novovm_protocol::asas_login::{application_id, LoginChallengeV1, CONTEXT};
        let number = uca.uca_number.as_deref().context("numeric UCA required")?;
        novovm_protocol::uca_number::parse_identity_number(number)?;
        let fixed_subscription = path != LoginPath::Initial;
        let mut begin = json!({"identity":uca.identity,"uca_number":number,"compactChallenge":1});
        let request_catalog =
            !fixed_subscription && stdin.is_some() && matches!(self.readiness, Readiness::Udp(_));
        let request_lan = cfg!(windows)
            && matches!(self.readiness, Readiness::Carrier(_))
            && config.bind_address.ip().is_unspecified()
            && config.bind_address.port() == 0
            && config.server_address.is_none()
            && config.discovery.is_some();
        if request_catalog {
            begin["compactChallenge"] = NATIVE_CATALOG_V2.into();
        } else if request_lan {
            begin["compactChallenge"] = crate::asas_lan::CHALLENGE.into();
        }
        if path == LoginPath::NativeWithCarrierKey {
            ensure!(
                matches!(self.readiness, Readiness::Udp(_)),
                "expected native handoff"
            );
            begin["carrierDevice"] = json!(crate::asas_route::auth::key_ref(key.public_key())?);
        } else {
            begin["public_key"] = STANDARD.encode(key.public_key()).into();
        }
        #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
        if matches!(self.readiness, Readiness::Carrier(_))
            && self
                .application
                .authenticated_peer()?
                .local_nic_configured()
        {
            ensure!(
                self.application
                    .authenticated_peer()?
                    .authenticates_mldsa65_key(&config.server_key),
                "NIC service key mismatch"
            );
            // Keep the Windows packet-lane future off ordinary UDP login stacks.
            let input = json!({
                "identity": uca.identity, "uca_number": number,
                "public_key": STANDARD.encode(key.public_key())
            });
            Box::pin(self.attach_virtual_network(&config.server_key, input)).await?;
        }
        let (reply, initial) = {
            let login = self.request("login_begin", begin);
            tokio::pin!(login);
            if let Some(reader) = stdin {
                tokio::select! {
                    bytes = reader.fill_buf() => {
                        let queued = queued_health(bytes?);
                        (login.await, queued)
                    }
                    result = &mut login => (result, false),
                }
            } else {
                (login.await, false)
            }
        };
        let mut reply = reply
            .inspect_err(trace_connection_failure)
            .context(ClientFailureStage::LoginBegin)?;
        let lan_offer = request_lan
            && reply.as_object_mut().and_then(|v| v.remove("onLinkVersion")) == Some(1.into());
        // A pre-negotiation service strips unknown preferences and returns
        // the original full challenge. Consume it once, without redialling.
        let (challenge, catalog_offered): (LoginChallengeV1, bool) =
            if request_lan && !lan_offer && reply["nonce"].is_array() {
                (serde_json::from_value(reply).context(ClientFailureStage::ChallengeDecode)?, false)
            } else {
                startup_challenge(reply, request_catalog).context(ClientFailureStage::ChallengeDecode)?
            };
        let now = wall_ms()?;
        let binding_matches = challenge.selector.chain_id == config.chain_id
            && challenge.selector.genesis == uca.genesis
            && challenge.selector.identity == uca.identity
            && challenge.selector.application == application_id()
            && challenge.selector.service == crate::asas_route::auth::key_ref(&config.server_key)?
            && challenge.selector.device == crate::asas_route::auth::key_ref(key.public_key())?
            && Some(challenge.session) == self.link.session_id(0)
            && challenge_fresh_at(now, challenge.expires_at_ms);
        ensure!(binding_matches, ClientFailureStage::ChallengeBinding);
        let bytes = challenge
            .signing_bytes()
            .map_err(anyhow::Error::msg)
            .context(ClientFailureStage::ProofSigning)?;
        let signature = key
            .sign(&bytes, CONTEXT)
            .context(ClientFailureStage::ProofSigning)?;
        let (mapping, carrier_health) = carrier_health_offer(initial, mapping);
        let mut input = json!({"signature64":STANDARD.encode(signature)});
        if lan_offer {
            let tags = crate::asas_lan::offer(challenge.session);
            if !tags.is_empty() {
                input["onLinkScope"] = json!(tags);
            }
        }
        // A finished, unsuccessful STUN probe cannot contribute a later
        // address. Serve the queued read-only health request in this reply.
        // If still pending, preserve the later exchange on the same socket.
        let initial_catalog = initial && catalog_offered;
        let initial = initial_catalog || fixed_subscription || carrier_health;
        if initial {
            input["initialHealth"] = if initial_catalog {
                NATIVE_CATALOG_V2
            } else {
                1
            }
            .into();
            // The initial V2 catalog also establishes a native subscription.
            // Waiting for a later promotion left first-contact UDP one-way.
            if reverse_subscription(&mut input, matches!(self.readiness, Readiness::Udp(_))) {
                // Allow the new control frame to race the final response.
                // It carries no authorization or subscription state.
                self.application
                    .authenticated_peer()?
                    .enable_separate_udp_pulses();
            }
            if matches!(self.readiness, Readiness::Carrier(_)) {
                input["nativeIdlePulse"] = 1.into();
            }
        }
        if let Some(addr) = mapping {
            input["privateBinding"] = addr.to_string().into();
        }
        let mut response = self
            .request("login_complete", input)
            .await
            .context(ClientFailureStage::LoginComplete)?;
        let completion_matches = response["version"] == 1
            && response["status"] == "authenticated"
            && response["identity"] == serde_json::to_value(&uca.identity)?
            && response["uca_number"].as_str() == uca.uca_number.as_deref()
            && response["revision"].as_str() == Some(challenge.revision.to_string().as_str())
            && response["service"] == serde_json::to_value(challenge.selector.service)?
            && response["device"] == serde_json::to_value(challenge.selector.device)?;
        ensure!(completion_matches, ClientFailureStage::CompletionBinding);
        self.on_link = response.as_object_mut()
            .and_then(|v| v.remove("onLinkEndpoint"))
            .filter(|_| lan_offer)
            .and_then(|value| value.as_str()?.parse().ok())
            .filter(|addr| crate::asas_lan::on_link(*addr));
        if self.on_link.is_some() {
            eprintln!("ASAS on-link hint received");
        }
        if mapping.is_none() {
            if let Some(obj) = response.as_object_mut() {
                obj.remove("privateBinding");
            }
        }
        let mut health = response
            .as_object_mut()
            .and_then(|obj| obj.remove("initialHealth"));
        ensure!(
            initial == health.is_some(),
            ClientFailureStage::CompletionBinding
        );
        if initial_catalog {
            let caps = health
                .as_mut()
                .context(ClientFailureStage::CompletionBinding)?;
            ensure!(
                caps.get("ucaLogin") == Some(&response)
                    && caps["remoteRouteReady"] == true
                    && caps["changeStream"] == 1
                    && caps["workerNodeId"].is_string()
                    && caps["engines"].is_object()
                    && caps["nativeIdlePulse"] == 1,
                ClientFailureStage::CompletionBinding
            );
            self.negotiate_native_pulse(caps)?;
        }
        if matches!(self.readiness, Readiness::Carrier(_)) {
            if let Some(obj) = health.as_mut().and_then(Value::as_object_mut) {
                obj.remove("nativeIdlePulse");
                obj.remove("nativeIdlePulseMs");
            }
        }
        self.native_continuation = matches!(self.readiness, Readiness::Carrier(_))
            && response
                .as_object_mut()
                .and_then(|v| v.remove("nativeContinuation"))
                == Some(1.into());
        self.login = Some(response);
        Ok(health)
    }
    fn negotiate_native_pulse(&mut self, value: &mut Value) -> Result<()> {
        let fields = value
            .as_object_mut()
            .context("missing native capabilities")?;
        if fields.remove("nativeReversePulse") == Some(1.into()) {
            self.application.authenticated_peer()?.enable_idle_pulse();
        }
        let interval = fields.remove("nativeIdlePulseMs").and_then(|v| v.as_u64());
        self.pulse_timeout = Some(pulse_deadline(interval));
        fields.remove("nativeIdlePulse");
        eprintln!("ASAS native idle pulse negotiated");
        Ok(())
    }

    fn continuation_source(
        &self,
    ) -> Option<novovm_network::native_application::AuthenticatedApplicationPeerV1> {
        if !self.native_continuation || !matches!(self.readiness, Readiness::Carrier(_)) {
            return None;
        }
        self.application.authenticated_peer().ok().cloned()
    }

    async fn subscribe_native(
        &mut self,
        config: &ClientConfigV1,
        uca: &ClientUcaV1,
        key: &novovm_network::product_overlay::TransportIdentity,
        path: LoginPath,
        source: Option<&novovm_network::native_application::AuthenticatedApplicationPeerV1>,
    ) -> Result<Option<Value>> {
        let Some(carrier) = source else {
            return self
                .login_with_mapping(config, uca, key, None, None, path)
                .await;
        };
        let peer = self.application.authenticated_peer()?.clone();
        let channels = peer.native_continuation(carrier)?;
        peer.enable_separate_udp_pulses();
        let health = self.request("login_resume", json!(channels)).await?;
        ensure!(
            peer.native_continuation(carrier)? == channels
                && health["ucaLogin"]["status"] == "authenticated"
                && health["nativeReversePulse"] == 1,
            "native continuation retired"
        );
        self.login = Some(health["ucaLogin"].clone());
        Ok(Some(health))
    }

    pub(crate) async fn request(&mut self, operation: &str, input: Value) -> Result<Value> {
        self.request_on_link(operation, input, None)
            .await?
            .context("missing ASAS response")
    }

    // None retires an unanswered subscription refresh on a silent native
    // link. An authenticated reply or rejection always has precedence.
    async fn request_on_link(
        &mut self,
        operation: &str,
        input: Value,
        standby_available: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Option<Value>> {
        ensure!(
            [
                "capabilities",
                "submit",
                "events",
                "result",
                "cancel",
                "claude_input",
                #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                "network_attach",
                "login_begin",
                "login_resume",
                "login_complete"
            ]
            .contains(&operation),
            "unknown B operation"
        );
        let mut input = input;
        if operation == "capabilities"
            && matches!(self.readiness, Readiness::Carrier(_))
            && input["subscribeChanges"] == 1
            && self.login.is_some()
        {
            input["nativeLocatorChange"] = 1.into();
            input["nativeIdlePulse"] = 1.into();
        }
        let subscribe = operation == "capabilities"
            && matches!(self.readiness, Readiness::Udp(_))
            && input["subscribeChanges"] == 1;
        if subscribe {
            input["nativeIdlePulse"] = 1.into();
        }
        let trace_auth = matches!(operation, "network_attach" | "login_begin" | "login_complete" | "login_resume")
            && std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref()
                == Some(std::ffi::OsStr::new("1"));
        let path = if matches!(self.readiness, Readiness::Udp(_)) {
            "udp"
        } else {
            "carrier"
        };
        let payload = serde_json::to_vec(&json!({"operation":operation,"input":input}))?;
        ensure!(payload.len() < IPC_LIMIT, "B request bound");
        let started = Instant::now();
        self.application.begin(&payload, started)?;
        // Admit the first flight before polling the link. Otherwise the first
        // poll only drains old traffic and the new job waits for a read/timer.
        // The application's sent flag still owns backpressure and deduplication.
        self.application.progress(&mut self.link, Instant::now())?;
        if trace_auth {
            eprintln!("ASAS auth {path} {operation} queued");
        }
        let mut peek = vec![0; 65536];
        loop {
            let now = Instant::now();
            let _ = self.link.poll(wall_ms()?, now, 64)?;
            if self.pulse_timeout.is_some() {
                self.application
                    .probe_idle_subscription(&mut self.link, now)?;
            }
            if let Some(bytes) = self.application.poll_subscribed(&mut self.link, now)? {
                if trace_auth {
                    eprintln!("ASAS auth {path} {operation} reply");
                }
                crate::asas_sync::check_reply(operation, &bytes)?;
                let mut value: Value = serde_json::from_slice(&bytes)?;
                if operation == "capabilities" {
                    if matches!(self.readiness, Readiness::Carrier(_)) {
                        if let Some(obj) = value.as_object_mut() {
                            obj.remove("nativeIdlePulse");
                            obj.remove("nativeIdlePulseMs");
                        }
                    }
                    if subscribe && value["nativeIdlePulse"] == 1 {
                        self.negotiate_native_pulse(&mut value)?;
                    }
                    value["serverNodeId"] = self.link.peer_id(0)?.into();
                    value["localNodeId"] =
                        peer_id_from_mldsa65_public_key_v1(self.link.local_identity()).into();
                    if let Some(login) = &self.login {
                        ensure!(
                            value.get("ucaLogin") == Some(login),
                            "A login state changed"
                        );
                    }
                }
                return Ok(Some(value));
            }
            if subscribe && standby_available.is_some_and(|flag| {
                flag.load(std::sync::atomic::Ordering::Relaxed)
                    && self.pulse_timeout.is_some_and(|deadline| {
                        catalog_path_silent(
                            started,
                            self.link.peer_last_authenticated(0),
                            now,
                            deadline,
                        )
                    })
            }) {
                return Ok(None);
            }
            tokio::select! {
                result = self.readiness.progress(&mut peek) => { result?; },
                _ = tokio::time::sleep(Duration::from_millis(10)) => {},
            }
        }
    }
    // The real carrier continues serving the workspace while the candidate
    // proves both directions. Use only the already negotiated idle pulses.
    async fn qualify_native(
        &mut self,
        route: Option<NativeRecovery<'_>>,
        recovering: bool,
    ) -> Result<bool> {
        recovery::qualify_native(
            &mut self.application,
            &mut self.link,
            &mut self.readiness,
            recovering,
            self.pulse_timeout.context("pulse not negotiated")?,
            || route.map_or(Ok(true), |r| r.current()),
        )
        .await
    }
    pub async fn serve_stdio(mut self) -> Result<()> {
        self.serve_io(BufReader::new(tokio::io::stdin()), tokio::io::stdout())
            .await
            .context(ClientFailureStage::Stdio)
    }
    async fn serve_io<R: tokio::io::AsyncBufRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
        &mut self,
        input: R,
        output: W,
    ) -> Result<()> {
        Box::pin(self.serve_io_upgrading(input, output, None, None, Startup::default()))
            .await
    }

    async fn serve_io_upgrading<
        R: tokio::io::AsyncBufRead + Unpin,
        W: tokio::io::AsyncWrite + Unpin,
    >(
        &mut self,
        mut input: R,
        mut output: W,
        recovery: Option<NativeRecovery<'a>>,
        mut binding: Option<MeasuredBinding>,
        mut startup: Startup,
    ) -> Result<()> {
        if !startup.announced
            && std::env::var_os("ASAS_DISCOVERY_PARK_V1").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        {
            eprintln!("ASAS discovery ready v1");
        }
        // A completed login can start a private probe while the original
        // subscription is pending. Handoff still requires the same worker.
        let early = self
            .login
            .as_mut()
            .and_then(Value::as_object_mut)
            .and_then(|obj| obj.remove("privateBinding"))
            .and_then(|v| v.as_str()?.parse::<SocketAddr>().ok())
            .filter(|addr| {
                binding.as_ref().is_some_and(|(_, own, at, _)| {
                    at.elapsed() < paired::PRIVATE_TTL
                        && addr.is_ipv4()
                        && addr.ip() != own.ip()
                        && addr.port() >= 1024
                        && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(
                            *addr,
                        )
                })
            });
        let can_overlap = early.is_some();
        let handoff_login = if matches!(self.readiness, Readiness::Carrier(_))
            && startup
                .health
                .as_mut()
                .and_then(Value::as_object_mut)
                .and_then(|health| health.remove("carrierDeviceReference"))
                == Some(1.into())
        {
            LoginPath::NativeWithCarrierKey
        } else {
            LoginPath::Native
        };
        // No caller-supplied address and no business operation on the candidate.
        let expected = self.login.clone();
        let (signal_tx, wake) = tokio::sync::watch::channel(());
        let (pulse_tx, _) = tokio::sync::watch::channel(Instant::now());
        // Serialize the control read with desktop IPC; never create another
        // carrier reader or replay the user's request.
        type Refresh = paired::PrivateRefresh;
        let (refresh_tx, mut refresh_rx) = tokio::sync::mpsc::channel::<Refresh>(1);
        let private = std::sync::Mutex::new(early.and_then(|addr| {
            binding
                .take()
                .map(|(socket, _, at, handoff)| (socket, addr, at, handoff))
        }));
        let probe = async |recovery,
                           mut wake: tokio::sync::watch::Receiver<()>,
                           reuse: Option<(Self, bool, Value)>,
                           offered_lan: Option<SocketAddr>,
                           source: Option<
            novovm_network::native_application::AuthenticatedApplicationPeerV1,
        >| {
            if let Some(mut route) = recovery {
                let NativeRecovery {
                    config: cfg,
                    identity: key,
                    ..
                } = route;
                if let (Some(uca), Some(login)) = (&cfg.uca, expected.as_ref()) {
                    // A busy matching port can force an ephemeral socket. Rebind quickly
                    // on silence, but never abandon a challenged handshake early.
                    let pulse = novovm_network::native_application::PULSE_INTERVAL;
                    let started = Instant::now();
                    let mut schedule = paired::ProbeSchedule::new(started);
                    let discovery = cfg
                        .discovery
                        .as_ref()
                        .context(ClientFailureStage::Discovery)?;
                    let scope = route.scope;
                    // A lost live path gets the existing recovery budget once. Later
                    // notifications and periodic reads retain single-attempt semantics.
                    let returning = reuse.is_some();
                    let recovering = std::sync::atomic::AtomicBool::new(returning);
                    let lookup = || {
                        Box::pin(discovery.lookup_service(
                            scope,
                            key,
                            &cfg.server_key,
                            recovering.swap(false, std::sync::atomic::Ordering::Relaxed),
                        ))
                    };
                    // The native attempt was silent before carrier admission. A signed
                    // record can still be valid while its owner has changed networks.
                    // Keep one lookup across probe timeouts rather than restarting it.
                    let mut pending = None;
                    let mut refresh_at = started;
                    let mut immediate = false;
                    let mut flight = RecoveryFlight::default();
                    let mut paired_wake = reuse.is_none();
                    let mut pulses = pulse_tx.subscribe();
                    let mut repair = recovery::PairedRepair::default();
                    let mut egress = PrivateEgress::configured(cfg, route.paired_key.is_some());
                    // Only reuse an authenticated receive path or this carrier's
                    // fresh offer. A LAN tuple is not a signed public locator.
                    let last_native = reuse.as_ref().and_then(|(old, _, _)| old.authenticated_udp_address());
                    #[cfg(windows)]
                    if egress.attempt.is_some() {
                        let peer = route.address.or(last_native).or_else(|| {
                            direct_hint_path(cfg, key.public_key()).as_deref().and_then(preferred_direct_hint)
                        });
                        egress.after_carrier(peer);
                    }
                    let mut lan = local_recovery_target(
                        route.paired_lane && !route.published_native && route.paired_key.is_some(),
                        cfg.bind_address, cfg.server_address, offered_lan, last_native,
                        crate::asas_lan::on_link,
                    );
                    let mut alternate = route.alternate_address.take().filter(|_| !returning);
                    let mut private_retry = false;
                    let mut private_hint = None;
                    // A retired peer may continue sending ciphertext. Reserve
                    // its tuple through STUN and the authenticated exchange.
                    if let Some((mut old, usable, worker)) = reuse {
                        // An idle handoff is not a logout. Keep the authenticated
                        // channel and both NAT tuples alive on probation while
                        // 443 owns all IPC. Never redial an expired private hint.
                        if usable && route.paired_lane && !route.published_native {
                            let previous = old.link.session_id(0).context("retired UDP session")?;
                            let old_login = old.login.clone().context("missing UDP login")?;
                            ensure!(
                                same_authenticated_binding(login, &old_login),
                                "UDP binding changed"
                            );
                            if old.qualify_native(None, true).await? {
                                let check = tokio::time::timeout(
                                    pulse * 2,
                                    old.request(
                                        "capabilities",
                                        json!({"subscribeChanges":1, "acceptEditsCapability":1}),
                                    ),
                                )
                                .await;
                                if let Ok(result) = check {
                                    let caps = result?;
                                    ensure!(
                                        standby_matches(login, &old_login, &worker, &caps)
                                            && old.application.authenticated_peer()?.session_id()
                                                == previous
                                            && old.link.session_id(0) == Some(previous),
                                        "UDP continuation changed"
                                    );
                                    let addr = route.address.context("missing paired route")?;
                                    return Ok((old, worker, addr, route, wake, Some(previous)));
                                }
                            }
                        }
                        let Readiness::Udp(socket) = old.readiness else {
                            anyhow::bail!("expected UDP")
                        };
                        drop(old.link);
                        let socket = socket.into_std()?;
                        route.address = None;
                        route.expires = None;
                        // Reserve the old tuple until the fresh LAN source has
                        // bound. Never feed late frames to the new handshake.
                        if let Some(addr) = lan {
                            flight.ipv4 = bind_lan_udp(addr).ok();
                            if flight.ipv4.is_none() {
                                lan = None;
                            }
                        }
                        if lan.is_none() && cfg.bind_address.port() == 0 && cfg.bind_address.ip().is_unspecified() {
                            let replacement = novovm_network::novorudp::stun::replace_paired_path(
                                &socket,
                                || bind_asas_udp(SocketAddr::from(([0; 4], 0))),
                                &refresh_tx,
                            )
                            .await;
                            if let Some(candidate) = replacement {
                                *private.lock().expect("private candidate") = Some(candidate);
                            }
                        } else if lan.is_some() {
                            drop(socket);
                        } else if let Some((addr, at, handoff)) =
                            novovm_network::novorudp::stun::refresh_paired_path(
                                &socket,
                                &refresh_tx,
                            )
                            .await
                        {
                            *private.lock().expect("private candidate") =
                                Some((socket, addr, at, handoff));
                        } else {
                            flight.ipv4 = Some(socket);
                        }
                    }
                    if let Some(addr) = lan {
                        // NAT observations belong to another socket and must
                        // never qualify this direct LAN connection.
                        private.lock().expect("private candidate").take();
                        alternate = displaced_dial_hint(addr, route.address, alternate);
                        route.address = Some(addr);
                        route.expires = None;
                        immediate = true;
                        eprintln!("ASAS on-link probe started");
                    } else if let Some((socket, addr, at, handoff)) =
                        private.lock().ok().and_then(|mut v| v.take())
                    {
                        let remaining = paired::PRIVATE_TTL.saturating_sub(at.elapsed());
                        if !remaining.is_zero() {
                            alternate = if !returning && route.paired_lane
                                && !route.published_native && route.expires.is_none()
                            {
                                displaced_dial_hint(addr, route.address, alternate)
                            } else {
                                None
                            };
                            route.address = Some(addr);
                            route.expires =
                                Some(wall_ms()?.saturating_add(remaining.as_millis() as u64));
                            flight.ipv4 = Some(socket);
                            flight.handoff = Some(handoff);
                            private_hint = Some((addr, route.sequence, at));
                            paired_wake = false;
                            private_retry = true;
                            immediate = true;
                            refresh_at = started + pulse;
                        }
                    }
                    let changed = flight.changed.clone();
                    loop {
                        if !immediate {
                            let sleep = schedule.wake_delay(
                                route.expires.filter(|_| route.address.is_some()),
                                wall_ms()?,
                            );
                            let delay = tokio::time::sleep(sleep);
                            tokio::pin!(delay);
                            // Keep the directory stream moving during UDP backoff. A
                            // replacement must wake the probe before its old retry timer.
                            if let Some(read) = pending.as_mut() {
                                tokio::select! {
                                    _ = &mut delay => {},
                                    result = read => {
                                        pending = None;
                                        refresh_at = schedule.next_refresh();
                                        let previous = route.address;
                                        if let Ok(record) = result {
                                            route.refresh(&record)?;
                                        }
                                        if route.address == previous || route.address.is_none() {
                                            // The read may predate the acknowledged change.
                                            // Consume a queued hint only once that read has completed.
                                            if locator_woke(&mut wake, delay.as_mut()).await {
                                                refresh_at = Instant::now();
                                            }
                                        } else {
                                            schedule.reset();
                                        }
                                    }
                                }
                            } else if locator_woke(&mut wake, delay.as_mut()).await {
                                paired_wake = route.paired_lane;
                                // Only refresh the signed record. Never dial a hint or replay an operation.
                                refresh_at = Instant::now();
                            }
                        }
                        immediate = false;
                        if route.address.is_none() || !route.current()? {
                            route.address = None;
                            if route.paired_lane {
                                // No public directory is required for an authenticated
                                // pair. A live pulse can authorize one fresh exchange
                                // after transport loss, never a replay or a login retry.
                                route.expires = None;
                                private_hint = None;
                                private_retry = false;
                                repair
                                    .wait_for_path(
                                        &mut wake,
                                        &mut pulses,
                                        &mut flight,
                                        std::mem::take(&mut paired_wake),
                                    )
                                    .await?;
                                if cfg.bind_address.port() != 0
                                    || (cfg.bind_address.is_ipv6()
                                        && !cfg.bind_address.ip().is_unspecified())
                                {
                                    break;
                                }
                                immediate = true;
                                if let Some((next, at)) = paired::renew_private(
                                    &mut flight,
                                    cfg.bind_address,
                                    |addr| egress.bind(addr),
                                    &refresh_tx,
                                )
                                .await?
                                {
                                    let ttl = paired::PRIVATE_TTL.saturating_sub(at.elapsed());
                                    route.address = Some(next);
                                    private_hint = Some((next, route.sequence, at));
                                    route.expires =
                                        Some(wall_ms()?.saturating_add(ttl.as_millis() as u64));
                                    eprintln!("ASAS probe refreshed");
                                } else {
                                    // No usable private tuple. Leave the authenticated
                                    // carrier in charge and wait for the next repair pulse.
                                    egress.unavailable();
                                }
                                continue;
                            }
                            if let Ok(record) = pending.take().unwrap_or_else(lookup).await {
                                route.refresh(&record)?;
                            }
                            if route.address.is_none() {
                                schedule.absent();
                                continue;
                            }
                            schedule.reset();
                            refresh_at = Instant::now() + pulse;
                        }
                        let Some(addr) = route.address else { continue };
                        changed.store(false, std::sync::atomic::Ordering::Release);
                        flight.private_path = route.paired_lane
                            && private_hint.is_some_and(|(peer, _, _)| peer == addr);
                        let result = {
                            let early_refresh = paired::PrivateProbe::from_flight(
                                &flight,
                                addr,
                                route.sequence,
                                route.expires,
                                private_hint,
                            );
                            let mut no_retry = None;
                            let attempt = ClientOwnerV1::probe_native_transport(
                                cfg,
                                key.clone(),
                                addr,
                                pulse,
                                Some(&mut flight),
                                false,
                                &mut no_retry,
                            );
                            tokio::pin!(attempt);
                            if let Some(lease) = early_refresh {
                                match lease.run(&refresh_tx, &mut attempt).await {
                                    Ok((client, renewed)) => {
                                        if let Some(until) = renewed {
                                            route.expires = Some(until);
                                            // The same socket already received its fresh
                                            // observation. Don't start a second exchange.
                                            private_hint = None;
                                            eprintln!("ASAS probe refreshed");
                                        }
                                        Ok(client)
                                    }
                                    Err(error) => Err(error),
                                }
                            } else if !route.paired_lane
                                && (pending.is_some() || Instant::now() >= refresh_at)
                            {
                                let read = pending.get_or_insert_with(lookup);
                                tokio::select! {
                                    result = &mut attempt => result,
                                    record = read => {
                                        pending = None;
                                        refresh_at = schedule.next_refresh();
                                        if let Ok(record) = record {
                                            let private_only = !route.published_native
                                                && private_hint.is_some_and(|(a, seq, _)| a == addr && seq == route.sequence);
                                            let original_expiry = route.expires;
                                            let updated = route.refresh(&record)?;
                                            if updated && private_only && route.address.is_none() {
                                                // A carrier-only renewal is not a withdrawal
                                                // of an independently negotiated private tuple.
                                                // Do not extend that tuple's lifetime.
                                                route.address = Some(addr);
                                                route.expires = original_expiry;
                                                if let Some((_, seq, _)) = &mut private_hint {
                                                    *seq = route.sequence;
                                                }
                                            }
                                            if updated && route.address != Some(addr) {
                                                private_retry = false;
                                                // Let a challenged flight finish. Do not log in
                                                // to a superseded address or mask rejection.
                                                changed.store(true, std::sync::atomic::Ordering::Release);
                                                match attempt.await {
                                                    Err(e) if !e.is::<NativePathUnavailable>() => return Err(e),
                                                    _ => {}
                                                }
                                                schedule.reset();
                                                immediate = route.address.is_some();
                                                continue;
                                            }
                                        }
                                        attempt.await
                                    }
                                }
                            } else {
                                attempt.await
                            }
                        };
                        match result {
                            Err(e) if e.is::<NativePathUnavailable>() => {
                                // One alternate on silence only, never after an
                                // authentication failure, expiry or withdrawal.
                                if let Some(other) = alternate.take().filter(|_| {
                                    route.paired_lane && !route.published_native && flight.can_rebind()
                                }) {
                                    // The new probe has no right to the old socket's
                                    // NAT mapping, lease or partial handshake.
                                    flight.ipv4 = None;
                                    flight.handoff = None;
                                    private_hint = None;
                                    private_retry = false;
                                    route.expires = None;
                                    route.address = Some(other);
                                    eprintln!("ASAS probe alternate dial hint");
                                    immediate = true;
                                    continue;
                                }
                                if flight.can_rebind()
                                    && private_hint.is_some_and(|(peer, _, _)| peer == addr)
                                {
                                    egress.unavailable();
                                }
                                if std::mem::take(&mut private_retry) && flight.can_rebind() {
                                    // Both eligible failures end the previous flight.
                                    // Its delayed challenges must not enter the new
                                    // transcript. Bind before dropping the old socket,
                                    // then measure and dial on that same fresh socket.
                                    if flight.ipv4.is_some() {
                                        schedule.pace_rebind().await;
                                        if let Some((next, at)) = paired::renew_private(
                                            &mut flight,
                                            cfg.bind_address,
                                            |addr| egress.bind(addr),
                                            &refresh_tx,
                                        )
                                        .await?
                                        {
                                            let left =
                                                paired::PRIVATE_TTL.saturating_sub(at.elapsed());
                                            route.address = Some(next);
                                            private_hint = Some((next, route.sequence, at));
                                            route.expires = Some(
                                                wall_ms()?.saturating_add(left.as_millis() as u64),
                                            );
                                            refresh_at = Instant::now() + pulse;
                                            immediate = true;
                                            eprintln!("ASAS probe refreshed");
                                            continue;
                                        }
                                        egress.unavailable();
                                        route.address = None;
                                        private_hint = None;
                                    }
                                }
                                if route.paired_lane && flight.can_rebind() {
                                    // An exhausted private flight must not spend the
                                    // remaining lease redialling its stale transcript.
                                    route.address = None;
                                    immediate = true;
                                    continue;
                                }
                                if route.expires.is_none() {
                                    // A silent local hint cannot pin a carrier-only session.
                                    route.address = None;
                                }
                                schedule.unavailable();
                                continue;
                            }
                            Err(_) => {
                                if route.paired_lane {
                                    break;
                                }
                                // Retire this flight completely. Never retry a rejected
                                // handshake on a timer, or treat a wake as authority.
                                // A newer signed route can start a separate handshake.
                                eprintln!("ASAS probe retired");
                                flight.ipv4 = None;
                                flight.handoff = None;
                                private_hint = None;
                                private_retry = false;
                                route.address = None;
                                loop {
                                    // A signed update can already be in flight. Do not
                                    // discard it or require another change to read it.
                                    let read = match pending.take() {
                                        Some(read) => read,
                                        None => {
                                            if wake.changed().await.is_err() {
                                                return Err(anyhow::Error::new(
                                                    NativePathUnavailable,
                                                ));
                                            }
                                            lookup()
                                        }
                                    };
                                    if let Ok(record) = read.await {
                                        if route.refresh(&record)?
                                            && replacement_after_retirement(addr, route.address)
                                        {
                                            break;
                                        }
                                        route.address = None;
                                    }
                                }
                                refresh_at = Instant::now() + pulse;
                                immediate = true;
                                continue;
                            }
                            Ok(mut direct) => {
                                repair.authenticated();
                                if !route.current()? {
                                    continue;
                                }
                                let lease = paired::CandidateLease::new(
                                    &mut direct.link,
                                    route.paired_lane,
                                    addr,
                                    route.sequence,
                                    route.expires,
                                    private_hint.take(),
                                );
                                let admitted = lease
                                    .authorize(&refresh_tx, async {
                                        direct
                                            .subscribe_native(
                                                cfg,
                                                uca,
                                                key,
                                                handoff_login,
                                                source.as_ref(),
                                            )
                                            .await?
                                            .context("missing native subscription")
                                    })
                                    .await?;
                                let Some((health, expires)) = admitted else {
                                    // The old login and challenge die with this link.
                                    // Only a new live carrier event and a new mapping
                                    // can start an independent handshake.
                                    drop(direct);
                                    route.address = None;
                                    immediate = true;
                                    continue;
                                };
                                route.expires = expires;
                                ensure!(
                                    direct
                                        .login
                                        .as_ref()
                                        .is_some_and(|new| same_authenticated_binding(login, new)),
                                    ClientFailureStage::CompletionBinding
                                );
                                ensure!(
                                    health.get("ucaLogin") == direct.login.as_ref()
                                        && health["nativeIdlePulse"] == 1,
                                    "native login binding changed"
                                );
                                if health["nativeReversePulse"] == 1 {
                                    direct.application.authenticated_peer()?.enable_idle_pulse();
                                }
                                direct.pulse_timeout =
                                    Some(pulse_deadline(health["nativeIdlePulseMs"].as_u64()));
                                ensure!(
                                    health["remoteRouteReady"] == true
                                        && health["changeStream"] == 1
                                        && direct.pulse_timeout.is_some(),
                                    "native subscription not confirmed"
                                );
                                if !route.current()? {
                                    continue;
                                }
                                if health["nativeReversePulse"] == 1 {
                                    // A slow initial flight or a return after loss must
                                    // sustain consecutive rounds, not just a single ACK.
                                    let impaired = returning || started.elapsed() >= pulse * 2;
                                    let qualified =
                                        direct.qualify_native(Some(route), impaired).await;
                                    if !matches!(qualified, Ok(true)) {
                                        eprintln!(
                                            "ASAS native candidate unconfirmed; retaining carrier"
                                        );
                                        drop(direct);
                                        if route.paired_lane && matches!(qualified, Ok(false)) {
                                            route.address = None;
                                            // Both the peer and the subscription were authenticated.
                                            // Count the elapsed probation as pacing. A rejection
                                            // never enters this branch.
                                            paired_wake = true;
                                            immediate = true;
                                            continue;
                                        }
                                        // Rearm only on an authenticated change. No timer
                                        // can retry a rejected session or a stale locator.
                                        route.address = None;
                                        private_hint = None;
                                        private_retry = false;
                                        wake.changed()
                                            .await
                                            .context("candidate subscription ended")?;
                                        paired_wake = route.paired_lane;
                                        immediate = true;
                                        continue;
                                    }
                                }
                                return Ok((
                                    direct,
                                    health["workerNodeId"].clone(),
                                    addr,
                                    route,
                                    wake,
                                    None,
                                ));
                            }
                        }
                    }
                }
            }
            std::future::pending().await
        };
        // A cached native win must still acquire the physical relay standby.
        // Launch it only after the desktop subscription proves the worker.
        let mut initial_spare = recovery
            .filter(|r| r.can_reopen_standby() && matches!(self.readiness, Readiness::Udp(_)))
            .map(|r| (r, wake.clone()));
        // The secondary connection owns an entire handshake and authenticated
        // packet lane. Keep it off the primary stream's Windows thread stack.
        let mut promote = Box::pin(probe(recovery, wake, None, self.on_link, self.continuation_source()));
        let mut subscribed_worker: Option<Value> = None;
        let mut probing = recovery.is_some() && initial_spare.is_none();
        let mut ready = None;
        // Y has already sent its authenticated return probe. Drive the first
        // flight before waiting for desktop IPC. Only the subscribed worker
        // check below may install this transport.
        if probing && can_overlap {
            if let std::task::Poll::Ready(result) = futures_util::poll!(&mut promote) {
                ready = Some(result);
            }
        }
        let mut frame = Vec::new();
        let mut peek = vec![0; 65536];
        let mut previous = None;
        let mut standby: Option<(Self, NativeRecovery<'_>, tokio::sync::watch::Receiver<()>)> =
            None;
        let mut replacing = None;
        let mut renew = None;
        let mut retry_at = None;
        let mut backoff = recovery::TransportBackoff::default();
        let mut spare_peek = vec![0; 65536];
        let mut watch = paired::SessionWatch::default();
        let mut trace = ActiveCarrierTrace::default();
        loop {
            if let (Readiness::Carrier(_), Some(path)) = (&self.readiness, &self.carrier_observer) {
                use novovm_network::iroh_transport::IrohSelectedPathV1;
                if let Some(kind) = trace.sample(Instant::now(), || match path.selected() {
                    Some(IrohSelectedPathV1::Direct { remote_address, .. })
                        if novovm_network::endpoint_observation::is_public_observed_endpoint_v2(remote_address) =>
                            if remote_address.is_ipv6() { "public-ipv6" } else { "public-ipv4" },
                    Some(IrohSelectedPathV1::Direct { .. }) => "nonpublic",
                    Some(IrohSelectedPathV1::Relay { .. }) => "relay",
                    None => "unknown",
                }) {
                    eprintln!("ASAS selected carrier path: {kind}");
                }
            }
            let mut bounded = (&mut input).take((IPC_LIMIT + 1 - frame.len()) as u64);
            let mut transport_error = None;
            let mut spare_error = None;
            if let Some((route, wake)) = renew.take_if(|_| {
                spare_repair_ready(
                    retry_at,
                    self.link.peer_last_authenticated(0),
                    self.pulse_timeout,
                    Instant::now(),
                )
            }) {
                retry_at = None;
                if let (Some(login), Some(worker)) = (self.login.clone(), subscribed_worker.clone())
                {
                    replacing = Some((
                        Box::pin(Self::replace_standby(route, login, worker)),
                        route,
                        wake,
                    ));
                }
            }
            let read = tokio::select! {
                result = async { replacing.as_mut().unwrap().0.as_mut().await }, if replacing.is_some() => {
                    let (_, route, wake) = replacing.take().unwrap();
                    match result {
                        Ok(Some(spare)) if matches!(self.readiness, Readiness::Udp(_)) && standby.is_none()
                            && spare.login.as_ref().zip(self.login.as_ref()).is_some_and(|(x,y)| same_authenticated_binding(x,y)) => {
                            standby = Some((spare, route, wake));
                            backoff.authenticated();
                            watch.changed_carrier();
                            watch.changed_path();
                            eprintln!("ASAS standby reauthenticated");
                        }
                        Ok(None) if matches!(self.readiness, Readiness::Udp(_)) && standby.is_none() => {
                            retry_at = Some(Instant::now() + backoff.transport_failed());
                            renew = Some((route, wake));
                            eprintln!("ASAS standby transport waiting for fresh native traffic");
                        }
                        _ => eprintln!("ASAS standby replacement failed"),
                    }
                    None
                }
                result = async {
                    standby.as_mut().unwrap().0.readiness.progress(&mut spare_peek).await
                }, if standby.is_some() => {
                    spare_error = result.err();
                    None
                }
                // A single IPC reader owns framing and monotonic IDs across the swap.
                // This branch cannot run while a request is in flight.
                upgraded = async {
                    if let Some(result) = ready.take() { result } else { (&mut promote).await }
                }, if probing && subscribed_worker.is_some() && matches!(self.readiness, Readiness::Carrier(_)) => {
                    probing = false;
                    let Ok((direct, worker, _, route, wake, continuation)) = upgraded else {
                        eprintln!("ASAS probe stopped");
                        eprintln!("ASAS native promotion failed; candidate discarded");
                        continue;
                    };
                    ensure!(Some(worker) == subscribed_worker, "ASAS worker changed during promotion");
                    let eligible = if let Some(session) = continuation {
                        direct.link.session_id(0) == Some(session)
                            && direct.application.authenticated_peer()?.session_id() == session
                    } else { route.current()? };
                    if !promotion_fresh(eligible, direct.pulse_timeout,
                        direct.link.peer_last_authenticated(0).map(|last| last.elapsed())) {
                        eprintln!("ASAS native promotion discarded stale candidate");
                        // A carrier request may have outlived the candidate. Keep
                        // the latest signed sequence and expiry across the retry.
                        // Move the same receiver back, preserving unseen changes without replay.
                        promote.set(probe(Some(route), wake, None, self.on_link, self.continuation_source()));
                        probing = true;
                        continue;
                    }
                    let Readiness::Udp(socket) = direct.readiness else { anyhow::bail!("expected native transport") };
                    let native = Self {
                        link: direct.link, application: direct.application, login: direct.login,
                        readiness: Readiness::Udp(socket), pulse_timeout: direct.pulse_timeout,
                        native_continuation: false, on_link: None, carrier_observer: None,
                    };
                    standby = Some((std::mem::replace(self, native), route, wake));
                    watch.changed_path();
                    if let Some(route) = recovery {
                        self.remember_authenticated_native(route.config, route.identity.public_key());
                    }
                    eprintln!("ASAS B transport promoted: native-udp");
                    // The same authorized worker remains subscribed. Only actual
                    // changes warrant a catalog read on the just-opened path.
                    let pending = standby.as_mut().unwrap().0.application.take_changes() & 3;
                    if pending != 0 {
                        output.write_all(format!("{{\"changed\":{pending}}}\n").as_bytes()).await?;
                        output.flush().await?;
                    }
                    continue;
                }
                Some((own, at, reply)) = refresh_rx.recv(), if probing && subscribed_worker.is_some()
                    && matches!(self.readiness, Readiness::Carrier(_)) => {
                    if reply.is_closed() || at.elapsed() >= paired::PRIVATE_TTL {
                        continue;
                    }
                    let exchange = self.request("capabilities", json!({
                        "subscribeChanges":1, "acceptEditsCapability":1,
                        "privateBinding":own.to_string(), "refreshPrivateBinding":1, "continuityOnly":1
                    }));
                    if let Some(caps) = paired::refresh_control(
                        exchange, &mut promote, &mut ready, &mut transport_error,
                    ).await? {
                        ensure!(caps["remoteRouteReady"] == true && caps["changeStream"] == 1
                            && subscribed_worker.as_ref() == Some(&caps["workerNodeId"]), "ASAS worker changed during refresh");
                        let _ = reply.send(caps["privateBinding"].as_str().and_then(|v| v.parse().ok()));
                        continue;
                    }
                    // Only a typed idle transport failure reaches recovery below.
                    // The mapping exchange is never replayed on the replacement.
                    None
                }
                read = bounded.read_until(b'\n', &mut frame) => Some(read?),
                result = self.readiness.progress(&mut peek) => { transport_error = result.err(); None },
                _ = tokio::time::sleep(Duration::from_millis(25)) => None,
            };
            let now = Instant::now();
            let wall = wall_ms()?;
            let mut standby_pulse = None;
            if let Some((spare, _, _)) = &mut standby {
                let status = if let Some(error) = spare_error {
                    Err(error)
                } else {
                    spare
                        .link
                        .poll(wall, now, 64)
                        .and_then(|_| spare.application.poll_subscribed(&mut spare.link, now))
                };
                if !matches!(status, Ok(None)) {
                    let (_, route, wake) = standby.take().unwrap();
                    if status.as_ref().is_err_and(standby_io_loss) {
                        renew = Some((route, wake));
                    }
                    eprintln!("ASAS standby unavailable");
                } else {
                    // Same subscription. Only the active transport delivers notices.
                    let notices = spare.application.take_changes();
                    // Evaluate only after polling the active socket below.
                    standby_pulse = Some((notices, spare.link.peer_last_authenticated(0)));
                }
            }
            if transport_error.is_none() {
                transport_error = self.link.poll(wall, now, 64).err();
            }
            let io_failed = transport_error.is_some();
            let mut failed_carrier = None;
            if matches!(self.readiness, Readiness::Carrier(_))
                && transport_error.as_ref().is_some_and(standby_io_loss)
            {
                // Only a typed transport failure on the idle subscription can
                // skip confirmation. Protocol and authorization errors are final.
                failed_carrier = transport_error.take();
            } else if let Some(error) = transport_error {
                eprintln!("ASAS transport poll failed");
                let classified = native_io_error(error);
                if standby.is_none() || !classified.is::<NativePathUnavailable>() {
                    return Err(classified);
                }
            } else {
                ensure!(
                    self.application
                        .poll_subscribed(&mut self.link, now)?
                        .is_none(),
                    "unexpected ASAS reply"
                );
            }
            let mut changes = self.application.take_changes();
            changes &= !novovm_network::native_application::REVERSE_PULSE_LOST;
            if matches!(self.readiness, Readiness::Carrier(_)) {
                // This loop owns the idle subscription. Never interrupt an IPC
                // request or retry it on another transport.
                if failed_carrier.is_some() || watch.carrier_expired(changes, &self.link, now) {
                    // Two missing notices are suspicion, not a service restart.
                    // Give the existing authenticated worker one control-only
                    // round trip. Never retry a user operation or trust a TCP ACK.
                    let pair = recovery.filter(|r| {
                        r.can_reopen_standby()
                            && subscribed_worker.is_some()
                            && self.login.is_some()
                    });
                    let peer = self.application.authenticated_peer()?.clone();
                    let selection = async {
                        let route = pair.context("unpaired carrier")?;
                        Self::prepare_standby(route, true).await
                    };
                    let check =
                        async {
                            if let Some(error) = failed_carrier {
                                return Err(error);
                            }
                            self.request("capabilities", json!({
                            "subscribeChanges":1, "acceptEditsCapability":1, "continuityOnly":1
                        })).await
                        };
                    let pumping = probing && ready.is_none() && subscribed_worker.is_some();
                    match paired::recover_idle(
                        pair.is_some(),
                        &peer,
                        check,
                        selection,
                        &mut promote,
                        &mut ready,
                        pumping,
                    )
                    .await?
                    {
                        Standby::Retained(caps) => {
                            ensure!(
                                caps["remoteRouteReady"] == true
                                    && caps["changeStream"] == 1
                                    && subscribed_worker.as_ref() == Some(&caps["workerNodeId"]),
                                "carrier confirmation changed worker"
                            );
                            changes |= self.application.take_changes()
                                & !novovm_network::native_application::REVERSE_PULSE_LOST;
                        }
                        Standby::Selected(fresh) => {
                            let mut route = pair.context("unpaired replacement")?;
                            let replacement = Self::admit_standby(
                                route,
                                fresh,
                                self.login.as_ref().context("missing carrier login")?,
                                subscribed_worker
                                    .as_ref()
                                    .context("missing carrier subscription")?,
                            )
                            .await?;
                            // Discard the old carrier's private binding, continuation
                            // and pending result. The IPC cursor and history stay put.
                            *self = replacement;
                            ready = None;
                            route.address = None;
                            route.expires = None;
                            route.published_native = false;
                            watch.changed_carrier();
                            watch.changed_path();
                            promote.set(probe(
                                Some(route),
                                signal_tx.subscribe(),
                                None,
                                self.on_link, self.continuation_source(),
                            ));
                            probing = true;
                            changes = 3;
                            trace = ActiveCarrierTrace::default();
                            eprintln!("ASAS B transport resumed: authenticated-carrier");
                        }
                    }
                }
                if probing
                    && subscribed_worker.is_some()
                    && changes & novovm_network::native_application::IDLE_PULSE != 0
                {
                    pulse_tx.send_replace(Instant::now());
                }
                changes &= !novovm_network::native_application::IDLE_PULSE;
            }
            if changes & crate::asas_route::LOCATOR_CHANGE != 0 {
                changes &= !crate::asas_route::LOCATOR_CHANGE;
                if probing
                    && subscribed_worker.is_some()
                    && matches!(self.readiness, Readiness::Carrier(_))
                {
                    signal_tx.send_replace(());
                }
            }
            if let Some(timeout) = self.pulse_timeout {
                use novovm_network::native_application::IDLE_PULSE;
                changes &= !IDLE_PULSE;
                let pulse = novovm_network::native_application::PULSE_INTERVAL;
                let decision = watch.native(
                    &mut self.application,
                    &mut self.link,
                    // A signed public route may have a verified pairing too.
                    // Only the private-binding probe needs paired_lane.
                    recovery.filter(|r| r.paired_lane || r.paired_key.is_some()).map(|r| r.identity),
                    timeout,
                    io_failed,
                    standby_pulse,
                    now,
                )?;
                if let paired::NativeDecision::AuthorizeReverse(last) = decision {
                    let route = recovery.context("missing reverse route")?;
                    self.pulse_timeout = None;
                    self.login = None;
                    let cfg = route.config;
                    let health = self
                        .login_with_mapping(
                            cfg,
                            cfg.uca.as_ref().context("missing UCA")?,
                            route.identity,
                            None,
                            None,
                            LoginPath::Native,
                        )
                        .await?
                        .context("missing reverse health")?;
                    ensure!(
                        expected
                            .as_ref()
                            .zip(self.login.as_ref())
                            .is_some_and(|(old, new)| same_authenticated_binding(old, new))
                            && health.get("ucaLogin") == self.login.as_ref()
                            && health["remoteRouteReady"] == true
                            && health["changeStream"] == 1
                            && subscribed_worker.as_ref() == Some(&health["workerNodeId"])
                            && health["nativeIdlePulse"] == 1
                            && health["nativeReversePulse"] == 1,
                        "reverse authentication mismatch"
                    );
                    self.application.authenticated_peer()?.enable_idle_pulse();
                    self.pulse_timeout = Some(pulse_deadline(health["nativeIdlePulseMs"].as_u64()));
                    self.remember_authenticated_native(cfg, route.identity.public_key());
                    eprintln!("ASAS B transport promoted: native-udp");
                    eprintln!("route-ms reverse-recovered={}", last.elapsed().as_millis());
                    output.write_all(b"{\"changed\":3}\n").await?;
                    output.flush().await?;
                    continue;
                }
                if let paired::NativeDecision::CheckStandby {
                    both: confirm_pair,
                    mutual: corroborated,
                } = decision
                {
                    if corroborated {
                        eprintln!("ASAS native mutual silence");
                    } else if !io_failed {
                        eprintln!("ASAS native idle deadline");
                    }
                    let (mut spare, route, wake) = standby.take().ok_or_else(|| {
                        no_native_standby(
                            subscribed_worker.is_some(),
                            read.is_some() || !frame.is_empty(),
                        )
                    })?;
                    ensure!(
                        spare
                            .login
                            .as_ref()
                            .zip(self.login.as_ref())
                            .is_some_and(|(a, b)| same_authenticated_binding(a, b)),
                        "standby identity mismatch"
                    );
                    // A server restart can invalidate both paths. Do not park the
                    // idle worker for a full business RPC on a dead standby.
                    // Keep draining the original authenticated socket during
                    // confirmation. A late valid pulse can disprove silence.
                    let paired_restart = confirm_pair && route.can_reopen_standby();
                    let checked =
                        {
                            let peer = spare.application.authenticated_peer()?.clone();
                            let confirmation = if confirm_pair {
                                recovery::Confirmation::Pulse(&peer)
                            } else {
                                recovery::Confirmation::Deadline(timeout)
                            };
                            let check = spare.request("capabilities", json!({
                            "subscribeChanges":1, "acceptEditsCapability":1, "continuityOnly":1
                        }));
                            let drain = async {
                                loop {
                                    let t = Instant::now();
                                    let _ = self.link.poll(wall_ms()?, t, 64)?;
                                    ensure!(
                                        self.application
                                            .poll_subscribed(&mut self.link, t)?
                                            .is_none(),
                                        "unexpected ASAS reply"
                                    );
                                    tokio::select! {
                                        result = self.readiness.progress(&mut peek) => { result?; }
                                        _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                                    }
                                }
                                #[allow(unreachable_code)]
                                Ok::<(), anyhow::Error>(())
                            };
                            recovery::confirm_or_select(
                                paired_restart,
                                (corroborated || confirm_pair) && !io_failed,
                                timeout,
                                confirmation,
                                check,
                                Self::prepare_standby(route, true),
                                drain,
                            )
                            .await?
                        };
                    match checked {
                        Standby::Retained(caps) => {
                            ensure!(
                                caps["remoteRouteReady"] == true
                                    && caps["changeStream"] == 1
                                    && subscribed_worker.as_ref() == Some(&caps["workerNodeId"]),
                                "standby worker mismatch"
                            );
                        }
                        Standby::Selected(fresh) => {
                            drop(spare);
                            spare = Self::admit_standby(
                                route,
                                fresh,
                                self.login.as_ref().context("missing native login")?,
                                subscribed_worker.as_ref().context("missing subscription")?,
                            )
                            .await?;
                            watch.changed_carrier();
                            eprintln!("ASAS standby reauthenticated");
                        }
                    }
                    if (corroborated || confirm_pair)
                        && !io_failed
                        && self
                            .link
                            .peer_last_authenticated(0)
                            .is_some_and(|t| t > now && t.elapsed() < pulse)
                    {
                        standby = Some((spare, route, wake));
                        watch.changed_path();
                        self.application
                            .authenticated_peer()?
                            .notify_change(changes & 3);
                        eprintln!("ASAS native pulse recovered during standby check");
                        continue;
                    }
                    let old = std::mem::replace(self, spare);
                    let worker = subscribed_worker.clone().context("missing subscription")?;
                    // The standby round trip above already drained the old socket
                    // on mutual silence. A late authenticated packet would have
                    // kept it active. Do not spend another full pulse deadline
                    // qualifying a tuple that both peers just confirmed silent.
                    let retry_existing = !io_failed && !corroborated && !confirm_pair;
                    promote.set(probe(
                        Some(route),
                        wake,
                        Some((old, retry_existing, worker)),
                        self.on_link, self.continuation_source(),
                    ));
                    probing = true;
                    changes |= 3;
                    trace = ActiveCarrierTrace::default();
                    eprintln!("ASAS B transport resumed: authenticated-carrier");
                }
            }
            if changes != 0 {
                output
                    .write_all(format!("{{\"changed\":{changes}}}\n").as_bytes())
                    .await?;
                output.flush().await?;
            }
            let Some(read) = read else {
                continue;
            };
            if read == 0 {
                ensure!(frame.is_empty(), "partial B IPC frame");
                return Ok(());
            }
            ensure!(
                frame.len() <= IPC_LIMIT && frame.last() == Some(&b'\n'),
                "B IPC frame bound"
            );
            let request: Request = serde_json::from_slice(&frame)?;
            ensure!(
                request.operation != "login_resume",
                "internal transport operation"
            );
            frame.clear();
            ensure!(
                request.id <= 9_007_199_254_740_991 && previous.is_none_or(|id| request.id > id),
                "B IPC identity order"
            );
            previous = Some(request.id);
            let initial = startup.health.take();
            if initial.is_some() {
                ensure!(
                    request.initial_health(),
                    "initial health frame changed; no replay"
                );
            }
            // Keep the probe progressing during a slow capabilities response.
            // Never duplicate the request or hand off an in-flight IPC operation.
            let overlap = probing
                && ready.is_none()
                && (subscribed_worker.is_some()
                    || (can_overlap && request.input["subscribeChanges"] == 1))
                && request.operation == "capabilities";
            let refresh = subscribed_worker.is_some()
                && standby.is_some()
                && self.pulse_timeout.is_some()
                && request.id != 0
                && request.catalog_read();
            let mut params = request.input;
            let offered = if request.operation == "capabilities" {
                if let Some(obj) = params.as_object_mut() {
                    obj.remove("privateBinding");
                }
                if params["subscribeChanges"] == 1 && subscribed_worker.is_none() {
                    binding
                        .take()
                        .filter(|(_, _, at, _)| at.elapsed() < paired::PRIVATE_TTL)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((_, addr, _, _)) = &offered {
                params["privateBinding"] = addr.to_string().into();
            }
            let response = if let Some(mut caps) = initial {
                ensure!(
                    caps.is_object()
                        && caps.get("ucaLogin") == self.login.as_ref()
                        && caps["remoteRouteReady"] == true
                        && caps["changeStream"] == 1
                        && caps["workerNodeId"].is_string(),
                    "initial capabilities mismatch"
                );
                caps["serverNodeId"] = self.link.peer_id(0)?.into();
                caps["localNodeId"] =
                    peer_id_from_mldsa65_public_key_v1(self.link.local_identity()).into();
                Ok(Some(caps))
            } else {
                let available = std::sync::atomic::AtomicBool::new(refresh);
                let original = self.request_on_link(
                    &request.operation,
                    params,
                    refresh.then_some(&available),
                );
                tokio::pin!(original);
                if let Some((spare, _, _)) = standby.as_mut() {
                    // Keep the standby pump advancing even during slow native
                    // requests. It never receives a copy of the IPC frame.
                    let drain = async {
                        loop {
                            let now = Instant::now();
                            let _ = spare.link.poll(wall_ms()?, now, 64)?;
                            ensure!(
                                spare
                                    .application
                                    .poll_subscribed(&mut spare.link, now)?
                                    .is_none(),
                                "unexpected standby reply"
                            );
                            tokio::select! {
                                result = spare.readiness.progress(&mut spare_peek) => result?,
                                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                            }
                        }
                        #[allow(unreachable_code)]
                        Ok::<(), anyhow::Error>(())
                    };
                    tokio::select! {
                        response = &mut original => response,
                        lost = drain => {
                            available.store(false, std::sync::atomic::Ordering::Relaxed);
                            let (_, route, wake) = standby.take().unwrap();
                            if lost.as_ref().is_err_and(standby_io_loss) {
                                renew = Some((route, wake));
                            }
                            eprintln!("ASAS standby unavailable during request");
                            original.await
                        }
                    }
                } else {
                    tokio::select! {
                        response = &mut original => response,
                        candidate = &mut promote, if overlap => {
                            ready = Some(candidate);
                            original.await
                        }
                    }
                }
            };
            let mut value = match response {
                Ok(Some(value)) => Ok(value),
                Err(error) => Err(error),
                Ok(None) => {
                    // The original read is retired. Request the standby's own
                    // current catalog, never forward an IPC frame or a task.
                    ensure!(refresh, "invalid catalog handover");
                    let (mut spare, route, wake) = standby.take().context("missing standby")?;
                    let worker = subscribed_worker.clone().context("missing subscription")?;
                    let expected = self.login.as_ref().context("missing native login")?;
                    let actual = spare.login.clone().context("missing standby login")?;
                    ensure!(
                        same_authenticated_binding(expected, &actual),
                        "standby identity mismatch"
                    );
                    let caps = tokio::time::timeout(
                        self.pulse_timeout.context("missing pulse deadline")?,
                        spare.request("capabilities", catalog_subscription()),
                    )
                    .await
                    .context("standby catalog timeout")??;
                    ensure!(
                        standby_matches(expected, &actual, &worker, &caps),
                        "standby catalog mismatch"
                    );
                    let old = std::mem::replace(self, spare);
                    // Retire the old application stream including any late
                    // answer. Only the socket may enter the existing probe.
                    promote.set(probe(
                        Some(route),
                        wake,
                        Some((old, false, worker)),
                        self.on_link, self.continuation_source(),
                    ));
                    probing = true;
                    watch.changed_path();
                    trace = ActiveCarrierTrace::default();
                    eprintln!("ASAS native idle deadline");
                    eprintln!("ASAS B transport resumed: authenticated-carrier");
                    output.write_all(b"{\"changed\":3}\n").await?;
                    Ok(caps)
                }
            };
            if request.operation == "capabilities" {
                if let Ok(caps) = &mut value {
                    let remote = caps
                        .as_object_mut()
                        .and_then(|v| v.remove("privateBinding"))
                        .and_then(|v| v.as_str()?.parse::<SocketAddr>().ok());
                    if let (Some((socket, own, at, handoff)), Some(addr)) = (offered, remote) {
                        if addr.is_ipv4()
                            && addr.ip() != own.ip()
                            && addr.port() >= 1024
                            && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(
                                addr,
                            )
                        {
                            if let Ok(mut slot) = private.lock() {
                                *slot = Some((socket, addr, at, handoff));
                            }
                        }
                    }
                    if caps["changeStream"] == 1 && caps["workerNodeId"].is_string() {
                        subscribed_worker = Some(caps["workerNodeId"].clone());
                        if let Some(start) = initial_spare.take() {
                            renew = Some(start);
                        }
                    }
                }
            }
            let failed = value.is_err();
            let value = match value {
                Ok(result) => json!({"id":request.id,"result":result}),
                // Preserve the typed stage on process exit. A generic IPC
                // failure here would win the race with automatic revalidation.
                Err(e) if e.is::<crate::asas_sync::AuthoritySyncing>() => return Err(e),
                Err(_) => {
                    json!({"id":request.id,"error":"ASAS request failed; inspect original task; no replay"})
                }
            };
            let mut bytes = serde_json::to_vec(&value)?;
            ensure!(bytes.len() < IPC_LIMIT, "B IPC response bound");
            bytes.push(b'\n');
            output.write_all(&bytes).await?;
            output.flush().await?;
            ensure!(!failed, "B connection requires explicit recovery");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_network::native_application::recovery::CACHED_OFFER_WINDOW;

    #[tokio::test]
    async fn elapsed_offer_during_carrier_setup_refreshes_before_only_login() -> Result<()> {
        use std::cell::Cell;
        let lookups = Cell::new(0);
        let logins = Cell::new(0);
        serve_with_selection_refresh(|| async {
            let expiry = if lookups.get() == 0 { 100 } else { 200 };
            lookups.set(lookups.get() + 1);
            selection_live(99, expiry)?;
            let _carrier = paired::select_paths(async { Ok(None::<()>) }, async { Ok(()) }).await?;
            selection_live(100, expiry)?;
            logins.set(logins.get() + 1);
            Ok(())
        })
        .await?;
        assert_eq!((lookups.get(), logins.get()), (2, 1));
        Ok(())
    }

    #[tokio::test]
    async fn stale_selection_is_bounded_and_rejections_and_login_never_replay() {
        let mut calls = 0;
        let expired = serve_with_selection_refresh(|| {
            calls += 1;
            std::future::ready(selection_live(101, 100))
        })
        .await
        .unwrap_err();
        assert_eq!(calls, 2);
        assert_eq!(public_failure_stage(&expired), "discovery");
        for failure in [
            ClientFailureStage::Discovery,
            ClientFailureStage::Transport,
            ClientFailureStage::LoginBegin,
            ClientFailureStage::Stdio,
        ] {
            let mut failure = Some(failure);
            calls = 0;
            let result = serve_with_selection_refresh(|| {
                calls += 1;
                std::future::ready(Err(
                    anyhow::Error::new(paired::RejectedInvitation).context(failure.take().unwrap())
                ))
            })
            .await;
            assert!(result.unwrap_err().is::<paired::RejectedInvitation>());
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn cached_egress_needs_the_exact_authenticated_tuple_and_opt_in() -> Result<()> {
        let path = std::env::temp_dir().join(format!("asas-egress-{}.addr", rand::random::<u64>()));
        let other = path.with_file_name("another-peer.addr");
        let peer = SocketAddr::from(([8, 8, 8, 8], 45001));
        let local = std::net::Ipv4Addr::new(192, 168, 44, 10);
        let any = SocketAddr::from(([0; 4], 0));
        let auto = PrivateEgress::new(true, true, any, None);
        let saved = egress_hint_key(&path, peer, 45678, local);
        assert_eq!(cached_egress_hint(&path, peer, 45678, &auto), None);
        let companion = path.with_extension("egress");
        save_hint(companion.clone(), &saved);
        assert_eq!(cached_egress_hint(&path, peer, 45678, &auto), Some(saved));
        assert_ne!(saved, egress_hint_key(&other, peer, 45678, local));
        assert_ne!(saved, egress_hint_key(&path, peer, 45679, local));
        assert_ne!(saved, egress_hint_key(&path, peer, 45678, [192, 168, 44, 11].into()));
        assert_ne!(saved, egress_hint_key(&path, SocketAddr::new(peer.ip(), 45002), 45678, local));
        for disabled in [
            PrivateEgress::new(false, true, any, None),
            PrivateEgress::new(true, false, any, None),
            PrivateEgress::new(true, true, any, Some(peer)),
            PrivateEgress::new(true, true, SocketAddr::new(local.into(), 0), None),
        ] {
            assert_eq!(cached_egress_hint(&path, peer, 45678, &disabled), None);
        }
        assert_eq!(cached_egress_hint(&path, SocketAddr::new(local.into(), 45001), 45678, &auto), None);
        assert_eq!(cached_egress_hint(&path, peer, 80, &auto), None);
        for size in [0, 31, 33] {
            save_hint(companion.clone(), &vec![1; size]);
            assert_eq!(cached_egress_hint(&path, peer, 45678, &auto), None);
        }
        std::fs::remove_file(companion)?;
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn system_route_classification_is_limited_to_public_automatic_recovery() {
        let any = SocketAddr::from(([0; 4], 0));
        let local = SocketAddr::from(([192, 168, 7, 9], 4000));
        let mut policy = PrivateEgress::new(true, true, any, None);
        for peer in [None, Some(local), Some("[::1]:4000".parse().unwrap())] {
            policy.after_carrier(peer);
            assert!(policy.destination.is_none());
            assert!(policy.physical_turn().is_none());
        }
        let public = SocketAddr::from(([8, 8, 8, 8], 4000));
        // Route lookup only. No packet is sent.
        for mut disabled in [
            PrivateEgress::new(false, true, any, None),
            PrivateEgress::new(true, false, any, None),
            PrivateEgress::new(true, true, any, Some(public)),
            PrivateEgress::new(true, true, local, None),
        ] {
            disabled.after_carrier(Some(public));
            assert!(disabled.destination.is_none());
            assert!(disabled.physical_turn().is_none());
        }
    }

    #[test]
    fn recovery_egress_rotates_adapters_not_addresses_and_defers_system_nic() {
        let a = std::net::Ipv4Addr::new(192, 168, 7, 8);
        let b = std::net::Ipv4Addr::new(192, 168, 7, 9);
        let c = std::net::Ipv4Addr::new(192, 168, 8, 8);
        let mut nics = [(2, 4, c, 24), (1, 3, b, 24), (1, 3, a, 24)];
        order_egress(&mut nics, None, Some(3), Some(0));
        assert_eq!(nics[0].1, 4);
        order_egress(&mut nics, None, Some(3), Some(1));
        assert_eq!(nics[0].1, 3);
        for (turn, index) in [(0, 3), (1, 4), (2, 3)] {
            order_egress(&mut nics, None, Some(7), Some(turn));
            assert_eq!(nics[0].1, index);
        }
        order_egress(&mut nics, Some(b), Some(4), None);
        assert_eq!(nics[0].2, b);
        order_egress(&mut [], None, None, Some(usize::MAX));
    }

    #[test]
    fn private_egress_requires_local_opt_in_pair_and_automatic_route() {
        let any = SocketAddr::from(([0; 4], 0));
        let fixed = SocketAddr::from(([127, 0, 0, 1], 0));
        let peer = SocketAddr::from(([192, 0, 2, 17], 3456));
        for mut policy in [
            PrivateEgress::new(false, true, any, None),
            PrivateEgress::new(true, false, any, None),
            PrivateEgress::new(true, true, fixed, None),
            PrivateEgress::new(true, true, SocketAddr::from(([0; 4], 1267)), None),
            PrivateEgress::new(true, true, any, Some(peer)),
        ] {
            policy.unavailable();
            assert_eq!(policy.physical_turn(), None);
        }
    }

    #[test]
    fn private_egress_rotates_after_loss_and_survives_absent_hardware() {
        let any = SocketAddr::from(([0; 4], 0));
        let mut policy = PrivateEgress::new(true, true, any, None);
        assert_eq!(policy.physical_turn(), None);
        policy.unavailable();
        let local = SocketAddr::from(([127, 0, 0, 1], 0));
        let pinned = policy
            .bind_with(local, |_| panic!("explicit address"))
            .unwrap();
        assert_eq!(pinned.local_addr().unwrap().ip(), local.ip());
        let fallback = policy
            .bind_with(any, |turn| {
                assert_eq!(turn, 0);
                Err(std::io::ErrorKind::AddrNotAvailable.into())
            })
            .unwrap();
        assert_ne!(fallback.local_addr().unwrap().port(), 0);
        policy.unavailable();
        assert_eq!(policy.physical_turn(), None);
        policy.unavailable();
        let socket = policy
            .bind_with(any, |turn| {
                assert_eq!(turn, 1);
                Ok(pinned)
            })
            .unwrap();
        assert_eq!(socket.local_addr().unwrap().ip(), local.ip());
    }

    #[test]
    fn catalog_handover_accepts_only_the_exact_desktop_read() {
        let mut frame = Request {
            id: 7,
            operation: "capabilities".into(),
            input: json!({"acceptEditsCapability":1, "subscribeChanges":1}),
        };
        assert!(frame.catalog_read());
        assert!(!frame.initial_health());
        for name in [
            "submit", "claude_input", "cancel", "result", "events", "login_resume",
            "login_begin", "login_complete", "network_attach",
        ] {
            frame.operation = name.into();
            assert!(!frame.catalog_read());
        }
        frame.operation = "capabilities".into();
        for extra in ["claudeSelection", "privateBinding", "continuityOnly", "taskId"] {
            frame.input = catalog_subscription();
            frame.input[extra] = json!(1);
            assert!(!frame.catalog_read());
        }
        frame.input = json!({"subscribeChanges":1});
        assert!(!frame.catalog_read());
    }

    #[test]
    fn refresh_waits_for_a_full_silent_period_since_request_or_peer_progress() {
        let begin = Instant::now();
        let interval = novovm_network::native_application::PULSE_INTERVAL;
        let deadline = pulse_deadline(Some(interval.as_millis() as u64));
        let started = begin + deadline;
        let limit = started + deadline;
        let late = started + interval;
        for peer in [None, Some(begin), Some(started)] {
            assert!(!catalog_path_silent(started, peer, limit - interval, deadline));
            assert!(catalog_path_silent(started, peer, limit, deadline));
        }
        assert!(!catalog_path_silent(started, Some(late), limit, deadline));
        assert!(catalog_path_silent(started, Some(late), late + deadline, deadline));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires two local hardware IPv4 interfaces with gateways"]
    fn physical_udp_selects_destination_interface() -> std::io::Result<()> {
        let first = std::env::var("ASAS_TEST_WIRED_V4")
            .unwrap()
            .parse::<std::net::Ipv4Addr>()
            .unwrap();
        let second = std::env::var("ASAS_TEST_HOTSPOT_V4")
            .unwrap()
            .parse::<std::net::Ipv4Addr>()
            .unwrap();
        assert_ne!(first, second);
        for ip in [first, second, first] {
            let receiver = UdpSocket::bind((ip, 0))?;
            receiver.set_read_timeout(Some(Duration::from_millis(500)))?;
            let dst = receiver.local_addr()?;
            let sender = bind_physical_ipv4_for(Some(dst), |src| UdpSocket::bind((src, 0)))?;
            assert_eq!(sender.local_addr()?.ip(), ip);
            sender.send_to(b"route", dst)?;
            let mut buf = [0; 8];
            let (len, from) = receiver.recv_from(&mut buf)?;
            assert_eq!(from, sender.local_addr()?);
            assert_eq!(&buf[..len], b"route");
        }
        Ok(())
    }

    #[test]
    fn relay_health_skips_a_round_trip_only_for_a_completed_binding_and_queued_read() {
        let report = BindingReport::new();
        assert_eq!(carrier_health_offer(true, None), (None, false));
        assert_eq!(carrier_health_offer(true, Some(&report)), (None, false));
        report.set(None).unwrap();
        assert_eq!(carrier_health_offer(false, Some(&report)), (None, false));
        assert_eq!(carrier_health_offer(true, Some(&report)), (None, true));

        let addr: SocketAddr = "192.0.2.7:5000".parse().unwrap();
        let fresh = BindingReport::from(Some((addr, Instant::now())));
        assert_eq!(carrier_health_offer(true, Some(&fresh)), (Some(addr), true));
        assert_eq!(
            carrier_health_offer(false, Some(&fresh)),
            (Some(addr), false)
        );
        let old = BindingReport::from(Some((addr, Instant::now() - paired::PRIVATE_TTL)));
        assert_eq!(carrier_health_offer(true, Some(&old)), (None, true));
    }

    #[test]
    fn native_expiry_skips_drain_only_on_an_idle_subscription() {
        for (subscribed, pending) in [(false, false), (false, true), (true, true), (true, false)] {
            let error = no_native_standby(subscribed, pending).context(ClientFailureStage::Stdio);
            assert_eq!(error.is::<IdleCarrierLost>(), subscribed && !pending);
            assert!(!error.is::<NativePathUnavailable>());
            assert!(error.is::<ClientFailureStage>());
            assert_eq!(
                error.root_cause().to_string(),
                "native unavailable; no replay"
            );
        }
    }

    #[tokio::test]
    async fn only_pre_admission_transport_loss_can_rearm_a_spare() -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        assert_eq!(
            prepare_replacement(deadline, async { Ok(123) }).await?,
            Some(123)
        );
        let timeout =
            prepare_replacement::<()>(tokio::time::Instant::now(), std::future::pending()).await?;
        assert!(timeout.is_none());
        for err in [
            anyhow::anyhow!("denied"),
            anyhow::Error::new(paired::RejectedInvitation),
        ] {
            assert!(prepare_replacement::<()>(deadline, async { Err(err) })
                .await
                .is_err());
        }
        let at = Instant::now();
        let later = at + Duration::from_secs(1);
        let ttl = Duration::from_secs(3);
        assert!(spare_repair_ready(None, None, None, at));
        assert!(!spare_repair_ready(Some(later), Some(at), Some(ttl), later));
        assert!(!spare_repair_ready(Some(at), None, Some(ttl), later));
        assert!(!spare_repair_ready(Some(at), Some(at), Some(ttl), at + ttl));
        assert!(!spare_repair_ready(Some(at), Some(later), None, later));
        assert!(spare_repair_ready(Some(at), Some(later), Some(ttl), later));
        Ok(())
    }

    #[test]
    fn native_handoff_requires_live_binding_without_catalog_retransmission() -> Result<()> {
        use novovm_network::native_application::native_handoff_receipt;
        let login = json!({"status":"authenticated","device":"one"});
        let mut caps = json!({"ucaLogin":login,"changeStream":1,"workerNodeId":"worker",
            "nativeIdlePulse":1,"nativeReversePulse":1,"nativeIdlePulseMs":1500,
            "remoteRouteReady":true,"engines":{"catalog":"private"}});
        let ack = native_handoff_receipt(&login, caps.clone())?;
        assert!(ack.get("engines").is_none());
        assert_eq!(ack["nativeReversePulse"], 1);
        assert_eq!(ack["ucaLogin"], login);
        caps["ucaLogin"]["device"] = "other".into();
        assert!(native_handoff_receipt(&login, caps).is_err());
        Ok(())
    }
    #[test]
    fn relay_confirmation_preserves_authority_and_discards_catalog() -> Result<()> {
        use novovm_network::native_application::carrier_continuity_receipt;
        let mut caps = json!({"workerNodeId":"node","remoteRouteReady":true,"changeStream":1,
            "nativeIdlePulse":1,"privateBinding":"test","engines":{"catalog":"ignored"},
            "ucaLogin":{"status":"authenticated","device":[1,2,3],"revision":"1"}});
        let reply = carrier_continuity_receipt(caps.clone())?;
        assert_eq!(reply["ucaLogin"], caps["ucaLogin"]);
        assert_eq!(reply["privateBinding"], caps["privateBinding"]);
        assert_eq!(reply["workerNodeId"], caps["workerNodeId"]);
        assert!(reply.get("engines").is_none());
        for field in [
            "workerNodeId",
            "remoteRouteReady",
            "changeStream",
            "nativeIdlePulse",
        ] {
            let mut invalid = caps.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(carrier_continuity_receipt(invalid).is_err());
        }
        caps["ucaLogin"]["status"] = "login_required".into();
        assert!(carrier_continuity_receipt(caps).is_err());
        Ok(())
    }
    #[test]
    fn compact_challenge_preserves_every_signed_field() -> Result<()> {
        use novovm_network::native_application::{compact_login_challenge, decode_login_challenge};
        let challenge: novovm_protocol::asas_login::LoginChallengeV1 = serde_json::from_value(
            json!({
                "version":1,"selector":{"chain_id":1,"genesis":vec![211;32],"identity":"test.device",
                "application":novovm_protocol::asas_login::application_id(),"service":vec![222;32],
                "device":vec![243;32]},"revision":1,"session":vec![190;16],"nonce":vec![144;32],
                "expires_at_ms":123456789
            }),
        )?;
        let old = serde_json::to_value(&challenge)?;
        let mut wire = compact_login_challenge(old.clone())?;
        // V1 servers return an ordinary challenge when asked about V2.
        // Nobody may treat that response as a negotiated subscription.
        assert_eq!(
            startup_challenge(old.clone(), true)?,
            (challenge.clone(), false)
        );
        assert!(startup_challenge(old.clone(), false).is_err());
        assert_eq!(
            startup_challenge(wire.clone(), true)?,
            (challenge.clone(), false)
        );
        let mut offered = wire.clone();
        offered["nativeCatalog"] = NATIVE_CATALOG_V2.into();
        assert_eq!(
            startup_challenge(offered.clone(), true)?,
            (challenge.clone(), true)
        );
        assert!(startup_challenge(offered.clone(), false).is_err());
        offered["nativeCatalog"] = 3.into();
        assert!(startup_challenge(offered, true).is_err());
        let mut mixed = old.clone();
        mixed["nativeCatalog"] = NATIVE_CATALOG_V2.into();
        assert!(startup_challenge(mixed, true).is_err());
        assert!(serde_json::to_vec(&wire)?.len() < serde_json::to_vec(&old)?.len());
        let decoded = decode_login_challenge(wire.clone())?;
        assert_eq!(decoded, challenge);
        assert_eq!(
            decoded.signing_bytes().unwrap(),
            challenge.signing_bytes().unwrap()
        );
        wire["nonce"] = "AA==".into();
        assert!(decode_login_challenge(wire).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn only_the_complete_first_desktop_health_frame_can_join_login() {
        let frame = b"{\"id\":0,\"operation\":\"capabilities\",\"input\":{\"acceptEditsCapability\":1,\"subscribeChanges\":1}}\n";
        let mut reader = BufReader::new(&frame[..]);
        assert!(queued_health(reader.fill_buf().await.unwrap()));
        let mut delivered = Vec::new();
        reader.read_until(b'\n', &mut delivered).await.unwrap();
        assert_eq!(delivered.as_slice(), &frame[..]);
        assert!(!queued_health(reader.fill_buf().await.unwrap()));
        assert!(!queued_health(&frame[..frame.len() - 1]));
        let text = std::str::from_utf8(frame).unwrap();
        for other in [
            text.replace(":0,", ":1,"),
            text.replace("capabilities", "submit"),
            text.replace("acceptEditsCapability", "privateBinding"),
            text.replace("\"input\":{", "\"input\":{\"claudeSelection\":{},"),
            text.replace("\"id\":0", "\"id\":0,\"peerId\":\"x\""),
        ] {
            assert!(!queued_health(format!("{other}{text}").as_bytes()));
        }
    }

    #[test]
    fn paired_lan_bootstrap_and_return_do_not_need_a_public_mapping() {
        let last = SocketAddr::from(([192,168,8,7],5000));
        let moved = SocketAddr::from(([192,168,8,8],5001));
        let auto = SocketAddr::from(([0;4],0));
        let pick = |paired, bind, fixed, hint, old| local_recovery_target(
            paired, bind, fixed, hint, old, |_| true,
        );
        assert_eq!(pick(true,auto,None,Some(moved),None),Some(moved));
        assert_eq!(pick(true,auto,None,None,Some(last)),Some(last));
        assert_eq!(pick(true,auto,None,Some(moved),Some(last)),Some(moved));
        assert_eq!(pick(true,auto,Some(last),Some(moved),None),None);
        assert_eq!(pick(false,auto,None,Some(moved),Some(last)),None);
        assert_eq!(pick(true,last,None,Some(moved),Some(last)),None);
        assert_eq!(local_recovery_target(true,auto,None,None,Some(last), |_| false),None);
    }

    #[test]
    fn private_recovery_never_retries_a_rejection_or_unchanged_retired_route() {
        assert!(clean_challenge_timeout(true, true, false));
        assert!(!clean_challenge_timeout(true, true, true));
        assert!(!clean_challenge_timeout(false, true, false));
        assert!(!clean_challenge_timeout(true, false, false));
        let addr = SocketAddr::from(([192, 0, 2, 7], 3000));
        assert!(!replacement_after_retirement(addr, None));
        assert!(!replacement_after_retirement(addr, Some(addr)));
        assert!(replacement_after_retirement(
            addr,
            Some(SocketAddr::new(addr.ip(), 3001))
        ));
    }
    #[tokio::test]
    async fn locator_wake_coalesces_and_preserves_legacy_timer() {
        let (signal_tx, mut wake) = tokio::sync::watch::channel(());
        let delay = tokio::time::sleep(Duration::from_secs(30));
        tokio::pin!(delay);
        let signal = async {
            tokio::task::yield_now().await;
            signal_tx.send_replace(());
            signal_tx.send_replace(());
        };
        let (early, _) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(locator_woke(&mut wake, delay.as_mut()), signal)
        })
        .await
        .unwrap();
        assert!(early);
        let legacy = tokio::time::sleep(Duration::from_millis(10));
        tokio::pin!(legacy);
        assert!(!locator_woke(&mut wake, legacy.as_mut()).await);
    }

    #[tokio::test]
    async fn locator_wake_survives_a_stale_in_flight_lookup() {
        for hint_first in [false, true] {
            let (signal_tx, mut wake) = tokio::sync::watch::channel(());
            let (reply, old_lookup) = tokio::sync::oneshot::channel::<()>();
            let delay = tokio::time::sleep(Duration::from_secs(30));
            tokio::pin!(delay);
            let reader = async {
                old_lookup.await.unwrap();
                locator_woke(&mut wake, delay.as_mut()).await
            };
            let publisher = async {
                if hint_first {
                    signal_tx.send_replace(());
                }
                reply.send(()).unwrap();
                tokio::task::yield_now().await;
                if !hint_first {
                    signal_tx.send_replace(());
                }
            };
            let (early, _) = tokio::time::timeout(Duration::from_secs(1), async {
                tokio::join!(reader, publisher)
            })
            .await
            .unwrap();
            assert!(early);
        }
    }

    #[tokio::test]
    async fn locator_wake_moves_unseen_change_across_stale_candidate_retry() {
        let (tx, rx) = tokio::sync::watch::channel(());
        let candidate = async move { rx }.await;
        tx.send_replace(());
        tx.send_replace(());
        let mut retry = candidate;
        let delay = tokio::time::sleep(Duration::from_secs(30));
        tokio::pin!(delay);
        assert!(tokio::time::timeout(
            Duration::from_secs(1),
            locator_woke(&mut retry, delay.as_mut())
        )
        .await
        .unwrap());
        assert!(!retry.has_changed().unwrap());
    }

    #[test]
    fn promotion_requires_live_route_and_fresh_authenticated_pulse() {
        let pulse = novovm_network::native_application::PULSE_INTERVAL;
        let fresh = Some(pulse / 2);
        assert!(promotion_fresh(true, Some(pulse), fresh));
        assert!(!promotion_fresh(false, Some(pulse), fresh));
        assert!(!promotion_fresh(true, None, fresh));
        assert!(!promotion_fresh(true, Some(pulse), None));
        assert!(!promotion_fresh(true, Some(pulse), Some(pulse)));
    }
    #[test]
    fn fresh_discovery_is_scoped_to_automatic_uca_recovery() {
        assert!(rediscover_on_loss(true, None, true));
        assert!(!rediscover_on_loss(false, None, true));
        assert!(!rediscover_on_loss(true, Some("192.168.8.9:9100".parse().unwrap()), true));
        assert!(!rediscover_on_loss(true, None, false));
    }

    #[test]
    fn initial_catalog_and_recovery_negotiate_reverse_only_on_udp() {
        for (tag, udp, expected) in [
            (NATIVE_CATALOG_V2, true, true), (1, true, true),
            (NATIVE_CATALOG_V2, false, false), (1, false, false), (0, true, false),
        ] {
            let mut input = json!({"initialHealth":tag});
            assert_eq!(reverse_subscription(&mut input, udp), expected);
            assert_eq!(input["nativeReverseDial"] == 1, expected);
            assert_eq!(input["separateUdpPulses"] == 1, expected);
        }
    }

    #[test]
    fn cache_offer_retries_before_discovery() {
        let budget = CACHED_OFFER_WINDOW;
        assert!(offer_retry(budget) * 2 < budget);
        assert_eq!(
            offer_retry(Duration::from_secs(10)),
            Duration::from_millis(800)
        );
    }
    #[test]
    fn signed_ipv4_route_can_recover_after_a_silent_cached_binding() {
        let server: SocketAddr = "192.0.2.1:31000".parse().unwrap();
        let auto = "0.0.0.0:0".parse().unwrap();
        let fixed = "0.0.0.0:32100".parse().unwrap();
        let old = Some(server);
        assert!(probe_signed_route(server, old, None, auto, true));
        assert!(!probe_signed_route(server, old, None, fixed, true));
        assert!(!probe_signed_route(server, old, old, auto, true));
        assert!(probe_signed_route(server, old, old, fixed, false));
        assert!(probe_signed_route(server, None, None, fixed, true));
        let v6 = "[2001:db8::1]:31000".parse().unwrap();
        assert!(!probe_signed_route(v6, Some(v6), None, auto, true));
    }

    #[test]
    fn cached_locator_must_outlive_the_native_probe() {
        assert!(!locator_covers_probe(100, 90, true));
        assert!(!locator_covers_probe(100, 2100, true));
        assert!(locator_covers_probe(100, 2101, true));
        assert!(!locator_covers_probe(100, 10100, false));
        assert!(locator_covers_probe(100, 10101, false));
    }

    #[test]
    fn pulse_budget_requires_known_server_cadence() {
        for unknown in [None, Some(0), Some(3000), Some(u64::MAX)] {
            assert_eq!(pulse_deadline(unknown), Duration::from_secs(9));
        }
        assert_eq!(pulse_deadline(Some(1500)), Duration::from_secs(6));
    }

    #[test]
    fn sample_the_actual_carrier_again_on_every_takeover() {
        let now = Instant::now();
        let mut trace = ActiveCarrierTrace::default();
        assert_eq!(trace.sample(now, || "relay"), Some("relay"));
        assert_eq!(trace.sample(now, || panic!("early repeat")), None);
        let later = now + Duration::from_secs(2);
        assert_eq!(trace.sample(later, || "relay"), None);
        trace = ActiveCarrierTrace::default();
        assert_eq!(trace.sample(later, || "relay"), Some("relay"));
        assert_eq!(trace.sample(later + Duration::from_secs(2), || "nonpublic"), Some("nonpublic"));
    }

    #[test]
    fn replacement_standby_requires_authenticated_identity_worker_and_subscription() {
        let login = json!({"version":1, "status":"authenticated", "identity":"owner",
            "revision":"1", "service":"service", "device":"device", "uca_number":"101220"});
        let worker = json!("same-worker");
        let caps = json!({"workerNodeId":worker, "changeStream":1, "remoteRouteReady":true});
        assert!(standby_matches(&login, &login, &worker, &caps));
        for field in ["workerNodeId", "remoteRouteReady", "changeStream"] {
            let mut invalid = caps.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(!standby_matches(&login, &login, &worker, &invalid));
        }
        let mut changed = login.clone();
        changed["revision"] = "2".into();
        assert!(!standby_matches(&login, &changed, &worker, &caps));
        assert!(!standby_matches(
            &login,
            &login,
            &json!("other-worker"),
            &caps
        ));
        assert!(!standby_io_loss(&anyhow::anyhow!("authentication failed")));
    }

    #[test]
    fn promotion_accepts_only_locator_changes_between_authenticated_logins() {
        let before = json!({"version":1, "status":"authenticated", "identity":"owner",
            "revision":"1", "service":"service", "device":"device", "uca_number":"101220",
            "nativePort":5001, "nativeOverlayIp":"fd00::1"});
        let mut after = before.clone();
        after["nativePort"] = 6002.into();
        after.as_object_mut().unwrap().remove("nativeOverlayIp");
        assert!(same_authenticated_binding(&before, &after));
        for field in [
            "version",
            "status",
            "identity",
            "revision",
            "service",
            "device",
            "uca_number",
            "extra",
        ] {
            let mut changed = after.clone();
            changed[field] = json!("changed");
            assert!(!same_authenticated_binding(&before, &changed), "{field}");
        }
    }

    #[test]
    fn listener_refresh_keeps_host_and_requires_authenticated_new_port() {
        let previous = "127.0.0.1:5000".parse().unwrap();
        for port in [0, 5000, 65536] {
            assert_eq!(
                moved_listener(
                    previous,
                    &json!({"status":"authenticated","nativePort":port})
                ),
                None
            );
        }
        assert_eq!(moved_listener(previous, &json!({"nativePort":5001})), None);
        assert_eq!(
            moved_listener(
                previous,
                &json!({"status":"authenticated","nativePort":5001,"ip":"192.0.2.1"})
            ),
            Some("127.0.0.1:5001".parse().unwrap())
        );
    }

    #[test]
    fn ambiguous_listener_port_keeps_authenticated_udp_tuple() {
        let login = json!({"status":"authenticated","nativePort":5001});
        let v6 = "[2001:db8::1]:5100".parse().unwrap();
        let v4 = "192.0.2.1:5200".parse().unwrap();
        assert_eq!(
            listener_probe_order(v6, &login),
            (v6, Some("[2001:db8::1]:5001".parse().unwrap()))
        );
        assert_eq!(
            listener_probe_order(v4, &login),
            ("192.0.2.1:5001".parse().unwrap(), Some(v4))
        );
        assert_eq!(displaced_dial_hint(v4, Some(v6), None), Some(v6));
        assert_eq!(displaced_dial_hint(v4, Some(v4), Some(v6)), Some(v6));
        assert_eq!(displaced_dial_hint(v4, None, Some(v4)), None);
        let denied = json!({"status":"denied","nativePort":5001});
        assert_eq!(listener_probe_order(v6, &denied), (v6, None));
    }

    #[test]
    fn overlay_move_requires_authenticated_service_and_private_overlay_pair() {
        let old = "100.64.1.2:5000".parse().unwrap();
        let mut login =
            json!({"status":"authenticated","nativePort":5000,"nativeOverlayIp":"fd00::9"});
        assert_eq!(
            moved_listener(old, &login),
            Some("[fd00::9]:5000".parse().unwrap())
        );
        assert_eq!(
            moved_listener("127.0.0.1:5000".parse().unwrap(), &login),
            None
        );
        login["status"] = "denied".into();
        assert_eq!(moved_listener(old, &login), None);
        login["status"] = "authenticated".into();
        for bad in [
            "127.0.0.1",
            "169.254.169.254",
            "::1",
            "fe80::1",
            "192.168.1.2",
            "224.1.1.1",
        ] {
            login["nativeOverlayIp"] = bad.into();
            assert_eq!(moved_listener(old, &login), None);
        }
    }

    #[test]
    fn automatic_profile_keeps_service_and_uca_pins_without_a_fixed_ip() -> Result<()> {
        let mut config: ClientConfigV1 = serde_json::from_value(json!({
            "version":1, "identity_path":std::env::temp_dir().join("not-loaded-key"), "chain_id":7,
            "library":std::env::temp_dir().join("not-loaded-library"), "library_sha256":"a".repeat(64),
            "server_key":vec![1; MLDSA65_PUBLIC_KEY_BYTES], "bind_address":"0.0.0.0:0",
            "uca":{"uca_number":"101220","identity":format!("uca:{}", "1".repeat(64)), "genesis":vec![1;32]},
            "discovery":{"chain_id":7,"genesis":vec![1;32],"protocol":vec![2;32],
                "nameserver":"127.0.0.1","relays":["https://relay.example.com/"],
                "seeds":[{"transport_key":vec![2; MLDSA65_PUBLIC_KEY_BYTES],
                    "contact":{"endpoint_key":ed25519_dalek::SigningKey::from_bytes(&[3;32]).verifying_key().to_bytes(),"direct":[],"relays":["https://relay.example.com/"]}}]}
        }))?;
        config.validate()?;
        assert!(!config.carrier_relay_only);
        let mut automatic = config.clone();
        automatic.carrier_fallback = true;
        let relay = automatic.fallback_config(automatic.discovery.as_ref().unwrap())?;
        assert!(relay.with_bind_address("127.0.0.1:0".parse()?).is_err());
        let mut mixed = automatic.discovery.clone().unwrap();
        mixed.seeds[0]
            .contact
            .direct
            .push("127.0.0.1:12345".parse()?);
        let bind = "127.0.0.1:0".parse()?;
        assert!(automatic
            .directory_config(&mixed, false)?
            .with_bind_address(bind)
            .is_ok());
        assert!(automatic
            .directory_config(&mixed, true)?
            .with_bind_address(bind)
            .is_err());
        assert!(automatic
            .fallback_config(&mixed)?
            .with_bind_address(bind)
            .is_err());
        assert!(automatic.uses_relay_only_fallback(&mixed));
        assert!(!config.uses_relay_only_fallback(&mixed));
        let mut direct = mixed.clone();
        direct.seeds[0].contact.relays.clear();
        assert!(!automatic.uses_relay_only_fallback(&direct));
        // Adding an independent direct-only lookup must preserve an existing
        // paired 443 scope; unpaired lookups can still contact it directly.
        assert!(automatic.service_config(&direct, true, false)?.with_bind_address(bind).is_err());
        assert!(automatic.service_config(&direct, false, false)?.with_bind_address(bind).is_ok());
        let mut paired_only = automatic.clone();
        paired_only.discovery.as_mut().unwrap().seeds.clear();
        paired_only.validate()?;
        assert!(paired_only.discovery.as_ref().unwrap().validate().is_err());
        paired_only.discovery.as_mut().unwrap().genesis = [0; 32];
        assert!(paired_only.validate().is_err());
        assert!(automatic
            .directory_config(&direct, true)?
            .with_bind_address(bind)
            .is_ok());
        let mut restricted = config.clone();
        restricted.carrier_relay_only = true;
        restricted.carrier_fallback = false;
        assert!(restricted.validate().is_err());
        restricted.carrier_fallback = true;
        restricted.validate()?;
        assert!(restricted
            .directory_config(&mixed, false)?
            .with_bind_address(bind)
            .is_err());
        let carrier = restricted.fallback_config(restricted.discovery.as_ref().unwrap())?;
        assert!(carrier.with_bind_address("127.0.0.1:0".parse()?).is_err());
        let contact = &mut restricted.discovery.as_mut().unwrap().seeds[0].contact;
        contact.direct.push("127.0.0.1:12345".parse()?);
        contact.relays.clear();
        assert!(restricted.validate().is_err());
        let mut before_assignment = config.clone();
        before_assignment.uca.as_mut().unwrap().uca_number = None;
        before_assignment.validate_material()?;
        assert!(before_assignment.validate().is_err());
        assert!(config.server_address.is_none());
        let dir = std::env::temp_dir().join(format!("asas-hint-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir)?;
        config.identity_path = dir.join("device");
        let path = direct_hint_path(&config, &[1]).unwrap();
        assert_ne!(direct_hint_path(&config, &[2]).unwrap(), path);
        let mut other = config.clone();
        other.server_key[0] ^= 1;
        assert_ne!(direct_hint_path(&other, &[1]).unwrap(), path);
        other = config.clone();
        other.uca.as_mut().unwrap().genesis[0] ^= 1;
        assert_ne!(direct_hint_path(&other, &[1]).unwrap(), path);
        std::fs::write(&path, "0.0.0.0:0")?;
        assert_eq!(direct_hint(&path), None);
        for port in [4555, 4556] {
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            remember_direct(&config, &[1], addr);
            assert_eq!(direct_hint(&path), Some(addr));
        }
        let previous = path.with_extension("previous");
        let old = SocketAddr::from(([127, 0, 0, 1], 4555));
        let latest = SocketAddr::from(([127, 0, 0, 1], 4556));
        remember_direct(&config, &[1], latest);
        assert_eq!(direct_hint(&previous), Some(old));
        remember_direct(&config, &[1], old);
        assert_eq!(direct_hint(&path), Some(old));
        assert_eq!(direct_hint(&previous), Some(latest));
        assert_eq!(preferred_direct_hint(&path), Some(old));
        remember_socket(&config, &[1], old, Some(49771));
        assert_eq!(direct_socket_hint(&path), Some((old, Some(49771))));
        remember_socket(&config, &[1], old, Some(49772));
        assert_eq!(direct_socket_hint(&path), Some((old, Some(49772))));
        assert_eq!(direct_socket_hint(&previous), Some((latest, None)));
        assert_eq!(direct_hint(&previous), Some(latest));
        assert_eq!(direct_candidates(Some(old), Some(&path)), vec![old, latest]);
        // The first lookup had no address. Only a verified pairing may pick
        // up a recovered hint, and not across device or service boundaries.
        assert_eq!(paired_recovery_hint(&config, &[1], None, true), Some(old));
        assert_eq!(paired_recovery_hint(&config, &[1], None, false), None);
        assert_eq!(paired_recovery_hint(&config, &[2], None, true), None);
        assert_eq!(paired_recovery_hint(&config, &[1], Some(latest), true), Some(latest));
        let mut manual = config.clone();
        manual.server_address = Some(latest);
        assert_eq!(paired_recovery_hint(&manual, &[1], None, true), None);
        assert_eq!(direct_candidates(None, Some(&path)), vec![old, latest]);
        std::fs::remove_file(&path)?;
        assert_eq!(preferred_direct_hint(&path), Some(latest));
        std::fs::write(&path, "truncated")?;
        assert_eq!(preferred_direct_hint(&path), Some(latest));
        assert_eq!(direct_hint(&path), None);
        remember_direct(&config, &[1], latest);
        assert_eq!(direct_hint(&path), Some(latest));
        std::fs::remove_file(previous)?;
        std::fs::remove_file(path)?;
        std::fs::remove_dir(dir)?;
        assert!(
            !config.carrier_fallback,
            "QUIC data fallback must be explicitly authorized"
        );
        let original = config.server_id();
        for invalid in [
            "0.0.0.0:10",
            "224.0.0.1:22",
            "[::ffff:0.0.0.0]:55",
            "127.0.0.1:0",
            "255.255.255.255:99",
        ] {
            config.server_address = Some(invalid.parse()?);
            assert!(config.validate().is_err());
        }
        config.server_address = Some("[::1]:12345".parse()?);
        config.validate()?;
        assert_eq!(config.server_id(), original);
        config.bind_address = "127.0.0.1:0".parse()?;
        assert!(config.validate().is_err());
        config.bind_address = "0.0.0.0:0".parse()?;
        config.server_address = None;
        config.discovery.as_mut().unwrap().chain_id = 8;
        assert!(config.validate().is_err());
        assert_eq!(config.server_id(), original);
        config.discovery = None;
        assert!(config.validate().is_err());
        config.server_address = Some("127.0.0.1:12345".parse()?);
        config.validate()?;
        Ok(())
    }
    #[test]
    fn authentic_challenge_allows_network_clock_skew_but_rejects_expiry() {
        let now = 1_000_000;
        let upper = now + 30_000 + PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1;
        assert!(challenge_fresh_at(now, now + 30_038));
        assert!(challenge_fresh_at(now, upper));
        assert!(!challenge_fresh_at(now, upper + 1));
        assert!(!challenge_fresh_at(now, now));
        assert!(!challenge_fresh_at(now, now - 1));
    }

    #[test]
    fn connection_outcomes_are_typed_and_do_not_expose_failure_details() {
        use novovm_network::bound_session::BoundSessionError;
        use novovm_network::native_application::NativeApplicationRejected;
        let private = || anyhow::anyhow!("peer_rejected channel_auth private profile");
        assert_eq!(connection_outcome(&private()), "unclassified");
        let peer = anyhow::Error::new(NativeApplicationRejected).context("private");
        assert_eq!(connection_outcome(&peer), "peer_rejected");
        for (error, label) in [
            (BoundSessionError::Authentication(private()), "channel_auth"),
            (BoundSessionError::Transport(private()), "channel_io"),
            (BoundSessionError::Local(private()), "channel_local"),
        ] {
            let err = anyhow::Error::new(error)
                .context(paired::CarrierHandshakeProgress(None))
                .context("private");
            assert_eq!(connection_outcome(&err), label);
        }
    }

    #[test]
    fn public_failure_stage_never_discloses_error_payload() {
        let private = "private custody path, token and remote error payload";
        assert_eq!(public_failure_stage(&anyhow::anyhow!(private)), "unknown");
        let nested = anyhow::anyhow!(private).context(ClientFailureStage::ChallengeDecode);
        assert_eq!(public_failure_stage(&nested), "challenge_decode");
        assert_eq!(
            public_failure_stage(&nested.context("another private detail")),
            "challenge_decode"
        );
        let binding = anyhow::Error::new(ClientFailureStage::ChallengeBinding);
        assert_eq!(public_failure_stage(&binding), "challenge_binding");
    }
    #[test]
    fn b_frames_never_accept_a_host_command_or_spoofed_principal() {
        assert!(serde_json::from_value::<Request>(
            json!({"id":1,"operation":"submit","peerId":"A","input":{}})
        )
        .is_err());
        assert!(serde_json::from_value::<ClientConfigV1>(json!({"entry":"A-server.js"})).is_err());
    }
    #[test]
    fn resolved_route_is_one_use_scoped_and_reverified() -> Result<()> {
        use crate::transport_identity::component_fixture::component_identity;
        use novovm_network::discovery_control::uca_node_locator_id_v2;
        use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
        let device = component_identity([35; 32]);
        let server = component_identity([36; 32]);
        let dir = std::env::temp_dir().join(format!("uca-route-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir)?;
        let config: ClientConfigV1 = serde_json::from_value(json!({
            "version":1,"identity_path":dir.join("device"),"chain_id":7,
            "library":dir.join("unused"),"library_sha256":"a".repeat(64),
            "server_key":server.public_key(),"bind_address":"0.0.0.0:0","carrier_fallback":true
        }))?;
        let mut discovery = NativeLocatorDiscoveryV1 {
            chain_id: 7,
            genesis: [1; 32],
            protocol: [2; 32],
            nameserver: "127.0.0.1".parse()?,
            secondary_nameserver: None,
            https_nameservers: vec![],
            relays: vec![],
            seeds: vec![],
        };
        let pos = ProofPositionV2::identity(parse_identity_number("301200")?);
        let now = wall_ms()?;
        let endpoint = novovm_network::product_service_lease::NativeMailboxEndpointV7 {
            address: "8.8.8.8:12000".parse()?,
            max_connections: 4,
            max_bytes_per_minute: 67108864,
        };
        let pins = discovery.pins();
        let signed = novovm_network::product_directory::sign_relay_record_v1(
            &server,
            &uca_node_locator_id_v2(pins, pos)?,
            vec![endpoint.endpoint()?],
            now,
            now + 30000,
            now,
        )?;
        use novovm_network::product_service_lease::service_lease_advances_v1;
        let renew = |issued, sequence| -> Result<_> {
            Ok(novovm_network::product_directory::sign_relay_record_v1(
                &server,
                &uca_node_locator_id_v2(pins, pos)?,
                vec![endpoint.endpoint()?],
                issued,
                issued + 30000,
                sequence,
            )?)
        };
        let fresh = renew(now + 1, now + 1)?;
        assert!(service_lease_advances_v1(&signed, &fresh)?);
        assert!(!service_lease_advances_v1(&fresh, &signed)?);
        assert!(!service_lease_advances_v1(&signed, &signed)?);
        assert!(service_lease_advances_v1(&signed, &renew(now + 1, now)?).is_err());
        assert!(service_lease_advances_v1(&fresh, &renew(now, now + 2)?).is_err());
        let save = || {
            remember_resolved_route(
                &config.identity_path,
                device.public_key(),
                "301200",
                pins,
                &signed,
            )
        };
        save()?;
        discovery.chain_id += 1;
        assert!(take_resolved_route(&config, &discovery, &device, &mut None).is_none());
        discovery.chain_id -= 1;
        assert!(take_resolved_route(&config, &discovery, &server, &mut None).is_none());
        assert_eq!(
            take_resolved_route(&config, &discovery, &device, &mut None).as_ref(),
            Some(&signed)
        );
        assert!(take_resolved_route(&config, &discovery, &device, &mut None).is_none());
        save()?;
        let path = resolved_path(
            &config.identity_path,
            device.public_key(),
            server.public_key(),
            pins,
        );
        let mut bytes = std::fs::read(&path)?;
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(path, bytes)?;
        assert!(take_resolved_route(&config, &discovery, &device, &mut None).is_none());
        // A first authorization may finish after the signed IP has expired.
        // The next launch can still contact the pinned service via its key.
        let mut config = config;
        config.uca = Some(serde_json::from_value(json!({
            "uca_number":"101220","identity":format!("uca:{}", "1".repeat(64)), "genesis":vec![1;32]
        }))?);
        discovery.relays = vec!["https://relay.example.org/".into()];
        let endpoint_key = ed25519_dalek::SigningKey::from_bytes(&[2; 32])
            .verifying_key()
            .to_bytes();
        let carrier = novovm_network::product_service_lease::NativeCarrierMailboxEndpointV8 {
            iroh: novovm_network::product_service_lease::IrohServiceEndpointV1 {
                instance: [1; 32],
                address: novovm_network::iroh_transport::IrohAddressV1 {
                    endpoint_key,
                    direct: vec![],
                    relays: discovery.relays.clone(),
                },
            },
        };
        let old = novovm_network::product_directory::sign_relay_record_v1(
            &server,
            &uca_node_locator_id_v2(pins, pos)?,
            vec![carrier.endpoint()?],
            now - 20000,
            now - 10000,
            now - 20000,
        )?;
        remember_resolved_route(
            &config.identity_path,
            device.public_key(),
            "301200",
            pins,
            &old,
        )?;
        let mut paired = None;
        assert!(take_resolved_route(&config, &discovery, &device, &mut paired).is_none());
        assert_eq!(paired, Some(endpoint_key));
        let proof = direct_hint_path(&config, device.public_key())
            .unwrap()
            .with_extension("pairing");
        let mut saved = std::fs::read(&proof)?;
        assert_eq!(
            uca_pairing_key(&saved, &config, &discovery, &device),
            Some(endpoint_key)
        );
        discovery.chain_id += 1;
        assert!(uca_pairing_key(&saved, &config, &discovery, &device).is_none());
        discovery.chain_id -= 1;
        *saved.last_mut().unwrap() ^= 1;
        assert!(uca_pairing_key(&saved, &config, &discovery, &device).is_none());
        std::fs::remove_file(proof)?;
        std::fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn backup_requires_local_permission_current_locator_and_explicit_remote_capability(
    ) -> Result<()> {
        use novovm_network::product_service_lease::{
            IrohServiceEndpointV1, NativeCarrierMailboxEndpointV8, NativeMailboxEndpointV7,
        };
        let key = crate::transport_identity::component_fixture::component_identity([99; 32]);
        let mut config: ClientConfigV1 = serde_json::from_value(json!({
            "version":1,"identity_path":std::env::temp_dir().join("not-loaded"),"chain_id":1,
            "library":std::env::temp_dir().join("not-loaded.so"),"library_sha256":"a".repeat(64),
            "server_key":key.public_key(),"server_address":"127.0.0.1:9","bind_address":"127.0.0.1:0"
        }))?;
        config.validate()?;
        let carrier = NativeCarrierMailboxEndpointV8 {
            iroh: IrohServiceEndpointV1 {
                instance: [1; 32],
                address: novovm_network::iroh_transport::IrohAddressV1 {
                    endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[2; 32])
                        .verifying_key()
                        .to_bytes(),
                    direct: Vec::new(),
                    relays: vec!["https://relay.example.org/".into()],
                },
            },
        };
        let now = wall_ms()?;
        let record = novovm_network::product_directory::sign_relay_record_v1(
            &key,
            "component-route",
            vec![carrier.endpoint()?],
            now,
            now + 10000,
            1,
        )?;
        assert!(carrier_fallback_route(&config, &record).is_err());
        config.carrier_fallback = true;
        assert_eq!(
            carrier_fallback_route(&config, &record)?,
            carrier.iroh.address
        );
        let wire = serde_json::to_vec(&record)?;
        let verify = |pin: &[u8], relays: &[String], time| {
            novovm_network::product_service_lease::verified_carrier_invitation_v1(
                &wire, pin, relays, time, &key,
            )
        };
        let allowed = &carrier.iroh.address.relays;
        verify(key.public_key(), allowed, now)?;
        assert!(verify(&[], allowed, now).is_err());
        assert!(verify(key.public_key(), &[], now).is_err());
        assert!(verify(key.public_key(), allowed, record.expires_at_ms).is_err());
        let mut mixed = carrier.clone();
        mixed.iroh.address.direct.push("127.0.0.1:5001".parse()?);
        for relay in [true, false] {
            if !relay {
                mixed.iroh.address.relays.clear();
            }
            let advertised = novovm_network::product_directory::sign_relay_record_v1(
                &key,
                "component-route",
                vec![mixed.endpoint()?],
                now,
                now + 10000,
                2,
            )?;
            let route = carrier_fallback_route(&config, &advertised);
            if relay {
                assert_eq!(route?, carrier.iroh.address);
            } else {
                assert!(route.is_err());
            }
        }
        assert_eq!(renewed_native(&record, 1, now)?, None);
        let mut expired = record;
        expired.expires_at_ms = now.saturating_sub(1);
        assert!(carrier_fallback_route(&config, &expired).is_err());
        let native = NativeMailboxEndpointV7 {
            address: "127.0.0.1:9".parse()?,
            max_connections: 4,
            max_bytes_per_minute: 67108864,
        };
        let native_only = novovm_network::product_directory::sign_relay_record_v1(
            &key,
            "component-route",
            vec![native.endpoint()?],
            now,
            now + 10000,
            1,
        )?;
        assert_eq!(renewed_native(&native_only, 0, now)?, Some(native.address));
        assert_eq!(renewed_native(&native_only, 1, now)?, None);
        assert_eq!(renewed_native(&native_only, 2, now)?, None);
        assert_eq!(
            renewed_native(&native_only, 0, native_only.expires_at_ms)?,
            None
        );
        // Do not wait for an older, still-live record to expire before
        // switching. Retries of that record cannot roll back the newer one.
        let moved = NativeMailboxEndpointV7 {
            address: "127.0.0.1:10".parse()?,
            ..native
        };
        let updated = novovm_network::product_directory::sign_relay_record_v1(
            &key,
            "component-route",
            vec![moved.endpoint()?],
            now,
            now + 10000,
            2,
        )?;
        assert_eq!(
            recovery_update(&updated, 1, now)?,
            Some((2, now + 10000, Some(moved.address)))
        );
        assert_eq!(recovery_update(&updated, 2, now)?, None);
        assert_eq!(recovery_update(&native_only, 2, now)?, None);
        assert_eq!(recovery_update(&updated, 1, now + 10000)?, None);
        let revoked = novovm_network::product_directory::sign_relay_record_v1(
            &key,
            "component-route",
            vec![carrier.endpoint()?],
            now,
            now + 10000,
            3,
        )?;
        assert_eq!(
            recovery_update(&revoked, 2, now)?,
            Some((3, now + 10000, None))
        );
        // An interrupted carrier must leave the newer signed record for
        // restart, even when the old record still has a usable lifetime.
        use novovm_network::discovery_control::{decode_node_locator_v1, native_locator_id_v1};
        let pins = (7, [1; 32], [2; 32]);
        let path = std::env::temp_dir().join(format!("asas-{}.locator", rand::random::<u64>()));
        let mut previous: Option<Vec<u8>> = None;
        for record in [&updated, &revoked] {
            let signed = novovm_network::product_directory::sign_relay_record_v1(
                &key,
                &native_locator_id_v1(pins),
                record.endpoints.clone(),
                now,
                now + 10000,
                record.sequence,
            )?;
            save_locator(path.clone(), &signed, pins);
            let bytes = std::fs::read(&path)?;
            let mut discovery = NativeLocatorDiscoveryV1 {
                chain_id: pins.0,
                genesis: pins.1,
                protocol: pins.2,
                nameserver: "127.0.0.1".parse()?,
                secondary_nameserver: None,
                https_nameservers: vec![],
                relays: allowed.clone(),
                seeds: vec![],
            };
            let paired = discovery.paired_transport_key_v1(&bytes, key.public_key(), &key);
            if record.sequence == 2 {
                assert!(
                    paired.is_err(),
                    "a UDP-only record cannot create a paired relay"
                );
            } else {
                assert_eq!(paired?, carrier.iroh.address.endpoint_key);
            }
            discovery.chain_id += 1;
            assert!(discovery
                .paired_transport_key_v1(&bytes, key.public_key(), &key)
                .is_err());
            if let Some(old) = previous.take() {
                write_hint(path.clone(), &old, false);
                assert_eq!(std::fs::read(&path)?, bytes, "withdrawal must win");
            }
            std::fs::remove_file(&path)?;
            write_hint(path.clone(), &bytes, false);
            assert_eq!(std::fs::read(&path)?, bytes);
            previous = Some(bytes.clone());
            let read = decode_node_locator_v1(&bytes, key.public_key(), pins, now, &key)?;
            assert_eq!(read.sequence, record.sequence);
            assert_eq!(
                renewed_native(&read, 1, now)?,
                renewed_native(record, 1, now)?
            );
            assert!(
                decode_node_locator_v1(&bytes, key.public_key(), pins, now + 20000, &key).is_err()
            );
        }
        std::fs::remove_file(path)?;
        let missing = carrier_fallback_route(&config, &native_only)
            .err()
            .expect("no carrier declared");
        assert_eq!(public_failure_stage(&missing), "discovery");
        let paired = Some(carrier.iroh.address.endpoint_key);
        assert_eq!(
            cached_native_pair(&config, &native_only, paired, true, true)?,
            paired
        );
        for (pair, cached, relay_only) in [
            (None, true, true),
            (paired, false, true),
            (paired, true, false),
        ] {
            assert_eq!(
                cached_native_pair(&config, &native_only, pair, cached, relay_only)?,
                None
            );
        }
        assert_eq!(
            cached_native_pair(&config, &revoked, paired, true, true)?,
            None
        );
        config.carrier_fallback = false;
        assert_eq!(
            cached_native_pair(&config, &native_only, paired, true, true)?,
            None
        );
        Ok(())
    }
    #[tokio::test(flavor = "current_thread")]
    async fn only_native_pre_auth_transport_unavailability_allows_fallback() -> Result<()> {
        let key = crate::transport_identity::component_fixture::component_identity([98; 32]);
        let silent = UdpSocket::bind("127.0.0.1:0")?;
        let config: ClientConfigV1 = serde_json::from_value(json!({
            "version":1,"identity_path":std::env::temp_dir().join("not-loaded"),"chain_id":1,
            "library":std::env::temp_dir().join("not-loaded.so"),"library_sha256":"a".repeat(64),
            "server_key":crate::transport_identity::component_fixture::component_identity([99;32]).public_key(),"server_address":silent.local_addr()?,"bind_address":"127.0.0.1:0",
            "carrier_fallback":true
        }))?;
        let result = ClientOwnerV1::connect_native_transport(
            &config,
            key.clone(),
            silent.local_addr()?,
            Duration::from_millis(60),
        )
        .await;
        let error = match result {
            Ok(_) => anyhow::bail!("silent UDP socket authenticated unexpectedly"),
            Err(error) => error,
        };
        assert!(error.is::<NativePathUnavailable>(), "{error:#}");
        let mut flight = RecoveryFlight::default();
        let mut source = None;
        for _ in 0..2 {
            let target = UdpSocket::bind("127.0.0.1:0")?;
            target.set_nonblocking(true)?;
            let result = ClientOwnerV1::probe_native_transport(
                &config,
                key.clone(),
                target.local_addr()?,
                Duration::from_millis(60),
                Some(&mut flight),
                false,
                &mut None,
            )
            .await;
            assert!(matches!(result, Err(ref err) if err.is::<NativePathUnavailable>()));
            assert!(flight.silent);
            let (_, local) = target.recv_from(&mut [0; 4096])?;
            assert_eq!(flight.ipv4.as_ref().unwrap().local_addr()?, local);
            assert_eq!(*source.get_or_insert(local), local);
        }
        for kind in [
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::InvalidData,
            std::io::ErrorKind::NotFound,
        ] {
            assert!(
                !native_io_error(std::io::Error::from(kind).into()).is::<NativePathUnavailable>()
            );
        }
        for stage in [
            ClientFailureStage::LoginBegin,
            ClientFailureStage::ChallengeBinding,
            ClientFailureStage::ProofSigning,
            ClientFailureStage::LoginComplete,
        ] {
            assert!(!anyhow::Error::new(stage).is::<NativePathUnavailable>());
        }
        Ok(())
    }
    #[tokio::test(flavor = "current_thread")]
    async fn b_sdk_uses_native_client_handshake_and_principal_free_stdio() -> Result<()> {
        Box::pin(native_client_loopback(false)).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unanswered_catalog_yields_after_negotiated_silence_on_native_link() -> Result<()> {
        Box::pin(native_client_loopback(true)).await
    }

    async fn native_client_loopback(silent_refresh: bool) -> Result<()> {
        use crate::transport_identity::component_fixture::component_identity;
        use novovm_network::native_application::{
            ApplicationFutureV1, AuthenticatedApplicationPeerV1, NativeApplicationDispatcherV1,
            NativeApplicationHandlerV1, NativeApplicationRouteV1,
        };
        use std::sync::Arc;
        struct Fixture;
        impl NativeApplicationHandlerV1 for Fixture {
            fn request(
                &self,
                peer: AuthenticatedApplicationPeerV1,
                input: Vec<u8>,
            ) -> ApplicationFutureV1 {
                Box::pin(async move {
                    ensure!(peer.is_current(), "retired peer");
                    let request: Value = serde_json::from_slice(&input)?;
                    ensure!(
                        request["operation"] == "capabilities" && request.get("peerId").is_none(),
                        "B envelope"
                    );
                    if request["input"]["nativeIdlePulse"] == 1 {
                        return Ok(serde_json::to_vec(&json!({
                            "nativeIdlePulse":1,
                            "nativeIdlePulseMs":novovm_network::native_application::PULSE_INTERVAL.as_millis(),
                            "remoteRouteReady":true,
                            "changeStream":1,
                        }))?);
                    }
                    Ok(serde_json::to_vec(
                        &json!({"version":2,"remoteRouteReady":true,"peerId":peer.id()}),
                    )?)
                })
            }
        }
        let a = component_identity([95; 32]);
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        let address = socket.local_addr()?;
        let delayed = socket.try_clone()?;
        delayed.set_nonblocking(true)?;
        let endpoint = NativeEndpoint::listen_clients(
            socket,
            a.clone(),
            3, // delayed cache, configured direct, discovered native
            vec![STREAM],
            NativeHandshakeBudget {
                lifetime: DEADLINE,
                retry: Duration::from_millis(10),
            },
        )?;
        let mut link = NativeObjectLink::new(
            endpoint,
            vec![lane(STREAM, domain(), MAX_WIRE_BYTES * 2)?],
            NativeSendPolicy {
                window: NovoRudpWindowConfig::default(),
                pacing: NovoRudpPacingProfile::default(),
                ttl: DEADLINE,
            },
        )?;
        let mut dispatcher = NativeApplicationDispatcherV1::new(NativeApplicationRouteV1 {
            stream: STREAM,
            domain: domain(),
            handler: Arc::new(Fixture),
        });
        let config = ClientConfigV1 {
            version: 1,
            identity_path: "/fixture/not-loaded".into(),
            credentials_directory: None,
            chain_id: 1,
            library: "/fixture/not-loaded.so".into(),
            library_sha256: "a".repeat(64),
            server_key: a.public_key().to_vec(),
            discovery: None,
            carrier_fallback: true,
            carrier_relay_only: false,
            server_address: Some(address),
            bind_address: "127.0.0.1:0".parse()?,
            uca: None,
        };
        let pause_loopback = std::cell::Cell::new(false);
        let server = async {
            // A rejected datagram before the first valid response must not
            // abort the still-current attempt or authorize a fallback.
            let mut first = [0; 1200];
            let remote = loop {
                match delayed.peek_from(&mut first) {
                    Ok((_, remote)) => break remote,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        tokio::task::yield_now().await
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            // The first cached challenge arrives after the former 600 ms cutoff.
            tokio::time::sleep(Duration::from_millis(720)).await;
            delayed.send_to(b"NVHSHK03", remote)?;
            loop {
                if pause_loopback.get() {
                    // Keep the test socket open without producing replies or ICMP.
                    std::future::pending::<()>().await;
                }
                let now = Instant::now();
                let _ = link.poll(wall_ms()?, now, 64)?;
                dispatcher.poll(&mut link, now, None)?;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let client = async {
            for (seed, discovered) in [(94, false), (96, false), (97, true)] {
                let b = component_identity([seed; 32]);
                let mut owner = if seed == 94 {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let mut trigger = Some(tx);
                    let flight = ClientOwnerV1::probe_native_transport(
                        &config,
                        b.clone(),
                        address,
                        CACHED_OFFER_WINDOW,
                        None,
                        false,
                        &mut trigger,
                    );
                    tokio::pin!(flight);
                    tokio::select! {
                        biased;
                        _ = &mut flight => panic!("delayed challenge must overlap recovery"),
                        signal = rx => signal?,
                    }
                    flight.await?
                } else if discovered {
                    ClientOwnerV1::try_discovered_native(
                        &config,
                        &b,
                        address,
                        config.carrier_fallback,
                        None,
                    )
                    .await?
                    .context("native route was not selected")?
                } else {
                    ClientOwnerV1::connect_with_identity(&config, b.clone()).await?
                };
                assert!(
                    matches!(&owner.readiness, Readiness::Udp(_)),
                    "reachable native route must win even when backup is authorized"
                );
                assert_eq!(owner.authenticated_udp_address(), Some(address));
                if silent_refresh {
                    let standby = std::sync::atomic::AtomicBool::new(true);
                    let caps = owner
                        .request_on_link("capabilities", catalog_subscription(), Some(&standby))
                        .await?
                        .context("healthy catalog was retired")?;
                    ensure!(caps["changeStream"] == 1, "missing subscription");
                    let deadline = owner.pulse_timeout.context("no pulse deadline")?;
                    pause_loopback.set(true);
                    let start = Instant::now();
                    let reply = owner
                        .request_on_link("capabilities", catalog_subscription(), Some(&standby))
                        .await?;
                    ensure!(reply.is_none(), "silent refresh returned a response");
                    ensure!(start.elapsed() >= deadline, "premature handover");
                    return Ok(());
                }
                let (io, mut harness) = tokio::io::duplex(65536);
                let (reader, writer) = tokio::io::split(io);
                let serving = owner.serve_io(BufReader::new(reader), writer);
                let exchange = async {
                    harness
                        .write_all(b"{\"id\":0,\"operation\":\"capabilities\"}\n")
                        .await?;
                    let mut line = String::new();
                    let mut reader = BufReader::new(&mut harness);
                    reader.read_line(&mut line).await?;
                    let value: Value = serde_json::from_str(&line)?;
                    assert_eq!(value["result"]["serverNodeId"], config.server_id());
                    assert_eq!(
                        value["result"]["peerId"],
                        peer_id_from_mldsa65_public_key_v1(b.public_key())
                    );
                    drop(reader);
                    harness
                        .write_all(
                            b"{\"id\":1,\"operation\":\"capabilities\",\"peerId\":\"spoofed\"}\n",
                        )
                        .await?;
                    Ok::<_, anyhow::Error>(())
                };
                let (result, exchange) = tokio::join!(serving, exchange);
                exchange?;
                ensure!(result.is_err(), "spoofed principal must close B IPC");
            }
            Ok::<_, anyhow::Error>(())
        };
        let budget = if silent_refresh { DEADLINE } else { Duration::from_secs(10) };
        tokio::time::timeout(budget, async {
            tokio::select! { result = server => result, result = client => result }
        })
        .await??;
        Ok(())
    }
}
