//! B's SDK process adapter. Only the original NOVONET client owns network IO.
//! No ASAS worker, model executable, login, shell or agent loop is started here.
use crate::asas_route::{domain, STREAM};
use anyhow::{ensure, Context, Result};
use novovm_network::{
    bound_session::peer_time::authenticate_mailbox_native_v8,
    carrier_stream::CarrierStreamV1,
    discovery_control::NativeLocatorDiscoveryV1,
    duplex::HandshakeReplayCacheV1,
    iroh_transport::IrohEndpointOwnerV1,
    native_application::{lane, NativeApplicationClientV1, DEADLINE, MAX_WIRE_BYTES},
    novorudp::{
        carrier_io::ScopedCarrierPump,
        endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
        object_link::{NativeObjectLink, NativeSendPolicy},
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
    product_overlay::{
        peer_id_from_mldsa65_public_key_v1, MLDSA65_PUBLIC_KEY_BYTES,
        PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1,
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
    error
        .downcast_ref::<ClientFailureStage>()
        .map(ToString::to_string)
        .unwrap_or_else(|| "unknown".into())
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
impl ClientConfigV1 {
    fn fallback_config(
        &self,
        discovery: &NativeLocatorDiscoveryV1,
    ) -> Result<novovm_network::iroh_transport::IrohConfigV1> {
        let config = discovery.carrier_config()?;
        // Reuse one relay-only owner for discovery and fallback whenever all
        // pinned seeds advertise an approved relay. Never infer a seed address
        // from the allow-list. Direct-only seeds can still serve discovery.
        if self.carrier_relay_only
            || (self.carrier_fallback
                && discovery.seeds.iter().all(|s| !s.contact.relays.is_empty()))
        {
            config.with_relay_only()
        } else {
            Ok(config)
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
        let identity = self.identity()?;
        let endpoint =
            IrohEndpointOwnerV1::bind(self.fallback_config(&discovery)?, || Ok(())).await?;
        let candidate =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        let output = candidate.clone();
        let result = endpoint
            .with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    Box::pin(async move {
                        // Collect only the signed public key. Never dial the returned
                        // record here. The installed authority separately verifies it.
                        let _ = discovery
                            .lookup_uca_device(scope, &identity, position, |key| {
                                let mut keys = output
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("directory lock"))?;
                                if keys.len() < IPC_LIMIT / (MLDSA65_PUBLIC_KEY_BYTES * 4 + 2) {
                                    keys.insert(key.to_vec());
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
        let keys = candidate
            .lock()
            .map_err(|_| anyhow::anyhow!("directory lock"))?;
        Ok(keys.iter().cloned().collect())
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
            discovery.validate()?;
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
        self.id == 0 && self.operation == "capabilities"
            && self.input == json!({"subscribeChanges":1,"acceptEditsCapability":1})
    }
}

// Inspect only a complete IPC frame already received during login_begin.
// The normal IPC reader retains the bytes and owns ordering and delivery.
fn queued_health(bytes: &[u8]) -> bool {
    bytes.iter().position(|b| *b == b'\n').is_some_and(|end| {
        end < IPC_LIMIT && serde_json::from_slice::<Request>(&bytes[..end])
            .is_ok_and(|request| request.initial_health())
    })
}

#[derive(Default)]
struct Startup {
    announced: bool,
    health: Option<Value>,
}
#[derive(Clone, Copy, PartialEq)]
enum LoginPath {
    Initial,
    Standby,
    Native,
    NativeWithCarrierKey,
}
enum Readiness<'a> {
    Udp(tokio::net::UdpSocket),
    Carrier(ScopedCarrierPump<'a>),
}
impl Readiness<'_> {
    async fn progress(&mut self, peek: &mut [u8]) -> Result<()> {
        match self {
            Self::Udp(socket) => {
                // Match the endpoint's handling of asynchronous UDP ICMP.
                // Never treat an error as a packet or reset the pulse deadline.
                if let Err(error) = socket.peek_from(peek).await {
                    use std::io::ErrorKind;
                    if !matches!(error.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused | ErrorKind::Interrupted) {
                        return Err(error.into());
                    }
                }
            }
            Self::Carrier(pump) => pump.progress().await?,
        }
        Ok(())
    }
}
// Keep the original nine-second budget for peers without a known cadence.
fn pulse_deadline(period: Option<u64>) -> Duration {
    use novovm_network::native_application::PULSE_INTERVAL;
    if period == Some(PULSE_INTERVAL.as_millis() as u64) {
        // Leave room for ACK transit, scheduling jitter and missed pulses.
        PULSE_INTERVAL * 4
    } else {
        Duration::from_secs(9)
    }
}

#[derive(Default)]
struct RecoveryFlight {
    silent: bool,
    challenged_timeout: bool,
    changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    // Duplicated handle only. The current handshake owns the only reader.
    ipv4: Option<UdpSocket>,
    handoff: Option<novovm_network::novorudp::stun::Handoff>,
}

fn clean_challenge_timeout(timed_out: bool, challenged: bool, rejected: bool) -> bool {
    timed_out && challenged && !rejected
}

fn replacement_after_retirement(retired: SocketAddr, next: Option<SocketAddr>) -> bool {
    next.is_some_and(|address| address != retired)
}

#[derive(Clone, Copy)]
struct NativeRecovery<'a> {
    config: &'a ClientConfigV1,
    identity: &'a novovm_network::product_overlay::TransportIdentity,
    scope: &'a novovm_network::iroh_transport::IrohScopeV1,
    address: Option<SocketAddr>,
    expires: Option<u64>,
    sequence: u64,
    paired_lane: bool,
    paired_key: Option<[u8; 32]>,
    published_native: bool,
}

fn renewed_native(
    record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
    sequence: u64,
    now: u64,
) -> Result<Option<SocketAddr>> {
    use novovm_network::product_service_lease::NativeMailboxEndpointV7;
    if record.sequence <= sequence || record.expires_at_ms <= now {
        return Ok(None);
    }
    Ok(NativeMailboxEndpointV7::from_record(record)?.map(|route| route.address))
}

// A failed, stale or duplicate lookup cannot invalidate a still-current hint.
// A newer signed carrier-only record, however, withdraws its UDP candidate.
fn recovery_update(
    record: &novovm_network::product_directory::PeerSignedRelayRecordV1,
    sequence: u64,
    now: u64,
) -> Result<Option<(u64, u64, Option<SocketAddr>)>> {
    if record.sequence <= sequence || record.expires_at_ms <= now {
        return Ok(None);
    }
    Ok(Some((
        record.sequence,
        record.expires_at_ms,
        renewed_native(record, sequence, now)?,
    )))
}

async fn locator_woke(
    wake: &mut tokio::sync::watch::Receiver<()>,
    delay: std::pin::Pin<&mut tokio::time::Sleep>,
) -> bool {
    tokio::select! {
        result = wake.changed() => result.is_ok(),
        _ = delay => false,
    }
}

fn promotion_fresh(
    current_route: bool,
    timeout: Option<Duration>,
    pulse_age: Option<Duration>,
) -> bool {
    current_route && matches!((timeout, pulse_age), (Some(limit), Some(age)) if age < limit)
}

// Only replace a private probe hint with a fresh, independently observed
// identical endpoint. Never renew a directory record or reuse the old timer.
fn renewed_private_expiry(
    original: SocketAddr,
    refreshed: Option<SocketAddr>,
    age: Duration,
    now: u64,
) -> Option<u64> {
    if refreshed != Some(original) {
        return None;
    }
    let left = Duration::from_secs(15).checked_sub(age)?.as_millis() as u64;
    (left > 0).then(|| now.saturating_add(left))
}

impl NativeRecovery<'_> {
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
    login: Option<Value>,
}
#[derive(Debug)]
struct NativePathUnavailable;
impl std::fmt::Display for NativePathUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("native UDP path unavailable before authentication")
    }
}
impl std::error::Error for NativePathUnavailable {}
#[derive(Debug)]
struct IdleCarrierLost;
impl std::fmt::Display for IdleCarrierLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("authenticated idle carrier lost")
    }
}
fn native_io_error(error: anyhow::Error) -> anyhow::Error {
    let unavailable = error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::NetworkDown
                | std::io::ErrorKind::AddrNotAvailable
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionRefused
        )
    });
    if unavailable {
        error.context(NativePathUnavailable)
    } else {
        error
    }
}
fn standby_io_loss(error: &anyhow::Error) -> bool {
    novovm_network::carrier_stream::is_carrier_io_failure(error)
        || error.is::<novovm_network::novorudp::carrier::NativeCarrierIoFailure>()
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

// The short private address lease is not the authentication RPC budget.
// Retire an expired path without treating it as a peer rejection. A protocol
// error, an actual denial or an exhausted RPC must never enter this path.
fn private_lease_ended(paired: bool, expires: Option<u64>, now: u64, budget: Duration) -> bool {
    paired && !budget.is_zero() && expires.is_some_and(|until| now >= until)
}
// Allow a retransmitted offer a full return trip before changing endpoints.
// A challenged connection continues under the normal handshake lifetime.
const CACHED_OFFER_WINDOW: Duration = Duration::from_millis(1200);
const DISCOVERED_FLIGHT: Duration = Duration::from_secs(10);
fn offer_retry(budget: Duration) -> Duration {
    (budget / 3).clamp(Duration::from_millis(1), Duration::from_millis(800))
}
fn native_probe_budget(carrier_fallback: bool) -> Duration {
    Duration::from_secs(if carrier_fallback { 2 } else { 10 })
}

fn locator_covers_probe(now: u64, expires: u64, carrier_fallback: bool) -> bool {
    expires.saturating_sub(now) > native_probe_budget(carrier_fallback).as_millis() as u64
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
    (lines.next().is_none() && addr.port() != 0 && !addr.ip().is_unspecified()
        && !addr.ip().is_multicast()).then_some((addr, local))
}

fn preferred_direct_hint(path: &Path) -> Option<SocketAddr> {
    direct_hint(path).or_else(|| direct_hint(&path.with_extension("previous")))
}

fn direct_candidates(manual: Option<SocketAddr>, path: Option<&Path>) -> Vec<SocketAddr> {
    let mut addresses = Vec::new();
    for addr in [manual, path.and_then(direct_hint),
        path.and_then(|p| direct_hint(&p.with_extension("previous")))].into_iter().flatten() {
        if !addresses.contains(&addr) {
            addresses.push(addr);
        }
    }
    addresses
}

fn remember_direct(config: &ClientConfigV1, device: &[u8], addr: SocketAddr) {
    remember_socket(config, device, addr, None);
}

fn remember_socket(config: &ClientConfigV1, device: &[u8], addr: SocketAddr, local: Option<u16>) {
    let Some(path) = direct_hint_path(config, device) else { return };
    if let Some((current, port)) = direct_socket_hint(&path) {
        if current == addr {
            if local.is_none() || port == local { return; }
        } else {
            // Previous addresses remain remote hints only, never a port pair.
            save_hint(path.with_extension("previous"), current.to_string().as_bytes());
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

type MeasuredBinding = (UdpSocket, SocketAddr, Instant, novovm_network::novorudp::stun::Handoff);

async fn measure_binding(bind: SocketAddr, mapping: &std::sync::OnceLock<(SocketAddr, Instant)>)
    -> Option<MeasuredBinding>
{
    if bind.port() != 0 || (bind.is_ipv6() && !bind.ip().is_unspecified()) {
        return None;
    }
    let socket = bind_asas_udp(if bind.is_ipv4() { bind } else { SocketAddr::from(([0; 4], 0)) }).ok()?;
    socket.set_nonblocking(true).ok()?;
    let result = novovm_network::novorudp::stun::before_handshake_with_handoff(&socket).await;
    if std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1")) {
        eprintln!("ASAS binding {} {}", socket.local_addr().ok()?.port(), result.as_ref().map_or(0, |(a, _)| a.port()));
    }
    let (addr, handoff) = result?;
    let at = Instant::now();
    mapping.set((addr, at)).ok()?;
    Some((socket, addr, at, handoff))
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
    use std::{io, net::Ipv4Addr, os::windows::io::AsRawSocket};
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::{
            setsockopt, IpDadStatePreferred, WSAGetLastError, AF_INET, IPPROTO_IP, IP_UNICAST_IF,
            SOCKADDR_IN,
        },
    };
    let mut size = 15_360u32;
    let mut candidates = Vec::new();
    for _ in 0..3 {
        let mut storage = vec![0u64; (size as usize).div_ceil(8)];
        let mut ptr = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the aligned buffer owns all linked entries for this iteration.
        // Only copy indices, metrics and IPv4 values out of it.
        unsafe {
            let err = GetAdaptersAddresses(
                AF_INET as u32,
                GAA_FLAG_INCLUDE_GATEWAYS,
                std::ptr::null(),
                ptr,
                &mut size,
            );
            if err == ERROR_BUFFER_OVERFLOW {
                continue;
            }
            if err != 0 {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            while let Some(adapter) = ptr.as_ref() {
                ptr = adapter.Next;
                if adapter.OperStatus != IfOperStatusUp || adapter.FirstGatewayAddress.is_null() {
                    continue;
                }
                let index = adapter.Anonymous1.Anonymous.IfIndex;
                let mut row = MIB_IF_ROW2 {
                    InterfaceIndex: index,
                    ..Default::default()
                };
                // HardwareInterface is bit zero of InterfaceAndOperStatusFlags.
                if index == 0
                    || GetIfEntry2(&mut row) != 0
                    || row.InterfaceAndOperStatusFlags._bitfield & 1 == 0
                {
                    continue;
                }
                let mut addr = adapter.FirstUnicastAddress;
                while let Some(item) = addr.as_ref() {
                    addr = item.Next;
                    let raw = item.Address.lpSockaddr;
                    if item.DadState != IpDadStatePreferred
                        || raw.is_null()
                        || item.Address.iSockaddrLength < std::mem::size_of::<SOCKADDR_IN>() as i32
                        || (*raw).sa_family != AF_INET
                    {
                        continue;
                    }
                    let ip = Ipv4Addr::from(
                        (*raw.cast::<SOCKADDR_IN>())
                            .sin_addr
                            .S_un
                            .S_addr
                            .to_ne_bytes(),
                    );
                    if !ip.is_link_local() && !ip.is_loopback() && !ip.is_unspecified() {
                        candidates.push((adapter.Ipv4Metric, index, ip));
                    }
                }
            }
        }
        break;
    }
    candidates.sort_unstable();
    let mut failure = io::Error::from(io::ErrorKind::AddrNotAvailable);
    for (_, index, ip) in candidates {
        let socket = match create(ip) {
            Ok(socket) => socket,
            Err(e) => {
                failure = e;
                continue;
            }
        };
        // SAFETY: live socket and a network-order DWORD valid throughout the call.
        unsafe {
            if setsockopt(
                socket.as_raw_socket() as _,
                IPPROTO_IP,
                IP_UNICAST_IF,
                index.to_be_bytes().as_ptr(),
                4,
            ) == 0
            {
                return Ok(socket);
            }
            failure = io::Error::from_raw_os_error(WSAGetLastError());
        }
    }
    Err(failure)
}

#[cfg(windows)]
mod physical_relay;

/// Start discovery only on silent retransmission or transport unavailability.
pub async fn serve_client(config: &ClientConfigV1) -> Result<()> {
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
    let candidates = direct_candidates(config.server_address, path.as_deref());
    let hint = path.map(|p| p.with_extension("locator"));
    // Age is a scheduling hint only. An old private endpoint without recent
    // signed routing material need not block the start of discovery.
    let race_stale = config.carrier_fallback && config.server_address.is_none()
        && last.is_some()
        && hint.as_ref().is_some_and(|p| {
            // Set up the physical relay concurrently with a paired probe.
            // The file is only a scheduling hint; verify it before use.
            p.with_extension("pairing").is_file() || p.metadata().and_then(|m| m.modified()).ok()
                .and_then(|time| time.elapsed().ok())
                .is_none_or(|age| age >= Duration::from_secs(30))
        });
    let cached = last.or(config.server_address);
    // Poll UDP first. Fresh or explicit routes keep the retransmission gate.
    let (retry_tx, retry_rx) = tokio::sync::oneshot::channel();
    let probe_config = config.clone();
    let probe_key = identity.clone();
    let mut cached_flight = RecoveryFlight::default();
    if race_stale && config.bind_address.is_ipv4() && config.bind_address.port() == 0 {
        if let Some((_, Some(port))) = direct_hint_path(config, identity.public_key())
            .as_deref().and_then(direct_socket_hint)
            .filter(|(peer, _)| peer.is_ipv4() && Some(*peer) == last)
        {
            cached_flight.ipv4 = novovm_network::novorudp::stun::bind_after_restart(
                config.bind_address, Some(port), |bind| {
                    #[cfg(windows)]
                    if bind.ip().is_unspecified()
                        && std::env::var_os("ACODE_PHYSICAL_UDP").as_deref() == Some(std::ffi::OsStr::new("1"))
                    {
                        return Ok(bind_physical_ipv4(|ip| UdpSocket::bind((ip, bind.port())))?);
                    }
                    Ok(bind_asas_udp(bind)?)
                },
            ).ok();
        }
    }
    let paired_ready_signal = cached_flight.changed.clone();
    let mut probe = Box::pin(async move {
        let mut retry = Some(retry_tx);
        use novovm_network::{adaptive::*, policy::{Policy, RouteGate}};
        // The validated ASAS profile allows direct dialing of this pinned server.
        // Only local ordinals enter the planner. Never train on a UDP reply.
        let mut gate = RouteGate::default();
        let generation = gate.reconfigure(Policy::DirectAllowed)?;
        let context = NetworkContext { scope: ScopeId::new()?, generation, kind: NetworkKind::Unknown };
        let routes: Vec<_> = (0..candidates.len())
            .map(|i| Candidate { id: i as u32, strategy: Strategy::UdpDirect }).collect();
        let mut history = History::default();
        let mut planner = Planner::new(context, &routes, CACHED_OFFER_WINDOW * 2, Instant::now())?;
        while let Some(attempt) = planner.next(&mut history, &gate, Instant::now())? {
            let addr = candidates[attempt.candidate.id as usize];
            let result = ClientOwnerV1::probe_native_transport(
                &probe_config,
                probe_key.clone(),
                addr,
                CACHED_OFFER_WINDOW.min(attempt.remaining),
                race_stale.then_some(&mut cached_flight),
                false,
                &mut retry,
            )
            .await;
            match result {
                Ok(client) => return Ok((client, addr)),
                Err(error) if error.is::<NativePathUnavailable>() => {
                    if cached_flight.changed.load(std::sync::atomic::Ordering::Acquire) { break; }
                    if Instant::now() >= attempt.deadline { break; }
                    planner.finish(&mut history, &gate, attempt.token, Feedback::TransportFailure, Instant::now())?;
                }
                Err(error) => return Err(error),
            }
        }
        Err(anyhow::Error::new(NativePathUnavailable))
    });
    let mut ready = None;
    tokio::select! {
        biased;
        result = &mut probe => match result {
            Ok((mut client, addr)) => {
                client.login(config, config.uca.as_ref().context("cached route requires UCA")?, &identity).await?;
                remember_direct(config, identity.public_key(), addr);
                if Some(addr) == config.server_address {
                    eprintln!("ASAS B transport selected: native-udp (explicit authenticated route)");
                } else {
                    eprintln!("ASAS B transport selected: native-udp (cached authenticated route)");
                }
                return client.serve_stdio().await;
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
    // Service identity is separate from the short-lived route cache. A proof
    // is scoped by local UCA/device, domain and pinned service key.
    let proof = hint.as_ref().map(|path| path.with_extension("pairing"));
    let mut paired = None;
    if config.uca.is_some() && config.carrier_fallback {
        use std::io::Read;
        if let Some(path) = &proof {
            if let Ok(file) = std::fs::File::open(path) {
                let mut bytes = Vec::new();
                file.take(MAX_WIRE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
                paired = discovery.paired_transport_key_v1(&bytes, &config.server_key, &identity).ok();
            }
        }
    }
    let prior = hint.as_ref().and_then(|path| {
        use std::io::Read;
        let mut bytes = Vec::new();
        let file = std::fs::File::open(path).ok()?;
        file.take(MAX_WIRE_BYTES as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if paired.is_none() && config.uca.is_some() && config.carrier_fallback {
            if let Ok(key) = discovery.paired_transport_key_v1(&bytes, &config.server_key, &identity) {
                paired = Some(key);
                if let Some(path) = &proof { save_hint(path.clone(), &bytes); }
            }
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
    let endpoint = {
        let bind = async {
            let settings = config.fallback_config(discovery)?;
            #[cfg(windows)]
            let settings = {
                let mut settings = settings;
                if std::env::var_os("ACODE_PHYSICAL_UDP").as_deref() == Some(std::ffi::OsStr::new("1")) {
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
                ready = Some(connected);
                None
            }
            result = &mut bind => Some(result),
        };
        // A failed bind must not discard a challenged UDP session. With a
        // signed locator there is no directory read to overlap with the probe.
        if ready.is_none() && (prior.is_some() || bound.as_ref().is_some_and(Result::is_err)) {
            ready = Some(probe.as_mut().await);
        }
        let paired_ready = paired.is_some() && prior.is_none() && config.carrier_fallback
            && bound.as_ref().is_some_and(Result::is_ok);
        if let Some(result) = if paired_ready { None } else { ready.take() } {
            match result {
                Ok((mut client, addr)) => {
                    client
                        .login(
                            config,
                            config.uca.as_ref().context("cached route requires UCA")?,
                            &identity,
                        )
                        .await?;
                    remember_direct(config, identity.public_key(), addr);
                    eprintln!("ASAS B transport selected: native-udp (during carrier bind)");
                    return client.serve_stdio().await;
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
                    let contact = paired.filter(|_| scope.is_relay_only() && prior.is_none());
                    let invited = contact.is_some();
                    let mut selected = None;
                    let record = if let Some((record, bytes)) = prior {
                        consumed = hint.map(|path| (path, bytes));
                        eprintln!("route-ms signed-cache={}", started.elapsed().as_millis());
                        record
                    } else {
                        let lookup = async {
                            if let Some(key) = contact {
                                let (fresh, lane, observer, pending) = tokio::time::timeout(DEADLINE,
                                    discovery.request_paired_invitation_v1(scope, Instant::now() + DEADLINE, key, &config.server_key, &identity)
                                ).await.context("paired offer deadline")??;
                                eprintln!("route-ms live-invitation={}", started.elapsed().as_millis());
                                return Ok((fresh, Some((lane, observer, pending))));
                            }
                            eprintln!("route-ms discovery-start={}", started.elapsed().as_millis());
                            // A cold relay-only session has no direct alternative.
                            // Give it the same bounded recovery as a stale dial hint.
                            discovery.lookup_service(scope, &identity, &config.server_key,
                                cached.is_some() || scope.is_relay_only()).await.map(|r| (r, None))
                        };
                        let (record, stream) = if cached.is_some() {
                            // The owner may resume on its last address before a fresh
                            // locator propagates. Race only transport work, never login
                            // or application IPC.
                            let probe = async move {
                                match ready { Some(result) => result, None => probe.await }
                            };
                            tokio::pin!(probe);
                            let mut lookup = Box::pin(lookup);
                            let (result, resolved) = tokio::select! {
                                biased;
                                result = &mut probe => (result, None),
                                record = &mut lookup => {
                                    // Only a fresh, signed invitation on the paired
                                    // stream can end a silent stale-address flight.
                                    // The UDP owner still finishes a challenge and
                                    // propagates a rejection before any login.
                                    if race_stale && matches!(&record, Ok((_, Some(_)))) {
                                        paired_ready_signal.store(true, std::sync::atomic::Ordering::Release);
                                    }
                                    (probe.await, Some(record))
                                }
                            };
                            match result {
                                Ok((mut client, addr)) => {
                                    drop(lookup);
                                    client.login(&config, config.uca.as_ref().context("cached route requires UCA")?, &identity).await?;
                                    remember_direct(&config, identity.public_key(), addr);
                                    eprintln!("route-ms recovered-during-discovery={}", started.elapsed().as_millis());
                                    eprintln!("ASAS B transport selected: native-udp (cached authenticated route)");
                                    if let Some(key) = contact {
                                        return client.serve_io_upgrading(
                                            BufReader::new(tokio::io::stdin()), tokio::io::stdout(),
                                            Some(NativeRecovery {
                                                config: &config, identity: &identity, scope,
                                                address: Some(addr), expires: None, sequence: 0,
                                                paired_lane: true, paired_key: Some(key), published_native: false,
                                            }), None, Startup::default(),
                                        ).await;
                                    }
                                    return client.serve_stdio().await;
                                }
                                Err(err) if err.is::<NativePathUnavailable>() => match resolved {
                                    Some(record) => record,
                                    None => lookup.await,
                                },
                                Err(err) => return Err(err.context(ClientFailureStage::Transport)),
                            }
                        } else {
                            lookup.await
                        }.context(ClientFailureStage::Discovery)?;
                        selected = stream;
                        if !invited {
                            if let Some(path) = hint {
                                save_locator(path, &record, discovery.pins());
                            }
                        }
                        record
                    };
                    let restore_hint = || {
                        if let Some((path, bytes)) = consumed {
                            if wall_ms().is_ok_and(|now| locator_covers_probe(now, record.expires_at_ms, config.carrier_fallback)) {
                                write_hint(path, &bytes, false);
                            }
                        }
                    };
                    ensure!(
                        wall_ms()? < record.expires_at_ms,
                        ClientFailureStage::Discovery
                    );
                    eprintln!("route-ms verified-record={}", started.elapsed().as_millis());
                    let native = if invited { None } else { novovm_network::product_service_lease::NativeMailboxEndpointV7::from_record(&record)? };
                    // Use only the signed native endpoint, never infer UDP addresses from a carrier.
                    let has_backup = carrier_fallback_route(&config, &record).is_ok();
                    if let Some(addr) = native.as_ref().map(|route| route.address).filter(|addr| {
                        !has_backup || (Some(*addr) != cached && Some(*addr) != config.server_address)
                    }) {
                        eprintln!("route-ms native-probe={}", started.elapsed().as_millis());
                        if let Some(mut client) = ClientOwnerV1::try_discovered_native(&config, &identity, addr, has_backup).await? {
                            ensure!(wall_ms()? < record.expires_at_ms, ClientFailureStage::Discovery);
                            eprintln!("ASAS B transport selected: native-udp");
                            if let Some(uca) = &config.uca {
                                client.login(&config, uca, &identity).await?;
                                restore_hint();
                                remember_direct(&config, identity.public_key(), addr);
                            }
                            // Login or IPC failure must never replay on a carrier.
                            return client.serve_stdio().await;
                        }
                    }
                    let address = carrier_fallback_route(&config, &record)?;
                    let relay_config = if scope.is_relay_only() {
                        None
                    } else {
                        Some(discovery.carrier_config()?.with_relay_only()?)
                    };
                    let serve = async |carrier: &novovm_network::iroh_transport::IrohScopeV1| -> Result<()> {
                        ensure!(carrier.is_relay_only(), ClientFailureStage::Transport);
                        ensure!(wall_ms()? < record.expires_at_ms, ClientFailureStage::Discovery);
                        let (stream, path, pending) = match selected {
                            Some((stream, path, pending)) => (stream, path, Some(pending)),
                            None => {
                                let lane = carrier.connect(&address).await.context(ClientFailureStage::Transport)?;
                                let path = lane.path_observer();
                                (lane.into(), path, None)
                            }
                        };
                        eprintln!("route-ms carrier-stream={}", started.elapsed().as_millis());
                        let mut moved = None;
                        let mut stdin = BufReader::new(tokio::io::stdin());
                        let mut startup = Startup::default();
                        // The fresh signed service selection is already verified. Measure
                        // the one physical socket while establishing the bound channel;
                        // never wait for STUN, disclose a grant, or start a second login.
                        let mapping = std::sync::OnceLock::new();
                        let connect = async {
                            let mut client = ClientOwnerV1::connect_carrier(&config, &identity, stream, pending).await?;
                            eprintln!("route-ms carrier-auth={}", started.elapsed().as_millis());
                            if let Some(uca) = &config.uca {
                                startup.announced = std::env::var_os("ASAS_DISCOVERY_PARK_V1").as_deref()
                                    == Some(std::ffi::OsStr::new("1"));
                                if startup.announced {
                                    eprintln!("ASAS discovery ready v1");
                                }
                                startup.health = client.login_with_mapping(&config, uca, &identity, Some(&mapping),
                                    startup.announced.then_some(&mut stdin), LoginPath::Initial).await?;
                            }
                            Ok::<_, anyhow::Error>(client)
                        };
                        let (mut client, binding) = {
                            tokio::pin!(connect);
                            tokio::select! {
                                biased;
                                candidate = measure_binding(config.bind_address, &mapping), if config.uca.is_some() =>
                                    (connect.await?, candidate),
                                result = &mut connect => (result?, None),
                            }
                        };
                        if config.uca.is_some() {
                            restore_hint();
                            eprintln!("route-ms carrier-login={}", started.elapsed().as_millis());
                            // A port update is a probe hint, never a reason to hold up
                            // capabilities on an already authenticated connection.
                            moved = cached.and_then(|prev| moved_listener(prev, client.login.as_ref()?));
                        }
                        eprintln!("ASAS B transport selected: authorized-carrier-fallback");
                        use novovm_network::iroh_transport::IrohSelectedPathV1;
                        let mut previous = None;
                        let observe = async {
                            loop {
                                let kind = match path.selected() {
                                    Some(IrohSelectedPathV1::Direct { remote_address, .. })
                                        if novovm_network::endpoint_observation::is_public_observed_endpoint_v2(remote_address) =>
                                            if remote_address.is_ipv6() { "public-ipv6" } else { "public-ipv4" },
                                    Some(IrohSelectedPathV1::Direct { .. }) => "nonpublic",
                                    Some(IrohSelectedPathV1::Relay { .. }) => "relay",
                                    None => "unknown",
                                };
                                if previous != Some(kind) {
                                    eprintln!("ASAS selected carrier path: {kind}");
                                    previous = Some(kind);
                                }
                                tokio::time::sleep(Duration::from_secs(2)).await;
                            }
                        };
                        tokio::select! {
                            result = client.serve_io_upgrading(
                                stdin, tokio::io::stdout(),
                                Some(NativeRecovery {
                                    config: &config,
                                    identity: &identity,
                                    scope,
                                    address: native.as_ref().map(|n| n.address).or(moved).or(cached),
                                    expires: native.as_ref().map(|_| record.expires_at_ms),
                                    sequence: if invited { 0 } else { record.sequence },
                                    paired_lane: invited || (paired.is_some() && scope.is_relay_only() && native.is_none()),
                                    paired_key: paired,
                                    published_native: native.is_some(),
                                }),binding, startup,
                            ) => result.context(ClientFailureStage::Stdio),
                            _ = observe => unreachable!(),
                        }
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
    let closed = if result.as_ref().is_err_and(|e| matches!(e.downcast_ref::<ClientFailureStage>(), Some(ClientFailureStage::Discovery))) {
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
            if let Some(addr) = config.server_address {
                remember_direct(config, key.public_key(), addr);
            }
        }
        Ok(owner)
    }
    async fn try_discovered_native(
        config: &ClientConfigV1,
        identity: &novovm_network::product_overlay::TransportIdentity,
        route: SocketAddr,
        has_backup: bool,
    ) -> Result<Option<Self>> {
        match Self::probe_native_transport(
            config,
            identity.clone(),
            route,
            native_probe_budget(has_backup),
            None,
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
        mut recovery: Option<&mut RecoveryFlight>,
        temporary_first: bool,
        retry: &mut Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<Self> {
        if let Some(flight) = recovery.as_deref_mut() {
            flight.silent = false;
            flight.challenged_timeout = false;
        }
        let mut bind = config.bind_address;
        if bind.ip().is_unspecified() && bind.is_ipv4() != address.is_ipv4() {
            bind = if address.is_ipv4() {
                SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), bind.port())
            } else {
                SocketAddr::new(std::net::Ipv6Addr::UNSPECIFIED.into(), bind.port())
            };
        }
        ensure!(
            bind.is_ipv4() == address.is_ipv4(),
            "native discovery bind family differs"
        );
        // Preserve explicit bindings. A matching port lets the listener owner
        // open a return path before an ephemeral client has sent its first offer.
        let socket = if bind.port() == 0
            && address.is_ipv6()
            && address.port() >= 1024
            && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(address)
        {
            #[cfg(all(windows, feature = "iroh-transport"))]
            let source = if bind.ip().is_unspecified() {
                // On a changed destination keep the source learned by the remote
                // listener. Rotate only after silence from the same destination.
                novovm_network::endpoint_observation::native_ipv6_source_preference(
                    address,
                    temporary_first,
                )
                .unwrap_or(bind.ip())
            } else {
                bind.ip()
            };
            #[cfg(not(all(windows, feature = "iroh-transport")))]
            let source = bind.ip();
            let primary = UdpSocket::bind(SocketAddr::new(source, address.port()));
            eprintln!(
                "ASAS native source preference={} bind={}",
                if temporary_first {
                    "temporary"
                } else {
                    "stable"
                },
                if primary.is_ok() {
                    "preferred"
                } else {
                    "alternate-required"
                }
            );
            // A local address can disappear between interface selection and
            // bind. Prefer another public source on the same observed port.
            #[cfg(all(windows, feature = "iroh-transport"))]
            let primary = primary.or_else(|error| {
                if bind.ip().is_unspecified()
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::AddrInUse
                    )
                {
                    if let Some(next) =
                        novovm_network::endpoint_observation::native_ipv6_source_excluding(
                            address,
                            temporary_first,
                            Some(source),
                        )
                    {
                        return UdpSocket::bind(SocketAddr::new(next, address.port()));
                    }
                }
                Err(error)
            });
            primary.or_else(|_| bind_asas_udp(bind))
        } else if let Some(flight) = recovery
            .as_deref_mut()
            .filter(|_| bind.is_ipv4() && bind.port() == 0)
        {
            // A fresh port per offer would invalidate a return path while
            // the authenticated carrier is waiting for a new signed locator.
            if flight.ipv4.is_none() {
                flight.ipv4 =
                    Some(bind_asas_udp(bind).map_err(|error| native_io_error(error.into()))?);
            }
            flight
                .ipv4
                .as_ref()
                .context("missing recovery socket")?
                .try_clone()
        } else {
            bind_asas_udp(bind)
        }
        .map_err(|error| native_io_error(error.into()))?;
        socket.set_nonblocking(true)?;
        let readiness = tokio::net::UdpSocket::from_std(socket.try_clone()?)?;
        let first_offer = Instant::now();
        let lifetime = if config.discovery.is_some() {
            budget.max(DISCOVERED_FLIGHT)
        } else {
            budget
        };
        let mut endpoint = NativeEndpoint::connect_clients(
            socket,
            key.clone(),
            vec![NativePeer {
                key: config.server_key.clone(),
                address,
            }],
            NativeHandshakeBudget {
                lifetime,
                retry: offer_retry(budget),
            },
            wall_ms()?,
            Instant::now(),
        )?;
        if let Some(handoff) = recovery.as_deref_mut()
            .filter(|_| address.is_ipv4() && bind.port() == 0)
            .and_then(|flight| flight.handoff.take()) {
            endpoint.accept_binding_handoff(handoff)?;
        }
        let mut link = NativeObjectLink::new(
            endpoint,
            vec![lane(STREAM, domain(), MAX_WIRE_BYTES * 2)?],
            NativeSendPolicy {
                window: NovoRudpWindowConfig::default(),
                pacing: NovoRudpPacingProfile::default(),
                ttl: DEADLINE,
            },
        )?;
        let trace = std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1"));
        let port = readiness.local_addr()?.port();
        let mut rejected = false;
        let mut challenged = false;
        let attempt = tokio::time::timeout(lifetime, async {
            let mut offers = 0usize;
            let mut io_failed = false;
            while link.session_id(0).is_none() {
                let report = link
                    .poll(wall_ms()?, Instant::now(), 64)
                    .map_err(native_io_error)?;
                // A stable UDP port can receive a retired session's delayed
                // ciphertext or Finished. The endpoint has already discarded
                // these. Keep the SAME flight alive for a valid pinned response.
                // A failed attempt with any rejection may never downgrade.
                if trace && (report.handshakes_sent + report.received_datagrams
                    + report.receive_errors + report.handshake_send_failures > 0) {
                    use novovm_network::novorudp::diagnostics::NativeRejectReasonV1;
                    if report.rejected > 0 {
                        // Only bounded counters, never packet contents or a peer address.
                        let counts = &report.rejection_reasons.counts;
                        eprintln!("ASAS rejected {} {} {} {}",
                            counts[NativeRejectReasonV1::Handshake as usize],
                            counts[NativeRejectReasonV1::NoSession as usize],
                            counts[NativeRejectReasonV1::SecureAuthentication as usize],
                            counts[NativeRejectReasonV1::SecureReplay as usize]);
                    }
                    eprintln!("ASAS udp {port} {} {} {} {} {} {} {} {}",
                        first_offer.elapsed().as_millis(), report.handshakes_sent,
                        report.received_datagrams, report.rejected,
                        report.rejection_reasons.counts[NativeRejectReasonV1::UnknownSource as usize],
                        report.receive_errors, report.handshake_send_failures,
                        u8::from(report.handshake_challenge_received));
                }
                rejected |= report.rejected != 0;
                if !challenged && report.handshake_challenge_received {
                    challenged = true;
                    eprintln!("route-ms udp-challenge={}", first_offer.elapsed().as_millis());
                }
                io_failed |= report.receive_errors > 0 || report.handshake_send_failures > 0;
                offers = offers.saturating_add(report.handshakes_sent);
                if offers >= 2 && !challenged && !rejected && link.session_id(0).is_none() {
                    if let Some(tx) = retry.take() {
                        let _ = tx.send(());
                    }
                }
                let superseded = recovery.as_ref().is_some_and(|flight| flight.changed.load(std::sync::atomic::Ordering::Acquire));
                if !challenged && (superseded || first_offer.elapsed() >= budget) && link.session_id(0).is_none() {
                    if let Some(flight) = recovery.as_deref_mut() {
                        flight.silent = offers > 0 && !superseded && !rejected && !io_failed;
                    }
                    return Err(anyhow::Error::new(NativePathUnavailable));
                }
                if report.handshake_send_failures > 0 {
                    if report.handshake_transport_unavailable == report.handshake_send_failures {
                        if let Some(flight) = recovery.as_deref_mut() {
                            flight.ipv4 = None;
                        }
                        return Err(anyhow::Error::new(NativePathUnavailable));
                    }
                    anyhow::bail!("native send failed without a network-unavailable classification; no carrier downgrade");
                }
                if report.handshakes_sent == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await;
        if rejected && !matches!(attempt, Ok(Ok(()))) {
            anyhow::bail!("native handshake rejected; no carrier downgrade");
        }
        // Only an expired transport flight, never a protocol or login error.
        if clean_challenge_timeout(attempt.is_err(), challenged, rejected) {
            if let Some(flight) = recovery {
                flight.challenged_timeout = true;
            }
        }
        attempt.map_err(|error| anyhow::Error::new(error).context(NativePathUnavailable))??;
        ensure!(
            link.peer_id(0)? == config.server_id(),
            "A node pin mismatch"
        );
        eprintln!(
            "route-ms udp-handshake={}",
            first_offer.elapsed().as_millis()
        );
        let application = NativeApplicationClientV1::attach(&mut link, 0, STREAM, domain())?;
        let owner = Self {
            link,
            application,
            readiness: Readiness::Udp(readiness),
            pulse_timeout: None,
            native_continuation: false,
            login: None,
        };
        Ok(owner)
    }
}
impl<'a> ClientOwnerV1<'a> {
    async fn connect_carrier(
        config: &ClientConfigV1,
        identity: &novovm_network::product_overlay::TransportIdentity,
        mut stream: CarrierStreamV1<'a>,
        pending: Option<novovm_network::bound_session::peer_time::PendingPeerTimeV8>,
    ) -> Result<Self> {
        let (channel, _) = if let Some(selection) = pending {
            novovm_network::bound_session::peer_time::finish_mailbox_native_v8(
                &mut stream, identity, config.server_key.clone(), selection,
                &mut HandshakeReplayCacheV1::new(8), &mut |_, _| Ok(()),
            ).await
        } else { authenticate_mailbox_native_v8(
            &mut stream,
            identity,
            config.server_key.clone(),
            Instant::now() + DEADLINE,
            &mut HandshakeReplayCacheV1::new(8),
            &mut |_, _| Ok(()),
        )
        .await }
        .context(ClientFailureStage::Transport)?;
        let (endpoint, pump) =
            ScopedCarrierPump::attach(stream, channel, vec![STREAM]).await?;
        let mut link = NativeObjectLink::new(
            endpoint,
            vec![lane(STREAM, domain(), MAX_WIRE_BYTES * 2)?],
            NativeSendPolicy::reliable_carrier_v1(DEADLINE),
        )?;
        ensure!(
            link.peer_id(0)? == config.server_id(),
            "discovered A node pin differs"
        );
        let application = NativeApplicationClientV1::attach(&mut link, 0, STREAM, domain())?;
        Ok(Self {
            link,
            application,
            readiness: Readiness::Carrier(pump),
            pulse_timeout: None,
            native_continuation: false,
            login: None,
        })
    }
    // A fresh, signed selection can overlap the final idle check. No
    // application request or grant enters this phase. In particular we
    // don't subscribe twice when the existing connection answers late.
    async fn prepare_standby(
        route: NativeRecovery<'a>,
    ) -> Result<(Self, novovm_network::iroh_transport::IrohPathObserverV1)> {
        let cfg = route.config;
        ensure!(route.paired_lane && route.scope.is_relay_only() && cfg.carrier_fallback,
            "standby requires a paired relay");
        let key = route.paired_key.context("missing paired endpoint")?;
        let discovery = cfg.discovery.as_ref().context("missing paired discovery")?;
        let (record, stream, observer, pending) = discovery.request_paired_invitation_v1(
            route.scope, Instant::now() + DEADLINE, key, &cfg.server_key, route.identity,
        ).await?;
        ensure!(carrier_fallback_route(cfg, &record)?.endpoint_key == key, "standby endpoint changed");
        let next = Self::connect_carrier(cfg, route.identity, stream, Some(pending)).await?;
        ensure!(wall_ms()? < record.expires_at_ms, "standby invitation expired");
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
        let caps = next.login_with_mapping(cfg, uca, route.identity, None, None, LoginPath::Standby)
            .await?.context("standby subscription missing")?;
        let login = next.login.as_ref().context("standby login missing")?;
        ensure!(caps.get("ucaLogin") == Some(login)
            && standby_matches(expected, login, worker, &caps), "standby binding changed");
        ensure!(matches!(observer.selected(), Some(IrohSelectedPathV1::Relay { .. })),
            "standby is not relayed");
        Ok(next)
    }

    async fn replace_standby(
        route: NativeRecovery<'a>,
        expected: Value,
        worker: Value,
    ) -> Result<Self> {
        tokio::time::timeout(DEADLINE, async {
            let prepared = Self::prepare_standby(route).await?;
            Self::admit_standby(route, prepared, &expected, &worker).await
        }).await.context("standby replacement timed out")?
    }
    async fn login(
        &mut self,
        config: &ClientConfigV1,
        uca: &ClientUcaV1,
        key: &novovm_network::product_overlay::TransportIdentity,
    ) -> Result<()> {
        self.login_with_mapping(config, uca, key, None, None, LoginPath::Initial).await.map(|_| ())
    }
    async fn login_with_mapping(
        &mut self,
        config: &ClientConfigV1,
        uca: &ClientUcaV1,
        key: &novovm_network::product_overlay::TransportIdentity,
        mapping: Option<&std::sync::OnceLock<(SocketAddr, Instant)>>,
        stdin: Option<&mut BufReader<tokio::io::Stdin>>,
        path: LoginPath,
    ) -> Result<Option<Value>> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use novovm_protocol::asas_login::{application_id, LoginChallengeV1, CONTEXT};
        let number = uca.uca_number.as_deref().context("numeric UCA required")?;
        novovm_protocol::uca_number::parse_identity_number(number)?;
        let fixed_subscription = path != LoginPath::Initial;
        let mut begin = json!({"identity":uca.identity,"uca_number":number,"compactChallenge":1});
        if path == LoginPath::NativeWithCarrierKey {
            ensure!(matches!(self.readiness, Readiness::Udp(_)), "expected native handoff");
            begin["carrierDevice"] = json!(crate::asas_route::auth::key_ref(key.public_key())?);
        } else {
            begin["public_key"] = STANDARD.encode(key.public_key()).into();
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
        let challenge: LoginChallengeV1 = novovm_network::native_application::decode_login_challenge(
            reply.context(ClientFailureStage::LoginBegin)?,
        ).context(ClientFailureStage::ChallengeDecode)?;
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
        let signature = key.sign(&bytes, CONTEXT).context(ClientFailureStage::ProofSigning)?;
        let mapping = mapping.and_then(|slot| slot.get())
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(15))
            .map(|(addr, _)| *addr);
        let mut input = json!({"signature64":STANDARD.encode(signature)});
        // If STUN is still pending, keep the normal capability exchange so
        // that its late result can still be offered on the same socket.
        let initial = fixed_subscription || (initial && mapping.is_some());
        if initial {
            input["initialHealth"] = 1.into();
            if fixed_subscription && matches!(self.readiness, Readiness::Udp(_)) {
                input["nativeReverseDial"] = 1.into();
                input["separateUdpPulses"] = 1.into();
                // Allow the new control frame to race the final response.
                // It carries no authorization or subscription state.
                self.application.authenticated_peer()?.enable_separate_udp_pulses();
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
        if mapping.is_none() {
            if let Some(obj) = response.as_object_mut() {
                obj.remove("privateBinding");
            }
        }
        let mut health = response.as_object_mut().and_then(|obj| obj.remove("initialHealth"));
        ensure!(initial == health.is_some(), ClientFailureStage::CompletionBinding);
        if matches!(self.readiness, Readiness::Carrier(_)) {
            if let Some(obj) = health.as_mut().and_then(Value::as_object_mut) {
                obj.remove("nativeIdlePulse");
                obj.remove("nativeIdlePulseMs");
            }
        }
        self.native_continuation = matches!(self.readiness, Readiness::Carrier(_))
            && response.as_object_mut().and_then(|v| v.remove("nativeContinuation")) == Some(1.into());
        self.login = Some(response);
        Ok(health)
    }
    fn continuation_source(&self) -> Option<novovm_network::native_application::AuthenticatedApplicationPeerV1> {
        if !self.native_continuation || !matches!(self.readiness, Readiness::Carrier(_)) {
            return None;
        }
        self.application.authenticated_peer().ok().cloned()
    }

    async fn subscribe_native(
        &mut self, config: &ClientConfigV1, uca: &ClientUcaV1,
        key: &novovm_network::product_overlay::TransportIdentity, path: LoginPath,
        source: Option<&novovm_network::native_application::AuthenticatedApplicationPeerV1>,
    ) -> Result<Option<Value>> {
        let Some(carrier) = source else {
            return self.login_with_mapping(config, uca, key, None, None, path).await;
        };
        let peer = self.application.authenticated_peer()?.clone();
        let channels = peer.native_continuation(carrier)?;
        peer.enable_separate_udp_pulses();
        let health = self.request("login_resume", json!(channels)).await?;
        ensure!(peer.native_continuation(carrier)? == channels
            && health["ucaLogin"]["status"] == "authenticated"
            && health["nativeReversePulse"] == 1, "native continuation retired");
        self.login = Some(health["ucaLogin"].clone());
        Ok(Some(health))
    }

    pub(crate) async fn request(&mut self, operation: &str, input: Value) -> Result<Value> {
        ensure!(
            [
                "capabilities",
                "submit",
                "events",
                "result",
                "cancel",
                "claude_input",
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
        let trace_auth = matches!(operation, "login_begin" | "login_complete" | "login_resume")
            && std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1"));
        let path = if matches!(self.readiness, Readiness::Udp(_)) { "udp" } else { "carrier" };
        let payload = serde_json::to_vec(&json!({"operation":operation,"input":input}))?;
        ensure!(payload.len() < IPC_LIMIT, "B request bound");
        self.application.begin(&payload, Instant::now())?;
        // Admit the first flight before polling the link. Otherwise the first
        // poll only drains old traffic and the new job waits for a read/timer.
        // The application's sent flag still owns backpressure and deduplication.
        self.application.progress(&mut self.link, Instant::now())?;
        if trace_auth { eprintln!("ASAS auth {path} {operation} queued"); }
        let mut peek = vec![0; 65536];
        loop {
            let now = Instant::now();
            let _ = self.link.poll(wall_ms()?, now, 64)?;
            if self.pulse_timeout.is_some() {
                self.application.probe_idle_subscription(&mut self.link, now)?;
            }
            if let Some(bytes) = self.application.poll_subscribed(&mut self.link, now)? {
                if trace_auth { eprintln!("ASAS auth {path} {operation} reply"); }
                let mut value: Value = serde_json::from_slice(&bytes)?;
                if operation == "capabilities" {
                    if matches!(self.readiness, Readiness::Carrier(_)) {
                        if let Some(obj) = value.as_object_mut() {
                            obj.remove("nativeIdlePulse");
                            obj.remove("nativeIdlePulseMs");
                        }
                    }
                    if subscribe && value["nativeIdlePulse"] == 1 {
                        if value.as_object_mut().unwrap().remove("nativeReversePulse") == Some(1.into()) {
                            self.application.authenticated_peer()?.enable_idle_pulse();
                        }
                        self.pulse_timeout =
                            Some(pulse_deadline(value["nativeIdlePulseMs"].as_u64()));
                        value.as_object_mut().unwrap().remove("nativeIdlePulseMs");
                        value.as_object_mut().unwrap().remove("nativeIdlePulse");
                        eprintln!("ASAS native idle pulse negotiated");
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
                return Ok(value);
            }
            tokio::select! {
                result = self.readiness.progress(&mut peek) => { result?; },
                _ = tokio::time::sleep(Duration::from_millis(10)) => {},
            }
        }
    }
    // The real carrier continues serving the workspace while the candidate
    // proves both directions. Use only the already negotiated idle pulses.
    async fn qualify_native(&mut self, route: Option<NativeRecovery<'_>>, recovering: bool) -> Result<bool> {
        use novovm_network::native_application::PULSE_INTERVAL;
        let mut trial = self.application.begin_pulse_trial(recovering)?;
        let end = Instant::now() + self.pulse_timeout.context("pulse not negotiated")?;
        let mut rejected = false;
        let mut peek = vec![0; 65536];
        loop {
            let now = Instant::now();
            if now >= end || !route.map_or(Ok(true), |r| r.current())? {
                ensure!(!rejected, "candidate rejected traffic during qualification");
                return Ok(false);
            }
            let report = self.link.poll(wall_ms()?, now, 64)?;
            // Transport has already discarded unrelated sources and replayed
            // ciphertext. Neither counts as a pulse nor as a denial by this peer.
            use novovm_network::novorudp::diagnostics::NativeRejectReasonV1 as Reason;
            let counts = &report.rejection_reasons.counts;
            let discarded = counts[Reason::UnknownSource as usize]
                .saturating_add(counts[Reason::SecureReplay as usize]);
            rejected |= report.rejected as u64 > discarded as u64;
            ensure!(self.application.poll_subscribed(&mut self.link, now)?.is_none(),
                "unexpected candidate reply");
            if self.application.poll_pulse_trial(&mut self.link, &mut trial, &report, now)? {
                if self.link.peer_last_authenticated(0).is_some_and(|t| t.elapsed() < PULSE_INTERVAL) {
                    return Ok(true);
                }
            }
            tokio::select! {
                result = self.readiness.progress(&mut peek) => result?,
                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
        }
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
        self.serve_io_upgrading(input, output, None, None, Startup::default()).await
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
        if !startup.announced && std::env::var_os("ASAS_DISCOVERY_PARK_V1").as_deref() == Some(std::ffi::OsStr::new("1"))
        {
            eprintln!("ASAS discovery ready v1");
        }
        // A completed login can start a private probe while the original
        // subscription is pending. Handoff still requires the same worker.
        let early = self.login.as_mut()
            .and_then(Value::as_object_mut)
            .and_then(|obj| obj.remove("privateBinding"))
            .and_then(|v| v.as_str()?.parse::<SocketAddr>().ok())
            .filter(|addr| binding.as_ref().is_some_and(|(_, own, at, _)| {
                at.elapsed() < Duration::from_secs(15) && addr.is_ipv4() && addr.ip() != own.ip()
                    && addr.port() >= 1024 && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(*addr)
            }));
        let can_overlap = early.is_some();
        let handoff_login = if matches!(self.readiness, Readiness::Carrier(_))
            && startup.health.as_mut().and_then(Value::as_object_mut)
                .and_then(|health| health.remove("carrierDeviceReference")) == Some(1.into()) {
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
        type Refresh = (SocketAddr, Instant, tokio::sync::oneshot::Sender<Option<SocketAddr>>);
        let (refresh_tx, mut refresh_rx) = tokio::sync::mpsc::channel::<Refresh>(1);
        let private = std::sync::Mutex::new(early.and_then(|addr| binding.take().map(|(socket, _, at, handoff)| (socket, addr, at, handoff))));
        let probe = async |recovery, mut wake: tokio::sync::watch::Receiver<()>, reuse: Option<(Self, bool, Value)>,
            source: Option<novovm_network::native_application::AuthenticatedApplicationPeerV1>| {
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
                    let mut wait = pulse / 4;
                    let started = Instant::now();
                    let discovery = cfg
                        .discovery
                        .as_ref()
                        .context(ClientFailureStage::Discovery)?;
                    let scope = route.scope;
                    // A lost live path gets the existing recovery budget once. Later
                    // notifications and periodic reads retain single-attempt semantics.
                    let returning = reuse.is_some();
                    let recovering = std::sync::atomic::AtomicBool::new(returning);
                    let lookup = || Box::pin(discovery.lookup_service(
                        scope, key, &cfg.server_key,
                        recovering.swap(false, std::sync::atomic::Ordering::Relaxed),
                    ));
                    // The native attempt was silent before carrier admission. A signed
                    // record can still be valid while its owner has changed networks.
                    // Keep one lookup across probe timeouts rather than restarting it.
                    let mut pending = None;
                    let mut refresh_at = started;
                    let mut immediate = false;
                    let mut flight = RecoveryFlight::default();
                    let mut paired_wake = reuse.is_none();
                    let mut last_exchange = None;
                    let mut pulses = pulse_tx.subscribe();
                    let mut repair = novovm_network::native_application::PairedPathRetry::default();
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
                            ensure!(same_authenticated_binding(login, &old_login), "UDP binding changed");
                            if old.qualify_native(None, true).await? {
                                let check = tokio::time::timeout(pulse * 2, old.request("capabilities",
                                    json!({"subscribeChanges":1, "acceptEditsCapability":1}))).await;
                                if let Ok(result) = check {
                                    let caps = result?;
                                    ensure!(standby_matches(login, &old_login, &worker, &caps)
                                        && old.application.authenticated_peer()?.session_id() == previous
                                        && old.link.session_id(0) == Some(previous), "UDP continuation changed");
                                    let addr = route.address.context("missing paired route")?;
                                    return Ok((old, worker, addr, route, wake, Some(previous)));
                                }
                            }
                        }
                        let Readiness::Udp(socket) = old.readiness else { anyhow::bail!("expected UDP") };
                        drop(old.link);
                        let socket = socket.into_std()?;
                        route.address = None;
                        route.expires = None;
                        if cfg.bind_address.port() == 0 && cfg.bind_address.ip().is_unspecified() {
                            let replacement = novovm_network::novorudp::stun::replace_paired_path(
                                &socket, || bind_asas_udp(SocketAddr::from(([0; 4], 0))), &refresh_tx,
                            ).await;
                            if let Some(candidate) = replacement {
                                *private.lock().expect("private candidate") = Some(candidate);
                            }
                        } else if let Some((addr, at, handoff)) =
                            novovm_network::novorudp::stun::refresh_paired_path(&socket, &refresh_tx).await
                        {
                            *private.lock().expect("private candidate") = Some((socket, addr, at, handoff));
                        } else {
                            flight.ipv4 = Some(socket);
                        }
                    }
                    if let Some((socket, addr, at, handoff)) = private.lock().ok().and_then(|mut v| v.take())
                    {
                        let remaining = Duration::from_secs(15).saturating_sub(at.elapsed());
                        if !remaining.is_zero() {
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
                            let sleep = match route.expires {
                                Some(until) if route.address.is_some() => wait
                                    .min(Duration::from_millis(until.saturating_sub(wall_ms()?))),
                                _ => wait,
                            };
                            let delay = tokio::time::sleep(sleep);
                            tokio::pin!(delay);
                            // Keep the directory stream moving during UDP backoff. A
                            // replacement must wake the probe before its old retry timer.
                            if let Some(read) = pending.as_mut() {
                                tokio::select! {
                                    _ = &mut delay => {},
                                    result = read => {
                                        pending = None;
                                        refresh_at = Instant::now() + pulse.max(wait);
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
                                            wait = pulse / 4;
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
                                if !std::mem::take(&mut paired_wake) {
                                    let failed_at = Instant::now();
                                    loop {
                                        tokio::select! {
                                            result = wake.changed() => {
                                                result.context("paired carrier closed")?;
                                                break;
                                            }
                                            result = pulses.changed() => {
                                                result.context("paired pulse subscription ended")?;
                                                let fresh = *pulses.borrow_and_update();
                                                let allowed = if flight.challenged_timeout {
                                                    repair.permits_after_flight(failed_at, fresh, DISCOVERED_FLIGHT)
                                                } else {
                                                    repair.permits(failed_at, fresh)
                                                };
                                                if allowed {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(last) = last_exchange {
                                    tokio::time::sleep(Duration::from_secs(2).saturating_sub(
                                        Instant::now().saturating_duration_since(last)
                                    )).await;
                                }
                                let now = Instant::now();
                                last_exchange = Some(now);
                                repair.attempted(now);
                                flight.challenged_timeout = false;
                                flight.handoff = None;
                                // Reserve the previous tuple until the exchange has
                                // finished. Never feed delayed fragments to a new flight.
                                let refreshed = if let Some(socket) = flight.ipv4.as_ref()
                                    .filter(|_| cfg.bind_address.port() == 0 && cfg.bind_address.ip().is_unspecified())
                                {
                                    novovm_network::novorudp::stun::replace_paired_path(
                                        socket, || bind_asas_udp(SocketAddr::from(([0; 4], 0))), &refresh_tx,
                                    ).await.map(|(fresh, addr, at, handoff)| {
                                        flight.ipv4 = Some(fresh);
                                        (addr, at, handoff)
                                    })
                                } else {
                                    let bind = cfg.bind_address;
                                    if bind.port() != 0 || (bind.is_ipv6() && !bind.ip().is_unspecified()) {
                                        break;
                                    }
                                    if flight.ipv4.is_none() {
                                        let socket = bind_asas_udp(if bind.is_ipv4() { bind } else { SocketAddr::from(([0; 4], 0)) })?;
                                        socket.set_nonblocking(true)?;
                                        flight.ipv4 = Some(socket);
                                    }
                                    let Some(socket) = flight.ipv4.as_ref() else { break };
                                    novovm_network::novorudp::stun::refresh_paired_path(socket, &refresh_tx).await
                                };
                                immediate = true;
                                if let Some((next, at, handoff)) = refreshed {
                                    flight.handoff = Some(handoff);
                                    let ttl = Duration::from_secs(15).saturating_sub(at.elapsed());
                                    route.address = Some(next);
                                    private_hint = Some((next, route.sequence, at));
                                    route.expires = Some(wall_ms()?.saturating_add(ttl.as_millis() as u64));
                                    eprintln!("ASAS probe refreshed");
                                }
                                continue;
                            }
                            if let Ok(record) = pending.take().unwrap_or_else(lookup).await {
                                route.refresh(&record)?;
                            }
                            if route.address.is_none() {
                                wait = (wait * 2).min(Duration::from_secs(30));
                                continue;
                            }
                            wait = pulse / 4;
                            refresh_at = Instant::now() + pulse;
                        }
                        let Some(addr) = route.address else { continue };
                        changed.store(false, std::sync::atomic::Ordering::Release);
                        let result = {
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
                            if !route.paired_lane && (pending.is_some() || Instant::now() >= refresh_at) {
                                let read = pending.get_or_insert_with(lookup);
                                tokio::select! {
                                    result = &mut attempt => result,
                                    record = read => {
                                        pending = None;
                                        refresh_at = Instant::now() + pulse.max(wait);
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
                                                wait = pulse / 4;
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
                                if std::mem::take(&mut private_retry)
                                    && (flight.silent || flight.challenged_timeout)
                                {
                                    // Both eligible failures end the previous flight.
                                    // Its delayed challenges must not enter the new
                                    // transcript. Bind before dropping the old socket,
                                    // then measure and dial on that same fresh socket.
                                    if let Some(socket) = flight.ipv4.as_ref() {
                                        tokio::time::sleep(Duration::from_secs(2).saturating_sub(started.elapsed())).await;
                                        let refreshed = if cfg.bind_address.port() == 0 && cfg.bind_address.ip().is_unspecified() {
                                            let new = novovm_network::novorudp::stun::replace_paired_path(
                                                socket, || bind_asas_udp(SocketAddr::from(([0; 4], 0))), &refresh_tx,
                                            ).await;
                                            flight.handoff = None;
                                            new.map(|(fresh, next, at, handoff)| {
                                                flight.ipv4 = Some(fresh);
                                                (next, at, handoff)
                                            })
                                        } else {
                                            novovm_network::novorudp::stun::refresh_paired_path(socket, &refresh_tx).await
                                        };
                                        if let Some((next, at, handoff)) = refreshed {
                                            flight.handoff = Some(handoff);
                                            let left = Duration::from_secs(15).saturating_sub(at.elapsed());
                                            route.address = Some(next);
                                            private_hint = Some((next, route.sequence, at));
                                            route.expires = Some(wall_ms()?.saturating_add(left.as_millis() as u64));
                                            refresh_at = Instant::now() + pulse;
                                            immediate = true;
                                            eprintln!("ASAS probe refreshed");
                                            continue;
                                        }
                                        route.address = None;
                                        private_hint = None;
                                    }
                                }
                                if route.paired_lane && (flight.silent || flight.challenged_timeout) {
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
                                if started.elapsed() >= pulse * 4 {
                                    wait = (wait * 2).min(Duration::from_secs(60));
                                }
                                continue;
                            }
                            Err(_) => {
                                if route.paired_lane { break; }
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
                                                return Err(anyhow::Error::new(NativePathUnavailable));
                                            }
                                            lookup()
                                        }
                                    };
                                    if let Ok(record) = read.await {
                                        if route.refresh(&record)? && replacement_after_retirement(addr, route.address) {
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
                                // Slow challenged handshakes may consume most of the
                                // private mapping lifetime. Measure on this same link
                                // while authenticating, never with a competing reader.
                                let measurement = private_hint.take().and_then(|(target, sequence, at)| {
                                    if target != addr || sequence != route.sequence {
                                        return None;
                                    }
                                    let observed = novovm_network::novorudp::stun::Mapping::default();
                                    direct.link.enable_binding_hints(observed.clone()).ok()?;
                                    Some((observed, at))
                                });
                                // Drive the fresh binding on the login socket. The carrier may
                                // confirm the same mapping while the native reply is in flight.
                                // Never restart login, or extend its original RPC deadline.
                                let health = {
                                    let renew = async {
                                        let (observed, at) = measurement?;
                                        // A quick handshake can still have a slow login.
                                        // No second measurement if login already finished.
                                        let delay = Duration::from_secs(5).saturating_sub(at.elapsed());
                                        if !delay.is_zero() { tokio::time::sleep(delay).await; }
                                        let start = Instant::now();
                                        let own = observed.refresh_local_candidate().await?;
                                        if own.ip() == addr.ip() || !own.is_ipv4() || own.port() < 1024 {
                                            return None;
                                        }
                                        let (reply, answer) = tokio::sync::oneshot::channel();
                                        refresh_tx.try_send((own, start, reply)).ok()?;
                                        Some((answer.await.ok()??, start))
                                    };
                                    let auth = direct.subscribe_native(cfg, uca, key, handoff_login, source.as_ref());
                                    tokio::pin!(auth, renew);
                                    let deadline = Instant::now() + DEADLINE;
                                    let mut refreshing = true;
                                    loop {
                                        let budget = deadline.saturating_duration_since(Instant::now());
                                        let now = wall_ms()?;
                                        if private_lease_ended(route.paired_lane, route.expires, now, budget) {
                                            break None;
                                        }
                                        let remaining = route.expires.map(|until| {
                                            Duration::from_millis(until.saturating_sub(now))
                                        }).unwrap_or(budget).min(budget);
                                        ensure!(!remaining.is_zero(), "candidate expired during login");
                                        tokio::select! {
                                            biased;
                                            _ = tokio::time::sleep(remaining) => {
                                                if private_lease_ended(route.paired_lane, route.expires, wall_ms()?,
                                                    deadline.saturating_duration_since(Instant::now())) {
                                                    break None;
                                                }
                                                eprintln!("ASAS native login deadline");
                                                anyhow::bail!("candidate expired during login");
                                            }
                                            renewed = &mut renew, if refreshing => {
                                                refreshing = false;
                                                if let Some((next, start)) = renewed {
                                                    ensure!(route.current()?, "expired private binding");
                                                    route.expires = Some(renewed_private_expiry(
                                                        addr, Some(next), start.elapsed(), wall_ms()?
                                                    ).context("changed private binding")?);
                                                }
                                            }
                                            result = &mut auth => break Some(result?.context("missing native subscription")?),
                                        }
                                    }
                                };
                                let Some(health) = health else {
                                    // The old login and challenge die with this link.
                                    // Only a new live carrier event and a new mapping
                                    // can start an independent handshake.
                                    drop(direct);
                                    route.address = None;
                                    immediate = true;
                                    continue;
                                };
                                ensure!(
                                    direct.login.as_ref().is_some_and(|new| same_authenticated_binding(login, new)),
                                    ClientFailureStage::CompletionBinding
                                );
                                ensure!(health.get("ucaLogin") == direct.login.as_ref()
                                    && health["nativeIdlePulse"] == 1, "native login binding changed");
                                if health["nativeReversePulse"] == 1 {
                                    direct.application.authenticated_peer()?.enable_idle_pulse();
                                }
                                direct.pulse_timeout = Some(pulse_deadline(health["nativeIdlePulseMs"].as_u64()));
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
                                    let qualified = direct.qualify_native(Some(route), impaired).await;
                                    if !matches!(qualified, Ok(true)) {
                                        eprintln!("ASAS native candidate unconfirmed; retaining carrier");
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
                                        wake.changed().await.context("candidate subscription ended")?;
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
        let mut initial_spare = recovery.filter(|r| r.paired_lane
            && matches!(self.readiness, Readiness::Udp(_))).map(|r| (r, wake.clone()));
        let promote = probe(recovery, wake, None, self.continuation_source());
        tokio::pin!(promote);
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
        let mut standby: Option<(Self, NativeRecovery<'_>, tokio::sync::watch::Receiver<()>)> = None;
        let mut replacing = None;
        let mut renew = None;
        let mut spare_peek = vec![0; 65536];
        let mut reverse_wake = novovm_network::native_application::ReversePulseWake::default();
        let mut carrier_watch = novovm_network::native_application::CarrierPulseWatch::default();
        let mut reverse_armed = None;
        loop {
            let mut bounded = (&mut input).take((IPC_LIMIT + 1 - frame.len()) as u64);
            let mut transport_error = None;
            let mut spare_error = None;
            if let Some((route, wake)) = renew.take() {
                if let (Some(login), Some(worker)) = (self.login.clone(), subscribed_worker.clone()) {
                    replacing = Some((Box::pin(Self::replace_standby(route, login, worker)), route, wake));
                }
            }
            let read = tokio::select! {
                result = async { replacing.as_mut().unwrap().0.as_mut().await }, if replacing.is_some() => {
                    let (_, route, wake) = replacing.take().unwrap();
                    match result {
                        Ok(spare) if matches!(self.readiness, Readiness::Udp(_)) && standby.is_none()
                            && spare.login.as_ref().zip(self.login.as_ref()).is_some_and(|(x,y)| same_authenticated_binding(x,y)) => {
                            standby = Some((spare, route, wake));
                            carrier_watch = Default::default();
                            reverse_wake = Default::default();
                            eprintln!("ASAS standby reauthenticated");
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
                    let Ok((direct, worker, addr, route, wake, continuation)) = upgraded else {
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
                        promote.set(probe(Some(route), wake, None, self.continuation_source()));
                        probing = true;
                        continue;
                    }
                    let Readiness::Udp(socket) = direct.readiness else { anyhow::bail!("expected native transport") };
                    let native = Self {
                        link: direct.link, application: direct.application, login: direct.login,
                        readiness: Readiness::Udp(socket), pulse_timeout: direct.pulse_timeout,
                        native_continuation: false,
                    };
                    standby = Some((std::mem::replace(self, native), route, wake));
                    reverse_wake = Default::default();
                    reverse_armed = None;
                    if let Some(route) = recovery {
                        let local = match &self.readiness {
                            Readiness::Udp(socket) if addr.is_ipv4() && route.config.bind_address.port() == 0 =>
                                socket.local_addr().ok().map(|addr| addr.port()),
                            _ => None,
                        };
                        remember_socket(route.config, route.identity.public_key(), addr, local);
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
                    if reply.is_closed() || at.elapsed() >= Duration::from_secs(15) {
                        continue;
                    }
                    let exchange = self.request("capabilities", json!({
                        "subscribeChanges":1, "acceptEditsCapability":1,
                        "privateBinding":own.to_string(), "refreshPrivateBinding":1, "continuityOnly":1
                    }));
                    // A renewal can coincide with native authentication. Never
                    // starve the UDP reader/repair pump for a whole relay RTT.
                    tokio::pin!(exchange);
                    let caps = tokio::select! {
                        result = &mut exchange => result?,
                        candidate = &mut promote, if ready.is_none() => {
                            ready = Some(candidate);
                            exchange.await?
                        }
                    };
                    ensure!(caps["remoteRouteReady"] == true && caps["changeStream"] == 1
                        && subscribed_worker.as_ref() == Some(&caps["workerNodeId"]), "ASAS worker changed during refresh");
                    let _ = reply.send(caps["privateBinding"].as_str().and_then(|v| v.parse().ok()));
                    continue;
                }
                read = bounded.read_until(b'\n', &mut frame) => Some(read?),
                result = self.readiness.progress(&mut peek) => { transport_error = result.err(); None },
                _ = tokio::time::sleep(Duration::from_millis(25)) => None,
            };
            let now = Instant::now();
            let wall = wall_ms()?;
            let mut standby_pulse = None;
            if let Some((spare, _, _)) = &mut standby {
                let status = if let Some(error) = spare_error { Err(error) } else {
                    spare.link.poll(wall, now, 64)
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
            if let Some(error) = transport_error {
                eprintln!("ASAS transport poll failed");
                let classified = native_io_error(error);
                if standby.is_none() || !classified.is::<NativePathUnavailable>() {
                    return Err(classified);
                }
            } else {
                ensure!(self.application.poll_subscribed(&mut self.link, now)?.is_none(),
                    "unexpected ASAS reply");
            }
            let mut changes = self.application.take_changes();
            changes &= !novovm_network::native_application::REVERSE_PULSE_LOST;
            if matches!(self.readiness, Readiness::Carrier(_)) {
                // This loop owns the idle subscription. Never interrupt an IPC
                // request or retry it on another transport.
                if carrier_watch.expired(changes, self.link.peer_last_authenticated(0), now) {
                    // Two missing notices are suspicion, not a service restart.
                    // Give the existing authenticated worker one control-only
                    // round trip. Never retry a user operation or trust a TCP ACK.
                    let peer = self.application.authenticated_peer()?.clone();
                    let health = {
                        // Keep pumping the native login while this same-session
                        // control reply is in flight. Do not issue a second read.
                        let check = self.request("capabilities", json!({
                            "subscribeChanges":1, "acceptEditsCapability":1, "continuityOnly":1
                        }));
                        let confirm = novovm_network::native_application::CarrierPulseWatch::confirm(&peer, check);
                        tokio::pin!(confirm);
                        tokio::select! {
                            result = &mut confirm => result,
                            candidate = &mut promote, if probing && ready.is_none()
                                && subscribed_worker.is_some() => {
                                ready = Some(candidate);
                                confirm.await
                            }
                        }
                    };
                    let Ok(health) = health else {
                        eprintln!("ASAS carrier idle deadline");
                        return Err(anyhow::Error::new(NativePathUnavailable).context(IdleCarrierLost));
                    };
                    let caps = health?;
                    ensure!(caps["remoteRouteReady"] == true && caps["changeStream"] == 1
                        && subscribed_worker.as_ref() == Some(&caps["workerNodeId"]),
                        "carrier confirmation changed worker");
                    changes |= self.application.take_changes()
                        & !novovm_network::native_application::REVERSE_PULSE_LOST;
                }
                if probing && subscribed_worker.is_some()
                    && changes & novovm_network::native_application::IDLE_PULSE != 0 {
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
                let native_last = self.link.peer_last_authenticated(0);
                let paired_idle = !io_failed && standby_pulse.is_some_and(|(bits, last)| {
                    carrier_watch.both_idle(bits, last, native_last, now)
                });
                let pulse = novovm_network::native_application::PULSE_INTERVAL;
                if let (Some(route), Some(last)) = (recovery, native_last) {
                    let age = now.saturating_duration_since(last);
                    // Arm once per quiet interval, before the failure threshold.
                    // No external input can select another identity or socket.
                    if !io_failed && route.paired_lane && age >= pulse && age < timeout
                        && reverse_armed != Some(last)
                        && self.application.listen_reverse(&mut self.link, route.identity, now).is_ok() {
                        reverse_armed = Some(last);
                    }
                    // When both channels are silent, allow a fresh offer on the
                    // original socket within the existing native deadline only.
                    if !io_failed && (paired_idle || standby.is_none()) && age >= pulse * 2
                        && reverse_armed == Some(last) && age < timeout {
                        if self.application.take_reverse(&mut self.link, now)? {
                            self.pulse_timeout = None;
                            self.login = None;
                            let cfg = route.config;
                            let health = self.login_with_mapping(cfg, cfg.uca.as_ref().context("missing UCA")?,
                                route.identity, None, None, LoginPath::Native).await?.context("missing reverse health")?;
                            ensure!(expected.as_ref().zip(self.login.as_ref()).is_some_and(|(old,new)|
                                same_authenticated_binding(old, new))
                                && health.get("ucaLogin") == self.login.as_ref()
                                && health["remoteRouteReady"] == true && health["changeStream"] == 1
                                && subscribed_worker.as_ref() == Some(&health["workerNodeId"])
                                && health["nativeIdlePulse"] == 1 && health["nativeReversePulse"] == 1,
                                "reverse authentication mismatch");
                            self.application.authenticated_peer()?.enable_idle_pulse();
                            self.pulse_timeout = Some(pulse_deadline(health["nativeIdlePulseMs"].as_u64()));
                            reverse_wake = Default::default();
                            reverse_armed = None;
                            eprintln!("ASAS B transport promoted: native-udp");
                            eprintln!("route-ms reverse-recovered={}", last.elapsed().as_millis());
                            output.write_all(b"{\"changed\":3}\n").await?;
                            output.flush().await?;
                            continue;
                        }
                    }
                }
                let confirm_pair = paired_idle && !(self.link.reverse_offer_received(now)
                    && native_last.is_some_and(|t| now.saturating_duration_since(t) < timeout));
                if !io_failed && self.link.peer_last_authenticated(0).is_some_and(|last| last.elapsed() < timeout) {
                    // Optional keepalive cannot take down the authenticated standby.
                    let _ = self.application.probe_idle_subscription(&mut self.link, now);
                }
                // A coalesced hint cannot displace a healthy native link by itself.
                // Require local silence as well, then use the same authenticated
                // capabilities check and single recovery owner as a local timeout.
                let corroborated = standby.is_some() && reverse_wake.observe_notices(
                    standby_pulse.map_or(0, |(bits, _)| bits), self.link.peer_last_authenticated(0), now,
                );
                if io_failed || confirm_pair || (corroborated && !paired_idle)
                    || !self.link.peer_last_authenticated(0).is_some_and(|last| last.elapsed() < timeout) {
                    if corroborated { eprintln!("ASAS native mutual silence"); }
                    else if !io_failed { eprintln!("ASAS native idle deadline"); }
                    let (mut spare, route, wake) = standby.take().context("native unavailable; no replay")?;
                    ensure!(spare.login.as_ref().zip(self.login.as_ref())
                        .is_some_and(|(a, b)| same_authenticated_binding(a, b)), "standby identity mismatch");
                    // A server restart can invalidate both paths. Do not park the
                    // idle worker for a full business RPC on a dead standby.
                    // Keep draining the original authenticated socket during
                    // confirmation. A late valid pulse can disprove silence.
                    let paired_restart = confirm_pair && route.paired_lane && route.paired_key.is_some()
                        && route.scope.is_relay_only() && route.config.carrier_fallback;
                    let mut prepared = None;
                    let prepare = tokio::time::timeout(timeout, Self::prepare_standby(route));
                    tokio::pin!(prepare);
                    let checked = {
                        let peer = spare.application.authenticated_peer()?.clone();
                        let check = async {
                            let read = spare.request("capabilities", json!({
                                "subscribeChanges":1, "acceptEditsCapability":1, "continuityOnly":1
                            }));
                            if confirm_pair {
                                novovm_network::native_application::CarrierPulseWatch::confirm(&peer, read).await
                            } else {
                                tokio::time::timeout(timeout, read).await
                            }
                        };
                        tokio::pin!(check);
                        let drain = async {
                            loop {
                                let t = Instant::now();
                                let _ = self.link.poll(wall_ms()?, t, 64)?;
                                ensure!(self.application.poll_subscribed(&mut self.link, t)?.is_none(),
                                    "unexpected ASAS reply");
                                tokio::select! {
                                    result = self.readiness.progress(&mut peek) => { result?; }
                                    _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                                }
                            }
                            #[allow(unreachable_code)]
                            Ok::<(), anyhow::Error>(())
                        };
                        tokio::pin!(drain);
                        loop {
                            tokio::select! {
                                biased;
                                r = &mut check => break r,
                                result = &mut prepare, if paired_restart && prepared.is_none() => {
                                    prepared = Some(result);
                                }
                                result = &mut drain, if (corroborated || confirm_pair) && !io_failed => {
                                    result?;
                                    break check.await;
                                }
                            }
                        }
                    };
                    match checked {
                        Ok(Ok(caps)) => {
                            ensure!(caps["remoteRouteReady"] == true && caps["changeStream"] == 1
                                && subscribed_worker.as_ref() == Some(&caps["workerNodeId"]), "standby worker mismatch");
                        }
                        Ok(Err(error)) if !paired_restart || !standby_io_loss(&error) => return Err(error),
                        Err(_) if !paired_restart => {
                            return Err(anyhow::Error::new(NativePathUnavailable).context(IdleCarrierLost));
                        }
                        _ => {
                            // Both subscriptions were idle and the one control read
                            // failed at transport level. Drop the retired stream;
                            // only a new signed, pinned session may take its place.
                            drop(spare);
                            let fresh = match prepared {
                                Some(done) => done,
                                None => prepare.await,
                            }.context(IdleCarrierLost)?.context(IdleCarrierLost)?;
                            spare = Self::admit_standby(route, fresh,
                                self.login.as_ref().context("missing native login")?,
                                subscribed_worker.as_ref().context("missing subscription")?).await?;
                            carrier_watch = Default::default();
                            eprintln!("ASAS standby reauthenticated");
                        }
                    }
                    if (corroborated || confirm_pair) && !io_failed && self.link.peer_last_authenticated(0)
                        .is_some_and(|t| t > now && t.elapsed() < pulse) {
                        standby = Some((spare, route, wake));
                        reverse_wake = Default::default();
                        self.application.authenticated_peer()?.notify_change(changes & 3);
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
                    promote.set(probe(Some(route), wake, Some((old, retry_existing, worker)), self.continuation_source()));
                    probing = true;
                    changes |= 3;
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
            ensure!(request.operation != "login_resume", "internal transport operation");
            frame.clear();
            ensure!(
                request.id <= 9_007_199_254_740_991 && previous.is_none_or(|id| request.id > id),
                "B IPC identity order"
            );
            previous = Some(request.id);
            let initial = startup.health.take();
            if initial.is_some() {
                ensure!(request.initial_health(), "initial health frame changed; no replay");
            }
            // Keep the probe progressing during a slow capabilities response.
            // Never duplicate the request or hand off an in-flight IPC operation.
            let overlap = probing
                && ready.is_none()
                && (subscribed_worker.is_some() || (can_overlap && request.input["subscribeChanges"] == 1))
                && request.operation == "capabilities";
            let mut params = request.input;
            let offered = if request.operation == "capabilities" {
                if let Some(obj) = params.as_object_mut() {
                    obj.remove("privateBinding");
                }
                if params["subscribeChanges"] == 1 && subscribed_worker.is_none() {
                    binding
                        .take()
                        .filter(|(_, _, at, _)| at.elapsed() < Duration::from_secs(15))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((_, addr, _, _)) = &offered {
                params["privateBinding"] = addr.to_string().into();
            }
            let mut value = if let Some(mut caps) = initial {
                ensure!(caps.is_object() && caps.get("ucaLogin") == self.login.as_ref()
                    && caps["remoteRouteReady"] == true && caps["changeStream"] == 1
                    && caps["workerNodeId"].is_string(), "initial capabilities mismatch");
                caps["serverNodeId"] = self.link.peer_id(0)?.into();
                caps["localNodeId"] =
                    peer_id_from_mldsa65_public_key_v1(self.link.local_identity()).into();
                Ok(caps)
            } else {
                let original = self.request(&request.operation, params);
                tokio::pin!(original);
                if let Some((spare, _, _)) = standby.as_mut() {
                    // Keep the standby pump advancing even during slow native
                    // requests. It never receives a copy of the IPC frame.
                    let drain = async {
                        loop {
                            let now = Instant::now();
                            let _ = spare.link.poll(wall_ms()?, now, 64)?;
                            ensure!(spare.application.poll_subscribed(&mut spare.link, now)?.is_none(),
                                "unexpected standby reply");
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
        for field in ["workerNodeId","remoteRouteReady","changeStream","nativeIdlePulse"] {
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
        let challenge: novovm_protocol::asas_login::LoginChallengeV1 = serde_json::from_value(json!({
            "version":1,"selector":{"chain_id":1,"genesis":vec![211;32],"identity":"test.device",
            "application":novovm_protocol::asas_login::application_id(),"service":vec![222;32],
            "device":vec![243;32]},"revision":1,"session":vec![190;16],"nonce":vec![144;32],
            "expires_at_ms":123456789
        }))?;
        let old = serde_json::to_value(&challenge)?;
        let mut wire = compact_login_challenge(old.clone())?;
        assert!(serde_json::to_vec(&wire)?.len() < serde_json::to_vec(&old)?.len());
        let decoded = decode_login_challenge(wire.clone())?;
        assert_eq!(decoded, challenge);
        assert_eq!(decoded.signing_bytes().unwrap(), challenge.signing_bytes().unwrap());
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
    fn private_recovery_never_retries_a_rejection_or_unchanged_retired_route() {
        assert!(clean_challenge_timeout(true, true, false));
        assert!(!clean_challenge_timeout(true, true, true));
        assert!(!clean_challenge_timeout(false, true, false));
        assert!(!clean_challenge_timeout(true, false, false));
        let addr = SocketAddr::from(([192, 0, 2, 7], 3000));
        assert!(!replacement_after_retirement(addr, None));
        assert!(!replacement_after_retirement(addr, Some(addr)));
        assert!(replacement_after_retirement(addr, Some(SocketAddr::new(addr.ip(), 3001))));
    }
    #[test]
    fn private_handoff_requires_a_new_matching_observation() {
        let addr = SocketAddr::from(([192, 0, 2, 7], 3000));
        let other = SocketAddr::from(([192, 0, 2, 7], 3001));
        let age = Duration::from_secs(7);
        assert_eq!(renewed_private_expiry(addr, Some(addr), age, 100), Some(8100));
        assert_eq!(renewed_private_expiry(addr, None, age, 100), None);
        assert_eq!(renewed_private_expiry(addr, Some(other), age, 100), None);
        assert_eq!(renewed_private_expiry(addr, Some(addr), Duration::from_secs(15), 100), None);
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
    fn cache_offer_retries_before_discovery() {
        let budget = CACHED_OFFER_WINDOW;
        assert!(offer_retry(budget) * 2 < budget);
        assert_eq!(
            offer_retry(Duration::from_secs(10)),
            Duration::from_millis(800)
        );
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
        assert!(!standby_matches(&login, &login, &json!("other-worker"), &caps));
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
        let mut restricted = config.clone();
        restricted.carrier_relay_only = true;
        restricted.carrier_fallback = false;
        assert!(restricted.validate().is_err());
        restricted.carrier_fallback = true;
        restricted.validate()?;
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
        assert_eq!(direct_hint(&previous), Some(latest));
        assert_eq!(direct_candidates(Some(old), Some(&path)), vec![old, latest]);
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
    fn private_lease_loss_never_rearms_public_or_expired_login_budget() {
        let live = Duration::from_secs(1);
        assert!(private_lease_ended(true, Some(15_000), 15_000, live));
        assert!(!private_lease_ended(true, Some(15_000), 14_999, live));
        assert!(!private_lease_ended(true, None, 15_000, live));
        assert!(!private_lease_ended(false, Some(15_000), 15_001, live));
        assert!(!private_lease_ended(true, Some(15_000), 15_001, Duration::ZERO));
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
                chain_id: pins.0, genesis: pins.1, protocol: pins.2,
                nameserver: "127.0.0.1".parse()?, secondary_nameserver: None,
                https_nameservers: vec![], relays: allowed.clone(), seeds: vec![],
            };
            let paired = discovery.paired_transport_key_v1(&bytes, key.public_key(), &key);
            if record.sequence == 2 {
                assert!(paired.is_err(), "a UDP-only record cannot create a paired relay");
            } else {
                assert_eq!(paired?, carrier.iroh.address.endpoint_key);
            }
            discovery.chain_id += 1;
            assert!(discovery.paired_transport_key_v1(&bytes, key.public_key(), &key).is_err());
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
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::select! { result = server => result, result = client => result }
        })
        .await??;
        Ok(())
    }
}
