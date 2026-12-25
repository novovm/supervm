//! Native application adapter over the SAME NovoRUDP object implementation.
//! No HTTP/JSON, validator secret, mempool, business execution or consensus.
//! Transport completion means custody only. The application retains signed
//! transactions until it verifies their final receipts; queries are separate.
pub mod operator;
use crate::native_pipeline::{
    consensus::{
        message_evidence,
        native::{LaneLimits, MessageDomain, APPLICATION_STREAM},
        transport::{self, DecodeLimits, Message, TransactionsScope},
    },
    ingress::apfl::ApflTransferBatch,
};
use anyhow::{ensure, Context, Result};
use novovm_network::novorudp::{
    endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
    fragments::{FragmentProfile, OutgoingMessage},
    object_link::{NativeLaneConfig, NativeLinkPoll, NativeObjectLink, NativeSendPolicy},
};
use novovm_network::product_overlay::TransportIdentity;
use novovm_protocol::{
    native_query::{self as query, Frame, Query, Request, Response},
    private_nov::PrivateNovTransactionV1,
    uca_application::SignedApplicationGrantV1,
    uca_enrollment::decode_registration_intake,
    uca_spend_batch::AssetSpendBatchV3,
};
use sha2::{Digest, Sha256};
use std::{
    net::UdpSocket,
    sync::Arc,
    time::{Duration, Instant},
};

const INITIAL_HANDSHAKE_LIFETIME: Duration = Duration::from_secs(30);

pub struct PreparedQuery {
    owner: Arc<()>,
    request: Request,
    body: Arc<OutgoingMessage>,
}

/// The original signed command identifies the request after a delivery timeout.
/// The reply is a node observation until separately verified against finality.
pub fn uca_registration_status_query(signed_command: &[u8]) -> Result<Query> {
    decode_registration_intake(signed_command)?;
    Ok(Query::UcaRegistration {
        request_hash: Sha256::digest(signed_command).into(),
    })
}

/// Covers initial authorization, revocation and the single atomic replacement command.
pub fn uca_application_status_query(signed_command: &[u8]) -> Result<Query> {
    let signed = SignedApplicationGrantV1::decode(signed_command)?;
    Ok(Query::UcaApplicationCommand {
        command_id: signed.intent.command_id()?,
    })
}

#[cfg(test)]
impl PreparedQuery {
    /// Existing immutable request identity, not a receipt or delivery promise.
    pub(crate) fn diagnostic_identity(&self) -> (u64, [u8; 32]) {
        (self.request.sequence, self.body.id())
    }
}

pub struct PreparedApplicationInput {
    owner: Arc<()>,
    body: Arc<OutgoingMessage>,
}
impl PreparedApplicationInput {
    pub fn id(&self) -> [u8; 32] {
        self.body.id()
    }
    pub fn byte_len(&self) -> usize {
        self.body.byte_len()
    }
}

pub struct NativeApplicationClient {
    link: NativeObjectLink,
    domain: MessageDomain,
    codec: DecodeLimits,
    owner: Arc<()>,
    session: [u8; 32],
    sequence: u64,
    query_pending: Option<Request>,
    #[cfg(test)]
    connected_at: Instant,
}
impl NativeApplicationClient {
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn from_query_endpoint(
        endpoint: NativeEndpoint,
        domain: MessageDomain,
        policy: NativeSendPolicy,
    ) -> Result<Self> {
        endpoint.validate_bound_carriers_v1(&[query::STREAM])?;
        Self::query_only(endpoint, domain, policy)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn connect_udp_query(
        socket: UdpSocket,
        identity: TransportIdentity,
        node: NativePeer,
        domain: MessageDomain,
        policy: NativeSendPolicy,
        wall_ms: u64,
    ) -> Result<Self> {
        let endpoint = NativeEndpoint::connect_client(
            socket,
            identity,
            node,
            NativeHandshakeBudget {
                lifetime: INITIAL_HANDSHAKE_LIFETIME,
                retry: Duration::from_millis(50),
            },
            wall_ms,
            Instant::now(),
        )?;
        Self::query_only(endpoint, domain, policy)
    }

    #[cfg(feature = "iroh-transport")]
    fn query_only(
        endpoint: NativeEndpoint,
        domain: MessageDomain,
        policy: NativeSendPolicy,
    ) -> Result<Self> {
        let lane = crate::native_pipeline::consensus::native::query_lane(
            transport::fragment_domain(domain.chain_id, domain.genesis, domain.protocol),
        );
        Ok(Self {
            link: NativeObjectLink::new(endpoint, vec![lane], policy)?,
            domain,
            codec: super::native_decode_limits(1, true),
            owner: Arc::new(()),
            session: rand::random(),
            sequence: 0,
            query_pending: None,
            #[cfg(test)]
            connected_at: Instant::now(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn connect(
        socket: UdpSocket,
        identity: TransportIdentity,
        node: NativePeer,
        domain: MessageDomain,
        codec: DecodeLimits,
        limits: LaneLimits,
        policy: NativeSendPolicy,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        socket.set_nonblocking(true)?;
        Self::connect_with_io(
            Arc::new(socket),
            identity,
            node,
            domain,
            codec,
            limits,
            policy,
            wall_ms,
            now,
        )
    }

    /// Use the caller's existing native datagram lane. The owner continues to
    /// drive the IO and must reserve its receive lane for this authenticated peer.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_io(
        io: Arc<dyn novovm_network::novorudp::carrier::NativeDatagramIo>,
        identity: TransportIdentity,
        node: NativePeer,
        domain: MessageDomain,
        codec: DecodeLimits,
        limits: LaneLimits,
        policy: NativeSendPolicy,
        wall_ms: u64,
        now: Instant,
    ) -> Result<Self> {
        ensure!(
            domain.chain_id == domain.validators.chain_id()
                && domain.genesis != [0; 32]
                && domain.protocol != [0; 32],
            "invalid application chain domain"
        );
        ensure!(
            limits.receive.max_message_bytes <= codec.message_bytes,
            "application decoder budget mismatch"
        );
        let endpoint = NativeEndpoint::connect_clients_with_io(
            io,
            identity,
            vec![node.into()],
            NativeHandshakeBudget {
                lifetime: INITIAL_HANDSHAKE_LIFETIME,
                retry: Duration::from_millis(50),
            },
            wall_ms,
            now,
        )?;
        let lane = NativeLaneConfig {
            stream: APPLICATION_STREAM,
            domain: transport::fragment_domain(domain.chain_id, domain.genesis, domain.protocol),
            receive: limits.receive,
            send: limits.send,
        };
        Ok(Self {
            link: NativeObjectLink::new(
                endpoint,
                vec![
                    lane,
                    crate::native_pipeline::consensus::native::query_lane(
                        transport::fragment_domain(
                            domain.chain_id,
                            domain.genesis,
                            domain.protocol,
                        ),
                    ),
                ],
                policy,
            )?,
            domain,
            codec,
            owner: Arc::new(()),
            session: rand::random(),
            sequence: 0,
            query_pending: None,
            #[cfg(test)]
            connected_at: now,
        })
    }

    /// Fixture preparation can outlast an unanswered initial handshake. This
    /// does not expire an authenticated session or renew a production attempt.
    #[cfg(test)]
    pub(crate) fn startup_handshake_expired(&self, now: Instant) -> bool {
        self.link.session_id(0).is_none()
            && now.saturating_duration_since(self.connected_at) >= INITIAL_HANDSHAKE_LIFETIME
    }

    /// Preserve APFL columns and original transaction signatures through the
    /// wire. The receiver independently authenticates them on its AOEM owner.
    pub fn prepare(&mut self, batch: Arc<ApflTransferBatch>) -> Result<PreparedApplicationInput> {
        self.prepare_input(|scope| Message::ApflTransactions { scope, batch })
    }

    /// Shared canonical ML-DSA-65 input on the same native application lane.
    /// Actual payer/recipient accounts are signed. The receiving native owner
    /// independently checks current asset authority at its trusted parent.
    pub fn prepare_asset_spend(
        &mut self,
        batch: Arc<AssetSpendBatchV3>,
    ) -> Result<PreparedApplicationInput> {
        self.prepare_input(|scope| Message::AssetTransactions { scope, batch })
    }

    /// Keep the canonical proof-bearing bytes on the original authenticated
    /// application stream. Preparing an object has no transport side effect.
    pub fn prepare_private_payment(&mut self, raw: Vec<u8>) -> Result<PreparedApplicationInput> {
        ensure!(
            PrivateNovTransactionV1::has_wire_tag(&raw),
            "expected a canonical private NOV payment"
        );
        self.prepare_input(|scope| Message::Transactions {
            scope,
            raw_transactions: vec![raw],
        })
    }

    /// Prepare one ordered B2 payment object, without sending it. The proposer
    /// checks the actual parent and execution verifies each authorization.
    /// Retain every original for independent receipt verification after delivery.
    #[cfg(feature = "iroh-transport")]
    pub fn prepare_private_payments(
        &mut self,
        raw_transactions: Vec<Vec<u8>>,
    ) -> Result<PreparedApplicationInput> {
        ensure!(
            raw_transactions.len() <= self.codec.transactions
                && raw_transactions
                    .first()
                    .is_some_and(|row| PrivateNovTransactionV1::has_wire_tag(row)),
            "expected a bounded, nonempty B2 payment batch"
        );
        crate::native_pipeline::consensus::native::check_b2_input(
            &raw_transactions,
            self.domain.chain_id,
            &self.domain.genesis,
            None,
        )?;
        self.prepare_input(|scope| Message::Transactions {
            scope,
            raw_transactions,
        })
    }

    /// Match the wallet's reviewed domain before allocating a transport sequence.
    pub fn prepare_note_grant_for(
        &mut self,
        chain: u64,
        genesis: &[u8; 32],
        grant: &novovm_protocol::private_nov_b2::NoteGrant,
    ) -> Result<PreparedApplicationInput> {
        ensure!(
            chain == self.domain.chain_id && genesis == &self.domain.genesis,
            "B2 grant does not match the client domain"
        );
        self.prepare_note_grant(grant)
    }

    /// Prepare only for the installed domain. Transport acknowledgement is not finality.
    pub fn prepare_note_grant(
        &mut self,
        grant: &novovm_protocol::private_nov_b2::NoteGrant,
    ) -> Result<PreparedApplicationInput> {
        let raw = grant
            .encode(self.domain.chain_id, &self.domain.genesis)
            .map_err(anyhow::Error::msg)?;
        self.prepare_input(|scope| Message::Transactions {
            scope,
            raw_transactions: vec![raw],
        })
    }

    /// Purpose-bound application commands over the existing authenticated input
    /// channel. Delivery acknowledges custody only, never grant publication.
    pub fn prepare_application_grants(
        &mut self,
        raw_transactions: Vec<Vec<u8>>,
    ) -> Result<PreparedApplicationInput> {
        ensure!(
            !raw_transactions.is_empty(),
            "empty application command input"
        );
        for raw in &raw_transactions {
            SignedApplicationGrantV1::decode(raw)?;
        }
        self.prepare_input(|scope| Message::Transactions {
            scope,
            raw_transactions,
        })
    }

    /// Preserve both device changes as one signed command on the native input lane.
    pub fn prepare_uca_device_replacement(
        &mut self,
        raw: Vec<u8>,
    ) -> Result<PreparedApplicationInput> {
        let signed = SignedApplicationGrantV1::decode(&raw)?;
        let selector = &signed.intent.selector;
        ensure!(
            selector.chain_id == self.domain.chain_id && selector.genesis == self.domain.genesis,
            "replacement input does not match the client's pinned chain"
        );
        ensure!(
            signed.intent.action.is_device_replacement(),
            "expected one atomic UCA device replacement command"
        );
        self.prepare_input(|scope| Message::Transactions {
            scope,
            raw_transactions: vec![raw],
        })
    }

    pub fn prepare_uca_registration(&mut self, raw: Vec<u8>) -> Result<PreparedApplicationInput> {
        self.prepare_uca_registrations(vec![raw])
    }

    /// Send signed requests over the existing native transport. Use multiple
    /// rows only with an ingress running the V8 registration rules.
    pub fn prepare_uca_registrations(
        &mut self,
        raw_transactions: Vec<Vec<u8>>,
    ) -> Result<PreparedApplicationInput> {
        ensure!(!raw_transactions.is_empty(), "empty registration input");
        for raw in &raw_transactions {
            let (intent, _) = decode_registration_intake(raw)?;
            ensure!(
                intent.chain_id == self.domain.chain_id && intent.genesis == self.domain.genesis,
                "registration input does not match the client's pinned chain"
            );
        }
        self.prepare_input(|scope| Message::Transactions {
            scope,
            raw_transactions,
        })
    }

    fn prepare_input(
        &mut self,
        build: impl FnOnce(TransactionsScope) -> Message,
    ) -> Result<PreparedApplicationInput> {
        let sequence = self
            .sequence
            .checked_add(1)
            .context("application sequence exhausted")?;
        let message = build(TransactionsScope {
            chain_id: self.domain.chain_id,
            genesis: self.domain.genesis,
            protocol: self.domain.protocol,
            epoch: self.domain.validators.epoch(),
            validator_set_hash: self.domain.validators.hash(),
            session: self.session,
            sequence,
        });
        message_evidence::verify(&message, &self.domain)?;
        let body = Arc::new(OutgoingMessage::with_profile(
            transport::fragment_domain(
                self.domain.chain_id,
                self.domain.genesis,
                self.domain.protocol,
            ),
            transport::encode(&message, self.codec)?,
            self.codec.message_bytes,
            FragmentProfile::NativeUdpV2,
        )?);
        self.sequence = sequence;
        Ok(PreparedApplicationInput {
            owner: self.owner.clone(),
            body,
        })
    }

    /// False leaves ownership with the caller; retry the same immutable object.
    pub fn try_send(&mut self, input: &PreparedApplicationInput, now: Instant) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&input.owner, &self.owner),
            "foreign application input handle"
        );
        self.link.try_send(0, APPLICATION_STREAM, &input.body, now)
    }

    /// Reports exact object delivery/expiry, NEVER transaction admission/finality.
    pub fn poll(&mut self, wall_ms: u64, now: Instant, quantum: usize) -> Result<NativeLinkPoll> {
        self.link.poll(wall_ms, now, quantum)
    }

    #[cfg(test)]
    pub(crate) fn has_native_session_for_test(&self) -> bool {
        self.link.session_id(0).is_some()
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn query_peer_authenticated(&self) -> bool {
        self.link.session_id(0).is_some()
    }

    /// One outstanding read per client; independent of transaction admission.
    /// Replies commit to the complete session, generation and exact selector.
    pub fn prepare_query(&mut self, query: Query) -> Result<PreparedQuery> {
        ensure!(
            self.query_pending.is_none(),
            "application query already pending"
        );
        let sequence = self
            .sequence
            .checked_add(1)
            .context("application sequence exhausted")?;
        let request = Request {
            session: self.session,
            sequence,
            query,
        };
        let body = Arc::new(OutgoingMessage::with_profile(
            transport::fragment_domain(
                self.domain.chain_id,
                self.domain.genesis,
                self.domain.protocol,
            ),
            query::encode(Frame::Request(request.clone())).map_err(anyhow::Error::msg)?,
            query::MAX_BYTES,
            FragmentProfile::NativeUdpV2,
        )?);
        self.sequence = sequence;
        self.query_pending = Some(request.clone());
        Ok(PreparedQuery {
            owner: self.owner.clone(),
            request,
            body,
        })
    }
    pub fn try_send_query(&mut self, request: &PreparedQuery, now: Instant) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&request.owner, &self.owner)
                && self.query_pending.as_ref() == Some(&request.request),
            "foreign/stale application query handle"
        );
        self.link.try_send(0, query::STREAM, &request.body, now)
    }
    pub fn poll_query_response(
        &mut self,
        request: &PreparedQuery,
        now: Instant,
    ) -> Result<Option<Response>> {
        ensure!(
            Arc::ptr_eq(&request.owner, &self.owner)
                && self.query_pending.as_ref() == Some(&request.request),
            "foreign/stale application query handle"
        );
        let Some(complete) = self.link.poll_complete(query::STREAM, now, 8)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        for chunk in complete.chunks {
            ensure!(
                chunk.len() <= query::MAX_BYTES.saturating_sub(bytes.len()),
                "query response size"
            );
            bytes.extend_from_slice(&chunk);
        }
        let Some(response) =
            query::decode_response(&bytes, &request.request).map_err(anyhow::Error::msg)?
        else {
            return Ok(None);
        }; // Late old generation or another selector cannot satisfy a new read.
        self.query_pending = None;
        Ok(Some(response))
    }
    /// Abandon only the read correlation. Existing bounded native delivery owns
    /// admitted bytes until DONE/expiry; this never cancels an accepted transfer.
    pub fn abandon_query(&mut self, request: &PreparedQuery) -> Result<()> {
        ensure!(
            Arc::ptr_eq(&request.owner, &self.owner)
                && self.query_pending.as_ref() == Some(&request.request),
            "foreign/stale application query handle"
        );
        self.query_pending = None;
        Ok(())
    }
}

#[cfg(all(test, feature = "iroh-transport"))]
#[test]
fn b2_payment_batch_preserves_one_anchor_and_one_delivery() -> Result<()> {
    use crate::native_pipeline::consensus::native::{check_b2_input, tests};
    use novovm_protocol::{
        private_nov::{recovery_digest, PrivateNovOutputV1, PrivateNovPublicInputsV1},
        private_nov_b2::{Authorization, NoteGrant, PROOF_BYTES},
        uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
    };

    // Codec fixtures only. No signature or proof is valid and no object is sent.
    let (_, peers, domain, _) = tests::separated_material()?;
    let chain = domain.chain_id;
    let genesis = domain.genesis;
    let codec = super::native_decode_limits(2, true);
    let receiver = UdpSocket::bind("127.0.0.1:0")?;
    let mut client = NativeApplicationClient::connect(
        UdpSocket::bind("127.0.0.1:0")?,
        tests::component_transport_key(7),
        NativePeer {
            key: peers[0].public_key().to_vec(),
            address: receiver.local_addr()?,
        },
        domain,
        codec,
        super::native_lane_limits(codec.message_bytes),
        NativeSendPolicy {
            window: Default::default(),
            pacing: Default::default(),
            ttl: INITIAL_HANDSHAKE_LIFETIME,
        },
        1,
        Instant::now(),
    )?;
    let proof = Authorization {
        public_key: &[1; MLDSA65_PUBLIC_KEY_BYTES],
        signature: &[0; MLDSA65_SIGNATURE_BYTES],
        receipt: &[0; PROOF_BYTES],
    }
    .encode()
    .map_err(anyhow::Error::msg)?;
    let payment = |chain_id, root, id: u8| {
        let ciphertext = [id];
        PrivateNovTransactionV1 {
            public: PrivateNovPublicInputsV1 {
                chain_id,
                genesis,
                anchor_height: 6,
                anchor_block_hash: [4; 32],
                anchor_state_root: [root; 32],
                effect_contract: [6; 32],
                nullifiers: vec![[id; 32]],
                outputs: (0..3)
                    .map(|i| PrivateNovOutputV1 {
                        note_commitment: [id + i; 32],
                        recovery_ciphertext_digest: recovery_digest(&ciphertext),
                    })
                    .collect(),
            },
            recovery_ciphertexts: vec![ciphertext.as_slice(); 3],
            proof: &proof,
        }
        .encode(codec.body_bytes)
    };
    let first = payment(chain, 5, 10)?;
    let second = payment(chain, 5, 20)?;
    let grant = NoteGrant {
        payer: [1; 32],
        epoch: 1,
        commitment: [2; 32],
        controller: [3; MLDSA65_PUBLIC_KEY_BYTES],
        signature: [0; MLDSA65_SIGNATURE_BYTES],
    }
    .encode(chain, &genesis)
    .map_err(anyhow::Error::msg)?;
    let batch = vec![first.clone(), second.clone()];
    assert!(check_b2_input(&batch, chain, &genesis, Some((6, [4; 32], [9; 32]))).is_err());
    for invalid in [
        vec![],
        vec![grant.clone()],
        vec![first.clone(), grant],
        vec![first.clone(), payment(chain + 1, 5, 20)?],
        vec![first.clone(), payment(chain, 9, 20)?],
    ] {
        assert!(client.prepare_private_payments(invalid).is_err());
    }
    client.codec.body_bytes = first.len();
    assert!(client.prepare_private_payments(batch.clone()).is_err());
    client.codec = codec;
    assert_eq!(client.sequence, 0);
    let object = client.prepare_private_payments(batch)?;
    assert!(object.byte_len() > first.len() + second.len());
    assert_eq!(client.sequence, 1);
    client.prepare_private_payment(first)?;
    assert_eq!(client.sequence, 2);
    Ok(())
}
