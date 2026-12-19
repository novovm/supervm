//! Locally migrated from legacy/supervm-20261002/crates/novovm-node/src/product_relay_client.rs.
//! Transport only: relay admission is not consensus finality or execution validity.
//!
//! Node-side WSS relay client for the product relay protocol.

use crate::duplex::product_relay::PRODUCT_RELAY_DELIVERY_WINDOW_V1;
use crate::duplex::product_relay_io::ProductRelaySocketV1;
use crate::duplex::product_relay_wire::{
    decode_message_v2, encode_message_v2, PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2,
};
use crate::duplex::{
    HandshakeReplayCacheV1, NodeHandshakeInitiatorV1, OpaqueRelayDeliveryV1,
    ProductRelayWireMessageV1, RelayForwardDispositionV1, RelayForwardOutcomeV1,
    RelayPeerHandshakeDeliveryV1, RelayPeerHandshakeV1, SecureNovoRudpEnvelopeV1,
    PRODUCT_RELAY_MAX_WIRE_MESSAGE_BYTES_V1,
};
use crate::product_overlay::TransportIdentity;
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use rand::{rngs::OsRng, RngCore};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{pem::PemObject, CertificateDer, ServerName, UnixTime},
    DigitallySignedStruct, SignatureScheme,
};
use serde::{Deserialize, Serialize};
use sha1::{Digest as Sha1Digest, Sha1};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const MAX_WEBSOCKET_CONTROL_FRAME_BYTES_V1: usize = 125;
const PRODUCT_RELAY_FRAME_DEADLINE_MS_V1: u64 = 10_000;
const PRODUCT_RELAY_PROTOCOL_ITEM_DEADLINE_MS_V1: u64 = 10_000;
const PRODUCT_RELAY_MAX_CONTROL_FRAMES_PER_PROTOCOL_ITEM_V1: usize = 64;
const PRODUCT_RELAY_CONTROL_POLL_V1: Duration = Duration::from_millis(20);
const PRODUCT_RELAY_CONTROL_IO_POLL_V1: Duration = Duration::from_millis(50);
const PRODUCT_RELAY_MAX_RESOLVERS_V1: usize = 8;
const PRODUCT_RELAY_MAX_RESOLVED_ADDRESSES_V1: usize = 8;
static PRODUCT_RELAY_RESOLVERS_V1: AtomicUsize = AtomicUsize::new(0);
pub(crate) mod pipeline;
pub(crate) const PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_EVENTS_V1: usize = 64;
pub(crate) const PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_BYTES_V1: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductRelayTlsTrustV1 {
    NativeWebPki,
    ExplicitCa {
        certificate_path: PathBuf,
    },
    /// Test-only transport encryption for a relay resolved to loopback. The post-upgrade signed
    /// node handshake does not bind subsequent relay wire messages to that identity.
    NodeKeyBoundEncrypted,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProductRelayClientConfigV1 {
    pub endpoint: String,
    pub expected_relay_peer_id: String,
    #[serde(default = "default_connect_timeout_ms_v1")]
    pub connect_timeout_ms: u64,
    #[serde(default = "default_read_timeout_ms_v1")]
    pub read_timeout_ms: u64,
    #[serde(default = "default_tls_trust_v1")]
    pub tls_trust: ProductRelayTlsTrustV1,
}

/// Unreachable before TLS, websocket upgrade, or peer authentication began.
#[derive(Debug, thiserror::Error)]
#[error("relay endpoint unavailable before authentication")]
pub(super) struct ProductRelayEndpointUnavailableV1;

fn relay_endpoint_error_v1(error: anyhow::Error) -> anyhow::Error {
    if error.downcast_ref::<io::Error>().is_some_and(|cause| {
        matches!(
            cause.kind(),
            io::ErrorKind::TimedOut
                | io::ErrorKind::NotFound
                | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::AddrNotAvailable
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable
                | io::ErrorKind::NetworkDown
        )
    }) {
        error.context(ProductRelayEndpointUnavailableV1)
    } else {
        error
    }
}

/// Runtime authorization/cancellation supplied by the product using this
/// transport. The hook must be fast, nonblocking, and safe on any caller thread.
/// It is checked before/after connection work and every socket IO for the
/// lifetime of the client. It cannot change TLS trust or relay identity pins.
#[derive(Clone)]
pub struct ProductRelayClientControlV1 {
    check: Arc<dyn Fn() -> io::Result<()> + Send + Sync>,
    connect_deadline: Option<Instant>,
}

impl std::fmt::Debug for ProductRelayClientControlV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProductRelayClientControlV1")
            .field("connect_deadline", &self.connect_deadline)
            .finish_non_exhaustive()
    }
}

impl ProductRelayClientControlV1 {
    pub fn new(check: impl Fn() -> io::Result<()> + Send + Sync + 'static) -> Self {
        Self {
            check: Arc::new(check),
            connect_deadline: None,
        }
    }

    /// Further caps config's timeout; neither DNS nor another address resets it.
    pub fn with_connect_deadline(mut self, deadline: Instant) -> Self {
        self.connect_deadline = Some(deadline);
        self
    }

    fn check_v1(&self) -> io::Result<()> {
        (self.check)().map_err(|source| {
            io::Error::new(
                io::ErrorKind::ConnectionAborted,
                ProductRelayControlErrorV1(source),
            )
        })
    }
}

#[derive(Debug)]
struct ProductRelayControlErrorV1(io::Error);

impl std::fmt::Display for ProductRelayControlErrorV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "product relay runtime control rejected: {}",
            self.0
        )
    }
}

impl std::error::Error for ProductRelayControlErrorV1 {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductRelayClientSessionV1 {
    pub relay_peer_id: String,
    pub endpoint: String,
    pub websocket_path: String,
    pub node_identity_challenge_response_verified: bool,
    pub tls_is_novorudp_identity_root: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProductRelayClientEventV1 {
    Delivery(OpaqueRelayDeliveryV1),
    PeerHandshake(RelayPeerHandshakeDeliveryV1),
    HeartbeatAck,
    Closed,
}

#[derive(Debug)]
enum ProductRelayClientProtocolItemV1 {
    Event {
        event: Box<ProductRelayClientEventV1>,
        wire_bytes: usize,
    },
    ForwardOutcome(RelayForwardOutcomeV1),
}

#[derive(Debug)]
struct ProductRelayPendingEventV1 {
    event: ProductRelayClientEventV1,
    wire_bytes: usize,
}

// Heartbeat V1 has no nonce: allow only one outstanding request per ordered,
// authenticated connection. Never rearm its deadline while waiting for its ack.
#[derive(Default)]
struct RelayHeartbeatHealthV1 {
    sent_at: Option<Instant>,
    smoothed_response_ms: Option<u64>,
}

impl RelayHeartbeatHealthV1 {
    fn check(&self, now: Instant) -> Result<()> {
        if self
            .sent_at
            .is_some_and(|sent| now.saturating_duration_since(sent) >= Duration::from_secs(15))
        {
            return Err(
                absolute_deadline_error_v1("relay heartbeat response deadline exceeded").into(),
            );
        }
        Ok(())
    }

    fn acknowledge(&mut self, now: Instant) -> Result<()> {
        self.check(now)?;
        if let Some(sent) = self.sent_at.take() {
            let sample = now
                .saturating_duration_since(sent)
                .as_millis()
                .min(u64::MAX as u128) as u64;
            let sample = sample.max(1);
            self.smoothed_response_ms = Some(match self.smoothed_response_ms {
                Some(previous) => ((u128::from(previous) * 7 + u128::from(sample)) / 8) as u64,
                None => sample,
            });
        }
        Ok(())
    }
}

pub struct ProductRelayClientV1 {
    pub(super) registration_id: [u8; 16],
    stream: rustls::StreamOwned<rustls::ClientConnection, ProductRelayDeadlineTcpStreamV1>,
    session: ProductRelayClientSessionV1,
    read_buffer: Vec<u8>,
    read_buffer_offset: usize,
    pending_events: VecDeque<ProductRelayPendingEventV1>,
    pending_event_bytes: usize,
    heartbeat_health: RelayHeartbeatHealthV1,
    delivery_consumed: u64,
    delivery_consumed_reported: u64,
}

#[derive(Debug)]
struct ProductRelayDeadlineTcpStreamV1 {
    inner: ProductRelaySocketV1,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
    handshake_deadline: Option<Instant>,
    frame_deadline: Option<Instant>,
    write_deadline: Option<Instant>,
    read_operation_deadline: Option<Instant>,
    retry_idle_reads: bool,
    terminal_error: Option<String>,
    control: Option<ProductRelayClientControlV1>,
    #[cfg(test)]
    test_write_fault: Option<ProductRelayClientWriteFaultV1>,
    #[cfg(test)]
    test_short_write_limit: Option<usize>,
    #[cfg(test)]
    test_io_calls: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
#[derive(Debug)]
enum ProductRelayClientWriteFaultV1 {
    Timeout,
    ExpireAfterProgress(usize),
}

#[derive(Debug)]
struct ProductRelayAbsoluteDeadlineErrorV1(&'static str);

impl std::fmt::Display for ProductRelayAbsoluteDeadlineErrorV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for ProductRelayAbsoluteDeadlineErrorV1 {}

#[derive(Debug)]
struct ProductRelayTerminalErrorV1(String);

impl std::fmt::Display for ProductRelayTerminalErrorV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "product relay session is terminal: {}", self.0)
    }
}

impl std::error::Error for ProductRelayTerminalErrorV1 {}

/// A polling timeout is idle; an exhausted absolute protocol/frame budget is terminal.
pub fn product_relay_client_read_is_idle_timeout_v1(error: &anyhow::Error) -> bool {
    let terminal = error.is::<ProductRelayTerminalErrorV1>()
        || error.chain().any(|cause| {
            cause.is::<ProductRelayAbsoluteDeadlineErrorV1>()
                || cause.is::<ProductRelayTerminalErrorV1>()
                || cause.is::<ProductRelayControlErrorV1>()
                || cause.downcast_ref::<io::Error>().is_some_and(|error| {
                    error.get_ref().is_some_and(|inner| {
                        inner.is::<ProductRelayAbsoluteDeadlineErrorV1>()
                            || inner.is::<ProductRelayTerminalErrorV1>()
                            || inner.is::<ProductRelayControlErrorV1>()
                    })
                })
        });
    !terminal
        && error.chain().any(|cause| {
            cause.downcast_ref::<io::Error>().is_some_and(|error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                )
            })
        })
}

fn absolute_deadline_error_v1(message: &'static str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        ProductRelayAbsoluteDeadlineErrorV1(message),
    )
}

impl ProductRelayDeadlineTcpStreamV1 {
    fn new(inner: TcpStream, handshake_deadline: Instant) -> io::Result<Self> {
        Ok(Self {
            read_timeout: inner.read_timeout()?,
            write_timeout: inner.write_timeout()?,
            inner: ProductRelaySocketV1::new(inner)?,
            handshake_deadline: Some(handshake_deadline),
            frame_deadline: None,
            write_deadline: None,
            read_operation_deadline: None,
            retry_idle_reads: false,
            terminal_error: None,
            control: None,
            #[cfg(test)]
            test_write_fault: None,
            #[cfg(test)]
            test_short_write_limit: None,
            #[cfg(test)]
            test_io_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        })
    }

    fn finish_handshake_v1(
        &mut self,
        read_timeout: Duration,
        write_timeout: Duration,
    ) -> io::Result<()> {
        self.check_io_deadlines_v1()?;
        self.inner.set_read_timeout(Some(read_timeout))?;
        self.inner.set_write_timeout(Some(write_timeout))?;
        self.read_timeout = Some(read_timeout);
        self.write_timeout = Some(write_timeout);
        self.handshake_deadline = None;
        self.frame_deadline = None;
        self.inner.enable_duplex_read_ahead();
        Ok(())
    }

    fn finish_frame_v1(&mut self, buffered_next_frame: bool) -> io::Result<()> {
        self.check_io_deadlines_v1()?;
        self.frame_deadline = if buffered_next_frame {
            Some(self.new_frame_deadline_v1()?)
        } else {
            None
        };
        self.retain_read_ahead_deadline_v1(self.inner.read_ahead_started_at())
    }

    fn retain_read_ahead_deadline_v1(&mut self, started: Option<Instant>) -> io::Result<()> {
        if self.handshake_deadline.is_none() {
            if let Some(started) = started {
                let deadline = started
                    .checked_add(Duration::from_millis(PRODUCT_RELAY_FRAME_DEADLINE_MS_V1))
                    .ok_or_else(|| io::Error::other("relay read-ahead deadline overflow"))?;
                self.frame_deadline = Some(
                    self.frame_deadline
                        .map_or(deadline, |old| old.min(deadline)),
                );
            }
        }
        self.check_io_deadlines_v1()
    }

    fn ensure_frame_deadline_v1(&mut self) -> io::Result<()> {
        if self.handshake_deadline.is_none() && self.frame_deadline.is_none() {
            self.frame_deadline = Some(self.new_frame_deadline_v1()?);
        }
        self.check_io_deadlines_v1()
    }

    fn ensure_frame_deadline_until_v1(&mut self, operation_deadline: Instant) -> io::Result<()> {
        // Idle polling is not a partially received frame. Start the frame budget only
        // when transport bytes arrive, retaining it across subsequent idle polls.
        if let Some(frame_deadline) = self.frame_deadline {
            self.frame_deadline = Some(frame_deadline.min(operation_deadline));
        }
        self.check_io_deadlines_v1()
    }

    fn begin_authenticated_write_v1(&mut self) -> io::Result<()> {
        self.check_io_deadlines_v1()?;
        if self.handshake_deadline.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "product relay client authenticated write began during handshake",
            ));
        }
        self.write_deadline = Some(self.new_frame_deadline_v1()?);
        self.check_io_deadlines_v1()
    }

    fn finish_authenticated_write_v1(&mut self) -> io::Result<()> {
        let result = self.check_io_deadlines_v1();
        self.write_deadline = None;
        result
    }

    fn new_frame_deadline_v1(&self) -> io::Result<Instant> {
        Instant::now()
            .checked_add(Duration::from_millis(PRODUCT_RELAY_FRAME_DEADLINE_MS_V1))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "product relay client frame deadline overflow",
                )
            })
    }

    fn poison_v1(&mut self, error: &impl std::fmt::Display) {
        if self.terminal_error.is_none() {
            self.terminal_error = Some(error.to_string());
        }
    }

    fn check_io_deadlines_v1(&mut self) -> io::Result<()> {
        if let Some(reason) = &self.terminal_error {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                ProductRelayTerminalErrorV1(reason.clone()),
            ));
        }
        let result = self.check_current_deadlines_v1();
        if let Err(error) = &result {
            self.poison_v1(error);
        }
        result
    }

    fn check_current_deadlines_v1(&self) -> io::Result<()> {
        if let Some(control) = &self.control {
            control.check_v1()?;
        }
        if self
            .handshake_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(absolute_deadline_error_v1(
                "product relay client absolute handshake deadline exceeded",
            ));
        }
        if self
            .frame_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(absolute_deadline_error_v1(
                "product relay client absolute frame deadline exceeded",
            ));
        }
        if self
            .write_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(absolute_deadline_error_v1(
                "product relay client absolute write deadline exceeded",
            ));
        }
        if self
            .read_operation_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(absolute_deadline_error_v1(
                "product relay protocol-item absolute deadline exceeded",
            ));
        }
        Ok(())
    }

    fn bounded_io_timeout_v1(
        &mut self,
        configured: Option<Duration>,
    ) -> io::Result<Option<Duration>> {
        self.check_io_deadlines_v1()?;
        let deadline = [
            self.handshake_deadline,
            self.frame_deadline,
            self.write_deadline,
            self.read_operation_deadline,
        ]
        .into_iter()
        .flatten()
        .min();
        let configured = if self.control.is_some() {
            Some(
                configured.map_or(PRODUCT_RELAY_CONTROL_IO_POLL_V1, |timeout| {
                    timeout.min(PRODUCT_RELAY_CONTROL_IO_POLL_V1)
                }),
            )
        } else {
            configured
        };
        Ok(match deadline {
            Some(deadline) => {
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1));
                Some(configured.map_or(remaining, |timeout| timeout.min(remaining)))
            }
            None => configured,
        })
    }

    /// rustls must account for every byte already consumed by the socket. Defer
    /// a post-I/O failure until its next operation, without reviving the session.
    fn finish_io_progress_v1(
        &mut self,
        result: io::Result<usize>,
        maintenance: io::Result<()>,
    ) -> io::Result<usize> {
        if let Err(error) = maintenance {
            self.poison_v1(&error);
            return match result {
                Ok(progress) if progress > 0 => Ok(progress),
                _ => Err(error),
            };
        }
        result
    }
}

impl Read for ProductRelayDeadlineTcpStreamV1 {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        loop {
            let timeout = self.bounded_io_timeout_v1(self.read_timeout)?;
            if timeout != self.read_timeout {
                self.inner.set_read_timeout(timeout)?;
            }
            #[cfg(test)]
            self.test_io_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let result = self.inner.read(output);
            let maintenance = (|| {
                if timeout != self.read_timeout {
                    self.inner.set_read_timeout(self.read_timeout)?;
                }
                if result.as_ref().is_ok_and(|read| *read > 0) {
                    self.ensure_frame_deadline_v1()?;
                }
                self.check_io_deadlines_v1()
            })();
            let result = self.finish_io_progress_v1(result, maintenance);
            if (self.handshake_deadline.is_some() || self.retry_idle_reads)
                && result.as_ref().is_err_and(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    )
                })
            {
                // Retry below rustls and read_exact, without unwinding partial TLS,
                // HTTP or WebSocket parsing, resetting a budget, or resending a frame.
                continue;
            }
            return result;
        }
    }
}

impl Write for ProductRelayDeadlineTcpStreamV1 {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let poll_deadline = self
            .write_timeout
            .and_then(|timeout| Instant::now().checked_add(timeout));
        let result = (|| loop {
            let configured = poll_deadline.map(|deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1))
            });
            let timeout = self.bounded_io_timeout_v1(configured)?;
            if timeout != self.write_timeout {
                self.inner.set_write_timeout(timeout)?;
            }
            #[cfg(test)]
            self.test_io_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(test)]
            let input = match self.test_short_write_limit.take() {
                Some(limit) => &input[..input.len().min(limit)],
                None => input,
            };
            #[cfg(test)]
            let result = match self.test_write_fault.take() {
                Some(ProductRelayClientWriteFaultV1::Timeout) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "injected authenticated socket write timeout",
                )),
                Some(ProductRelayClientWriteFaultV1::ExpireAfterProgress(limit)) => {
                    let result = self.inner.write(&input[..input.len().min(limit)]);
                    if result.as_ref().is_ok_and(|written| *written > 0) {
                        self.write_deadline = Some(Instant::now() - Duration::from_millis(1));
                    }
                    result
                }
                None => self.inner.write(input),
            };
            #[cfg(not(test))]
            let result = self.inner.write(input);
            let maintenance = (|| {
                if timeout != self.write_timeout {
                    self.inner.set_write_timeout(self.write_timeout)?;
                }
                self.retain_read_ahead_deadline_v1(self.inner.read_ahead_started_at())?;
                self.check_io_deadlines_v1()
            })();
            let result = self.finish_io_progress_v1(result, maintenance);
            if self.control.is_some()
                && self.terminal_error.is_none()
                && poll_deadline.is_none_or(|deadline| Instant::now() < deadline)
                && result
                    .as_ref()
                    .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
            {
                // Readiness polling made no progress. Keep the same socket,
                // TLS record and write deadline; never replay partial writes.
                continue;
            }
            return result;
        })();
        if let Err(error) = &result {
            // Stream::write may temporarily swallow a transport error. Make
            // its subsequent flush/read/write fail, even for ordinary timeout.
            self.poison_v1(error);
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = (|| {
            self.check_io_deadlines_v1()?;
            #[cfg(test)]
            self.test_io_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.inner.flush()?;
            self.check_io_deadlines_v1()
        })();
        if let Err(error) = &result {
            self.poison_v1(error);
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductRelayReconnectPolicyV1 {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl Default for ProductRelayReconnectPolicyV1 {
    fn default() -> Self {
        Self {
            base_delay_ms: 500,
            max_delay_ms: 30_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductRelayReconnectStateV1 {
    pub consecutive_failure_count: u32,
    pub next_delay_ms: u64,
    pub last_connect_succeeded: bool,
}

pub struct ProductRelayConnectorV1 {
    identity: TransportIdentity,
    config: ProductRelayClientConfigV1,
    policy: ProductRelayReconnectPolicyV1,
    state: ProductRelayReconnectStateV1,
}

impl ProductRelayClientV1 {
    pub fn connect(
        identity: &TransportIdentity,
        config: &ProductRelayClientConfigV1,
    ) -> Result<Self> {
        Self::connect_inner_v1(
            identity,
            config,
            None,
            &PRODUCT_RELAY_RESOLVERS_V1,
            system_resolve_v1,
        )
    }

    pub fn connect_with_control(
        identity: &TransportIdentity,
        config: &ProductRelayClientConfigV1,
        control: ProductRelayClientControlV1,
    ) -> Result<Self> {
        Self::connect_inner_v1(
            identity,
            config,
            Some(control),
            &PRODUCT_RELAY_RESOLVERS_V1,
            system_resolve_v1,
        )
    }

    fn connect_inner_v1(
        identity: &TransportIdentity,
        config: &ProductRelayClientConfigV1,
        control: Option<ProductRelayClientControlV1>,
        resolver_slots: &'static AtomicUsize,
        resolver: impl FnOnce(String, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static,
    ) -> Result<Self> {
        // The single budget starts before parsing, DNS, trust loading or TCP.
        let connect_timeout = Duration::from_millis(config.connect_timeout_ms.max(1));
        let mut handshake_deadline = Instant::now()
            .checked_add(connect_timeout)
            .context("product relay client handshake deadline overflow")?;
        if let Some(deadline) = control
            .as_ref()
            .and_then(|control| control.connect_deadline)
        {
            handshake_deadline = handshake_deadline.min(deadline);
        }
        check_connect_control_v1(control.as_ref(), handshake_deadline)?;
        if config.expected_relay_peer_id.is_empty() {
            bail!("expected_relay_peer_id is required");
        }
        let endpoint = parse_endpoint_v1(&config.endpoint)?;
        let server_name = ServerName::try_from(endpoint.host.clone())
            .context("relay endpoint must use a valid DNS hostname or IP")?;
        let addresses = resolve_controlled_v1(
            endpoint.host.clone(),
            endpoint.port,
            control.as_ref(),
            handshake_deadline,
            resolver_slots,
            resolver,
        )
        .map_err(|error| relay_endpoint_error_v1(error.into()))?;
        let tls_config = build_tls_config_v1(&config.tls_trust, addresses[0].ip())?;
        check_connect_control_v1(control.as_ref(), handshake_deadline)?;
        let read_timeout = Duration::from_millis(config.read_timeout_ms.max(1));
        let tcp = connect_resolved_relay_v1(
            &addresses,
            &config.tls_trust,
            control.as_ref(),
            handshake_deadline,
            connect_tcp_controlled_v1,
        )
        .map_err(relay_endpoint_error_v1)
        .with_context(|| format!("connect relay endpoint: {}", config.endpoint))?;
        check_connect_control_v1(control.as_ref(), handshake_deadline)?;
        // The post-authentication idle poll interval must not shorten TLS, HTTP
        // upgrade or the signed node handshake. The wrapper caps every I/O at
        // the same absolute connect deadline.
        tcp.set_read_timeout(Some(connect_timeout))?;
        tcp.set_write_timeout(Some(connect_timeout))?;
        let connection = rustls::ClientConnection::new(tls_config, server_name)
            .context("create relay TLS client")?;
        let mut socket = ProductRelayDeadlineTcpStreamV1::new(tcp, handshake_deadline)?;
        socket.control = control;
        let mut stream = rustls::StreamOwned::new(connection, socket);
        websocket_upgrade_v1(&mut stream, &endpoint)?;
        let initiator = NodeHandshakeInitiatorV1::start(
            identity,
            config.expected_relay_peer_id.clone(),
            now_ms_v1(),
            30_000,
        )?;
        write_wire_v1(
            &mut stream,
            &ProductRelayWireMessageV1::HandshakeOffer(initiator.offer().clone()),
        )?;
        let response = match read_frame_v1(&mut stream)? {
            RelayClientFrameV1::Binary(bytes) => {
                match serde_json::from_slice(&bytes).context("decode relay handshake response")? {
                    ProductRelayWireMessageV1::HandshakeResponse(response) => response,
                    _ => bail!("relay did not return a handshake response"),
                }
            }
            _ => bail!("relay handshake response was not a binary frame"),
        };
        let mut replay = HandshakeReplayCacheV1::default();
        initiator
            .complete(&response, now_ms_v1(), &mut replay)
            .context("relay node identity challenge-response failed")?;
        confirm_delivery_window_v1(&mut stream)?;
        stream
            .sock
            .finish_handshake_v1(read_timeout, connect_timeout)
            .context("finish product relay client handshake deadline")?;
        Ok(Self {
            stream,
            registration_id: response.session_id,
            session: ProductRelayClientSessionV1 {
                relay_peer_id: config.expected_relay_peer_id.clone(),
                endpoint: config.endpoint.clone(),
                websocket_path: endpoint.path,
                node_identity_challenge_response_verified: true,
                tls_is_novorudp_identity_root: false,
            },
            read_buffer: Vec::new(),
            read_buffer_offset: 0,
            pending_events: VecDeque::new(),
            pending_event_bytes: 0,
            heartbeat_health: RelayHeartbeatHealthV1::default(),
            delivery_consumed: 0,
            delivery_consumed_reported: 0,
        })
    }

    #[must_use]
    pub fn session(&self) -> &ProductRelayClientSessionV1 {
        &self.session
    }

    pub fn send_envelope(&mut self, envelope: SecureNovoRudpEnvelopeV1) -> Result<()> {
        let outcome = self.send_envelope_with_outcome_v1(envelope)?;
        ensure_forward_outcome_accepted_v1(&outcome)
    }

    pub fn send_envelope_with_outcome_v1(
        &mut self,
        envelope: SecureNovoRudpEnvelopeV1,
    ) -> Result<RelayForwardOutcomeV1> {
        let source_peer_id = envelope.sender_peer_id.clone();
        let target_peer_id = envelope.recipient_peer_id.clone();
        let envelope_session_id = envelope.session_id;
        let envelope_sequence = envelope.sequence;
        let admitted_wire_bytes =
            self.write_authenticated_wire_v1(&ProductRelayWireMessageV1::Data(envelope))?;
        self.wait_for_forward_outcome_v1(
            &source_peer_id,
            &target_peer_id,
            Some(envelope_session_id),
            Some(envelope_sequence),
            admitted_wire_bytes,
        )
    }

    pub fn send_peer_handshake(
        &mut self,
        target_peer_id: impl Into<String>,
        handshake: RelayPeerHandshakeV1,
    ) -> Result<()> {
        let outcome = self.send_peer_handshake_with_outcome_v1(target_peer_id, handshake)?;
        ensure_forward_outcome_accepted_v1(&outcome)
    }

    pub fn send_peer_handshake_with_outcome_v1(
        &mut self,
        target_peer_id: impl Into<String>,
        handshake: RelayPeerHandshakeV1,
    ) -> Result<RelayForwardOutcomeV1> {
        let target_peer_id = target_peer_id.into();
        let source_peer_id = match &handshake {
            RelayPeerHandshakeV1::Offer(offer) => offer.initiator_peer_id.clone(),
            RelayPeerHandshakeV1::Response(response) => response.responder_peer_id.clone(),
        };
        let admitted_wire_bytes =
            self.write_authenticated_wire_v1(&ProductRelayWireMessageV1::PeerHandshake {
                target_peer_id: target_peer_id.clone(),
                handshake,
            })?;
        self.wait_for_forward_outcome_v1(
            &source_peer_id,
            &target_peer_id,
            None,
            None,
            admitted_wire_bytes,
        )
    }

    pub fn heartbeat(&mut self) -> Result<()> {
        self.stream.sock.check_io_deadlines_v1()?;
        let now = Instant::now();
        self.heartbeat_health.check(now)?;
        if self.heartbeat_health.sent_at.is_some() {
            return Ok(());
        }
        self.write_authenticated_wire_v1(&ProductRelayWireMessageV1::Heartbeat)?;
        self.heartbeat_health.sent_at = Some(now);
        Ok(())
    }

    /// Application heartbeat round-trip, including relay processing and local
    /// scheduling; not a pure network RTT and not evidence of peer delivery.
    pub fn smoothed_heartbeat_response_ms(&self) -> Option<u64> {
        self.heartbeat_health.smoothed_response_ms
    }

    /// Already decoded inbound events buffered while waiting for a correlated
    /// send outcome. Partial TLS/WebSocket bytes are not ready events.
    #[cfg(test)]
    pub(crate) fn has_buffered_events(&self) -> bool {
        !self.pending_events.is_empty()
    }

    pub(crate) fn read_waker(&self) -> std::task::Waker {
        self.stream.sock.inner.read_waker()
    }

    #[cfg(test)]
    pub(crate) fn read_wait_probe(&self) -> Arc<crate::duplex::product_relay_io::ReadWaitProbe> {
        self.stream.sock.inner.read_wait_probe()
    }

    pub fn recv_event(&mut self) -> Result<ProductRelayClientEventV1> {
        self.stream.sock.check_io_deadlines_v1()?;
        self.heartbeat_health.check(Instant::now())?;
        if let Some(event) =
            pop_pending_relay_event_v1(&mut self.pending_events, &mut self.pending_event_bytes)
        {
            self.record_consumed_delivery_v1(&event)?;
            return Ok(event);
        }
        match self.read_protocol_item_v1()? {
            ProductRelayClientProtocolItemV1::Event { event, .. } => {
                self.record_consumed_delivery_v1(&event)?;
                Ok(*event)
            }
            ProductRelayClientProtocolItemV1::ForwardOutcome(_) => {
                bail!("relay returned an unsolicited forward outcome")
            }
        }
    }

    // Transport consumption only: this releases the client's bounded event
    // window, not application delivery, durable receipt, or consensus finality.
    // In particular wait_for_forward_outcome never invokes this on buffering.
    fn record_consumed_delivery_v1(&mut self, event: &ProductRelayClientEventV1) -> Result<()> {
        if !matches!(
            event,
            ProductRelayClientEventV1::Delivery(_) | ProductRelayClientEventV1::PeerHandshake(_)
        ) {
            return Ok(());
        }
        let Some(next) = self.delivery_consumed.checked_add(1) else {
            let error = anyhow::anyhow!("product relay delivery consumption counter overflow");
            self.stream.sock.poison_v1(&error);
            return Err(error);
        };
        self.delivery_consumed = next;
        if next - self.delivery_consumed_reported >= PRODUCT_RELAY_DELIVERY_WINDOW_V1 / 2 {
            self.write_authenticated_wire_v1(&ProductRelayWireMessageV1::DeliveryConsumedV1 {
                through: next,
            })?;
            self.delivery_consumed_reported = next;
        }
        Ok(())
    }

    pub fn close(mut self) -> Result<()> {
        self.write_authenticated_wire_v1(&ProductRelayWireMessageV1::Close)
            .map(|_| ())
    }

    fn wait_for_forward_outcome_v1(
        &mut self,
        expected_source_peer_id: &str,
        expected_target_peer_id: &str,
        expected_envelope_session_id: Option<[u8; 16]>,
        expected_envelope_sequence: Option<u64>,
        expected_admitted_wire_bytes: usize,
    ) -> Result<RelayForwardOutcomeV1> {
        let outcome_deadline = Instant::now()
            .checked_add(Duration::from_millis(
                PRODUCT_RELAY_PROTOCOL_ITEM_DEADLINE_MS_V1,
            ))
            .context("product relay forward-outcome deadline overflow")?;
        self.wait_for_forward_outcome_until_v1(
            expected_source_peer_id,
            expected_target_peer_id,
            expected_envelope_session_id,
            expected_envelope_sequence,
            expected_admitted_wire_bytes,
            outcome_deadline,
        )
    }

    fn wait_for_forward_outcome_until_v1(
        &mut self,
        expected_source_peer_id: &str,
        expected_target_peer_id: &str,
        expected_envelope_session_id: Option<[u8; 16]>,
        expected_envelope_sequence: Option<u64>,
        expected_admitted_wire_bytes: usize,
        outcome_deadline: Instant,
    ) -> Result<RelayForwardOutcomeV1> {
        let previous_retry_idle_reads = self.stream.sock.retry_idle_reads;
        self.stream.sock.retry_idle_reads = true;
        let result = (|| loop {
            match self.read_protocol_item_until_v1(outcome_deadline)? {
                ProductRelayClientProtocolItemV1::Event { event, .. }
                    if matches!(event.as_ref(), ProductRelayClientEventV1::Closed) =>
                {
                    bail!("relay closed before returning a forward outcome")
                }
                ProductRelayClientProtocolItemV1::Event { event, wire_bytes } => {
                    push_pending_relay_event_v1(
                        &mut self.pending_events,
                        &mut self.pending_event_bytes,
                        *event,
                        wire_bytes,
                    )?;
                }
                ProductRelayClientProtocolItemV1::ForwardOutcome(outcome) => {
                    validate_forward_outcome_v1(
                        &outcome,
                        expected_source_peer_id,
                        expected_target_peer_id,
                        expected_envelope_session_id,
                        expected_envelope_sequence,
                        expected_admitted_wire_bytes,
                    )?;
                    return Ok(outcome);
                }
            }
        })();
        self.stream.sock.retry_idle_reads = previous_retry_idle_reads;
        result
    }

    fn read_protocol_item_v1(&mut self) -> Result<ProductRelayClientProtocolItemV1> {
        let protocol_item_deadline = Instant::now()
            .checked_add(Duration::from_millis(
                PRODUCT_RELAY_PROTOCOL_ITEM_DEADLINE_MS_V1,
            ))
            .context("product relay protocol-item deadline overflow")?;
        self.read_protocol_item_until_v1(protocol_item_deadline)
    }

    fn read_protocol_item_until_v1(
        &mut self,
        protocol_item_deadline: Instant,
    ) -> Result<ProductRelayClientProtocolItemV1> {
        let previous_deadline = self
            .stream
            .sock
            .read_operation_deadline
            .replace(protocol_item_deadline);
        let result = self.read_protocol_item_until_inner_v1(protocol_item_deadline);
        self.stream.sock.read_operation_deadline = previous_deadline;
        if result.is_ok() {
            // Preserve socket progress for rustls internally, but never expose
            // an event completed after a runtime revocation to its caller.
            self.stream.sock.check_io_deadlines_v1()?;
        }
        if self.stream.sock.terminal_error.is_some() {
            // rustls may write buffered ciphertext while reading. Such a
            // transport timeout is terminal even without an explicit Pong or
            // application-write wrapper on this call's stack.
            return result.map_err(|error| {
                if product_relay_client_read_is_idle_timeout_v1(&error) {
                    error.context(ProductRelayTerminalErrorV1(
                        "transport failed during read".into(),
                    ))
                } else {
                    error
                }
            });
        }
        if let Err(error) = &result {
            if !product_relay_client_read_is_idle_timeout_v1(error) {
                self.stream.sock.poison_v1(error);
            }
        }
        result
    }

    fn read_protocol_item_until_inner_v1(
        &mut self,
        protocol_item_deadline: Instant,
    ) -> Result<ProductRelayClientProtocolItemV1> {
        let mut control_frame_count = 0usize;
        loop {
            self.heartbeat_health.check(Instant::now())?;
            ensure_protocol_item_progress_v1(protocol_item_deadline, control_frame_count)?;
            match read_buffered_frame_v1(
                &mut self.stream,
                &mut self.read_buffer,
                &mut self.read_buffer_offset,
                protocol_item_deadline,
            )? {
                RelayClientFrameV1::Binary(bytes) => {
                    return decode_protocol_item_v1(&bytes, &mut self.heartbeat_health);
                }
                RelayClientFrameV1::Ping(payload) => {
                    control_frame_count = control_frame_count.saturating_add(1);
                    ensure_protocol_item_progress_v1(protocol_item_deadline, control_frame_count)?;
                    self.write_authenticated_frame_v1(0xA, &payload)?;
                }
                RelayClientFrameV1::Pong => {
                    control_frame_count = control_frame_count.saturating_add(1);
                    ensure_protocol_item_progress_v1(protocol_item_deadline, control_frame_count)?;
                }
                RelayClientFrameV1::Close => {
                    return Ok(ProductRelayClientProtocolItemV1::Event {
                        event: Box::new(ProductRelayClientEventV1::Closed),
                        wire_bytes: 0,
                    })
                }
            }
        }
    }

    fn write_authenticated_wire_v1(
        &mut self,
        message: &ProductRelayWireMessageV1,
    ) -> Result<usize> {
        self.write_authenticated_v1(|stream| write_wire_v1(stream, message))
    }

    fn write_authenticated_frame_v1(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        self.write_authenticated_v1(|stream| write_masked_frame_v1(stream, opcode, payload))
    }

    fn write_authenticated_v1<T>(
        &mut self,
        write: impl FnOnce(
            &mut rustls::StreamOwned<rustls::ClientConnection, ProductRelayDeadlineTcpStreamV1>,
        ) -> Result<T>,
    ) -> Result<T> {
        let result = (|| {
            self.stream.sock.begin_authenticated_write_v1()?;
            let written = write(&mut self.stream);
            // Always restore the operation scope, but never clear terminal state.
            let finished = self.stream.sock.finish_authenticated_write_v1();
            let value = written?;
            finished?;
            Ok(value)
        })();
        result.map_err(|error: anyhow::Error| {
            self.stream.sock.poison_v1(&error);
            error.context(ProductRelayTerminalErrorV1(
                "authenticated write failed".into(),
            ))
        })
    }
}

fn validate_forward_outcome_v1(
    outcome: &RelayForwardOutcomeV1,
    source: &str,
    target: &str,
    session: Option<[u8; 16]>,
    sequence: Option<u64>,
    wire_bytes: usize,
) -> Result<()> {
    if outcome.source_peer_id != source
        || outcome.target_peer_id != target
        || outcome.envelope_session_id != session
        || outcome.envelope_sequence != sequence
        || outcome.admitted_wire_bytes != wire_bytes
        || !outcome.payload_treated_opaque
    {
        bail!("relay forward outcome correlation mismatch");
    }
    let valid_flags = match outcome.disposition {
        RelayForwardDispositionV1::Forwarded => outcome.forwarded && !outcome.queued,
        RelayForwardDispositionV1::QueuedTargetOffline
        | RelayForwardDispositionV1::QueuedBackpressure => !outcome.forwarded && outcome.queued,
        _ => !outcome.forwarded && !outcome.queued,
    };
    if !valid_flags {
        bail!("relay forward outcome flags contradict its disposition");
    }
    Ok(())
}

fn decode_protocol_item_v1(
    bytes: &[u8],
    heartbeat: &mut RelayHeartbeatHealthV1,
) -> Result<ProductRelayClientProtocolItemV1> {
    let event = match decode_message_v2(bytes).context("decode relay event")? {
        ProductRelayWireMessageV1::Delivery(delivery) => {
            ProductRelayClientEventV1::Delivery(delivery)
        }
        ProductRelayWireMessageV1::PeerHandshakeDelivery(delivery) => {
            ProductRelayClientEventV1::PeerHandshake(delivery)
        }
        ProductRelayWireMessageV1::HeartbeatAck => {
            heartbeat.acknowledge(Instant::now())?;
            ProductRelayClientEventV1::HeartbeatAck
        }
        ProductRelayWireMessageV1::ForwardOutcome(outcome) => {
            return Ok(ProductRelayClientProtocolItemV1::ForwardOutcome(outcome));
        }
        _ => bail!("unexpected relay event"),
    };
    Ok(ProductRelayClientProtocolItemV1::Event {
        event: Box::new(event),
        wire_bytes: bytes.len(),
    })
}

fn confirm_delivery_window_v1<S: Read + Write>(stream: &mut S) -> Result<()> {
    let RelayClientFrameV1::Binary(bytes) = read_frame_v1(stream)? else {
        bail!("relay delivery window negotiation was not a binary frame");
    };
    match serde_json::from_slice(&bytes).context("decode relay delivery window negotiation")? {
        ProductRelayWireMessageV1::DeliveryWindowV1 { max_unconsumed }
            if max_unconsumed == PRODUCT_RELAY_DELIVERY_WINDOW_V1 => {}
        _ => bail!("relay did not advertise the supported delivery window v1"),
    }
    write_wire_v1(
        stream,
        &ProductRelayWireMessageV1::DeliveryConsumedV1 { through: 0 },
    )?;
    Ok(())
}

fn ensure_protocol_item_progress_v1(deadline: Instant, control_frame_count: usize) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(absolute_deadline_error_v1(
            "product relay protocol-item absolute deadline exceeded",
        )
        .into());
    }
    if control_frame_count > PRODUCT_RELAY_MAX_CONTROL_FRAMES_PER_PROTOCOL_ITEM_V1 {
        bail!("product relay protocol-item control-frame budget exceeded");
    }
    Ok(())
}

fn ensure_forward_outcome_accepted_v1(outcome: &RelayForwardOutcomeV1) -> Result<()> {
    match outcome.disposition {
        RelayForwardDispositionV1::Forwarded
        | RelayForwardDispositionV1::QueuedTargetOffline
        | RelayForwardDispositionV1::QueuedBackpressure => Ok(()),
        disposition => bail!("relay rejected forward admission: {disposition:?}"),
    }
}

fn push_pending_relay_event_v1(
    pending_events: &mut VecDeque<ProductRelayPendingEventV1>,
    pending_event_bytes: &mut usize,
    event: ProductRelayClientEventV1,
    wire_bytes: usize,
) -> Result<()> {
    let next_bytes = pending_event_bytes
        .checked_add(wire_bytes)
        .context("relay pending event byte accounting overflow")?;
    if pending_events.len() >= PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_EVENTS_V1
        || next_bytes > PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_BYTES_V1
    {
        bail!(
            "relay event buffer reached its bounded count or byte capacity while awaiting a forward outcome"
        );
    }
    pending_events.push_back(ProductRelayPendingEventV1 { event, wire_bytes });
    *pending_event_bytes = next_bytes;
    Ok(())
}

fn pop_pending_relay_event_v1(
    pending_events: &mut VecDeque<ProductRelayPendingEventV1>,
    pending_event_bytes: &mut usize,
) -> Option<ProductRelayClientEventV1> {
    let pending = pending_events.pop_front()?;
    *pending_event_bytes = (*pending_event_bytes).saturating_sub(pending.wire_bytes);
    Some(pending.event)
}

impl ProductRelayConnectorV1 {
    pub fn new(
        identity: TransportIdentity,
        config: ProductRelayClientConfigV1,
        policy: ProductRelayReconnectPolicyV1,
    ) -> Result<Self> {
        if policy.base_delay_ms == 0 || policy.max_delay_ms < policy.base_delay_ms {
            bail!("invalid product relay reconnect policy");
        }
        Ok(Self {
            identity,
            config,
            state: ProductRelayReconnectStateV1 {
                consecutive_failure_count: 0,
                next_delay_ms: 0,
                last_connect_succeeded: false,
            },
            policy,
        })
    }

    #[must_use]
    pub fn state(&self) -> &ProductRelayReconnectStateV1 {
        &self.state
    }

    pub fn connect(&mut self) -> Result<ProductRelayClientV1> {
        match ProductRelayClientV1::connect(&self.identity, &self.config) {
            Ok(client) => {
                self.state.consecutive_failure_count = 0;
                self.state.next_delay_ms = 0;
                self.state.last_connect_succeeded = true;
                Ok(client)
            }
            Err(error) => {
                self.state.consecutive_failure_count =
                    self.state.consecutive_failure_count.saturating_add(1);
                let exponent = self
                    .state
                    .consecutive_failure_count
                    .saturating_sub(1)
                    .min(16);
                self.state.next_delay_ms = self
                    .policy
                    .base_delay_ms
                    .saturating_mul(1u64 << exponent)
                    .min(self.policy.max_delay_ms);
                self.state.last_connect_succeeded = false;
                Err(error)
            }
        }
    }
}

#[derive(Debug)]
struct RelayEndpointV1 {
    host: String,
    port: u16,
    path: String,
}

impl RelayEndpointV1 {
    fn authority_v1(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug)]
enum RelayClientFrameV1 {
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close,
}

#[derive(Debug)]
struct NodeKeyBoundVerifierV1;

impl ServerCertVerifier for NodeKeyBoundVerifierV1 {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn check_connect_control_v1(
    control: Option<&ProductRelayClientControlV1>,
    deadline: Instant,
) -> io::Result<()> {
    if let Some(control) = control {
        control.check_v1()?;
    }
    if Instant::now() >= deadline {
        return Err(absolute_deadline_error_v1(
            "product relay connect deadline exceeded",
        ));
    }
    Ok(())
}

struct ResolverPermitV1(&'static AtomicUsize);

impl ResolverPermitV1 {
    fn acquire(slots: &'static AtomicUsize) -> io::Result<Self> {
        slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used < PRODUCT_RELAY_MAX_RESOLVERS_V1).then_some(used + 1)
            })
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "product relay DNS worker budget exhausted",
                )
            })?;
        Ok(Self(slots))
    }
}

impl Drop for ResolverPermitV1 {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn system_resolve_v1(host: String, port: u16) -> io::Result<Vec<SocketAddr>> {
    Ok((host.as_str(), port)
        .to_socket_addrs()?
        .take(PRODUCT_RELAY_MAX_RESOLVED_ADDRESSES_V1)
        .collect())
}

fn resolve_controlled_v1(
    host: String,
    port: u16,
    control: Option<&ProductRelayClientControlV1>,
    deadline: Instant,
    slots: &'static AtomicUsize,
    resolver: impl FnOnce(String, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static,
) -> io::Result<Vec<SocketAddr>> {
    check_connect_control_v1(control, deadline)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let permit = ResolverPermitV1::acquire(slots)?;
    let (send, receive) = mpsc::sync_channel(1);
    // OS name resolution itself is not cancellable. Detached workers have a
    // fixed global cap and ONLY resolve names: late results cannot create a
    // socket or carry identity material, and are dropped with the receiver.
    thread::Builder::new()
        .name("novovm-relay-dns".into())
        .spawn(move || {
            let _permit = permit;
            let result = resolver(host, port).map(|mut addresses| {
                addresses.truncate(PRODUCT_RELAY_MAX_RESOLVED_ADDRESSES_V1);
                addresses
            });
            let _ = send.send(result);
        })?;
    loop {
        check_connect_control_v1(control, deadline)?;
        let wait =
            PRODUCT_RELAY_CONTROL_POLL_V1.min(deadline.saturating_duration_since(Instant::now()));
        match receive.recv_timeout(wait) {
            Ok(result) => {
                check_connect_control_v1(control, deadline)?;
                let addresses = result?;
                if addresses.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrNotAvailable,
                        "relay endpoint has no address",
                    ));
                }
                return Ok(addresses);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("relay DNS worker ended without a result"));
            }
        }
    }
}

fn connect_resolved_relay_v1(
    addresses: &[SocketAddr],
    trust: &ProductRelayTlsTrustV1,
    control: Option<&ProductRelayClientControlV1>,
    deadline: Instant,
    mut connect: impl FnMut(
        SocketAddr,
        Option<&ProductRelayClientControlV1>,
        Instant,
    ) -> io::Result<TcpStream>,
) -> Result<TcpStream> {
    let mut last_error = None;
    for (i, &address) in addresses.iter().enumerate() {
        check_connect_control_v1(control, deadline)?;
        validate_tls_trust_endpoint_v1(trust, address.ip())?;
        let now = Instant::now();
        // A silent address must leave time for the other DNS results. The
        // original deadline still bounds the whole TCP/TLS/authentication path.
        let remaining_addresses = (addresses.len() - i) as u32;
        let attempt_deadline = now + deadline.saturating_duration_since(now) / remaining_addresses;
        match connect(address, control, attempt_deadline) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    check_connect_control_v1(control, deadline)?;
    Err(last_error
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "no relay address"))
        .into())
}

fn connect_tcp_controlled_v1(
    address: SocketAddr,
    control: Option<&ProductRelayClientControlV1>,
    deadline: Instant,
) -> io::Result<TcpStream> {
    check_connect_control_v1(control, deadline)?;
    let mut socket = mio::net::TcpStream::connect(address)?;
    check_connect_control_v1(control, deadline)?;
    let mut poll = mio::Poll::new()?;
    let mut events = mio::Events::with_capacity(4);
    poll.registry()
        .register(&mut socket, mio::Token(0), mio::Interest::WRITABLE)?;
    loop {
        check_connect_control_v1(control, deadline)?;
        let wait =
            PRODUCT_RELAY_CONTROL_POLL_V1.min(deadline.saturating_duration_since(Instant::now()));
        match poll.poll(&mut events, Some(wait)) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        }
        check_connect_control_v1(control, deadline)?;
        if events.is_empty() {
            continue;
        }
        if let Some(error) = socket.take_error()? {
            return Err(error);
        }
        match socket.peer_addr() {
            Ok(_) => {
                poll.registry().deregister(&mut socket)?;
                check_connect_control_v1(control, deadline)?;
                return Ok(socket.into());
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotConnected | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => return Err(error),
        }
    }
}

fn parse_endpoint_v1(endpoint: &str) -> Result<RelayEndpointV1> {
    if endpoint.len() > 2048
        || endpoint.chars().any(char::is_whitespace)
        || endpoint.contains('@')
        || endpoint.contains('#')
    {
        bail!("invalid or oversized relay endpoint");
    }
    let without_scheme = endpoint
        .strip_prefix("wss://")
        .context("relay endpoint must start with wss://")?;
    let mut split = without_scheme.splitn(2, '/');
    let authority = split.next().context("relay endpoint missing authority")?;
    let (host, port) = authority
        .rsplit_once(':')
        .context("relay endpoint must contain host:port")?;
    let port = port.parse::<u16>().context("parse relay endpoint port")?;
    let host = if host.starts_with('[') {
        let ip = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .context("invalid bracketed relay IPv6 host")?;
        ip.parse::<std::net::Ipv6Addr>()
            .context("invalid relay IPv6 address")?;
        ip
    } else {
        if host.contains([':', '[', ']']) {
            bail!("relay IPv6 address must be bracketed");
        }
        host
    };
    if host.is_empty() || host.len() > 253 || port == 0 {
        bail!("invalid relay host or port");
    }
    Ok(RelayEndpointV1 {
        host: host.into(),
        port,
        path: format!("/{}", split.next().unwrap_or("novovm")),
    })
}

fn build_tls_config_v1(
    trust: &ProductRelayTlsTrustV1,
    resolved_ip: std::net::IpAddr,
) -> Result<Arc<rustls::ClientConfig>> {
    validate_tls_trust_endpoint_v1(trust, resolved_ip)?;
    let mut roots = rustls::RootCertStore::empty();
    match trust {
        ProductRelayTlsTrustV1::NativeWebPki => {
            let native = rustls_native_certs::load_native_certs();
            if !native.errors.is_empty() {
                bail!("load native TLS roots: {:?}", native.errors);
            }
            for certificate in native.certs {
                roots.add(certificate).context("add native TLS root")?;
            }
            Ok(Arc::new(
                rustls::ClientConfig::builder_with_provider(tls_crypto_provider_v1())
                    .with_safe_default_protocol_versions()
                    .context("select native relay TLS protocol versions")?
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            ))
        }
        ProductRelayTlsTrustV1::ExplicitCa { certificate_path } => {
            let bytes = std::fs::read(certificate_path).with_context(|| {
                format!("read explicit relay CA: {}", certificate_path.display())
            })?;
            let certificates = CertificateDer::pem_slice_iter(bytes.as_slice())
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("parse explicit relay CA")?;
            for certificate in certificates {
                roots.add(certificate).context("add explicit relay CA")?;
            }
            Ok(Arc::new(
                rustls::ClientConfig::builder_with_provider(tls_crypto_provider_v1())
                    .with_safe_default_protocol_versions()
                    .context("select explicit relay TLS protocol versions")?
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            ))
        }
        ProductRelayTlsTrustV1::NodeKeyBoundEncrypted => Ok(Arc::new(
            rustls::ClientConfig::builder_with_provider(tls_crypto_provider_v1())
                .with_safe_default_protocol_versions()
                .context("select node-key relay TLS protocol versions")?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NodeKeyBoundVerifierV1))
                .with_no_client_auth(),
        )),
    }
}

fn validate_tls_trust_endpoint_v1(
    trust: &ProductRelayTlsTrustV1,
    resolved_ip: std::net::IpAddr,
) -> Result<()> {
    if matches!(trust, ProductRelayTlsTrustV1::NodeKeyBoundEncrypted) && !resolved_ip.is_loopback()
    {
        bail!(
            "node_key_bound_encrypted is restricted to loopback relay endpoints; non-loopback relay {resolved_ip} must use native_web_pki or explicit_ca"
        );
    }
    Ok(())
}

fn tls_crypto_provider_v1() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn websocket_upgrade_v1<S: Read + Write>(stream: &mut S, endpoint: &RelayEndpointV1) -> Result<()> {
    let key = fresh_websocket_key_v1();
    write!(
        stream,
        "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {}\r\n\r\n",
        endpoint.path, endpoint.authority_v1(), key, PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2
    )?;
    stream.flush()?;
    let response = read_http_headers_v1(stream)?;
    let mut lines = response.lines();
    let mut status = lines.next().unwrap_or_default().split_ascii_whitespace();
    match (status.next(), status.next()) {
        (Some("HTTP/1.1"), Some("101")) => {}
        // An authenticated gateway can remain up while its isolated relay is down.
        // Advance only to another configured, independently authenticated endpoint.
        (Some("HTTP/1.1"), Some("502" | "503" | "504")) => {
            return Err(ProductRelayEndpointUnavailableV1.into());
        }
        _ => bail!("relay rejected WebSocket upgrade"),
    }
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let expected = BASE64_STANDARD.encode(hasher.finalize());
    let mut accept = None;
    let mut protocol = None;
    let mut upgrade_websocket = false;
    let mut connection_upgrade = false;
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .context("malformed relay WebSocket response header")?;
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("Sec-WebSocket-Accept") {
            if accept.replace(value).is_some() {
                bail!("duplicate relay WebSocket accept response");
            }
        } else if name.eq_ignore_ascii_case("Sec-WebSocket-Protocol") {
            if protocol.replace(value).is_some() {
                bail!("duplicate relay WebSocket subprotocol response");
            }
        } else if name.eq_ignore_ascii_case("Upgrade") {
            upgrade_websocket |= value.split(',').any(|token| {
                token
                    .trim_matches([' ', '\t'])
                    .eq_ignore_ascii_case("websocket")
            });
        } else if name.eq_ignore_ascii_case("Connection") {
            connection_upgrade |= value.split(',').any(|token| {
                token
                    .trim_matches([' ', '\t'])
                    .eq_ignore_ascii_case("upgrade")
            });
        }
    }
    if !upgrade_websocket || !connection_upgrade {
        bail!("relay WebSocket upgrade response lacks required Upgrade/Connection tokens");
    }
    if accept != Some(expected.as_str()) {
        bail!("relay WebSocket accept mismatch");
    }
    if protocol != Some(PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2) {
        bail!("relay did not confirm required WebSocket subprotocol v2");
    }
    Ok(())
}

fn fresh_websocket_key_v1() -> String {
    let mut nonce = [0u8; 16];
    OsRng.fill_bytes(&mut nonce);
    BASE64_STANDARD.encode(nonce)
}

fn write_wire_v1<S: Write>(stream: &mut S, message: &ProductRelayWireMessageV1) -> Result<usize> {
    let payload = encode_message_v2(message)?;
    write_masked_frame_v1(stream, 0x2, &payload)?;
    Ok(payload.len())
}

fn write_masked_frame_v1<S: Write>(stream: &mut S, opcode: u8, payload: &[u8]) -> Result<()> {
    let frame = encode_masked_frame_v1(opcode, payload)?;
    stream.write_all(&frame)?;
    stream.flush()?;
    Ok(())
}

fn encode_masked_frame_v1(opcode: u8, payload: &[u8]) -> Result<Vec<u8>> {
    validate_websocket_payload_size_v1(opcode, payload.len())?;
    let mut mask = [0u8; 4];
    OsRng.fill_bytes(&mut mask);
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0f));
    match payload.len() {
        length if length <= 125 => frame.push(0x80 | length as u8),
        length if length <= u16::MAX as usize => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        }
        length => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(
        payload
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ mask[index % 4]),
    );
    Ok(frame)
}

fn read_buffered_frame_v1(
    stream: &mut rustls::StreamOwned<rustls::ClientConnection, ProductRelayDeadlineTcpStreamV1>,
    read_buffer: &mut Vec<u8>,
    read_buffer_offset: &mut usize,
    operation_deadline: Instant,
) -> Result<RelayClientFrameV1> {
    loop {
        stream
            .sock
            .ensure_frame_deadline_until_v1(operation_deadline)?;
        let unread = read_buffer
            .get(*read_buffer_offset..)
            .context("relay read buffer cursor is out of bounds")?;
        if let Some((frame, consumed)) = decode_buffered_frame_v1(unread)? {
            *read_buffer_offset = read_buffer_offset
                .checked_add(consumed)
                .context("relay read buffer cursor overflow")?;
            let buffered_next_frame = *read_buffer_offset < read_buffer.len();
            if !buffered_next_frame {
                read_buffer.clear();
                *read_buffer_offset = 0;
            } else if *read_buffer_offset >= 16 * 1024
                && *read_buffer_offset >= read_buffer.len().saturating_div(2)
            {
                read_buffer.drain(..*read_buffer_offset);
                *read_buffer_offset = 0;
            }
            stream.sock.finish_frame_v1(buffered_next_frame)?;
            return Ok(frame);
        }
        let mut chunk = [0u8; 16 * 1024];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            bail!("relay WebSocket stream closed");
        }
        read_buffer.extend_from_slice(&chunk[..read]);
        stream.sock.ensure_frame_deadline_v1()?;
    }
}

fn decode_buffered_frame_v1(bytes: &[u8]) -> Result<Option<(RelayClientFrameV1, usize)>> {
    if bytes.len() < 2 {
        return Ok(None);
    }
    if bytes[0] & 0x80 == 0 {
        bail!("fragmented relay WebSocket frames are unsupported");
    }
    if bytes[0] & 0x70 != 0 {
        bail!("relay WebSocket RSV bits are unsupported");
    }
    let opcode = bytes[0] & 0x0f;
    let masked = bytes[1] & 0x80 != 0;
    if masked {
        bail!("relay server WebSocket frames must not be masked");
    }
    let length_tag = bytes[1] & 0x7f;
    let mut cursor = 2usize;
    let length = match length_tag {
        126 => {
            if bytes.len() < cursor + 2 {
                return Ok(None);
            }
            let length = u16::from_be_bytes(bytes[cursor..cursor + 2].try_into().unwrap()) as u64;
            cursor += 2;
            length
        }
        127 => {
            if bytes.len() < cursor + 8 {
                return Ok(None);
            }
            let length = u64::from_be_bytes(bytes[cursor..cursor + 8].try_into().unwrap());
            cursor += 8;
            length
        }
        length => u64::from(length),
    };
    if length > PRODUCT_RELAY_MAX_WIRE_MESSAGE_BYTES_V1 as u64 {
        bail!("relay WebSocket frame too large");
    }
    validate_websocket_payload_size_v1(opcode, length as usize)?;
    let mask = if masked {
        if bytes.len() < cursor + 4 {
            return Ok(None);
        }
        let mask: [u8; 4] = bytes[cursor..cursor + 4].try_into().unwrap();
        cursor += 4;
        Some(mask)
    } else {
        None
    };
    let payload_len = usize::try_from(length).context("relay frame length exceeds usize")?;
    let frame_len = cursor
        .checked_add(payload_len)
        .context("relay frame length overflow")?;
    if bytes.len() < frame_len {
        return Ok(None);
    }
    let mut payload = bytes[cursor..frame_len].to_vec();
    if let Some(mask) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    let frame = match opcode {
        0x2 => RelayClientFrameV1::Binary(payload),
        0x9 => RelayClientFrameV1::Ping(payload),
        0xA => RelayClientFrameV1::Pong,
        0x8 => RelayClientFrameV1::Close,
        _ => bail!("unsupported relay WebSocket opcode"),
    };
    Ok(Some((frame, frame_len)))
}

fn read_frame_v1<S: Read>(stream: &mut S) -> Result<RelayClientFrameV1> {
    let mut header = [0u8; 2];
    stream.read_exact(&mut header)?;
    if header[0] & 0x80 == 0 {
        bail!("fragmented relay WebSocket frames are unsupported");
    }
    if header[0] & 0x70 != 0 {
        bail!("relay WebSocket RSV bits are unsupported");
    }
    let opcode = header[0] & 0x0f;
    let masked = header[1] & 0x80 != 0;
    if masked {
        bail!("relay server WebSocket frames must not be masked");
    }
    let mut length = (header[1] & 0x7f) as u64;
    if length == 126 {
        let mut extended = [0u8; 2];
        stream.read_exact(&mut extended)?;
        length = u16::from_be_bytes(extended) as u64;
    } else if length == 127 {
        let mut extended = [0u8; 8];
        stream.read_exact(&mut extended)?;
        length = u64::from_be_bytes(extended);
    }
    if length > PRODUCT_RELAY_MAX_WIRE_MESSAGE_BYTES_V1 as u64 {
        bail!("relay WebSocket frame too large");
    }
    validate_websocket_payload_size_v1(opcode, length as usize)?;
    let mask = if masked {
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask)?;
        Some(mask)
    } else {
        None
    };
    let mut payload = vec![0u8; length as usize];
    stream.read_exact(&mut payload)?;
    if let Some(mask) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    match opcode {
        0x2 => Ok(RelayClientFrameV1::Binary(payload)),
        0x9 => Ok(RelayClientFrameV1::Ping(payload)),
        0xA => Ok(RelayClientFrameV1::Pong),
        0x8 => Ok(RelayClientFrameV1::Close),
        _ => bail!("unsupported relay WebSocket opcode"),
    }
}

fn validate_websocket_payload_size_v1(opcode: u8, payload_len: usize) -> Result<()> {
    if payload_len > PRODUCT_RELAY_MAX_WIRE_MESSAGE_BYTES_V1 {
        bail!("relay WebSocket frame too large");
    }
    if opcode & 0x08 != 0 && payload_len > MAX_WEBSOCKET_CONTROL_FRAME_BYTES_V1 {
        bail!("relay WebSocket control frame exceeds 125 bytes");
    }
    Ok(())
}

fn read_http_headers_v1<S: Read>(stream: &mut S) -> Result<String> {
    let mut bytes = Vec::new();
    let mut one = [0u8; 1];
    while bytes.len() < 8192 {
        stream.read_exact(&mut one)?;
        bytes.push(one[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            return String::from_utf8(bytes).context("relay WebSocket headers are not UTF-8");
        }
    }
    bail!("relay WebSocket headers too large")
}

fn now_ms_v1() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn default_connect_timeout_ms_v1() -> u64 {
    10_000
}
fn default_read_timeout_ms_v1() -> u64 {
    30_000
}
fn default_tls_trust_v1() -> ProductRelayTlsTrustV1 {
    ProductRelayTlsTrustV1::NativeWebPki
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplex::product_relay_daemon::{
        run_fixture_relay_daemon_v1, ProductRelayDaemonConfigV1,
    };
    use crate::duplex::{
        peer_id_from_mldsa65_public_key_v1, NodeHandshakeResponderV1, NovoRudpTransportFrameKindV0,
        NovoRudpTransportFrameV0,
    };
    use std::{fs, net::TcpListener, thread};

    include!("product_relay_client_failure_tests.rs");

    #[test]
    fn endpoint_parser_preserves_ipv6_authority_without_dns() {
        let endpoint = parse_endpoint_v1("wss://[::1]:8443/novovm").unwrap();
        assert_eq!(endpoint.host, "::1");
        assert_eq!(endpoint.port, 8443);
        assert_eq!(endpoint.authority_v1(), "[::1]:8443");
        assert_eq!(endpoint.path, "/novovm");
        assert!(parse_endpoint_v1("wss://::1:8443/novovm").is_err());
        assert!(parse_endpoint_v1("wss://[invalid]:443/novovm").is_err());
        assert_eq!(
            parse_endpoint_v1("wss://relay.invalid:443/novovm")
                .unwrap()
                .authority_v1(),
            "relay.invalid:443"
        );
    }

    fn cancelling_control_v1(
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> ProductRelayClientControlV1 {
        ProductRelayClientControlV1::new(move || {
            if cancelled.load(Ordering::Acquire) {
                Err(io::Error::new(io::ErrorKind::Interrupted, "test cancelled"))
            } else {
                Ok(())
            }
        })
    }

    #[test]
    fn controlled_connect_cancels_real_stalled_tls_before_connect_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_cancel = Arc::clone(&cancelled);
        let (stop, stopping) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            // Real TLS ClientHello proves TCP connected before cancellation.
            assert!(socket.read(&mut [0; 4096]).unwrap() > 0);
            server_cancel.store(true, Ordering::Release);
            let _ = stopping.recv_timeout(Duration::from_secs(2));
        });
        let config = ProductRelayClientConfigV1 {
            endpoint: format!("wss://{address}/novovm"),
            expected_relay_peer_id: "novovm-mldsa65:control-test".into(),
            connect_timeout_ms: 5000,
            read_timeout_ms: 5000,
            tls_trust: ProductRelayTlsTrustV1::NodeKeyBoundEncrypted,
        };
        let start = Instant::now();
        let error = ProductRelayClientV1::connect_with_control(
            &TransportIdentity::from_bytes(&[195; 32]),
            &config,
            cancelling_control_v1(cancelled),
        )
        .err()
        .expect("cancelled TLS must fail");
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error));
        assert!(format!("{error:#}").contains("runtime control rejected"));
        let _ = stop.send(());
        server.join().unwrap();
    }

    #[test]
    fn controlled_dns_deadline_drops_late_result_without_connecting() {
        static SLOTS: AtomicUsize = AtomicUsize::new(0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (release, released) = mpsc::channel();
        let (started, worker_started) = mpsc::channel();
        let config = ProductRelayClientConfigV1 {
            endpoint: format!("wss://delayed.invalid:{}/novovm", address.port()),
            expected_relay_peer_id: "novovm-mldsa65:control-test".into(),
            connect_timeout_ms: 5000,
            read_timeout_ms: 5000,
            tls_trust: ProductRelayTlsTrustV1::NodeKeyBoundEncrypted,
        };
        let start = Instant::now();
        let control = ProductRelayClientControlV1::new(|| Ok(()))
            .with_connect_deadline(start + Duration::from_millis(80));
        let error = ProductRelayClientV1::connect_inner_v1(
            &TransportIdentity::from_bytes(&[196; 32]),
            &config,
            Some(control),
            &SLOTS,
            move |_host, _port| {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(2)).unwrap();
                Ok(vec![address])
            },
        )
        .err()
        .expect("DNS must consume connect budget");
        worker_started.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error));
        assert_eq!(SLOTS.load(Ordering::Acquire), 1);
        release.send(()).unwrap();
        let cleanup_deadline = Instant::now() + Duration::from_secs(1);
        while SLOTS.load(Ordering::Acquire) != 0 && Instant::now() < cleanup_deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(SLOTS.load(Ordering::Acquire), 0);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn silent_tcp_address_leaves_time_for_a_reachable_relay_address() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let reachable = listener.local_addr()?;
        let silent = SocketAddr::from(([127, 0, 0, 2], reachable.port()));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut attempts = Vec::new();
        let stream = connect_resolved_relay_v1(
            &[silent, reachable],
            &ProductRelayTlsTrustV1::NativeWebPki,
            None,
            deadline,
            |address, control, attempt_deadline| {
                attempts.push(address);
                if address == silent {
                    assert!(attempt_deadline < deadline);
                    thread::sleep(attempt_deadline.saturating_duration_since(Instant::now()));
                    return Err(io::ErrorKind::TimedOut.into());
                }
                assert_eq!(attempt_deadline, deadline);
                connect_tcp_controlled_v1(address, control, attempt_deadline)
            },
        )?;
        assert_eq!(attempts, [silent, reachable]);
        assert_eq!(stream.peer_addr()?, reachable);
        Ok(())
    }

    #[test]
    fn controlled_dns_worker_and_address_budgets_are_enforced() {
        static SLOTS: AtomicUsize = AtomicUsize::new(0);
        let permits: Vec<_> = (0..PRODUCT_RELAY_MAX_RESOLVERS_V1)
            .map(|_| ResolverPermitV1::acquire(&SLOTS).unwrap())
            .collect();
        let deadline = Instant::now() + Duration::from_secs(2);
        let error = resolve_controlled_v1(
            "bounded.invalid".into(),
            443,
            None,
            deadline,
            &SLOTS,
            |_, _| panic!("resolver must not start beyond worker cap"),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        // Literal addresses do not depend on or consume a resolver worker.
        assert_eq!(
            resolve_controlled_v1(
                "127.0.0.1".into(),
                443,
                None,
                deadline,
                &SLOTS,
                |_, _| panic!("IP literal must not resolve")
            )
            .unwrap()
            .len(),
            1
        );
        drop(permits);
        let addresses = resolve_controlled_v1(
            "bounded.invalid".into(),
            443,
            None,
            deadline,
            &SLOTS,
            |_, _| {
                Ok((1..=16)
                    .map(|port| SocketAddr::from(([127, 0, 0, 1], port)))
                    .collect())
            },
        )
        .unwrap();
        assert_eq!(addresses.len(), PRODUCT_RELAY_MAX_RESOLVED_ADDRESSES_V1);
    }

    #[test]
    fn controlled_pre_dns_cancellation_starts_no_worker_or_socket() {
        static SLOTS: AtomicUsize = AtomicUsize::new(0);
        let control = ProductRelayClientControlV1::new(|| {
            Err(io::Error::new(io::ErrorKind::TimedOut, "runtime deadline"))
        });
        let error = resolve_controlled_v1(
            "denied.invalid".into(),
            443,
            Some(&control),
            Instant::now() + Duration::from_secs(1),
            &SLOTS,
            |_, _| panic!("cancelled resolver must not start"),
        )
        .unwrap_err();
        assert_eq!(SLOTS.load(Ordering::Acquire), 0);
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error.into()));
    }

    #[test]
    fn controlled_socket_idle_read_cancellation_is_sticky() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut guarded =
            ProductRelayDeadlineTcpStreamV1::new(tcp, Instant::now() + Duration::from_secs(5))
                .unwrap();
        guarded.control = Some(cancelling_control_v1(Arc::clone(&cancelled)));
        let calls = Arc::clone(&guarded.test_io_calls);
        let canceller = thread::spawn(move || {
            while calls.load(Ordering::Acquire) == 0 {
                thread::yield_now();
            }
            thread::sleep(Duration::from_millis(10));
            cancelled.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let error = guarded.read(&mut [0; 1]).unwrap_err();
        canceller.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        let calls = guarded.test_io_calls.load(Ordering::Acquire);
        assert!(guarded.write(b"must not escape").is_err());
        assert_eq!(guarded.test_io_calls.load(Ordering::Acquire), calls);
    }

    #[test]
    fn controlled_socket_write_polling_preserves_partial_progress() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        socket2::SockRef::from(&tcp)
            .set_send_buffer_size(4096)
            .unwrap();
        tcp.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let payload = vec![0x95; 512 * 1024];
        let size = payload.len();
        let server = thread::spawn(move || {
            thread::sleep(Duration::from_millis(160));
            let mut received = vec![0; size];
            peer.read_exact(&mut received).unwrap();
            // The writer closes after submitting the exact remainder. EOF
            // proves no duplicate suffix arrived, without racing a try-read.
            assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
            received
        });
        let mut guarded =
            ProductRelayDeadlineTcpStreamV1::new(tcp, Instant::now() + Duration::from_secs(3))
                .unwrap();
        guarded.control = Some(ProductRelayClientControlV1::new(|| Ok(())));
        // OS send buffers may accept the whole payload, including on Windows.
        // Bound the FIRST real socket write deterministically; do not fake its
        // return value or assume buffer tuning forces platform backpressure.
        const PREFIX: usize = 137;
        guarded.test_short_write_limit = Some(PREFIX);
        let first = guarded.write(&payload).unwrap();
        assert!(first > 0 && first <= PREFIX);
        guarded.write_all(&payload[first..]).unwrap();
        assert!(guarded.test_io_calls.load(Ordering::Acquire) > 1);
        drop(guarded);
        assert_eq!(server.join().unwrap(), payload);
    }

    fn check_test_upgrade_response_v2(response: &str) -> Result<()> {
        struct Upgrade {
            request: Vec<u8>,
            response: std::io::Cursor<Vec<u8>>,
            template: String,
        }
        impl Write for Upgrade {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.request.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                let request = std::str::from_utf8(&self.request).unwrap();
                let key = request
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("Sec-WebSocket-Key")
                            .then(|| value.trim())
                    })
                    .unwrap();
                let mut hash = Sha1::new();
                hash.update(key.as_bytes());
                hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
                self.response = std::io::Cursor::new(
                    self.template
                        .replace("{accept}", &BASE64_STANDARD.encode(hash.finalize()))
                        .replace("{protocol}", PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2)
                        .into_bytes(),
                );
                Ok(())
            }
        }
        impl Read for Upgrade {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                self.response.read(bytes)
            }
        }
        let mut stream = Upgrade {
            request: Vec::new(),
            response: std::io::Cursor::new(Vec::new()),
            template: response.into(),
        };
        websocket_upgrade_v1(
            &mut stream,
            &parse_endpoint_v1("wss://127.0.0.1:443/novovm")?,
        )
    }

    const TEST_UPGRADE_RESPONSE_V2: &str = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: {protocol}\r\n\r\n";

    #[test]
    fn websocket_upgrade_only_gateway_outages_advance_the_relay_list() {
        for status in [
            "502", "503", "504", "401", "403", "404", "429", "5020", "500",
        ] {
            let reply = format!("HTTP/1.1 {status} Error\r\nContent-Length: 0\r\n\r\n");
            let err = check_test_upgrade_response_v2(&reply).unwrap_err();
            assert_eq!(
                err.is::<ProductRelayEndpointUnavailableV1>(),
                matches!(status, "502" | "503" | "504")
            );
        }
    }

    #[test]
    fn websocket_upgrade_rejects_status_prefix_accept_alias_suffix_duplicate_and_missing_tokens() {
        for response in [
            TEST_UPGRADE_RESPONSE_V2.replace("101 Switching", "1010 Switching"),
            TEST_UPGRADE_RESPONSE_V2.replace("Sec-WebSocket-Accept:", "X-Sec-WebSocket-Accept:"),
            TEST_UPGRADE_RESPONSE_V2.replace("{accept}\r\n", "{accept}suffix\r\n"),
            TEST_UPGRADE_RESPONSE_V2.replace(
                "Sec-WebSocket-Accept: {accept}\r\n",
                "Sec-WebSocket-Accept: {accept}\r\nsec-websocket-accept: {accept}\r\n",
            ),
            TEST_UPGRADE_RESPONSE_V2.replace("Upgrade: websocket", "Upgrade: h2c"),
            TEST_UPGRADE_RESPONSE_V2.replace("Connection: Upgrade", "Connection: keep-alive"),
        ] {
            assert!(
                check_test_upgrade_response_v2(&response).is_err(),
                "accepted invalid upgrade: {response}"
            );
        }
    }

    #[test]
    fn websocket_upgrade_accepts_case_insensitive_header_names_and_connection_tokens() {
        assert!(check_test_upgrade_response_v2(TEST_UPGRADE_RESPONSE_V2).is_ok());
        let response = TEST_UPGRADE_RESPONSE_V2
            .replace("Upgrade: websocket", "uPgRaDe: WebSocket")
            .replace("Connection: Upgrade", "cOnNeCtIoN: keep-alive,\tUpGrAdE")
            .replace(
                "Sec-WebSocket-Accept: {accept}",
                "sec-websocket-accept:\t{accept} \t",
            )
            .replace("Sec-WebSocket-Protocol:", "sec-websocket-protocol:");
        assert!(check_test_upgrade_response_v2(&response).is_ok());
    }

    #[test]
    fn client_websocket_length_boundaries_preserve_payload_and_next_frame() {
        for length in [125usize, 126, 127, 128, 65_535, 65_536] {
            let payload = vec![0x5a; length];
            let mut encoded = vec![0x82];
            match length {
                0..=125 => encoded.push(length as u8),
                126..=65_535 => {
                    encoded.push(126);
                    encoded.extend_from_slice(&(length as u16).to_be_bytes());
                }
                _ => {
                    encoded.push(127);
                    encoded.extend_from_slice(&(length as u64).to_be_bytes());
                }
            }
            encoded.extend_from_slice(&payload);
            let first_frame_len = encoded.len();
            encoded.extend_from_slice(&[0x82, 1, 0x42]);

            let mut stream = encoded.as_slice();
            assert!(
                matches!(
                    read_frame_v1(&mut stream).unwrap(),
                    RelayClientFrameV1::Binary(decoded) if decoded == payload
                ),
                "blocking decoder length {length}"
            );
            assert_eq!(stream, &[0x82, 1, 0x42]);
            let (frame, consumed) = decode_buffered_frame_v1(&encoded).unwrap().unwrap();
            assert_eq!(consumed, first_frame_len);
            assert!(
                matches!(
                    frame, RelayClientFrameV1::Binary(decoded) if decoded == payload
                ),
                "buffered decoder length {length}"
            );
        }
    }

    #[test]
    fn heartbeat_health_measures_response_and_silence_is_terminal() {
        let start = Instant::now();
        let mut health = RelayHeartbeatHealthV1::default();
        health.acknowledge(start).unwrap();
        assert_eq!(health.smoothed_response_ms, None);
        health.sent_at = Some(start);
        health
            .acknowledge(start + Duration::from_millis(80))
            .unwrap();
        assert_eq!(health.smoothed_response_ms, Some(80));
        health
            .acknowledge(start + Duration::from_millis(100))
            .unwrap();
        assert_eq!(health.smoothed_response_ms, Some(80));
        health.sent_at = Some(start + Duration::from_secs(2));
        health
            .acknowledge(start + Duration::from_millis(2160))
            .unwrap();
        assert_eq!(health.smoothed_response_ms, Some(90));
        health.sent_at = Some(start + Duration::from_secs(3));
        assert!(health.check(start + Duration::from_millis(17999)).is_ok());
        let error = health.check(start + Duration::from_secs(18)).unwrap_err();
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error));
        assert!(health.acknowledge(start + Duration::from_secs(18)).is_err());
        assert!(health.sent_at.is_some());
    }

    #[test]
    fn client_websocket_bounds_writes_and_rejects_masked_server_frames() {
        let first_key = fresh_websocket_key_v1();
        let second_key = fresh_websocket_key_v1();
        assert_ne!(first_key, second_key);
        assert_eq!(BASE64_STANDARD.decode(first_key).unwrap().len(), 16);

        let mut wire = Vec::new();
        let oversized = vec![0u8; PRODUCT_RELAY_MAX_WIRE_MESSAGE_BYTES_V1 + 1];
        assert!(write_masked_frame_v1(&mut wire, 0x2, &oversized)
            .unwrap_err()
            .to_string()
            .contains("too large"));
        assert!(write_masked_frame_v1(
            &mut wire,
            0x9,
            &[0u8; MAX_WEBSOCKET_CONTROL_FRAME_BYTES_V1 + 1],
        )
        .unwrap_err()
        .to_string()
        .contains("control frame"));

        let mut masked_server_frame = Vec::new();
        write_masked_frame_v1(&mut masked_server_frame, 0x2, b"server").unwrap();
        assert!(decode_buffered_frame_v1(&masked_server_frame)
            .unwrap_err()
            .to_string()
            .contains("must not be masked"));
    }

    #[test]
    fn node_key_bound_tls_is_loopback_only_before_connect() {
        let identity = TransportIdentity::from_bytes(&[140; 32]);
        let config = ProductRelayClientConfigV1 {
            endpoint: "wss://192.0.2.1:443/novovm".into(),
            expected_relay_peer_id: "novovm-mldsa65:test-relay".into(),
            connect_timeout_ms: 60_000,
            read_timeout_ms: 1_000,
            tls_trust: ProductRelayTlsTrustV1::NodeKeyBoundEncrypted,
        };
        let error = ProductRelayClientV1::connect(&identity, &config)
            .err()
            .expect("non-loopback node-key-only TLS must fail before TCP connect");
        let message = error.to_string();
        assert!(message.contains("restricted to loopback"));
        assert!(message.contains("native_web_pki"));
        assert!(message.contains("explicit_ca"));

        let trust = ProductRelayTlsTrustV1::NodeKeyBoundEncrypted;
        assert!(build_tls_config_v1(&trust, "127.0.0.1".parse().unwrap()).is_ok());
        assert!(build_tls_config_v1(&trust, "::1".parse().unwrap()).is_ok());
        assert!(validate_tls_trust_endpoint_v1(
            &ProductRelayTlsTrustV1::NativeWebPki,
            "192.0.2.1".parse().unwrap(),
        )
        .is_ok());
        assert!(validate_tls_trust_endpoint_v1(
            &ProductRelayTlsTrustV1::ExplicitCa {
                certificate_path: "unused-in-validation.pem".into(),
            },
            "192.0.2.1".parse().unwrap(),
        )
        .is_ok());
    }

    #[test]
    fn client_handshake_deadline_is_not_reset_by_byte_progress() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            for byte in 0u8..8 {
                if socket.write_all(&[byte]).is_err() {
                    break;
                }
                let _ = socket.flush();
                thread::sleep(Duration::from_millis(15));
            }
        });
        let tcp = TcpStream::connect(address).unwrap();
        tcp.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut guarded =
            ProductRelayDeadlineTcpStreamV1::new(tcp, Instant::now() + Duration::from_millis(35))
                .unwrap();
        let mut bytes = [0u8; 8];
        let error = guarded.read_exact(&mut bytes).unwrap_err();
        // If the last syscall returned bytes as its budget expired, those
        // bytes are preserved and read_exact sees the sticky terminal error
        // on its next read instead of losing already-consumed input.
        if error.kind() != io::ErrorKind::TimedOut {
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            assert!(error
                .get_ref()
                .is_some_and(|inner| inner.is::<ProductRelayTerminalErrorV1>()));
        }
        assert!(error.to_string().contains("absolute handshake deadline"));
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error.into()));
        drop(guarded);
        server.join().unwrap();
    }

    #[test]
    fn handshake_read_exact_keeps_partial_bytes_across_idle_socket_timeouts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        let server = thread::spawn(move || {
            peer.write_all(b"a").unwrap();
            thread::sleep(Duration::from_millis(40));
            peer.write_all(b"bcd").unwrap();
        });
        let mut guarded =
            ProductRelayDeadlineTcpStreamV1::new(tcp, Instant::now() + Duration::from_secs(2))
                .unwrap();
        let mut bytes = [0; 4];
        let result = guarded.read_exact(&mut bytes);
        server.join().unwrap();
        result.unwrap();
        assert_eq!(&bytes, b"abcd");
        assert_eq!(guarded.inner.read_timeout().unwrap(), guarded.read_timeout);
    }

    #[test]
    fn delayed_tls_upgrade_and_forward_outcome_outlive_idle_polls_without_desync() {
        let fixture = delayed_test_relay_v1(|stream| {
            let (message, wire_bytes) = read_test_client_wire_v1(stream)?;
            let ProductRelayWireMessageV1::PeerHandshake {
                target_peer_id,
                handshake: RelayPeerHandshakeV1::Offer(offer),
            } = message
            else {
                bail!("test relay expected exactly one peer handshake offer");
            };
            // Both an ordinary event and a control frame precede the correlated outcome.
            write_fragmented_test_server_wire_v1(stream, &ProductRelayWireMessageV1::HeartbeatAck)?;
            stream.write_all(&[0x8a, 0])?;
            stream.flush()?;
            write_fragmented_test_server_wire_v1(
                stream,
                &ProductRelayWireMessageV1::ForwardOutcome(RelayForwardOutcomeV1 {
                    disposition: RelayForwardDispositionV1::Forwarded,
                    source_peer_id: offer.initiator_peer_id,
                    target_peer_id,
                    forwarded: true,
                    queued: false,
                    payload_treated_opaque: true,
                    envelope_session_id: None,
                    envelope_sequence: None,
                    admitted_wire_bytes: wire_bytes,
                }),
            )
        });
        let identity = TransportIdentity::from_bytes(&[203; 32]);
        let mut client = ProductRelayClientV1::connect(&identity, &fixture.config).unwrap();
        // Kernels may round socket timeouts (for example 10ms to 12ms).
        // Verify restoration to the effective baseline, not the requested duration.
        let original_read_timeout = client.stream.sock.inner.read_timeout().unwrap();
        let original_write_timeout = client.stream.sock.inner.write_timeout().unwrap();
        let target = peer_id_from_mldsa65_public_key_v1(
            TransportIdentity::from_bytes(&[204; 32]).public_key(),
        );
        let initiator =
            NodeHandshakeInitiatorV1::start(&identity, target.clone(), now_ms_v1(), 5_000).unwrap();
        let result = client.send_peer_handshake_with_outcome_v1(
            target,
            RelayPeerHandshakeV1::Offer(initiator.offer().clone()),
        );
        assert_eq!(
            result.unwrap().disposition,
            RelayForwardDispositionV1::Forwarded
        );
        assert!(!client.stream.sock.retry_idle_reads);
        assert!(client.stream.sock.read_operation_deadline.is_none());
        assert_eq!(
            client.recv_event().unwrap(),
            ProductRelayClientEventV1::HeartbeatAck
        );
        assert_eq!(client.pending_event_bytes, 0);
        let started = Instant::now();
        let idle = client.recv_event().unwrap_err();
        assert!(product_relay_client_read_is_idle_timeout_v1(&idle));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(client.stream.sock.frame_deadline.is_none());
        assert_eq!(
            client.stream.sock.inner.read_timeout().unwrap(),
            original_read_timeout
        );
        assert_eq!(
            client.stream.sock.inner.write_timeout().unwrap(),
            original_write_timeout
        );
        drop(client);
        fixture.finish();
    }

    #[test]
    fn outcome_absolute_timeout_is_terminal_and_restores_idle_read_scope() {
        let fixture = delayed_test_relay_v1(|_| Ok(()));
        let mut client = ProductRelayClientV1::connect(
            &TransportIdentity::from_bytes(&[205; 32]),
            &fixture.config,
        )
        .unwrap();
        // Kernels may round socket timeouts (for example 10ms to 12ms).
        // Verify restoration to the effective baseline, not the requested duration.
        let original_read_timeout = client.stream.sock.inner.read_timeout().unwrap();
        let deadline = Instant::now() + Duration::from_millis(80);
        let error = client
            .wait_for_forward_outcome_until_v1("source", "target", None, None, 0, deadline)
            .unwrap_err();
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error));
        assert!(error.to_string().contains("absolute deadline"));
        assert!(!client.stream.sock.retry_idle_reads);
        assert!(client.stream.sock.read_operation_deadline.is_none());
        assert!(client.stream.sock.frame_deadline.is_none());
        assert_eq!(
            client.stream.sock.inner.read_timeout().unwrap(),
            original_read_timeout
        );
        // Restoring the scoped deadline must not revive a terminal operation.
        assert!(!product_relay_client_read_is_idle_timeout_v1(
            &client.recv_event().unwrap_err()
        ));
        drop(client);
        fixture.finish();
    }

    #[test]
    fn partial_inbound_frame_deadline_survives_idle_and_outbound_heartbeat() {
        let fixture = delayed_test_relay_v1(|stream| {
            stream.write_all(&[0x82, 126, 0, 200, b'{'])?;
            stream.flush()?;
            Ok(())
        });
        let mut client = ProductRelayClientV1::connect(
            &TransportIdentity::from_bytes(&[206; 32]),
            &fixture.config,
        )
        .unwrap();
        let receive_deadline = Instant::now() + Duration::from_secs(3);
        while client.read_buffer.is_empty() {
            let error = client.recv_event().unwrap_err();
            assert!(product_relay_client_read_is_idle_timeout_v1(&error));
            assert!(
                Instant::now() < receive_deadline,
                "partial fixture frame did not arrive"
            );
        }
        assert_eq!(client.read_buffer, [0x82, 126, 0, 200, b'{']);
        let frame_deadline = client.stream.sock.frame_deadline.unwrap();
        assert!(product_relay_client_read_is_idle_timeout_v1(
            &client.recv_event().unwrap_err()
        ));
        assert_eq!(client.stream.sock.frame_deadline, Some(frame_deadline));
        client.heartbeat().unwrap();
        assert_eq!(client.stream.sock.frame_deadline, Some(frame_deadline));
        assert!(client.stream.sock.write_deadline.is_none());
        assert_eq!(
            client.stream.sock.inner.write_timeout().unwrap(),
            client.stream.sock.write_timeout
        );

        // Deterministically expire the same partial-frame budget without a 10 s sleep.
        let expired = Instant::now() - Duration::from_millis(1);
        client.stream.sock.frame_deadline = Some(expired);
        let error = client
            .wait_for_forward_outcome_until_v1(
                "source",
                "target",
                None,
                None,
                0,
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap_err();
        assert!(error.to_string().contains("absolute frame deadline"));
        assert!(!product_relay_client_read_is_idle_timeout_v1(&error));
        assert!(
            client.heartbeat().is_err(),
            "outbound traffic must not revive an expired inbound frame"
        );
        assert_eq!(client.stream.sock.frame_deadline, Some(expired));
        assert_eq!(client.read_buffer, [0x82, 126, 0, 200, b'{']);
        assert!(!client.stream.sock.retry_idle_reads);
        assert!(client.stream.sock.read_operation_deadline.is_none());
        drop(client);
        fixture.finish();
    }

    type TestRelayTlsStreamV1 = rustls::StreamOwned<rustls::ServerConnection, TcpStream>;

    #[test]
    fn real_tls_upgrade_rejects_missing_duplicate_or_other_subprotocol_before_identity() {
        let accepted = PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2;
        for headers in [
            String::new(),
            "Sec-WebSocket-Protocol: novovm.relay.binary.v1\r\n".into(),
            format!("Sec-WebSocket-Protocol: {accepted}, another\r\n"),
            format!("Sec-WebSocket-Protocol: {accepted}\r\nsec-websocket-protocol: {accepted}\r\n"),
            format!("Sec-WebSocket-Protocol: \"{accepted}\"\r\n"),
        ] {
            let fixture = delayed_test_relay_with_upgrade_v2(
                ProductRelayWireMessageV1::DeliveryWindowV1 {
                    max_unconsumed: PRODUCT_RELAY_DELIVERY_WINDOW_V1,
                },
                true,
                headers,
                true,
                |_| bail!("identity handshake was reached after unsupported subprotocol"),
            );
            let error = ProductRelayClientV1::connect(
                &TransportIdentity::from_bytes(&[211; 32]),
                &fixture.config,
            )
            .err()
            .expect("upgrade must fail before sending an identity offer");
            assert!(error.to_string().contains("subprotocol"));
            fixture.finish();
        }
    }

    #[test]
    fn real_wss_compact_session_rejects_legacy_json_delivery_for_both_client_apis() {
        for incremental in [false, true] {
            let legacy = serde_json::to_vec(&test_window_deliveries_v1().remove(0)).unwrap();
            let fixture = delayed_test_relay_v1(move |stream| {
                let mut frame = vec![0x82, 126];
                frame.extend_from_slice(&u16::try_from(legacy.len())?.to_be_bytes());
                frame.extend_from_slice(&legacy);
                stream.write_all(&frame)?;
                stream.flush()?;
                Ok(())
            });
            let mut client = ProductRelayClientV1::connect(
                &TransportIdentity::from_bytes(&[211; 32]),
                &fixture.config,
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            if incremental {
                let mut pipeline = client.into_pipeline().unwrap();
                loop {
                    match pipeline.poll() {
                        Err(error) => {
                            assert!(format!("{error:#}").contains("decode relay event"));
                            break;
                        }
                        Ok(pipeline::PipelineProgress::Event(_)) => {
                            panic!("legacy JSON Delivery escaped compact decoder")
                        }
                        Ok(pipeline::PipelineProgress::Idle) => pipeline.wait().unwrap(),
                        Ok(_) => {}
                    }
                    assert!(Instant::now() < deadline, "legacy JSON rejection timed out");
                }
                assert!(pipeline.try_heartbeat().is_err());
                drop(pipeline);
            } else {
                loop {
                    match client.recv_event() {
                        Err(error) if product_relay_client_read_is_idle_timeout_v1(&error) => {}
                        Err(error) => {
                            assert!(format!("{error:#}").contains("decode relay event"));
                            break;
                        }
                        Ok(_) => panic!("legacy JSON Delivery escaped compact decoder"),
                    }
                    assert!(Instant::now() < deadline, "legacy JSON rejection timed out");
                }
                assert!(client.heartbeat().is_err());
                drop(client);
            }
            fixture.finish();
        }
    }

    #[test]
    fn delivery_window_negotiation_rejects_wrong_size_and_legacy_messages() {
        for advertisement in [
            ProductRelayWireMessageV1::DeliveryWindowV1 { max_unconsumed: 14 },
            ProductRelayWireMessageV1::DeliveryWindowV1 { max_unconsumed: 16 },
            ProductRelayWireMessageV1::HeartbeatAck,
        ] {
            let fixture = delayed_test_relay_with_window_v1(advertisement, false, |_| Ok(()));
            let error = ProductRelayClientV1::connect(
                &TransportIdentity::from_bytes(&[211; 32]),
                &fixture.config,
            )
            .err()
            .expect("unsupported delivery window must fail closed");
            assert!(error.to_string().contains("supported delivery window v1"));
            fixture.finish();
        }
    }

    pub(super) fn test_window_deliveries_v1() -> Vec<ProductRelayWireMessageV1> {
        let source = TransportIdentity::from_bytes(&[210; 32]);
        let target = TransportIdentity::from_bytes(&[211; 32]);
        let source_id = peer_id_from_mldsa65_public_key_v1(source.public_key());
        let target_id = peer_id_from_mldsa65_public_key_v1(target.public_key());
        let now = now_ms_v1();
        let initiator =
            NodeHandshakeInitiatorV1::start(&source, target_id.clone(), now, 30_000).unwrap();
        let offer = initiator.offer().clone();
        let responder = NodeHandshakeResponderV1::respond(
            &offer,
            &target,
            now,
            30_000,
            &mut HandshakeReplayCacheV1::default(),
        )
        .unwrap();
        let mut channel = initiator
            .complete(
                responder.response(),
                now,
                &mut HandshakeReplayCacheV1::default(),
            )
            .unwrap();
        (0..14)
            .map(|sequence| {
                if sequence % 2 == 0 {
                    let frame = NovoRudpTransportFrameV0::new(
                        NovoRudpTransportFrameKindV0::Data,
                        [212; 16],
                        sequence,
                        0,
                        0,
                        0,
                        sequence.to_le_bytes().to_vec(),
                    );
                    ProductRelayWireMessageV1::Delivery(OpaqueRelayDeliveryV1 {
                        source_peer_id: source_id.clone(),
                        target_peer_id: target_id.clone(),
                        received_at_ms: now,
                        envelope: channel.seal_novorudp_frame(&frame).unwrap(),
                    })
                } else {
                    ProductRelayWireMessageV1::PeerHandshakeDelivery(RelayPeerHandshakeDeliveryV1 {
                        source_peer_id: source_id.clone(),
                        target_peer_id: target_id.clone(),
                        received_at_ms: now,
                        handshake: RelayPeerHandshakeV1::Offer(offer.clone()),
                    })
                }
            })
            .collect()
    }

    #[test]
    fn real_wss_multiple_forwards_progress_before_first_outcome() {
        let envelopes: Vec<_> = test_window_deliveries_v1()
            .into_iter()
            .filter_map(|wire| match wire {
                ProductRelayWireMessageV1::Delivery(delivery) => Some(delivery.envelope),
                _ => None,
            })
            .collect();
        let expected = envelopes.clone();
        let fixture = delayed_test_relay_v1(move |stream| {
            let mut outcomes = Vec::new();
            for expected in expected {
                let (ProductRelayWireMessageV1::Data(actual), wire_bytes) =
                    read_test_client_wire_v1(stream)?
                else {
                    bail!("expected original encrypted data before releasing any outcome");
                };
                assert_eq!(actual, expected);
                outcomes.push(RelayForwardOutcomeV1 {
                    disposition: RelayForwardDispositionV1::Forwarded,
                    source_peer_id: actual.sender_peer_id,
                    target_peer_id: actual.recipient_peer_id,
                    forwarded: true,
                    queued: false,
                    payload_treated_opaque: true,
                    envelope_session_id: Some(actual.session_id),
                    envelope_sequence: Some(actual.sequence),
                    admitted_wire_bytes: wire_bytes,
                });
            }
            for outcome in outcomes.into_iter().rev() {
                write_fragmented_test_server_wire_v1(
                    stream,
                    &ProductRelayWireMessageV1::ForwardOutcome(outcome),
                )?;
            }
            Ok(())
        });
        let client = ProductRelayClientV1::connect(
            &TransportIdentity::from_bytes(&[210; 32]),
            &fixture.config,
        )
        .unwrap();
        let mut pipeline = client.into_pipeline().unwrap();
        let mut envelopes = envelopes.into_iter().peekable();
        let mut completed = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while completed.len() != 7 {
            assert!(
                Instant::now() < deadline,
                "pipeline stalled before all correlated outcomes"
            );
            if pipeline.can_submit() {
                if let Some(envelope) = envelopes.next() {
                    assert!(pipeline.try_submit_envelope(envelope).unwrap().is_some());
                }
            }
            match pipeline.poll().unwrap() {
                pipeline::PipelineProgress::Forward { ticket, outcome } => {
                    assert_eq!(outcome.disposition, RelayForwardDispositionV1::Forwarded);
                    completed.push(ticket);
                }
                pipeline::PipelineProgress::Idle => pipeline.wait().unwrap(),
                pipeline::PipelineProgress::Progress => {}
                other => panic!("unexpected pipeline event {other:?}"),
            }
        }
        assert_eq!(completed, [6, 5, 4, 3, 2, 1, 0]);
        drop(pipeline);
        fixture.finish();
    }

    #[test]
    fn delivery_window_consumes_returned_events_not_outcome_wait_buffering() {
        let deliveries = test_window_deliveries_v1();
        let fixture = delayed_test_relay_v1(move |stream| {
            let (message, wire_bytes) = read_test_client_wire_v1(stream)?;
            let ProductRelayWireMessageV1::PeerHandshake {
                target_peer_id,
                handshake: RelayPeerHandshakeV1::Offer(offer),
            } = message
            else {
                bail!("expected peer offer before the outcome wait");
            };
            write_fragmented_test_server_wire_v1(stream, &ProductRelayWireMessageV1::HeartbeatAck)?;
            for message in &deliveries[..7] {
                write_fragmented_test_server_wire_v1(stream, message)?;
            }
            write_fragmented_test_server_wire_v1(
                stream,
                &ProductRelayWireMessageV1::ForwardOutcome(RelayForwardOutcomeV1 {
                    disposition: RelayForwardDispositionV1::Forwarded,
                    source_peer_id: offer.initiator_peer_id,
                    target_peer_id,
                    forwarded: true,
                    queued: false,
                    payload_treated_opaque: true,
                    envelope_session_id: None,
                    envelope_sequence: None,
                    admitted_wire_bytes: wire_bytes,
                }),
            )?;
            assert!(matches!(
                read_test_client_wire_v1(stream)?.0,
                ProductRelayWireMessageV1::DeliveryConsumedV1 { through: 7 }
            ));
            for message in &deliveries[7..] {
                write_fragmented_test_server_wire_v1(stream, message)?;
            }
            assert!(matches!(
                read_test_client_wire_v1(stream)?.0,
                ProductRelayWireMessageV1::DeliveryConsumedV1 { through: 14 }
            ));
            Ok(())
        });
        let identity = TransportIdentity::from_bytes(&[211; 32]);
        let mut client = ProductRelayClientV1::connect(&identity, &fixture.config).unwrap();
        let target = peer_id_from_mldsa65_public_key_v1(
            TransportIdentity::from_bytes(&[210; 32]).public_key(),
        );
        let offer = NodeHandshakeInitiatorV1::start(&identity, target.clone(), now_ms_v1(), 30_000)
            .unwrap();
        client
            .send_peer_handshake_with_outcome_v1(
                target,
                RelayPeerHandshakeV1::Offer(offer.offer().clone()),
            )
            .unwrap();
        assert_eq!(client.delivery_consumed, 0);
        assert_eq!(client.delivery_consumed_reported, 0);
        assert_eq!(client.pending_events.len(), 8);
        // An outbound queue notification must not overtake already decoded
        // inbound work or return transport credits merely because it fired.
        client.read_waker().wake_by_ref();
        assert_eq!(
            client.recv_event().unwrap(),
            ProductRelayClientEventV1::HeartbeatAck
        );
        assert_eq!(client.delivery_consumed, 0);
        for expected in 1..=14 {
            client.read_waker().wake_by_ref();
            if expected <= 7 {
                assert!(client.has_buffered_events());
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match client.recv_event() {
                    Ok(
                        ProductRelayClientEventV1::Delivery(_)
                        | ProductRelayClientEventV1::PeerHandshake(_),
                    ) => break,
                    Err(error)
                        if product_relay_client_read_is_idle_timeout_v1(&error)
                            && Instant::now() < deadline => {}
                    other => panic!("expected a bounded delivery: {other:?}"),
                }
            }
            assert_eq!(client.delivery_consumed, expected);
            assert_eq!(client.delivery_consumed_reported, expected / 7 * 7);
        }
        assert!(client.pending_events.is_empty());
        assert_eq!(client.pending_event_bytes, 0);
        drop(client);
        fixture.finish();
    }

    #[test]
    fn prefetched_inbound_deadline_is_not_reset_by_outbound_completion() {
        let fixture = delayed_test_relay_v1(|_| Ok(()));
        let mut client = ProductRelayClientV1::connect(
            &TransportIdentity::from_bytes(&[212; 32]),
            &fixture.config,
        )
        .unwrap();
        let now = Instant::now();
        client
            .stream
            .sock
            .retain_read_ahead_deadline_v1(Some(now - Duration::from_secs(8)))
            .unwrap();
        let original = client.stream.sock.frame_deadline;
        assert_eq!(original, Some(now + Duration::from_secs(2)));
        client.stream.sock.begin_authenticated_write_v1().unwrap();
        client.stream.sock.finish_authenticated_write_v1().unwrap();
        client
            .stream
            .sock
            .retain_read_ahead_deadline_v1(Some(now))
            .unwrap();
        assert_eq!(client.stream.sock.frame_deadline, original);
        assert!(client
            .stream
            .sock
            .retain_read_ahead_deadline_v1(Some(now - Duration::from_secs(11)))
            .is_err());
        assert!(client.stream.sock.terminal_error.is_some());
        assert!(client.heartbeat().is_err());
        drop(client);
        fixture.finish();
    }

    #[test]
    fn delivery_window_credit_write_failure_and_counter_overflow_are_terminal() {
        for overflow in [false, true] {
            let fixture = delayed_test_relay_v1(|_| Ok(()));
            let mut client = ProductRelayClientV1::connect(
                &TransportIdentity::from_bytes(&[211; 32]),
                &fixture.config,
            )
            .unwrap();
            client.delivery_consumed = if overflow { u64::MAX } else { 6 };
            if !overflow {
                client.stream.sock.test_write_fault = Some(ProductRelayClientWriteFaultV1::Timeout);
            }
            let ProductRelayWireMessageV1::Delivery(delivery) =
                test_window_deliveries_v1().remove(0)
            else {
                unreachable!()
            };
            assert!(client
                .record_consumed_delivery_v1(&ProductRelayClientEventV1::Delivery(delivery))
                .is_err());
            assert_eq!(client.delivery_consumed_reported, 0);
            assert!(client.stream.sock.terminal_error.is_some());
            assert!(client.recv_event().is_err());
            assert!(client.heartbeat().is_err());
            drop(client);
            fixture.finish();
        }
    }

    pub(super) struct DelayedTestRelayV1 {
        pub(super) config: ProductRelayClientConfigV1,
        stop: std::sync::mpsc::Sender<()>,
        server: Option<thread::JoinHandle<Result<()>>>,
    }

    impl DelayedTestRelayV1 {
        pub(super) fn finish(mut self) {
            let _ = self.stop.send(());
            self.server.take().unwrap().join().unwrap().unwrap();
        }
    }

    impl Drop for DelayedTestRelayV1 {
        fn drop(&mut self) {
            let _ = self.stop.send(());
            if let Some(server) = self.server.take() {
                let _ = server.join();
            }
        }
    }

    pub(super) fn delayed_test_relay_v1(
        after_handshake: impl FnOnce(&mut TestRelayTlsStreamV1) -> Result<()> + Send + 'static,
    ) -> DelayedTestRelayV1 {
        delayed_test_relay_with_window_v1(
            ProductRelayWireMessageV1::DeliveryWindowV1 {
                max_unconsumed: PRODUCT_RELAY_DELIVERY_WINDOW_V1,
            },
            true,
            after_handshake,
        )
    }

    fn delayed_test_relay_with_window_v1(
        advertised_window: ProductRelayWireMessageV1,
        expect_confirmation: bool,
        after_handshake: impl FnOnce(&mut TestRelayTlsStreamV1) -> Result<()> + Send + 'static,
    ) -> DelayedTestRelayV1 {
        delayed_test_relay_with_upgrade_v2(
            advertised_window,
            expect_confirmation,
            format!("Sec-WebSocket-Protocol: {PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2}\r\n"),
            false,
            after_handshake,
        )
    }

    fn delayed_test_relay_with_upgrade_v2(
        advertised_window: ProductRelayWireMessageV1,
        expect_confirmation: bool,
        protocol_headers: String,
        reject_before_identity: bool,
        after_handshake: impl FnOnce(&mut TestRelayTlsStreamV1) -> Result<()> + Send + 'static,
    ) -> DelayedTestRelayV1 {
        let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let server_config = rustls::ServerConfig::builder_with_provider(tls_crypto_provider_v1())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(certificate.serialize_der().unwrap())],
                rustls::pki_types::PrivateKeyDer::Pkcs8(
                    rustls::pki_types::PrivatePkcs8KeyDer::from(
                        certificate.serialize_private_key_der(),
                    ),
                ),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("wss://{}/novovm", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let relay_identity = TransportIdentity::from_bytes(&[202; 32]);
        let relay_peer_id = peer_id_from_mldsa65_public_key_v1(relay_identity.public_key());
        let (stop, stopping) = std::sync::mpsc::channel();
        let server = thread::spawn(move || -> Result<()> {
            let accept_deadline = Instant::now() + Duration::from_secs(5);
            let tcp = loop {
                match listener.accept() {
                    Ok((tcp, _)) => break tcp,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if stopping.try_recv().is_ok() || Instant::now() >= accept_deadline {
                            bail!("test relay stopped before connect");
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => return Err(error.into()),
                }
            };
            // Windows can inherit nonblocking mode from the listening socket.
            // This fixture uses blocking rustls I/O with bounded socket timeouts.
            tcp.set_nonblocking(false)?;
            tcp.set_read_timeout(Some(Duration::from_secs(3)))?;
            tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
            tcp.set_nodelay(true)?;
            // Delay the first TLS response beyond the configured 10 ms idle poll.
            thread::sleep(Duration::from_millis(40));
            let mut stream = rustls::StreamOwned::new(
                rustls::ServerConnection::new(Arc::new(server_config))?,
                tcp,
            );
            let request = read_http_headers_v1(&mut stream)?;
            let offered_protocols: Vec<_> = request
                .lines()
                .filter_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("Sec-WebSocket-Protocol")
                        .then(|| value.trim())
                })
                .collect();
            assert_eq!(offered_protocols, [PRODUCT_RELAY_WEBSOCKET_SUBPROTOCOL_V2]);
            let key = request
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("Sec-WebSocket-Key")
                        .then(|| value.trim())
                })
                .context("missing test WebSocket key")?;
            let mut hasher = Sha1::new();
            hasher.update(key.as_bytes());
            hasher.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
            let response = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n{protocol_headers}\r\n", BASE64_STANDARD.encode(hasher.finalize()));
            stream.write_all(&response.as_bytes()[..8])?;
            stream.flush()?;
            thread::sleep(Duration::from_millis(40));
            stream.write_all(&response.as_bytes()[8..])?;
            stream.flush()?;
            if reject_before_identity {
                // Observe the real TLS peer close, not a timeout or a skipped
                // server read: no identity offer or business byte may escape.
                return match stream.read(&mut [0u8; 1]) {
                    Ok(0) => Ok(()),
                    Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => Ok(()),
                    other => bail!("client did not close before identity offer after rejected subprotocol: {other:?}"),
                };
            }
            let (ProductRelayWireMessageV1::HandshakeOffer(offer), _) =
                read_test_client_wire_v1(&mut stream)?
            else {
                bail!("test relay expected a signed handshake offer");
            };
            let responder = NodeHandshakeResponderV1::respond(
                &offer,
                &relay_identity,
                now_ms_v1(),
                30_000,
                &mut HandshakeReplayCacheV1::default(),
            )?;
            write_fragmented_test_server_wire_v1(
                &mut stream,
                &ProductRelayWireMessageV1::HandshakeResponse(responder.response().clone()),
            )?;
            write_fragmented_test_server_wire_v1(&mut stream, &advertised_window)?;
            if expect_confirmation {
                let (confirmation, _) = read_test_client_wire_v1(&mut stream)?;
                if !matches!(
                    confirmation,
                    ProductRelayWireMessageV1::DeliveryConsumedV1 { through: 0 }
                ) {
                    bail!("test relay expected delivery window confirmation");
                }
            }
            after_handshake(&mut stream)?;
            let _ = stopping.recv_timeout(Duration::from_secs(5));
            Ok(())
        });
        DelayedTestRelayV1 {
            config: ProductRelayClientConfigV1 {
                endpoint,
                expected_relay_peer_id: relay_peer_id,
                connect_timeout_ms: 5_000,
                read_timeout_ms: 10,
                tls_trust: ProductRelayTlsTrustV1::NodeKeyBoundEncrypted,
            },
            stop,
            server: Some(server),
        }
    }

    pub(super) fn read_test_client_wire_v1(
        stream: &mut TestRelayTlsStreamV1,
    ) -> Result<(ProductRelayWireMessageV1, usize)> {
        let mut header = [0; 2];
        stream.read_exact(&mut header)?;
        if header[0] != 0x82 || header[1] & 0x80 == 0 {
            bail!("test relay requires a masked binary client frame");
        }
        let length = match header[1] & 0x7f {
            126 => {
                let mut length = [0; 2];
                stream.read_exact(&mut length)?;
                usize::from(u16::from_be_bytes(length))
            }
            127 => {
                let mut length = [0; 8];
                stream.read_exact(&mut length)?;
                let length = usize::try_from(u64::from_be_bytes(length))?;
                if length > PRODUCT_RELAY_MAX_WIRE_MESSAGE_BYTES_V1 {
                    bail!("test relay frame exceeds real wire limit");
                }
                length
            }
            length => usize::from(length),
        };
        let mut mask = [0; 4];
        stream.read_exact(&mut mask)?;
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes)?;
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        Ok((decode_message_v2(&bytes)?, length))
    }

    pub(super) fn write_fragmented_test_server_wire_v1(
        stream: &mut TestRelayTlsStreamV1,
        message: &ProductRelayWireMessageV1,
    ) -> Result<()> {
        let payload = encode_message_v2(message)?;
        let mut frame = vec![0x82];
        if payload.len() <= 125 {
            frame.push(payload.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&u16::try_from(payload.len())?.to_be_bytes());
        }
        frame.extend_from_slice(&payload);
        // First split WebSocket framing across TLS records, then split a TLS record
        // across raw TCP reads. Each gap exceeds the client's ordinary idle poll.
        stream.write_all(&frame[..1])?;
        stream.flush()?;
        thread::sleep(Duration::from_millis(40));
        stream.conn.writer().write_all(&frame[1..])?;
        let mut encrypted = Vec::new();
        while stream.conn.wants_write() {
            stream.conn.write_tls(&mut encrypted)?;
        }
        let split = encrypted.len() / 2;
        stream.sock.write_all(&encrypted[..split])?;
        stream.sock.flush()?;
        thread::sleep(Duration::from_millis(40));
        stream.sock.write_all(&encrypted[split..])?;
        stream.sock.flush()?;
        Ok(())
    }

    #[test]
    fn protocol_item_control_frames_and_wall_clock_are_bounded() {
        let future = Instant::now() + Duration::from_secs(1);
        ensure_protocol_item_progress_v1(
            future,
            PRODUCT_RELAY_MAX_CONTROL_FRAMES_PER_PROTOCOL_ITEM_V1,
        )
        .unwrap();
        assert!(ensure_protocol_item_progress_v1(
            future,
            PRODUCT_RELAY_MAX_CONTROL_FRAMES_PER_PROTOCOL_ITEM_V1 + 1,
        )
        .unwrap_err()
        .to_string()
        .contains("control-frame budget"));
        assert!(ensure_protocol_item_progress_v1(Instant::now(), 0)
            .unwrap_err()
            .to_string()
            .contains("absolute deadline"));
    }

    #[test]
    fn forward_wait_event_buffer_enforces_count_and_wire_byte_caps() {
        let mut pending = VecDeque::new();
        let mut pending_bytes = 0usize;
        for _ in 0..PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_EVENTS_V1 {
            push_pending_relay_event_v1(
                &mut pending,
                &mut pending_bytes,
                ProductRelayClientEventV1::HeartbeatAck,
                1,
            )
            .unwrap();
        }
        assert!(push_pending_relay_event_v1(
            &mut pending,
            &mut pending_bytes,
            ProductRelayClientEventV1::HeartbeatAck,
            1,
        )
        .is_err());
        while pop_pending_relay_event_v1(&mut pending, &mut pending_bytes).is_some() {}
        assert_eq!(pending_bytes, 0);

        assert!(push_pending_relay_event_v1(
            &mut pending,
            &mut pending_bytes,
            ProductRelayClientEventV1::HeartbeatAck,
            PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_BYTES_V1 + 1,
        )
        .is_err());
        push_pending_relay_event_v1(
            &mut pending,
            &mut pending_bytes,
            ProductRelayClientEventV1::HeartbeatAck,
            PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_BYTES_V1,
        )
        .unwrap();
        assert!(push_pending_relay_event_v1(
            &mut pending,
            &mut pending_bytes,
            ProductRelayClientEventV1::HeartbeatAck,
            1,
        )
        .is_err());
        assert_eq!(
            pending_bytes,
            PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_BYTES_V1
        );
    }

    #[test]
    fn formal_client_establishes_peer_e2e_session_through_relay() {
        let root =
            crate::duplex::product_relay_daemon::product_relay_test_fixture_dir_v1("e2e-client");
        let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate_path = root.join("relay-cert.pem");
        let key_path = root.join("relay-key.pem");
        let identity_path = root.join("relay-identity.hex");
        fs::write(&certificate_path, certificate.serialize_pem().unwrap()).unwrap();
        fs::write(&key_path, certificate.serialize_private_key_pem()).unwrap();
        fs::write(&identity_path, hex_v1(&[141; 32])).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let daemon = thread::spawn({
            let root = root.clone();
            move || {
                run_fixture_relay_daemon_v1(ProductRelayDaemonConfigV1 {
                    bind_addr: format!("127.0.0.1:{port}"),
                    tls_cert_path: certificate_path,
                    tls_key_path: key_path,
                    relay_identity_key_path: identity_path,
                    report_path: root.join("relay-report.json"),
                    report_interval_ms: 20,
                    run_for_ms: Some(3_000),
                    max_connections: Some(8),
                    handshake_timeout_ms: Some(1_000),
                    max_sessions: Some(4),
                    max_tracked_sources: Some(16),
                    session_queue_capacity: Some(8),
                    session_queue_bytes: Some(1024 * 1024),
                    active_queue_total: Some(32),
                    active_queue_bytes_total: Some(4 * 1024 * 1024),
                    offline_queue_per_peer: Some(8),
                    offline_queue_bytes_per_peer: Some(1024 * 1024),
                    offline_queue_per_source: Some(16),
                    offline_queue_bytes_per_source: Some(2 * 1024 * 1024),
                    offline_queue_total: Some(16),
                    offline_queue_bytes_total: Some(2 * 1024 * 1024),
                    offline_queue_ttl_ms: Some(5_000),
                    session_ttl_ms: Some(5_000),
                    rate_limit_frames: Some(100),
                    max_frames_per_window: Some(1_000),
                    rate_limit_window_ms: Some(1_000),
                    source_bytes_per_minute: Some(16 * 1024 * 1024),
                    max_bytes_per_minute: Some(32 * 1024 * 1024),
                })
            }
        });
        let relay_identity = TransportIdentity::from_bytes(&[141; 32]);
        let config = ProductRelayClientConfigV1 {
            endpoint: format!("wss://127.0.0.1:{port}/novovm"),
            expected_relay_peer_id: peer_id_from_mldsa65_public_key_v1(relay_identity.public_key()),
            connect_timeout_ms: 2_000,
            read_timeout_ms: 2_000,
            tls_trust: ProductRelayTlsTrustV1::NodeKeyBoundEncrypted,
        };
        let node_a = TransportIdentity::from_bytes(&[142; 32]);
        let node_b = TransportIdentity::from_bytes(&[143; 32]);
        let mut client_a = connect_retry_v1(&node_a, &config);
        let mut client_b = ProductRelayClientV1::connect(&node_b, &config).unwrap();
        assert!(client_a.session().node_identity_challenge_response_verified);
        let node_a_peer_id = peer_id_from_mldsa65_public_key_v1(node_a.public_key());
        let node_b_peer_id = peer_id_from_mldsa65_public_key_v1(node_b.public_key());
        let peer_initiator =
            NodeHandshakeInitiatorV1::start(&node_a, node_b_peer_id.clone(), now_ms_v1(), 5_000)
                .unwrap();
        client_a
            .send_peer_handshake(
                node_b_peer_id.clone(),
                RelayPeerHandshakeV1::Offer(peer_initiator.offer().clone()),
            )
            .unwrap();
        let relay_offer = match client_b.recv_event().unwrap() {
            ProductRelayClientEventV1::PeerHandshake(delivery) => delivery,
            other => panic!("unexpected client B event: {other:?}"),
        };
        let RelayPeerHandshakeV1::Offer(offer) = relay_offer.handshake else {
            panic!("expected peer offer");
        };
        let mut replay = HandshakeReplayCacheV1::default();
        let responder =
            NodeHandshakeResponderV1::respond(&offer, &node_b, now_ms_v1(), 5_000, &mut replay)
                .unwrap();
        let response = responder.response().clone();
        let mut channel_b = responder.into_channel();
        client_b
            .send_peer_handshake(node_a_peer_id, RelayPeerHandshakeV1::Response(response))
            .unwrap();
        let relay_response = match client_a.recv_event().unwrap() {
            ProductRelayClientEventV1::PeerHandshake(delivery) => delivery,
            other => panic!("unexpected client A event: {other:?}"),
        };
        let RelayPeerHandshakeV1::Response(response) = relay_response.handshake else {
            panic!("expected peer response");
        };
        let mut response_replay = HandshakeReplayCacheV1::default();
        let mut channel_a = peer_initiator
            .complete(&response, now_ms_v1(), &mut response_replay)
            .unwrap();
        let reverse_frame = NovoRudpTransportFrameV0::new(
            NovoRudpTransportFrameKindV0::Data,
            [145; 16],
            5,
            6,
            7,
            8,
            b"event buffered while awaiting relay acceptance".to_vec(),
        );
        client_b
            .send_envelope(channel_b.seal_novorudp_frame(&reverse_frame).unwrap())
            .unwrap();
        let frame = NovoRudpTransportFrameV0::new(
            NovoRudpTransportFrameKindV0::Data,
            [144; 16],
            1,
            2,
            3,
            4,
            b"formal relay client".to_vec(),
        );
        client_a
            .send_envelope(channel_a.seal_novorudp_frame(&frame).unwrap())
            .unwrap();
        let delivery = match client_b.recv_event().unwrap() {
            ProductRelayClientEventV1::Delivery(delivery) => delivery,
            other => panic!("unexpected client B delivery event: {other:?}"),
        };
        assert_eq!(
            channel_b.open_novorudp_frame(&delivery.envelope).unwrap(),
            frame
        );
        let reverse_delivery = match client_a.recv_event().unwrap() {
            ProductRelayClientEventV1::Delivery(delivery) => delivery,
            other => panic!("unexpected buffered client A delivery event: {other:?}"),
        };
        assert_eq!(
            channel_a
                .open_novorudp_frame(&reverse_delivery.envelope)
                .unwrap(),
            reverse_frame
        );
        let mut replacement_a = ProductRelayClientV1::connect(&node_a, &config).unwrap();
        let _ = client_a.heartbeat();
        assert!(matches!(
            client_a.recv_event(),
            Err(_) | Ok(ProductRelayClientEventV1::Closed)
        ));
        replacement_a.heartbeat().unwrap();
        let sent_at = replacement_a.heartbeat_health.sent_at;
        replacement_a.heartbeat().unwrap();
        assert_eq!(replacement_a.heartbeat_health.sent_at, sent_at);
        assert_eq!(
            replacement_a.recv_event().unwrap(),
            ProductRelayClientEventV1::HeartbeatAck
        );
        assert!(replacement_a.smoothed_heartbeat_response_ms().is_some());
        replacement_a.heartbeat_health.sent_at = Some(Instant::now() - Duration::from_secs(16));
        let stalled = replacement_a.recv_event().unwrap_err();
        assert!(!product_relay_client_read_is_idle_timeout_v1(&stalled));
        assert!(replacement_a.heartbeat().is_err());
        drop(replacement_a);
        drop(client_a);
        drop(client_b);
        daemon.join().unwrap().unwrap();
    }

    fn connect_retry_v1(
        identity: &TransportIdentity,
        config: &ProductRelayClientConfigV1,
    ) -> ProductRelayClientV1 {
        for _ in 0..50 {
            if let Ok(client) = ProductRelayClientV1::connect(identity, config) {
                return client;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("relay client could not connect");
    }

    #[test]
    fn reconnect_state_is_bounded_after_failures() {
        let identity = TransportIdentity::from_bytes(&[145; 32]);
        let config = ProductRelayClientConfigV1 {
            endpoint: "wss://127.0.0.1:9/novovm".into(),
            expected_relay_peer_id: "novovm-mldsa65:unreachable".into(),
            connect_timeout_ms: 1,
            read_timeout_ms: 1,
            tls_trust: ProductRelayTlsTrustV1::NodeKeyBoundEncrypted,
        };
        let mut connector = ProductRelayConnectorV1::new(
            identity,
            config,
            ProductRelayReconnectPolicyV1 {
                base_delay_ms: 100,
                max_delay_ms: 250,
            },
        )
        .unwrap();
        assert!(connector.connect().is_err());
        assert_eq!(connector.state().next_delay_ms, 100);
        assert!(connector.connect().is_err());
        assert_eq!(connector.state().next_delay_ms, 200);
        assert!(connector.connect().is_err());
        assert_eq!(connector.state().next_delay_ms, 250);
    }

    #[test]
    fn buffered_decoder_preserves_partial_websocket_frame_across_reads() {
        let payload = vec![0x5a; 300];
        let mut encoded = vec![0x82, 126];
        encoded.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        encoded.extend_from_slice(&payload);

        assert!(decode_buffered_frame_v1(&encoded[..1]).unwrap().is_none());
        assert!(decode_buffered_frame_v1(&encoded[..3]).unwrap().is_none());
        assert!(decode_buffered_frame_v1(&encoded[..100]).unwrap().is_none());
        let (frame, consumed) = decode_buffered_frame_v1(&encoded).unwrap().unwrap();
        assert_eq!(consumed, encoded.len());
        match frame {
            RelayClientFrameV1::Binary(decoded) => assert_eq!(decoded, payload),
            other => panic!("unexpected buffered frame: {other:?}"),
        }
    }

    fn hex_v1(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
