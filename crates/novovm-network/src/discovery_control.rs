//! Bounded discovery RPC over a Finished-verified NOVOVM carrier.
//! The node stores opaque endpoint leases, never a chat-message queue. This
//! adapter grants neither UCA nor privacy: callers must authorize the path
//! before creating a scope and keep network/identity generations supervised.
use crate::bound_session::BoundSessionStage;
use crate::carrier_stream::{is_carrier_io_failure, CarrierStreamV1};
use crate::product_overlay::TransportIdentity;
use crate::{
    duplex::{NovoRudpTransportFrameKindV0, NovoRudpTransportFrameV0},
    iroh_transport::{decode_iroh_envelope_v1, encode_iroh_envelope_v1},
    opaque_rendezvous::{RendezvousRecordV1, RendezvousStoreV1},
    transport_binding::BoundSecureChannelV1,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::uca_number::ProofPositionV2;
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

// Historical deployed wire constants remain exact; ownership moved to NOVOVM.
// Changing these requires an explicit version, never a silent legacy fallback.
const DOMAIN: &[u8] = b"novochat.endpoint-rpc.v1\0";
const STREAM: u64 = 0x4e434453;
const HEADER: usize = 8 + 16 + 32 + 1 + 32 + 8 + 4 + 2;
const MAX_BODY: usize = 4096;
// Bound the complete plaintext RPC, including its domain and fixed header.
const MAX_PUBLIC_READ_BODY: usize = 4096 - DOMAIN.len() - HEADER;
const MAX_REQUESTS: u64 = 32;
const REQUEST: &[u8; 8] = b"NCDISC01";
const RESPONSE: &[u8; 8] = b"NCDISR01";
const PUT: u8 = 1;
const GET: u8 = 2;
const ACK: u8 = 3;
const CLOSE: u8 = 4;
const NODE_PUT: u8 = 5;
const NODE_GET: u8 = 6;
const PUBLIC_READ_PUT: u8 = 7;
const PUBLIC_READ_SAMPLE: u8 = 8;
const PUBLIC_READ_GET: u8 = 9;
const RECEIPT: u8 = 11;
const RECORD: u8 = 12;
const MISSING: u8 = 13;
const ACKED: u8 = 14;
const NOT_ACKED: u8 = 15;
const CLOSED: u8 = 16;
const REJECTED: u8 = 17;
const PUBLIC_READ_KEY: u8 = 18;
const UCA_LOCATOR_PUT: u8 = 19;
const UCA_LOCATOR_KEY: u8 = 20;
const UCA_LOCATOR_GET: u8 = 21;
const UCA_LOCATOR_KEY_RESPONSE: u8 = 22;
const OBSERVATION_OPT_IN: u8 = 23;
const OBSERVATION_SAMPLE: u8 = 24;
const OBSERVATION_PROVIDER: u8 = 25;
const OBSERVATION_ACCEPTED: u8 = 26;

pub type UcaLocatorAuthorityV2 = dyn Fn(ProofPositionV2, Vec<u8>) -> Pin<Box<dyn Future<Output = Result<()>> + Send>>
    + Send
    + Sync;

fn uca_locator_slot(address: ProofPositionV2) -> Result<[u8; 32]> {
    ensure!(
        address.block_height > 0 && address.proof_index == ProofPositionV2::IDENTITY,
        "expected a finalized UCA identity position"
    );
    let mut slot = [0; 32];
    slot[..13].copy_from_slice(&address.to_bytes());
    Ok(slot)
}

fn parse_uca_locator_slot(slot: [u8; 32]) -> Result<ProofPositionV2> {
    let address = ProofPositionV2::from_bytes(&slot[..13])?;
    ensure!(
        uca_locator_slot(address)? == slot,
        "noncanonical UCA locator slot"
    );
    Ok(address)
}

fn bounded_locator_rpc(kind: u8) -> bool {
    matches!(
        kind,
        PUBLIC_READ_PUT
            | PUBLIC_READ_GET
            | PUBLIC_READ_SAMPLE
            | OBSERVATION_OPT_IN
            | OBSERVATION_SAMPLE
            | UCA_LOCATOR_PUT
            | UCA_LOCATOR_KEY
            | UCA_LOCATOR_GET
    )
}

/// A node that explicitly rejects the canonical optional sample RPC. The
/// rejecting node has closed this stream; only earlier verified reads survive.
#[derive(Debug, thiserror::Error)]
#[error("public read referral sampling unavailable on this authenticated source")]
pub struct PublicReadReferralUnsupported(());

/// Only the discovery client's own authentication budget can construct this
/// marker. It does not classify carrier, identity, observer or RPC failures as
/// retryable; a caller must still check its overall deadline and authority.
#[derive(Debug, thiserror::Error)]
#[error("discovery authentication deadline expired")]
pub struct DiscoveryAuthenticationTimeout(());

/// Diagnostic observations only: neither stage proves lookup success, peer
/// reachability or delivery. Released means the fixed local pause elapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryLookupDelayStage {
    Started,
    Released { elapsed_ms: u64 },
}

const DIAGNOSTIC_LOOKUP_DELAY: Duration = Duration::from_secs(10);

mod native_client;
pub(crate) use native_client::ListenerObservers;
mod node_locator;
pub use native_client::{
    select_native_locator_domain_v1, NativeLocatorDiscoveryV1, NativeLocatorSeedV1,
    NativeLocatorSelectionMismatch, ObserverProbeV1, NATIVE_DISCOVERY_ENTRY,
};
pub use node_locator::{
    decode_node_locator_v1, decode_public_read_locator_v1, decode_uca_node_locator_v2,
    encode_node_locator_v1, encode_public_read_locator_v1, encode_uca_node_locator_v2,
    native_chain_query_address, native_chain_query_endpoint, native_locator_id_v1,
    native_observation_endpoint, native_only_query_endpoint,
    observation_address as native_observation_address, public_read_locator_id_v1,
    uca_node_locator_id_v2, MAX_UCA_QUERY_URI_BYTES, NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE,
};

impl RendezvousStoreV1 {
    /// Install only this owner's already authorized, signed public UDP lease.
    /// Remote readers still need their own finalized device check.
    pub fn share_own_udp_locator(
        &mut self,
        owner: &crate::product_overlay::TransportIdentity,
        pins: (u64, [u8; 32], [u8; 32]),
        address: ProofPositionV2,
        bytes: &[u8],
    ) -> Result<()> {
        let wall = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
        let record =
            decode_uca_node_locator_v2(bytes, owner.public_key(), pins, address, wall, owner)?;
        let udp = match node_locator::observation_address(&record)? {
            Some(udp) => udp,
            None => native_chain_query_address(&record)?.context("missing native route")?,
        };
        ensure!(
            crate::endpoint_observation::is_public_observed_endpoint_v2(udp),
            "private UDP route"
        );
        let ttl = Duration::from_millis(record.expires_at_ms.saturating_sub(wall).min(30_000));
        let now = Instant::now();
        self.put_uca_locator_v2(
            owner.public_key(),
            address,
            record.sequence,
            ttl,
            bytes.to_vec(),
            now,
        )?;
        self.share_udp_lease(owner.public_key(), address, record.sequence, now)?;
        Ok(())
    }
}

/// A typed transport IO error from a carrier operation. The private constructor
/// and upstream IO marker keep framing validation, RPC decoding, AEAD checks,
/// authority gates and local observations out of this category. This is
/// incomplete IO, never proof of a peer's cancellation or permission to retry:
/// the owner must recheck its authority and corroborate diagnostic cancellation
/// with the peer's independently observed closure.
#[derive(Debug, thiserror::Error)]
#[error("discovery service carrier IO failed: {0:#}")]
pub struct DiscoveryServiceTransportFailure(#[source] anyhow::Error);

fn service_io_failure(error: anyhow::Error) -> anyhow::Error {
    if is_carrier_io_failure(&error) {
        DiscoveryServiceTransportFailure(error).into()
    } else {
        error
    }
}

/// Narrow service-side accounting category. In particular an elapsed timer,
/// rejected pin, bad cryptographic/RPC frame, observer failure or unknown error
/// is not a cancellation. Clients must continue treating this marker as terminal.
pub fn is_service_transport_failure(error: &anyhow::Error) -> bool {
    if let Some(error) = error.downcast_ref::<crate::bound_session::BoundSessionError>() {
        return match error {
            crate::bound_session::BoundSessionError::Transport(source) => {
                is_carrier_io_failure(source)
            }
            _ => false,
        };
    }
    error.is::<DiscoveryServiceTransportFailure>() || is_carrier_io_failure(error)
}

/// A frame operation or scope reached the carrier's original LOCAL deadline. Do not
/// inspect arbitrary sources: authentication/local wrappers stay terminal even
/// when they contain an old timer error. This never extends the expired stream.
pub fn is_service_deadline_failure(error: &anyhow::Error) -> bool {
    use crate::{
        bound_session::BoundSessionError,
        iroh_transport::{is_iroh_scope_deadline_v1, IrohFrameDeadlineV1},
    };
    let is_deadline = |error: &anyhow::Error| {
        error.is::<IrohFrameDeadlineV1>() || is_iroh_scope_deadline_v1(error)
    };
    if let Some(error) = error.downcast_ref::<BoundSessionError>() {
        return match error {
            BoundSessionError::Transport(source) => is_deadline(source),
            _ => false,
        };
    }
    is_deadline(error)
}

// One fixed, canonical header. `slot` carries a response digest; unused fields
// must be zero. Bounds are checked before copying any variable-length body.
struct Message {
    request: [u8; 16],
    instance: [u8; 32],
    kind: u8,
    slot: [u8; 32],
    revision: u64,
    ttl_ms: u32,
    body: Vec<u8>,
}
impl Message {
    fn encode(&self, magic: &[u8; 8]) -> Result<Vec<u8>> {
        ensure!(self.body.len() <= MAX_BODY, "discovery body exceeds limit");
        let mut wire = Vec::with_capacity(HEADER + self.body.len());
        wire.extend_from_slice(magic);
        wire.extend_from_slice(&self.request);
        wire.extend_from_slice(&self.instance);
        wire.push(self.kind);
        wire.extend_from_slice(&self.slot);
        wire.extend_from_slice(&self.revision.to_be_bytes());
        wire.extend_from_slice(&self.ttl_ms.to_be_bytes());
        wire.extend_from_slice(&(self.body.len() as u16).to_be_bytes());
        wire.extend_from_slice(&self.body);
        Ok(wire)
    }
    fn decode(wire: &[u8], magic: &[u8; 8]) -> Result<Self> {
        ensure!(
            (HEADER..=HEADER + MAX_BODY).contains(&wire.len()),
            "discovery wire size"
        );
        ensure!(&wire[..8] == magic, "discovery purpose/version differs");
        let length = u16::from_be_bytes(wire[HEADER - 2..HEADER].try_into()?) as usize;
        ensure!(
            wire.len() == HEADER + length,
            "discovery noncanonical length"
        );
        Ok(Self {
            request: wire[8..24].try_into()?,
            instance: wire[24..56].try_into()?,
            kind: wire[56],
            slot: wire[57..89].try_into()?,
            revision: u64::from_be_bytes(wire[89..97].try_into()?),
            ttl_ms: u32::from_be_bytes(wire[97..101].try_into()?),
            body: wire[HEADER..].to_vec(),
        })
    }
    fn empty(&self, kind: u8) -> Self {
        Self {
            request: self.request,
            instance: self.instance,
            kind,
            slot: [0; 32],
            revision: 0,
            ttl_ms: 0,
            body: Vec::new(),
        }
    }
    fn is_empty(&self) -> bool {
        self.slot == [0; 32] && self.revision == 0 && self.ttl_ms == 0 && self.body.is_empty()
    }
}

async fn send(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    sequence: u64,
    message: &Message,
    magic: &[u8; 8],
) -> Result<()> {
    let mut payload = DOMAIN.to_vec();
    payload.extend_from_slice(&message.encode(magic)?);
    let frame = NovoRudpTransportFrameV0::new(
        NovoRudpTransportFrameKindV0::Data,
        channel.session_id(),
        STREAM,
        sequence,
        sequence,
        0,
        payload,
    );
    let envelope = channel.seal_novorudp_frame(&frame)?;
    ensure!(
        envelope.sequence == sequence,
        "discovery send sequence differs"
    );
    stream
        .write_frame(&encode_iroh_envelope_v1(&envelope)?)
        .await
        .map_err(service_io_failure)
}
async fn receive(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    sequence: u64,
    magic: &[u8; 8],
) -> Result<Message> {
    let mut phase = "idle";
    receive_traced(stream, channel, sequence, magic, &mut phase).await
}

async fn receive_traced(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    sequence: u64,
    magic: &[u8; 8],
    phase: &mut &'static str,
) -> Result<Message> {
    *phase = "read";
    let wire = stream.read_frame().await.map_err(service_io_failure)?;
    *phase = "envelope";
    let envelope = decode_iroh_envelope_v1(&wire)?;
    *phase = "sequence";
    ensure!(
        envelope.sequence == sequence,
        "discovery receive sequence differs"
    );
    *phase = "open-frame";
    let frame = channel.open_novorudp_frame(&envelope)?;
    *phase = "frame-route";
    ensure!(
        frame
            == NovoRudpTransportFrameV0::new(
                NovoRudpTransportFrameKindV0::Data,
                channel.session_id(),
                STREAM,
                sequence,
                sequence,
                0,
                frame.payload.clone()
            ),
        "discovery route differs"
    );
    *phase = "decode";
    Message::decode(
        frame
            .payload
            .strip_prefix(DOMAIN)
            .context("discovery domain differs")?,
        magic,
    )
}

/// A single bounded authenticated session. Dropping a partially completed RPC
/// requires dropping its carrier: requests are not retried on this stream.
pub struct DiscoveryClient<'a, 'scope> {
    stream: &'a mut CarrierStreamV1<'scope>,
    channel: BoundSecureChannelV1,
    instance: [u8; 32],
    sequence: u64,
    failed: bool,
    node_locators: bool,
    sampled_public_reader: bool,
    sampled_observer: bool,
    // Fixed diagnostic labels only. Never consulted for trust or retry decisions.
    rpc_phase: &'static str,
}
impl<'a, 'scope> DiscoveryClient<'a, 'scope> {
    /// Compose the original RPC with the caller's completed native handshake
    /// and ONE encrypted service-selection exchange. No reauthentication,
    /// sequence reset or private-contact capability is manufactured here.
    pub fn from_authenticated_node_locators_v1(
        stream: &'a mut CarrierStreamV1<'scope>,
        channel: BoundSecureChannelV1,
        instance: [u8; 32],
    ) -> Result<Self> {
        ensure!(instance != [0; 32], "empty discovery instance");
        channel.verify_transport_binding(&stream.binding()?)?;
        Ok(Self {
            stream,
            channel,
            instance,
            sequence: 1,
            failed: false,
            node_locators: true,
            sampled_public_reader: false,
            sampled_observer: false,
            rpc_phase: "idle",
        })
    }
    pub async fn connect(
        stream: &'a mut CarrierStreamV1<'scope>,
        identity: &TransportIdentity,
        pinned_node: Vec<u8>,
        instance: [u8; 32],
    ) -> Result<Self> {
        Self::connect_observed(stream, identity, pinned_node, instance, &mut |_, _| Ok(())).await
    }

    /// The observer receives completed authentication stages and a current path
    /// class only. It must be fast and nonblocking; an error prevents exposing
    /// an RPC client. The same stream is authenticated and used for all RPCs.
    pub async fn connect_observed<O>(
        stream: &'a mut CarrierStreamV1<'scope>,
        identity: &TransportIdentity,
        pinned_node: Vec<u8>,
        instance: [u8; 32],
        observer: &mut O,
    ) -> Result<Self>
    where
        O: FnMut(BoundSessionStage, &'static str) -> Result<()> + Send + ?Sized,
    {
        Self::connect_observed_with_timeout(
            stream,
            identity,
            pinned_node,
            instance,
            observer,
            Duration::from_secs(8),
        )
        .await
    }

    // Keep the public budget fixed. A shorter private budget lets local socket
    // tests exercise the real incomplete handshake without eight-second sleeps.
    async fn connect_observed_with_timeout<O>(
        stream: &'a mut CarrierStreamV1<'scope>,
        identity: &TransportIdentity,
        pinned_node: Vec<u8>,
        instance: [u8; 32],
        observer: &mut O,
        timeout: Duration,
    ) -> Result<Self>
    where
        O: FnMut(BoundSessionStage, &'static str) -> Result<()> + Send + ?Sized,
    {
        ensure!(instance != [0; 32], "empty discovery instance");
        let channel = tokio::time::timeout(
            timeout,
            crate::bound_session::authenticate_bound_session_observed(
                stream,
                identity,
                pinned_node,
                true,
                &mut crate::duplex::HandshakeReplayCacheV1::new(8),
                observer,
            ),
        )
        .await
        // Map only this wrapper's Elapsed, never an error from authentication
        // or its observer. Such errors remain terminal in their original type.
        .map_err(|_| DiscoveryAuthenticationTimeout(()))??;
        Ok(Self {
            stream,
            channel,
            instance,
            sequence: 0,
            failed: false,
            node_locators: false,
            sampled_public_reader: false,
            sampled_observer: false,
            rpc_phase: "idle",
        })
    }
    async fn request(
        &mut self,
        kind: u8,
        slot: [u8; 32],
        revision: u64,
        ttl_ms: u32,
        body: Vec<u8>,
    ) -> Result<Message> {
        self.rpc_phase = "session-check";
        ensure!(
            !self.failed && self.sequence < MAX_REQUESTS + u64::from(self.node_locators),
            "discovery session exhausted"
        );
        self.rpc_phase = "profile";
        ensure!(
            if self.node_locators {
                matches!(
                    kind,
                    NODE_PUT
                        | NODE_GET
                        | PUBLIC_READ_PUT
                        | PUBLIC_READ_SAMPLE
                        | OBSERVATION_OPT_IN
                        | OBSERVATION_SAMPLE
                        | PUBLIC_READ_GET
                        | UCA_LOCATOR_PUT
                        | UCA_LOCATOR_KEY
                        | UCA_LOCATOR_GET
                        | CLOSE
                )
            } else {
                matches!(kind, PUT | GET | ACK | CLOSE)
            },
            "discovery service profile differs"
        );
        // Latch before any cancellable await. Only a whole authenticated reply
        // clears it, so cancellation cannot leave a reusable half-frame stream.
        self.failed = true;
        let request = self
            .send_request(kind, slot, revision, ttl_ms, body)
            .await?;
        self.receive_reply(kind, self.sequence, request).await
    }

    async fn send_request(
        &mut self,
        kind: u8,
        slot: [u8; 32],
        revision: u64,
        ttl_ms: u32,
        body: Vec<u8>,
    ) -> Result<[u8; 16]> {
        self.sequence += 1;
        self.rpc_phase = "nonce";
        let mut request = [0u8; 16];
        rand::RngCore::try_fill_bytes(&mut rand::rngs::OsRng, &mut request)
            .map_err(|_| anyhow::anyhow!("OS entropy unavailable"))?;
        let message = Message {
            request,
            instance: self.instance,
            kind,
            slot,
            revision,
            ttl_ms,
            body,
        };
        self.rpc_phase = "send";
        send(
            self.stream,
            &mut self.channel,
            self.sequence,
            &message,
            REQUEST,
        )
        .await?;
        Ok(request)
    }

    async fn receive_reply(
        &mut self,
        kind: u8,
        sequence: u64,
        request: [u8; 16],
    ) -> Result<Message> {
        let reply = receive_traced(
            self.stream,
            &mut self.channel,
            sequence,
            RESPONSE,
            &mut self.rpc_phase,
        )
        .await?;
        self.rpc_phase = "binding";
        ensure!(
            reply.instance == self.instance && reply.request == request,
            "discovery reply binding differs"
        );
        self.rpc_phase = "size";
        if bounded_locator_rpc(kind) {
            ensure!(
                reply.body.len() <= MAX_PUBLIC_READ_BODY,
                "public read response exceeds limit"
            );
        }
        self.rpc_phase = "rejection";
        if matches!(
            kind,
            PUBLIC_READ_SAMPLE | OBSERVATION_OPT_IN | OBSERVATION_SAMPLE
        ) && reply.kind == REJECTED
            && reply.is_empty()
        {
            return Err(PublicReadReferralUnsupported(()).into());
        }
        ensure!(reply.kind != REJECTED, "discovery node rejected request");
        self.rpc_phase = "reply";
        Ok(reply)
    }
    pub async fn put(
        &mut self,
        slot: [u8; 32],
        revision: u64,
        ttl_ms: u32,
        ciphertext: Vec<u8>,
    ) -> Result<()> {
        self.put_inner(PUT, slot, revision, ttl_ms, ciphertext)
            .await
    }

    /// A public signed locator, not a private contact. The server derives its
    /// publication slot from THIS stream's authenticated owner, not a hint.
    pub async fn put_node_locator_v1(
        &mut self,
        revision: u64,
        ttl_ms: u32,
        bytes: Vec<u8>,
    ) -> Result<()> {
        self.put_inner(NODE_PUT, [0; 32], revision, ttl_ms, bytes)
            .await
    }

    /// Publish a purpose-signed read service on this authenticated owner slot.
    /// Its storage revision is the same sequence authenticated by the signature.
    pub async fn put_public_read_locator_v1(
        &mut self,
        signed_sequence: u64,
        ttl_ms: u32,
        bytes: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            bytes.len() <= MAX_PUBLIC_READ_BODY,
            "public read locator exceeds limit"
        );
        self.put_inner(PUBLIC_READ_PUT, [0; 32], signed_sequence, ttl_ms, bytes)
            .await
    }

    /// First publish the ordinary signed public read lease. An older server
    /// can reject the optional marker and close the stream after that receipt.
    /// In that case return false and do not issue more RPCs on this stream.
    pub async fn put_observation_provider_v1(
        &mut self,
        address: ProofPositionV2,
        signed_sequence: u64,
        ttl_ms: u32,
        bytes: Vec<u8>,
    ) -> Result<bool> {
        let slot = uca_locator_slot(address)?;
        self.put_public_read_locator_v1(signed_sequence, ttl_ms, bytes)
            .await?;
        self.share_lease(slot, signed_sequence, Vec::new()).await
    }

    /// Optional directory visibility for this authenticated UCA PUT only.
    pub async fn share_udp_lease_v1(
        &mut self,
        address: ProofPositionV2,
        signed_sequence: u64,
    ) -> Result<bool> {
        self.share_lease(uca_locator_slot(address)?, signed_sequence, vec![1])
            .await
    }

    async fn share_lease(
        &mut self,
        slot: [u8; 32],
        signed_sequence: u64,
        marker: Vec<u8>,
    ) -> Result<bool> {
        let reply = match self
            .request(OBSERVATION_OPT_IN, slot, signed_sequence, 0, marker)
            .await
        {
            Err(error) if error.is::<PublicReadReferralUnsupported>() => return Ok(false),
            other => other?,
        };
        ensure!(
            reply.kind == OBSERVATION_ACCEPTED
                && reply.slot == slot
                && reply.revision == signed_sequence
                && reply.ttl_ms == 0
                && reply.body.is_empty(),
            "invalid observation provider receipt"
        );
        self.failed = false;
        Ok(true)
    }

    /// An untrusted referral only. Resolve and verify the UCA locator and
    /// current device authorization independently before opening any probe.
    pub async fn sample_observation_provider_v1(
        &mut self,
    ) -> Result<Option<(ProofPositionV2, Vec<u8>)>> {
        self.rpc_phase = "sample-once";
        ensure!(
            !self.sampled_observer,
            "observer already sampled in this session"
        );
        self.sampled_observer = true;
        let reply = self
            .request(OBSERVATION_SAMPLE, [0; 32], 0, 0, Vec::new())
            .await?;
        self.rpc_phase = "sample-shape";
        let provider = if reply.kind == MISSING {
            ensure!(reply.is_empty(), "nonempty missing observation provider");
            None
        } else {
            ensure!(
                reply.kind == OBSERVATION_PROVIDER && reply.revision == 0 && reply.ttl_ms == 0,
                "invalid observation provider"
            );
            self.rpc_phase = "sample-key";
            node_owner_id_v1(&reply.body)?;
            self.rpc_phase = "sample-position";
            Some((parse_uca_locator_slot(reply.slot)?, reply.body))
        };
        self.rpc_phase = "complete";
        self.failed = false;
        Ok(provider)
    }

    /// A key is only a lookup hint. Verify its purpose-bound locator before dialing.
    pub async fn sample_public_read_key_v1(&mut self) -> Result<Option<Vec<u8>>> {
        ensure!(
            !self.sampled_public_reader,
            "public reader already sampled in this session"
        );
        self.sampled_public_reader = true;
        let reply = self
            .request(PUBLIC_READ_SAMPLE, [0; 32], 0, 0, Vec::new())
            .await?;
        let key = if reply.kind == MISSING {
            ensure!(reply.is_empty(), "nonempty missing public reader");
            None
        } else {
            ensure!(
                reply.kind == PUBLIC_READ_KEY
                    && reply.revision == 0
                    && reply.ttl_ms == 0
                    && reply.slot == node_owner_id_v1(&reply.body)?,
                "invalid public reader key"
            );
            Some(reply.body)
        };
        self.failed = false;
        Ok(key)
    }

    pub async fn get_public_read_locator_v1(
        &mut self,
        publisher: &[u8],
    ) -> Result<Option<RendezvousRecordV1>> {
        self.get_inner(PUBLIC_READ_GET, node_owner_id_v1(publisher)?)
            .await
    }

    /// Publish a route signed for a permanent UCA. The directory independently
    /// checks the current grant of the device that authenticated this session.
    pub async fn put_uca_locator_v2(
        &mut self,
        address: ProofPositionV2,
        signed_sequence: u64,
        ttl_ms: u32,
        bytes: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            bytes.len() <= MAX_PUBLIC_READ_BODY,
            "UCA locator exceeds limit"
        );
        self.put_inner(
            UCA_LOCATOR_PUT,
            uca_locator_slot(address)?,
            signed_sequence,
            ttl_ms,
            bytes,
        )
        .await
    }

    /// Continue an exact-UCA lookup using the digest of the preceding device key.
    pub async fn next_uca_locator_key_v2(
        &mut self,
        address: ProofPositionV2,
        after: [u8; 32],
    ) -> Result<Option<Vec<u8>>> {
        let reply = self
            .request(
                UCA_LOCATOR_KEY,
                uca_locator_slot(address)?,
                0,
                0,
                after.to_vec(),
            )
            .await?;
        let key = if reply.kind == MISSING {
            ensure!(reply.is_empty(), "nonempty missing UCA locator key");
            None
        } else {
            ensure!(
                reply.kind == UCA_LOCATOR_KEY_RESPONSE
                    && reply.revision == 0
                    && reply.ttl_ms == 0
                    && reply.slot > after
                    && reply.slot == node_owner_id_v1(&reply.body)?,
                "invalid UCA locator key response"
            );
            Some(reply.body)
        };
        self.failed = false;
        Ok(key)
    }

    /// Leave enough of the negotiated RPC budget to read a key, then its
    /// locator, and close. Continue on a new instance using the last digest.
    pub fn can_read_uca_locator_v2(&self) -> bool {
        self.node_locators && !self.failed && self.sequence + 3 <= MAX_REQUESTS + 1
    }

    pub async fn get_uca_locator_v2(
        &mut self,
        address: ProofPositionV2,
        publisher: &[u8],
    ) -> Result<Option<RendezvousRecordV1>> {
        node_owner_id_v1(publisher)?;
        self.get_record(
            UCA_LOCATOR_GET,
            uca_locator_slot(address)?,
            publisher.to_vec(),
        )
        .await
    }

    async fn put_inner(
        &mut self,
        kind: u8,
        slot: [u8; 32],
        revision: u64,
        ttl_ms: u32,
        ciphertext: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            revision > 0 && (1..=30_000).contains(&ttl_ms),
            "invalid discovery lease"
        );
        ensure!(
            !ciphertext.is_empty() && ciphertext.len() <= MAX_BODY,
            "discovery payload limit"
        );
        let digest: [u8; 32] = Sha256::digest(&ciphertext).into();
        let reply = self
            .request(kind, slot, revision, ttl_ms, ciphertext)
            .await?;
        ensure!(
            reply.kind == RECEIPT
                && reply.revision == revision
                && reply.slot == digest
                && reply.ttl_ms > 0
                && reply.ttl_ms <= ttl_ms
                && reply.body.is_empty(),
            "discovery receipt differs"
        );
        self.failed = false;
        Ok(())
    }
    pub async fn get(&mut self, slot: [u8; 32]) -> Result<Option<RendezvousRecordV1>> {
        self.get_inner(GET, slot).await
    }
    pub async fn get_node_locator_v1(
        &mut self,
        publisher: &[u8],
    ) -> Result<Option<RendezvousRecordV1>> {
        self.get_inner(NODE_GET, node_owner_id_v1(publisher)?).await
    }

    /// Pipeline the ordinary NODE_GET frames on this one authenticated stream.
    /// The peer still serves them in sequence. Never reuse a partially read batch.
    pub async fn read_node_locators_v1(
        &mut self,
        publishers: &[Vec<u8>],
        mut accept: impl FnMut(&[u8], RendezvousRecordV1) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            self.node_locators && !self.failed,
            "invalid discovery session"
        );
        ensure!(
            // The selected domain already used sequence 1. Reserve the last
            // RPC for the authenticated CLOSE even on a full lookup batch.
            publishers.len() as u64 <= MAX_REQUESTS.saturating_sub(self.sequence),
            "discovery session exhausted"
        );
        let mut pending = Vec::with_capacity(publishers.len());
        self.failed = true;
        for key in publishers {
            let slot = node_owner_id_v1(key)?;
            let nonce = self.send_request(NODE_GET, slot, 0, 0, Vec::new()).await?;
            pending.push((self.sequence, nonce));
        }
        for (key, (seq, nonce)) in publishers.iter().zip(pending) {
            let reply = self.receive_reply(NODE_GET, seq, nonce).await?;
            if let Some(record) = Self::decode_record(reply)? {
                accept(key, record)?;
            }
        }
        self.failed = false;
        Ok(())
    }

    async fn get_inner(&mut self, kind: u8, slot: [u8; 32]) -> Result<Option<RendezvousRecordV1>> {
        self.get_record(kind, slot, Vec::new()).await
    }

    async fn get_record(
        &mut self,
        kind: u8,
        slot: [u8; 32],
        body: Vec<u8>,
    ) -> Result<Option<RendezvousRecordV1>> {
        let reply = self.request(kind, slot, 0, 0, body).await?;
        let record = Self::decode_record(reply)?;
        self.failed = false;
        Ok(record)
    }

    fn decode_record(reply: Message) -> Result<Option<RendezvousRecordV1>> {
        let record = if reply.kind == MISSING {
            ensure!(reply.is_empty(), "nonempty missing reply");
            None
        } else {
            ensure!(
                reply.kind == RECORD
                    && reply.revision > 0
                    && (1..=30_000).contains(&reply.ttl_ms)
                    && !reply.body.is_empty()
                    && reply.slot == <[u8; 32]>::from(Sha256::digest(&reply.body)),
                "invalid discovery record"
            );
            Some(RendezvousRecordV1 {
                revision: reply.revision,
                digest: reply.slot,
                remaining_ttl_ms: u64::from(reply.ttl_ms),
                ciphertext: reply.body,
            })
        };
        Ok(record)
    }
    pub async fn ack(&mut self, slot: [u8; 32], revision: u64, digest: [u8; 32]) -> Result<bool> {
        let reply = self
            .request(ACK, slot, revision, 0, digest.to_vec())
            .await?;
        ensure!(
            matches!(reply.kind, ACKED | NOT_ACKED) && reply.is_empty(),
            "invalid discovery ack"
        );
        self.failed = false;
        Ok(reply.kind == ACKED)
    }
    async fn close_rpc(&mut self) -> Result<()> {
        let reply = self.request(CLOSE, [0; 32], 0, 0, Vec::new()).await?;
        ensure!(
            reply.kind == CLOSED && reply.is_empty(),
            "invalid discovery close"
        );
        Ok(())
    }
    pub async fn close(mut self) -> Result<()> {
        self.close_rpc().await?;
        self.stream.finish().await.map_err(service_io_failure)
    }

    /// End a mutually selected public locator phase before native pump adoption.
    /// Both owners must agree to continue. Failure consumes the channel, and
    /// private mailbox sessions always retain terminal CLOSE semantics.
    pub async fn close_locator_phase_v1(mut self) -> Result<BoundSecureChannelV1> {
        ensure!(self.node_locators, "not a node locator session");
        self.close_rpc().await?;
        self.channel
            .verify_transport_binding(&self.stream.binding()?)?;
        Ok(self.channel)
    }
}

/// Authenticates this stream against the allowlist, then serves its bound owner.
/// Returns that owner only after the full session closes. The node owner must
/// maintain store expiry even while clients idle. Global store limits and the
/// enclosing carrier authority remain effective across all client sessions.
pub async fn serve_rendezvous(
    stream: &mut CarrierStreamV1<'_>,
    identity: &TransportIdentity,
    allowed: &[Vec<u8>],
    store: Arc<Mutex<RendezvousStoreV1>>,
) -> Result<Vec<u8>> {
    serve_rendezvous_observed(stream, identity, allowed, store, &mut |_, _| Ok(())).await
}

/// Observe completed authentication stages before allowing any RPC or storage
/// operation. Observer failures terminate the session; they do not authorize a
/// retry or a weaker handshake. Observation does not change the eight-second
/// authentication budget or the same-stream identity binding.
pub async fn serve_rendezvous_observed<O>(
    stream: &mut CarrierStreamV1<'_>,
    identity: &TransportIdentity,
    allowed: &[Vec<u8>],
    store: Arc<Mutex<RendezvousStoreV1>>,
    observer: &mut O,
) -> Result<Vec<u8>>
where
    O: FnMut(BoundSessionStage, &'static str) -> Result<()> + Send + ?Sized,
{
    serve_rendezvous_inner(
        stream,
        identity,
        allowed,
        store,
        observer,
        None,
        &mut |_| Ok(()),
    )
    .await
}

/// Explicit fault fixture for the native diagnostic, never the normal service.
/// After authentication and any immediate PUTs, pause exactly once for ten
/// seconds before the first well-formed GET looks up its record. No lease,
/// authentication, request or enclosing scope deadline is extended. The caller
/// must continue supervising its carrier and maintaining the store's TTLs.
/// Both observers must be fast and nonblocking; any observer error is terminal.
pub async fn serve_rendezvous_delayed_lookup_for_diagnostic<O, D>(
    stream: &mut CarrierStreamV1<'_>,
    identity: &TransportIdentity,
    allowed: &[Vec<u8>],
    store: Arc<Mutex<RendezvousStoreV1>>,
    observer: &mut O,
    delay_observer: &mut D,
) -> Result<Vec<u8>>
where
    O: FnMut(BoundSessionStage, &'static str) -> Result<()> + Send + ?Sized,
    D: FnMut(DiscoveryLookupDelayStage) -> Result<()> + Send + ?Sized,
{
    serve_rendezvous_inner(
        stream,
        identity,
        allowed,
        store,
        observer,
        Some(DIAGNOSTIC_LOOKUP_DELAY),
        delay_observer,
    )
    .await
}

// Only the explicit public diagnostic chooses a delay. Keeping this private
// permits short real-socket tests without an unbounded runtime delay option.
async fn serve_rendezvous_inner<O, D>(
    stream: &mut CarrierStreamV1<'_>,
    identity: &TransportIdentity,
    allowed: &[Vec<u8>],
    store: Arc<Mutex<RendezvousStoreV1>>,
    observer: &mut O,
    lookup_delay: Option<Duration>,
    delay_observer: &mut D,
) -> Result<Vec<u8>>
where
    O: FnMut(BoundSessionStage, &'static str) -> Result<()> + Send + ?Sized,
    D: FnMut(DiscoveryLookupDelayStage) -> Result<()> + Send + ?Sized,
{
    let (channel, owner) = tokio::time::timeout(
        Duration::from_secs(8),
        crate::bound_session::authenticate_allowed_service_client_observed(
            stream,
            identity,
            allowed,
            &mut crate::duplex::HandshakeReplayCacheV1::new(8),
            observer,
        ),
    )
    .await??;
    let (owner, _) = serve_finished_rpc(
        stream,
        channel,
        owner,
        store,
        None,
        None,
        None,
        lookup_delay,
        delay_observer,
    )
    .await?;
    stream.finish().await.map_err(service_io_failure)?;
    Ok(owner)
}

/// Same framed RPC/store/budgets, after native authentication and explicit
/// encrypted node-locator service selection. An optional sample returns one
/// explicitly public read service. Private and ordinary lookup slots are excluded.
pub async fn serve_authenticated_node_locators_v1(
    stream: &mut CarrierStreamV1<'_>,
    channel: BoundSecureChannelV1,
    store: Arc<Mutex<RendezvousStoreV1>>,
    domain: (u64, [u8; 32], [u8; 32]),
    verifier: &dyn crate::product_overlay::TransportVerifier,
) -> Result<Vec<u8>> {
    serve_authenticated_node_locators_with_uca_v2(stream, channel, store, domain, verifier, None)
        .await
}

pub async fn serve_authenticated_node_locators_with_uca_v2(
    stream: &mut CarrierStreamV1<'_>,
    channel: BoundSecureChannelV1,
    store: Arc<Mutex<RendezvousStoreV1>>,
    domain: (u64, [u8; 32], [u8; 32]),
    verifier: &dyn crate::product_overlay::TransportVerifier,
    uca_authority: Option<&UcaLocatorAuthorityV2>,
) -> Result<Vec<u8>> {
    let (owner, _) =
        serve_locator_phase_v1(stream, channel, store, domain, verifier, uca_authority).await?;
    stream.finish().await.map_err(service_io_failure)?;
    Ok(owner)
}

/// Companion to DiscoveryClient::close_locator_phase_v1. No stream FIN here.
/// Return the original channel with its advanced replay state only after
/// authenticating CLOSE and successfully writing CLOSED.
pub async fn serve_locator_phase_v1(
    stream: &mut CarrierStreamV1<'_>,
    channel: BoundSecureChannelV1,
    store: Arc<Mutex<RendezvousStoreV1>>,
    domain: (u64, [u8; 32], [u8; 32]),
    verifier: &dyn crate::product_overlay::TransportVerifier,
    uca_authority: Option<&UcaLocatorAuthorityV2>,
) -> Result<(Vec<u8>, BoundSecureChannelV1)> {
    serve_locator_phase_until_v1(
        stream,
        channel,
        store,
        domain,
        verifier,
        uca_authority,
        None,
    )
    .await
}

/// During authenticated lane cleanup only CLOSE is admissible after the deadline.
pub async fn serve_locator_phase_until_v1(
    stream: &mut CarrierStreamV1<'_>,
    channel: BoundSecureChannelV1,
    store: Arc<Mutex<RendezvousStoreV1>>,
    domain: (u64, [u8; 32], [u8; 32]),
    verifier: &dyn crate::product_overlay::TransportVerifier,
    uca_authority: Option<&UcaLocatorAuthorityV2>,
    deadline: Option<tokio::time::Instant>,
) -> Result<(Vec<u8>, BoundSecureChannelV1)> {
    channel.verify_transport_binding(&stream.binding()?)?;
    let owner = channel.remote_identity_public_key().to_vec();
    serve_finished_rpc(
        stream,
        channel,
        owner,
        store,
        Some((domain, verifier)),
        uca_authority,
        deadline,
        None,
        &mut |_| Ok(()),
    )
    .await
}

pub fn node_owner_id_v1(public_key: &[u8]) -> Result<[u8; 32]> {
    crate::opaque_rendezvous::publisher_id(public_key)
        .context("native discovery publisher key shape")
}

async fn serve_finished_rpc<D>(
    stream: &mut CarrierStreamV1<'_>,
    mut channel: BoundSecureChannelV1,
    owner: Vec<u8>,
    store: Arc<Mutex<RendezvousStoreV1>>,
    locator_authority: Option<(
        (u64, [u8; 32], [u8; 32]),
        &dyn crate::product_overlay::TransportVerifier,
    )>,
    uca_authority: Option<&UcaLocatorAuthorityV2>,
    deadline: Option<tokio::time::Instant>,
    mut lookup_delay: Option<Duration>,
    delay_observer: &mut D,
) -> Result<(Vec<u8>, BoundSecureChannelV1)>
where
    D: FnMut(DiscoveryLookupDelayStage) -> Result<()> + Send + ?Sized,
{
    // The existing ephemeral store indexes an opaque owner, not a public key.
    // Bind that stable index to the authenticated ML-DSA identity, never a hint.
    let owner_id = node_owner_id_v1(&owner)?;
    let node_locators = locator_authority.is_some();
    let offset = u64::from(node_locators);
    let mut sampled_public_reader = false;
    let mut sampled_observer = false;
    for sequence in (1 + offset)..=(MAX_REQUESTS + offset) {
        let request = receive(stream, &mut channel, sequence, REQUEST).await?;
        ensure!(
            request.kind == CLOSE || deadline.is_none_or(|d| tokio::time::Instant::now() < d),
            "locator request after service deadline"
        );
        let mut locator = None;
        let uca_address = matches!(
            request.kind,
            UCA_LOCATOR_PUT | UCA_LOCATOR_KEY | UCA_LOCATOR_GET
        )
        .then(|| parse_uca_locator_slot(request.slot).ok())
        .flatten();
        if let Some((domain, verifier)) = locator_authority {
            if let (UCA_LOCATOR_PUT, Some(address), Some(authorize)) =
                (request.kind, uca_address, uca_authority)
            {
                if request.body.len() <= MAX_PUBLIC_READ_BODY
                    && request.revision > 0
                    && (1..=30_000).contains(&request.ttl_ms)
                {
                    let observed = Instant::now();
                    let wall = SystemTime::now().duration_since(UNIX_EPOCH)?;
                    let decoded = node_locator::decode_uca_node_locator_v2(
                        &request.body,
                        &owner,
                        domain,
                        address,
                        wall.as_millis().try_into()?,
                        verifier,
                    );
                    if let Ok(record) = decoded {
                        if record.sequence == request.revision {
                            let ttl = Duration::from_millis(record.expires_at_ms)
                                .saturating_sub(wall)
                                .min(Duration::from_millis(u64::from(request.ttl_ms)));
                            if authorize(address, owner.clone()).await.is_ok() {
                                locator = Some((record.sequence, observed + ttl));
                            }
                        }
                    }
                }
            }
            if matches!(request.kind, NODE_PUT | PUBLIC_READ_PUT)
                && (request.kind != PUBLIC_READ_PUT || request.body.len() <= MAX_PUBLIC_READ_BODY)
                && request.slot == [0; 32]
                && request.revision > 0
                && (1..=30_000).contains(&request.ttl_ms)
            {
                let observed = Instant::now();
                let observed_wall = SystemTime::now().duration_since(UNIX_EPOCH)?;
                let wall = observed_wall.as_millis().try_into()?;
                let decoded = if request.kind == PUBLIC_READ_PUT {
                    decode_public_read_locator_v1(&request.body, &owner, domain, wall, verifier)
                } else {
                    decode_node_locator_v1(&request.body, &owner, domain, wall, verifier)
                };
                if let Ok(record) = decoded {
                    let ttl = Duration::from_millis(record.expires_at_ms)
                        .saturating_sub(observed_wall)
                        .min(Duration::from_millis(u64::from(request.ttl_ms)));
                    locator = Some((record.sequence, observed + ttl));
                }
            }
        }
        if request.kind == GET
            && request.revision == 0
            && request.ttl_ms == 0
            && request.body.is_empty()
        {
            if let Some(delay) = lookup_delay.take() {
                // Reject a wrong/expired node instance before reporting a valid
                // delayed lookup. Never retain this lock across the pause.
                {
                    let mut store = store
                        .lock()
                        .map_err(|_| anyhow::anyhow!("discovery store lock poisoned"))?;
                    ensure!(
                        request.instance == store.instance(),
                        "discovery instance differs"
                    );
                    store.stats(Instant::now())?;
                }
                stream.selected_path()?;
                let started = Instant::now();
                delay_observer(DiscoveryLookupDelayStage::Started).map_err(|error| {
                    crate::bound_session::BoundSessionError::Local(
                        error.context("discovery diagnostic delay observer failed"),
                    )
                })?;
                // Observers may revoke local authority without returning Err.
                stream.selected_path()?;
                tokio::time::sleep(delay).await;
                stream.selected_path()?;
                let elapsed = started.elapsed();
                ensure!(
                    elapsed >= delay,
                    "discovery diagnostic delay completed early"
                );
                delay_observer(DiscoveryLookupDelayStage::Released {
                    elapsed_ms: elapsed.as_millis().try_into()?,
                })
                .map_err(|error| {
                    crate::bound_session::BoundSessionError::Local(
                        error.context("discovery diagnostic delay observer failed"),
                    )
                })?;
                stream.selected_path()?;
            }
        }
        let response = {
            let mut store = store
                .lock()
                .map_err(|_| anyhow::anyhow!("discovery store lock poisoned"))?;
            ensure!(
                request.instance == store.instance(),
                "discovery instance differs"
            );
            let now = Instant::now();
            // Even CLOSE and malformed operations do not bypass instance expiry.
            store.stats(now)?;
            // Signature verification and lock contention consume the advertised lease.
            let locator = locator
                .map(|(seq, expiry)| (seq, expiry.saturating_duration_since(now)))
                .filter(|(_, remaining)| remaining.as_millis() > 0);
            let mut reply = request.empty(REJECTED);
            match request.kind {
                UCA_LOCATOR_PUT if node_locators => {
                    if let (Some(address), Some((sequence, remaining))) = (uca_address, locator) {
                        if let Ok(receipt) = store.put_uca_locator_v2(
                            &owner,
                            address,
                            sequence,
                            remaining,
                            request.body,
                            now,
                        ) {
                            reply.kind = RECEIPT;
                            reply.revision = receipt.revision;
                            reply.slot = receipt.digest;
                            reply.ttl_ms = receipt.remaining_ttl_ms.try_into()?;
                        }
                    }
                }
                UCA_LOCATOR_KEY
                    if node_locators && request.revision == 0 && request.ttl_ms == 0 =>
                {
                    if let (Some(address), Ok(after)) =
                        (uca_address, request.body.as_slice().try_into())
                    {
                        if let Some(key) = store.next_uca_locator_key_v2(address, after, now)? {
                            reply.kind = UCA_LOCATOR_KEY_RESPONSE;
                            reply.slot = node_owner_id_v1(&key)?;
                            reply.body = key;
                        } else {
                            reply.kind = MISSING;
                        }
                    }
                }
                PUT | NODE_PUT | PUBLIC_READ_PUT
                    if (request.kind != PUT) == node_locators
                        && (!node_locators || request.slot == [0; 32])
                        && request.revision > 0
                        && (1..=30_000).contains(&request.ttl_ms)
                        && (!node_locators || locator.is_some()) =>
                {
                    let ttl = Duration::from_millis(u64::from(request.ttl_ms));
                    let stored = if let Some((sequence, remaining)) = locator {
                        // Existing public entries in this instance have already
                        // passed the signed codec. The unsigned RPC revision cannot
                        // roll their signed sequence back or overwrite an equal
                        // sequence with different signed content.
                        if request.kind == PUBLIC_READ_PUT {
                            if sequence == request.revision {
                                store.put_public_read_locator_v1(
                                    &owner,
                                    sequence,
                                    remaining,
                                    request.body,
                                    now,
                                )
                            } else {
                                Err(crate::opaque_rendezvous::RendezvousErrorV1::InvalidRecord)
                            }
                        } else {
                            let prior = store.node_locator_v1(owner_id, now)?;
                            if prior.as_ref().is_some_and(|prior| {
                                let prior_sequence =
                                    node_locator::signed_sequence(&prior.ciphertext);
                                prior_sequence.is_none_or(|prior_sequence| {
                                    prior_sequence > sequence
                                        || (prior_sequence == sequence
                                            && prior.ciphertext != request.body)
                                })
                            }) {
                                Err(crate::opaque_rendezvous::RendezvousErrorV1::InvalidRecord)
                            } else {
                                store.put_node_locator_v1(
                                    owner_id,
                                    request.revision,
                                    remaining,
                                    request.body,
                                    now,
                                )
                            }
                        }
                    } else {
                        store.put(
                            owner_id,
                            request.slot,
                            request.revision,
                            ttl,
                            request.body,
                            now,
                        )
                    };
                    if let Ok(receipt) = stored {
                        reply.kind = RECEIPT;
                        reply.revision = receipt.revision;
                        reply.slot = receipt.digest;
                        reply.ttl_ms = receipt.remaining_ttl_ms.try_into()?;
                    }
                }
                OBSERVATION_OPT_IN
                    if node_locators && request.revision > 0 && request.ttl_ms == 0 =>
                {
                    if let Ok(address) = parse_uca_locator_slot(request.slot) {
                        let accepted = match request.body.as_slice() {
                            [] => store
                                .opt_in_observation_v1(&owner, address, request.revision, now)
                                .is_ok(),
                            [1] => store
                                .share_udp_lease(&owner, address, request.revision, now)
                                .is_ok(),
                            _ => false,
                        };
                        if accepted {
                            reply.kind = OBSERVATION_ACCEPTED;
                            reply.slot = request.slot;
                            reply.revision = request.revision;
                        }
                    }
                }
                OBSERVATION_SAMPLE if node_locators && !sampled_observer && request.is_empty() => {
                    sampled_observer = true;
                    if let Some((address, key)) = store.sample_observation_provider_v1(now)? {
                        reply.kind = OBSERVATION_PROVIDER;
                        reply.slot = uca_locator_slot(address)?;
                        reply.body = key;
                    } else {
                        reply.kind = MISSING;
                    }
                }
                PUBLIC_READ_SAMPLE
                    if node_locators && !sampled_public_reader && request.is_empty() =>
                {
                    sampled_public_reader = true;
                    if let Some(key) = store.sample_public_read_key_v1(now)? {
                        reply.kind = PUBLIC_READ_KEY;
                        reply.slot = node_owner_id_v1(&key)?;
                        reply.body = key;
                    } else {
                        reply.kind = MISSING;
                    }
                }
                GET | NODE_GET | PUBLIC_READ_GET | UCA_LOCATOR_GET
                    if (request.kind != GET) == node_locators
                        && request.revision == 0
                        && request.ttl_ms == 0
                        && (if request.kind == UCA_LOCATOR_GET {
                            uca_address.is_some() && node_owner_id_v1(&request.body).is_ok()
                        } else {
                            request.body.is_empty()
                        }) =>
                {
                    let found = match request.kind {
                        UCA_LOCATOR_GET => store.uca_locator_v2(
                            &request.body,
                            uca_address.context("missing UCA locator address")?,
                            now,
                        )?,
                        PUBLIC_READ_GET => store.public_read_locator_v1(request.slot, now)?,
                        NODE_GET => store.node_locator_v1(request.slot, now)?,
                        _ => store.get(request.slot, now)?,
                    };
                    if let Some(record) = found {
                        reply.kind = RECORD;
                        reply.revision = record.revision;
                        reply.slot = record.digest;
                        reply.ttl_ms = record.remaining_ttl_ms.try_into()?;
                        reply.body = record.ciphertext;
                    } else {
                        reply.kind = MISSING;
                    }
                }
                ACK if !node_locators
                    && request.revision > 0
                    && request.ttl_ms == 0
                    && request.body.len() == 32 =>
                {
                    reply.kind = if store.ack(
                        request.slot,
                        request.revision,
                        request.body.as_slice().try_into()?,
                        now,
                    )? {
                        ACKED
                    } else {
                        NOT_ACKED
                    };
                }
                CLOSE if request.is_empty() => {
                    reply.kind = CLOSED;
                }
                _ => {}
            }
            reply
        };
        // Preserve an already established protocol rejection even if the peer
        // disconnects before receiving it. An IO failure sending REJECTED must
        // not turn a malformed request into a diagnostic aborted session.
        if bounded_locator_rpc(request.kind) {
            ensure!(
                response.body.len() <= MAX_PUBLIC_READ_BODY,
                "public read response exceeds limit"
            );
        }
        let sent = send(stream, &mut channel, sequence, &response, RESPONSE).await;
        ensure!(response.kind != REJECTED, "invalid discovery request");
        sent?;
        if response.kind == CLOSED {
            return Ok((owner, channel));
        }
    }
    anyhow::bail!("discovery request budget exhausted")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bound_session::BoundSessionError;
    use crate::iroh_transport::{with_iroh_scope_v1, IrohAddressV1, IrohConfigV1, IrohControlV1};
    use tokio::sync::oneshot;

    use crate::SERVICE_TEST_SERIAL as SERIAL;

    fn local_config() -> IrohConfigV1 {
        IrohConfigV1::new(&[], "127.0.0.1".parse().unwrap())
            .unwrap()
            .with_bind_address("127.0.0.1:0".parse().unwrap())
            .unwrap()
    }

    #[tokio::test]
    async fn real_public_rpc_binds_publisher_and_cannot_read_or_ack_private_slots() -> Result<()> {
        public_rpc_fixture(PublicRpcFixture::Current).await?;
        public_rpc_fixture(PublicRpcFixture::CurrentWrongUca).await
    }

    fn uca_position() -> ProofPositionV2 {
        ProofPositionV2::identity(novovm_protocol::uca_number::UcaOriginV1 {
            height: 14,
            index: 2,
        })
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PublicRpcFixture {
        Current,
        CurrentWrongUca,
        Legacy,
        MalformedRejection,
        LegacyImmediateClose,
    }

    impl PublicRpcFixture {
        fn is_current(self) -> bool {
            matches!(self, Self::Current | Self::CurrentWrongUca)
        }
    }

    #[tokio::test]
    async fn real_pinned_lookup_survives_only_canonical_legacy_sample_rejection() -> Result<()> {
        public_rpc_fixture(PublicRpcFixture::Legacy).await?;
        public_rpc_fixture(PublicRpcFixture::MalformedRejection).await?;
        public_rpc_fixture(PublicRpcFixture::LegacyImmediateClose).await
    }

    async fn public_rpc_fixture(fixture: PublicRpcFixture) -> Result<()> {
        let _permit = SERIAL.acquire().await?;
        let client_identity = TransportIdentity::from_bytes(&[111; 32]);
        let node_identity = TransportIdentity::from_bytes(&[112; 32]);
        let client_pin = client_identity.public_key().to_vec();
        let serving_client_pin = client_pin.clone();
        let node_pin = node_identity.public_key().to_vec();
        let instance = [113; 32];
        let domain = (7, [8; 32], [9; 32]);
        let deadline = Instant::now() + Duration::from_secs(10);
        let store = Arc::new(Mutex::new(RendezvousStoreV1::with_service_resources(
            instance,
            deadline,
            crate::service_concurrency::ServiceConcurrencyV1::from_host(),
        )?));
        let owner = node_owner_id_v1(&client_pin)?;
        let private = store.lock().unwrap().put(
            owner,
            owner,
            1,
            Duration::from_secs(5),
            vec![19; 64],
            Instant::now(),
        )?;
        let check = store.clone();
        let wrong_address_checked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observe_wrong_address = wrong_address_checked.clone();
        let (node_tx, node_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let node = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    let address = scope.address()?;
                    node_tx.send(address.clone()).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut stream: CarrierStreamV1<'_> =
                        scope.accept(peer.endpoint_key).await?.into();
                    let (mut channel, _) =
                        crate::bound_session::authenticate_structured_service_client_observed(
                            &mut stream,
                            &node_identity,
                            crate::bound_session::ServicePeerPolicyV1::AnyAuthenticated,
                            &mut crate::duplex::HandshakeReplayCacheV1::new(8),
                            &mut |_, _| Ok(()),
                        )
                        .await?;
                    // Model ONLY the composing caller's first encrypted selection.
                    // The original RPC must continue at sequence 2, never reset it.
                    let wire = stream.read_frame().await?;
                    let envelope = decode_iroh_envelope_v1(&wire)?;
                    ensure!(envelope.sequence == 1);
                    let frame = channel.open_novorudp_frame(&envelope)?;
                    stream
                        .write_frame(&encode_iroh_envelope_v1(
                            &channel.seal_novorudp_frame(&frame)?,
                        )?)
                        .await?;
                    if !fixture.is_current() {
                        // The deployed fixed-key protocol serves NODE_GET, then answers an
                        // unknown request with its canonical empty REJECTED and drops the stream.
                        let get = receive(&mut stream, &mut channel, 2, REQUEST).await?;
                        ensure!(
                            get.kind == NODE_GET
                                && get.slot == node_owner_id_v1(node_identity.public_key())?
                        );
                        let now = u64::try_from(
                            SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
                        )?;
                        let endpoint = crate::product_service_lease::IrohServiceEndpointV1 {
                            instance,
                            address,
                        }
                        .endpoint()?;
                        let signed = crate::product_directory::sign_relay_record_v1(
                            &node_identity,
                            native_locator_id_v1(domain),
                            vec![endpoint],
                            now,
                            now + 5000,
                            11,
                        )?;
                        let mut record = get.empty(RECORD);
                        record.body = encode_node_locator_v1(&signed, domain)?;
                        record.slot = Sha256::digest(&record.body).into();
                        record.revision = 11;
                        record.ttl_ms = 5000;
                        send(&mut stream, &mut channel, 2, &record, RESPONSE).await?;
                        let sample = receive(&mut stream, &mut channel, 3, REQUEST).await?;
                        ensure!(sample.kind == PUBLIC_READ_SAMPLE && sample.is_empty());
                        let mut rejection = sample.empty(REJECTED);
                        if fixture == PublicRpcFixture::MalformedRejection {
                            rejection.body.push(1);
                        }
                        send(&mut stream, &mut channel, 3, &rejection, RESPONSE).await?;
                        if fixture == PublicRpcFixture::LegacyImmediateClose {
                            drop(stream);
                            let _ = done_rx.await;
                        } else {
                            // Observe the delivered reply before the transport can race it
                            // with a connection close. The immediate-close case exercises
                            // the original server's exact write-then-drop ordering.
                            let _ = done_rx.await;
                            drop(stream);
                        }
                        return Ok(());
                    }
                    let authority = move |address, owner| {
                        let trusted = serving_client_pin.clone();
                        let observe_wrong_address = observe_wrong_address.clone();
                        Box::pin(async move {
                            ensure!(owner == trusted);
                            if address != uca_position() {
                                observe_wrong_address
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                                anyhow::bail!("authenticated device has no grant for this UCA");
                            }
                            Ok(())
                        })
                            as Pin<Box<dyn Future<Output = Result<()>> + Send>>
                    };
                    let result = serve_authenticated_node_locators_with_uca_v2(
                        &mut stream,
                        channel,
                        store,
                        domain,
                        &node_identity,
                        Some(&authority),
                    )
                    .await;
                    // A signed sequence rollback or an unauthorized UCA
                    // publication must leave all previously accepted leases intact.
                    ensure!(result.is_err());
                    Ok(())
                })
            },
        );
        let client = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    let address = scope.address()?;
                    client_tx.send(address.clone()).unwrap();
                    let mut stream: CarrierStreamV1<'_> =
                        scope.connect(&node_rx.await?).await?.into();
                    let mut channel =
                        crate::bound_session::authenticate_structured_bound_session_observed(
                            &mut stream,
                            &client_identity,
                            node_pin.clone(),
                            true,
                            &mut crate::duplex::HandshakeReplayCacheV1::new(8),
                            &mut |_, _| Ok(()),
                        )
                        .await?;
                    let frame = NovoRudpTransportFrameV0::new(
                        NovoRudpTransportFrameKindV0::Data,
                        channel.session_id(),
                        0,
                        1,
                        0,
                        0,
                        vec![1],
                    );
                    stream
                        .write_frame(&encode_iroh_envelope_v1(
                            &channel.seal_novorudp_frame(&frame)?,
                        )?)
                        .await?;
                    let wire = stream.read_frame().await?;
                    ensure!(
                        channel.open_novorudp_frame(&decode_iroh_envelope_v1(&wire)?)? == frame
                    );
                    let mut client = DiscoveryClient::from_authenticated_node_locators_v1(
                        &mut stream,
                        channel,
                        instance,
                    )?;
                    if !fixture.is_current() {
                        let fixed = client
                            .get_node_locator_v1(&node_pin)
                            .await?
                            .context("legacy pinned record missing")?;
                        let now = u64::try_from(
                            SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
                        )?;
                        let verified = decode_node_locator_v1(
                            &fixed.ciphertext,
                            &node_pin,
                            domain,
                            now,
                            &client_identity,
                        )?;
                        let error = client
                            .sample_public_read_key_v1()
                            .await
                            .expect_err("unexpected sample");
                        let canonical_rejection = error.is::<PublicReadReferralUnsupported>();
                        match fixture {
                            PublicRpcFixture::Legacy => ensure!(canonical_rejection, "{error:#}"),
                            PublicRpcFixture::MalformedRejection => ensure!(
                                !canonical_rejection
                                    && error.to_string() == "discovery node rejected request",
                                "{error:#}"
                            ),
                            PublicRpcFixture::LegacyImmediateClose => ensure!(
                                canonical_rejection || is_service_transport_failure(&error),
                                "{error:#}"
                            ),
                            PublicRpcFixture::Current | PublicRpcFixture::CurrentWrongUca => {
                                unreachable!()
                            }
                        }
                        ensure!(
                            client.failed
                                && verified.sequence == 11
                                && verified.relay_public_key == node_pin
                        );
                        // An explicit rejection ends the old stream. Neither a new read nor a
                        // publication may be sent against the consumed sequence.
                        ensure!(client.get_node_locator_v1(&node_pin).await.is_err());
                        ensure!(client
                            .put_public_read_locator_v1(1, 1000, vec![1])
                            .await
                            .is_err());
                        ensure!(client.sequence == 3);
                        done_tx.send(()).unwrap();
                        return Ok(());
                    }
                    ensure!(client.get(owner).await.is_err());
                    ensure!(client.ack(owner, 1, private.digest).await.is_err());
                    let now =
                        u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
                    let route =
                        crate::product_service_lease::IrohServiceEndpointV1 { instance, address };
                    let endpoint = route.endpoint()?;
                    let signed = crate::product_directory::sign_relay_record_v1(
                        &client_identity,
                        native_locator_id_v1(domain),
                        vec![endpoint.clone()],
                        now,
                        now + 5000,
                        11,
                    )?;
                    let published = encode_node_locator_v1(&signed, domain)?;
                    client
                        .put_node_locator_v1(1, 5000, published.clone())
                        .await?;
                    ensure!(
                        client
                            .get_node_locator_v1(client_identity.public_key())
                            .await?
                            .context("public record absent")?
                            .ciphertext
                            == published
                    );
                    ensure!(client.get_node_locator_v1(&node_pin).await?.is_none());
                    let before = client.sequence;
                    let too_many = vec![node_pin.clone(); (MAX_REQUESTS - before + 1) as usize];
                    ensure!(client
                        .read_node_locators_v1(&too_many, |_, _| anyhow::bail!("unexpected reply"))
                        .await
                        .is_err());
                    ensure!(!client.failed && client.sequence == before);
                    let keys = [node_pin.clone(), client_identity.public_key().to_vec()];
                    let mut hits = Vec::new();
                    client
                        .read_node_locators_v1(&keys, |key, record| {
                            ensure!(record.ciphertext == published);
                            hits.push(key.to_vec());
                            Ok(())
                        })
                        .await?;
                    ensure!(hits == [client_identity.public_key().to_vec()]);
                    ensure!(client
                        .get_public_read_locator_v1(client_identity.public_key())
                        .await?
                        .is_none());
                    let position = uca_position();
                    let other = ProofPositionV2 {
                        transaction_index: 3,
                        ..position
                    };
                    let publisher = client_identity.public_key();
                    ensure!(client
                        .next_uca_locator_key_v2(position, [0; 32])
                        .await?
                        .is_none());
                    let mut latest = None;
                    let mut replacement = route.address.clone();
                    replacement.direct = vec!["127.0.0.1:45001".parse()?];
                    for (sequence, address) in [(21, route.address.clone()), (22, replacement)] {
                        let endpoint = crate::product_service_lease::IrohServiceEndpointV1 {
                            instance,
                            address,
                        }
                        .endpoint()?;
                        let signed = crate::product_directory::sign_relay_record_v1(
                            &client_identity,
                            uca_node_locator_id_v2(domain, position)?,
                            vec![endpoint],
                            now,
                            now + 5000,
                            sequence,
                        )?;
                        let raw = encode_uca_node_locator_v2(&signed, domain, position)?;
                        client
                            .put_uca_locator_v2(position, sequence, 5000, raw)
                            .await?;
                        latest = Some(signed);
                    }
                    // The peer has not published a public-read record.
                    ensure!(client.share_udp_lease_v1(position, 22).await?);
                    let device = client
                        .next_uca_locator_key_v2(position, [0; 32])
                        .await?
                        .context("no UCA device after publication")?;
                    ensure!(device == publisher);
                    ensure!(client
                        .next_uca_locator_key_v2(position, owner)
                        .await?
                        .is_none());
                    ensure!(client
                        .next_uca_locator_key_v2(other, [0; 32])
                        .await?
                        .is_none());
                    let stored = client
                        .get_uca_locator_v2(position, &device)
                        .await?
                        .context("UCA locator disappeared")?;
                    let decoded = decode_uca_node_locator_v2(
                        &stored.ciphertext,
                        &device,
                        domain,
                        position,
                        now,
                        &client_identity,
                    )?;
                    ensure!(stored.revision == 22 && Some(decoded) == latest);
                    ensure!(decode_uca_node_locator_v2(
                        &stored.ciphertext,
                        &device,
                        domain,
                        other,
                        now,
                        &client_identity,
                    )
                    .is_err());
                    ensure!(decode_uca_node_locator_v2(
                        &stored.ciphertext,
                        &node_pin,
                        domain,
                        position,
                        now,
                        &client_identity,
                    )
                    .is_err());

                    let mut read_route = route;
                    read_route.address.direct.clear();
                    read_route.address.relays = vec!["https://relay.example/".into()];
                    let mut read_endpoint = read_route.endpoint()?;
                    read_endpoint.max_bytes_per_minute = NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE;
                    let public_read = crate::product_directory::sign_relay_record_v1(
                        &client_identity,
                        public_read_locator_id_v1(domain),
                        vec![read_endpoint],
                        now,
                        now + 5000,
                        12,
                    )?;
                    let read_wire = encode_public_read_locator_v1(&public_read, domain)?;
                    ensure!(
                        client
                            .put_observation_provider_v1(
                                position,
                                public_read.sequence,
                                5000,
                                read_wire.clone()
                            )
                            .await?
                    );
                    ensure!(
                        client.sample_observation_provider_v1().await?
                            == Some((position, publisher.to_vec()))
                    );
                    ensure!(client.rpc_phase == "complete");
                    ensure!(client.sample_observation_provider_v1().await.is_err());
                    ensure!(client.rpc_phase == "sample-once");
                    let key = client
                        .sample_public_read_key_v1()
                        .await?
                        .context("no public read service")?;
                    ensure!(key == client_identity.public_key());
                    let record = client
                        .get_public_read_locator_v1(&key)
                        .await?
                        .context("read locator absent")?;
                    ensure!(
                        record.ciphertext == read_wire && record.revision == public_read.sequence
                    );
                    ensure!(
                        decode_public_read_locator_v1(
                            &record.ciphertext,
                            &key,
                            domain,
                            now,
                            &client_identity
                        )? == public_read
                    );
                    if fixture == PublicRpcFixture::CurrentWrongUca {
                        let unauthorized = crate::product_directory::sign_relay_record_v1(
                            &client_identity,
                            uca_node_locator_id_v2(domain, other)?,
                            vec![endpoint],
                            now,
                            now + 5000,
                            23,
                        )?;
                        let wire = encode_uca_node_locator_v2(&unauthorized, domain, other)?;
                        let rejected = client
                            .put_uca_locator_v2(other, 23, 5000, wire)
                            .await
                            .expect_err("valid signature must not authorize another UCA");
                        // QUIC may deliver the close before the written rejection.
                        ensure!(
                            client.failed
                                && (rejected.to_string() == "discovery node rejected request"
                                    || is_service_transport_failure(&rejected)),
                            "{rejected:#}"
                        );
                        return Ok(());
                    }
                    let stale = crate::product_directory::sign_relay_record_v1(
                        &client_identity,
                        native_locator_id_v1(domain),
                        vec![endpoint],
                        now,
                        now + 5000,
                        10,
                    )?;
                    ensure!(client
                        .put_node_locator_v1(2, 5000, encode_node_locator_v1(&stale, domain)?)
                        .await
                        .is_err());
                    ensure!(client.failed);
                    Ok(())
                })
            },
        );
        let (server, client) = tokio::join!(node, client);
        client.context("public RPC fixture client")?;
        server.context("public RPC fixture server")?;
        if !fixture.is_current() {
            return Ok(());
        }
        let mut store = check.lock().unwrap();
        ensure!(
            store
                .get(owner, Instant::now())?
                .context("private record changed")?
                .ciphertext
                == vec![19; 64]
        );
        ensure!(
            store
                .node_locator_v1(owner, Instant::now())?
                .context("publisher record lost")?
                .revision
                == 1
        );
        ensure!(store.stats(Instant::now())?.live_records == 4);
        if fixture == PublicRpcFixture::CurrentWrongUca {
            ensure!(wrong_address_checked.load(std::sync::atomic::Ordering::Relaxed));
            let other = ProofPositionV2 {
                transaction_index: 3,
                ..uca_position()
            };
            ensure!(store
                .next_uca_locator_key_v2(other, [0; 32], Instant::now())?
                .is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_diagnostic_delay_precedes_lookup_once_without_holding_store() -> Result<()> {
        let _permit = SERIAL.acquire().await?;
        assert_eq!(DIAGNOSTIC_LOOKUP_DELAY, Duration::from_secs(10));
        let client_identity = TransportIdentity::from_bytes(&[101; 32]);
        let node_identity = TransportIdentity::from_bytes(&[102; 32]);
        let client_pin = client_identity.public_key().to_vec();
        let node_pin = node_identity.public_key().to_vec();
        let instance = [103; 32];
        let first_slot = [104; 32];
        let second_slot = [105; 32];
        let body = vec![106; 64];
        let first_digest: [u8; 32] = Sha256::digest(&body).into();
        let deadline = Instant::now() + Duration::from_secs(10);
        let delay = Duration::from_millis(250);
        let store = Arc::new(Mutex::new(RendezvousStoreV1::new(instance, deadline)?));
        let events = Arc::new(Mutex::new(Vec::new()));
        let node_store = store.clone();
        let janitor_store = store.clone();
        let node_events = events.clone();
        let client_events = events.clone();
        let (node_tx, node_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let (started_tx, started_rx) = oneshot::channel();
        let node = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    node_tx.send(scope.address()?).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.accept(peer.endpoint_key).await?).into();
                    let mut started_tx = Some(started_tx);
                    let owner = serve_rendezvous_inner(
                        &mut stream,
                        &node_identity,
                        std::slice::from_ref(&client_pin),
                        node_store,
                        &mut |_, _| Ok(()),
                        Some(delay),
                        &mut |stage| {
                            node_events.lock().unwrap().push(stage);
                            if stage == DiscoveryLookupDelayStage::Started {
                                started_tx.take().expect("delay repeated").send(()).unwrap();
                            }
                            Ok(())
                        },
                    )
                    .await?;
                    ensure!(owner == client_pin);
                    Ok(())
                })
            },
        );
        let client = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    client_tx.send(scope.address()?).unwrap();
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.connect(&node_rx.await?).await?).into();
                    let mut client =
                        DiscoveryClient::connect(&mut stream, &client_identity, node_pin, instance)
                            .await?;
                    ensure!(client_events.lock().unwrap().is_empty());
                    client.put(first_slot, 1, 30_000, body.clone()).await?;
                    // Authentication and publication must not enter the pause.
                    ensure!(client_events.lock().unwrap().is_empty());
                    ensure!(client.get(first_slot).await?.is_none());
                    client.put(second_slot, 1, 30_000, body.clone()).await?;
                    let second = client
                        .get(second_slot)
                        .await?
                        .context("second record missing")?;
                    ensure!(second.ciphertext == body);
                    ensure!(
                        client
                            .ack(second_slot, second.revision, second.digest)
                            .await?
                    );
                    client.close().await
                })
            },
        );
        let janitor = async move {
            started_rx.await?;
            // Independent maintenance must acquire the store during the actual
            // pause. Removing a real published record here makes an early
            // store.get observably wrong: the client must receive MISSING.
            let mut store = janitor_store
                .try_lock()
                .map_err(|_| anyhow::anyhow!("diagnostic pause held the store lock"))?;
            ensure!(store.stats(Instant::now())?.live_records == 1);
            ensure!(store.ack(first_slot, 1, first_digest, Instant::now())?);
            Ok::<(), anyhow::Error>(())
        };
        let (node, client, janitor) = tokio::join!(node, client, janitor);
        node?;
        client?;
        janitor?;
        assert!(matches!(events.lock().unwrap().as_slice(), [
            DiscoveryLookupDelayStage::Started,
            DiscoveryLookupDelayStage::Released { elapsed_ms }
        ] if *elapsed_ms >= delay.as_millis() as u64));
        assert_eq!(store.lock().unwrap().stats(Instant::now())?.live_records, 0);
        Ok(())
    }

    #[derive(Clone, Copy)]
    enum LookupDelayFailureFixture {
        MalformedRevision,
        MalformedTtl,
        MalformedBody,
        WrongInstance,
        ObserverStarted,
        ObserverReleased,
        CancelDuringPause,
        RevokeAtReleased,
    }

    async fn lookup_delay_failure_fixture(
        fixture: LookupDelayFailureFixture,
    ) -> Result<(anyhow::Error, Vec<DiscoveryLookupDelayStage>)> {
        use std::sync::atomic::{AtomicBool, Ordering};

        let _permit = SERIAL.acquire().await?;
        let client_identity = TransportIdentity::from_bytes(&[111; 32]);
        let node_identity = TransportIdentity::from_bytes(&[112; 32]);
        let client_pin = client_identity.public_key().to_vec();
        let node_pin = node_identity.public_key().to_vec();
        let instance = [113; 32];
        let deadline = Instant::now() + Duration::from_secs(10);
        let store = Arc::new(Mutex::new(RendezvousStoreV1::new(instance, deadline)?));
        let events = Arc::new(Mutex::new(Vec::new()));
        let node_events = events.clone();
        let revoked = Arc::new(AtomicBool::new(false));
        let gate_revoked = revoked.clone();
        let observer_revoked = revoked.clone();
        let (node_tx, node_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let (started_tx, started_rx) = oneshot::channel();
        let (node_done_tx, node_done_rx) = oneshot::channel();
        let node = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, move || {
                ensure!(
                    !gate_revoked.load(Ordering::Acquire),
                    "lookup fixture revoked"
                );
                Ok(())
            })?,
            move |scope| {
                Box::pin(async move {
                    node_tx.send(scope.address()?).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.accept(peer.endpoint_key).await?).into();
                    let mut started_tx = Some(started_tx);
                    serve_rendezvous_inner(
                        &mut stream,
                        &node_identity,
                        std::slice::from_ref(&client_pin),
                        store,
                        &mut |_, _| Ok(()),
                        Some(Duration::from_millis(150)),
                        &mut |stage| {
                            node_events.lock().unwrap().push(stage);
                            if stage == DiscoveryLookupDelayStage::Started {
                                started_tx.take().unwrap().send(()).unwrap();
                            }
                            if matches!(
                                (fixture, stage),
                                (
                                    LookupDelayFailureFixture::ObserverStarted,
                                    DiscoveryLookupDelayStage::Started
                                ) | (
                                    LookupDelayFailureFixture::ObserverReleased,
                                    DiscoveryLookupDelayStage::Released { .. }
                                )
                            ) {
                                return Err(ObserverRefused.into());
                            }
                            if matches!(
                                (fixture, stage),
                                (
                                    LookupDelayFailureFixture::RevokeAtReleased,
                                    DiscoveryLookupDelayStage::Released { .. }
                                )
                            ) {
                                observer_revoked.store(true, Ordering::Release);
                            }
                            Ok(())
                        },
                    )
                    .await?;
                    Ok(())
                })
            },
        );
        let node = async move {
            let result = node.await;
            // Aborting a revoked/error scope does not promise timely delivery
            // of a QUIC close packet. Test local termination independently of
            // whether the peer has already observed its transport's EOF.
            let _ = node_done_tx.send(());
            result
        };
        let client = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    client_tx.send(scope.address()?).unwrap();
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.connect(&node_rx.await?).await?).into();
                    let mut client =
                        DiscoveryClient::connect(&mut stream, &client_identity, node_pin, instance)
                            .await?;
                    let revision = u64::from(matches!(
                        fixture,
                        LookupDelayFailureFixture::MalformedRevision
                    ));
                    let ttl_ms =
                        u32::from(matches!(fixture, LookupDelayFailureFixture::MalformedTtl));
                    let body = if matches!(fixture, LookupDelayFailureFixture::MalformedBody) {
                        vec![1]
                    } else {
                        Vec::new()
                    };
                    if matches!(fixture, LookupDelayFailureFixture::WrongInstance) {
                        client.instance = [114; 32];
                    }
                    let request = client.request(GET, [115; 32], revision, ttl_ms, body);
                    tokio::pin!(request);
                    tokio::select! {
                        biased;
                        reply = &mut request => ensure!(reply.is_err(),
                            "rejected diagnostic lookup returned a successful reply"),
                        ended = node_done_rx => ended?,
                    }
                    // If local node termination won, dropping this pending
                    // request also drops its entire client stream below. Never
                    // restart a partially received response on the same stream.
                    Ok(())
                })
            },
        );
        let cancellation = async move {
            let started = started_rx.await;
            if matches!(fixture, LookupDelayFailureFixture::CancelDuringPause) {
                started?;
                tokio::time::sleep(Duration::from_millis(20)).await;
                revoked.store(true, Ordering::Release);
            }
            Ok::<(), anyhow::Error>(())
        };
        let (node, client, cancellation) = tokio::join!(node, client, cancellation);
        client?;
        cancellation?;
        let error = node.expect_err("fault fixture returned a successful service");
        let events = events.lock().unwrap().clone();
        Ok((error, events))
    }

    #[tokio::test]
    async fn real_quic_malformed_get_never_enters_diagnostic_delay() -> Result<()> {
        for fixture in [
            LookupDelayFailureFixture::MalformedRevision,
            LookupDelayFailureFixture::MalformedTtl,
            LookupDelayFailureFixture::MalformedBody,
            LookupDelayFailureFixture::WrongInstance,
        ] {
            let (error, events) = lookup_delay_failure_fixture(fixture).await?;
            assert!(events.is_empty());
            assert!(!is_service_transport_failure(&error), "{error:#}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_diagnostic_delay_observer_errors_remain_terminal() -> Result<()> {
        for fixture in [
            LookupDelayFailureFixture::ObserverStarted,
            LookupDelayFailureFixture::ObserverReleased,
        ] {
            let (error, events) = lookup_delay_failure_fixture(fixture).await?;
            assert!(matches!(error.downcast_ref::<BoundSessionError>(),
                Some(BoundSessionError::Local(source)) if source.is::<ObserverRefused>()));
            assert!(!is_service_transport_failure(&error), "{error:#}");
            assert_eq!(events.first(), Some(&DiscoveryLookupDelayStage::Started));
            assert_eq!(
                events.len(),
                if matches!(fixture, LookupDelayFailureFixture::ObserverStarted) {
                    1
                } else {
                    2
                }
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_scope_revocation_during_diagnostic_delay_never_releases_lookup() -> Result<()>
    {
        for fixture in [
            LookupDelayFailureFixture::CancelDuringPause,
            LookupDelayFailureFixture::RevokeAtReleased,
        ] {
            let (error, events) = lookup_delay_failure_fixture(fixture).await?;
            assert!(error.to_string().contains("lookup fixture revoked"));
            assert!(!is_service_transport_failure(&error));
            assert_eq!(events.first(), Some(&DiscoveryLookupDelayStage::Started));
            assert_eq!(
                events.len(),
                if matches!(fixture, LookupDelayFailureFixture::CancelDuringPause) {
                    1
                } else {
                    2
                }
            );
        }
        Ok(())
    }

    #[derive(Clone, Copy)]
    enum ClientRejectionFixture {
        IncompleteHandshake,
        ObserverElapsed,
        ObserverRefusal,
        MalformedResponse,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("local test observer refused")]
    struct ObserverRefused;

    async fn client_rejection_fixture(
        fixture: ClientRejectionFixture,
    ) -> Result<(anyhow::Error, Vec<BoundSessionStage>)> {
        let _permit = SERIAL.acquire().await?;
        // Real local QUIC streams with explicit fixture keys, no relay or DNS.
        // The node receives an actual bound offer before the test may complete.
        let client_identity = TransportIdentity::from_bytes(&[81; 32]);
        let node_pin = TransportIdentity::from_bytes(&[82; 32])
            .public_key()
            .to_vec();
        let deadline = Instant::now() + Duration::from_secs(10);
        let (node_tx, node_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let (offer_tx, offer_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let node = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    node_tx.send(scope.address()?).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.accept(peer.endpoint_key).await?).into();
                    crate::transport_binding::structured::decode_offer(
                        &stream.read_frame().await?,
                    )?;
                    offer_tx.send(()).unwrap();
                    if matches!(fixture, ClientRejectionFixture::MalformedResponse) {
                        stream.write_frame(b"{}").await?;
                    }
                    // Keep the carrier alive until the client has classified
                    // its error. A remote drop must not cause the timeout case.
                    done_rx.await?;
                    Ok(())
                })
            },
        );
        let client = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    client_tx.send(scope.address()?).unwrap();
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.connect(&node_rx.await?).await?).into();
                    // This Elapsed came from an unrelated operation. Returning
                    // it through an observer must not grant a discovery retry.
                    let mut observer_elapsed = Some(
                        tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
                            .await
                            .expect_err("pending operation completed"),
                    );
                    let mut stages = Vec::new();
                    let result = DiscoveryClient::connect_observed_with_timeout(
                        &mut stream,
                        &client_identity,
                        node_pin,
                        [83; 32],
                        &mut |stage, _| {
                            stages.push(stage);
                            match fixture {
                                ClientRejectionFixture::ObserverElapsed => {
                                    Err(observer_elapsed.take().unwrap().into())
                                }
                                ClientRejectionFixture::ObserverRefusal => {
                                    Err(ObserverRefused.into())
                                }
                                _ => Ok(()),
                            }
                        },
                        Duration::from_secs(1),
                    )
                    .await;
                    let error = match result {
                        Err(error) => error,
                        Ok(_) => {
                            anyhow::bail!("incomplete or rejected handshake exposed an RPC client")
                        }
                    };
                    offer_rx.await?;
                    done_tx.send(()).unwrap();
                    Ok((error, stages))
                })
            },
        );
        let (node, client) = tokio::join!(node, client);
        node?;
        client
    }

    #[tokio::test]
    async fn real_quic_incomplete_authentication_has_only_local_timeout_marker() -> Result<()> {
        let (error, stages) =
            client_rejection_fixture(ClientRejectionFixture::IncompleteHandshake).await?;
        assert!(
            error.is::<DiscoveryAuthenticationTimeout>(),
            "local authentication deadline was not typed: {error:#}"
        );
        assert!(!error.is::<tokio::time::error::Elapsed>());
        assert_eq!(stages, [BoundSessionStage::OfferWritten]);
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_observer_elapsed_cannot_claim_authentication_timeout() -> Result<()> {
        let (error, stages) =
            client_rejection_fixture(ClientRejectionFixture::ObserverElapsed).await?;
        assert!(!error.is::<DiscoveryAuthenticationTimeout>());
        assert!(matches!(error.downcast_ref::<BoundSessionError>(),
            Some(BoundSessionError::Local(source)) if source.is::<tokio::time::error::Elapsed>()));
        assert_eq!(stages, [BoundSessionStage::OfferWritten]);
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_observer_refusal_remains_terminal() -> Result<()> {
        let (error, stages) =
            client_rejection_fixture(ClientRejectionFixture::ObserverRefusal).await?;
        assert!(!error.is::<DiscoveryAuthenticationTimeout>());
        assert!(matches!(error.downcast_ref::<BoundSessionError>(),
            Some(BoundSessionError::Local(source)) if source.is::<ObserverRefused>()));
        assert_eq!(stages, [BoundSessionStage::OfferWritten]);
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_malformed_response_remains_authentication_failure() -> Result<()> {
        let (error, stages) =
            client_rejection_fixture(ClientRejectionFixture::MalformedResponse).await?;
        assert!(!error.is::<DiscoveryAuthenticationTimeout>());
        assert!(!is_service_transport_failure(&error));
        assert!(matches!(
            error.downcast_ref::<BoundSessionError>(),
            Some(BoundSessionError::Authentication(_))
        ));
        assert_eq!(stages, [BoundSessionStage::OfferWritten]);
        Ok(())
    }

    #[derive(Clone, Copy)]
    enum ServiceFailureFixture {
        Disconnect,
        MalformedEnvelope,
        TamperedCiphertext,
        MalformedRpc,
        TrailingAfterClose,
    }

    async fn service_failure_fixture(fixture: ServiceFailureFixture) -> Result<anyhow::Error> {
        let _permit = SERIAL.acquire().await?;
        // These explicit identities and local QUIC sockets belong only to this
        // test. The initial successful GET proves both Finished messages were
        // accepted before exercising the service's RPC/transport distinction.
        let client_identity = TransportIdentity::from_bytes(&[91; 32]);
        let node_identity = TransportIdentity::from_bytes(&[92; 32]);
        let client_pin = client_identity.public_key().to_vec();
        let node_pin = node_identity.public_key().to_vec();
        let instance = [93; 32];
        let deadline = Instant::now() + Duration::from_secs(10);
        let store = Arc::new(Mutex::new(RendezvousStoreV1::new(instance, deadline)?));
        let (node_tx, node_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let node = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    node_tx.send(scope.address()?).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.accept(peer.endpoint_key).await?).into();
                    let error = serve_rendezvous(
                        &mut stream,
                        &node_identity,
                        std::slice::from_ref(&client_pin),
                        store,
                    )
                    .await
                    .expect_err("broken or malformed service session completed");
                    done_tx.send(()).unwrap();
                    Ok(error)
                })
            },
        );
        let client = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    client_tx.send(scope.address()?).unwrap();
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.connect(&node_rx.await?).await?).into();
                    let mut client =
                        DiscoveryClient::connect(&mut stream, &client_identity, node_pin, instance)
                            .await?;
                    ensure!(client.get([94; 32]).await?.is_none());
                    match fixture {
                        ServiceFailureFixture::Disconnect => {
                            drop(client);
                            drop(stream);
                        }
                        ServiceFailureFixture::MalformedEnvelope => {
                            client.stream.write_frame(b"invalid envelope").await?;
                        }
                        ServiceFailureFixture::TamperedCiphertext => {
                            let message = Message {
                                request: [95; 16],
                                instance,
                                kind: GET,
                                slot: [94; 32],
                                revision: 0,
                                ttl_ms: 0,
                                body: Vec::new(),
                            };
                            let mut payload = DOMAIN.to_vec();
                            payload.extend_from_slice(&message.encode(REQUEST)?);
                            let sequence = client.sequence + 1;
                            let frame = NovoRudpTransportFrameV0::new(
                                NovoRudpTransportFrameKindV0::Data,
                                client.channel.session_id(),
                                STREAM,
                                sequence,
                                sequence,
                                0,
                                payload,
                            );
                            let mut envelope = client.channel.seal_novorudp_frame(&frame)?;
                            envelope.ciphertext[0] ^= 1;
                            client
                                .stream
                                .write_frame(&encode_iroh_envelope_v1(&envelope)?)
                                .await?;
                        }
                        ServiceFailureFixture::MalformedRpc => {
                            let request = Message {
                                request: [95; 16],
                                instance,
                                kind: 255,
                                slot: [0; 32],
                                revision: 0,
                                ttl_ms: 0,
                                body: Vec::new(),
                            };
                            send(
                                client.stream,
                                &mut client.channel,
                                client.sequence + 1,
                                &request,
                                REQUEST,
                            )
                            .await?;
                        }
                        ServiceFailureFixture::TrailingAfterClose => {
                            let reply = client.request(CLOSE, [0; 32], 0, 0, Vec::new()).await?;
                            ensure!(reply.kind == CLOSED && reply.is_empty());
                            // The server's finish must reject real trailing data,
                            // not classify its validation error as disconnect.
                            // It may close the carrier as soon as the first byte
                            // arrives, so the writer itself may fail as well.
                            let _ = client.stream.write_frame(b"unexpected trailing data").await;
                        }
                    }
                    done_rx.await?;
                    Ok(())
                })
            },
        );
        let (node, client) = tokio::join!(node, client);
        client?;
        node
    }

    #[tokio::test]
    async fn real_quic_disconnected_service_has_only_typed_io_failure() -> Result<()> {
        let error = service_failure_fixture(ServiceFailureFixture::Disconnect).await?;
        assert!(is_service_transport_failure(&error), "{error:#}");
        assert!(error.is::<DiscoveryServiceTransportFailure>());
        assert!(!error.is::<DiscoveryAuthenticationTimeout>());
        let io = error
            .downcast::<DiscoveryServiceTransportFailure>()
            .unwrap()
            .0;
        assert!(io.is::<crate::iroh_transport::IrohStreamIoFailureV1>());
        let bound: anyhow::Error = BoundSessionError::Transport(io).into();
        assert!(is_service_transport_failure(&bound));
        // An observer returning a saved transport error is still a local
        // failure, not a current stream cancellation. Do not search through
        // arbitrary error causes past the BoundSessionError category.
        let observer: anyhow::Error = BoundSessionError::Local(bound).into();
        assert!(!is_service_transport_failure(&observer));
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_bad_envelope_and_aead_are_not_service_transport_failures() -> Result<()> {
        for fixture in [
            ServiceFailureFixture::MalformedEnvelope,
            ServiceFailureFixture::TamperedCiphertext,
        ] {
            let error = service_failure_fixture(fixture).await?;
            assert!(!is_service_transport_failure(&error), "{error:#}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn real_quic_bad_rpc_and_trailing_data_are_not_service_transport_failures() -> Result<()>
    {
        for fixture in [
            ServiceFailureFixture::MalformedRpc,
            ServiceFailureFixture::TrailingAfterClose,
        ] {
            let error = service_failure_fixture(fixture).await?;
            assert!(!is_service_transport_failure(&error), "{error:#}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn service_classifier_rejects_untyped_transport_timer_auth_and_observer_errors() {
        let elapsed = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
            .await
            .unwrap_err();
        for error in [
            anyhow::anyhow!("unknown carrier failure"),
            BoundSessionError::Transport(anyhow::anyhow!("unknown transport failure")).into(),
            BoundSessionError::Authentication(anyhow::anyhow!("pin differs")).into(),
            BoundSessionError::Local(ObserverRefused.into()).into(),
            DiscoveryAuthenticationTimeout(()).into(),
            elapsed.into(),
        ] {
            assert!(!is_service_transport_failure(&error), "{error:#}");
        }
    }

    #[tokio::test]
    async fn real_quic_discovery_wrappers_observe_auth_before_rpc() -> Result<()> {
        let _permit = SERIAL.acquire().await?;
        // Independent, explicit localhost fixture identities; never UCA or
        // production discovery credentials. No relay or DNS is contacted.
        let client_identity = TransportIdentity::from_bytes(&[71; 32]);
        let node_identity = TransportIdentity::from_bytes(&[72; 32]);
        let client_pin = client_identity.public_key().to_vec();
        let node_pin = node_identity.public_key().to_vec();
        let instance = [73; 32];
        let deadline = Instant::now() + Duration::from_secs(10);
        let store = Arc::new(Mutex::new(RendezvousStoreV1::new(instance, deadline)?));
        let node_store = store.clone();
        let (node_tx, node_rx) = oneshot::channel();
        let (client_tx, client_rx) = oneshot::channel();
        let node = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    node_tx.send(scope.address()?).unwrap();
                    let peer: IrohAddressV1 = client_rx.await?;
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.accept(peer.endpoint_key).await?).into();
                    let mut stages = Vec::new();
                    let owner = serve_rendezvous_observed(
                        &mut stream,
                        &node_identity,
                        std::slice::from_ref(&client_pin),
                        node_store,
                        &mut |stage, path| {
                            ensure!(matches!(path, "direct" | "relay" | "other" | "unknown"));
                            stages.push(stage);
                            Ok(())
                        },
                    )
                    .await?;
                    ensure!(owner == client_pin);
                    ensure!(
                        stages
                            == [
                                BoundSessionStage::OfferVerified,
                                BoundSessionStage::ResponseWritten,
                                BoundSessionStage::FinishedWritten,
                                BoundSessionStage::FinishedVerified,
                            ]
                    );
                    Ok(())
                })
            },
        );
        let client = with_iroh_scope_v1(
            local_config(),
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    client_tx.send(scope.address()?).unwrap();
                    let mut stream: CarrierStreamV1<'_> =
                        (scope.connect(&node_rx.await?).await?).into();
                    let mut stages = Vec::new();
                    let mut client = DiscoveryClient::connect_observed(
                        &mut stream,
                        &client_identity,
                        node_pin,
                        instance,
                        &mut |stage, path| {
                            ensure!(matches!(path, "direct" | "relay" | "other" | "unknown"));
                            stages.push(stage);
                            Ok(())
                        },
                    )
                    .await?;
                    ensure!(
                        stages
                            == [
                                BoundSessionStage::OfferWritten,
                                BoundSessionStage::ResponseVerified,
                                BoundSessionStage::FinishedWritten,
                                BoundSessionStage::FinishedVerified,
                            ]
                    );
                    ensure!(client.get([74; 32]).await?.is_none());
                    client.close().await
                })
            },
        );
        let (node, client) = tokio::join!(node, client);
        node?;
        client?;
        let stats = store.lock().unwrap().stats(Instant::now())?;
        assert_eq!(stats.live_records, 0);
        assert_eq!(stats.retained_slots, 0);
        Ok(())
    }

    #[test]
    fn codec_bounds_purpose_lengths_and_trailing_bytes() {
        let message = Message {
            request: [1; 16],
            instance: [2; 32],
            kind: PUT,
            slot: [3; 32],
            revision: 9,
            ttl_ms: 30_000,
            body: vec![4; 4096],
        };
        let wire = message.encode(REQUEST).unwrap();
        let decoded = Message::decode(&wire, REQUEST).unwrap();
        assert_eq!(decoded.body, message.body);
        assert_eq!(decoded.revision, 9);
        assert!(Message::decode(&wire, RESPONSE).is_err());
        for size in 0..HEADER {
            assert!(Message::decode(&wire[..size], REQUEST).is_err());
        }
        let mut trailing = wire.clone();
        trailing.push(0);
        assert!(Message::decode(&trailing, REQUEST).is_err());
        let mut bad = wire;
        bad[HEADER - 1] ^= 1;
        assert!(Message::decode(&bad, REQUEST).is_err());
    }
}
