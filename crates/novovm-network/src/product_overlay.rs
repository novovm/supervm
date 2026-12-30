use crate::novorudp::diagnostics::{io_span, IoPhase};
use crate::novorudp::{NovoRudpTransportFrameDecodeErrorV0, NovoRudpTransportFrameV0};
pub mod binary;
pub mod handshake_wire;
mod identity;
pub(crate) mod session_finish;
use chacha20poly1305::{aead::AeadInPlace, ChaCha20Poly1305, KeyInit, Nonce, Tag};
use hkdf::Hkdf;
pub use identity::{
    TransportIdentity, TransportSignatureProvider, TransportVerifier, MLDSA65_PUBLIC_KEY_BYTES,
    MLDSA65_SIGNATURE_BYTES, MLDSA65_SUITE,
};
use k256::elliptic_curve::Generate;
use k256::{ecdh::diffie_hellman, elliptic_curve::sec1::ToSec1Point, PublicKey, SecretKey};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const PRODUCT_OVERLAY_PROTOCOL_VERSION_V1: u16 = 2;
/// Explicit native session-relative proof. Never interpreted as a UTC credential.
pub(crate) const NATIVE_SESSION_VERSION: u16 = 3;
const NATIVE_SESSION_DOMAIN: &[u8] = b"novovm-native-session-clock-mldsa65-v3";

fn handshake_domain(version: u16) -> &'static [u8] {
    if version == NATIVE_SESSION_VERSION {
        NATIVE_SESSION_DOMAIN
    } else {
        PRODUCT_OVERLAY_HANDSHAKE_DOMAIN_V1
    }
}
/// Bound differences between independently synchronized device clocks. This
/// tolerates future issuance only; signed expiration remains a strict deadline.
pub const PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1: u64 = 5_000;
pub const PRODUCT_OVERLAY_HANDSHAKE_DOMAIN_V1: &[u8] =
    b"novovm-product-overlay-handshake-mldsa65-v2";
pub const PRODUCT_OVERLAY_SECURE_FRAME_DOMAIN_V1: &[u8] = b"novovm-product-overlay-secure-frame-v1";

#[derive(Debug, Error)]
pub enum ProductOverlayErrorV1 {
    #[error("unsupported product overlay version: {0}")]
    UnsupportedVersion(u16),
    #[error("handshake message is outside its validity window")]
    HandshakeExpired,
    #[error("handshake identity does not match the declared peer id")]
    IdentityMismatch,
    #[error("handshake target does not match the expected peer")]
    HandshakeTargetMismatch,
    #[error("handshake transcript does not match the offer")]
    HandshakeTranscriptMismatch,
    #[error("handshake signature is invalid")]
    InvalidHandshakeSignature,
    #[error("handshake key material is invalid")]
    InvalidHandshakeKey,
    #[error("handshake message was replayed")]
    HandshakeReplay,
    #[error("secure frame route does not match the authenticated channel")]
    SecureFrameRouteMismatch,
    #[error("secure frame nonce does not match its sequence")]
    SecureFrameNonceMismatch,
    #[error("secure frame sequence was replayed or is outside the replay window")]
    SecureFrameReplay,
    #[error("secure frame authentication failed")]
    SecureFrameAuthenticationFailed,
    #[error("secure frame sequence exhausted")]
    SecureFrameSequenceExhausted,
    #[error("key derivation failed")]
    KeyDerivationFailed,
    #[error("NOVORUDP frame decode failed: {0}")]
    NovoRudpDecode(#[from] NovoRudpTransportFrameDecodeErrorV0),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeHandshakeOfferV1 {
    pub version: u16,
    pub session_id: [u8; 16],
    pub initiator_peer_id: String,
    pub responder_peer_id: String,
    pub initiator_identity_public_key: Vec<u8>,
    pub initiator_ephemeral_public_key: Vec<u8>,
    pub challenge: [u8; 32],
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeHandshakeResponseV1 {
    pub version: u16,
    pub session_id: [u8; 16],
    pub initiator_peer_id: String,
    pub responder_peer_id: String,
    pub responder_identity_public_key: Vec<u8>,
    pub responder_ephemeral_public_key: Vec<u8>,
    pub challenge: [u8; 32],
    pub response_nonce: [u8; 32],
    pub offer_hash: [u8; 32],
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub signature: Vec<u8>,
}

pub struct NodeHandshakeInitiatorV1 {
    offer: NodeHandshakeOfferV1,
    ephemeral_secret: SecretKey,
    verifier: TransportIdentity,
}

pub struct NodeHandshakeResponderV1 {
    response: NodeHandshakeResponseV1,
    channel: E2eSecureChannelV1,
    authenticated_remote: AuthenticatedPeerV1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedPeerV1 {
    peer_id: String,
    identity_public_key: Vec<u8>,
    session_id: [u8; 16],
    authenticated_at_ms: u64,
}

#[derive(Debug)]
pub struct HandshakeReplayCacheV1 {
    capacity: usize,
    order: VecDeque<[u8; 32]>,
    seen: HashSet<[u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecureNovoRudpEnvelopeV1 {
    pub version: u16,
    pub session_id: [u8; 16],
    pub sender_peer_id: String,
    pub recipient_peer_id: String,
    pub sequence: u64,
    pub nonce: [u8; 12],
    pub ciphertext: Vec<u8>,
}

#[derive(Zeroize, ZeroizeOnDrop)]
struct E2eSessionSecretsV1 {
    initiator_to_responder_key: [u8; 32],
    responder_to_initiator_key: [u8; 32],
    initiator_nonce_prefix: [u8; 4],
    responder_nonce_prefix: [u8; 4],
}

#[derive(Zeroize, ZeroizeOnDrop)]
pub struct E2eSecureChannelV1 {
    session_id: [u8; 16],
    local_peer_id: String,
    remote_peer_id: String,
    outbound_key: [u8; 32],
    inbound_key: [u8; 32],
    outbound_nonce_prefix: [u8; 4],
    inbound_nonce_prefix: [u8; 4],
    outbound_sequence: u64,
    outbound_aad: Vec<u8>,
    inbound_aad: Vec<u8>,
    #[zeroize(skip)]
    inbound_replay: SlidingReplayWindowV1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlidingReplayWindowV1 {
    width: u32,
    highest_sequence: Option<u64>,
    bitmap: u128,
}

impl HandshakeReplayCacheV1 {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            seen: HashSet::new(),
        }
    }

    fn insert_once(&mut self, fingerprint: [u8; 32]) -> bool {
        if self.seen.contains(&fingerprint) {
            return false;
        }
        self.seen.insert(fingerprint);
        self.order.push_back(fingerprint);
        while self.order.len() > self.capacity {
            if let Some(expired) = self.order.pop_front() {
                self.seen.remove(&expired);
            }
        }
        true
    }
}

impl Default for HandshakeReplayCacheV1 {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl SlidingReplayWindowV1 {
    #[must_use]
    pub fn new(width: u32) -> Self {
        Self {
            width: width.clamp(1, 128),
            highest_sequence: None,
            bitmap: 0,
        }
    }

    #[must_use]
    pub fn would_accept(&self, sequence: u64) -> bool {
        let Some(highest) = self.highest_sequence else {
            return true;
        };
        if sequence > highest {
            return true;
        }
        let distance = highest - sequence;
        distance < u64::from(self.width) && (self.bitmap & (1u128 << distance)) == 0
    }

    pub(crate) fn mark_authenticated(&mut self, sequence: u64) -> bool {
        if !self.would_accept(sequence) {
            return false;
        }
        match self.highest_sequence {
            None => {
                self.highest_sequence = Some(sequence);
                self.bitmap = 1;
            }
            Some(highest) if sequence > highest => {
                let advance = sequence - highest;
                self.bitmap = if advance >= u64::from(self.width) {
                    1
                } else {
                    (self.bitmap << advance) | 1
                };
                self.highest_sequence = Some(sequence);
            }
            Some(highest) => {
                self.bitmap |= 1u128 << (highest - sequence);
            }
        }
        true
    }
}

impl NodeHandshakeInitiatorV1 {
    #[cfg(test)]
    pub(crate) fn start_native_test(
        identity: &TransportIdentity,
        responder: impl Into<String>,
        _fixture_wall_ms: u64,
        ttl_ms: u64,
    ) -> Result<Self, ProductOverlayErrorV1> {
        Self::start_native_session(identity, responder.into(), ttl_ms)
    }
    /// Only the native handshake owner may use this relative proof; it must
    /// enforce its immutable monotonic deadline and exchange Finished.
    pub(crate) fn start_native_session(
        identity: &TransportIdentity,
        responder: String,
        ttl_ms: u64,
    ) -> Result<Self, ProductOverlayErrorV1> {
        Self::start_mode(identity, responder, 0, ttl_ms, NATIVE_SESSION_VERSION)
    }
    pub fn start(
        identity: &TransportIdentity,
        responder_peer_id: impl Into<String>,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<Self, ProductOverlayErrorV1> {
        Self::start_mode(
            identity,
            responder_peer_id.into(),
            now_ms,
            ttl_ms,
            PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
        )
    }

    fn start_mode(
        identity: &TransportIdentity,
        responder_peer_id: String,
        now_ms: u64,
        ttl_ms: u64,
        version: u16,
    ) -> Result<Self, ProductOverlayErrorV1> {
        let ephemeral_secret = SecretKey::generate();
        let mut session_id = [0u8; 16];
        let mut challenge = [0u8; 32];
        OsRng.fill_bytes(&mut session_id);
        OsRng.fill_bytes(&mut challenge);
        let identity_public_key = identity.public_key().to_vec();
        let initiator_peer_id = identity.peer_id();
        let ephemeral_public_key = ephemeral_secret
            .public_key()
            .to_sec1_point(true)
            .as_bytes()
            .to_vec();
        let expires_at_ms = now_ms
            .checked_add(ttl_ms.max(1))
            .ok_or(ProductOverlayErrorV1::HandshakeExpired)?;
        let mut offer = NodeHandshakeOfferV1 {
            version,
            session_id,
            initiator_peer_id,
            responder_peer_id,
            initiator_identity_public_key: identity_public_key,
            initiator_ephemeral_public_key: ephemeral_public_key,
            challenge,
            issued_at_ms: now_ms,
            expires_at_ms,
            signature: Vec::new(),
        };
        offer.signature = identity
            .sign(
                &handshake_offer_signing_bytes_v1(&offer),
                handshake_domain(version),
            )
            .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeSignature)?;
        Ok(Self {
            offer,
            ephemeral_secret,
            verifier: identity.clone(),
        })
    }

    #[must_use]
    pub fn offer(&self) -> &NodeHandshakeOfferV1 {
        &self.offer
    }

    pub fn complete(
        self,
        response: &NodeHandshakeResponseV1,
        now_ms: u64,
        replay_cache: &mut HandshakeReplayCacheV1,
    ) -> Result<E2eSecureChannelV1, ProductOverlayErrorV1> {
        self.complete_owned(response, now_ms, replay_cache)
            .map_err(|failure| failure.1)
    }

    /// Keep the same pending key/offer after malformed UDP responses. Only
    /// success consumes the initiator; a live channel is never recreated.
    pub fn complete_owned(
        self,
        response: &NodeHandshakeResponseV1,
        now_ms: u64,
        replay_cache: &mut HandshakeReplayCacheV1,
    ) -> Result<E2eSecureChannelV1, Box<(Self, ProductOverlayErrorV1)>> {
        self.complete_owned_mode(
            response,
            now_ms,
            replay_cache,
            PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
        )
    }

    pub(crate) fn complete_native_session(
        self,
        response: &NodeHandshakeResponseV1,
        replay: &mut HandshakeReplayCacheV1,
    ) -> Result<E2eSecureChannelV1, Box<(Self, ProductOverlayErrorV1)>> {
        self.complete_owned_mode(response, 0, replay, NATIVE_SESSION_VERSION)
    }

    fn complete_owned_mode(
        self,
        response: &NodeHandshakeResponseV1,
        now_ms: u64,
        replay_cache: &mut HandshakeReplayCacheV1,
        version: u16,
    ) -> Result<E2eSecureChannelV1, Box<(Self, ProductOverlayErrorV1)>> {
        let result = (|| {
            validate_handshake_response_mode(
                &self.offer,
                response,
                now_ms,
                replay_cache,
                &self.verifier,
                version,
            )?;
            let remote_public =
                PublicKey::from_sec1_bytes(&response.responder_ephemeral_public_key)
                    .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeKey)?;
            let secrets = derive_session_secrets_v1(
                &self.ephemeral_secret,
                &remote_public,
                &self.offer,
                response,
            )?;
            Ok(E2eSecureChannelV1::for_initiator(&self.offer, secrets))
        })();
        result.map_err(|error| Box::new((self, error)))
    }
}

impl NodeHandshakeResponderV1 {
    pub(crate) fn respond_native_session(
        offer: &NodeHandshakeOfferV1,
        identity: &TransportIdentity,
        ttl_ms: u64,
        replay: &mut HandshakeReplayCacheV1,
    ) -> Result<Self, ProductOverlayErrorV1> {
        Self::respond_mode(offer, identity, 0, ttl_ms, replay, NATIVE_SESSION_VERSION)
    }
    pub fn respond(
        offer: &NodeHandshakeOfferV1,
        identity: &TransportIdentity,
        now_ms: u64,
        ttl_ms: u64,
        replay_cache: &mut HandshakeReplayCacheV1,
    ) -> Result<Self, ProductOverlayErrorV1> {
        Self::respond_mode(
            offer,
            identity,
            now_ms,
            ttl_ms,
            replay_cache,
            PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
        )
    }

    fn respond_mode(
        offer: &NodeHandshakeOfferV1,
        identity: &TransportIdentity,
        now_ms: u64,
        ttl_ms: u64,
        replay_cache: &mut HandshakeReplayCacheV1,
        version: u16,
    ) -> Result<Self, ProductOverlayErrorV1> {
        validate_handshake_offer_mode(offer, now_ms, replay_cache, identity, version)?;
        let responder_identity_public_key = identity.public_key().to_vec();
        let responder_peer_id = identity.peer_id();
        if responder_peer_id != offer.responder_peer_id {
            return Err(ProductOverlayErrorV1::HandshakeTargetMismatch);
        }
        let initiator_public = PublicKey::from_sec1_bytes(&offer.initiator_ephemeral_public_key)
            .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeKey)?;
        let ephemeral_secret = SecretKey::generate();
        let ephemeral_public_key = ephemeral_secret
            .public_key()
            .to_sec1_point(true)
            .as_bytes()
            .to_vec();
        let mut response_nonce = [0u8; 32];
        OsRng.fill_bytes(&mut response_nonce);
        let expires_at_ms = now_ms
            .checked_add(ttl_ms.max(1))
            .ok_or(ProductOverlayErrorV1::HandshakeExpired)?;
        let mut response = NodeHandshakeResponseV1 {
            version,
            session_id: offer.session_id,
            initiator_peer_id: offer.initiator_peer_id.clone(),
            responder_peer_id,
            responder_identity_public_key,
            responder_ephemeral_public_key: ephemeral_public_key,
            challenge: offer.challenge,
            response_nonce,
            offer_hash: handshake_offer_hash_v1(offer),
            issued_at_ms: now_ms,
            expires_at_ms,
            signature: Vec::new(),
        };
        response.signature = identity
            .sign(
                &handshake_response_signing_bytes_v1(&response),
                handshake_domain(version),
            )
            .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeSignature)?;
        let secrets =
            derive_session_secrets_v1(&ephemeral_secret, &initiator_public, offer, &response)?;
        let channel = E2eSecureChannelV1::for_responder(offer, secrets);
        let authenticated_remote = AuthenticatedPeerV1 {
            peer_id: offer.initiator_peer_id.clone(),
            identity_public_key: offer.initiator_identity_public_key.clone(),
            session_id: offer.session_id,
            authenticated_at_ms: now_ms,
        };
        Ok(Self {
            response,
            channel,
            authenticated_remote,
        })
    }

    #[must_use]
    pub fn response(&self) -> &NodeHandshakeResponseV1 {
        &self.response
    }

    #[must_use]
    pub fn into_channel(self) -> E2eSecureChannelV1 {
        self.channel
    }

    #[must_use]
    pub fn authenticated_remote(&self) -> &AuthenticatedPeerV1 {
        &self.authenticated_remote
    }

    #[must_use]
    pub fn into_parts(self) -> (AuthenticatedPeerV1, E2eSecureChannelV1) {
        (self.authenticated_remote, self.channel)
    }
}

impl AuthenticatedPeerV1 {
    #[must_use]
    pub fn peer_id(&self) -> &str {
        &self.peer_id
    }

    #[must_use]
    pub fn identity_public_key(&self) -> &[u8] {
        &self.identity_public_key
    }

    #[must_use]
    pub fn session_id(&self) -> [u8; 16] {
        self.session_id
    }

    #[must_use]
    pub fn authenticated_at_ms(&self) -> u64 {
        self.authenticated_at_ms
    }
}

impl E2eSecureChannelV1 {
    fn for_initiator(offer: &NodeHandshakeOfferV1, mut secrets: E2eSessionSecretsV1) -> Self {
        Self {
            session_id: offer.session_id,
            local_peer_id: offer.initiator_peer_id.clone(),
            remote_peer_id: offer.responder_peer_id.clone(),
            outbound_key: std::mem::take(&mut secrets.initiator_to_responder_key),
            inbound_key: std::mem::take(&mut secrets.responder_to_initiator_key),
            outbound_nonce_prefix: secrets.initiator_nonce_prefix,
            inbound_nonce_prefix: secrets.responder_nonce_prefix,
            outbound_sequence: 0,
            outbound_aad: prepared_frame_aad_v1(
                &offer.session_id,
                &offer.initiator_peer_id,
                &offer.responder_peer_id,
            ),
            inbound_aad: prepared_frame_aad_v1(
                &offer.session_id,
                &offer.responder_peer_id,
                &offer.initiator_peer_id,
            ),
            inbound_replay: SlidingReplayWindowV1::new(128),
        }
    }

    fn for_responder(offer: &NodeHandshakeOfferV1, mut secrets: E2eSessionSecretsV1) -> Self {
        Self {
            session_id: offer.session_id,
            local_peer_id: offer.responder_peer_id.clone(),
            remote_peer_id: offer.initiator_peer_id.clone(),
            outbound_key: std::mem::take(&mut secrets.responder_to_initiator_key),
            inbound_key: std::mem::take(&mut secrets.initiator_to_responder_key),
            outbound_nonce_prefix: secrets.responder_nonce_prefix,
            inbound_nonce_prefix: secrets.initiator_nonce_prefix,
            outbound_sequence: 0,
            outbound_aad: prepared_frame_aad_v1(
                &offer.session_id,
                &offer.responder_peer_id,
                &offer.initiator_peer_id,
            ),
            inbound_aad: prepared_frame_aad_v1(
                &offer.session_id,
                &offer.initiator_peer_id,
                &offer.responder_peer_id,
            ),
            inbound_replay: SlidingReplayWindowV1::new(128),
        }
    }

    #[must_use]
    pub fn local_peer_id(&self) -> &str {
        &self.local_peer_id
    }

    #[must_use]
    pub fn remote_peer_id(&self) -> &str {
        &self.remote_peer_id
    }

    #[must_use]
    pub fn session_id(&self) -> [u8; 16] {
        self.session_id
    }

    pub fn seal_novorudp_frame(
        &mut self,
        frame: &NovoRudpTransportFrameV0,
    ) -> Result<SecureNovoRudpEnvelopeV1, ProductOverlayErrorV1> {
        let _cost = io_span(IoPhase::SecureSeal);
        let (sequence, nonce) = self.begin_outbound_frame()?;
        let mut ciphertext = {
            let _cost = io_span(IoPhase::FrameEncode);
            frame.encode_for_aead()
        };
        let tag = self.seal_frame_bytes(&nonce, &mut ciphertext)?;
        ciphertext.extend_from_slice(&tag);
        Ok(SecureNovoRudpEnvelopeV1 {
            version: PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
            session_id: self.session_id,
            sender_peer_id: self.local_peer_id.clone(),
            recipient_peer_id: self.remote_peer_id.clone(),
            sequence,
            nonce,
            ciphertext,
        })
    }

    pub(crate) fn seal_novorudp_wire(
        &mut self,
        frame: &NovoRudpTransportFrameV0,
        limit: usize,
    ) -> anyhow::Result<Vec<u8>> {
        let _cost = io_span(IoPhase::SecureSeal);
        let (sequence, nonce) = self.begin_outbound_frame()?;
        let payload_len = u32::try_from(frame.payload.len())?;
        let ciphertext_len = crate::novorudp::HEADER_LEN_V0
            .checked_add(frame.payload.len())
            .and_then(|n| n.checked_add(16))
            .ok_or_else(|| anyhow::anyhow!("native encrypted frame length overflow"))?;
        let mut wire = {
            let _cost = io_span(IoPhase::EnvelopeEncode);
            binary::encode_header(
                binary::Header {
                    version: PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
                    session_id: &self.session_id,
                    sender: &self.local_peer_id,
                    recipient: &self.remote_peer_id,
                    sequence,
                    nonce: &nonce,
                },
                ciphertext_len,
                limit,
            )?
        };
        let prefix = wire.len();
        let allocation = wire.capacity();
        {
            let _cost = io_span(IoPhase::FrameEncode);
            frame.encode_into(payload_len, &mut wire);
        }
        let tag = self.seal_frame_bytes(&nonce, &mut wire[prefix..])?;
        wire.extend_from_slice(&tag);
        debug_assert_eq!(wire.len(), prefix + ciphertext_len);
        debug_assert_eq!(wire.capacity(), allocation);
        Ok(wire)
    }

    fn begin_outbound_frame(&mut self) -> Result<(u64, [u8; 12]), ProductOverlayErrorV1> {
        let sequence = self.outbound_sequence;
        self.outbound_sequence = sequence
            .checked_add(1)
            .ok_or(ProductOverlayErrorV1::SecureFrameSequenceExhausted)?;
        let nonce = secure_frame_nonce_v1(self.outbound_nonce_prefix, sequence);
        update_frame_aad_v1(&mut self.outbound_aad, sequence, &nonce);
        Ok((sequence, nonce))
    }

    fn seal_frame_bytes(
        &self,
        nonce: &[u8; 12],
        bytes: &mut [u8],
    ) -> Result<Tag, ProductOverlayErrorV1> {
        let _cost = io_span(IoPhase::SealAead);
        ChaCha20Poly1305::new((&self.outbound_key).into())
            .encrypt_in_place_detached(Nonce::from_slice(nonce), &self.outbound_aad, bytes)
            .map_err(|_| ProductOverlayErrorV1::SecureFrameAuthenticationFailed)
    }

    pub fn open_novorudp_frame(
        &mut self,
        envelope: &SecureNovoRudpEnvelopeV1,
    ) -> Result<NovoRudpTransportFrameV0, ProductOverlayErrorV1> {
        self.open_novorudp_frame_buffer(envelope, || envelope.ciphertext.clone())
    }

    pub(crate) fn open_novorudp_frame_owned(
        &mut self,
        mut envelope: SecureNovoRudpEnvelopeV1,
    ) -> Result<NovoRudpTransportFrameV0, ProductOverlayErrorV1> {
        let ciphertext = std::mem::take(&mut envelope.ciphertext);
        self.open_novorudp_frame_buffer(&envelope, || ciphertext)
    }

    fn open_novorudp_frame_buffer(
        &mut self,
        envelope: &SecureNovoRudpEnvelopeV1,
        ciphertext: impl FnOnce() -> Vec<u8>,
    ) -> Result<NovoRudpTransportFrameV0, ProductOverlayErrorV1> {
        let _cost = io_span(IoPhase::SecureOpen);
        if envelope.version != PRODUCT_OVERLAY_PROTOCOL_VERSION_V1 {
            return Err(ProductOverlayErrorV1::UnsupportedVersion(envelope.version));
        }
        if envelope.session_id != self.session_id
            || envelope.sender_peer_id != self.remote_peer_id
            || envelope.recipient_peer_id != self.local_peer_id
        {
            return Err(ProductOverlayErrorV1::SecureFrameRouteMismatch);
        }
        let expected_nonce = secure_frame_nonce_v1(self.inbound_nonce_prefix, envelope.sequence);
        if envelope.nonce != expected_nonce {
            return Err(ProductOverlayErrorV1::SecureFrameNonceMismatch);
        }
        if !self.inbound_replay.would_accept(envelope.sequence) {
            return Err(ProductOverlayErrorV1::SecureFrameReplay);
        }
        // Route/version/nonce/replay checks above bind the prepared prefix to
        // this exact envelope; only its sequence and nonce vary in the session.
        update_frame_aad_v1(&mut self.inbound_aad, envelope.sequence, &envelope.nonce);
        let cipher = ChaCha20Poly1305::new((&self.inbound_key).into());
        // Borrowed callers copy only ciphertext, after route/nonce/replay
        // checks. The native owner passes its existing buffer without a copy.
        let mut plaintext = ciphertext();
        {
            let _cost = io_span(IoPhase::OpenAead);
            cipher
                .decrypt_in_place(
                    Nonce::from_slice(&envelope.nonce),
                    &self.inbound_aad,
                    &mut plaintext,
                )
                .map_err(|_| ProductOverlayErrorV1::SecureFrameAuthenticationFailed)?;
        }
        if !self.inbound_replay.mark_authenticated(envelope.sequence) {
            return Err(ProductOverlayErrorV1::SecureFrameReplay);
        }
        let _cost = io_span(IoPhase::FrameDecode);
        Ok(NovoRudpTransportFrameV0::decode(&plaintext)?)
    }
}

#[must_use]
pub fn peer_id_from_mldsa65_public_key_v1(public_key: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"NOVOVM/transport-identity/ML-DSA-65/v2\0");
    digest.update(public_key);
    format!("novovm-mldsa65:{}", hex_lower_v1(&digest.finalize()))
}

pub fn validate_handshake_offer_v1(
    offer: &NodeHandshakeOfferV1,
    now_ms: u64,
    replay_cache: &mut HandshakeReplayCacheV1,
    verifier: &TransportIdentity,
) -> Result<(), ProductOverlayErrorV1> {
    validate_handshake_offer_mode(
        offer,
        now_ms,
        replay_cache,
        verifier,
        PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
    )
}

pub(crate) fn validate_native_session_offer(
    offer: &NodeHandshakeOfferV1,
    replay: &mut HandshakeReplayCacheV1,
    verifier: &TransportIdentity,
) -> Result<(), ProductOverlayErrorV1> {
    validate_handshake_offer_mode(offer, 0, replay, verifier, NATIVE_SESSION_VERSION)
}

fn validate_handshake_offer_mode(
    offer: &NodeHandshakeOfferV1,
    now_ms: u64,
    replay_cache: &mut HandshakeReplayCacheV1,
    verifier: &TransportIdentity,
    version: u16,
) -> Result<(), ProductOverlayErrorV1> {
    if offer.version != version {
        return Err(ProductOverlayErrorV1::UnsupportedVersion(offer.version));
    }
    if version == NATIVE_SESSION_VERSION
        && (offer.issued_at_ms != 0 || offer.expires_at_ms == 0 || offer.expires_at_ms > 60_000)
    {
        return Err(ProductOverlayErrorV1::HandshakeExpired);
    }
    if offer.issued_at_ms > now_ms.saturating_add(PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1)
        || offer.expires_at_ms < offer.issued_at_ms
        || now_ms > offer.expires_at_ms
    {
        return Err(ProductOverlayErrorV1::HandshakeExpired);
    }
    let expected_peer_id = peer_id_from_mldsa65_public_key_v1(&offer.initiator_identity_public_key);
    if offer.initiator_peer_id != expected_peer_id {
        return Err(ProductOverlayErrorV1::IdentityMismatch);
    }
    PublicKey::from_sec1_bytes(&offer.initiator_ephemeral_public_key)
        .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeKey)?;
    verifier
        .verify(
            &offer.initiator_identity_public_key,
            &handshake_offer_signing_bytes_v1(offer),
            handshake_domain(version),
            &offer.signature,
        )
        .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeSignature)?;
    if !replay_cache.insert_once(handshake_offer_hash_v1(offer)) {
        return Err(ProductOverlayErrorV1::HandshakeReplay);
    }
    Ok(())
}

pub fn validate_handshake_response_v1(
    offer: &NodeHandshakeOfferV1,
    response: &NodeHandshakeResponseV1,
    now_ms: u64,
    replay_cache: &mut HandshakeReplayCacheV1,
    verifier: &TransportIdentity,
) -> Result<(), ProductOverlayErrorV1> {
    validate_handshake_response_mode(
        offer,
        response,
        now_ms,
        replay_cache,
        verifier,
        PRODUCT_OVERLAY_PROTOCOL_VERSION_V1,
    )
}

fn validate_handshake_response_mode(
    offer: &NodeHandshakeOfferV1,
    response: &NodeHandshakeResponseV1,
    now_ms: u64,
    replay_cache: &mut HandshakeReplayCacheV1,
    verifier: &TransportIdentity,
    version: u16,
) -> Result<(), ProductOverlayErrorV1> {
    if response.version != version || offer.version != version {
        return Err(ProductOverlayErrorV1::UnsupportedVersion(response.version));
    }
    if version == NATIVE_SESSION_VERSION
        && (offer.issued_at_ms != 0
            || response.issued_at_ms != 0
            || response.expires_at_ms == 0
            || response.expires_at_ms > 60_000)
    {
        return Err(ProductOverlayErrorV1::HandshakeExpired);
    }
    if offer.issued_at_ms > now_ms.saturating_add(PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1)
        || offer.expires_at_ms < offer.issued_at_ms
        || now_ms > offer.expires_at_ms
        || response
            .issued_at_ms
            .saturating_add(PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1)
            < offer.issued_at_ms
        || response.issued_at_ms > now_ms.saturating_add(PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1)
        || response.expires_at_ms < response.issued_at_ms
        || now_ms > response.expires_at_ms
    {
        return Err(ProductOverlayErrorV1::HandshakeExpired);
    }
    if response.session_id != offer.session_id
        || response.initiator_peer_id != offer.initiator_peer_id
        || response.responder_peer_id != offer.responder_peer_id
        || response.challenge != offer.challenge
        || response.offer_hash != handshake_offer_hash_v1(offer)
    {
        return Err(ProductOverlayErrorV1::HandshakeTranscriptMismatch);
    }
    let expected_peer_id =
        peer_id_from_mldsa65_public_key_v1(&response.responder_identity_public_key);
    if response.responder_peer_id != expected_peer_id {
        return Err(ProductOverlayErrorV1::IdentityMismatch);
    }
    PublicKey::from_sec1_bytes(&response.responder_ephemeral_public_key)
        .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeKey)?;
    verifier
        .verify(
            &response.responder_identity_public_key,
            &handshake_response_signing_bytes_v1(response),
            handshake_domain(version),
            &response.signature,
        )
        .map_err(|_| ProductOverlayErrorV1::InvalidHandshakeSignature)?;
    if !replay_cache.insert_once(handshake_response_hash_v1(response)) {
        return Err(ProductOverlayErrorV1::HandshakeReplay);
    }
    Ok(())
}

fn derive_session_secrets_v1(
    local_secret: &SecretKey,
    remote_public: &PublicKey,
    offer: &NodeHandshakeOfferV1,
    response: &NodeHandshakeResponseV1,
) -> Result<E2eSessionSecretsV1, ProductOverlayErrorV1> {
    let shared = diffie_hellman(local_secret.to_nonzero_scalar(), remote_public.as_affine());
    let transcript_hash = handshake_transcript_hash_v1(offer, response);
    let hkdf = Hkdf::<Sha256>::new(Some(&transcript_hash), shared.raw_secret_bytes().as_slice());
    let mut output = [0u8; 72];
    hkdf.expand(b"novovm-product-overlay-session-keys-v1", &mut output)
        .map_err(|_| ProductOverlayErrorV1::KeyDerivationFailed)?;
    let mut initiator_to_responder_key = [0u8; 32];
    let mut responder_to_initiator_key = [0u8; 32];
    let mut initiator_nonce_prefix = [0u8; 4];
    let mut responder_nonce_prefix = [0u8; 4];
    initiator_to_responder_key.copy_from_slice(&output[0..32]);
    responder_to_initiator_key.copy_from_slice(&output[32..64]);
    initiator_nonce_prefix.copy_from_slice(&output[64..68]);
    responder_nonce_prefix.copy_from_slice(&output[68..72]);
    output.zeroize();
    Ok(E2eSessionSecretsV1 {
        initiator_to_responder_key,
        responder_to_initiator_key,
        initiator_nonce_prefix,
        responder_nonce_prefix,
    })
}

fn handshake_offer_signing_bytes_v1(offer: &NodeHandshakeOfferV1) -> Vec<u8> {
    let mut out = Vec::new();
    append_field_v1(&mut out, handshake_domain(offer.version));
    out.extend_from_slice(&offer.version.to_be_bytes());
    out.extend_from_slice(&MLDSA65_SUITE.to_be_bytes());
    out.extend_from_slice(&offer.session_id);
    append_field_v1(&mut out, offer.initiator_peer_id.as_bytes());
    append_field_v1(&mut out, offer.responder_peer_id.as_bytes());
    out.extend_from_slice(&offer.initiator_identity_public_key);
    append_field_v1(&mut out, &offer.initiator_ephemeral_public_key);
    out.extend_from_slice(&offer.challenge);
    out.extend_from_slice(&offer.issued_at_ms.to_be_bytes());
    out.extend_from_slice(&offer.expires_at_ms.to_be_bytes());
    out
}

fn handshake_response_signing_bytes_v1(response: &NodeHandshakeResponseV1) -> Vec<u8> {
    let mut out = Vec::new();
    append_field_v1(&mut out, handshake_domain(response.version));
    out.extend_from_slice(&response.version.to_be_bytes());
    out.extend_from_slice(&MLDSA65_SUITE.to_be_bytes());
    out.extend_from_slice(&response.session_id);
    append_field_v1(&mut out, response.initiator_peer_id.as_bytes());
    append_field_v1(&mut out, response.responder_peer_id.as_bytes());
    out.extend_from_slice(&response.responder_identity_public_key);
    append_field_v1(&mut out, &response.responder_ephemeral_public_key);
    out.extend_from_slice(&response.challenge);
    out.extend_from_slice(&response.response_nonce);
    out.extend_from_slice(&response.offer_hash);
    out.extend_from_slice(&response.issued_at_ms.to_be_bytes());
    out.extend_from_slice(&response.expires_at_ms.to_be_bytes());
    out
}

fn handshake_offer_hash_v1(offer: &NodeHandshakeOfferV1) -> [u8; 32] {
    hash_parts_v1(&[
        b"novovm-product-overlay-offer-hash-v1",
        &handshake_offer_signing_bytes_v1(offer),
        &offer.signature,
    ])
}

fn handshake_response_hash_v1(response: &NodeHandshakeResponseV1) -> [u8; 32] {
    hash_parts_v1(&[
        b"novovm-product-overlay-response-hash-v1",
        &handshake_response_signing_bytes_v1(response),
        &response.signature,
    ])
}

pub(crate) fn handshake_transcript_hash_v1(
    offer: &NodeHandshakeOfferV1,
    response: &NodeHandshakeResponseV1,
) -> [u8; 32] {
    hash_parts_v1(&[
        b"novovm-product-overlay-transcript-v1",
        &handshake_offer_hash_v1(offer),
        &handshake_response_hash_v1(response),
    ])
}

fn secure_frame_nonce_v1(prefix: [u8; 4], sequence: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[..4].copy_from_slice(&prefix);
    nonce[4..].copy_from_slice(&sequence.to_be_bytes());
    nonce
}

fn prepared_frame_aad_v1(session_id: &[u8; 16], sender: &str, recipient: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        8 + PRODUCT_OVERLAY_SECURE_FRAME_DOMAIN_V1.len()
            + 2
            + 16
            + 8
            + sender.len()
            + 8
            + recipient.len()
            + 20,
    );
    append_field_v1(&mut out, PRODUCT_OVERLAY_SECURE_FRAME_DOMAIN_V1);
    out.extend_from_slice(&PRODUCT_OVERLAY_PROTOCOL_VERSION_V1.to_be_bytes());
    out.extend_from_slice(session_id);
    append_field_v1(&mut out, sender.as_bytes());
    append_field_v1(&mut out, recipient.as_bytes());
    out.resize(out.len() + 20, 0);
    out
}

fn update_frame_aad_v1(aad: &mut [u8], sequence: u64, nonce: &[u8; 12]) {
    let suffix = aad.len() - 20;
    aad[suffix..suffix + 8].copy_from_slice(&sequence.to_be_bytes());
    aad[suffix + 8..].copy_from_slice(nonce);
}

// Independent uncached wire-contract oracle, not another production route.
#[cfg(test)]
fn secure_frame_aad_v1(envelope: &SecureNovoRudpEnvelopeV1) -> Vec<u8> {
    let mut out = Vec::new();
    append_field_v1(&mut out, PRODUCT_OVERLAY_SECURE_FRAME_DOMAIN_V1);
    out.extend_from_slice(&envelope.version.to_be_bytes());
    out.extend_from_slice(&envelope.session_id);
    append_field_v1(&mut out, envelope.sender_peer_id.as_bytes());
    append_field_v1(&mut out, envelope.recipient_peer_id.as_bytes());
    out.extend_from_slice(&envelope.sequence.to_be_bytes());
    out.extend_from_slice(&envelope.nonce);
    out
}

fn append_field_v1(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn hash_parts_v1(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        append_field_v1_to_hasher(&mut hasher, part);
    }
    hasher.finalize().into()
}

fn append_field_v1_to_hasher(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn hex_lower_v1(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[(byte >> 4) as usize]));
        out.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    out
}

#[cfg(test)]
mod tests {
    mod aead_preparation;
    mod send_wire;

    use super::*;
    use crate::novorudp::NovoRudpTransportFrameKindV0;
    use chacha20poly1305::aead::{Aead, Payload};

    #[test]
    fn secp256k1_ecdh_sec1_fixed_wire_vector_survives_dependency_upgrade() {
        // Scalar 1 and scalar 2 use the SEC2 generator and its double. This
        // fixes the old SEC1 bytes and ECDH x-coordinate, not just symmetry
        // between two instances of the upgraded implementation.
        let mut one = [0u8; 32];
        one[31] = 1;
        let mut two = one;
        two[31] = 2;
        let alice = SecretKey::from_slice(&one).expect("scalar one");
        let bob = SecretKey::from_slice(&two).expect("scalar two");
        let alice_wire = alice.public_key().to_sec1_point(true);
        let bob_wire = bob.public_key().to_sec1_point(true);
        assert_eq!(
            hex_lower_v1(alice_wire.as_bytes()),
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        );
        assert_eq!(
            hex_lower_v1(bob_wire.as_bytes()),
            "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        );
        let alice_public = PublicKey::from_sec1_bytes(alice_wire.as_bytes()).expect("Alice SEC1");
        let bob_public = PublicKey::from_sec1_bytes(bob_wire.as_bytes()).expect("Bob SEC1");
        let alice_shared = diffie_hellman(alice.to_nonzero_scalar(), bob_public.as_affine());
        let bob_shared = diffie_hellman(bob.to_nonzero_scalar(), alice_public.as_affine());
        assert_eq!(
            alice_shared.raw_secret_bytes(),
            bob_shared.raw_secret_bytes()
        );
        assert_eq!(
            hex_lower_v1(alice_shared.raw_secret_bytes()),
            "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        );
        assert!(PublicKey::from_sec1_bytes(&[0u8; 33]).is_err());
        assert!(SecretKey::from_slice(&[0u8; 32]).is_err());
    }

    use crate::test_identity::SigningKey;

    fn identities() -> (SigningKey, SigningKey) {
        (
            SigningKey::from_bytes(&[31u8; 32]),
            SigningKey::from_bytes(&[47u8; 32]),
        )
    }

    fn channels() -> (E2eSecureChannelV1, E2eSecureChannelV1) {
        let (initiator_identity, responder_identity) = identities();
        let responder_peer_id = peer_id_from_mldsa65_public_key_v1(responder_identity.public_key());
        let initiator =
            NodeHandshakeInitiatorV1::start(&initiator_identity, responder_peer_id, 1_000, 5_000)
                .expect("start handshake");
        let mut responder_replay = HandshakeReplayCacheV1::default();
        let responder = NodeHandshakeResponderV1::respond(
            initiator.offer(),
            &responder_identity,
            1_100,
            5_000,
            &mut responder_replay,
        )
        .expect("respond handshake");
        let response = responder.response().clone();
        let responder_channel = responder.into_channel();
        let mut initiator_replay = HandshakeReplayCacheV1::default();
        let initiator_channel = initiator
            .complete(&response, 1_200, &mut initiator_replay)
            .expect("complete handshake");
        (initiator_channel, responder_channel)
    }

    fn frame(sequence: u64) -> NovoRudpTransportFrameV0 {
        NovoRudpTransportFrameV0::new(
            NovoRudpTransportFrameKindV0::Data,
            [0x55; 16],
            7,
            8,
            sequence,
            9,
            format!("sealed-payload-{sequence}").into_bytes(),
        )
    }

    #[test]
    fn in_place_frames_match_allocating_aead_and_preserve_rejection_state() {
        let (mut sending, mut receiving) = channels();
        for (sequence, len) in [0, 1, 64, 767, 1088].into_iter().enumerate() {
            let mut input = frame(sequence as u64);
            // Public frames remain mutable: encoding must refresh the checksum.
            input.payload = vec![sequence as u8; len];
            let expected_bytes = input.encode();
            assert_eq!(input.encode_for_aead(), expected_bytes);
            let envelope = sending.seal_novorudp_frame(&input).unwrap();
            let expected_ciphertext = ChaCha20Poly1305::new((&sending.outbound_key).into())
                .encrypt(
                    Nonce::from_slice(&envelope.nonce),
                    Payload {
                        msg: &expected_bytes,
                        aad: &secure_frame_aad_v1(&envelope),
                    },
                )
                .unwrap();
            assert_eq!(envelope.ciphertext, expected_ciphertext);
            let mut corrupted = envelope.clone();
            *corrupted.ciphertext.last_mut().unwrap() ^= 1;
            assert!(matches!(
                receiving.open_novorudp_frame_owned(corrupted),
                Err(ProductOverlayErrorV1::SecureFrameAuthenticationFailed)
            ));
            let opened = receiving
                .open_novorudp_frame_owned(envelope.clone())
                .unwrap();
            assert_eq!(opened.encode(), expected_bytes);
            assert!(matches!(
                receiving.open_novorudp_frame_buffer(&envelope, || {
                    panic!("replay rejection must precede plaintext buffer acquisition")
                }),
                Err(ProductOverlayErrorV1::SecureFrameReplay)
            ));
        }
    }

    #[test]
    fn challenge_response_derives_matching_secure_channels() {
        let (mut initiator, mut responder) = channels();
        assert_eq!(initiator.remote_peer_id(), responder.local_peer_id());
        assert_eq!(responder.remote_peer_id(), initiator.local_peer_id());
        assert_eq!(initiator.session_id(), responder.session_id());

        let envelope = initiator
            .seal_novorudp_frame(&frame(3))
            .expect("seal frame");
        let opened = responder
            .open_novorudp_frame(&envelope)
            .expect("open frame");
        assert_eq!(opened, frame(3));

        let reply = responder
            .seal_novorudp_frame(&frame(4))
            .expect("seal reply");
        assert_eq!(
            initiator.open_novorudp_frame(&reply).expect("open reply"),
            frame(4)
        );
    }

    #[test]
    fn handshake_rejects_identity_and_signature_tamper() {
        let (initiator_identity, responder_identity) = identities();
        let responder_peer_id = peer_id_from_mldsa65_public_key_v1(responder_identity.public_key());
        let initiator =
            NodeHandshakeInitiatorV1::start(&initiator_identity, responder_peer_id, 1_000, 5_000)
                .expect("start handshake");

        let mut identity_tamper = initiator.offer().clone();
        identity_tamper.initiator_peer_id = "novovm-ed25519:attacker".into();
        let mut cache = HandshakeReplayCacheV1::default();
        assert!(matches!(
            validate_handshake_offer_v1(&identity_tamper, 1_100, &mut cache, &responder_identity),
            Err(ProductOverlayErrorV1::IdentityMismatch)
        ));

        let mut signature_tamper = initiator.offer().clone();
        signature_tamper.challenge[0] ^= 0x80;
        let mut cache = HandshakeReplayCacheV1::default();
        assert!(matches!(
            validate_handshake_offer_v1(&signature_tamper, 1_100, &mut cache, &responder_identity),
            Err(ProductOverlayErrorV1::InvalidHandshakeSignature)
        ));
    }

    #[test]
    fn independent_device_clocks_allow_bounded_skew_in_both_directions() {
        for skew in [-5_000_i64, 5_000] {
            let (a, b) = identities();
            let peer = peer_id_from_mldsa65_public_key_v1(b.public_key());
            let initiator = NodeHandshakeInitiatorV1::start(&a, peer, 100_000, 30_000).unwrap();
            let responder_time = (100_000_i64 + skew) as u64;
            let responder = NodeHandshakeResponderV1::respond(
                initiator.offer(),
                &b,
                responder_time,
                30_000,
                &mut HandshakeReplayCacheV1::default(),
            )
            .unwrap();
            let response = responder.response().clone();
            let mut receiving = responder.into_channel();
            let mut sending = initiator
                .complete(&response, 100_000, &mut HandshakeReplayCacheV1::default())
                .unwrap();
            let packet = sending.seal_novorudp_frame(&frame(91)).unwrap();
            assert_eq!(receiving.open_novorudp_frame(&packet).unwrap(), frame(91));
        }
    }

    #[test]
    fn excessive_clock_skew_is_rejected_without_extending_expiration() {
        let (a, b) = identities();
        let peer = peer_id_from_mldsa65_public_key_v1(b.public_key());
        let initiator = NodeHandshakeInitiatorV1::start(&a, peer, 100_000, 30_000).unwrap();
        assert!(matches!(
            validate_handshake_offer_v1(
                initiator.offer(),
                94_999,
                &mut HandshakeReplayCacheV1::default(),
                &b,
            ),
            Err(ProductOverlayErrorV1::HandshakeExpired)
        ));
        let responder = NodeHandshakeResponderV1::respond(
            initiator.offer(),
            &b,
            105_001,
            30_000,
            &mut HandshakeReplayCacheV1::default(),
        )
        .unwrap();
        assert!(matches!(
            validate_handshake_response_v1(
                initiator.offer(),
                responder.response(),
                100_000,
                &mut HandshakeReplayCacheV1::default(),
                &a,
            ),
            Err(ProductOverlayErrorV1::HandshakeExpired)
        ));
        assert!(matches!(
            validate_handshake_offer_v1(
                initiator.offer(),
                130_001,
                &mut HandshakeReplayCacheV1::default(),
                &b,
            ),
            Err(ProductOverlayErrorV1::HandshakeExpired)
        ));
    }

    #[test]
    fn handshake_replay_and_expiry_are_rejected() {
        let (initiator_identity, responder_identity) = identities();
        let responder_peer_id = peer_id_from_mldsa65_public_key_v1(responder_identity.public_key());
        let initiator =
            NodeHandshakeInitiatorV1::start(&initiator_identity, responder_peer_id, 1_000, 100)
                .expect("start handshake");
        let mut replay = HandshakeReplayCacheV1::default();
        validate_handshake_offer_v1(initiator.offer(), 1_050, &mut replay, &responder_identity)
            .expect("first offer accepted");
        assert!(matches!(
            validate_handshake_offer_v1(initiator.offer(), 1_050, &mut replay, &responder_identity),
            Err(ProductOverlayErrorV1::HandshakeReplay)
        ));

        let mut fresh_cache = HandshakeReplayCacheV1::default();
        assert!(matches!(
            validate_handshake_offer_v1(
                initiator.offer(),
                1_101,
                &mut fresh_cache,
                &responder_identity
            ),
            Err(ProductOverlayErrorV1::HandshakeExpired)
        ));
    }

    #[test]
    fn secure_frame_rejects_ciphertext_route_nonce_and_replay_tamper() {
        let (mut initiator, mut responder) = channels();
        let envelope = initiator
            .seal_novorudp_frame(&frame(5))
            .expect("seal frame");

        let mut ciphertext_tamper = envelope.clone();
        ciphertext_tamper.ciphertext[0] ^= 0x01;
        assert!(matches!(
            responder.open_novorudp_frame(&ciphertext_tamper),
            Err(ProductOverlayErrorV1::SecureFrameAuthenticationFailed)
        ));

        let mut route_tamper = envelope.clone();
        route_tamper.recipient_peer_id = "novovm-ed25519:wrong".into();
        assert!(matches!(
            responder.open_novorudp_frame(&route_tamper),
            Err(ProductOverlayErrorV1::SecureFrameRouteMismatch)
        ));

        let mut nonce_tamper = envelope.clone();
        nonce_tamper.nonce[0] ^= 0x01;
        assert!(matches!(
            responder.open_novorudp_frame(&nonce_tamper),
            Err(ProductOverlayErrorV1::SecureFrameNonceMismatch)
        ));

        responder
            .open_novorudp_frame(&envelope)
            .expect("first authenticated delivery");
        assert!(matches!(
            responder.open_novorudp_frame(&envelope),
            Err(ProductOverlayErrorV1::SecureFrameReplay)
        ));
    }

    #[test]
    fn replay_window_accepts_reordering_once_within_window() {
        let mut window = SlidingReplayWindowV1::new(8);
        assert!(window.mark_authenticated(10));
        assert!(window.mark_authenticated(12));
        assert!(window.mark_authenticated(11));
        assert!(!window.mark_authenticated(11));
        assert!(window.mark_authenticated(20));
        assert!(!window.mark_authenticated(10));
    }
}
