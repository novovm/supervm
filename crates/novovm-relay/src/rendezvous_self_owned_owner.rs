//! Platform ownership for the shared self-owned rendezvous runtime. Windows
//! retains DPAPI migration; Linux uses the existing encrypted checkpoint format.
#[cfg(target_os = "linux")]
use crate::linux_owner_files::{atomic, check_path, create, read_bounded};
#[cfg(windows)]
use crate::{
    windows_custody,
    windows_owner_files::{atomic, check_path, create, read_bounded},
};
#[cfg(windows)]
type LegacyConfig = crate::rendezvous_owner::Config;
#[cfg(target_os = "linux")]
type LegacyConfig = serde_json::Value;
#[cfg(windows)]
const KEYS_FILE: &str = "keys.dpapi";
#[cfg(windows)]
const POLICY_FILE: &str = "self-owned-policy.dpapi";
#[cfg(target_os = "linux")]
const KEYS_FILE: &str = "keys.sealed";
#[cfg(target_os = "linux")]
const POLICY_FILE: &str = "self-owned-policy.sealed";
use anyhow::{ensure, Context, Result};
use novovm_network::product_overlay::{TransportIdentity, MLDSA65_PUBLIC_KEY_BYTES};
use novovm_network::{
    iroh_transport::IrohConfigV1,
    product_directory::{sign_relay_record_v1, RelayEndpointV1},
    product_rendezvous_daemon::now_ms,
    product_rendezvous_owned::run_self_owned_node_v1,
    product_service_lease::{
        SelfOwnedTrustV1, ServiceLeaseBookV1, ServiceLeaseFileV1, ServiceLeaseHostV1,
        ServiceLeasePersistenceV1,
    },
};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};
use zeroize::Zeroizing;

// Fixed vocabulary only: never serialize an anyhow message, address, path,
// identity or configuration. Context attaches at the actual owner boundary.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum FailureStage {
    StatusWrite,
    MailboxOpen,
    CarrierSetup,
    NativeBind,
    #[cfg(feature = "tls-transport")]
    TlsBind,
    Activate,
    Publish,
    TransportRun,
    AsasPlugin,
}
impl std::fmt::Display for FailureStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "owner stage {self:?}")
    }
}
fn stage_result<T>(result: Result<T>, stage: FailureStage) -> Result<T> {
    result.map_err(|error| {
        if error.downcast_ref::<FailureStage>().is_some() {
            error
        } else {
            error.context(stage)
        }
    })
}
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum FailureKind {
    Io,
    Timeout,
    Encoding,
    Other,
}
#[derive(Serialize)]
struct FailureEvidence {
    stage: FailureStage,
    kind: FailureKind,
    #[serde(rename = "ioKind", skip_serializing_if = "Option::is_none")]
    io_kind: Option<&'static str>,
    #[serde(rename = "snapshotWriteFailed")]
    snapshot_write_failed: bool,
}
impl FailureEvidence {
    fn from_error(error: &anyhow::Error) -> Self {
        // anyhow preserves typed contexts through outer transport wrappers.
        let stage = error
            .downcast_ref::<FailureStage>()
            .copied()
            .unwrap_or(FailureStage::TransportRun);
        let io = error.downcast_ref::<std::io::Error>();
        let kind = if io.is_some() {
            FailureKind::Io
        } else if error
            .downcast_ref::<tokio::time::error::Elapsed>()
            .is_some()
        {
            FailureKind::Timeout
        } else if error.downcast_ref::<serde_json::Error>().is_some() {
            FailureKind::Encoding
        } else {
            FailureKind::Other
        };
        let io_kind = io.map(|error| match error.kind() {
            std::io::ErrorKind::NotFound => "not_found",
            std::io::ErrorKind::PermissionDenied => "permission_denied",
            std::io::ErrorKind::AddrInUse => "address_in_use",
            std::io::ErrorKind::AddrNotAvailable => "address_unavailable",
            std::io::ErrorKind::TimedOut => "timed_out",
            std::io::ErrorKind::WouldBlock => "would_block",
            std::io::ErrorKind::Interrupted => "interrupted",
            std::io::ErrorKind::InvalidData => "invalid_data",
            std::io::ErrorKind::WriteZero => "write_zero",
            std::io::ErrorKind::UnexpectedEof => "unexpected_eof",
            _ => "other",
        });
        Self {
            stage,
            kind,
            io_kind,
            snapshot_write_failed: false,
        }
    }
}
#[derive(Debug)]
struct EvidenceWriteFailed;
impl std::fmt::Display for EvidenceWriteFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("owner failure evidence could not be fully persisted")
    }
}
// Created only from an opened owner. Keeps its exclusive file lock alive through
// both snapshots, including after run_inner consumes the owner. No new writer.
struct RunEvidence {
    root: PathBuf,
    _lock: Arc<File>,
}
impl RunEvidence {
    fn finish(&self, result: Result<()>) -> Result<()> {
        let mut result = result;
        let failure = result.as_ref().err().map(FailureEvidence::from_error);
        let snapshot = serde_json::json!({
            "version": 2,
            "phase": if result.is_ok() { "stopped" } else { "failed_closed" },
            "anonymous": false,
            "failure": failure,
        });
        let written = atomic(
            &self.root.join("status.json"),
            snapshot.to_string().as_bytes(),
        );
        let snapshot_failed = written.is_err();
        if result.is_ok() {
            result = written.context(FailureStage::StatusWrite);
        }
        if let Err(error) = result {
            let mut evidence = FailureEvidence::from_error(&error);
            evidence.snapshot_write_failed = snapshot_failed;
            // One bounded record survives later starts/serving/stops. It is
            // diagnostic only, never an input to identity or service authority.
            let saved = atomic(
                &self.root.join("last-failure.json"),
                serde_json::json!({"version": 1, "failure": evidence})
                    .to_string()
                    .as_bytes(),
            );
            return Err(if snapshot_failed || saved.is_err() {
                error.context(EvidenceWriteFailed)
            } else {
                error
            });
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u8,
    pub root: PathBuf,
    pub allowed_clients: BTreeSet<Vec<u8>>,
    pub transport_identity_path: PathBuf,
    pub chain_id: u64,
    pub library: PathBuf,
    pub library_sha256: String,
    pub relays: Vec<String>,
    pub nameserver: IpAddr,
    pub bind_address: Option<SocketAddr>,
    pub relay_only: bool,
    pub record_id: String,
}
impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config: Self = serde_json::from_slice(&read_bounded(path, 512 * 1024)?)?;
        ensure!(
            config.version == 3
                && (1..=16).contains(&config.allowed_clients.len())
                && !config.record_id.is_empty()
                && config.record_id.len() <= 128,
            "self-owned configuration bounds"
        );
        check_path(&config.root)?;
        ensure!(config.root.is_dir(), "private owner directory missing");
        IrohConfigV1::new(&config.relays, config.nameserver)?;
        for pin in &config.allowed_clients {
            ensure!(
                pin.len() == MLDSA65_PUBLIC_KEY_BYTES,
                "client pin must be an ML-DSA-65 public key"
            );
        }
        let base = path.parent().context("self-owned config directory")?;
        if config.transport_identity_path.is_relative() {
            config.transport_identity_path = base.join(&config.transport_identity_path);
        }
        if config.library.is_relative() {
            config.library = base.join(&config.library);
        }
        Ok(config)
    }
}

fn storage_limits(limit_mib: Option<u64>) -> Result<novovm_network::mailbox_store::Limits> {
    use novovm_network::mailbox_store::Limits;
    match limit_mib {
        None => Ok(Limits::unlimited_storage()),
        Some(mib) => {
            ensure!(mib >= 500, "shared storage limit must be at least 500 MiB");
            let bytes = mib
                .checked_mul(1024 * 1024)
                .context("storage limit overflow")?;
            Ok(Limits::for_storage_budget(usize::try_from(bytes)?)?)
        }
    }
}

#[cfg(feature = "tls-transport")]
pub fn verify_private_apfl_announcement(config: &Path, record: &Path, pin: &Path) -> Result<()> {
    use novovm_network::{
        product_rendezvous_owned::PrivateApflAnnouncement, relay::hop::private::PrivateHopRole,
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Pin {
        scope: [u8; 32],
        identity: Vec<u8>,
    }
    let config = Config::load(config)?;
    let trusted: Pin = serde_json::from_slice(&read_bounded(pin, 16 * 1024)?)?;
    let declaration: PrivateApflAnnouncement =
        serde_json::from_slice(&read_bounded(record, 128 * 1024)?)?;
    let verifier = crate::transport_identity::load_transport_verifier(
        &config.library,
        &config.library_sha256,
    )?;
    let (_, hop) = declaration.verify(&trusted.identity, trusted.scope, now_ms()?, &verifier)?;
    let role = match hop.role() {
        PrivateHopRole::Forwarder => "forwarder",
        PrivateHopRole::Terminal => "terminal",
    };
    println!(
        "private-apfl verified role={role} sequence={}",
        declaration.record.sequence
    );
    Ok(())
}

#[cfg(feature = "tls-transport")]
fn private_apfl_ingress(
    root: &Path,
    native_v8: bool,
    explicit_storage_limit_mib: Option<u64>,
) -> Result<Option<novovm_network::product_rendezvous_owned::PrivateApflIngress>> {
    use novovm_network::product_rendezvous_owned::{
        PrivateApflIngress, PrivateApflSuccessor, PrivateMailboxAdmission,
        PrivateMailboxAdmissionConfig,
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Origin {
        admission: PrivateMailboxAdmissionConfig,
        renewal_bytes_per_minute: u64,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        scope: [u8; 32],
        predecessors: BTreeSet<Vec<u8>>,
        successor: Option<Vec<u8>>,
        max_wire_bytes_per_minute: u64,
        #[serde(default)]
        autonomous_mailbox: Option<PrivateMailboxAdmissionConfig>,
        #[serde(default)]
        autonomous_origin: Option<Origin>,
    }
    let path = root.join("private-apfl-policy.json");
    check_path(&path)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(native_v8, "private APFL requires native+carrier V8");
    let settings: Settings = serde_json::from_slice(&read_bounded(&path, 512 * 1024)?)?;
    let durable_admission = |config| {
        let database = root.join("mailbox.sqlite");
        check_path(&database)?;
        let revocations = root.join("private-apfl-revocations.json");
        PrivateMailboxAdmission::new(config)?.with_storage(&database, move || {
            check_path(&revocations)?;
            if !revocations.try_exists()? {
                return Ok(BTreeSet::new());
            }
            Ok(serde_json::from_slice(&read_bounded(
                &revocations,
                8 * 1024 * 1024,
            )?)?)
        })
    };
    ensure!(
        settings.autonomous_mailbox.is_none() || settings.autonomous_origin.is_none(),
        "APFL origin and terminal admission require distinct service owners"
    );
    let successor = settings.successor.map(|identity| {
        let path = root.join("private-apfl-next.json");
        let cache = path.clone();
        PrivateApflSuccessor {
            identity,
            declaration: Box::new(move || {
                Ok(serde_json::from_slice(&read_bounded(&path, 128 * 1024)?)?)
            }),
            persist: Box::new(move |record| atomic(&cache, &serde_json::to_vec(record)?)),
        }
    });
    let publication = root.join("private-apfl-record.json");
    let ingress = PrivateApflIngress::new(
        settings.scope,
        settings.predecessors,
        successor,
        settings.max_wire_bytes_per_minute,
        move |record| atomic(&publication, &serde_json::to_vec(record)?),
    )?;
    let ingress = if let Some(admission) = settings.autonomous_mailbox {
        ensure!(
            explicit_storage_limit_mib.is_some(),
            "autonomous mailbox requires a provider storage limit"
        );
        ingress.with_autonomous_mailbox(durable_admission(admission)?)?
    } else {
        ingress
    };
    let ingress = if let Some(origin) = settings.autonomous_origin {
        ingress.with_autonomous_origin(
            durable_admission(origin.admission)?,
            origin.renewal_bytes_per_minute,
        )?
    } else {
        ingress
    };
    Ok(Some(ingress))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    config: Config,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared_storage_limit_mib: Option<u64>,
    // Config remains the immutable enrollment/trust baseline. Only an explicit
    // local owner command can change this persisted transport preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carrier_mode: Option<CarrierMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tls_listener: Option<TlsListenerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_listener: Option<NativeListenerConfig>,
    // Enrollment may prepare a native listener without binding it. Only that
    // protected authorization permits a later ordinary first start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    prepared_native_start: bool,
    // Explicit signed NVMBOX07 capability on the existing Iroh carrier. Older
    // protected policies remain disabled until the local owner opts in.
    #[serde(default)]
    native_carrier_mailbox_v7: bool,
    // Explicit NVMBOX08 opt-in. Missing fields retain the existing codec;
    // accepting a new binary never upgrades a protected owner policy.
    #[serde(default)]
    native_carrier_mailbox_v8: bool,
    node_pin: Vec<u8>,
    sequence_floor: u64,
    legacy: Option<LegacyConfig>,
    // Retain reserved sequence/enrollment provenance, including allocations
    // whose proposal never reached the old service journal.
    legacy_owner_checkpoint: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CarrierMode {
    Automatic,
    RelayOnly,
    /// Disable relay services without rewriting the protected operator config.
    /// Direct QUIC remains a library carrier; this is not an anonymity policy.
    DirectOnly,
}

/// Local listener settings only; transport secrets never enter this JSON.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsListenerConfig {
    pub version: u8,
    pub listen: SocketAddr,
    pub advertised: SocketAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_connections: Option<u16>,
    #[serde(default, skip_serializing_if = "tls_native_disabled")]
    pub native_mailbox_v8: bool,
}
fn tls_native_disabled(value: &bool) -> bool {
    !value
}
impl TlsListenerConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let value: Self = serde_json::from_slice(&read_bounded(path, 4096)?)?;
        value.validate()?;
        Ok(value)
    }
    fn validate(&self) -> Result<()> {
        let admissible =
            |ip: IpAddr| !ip.is_multicast() && !matches!(ip, IpAddr::V4(v) if v.is_broadcast());
        ensure!(
            self.version == 1
                && self.max_connections.is_none_or(|limit| limit > 0)
                && admissible(self.listen.ip())
                && admissible(self.advertised.ip())
                && !self.advertised.ip().is_unspecified()
                && self.listen.is_ipv4() == self.advertised.is_ipv4(),
            "TLS listener address bounds"
        );
        // Port zero requests the actual listener port in the signed record.
        Ok(())
    }
}

#[derive(Default, Deserialize)]
struct LocalPorts {
    #[serde(rename = "dynamicLocalPort")]
    v4: Option<u16>,
    #[serde(rename = "dynamicV6LocalPort")]
    v6: Option<u16>,
}

impl LocalPorts {
    fn load(root: &Path) -> Self {
        read_bounded(&root.join("asas-status.json"), 4096)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn preferred(&self, addr: SocketAddr) -> Option<u16> {
        if addr.is_ipv4() {
            self.v4
        } else {
            self.v6
        }
    }
}

// A cache hit can only send the existing empty path probe. It cannot admit a
// session or replace a UCA check. Keep the current and preceding authenticated sources per peer.
type ReturnSources = std::collections::BTreeMap<String, (String, SocketAddr, u64)>;

#[derive(Serialize, Deserialize, Default)]
struct AsasReturnHints {
    owner: String,
    entries: ReturnSources,
    #[serde(default, skip_serializing_if = "ReturnSources::is_empty")]
    previous: ReturnSources,
}

impl AsasReturnHints {
    // One private return opportunity per actual native login. A subsequent
    // authenticated carrier login supplies no destination and cannot renew it.
    fn ipv4_return(
        &mut self,
        id: &str,
        principal: &str,
        source: Option<SocketAddr>,
        now: u64,
    ) -> Option<(SocketAddr, u64)> {
        let old = self.entries.remove(id);
        if let Some(addr) = source {
            if addr.is_ipv4()
                && addr.port() >= 1024
                && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(addr)
            {
                self.entries
                    .insert(id.into(), (principal.into(), addr, now));
            }
            return None;
        }
        let (owner, addr, seen) = old?;
        (owner == principal && now.checked_sub(seen)? < 60_000)
            .then_some((addr, seen.saturating_add(60_000)))
    }

    fn valid(addr: SocketAddr) -> bool {
        addr.is_ipv6()
            && addr.port() >= 1024
            && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(addr)
    }

    fn persist(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        if path.try_exists()? {
            save_custody(path, &bytes)
        } else {
            create_custody(path, &bytes)
        }
    }

    fn restore_and_prune(
        &mut self,
        path: &Path,
        owner: String,
        peers: &std::collections::BTreeMap<String, String>,
        now: u64,
    ) -> Vec<SocketAddr> {
        let before = self.entries.len() + self.previous.len();
        let paths = self.restore(owner, peers, now);
        if before != self.entries.len() + self.previous.len() && self.persist(path).is_err() {
            eprintln!("ASAS stale return hints could not be removed from storage");
        }
        paths
    }

    // Preserve the observation time across restarts. Retired coordinates
    // only assist a handover, never persist for another full day of probes.
    fn live_paths(&self, now: u64) -> Vec<(SocketAddr, u64)> {
        let current = self
            .entries
            .values()
            .map(|(_, addr, seen)| (*addr, seen.saturating_add(86_400_000)));
        let prior = self
            .previous
            .values()
            .map(|(_, addr, seen)| (*addr, seen.saturating_add(60_000)));
        current
            .chain(prior)
            .filter(|(_, expiry)| *expiry > now)
            .collect()
    }

    fn remember(&mut self, id: &str, principal: &str, addr: SocketAddr, now: u64) -> bool {
        if !Self::valid(addr) {
            return false;
        }
        let current = (principal.to_owned(), addr, now);
        if let Some(old) = self.entries.insert(id.to_owned(), current) {
            if old.0 != principal {
                self.previous.remove(id);
            } else if old.1 != addr {
                // Rotation must not refresh the old endpoint's observation time.
                self.previous.insert(id.to_owned(), old);
            }
        }
        true
    }

    fn restore(
        &mut self,
        owner: String,
        peers: &std::collections::BTreeMap<String, String>,
        now: u64,
    ) -> Vec<SocketAddr> {
        if self.owner != owner {
            self.entries.clear();
            self.previous.clear();
            self.owner = owner;
        }
        let mut paths = Vec::new();
        for sources in [&mut self.entries, &mut self.previous] {
            sources.retain(|id, (principal, addr, seen)| {
                peers.get(id) == Some(principal)
                    && Self::valid(*addr)
                    && now.checked_sub(*seen).is_some_and(|age| age < 86_400_000)
            });
            paths.extend(sources.values().map(|v| v.1));
        }
        paths.sort_unstable();
        paths.dedup();
        paths
    }
}

/// Explicit native-only listener selection. Addresses and resource bounds are
/// protected by the existing owner policy; signing keys remain in DPAPI custody.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeListenerConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub return_paths: Vec<SocketAddr>,
    // Local interface only. Never serialize an IPv4 NAT guess into a locator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_ipv4: Option<std::net::Ipv4Addr>,
    pub version: u8,
    pub listen: SocketAddr,
    pub advertised: SocketAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_connections: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes_per_minute: Option<u64>,
}
// The launcher creates a local, single-client, current-user pipe before
// starting this process. Its only accepted input is a four-byte interface
// address. Nothing received over NOVONET can initiate an interface change.
#[cfg(windows)]
fn follow_paired_address(
    listener: &mut novovm_network::product_rendezvous_owned::NativeMailboxListenerV7,
    mut settings: NativeListenerConfig,
    addresses: Option<Arc<novovm_relay::asas_route::ListenerAddresses>>,
) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Ok(name) = std::env::var("NOVONET_ASAS_PAIRED_PIPE") else {
        return Ok(());
    };
    ensure!(
        name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid launcher pipe"
    );
    let mut pipe = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(format!(r"\\.\pipe\novonet-asas-{name}"))?;
    let updates = listener.paired_address_updates()?;
    tokio::spawn(async move {
        let mut octets = [0; 4];
        while pipe.read_exact(&mut octets).await.is_ok() {
            let ip = std::net::Ipv4Addr::from(octets);
            settings.paired_ipv4 = Some(ip);
            let mut ok = false;
            if settings.validate().is_ok() {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if updates.send((ip, tx)).await.is_err() {
                    return;
                }
                if let Ok(Ok(bound)) = rx.await {
                    if bound.ip() == ip {
                        if let Some(addresses) = &addresses {
                            addresses.set_paired(bound);
                        }
                        ok = true;
                    }
                }
            }
            if pipe.write_all(&[u8::from(ok)]).await.is_err() {
                return;
            }
        }
    });
    Ok(())
}

impl NativeListenerConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let value: Self = serde_json::from_slice(&read_bounded(path, 4096)?)?;
        value.validate()?;
        Ok(value)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1
                && self.listen.is_ipv4() == self.advertised.is_ipv4()
                && !self.listen.ip().is_multicast()
                && !matches!(self.listen.ip(), IpAddr::V4(ip) if ip.is_broadcast())
                && !matches!(self.listen, SocketAddr::V6(a) if a.scope_id() != 0 || a.flowinfo() != 0),
            "native listener address bounds"
        );
        if let Some(ip) = self.paired_ipv4 {
            ensure!(
                self.listen.is_ipv6()
                    && self.listen == self.advertised
                    && self.listen.port() == 0
                    && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(
                        SocketAddr::new(self.listen.ip(), 1)
                    )
                    && !ip.is_unspecified()
                    && !ip.is_loopback()
                    && !ip.is_multicast()
                    && !ip.is_link_local()
                    && !ip.is_broadcast()
                    && (1..224).contains(&ip.octets()[0]),
                "paired IPv4 requires a local unicast source and dynamic public IPv6 listener"
            );
        }
        ensure!(
            self.return_paths.iter().all(|addr| self.listen.is_ipv6()
                && addr.is_ipv6()
                && addr.port() >= 1024
                && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(*addr))
                && self.return_paths.windows(2).all(|pair| pair[0] < pair[1]),
            "expected sorted unique public IPv6 return paths"
        );
        // Zero requests the actual bound port, just as the existing TLS owner.
        let mut address = self.advertised;
        if address.port() == 0 {
            address.set_port(1);
        }
        novovm_network::product_service_lease::NativeMailboxEndpointV7 {
            address,
            max_connections: self.max_connections.unwrap_or(u16::MAX),
            max_bytes_per_minute: self.max_bytes_per_minute.unwrap_or(64 * 1024 * 1024),
        }
        .endpoint()?;
        Ok(())
    }
}

pub struct Owner {
    policy: Policy,
    key: TransportIdentity,
    storage: Zeroizing<[u8; 32]>,
    transport: Zeroizing<[u8; 32]>,
    transition: bool,
    _lock: Arc<File>,
}
impl Owner {
    /// Creation or migration are explicit local owner actions. Ordinary start
    /// never creates replacement keys, resets a journal, or infers new trust.
    pub fn open(config: Config, create_policy: bool, legacy: Option<LegacyConfig>) -> Result<Self> {
        Self::open_config(config, create_policy, legacy, None)
    }

    #[cfg(windows)]
    pub fn prepare_native(config: Config, listener: NativeListenerConfig) -> Result<()> {
        listener.validate()?;
        ensure!(
            !config.relay_only,
            "native listener conflicts with relay-only policy"
        );
        drop(Self::open_config(config, true, None, Some(listener))?);
        Ok(())
    }

    fn open_config(
        config: Config,
        create_policy: bool,
        legacy: Option<LegacyConfig>,
        first_native_listener: Option<NativeListenerConfig>,
    ) -> Result<Self> {
        let key = crate::transport_identity::load_transport_identity(
            &config.transport_identity_path,
            config.chain_id,
            &config.library,
            &config.library_sha256,
        )?;
        Self::open_with_identity(config, create_policy, legacy, key, first_native_listener)
    }

    fn open_with_identity(
        config: Config,
        create_policy: bool,
        legacy: Option<LegacyConfig>,
        key: TransportIdentity,
        first_native_listener: Option<NativeListenerConfig>,
    ) -> Result<Self> {
        let root = &config.root;
        #[cfg(target_os = "linux")]
        {
            crate::linux_owner_files::check_private_root(root)?;
            ensure!(
                legacy.is_none(),
                "Windows legacy migration is unavailable on Linux"
            );
            crate::linux_custody::validate_credential()?;
        }
        check_path(&root.join("owner.lock"))?;
        let mut lock_options = OpenOptions::new();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            lock_options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let lock = lock_options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("owner.lock"))?;
        lock.try_lock()
            .map_err(|_| anyhow::anyhow!("owner already running"))?;
        let custody = root.join(POLICY_FILE);
        if create_policy && !custody.try_exists()? {
            ensure!(
                !config.allowed_clients.contains(key.public_key()),
                "custody identity separation"
            );
            let (sequence_floor, legacy_owner_checkpoint) = if let Some(old) = &legacy {
                #[cfg(target_os = "linux")]
                {
                    let _ = old;
                    anyhow::bail!("Windows legacy migration is unavailable on Linux");
                }
                #[cfg(windows)]
                {
                    ensure!(
                        old.epoch.journal_path == root.join("service.journal")
                            && old
                                .epoch
                                .allowed_clients
                                .iter()
                                .map(|key| key.to_vec())
                                .collect::<BTreeSet<_>>()
                                == config.allowed_clients
                            && old.epoch.relays == config.relays
                            && old.epoch.nameserver == config.nameserver
                            && old.epoch.relay_only == config.relay_only
                            && old.epoch.record_id == config.record_id,
                        "migration changes identity/transport/resource policy"
                    );
                    let storage = read_storage_key(root, true)?;
                    let (_journal, bytes) =
                        ServiceLeaseFileV1::open(&root.join("owner.journal"), storage.clone())?;
                    let state: serde_json::Value = serde_json::from_slice(&bytes)?;
                    ensure!(
                        state["version"] == 1 && state["enrollment_started"] == true,
                        "legacy enrollment required"
                    );
                    let floor = state["next_sequence"]
                        .as_u64()
                        .filter(|n| *n > 0)
                        .context("legacy sequence floor")?;
                    let (_journal, checkpoint) =
                        ServiceLeaseFileV1::open(&root.join("service.journal"), storage)?;
                    ServiceLeaseBookV1::restore(
                        old.epoch.validate()?.1,
                        &checkpoint,
                        now_ms()?,
                        key.clone(),
                    )?;
                    (floor, Some(String::from_utf8(bytes)?))
                }
            } else {
                ensure!(
                    !root.join("enrollment.started").try_exists()?
                        && !root.join(KEYS_FILE).try_exists()?
                        && !root.join("service.journal").try_exists()?
                        && !root.join("owner.journal").try_exists()?,
                    "fresh enrollment only"
                );
                create(
                    &root.join("enrollment.started"),
                    b"NOVOVM self-owned custody v2",
                )?;
                let mut keys = Zeroizing::new([0u8; 40]);
                keys[..8].copy_from_slice(b"NVKEYS04");
                OsRng.try_fill_bytes(&mut keys[8..])?;
                create_custody(&root.join(KEYS_FILE), keys.as_ref())?;
                (1, None)
            };
            read_storage_key(root, legacy.is_some())?;
            let policy = Policy {
                config: config.clone(),
                shared_storage_limit_mib: None,
                carrier_mode: None,
                tls_listener: None,
                prepared_native_start: first_native_listener.is_some(),
                native_listener: first_native_listener.clone(),
                native_carrier_mailbox_v7: false,
                native_carrier_mailbox_v8: false,
                node_pin: key.public_key().to_vec(),
                sequence_floor,
                legacy,
                legacy_owner_checkpoint,
            };
            // Secret transport seed has a binary representation, never JSON,
            // command line, environment, export, status or console output.
            let mut protected = Zeroizing::new(vec![0u8; 40]);
            protected[..8].copy_from_slice(b"NVOWN003");
            OsRng.try_fill_bytes(&mut protected[8..40])?;
            protected.extend_from_slice(&serde_json::to_vec(&policy)?);
            create_custody(&custody, &protected)?;
        }
        ensure!(
            custody.is_file(),
            "explicit self-owned provisioning required"
        );
        let protected = read_custody(&custody)?;
        ensure!(
            protected.len() > 40 && &protected[..8] == b"NVOWN003",
            "self-owned custody version"
        );
        let transport = Zeroizing::new(<[u8; 32]>::try_from(&protected[8..40])?);
        let policy: Policy = serde_json::from_slice(&protected[40..])?;
        ensure!(policy.config == config, "protected local policy differs");
        if let Some(listener) = &first_native_listener {
            ensure!(
                policy.prepared_native_start && policy.native_listener.as_ref() == Some(listener),
                "existing owner needs explicit listener maintenance"
            );
        }
        #[cfg(target_os = "linux")]
        ensure!(
            policy.legacy.is_none() && policy.legacy_owner_checkpoint.is_none(),
            "Linux does not accept legacy migration policy"
        );
        ensure!(
            !(policy.native_carrier_mailbox_v7 && policy.native_carrier_mailbox_v8),
            "native carrier mailbox versions are mutually exclusive"
        );
        ensure!(
            !policy.native_carrier_mailbox_v7 || policy.native_listener.is_none(),
            "V7 carrier mailbox conflicts with native listener; select V8 for coexistence"
        );
        if let Some(tls) = &policy.tls_listener {
            ensure!(
                cfg!(feature = "tls-transport"),
                "configured TLS carrier missing from binary"
            );
            tls.validate()?;
            ensure!(
                !tls.native_mailbox_v8 || policy.native_carrier_mailbox_v8,
                "native TLS requires the V8 carrier mailbox"
            );
            ensure!(
                !relay_only(&policy),
                "TLS listener conflicts with relay-only policy"
            );
        }
        if let Some(native) = &policy.native_listener {
            native.validate()?;
            ensure!(
                !relay_only(&policy),
                "native listener conflicts with relay-only policy"
            );
        }
        let storage = read_storage_key(root, policy.legacy.is_some())?;
        ensure!(
            policy.node_pin == key.public_key()
                && !config.allowed_clients.contains(&policy.node_pin)
                && *transport != *storage,
            "custody identity separation"
        );
        // Check corruption and policy BEFORE binding any transport.
        let path = root.join("service.journal");
        let mut transition = create_policy;
        if path.try_exists()? {
            let (_file, bytes) = ServiceLeaseFileV1::open(&path, storage.clone())?;
            restore_service_history(&policy, create_policy, &key, &bytes, now_ms()?)?;
        } else {
            ensure!(
                (create_policy
                    || (policy.prepared_native_start && policy.native_listener.is_some()))
                    && policy.legacy.is_none()
                    && !root.join("self-owned-activation.started").try_exists()?,
                "missing enrolled service history"
            );
            transition = true;
        }
        Ok(Self {
            policy,
            key,
            storage,
            transport,
            transition,
            _lock: Arc::new(lock),
        })
    }

    /// Local owner maintenance only: the exclusive lock prevents live-policy
    /// changes. No identity, peer admission, relay/DNS trust or history changes.
    pub fn set_carrier_mode(mut self, mode: CarrierMode) -> Result<()> {
        if matches!(mode, CarrierMode::RelayOnly) {
            ensure!(
                self.policy.native_listener.is_none(),
                "disable native listener before relay-only"
            );
            ensure!(
                self.policy.tls_listener.is_none(),
                "disable TLS listener before relay-only"
            );
            ensure!(
                self.policy.config.bind_address.is_none(),
                "relay-only cannot bind IP"
            );
            IrohConfigV1::new(&self.policy.config.relays, self.policy.config.nameserver)?
                .with_relay_only()?;
        }
        self.policy.carrier_mode = Some(mode);
        self.save_policy()
    }

    /// Local node owner choice. No explicit limit by default; finite values
    /// use MiB and must be at least 500. Existing custody is never deleted.
    pub fn set_storage_limit_mib(mut self, limit: Option<u64>) -> Result<()> {
        storage_limits(limit)?;
        self.policy.shared_storage_limit_mib = limit;
        self.save_policy()
    }

    pub fn set_tls_listener(mut self, listener: Option<TlsListenerConfig>) -> Result<()> {
        ensure!(
            cfg!(feature = "tls-transport"),
            "TLS carrier missing from binary"
        );
        if let Some(value) = &listener {
            value.validate()?;
            ensure!(
                !relay_only(&self.policy),
                "TLS listener conflicts with relay-only policy"
            );
        }
        ensure!(
            !listener
                .as_ref()
                .is_some_and(|value| value.native_mailbox_v8)
                || self.native_carrier_mailbox_v8(),
            "select the V8 carrier mailbox before enabling native TLS"
        );
        self.policy.tls_listener = listener;
        self.save_policy()
    }

    pub fn set_native_listener(mut self, listener: Option<NativeListenerConfig>) -> Result<()> {
        if let Some(value) = &listener {
            value.validate()?;
            ensure!(
                !self.native_carrier_mailbox_v7(),
                "select V8 before combining carrier and native listener"
            );
            ensure!(
                !relay_only(&self.policy),
                "native listener conflicts with relay-only policy"
            );
        }
        // V8 explicitly composes the listeners on the existing node; otherwise
        // the original native-only mode retains inactive carrier preferences.
        self.policy.native_listener = listener;
        self.save_policy()
    }

    /// Uses the same protected policy and exclusive owner lock. This selects
    /// a mailbox codec, without changing admission, identity or resource limits.
    pub fn set_native_carrier_mailbox_v7(mut self, enabled: bool) -> Result<()> {
        ensure!(
            !enabled || self.policy.native_listener.is_none(),
            "disable native-only listener before enabling native carrier mailbox"
        );
        ensure!(
            !self
                .policy
                .tls_listener
                .as_ref()
                .is_some_and(|tls| tls.native_mailbox_v8),
            "disable native TLS before leaving the V8 carrier mailbox"
        );
        self.policy.native_carrier_mailbox_v7 = enabled;
        self.policy.native_carrier_mailbox_v8 = false;
        self.save_policy()
    }

    /// Explicit codec selection, atomically replacing V7 in the same custody.
    /// Disabling either selector disables the carrier codec, including V8.
    pub fn set_native_carrier_mailbox_v8(mut self, enabled: bool) -> Result<()> {
        ensure!(
            enabled
                || !self
                    .policy
                    .tls_listener
                    .as_ref()
                    .is_some_and(|tls| tls.native_mailbox_v8),
            "disable native TLS before leaving the V8 carrier mailbox"
        );
        self.policy.native_carrier_mailbox_v7 = false;
        self.policy.native_carrier_mailbox_v8 = enabled;
        self.save_policy()
    }

    fn native_carrier_mailbox_v7(&self) -> bool {
        self.policy.native_carrier_mailbox_v7
    }

    fn native_carrier_mailbox_v8(&self) -> bool {
        self.policy.native_carrier_mailbox_v8
    }

    fn save_policy(&self) -> Result<()> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(4096));
        bytes.extend_from_slice(b"NVOWN003");
        bytes.extend_from_slice(self.transport.as_ref());
        bytes.extend_from_slice(&serde_json::to_vec(&self.policy)?);
        save_custody(&self.policy.config.root.join(POLICY_FILE), &bytes)
    }

    pub async fn run(self, stop: Arc<AtomicBool>) -> Result<()> {
        // Only the lock holder writes runtime status. A failed second start
        // must not overwrite the live owner's status; failed binding must not
        // leave an earlier process's "serving" snapshot behind.
        let evidence = RunEvidence {
            root: self.policy.config.root.clone(),
            _lock: self._lock.clone(),
        };
        let started = atomic(
            &evidence.root.join("status.json"),
            br#"{"version":2,"phase":"starting","anonymous":false}"#,
        )
        .context(FailureStage::StatusWrite);
        let result = match started {
            Ok(()) => self.run_with_asas(stop).await,
            Err(error) => Err(error),
        };
        evidence.finish(result)
    }

    async fn run_with_asas(self, stop: Arc<AtomicBool>) -> Result<()> {
        let path = self.policy.config.root.join("asas.json");
        // Existing nodes with no explicit ASAS selection retain their exact
        // network, custody and service behavior. No new public listener.
        if !path.try_exists()? {
            return self.run_inner(stop).await;
        }
        let root = self.policy.config.root.clone();
        // Carry only the OS-assigned local port through startup/shutdown.
        // Never persist a peer's private IPv4 return path or a STUN result.
        let status = |phase: &str| -> Result<()> {
            let ports = LocalPorts::load(&root);
            atomic(
                &root.join("asas-status.json"),
                &serde_json::to_vec(&serde_json::json!({
                    "version":1,"phase":phase,"remoteRouteReady":false,"inferenceVerified":false,
                    "dynamicLocalPort":ports.v4, "dynamicV6LocalPort":ports.v6
                }))?,
            )
            .context(FailureStage::AsasPlugin)
        };
        let start = async {
            let plugin: novovm_asas_plugin::Config =
                serde_json::from_slice(&read_bounded(&path, 64 * 1024)?)?;
            novovm_network::native_application::timing::record(
                "locator",
                format_args!("startup=workers"),
            );
            let route =
                novovm_relay::asas_route::RouteDriverV1::start(&plugin, self.key.clone()).await?;
            Ok::<_, anyhow::Error>((
                route,
                plugin.network_peers,
                plugin.uca_authority,
                plugin.owner_uca_number,
            ))
        }
        .await;
        let ((mut driver, route), allowed, authority, owner_uca_number) = match start {
            Ok(value) => value,
            Err(_) => {
                // An ASAS failure must not stop unrelated mailbox services.
                let _ = status("failed_closed");
                return self.run_inner(stop).await;
            }
        };
        novovm_network::native_application::timing::record(
            "locator",
            format_args!("startup=workers_ready"),
        );
        let _ = status("local_worker_ready");
        let remote = !allowed.is_empty() && self.policy.native_listener.is_some();
        let remember = remote
            && authority.is_some()
            && self
                .policy
                .native_listener
                .as_ref()
                .is_some_and(|cfg| cfg.listen.is_ipv6());
        let mut resume = None;
        if remote && authority.is_some() && !remember {
            // Never load or persist NAT coordinates. Only the authenticated
            // source seen by this listener can seed its own return datagram.
            let mut hints = AsasReturnHints::default();
            let (tx, rx) = tokio::sync::watch::channel(Vec::new());
            resume = Some(rx);
            driver.observe_route_login(move |id, source| {
                let (Some(principal), Ok(now)) = (allowed.get(id), now_ms()) else {
                    return;
                };
                if let Some(path) = hints.ipv4_return(id, principal, source, now) {
                    tx.send_replace(vec![path]);
                }
            });
        } else if remember {
            let path = self.policy.config.root.join("asas-udp-hints.sealed");
            let mut hints: AsasReturnHints = read_custody(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let owner = novovm_network::product_overlay::peer_id_from_mldsa65_public_key_v1(
                self.key.public_key(),
            );
            let now = now_ms()?;
            hints.restore_and_prune(&path, owner, &allowed, now);
            let (tx, rx) = tokio::sync::watch::channel(hints.live_paths(now));
            resume = Some(rx);
            // The IPv6 store must never persist an IPv4 NAT coordinate. Keep
            // the same one-use return opportunity as on a pure IPv4 listener.
            let mut volatile_v4 = self
                .policy
                .native_listener
                .as_ref()
                .and_then(|cfg| cfg.paired_ipv4)
                .map(|_| AsasReturnHints::default());
            driver.observe_route_login(move |id, source| {
                let (Some(principal), Ok(now)) = (allowed.get(id), now_ms()) else {
                    return;
                };
                if let Some(path) = volatile_v4
                    .as_mut()
                    .and_then(|v4| v4.ipv4_return(id, principal, source, now))
                {
                    let mut paths = hints.live_paths(now);
                    paths.push(path);
                    tx.send_replace(paths);
                }
                let Some(addr) = source else { return };
                if !hints.remember(id, principal, addr, now) {
                    return;
                }
                tx.send_replace(hints.live_paths(now));
                if hints.persist(&path).is_err() {
                    eprintln!("ASAS native route hint unavailable");
                }
            });
        }
        let _local_only_route = (!remote).then(|| route.clone());
        let run = self.run_inner_with_application(
            stop.clone(),
            remote.then_some(route),
            Some(driver.listener_address()),
            resume,
            (driver.observation_authority(), owner_uca_number),
            Some(driver.binding()),
        );
        tokio::pin!(run);
        let result = tokio::select! {
            result = &mut run => result,
            _ = driver.run() => {
                let _ = status("failed_closed");
                run.await
            }
        };
        let stopped = stop.load(std::sync::atomic::Ordering::Acquire)
            && result.as_ref().is_err_and(|err| {
                novovm_network::product_rendezvous_owned::is_local_owner_stop(err)
            });
        if let Err(error) = driver.shutdown().await {
            let _ = status("failed_closed");
            if stopped || result.is_ok() {
                return Err(error.context(FailureStage::AsasPlugin));
            }
            return result;
        }
        if stopped || result.is_ok() {
            status("stopped")
        } else {
            let _ = status("failed_closed");
            result
        }
    }

    fn activate_book(
        &self,
        endpoints: Vec<RelayEndpointV1>,
        expires: u64,
    ) -> Result<ServiceLeaseBookV1> {
        let path = self.policy.config.root.join("service.journal");
        let previous = if path.try_exists()? {
            Some(ServiceLeaseFileV1::open(&path, self.storage.clone())?)
        } else {
            None
        };
        let now = now_ms()?;
        let (book, file) = if let Some((file, bytes)) = previous {
            let mut book =
                restore_service_history(&self.policy, self.transition, &self.key, &bytes, now)?;
            let state: serde_json::Value = serde_json::from_slice(&bytes)?;
            let floor = state["current"]
                .as_array()
                .context("service sequence history")?
                .iter()
                .filter_map(|r| r["sequence"].as_u64())
                .max()
                .context("service revoked")?;
            let sequence = floor
                .max(self.policy.sequence_floor)
                .checked_add(1)
                .context("sequence exhausted")?;
            let record = sign_relay_record_v1(
                &self.key,
                &self.policy.config.record_id,
                endpoints,
                now,
                expires,
                sequence,
            )?;
            if book.is_self_owned() {
                book.attach_persistence(file.clone(), &bytes)?;
                book.replace_self_owned_records(vec![record], now)?;
            } else {
                book = book.prepare_self_owned_migration(
                    trust(self.policy.node_pin.clone()),
                    vec![record],
                    now,
                )?;
                let next = book.checkpoint()?;
                file.commit(&bytes, &next)?;
                book.attach_persistence(file.clone(), &next)?;
            }
            (book, file)
        } else {
            ensure!(
                self.transition && self.policy.legacy.is_none(),
                "fresh enrollment not authorized"
            );
            create(
                &self
                    .policy
                    .config
                    .root
                    .join("self-owned-activation.started"),
                b"NOVOVM self-owned activation v2",
            )?;
            let record = sign_relay_record_v1(
                &self.key,
                &self.policy.config.record_id,
                endpoints,
                now,
                expires,
                self.policy.sequence_floor,
            )?;
            let mut book = ServiceLeaseBookV1::new_self_owned(
                trust(self.policy.node_pin.clone()),
                vec![record],
                now,
                self.key.clone(),
            )?;
            let bytes = book.checkpoint()?;
            let file = ServiceLeaseFileV1::create(&path, self.storage.clone(), &bytes)?;
            book.attach_persistence(file.clone(), &bytes)?;
            (book, file)
        };
        drop(file); // The book retains its original durable file owner.
        Ok(book)
    }

    fn activate_carrier(
        &self,
        endpoint: &novovm_network::product_service_lease::IrohServiceEndpointV1,
        expires: u64,
    ) -> Result<Arc<ServiceLeaseHostV1>> {
        let mut book = self.activate_book(vec![endpoint.endpoint()?], expires)?;
        book.check_route(
            &self.policy.node_pin,
            endpoint.address.endpoint_key,
            endpoint.instance,
            now_ms()?,
        )?;
        let host = Arc::new(ServiceLeaseHostV1::new(self.key.clone(), book)?);
        // Publish the selected capability before Node::serve sees this host.
        // Identity, journal and term are unchanged; TLS keeps its own codec.
        if self.native_carrier_mailbox_v8() {
            host.rotate_native_carrier_mailbox_bulk_v1(true, now_ms()?, expires)?;
        } else if self.native_carrier_mailbox_v7() {
            host.rotate_native_carrier_mailbox_v7(true, now_ms()?, expires)?;
        }
        Ok(host)
    }

    async fn run_inner(self, stop: Arc<AtomicBool>) -> Result<()> {
        self.run_inner_with_application(stop, None, None, None, (None, None), None)
            .await
    }

    async fn run_inner_with_application(
        self,
        stop: Arc<AtomicBool>,
        application: Option<novovm_network::native_application::NativeApplicationRouteV1>,
        port: Option<Arc<novovm_relay::asas_route::ListenerAddresses>>,
        resume: Option<tokio::sync::watch::Receiver<Vec<(SocketAddr, u64)>>>,
        (observer_authority, owner_uca_number): (
            Option<novovm_relay::asas_route::ObservationAuthority>,
            Option<String>,
        ),
        binding: Option<novovm_network::novorudp::stun::Mapping>,
    ) -> Result<()> {
        let _running_lock = self._lock.clone();
        let config = self.policy.config.clone();
        let relay_only = relay_only(&self.policy);
        let direct_only = matches!(self.policy.carrier_mode, Some(CarrierMode::DirectOnly));
        let native_settings = self.policy.native_listener.clone();
        let native_selected = native_settings.is_some();
        let dual_selected = native_selected && self.native_carrier_mailbox_v8();
        let discovery_path = config.root.join("asas-discovery.json");
        let discovery = if discovery_path.try_exists()? {
            ensure!(
                dual_selected && !direct_only,
                "ASAS discovery requires the existing native+carrier owner selection"
            );
            let discovery: novovm_network::discovery_control::NativeLocatorDiscoveryV1 =
                serde_json::from_slice(&read_bounded(&discovery_path, 64 * 1024)?)?;
            ensure!(
                discovery.chain_id == config.chain_id,
                "ASAS discovery chain does not match the enrolled owner"
            );
            discovery.validate_application_transport()?;
            Some(discovery)
        } else {
            None
        };
        let relay_services_enabled = (!native_selected || dual_selected)
            && discovery.as_ref().map_or_else(
                || !effective_relays(&self.policy).is_empty(),
                |approved| !approved.relays.is_empty(),
            );
        let key = self.key.clone();
        let publish_root = config.root.clone();
        let mailbox_path = config.root.join("mailbox.sqlite");
        let mailbox_started = config.root.join("mailbox.started");
        let concurrency = novovm_network::service_concurrency::ServiceConcurrencyV1::from_host();
        let mailbox = (|| -> Result<_> {
            check_path(&mailbox_path)?;
            if mailbox_started.try_exists()? {
                ensure!(mailbox_path.is_file(), "missing enrolled mailbox storage");
            } else {
                ensure!(!mailbox_path.try_exists()?, "unrecognized mailbox storage");
                create(&mailbox_started, b"NOVONET shared mailbox v1")?;
            }
            let limits = storage_limits(self.policy.shared_storage_limit_mib)?;
            let mut store =
                novovm_network::mailbox_store::MailboxStore::open(&mailbox_path, limits)?;
            // The protected node-owner policy is authoritative at startup;
            // reconcile a prior local store preference without deleting data.
            store.set_storage_budget(
                self.policy
                    .shared_storage_limit_mib
                    .map(|_| limits.total_bytes),
                i64::try_from(now_ms()? / 1000)?,
            )?;
            let mailbox = Arc::new(novovm_network::mailbox_rpc::MailboxServiceV1::new(
                store,
                key.clone(),
            ));
            // Default request admission follows the SAME owner as all carriers.
            // Binding again on reconnect cannot replenish this shared budget.
            mailbox.bind_default_request_rate_v1(concurrency.clone())?;
            Ok(mailbox)
        })()
        .context(FailureStage::MailboxOpen)?;
        #[cfg(feature = "tls-transport")]
        let private_apfl = private_apfl_ingress(
            &config.root,
            dual_selected,
            self.policy.shared_storage_limit_mib,
        )?;
        let mailbox_status = mailbox.clone();
        let publish = move |record: &novovm_network::product_directory::PeerSignedRelayRecordV1| {
            (|| -> Result<()> {
            atomic(
                &publish_root.join("self-owned-record.json"),
                &serde_json::to_vec(record)?,
            )?;
            atomic(
                &publish_root.join("status.json"),
                &serde_json::to_vec(
                    &serde_json::json!({"version":2,"phase":"serving","publisherRequired":false,"anonymous":false,"carrierMode":if dual_selected {"native+carrier"} else if native_selected {"native"} else if relay_only {"relay-only"} else if direct_only {"direct-only"} else {"automatic"},"relayServicesEnabled":relay_services_enabled,"mailboxTimings":mailbox_status.timing_snapshot_v1()}),
                )?,
            )
            })().context(FailureStage::Publish)
        };
        let native = if let Some(settings) = native_settings {
            use novovm_network::product_rendezvous_owned::NativeMailboxListenerV7;
            let ports = LocalPorts::load(&config.root);
            let with_application = application.map(|route| {
                novovm_network::novorudp::stun::bind_after_restart(
                    settings.listen,
                    ports.preferred(settings.listen),
                    |listen| {
                        NativeMailboxListenerV7::bind_adaptive_with_application(
                            listen,
                            settings.advertised,
                            key.clone(),
                            stop.clone(),
                            (settings.max_connections, settings.max_bytes_per_minute),
                            concurrency.clone(),
                            route.clone(),
                        )
                    },
                )
            });
            let selected = match with_application {
                Some(Ok(mut listener)) => {
                    novovm_network::native_application::timing::record(
                        "locator",
                        format_args!("startup=udp_bound"),
                    );
                    let dynamic = settings.listen.port() == 0 && settings.advertised.port() == 0;
                    let mut dynamic_port = (settings.listen.is_ipv4() && dynamic)
                        .then_some(listener.route().address.port());
                    let dynamic_v6 = (settings.listen.is_ipv6() && dynamic)
                        .then_some(listener.route().address.port());
                    if let Some(handle) = binding.filter(|_| observer_authority.is_some()) {
                        if settings.listen.is_ipv4() {
                            listener.enable_binding_hints(handle)?;
                        } else if let Some(ip) =
                            settings.paired_ipv4.filter(|_| discovery.is_some())
                        {
                            match listener.enable_paired_ipv4(ip, ports.v4, handle) {
                                Ok(local) => {
                                    dynamic_port = Some(local.port());
                                    if let Some(addresses) = &port {
                                        addresses.set_paired(local);
                                    }
                                    #[cfg(windows)]
                                    if dual_selected && dynamic {
                                        if let Err(error) =
                                            follow_paired_address(&mut listener, settings.clone(), port.clone())
                                        {
                                            eprintln!("ASAS paired updates unavailable: {error}");
                                        }
                                    }
                                    novovm_network::native_application::timing::record(
                                        "locator",
                                        format_args!("startup=paired_ipv4_bound"),
                                    );
                                }
                                Err(error) => {
                                    // DHCP can move between address selection and bind.
                                    // Preserve the primary socket and the authorized relay.
                                    let kind =
                                        error.downcast_ref::<std::io::Error>().map(|e| e.kind());
                                    eprintln!("ASAS paired IPv4 binding unavailable: {kind:?}");
                                }
                            }
                        }
                    }
                    if settings.return_paths.is_empty() {
                        if let Some(rx) = resume {
                            listener.follow_return_paths(rx)?;
                        }
                    } else {
                        listener.set_return_paths(settings.return_paths.clone())?;
                    }
                    if let Some(port) = port {
                        port.set_primary(listener.route().address);
                    }
                    let _ = atomic(&config.root.join("asas-status.json"), serde_json::json!({
                        "version":1,"phase":"native_route_bound","remoteRouteReady":true,"inferenceVerified":false,
                        "dynamicLocalPort":dynamic_port,"dynamicV6LocalPort":dynamic_v6,
                        "crossDeviceVerified":false,"carrierFallbackReady":false
                    }).to_string().as_bytes());
                    Some(listener)
                }
                Some(Err(_)) => {
                    let _ = atomic(&config.root.join("asas-status.json"), br#"{"version":1,"phase":"route_unavailable","remoteRouteReady":false,"inferenceVerified":false}"#);
                    None
                }
                None => None,
            };
            Some(match selected {
                Some(listener) => listener,
                None => NativeMailboxListenerV7::bind_adaptive_with_limits(
                    settings.listen,
                    settings.advertised,
                    key.clone(),
                    stop.clone(),
                    settings.max_connections,
                    settings.max_bytes_per_minute,
                    concurrency.clone(),
                )
                .context(FailureStage::NativeBind)?,
            })
        } else {
            None
        };
        let native = if let Some(approved) = &discovery {
            let owner_address = if let (Some(number), Some((pins, verify))) =
                (owner_uca_number.as_deref(), observer_authority.as_ref())
            {
                use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
                let authorized = async {
                    ensure!(*pins == approved.pins(), "ASAS owner chain domain mismatch");
                    let address = ProofPositionV2::identity(parse_identity_number(number)?);
                    verify(address, key.public_key().to_vec()).await?;
                    Ok::<_, anyhow::Error>(address)
                }
                .await;
                match authorized {
                    Ok(address) => Some(address),
                    Err(_) => {
                        eprintln!("ASAS UCA directory position not yet verified");
                        None
                    }
                }
            } else {
                None
            };
            let listener = native
                .context("ASAS discovery requires its existing native application listener")?;
            let mut listener = match owner_address {
                Some(address) => {
                    listener.with_uca_application_discovery(approved.clone(), address)?
                }
                None => listener.with_application_discovery(approved.clone())?,
            };
            if let Some((pins, authority)) = observer_authority {
                if pins == approved.pins() {
                    listener = listener.with_observation_authority_v2(authority);
                    let path = config.root.join("asas-observation-probes.json");
                    if path.try_exists()? {
                        listener = listener.with_pinned_observation_probes(serde_json::from_slice(
                            &read_bounded(&path, 32 * 1024)?,
                        )?)?;
                    }
                }
            }
            Some(listener)
        } else {
            native
        };
        // Heap-hold the selected lifetime future so the Windows 1 MiB main
        // stack retains room for the original cryptographic initialization.
        // This neither spawns a task nor allocates per connection or packet.
        if native_selected && !dual_selected {
            let listener = native.context("native listener missing")?;
            let result = Box::pin(
                novovm_network::product_rendezvous_owned::run_self_owned_native_mailbox_v7(
                    listener,
                    key,
                    stop,
                    mailbox,
                    move |endpoint, expires| {
                        (|| -> Result<_> {
                            let mut book =
                                self.activate_book(vec![endpoint.endpoint()?], expires)?;
                            book.check_native_mailbox_route_v7(
                                &self.policy.node_pin,
                                endpoint,
                                now_ms()?,
                            )?;
                            Ok(Arc::new(ServiceLeaseHostV1::new(self.key.clone(), book)?))
                        })()
                        .context(FailureStage::Activate)
                    },
                    publish,
                ),
            )
            .await;
            return stage_result(result, FailureStage::TransportRun);
        }
        let carrier = (|| -> Result<_> {
            // Opt-in ASAS discovery follows the active interface instead of the
            // address that was bound when this persistent owner was enrolled.
            let carrier = if let Some(approved) = &discovery {
                approved.carrier_config()?
            } else {
                let mut carrier =
                    IrohConfigV1::new(effective_relays(&self.policy), config.nameserver)?;
                if let Some(bind) = config.bind_address {
                    carrier = carrier.with_bind_address(bind)?;
                }
                carrier
            };
            let mut carrier = carrier
                .with_owned_service_identity(self.transport.clone())?
                .with_service_concurrency(concurrency.clone());
            if relay_only {
                carrier = carrier.with_relay_only()?;
            }
            Ok(carrier)
        })()
        .context(FailureStage::CarrierSetup)?;
        #[cfg(feature = "tls-transport")]
        let tls = if let Some(settings) = &self.policy.tls_listener {
            let mut seed = Zeroizing::new([0u8; 32]);
            hkdf::Hkdf::<sha2::Sha256>::new(Some(&self.policy.node_pin), self.transport.as_ref())
                .expand(b"NOVOVM/self-owned/TLS-transport/v1", seed.as_mut())
                .map_err(|_| anyhow::anyhow!("TLS key derivation failed"))
                .context(FailureStage::CarrierSetup)?;
            let listener =
                novovm_network::product_rendezvous_owned::TlsMailboxListenerV1::bind_adaptive_with_capacity(
                    settings.listen,
                    settings.advertised,
                    seed,
                    stop.clone(),
                    settings.max_connections,
                    concurrency.clone(),
                )
                .await
                .context(FailureStage::TlsBind)?;
            Some(if settings.native_mailbox_v8 {
                listener.with_native_mailbox_v8()
            } else {
                listener
            })
        } else {
            None
        };
        let activate =
            move |endpoint: &novovm_network::product_service_lease::IrohServiceEndpointV1,
                  expires| {
                self.activate_carrier(endpoint, expires)
                    .context(FailureStage::Activate)
            };
        #[cfg(feature = "tls-transport")]
        let result = if let Some(native) = native {
            Box::pin(
                novovm_network::product_rendezvous_owned::run_self_owned_node_with_native_tls_v8(
                    carrier,
                    key,
                    config.allowed_clients.clone(),
                    stop,
                    mailbox,
                    native,
                    tls,
                    private_apfl,
                    activate,
                    publish,
                ),
            )
            .await
        } else if let Some(tls) = tls {
            Box::pin(
                novovm_network::product_rendezvous_owned::run_self_owned_node_with_tls_v1(
                    carrier,
                    key,
                    config.allowed_clients.clone(),
                    stop,
                    mailbox,
                    tls,
                    activate,
                    publish,
                ),
            )
            .await
        } else {
            Box::pin(run_self_owned_node_v1(
                carrier,
                key,
                config.allowed_clients.clone(),
                stop,
                Some(mailbox),
                activate,
                publish,
            ))
            .await
        };
        #[cfg(not(feature = "tls-transport"))]
        let result = if let Some(native) = native {
            Box::pin(
                novovm_network::product_rendezvous_owned::run_self_owned_node_with_native_v7(
                    carrier,
                    key,
                    config.allowed_clients.clone(),
                    stop,
                    mailbox,
                    native,
                    activate,
                    publish,
                ),
            )
            .await
        } else {
            Box::pin(run_self_owned_node_v1(
                carrier,
                key,
                config.allowed_clients.clone(),
                stop,
                Some(mailbox),
                activate,
                publish,
            ))
            .await
        };
        stage_result(result, FailureStage::TransportRun)
    }
}
fn relay_only(policy: &Policy) -> bool {
    match policy.carrier_mode {
        Some(CarrierMode::Automatic | CarrierMode::DirectOnly) => false,
        Some(CarrierMode::RelayOnly) => true,
        None => policy.config.relay_only,
    }
}
fn effective_relays(policy: &Policy) -> &[String] {
    if matches!(policy.carrier_mode, Some(CarrierMode::DirectOnly)) {
        &[]
    } else {
        &policy.config.relays
    }
}
fn trust(pin: Vec<u8>) -> SelfOwnedTrustV1 {
    SelfOwnedTrustV1 {
        version: 2,
        node_pins: [pin].into(),
    }
}

fn restore_service_history(
    policy: &Policy,
    transition: bool,
    key: &TransportIdentity,
    bytes: &[u8],
    now: u64,
) -> Result<ServiceLeaseBookV1> {
    let state: serde_json::Value = serde_json::from_slice(bytes)?;
    ensure!(
        state["version"] == 3,
        "incompatible service checkpoint version"
    );
    // Both current checkpoint contracts are v3. Their distinct trust fields,
    // not the version or a failed restore attempt, select the owning decoder.
    match (state.get("trust"), state.get("signers")) {
        (Some(_), None) => ServiceLeaseBookV1::restore_self_owned(
            trust(policy.node_pin.clone()),
            bytes,
            now,
            key.clone(),
        ),
        (None, Some(_)) => {
            ensure!(
                transition && policy.legacy.is_some() && policy.legacy_owner_checkpoint.is_some(),
                "endorsed history requires explicit protected migration policy"
            );
            #[cfg(target_os = "linux")]
            anyhow::bail!("Linux does not accept legacy service history");
            #[cfg(windows)]
            {
                let old = policy.legacy.as_ref().context("legacy policy missing")?;
                ServiceLeaseBookV1::restore(old.epoch.validate()?.1, bytes, now, key.clone())
            }
        }
        _ => anyhow::bail!("ambiguous or unknown service checkpoint trust contract"),
    }
}
fn read_storage_key(root: &Path, explicit_legacy: bool) -> Result<Zeroizing<[u8; 32]>> {
    let material = read_custody(&root.join(KEYS_FILE))?;
    let storage = if material.len() == 40 && &material[..8] == b"NVKEYS04" {
        Zeroizing::new(<[u8; 32]>::try_from(&material[8..])?)
    } else if explicit_legacy && material.len() == 72 && &material[..8] == b"NVKEYS03" {
        // An explicit existing-owner migration retains its storage history.
        // The discarded old signature seed is never a native identity input.
        Zeroizing::new(<[u8; 32]>::try_from(&material[40..])?)
    } else {
        anyhow::bail!("incompatible owner custody; explicit legacy migration required");
    };
    ensure!(*storage != [0; 32], "empty owner storage key");
    Ok(storage)
}

#[cfg(windows)]
fn create_custody(path: &Path, data: &[u8]) -> Result<()> {
    create(path, &windows_custody::protect(data)?)
}
#[cfg(windows)]
fn read_custody(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    windows_custody::unprotect(&read_bounded(path, windows_custody::MAX_PROTECTED_BYTES)?)
}
#[cfg(windows)]
fn save_custody(path: &Path, data: &[u8]) -> Result<()> {
    let sealed = windows_custody::protect(data)?;
    ensure!(
        windows_custody::unprotect(&sealed)?.as_slice() == data,
        "custody roundtrip differs"
    );
    replace_protected(path, &sealed)
}
#[cfg(target_os = "linux")]
use crate::linux_custody::{create_custody, read_custody, save_custody};

/// Replace an already validated DPAPI blob under the exclusive owner lock.
/// Both old and new contents are sealed; no raw key is written to disk. A
/// same-directory rename is the sole commit point, with Windows write-through.
#[cfg(windows)]
fn replace_protected(path: &Path, sealed: &[u8]) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    check_path(path)?;
    ensure!(path.is_file(), "existing custody required");
    let stage = path.with_extension(format!("{:016x}.pending", rand::random::<u64>()));
    create(&stage, sealed)?;
    let from: Vec<_> = stage.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both zero-terminated paths are live; files are closed and synced,
    // same-directory, checked for reparse points, and owned by the lock holder.
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        let error = std::io::Error::last_os_error();
        let _ = std::fs::remove_file(&stage);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey; // Iroh carrier key fixtures only.
    fn component_key(seed: u8) -> TransportIdentity {
        crate::transport_identity::component_identity([seed; 32])
    }
    use super::*;
    use novovm_network::{
        mailbox_receipt::StoreReceiptV1,
        mailbox_rpc::{MailboxReplyV1 as Reply, MailboxRequestV1 as Request},
        mailbox_structured::{native_session::*, LIMITS, STREAM},
        novorudp::{
            endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
            fragments::ReassemblyLimits,
            object_link::{NativeLaneConfig, NativeObjectLink, NativeSendLimits, NativeSendPolicy},
            NovoRudpPacingProfile, NovoRudpWindowConfig,
        },
        product_directory::PeerSignedRelayRecordV1,
        product_service_lease::NativeMailboxEndpointV7,
    };
    use std::{
        net::UdpSocket,
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };

    struct Fixture(Config);
    #[test]
    fn current_self_owned_journal_reopens_and_reactivates_without_legacy_policy() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let path = fixture.0.root.join("service.journal");
        let (file, before) = ServiceLeaseFileV1::open(&path, owner.storage.clone())?;
        let state: serde_json::Value = serde_json::from_slice(&before)?;
        assert_eq!(state["version"], 3);
        assert!(state.get("trust").is_some() && state.get("signers").is_none());
        let previous_sequence = state["current"][0]["sequence"].as_u64().unwrap();
        drop(file);
        drop(owner);
        let owner = fixture.open()?;
        let endpoint = NativeMailboxEndpointV7 {
            address: "127.0.0.1:1".parse()?,
            max_connections: 4,
            max_bytes_per_minute: 64 * 1024 * 1024,
        };
        let book = owner.activate_book(vec![endpoint.endpoint()?], now_ms()? + 90_000)?;
        assert!(book.is_self_owned());
        assert!(book.self_owned_records()?[0].sequence > previous_sequence);
        drop(book);
        drop(owner);
        fixture.open()?;
        Ok(())
    }

    #[test]
    fn checkpoint_dispatch_rejects_old_or_ambiguous_shapes_without_rewriting_history() -> Result<()>
    {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let path = fixture.0.root.join("service.journal");
        let encrypted = std::fs::read(&path)?;
        let (file, bytes) = ServiceLeaseFileV1::open(&path, owner.storage.clone())?;
        drop(file);
        let state: serde_json::Value = serde_json::from_slice(&bytes)?;
        for version in [1, 2] {
            let mut old = state.clone();
            old["version"] = version.into();
            assert!(restore_service_history(
                &owner.policy,
                true,
                &owner.key,
                &serde_json::to_vec(&old)?,
                now_ms()?
            )
            .is_err());
        }
        let mut ambiguous = state;
        ambiguous["signers"] = serde_json::json!([]);
        assert!(restore_service_history(
            &owner.policy,
            true,
            &owner.key,
            &serde_json::to_vec(&ambiguous)?,
            now_ms()?
        )
        .is_err());
        assert_eq!(std::fs::read(path)?, encrypted);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn endorsed_v3_history_requires_explicit_transition_before_self_owned_activation() -> Result<()>
    {
        use novovm_network::product_directory::{
            sign_bootstrap_manifest_v1, BootstrapSourceKindV1, BootstrapSourceV1,
            BootstrapTrustPolicyV1, SignedBootstrapManifestV1,
        };
        use novovm_network::{
            iroh_transport::IrohAddressV1, product_service_lease::IrohServiceEndpointV1,
        };
        let fixture = Fixture::new()?;
        let mut owner = fixture.provision()?;
        let now = now_ms()?;
        let endpoint = IrohServiceEndpointV1 {
            instance: [7; 32],
            address: IrohAddressV1 {
                endpoint_key: SigningKey::from_bytes(&owner.transport)
                    .verifying_key()
                    .to_bytes(),
                direct: vec!["127.0.0.1:23456".parse()?],
                relays: vec![],
            },
        }
        .endpoint()?;
        let record = sign_relay_record_v1(
            &owner.key,
            &fixture.0.record_id,
            vec![endpoint.clone()],
            now,
            now + 90_000,
            8,
        )?;
        let signer = component_key(70);
        let mut manifest = SignedBootstrapManifestV1 {
            version: 2,
            suite: 65,
            manifest_id: "explicit-owner-transition".into(),
            issued_at_ms: now,
            expires_at_ms: now + 90_000,
            candidate_limit: 1,
            full_raw_ip_directory_embedded: false,
            requires_single_official_relay: false,
            requires_single_official_domain: false,
            relay_records: vec![record],
            signatures: vec![],
        };
        sign_bootstrap_manifest_v1(&mut manifest, &signer)?;
        let endorsed = ServiceLeaseBookV1::new(
            BootstrapTrustPolicyV1::single_signer(signer.public_key().to_vec()),
            vec![BootstrapSourceV1 {
                source_kind: BootstrapSourceKindV1::FriendInvite,
                priority: 0,
                manifest,
            }],
            now,
            owner.key.clone(),
        )?
        .checkpoint()?;
        // Same version as the self-owned contract, but never its decoder.
        assert!(restore_service_history(&owner.policy, true, &owner.key, &endorsed, now).is_err());
        owner.policy.legacy = Some(serde_json::from_value(serde_json::json!({
            "version":2, "prepare_before_ms":5000, "epoch": {
                "version":3,"engineering_direct_allowed":true,
                "relay_identity_key_path":fixture.0.root.join("component-purpose.key"),"chain_id":7,
                "library":fixture.0.root.join("component-library"),"library_sha256":"a".repeat(64),
                "trusted_signers":[signer.public_key()],"minimum_signatures":1,
                "allowed_clients":[component_key(41).public_key()],"relays":[],"nameserver":"127.0.0.1",
                "bind_address":"127.0.0.1:0","relay_only":false,
                "journal_path":fixture.0.root.join("service.journal"),"source_path":fixture.0.root.join("authority.json"),
                "enroll":false,"record_id":fixture.0.record_id,"grant_sequence":1,"run_for_ms":10000,"max_sessions":64
            }
        }))?);
        owner.policy.legacy_owner_checkpoint = Some("retained owner reservation provenance".into());
        assert!(restore_service_history(&owner.policy, false, &owner.key, &endorsed, now).is_err());
        let book = restore_service_history(&owner.policy, true, &owner.key, &endorsed, now)?;
        assert!(!book.is_self_owned());
        let migrated = book
            .prepare_self_owned_migration(
                trust(owner.policy.node_pin.clone()),
                vec![sign_relay_record_v1(
                    &owner.key,
                    &fixture.0.record_id,
                    vec![endpoint],
                    now,
                    now + 90_000,
                    9,
                )?],
                now,
            )?
            .checkpoint()?;
        assert!(
            restore_service_history(&owner.policy, false, &owner.key, &migrated, now)?
                .is_self_owned()
        );
        Ok(())
    }

    #[test]
    fn fresh_owner_storage_only_custody_rejects_implicit_old_signature_seed() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let storage = owner.storage.clone();
        drop(owner);
        let key_path = fixture.0.root.join(KEYS_FILE);
        let fresh = read_custody(&key_path)?;
        assert_eq!(fresh.len(), 40);
        assert_eq!(&fresh[..8], b"NVKEYS04");
        let mut legacy = Zeroizing::new(vec![0u8; 72]);
        legacy[..8].copy_from_slice(b"NVKEYS03");
        legacy[8..40].fill(13);
        legacy[40..].copy_from_slice(storage.as_ref());
        save_custody(&key_path, &legacy)?;
        let preserved = std::fs::read(&key_path)?;
        assert!(read_storage_key(&fixture.0.root, false).is_err());
        assert!(fixture.open().is_err());
        assert!(*read_storage_key(&fixture.0.root, true)? == *storage);
        assert_eq!(std::fs::read(&key_path)?, preserved);
        Ok(())
    }

    #[test]
    fn shared_storage_owner_choice_survives_policy_reopen() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        ensure!(owner.policy.shared_storage_limit_mib.is_none());
        owner.set_storage_limit_mib(Some(500))?;
        let owner = fixture.open()?;
        ensure!(owner.policy.shared_storage_limit_mib == Some(500));
        owner.set_storage_limit_mib(None)?;
        let owner = fixture.open()?;
        ensure!(owner.policy.shared_storage_limit_mib.is_none());
        ensure!(owner.set_storage_limit_mib(Some(499)).is_err());
        ensure!(fixture.open()?.policy.shared_storage_limit_mib.is_none());
        ensure!(storage_limits(Some(u64::MAX)).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn maximum_public_client_policy_uses_original_serialization_and_reopens_dpapi() -> Result<()> {
        let fixture = Fixture::new()?;
        let mut config = fixture.0.clone();
        config.allowed_clients = (1..=16)
            .map(|i| component_key(i).public_key().to_vec())
            .collect();
        let key = component_key(71);
        let owner = Owner::open_with_identity(config.clone(), true, None, key.clone(), None)?;
        let policy = serde_json::to_vec(&owner.policy)?;
        let plaintext = read_custody(&config.root.join(POLICY_FILE))?;
        assert_eq!(plaintext.len(), 40 + policy.len());
        assert_eq!(&plaintext[40..], policy);
        assert!(
            plaintext.len() > 65536,
            "maximum approved client count must exceed old read cap"
        );
        let mut sealed = std::fs::read(config.root.join(POLICY_FILE))?;
        assert!(sealed.len() > 65536);
        assert_eq!(&*windows_custody::unprotect(&sealed)?, plaintext.as_slice());
        eprintln!(
            "original NVOWN003 policy clients=16 plaintext_bytes={} protected_bytes={}",
            plaintext.len(),
            sealed.len()
        );
        let midpoint = sealed.len() / 2;
        sealed[midpoint] ^= 1;
        assert!(windows_custody::unprotect(&sealed).is_err());
        drop(owner.activate_book(
            vec![NativeMailboxEndpointV7 {
                    address: "127.0.0.1:1".parse()?,
                    max_connections: 4,
                    max_bytes_per_minute: 64 * 1024 * 1024,
                }
                .endpoint()?],
            now_ms()? + 90_000,
        )?);
        drop(owner);
        let reopened = Owner::open_with_identity(config, false, None, key, None)?;
        assert_eq!(reopened.policy.config.allowed_clients.len(), 16);
        assert_eq!(serde_json::to_vec(&reopened.policy)?, policy);
        Ok(())
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let root = std::env::temp_dir().join(format!(
                "novovm-native-owner-{:016x}",
                rand::random::<u64>()
            ));
            std::fs::create_dir(&root)?;
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
                crate::linux_custody::prepare_test_credential()?;
            }
            let config = Config {
                version: 3,
                root,
                transport_identity_path: PathBuf::from("component-fixture-not-custody"),
                chain_id: 7,
                library: PathBuf::from("component-fixture-not-runtime"),
                library_sha256: "0".repeat(64),
                allowed_clients: [component_key(41).public_key().to_vec()].into(),
                relays: vec![],
                nameserver: "127.0.0.1".parse()?,
                bind_address: Some("127.0.0.1:0".parse()?),
                relay_only: false,
                record_id: "native-owner-fixture".into(),
            };
            Ok(Self(config))
        }
        fn provision(&self) -> Result<Owner> {
            let owner =
                Owner::open_with_identity(self.0.clone(), true, None, component_key(71), None)?;
            let mut route = settings();
            route.advertised.set_port(1);
            let endpoint = NativeMailboxEndpointV7 {
                address: route.advertised,
                max_connections: route.max_connections.unwrap(),
                max_bytes_per_minute: route.max_bytes_per_minute.unwrap(),
            };
            // Test-only initial journal; run() replaces it with the bound route.
            drop(owner.activate_book(vec![endpoint.endpoint()?], now_ms()? + 90_000)?);
            Ok(owner)
        }
        fn open(&self) -> Result<Owner> {
            Owner::open_with_identity(self.0.clone(), false, None, component_key(71), None)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.root);
        }
    }
    #[cfg(windows)]
    #[test]
    fn native_return_paths_prune_sealed_history_before_another_login() -> Result<()> {
        let fixture = Fixture::new()?;
        let path = fixture.0.root.join("asas-udp-hints.sealed");
        let mut hints = AsasReturnHints {
            owner: "server".into(),
            ..Default::default()
        };
        let peers = std::collections::BTreeMap::from([("peer".into(), "user".into())]);
        let old = "[2606:4700::1]:55497".parse()?;
        let new = "[2606:4700::2]:55497".parse()?;
        assert!(hints.remember("peer", "user", old, 1));
        assert!(hints.remember("peer", "user", new, 2));
        hints.persist(&path)?;
        let reopen =
            || -> Result<AsasReturnHints> { Ok(serde_json::from_slice(&read_custody(&path)?)?) };
        assert_eq!(
            reopen()?.restore_and_prune(&path, "server".into(), &peers, 86_400_001),
            [new]
        );
        let mut pruned = reopen()?;
        assert!(pruned.previous.is_empty());
        assert_eq!(pruned.entries.len(), 1);
        pruned.restore_and_prune(&path, "server".into(), &Default::default(), 86_400_001);
        assert!(reopen()?
            .restore("server".into(), &peers, 86_400_001)
            .is_empty());
        Ok(())
    }

    #[test]
    fn native_return_paths_rotate_and_reopen_without_extending_old_observations() {
        let mut hints: AsasReturnHints = serde_json::from_str(
            r#"{"owner":"server","entries":{"peer":["user","[2606:4700::1]:55497",1]}}"#,
        )
        .unwrap();
        let peers = std::collections::BTreeMap::from([("peer".into(), "user".into())]);
        let old = "[2606:4700::1]:55497".parse().unwrap();
        let new = "[2606:4700::2]:55497".parse().unwrap();
        assert!(hints.remember("peer", "user", new, 100));
        assert!(hints.remember("peer", "user", new, 101));
        assert!(!hints.remember("peer", "user", "[fd00::1]:55497".parse().unwrap(), 102));
        let bytes = serde_json::to_vec(&hints).unwrap();
        let mut reopened: AsasReturnHints = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reopened.restore("server".into(), &peers, 102), [old, new]);
        assert_eq!(reopened.live_paths(102), [(new, 86_400_101), (old, 60_001)]);
        assert_eq!(reopened.live_paths(60_001), [(new, 86_400_101)]);
        assert!(reopened.live_paths(86_400_101).is_empty());
        assert_eq!(reopened.restore("server".into(), &peers, 86_400_001), [new]);
        assert!(hints
            .restore("server".into(), &Default::default(), 102)
            .is_empty());
        assert!(hints.restore("server".into(), &peers, 103).is_empty());
        assert!(reopened.remember("peer", "user", old, 86_400_002));
        assert!(reopened
            .restore("other".into(), &peers, 86_400_003)
            .is_empty());
    }

    #[test]
    fn native_return_paths_ipv4_require_recent_same_device_native_input() {
        let mut hints = AsasReturnHints::default();
        let addr = "8.8.8.8:45001".parse().unwrap();
        let mut event = |id, owner, source, now| hints.ipv4_return(id, owner, source, now);
        assert_eq!(event("a", "p", None, 10), None);
        assert_eq!(event("a", "p", Some(addr), 20), None);
        assert_eq!(event("b", "p", None, 21), None);
        assert_eq!(event("a", "p", None, 22), Some((addr, 60_020)));
        assert_eq!(event("a", "p", None, 23), None);
        event("a", "p", Some(addr), 30);
        assert_eq!(event("a", "q", None, 31), None);
        event("a", "p", Some(addr), 40);
        assert_eq!(event("a", "p", None, 60_040), None);
        event("a", "p", Some("192.168.1.2:45001".parse().unwrap()), 70_000);
        assert_eq!(event("a", "p", None, 70_001), None);
    }

    #[test]
    fn native_return_paths_reject_retired_private_and_stale_sources() {
        let mut hints = AsasReturnHints {
            owner: "server".into(),
            ..Default::default()
        };
        let addr = "[2606:4700::1]:55497".parse().unwrap();
        let now = 100_000_000;
        let mut peers = std::collections::BTreeMap::new();
        for (id, source, at) in [
            ("live", addr, now),
            ("retired", addr, now),
            ("changed", addr, now),
            ("stale", addr, 1),
            ("future", addr, now + 1),
            ("private", "[fd00::1]:55497".parse().unwrap(), now),
        ] {
            hints.entries.insert(id.into(), ("user".into(), source, at));
            peers.insert(id.to_owned(), "user".to_owned());
        }
        peers.remove("retired");
        peers.insert("changed".into(), "other".into());
        assert_eq!(hints.restore("server".into(), &peers, now), [addr]);
        assert_eq!(hints.entries.len(), 1);
        assert!(hints.entries.contains_key("live"));
        assert!(hints
            .restore("another-server".into(), &peers, now)
            .is_empty());
    }

    #[test]
    fn native_return_paths_are_public_local_policy_only() {
        let mut cfg = settings();
        assert!(cfg.validate().is_ok());
        assert!(serde_json::to_value(&cfg)
            .unwrap()
            .get("return_paths")
            .is_none());
        cfg.return_paths = vec!["[2606:4700::1]:50000".parse().unwrap()];
        assert!(cfg.validate().is_err());
        cfg.listen = "[::]:0".parse().unwrap();
        cfg.advertised = "[2606:4700::2]:50000".parse().unwrap();
        assert!(cfg.validate().is_ok());
        cfg.return_paths.push(cfg.return_paths[0]);
        assert!(cfg.validate().is_err());
        for addr in [
            "[::1]:50000",
            "[fd00::1]:50000",
            "[2606:4700::1]:53",
            "127.0.0.1:50000",
        ] {
            cfg.return_paths = vec![addr.parse().unwrap()];
            assert!(cfg.validate().is_err());
        }
    }

    fn settings() -> NativeListenerConfig {
        NativeListenerConfig {
            paired_ipv4: None,
            return_paths: Vec::new(),
            version: 1,
            listen: "127.0.0.1:0".parse().unwrap(),
            advertised: "127.0.0.1:0".parse().unwrap(),
            max_connections: Some(4),
            max_bytes_per_minute: Some(64 * 1024 * 1024),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn prepared_native_owner_activates_once_without_replacing_custody() -> Result<()> {
        let fixture = Fixture::new()?;
        let root = &fixture.0.root;
        let prepare = |listener| {
            Owner::open_with_identity(
                fixture.0.clone(),
                true,
                None,
                component_key(71),
                Some(listener),
            )
        };
        drop(prepare(settings())?);
        let policy = std::fs::read(root.join(POLICY_FILE))?;
        assert!(!root.join("service.journal").exists());
        assert!(!root.join("self-owned-record.json").exists());
        drop(prepare(settings())?);
        let mut different = settings();
        different.advertised.set_port(40001);
        assert!(prepare(different).is_err());
        assert_eq!(std::fs::read(root.join(POLICY_FILE))?, policy);

        let expires = (now_ms()? / 1000) as i64 + 600;
        let (first, sequence) = exchange(&fixture, None, expires).await?;
        let (second, next) = exchange(&fixture, Some(&first), expires).await?;
        assert!(next > sequence);
        assert_eq!(first.signature, second.signature);
        assert_eq!(std::fs::read(root.join(POLICY_FILE))?, policy);
        std::fs::remove_file(root.join("service.journal"))?;
        assert!(fixture.open().is_err());
        assert!(prepare(settings()).is_err());
        Ok(())
    }

    #[test]
    fn failure_evidence_keeps_typed_first_boundary_without_private_error_text() -> Result<()> {
        let error = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "private-path-and-identity",
        ))
        .context(FailureStage::Publish);
        let error = stage_result::<()>(Err(error), FailureStage::TransportRun).unwrap_err();
        let evidence = FailureEvidence::from_error(&error);
        assert_eq!(evidence.stage, FailureStage::Publish);
        assert_eq!(evidence.kind, FailureKind::Io);
        assert_eq!(evidence.io_kind, Some("permission_denied"));
        let encoded = serde_json::to_string(&evidence)?;
        assert!(!encoded.contains("private-path"));
        // A similar-looking message is not promoted to an IO or timeout class.
        let untyped = FailureEvidence::from_error(&anyhow::anyhow!("permission denied timeout"));
        assert_eq!(untyped.kind, FailureKind::Other);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn asas_invalid_configuration_preserves_original_l3_owner_and_failure() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let root = &fixture.0.root;
        let identities =
            [KEYS_FILE, POLICY_FILE].map(|name| std::fs::read(root.join(name)).unwrap());
        atomic(&root.join("asas.json"), b"not valid json")?;
        // Stop at the original mailbox boundary rather than opening a network.
        std::fs::create_dir(root.join("mailbox.sqlite"))?;
        owner
            .run(Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err();
        let plugin: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("asas-status.json"))?)?;
        assert_eq!(plugin["phase"], "failed_closed");
        assert_eq!(plugin["remoteRouteReady"], false);
        let original: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("last-failure.json"))?)?;
        assert_eq!(original["failure"]["stage"], "mailbox_open");
        for (index, name) in [KEYS_FILE, POLICY_FILE].iter().enumerate() {
            assert_eq!(std::fs::read(root.join(name))?, identities[index]);
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn asas_diagnostic_write_failure_cannot_replace_the_original_owner_failure() -> Result<()>
    {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let root = &fixture.0.root;
        atomic(&root.join("asas.json"), b"not valid json")?;
        std::fs::create_dir(root.join("asas-status.json"))?;
        std::fs::create_dir(root.join("mailbox.sqlite"))?;
        owner
            .run(Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err();
        let original: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("last-failure.json"))?)?;
        assert_eq!(original["failure"]["stage"], "mailbox_open");
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mailbox_start_failure_is_retained_and_duplicate_start_cannot_overwrite_it(
    ) -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let root = &fixture.0.root;
        // Real incompatible local storage fails before any network is opened.
        std::fs::create_dir(root.join("mailbox.sqlite"))?;
        owner
            .run(Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err();
        let bytes = std::fs::read(root.join("last-failure.json"))?;
        let failure: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(failure["failure"]["stage"], "mailbox_open");
        let status: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("status.json"))?)?;
        assert_eq!(status["phase"], "failed_closed");
        assert_eq!(status["failure"], failure["failure"]);
        let reopened = fixture.open()?;
        let status_before = std::fs::read(root.join("status.json"))?;
        assert!(fixture.open().is_err());
        assert_eq!(std::fs::read(root.join("status.json"))?, status_before);
        assert_eq!(std::fs::read(root.join("last-failure.json"))?, bytes);
        // Successful later lifecycle reporting does not erase the last failure.
        let evidence = RunEvidence {
            root: root.clone(),
            _lock: reopened._lock.clone(),
        };
        atomic(
            &root.join("status.json"),
            br#"{"version":2,"phase":"starting"}"#,
        )?;
        evidence.finish(Ok(()))?;
        assert_eq!(std::fs::read(root.join("last-failure.json"))?, bytes);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn occupied_native_listener_reports_binding_without_changing_identity_or_journal(
    ) -> Result<()> {
        let fixture = Fixture::new()?;
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        let mut listener = settings();
        listener.listen = socket.local_addr()?;
        listener.advertised = socket.local_addr()?;
        fixture.provision()?.set_native_listener(Some(listener))?;
        let root = &fixture.0.root;
        let baseline = [KEYS_FILE, POLICY_FILE, "service.journal"]
            .map(|name| std::fs::read(root.join(name)).unwrap());
        let error = fixture
            .open()?
            .run(Arc::new(AtomicBool::new(false)))
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<FailureStage>(),
            Some(&FailureStage::NativeBind)
        );
        let bytes = std::fs::read(root.join("last-failure.json"))?;
        assert!(
            bytes.len() < 512,
            "one fixed-size diagnostic, not an error log"
        );
        let failure: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(failure["failure"]["kind"], "io");
        assert_eq!(failure["failure"]["ioKind"], "address_in_use");
        for (name, expected) in [KEYS_FILE, POLICY_FILE, "service.journal"]
            .iter()
            .zip(baseline)
        {
            assert_eq!(std::fs::read(root.join(name))?, expected);
        }
        Ok(())
    }

    #[test]
    fn failed_status_write_does_not_replace_original_runtime_failure() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let root = &fixture.0.root;
        std::fs::create_dir(root.join("status.json"))?;
        let evidence = RunEvidence {
            root: root.clone(),
            _lock: owner._lock.clone(),
        };
        let original = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "private-listener-address",
        ))
        .context(FailureStage::NativeBind);
        let returned = evidence.finish(Err(original)).unwrap_err();
        assert!(returned.downcast_ref::<EvidenceWriteFailed>().is_some());
        assert_eq!(
            returned.downcast_ref::<FailureStage>(),
            Some(&FailureStage::NativeBind)
        );
        assert_eq!(
            returned.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AddrInUse
        );
        let bytes = std::fs::read(root.join("last-failure.json"))?;
        let saved: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(saved["failure"]["stage"], "native_bind");
        assert_eq!(saved["failure"]["snapshotWriteFailed"], true);
        assert!(!String::from_utf8(bytes)?.contains("private-listener"));
        // The lock outlives Owner consumption and still excludes a second writer.
        drop(owner);
        assert!(fixture.open().is_err());
        drop(evidence);
        drop(fixture.open()?);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn typed_timeout_is_not_reported_as_an_io_or_rejection() -> Result<()> {
        let elapsed = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
            .await
            .unwrap_err();
        let evidence = FailureEvidence::from_error(
            &anyhow::Error::new(elapsed).context(FailureStage::TransportRun),
        );
        assert_eq!(evidence.kind, FailureKind::Timeout);
        assert_eq!(evidence.io_kind, None);
        Ok(())
    }

    #[test]
    fn native_carrier_policy_opens_old_schema_without_rewriting_custody() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let pin = owner.policy.node_pin.clone();
        let transport = owner.transport.clone();
        let baseline = [KEYS_FILE, "service.journal"]
            .map(|name| std::fs::read(fixture.0.root.join(name)).unwrap());
        let mut old_policy = serde_json::to_value(&owner.policy)?;
        old_policy
            .as_object_mut()
            .context("policy object")?
            .remove("native_carrier_mailbox_v7");
        old_policy
            .as_object_mut()
            .context("policy object")?
            .remove("native_carrier_mailbox_v8");
        let mut material = Zeroizing::new(Vec::new());
        material.extend_from_slice(b"NVOWN003");
        material.extend_from_slice(owner.transport.as_ref());
        material.extend_from_slice(&serde_json::to_vec(&old_policy)?);
        let path = fixture.0.root.join(POLICY_FILE);
        save_custody(&path, &material)?;
        drop(owner);
        let old_custody = std::fs::read(&path)?;

        let owner = fixture.open()?;
        assert!(!owner.native_carrier_mailbox_v7());
        assert!(!owner.native_carrier_mailbox_v8());
        assert_eq!(owner.policy.node_pin, pin);
        assert!(*owner.transport == *transport);
        assert_eq!(std::fs::read(&path)?, old_custody);
        owner.set_native_carrier_mailbox_v7(true)?;
        let owner = fixture.open()?;
        assert!(owner.native_carrier_mailbox_v7());
        assert_eq!(owner.policy.node_pin, pin);
        assert!(*owner.transport == *transport);
        // Opt-in adds only the new setting; no provenance or trust migration.
        let mut new_policy = serde_json::to_value(&owner.policy)?;
        assert_eq!(new_policy["native_carrier_mailbox_v7"], true);
        new_policy
            .as_object_mut()
            .context("policy object")?
            .remove("native_carrier_mailbox_v7");
        assert_eq!(new_policy["native_carrier_mailbox_v8"], false);
        new_policy
            .as_object_mut()
            .context("policy object")?
            .remove("native_carrier_mailbox_v8");
        assert_eq!(new_policy, old_policy);
        for (name, expected) in [KEYS_FILE, "service.journal"].iter().zip(baseline) {
            assert_eq!(std::fs::read(fixture.0.root.join(name))?, expected);
        }
        Ok(())
    }

    #[test]
    fn native_carrier_v8_does_not_upgrade_old_v7_policy_on_open() -> Result<()> {
        let fixture = Fixture::new()?;
        fixture.provision()?.set_native_carrier_mailbox_v7(true)?;
        let owner = fixture.open()?;
        let mut old_policy = serde_json::to_value(&owner.policy)?;
        old_policy
            .as_object_mut()
            .context("policy object")?
            .remove("native_carrier_mailbox_v8");
        let mut material = Zeroizing::new(Vec::new());
        material.extend_from_slice(b"NVOWN003");
        material.extend_from_slice(owner.transport.as_ref());
        material.extend_from_slice(&serde_json::to_vec(&old_policy)?);
        let path = fixture.0.root.join(POLICY_FILE);
        save_custody(&path, &material)?;
        let pin = owner.policy.node_pin.clone();
        let transport = owner.transport.clone();
        drop(owner);
        let names = [KEYS_FILE, POLICY_FILE, "service.journal"];
        let baseline = names.map(|name| std::fs::read(fixture.0.root.join(name)).unwrap());
        let owner = fixture.open()?;
        assert!(owner.native_carrier_mailbox_v7());
        assert!(!owner.native_carrier_mailbox_v8());
        assert_eq!(owner.policy.node_pin, pin);
        assert!(*owner.transport == *transport);
        for (name, expected) in names.iter().zip(baseline) {
            assert_eq!(std::fs::read(fixture.0.root.join(name))?, expected);
        }
        Ok(())
    }

    #[test]
    fn native_carrier_policy_roundtrip_preserves_identity_and_allows_v8_udp() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        assert!(!owner.native_carrier_mailbox_v7());
        let policy = serde_json::to_value(&owner.policy)?;
        let pin = owner.policy.node_pin.clone();
        let transport = owner.transport.clone();
        let baseline = [KEYS_FILE, "service.journal"]
            .map(|name| std::fs::read(fixture.0.root.join(name)).unwrap());
        let path = fixture.0.root.join(POLICY_FILE);

        owner.set_native_carrier_mailbox_v7(true)?;
        let owner = fixture.open()?;
        assert!(owner.native_carrier_mailbox_v7());
        assert!(
            fixture.open().is_err(),
            "the existing owner lock still applies"
        );
        let enabled = std::fs::read(&path)?;
        assert!(owner.set_native_listener(Some(settings())).is_err());
        assert_eq!(std::fs::read(&path)?, enabled);

        fixture.open()?.set_native_carrier_mailbox_v8(true)?;
        let owner = fixture.open()?;
        assert!(!owner.native_carrier_mailbox_v7());
        assert!(owner.native_carrier_mailbox_v8());
        owner.set_native_listener(Some(settings()))?;
        let owner = fixture.open()?;
        assert_eq!(owner.policy.native_listener, Some(settings()));
        assert!(owner.native_carrier_mailbox_v8());
        owner.set_native_listener(None)?;

        // The existing CLI's off action must also disable a selected V8.
        fixture.open()?.set_native_carrier_mailbox_v7(false)?;
        let owner = fixture.open()?;
        assert!(!owner.native_carrier_mailbox_v7());
        assert!(!owner.native_carrier_mailbox_v8());
        owner.set_native_listener(Some(settings()))?;
        let native = std::fs::read(&path)?;
        assert!(fixture.open()?.set_native_carrier_mailbox_v7(true).is_err());
        assert_eq!(std::fs::read(&path)?, native);
        fixture.open()?.set_native_carrier_mailbox_v8(true)?;
        let owner = fixture.open()?;
        assert_eq!(owner.policy.native_listener, Some(settings()));
        assert!(!owner.native_carrier_mailbox_v7());
        assert!(owner.native_carrier_mailbox_v8());
        owner.set_native_listener(None)?;

        fixture.open()?.set_native_carrier_mailbox_v8(true)?;
        fixture.open()?.set_native_carrier_mailbox_v7(true)?;
        let owner = fixture.open()?;
        assert!(owner.native_carrier_mailbox_v7());
        assert!(!owner.native_carrier_mailbox_v8());
        drop(owner);
        fixture.open()?.set_native_carrier_mailbox_v7(false)?;
        let owner = fixture.open()?;
        assert_eq!(serde_json::to_value(&owner.policy)?, policy);
        assert_eq!(owner.policy.node_pin, pin);
        assert!(*owner.transport == *transport);
        for (name, expected) in [KEYS_FILE, "service.journal"].iter().zip(baseline) {
            assert_eq!(std::fs::read(fixture.0.root.join(name))?, expected);
        }
        Ok(())
    }

    #[test]
    fn native_carrier_policy_rejects_authenticated_conflicting_state_before_start() -> Result<()> {
        for (v7, v8, native) in [(true, false, true), (true, true, false)] {
            let fixture = Fixture::new()?;
            let mut owner = fixture.provision()?;
            // A correctly sealed but contradictory policy must fail at open,
            // before choosing a version or binding any transport.
            owner.policy.native_carrier_mailbox_v7 = v7;
            owner.policy.native_carrier_mailbox_v8 = v8;
            owner.policy.native_listener = native.then(settings);
            owner.save_policy()?;
            drop(owner);
            let names = [KEYS_FILE, POLICY_FILE, "service.journal"];
            let baseline = names.map(|name| std::fs::read(fixture.0.root.join(name)).unwrap());
            assert!(fixture.open().is_err());
            for (name, expected) in names.iter().zip(baseline) {
                assert_eq!(std::fs::read(fixture.0.root.join(name))?, expected);
            }
            assert!(!fixture.0.root.join("mailbox.started").exists());
            assert!(!fixture.0.root.join("status.json").exists());
        }
        Ok(())
    }

    #[test]
    fn native_carrier_activation_switches_signed_version_without_identity_or_expiry_reset(
    ) -> Result<()> {
        use novovm_network::{
            iroh_transport::IrohAddressV1,
            product_service_lease::{
                IrohServiceEndpointV1, NativeCarrierMailboxEndpointV7,
                NativeCarrierMailboxEndpointV8,
            },
        };
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let pin = owner.policy.node_pin.clone();
        let transport = owner.transport.clone();
        let key_custody = std::fs::read(fixture.0.root.join(KEYS_FILE))?;
        let endpoint = IrohServiceEndpointV1 {
            instance: [7; 32],
            address: IrohAddressV1 {
                endpoint_key: SigningKey::from_bytes(&owner.transport)
                    .verifying_key()
                    .to_bytes(),
                direct: vec!["127.0.0.1:23456".parse()?],
                relays: vec![],
            },
        };
        drop(owner);
        let expires = now_ms()? + 90_000;
        let mut sequence = 0;
        for version in [0, 7, 8, 7, 8, 0] {
            let owner = fixture.open()?;
            match version {
                8 => owner.set_native_carrier_mailbox_v8(true)?,
                7 => owner.set_native_carrier_mailbox_v7(true)?,
                _ => owner.set_native_carrier_mailbox_v7(false)?,
            }
            let owner = fixture.open()?;
            assert_eq!(owner.policy.node_pin, pin);
            assert!(*owner.transport == *transport);
            // This is the activation path actually passed to the running Node.
            drop(owner.activate_carrier(&endpoint, expires)?);
            let (_journal, bytes) = ServiceLeaseFileV1::open(
                &fixture.0.root.join("service.journal"),
                owner.storage.clone(),
            )?;
            let book = ServiceLeaseBookV1::restore_self_owned(
                trust(pin.clone()),
                &bytes,
                now_ms()?,
                component_key(71),
            )?;
            let records = book.self_owned_records()?;
            assert_eq!(records.len(), 1);
            let record = &records[0];
            assert_eq!(record.relay_public_key, pin);
            assert_eq!(record.expires_at_ms, expires);
            assert!(record.sequence > sequence);
            assert_eq!(
                NativeCarrierMailboxEndpointV7::from_record(record)?.is_some(),
                version == 7
            );
            assert_eq!(
                NativeCarrierMailboxEndpointV8::from_record(record)?.is_some(),
                version == 8
            );
            let actual = IrohServiceEndpointV1::from_record(record)?;
            assert_eq!(actual.instance, endpoint.instance);
            assert_eq!(actual.address.endpoint_key, endpoint.address.endpoint_key);
            assert_eq!(actual.address.direct, endpoint.address.direct);
            assert_eq!(std::fs::read(fixture.0.root.join(KEYS_FILE))?, key_custody);
            sequence = record.sequence;
        }
        Ok(())
    }

    #[test]
    fn native_carrier_v8_selection_cannot_revive_revoked_journal() -> Result<()> {
        use novovm_network::{
            iroh_transport::IrohAddressV1, product_service_lease::IrohServiceEndpointV1,
        };
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let pin = owner.policy.node_pin.clone();
        let endpoint = IrohServiceEndpointV1 {
            instance: [7; 32],
            address: IrohAddressV1 {
                endpoint_key: SigningKey::from_bytes(&owner.transport)
                    .verifying_key()
                    .to_bytes(),
                direct: vec!["127.0.0.1:23456".parse()?],
                relays: vec![],
            },
        };
        let mut book = owner.activate_book(vec![endpoint.endpoint()?], now_ms()? + 90_000)?;
        book.revoke_self_owned(&pin, now_ms()?)?;
        drop(book);
        let path = fixture.0.root.join("service.journal");
        let revoked = std::fs::read(&path)?;
        owner.set_native_carrier_mailbox_v8(true)?;
        let owner = fixture.open()?;
        assert!(owner.native_carrier_mailbox_v8());
        assert!(owner
            .activate_carrier(&endpoint, now_ms()? + 90_000)
            .is_err());
        assert_eq!(std::fs::read(&path)?, revoked);
        Ok(())
    }

    #[cfg(feature = "tls-transport")]
    fn tls_settings(native: bool) -> TlsListenerConfig {
        TlsListenerConfig {
            version: 1,
            listen: "127.0.0.1:0".parse().unwrap(),
            advertised: "127.0.0.1:0".parse().unwrap(),
            max_connections: Some(4),
            native_mailbox_v8: native,
        }
    }

    #[cfg(feature = "tls-transport")]
    #[test]
    fn native_tls_policy_requires_explicit_v8_and_preserves_old_custody() -> Result<()> {
        let old = r#"{"version":1,"listen":"127.0.0.1:0","advertised":"127.0.0.1:0","max_connections":4}"#;
        let parsed: TlsListenerConfig = serde_json::from_str(old)?;
        assert!(!parsed.native_mailbox_v8);
        assert_eq!(serde_json::to_string(&parsed)?, old);
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let pin = owner.policy.node_pin.clone();
        let transport = owner.transport.clone();
        let baseline =
            [KEYS_FILE, "service.journal"].map(|p| std::fs::read(fixture.0.root.join(p)).unwrap());
        let policy_path = fixture.0.root.join(POLICY_FILE);
        let original = std::fs::read(&policy_path)?;
        assert!(owner.set_tls_listener(Some(tls_settings(true))).is_err());
        assert_eq!(std::fs::read(&policy_path)?, original);
        fixture.open()?.set_native_carrier_mailbox_v8(true)?;
        fixture.open()?.set_tls_listener(Some(tls_settings(true)))?;
        let enabled = std::fs::read(&policy_path)?;
        assert!(fixture.open()?.set_native_carrier_mailbox_v7(true).is_err());
        assert!(fixture
            .open()?
            .set_native_carrier_mailbox_v7(false)
            .is_err());
        assert!(fixture
            .open()?
            .set_native_carrier_mailbox_v8(false)
            .is_err());
        assert_eq!(std::fs::read(&policy_path)?, enabled);
        let owner = fixture.open()?;
        assert!(
            owner
                .policy
                .tls_listener
                .as_ref()
                .unwrap()
                .native_mailbox_v8
        );
        assert_eq!(owner.policy.node_pin, pin);
        assert_eq!(*owner.transport, *transport);
        assert!(fixture.open().is_err());
        owner.set_tls_listener(Some(tls_settings(false)))?;
        fixture.open()?.set_native_carrier_mailbox_v7(true)?;
        for (name, bytes) in [KEYS_FILE, "service.journal"].iter().zip(baseline) {
            assert_eq!(std::fs::read(fixture.0.root.join(name))?, bytes);
        }
        // Even an internally sealed contradictory policy fails before binding.
        let mut owner = fixture.open()?;
        owner.policy.tls_listener = Some(tls_settings(true));
        owner.save_policy()?;
        drop(owner);
        let contradictory = std::fs::read(&policy_path)?;
        assert!(fixture.open().is_err());
        assert_eq!(std::fs::read(&policy_path)?, contradictory);
        assert!(!fixture.0.root.join("status.json").exists());
        Ok(())
    }

    #[cfg(feature = "tls-transport")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_tls_real_owner_publishes_and_authenticates_after_restart() -> Result<()> {
        use novovm_network::{
            bound_session::peer_time::authenticate_mailbox_native_v8,
            carrier_stream::CarrierStreamV1, duplex::HandshakeReplayCacheV1,
            product_service_lease::TlsServiceEndpointV1, tls_transport::TlsScopeV1,
        };
        let fixture = Fixture::new()?;
        fixture.provision()?.set_native_carrier_mailbox_v8(true)?;
        fixture.open()?.set_tls_listener(Some(tls_settings(true)))?;
        let keys = std::fs::read(fixture.0.root.join(KEYS_FILE))?;
        let mut sequence = 0;
        let mut tls_key = None;
        for _ in 0..2 {
            let owner = fixture.open()?;
            let pin = owner.policy.node_pin.clone();
            let root = fixture.0.root.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let serving = owner.run(stop.clone());
            tokio::pin!(serving);
            let work = async move {
                let until = Instant::now() + Duration::from_secs(10);
                let record: PeerSignedRelayRecordV1 = loop {
                    ensure!(Instant::now() < until, "native TLS publication deadline");
                    if let Ok(bytes) = std::fs::read(root.join("self-owned-record.json")) {
                        let record: PeerSignedRelayRecordV1 = serde_json::from_slice(&bytes)?;
                        let status: serde_json::Value =
                            serde_json::from_slice(&std::fs::read(root.join("status.json"))?)?;
                        if status["phase"] == "serving" && record.sequence > sequence {
                            break record;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                };
                assert_eq!(record.relay_public_key, pin);
                let route =
                    TlsServiceEndpointV1::from_record(&record)?.context("TLS record missing")?;
                assert!(route.native_mailbox_v8);
                assert_ne!(route.address.port(), 0);
                if let Some(prior) = tls_key {
                    assert_eq!(route.endpoint_key, prior);
                }
                let scope = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
                let tcp = tokio::net::TcpStream::connect(route.address).await?;
                tcp.set_nodelay(true)?;
                let mut stream =
                    CarrierStreamV1::from(scope.connect(tcp, route.endpoint_key).await?);
                let (_, observed) = authenticate_mailbox_native_v8(
                    &mut stream,
                    &component_key(41),
                    pin.clone(),
                    until,
                    &mut HandshakeReplayCacheV1::new(8),
                    &mut |_, _| Ok(()),
                )
                .await?;
                assert_eq!(observed.peer_identity_public_key, pin);
                Ok::<_, anyhow::Error>((record.sequence, route.endpoint_key))
            };
            tokio::pin!(work);
            let outcome = tokio::select! {
                biased;
                result = &mut serving => { result?; anyhow::bail!("native TLS owner ended early") },
                result = tokio::time::timeout(Duration::from_secs(12), &mut work) => result?,
            };
            stop.store(true, Ordering::Release);
            let stopped = tokio::time::timeout(Duration::from_secs(5), &mut serving).await?;
            // Existing owned Iroh scope reports explicit owner stop at its final
            // authority check. Match only that known terminal result in this
            // fixture; do not suppress transport/authentication failures in runtime.
            if let Err(error) = stopped {
                assert_eq!(
                    FailureEvidence::from_error(&error).stage,
                    FailureStage::TransportRun
                );
                ensure!(
                    error.root_cause().to_string() == "service stopped by owner",
                    "unexpected stop: {error:#}"
                );
            }
            let (next, key) = outcome?;
            assert!(next > sequence);
            sequence = next;
            tls_key = Some(key);
            assert_eq!(std::fs::read(fixture.0.root.join(KEYS_FILE))?, keys);
        }
        Ok(())
    }

    #[test]
    fn direct_only_policy_keeps_relay_preferences_keys_and_history() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fixture.0.relays = vec!["https://unused.example.invalid/".into()];
        let owner = fixture.provision()?;
        let baseline =
            [KEYS_FILE, "service.journal"].map(|p| std::fs::read(fixture.0.root.join(p)).unwrap());
        let pin = owner.policy.node_pin.clone();
        owner.set_carrier_mode(CarrierMode::DirectOnly)?;
        let owner = fixture.open()?;
        assert_eq!(owner.policy.node_pin, pin);
        assert_eq!(owner.policy.config.relays, fixture.0.relays);
        assert!(effective_relays(&owner.policy).is_empty());
        assert!(!relay_only(&owner.policy));
        assert!(
            fixture.open().is_err(),
            "exclusive policy owner was bypassed"
        );
        owner.set_carrier_mode(CarrierMode::Automatic)?;
        let owner = fixture.open()?;
        assert_eq!(effective_relays(&owner.policy), fixture.0.relays);
        for (name, bytes) in [KEYS_FILE, "service.journal"].into_iter().zip(baseline) {
            assert_eq!(std::fs::read(fixture.0.root.join(name))?, bytes);
        }
        Ok(())
    }

    #[test]
    fn native_listener_policy_roundtrip_preserves_identity_and_history() -> Result<()> {
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let pin = owner.policy.node_pin.clone();
        let transport = owner.transport.clone();
        let baseline =
            [KEYS_FILE, "service.journal"].map(|p| std::fs::read(fixture.0.root.join(p)).unwrap());
        owner.set_carrier_mode(CarrierMode::Automatic)?;
        #[cfg(feature = "tls-transport")]
        fixture.open()?.set_tls_listener(Some(TlsListenerConfig {
            version: 1,
            listen: "127.0.0.1:0".parse()?,
            advertised: "127.0.0.1:0".parse()?,
            max_connections: Some(4),
            native_mailbox_v8: false,
        }))?;
        fixture.open()?.set_native_listener(Some(settings()))?;
        let owner = fixture.open()?;
        assert_eq!(owner.policy.native_listener, Some(settings()));
        assert_eq!(owner.policy.node_pin, pin);
        assert_eq!(*owner.transport, *transport);
        assert!(matches!(
            owner.policy.carrier_mode,
            Some(CarrierMode::Automatic)
        ));
        #[cfg(feature = "tls-transport")]
        assert!(owner.policy.tls_listener.is_some());
        assert!(
            fixture.open().is_err(),
            "configuration cannot bypass running owner lock"
        );
        let sealed = std::fs::read(fixture.0.root.join(POLICY_FILE))?;
        assert!(owner.set_carrier_mode(CarrierMode::RelayOnly).is_err());
        assert_eq!(std::fs::read(fixture.0.root.join(POLICY_FILE))?, sealed);
        let mut bad = settings();
        bad.max_connections = Some(0);
        assert!(fixture.open()?.set_native_listener(Some(bad)).is_err());
        assert_eq!(std::fs::read(fixture.0.root.join(POLICY_FILE))?, sealed);
        fixture.open()?.set_native_listener(None)?;
        let restored = fixture.open()?;
        assert!(restored.policy.native_listener.is_none());
        assert_eq!(restored.policy.node_pin, pin);
        assert_eq!(*restored.transport, *transport);
        for (name, bytes) in [KEYS_FILE, "service.journal"].iter().zip(baseline) {
            assert_eq!(std::fs::read(fixture.0.root.join(name))?, bytes);
        }
        Ok(())
    }

    #[test]
    fn native_listener_rejects_invalid_configuration_before_policy_mutation() -> Result<()> {
        let fixture = Fixture::new()?;
        let path = fixture.0.root.join("native.json");
        let good = settings();
        std::fs::write(&path, serde_json::to_vec(&good)?)?;
        assert_eq!(NativeListenerConfig::load(&path)?, good);
        let mut larger = good.clone();
        larger.max_connections = Some(128);
        std::fs::write(&path, serde_json::to_vec(&larger)?)?;
        assert_eq!(NativeListenerConfig::load(&path)?, larger);
        let mut invalid = Vec::new();
        let mut v = good.clone();
        v.version = 2;
        invalid.push(v);
        let mut v = good.clone();
        v.max_connections = Some(0);
        invalid.push(v);
        let mut v = good.clone();
        v.max_bytes_per_minute = Some(0);
        invalid.push(v);
        let mut v = good.clone();
        v.advertised = "0.0.0.0:1".parse()?;
        invalid.push(v);
        let mut v = good.clone();
        v.advertised = "[::1]:1".parse()?;
        invalid.push(v);
        let mut v = good.clone();
        v.listen = "224.0.0.1:1".parse()?;
        invalid.push(v);
        for value in invalid {
            std::fs::write(&path, serde_json::to_vec(&value)?)?;
            assert!(NativeListenerConfig::load(&path).is_err());
        }
        Ok(())
    }

    #[test]
    fn restart_ports_are_local_and_never_cross_families() -> Result<()> {
        let fixture = Fixture::new()?;
        let root = &fixture.0.root;
        let path = root.join("asas-status.json");
        let v4 = "192.168.1.2:0".parse()?;
        let v6 = "[2600::1]:0".parse()?;
        std::fs::write(&path, br#"{"dynamicLocalPort":43001,"version":1}"#)?;
        let old = LocalPorts::load(root);
        assert_eq!(old.preferred(v4), Some(43001));
        assert_eq!(old.preferred(v6), None);
        std::fs::write(
            &path,
            br#"{"dynamicLocalPort":43002,"dynamicV6LocalPort":43003}"#,
        )?;
        let both = LocalPorts::load(root);
        assert_eq!(both.preferred(v4), Some(43002));
        assert_eq!(both.preferred(v6), Some(43003));
        Ok(())
    }

    #[test]
    fn paired_ipv4_preserves_the_primary_and_rejects_ambiguous_sources() -> Result<()> {
        let mut listener = settings();
        listener.paired_ipv4 = Some("192.168.1.2".parse()?);
        assert!(listener.validate().is_err());
        listener.listen = "[2600::3]:0".parse()?;
        listener.advertised = listener.listen;
        listener.validate()?;
        let saved = serde_json::to_vec(&listener)?;
        assert_eq!(
            serde_json::from_slice::<NativeListenerConfig>(&saved)?,
            listener
        );
        for ip in [
            "0.0.0.0",
            "127.0.0.1",
            "169.254.0.2",
            "224.0.0.2",
            "255.255.255.255",
        ] {
            let mut invalid = listener.clone();
            invalid.paired_ipv4 = Some(ip.parse()?);
            assert!(invalid.validate().is_err());
        }
        listener.listen.set_port(1025);
        listener.advertised = listener.listen;
        assert!(listener.validate().is_err());
        Ok(())
    }

    #[test]
    fn listener_omission_preserves_adaptive_policy_and_explicit_numbers_roundtrip() -> Result<()> {
        let omitted = r#"{"version":1,"listen":"127.0.0.1:0","advertised":"127.0.0.1:0"}"#;
        let native: NativeListenerConfig = serde_json::from_str(omitted)?;
        native.validate()?;
        assert_eq!(native.max_connections, None);
        assert_eq!(native.max_bytes_per_minute, None);
        assert_eq!(serde_json::to_string(&native)?, omitted);
        let explicit = settings();
        let reopened: NativeListenerConfig =
            serde_json::from_slice(&serde_json::to_vec(&explicit)?)?;
        assert_eq!(reopened.max_connections, Some(4));
        assert_eq!(reopened.max_bytes_per_minute, Some(64 * 1024 * 1024));
        #[cfg(feature = "tls-transport")]
        {
            let tls: TlsListenerConfig = serde_json::from_str(omitted)?;
            tls.validate()?;
            assert_eq!(tls.max_connections, None);
            assert_eq!(serde_json::to_string(&tls)?, omitted);
            let explicit = tls_settings(false);
            let reopened: TlsListenerConfig =
                serde_json::from_slice(&serde_json::to_vec(&explicit)?)?;
            assert_eq!(reopened.max_connections, Some(4));
        }
        Ok(())
    }

    #[test]
    fn native_listener_journal_switches_carriers_without_reset() -> Result<()> {
        use novovm_network::{
            iroh_transport::IrohAddressV1, product_service_lease::IrohServiceEndpointV1,
        };
        let fixture = Fixture::new()?;
        let owner = fixture.provision()?;
        let pin = owner.policy.node_pin.clone();
        let iroh = IrohServiceEndpointV1 {
            instance: [7; 32],
            address: IrohAddressV1 {
                endpoint_key: SigningKey::from_bytes(&owner.transport)
                    .verifying_key()
                    .to_bytes(),
                direct: vec!["127.0.0.1:23456".parse()?],
                relays: vec![],
            },
        };
        let native = NativeMailboxEndpointV7 {
            address: "127.0.0.1:23457".parse()?,
            max_connections: 4,
            max_bytes_per_minute: settings().max_bytes_per_minute.unwrap(),
        };
        let mut sequence = 0;
        for endpoint in [iroh.endpoint()?, native.endpoint()?, iroh.endpoint()?] {
            let book = owner.activate_book(vec![endpoint.clone()], now_ms()? + 90_000)?;
            let records = book.self_owned_records()?;
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].relay_public_key, pin);
            assert!(records[0].sequence > sequence);
            assert_eq!(records[0].endpoints.len(), 1);
            assert_eq!(records[0].endpoints[0].uri, endpoint.uri);
            sequence = records[0].sequence;
        }
        Ok(())
    }

    struct Client {
        link: NativeObjectLink,
        session: NativeMailboxClient,
    }
    impl Client {
        async fn connect(record: &PeerSignedRelayRecordV1) -> Result<Self> {
            let route = NativeMailboxEndpointV7::from_record(record)?.context("native route")?;
            let mut book = ServiceLeaseBookV1::new_self_owned(
                trust(record.relay_public_key.clone()),
                vec![record.clone()],
                now_ms()?,
                component_key(71),
            )?;
            book.check_native_mailbox_route_v7(&record.relay_public_key, &route, now_ms()?)?;
            let mut link = NativeObjectLink::new(
                NativeEndpoint::connect_client(
                    UdpSocket::bind("127.0.0.1:0")?,
                    component_key(52),
                    NativePeer {
                        key: record.relay_public_key.clone(),
                        address: route.address,
                    },
                    NativeHandshakeBudget {
                        lifetime: Duration::from_secs(5),
                        retry: Duration::from_millis(50),
                    },
                    now_ms()?,
                    Instant::now(),
                )?,
                vec![NativeLaneConfig {
                    stream: STREAM,
                    domain: domain(),
                    receive: ReassemblyLimits {
                        max_message_bytes: LIMITS.wire_bytes,
                        messages: 4,
                        bytes: LIMITS.wire_bytes * 4,
                        peer_messages: 4,
                        peer_bytes: LIMITS.wire_bytes * 4,
                        ttl: REQUEST_DEADLINE,
                    },
                    send: NativeSendLimits {
                        messages: 4,
                        bytes: LIMITS.wire_bytes * 4,
                        peer_messages: 4,
                        peer_bytes: LIMITS.wire_bytes * 4,
                    },
                }],
                NativeSendPolicy {
                    window: NovoRudpWindowConfig::default(),
                    pacing: NovoRudpPacingProfile::default(),
                    ttl: REQUEST_DEADLINE,
                },
            )?;
            let until = Instant::now() + Duration::from_secs(5);
            while link.session_id(0).is_none() {
                ensure!(Instant::now() < until, "fixture handshake deadline");
                let _ = link.poll(now_ms()?, Instant::now(), 64)?;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let session =
                NativeMailboxClient::attach(&mut link, 0, record.relay_public_key.clone())?;
            Ok(Self { link, session })
        }
        async fn request(&mut self, request: Request) -> Result<Reply> {
            let id = self.session.begin(0, vec![request], Instant::now())?;
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                let now = Instant::now();
                ensure!(now < until, "fixture request deadline");
                self.session.progress_capacity(&mut self.link, now)?;
                if self.session.negotiated_retained_bytes().is_some() {
                    self.session.try_send(&mut self.link, id, now, || Ok(()))?;
                }
                for done in self.link.poll(now_ms()?, now, 64)?.completed {
                    ensure!(
                        self.session.transport_complete(&done).is_none(),
                        "fixture request transport failed"
                    );
                }
                if let Some(body) = self.link.poll_complete(STREAM, now, 64)? {
                    if !self.session.receive_capacity(&self.link, &body, now)? {
                        let (got, mut replies) =
                            self.session.receive(&self.link, body, now, || Ok(()))?;
                        ensure!(got == id && replies.len() == 1, "fixture response binding");
                        return Ok(replies.remove(0));
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    }

    async fn exchange(
        fixture: &Fixture,
        prior: Option<&StoreReceiptV1>,
        expires: i64,
    ) -> Result<(StoreReceiptV1, u64)> {
        let owner = fixture.open()?;
        let pin = owner.policy.node_pin.clone();
        let root = fixture.0.root.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let serving = owner.run(stop.clone());
        tokio::pin!(serving);
        let work = async {
            let until = Instant::now() + Duration::from_secs(5);
            let record: PeerSignedRelayRecordV1 = loop {
                ensure!(Instant::now() < until, "fixture publish deadline");
                if let Ok(bytes) = std::fs::read(root.join("self-owned-record.json")) {
                    let record: PeerSignedRelayRecordV1 = serde_json::from_slice(&bytes)?;
                    // This future starts after the owner writes status=starting;
                    // publish rewrites status=serving after committing this record.
                    let status: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(root.join("status.json"))?)?;
                    if status["phase"] == "serving" {
                        assert_eq!(status["carrierMode"], "native");
                        break record;
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            assert_eq!(record.relay_public_key, pin);
            let mut client = Client::connect(&record).await?;
            if prior.is_none() {
                ensure!(matches!(
                    client
                        .request(Request::Register {
                            mailbox: [1; 32],
                            write: [2; 32],
                            read: [3; 32],
                            expires
                        })
                        .await?,
                    Reply::Registered
                ));
            }
            if prior.is_some() {
                // Prove recovery before any retransmitted Put could restore data.
                let Reply::Object {
                    ciphertext,
                    expires: actual,
                    ..
                } = client
                    .request(Request::Fetch {
                        mailbox: [1; 32],
                        read: [3; 32],
                    })
                    .await?
                else {
                    anyhow::bail!("retained custody missing after restart")
                };
                assert_eq!(ciphertext, vec![8; 256]);
                assert_eq!(actual, expires);
            }
            let put = Request::Put {
                mailbox: [1; 32],
                write: [2; 32],
                object: [4; 32],
                ciphertext: vec![8; 256],
                expires,
            };
            let Reply::Stored(receipt) = client.request(put).await? else {
                anyhow::bail!("fixture Put not stored")
            };
            receipt.verify(
                &pin,
                [1; 32],
                [4; 32],
                &vec![8; 256],
                expires,
                &component_key(71),
            )?;
            if let Some(previous) = prior {
                assert_eq!(receipt.signature, previous.signature);
            }
            let Reply::Object {
                ciphertext,
                expires: actual,
                ..
            } = client
                .request(Request::Fetch {
                    mailbox: [1; 32],
                    read: [3; 32],
                })
                .await?
            else {
                anyhow::bail!("fixture Fetch missing")
            };
            assert_eq!(ciphertext, vec![8; 256]);
            assert_eq!(actual, expires);
            Ok::<_, anyhow::Error>((receipt, record.sequence))
        };
        tokio::pin!(work);
        let outcome = tokio::select! {
            biased;
            result = &mut serving => { result?; anyhow::bail!("fixture owner ended early") },
            result = &mut work => result,
        };
        stop.store(true, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(5), &mut serving).await??;
        outcome
    }

    #[tokio::test(flavor = "current_thread")]
    async fn native_listener_real_owner_udp_custody_survives_restart() -> Result<()> {
        let fixture = Fixture::new()?;
        fixture.provision()?.set_native_listener(Some(settings()))?;
        let keys = std::fs::read(fixture.0.root.join(KEYS_FILE))?;
        let expires = (now_ms()? / 1000) as i64 + 600;
        let (first, sequence) = exchange(&fixture, None, expires).await?;
        let (second, next) = exchange(&fixture, Some(&first), expires).await?;
        assert!(next > sequence);
        assert_eq!(first.signature, second.signature);
        assert_eq!(std::fs::read(fixture.0.root.join(KEYS_FILE))?, keys);
        Ok(())
    }

    include!("rendezvous_dual_owner_tests.rs");
}

#[cfg(all(test, target_os = "linux"))]
#[path = "rendezvous_linux_owner_tests.rs"]
mod linux_tests;
