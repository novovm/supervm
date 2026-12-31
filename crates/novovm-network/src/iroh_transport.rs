//! Optional reliable carrier. Neither direct QUIC nor a single relay is anonymous.
//! The caller must authorize this scope BEFORE bind, DNS, or discovery. No N0
//! presets, address publication, port mapping, or implicit public DNS are enabled.
//! NOVOVM application identity and E2E authentication remain a separate layer.

pub use crate::duplex::{decode_iroh_envelope_v1, encode_iroh_envelope_v1};
use crate::service_concurrency::{AdaptiveAdmissionV1, AdmissionKind, ServiceConcurrencyV1};
use crate::transport_binding::{
    VerifiedTransportBinding, BOUND_TRANSPORT_ALPN_V1, BOUND_TRANSPORT_EXPORTER_CONTEXT_V1,
    BOUND_TRANSPORT_EXPORTER_LABEL_V1,
};
use anyhow::{bail, ensure, Context, Result};
use iroh::{
    dns::{DnsResolver, FallbackMode, NameserverConfig},
    endpoint::{
        presets, Connection, LocalTransportAddr, PathId, PortmapperConfig, QuicTransportConfig,
        RecvStream, SendStream,
    },
    Endpoint, EndpointAddr, EndpointId, NetReportConfig, RelayMode, RelayUrl, TransportAddr,
};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

/// A local snapshot of the selected Iroh data path. A relay has no socket
/// address for the underlying network interface in this API.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IrohSelectedPathV1 {
    Direct {
        local_ip: Option<IpAddr>,
        remote_address: SocketAddr,
    },
    Relay {
        relay_sha256: String,
    },
}

/// Read the existing connection while framed IO borrows the stream.
pub struct IrohPathObserverV1(Connection);

/// Connection-local path identity coupled with its reportable coordinates.
#[derive(PartialEq, Eq)]
pub struct IrohPathSampleV1 {
    id: PathId,
    pub path: IrohSelectedPathV1,
}

impl IrohPathObserverV1 {
    // A completed local write only queued the offer. Stream frame counters
    // distinguish a silent peer from a partial response without logging data.
    pub(crate) fn trace_directory_io(&self, seed: usize, stage: &'static str) {
        let stats = self.0.stats();
        let paths = self.0.paths();
        let rtt = paths
            .iter()
            .find(|path| path.is_selected())
            .map_or(0, |path| path.stats().rtt.as_millis());
        eprintln!(
            "ASAS directory-io {seed} {stage} rtt_ms={rtt} tx_stream={} rx_stream={} rx_ack={} lost={} rx_close={}",
            stats.frame_tx.stream,
            stats.frame_rx.stream,
            stats.frame_rx.acks.saturating_add(stats.frame_rx.path_acks),
            stats.lost_packets,
            stats.frame_rx.connection_close,
        );
    }

    /// Sample validated QUIC paths, not candidate IPs or home relay status.
    /// Deliberately omit all addresses, keys and disconnect reasons.
    pub(crate) fn record_directory_paths(&self, sequence: u64, seed: usize, stage: &'static str) {
        let paths = self.0.paths();
        let direct = paths.iter().filter(|p| p.is_ip()).count();
        let relay = paths.iter().filter(|p| p.is_relay()).count();
        let selected = paths.iter().find(|p| p.is_selected());
        let (kind, rtt, lost, tx, rx) = match selected {
            Some(path) => {
                let stats = path.stats();
                let kind = if path.is_ip() {
                    "direct"
                } else if path.is_relay() {
                    "relay"
                } else {
                    "other"
                };
                (
                    kind,
                    stats.rtt.as_micros(),
                    stats.lost_packets,
                    stats.udp_tx.datagrams,
                    stats.udp_rx.datagrams,
                )
            }
            None => ("none", 0, 0, 0, 0),
        };
        crate::native_application::timing::record("locator-path", format_args!(
            "sequence={sequence} seed={seed} sample={stage} direct={direct} relay={relay} selected={kind} rtt_us={rtt} lost={lost} tx={tx} rx={rx}"
        ));
    }

    /// Point-in-time diagnostic only. Neither configured URLs nor a connected
    /// relay prove selection. Never expose the address or use this for trust.
    pub(crate) fn selected_kind(&self) -> Option<&'static str> {
        if self.0.close_reason().is_some() {
            return None;
        }
        let paths = self.0.paths();
        let path = paths.iter().find(|path| path.is_selected())?;
        match (path.local_addr(), path.remote_addr()) {
            (LocalTransportAddr::Ip(_), TransportAddr::Ip(_)) => Some("iroh-direct"),
            (LocalTransportAddr::Relay(_), TransportAddr::Relay(url))
                if url.scheme() == "https" && url.port_or_known_default() == Some(443) =>
            {
                Some("relay443")
            }
            (LocalTransportAddr::Relay(_), TransportAddr::Relay(_)) => Some("relay-other"),
            _ => None,
        }
    }

    pub fn selected(&self) -> Option<IrohSelectedPathV1> {
        self.sample().map(|selected| selected.path)
    }

    pub fn sample(&self) -> Option<IrohPathSampleV1> {
        if self.0.close_reason().is_some() {
            return None;
        }
        let paths = self.0.paths();
        let path = paths.iter().find(|path| path.is_selected())?;
        let coordinates = match (path.local_addr(), path.remote_addr()) {
            (LocalTransportAddr::Ip(local_ip), TransportAddr::Ip(remote_address)) => {
                Some(IrohSelectedPathV1::Direct {
                    local_ip: *local_ip,
                    remote_address: *remote_address,
                })
            }
            (LocalTransportAddr::Relay(_), TransportAddr::Relay(relay)) => {
                use sha2::{Digest, Sha256};
                Some(IrohSelectedPathV1::Relay {
                    relay_sha256: format!("{:x}", Sha256::digest(relay.to_string().as_bytes())),
                })
            }
            _ => None,
        }?;
        Some(IrohPathSampleV1 {
            id: path.id(),
            path: coordinates,
        })
    }
}

/// Bounded, address-free connection progress. Observations never grant authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrohConnectProgressV1 {
    Started,
    Retained,
    DialStarted,
    AddressReady,
    QuicReady,
    StreamReady,
    RelayUnavailable,
    RelayConnected,
    RelayBackoff,
}

/// Local inbound setup observations only. They never authorize a retry or
/// establish application trust, and contain no peer address, key or reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IrohInboundPhaseV1 {
    /// Awaiting Iroh's incoming connection future: TLS and its post-handshake
    /// connection registration/hooks, not a measurement of cryptography alone.
    Tls = 1,
    Stream = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IrohInboundOutcomeV1 {
    Started = 1,
    Ready = 2,
    Failed = 3,
    Deadline = 4,
    PeerRejected = 5,
    CapacityRejected = 6,
    OwnerRejected = 7,
    Cancelled = 8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IrohInboundObservationV1 {
    /// Process-local ordinal, never a peer identity or on-wire correlation ID.
    pub attempt: u64,
    pub phase: IrohInboundPhaseV1,
    pub outcome: IrohInboundOutcomeV1,
    /// Since this Incoming was dequeued, including both setup phases.
    pub elapsed_ms: u64,
}

type InboundObserver = Arc<dyn Fn(IrohInboundObservationV1) + Send + Sync>;
static INBOUND_ATTEMPTS: AtomicU64 = AtomicU64::new(0);

struct InboundAttempt<'a> {
    observer: &'a Option<InboundObserver>,
    ordinal: u64,
    started: Instant,
    phase: IrohInboundPhaseV1,
    ended: bool,
}

impl<'a> InboundAttempt<'a> {
    fn new(observer: &'a Option<InboundObserver>) -> Self {
        let value = Self {
            observer,
            ordinal: INBOUND_ATTEMPTS.fetch_add(1, Ordering::Relaxed) + 1,
            started: Instant::now(),
            phase: IrohInboundPhaseV1::Tls,
            ended: false,
        };
        value.emit(IrohInboundOutcomeV1::Started);
        value
    }

    fn emit(&self, outcome: IrohInboundOutcomeV1) {
        if let Some(observe) = self.observer {
            observe(IrohInboundObservationV1 {
                attempt: self.ordinal,
                phase: self.phase,
                outcome,
                elapsed_ms: self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            });
        }
    }

    fn stream_started(&mut self) {
        self.emit(IrohInboundOutcomeV1::Ready);
        self.phase = IrohInboundPhaseV1::Stream;
        self.emit(IrohInboundOutcomeV1::Started);
    }

    fn finish(&mut self, outcome: IrohInboundOutcomeV1) {
        if !self.ended {
            self.ended = true;
            self.emit(outcome);
        }
    }
}

impl Drop for InboundAttempt<'_> {
    fn drop(&mut self) {
        // A cancelled future has no returned error. Explicit timeout, owner or
        // peer decisions mark their outcome first, so cleanup cannot relabel it.
        self.finish(IrohInboundOutcomeV1::Cancelled);
    }
}

pub const IROH_ALPN_V1: &[u8] = BOUND_TRANSPORT_ALPN_V1;
pub const IROH_MAX_FRAME_V1: usize = 16 * 1024;
/// Adapter-owned active connections, including outbound attempts and inbound
/// handshakes. This is NOT iroh's internal pending-Incoming queue limit.
pub const IROH_MAX_CONNECTIONS_V1: usize = 4;

#[path = "iroh_multiplex.rs"]
mod multiplex;
#[path = "iroh_native_frames.rs"]
mod native_frames;
#[path = "iroh_connection_reuse.rs"]
mod reuse;
pub use multiplex::{IrohMultiplexV1, IROH_MAX_MULTIPLEX_STREAMS_V1};

static FORCED_DRAINS: AtomicU64 = AtomicU64::new(0);
static BINDS_COMPLETED: AtomicU64 = AtomicU64::new(0);

/// Redacted process-wide diagnostics only; never an application receipt or
/// authority to retry. Counts completed local shutdowns with timed-out remote drain.
pub fn iroh_forced_drain_count_v1() -> u64 {
    FORCED_DRAINS.load(Ordering::Relaxed)
}

/// A failure returned by an actual QUIC stream IO operation, or an explicit
/// peer STOP. Only this carrier can construct the marker. It does not classify
/// frame violations, local authorization failures or an already-failed stream
/// as transport failures, and does not itself authorize retries or downgrade.
#[derive(Debug, thiserror::Error)]
#[error("carrier stream IO failed: {0:#}")]
pub struct IrohStreamIoFailureV1(#[source] anyhow::Error);

/// Fixed observations from a sealed stream IO failure, never retry authority.
/// Peer STOP/reset codes, reasons and partial byte counts are not exported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrohStreamFailureKindV1 {
    Connection(IrohConnectionFailureKindV1),
    FinishedEarly,
    Reset,
    Stopped,
    Closed,
    ZeroRttRejected,
}

pub fn iroh_stream_failure_kind_v1(error: &anyhow::Error) -> Option<IrohStreamFailureKindV1> {
    use iroh::endpoint::{ConnectionError, ReadError, ReadExactError, StoppedError, WriteError};
    use IrohStreamFailureKindV1::*;
    fn read(error: &ReadError) -> IrohStreamFailureKindV1 {
        match error {
            ReadError::ConnectionLost(error) => Connection(connection_failure_kind(error)),
            ReadError::Reset(_) => Reset,
            ReadError::ClosedStream => Closed,
            ReadError::ZeroRttRejected => ZeroRttRejected,
        }
    }
    // Local/authentication wrappers must not be reclassified as carrier IO.
    // Anyhow contexts are transparent; arbitrary source wrappers are not.
    let sealed = error.downcast_ref::<IrohStreamIoFailureV1>()?;
    for cause in sealed.0.chain() {
        if let Some(error) = cause.downcast_ref::<ReadExactError>() {
            return Some(match error {
                ReadExactError::FinishedEarly(_) => FinishedEarly,
                ReadExactError::ReadError(error) => read(error),
            });
        }
        if let Some(error) = cause.downcast_ref::<ReadError>() {
            return Some(read(error));
        }
        if let Some(error) = cause.downcast_ref::<WriteError>() {
            return Some(match error {
                WriteError::ConnectionLost(error) => Connection(connection_failure_kind(error)),
                WriteError::Stopped(_) => Stopped,
                WriteError::ClosedStream => Closed,
                WriteError::ZeroRttRejected => ZeroRttRejected,
            });
        }
        if let Some(error) = cause.downcast_ref::<StoppedError>() {
            return Some(match error {
                StoppedError::ConnectionLost(error) => Connection(connection_failure_kind(error)),
                StoppedError::ZeroRttRejected => ZeroRttRejected,
            });
        }
        if let Some(error) = cause.downcast_ref::<ConnectionError>() {
            return Some(Connection(connection_failure_kind(error)));
        }
    }
    None
}

/// Only this adapter's finite frame timer can construct this marker. The old
/// stream is closed and unusable. It is neither a remote rejection nor a new
/// permission; a product owner must reauthorize a NEW operation to continue.
#[derive(Debug, thiserror::Error)]
#[error("carrier frame operation reached its original deadline")]
pub struct IrohFrameDeadlineV1(());

/// Only this carrier's original finite scope deadline constructs this marker,
/// after the caller's current authority check has succeeded. It terminates the
/// old scope; it grants neither a new lease nor permission to bypass identity.
#[derive(Debug, thiserror::Error)]
#[error("carrier scope expired")]
pub struct IrohScopeDeadlineV1(());

/// Recognize this carrier's own scope timer, never arbitrary error text or
/// nested authentication/local failures. A new operation needs new checks.
pub fn is_iroh_scope_deadline_v1(error: &anyhow::Error) -> bool {
    error.is::<IrohScopeDeadlineV1>()
}

/// Only a timeout/reset during an actual outbound handshake. Local policy,
/// capacity, TLS authentication and protocol errors never carry this marker.
#[derive(Debug, thiserror::Error)]
#[error("carrier connect unavailable: {0:#}")]
pub struct IrohConnectUnavailableV1(#[source] anyhow::Error);

/// Local shared-budget refusal, before a dial. Observation only, not retry authority.
#[derive(Debug, thiserror::Error)]
#[error("carrier connection limit")]
pub struct IrohConnectionCapacityV1(#[source] tokio::sync::TryAcquireError);

/// An actual outbound QUIC handshake was refused before a stream existed.
/// This is NOT a generic retry grant: a caller can await newer verified node
/// evidence and make a fresh authorized attempt. Authentication, stream and
/// protocol failures elsewhere never construct this marker.
#[derive(Debug, thiserror::Error)]
#[error("carrier handshake refused before stream establishment")]
pub struct IrohConnectRefusedV1(#[source] anyhow::Error);

/// Fixed, non-sensitive diagnostic categories. These are NOT retry permission.
/// In particular a remote close, even code zero, does not authorize a redial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrohConnectionFailureKindV1 {
    Timeout,
    Reset,
    RemoteGracefulClose,
    RemoteApplicationClose,
    Protocol,
    Authentication,
    LocalClosed,
    LocalRejected,
    ResourceExhausted,
    OtherConnect,
}

fn connection_failure_kind(error: &iroh::endpoint::ConnectionError) -> IrohConnectionFailureKindV1 {
    use iroh::endpoint::ConnectionError;
    use IrohConnectionFailureKindV1::*;
    match error {
        ConnectionError::TimedOut => Timeout,
        ConnectionError::Reset => Reset,
        ConnectionError::ApplicationClosed(close) if close.error_code == 0u32.into() => {
            RemoteGracefulClose
        }
        ConnectionError::ApplicationClosed(_) => RemoteApplicationClose,
        ConnectionError::VersionMismatch
        | ConnectionError::TransportError(_)
        | ConnectionError::ConnectionClosed(_) => Protocol,
        ConnectionError::LocallyClosed => LocalClosed,
        ConnectionError::CidsExhausted => ResourceExhausted,
    }
}

/// Inspect typed carrier errors without exporting peer reason strings, endpoint
/// addresses or identifiers. Unknown/local policy errors remain unclassified.
pub fn iroh_connection_failure_kind_v1(
    error: &anyhow::Error,
) -> Option<IrohConnectionFailureKindV1> {
    use iroh::endpoint::{ConnectError, ConnectingError, ConnectionError};
    if let Some(error) = error.downcast_ref::<ConnectError>() {
        return Some(match error {
            ConnectError::Connection { source, .. } => connection_failure_kind(source),
            ConnectError::Connecting { source, .. } => match source {
                ConnectingError::ConnectionError { source, .. } => connection_failure_kind(source),
                ConnectingError::HandshakeFailure { .. } => {
                    IrohConnectionFailureKindV1::Authentication
                }
                ConnectingError::LocallyRejected { .. } => {
                    IrohConnectionFailureKindV1::LocalRejected
                }
                _ => IrohConnectionFailureKindV1::OtherConnect,
            },
            _ => IrohConnectionFailureKindV1::OtherConnect,
        });
    }
    error
        .downcast_ref::<ConnectionError>()
        .map(connection_failure_kind)
}

fn connect_unavailable(error: &iroh::endpoint::ConnectError) -> bool {
    use iroh::endpoint::{ConnectError, ConnectingError, ConnectionError};
    matches!(
        error,
        ConnectError::Connection {
            source: ConnectionError::TimedOut | ConnectionError::Reset,
            ..
        } | ConnectError::Connecting {
            source: ConnectingError::ConnectionError {
                source: ConnectionError::TimedOut | ConnectionError::Reset,
                ..
            },
            ..
        }
    )
}

fn connect_refused(error: &iroh::endpoint::ConnectError) -> bool {
    use iroh::endpoint::{ConnectError, ConnectingError, ConnectionError, TransportErrorCode};
    matches!(error,
        ConnectError::Connecting {
            source: ConnectingError::ConnectionError {
                source: ConnectionError::ConnectionClosed(close), ..
            }, ..
        } if close.error_code == TransportErrorCode::CONNECTION_REFUSED)
}

/// Protocol-only diagnostics. Origin 1 = version mismatch, 2 = locally
/// detected transport violation, 3 = peer transport close. Standard QUIC/TLS
/// codes only; unknown extensions collapse to 65535. Never expose reasons,
/// frame bodies, identities or addresses, and NEVER use this to grant retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct IrohProtocolDiagnosticV1 {
    pub origin: u8,
    pub code: u16,
}

pub fn iroh_protocol_diagnostic_v1(error: &anyhow::Error) -> Option<IrohProtocolDiagnosticV1> {
    use iroh::endpoint::{ConnectError, ConnectingError, ConnectionError};
    fn classify(error: &ConnectionError) -> Option<IrohProtocolDiagnosticV1> {
        let (origin, code) = match error {
            ConnectionError::VersionMismatch => (1, 0),
            ConnectionError::TransportError(error) => (2, u64::from(error.code)),
            ConnectionError::ConnectionClosed(error) => (3, u64::from(error.error_code)),
            _ => return None,
        };
        Some(IrohProtocolDiagnosticV1 {
            origin,
            code: if code <= 17 || (256..=511).contains(&code) {
                code as u16
            } else {
                65535
            },
        })
    }
    for cause in error.chain() {
        if let Some(error) = cause.downcast_ref::<ConnectionError>() {
            if let Some(value) = classify(error) {
                return Some(value);
            }
        }
        if let Some(error) = cause.downcast_ref::<ConnectError>() {
            let connection = match error {
                ConnectError::Connection { source, .. } => Some(source),
                ConnectError::Connecting {
                    source: ConnectingError::ConnectionError { source, .. },
                    ..
                } => Some(source),
                _ => None,
            };
            if let Some(value) = connection.and_then(classify) {
                return Some(value);
            }
        }
    }
    None
}

const CHECK_INTERVAL: Duration = Duration::from_millis(20);
// Let a real transport handshake survive retransmission/path repair within
// the existing QUIC idle bound. An authenticated peer must still open its
// first stream promptly; that separate budget must not include TLS latency.
const TRANSPORT_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_SETUP_TIMEOUT: Duration = Duration::from_secs(3);
static ENDPOINT_LIMIT: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

/// Fast local authorization/cancellation check. Never do RPC or blocking IO here.
#[derive(Clone)]
pub struct IrohControlV1 {
    check: Arc<dyn Fn() -> Result<()> + Send + Sync>,
    deadline: Option<Instant>,
}

impl IrohControlV1 {
    pub fn new(
        deadline: Instant,
        check: impl Fn() -> Result<()> + Send + Sync + 'static,
    ) -> Result<Self> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero() && remaining <= Duration::from_secs(120),
            "carrier scope requires a remaining lease of at most 120 seconds"
        );
        Ok(Self {
            check: Arc::new(check),
            deadline: Some(deadline),
        })
    }

    fn check(&self) -> Result<()> {
        (self.check)()?;
        if self.deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(IrohScopeDeadlineV1(()).into());
        }
        Ok(())
    }

    fn io_deadline(&self) -> Result<Instant> {
        self.deadline.context("stream requires a finite IO budget")
    }

    async fn revoked(&self) -> anyhow::Error {
        loop {
            if let Err(error) = self.check() {
                return error;
            }
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    }
}

/// Per-attempt evidence for a fresh, separately approved relay retry.
/// A subsequent TCP failure does not undo a TLS failure. Only a successful
/// connection proves that the original relay has recovered.
#[derive(Default)]
pub struct RelayTlsHistory(std::sync::atomic::AtomicBool);

impl RelayTlsHistory {
    pub fn observe(&self, stage: &str) {
        use std::sync::atomic::Ordering;
        if stage == "online" {
            self.0.store(false, Ordering::Relaxed);
        } else if stage == "tls" || stage.starts_with("tls-") {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    pub fn needs_fresh_resolution(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// An installer-approved DoH resolver. The address avoids a DNS dependency
/// before the TLS server name can be authenticated.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HttpsNameserverV1 {
    pub address: IpAddr,
    pub server_name: String,
}

/// Explicit operator configuration, not an untrusted peer's relay list.
pub struct IrohConfigV1 {
    #[cfg(windows)]
    relay_loopback: Option<(u16, String)>,
    relays: Vec<RelayUrl>,
    nameserver: IpAddr,
    secondary_nameserver: Option<IpAddr>,
    https_nameservers: Vec<HttpsNameserverV1>,
    relay_https_dns_only: bool,
    bind_address: Option<SocketAddr>,
    relay_only: bool,
    service_identity: Option<iroh::SecretKey>,
    inbound_observer: Option<InboundObserver>,
    multiplex_stream_budget: usize,
    service_concurrency: Option<Arc<ServiceConcurrencyV1>>,
    connection_ceiling: Option<usize>,
}

/// Compare URLs as parsed by Iroh, including its default port and trailing slash.
/// Both inputs have already passed the carrier's HTTPS relay validation.
pub fn approved_read_relay(relays: &[String], value: &str) -> bool {
    let Ok(candidate) = value.parse::<RelayUrl>() else {
        return false;
    };
    relays
        .iter()
        .filter_map(|item| item.parse::<RelayUrl>().ok())
        .any(|approved| candidate == approved)
}

impl IrohConfigV1 {
    pub fn service_concurrency(&self) -> Option<Arc<ServiceConcurrencyV1>> {
        self.service_concurrency.clone()
    }
    pub fn new(relays: &[String], nameserver: IpAddr) -> Result<Self> {
        ensure!(relays.len() <= 4, "too many relay services");
        ensure!(
            !nameserver.is_unspecified() && !nameserver.is_multicast(),
            "invalid DNS server"
        );
        let mut parsed = Vec::new();
        for value in relays {
            ensure!(value.len() <= 512, "relay URL too long");
            let relay: RelayUrl = value.parse()?;
            ensure!(
                relay.scheme() == "https"
                    && relay.username().is_empty()
                    && relay.password().is_none()
                    && relay.query().is_none()
                    && relay.fragment().is_none()
                    && relay.path() == "/"
                    && relay.port_or_known_default() == Some(443),
                "explicit HTTPS relay on port 443 required"
            );
            ensure!(!parsed.contains(&relay), "duplicate relay");
            parsed.push(relay);
        }
        Ok(Self {
            relays: parsed,
            #[cfg(windows)]
            relay_loopback: None,
            nameserver,
            secondary_nameserver: None,
            https_nameservers: Vec::new(),
            relay_https_dns_only: false,
            bind_address: None,
            relay_only: false,
            service_identity: None,
            inbound_observer: None,
            multiplex_stream_budget: IROH_MAX_MULTIPLEX_STREAMS_V1,
            service_concurrency: None,
            connection_ceiling: None,
        })
    }

    /// A second explicitly configured resolver in the same query pool.
    pub fn with_secondary_nameserver(mut self, address: IpAddr) -> Result<Self> {
        let address = address.to_canonical();
        ensure!(
            !address.is_unspecified() && !address.is_multicast(),
            "invalid secondary DNS server"
        );
        ensure!(
            address != self.nameserver.to_canonical(),
            "duplicate DNS server"
        );
        self.secondary_nameserver = Some(address);
        Ok(self)
    }

    pub fn with_https_nameservers(mut self, nameservers: &[HttpsNameserverV1]) -> Result<Self> {
        ensure!(nameservers.len() <= 2, "too many HTTPS DNS servers");
        let mut approved: Vec<HttpsNameserverV1> = Vec::with_capacity(nameservers.len());
        for entry in nameservers {
            let address = entry.address.to_canonical();
            ensure!(
                !address.is_unspecified()
                    && !address.is_multicast()
                    && rustls::pki_types::DnsName::try_from(entry.server_name.as_str()).is_ok(),
                "invalid HTTPS DNS server address or TLS name"
            );
            let config = HttpsNameserverV1 {
                address,
                server_name: entry.server_name.to_ascii_lowercase(),
            };
            ensure!(
                !approved.iter().any(|entry| {
                    entry.address == config.address || entry.server_name == config.server_name
                }),
                "duplicate HTTPS DNS address or TLS name"
            );
            approved.push(config);
        }
        self.https_nameservers = approved;
        Ok(self)
    }

    /// Same platform controller for node admission and transport connections.
    pub fn with_service_concurrency(mut self, controller: Arc<ServiceConcurrencyV1>) -> Self {
        self.service_concurrency = Some(controller);
        self
    }

    /// Explicit local owner bound on the existing shared resource controller.
    /// No controller still uses the compatibility default of four connections.
    pub fn with_connection_ceiling(mut self, ceiling: usize) -> Result<Self> {
        ensure!(
            ceiling > 0
                && u32::try_from(ceiling).is_ok()
                && ceiling <= tokio::sync::Semaphore::MAX_PERMITS,
            "invalid carrier connection ceiling"
        );
        self.connection_ceiling = Some(ceiling);
        Ok(self)
    }

    /// Local resource budget for explicitly selected service streams. This does
    /// not authorize peers or change finite legacy streams. The default remains
    /// four; platforms may select a larger budget from their resource policy.
    pub fn with_multiplex_stream_budget(mut self, streams: usize) -> Result<Self> {
        ensure!(
            streams > 0
                && u32::try_from(streams).is_ok()
                && streams <= tokio::sync::Semaphore::MAX_PERMITS,
            "invalid multiplex stream budget"
        );
        self.multiplex_stream_budget = streams;
        Ok(self)
    }

    /// Optional local diagnostics on the original endpoint/owner. The callback
    /// must be fast, non-blocking and non-panicking; retain only bounded events.
    /// It cannot alter admission, deadlines, error classification or wire data.
    pub fn with_inbound_observer(
        mut self,
        observe: impl Fn(IrohInboundObservationV1) + Send + Sync + 'static,
    ) -> Self {
        self.inbound_observer = Some(Arc::new(observe));
        self
    }

    /// An explicitly provisioned distribution service may retain its independent
    /// carrier identity across bounded scopes. The platform owns protected key
    /// custody and permission expiry. Never pass a wallet, chat or issuer seed.
    /// Ordinary client/rendezvous scopes keep the default fresh identity.
    pub fn with_owned_service_identity(
        mut self,
        seed: zeroize::Zeroizing<[u8; 32]>,
    ) -> Result<Self> {
        ensure!(*seed != [0; 32], "empty service carrier identity");
        self.service_identity = Some(iroh::SecretKey::from_bytes(&seed));
        Ok(self)
    }

    /// Disable direct IP transports and accept only locally approved relay
    /// candidates. This is a routing constraint, NOT an anonymity guarantee.
    ///
    /// In iroh 1.3 this also disables QUIC address-discovery probes because no
    /// IP transport exists. HTTPS relay probes and relay connections remain;
    /// the explicitly configured DNS resolver can still send UDP queries.
    #[cfg(windows)]
    pub fn physical_relay(&mut self, port: u16, password: &str) -> Result<&str> {
        ensure!(
            self.relay_only && self.relays.len() == 1 && port != 0,
            "single relay required"
        );
        ensure!(
            password.len() == 64 && password.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid local token"
        );
        self.relay_loopback = Some((port, password.to_owned()));
        self.relays[0].host_str().context("missing relay host")
    }

    /// A fresh relay retry can avoid reusing an unauthenticated UDP DNS answer.
    /// Never add a resolver or change the approved relay or TLS verification.
    pub fn retry_with_approved_https_dns(mut self) -> Self {
        self.relay_https_dns_only = self.relay_only && !self.https_nameservers.is_empty();
        self
    }

    pub fn with_relay_only(mut self) -> Result<Self> {
        ensure!(
            !self.relays.is_empty(),
            "relay-only requires an approved relay"
        );
        ensure!(
            self.bind_address.is_none(),
            "relay-only cannot bind an IP transport"
        );
        self.relay_only = true;
        Ok(self)
    }

    /// Optional interface binding, primarily for deterministic local tests.
    pub fn with_bind_address(mut self, address: SocketAddr) -> Result<Self> {
        ensure!(!self.relay_only, "relay-only cannot bind an IP transport");
        ensure!(!address.ip().is_multicast(), "invalid bind address");
        self.bind_address = Some(address);
        Ok(self)
    }
}

/// Public addressing is sensitive metadata; exchange only inside an authorized
/// control channel. This object alone is NOT a signed identity/discovery ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IrohAddressV1 {
    pub endpoint_key: [u8; 32],
    pub direct: Vec<SocketAddr>,
    pub relays: Vec<String>,
}

pub struct IrohScopeV1 {
    endpoint: Endpoint,
    control: IrohControlV1,
    relays: Vec<RelayUrl>,
    relay_only: bool,
    connections: Arc<AdaptiveAdmissionV1>,
    accept_consumer: Arc<tokio::sync::Mutex<()>>,
    listener_budget: Option<Duration>,
    continuous_service: bool,
    reuse: Option<(Arc<reuse::Pool>, u8)>,
    inbound_observer: Option<InboundObserver>,
    multiplex_stream_budget: usize,
    service_concurrency: Option<Arc<ServiceConcurrencyV1>>,
}

/// Process-local diagnostics, not identifiers, receipts or permission to retry.
/// `instance` is assigned after a real endpoint bind. `binds_completed` includes
/// temporary scopes too, so a caller can detect accidental additional binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IrohEndpointSnapshotV1 {
    pub instance: u64,
    pub binds_completed: u64,
    pub operations_started: u64,
    pub active_operations: usize,
    pub closing: bool,
    pub closed: bool,
}

struct EndpointOwnerState {
    check: Arc<dyn Fn() -> Result<()> + Send + Sync>,
    closing: AtomicBool,
    closed: AtomicBool,
    active: AtomicUsize,
    started: AtomicU64,
}

impl EndpointOwnerState {
    fn check(&self) -> Result<()> {
        ensure!(
            !self.closing.load(Ordering::SeqCst),
            "carrier owner stopped"
        );
        if let Err(error) = (self.check)() {
            // An owner's revocation is terminal. A later successful callback
            // must not resurrect its endpoint or any of its operation scopes.
            self.closing.store(true, Ordering::SeqCst);
            return Err(error);
        }
        ensure!(
            !self.closing.load(Ordering::SeqCst),
            "carrier owner stopped"
        );
        Ok(())
    }
}

struct EndpointOperationGuard(Arc<EndpointOwnerState>);

impl Drop for EndpointOperationGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A platform-owned transport endpoint, retained on ONE live Tokio runtime.
/// The platform must keep that runtime alive until `close()` completes. This
/// type does not create a runtime or renew authorization. Normal operations
/// close their connections; opt-in purpose lanes retain only completed healthy
/// QUIC connections, never application authorization. Each new stream is guarded
/// by its new finite operation. Its retained transport key can be linkable and is
/// not an anonymous route; callers must apply their policy before binding.
///
/// The owner-wide admission and accept mutex apply across nested scopes. There
/// is one accept consumer at a time: products must sequence control/data accepts
/// rather than treating an authenticated peer key as an application demux tag.
pub struct IrohEndpointOwnerV1 {
    #[cfg(windows)]
    local_connector: bool,
    endpoint: Endpoint,
    runtime: tokio::runtime::Id,
    instance: u64,
    state: Arc<EndpointOwnerState>,
    relays: Vec<RelayUrl>,
    nameserver: IpAddr,
    secondary_nameserver: Option<IpAddr>,
    https_nameservers: Vec<HttpsNameserverV1>,
    relay_https_dns_only: bool,
    bind_address: Option<SocketAddr>,
    relay_only: bool,
    service_identity: Option<EndpointId>,
    connections: Arc<AdaptiveAdmissionV1>,
    accept_consumer: Arc<tokio::sync::Mutex<()>>,
    reuse: Arc<reuse::Pool>,
    close_gate: tokio::sync::Mutex<()>,
    close_started: AtomicBool,
    permit: std::sync::Mutex<Option<tokio::sync::OwnedSemaphorePermit>>,
    inbound_observer: Option<InboundObserver>,
    multiplex_stream_budget: usize,
    service_concurrency: Option<Arc<ServiceConcurrencyV1>>,
    connection_ceiling: Option<usize>,
}

impl IrohEndpointOwnerV1 {
    #[cfg(windows)]
    pub(crate) fn follow_directory_source(
        &self,
        source: Arc<std::sync::atomic::AtomicU32>,
        discovery: &crate::discovery_control::NativeLocatorDiscoveryV1,
    ) -> Result<()> {
        if self.relay_only || self.bind_address.is_some() {
            return Ok(());
        }
        discovery.validate()?;
        let mut peers = std::collections::BTreeMap::new();
        for seed in &discovery.seeds {
            let targets: Vec<_> = seed
                .contact
                .direct
                .iter()
                .copied()
                .filter(|addr| {
                    addr.is_ipv4()
                        && crate::endpoint_observation::is_public_observed_endpoint_v2(*addr)
                })
                .collect();
            if !targets.is_empty() {
                peers.insert(
                    EndpointId::from_bytes(&seed.contact.endpoint_key)?,
                    targets.into(),
                );
            }
        }
        if !peers.is_empty() {
            ensure!(
                self.endpoint.set_initial_ipv4_source(source, peers),
                "directory source already set"
            );
        }
        Ok(())
    }

    pub fn service_concurrency(&self) -> Option<Arc<ServiceConcurrencyV1>> {
        self.service_concurrency.clone()
    }

    /// `check` grants only local endpoint ownership, never peer/application
    /// trust. It must be fast and non-blocking, and failure permanently stops
    /// admission. The platform is responsible for observing its policy while
    /// idle and calling `close`; active operations also poll it themselves.
    pub async fn bind(
        config: IrohConfigV1,
        check: impl Fn() -> Result<()> + Send + Sync + 'static,
    ) -> Result<Self> {
        let runtime = tokio::runtime::Handle::try_current()
            .context("carrier owner requires a live runtime")?
            .id();
        let state = Arc::new(EndpointOwnerState {
            check: Arc::new(check),
            closing: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            started: AtomicU64::new(0),
        });
        let bound_state = state.clone();
        let control = IrohControlV1 {
            check: Arc::new(move || bound_state.check()),
            deadline: None,
        };
        let (endpoint, permit, instance) = bind_carrier_endpoint(&config, &control).await?;
        if let Err(error) = control.check() {
            // Revocation may race successful bind. Do not publish/cache an
            // owner; retain endpoint admission through bounded inline cleanup.
            let cleanup = tokio::time::timeout(
                Duration::from_secs(5),
                endpoint.close_with_drain_timeout(Duration::from_secs(4)),
            )
            .await;
            return match cleanup {
                Ok(Some(drained)) => {
                    if !drained {
                        FORCED_DRAINS.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(error)
                }
                _ => Err(error.context("revoked carrier bind cleanup did not complete")),
            };
        }
        Ok(Self {
            endpoint,
            runtime,
            instance,
            state,
            service_identity: config
                .service_identity
                .as_ref()
                .map(iroh::SecretKey::public),
            #[cfg(windows)]
            local_connector: config.relay_loopback.is_some(),
            relays: config.relays,
            nameserver: config.nameserver,
            secondary_nameserver: config.secondary_nameserver,
            https_nameservers: config.https_nameservers,
            relay_https_dns_only: config.relay_https_dns_only,
            bind_address: config.bind_address,
            relay_only: config.relay_only,
            connections: AdaptiveAdmissionV1::new(
                IROH_MAX_CONNECTIONS_V1.min(config.connection_ceiling.unwrap_or(usize::MAX)),
                config.service_concurrency.clone(),
                AdmissionKind::Connections,
                config
                    .connection_ceiling
                    .unwrap_or(tokio::sync::Semaphore::MAX_PERMITS),
            ),
            accept_consumer: Arc::new(tokio::sync::Mutex::new(())),
            reuse: Arc::new(reuse::Pool::default()),
            close_gate: tokio::sync::Mutex::new(()),
            close_started: AtomicBool::new(false),
            permit: std::sync::Mutex::new(Some(permit)),
            inbound_observer: config.inbound_observer,
            multiplex_stream_budget: config.multiplex_stream_budget,
            service_concurrency: config.service_concurrency.clone(),
            connection_ceiling: config.connection_ceiling,
        })
    }

    fn check_runtime(&self) -> Result<()> {
        ensure!(
            tokio::runtime::Handle::try_current()
                .context("carrier owner requires its live runtime")?
                .id()
                == self.runtime,
            "carrier owner runtime changed"
        );
        Ok(())
    }

    /// Exact local routing policy compatibility (relay ordering is irrelevant).
    /// A product must check this against its newly approved candidate config;
    /// retaining an endpoint never expands the candidate's relay/DNS policy.
    pub fn matches_config(&self, config: &IrohConfigV1) -> bool {
        #[cfg(windows)]
        if self.local_connector || config.relay_loopback.is_some() {
            return false;
        }
        self.nameserver == config.nameserver
            && self.secondary_nameserver == config.secondary_nameserver
            && self.https_nameservers == config.https_nameservers
            && self.relay_https_dns_only == config.relay_https_dns_only
            && self.bind_address == config.bind_address
            && self.relay_only == config.relay_only
            && self.multiplex_stream_budget == config.multiplex_stream_budget
            && self.connection_ceiling == config.connection_ceiling
            && match (&self.service_concurrency, &config.service_concurrency) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
            && self.service_identity
                == config
                    .service_identity
                    .as_ref()
                    .map(iroh::SecretKey::public)
            && self.relays.len() == config.relays.len()
            && self
                .relays
                .iter()
                .all(|relay| config.relays.contains(relay))
    }

    pub fn snapshot(&self) -> IrohEndpointSnapshotV1 {
        IrohEndpointSnapshotV1 {
            instance: self.instance,
            binds_completed: BINDS_COMPLETED.load(Ordering::Relaxed),
            operations_started: self.state.started.load(Ordering::Relaxed),
            active_operations: self.state.active.load(Ordering::SeqCst),
            closing: self.state.closing.load(Ordering::SeqCst),
            closed: self.state.closed.load(Ordering::Acquire),
        }
    }

    /// Borrow a fresh finite operation. The original deadline is unchanged;
    /// ending/cancelling it drops only its streams and connections. It cannot
    /// return a borrowed stream or prolong a previous operation's authority.
    pub async fn with_operation<T, F>(&self, control: IrohControlV1, operation: F) -> Result<T>
    where
        F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
    {
        self.operation_with_lane(control, None, false, None, operation)
            .await
    }

    /// Opt-in transport reuse for a caller-defined, fixed purpose lane. A new
    /// stream always has NEW operation authority, and application authentication
    /// must run again. This never reuses a business channel or its replay state.
    pub async fn with_reusable_operation<T, F>(
        &self,
        control: IrohControlV1,
        lane: u8,
        operation: F,
    ) -> Result<T>
    where
        F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
    {
        ensure!((1..=8).contains(&lane), "invalid retained connection lane");
        self.operation_with_lane(control, Some(lane), false, None, operation)
            .await
    }

    /// An owner-cancelled service scope for explicitly negotiated continuous
    /// protocols. This is local execution ownership, NOT network admission.
    /// Dial/setup and each stream initially have 30s IO budgets. Only this
    /// crate's authenticated V4 service may advance request budgets; legacy
    /// streams and finite operations cannot acquire continuous authority.
    pub async fn with_continuous_service_v4<T, F>(
        &self,
        check: impl Fn() -> Result<()> + Send + Sync + 'static,
        service: F,
    ) -> Result<T>
    where
        F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
    {
        self.operation_with_lane(
            IrohControlV1 {
                check: Arc::new(check),
                deadline: None,
            },
            None,
            true,
            None,
            service,
        )
        .await
    }

    /// Host the existing inbound node protocols on this platform-owned endpoint.
    /// The platform retains endpoint cleanup ownership. Stopping this listener
    /// drops only its accepted connections; independently authorized outbound
    /// operations can continue. The global accept queue is reserved for the
    /// whole listener scope, so a second service/P2P consumer cannot steal peers.
    /// This requires a protected stable transport identity and confers no peer
    /// trust. The same connection cap and finite admission budget still apply.
    pub async fn with_owned_listener_v1<T, F>(
        &self,
        check: impl Fn() -> Result<()> + Send + Sync + 'static,
        service: F,
    ) -> Result<T>
    where
        F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
    {
        ensure!(
            self.service_identity.is_some(),
            "listener requires protected service identity"
        );
        self.operation_with_lane(
            IrohControlV1 {
                check: Arc::new(check),
                deadline: None,
            },
            None,
            false,
            Some(Duration::from_secs(30)),
            service,
        )
        .await
    }

    async fn operation_with_lane<T, F>(
        &self,
        control: IrohControlV1,
        lane: Option<u8>,
        continuous_service: bool,
        listener_budget: Option<Duration>,
        operation: F,
    ) -> Result<T>
    where
        F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
    {
        self.scoped_operation(
            control,
            lane,
            continuous_service,
            listener_budget,
            async move |scope| operation(scope).await,
        )
        .await
    }

    /// Borrow caller-owned verifier state while reading through an endpoint
    /// that has no IP transports. The scope and its streams cannot escape.
    pub async fn with_relay_only_service_v1<T>(
        &self,
        service: impl AsyncFnOnce(&IrohScopeV1) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            self.relay_only,
            "public reader requires a relay-only endpoint"
        );
        self.scoped_operation(
            IrohControlV1 {
                check: Arc::new(|| Ok(())),
                deadline: None,
            },
            None,
            true,
            None,
            service,
        )
        .await
    }

    async fn scoped_operation<T>(
        &self,
        control: IrohControlV1,
        lane: Option<u8>,
        continuous_service: bool,
        listener_budget: Option<Duration>,
        operation: impl AsyncFnOnce(&IrohScopeV1) -> Result<T>,
    ) -> Result<T> {
        self.check_runtime()?;
        if !continuous_service && listener_budget.is_none() {
            control.io_deadline()?;
        }
        control.check()?;
        self.state.check()?;
        // Reserve before entering the service callback and retain until all
        // borrowed inbound work has ended. A scope-local mutex still prevents
        // two accepts inside this listener from racing each other.
        let _listener_admission = if listener_budget.is_some() {
            Some(
                self.accept_consumer
                    .try_lock()
                    .context("carrier accept already pending")?,
            )
        } else {
            None
        };
        self.state.active.fetch_add(1, Ordering::SeqCst);
        let _active = EndpointOperationGuard(self.state.clone());
        // Paired with close's SeqCst closing/admission reads. If close won the
        // race before admission, no operation is permitted to enter network IO.
        self.state.check()?;
        self.state.started.fetch_add(1, Ordering::Relaxed);
        let owner_state = self.state.clone();
        let operation_control = control.clone();
        let scope = IrohScopeV1 {
            endpoint: self.endpoint.clone(),
            control: IrohControlV1 {
                check: Arc::new(move || {
                    owner_state.check()?;
                    operation_control.check()
                }),
                deadline: control.deadline,
            },
            relays: self.relays.clone(),
            relay_only: self.relay_only,
            connections: self.connections.clone(),
            accept_consumer: if listener_budget.is_some() {
                Arc::new(tokio::sync::Mutex::new(()))
            } else {
                self.accept_consumer.clone()
            },
            listener_budget,
            continuous_service,
            reuse: lane.map(|lane| (self.reuse.clone(), lane)),
            inbound_observer: self.inbound_observer.clone(),
            multiplex_stream_budget: self.multiplex_stream_budget,
            service_concurrency: self.service_concurrency.clone(),
        };
        let mut reuse_guard =
            reuse::OperationGuard::new(scope.reuse.as_ref().map(|(pool, _)| pool.clone()));
        let result = tokio::select! {
            biased;
            error = scope.control.revoked() => Err(error),
            result = operation(&scope) => result,
        };
        // Preserve the operation's first failure (including authentication
        // rejection). A later cancellation must not reclassify it as a fresh
        // operation boundary; only a successful result needs the final check.
        let result = result.and_then(|value| scope.control.check().map(|()| value));
        if result.is_ok() {
            reuse_guard.commit();
        }
        result
    }

    /// Forward a platform-observed network change on this owner's runtime.
    /// This is a finite, independently authorized maintenance operation: it
    /// neither extends an old scope nor establishes peer/application trust.
    /// Success means Iroh accepted a request to inspect the current interfaces,
    /// not that a relay is online or that the asynchronous inspection finished.
    /// The endpoint identity and owner stay intact; Iroh may update its existing
    /// transports after discovering an actual interface/route change.
    pub async fn network_change(&self, control: IrohControlV1) -> Result<()> {
        let pool = self.reuse.clone();
        self.with_operation(control, move |scope| {
            Box::pin(async move {
                pool.clear()?;
                scope.endpoint.network_change().await;
                scope.control.check()
            })
        })
        .await
    }

    /// Stop admission, await all borrowed operations, then join QUIC/actor and
    /// OS socket closure on the owning runtime. Cleanup has its own bounded
    /// budget and grants no message or authorization success. A cancelled or
    /// timed-out close is fail-closed, but is NOT reported as completed.
    pub async fn close(&self) -> Result<()> {
        self.close_draining(Duration::from_secs(4)).await
    }

    /// Dedicated idle subscription only, after authenticated pulse loss.
    /// Still join every operation and actor. No application write is pending
    /// and a vanished peer cannot acknowledge a graceful close.
    pub async fn close_after_idle_loss(&self) -> Result<()> {
        self.close_draining(Duration::ZERO).await
    }

    /// The dedicated reader has verified the complete signed answer. No
    /// application writer exists. Join actors without awaiting a dead seed.
    pub async fn close_after_directory_read(&self) -> Result<()> {
        self.close_draining(Duration::ZERO).await
    }

    /// A read-only selector failed before any application stream was
    /// admitted. No user write can be pending on this dedicated owner.
    /// Join its actors and release the socket without a QUIC drain wait.
    pub async fn close_after_failed_selection(&self) -> Result<()> {
        self.close_draining(Duration::ZERO).await
    }

    async fn close_draining(&self, drain: Duration) -> Result<()> {
        self.check_runtime()?;
        self.state.closing.store(true, Ordering::SeqCst);
        self.reuse.clear()?;
        tokio::time::timeout(Duration::from_secs(5), async {
            let _close = self.close_gate.lock().await;
            if self.state.closed.load(Ordering::Acquire) {
                return Ok(());
            }
            ensure!(
                !self.close_started.load(Ordering::Acquire),
                "carrier owner close did not complete"
            );
            while self.state.active.load(Ordering::SeqCst) != 0 {
                tokio::time::sleep(CHECK_INTERVAL).await;
            }
            self.close_started.store(true, Ordering::Release);
            let drained = self
                .endpoint
                .close_with_drain_timeout(drain)
                .await
                .context("carrier endpoint close already started")?;
            if !drained {
                FORCED_DRAINS.fetch_add(1, Ordering::Relaxed);
            }
            self.state.closed.store(true, Ordering::Release);
            self.permit
                .lock()
                .map_err(|_| anyhow::anyhow!("carrier endpoint admission poisoned"))?
                .take();
            Ok(())
        })
        .await
        .context("carrier owner cleanup still running")?
    }
}

impl Drop for IrohEndpointOwnerV1 {
    fn drop(&mut self) {
        self.state.closing.store(true, Ordering::SeqCst);
        // Endpoint Drop aborts its tasks. Only explicit close proves that the
        // operating-system resources have been released; never mark closed here.
    }
}

/// Platform-owned, inbound-only service listener. Its fixed operator permission
/// is distinct from short client tasks and signed service/source leases. There
/// is no renewal method. Stop/revocation is polled throughout bind, serving and
/// cleanup. Each admitted stream gets a separate, non-renewable 3-second budget.
/// This does not grant application identity, source trust or Privacy eligibility.
pub async fn with_iroh_listener_v1<T, F>(
    config: IrohConfigV1,
    until: Instant,
    check: impl Fn() -> Result<()> + Send + Sync + 'static,
    operation: F,
) -> Result<T>
where
    F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>> + 'static,
{
    ensure!(
        config.service_identity.is_some(),
        "listener requires protected service identity"
    );
    let remaining = until.saturating_duration_since(Instant::now());
    ensure!(
        !remaining.is_zero() && remaining <= Duration::from_secs(86400),
        "listener permission bound"
    );
    // Only local cleanup may use this reserve: the operation is stopped at
    // `until`, and the original operator check still applies during cleanup.
    let control = IrohControlV1 {
        check: Arc::new(check),
        deadline: Some(until + Duration::from_secs(6)),
    };
    with_iroh_scope_inner(config, control, Some(Duration::from_secs(3)), move |scope| {
        Box::pin(async move {
            tokio::select! {
                biased;
                result = operation(scope) => result,
                _ = tokio::time::sleep_until(until.into()) => bail!("listener permission ended"),
            }
        })
    })
    .await
}

/// Stable inbound-only node listener under an explicit LOCAL owner policy.
/// It confers no peer trust or service authority. Each accepted stream still
/// gets a finite 30-second admission budget. An authenticated mailbox service
/// can enter one separately bounded, signed-lease window; ordinary streams
/// retain the admission deadline.
/// The owner check is polled during binding, serving and resource cleanup.
pub async fn with_iroh_owned_listener_v1<T, F>(
    config: IrohConfigV1,
    check: impl Fn() -> Result<()> + Send + Sync + 'static,
    operation: F,
) -> Result<T>
where
    F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>> + 'static,
{
    ensure!(
        config.service_identity.is_some(),
        "listener requires protected service identity"
    );
    with_iroh_scope_inner(
        config,
        IrohControlV1 {
            check: Arc::new(check),
            deadline: None,
        },
        Some(Duration::from_secs(30)),
        operation,
    )
    .await
}

/// The operation and all borrowed streams end before endpoint.close + drop.
/// Revocation interrupts the WHOLE operation, including third-party background
/// punching/relay work; returning or failing also releases the endpoint.
/// The lease is bounded, and callers must not silently renew a revoked scope.
pub async fn with_iroh_scope_v1<T, F>(
    config: IrohConfigV1,
    control: IrohControlV1,
    operation: F,
) -> Result<T>
where
    F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
{
    with_iroh_scope_inner(config, control, None, operation).await
}

fn pinned_dns_resolver(
    primary: NameserverConfig,
    secondary: Option<NameserverConfig>,
    https: &[HttpsNameserverV1],
) -> DnsResolver {
    let builder = DnsResolver::builder()
        .add_nameserver_config(primary)
        .add_nameserver_configs(secondary);
    if https.is_empty() {
        return builder.disable_fallback().build();
    }
    builder
        // A silent UDP drop can outlast an entire bootstrap attempt.
        .with_fallback_mode(FallbackMode::Eager)
        .fallback_nameserver_configs(https.iter().map(|entry| {
            NameserverConfig::https(entry.address).with_tls_server_name(entry.server_name.clone())
        }))
        .build()
}

async fn bind_carrier_endpoint(
    config: &IrohConfigV1,
    control: &IrohControlV1,
) -> Result<(Endpoint, tokio::sync::OwnedSemaphorePermit, u64)> {
    control.check()?;
    // A permit covers the operation and its inline local cleanup. No detached
    // endpoint closer may outlive the runtime that owns the operation.
    let permit = ENDPOINT_LIMIT
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4)))
        .clone()
        .try_acquire_owned()
        .context("carrier endpoint limit")?;
    let resolver = if config.relay_https_dns_only {
        ensure!(config.relay_only && !config.https_nameservers.is_empty(), "missing approved HTTPS DNS");
        DnsResolver::builder()
            .add_nameserver_configs(config.https_nameservers.iter().map(|entry| {
                NameserverConfig::https(entry.address).with_tls_server_name(entry.server_name.clone())
            }))
            .disable_fallback()
            .build()
    } else {
        pinned_dns_resolver(
            NameserverConfig::udp(config.nameserver),
            config.secondary_nameserver.map(NameserverConfig::udp),
            &config.https_nameservers,
        )
    };
    let mut report = NetReportConfig::default();
    report.captive_portal_check = false;
    // For an application-bound physical relay, loss of the peer does
    // not close the local TCP connector. Use the subscribed path cadence
    // for QUIC liveness only. Leave ingress and RPC budgets unchanged.
    let cadence = (Duration::from_secs(5), TRANSPORT_IDLE_TIMEOUT);
    #[cfg(windows)]
    let cadence = if config.relay_loopback.is_some() {
        let pulse = crate::native_application::PULSE_INTERVAL;
        (pulse, pulse * 4)
    } else {
        cadence
    };
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .stream_receive_window(65536u32.into())
        .receive_window(65536u32.into())
        .send_window(128 * 1024)
        .max_remote_nat_traversal_addresses(8)
        .max_idle_timeout(Some(cadence.1.try_into()?))
        .keep_alive_interval(cadence.0)
        .datagram_receive_buffer_size(None)
        .build();
    let mut builder = Endpoint::builder(presets::Minimal)
        .alpns(vec![IROH_ALPN_V1.to_vec()])
        .clear_address_lookup()
        .relay_mode(if config.relays.is_empty() {
            RelayMode::Disabled
        } else {
            RelayMode::custom(config.relays.clone())
        })
        .dns_resolver(resolver)
        .portmapper_config(PortmapperConfig::Disabled)
        .net_report_config(report)
        .transport_config(transport);
    // Only explicit platform-owned distribution services use a retained key.
    #[cfg(windows)]
    if let Some((port, token)) = &config.relay_loopback {
        ensure!(
            config.relay_only && config.relays.len() == 1,
            "invalid physical relay scope"
        );
        builder = builder.proxy_url(
            format!("http://acode:{token}@127.0.0.1:{port}/")
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid local connector"))?,
        );
    }
    // Default clients and rendezvous epochs still generate fresh identities.
    if let Some(key) = &config.service_identity {
        builder = builder.secret_key(key.clone());
    }
    if config.relay_only {
        builder = builder.clear_ip_transports().restrict_relay_dials_to_map();
    } else if let Some(address) = config.bind_address {
        builder = builder.clear_ip_transports().bind_addr(address)?;
    }
    let endpoint = tokio::select! {
        biased;
        error = control.revoked() => return Err(error),
        result = builder.bind() => result?,
    };
    let instance = BINDS_COMPLETED.fetch_add(1, Ordering::Relaxed) + 1;
    Ok((endpoint, permit, instance))
}

async fn with_iroh_scope_inner<T, F>(
    config: IrohConfigV1,
    control: IrohControlV1,
    listener_budget: Option<Duration>,
    operation: F,
) -> Result<T>
where
    F: for<'a> FnOnce(&'a IrohScopeV1) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>,
{
    let (endpoint, permit, _) = bind_carrier_endpoint(&config, &control).await?;
    let scope = IrohScopeV1 {
        endpoint,
        control,
        relays: config.relays,
        relay_only: config.relay_only,
        connections: AdaptiveAdmissionV1::new(
            IROH_MAX_CONNECTIONS_V1.min(config.connection_ceiling.unwrap_or(usize::MAX)),
            config.service_concurrency.clone(),
            AdmissionKind::Connections,
            config
                .connection_ceiling
                .unwrap_or(tokio::sync::Semaphore::MAX_PERMITS),
        ),
        accept_consumer: Arc::new(tokio::sync::Mutex::new(())),
        listener_budget,
        continuous_service: false,
        reuse: None,
        inbound_observer: config.inbound_observer,
        multiplex_stream_budget: config.multiplex_stream_budget,
        service_concurrency: config.service_concurrency.clone(),
    };
    let result = tokio::select! {
        biased;
        error = scope.control.revoked() => Err(error),
        result = operation(&scope) => result,
    };
    // A late success cannot revive a scope, but a late revocation must not
    // replace an operation's already-returned authentication or protocol error.
    let result = result.and_then(|value| scope.control.check().map(|()| value));
    if result.is_err() {
        // Failed operations never gain success from endpoint cleanup.
        drop(scope);
        tokio::task::yield_now().await;
        drop(permit);
        return result;
    }
    let final_control = scope.control.clone();
    let cleanup = tokio::select! {
        biased;
        error = final_control.revoked() => Err(error),
        closed = tokio::time::timeout(Duration::from_secs(5),
            scope.endpoint.close_with_drain_timeout(Duration::from_secs(4))) => {
            closed.context("carrier graceful cleanup still running")
                .and_then(|value| value.context("carrier endpoint close already started"))
        }
    };
    if matches!(cleanup, Ok(false)) {
        FORCED_DRAINS.fetch_add(1, Ordering::Relaxed);
    }
    drop(scope);
    tokio::task::yield_now().await;
    drop(permit);
    cleanup?;
    final_control.check().and(result)
}

/// Exclusive queue consumer for a service that already owns a bounded set of
/// sessions. A dequeued handshake occupies its connection permit immediately.
pub struct IrohInboundListenerV1<'a> {
    scope: &'a IrohScopeV1,
    _consumer: tokio::sync::MutexGuard<'a, ()>,
}

impl<'a> IrohInboundListenerV1<'a> {
    /// Only dequeue here. Poll setup inside the existing session set so a
    /// peer that delays TLS or its first stream cannot stall other peers.
    pub async fn accept_setup(
        &mut self,
    ) -> Result<impl Future<Output = Result<IrohStreamV1<'a>>> + 'a> {
        let setup = self.scope.take_setup(None).await?;
        Ok(async move { setup.await?.context("incoming TLS did not complete") })
    }
}

impl IrohScopeV1 {
    /// Whether the retained carrier is configured without direct IP transports.
    pub fn is_relay_only(&self) -> bool {
        self.relay_only
    }

    /// Current admission target, not free permits or application authority.
    /// Existing leases survive a resource-pressure reduction.
    pub fn connection_capacity(&self) -> usize {
        self.connections.limit()
    }

    pub fn service_concurrency(&self) -> Option<Arc<ServiceConcurrencyV1>> {
        self.service_concurrency.clone()
    }

    pub(crate) fn directory_control(&self, deadline: Instant) -> Result<IrohControlV1> {
        self.check_authority()?;
        let parent = self.control.clone();
        IrohControlV1::new(deadline, move || parent.check())
    }

    pub(crate) fn check_authority(&self) -> Result<()> {
        self.control.check()
    }

    pub fn address(&self) -> Result<IrohAddressV1> {
        self.control.check()?;
        Ok(self.filtered_address(self.endpoint.addr()))
    }

    /// Local UDP sockets owned by this endpoint, including OS-assigned ports.
    pub fn bound_udp_addresses(&self) -> Result<Vec<SocketAddr>> {
        self.control.check()?;
        Ok(self.endpoint.bound_sockets())
    }

    /// Address suitable for public service publication, limited to currently
    /// connected home relays. A configured or selected relay may still be offline.
    pub fn connected_relay_address(&self) -> Result<IrohAddressV1> {
        let mut address = self.service_address()?;
        address.direct.clear();
        Ok(address)
    }

    /// Live direct candidates and connected home relays for a signed locator.
    pub fn service_address(&self) -> Result<IrohAddressV1> {
        self.control.check()?;
        Ok(self.confirmed_service_address(self.endpoint.addr()))
    }

    /// Observe typed local relay failures during a dial, including retries that
    /// clear the underlying error. No additional socket, dial or detached task.
    pub async fn observe_relay_failures<T>(
        &self,
        operation: impl Future<Output = T>,
        observe: impl Fn(&'static str),
    ) -> T {
        use futures_util::StreamExt;
        use iroh::Watcher;
        let statuses = self.endpoint.home_relay_status().stream();
        tokio::pin!(statuses, operation);
        let mut last = None;
        loop {
            tokio::select! {
                biased;
                result = &mut operation => return result,
                update = statuses.next() => {
                    let Some(update) = update else { return operation.await };
                    let stage = if update.iter().any(|s| s.is_connected()) {
                        Some("online")
                    } else {
                        update.iter().find_map(|s| s.failure_stage())
                    };
                    if let Some(stage) = stage {
                        if last != Some(stage) {
                            observe(stage);
                            last = Some(stage);
                        }
                    }
                }
            }
        }
    }

    fn confirmed_service_address(&self, endpoint: EndpointAddr) -> IrohAddressV1 {
        use iroh::Watcher;
        let mut address = self.filtered_address(endpoint);
        let statuses = self.endpoint.home_relay_status().get();
        address.relays.retain(|url| {
            statuses
                .iter()
                .any(|status| status.is_connected() && status.url().as_str() == url)
        });
        address
    }

    /// Register both watches before comparing the current address with the
    /// caller's snapshot so changes during registration are not lost.
    pub async fn service_address_changed(&self, previous: &IrohAddressV1) -> Result<IrohAddressV1> {
        use iroh::Watcher;
        let mut addresses = self.endpoint.watch_addr();
        let mut relays = self.endpoint.home_relay_status();
        loop {
            self.control.check()?;
            let current = self.confirmed_service_address(addresses.get());
            if &current != previous {
                return Ok(current);
            }
            tokio::select! {
                error = self.control.revoked() => return Err(error),
                _ = self.endpoint.closed() => anyhow::bail!("carrier endpoint closed"),
                status = addresses.updated() => { status.context("carrier address observation ended")?; }
                status = relays.updated() => { status.context("carrier relay observation ended")?; }
            }
        }
    }

    fn filtered_address(&self, address: EndpointAddr) -> IrohAddressV1 {
        IrohAddressV1 {
            endpoint_key: *address.id.as_bytes(),
            direct: if self.relay_only {
                Vec::new()
            } else {
                address.ip_addrs().take(8).copied().collect()
            },
            relays: address
                .relay_urls()
                .take(4)
                .map(ToString::to_string)
                .collect(),
        }
    }

    /// LAN service need not wait for a WAN relay. Without a local candidate or
    /// another already-bound service listener, wait for a real relay handshake:
    /// a selected relay URL alone does not prove connectivity. The original
    /// scope supervisor retains cancellation/deadline ownership.
    pub(crate) async fn available_address(
        &self,
        has_other_listener: bool,
    ) -> Result<IrohAddressV1> {
        use iroh::Watcher;
        let mut addresses = self.endpoint.watch_addr();
        let online = async {
            if self.relays.is_empty() {
                std::future::pending::<()>().await;
            }
            self.endpoint.online().await;
        };
        tokio::pin!(online);
        let mut relay_online = false;
        loop {
            self.control.check()?;
            let address = self.filtered_address(addresses.get());
            if !address.direct.is_empty()
                || (!address.relays.is_empty() && (has_other_listener || relay_online))
            {
                return Ok(address);
            }
            tokio::select! {
                biased;
                _ = self.endpoint.closed() => anyhow::bail!("carrier endpoint closed"),
                () = &mut online, if !relay_online => { relay_online = true; }
                update = addresses.updated() => { update.context("carrier address observation ended")?; }
            }
        }
    }

    pub async fn online(&self) -> Result<()> {
        self.control.check()?;
        ensure!(
            !self.relays.is_empty(),
            "online requires a configured relay"
        );
        self.endpoint.online().await;
        self.control.check()
    }

    pub fn uses_relays(&self) -> bool {
        !self.relays.is_empty()
    }

    fn peer_address(&self, peer: &IrohAddressV1) -> Result<EndpointAddr> {
        self.control.check()?;
        ensure!(
            peer.direct.len() <= 8 && peer.relays.len() <= 4,
            "peer candidate limit"
        );
        let id = EndpointId::from_bytes(&peer.endpoint_key)?;
        ensure!(id != self.endpoint.id(), "self connection rejected");
        let mut addresses = Vec::new();
        for address in &peer.direct {
            ensure!(
                address.port() != 0
                    && !address.ip().is_unspecified()
                    && !address.ip().is_multicast(),
                "invalid candidate"
            );
            if !self.relay_only {
                addresses.push(TransportAddr::Ip(*address));
            }
        }
        for relay in &peer.relays {
            ensure!(relay.len() <= 512, "relay candidate too long");
            let relay: RelayUrl = relay.parse()?;
            ensure!(
                self.relays.contains(&relay),
                "peer relay not locally approved"
            );
            addresses.push(TransportAddr::Relay(relay));
        }
        ensure!(
            !self.relay_only || !addresses.is_empty(),
            "relay-only scope requires an approved relay candidate"
        );
        ensure!(!addresses.is_empty(), "no approved peer candidate");
        Ok(EndpointAddr::from_parts(id, addresses))
    }

    pub async fn connect(&self, peer: &IrohAddressV1) -> Result<IrohStreamV1<'_>> {
        self.connect_observed(peer, |_| {}).await
    }

    /// Same connection, deadline and validation as `connect`. The callback must
    /// be nonblocking; no address, identity or remote error text is exposed.
    pub async fn connect_observed(
        &self,
        peer: &IrohAddressV1,
        observe: impl Fn(IrohConnectProgressV1) + Send + Sync,
    ) -> Result<IrohStreamV1<'_>> {
        self.connect_observed_inner(peer, observe, false).await
    }

    // Only the private APFL dispatcher calls this after authenticating the
    // predecessor and verifying the locally pinned successor's declaration.
    #[cfg(feature = "private-apfl-listener")]
    pub(crate) async fn connect_private_successor(
        &self,
        peer: &IrohAddressV1,
    ) -> Result<IrohStreamV1<'_>> {
        ensure!(
            self.listener_budget.is_some(),
            "private forwarding requires the original listener"
        );
        self.connect_observed_inner(peer, |_| {}, true).await
    }

    async fn connect_observed_inner(
        &self,
        peer: &IrohAddressV1,
        observe: impl Fn(IrohConnectProgressV1) + Send + Sync,
        private_successor: bool,
    ) -> Result<IrohStreamV1<'_>> {
        use futures_util::StreamExt;
        use iroh::Watcher;
        use IrohConnectProgressV1::*;
        observe(Started);
        ensure!(
            self.listener_budget.is_none() || private_successor,
            "service listener cannot initiate connections"
        );
        let address = self.peer_address(peer)?;
        if let Some(stream) = self.retained(peer.endpoint_key, true).await? {
            observe(Retained);
            return Ok(stream);
        }
        if let Some((pool, _)) = &self.reuse {
            pool.trim(self.connections.limit().saturating_sub(2))?;
        }
        // Reserve before dialing: outbound work shares the same active budget
        // as inbound TLS handshakes and streams, without a waiting queue.
        let admission = self
            .connections
            .clone()
            .try_acquire_owned()
            .map_err(IrohConnectionCapacityV1)?;
        observe(DialStarted);
        let connecting = async {
            let pending = self
                .endpoint
                .connect_with_opts(address, IROH_ALPN_V1, Default::default())
                .await?;
            observe(AddressReady);
            let connection = pending.await?;
            observe(QuicReady);
            Ok::<_, iroh::endpoint::ConnectError>(connection)
        };
        let connecting = async {
            tokio::pin!(connecting);
            let statuses = self.endpoint.home_relay_status().stream();
            tokio::pin!(statuses);
            let mut last = None;
            let mut remaining = 32u8;
            loop {
                tokio::select! {
                    biased;
                    result = &mut connecting => break result,
                    update = statuses.next(), if remaining > 0 => {
                        let Some(update) = update else { remaining = 0; continue };
                        // This is the local home-relay state, not evidence that
                        // the peer route is available or that the dial used it.
                        let state = if update.iter().any(|status| status.is_connected()) {
                            RelayConnected
                        } else if update.iter().any(|status| status.is_backing_off()) {
                            RelayBackoff
                        } else {
                            RelayUnavailable
                        };
                        if last != Some(state) {
                            observe(state);
                            last = Some(state);
                            remaining -= 1;
                        }
                    }
                }
            }
        };
        let connection = if self.continuous_service {
            tokio::time::timeout(Duration::from_secs(30), connecting)
                .await
                .map_err(|error| IrohConnectUnavailableV1(error.into()))?
        } else {
            connecting.await
        }
        .map_err(|error| {
            if connect_unavailable(&error) {
                anyhow::Error::new(IrohConnectUnavailableV1(error.into()))
            } else if connect_refused(&error) {
                anyhow::Error::new(IrohConnectRefusedV1(error.into()))
            } else {
                error.into()
            }
        })?;
        let pending = PendingConnection::new(connection);
        tokio::time::timeout(
            STREAM_SETUP_TIMEOUT,
            self.stream(pending, peer.endpoint_key, true, admission),
        )
        .await
        .context("carrier stream setup deadline")?
        .inspect(|_| observe(StreamReady))
    }

    /// Accept a known TLS endpoint. Unknown endpoints are closed, never treated
    /// as an invitation to change the expected application identity.
    pub async fn accept(&self, expected_endpoint: [u8; 32]) -> Result<IrohStreamV1<'_>> {
        self.control.check()?;
        EndpointId::from_bytes(&expected_endpoint)?;
        if let Some(stream) = self.retained_inner(expected_endpoint, false, true).await? {
            return Ok(stream);
        }
        self.accept_inner(Some(expected_endpoint)).await
    }

    /// Accept a TLS-authenticated temporary endpoint whose key is not known in
    /// advance. This grants NO NOVOVM/application identity or rendezvous access.
    /// The caller must verify an independently authorized application pin and
    /// both Finished records using this stream's binding before using its data.
    ///
    /// Only one accept future may consume a scope's incoming queue. Active
    /// admission is shared with connect(); excess Incoming objects are refused
    /// before starting TLS. iroh 1.3 does not expose a Builder setter for its
    /// endpoint-wide pending-Incoming queue, whose library limit still applies.
    /// Transport setup is bounded by the existing QUIC idle limit. Once TLS
    /// and connection registration complete, the first bidirectional stream
    /// has its own three-second budget. Neither grants application authority.
    pub async fn accept_inbound(&self) -> Result<IrohStreamV1<'_>> {
        ensure!(
            self.reuse.is_none(),
            "unbound inbound cannot retain connections"
        );
        self.accept_inner(None).await
    }

    /// As with accept_inbound, a resulting stream still requires independent
    /// application authentication. No other acceptor may share this queue.
    pub fn inbound_listener(&self) -> Result<IrohInboundListenerV1<'_>> {
        self.control.check()?;
        ensure!(
            self.reuse.is_none(),
            "unbound inbound cannot retain connections"
        );
        Ok(IrohInboundListenerV1 {
            scope: self,
            _consumer: self
                .accept_consumer
                .try_lock()
                .context("carrier accept already pending")?,
        })
    }

    async fn accept_inner(&self, expected: Option<[u8; 32]>) -> Result<IrohStreamV1<'_>> {
        self.control.check()?;
        let _consumer = self
            .accept_consumer
            .try_lock()
            .context("carrier accept already pending")?;
        self.accept_inner_locked(expected).await
    }

    async fn accept_inner_locked(&self, expected: Option<[u8; 32]>) -> Result<IrohStreamV1<'_>> {
        // The same consumer guard covers both accept APIs and is released on
        // cancellation. Concurrent callers must not steal and reject peers.
        for _ in 0..8 {
            if let Some(stream) = self.take_setup(expected).await?.await? {
                return Ok(stream);
            }
        }
        bail!("incoming peer budget exhausted")
    }

    async fn take_setup(
        &self,
        expected: Option<[u8; 32]>,
    ) -> Result<impl Future<Output = Result<Option<IrohStreamV1<'_>>>> + '_> {
        self.control.check()?;
        let incoming = self.endpoint.accept().await.context("endpoint closed")?;
        let mut observation = InboundAttempt::new(&self.inbound_observer);
        self.control.check().inspect_err(|_| {
            observation.finish(IrohInboundOutcomeV1::OwnerRejected);
        })?;
        let admission = match self.connections.clone().try_acquire_owned() {
            Ok(admission) => admission,
            Err(error) => {
                observation.finish(IrohInboundOutcomeV1::CapacityRejected);
                incoming.refuse();
                return Err(error).context("carrier connection limit");
            }
        };
        let tls = tokio::time::timeout(TRANSPORT_IDLE_TIMEOUT, incoming);
        Ok(async move {
            let connection = match tls.await {
                Ok(Ok(connection)) => connection,
                Ok(Err(_)) => {
                    observation.finish(IrohInboundOutcomeV1::Failed);
                    return Ok(None);
                }
                Err(_) => {
                    observation.finish(IrohInboundOutcomeV1::Deadline);
                    return Ok(None);
                }
            };
            let remote = *connection.remote_id().as_bytes();
            let pending = PendingConnection::new(connection);
            if expected.is_some_and(|expected| expected != remote) {
                observation.finish(IrohInboundOutcomeV1::PeerRejected);
                // PendingConnection also closes on timeout/cancellation before
                // the stream becomes an owned, admitted IrohStreamV1.
                pending
                    .connection
                    .as_ref()
                    .context("missing pending connection")?
                    .close(1u32.into(), b"unexpected endpoint");
                return Ok(None);
            }
            observation.stream_started();
            let result = tokio::time::timeout(
                STREAM_SETUP_TIMEOUT,
                self.stream_observed(pending, remote, false, admission, Some(&mut observation)),
            )
            .await;
            match result {
                Ok(result) => {
                    observation.finish(if result.is_ok() {
                        IrohInboundOutcomeV1::Ready
                    } else {
                        IrohInboundOutcomeV1::Failed
                    });
                    result.map(Some)
                }
                Err(error) => {
                    observation.finish(IrohInboundOutcomeV1::Deadline);
                    Err(error).context("incoming stream setup deadline")
                }
            }
        })
    }

    async fn stream<'a>(
        &'a self,
        pending: PendingConnection,
        expected: [u8; 32],
        initiator: bool,
        admission: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<IrohStreamV1<'a>> {
        self.stream_observed(pending, expected, initiator, admission, None)
            .await
    }

    async fn stream_observed<'a>(
        &'a self,
        mut pending: PendingConnection,
        expected: [u8; 32],
        initiator: bool,
        admission: tokio::sync::OwnedSemaphorePermit,
        mut observation: Option<&mut InboundAttempt<'_>>,
    ) -> Result<IrohStreamV1<'a>> {
        let connection = pending
            .connection
            .as_ref()
            .context("missing pending connection")?;
        self.control.check().inspect_err(|_| {
            if let Some(observation) = observation.as_mut() {
                observation.finish(IrohInboundOutcomeV1::OwnerRejected);
            }
        })?;
        if connection.remote_id().as_bytes() != &expected || connection.alpn() != IROH_ALPN_V1 {
            if let Some(observation) = observation.as_mut() {
                observation.finish(IrohInboundOutcomeV1::PeerRejected);
            }
            bail!("transport peer/ALPN mismatch");
        }
        let (send, recv) = if initiator {
            connection.open_bi().await?
        } else {
            connection.accept_bi().await?
        };
        self.control.check().inspect_err(|_| {
            if let Some(observation) = observation.as_mut() {
                observation.finish(IrohInboundOutcomeV1::OwnerRejected);
            }
        })?;
        Ok(IrohStreamV1 {
            scope: self,
            io_control: IrohControlV1 {
                check: self.control.check.clone(),
                deadline: if let Some(budget) = self.listener_budget {
                    let until = Instant::now() + budget;
                    Some(self.control.deadline.map_or(until, |end| end.min(until)))
                } else if self.continuous_service {
                    Some(Instant::now() + Duration::from_secs(30))
                } else {
                    self.control.deadline
                },
            },
            connection: pending
                .connection
                .take()
                .context("missing pending connection")?,
            send,
            recv,
            failed: AtomicBool::new(false),
            initiator,
            _admission: Some(admission),
            shared: None,
            _stream_admission: None,
            finished: false,
            reused: false,
            handed_off: false,
            service_window: false,
            continuous_service: false,
            native_service: false,
        })
    }
}

/// Owns an established TLS connection before its stream is returned. In
/// particular, cancelling accept_bi/open_bi must not leave an unadmitted live
/// connection in the scope. Constructed before polling the setup future so an
/// already-expired timeout closes it too.
struct PendingConnection {
    connection: Option<Connection>,
}

impl PendingConnection {
    fn new(connection: Connection) -> Self {
        Self {
            connection: Some(connection),
        }
    }
}

impl Drop for PendingConnection {
    fn drop(&mut self) {
        if let Some(connection) = &self.connection {
            connection.close(1u32.into(), b"connection setup cancelled");
        }
    }
}

pub struct IrohStreamV1<'a> {
    scope: &'a IrohScopeV1,
    io_control: IrohControlV1,
    connection: Connection,
    send: SendStream,
    recv: RecvStream,
    failed: AtomicBool,
    initiator: bool,
    _admission: Option<tokio::sync::OwnedSemaphorePermit>,
    shared: Option<Arc<multiplex::SharedConnection>>,
    _stream_admission: Option<tokio::sync::OwnedSemaphorePermit>,
    finished: bool,
    reused: bool,
    handed_off: bool,
    service_window: bool,
    continuous_service: bool,
    native_service: bool,
}

/// A borrowed framed writer. The parent stream and its authorized scope remain
/// alive until both halves are released. Dropping an in-progress write closes
/// the entire connection; restarting a partly-written frame is never allowed.
pub struct IrohWriteHalfV1<'a> {
    control: &'a IrohControlV1,
    connection: &'a Connection,
    send: &'a mut SendStream,
    failed: &'a AtomicBool,
    continuous_frame_limit: Option<usize>,
}

/// A borrowed framed reader, independent of the writer's mutable borrow. Keep
/// one read future alive across application-level waits; cancelling it poisons
/// both directions rather than forgetting a partially consumed frame.
pub struct IrohReadHalfV1<'a> {
    control: &'a IrohControlV1,
    connection: &'a Connection,
    recv: &'a mut RecvStream,
    failed: &'a AtomicBool,
    continuous_frame_limit: Option<usize>,
}

struct FrameIoGuard<'a> {
    connection: &'a Connection,
    failed: &'a AtomicBool,
    complete: bool,
}
impl Drop for FrameIoGuard<'_> {
    fn drop(&mut self) {
        if !self.complete {
            // This is a permanent, shared terminal latch, never an IO-busy bit.
            // A successful concurrent operation must not clear this failure.
            self.failed.store(true, Ordering::Release);
            self.connection
                .close(1u32.into(), b"frame operation cancelled");
        }
    }
}

fn check_frame_io(
    control: &IrohControlV1,
    connection: &Connection,
    failed: &AtomicBool,
) -> Result<()> {
    ensure!(!failed.load(Ordering::Acquire), "carrier stream failed");
    if let Err(error) = control.check() {
        failed.store(true, Ordering::Release);
        connection.close(1u32.into(), b"frame authorization revoked");
        return Err(error);
    }
    // The other half can fail while the local authority callback is running.
    ensure!(!failed.load(Ordering::Acquire), "carrier stream failed");
    Ok(())
}

async fn write_frame_io(
    control: &IrohControlV1,
    connection: &Connection,
    failed: &AtomicBool,
    send: &mut SendStream,
    bytes: &[u8],
) -> Result<()> {
    check_frame_io(control, connection, failed)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= IROH_MAX_FRAME_V1,
        "carrier frame limit"
    );
    let mut guard = FrameIoGuard {
        connection,
        failed,
        complete: false,
    };
    tokio::time::timeout_at(control.io_deadline()?.into(), async {
        send.write_all(&(bytes.len() as u32).to_be_bytes())
            .await
            .map_err(|error| IrohStreamIoFailureV1(error.into()))?;
        send.write_all(bytes)
            .await
            .map_err(|error| IrohStreamIoFailureV1(error.into()))
    })
    .await
    .map_err(|_| IrohFrameDeadlineV1(()))??;
    check_frame_io(control, connection, failed)?;
    guard.complete = true;
    Ok(())
}

async fn read_frame_io(
    control: &IrohControlV1,
    connection: &Connection,
    failed: &AtomicBool,
    recv: &mut RecvStream,
) -> Result<Vec<u8>> {
    check_frame_io(control, connection, failed)?;
    let mut guard = FrameIoGuard {
        connection,
        failed,
        complete: false,
    };
    let mut length = [0u8; 4];
    tokio::time::timeout_at(control.io_deadline()?.into(), recv.read_exact(&mut length))
        .await
        .map_err(|_| IrohFrameDeadlineV1(()))?
        .map_err(|error| IrohStreamIoFailureV1(error.into()))?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!(
        length > 0 && length <= IROH_MAX_FRAME_V1,
        "carrier frame limit"
    );
    let mut bytes = vec![0; length];
    tokio::time::timeout_at(control.io_deadline()?.into(), recv.read_exact(&mut bytes))
        .await
        .map_err(|_| IrohFrameDeadlineV1(()))?
        .map_err(|error| IrohStreamIoFailureV1(error.into()))?;
    check_frame_io(control, connection, failed)?;
    guard.complete = true;
    Ok(bytes)
}

async fn confirm_send_completion(send: &mut SendStream) -> Result<()> {
    if let Some(code) = send
        .stopped()
        .await
        .map_err(|error| IrohStreamIoFailureV1(error.into()))?
    {
        return Err(IrohStreamIoFailureV1(iroh::endpoint::WriteError::Stopped(code).into()).into());
    }
    Ok(())
}

fn selected_connection_rtt(connection: &Connection) -> Option<(&'static str, Duration)> {
    connection.paths().iter().find_map(|path| {
        if !path.is_selected() {
            return None;
        }
        let kind = if path.is_ip() {
            "direct"
        } else if path.is_relay() {
            "relay"
        } else {
            return None;
        };
        Some((kind, path.rtt()))
    })
}

impl IrohWriteHalfV1<'_> {
    /// Passive telemetry only. Never call an authority callback or mutate the
    /// stream from an observation; the enclosing IO owner performs those checks.
    pub(crate) fn selected_rtt(&self) -> Option<(&'static str, Duration)> {
        if self.failed.load(Ordering::Acquire) || self.connection.close_reason().is_some() {
            return None;
        }
        selected_connection_rtt(self.connection)
    }

    pub async fn write_frame(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(limit) = self.continuous_frame_limit {
            return native_frames::write(
                self.control,
                self.connection,
                self.failed,
                self.send,
                bytes,
                limit,
            )
            .await;
        }
        write_frame_io(self.control, self.connection, self.failed, self.send, bytes).await
    }
}

impl IrohReadHalfV1<'_> {
    pub async fn read_frame(&mut self) -> Result<Vec<u8>> {
        if let Some(limit) = self.continuous_frame_limit {
            return native_frames::read(
                self.control,
                self.connection,
                self.failed,
                self.recv,
                limit,
            )
            .await;
        }
        read_frame_io(self.control, self.connection, self.failed, self.recv).await
    }
}

impl IrohStreamV1<'_> {
    fn check(&self) -> Result<()> {
        check_frame_io(&self.io_control, &self.connection, &self.failed)
    }

    /// Split only the framed IO borrows, without transferring the connection or
    /// extending its scope. Once both halves are dropped, the original stream
    /// can be used again (including `finish`) if neither direction has failed.
    /// A half's failed/cancelled operation permanently invalidates both halves
    /// and the parent. Ordinary application waits must not cancel half-frames.
    pub fn split_io(&mut self) -> Result<(IrohWriteHalfV1<'_>, IrohReadHalfV1<'_>)> {
        self.check()?;
        ensure!(
            !self.native_service,
            "native service requires native framed IO"
        );
        Ok((
            IrohWriteHalfV1 {
                control: &self.io_control,
                connection: &self.connection,
                send: &mut self.send,
                failed: &self.failed,
                continuous_frame_limit: None,
            },
            IrohReadHalfV1 {
                control: &self.io_control,
                connection: &self.connection,
                recv: &mut self.recv,
                failed: &self.failed,
                continuous_frame_limit: None,
            },
        ))
    }

    /// The identity proved by TLS, not a NOVOVM identity or an application pin.
    /// Never promote this temporary transport key into a trusted contact.
    pub fn remote_endpoint_key(&self) -> Result<[u8; 32]> {
        self.check()?;
        Ok(*self.connection.remote_id().as_bytes())
    }

    /// Material is only for the NOVOVM signed connection binding, never a wallet
    /// key or printable diagnostic. Both ends derive it from completed TLS.
    pub(crate) fn binding_material(&self) -> Result<([u8; 32], [u8; 32], [u8; 32])> {
        self.check()?;
        let local = *self.scope.endpoint.id().as_bytes();
        let remote = *self.connection.remote_id().as_bytes();
        let mut material = [0u8; 32];
        // Explicitly selected multiplex streams bind Finished to THIS stream,
        // not merely to a TLS connection shared with another authenticated lane.
        // Legacy streams retain their exact exporter context.
        let mut context = BOUND_TRANSPORT_EXPORTER_CONTEXT_V1.to_vec();
        if self.shared.is_some() {
            context.extend_from_slice(b"/multiplex/1/");
            context.extend_from_slice(&u64::from(self.send.id()).to_be_bytes());
            ensure!(
                self.send.id() == self.recv.id(),
                "carrier stream ID mismatch"
            );
        }
        self.connection
            .export_keying_material(&mut material, BOUND_TRANSPORT_EXPORTER_LABEL_V1, &context)
            .map_err(|_| anyhow::anyhow!("TLS binding export failed"))?;
        Ok(if self.initiator {
            (local, remote, material)
        } else {
            (remote, local, material)
        })
    }

    pub fn binding(&self) -> Result<VerifiedTransportBinding> {
        let (initiator, responder, mut exporter) = self.binding_material()?;
        let (local, remote) = if self.initiator {
            (initiator, responder)
        } else {
            (responder, initiator)
        };
        let binding = VerifiedTransportBinding::from_authenticated_transport(
            local,
            remote,
            exporter,
            self.connection.alpn(),
            self.initiator,
        );
        zeroize::Zeroize::zeroize(&mut exporter);
        Ok(binding?)
    }

    /// True only when this new stream borrowed an already authenticated QUIC connection.
    pub fn connection_reused(&self) -> bool {
        self.reused
    }

    pub fn path_observer(&self) -> IrohPathObserverV1 {
        IrohPathObserverV1(self.connection.clone())
    }

    pub fn selected_path(&self) -> Result<&'static str> {
        self.check()?;
        for path in self.connection.paths().iter() {
            if path.is_selected() {
                return Ok(if path.is_ip() {
                    "direct"
                } else if path.is_relay() {
                    "relay"
                } else {
                    "other"
                });
            }
        }
        Ok("unknown")
    }

    /// Public diagnostic projection of the actually selected path, if known.
    /// Not a candidate list, a delivery receipt, or permission to reuse a route.
    pub fn selected_route_observation(&self) -> Option<(&'static str, String)> {
        // Passive telemetry must not invoke an authority callback or change IO.
        if self.failed.load(Ordering::Acquire) || self.connection.close_reason().is_some() {
            return None;
        }
        self.connection
            .paths()
            .iter()
            .find(|path| path.is_selected())
            .and_then(|path| match path.remote_addr() {
                TransportAddr::Ip(address) => Some(("direct", address.to_string())),
                TransportAddr::Relay(relay) => {
                    Some(("relay", relay.to_string().chars().take(512).collect()))
                }
                _ => None,
            })
    }

    /// Local QUIC smoothed RTT, not a probe, identity or delivery proof.
    pub(crate) fn selected_rtt(&self) -> Option<(&'static str, Duration)> {
        selected_connection_rtt(&self.connection)
    }

    pub async fn write_frame(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            !self.native_service,
            "native service requires native framed IO"
        );
        write_frame_io(
            &self.io_control,
            &self.connection,
            &self.failed,
            &mut self.send,
            bytes,
        )
        .await
    }

    pub async fn read_frame(&mut self) -> Result<Vec<u8>> {
        ensure!(
            !self.native_service,
            "native service requires native framed IO"
        );
        read_frame_io(
            &self.io_control,
            &self.connection,
            &self.failed,
            &mut self.recv,
        )
        .await
    }

    /// Flush both directions before closing QUIC. Transport completion is NOT a
    /// recipient's application receipt; the application must verify that first.
    pub async fn finish(&mut self) -> Result<()> {
        self.check()?;
        ensure!(
            !self.native_service,
            "native service closes through its owner"
        );
        let mut guard = FrameIoGuard {
            connection: &self.connection,
            failed: &self.failed,
            complete: false,
        };
        self.send.finish()?;
        let mut trailing = [0u8; 1];
        tokio::time::timeout_at(self.io_control.io_deadline()?.into(), async {
            ensure!(
                self.recv
                    .read(&mut trailing)
                    .await
                    .map_err(|error| IrohStreamIoFailureV1(error.into()))?
                    .is_none(),
                "unexpected trailing stream data"
            );
            confirm_send_completion(&mut self.send).await
        })
        .await
        .map_err(|_| IrohFrameDeadlineV1(()))??;
        self.check()?;
        guard.complete = true;
        self.finished = true;
        Ok(())
    }
}

impl Drop for IrohStreamV1<'_> {
    fn drop(&mut self) {
        if self.shared.is_some() {
            // A completed/unused lane owns only its stream admission. The
            // connection owner still supervises all siblings. Partial framed
            // IO keeps the existing conservative connection-wide failure latch.
            if !self.finished {
                let _ = self.send.reset(1u32.into());
                let _ = self.recv.stop(1u32.into());
            }
            return;
        }
        if self.handed_off {
            return;
        }
        if self.finished
            && !self.failed.load(Ordering::Acquire)
            && self.io_control.check().is_ok()
            && self.connection.close_reason().is_none()
        {
            if let (Some((pool, lane)), Some(permit)) = (&self.scope.reuse, self._admission.take())
            {
                if pool
                    .put(
                        *lane,
                        self.connection.clone(),
                        permit,
                        self.scope.connections.limit().saturating_sub(2).max(1),
                    )
                    .is_ok()
                {
                    return;
                }
            }
        }
        self.connection.close(0u32.into(), b"scope finished");
    }
}

impl<'scope> IrohStreamV1<'scope> {
    /// Called only after the V4 Finished-bound negotiation. No finite scope,
    /// expired initial admission, or legacy window can be upgraded.
    pub(crate) fn admit_continuous_service_v4(&mut self) -> Result<()> {
        self.check()?;
        ensure!(
            self.scope.control.deadline.is_none()
                && (self.scope.continuous_service || self.scope.listener_budget.is_some())
                && !self.service_window
                && !self.continuous_service
                && !self.native_service
                && !self.finished
                && !self.handed_off,
            "continuous service requires fresh owned scope"
        );
        self.continuous_service = true;
        self.io_control.deadline = Some(Instant::now() + Duration::from_secs(30));
        Ok(())
    }

    /// A synchronized request boundary, never a grant extension. The protocol
    /// must have completed the previous request and retain its AEAD counters.
    /// Abandoned/expired IO is terminal; it cannot be made usable here.
    pub(crate) fn begin_service_request_v4(&mut self) -> Result<()> {
        self.check()?;
        ensure!(
            self.continuous_service && !self.finished && !self.handed_off,
            "continuous request outside session"
        );
        self.io_control.deadline = Some(Instant::now() + Duration::from_secs(30));
        Ok(())
    }

    /// NVMBOX06 marks a completed authenticated exchange idle. This must run
    /// before its original deadline; an expired/failed operation is never revived.
    /// Ordinary framed IO still requires a finite deadline and cannot run idle.
    pub(crate) fn complete_service_request_v6(&mut self) -> Result<()> {
        self.check()?;
        ensure!(
            self.continuous_service
                && !self.finished
                && !self.handed_off
                && self.io_control.deadline.is_some(),
            "service idle outside completed request"
        );
        self.io_control.deadline = None;
        Ok(())
    }

    pub(crate) fn service_request_deadline_v6(&self) -> Result<Instant> {
        self.check()?;
        ensure!(self.continuous_service, "service request outside session");
        self.io_control.io_deadline()
    }

    /// Wait for the first byte of an authenticated service's next request.
    /// Idle retains live owner checks and the existing connection/stream slots.
    /// First byte starts ONE 30s budget for all framing and service execution;
    /// partial frames, cancellation and revocation remain terminal.
    pub(crate) async fn read_idle_service_frame_v6(&mut self) -> Result<Vec<u8>> {
        self.check()?;
        ensure!(
            self.continuous_service
                && self.io_control.deadline.is_none()
                && !self.finished
                && !self.handed_off,
            "service read outside idle boundary"
        );
        let mut guard = FrameIoGuard {
            connection: &self.connection,
            failed: &self.failed,
            complete: false,
        };
        let mut length = [0u8; 4];
        tokio::select! {
            biased;
            error = self.io_control.revoked() => return Err(error),
            result = self.recv.read_exact(&mut length[..1]) => {
                result.map_err(|error| IrohStreamIoFailureV1(error.into()))?;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        self.io_control.deadline = Some(deadline);
        check_frame_io(&self.io_control, &self.connection, &self.failed)?;
        tokio::time::timeout_at(deadline.into(), self.recv.read_exact(&mut length[1..]))
            .await
            .map_err(|_| IrohFrameDeadlineV1(()))?
            .map_err(|error| IrohStreamIoFailureV1(error.into()))?;
        let length = u32::from_be_bytes(length) as usize;
        ensure!(
            length > 0 && length <= IROH_MAX_FRAME_V1,
            "carrier frame limit"
        );
        let mut bytes = vec![0; length];
        tokio::time::timeout_at(deadline.into(), self.recv.read_exact(&mut bytes))
            .await
            .map_err(|_| IrohFrameDeadlineV1(()))?
            .map_err(|error| IrohStreamIoFailureV1(error.into()))?;
        check_frame_io(&self.io_control, &self.connection, &self.failed)?;
        guard.complete = true;
        Ok(bytes)
    }

    /// Internal admission seam, used only AFTER the selected service verifies
    /// Finished and its BeginSession. The deadline is derived once from the
    /// already issued lease, never renewed by activity. Outbound/finite scopes,
    /// expired admission, repeat admission and completed streams are rejected.
    pub(crate) fn admit_service_window(&mut self, deadline: Instant) -> Result<()> {
        self.check()?;
        ensure!(
            !self.native_service,
            "native service cannot acquire legacy window"
        );
        ensure!(
            !self.initiator
                && self.scope.listener_budget.is_some()
                && self.scope.control.deadline.is_none()
                && !self.service_window
                && !self.continuous_service
                && !self.finished
                && !self.handed_off,
            "service window requires fresh owned inbound stream"
        );
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero() && remaining <= Duration::from_secs(120),
            "service window outside bounded lease"
        );
        self.io_control.deadline = Some(deadline);
        self.service_window = true;
        Ok(())
    }

    /// Transfer one admitted inbound connection to its next independent stream.
    /// Only the stable local listener can do this, after a complete operation.
    /// No old application authority or stream deadline is carried forward.
    pub async fn next_inbound(mut self) -> Result<IrohStreamV1<'scope>> {
        self.check()?;
        ensure!(
            self.finished
                && !self.initiator
                && self.scope.listener_budget.is_some()
                && self.shared.is_none(),
            "inbound continuation requires completed listener stream"
        );
        let admission = self
            ._admission
            .take()
            .context("missing inbound admission")?;
        let pending = PendingConnection::new(self.connection.clone());
        let remote = *self.connection.remote_id().as_bytes();
        self.handed_off = true;
        // This is an idle transport budget, not a renewed business permission.
        let mut stream = tokio::time::timeout(
            Duration::from_secs(60),
            self.scope.stream(pending, remote, false, admission),
        )
        .await
        .context("inbound idle deadline")??;
        stream.reused = true;
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Bound sessions and these fixtures reserve endpoints from the same
    // process-wide pool. Independent test gates can exhaust it before dial.
    pub(super) use crate::SERVICE_TEST_SERIAL as SERIAL;
    use tokio::sync::oneshot;

    include!("iroh_inbound_tests.rs");

    #[test]
    fn explicit_connection_ceiling_preserves_sdk_default_and_active_pressure_leases() -> Result<()>
    {
        use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
        assert!(IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
            .with_connection_ceiling(0)
            .is_err());
        let legacy = AdaptiveAdmissionV1::new(
            IROH_MAX_CONNECTIONS_V1,
            None,
            AdmissionKind::Connections,
            usize::MAX,
        );
        assert_eq!(legacy.limit(), 4);
        let normal = ResourceSnapshotV1 {
            cpu_parallelism: 2,
            // Keep this CPU-pressure case above the independent memory bound.
            available_memory_bytes: 1024 * 1024 * 1024,
            pressure: ResourcePressureV1::Normal,
        };
        let controller = ServiceConcurrencyV1::new(normal);
        let old =
            AdaptiveAdmissionV1::new(4, Some(controller.clone()), AdmissionKind::Connections, 4);
        let mut old_leases = Vec::new();
        for _ in 0..4 {
            old_leases.push(old.clone().try_acquire_owned()?);
        }
        assert!(
            old.clone().try_acquire_owned().is_err(),
            "three resident routes plus ingress leave no downstream slot at four"
        );
        drop(old_leases);
        let gate =
            AdaptiveAdmissionV1::new(4, Some(controller.clone()), AdmissionKind::Connections, 8);
        assert_eq!(gate.limit(), 8);
        let mut leases = Vec::new();
        for _ in 0..8 {
            leases.push(gate.clone().try_acquire_owned()?);
        }
        assert!(
            gate.clone().try_acquire_owned().is_err(),
            "ninth connection escaped owner ceiling"
        );
        controller.update_resources(ResourceSnapshotV1 {
            pressure: ResourcePressureV1::Severe,
            ..normal
        });
        assert_eq!(gate.limit(), 4);
        assert!(gate.clone().try_acquire_owned().is_err());
        for _ in 0..5 {
            leases.pop();
        }
        let recovered_slot = gate.clone().try_acquire_owned()?;
        assert!(gate.clone().try_acquire_owned().is_err());
        drop(recovered_slot);
        drop(leases);
        controller.update_resources(normal);
        let all = (0..8)
            .map(|_| gate.clone().try_acquire_owned())
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(all.len(), 8);
        assert!(gate.try_acquire_owned().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn configured_connection_ceiling_is_part_of_original_endpoint_owner_policy() -> Result<()>
    {
        use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
        let _serial = SERIAL.acquire().await?;
        let controller = ServiceConcurrencyV1::new(ResourceSnapshotV1 {
            cpu_parallelism: 2,
            available_memory_bytes: 512 * 1024 * 1024,
            pressure: ResourcePressureV1::Normal,
        });
        let config = || {
            IrohConfigV1::new(&[], "127.0.0.1".parse().unwrap())
                .unwrap()
                .with_service_concurrency(controller.clone())
        };
        let owner =
            IrohEndpointOwnerV1::bind(config().with_connection_ceiling(8)?, || Ok(())).await?;
        assert!(owner.matches_config(&config().with_connection_ceiling(8)?));
        assert!(!owner.matches_config(&config().with_connection_ceiling(4)?));
        assert!(!owner.matches_config(&config()));
        owner
            .with_continuous_service_v4(
                || Ok(()),
                |scope| {
                    Box::pin(async move {
                        assert_eq!(scope.connection_capacity(), 8);
                        Ok(())
                    })
                },
            )
            .await?;
        owner.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn resource_owned_endpoint_admits_above_eight_and_shrinks_under_pressure() -> Result<()> {
        use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
        let _serial = SERIAL.acquire().await?;
        let normal = ResourceSnapshotV1 {
            cpu_parallelism: 8,
            available_memory_bytes: 1024 * 1024 * 1024,
            pressure: ResourcePressureV1::Normal,
        };
        let controller = ServiceConcurrencyV1::new(normal);
        let config = IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
            .with_service_concurrency(controller.clone());
        let owner = IrohEndpointOwnerV1::bind(config, || Ok(())).await?;
        owner
            .with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    Box::pin(async move {
                        assert!(scope.connection_capacity() > 8);
                        let mut held = (0..9)
                            .map(|_| scope.connections.clone().try_acquire_owned())
                            .collect::<Result<Vec<_>, _>>()?;
                        controller.update_resources(ResourceSnapshotV1 {
                            cpu_parallelism: 1,
                            pressure: ResourcePressureV1::Severe,
                            ..normal
                        });
                        assert_eq!(
                            scope.connection_capacity(),
                            controller.snapshot().connection_limit
                        );
                        assert!(scope.connection_capacity() < held.len());
                        assert!(scope.connections.clone().try_acquire_owned().is_err());
                        held.clear();
                        assert!(scope.connections.clone().try_acquire_owned().is_ok());
                        Ok(())
                    })
                },
            )
            .await?;
        owner.close().await
    }

    #[test]
    fn stream_diagnostics_preserve_typed_cause_without_granting_retry() {
        use iroh::endpoint::{
            ConnectionError, ReadError, ReadExactError, StoppedError, WriteError,
        };
        use IrohStreamFailureKindV1::*;
        for (inner, expected) in [
            (ReadExactError::FinishedEarly(12345).into(), FinishedEarly),
            (
                ReadExactError::ReadError(ReadError::Reset(98765u32.into())).into(),
                Reset,
            ),
            (WriteError::Stopped(98765u32.into()).into(), Stopped),
            (ReadError::ClosedStream.into(), Closed),
            (WriteError::ClosedStream.into(), Closed),
            (StoppedError::ZeroRttRejected.into(), ZeroRttRejected),
            (
                ReadExactError::ReadError(ReadError::ConnectionLost(ConnectionError::TimedOut))
                    .into(),
                Connection(IrohConnectionFailureKindV1::Timeout),
            ),
            (
                WriteError::ConnectionLost(ConnectionError::Reset).into(),
                Connection(IrohConnectionFailureKindV1::Reset),
            ),
            (
                StoppedError::ConnectionLost(ConnectionError::LocallyClosed).into(),
                Connection(IrohConnectionFailureKindV1::LocalClosed),
            ),
            (
                ConnectionError::VersionMismatch.into(),
                Connection(IrohConnectionFailureKindV1::Protocol),
            ),
        ] {
            // A raw error with identical text/type isn't a sealed IO fact.
            assert!(iroh_stream_failure_kind_v1(&inner).is_none());
            assert!(!crate::carrier_stream::is_carrier_io_failure(&inner));
            let error = anyhow::Error::new(IrohStreamIoFailureV1(inner)).context("outer operation");
            assert_eq!(iroh_stream_failure_kind_v1(&error), Some(expected));
            assert!(crate::carrier_stream::is_carrier_io_failure(&error));
            assert!(!format!("{expected:?}").contains("98765"));
            let error: anyhow::Error =
                crate::bound_session::BoundSessionError::Authentication(error).into();
            assert!(iroh_stream_failure_kind_v1(&error).is_none());
            assert!(!crate::carrier_stream::is_carrier_io_failure(&error));
        }
        let text = IrohStreamIoFailureV1(anyhow::anyhow!("connection lost: timed out"));
        assert!(iroh_stream_failure_kind_v1(&text.into()).is_none());
    }

    #[test]
    fn fixed_connection_diagnostics_do_not_grant_retries_or_match_text() {
        use iroh::endpoint::ConnectionError;
        for (error, expected) in [
            (
                ConnectionError::TimedOut,
                IrohConnectionFailureKindV1::Timeout,
            ),
            (ConnectionError::Reset, IrohConnectionFailureKindV1::Reset),
            (
                ConnectionError::VersionMismatch,
                IrohConnectionFailureKindV1::Protocol,
            ),
            (
                ConnectionError::LocallyClosed,
                IrohConnectionFailureKindV1::LocalClosed,
            ),
            (
                ConnectionError::CidsExhausted,
                IrohConnectionFailureKindV1::ResourceExhausted,
            ),
        ] {
            let error = anyhow::Error::new(error).context("outer operation");
            assert_eq!(iroh_connection_failure_kind_v1(&error), Some(expected));
            assert!(!error.is::<IrohConnectUnavailableV1>());
        }
        for message in ["timed out", "closed by peer", "authentication failed"] {
            assert_eq!(
                iroh_connection_failure_kind_v1(&anyhow::anyhow!(message)),
                None
            );
        }
    }

    #[test]
    fn handshake_refusal_does_not_include_protocol_or_application_rejection() {
        use iroh::endpoint::{
            ApplicationClose, ConnectError, ConnectingError, ConnectionError, TransportError,
            TransportErrorCode, VarInt,
        };
        for failure in [
            ConnectionError::VersionMismatch,
            ConnectionError::TransportError(TransportError::new(
                TransportErrorCode::CONNECTION_REFUSED,
                "local transport error with the same numeric code".into(),
            )),
            ConnectionError::TransportError(TransportError::new(
                TransportErrorCode::from(VarInt::from_u32(256)),
                "TLS failure".into(),
            )),
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: VarInt::from_u32(2),
                reason: Default::default(),
            }),
            ConnectionError::TimedOut,
            ConnectionError::LocallyClosed,
        ] {
            let error = ConnectError::from(ConnectingError::from(failure));
            assert!(!connect_refused(&error));
            assert!(!anyhow::Error::new(error).is::<IrohConnectRefusedV1>());
        }
        assert!(!anyhow::anyhow!("CONNECTION_REFUSED code 2").is::<IrohConnectRefusedV1>());
    }

    #[test]
    fn protocol_diagnostics_keep_only_fixed_codes_and_never_mark_retry() {
        use iroh::endpoint::{ConnectionError, TransportError, TransportErrorCode, VarInt};
        for (code, expected) in [(0, 0), (10, 10), (256, 256), (511, 511), (99999, 65535)] {
            let error = ConnectionError::TransportError(TransportError::new(
                TransportErrorCode::from(VarInt::from_u32(code)),
                "private peer reason must not be retained".into(),
            ));
            let error = anyhow::Error::new(error).context("local operation");
            let diagnostic = iroh_protocol_diagnostic_v1(&error).unwrap();
            assert_eq!(
                diagnostic,
                IrohProtocolDiagnosticV1 {
                    origin: 2,
                    code: expected
                }
            );
            assert!(!error.is::<IrohStreamIoFailureV1>());
            assert!(!error.is::<IrohConnectUnavailableV1>());
            assert!(!serde_json::to_string(&diagnostic)
                .unwrap()
                .contains("private"));
        }
        assert_eq!(
            iroh_protocol_diagnostic_v1(&ConnectionError::VersionMismatch.into()),
            Some(IrohProtocolDiagnosticV1 { origin: 1, code: 0 })
        );
        assert!(iroh_protocol_diagnostic_v1(&anyhow::anyhow!(
            "transport error: protocol violation"
        ))
        .is_none());
    }

    #[test]
    fn relay_dns_retry_remembers_reset_until_online() {
        let history = RelayTlsHistory::default();
        history.observe("dial");
        assert!(!history.needs_fresh_resolution());
        history.observe("tls-reset");
        history.observe("dial");
        assert!(history.needs_fresh_resolution());
        history.observe("online");
        assert!(!history.needs_fresh_resolution());
    }

    #[test]
    fn relay_dns_retry_requires_approved_https_and_relay_only() {
        let relay = local_relay_only_config();
        assert!(!local_relay_only_config().retry_with_approved_https_dns().relay_https_dns_only);
        let https = [HttpsNameserverV1 {
            address: "127.0.0.1".parse().unwrap(),
            server_name: "dns.example".into(),
        }];
        assert!(!local_config().with_https_nameservers(&https).unwrap().retry_with_approved_https_dns().relay_https_dns_only);
        let configured = relay.with_https_nameservers(&https).unwrap();
        let relays = configured.relays.clone();
        let retry = configured.retry_with_approved_https_dns();
        assert!(retry.relay_https_dns_only);
        assert_eq!(retry.relays, relays);
        assert_eq!(retry.https_nameservers, https);
    }

    fn local_config() -> IrohConfigV1 {
        IrohConfigV1::new(&[], "127.0.0.1".parse().unwrap())
            .unwrap()
            .with_bind_address("127.0.0.1:0".parse().unwrap())
            .unwrap()
    }

    #[tokio::test]
    async fn secondary_pinned_dns_answers_when_primary_silently_drops() -> Result<()> {
        use tokio::net::UdpSocket;

        let primary = UdpSocket::bind("127.0.0.1:0").await?;
        let secondary = UdpSocket::bind("127.0.0.1:0").await?;
        let nameserver =
            |address: SocketAddr| NameserverConfig::udp(address.ip()).with_port(address.port());
        let resolver = pinned_dns_resolver(
            nameserver(primary.local_addr()?),
            Some(nameserver(secondary.local_addr()?)),
            &[],
        );
        let answer = std::net::Ipv4Addr::new(192, 0, 2, 20);
        // A single A/IN question, followed by one 60-second A record.
        let question = b"\x09bootstrap\x04test\x00\x00\x01\x00\x01";
        let reply = async {
            let mut packet = [0; 512];
            let (len, client) = secondary.recv_from(&mut packet).await?;
            let end = 12 + question.len();
            ensure!(
                len >= end && packet[12..end].eq_ignore_ascii_case(question),
                "unexpected DNS question"
            );
            let mut response = packet[..2].to_vec();
            response.extend_from_slice(&[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
            response.extend_from_slice(&packet[12..end]);
            response.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            response.extend_from_slice(&answer.octets());
            secondary.send_to(&response, client).await?;
            Ok::<_, anyhow::Error>(())
        };
        let (resolved, served) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(
                resolver.lookup_ipv4("bootstrap.test.", Duration::from_secs(3)),
                reply
            )
        })
        .await?;
        served?;
        assert_eq!(resolved?.collect::<Vec<_>>(), vec![answer]);
        let mut unanswered = [0; 512];
        assert!(primary.try_recv_from(&mut unanswered)?.0 >= 12 + question.len());
        Ok(())
    }

    fn control() -> IrohControlV1 {
        IrohControlV1::new(Instant::now() + Duration::from_secs(8), || Ok(())).unwrap()
    }

    #[tokio::test]
    async fn finite_scope_deadline_is_typed_without_reclassifying_security_errors() {
        use crate::{
            bound_session::BoundSessionError, discovery_control::is_service_deadline_failure,
        };
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let gate =
            IrohControlV1::new(Instant::now() + Duration::from_millis(80), || Ok(())).unwrap();
        let result = owner
            .with_operation(gate.clone(), |scope| {
                Box::pin(async move { scope.accept_inbound().await.map(|_| ()) })
            })
            .await;
        let error = result.unwrap_err();
        assert!(is_iroh_scope_deadline_v1(&error));
        assert!(is_service_deadline_failure(&error));
        assert!(!crate::carrier_stream::is_carrier_io_failure(&error));
        assert_eq!(owner.snapshot().active_operations, 0);
        assert!(!owner.snapshot().closed);
        // Every marker below comes from the same actually elapsed control.
        assert!(is_service_deadline_failure(
            &BoundSessionError::Transport(gate.check().unwrap_err()).into()
        ));
        for error in [
            BoundSessionError::Authentication(gate.check().unwrap_err()),
            BoundSessionError::Local(gate.check().unwrap_err()),
            BoundSessionError::Transport(
                BoundSessionError::Authentication(gate.check().unwrap_err()).into(),
            ),
            BoundSessionError::Transport(
                BoundSessionError::Local(gate.check().unwrap_err()).into(),
            ),
        ] {
            let error = error.into();
            assert!(!is_service_deadline_failure(&error));
            assert!(!is_iroh_scope_deadline_v1(&error));
        }
        assert!(!is_service_deadline_failure(&anyhow::anyhow!(
            "carrier scope expired"
        )));
        #[derive(Debug, thiserror::Error)]
        #[error("fixture local failure")]
        struct LocalFailure(#[source] anyhow::Error);
        assert!(!is_service_deadline_failure(
            &LocalFailure(gate.check().unwrap_err()).into()
        ));
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn expired_scope_preserves_callback_rejection_before_local_timer() {
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_millis(30);
        let gate = IrohControlV1::new(deadline, || {
            Err(
                crate::bound_session::BoundSessionError::Authentication(anyhow::anyhow!(
                    "fixture revoked identity"
                ))
                .into(),
            )
        })
        .unwrap();
        tokio::time::sleep_until(deadline.into()).await;
        let error = owner
            .with_operation::<(), _>(gate, |_| {
                Box::pin(async { panic!("revoked scope entered operation") })
            })
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<crate::bound_session::BoundSessionError>(),
            Some(crate::bound_session::BoundSessionError::Authentication(_))
        ));
        assert!(!is_iroh_scope_deadline_v1(&error));
        assert!(!crate::discovery_control::is_service_deadline_failure(
            &error
        ));
        assert_eq!(owner.snapshot().operations_started, 0);
        owner.close().await.unwrap();
    }

    #[derive(Debug, thiserror::Error)]
    #[error("fixture operation authority revoked")]
    struct OperationRevoked;

    fn revocable_control(revoked: Arc<AtomicBool>) -> IrohControlV1 {
        IrohControlV1::new(Instant::now() + Duration::from_secs(8), move || {
            if revoked.load(Ordering::Acquire) {
                return Err(OperationRevoked.into());
            }
            Ok(())
        })
        .unwrap()
    }

    // Set revocation in the same poll that returns the operation's result:
    // this deterministically exercises the final check, not a timer race.
    fn finish_and_revoke(revoked: &AtomicBool, reject: bool) -> Result<()> {
        revoked.store(true, Ordering::Release);
        if reject {
            Err(
                crate::bound_session::BoundSessionError::Authentication(anyhow::anyhow!(
                    "fixture authentication rejection"
                ))
                .into(),
            )
        } else {
            Ok(())
        }
    }

    fn assert_final_result(error: &anyhow::Error, reject: bool) {
        if reject {
            assert!(matches!(
                error.downcast_ref::<crate::bound_session::BoundSessionError>(),
                Some(crate::bound_session::BoundSessionError::Authentication(_))
            ));
            assert!(!error.is::<OperationRevoked>());
        } else {
            assert!(error.is::<OperationRevoked>(), "late success was accepted");
        }
    }

    #[tokio::test]
    async fn persistent_operation_preserves_first_error_and_checks_late_success() {
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let port = owner.endpoint.bound_sockets()[0];
        for reject in [true, false] {
            let revoked = Arc::new(AtomicBool::new(false));
            let gate = revocable_control(revoked.clone());
            let result = owner
                .with_operation(gate, move |_| {
                    Box::pin(async move { finish_and_revoke(&revoked, reject) })
                })
                .await;
            assert_final_result(&result.unwrap_err(), reject);
            assert_eq!(owner.snapshot().active_operations, 0);
            assert!(!owner.snapshot().closed);
        }
        owner.close().await.unwrap();
        assert!(owner.snapshot().closed);
        assert!(std::net::UdpSocket::bind(port).is_ok());
    }

    #[tokio::test]
    async fn temporary_operation_preserves_first_error_and_checks_late_success() {
        let _permit = SERIAL.acquire().await.unwrap();
        for reject in [true, false] {
            let revoked = Arc::new(AtomicBool::new(false));
            let gate = revocable_control(revoked.clone());
            let result = with_iroh_scope_v1(local_config(), gate, move |_| {
                Box::pin(async move { finish_and_revoke(&revoked, reject) })
            })
            .await;
            assert_final_result(&result.unwrap_err(), reject);
            assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 4);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn paired_initial_source_is_live_and_scoped_to_pinned_peer_and_destination() -> Result<()>
    {
        use std::net::Ipv4Addr;
        use std::sync::atomic::AtomicU32;

        let _permit = SERIAL.acquire().await.unwrap();
        let config = IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
            .with_bind_address("0.0.0.0:0".parse()?)?;
        let owner = IrohEndpointOwnerV1::bind(config, || Ok(())).await?;
        let source = Arc::new(AtomicU32::new(0));
        let mut peers = std::collections::BTreeMap::new();
        let mut probes = Vec::new();
        // Observe only the QUIC Initial. Neither a dial nor an authorization
        // can complete against a passive local UDP receiver.
        // Windows accepts bind on an arbitrary 127/8 alias, but IP_PKTINFO
        // source selection needs an address actually assigned to an adapter.
        for index in 1..=4 {
            let variable = match index {
                1 => "ASAS_TEST_WIRED_V4",
                2 => "ASAS_TEST_HOTSPOT_V4",
                _ => "",
            };
            let local: Ipv4Addr = match std::env::var(variable) {
                Ok(v) => v.parse()?,
                Err(_) => Ipv4Addr::LOCALHOST,
            };
            let receiver = tokio::net::UdpSocket::bind((local, 0)).await?;
            let address = receiver.local_addr()?;
            let id = iroh::SecretKey::from_bytes(&[index; 32]).public();
            if index != 3 {
                let mut target = address;
                if index == 4 {
                    target.set_port(1);
                }
                peers.insert(id, Arc::from([target]));
            }
            probes.push((
                index,
                receiver,
                IrohAddressV1 {
                    endpoint_key: *id.as_bytes(),
                    direct: vec![address],
                    relays: vec![],
                },
            ));
        }
        assert!(owner
            .endpoint
            .set_initial_ipv4_source(source.clone(), peers));
        let check = owner.with_operation(control(), move |scope| {
            Box::pin(async move {
                for (index, receiver, peer) in probes {
                    let IpAddr::V4(local) = receiver.local_addr()?.ip() else { unreachable!() };
                    // A non-local hint would prevent a valid send if either
                    // the endpoint or the exact destination check were dropped.
                    let ip = if index <= 2 { local } else { Ipv4Addr::new(192, 0, 2, 1) };
                    source.store(ip.into(), Ordering::Release);
                    let mut buf = [0; 2048];
                    tokio::select! {
                        _ = scope.connect(&peer) => anyhow::bail!("unexpected dial completion"),
                        result = tokio::time::timeout(Duration::from_secs(2), receiver.recv_from(&mut buf)) => {
                            let (_, from) = result.with_context(|| format!("initial probe {index}"))??;
                            assert_eq!(from.ip(), IpAddr::V4(local), "probe {index}");
                        }
                    }
                }
                Ok(())
            })
        }).await;
        owner.close().await?;
        check
    }

    #[tokio::test]
    async fn persistent_network_change_preserves_socket_and_active_stream() {
        let _permit = SERIAL.acquire().await.unwrap();
        let server = Arc::new(
            IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
                .await
                .unwrap(),
        );
        let client = Arc::new(
            IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
                .await
                .unwrap(),
        );
        let before = [server.snapshot(), client.snapshot()];
        let ports = [
            server.endpoint.bound_sockets()[0],
            client.endpoint.bound_sockets()[0],
        ];
        let (server_tx, server_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let listener = server.with_operation(control(), |scope| {
            Box::pin(async move {
                server_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = client_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                ensure!(stream.read_frame().await? == b"before", "before fixture");
                stream.write_frame(b"ready").await?;
                ensure!(stream.read_frame().await? == b"after", "after fixture");
                stream.write_frame(b"still open").await?;
                stream.finish().await
            })
        });
        let changed = client.clone();
        let connector = client.with_operation(control(), |scope| {
            Box::pin(async move {
                client_tx.send(scope.address()?).unwrap();
                let peer = server_rx.await?;
                let mut stream = scope.connect(&peer).await?;
                let binding = stream.binding_material()?;
                stream.write_frame(b"before").await?;
                ensure!(stream.read_frame().await? == b"ready", "ready fixture");
                changed.network_change(control()).await?;
                // Real local QUIC traffic after the notification. This does not
                // simulate an OS interface change or prove mobile relay recovery.
                stream.write_frame(b"after").await?;
                ensure!(
                    stream.read_frame().await? == b"still open",
                    "notification closed stream"
                );
                assert_eq!(stream.binding_material()?, binding);
                stream.finish().await
            })
        });
        let (a, b) = tokio::join!(listener, connector);
        a.unwrap();
        b.unwrap();
        for (index, owner) in [&server, &client].into_iter().enumerate() {
            assert_eq!(owner.snapshot().instance, before[index].instance);
            assert_eq!(
                owner.snapshot().binds_completed,
                before[index].binds_completed
            );
            assert_eq!(owner.endpoint.bound_sockets()[0], ports[index]);
            assert_eq!(owner.snapshot().active_operations, 0);
            assert!(!owner.snapshot().closing);
        }
        assert_eq!(server.snapshot().operations_started, 1);
        assert_eq!(client.snapshot().operations_started, 2);
        let (a, b) = tokio::join!(server.close(), client.close());
        a.unwrap();
        b.unwrap();
        for port in ports {
            assert!(std::net::UdpSocket::bind(port).is_ok());
        }
    }

    #[tokio::test]
    async fn persistent_network_change_rejects_expired_operation_and_revoked_owner() {
        let _permit = SERIAL.acquire().await.unwrap();
        let revoked = Arc::new(AtomicBool::new(false));
        let check = revoked.clone();
        let owner = IrohEndpointOwnerV1::bind(local_config(), move || {
            ensure!(!check.load(Ordering::Acquire), "revoked fixture owner");
            Ok(())
        })
        .await
        .unwrap();
        let until = Instant::now() + Duration::from_millis(5);
        let expired = IrohControlV1::new(until, || Ok(())).unwrap();
        tokio::time::sleep_until(until.into()).await;
        assert!(owner
            .network_change(expired)
            .await
            .unwrap_err()
            .to_string()
            .contains("scope expired"));
        let denied = IrohControlV1::new(Instant::now() + Duration::from_secs(1), || {
            bail!("revoked fixture operation")
        })
        .unwrap();
        assert!(owner.network_change(denied).await.is_err());
        assert_eq!(owner.snapshot().operations_started, 0);
        assert!(!owner.snapshot().closing);
        owner.network_change(control()).await.unwrap();
        revoked.store(true, Ordering::Release);
        assert!(owner.network_change(control()).await.is_err());
        revoked.store(false, Ordering::Release);
        assert!(owner.network_change(control()).await.is_err());
        assert_eq!(owner.snapshot().operations_started, 1);
        assert_eq!(owner.snapshot().active_operations, 0);
        assert!(owner.snapshot().closing);
        owner.close().await.unwrap();
        assert!(owner.network_change(control()).await.is_err());
    }

    #[tokio::test]
    async fn persistent_endpoint_nested_connections_keep_control_alive_and_bind_independently() {
        let _permit = SERIAL.acquire().await.unwrap();
        let server = Arc::new(
            IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
                .await
                .unwrap(),
        );
        let client = Arc::new(
            IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
                .await
                .unwrap(),
        );
        let bound = BINDS_COMPLETED.load(Ordering::Relaxed);
        let server_instance = server.snapshot().instance;
        let client_instance = client.snapshot().instance;
        let ports = [
            server.endpoint.bound_sockets()[0],
            client.endpoint.bound_sockets()[0],
        ];
        // Repeat with newly authorized scopes on exactly the same two endpoints.
        // Payloads are transport-only fixtures, not application delivery claims.
        for round in 1..=2 {
            let (server_tx, server_rx) = oneshot::channel();
            let (client_tx, client_rx) = oneshot::channel();
            let nested_server = server.clone();
            let server_task = server.with_operation(control(), move |scope| {
                Box::pin(async move {
                    server_tx.send(scope.address()?).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut control_stream = scope.accept(peer.endpoint_key).await?;
                    let control_binding = control_stream.binding_material()?;
                    ensure!(
                        control_stream.read_frame().await? == b"control",
                        "control fixture"
                    );
                    control_stream.write_frame(b"control ready").await?;
                    let nested_state = nested_server.clone();
                    let data_binding = nested_server
                        .with_operation(control(), move |data_scope| {
                            Box::pin(async move {
                                ensure!(
                                    nested_state.snapshot().active_operations == 2,
                                    "nested admission"
                                );
                                let mut data = data_scope.accept(peer.endpoint_key).await?;
                                let binding = data.binding_material()?;
                                ensure!(
                                    data_scope.connections.available_permits() == 2,
                                    "shared connection cap"
                                );
                                ensure!(data.read_frame().await? == b"data", "data fixture");
                                data.write_frame(b"data done").await?;
                                data.finish().await?;
                                drop(data);
                                Ok(binding)
                            })
                        })
                        .await?;
                    ensure!(
                        scope.connections.available_permits() == 3,
                        "data permit leaked"
                    );
                    ensure!(
                        control_stream.read_frame().await? == b"after data",
                        "control lost after data finish"
                    );
                    control_stream.write_frame(b"still alive").await?;
                    control_stream.finish().await?;
                    Ok((control_binding, data_binding))
                })
            });
            let nested_client = client.clone();
            let client_task = client.with_operation(control(), move |scope| {
                Box::pin(async move {
                    client_tx.send(scope.address()?).unwrap();
                    let peer = server_rx.await?;
                    let progress = std::sync::Mutex::new(Vec::new());
                    let mut control_stream = scope
                        .connect_observed(&peer, |event| {
                            progress.lock().unwrap().push(event);
                        })
                        .await?;
                    let dial = progress
                        .lock()
                        .unwrap()
                        .iter()
                        .copied()
                        .filter(|p| {
                            !matches!(
                                p,
                                IrohConnectProgressV1::RelayUnavailable
                                    | IrohConnectProgressV1::RelayConnected
                                    | IrohConnectProgressV1::RelayBackoff
                            )
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(
                        dial,
                        vec![
                            IrohConnectProgressV1::Started,
                            IrohConnectProgressV1::DialStarted,
                            IrohConnectProgressV1::AddressReady,
                            IrohConnectProgressV1::QuicReady,
                            IrohConnectProgressV1::StreamReady,
                        ]
                    );
                    let control_binding = control_stream.binding_material()?;
                    control_stream.write_frame(b"control").await?;
                    ensure!(
                        control_stream.read_frame().await? == b"control ready",
                        "control response"
                    );
                    let data_binding = nested_client
                        .with_operation(control(), move |data_scope| {
                            Box::pin(async move {
                                let mut data = data_scope.connect(&peer).await?;
                                let binding = data.binding_material()?;
                                data.write_frame(b"data").await?;
                                ensure!(data.read_frame().await? == b"data done", "data response");
                                data.finish().await?;
                                drop(data);
                                Ok(binding)
                            })
                        })
                        .await?;
                    control_stream.write_frame(b"after data").await?;
                    ensure!(
                        control_stream.read_frame().await? == b"still alive",
                        "control closed by nested scope"
                    );
                    control_stream.finish().await?;
                    Ok((control_binding, data_binding))
                })
            });
            let (a, b) = tokio::join!(server_task, client_task);
            let (a, b) = (a.unwrap(), b.unwrap());
            assert_eq!(a, b, "both ends must derive the real connection binding");
            assert_eq!(a.0 .0, a.1 .0, "same initiator endpoint");
            assert_eq!(a.0 .1, a.1 .1, "same responder endpoint");
            assert_ne!(a.0 .2, a.1 .2, "data must use an independent TLS exporter");
            for owner in [&server, &client] {
                assert_eq!(owner.snapshot().active_operations, 0);
                assert_eq!(owner.snapshot().operations_started, round * 2);
                assert_eq!(owner.snapshot().binds_completed, bound);
                assert!(!owner.snapshot().closed);
            }
            assert_eq!(server.snapshot().instance, server_instance);
            assert_eq!(client.snapshot().instance, client_instance);
            assert_eq!(server.endpoint.bound_sockets()[0], ports[0]);
            assert_eq!(client.endpoint.bound_sockets()[0], ports[1]);
        }
        let (a, b) = tokio::join!(server.close(), client.close());
        a.unwrap();
        b.unwrap();
        for (owner, port) in [(&server, ports[0]), (&client, ports[1])] {
            assert!(owner.snapshot().closed);
            assert!(
                std::net::UdpSocket::bind(port).is_ok(),
                "owner close returned before UDP release"
            );
            assert!(owner
                .with_operation(control(), |_| Box::pin(async { Ok(()) }))
                .await
                .is_err());
        }
        assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 4);
    }

    #[tokio::test]
    async fn persistent_endpoint_deadline_cancels_real_dial_without_reviving_old_control() {
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = IrohAddressV1 {
            endpoint_key: *iroh::SecretKey::generate().public().as_bytes(),
            direct: vec![sink.local_addr().unwrap()],
            relays: vec![],
        };
        let old =
            IrohControlV1::new(Instant::now() + Duration::from_millis(400), || Ok(())).unwrap();
        let dial = owner.with_operation(old.clone(), move |scope| {
            Box::pin(async move {
                let _stream = scope.connect(&peer).await?;
                Ok(())
            })
        });
        let traffic = async {
            let mut bytes = [0; 2048];
            assert!(
                tokio::time::timeout(Duration::from_millis(300), sink.recv(&mut bytes))
                    .await
                    .unwrap()
                    .unwrap()
                    > 0
            );
        };
        let (result, ()) = tokio::join!(dial, traffic);
        assert!(result.unwrap_err().to_string().contains("scope expired"));
        assert_eq!(owner.snapshot().active_operations, 0);
        assert_eq!(
            owner.connections.available_permits(),
            IROH_MAX_CONNECTIONS_V1
        );
        assert!(!owner.snapshot().closing);
        let old_result: Result<()> = owner
            .with_operation(old, |_| {
                Box::pin(async { panic!("expired control entered") })
            })
            .await;
        assert!(old_result.is_err());
        assert_eq!(owner.snapshot().operations_started, 1);
        owner
            .with_operation(control(), |scope| {
                Box::pin(async move {
                    scope.address()?;
                    Ok(())
                })
            })
            .await
            .unwrap();
        assert_eq!(owner.snapshot().operations_started, 2);
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn persistent_endpoint_shares_accept_consumer_across_operations() {
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = Arc::new(
            IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
                .await
                .unwrap(),
        );
        let nested = owner.clone();
        owner
            .with_operation(control(), move |scope| {
                Box::pin(async move {
                    let mut first = Box::pin(scope.accept_inbound());
                    assert!(futures_util::poll!(first.as_mut()).is_pending());
                    let result = nested
                        .with_operation(control(), |scope| {
                            Box::pin(async move {
                                let _stream = scope.accept_inbound().await?;
                                Ok(())
                            })
                        })
                        .await;
                    ensure!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("accept already pending"),
                        "scopes did not share accept lock"
                    );
                    drop(first);
                    let mut next = Box::pin(scope.accept_inbound());
                    ensure!(
                        futures_util::poll!(next.as_mut()).is_pending(),
                        "cancelled accept retained lock"
                    );
                    drop(next);
                    Ok(())
                })
            })
            .await
            .unwrap();
        assert_eq!(owner.snapshot().active_operations, 0);
        assert_eq!(
            owner.connections.available_permits(),
            IROH_MAX_CONNECTIONS_V1
        );
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn continuous_dial_timeout_is_transport_failure_not_owner_expiry() {
        let _permit = SERIAL.acquire().await.unwrap();
        let sink = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = IrohAddressV1 {
            endpoint_key: *iroh::SecretKey::generate().public().as_bytes(),
            direct: vec![sink.local_addr().unwrap()],
            relays: vec![],
        };
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(35),
            owner.with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    Box::pin(async move {
                        let _stream = scope.connect(&peer).await?;
                        Ok(())
                    })
                },
            ),
        )
        .await
        .unwrap();
        let error = result.unwrap_err();
        assert!(error.is::<IrohConnectUnavailableV1>());
        assert!(!is_iroh_scope_deadline_v1(&error));
        assert_eq!(owner.snapshot().active_operations, 0);
        assert_eq!(
            owner.connections.available_permits(),
            IROH_MAX_CONNECTIONS_V1
        );
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn continuous_owner_close_interrupts_wait_and_releases_socket() {
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let port = owner.endpoint.bound_sockets()[0];
        let (ready, started) = oneshot::channel();
        let running = owner.with_continuous_service_v4(
            || Ok(()),
            move |scope| {
                Box::pin(async move {
                    ready.send(()).unwrap();
                    let _stream = scope.accept_inbound().await?;
                    Ok(())
                })
            },
        );
        let closing = async {
            started.await.unwrap();
            owner.close().await
        };
        let (running, closing) = tokio::join!(running, closing);
        assert!(running.is_err());
        closing.unwrap();
        assert!(owner.snapshot().closed);
        assert_eq!(owner.snapshot().active_operations, 0);
        assert!(std::net::UdpSocket::bind(port).is_ok());
    }

    #[tokio::test]
    async fn persistent_endpoint_close_interrupts_active_scope_before_os_barrier() {
        let _permit = SERIAL.acquire().await.unwrap();
        let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
            .await
            .unwrap();
        let port = owner.endpoint.bound_sockets()[0];
        let dropped = Arc::new(AtomicBool::new(false));
        struct DropMarker(Arc<AtomicBool>);
        impl Drop for DropMarker {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let marker = DropMarker(dropped.clone());
        let (ready, started) = oneshot::channel();
        let operation = owner.with_operation(control(), move |scope| {
            Box::pin(async move {
                let _marker = marker;
                ready.send(()).unwrap();
                let _stream = scope.accept_inbound().await?;
                Ok(())
            })
        });
        let close = async {
            started.await.unwrap();
            owner.close().await
        };
        let (operation, close) = tokio::join!(operation, close);
        assert!(operation.is_err());
        close.unwrap();
        assert!(dropped.load(Ordering::Acquire));
        assert_eq!(owner.snapshot().active_operations, 0);
        assert!(owner.snapshot().closed);
        assert!(std::net::UdpSocket::bind(port).is_ok());
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn persistent_endpoint_owner_revocation_is_terminal_and_config_is_exact() {
        let _permit = SERIAL.acquire().await.unwrap();
        let binds = BINDS_COMPLETED.load(Ordering::Relaxed);
        assert!(
            IrohEndpointOwnerV1::bind(local_config(), || bail!("privacy required"))
                .await
                .is_err()
        );
        assert_eq!(BINDS_COMPLETED.load(Ordering::Relaxed), binds);
        let revoked = Arc::new(AtomicBool::new(false));
        let check_revoked = revoked.clone();
        let owner = IrohEndpointOwnerV1::bind(local_config(), move || {
            ensure!(!check_revoked.load(Ordering::Acquire), "owner revoked");
            Ok(())
        })
        .await
        .unwrap();
        assert!(owner.matches_config(&local_config()));
        let mut wrong = local_config();
        wrong.nameserver = "127.0.0.2".parse().unwrap();
        assert!(!owner.matches_config(&wrong));
        let wrong = local_config()
            .with_secondary_nameserver("127.0.0.2".parse().unwrap())
            .unwrap();
        assert!(!owner.matches_config(&wrong));
        let https = HttpsNameserverV1 {
            address: "192.0.2.5".parse().unwrap(),
            server_name: "dns.example".into(),
        };
        let different_dns_policy = local_config()
            .with_https_nameservers(std::slice::from_ref(&https))
            .unwrap();
        assert!(!owner.matches_config(&different_dns_policy));
        let invalid = HttpsNameserverV1 {
            server_name: "https://dns.example/".into(),
            ..https.clone()
        };
        assert!(local_config().with_https_nameservers(&[invalid]).is_err());
        assert!(local_config()
            .with_https_nameservers(&[https.clone(), https])
            .is_err());
        assert!(local_config()
            .with_secondary_nameserver("::ffff:127.0.0.1".parse().unwrap())
            .is_err());
        let mut wrong = local_config();
        wrong.bind_address = None;
        assert!(!owner.matches_config(&wrong));
        let mut wrong = local_config();
        wrong.relays.push("https://127.0.0.1/".parse().unwrap());
        assert!(!owner.matches_config(&wrong));
        let mut wrong = local_config();
        wrong.relay_only = true;
        assert!(!owner.matches_config(&wrong));
        let wrong = local_config()
            .with_owned_service_identity(zeroize::Zeroizing::new([17; 32]))
            .unwrap();
        assert!(!owner.matches_config(&wrong));
        revoked.store(true, Ordering::Release);
        assert!(owner
            .with_operation::<(), _>(control(), |_| Box::pin(async {
                panic!("revoked owner entered")
            }))
            .await
            .is_err());
        revoked.store(false, Ordering::Release);
        assert!(owner
            .with_operation::<(), _>(control(), |_| Box::pin(async {
                panic!("revived owner entered")
            }))
            .await
            .is_err());
        assert!(owner.snapshot().closing);
        assert_eq!(owner.snapshot().operations_started, 0);
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn persistent_endpoint_revocation_at_bind_completion_releases_the_actual_socket() {
        let _permit = SERIAL.acquire().await.unwrap();
        let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap();
        drop(probe);
        let before = BINDS_COMPLETED.load(Ordering::Relaxed);
        let result =
            IrohEndpointOwnerV1::bind(local_config().with_bind_address(port).unwrap(), move || {
                ensure!(
                    BINDS_COMPLETED.load(Ordering::Relaxed) == before,
                    "owner revoked during bind"
                );
                Ok(())
            })
            .await;
        assert!(result
            .err()
            .unwrap()
            .to_string()
            .contains("revoked during bind"));
        assert_eq!(BINDS_COMPLETED.load(Ordering::Relaxed), before + 1);
        assert!(
            std::net::UdpSocket::bind(port).is_ok(),
            "revoked bind returned before socket cleanup"
        );
        assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 4);
    }

    #[test]
    fn persistent_endpoint_rejects_a_different_runtime_without_closing_the_owner() {
        let first = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let second = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _permit = first.block_on(SERIAL.acquire()).unwrap();
        let owner = first
            .block_on(IrohEndpointOwnerV1::bind(local_config(), || Ok(())))
            .unwrap();
        let error = second
            .block_on(owner.with_operation::<(), _>(control(), |_| {
                Box::pin(async { panic!("wrong runtime entered") })
            }))
            .unwrap_err();
        assert!(error.to_string().contains("runtime changed"));
        assert!(second
            .block_on(owner.network_change(control()))
            .unwrap_err()
            .to_string()
            .contains("runtime changed"));
        assert!(second
            .block_on(owner.close())
            .unwrap_err()
            .to_string()
            .contains("runtime changed"));
        assert!(!owner.snapshot().closing);
        first.block_on(owner.close()).unwrap();
    }

    #[test]
    fn persistent_endpoint_cancelled_close_does_not_claim_barrier_or_release_admission() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let _permit = SERIAL.acquire().await.unwrap();
            let owner = IrohEndpointOwnerV1::bind(local_config(), || Ok(()))
                .await
                .unwrap();
            let port = owner.endpoint.bound_sockets()[0];
            let (release, held) = std::sync::mpsc::channel::<()>();
            let (ready, started) = oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = ready.send(());
                let _ = held.recv();
            });
            started.await.unwrap();
            let mut close = Box::pin(owner.close());
            assert!(tokio::time::timeout(Duration::from_millis(150), &mut close)
                .await
                .is_err());
            assert!(!owner.snapshot().closed);
            assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 3);
            drop(close);
            assert!(
                owner.close().await.is_err(),
                "cancelled close became a completion proof"
            );
            assert!(!owner.snapshot().closed);
            assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 3);
            release.send(()).unwrap();
            blocker.await.unwrap();
            let end = Instant::now() + Duration::from_secs(1);
            while std::net::UdpSocket::bind(port).is_err() {
                assert!(
                    Instant::now() < end,
                    "cancelled owner retained socket after worker resumed"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            drop(owner);
            assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 4);
        });
    }

    #[tokio::test]
    #[ignore = "requires a free loopback TCP port 443"]
    async fn relay_failure_observer_reports_tls_close_without_server_text() {
        use tokio::io::AsyncReadExt;
        let _permit = SERIAL.acquire().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:443").await.unwrap();
        let url = "https://127.0.0.1/".to_owned();
        let config = IrohConfigV1::new(&[url.clone()], "127.0.0.1".parse().unwrap())
            .unwrap()
            .with_relay_only()
            .unwrap();
        with_iroh_scope_v1(config, control(), move |scope| {
            Box::pin(async move {
                let peer = IrohAddressV1 {
                    endpoint_key: *iroh::SecretKey::generate().public().as_bytes(),
                    direct: vec![],
                    relays: vec![url],
                };
                let (tx, mut rx) = tokio::sync::mpsc::channel(1);
                let exercise = async {
                    // The endpoint can probe before it elects a home relay.
                    loop {
                        tokio::select! {
                            socket = listener.accept() => {
                                let (mut socket, _) = socket?;
                                assert_eq!(socket.read_u8().await?, 22);
                            }
                            stage = rx.recv() => {
                                assert!(matches!(stage, Some("tls-eof" | "tls-reset" | "tls-closed")), "{stage:?}");
                                return Ok::<_, anyhow::Error>(());
                            }
                        }
                    }
                };
                let dial = scope.observe_relay_failures(scope.connect(&peer), |stage| {
                    let _ = tx.try_send(stage);
                });
                tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::select! {
                        result = exercise => result,
                        _ = dial => panic!("unexpected completion before TLS failure"),
                    }
                }).await??;
                Ok(())
            })
        }).await.unwrap();
    }

    fn local_relay_only_config() -> IrohConfigV1 {
        // A literal loopback URL: these tests require neither a relay server nor
        // public DNS. They test fail-closed routing, not successful relay IO.
        IrohConfigV1::new(
            &["https://127.0.0.1/".to_owned()],
            "127.0.0.1".parse().unwrap(),
        )
        .unwrap()
        .with_relay_only()
        .unwrap()
    }

    #[test]
    fn relay_only_requires_relays_and_rejects_ip_binding_in_both_orders() {
        let dns = "127.0.0.1".parse().unwrap();
        let bind = "127.0.0.1:0".parse().unwrap();
        assert!(!IrohConfigV1::new(&[], dns).unwrap().relay_only);
        assert!(IrohConfigV1::new(&[], dns)
            .unwrap()
            .with_relay_only()
            .is_err());
        assert!(IrohConfigV1::new(&["https://127.0.0.1/".to_owned()], dns)
            .unwrap()
            .with_bind_address(bind)
            .unwrap()
            .with_relay_only()
            .is_err());
        assert!(local_relay_only_config().with_bind_address(bind).is_err());
        assert!(local_relay_only_config().with_relay_only().is_ok());
    }

    #[tokio::test]
    async fn relay_only_has_no_bound_ip_socket_and_filters_direct_candidates_before_dial() {
        let _permit = SERIAL.acquire().await.unwrap();
        with_iroh_scope_v1(local_relay_only_config(), control(), |scope| {
            Box::pin(async move {
                // Inspect the actual endpoint, not just the exported address:
                // hiding addresses would not disable direct transports.
                assert!(scope.endpoint.bound_sockets().is_empty());
                assert!(scope.endpoint.addr().ip_addrs().next().is_none());
                assert!(scope.address()?.direct.is_empty());
                let mut peer = IrohAddressV1 {
                    endpoint_key: *iroh::SecretKey::generate().public().as_bytes(),
                    direct: vec!["127.0.0.1:9".parse().unwrap()],
                    relays: vec![],
                };
                let error =
                    match tokio::time::timeout(Duration::from_millis(200), scope.connect(&peer))
                        .await
                        .expect("direct-only input must fail before network IO")
                    {
                        Ok(_) => panic!("relay-only scope accepted a direct-only peer"),
                        Err(error) => error,
                    };
                assert!(error.to_string().contains("approved relay candidate"));
                assert_eq!(
                    scope.connections.available_permits(),
                    IROH_MAX_CONNECTIONS_V1
                );
                peer.relays.push("https://127.0.0.1/".to_owned());
                let filtered = scope.peer_address(&peer)?;
                assert!(filtered.ip_addrs().next().is_none());
                assert_eq!(filtered.relay_urls().count(), 1);
                peer.relays.push("https://127.0.0.2/".to_owned());
                assert!(scope
                    .peer_address(&peer)
                    .unwrap_err()
                    .to_string()
                    .contains("not locally approved"));
                Ok(())
            })
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn listener_requires_owned_identity_and_keeps_client_scope_bound() {
        assert!(IrohControlV1::new(Instant::now() + Duration::from_secs(121), || Ok(())).is_err());
        let result: Result<()> = with_iroh_listener_v1(
            local_config(),
            Instant::now() + Duration::from_secs(130),
            || Ok(()),
            |_| Box::pin(async { panic!("unowned listener bound") }),
        )
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("protected service identity"));
        let result = with_iroh_listener_v1(
            local_config()
                .with_owned_service_identity(zeroize::Zeroizing::new([17; 32]))
                .unwrap(),
            Instant::now() + Duration::from_secs(86401),
            || Ok(()),
            |_| Box::pin(async { Ok(()) }),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("permission bound"));
    }

    #[tokio::test]
    async fn listener_cannot_dial_or_extend_an_admitted_stream() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (tx, rx) = oneshot::channel();
        let server = with_iroh_listener_v1(
            local_config()
                .with_owned_service_identity(zeroize::Zeroizing::new([17; 32]))
                .unwrap(),
            Instant::now() + Duration::from_secs(130),
            || Ok(()),
            move |scope| {
                Box::pin(async move {
                    let address = scope.address()?;
                    ensure!(scope.connect(&address).await.is_err(), "listener dialed");
                    tx.send(address).unwrap();
                    let mut stream = scope.accept_inbound().await?;
                    ensure!(stream.read_frame().await? == b"hello", "payload");
                    let started = Instant::now();
                    let elapsed = stream.read_frame().await.unwrap_err();
                    ensure!(
                        elapsed.is::<IrohFrameDeadlineV1>(),
                        "owned frame timeout lost its type: {elapsed:#}"
                    );
                    ensure!(
                        crate::discovery_control::is_service_deadline_failure(&elapsed),
                        "own timer not recognized"
                    );
                    ensure!(
                        !crate::carrier_stream::is_carrier_io_failure(&elapsed),
                        "local budget became remote IO"
                    );
                    use crate::bound_session::BoundSessionError;
                    ensure!(
                        crate::discovery_control::is_service_deadline_failure(
                            &BoundSessionError::Transport(IrohFrameDeadlineV1(()).into()).into()
                        ),
                        "transport timer lost classification"
                    );
                    ensure!(
                        !crate::discovery_control::is_service_deadline_failure(
                            &BoundSessionError::Local(IrohFrameDeadlineV1(()).into()).into()
                        ),
                        "local authority rejection became a retry"
                    );
                    ensure!(
                        !crate::discovery_control::is_service_deadline_failure(&anyhow::anyhow!(
                            "carrier frame operation reached its original deadline"
                        )),
                        "text spoofed owned timer"
                    );
                    ensure!(
                        !crate::discovery_control::is_service_deadline_failure(
                            &BoundSessionError::Authentication(elapsed).into()
                        ),
                        "authentication rejection became a retry"
                    );
                    ensure!(
                        started.elapsed() < Duration::from_secs(4),
                        "unbounded listener read"
                    );
                    ensure!(
                        stream.write_frame(b"late").await.is_err(),
                        "listener revived old stream"
                    );
                    // A new connection has a NEW short budget, same endpoint.
                    drop(stream);
                    let mut stream = scope.accept_inbound().await?;
                    ensure!(stream.read_frame().await? == b"next", "new request");
                    stream.write_frame(b"ok").await?;
                    stream.finish().await
                })
            },
        );
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let peer = rx.await?;
                let mut stream = scope.connect(&peer).await?;
                stream.write_frame(b"hello").await?;
                ensure!(stream.read_frame().await.is_err(), "late response accepted");
                drop(stream);
                let mut stream = scope.connect(&peer).await?;
                stream.write_frame(b"next").await?;
                ensure!(stream.read_frame().await? == b"ok", "fresh response");
                stream.finish().await
            })
        });
        let (a, b) = tokio::join!(server, client);
        a.unwrap();
        b.unwrap();
    }

    #[tokio::test]
    async fn relay_only_online_wait_is_revoked_and_releases_its_endpoint_admission() {
        let _permit = SERIAL.acquire().await.unwrap();
        // Keep the original public online() cancellation regression, and also
        // verify the listener's candidate/handshake wait under the same owner.
        for wait_for_address in [false, true] {
            let revoked = Arc::new(AtomicBool::new(false));
            let check_revoked = revoked.clone();
            let gate = IrohControlV1::new(Instant::now() + Duration::from_secs(5), move || {
                ensure!(
                    !check_revoked.load(Ordering::Acquire),
                    "relay scope revoked"
                );
                Ok(())
            })
            .unwrap();
            let dropped = Arc::new(AtomicBool::new(false));
            struct DropMarker(Arc<AtomicBool>);
            impl Drop for DropMarker {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let marker = DropMarker(dropped.clone());
            let (ready, started) = oneshot::channel();
            let operation = with_iroh_scope_v1(local_relay_only_config(), gate, move |scope| {
                Box::pin(async move {
                    let _marker = marker;
                    assert!(scope.endpoint.bound_sockets().is_empty());
                    ready.send(()).unwrap();
                    if wait_for_address {
                        scope.available_address(false).await.map(|_| ())
                    } else {
                        scope.online().await
                    }
                })
            });
            let trigger = async {
                started.await.unwrap();
                // Give the real online future a poll; no server is required on the
                // loopback relay. Revocation must interrupt the entire owner.
                tokio::task::yield_now().await;
                revoked.store(true, Ordering::Release);
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(operation, trigger)
            })
            .await
            .expect("relay-only online wait ignored revocation");
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("relay scope revoked"));
            assert!(dropped.load(Ordering::Acquire));
            assert_eq!(ENDPOINT_LIMIT.get().unwrap().available_permits(), 4);
        }
    }

    #[test]
    fn unapproved_relay_syntax_is_rejected() {
        for url in [
            "http://example.org/",
            "https://user@example.org/",
            "https://example.org/?token=x",
            "https://example.org:8443/",
            "https://example.org/old-wss-path",
        ] {
            assert!(IrohConfigV1::new(&[url.to_owned()], "127.0.0.1".parse().unwrap()).is_err());
        }
        assert!(IrohControlV1::new(Instant::now() + Duration::from_secs(121), || Ok(())).is_err());
    }

    #[tokio::test]
    async fn denied_scope_never_enters_network_operation() {
        let _permit = SERIAL.acquire().await.unwrap();
        let entered = Arc::new(AtomicBool::new(false));
        let operation_entered = entered.clone();
        let control = IrohControlV1::new(Instant::now() + Duration::from_secs(1), || {
            bail!("privacy required")
        })
        .unwrap();
        let result = with_iroh_scope_v1(local_config(), control, move |_scope| {
            Box::pin(async move {
                operation_entered.store(true, Ordering::Release);
                Ok(())
            })
        })
        .await;
        assert!(result.unwrap_err().to_string().contains("privacy required"));
        assert!(!entered.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn cancelled_endpoint_close_releases_socket_before_runtime_exit() {
        let _permit = SERIAL.acquire().await.unwrap();
        let bind = || async {
            Endpoint::builder(presets::Minimal)
                .alpns(vec![IROH_ALPN_V1.to_vec()])
                .clear_address_lookup()
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
                .unwrap()
                .bind()
                .await
                .unwrap()
        };
        let client = bind().await;
        let server = bind().await;
        let port = client.bound_sockets()[0];
        let accepted = async { server.accept().await.unwrap().await.unwrap() };
        let (connection, incoming) =
            tokio::join!(client.connect(server.addr(), IROH_ALPN_V1), accepted);
        let connection = connection.unwrap();
        let mut close = Box::pin(client.close());
        assert!(futures_util::poll!(close.as_mut()).is_pending());
        // The close has started, but its owner is cancelled while QUIC drains.
        drop(close);
        assert!(client.is_closed(), "cancelled close left a live endpoint");
        drop(connection);
        drop(client);
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if std::net::UdpSocket::bind(port).is_ok() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "cancelled close retained UDP socket"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(incoming);
        server.close().await;
    }

    #[tokio::test]
    async fn bounded_drain_joins_local_drivers_without_waiting_for_unreachable_peer() {
        let _permit = SERIAL.acquire().await.unwrap();
        let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint::builder(presets::Minimal)
            .alpns(vec![IROH_ALPN_V1.to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
            .unwrap()
            .transport_config(
                QuicTransportConfig::builder()
                    .initial_rtt(Duration::from_secs(3))
                    .build(),
            )
            .bind()
            .await
            .unwrap();
        let port = endpoint.bound_sockets()[0];
        let peer = EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public())
            .with_addrs([TransportAddr::Ip(sink.local_addr().unwrap())]);
        let mut connecting = Box::pin(endpoint.connect(peer, IROH_ALPN_V1));
        let mut packet = [0u8; 2048];
        tokio::select! {
            _ = &mut connecting => panic!("blackhole unexpectedly connected"),
            packet = tokio::time::timeout(Duration::from_secs(2), sink.recv(&mut packet)) => {
                assert!(packet.unwrap().unwrap() > 0);
            }
        }
        // Actual unacknowledged QUIC traffic, no mock close future. The remote
        // drain exceeds this budget; local drivers must nevertheless be joined.
        let started = Instant::now();
        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            endpoint.close_with_drain_timeout(Duration::from_millis(100)),
        )
        .await
        .unwrap();
        assert_eq!(drained, Some(false));
        assert!(endpoint.is_closed());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            std::net::UdpSocket::bind(port).is_ok(),
            "completed close retained UDP socket while endpoint handles remain"
        );
        drop(connecting);
        drop(endpoint);
    }

    #[test]
    fn completed_close_waits_for_operating_system_socket_release() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let _permit = SERIAL.acquire().await.unwrap();
            let endpoint = Endpoint::builder(presets::Minimal)
                .alpns(vec![IROH_ALPN_V1.to_vec()])
                .clear_address_lookup()
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
                .unwrap()
                .bind()
                .await
                .unwrap();
            let port = endpoint.bound_sockets()[0];

            // netwatch closes the OS socket on Tokio's blocking pool. Hold its
            // sole worker to distinguish a joined close from a detached Drop.
            // Dropping the sender also releases the worker on assertion panic.
            let (release, held) = std::sync::mpsc::channel::<()>();
            let (ready, started) = oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = ready.send(());
                let _ = held.recv();
            });
            started.await.unwrap();
            let mut close = Box::pin(endpoint.close_with_drain_timeout(Duration::from_millis(100)));
            assert!(
                tokio::time::timeout(Duration::from_millis(250), &mut close)
                    .await
                    .is_err(),
                "close reported local completion before its OS close could run"
            );
            assert!(std::net::UdpSocket::bind(port).is_err());
            drop(release);
            blocker.await.unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), close)
                    .await
                    .unwrap(),
                Some(true)
            );
            assert!(endpoint.is_closed());
            // No Drop, sleep or bind retry may be needed after Some(...).
            assert!(std::net::UdpSocket::bind(port).is_ok());
        });
    }

    #[tokio::test]
    async fn draining_endpoint_refuses_new_handshake_before_any_offer() {
        let _permit = SERIAL.acquire().await.unwrap();
        let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint::builder(presets::Minimal)
            .alpns(vec![IROH_ALPN_V1.to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0".parse::<SocketAddr>().unwrap())
            .unwrap()
            .transport_config(
                QuicTransportConfig::builder()
                    .initial_rtt(Duration::from_secs(3))
                    .build(),
            )
            .bind()
            .await
            .unwrap();
        let address = endpoint.addr();
        let peer = EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public())
            .with_addrs([TransportAddr::Ip(sink.local_addr().unwrap())]);
        let mut pending = Box::pin(endpoint.connect(peer, IROH_ALPN_V1));
        let mut packet = [0u8; 2048];
        tokio::select! {
            _ = &mut pending => panic!("blackhole unexpectedly connected"),
            result = tokio::time::timeout(Duration::from_secs(2), sink.recv(&mut packet)) => {
                assert!(result.unwrap().unwrap() > 0);
            }
        }
        // Hold a real unacknowledged QUIC connection in drain. A new connection
        // to this same approved identity reaches noq's closed-endpoint refusal,
        // before TLS/ALPN or any NOVOVM offer exchange can complete.
        let mut closing = Box::pin(endpoint.close_with_drain_timeout(Duration::from_secs(2)));
        assert!(futures_util::poll!(closing.as_mut()).is_pending());
        let probe = async {
            with_iroh_scope_v1(local_config(), control(), move |scope| {
                Box::pin(async move {
                    let peer = IrohAddressV1 {
                        endpoint_key: *address.id.as_bytes(),
                        direct: address.ip_addrs().copied().collect(),
                        relays: vec![],
                    };
                    let error = match scope.connect(&peer).await {
                        Ok(_) => panic!("closing endpoint accepted a new connection"),
                        Err(error) => error,
                    };
                    assert_eq!(
                        iroh_protocol_diagnostic_v1(&error),
                        Some(IrohProtocolDiagnosticV1 { origin: 3, code: 2 })
                    );
                    assert!(!error.is::<IrohConnectUnavailableV1>());
                    assert!(error.is::<IrohConnectRefusedV1>());
                    let wrapped: anyhow::Error =
                        crate::bound_session::BoundSessionError::Authentication(error).into();
                    assert!(!wrapped.is::<IrohConnectRefusedV1>());
                    Ok(())
                })
            })
            .await
            .unwrap();
        };
        let (closed, ()) = tokio::join!(closing, probe);
        assert_eq!(closed, Some(false));
    }

    #[tokio::test]
    async fn revoke_pending_operation_releases_its_udp_port() {
        let _permit = SERIAL.acquire().await.unwrap();
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let cancelled = Arc::new(AtomicBool::new(false));
        let probe_cancel = cancelled.clone();
        let gate = IrohControlV1::new(Instant::now() + Duration::from_secs(5), move || {
            ensure!(!probe_cancel.load(Ordering::Acquire), "scope revoked");
            Ok(())
        })
        .unwrap();
        let (ready, started) = oneshot::channel();
        let operation = with_iroh_scope_v1(
            local_config().with_bind_address(address).unwrap(),
            gate,
            move |_scope| {
                Box::pin(async move {
                    ready.send(()).unwrap();
                    std::future::pending::<Result<()>>().await
                })
            },
        );
        let trigger = async {
            started.await.unwrap();
            assert!(std::net::UdpSocket::bind(address).is_err());
            cancelled.store(true, Ordering::Release);
        };
        let (result, ()) = tokio::join!(operation, trigger);
        assert!(result.unwrap_err().to_string().contains("scope revoked"));
        let release_deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if std::net::UdpSocket::bind(address).is_ok() {
                break;
            }
            assert!(
                Instant::now() < release_deadline,
                "UDP socket retained after abort"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn reliable_frames_and_tls_binding_match_on_real_quic() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                let binding = stream.binding_material()?;
                for i in 0..8u8 {
                    let frame = stream.read_frame().await?;
                    ensure!(frame == vec![i; 13000], "large reliable frame differs");
                    stream.write_frame(&frame).await?;
                }
                let path = stream.selected_path()?;
                stream.finish().await?;
                Ok((binding, path))
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                let observer = stream.path_observer();
                let binding = stream.binding_material()?;
                for i in 0..8u8 {
                    let frame = vec![i; 13000];
                    stream.write_frame(&frame).await?;
                    ensure!(stream.read_frame().await? == frame, "reliable echo differs");
                }
                let path = stream.selected_path()?;
                assert_eq!(observer.selected_kind(), Some("iroh-direct"));
                let Some(IrohSelectedPathV1::Direct {
                    local_ip,
                    remote_address,
                }) = observer.selected()
                else {
                    bail!("missing selected direct path");
                };
                ensure!(
                    local_ip.is_none_or(|ip| ip.is_loopback()) && remote_address.ip().is_loopback(),
                    "selected path does not describe the real loopback link"
                );
                let (observed_path, rtt) = stream.selected_rtt().context("selected RTT missing")?;
                ensure!(
                    observed_path == path && !rtt.is_zero(),
                    "invalid selected RTT"
                );
                stream.finish().await?;
                Ok((binding, path))
            })
        });
        let (a, b) = tokio::join!(server, client);
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a, b);
        assert_eq!(a.1, "direct");
        assert_ne!(a.0 .0, a.0 .1);
    }

    #[tokio::test]
    async fn inbound_unknown_endpoint_has_the_same_tls_binding_without_a_client_bootstrap() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (address_tx, address_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                address_tx.send(scope.address()?).unwrap();
                // No client endpoint key or address is supplied to the listener.
                let mut stream = scope.accept_inbound().await?;
                let remote = stream.remote_endpoint_key()?;
                ensure!(
                    stream
                        .admit_service_window(Instant::now() + Duration::from_secs(60))
                        .is_err(),
                    "finite inbound scope gained service authority"
                );
                ensure!(
                    stream.admit_continuous_service_v4().is_err(),
                    "finite inbound gained continuous authority"
                );
                ensure!(
                    stream.multiplex_v1().is_err(),
                    "finite inbound gained multiplex"
                );
                ensure!(
                    stream.begin_service_request_v4().is_err(),
                    "finite IO deadline reset"
                );
                ensure!(
                    stream.complete_service_request_v6().is_err(),
                    "finite scope gained idle authority"
                );
                ensure!(
                    stream.read_idle_service_frame_v6().await.is_err(),
                    "finite scope gained unbounded receive"
                );
                let binding = stream.binding_material()?;
                let _proof = stream.binding()?;
                // Transport-only test bytes; no application identity or access
                // is granted by these bytes or by accept_inbound().
                ensure!(
                    stream.read_frame().await? == b"transport probe",
                    "wrong probe"
                );
                stream.write_frame(b"transport reply").await?;
                stream.finish().await?;
                Ok((remote, binding))
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let own_endpoint = scope.address()?.endpoint_key;
                let mut stream = scope.connect(&address_rx.await?).await?;
                ensure!(
                    stream
                        .admit_service_window(Instant::now() + Duration::from_secs(60))
                        .is_err(),
                    "outbound scope gained service authority"
                );
                ensure!(
                    stream.admit_continuous_service_v4().is_err(),
                    "finite outbound gained continuous authority"
                );
                ensure!(
                    stream.multiplex_v1().is_err(),
                    "finite outbound gained multiplex"
                );
                ensure!(
                    stream.begin_service_request_v4().is_err(),
                    "finite IO deadline reset"
                );
                let binding = stream.binding_material()?;
                stream.write_frame(b"transport probe").await?;
                ensure!(
                    stream.read_frame().await? == b"transport reply",
                    "wrong reply"
                );
                stream.finish().await?;
                Ok((own_endpoint, binding))
            })
        });
        let (server, client) = tokio::join!(server, client);
        assert_eq!(server.unwrap(), client.unwrap());
    }

    #[tokio::test]
    async fn concurrent_known_and_unknown_accepts_fail_without_consuming_each_others_peers() {
        let _permit = SERIAL.acquire().await.unwrap();
        with_iroh_scope_v1(local_config(), control(), |scope| {
            Box::pin(async move {
                let expected = *iroh::SecretKey::generate().public().as_bytes();
                let mut first = Box::pin(scope.accept_inbound());
                // Poll the first consumer into its actual endpoint wait.
                tokio::select! {
                    biased;
                    _ = &mut first => bail!("unexpected incoming connection"),
                    _ = async {} => {},
                }
                let error = scope
                    .accept(expected)
                    .await
                    .err()
                    .context("second accept succeeded")?;
                ensure!(
                    error.to_string().contains("accept already pending"),
                    "wrong admission error"
                );
                drop(first);
                // Cancelling the first waiter must release the same guard used
                // by both APIs, with no reserved connection left behind.
                let mut next = Box::pin(scope.accept(expected));
                tokio::select! {
                    biased;
                    _ = &mut next => bail!("consumer remained blocked after cancellation"),
                    _ = async {} => {},
                }
                let error = scope
                    .accept_inbound()
                    .await
                    .err()
                    .context("third accept succeeded")?;
                ensure!(
                    error.to_string().contains("accept already pending"),
                    "wrong admission error"
                );
                drop(next);
                ensure!(
                    scope.accept_consumer.try_lock().is_ok(),
                    "consumer guard leaked"
                );
                ensure!(
                    scope.connections.available_permits() == IROH_MAX_CONNECTIONS_V1,
                    "connection permit leaked"
                );
                Ok(())
            })
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn known_endpoint_accept_still_closes_a_different_tls_peer() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (address_tx, address_rx) = oneshot::channel();
        let (rejected_tx, rejected_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                address_tx.send(scope.address()?).unwrap();
                let expected = *iroh::SecretKey::generate().public().as_bytes();
                let mut accepting = Box::pin(scope.accept(expected));
                tokio::select! {
                    _ = &mut accepting => bail!("wrong endpoint ended the known-peer wait"),
                    result = rejected_rx => result?,
                }
                drop(accepting);
                ensure!(
                    scope.connections.available_permits() == IROH_MAX_CONNECTIONS_V1,
                    "rejected peer retained a permit"
                );
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let reason = match scope.connect(&address_rx.await?).await {
                    Ok(stream) => stream.connection.closed().await.to_string(),
                    Err(error) => format!("{error:#}"),
                };
                ensure!(
                    reason.contains("unexpected endpoint"),
                    "peer was not rejected for its endpoint pin: {reason}"
                );
                rejected_tx.send(()).unwrap();
                Ok(())
            })
        });
        let (server, client) = tokio::join!(server, client);
        server.unwrap();
        client.unwrap();
    }

    #[tokio::test]
    async fn active_admission_bounds_inbound_and_outbound_and_releases_on_drop() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (address_tx, address_rx) = oneshot::channel();
        let (extra_address_tx, extra_address_rx) = oneshot::channel();
        let (client_address_tx, client_address_rx) = oneshot::channel();
        let (full_tx, full_rx) = oneshot::channel();
        let (finish_tx, finish_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let address = scope.address()?;
                address_tx.send(address.clone()).unwrap();
                extra_address_tx.send(address).unwrap();
                let client_address = client_address_rx.await?;
                let mut streams = Vec::new();
                for _ in 0..IROH_MAX_CONNECTIONS_V1 {
                    let mut stream = scope.accept_inbound().await?;
                    ensure!(
                        stream.read_frame().await? == b"hold",
                        "missing held connection"
                    );
                    streams.push(stream);
                }
                ensure!(
                    scope.connections.available_permits() == 0,
                    "active cap not reserved"
                );
                let error = scope
                    .connect(&client_address)
                    .await
                    .err()
                    .context("inbound sessions did not consume outbound capacity")?;
                ensure!(error.is::<IrohConnectionCapacityV1>());
                ensure!(
                    error.to_string().contains("connection limit"),
                    "inbound and outbound admission are not shared"
                );
                full_tx.send(()).unwrap();
                let error = scope
                    .accept_inbound()
                    .await
                    .err()
                    .context("excess inbound accepted")?;
                ensure!(
                    error.to_string().contains("connection limit"),
                    "wrong capacity error"
                );
                finish_tx.send(()).unwrap();
                for mut stream in streams {
                    stream.finish().await?;
                }
                ensure!(
                    scope.connections.available_permits() == IROH_MAX_CONNECTIONS_V1,
                    "inbound capacity retained after drop"
                );
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let address = address_rx.await?;
                client_address_tx.send(scope.address()?).unwrap();
                let mut streams = Vec::new();
                for _ in 0..IROH_MAX_CONNECTIONS_V1 {
                    let mut stream = scope.connect(&address).await?;
                    stream.write_frame(b"hold").await?;
                    streams.push(stream);
                }
                let error = scope
                    .connect(&address)
                    .await
                    .err()
                    .context("excess outbound started")?;
                ensure!(error.is::<IrohConnectionCapacityV1>());
                ensure!(
                    error.to_string().contains("connection limit"),
                    "wrong capacity error"
                );
                finish_rx.await?;
                for mut stream in streams {
                    stream.finish().await?;
                }
                ensure!(
                    scope.connections.available_permits() == IROH_MAX_CONNECTIONS_V1,
                    "outbound capacity retained after drop"
                );
                Ok(())
            })
        });
        let extra = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let address = extra_address_rx.await?;
                full_rx.await?;
                ensure!(
                    scope.connect(&address).await.is_err(),
                    "full server admitted an extra connection"
                );
                ensure!(
                    scope.connections.available_permits() == IROH_MAX_CONNECTIONS_V1,
                    "failed dial retained a permit"
                );
                Ok(())
            })
        });
        let (server, client, extra) = tokio::join!(server, client, extra);
        server.unwrap();
        client.unwrap();
        extra.unwrap();
    }

    #[tokio::test]
    async fn inbound_listener_allows_another_peer_while_first_stream_is_pending() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (address_tx, address_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let mut listener = scope.inbound_listener()?;
                address_tx.send(scope.address()?).unwrap();
                let stalled = listener.accept_setup().await?;
                assert!(scope.accept_inbound().await.is_err());
                let serve = async {
                    let mut stream = listener.accept_setup().await?.await?;
                    ensure!(stream.read_frame().await? == b"probe", "wrong probe");
                    stream.write_frame(b"reply").await?;
                    stream.finish().await?;
                    Ok::<_, anyhow::Error>(())
                };
                tokio::select! {
                    _ = stalled => bail!("first peer ended before the second finished"),
                    result = serve => result?,
                }
                assert_eq!(
                    scope.connections.available_permits(),
                    IROH_MAX_CONNECTIONS_V1
                );
                drop(listener);
                assert!(scope.accept_consumer.try_lock().is_ok());
                Ok(())
            })
        });
        let slow = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let addr = address_rx.await?;
                let peer = scope.peer_address(&addr)?;
                let conn = scope.endpoint.connect(peer, IROH_ALPN_V1).await?;
                ready_tx.send(addr).unwrap();
                conn.closed().await;
                Ok(())
            })
        });
        let fast = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                let mut stream = scope.connect(&ready_rx.await?).await?;
                stream.write_frame(b"probe").await?;
                ensure!(stream.read_frame().await? == b"reply", "wrong reply");
                stream.finish().await?;
                Ok(())
            })
        });
        let (result, first, second) = tokio::join!(server, slow, fast);
        result.unwrap();
        first.unwrap();
        second.unwrap();
    }

    #[tokio::test]
    async fn inbound_peer_that_never_opens_a_stream_is_closed_at_setup_deadline() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (address_tx, address_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                address_tx.send(scope.address()?).unwrap();
                let error = scope
                    .accept_inbound()
                    .await
                    .err()
                    .context("peer without stream was accepted")?;
                ensure!(
                    error.to_string().contains("incoming stream setup deadline"),
                    "wrong deadline error"
                );
                ensure!(
                    scope.connections.available_permits() == IROH_MAX_CONNECTIONS_V1,
                    "timed out setup retained a permit"
                );
                ensure!(
                    scope.accept_consumer.try_lock().is_ok(),
                    "timed out setup retained the consumer"
                );
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                // Deliberately bypass only the client stream-opening helper in
                // this local test: complete real TLS but open no QUIC stream.
                let peer = scope.peer_address(&address_rx.await?)?;
                let connection = scope.endpoint.connect(peer, IROH_ALPN_V1).await?;
                let reason = connection.closed().await.to_string();
                ensure!(
                    reason.contains("connection setup cancelled"),
                    "setup cancellation did not close TLS: {reason}"
                );
                Ok(())
            })
        });
        let (server, client) = tokio::join!(server, client);
        server.unwrap();
        client.unwrap();
    }

    #[tokio::test]
    async fn peer_cannot_supply_an_unapproved_relay() {
        let _permit = SERIAL.acquire().await.unwrap();
        with_iroh_scope_v1(local_config(), control(), |scope| {
            Box::pin(async move {
                let peer = IrohAddressV1 {
                    endpoint_key: *iroh::SecretKey::generate().public().as_bytes(),
                    direct: vec![],
                    relays: vec!["https://unapproved.example/".into()],
                };
                assert!(scope
                    .peer_address(&peer)
                    .unwrap_err()
                    .to_string()
                    .contains("not locally approved"));
                Ok(())
            })
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_partial_frame_prevents_stream_reuse() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                assert!(
                    tokio::time::timeout(Duration::from_millis(70), stream.read_frame())
                        .await
                        .is_err()
                );
                assert!(stream
                    .read_frame()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("stream failed"));
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                stream.send.write_all(&100u32.to_be_bytes()).await?;
                assert!(stream.read_frame().await.is_err());
                Ok(())
            })
        });
        let (a, b) = tokio::join!(server, client);
        a.unwrap();
        b.unwrap();
    }

    #[derive(Clone, Copy)]
    enum StreamFaultFixture {
        Disconnect,
        OversizedLength,
        TrailingData,
    }

    async fn real_stream_fault(fault: StreamFaultFixture) -> Result<anyhow::Error> {
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                ensure!(stream.read_frame().await? == b"ready", "fixture not ready");
                stream.write_frame(b"accepted").await?;
                let error = match fault {
                    StreamFaultFixture::TrailingData => stream.finish().await.unwrap_err(),
                    _ => stream.read_frame().await.unwrap_err(),
                };
                done_tx.send(()).unwrap();
                Ok(error)
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                stream.write_frame(b"ready").await?;
                ensure!(
                    stream.read_frame().await? == b"accepted",
                    "fixture not accepted"
                );
                match fault {
                    StreamFaultFixture::Disconnect => {
                        stream.connection.close(42u32.into(), b"fixture disconnect");
                    }
                    StreamFaultFixture::OversizedLength => {
                        // Bypass the local frame encoder to exercise a real
                        // malicious wire prefix before receiver allocation.
                        stream
                            .send
                            .write_all(&((IROH_MAX_FRAME_V1 + 1) as u32).to_be_bytes())
                            .await?;
                    }
                    StreamFaultFixture::TrailingData => {
                        stream.send.write_all(b"unexpected").await?;
                    }
                }
                // Keep both endpoint owners alive until the actual read or
                // finish error is classified; fixture drop must not mask it.
                done_rx.await?;
                Ok(())
            })
        });
        let (server, client) = tokio::join!(server, client);
        client?;
        server
    }

    #[tokio::test]
    async fn real_quic_disconnect_marks_only_actual_stream_io_failure() -> Result<()> {
        let _permit = SERIAL.acquire().await?;
        let error = real_stream_fault(StreamFaultFixture::Disconnect).await?;
        let marker = error
            .downcast_ref::<IrohStreamIoFailureV1>()
            .context("actual peer disconnect did not retain stream IO classification")?;
        assert!(
            std::error::Error::source(marker).is_some(),
            "lost underlying QUIC failure"
        );
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_oversized_frame_and_trailing_bytes_are_not_io_failures() -> Result<()> {
        let _permit = SERIAL.acquire().await?;
        for (fault, expected) in [
            (StreamFaultFixture::OversizedLength, "carrier frame limit"),
            (
                StreamFaultFixture::TrailingData,
                "unexpected trailing stream data",
            ),
        ] {
            let error = real_stream_fault(fault).await?;
            assert!(
                !error.is::<IrohStreamIoFailureV1>(),
                "wire violation became transport failure"
            );
            assert_eq!(error.to_string(), expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_peer_stop_is_explicit_stream_interruption() -> Result<()> {
        let _permit = SERIAL.acquire().await?;
        let started = Instant::now();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                eprintln!("STOP fixture server bound: {:?}", started.elapsed());
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                ensure!(stream.read_frame().await? == b"ready");
                eprintln!("STOP fixture server received: {:?}", started.elapsed());
                stream.write_frame(b"accepted").await?;
                // Exercise the same real stopped() check used by finish. Do
                // not send local FIN here: its transport ACK could race with
                // STOP and legitimately complete before the peer interrupts.
                let error = confirm_send_completion(&mut stream.send).await.unwrap_err();
                eprintln!("STOP fixture server observed: {:?}", started.elapsed());
                assert!(
                    error.is::<IrohStreamIoFailureV1>(),
                    "peer STOP was not classified: {error:#}"
                );
                assert_eq!(
                    iroh_stream_failure_kind_v1(&error),
                    Some(IrohStreamFailureKindV1::Stopped)
                );
                done_tx.send(()).unwrap();
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                eprintln!("STOP fixture client bound: {:?}", started.elapsed());
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                stream.write_frame(b"ready").await?;
                ensure!(stream.read_frame().await? == b"accepted");
                stream.recv.stop(7u32.into())?;
                eprintln!("STOP fixture client stopped: {:?}", started.elapsed());
                done_rx.await?;
                Ok(())
            })
        });
        let (server, client) = tokio::join!(server, client);
        server?;
        client?;
        Ok(())
    }

    async fn exchange_split_frames(stream: &mut IrohStreamV1<'_>, base: u8) -> Result<()> {
        {
            let (mut writer, mut reader) = stream.split_io()?;
            let send = async {
                // More than either QUIC window: both directions must keep
                // receiving while the independent writers apply backpressure.
                for sequence in 0..24u8 {
                    writer
                        .write_frame(&vec![base + sequence; IROH_MAX_FRAME_V1])
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            };
            let receive = async {
                let remote_base = if base == 0 { 128 } else { 0 };
                for sequence in 0..24u8 {
                    ensure!(
                        reader.read_frame().await?
                            == vec![remote_base + sequence; IROH_MAX_FRAME_V1],
                        "duplex frame order/content differs"
                    );
                }
                Ok::<_, anyhow::Error>(())
            };
            tokio::try_join!(send, receive)?;
        }
        // The borrowed halves do not take ownership or make finishing depend
        // on a background task retaining an endpoint clone.
        stream.finish().await
    }

    #[tokio::test]
    async fn split_real_quic_exchanges_large_frames_simultaneously_and_finishes() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                exchange_split_frames(&mut stream, 128).await
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                exchange_split_frames(&mut stream, 0).await
            })
        });
        let (a, b) = tokio::join!(server, client);
        a.unwrap();
        b.unwrap();
    }

    #[tokio::test]
    async fn cancelling_split_partial_read_permanently_invalidates_writer_and_parent() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                ensure!(stream.read_frame().await? == b"ready", "missing ready");
                {
                    let (mut writer, mut reader) = stream.split_io()?;
                    // A successful concurrent write must not reset the latch
                    // set when this incomplete read is subsequently dropped.
                    let (reading, writing) = tokio::join!(
                        tokio::time::timeout(Duration::from_millis(100), reader.read_frame()),
                        writer.write_frame(b"read pending"),
                    );
                    writing?;
                    assert!(reading.is_err());
                    assert!(writer
                        .write_frame(b"must not send")
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("stream failed"));
                    assert!(reader
                        .read_frame()
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("stream failed"));
                }
                assert!(stream.split_io().is_err());
                assert!(stream
                    .finish()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("stream failed"));
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                stream.write_frame(b"ready").await?;
                // Deliberately send a valid prefix and only part of its body.
                stream.send.write_all(&100u32.to_be_bytes()).await?;
                stream.send.write_all(b"partial").await?;
                ensure!(
                    stream.read_frame().await? == b"read pending",
                    "missing frame"
                );
                assert!(stream.read_frame().await.is_err());
                Ok(())
            })
        });
        let (a, b) = tokio::join!(server, client);
        a.unwrap();
        b.unwrap();
    }

    #[tokio::test]
    async fn split_frame_bounds_reject_without_io_and_revocation_is_permanent() {
        let _permit = SERIAL.acquire().await.unwrap();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let gate_cancelled = cancelled.clone();
        let gate = IrohControlV1::new(Instant::now() + Duration::from_secs(8), move || {
            ensure!(!gate_cancelled.load(Ordering::Acquire), "test gate revoked");
            Ok(())
        })
        .unwrap();
        let server = with_iroh_scope_v1(local_config(), control(), move |scope| {
            Box::pin(async move {
                a_tx.send(scope.address()?).unwrap();
                let peer: IrohAddressV1 = b_rx.await?;
                let mut stream = scope.accept(peer.endpoint_key).await?;
                ensure!(
                    stream.read_frame().await? == b"legal",
                    "bounds polluted wire"
                );
                stream.write_frame(b"legal received").await?;
                assert!(stream.read_frame().await.is_err());
                Ok(())
            })
        });
        let client = with_iroh_scope_v1(local_config(), gate, move |scope| {
            Box::pin(async move {
                b_tx.send(scope.address()?).unwrap();
                let mut stream = scope.connect(&a_rx.await?).await?;
                {
                    let (mut writer, mut reader) = stream.split_io()?;
                    let oversized = vec![0; IROH_MAX_FRAME_V1 + 1];
                    for frame in [&[][..], oversized.as_slice()] {
                        let error = writer.write_frame(frame).await.unwrap_err();
                        assert!(!error.is::<IrohStreamIoFailureV1>());
                        assert!(error.to_string().contains("frame limit"));
                    }
                    writer.write_frame(b"legal").await?;
                    ensure!(
                        reader.read_frame().await? == b"legal received",
                        "missing ack"
                    );
                    // These operations return Ready without yielding; the outer
                    // scope watchdog cannot preempt these local assertions.
                    cancelled.store(true, Ordering::Release);
                    let denied = writer.write_frame(b"forbidden").await;
                    cancelled.store(false, Ordering::Release);
                    let denied = denied.unwrap_err();
                    assert!(!denied.is::<IrohStreamIoFailureV1>());
                    assert!(denied.to_string().contains("test gate revoked"));
                    let failed_read = reader.read_frame().await.unwrap_err();
                    assert!(!failed_read.is::<IrohStreamIoFailureV1>());
                    assert!(failed_read.to_string().contains("stream failed"));
                    let failed_write = writer.write_frame(b"still forbidden").await.unwrap_err();
                    assert!(!failed_write.is::<IrohStreamIoFailureV1>());
                    assert!(failed_write.to_string().contains("stream failed"));
                }
                assert!(stream.split_io().is_err());
                Ok(())
            })
        });
        let (a, b) = tokio::join!(server, client);
        a.unwrap();
        b.unwrap();
    }
}

#[cfg(test)]
#[path = "iroh_idle_tests.rs"]
mod idle_tests;
