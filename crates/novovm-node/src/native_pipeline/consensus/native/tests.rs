//! In-process network components use explicitly branded consensus fixtures.
//! Transport uses the branded ML-DSA-shaped component identity provider; this
//! is not actual AOEM ML-DSA runtime or independent validator-process acceptance.
use super::*;
use crate::native_pipeline::consensus::crypto::component_transport_identity;
use crate::native_pipeline::consensus::wire::{
    Context as VoteContext, Phase, Validator, ValidatorSet,
};
use novovm_consensus::round_bft::test_vectors::{self, FixtureSigningKey};
use novovm_network::novorudp::{
    endpoint::{NativeHandshakeBudget, NativePeer},
    object_sender::ObjectSendState,
    NovoRudpPacingProfile, NovoRudpWindowConfig,
};
use std::{net::UdpSocket, time::Duration};

#[path = "../native_recovery_namespace_tests.rs"]
mod recovery_namespace;

#[cfg(feature = "iroh-transport")]
mod carrier_tests;

fn application_lane_scope() -> transport::TransactionsScope {
    transport::TransactionsScope {
        chain_id: 292,
        genesis: [0x71; 32],
        protocol: [0x72; 32],
        epoch: 1,
        validator_set_hash: [3; 32],
        session: [8; 32],
        sequence: 1,
    }
}

fn application_lane_command() -> Result<Vec<u8>> {
    use novovm_protocol::{
        native_query::UcaIdentityIdV1,
        uca_application::{
            ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
            SignedApplicationGrantV1,
        },
        uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
    };
    let scope = application_lane_scope();
    Ok(SignedApplicationGrantV1 {
        intent: ApplicationGrantIntentV1 {
            selector: ApplicationGrantSelectorV1 {
                chain_id: scope.chain_id,
                genesis: scope.genesis,
                identity: UcaIdentityIdV1::new("uca:owner").map_err(anyhow::Error::msg)?,
                application: [4; 32],
                service: [5; 32],
                device: [6; 32],
            },
            issuer_key_ref: [7; 32],
            expected_revision: 0,
            valid_from_height: 1,
            valid_until_height: 100,
            action: ApplicationGrantActionV1::Authorize {
                not_before_height: 1,
                expires_at_height: 100,
            },
        },
        // Encoding-only fixture: neither key binding nor signature is verified here.
        public_key: vec![9; MLDSA65_PUBLIC_KEY_BYTES],
        signature: vec![0; MLDSA65_SIGNATURE_BYTES],
    }
    .encode()?)
}

fn application_lane_structured_inputs() -> Result<(transport::Message, transport::Message)> {
    use crate::native_pipeline::ingress::{
        apfl::{ApflLimits, ApflTransferBatch},
        wire::{encode_transfer_v3, FeePolicy, TransferV3},
    };
    use novovm_protocol::{
        uca_spend::{
            spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, SignedAssetSpendV3,
            MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES, NATIVE_NOV_ASSET,
        },
        uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3},
    };
    let scope = application_lane_scope();
    let legacy = encode_transfer_v3(&TransferV3 {
        chain_id: scope.chain_id,
        from: vec![1; 20],
        to: vec![2; 20],
        asset: "NOV".into(),
        amount: 1,
        nonce: 0,
        fee_policy: FeePolicy {
            pay_asset: "NOV".into(),
            max_pay_amount: 1,
            slippage_bps: 0,
        },
        signature: vec![0; 96],
    })?;
    let apfl = ApflTransferBatch::from_raw(
        &[legacy],
        ApflLimits {
            transactions: 1,
            transaction_bytes: 8192,
            body_bytes: 8192,
        },
    )?;
    let public_key = vec![9; MLDSA65_PUBLIC_KEY_BYTES];
    let asset = SignedAssetSpendV3 {
        intent: AssetSpendIntentV3 {
            authority: AssetSpendAuthorityV3::Controller,
            chain_id: scope.chain_id,
            genesis: scope.genesis,
            payer: vec![1; 20],
            authorization_epoch: 1,
            spend_key_ref: spend_key_ref_v1(&public_key)?,
            recipient: vec![2; 20],
            asset: NATIVE_NOV_ASSET,
            amount: 1,
            max_fee: 1,
            nonce: 0,
            not_before_height: 1,
            expires_at_height: 100,
            authority_update: None,
            recipient_creation: None,
        },
        public_key,
        signature: vec![0; MLDSA65_SIGNATURE_BYTES],
    }
    .encode()?;
    let asset = AssetSpendBatchV3::from_raw(
        &[asset],
        AssetSpendBatchLimitsV3 {
            transactions: 1,
            transaction_bytes: 8192,
            body_bytes: 8192,
        },
    )?;
    Ok((
        transport::Message::ApflTransactions {
            scope,
            batch: Arc::new(apfl),
        },
        transport::Message::AssetTransactions {
            scope,
            batch: Arc::new(asset),
        },
    ))
}

#[test]
fn application_input_accepts_shaped_nuap_without_claiming_signature_authority() -> Result<()> {
    use novovm_protocol::uca_application::{ApplicationGrantActionV1, SignedApplicationGrantV1};
    let raw = application_lane_command()?;
    let mut revoke = SignedApplicationGrantV1::decode(&raw)?;
    revoke.intent.action = ApplicationGrantActionV1::Revoke;
    revoke.intent.expected_revision = 1;
    revoke.signature[0] ^= 1;
    for raw_transactions in [vec![raw.clone()], vec![raw, revoke.encode()?]] {
        assert!(application_input(
            &transport::Message::Transactions {
                scope: application_lane_scope(),
                raw_transactions,
            },
            false
        ));
    }
    Ok(())
}

#[test]
fn application_input_requires_the_private_profile_and_separate_private_envelopes() {
    // Canonical decoding and domain checks run before this lane predicate.
    let input = |raw_transactions| transport::Message::Transactions {
        scope: application_lane_scope(),
        raw_transactions,
    };
    let private = input(vec![b"NOVB2GR1".to_vec(), b"NVNPAY01".to_vec()]);
    assert!(!application_input(&private, false));
    assert!(application_input(&private, true));
    let mixed = input(vec![b"NOVB2GR1".to_vec(), b"NUAP".to_vec()]);
    assert!(!application_input(&mixed, true));
}

#[test]
fn application_input_preserves_both_structured_input_types() -> Result<()> {
    let (apfl, asset) = application_lane_structured_inputs()?;
    assert!(application_input(&apfl, false));
    assert!(application_input(&asset, false));
    Ok(())
}

#[test]
fn application_input_rejects_empty_malformed_mixed_and_v3_raw_rows() -> Result<()> {
    let valid = application_lane_command()?;
    let (transport::Message::ApflTransactions { batch, .. }, _) =
        application_lane_structured_inputs()?
    else {
        unreachable!()
    };
    let legacy = batch.canonical_raw(0)?;
    let mut trailing = valid.clone();
    trailing.push(0);
    let mut wrong_version = valid.clone();
    wrong_version[4] = 2;
    let mut empty_intent = valid.clone();
    empty_intent[6..8].fill(0);
    let malformed = b"NUAP\x01\x41".to_vec();
    for (case, raw_transactions) in [
        vec![],
        vec![vec![]],
        vec![malformed.clone()],
        vec![valid[..valid.len() - 1].to_vec()],
        vec![trailing],
        vec![wrong_version],
        vec![empty_intent],
        vec![legacy.clone()],
        vec![valid.clone(), legacy.clone()],
        vec![legacy, valid.clone()],
        vec![valid.clone(), malformed.clone()],
        vec![malformed, valid],
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !application_input(
                &transport::Message::Transactions {
                    scope: application_lane_scope(),
                    raw_transactions,
                },
                false
            ),
            "case {case}"
        );
    }
    Ok(())
}

#[test]
fn application_input_rejects_body_and_control_messages_even_with_nuap_rows() -> Result<()> {
    use crate::native_pipeline::execution::plan::BatchContext;
    let (apfl, asset) = application_lane_structured_inputs()?;
    let (
        transport::Message::ApflTransactions { batch: apfl, .. },
        transport::Message::AssetTransactions { batch: asset, .. },
    ) = (apfl, asset)
    else {
        unreachable!()
    };
    let context = BatchContext {
        chain_id: 292,
        genesis_config_commitment: [0x71; 32],
        protocol_commitment: [0x72; 32],
        business_program: [1; 32],
        semantic_version: 4,
        effect_contract: [2; 32],
        parent_block_hash: [0; 32],
        parent_height: 0,
        parent_state_root: [3; 32],
        parent_receipt_root: [4; 32],
        parent_state_version: 0,
        receipt_codec: [5; 32],
        height: 1,
        slot: 1,
        timestamp_unix_ms: 1,
    };
    let (keys, _, domain, vote_context) = separated_material()?;
    let vote = test_vectors::sign_vote(
        vote_context,
        0,
        Phase::Prevote,
        Some([7; 32]),
        &domain.validators,
        &keys[0],
    )?;
    for message in [
        transport::Message::Body {
            context,
            raw_transactions: vec![application_lane_command()?],
        },
        transport::Message::ApflBody {
            context,
            batch: apfl,
        },
        transport::Message::AssetBody {
            context,
            batch: asset,
        },
        transport::Message::Vote(vote),
        transport::Message::RequestBody { body_id: [6; 32] },
        transport::Message::RequestDecision {
            context: vote_context,
        },
    ] {
        assert!(
            !application_input(&message, false),
            "unexpected client input: {message:?}"
        );
    }
    Ok(())
}

#[test]
fn io_hint_ignores_duplicate_rejected_and_stalled_io() {
    let mut hint = IoProgressHint::default();
    let stalled = NativeLinkPoll {
        rejected: 4,
        backpressured: 2,
        duplicate_fragments: 16,
        feedback_sent: 16,
        handshake_send_failures: 1,
        receive_errors: 1,
        send_failures: 1,
        retired_inbound_messages: 1,
        ..Default::default()
    };
    for _ in 0..128 {
        hint.observe(&stalled);
        hint.observe(&NativeLinkPoll::default());
    }
    assert_eq!(hint.0, 0, "unchanged pending work must become idle");
}

#[test]
fn io_hint_tracks_new_fragments_sends_and_query_completion() -> Result<()> {
    use novovm_network::novorudp::object_link::NativeSendCompletion;
    let mut hint = IoProgressHint::default();
    hint.observe(&NativeLinkPoll {
        accepted_fragments: 3,
        ..Default::default()
    });
    assert_eq!(hint.0, 1);
    hint.observe(&NativeLinkPoll {
        data_sent: 2,
        ..Default::default()
    });
    assert_eq!(hint.0, 2);
    hint.observe(&NativeLinkPoll::default());
    assert_eq!(hint.0, 2, "sending once does not sustain a busy hint");
    hint.observe(&NativeLinkPoll {
        completed: vec![NativeSendCompletion {
            peer: 0,
            diagnostic_tag: None,
            traffic: None,
            stream: novovm_protocol::native_query::STREAM,
            state: ObjectSendState::Delivered,
            body: Arc::new(OutgoingMessage::with_profile(
                [1; 32],
                vec![7],
                1024,
                FragmentProfile::NativeUdpV2,
            )?),
        }],
        ..Default::default()
    });
    assert_eq!(hint.0, 3, "query DONE must be visible before filtering");
    hint.observe(&NativeLinkPoll::default());
    assert_eq!(hint.0, 3);
    Ok(())
}

#[test]
fn io_hint_wrap_is_a_change_token_not_a_permit_counter() {
    let mut hint = IoProgressHint(u64::MAX);
    let before = hint.0;
    hint.advance();
    assert_ne!(hint.0, before);
    assert_eq!(hint.0, 0);
    hint.observe(&NativeLinkPoll::default());
    assert_eq!(hint.0, 0);
}

#[test]
fn io_hint_tracks_real_hash_continuation_but_not_missing_fragments() -> Result<()> {
    use novovm_network::novorudp::fragments::UDP_CHUNK_BYTES;

    let (keys, _, domain, _) = separated_material()?;
    let mut mesh = Mesh::new(&keys, domain.clone())?;
    // Real authenticated UDP fragments, deliberately NOT a valid business
    // object. Hash progress must neither require full decoding nor authorize
    // this payload; final protocol decoding below still rejects it.
    let object = Arc::new(OutgoingMessage::with_profile(
        transport::fragment_domain(domain.chain_id, domain.genesis, domain.protocol),
        vec![0xa7; 65 * UDP_CHUNK_BYTES],
        codec().message_bytes,
        FragmentProfile::NativeUdpV2,
    )?);
    let frames = object.frame_count();
    assert_eq!(frames, 65);
    let prepared = PreparedMessage {
        owner: mesh.channels[0].owner.clone(),
        stream: STREAMS[1],
        object,
        window: None,
        body_request: false,
        durable_control: false,
        traffic_payload: None,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    assert!(mesh.channels[0].try_send(0, &prepared, Instant::now())?);
    let report = mesh.channels[0].poll_io(
        mesh.wall_base + mesh.start.elapsed().as_millis() as u64,
        Instant::now(),
        1,
    )?;
    assert_eq!(report.data_sent, 1);
    let mut accepted = 0;
    while accepted == 0 {
        ensure!(Instant::now() < deadline, "first real fragment timed out");
        let report = mesh.channels[1].poll_io(
            mesh.wall_base + mesh.start.elapsed().as_millis() as u64,
            Instant::now(),
            64,
        )?;
        assert_eq!(report.rejected, 0);
        accepted += report.accepted_fragments;
        std::thread::yield_now();
    }
    assert_eq!(accepted, 1);
    let before = mesh.channels[1].io_progress_generation();
    assert!(mesh.channels[1]
        .poll_receive_lane(1, Instant::now(), 1)?
        .is_none());
    assert_ne!(mesh.channels[1].io_progress_generation(), before);
    let missing = mesh.channels[1].io_progress_generation();
    for _ in 0..128 {
        assert!(mesh.channels[1]
            .poll_receive_lane(1, Instant::now(), 64)?
            .is_none());
        assert_eq!(mesh.channels[1].io_progress_generation(), missing);
    }
    // Deliver the remaining fragments without invoking assembly/hash polling.
    // No fake clock, injected ACK, or direct reassembler state establishes it.
    while accepted < frames {
        ensure!(
            Instant::now() < deadline,
            "remaining real fragments timed out"
        );
        let sent = mesh.channels[0].poll_io(
            mesh.wall_base + mesh.start.elapsed().as_millis() as u64,
            Instant::now(),
            64,
        )?;
        assert_eq!(sent.rejected, 0);
        let report = mesh.channels[1].poll_io(
            mesh.wall_base + mesh.start.elapsed().as_millis() as u64,
            Instant::now(),
            64,
        )?;
        assert_eq!(report.rejected, 0);
        accepted += report.accepted_fragments;
        std::thread::yield_now();
    }
    assert_eq!(accepted, frames);
    let before = mesh.channels[1].io_progress_generation();
    assert!(mesh.channels[1]
        .poll_receive_lane(1, Instant::now(), 32)?
        .is_none());
    assert_ne!(mesh.channels[1].io_progress_generation(), before);
    let before = mesh.channels[1].io_progress_generation();
    assert!(matches!(
        mesh.channels[1].poll_receive_lane(1, Instant::now(), 32)?,
        Some(ReceiveEvent::Rejected { .. })
    ));
    assert_ne!(mesh.channels[1].io_progress_generation(), before);
    let drained = mesh.channels[1].io_progress_generation();
    for _ in 0..128 {
        assert!(mesh.channels[1]
            .poll_receive_lane(1, Instant::now(), 64)?
            .is_none());
        assert_eq!(mesh.channels[1].io_progress_generation(), drained);
    }
    // Finish the original sender through the real hash-checked transport DONE;
    // this completion is explicitly not business acceptance or finality.
    loop {
        ensure!(
            Instant::now() < deadline,
            "real sender completion timed out"
        );
        if mesh.pump()? != 0 {
            break;
        }
        std::thread::yield_now();
    }
    Ok(())
}

pub(crate) struct Mesh {
    pub channels: Vec<NativeChannel>,
    start: Instant,
    wall_base: u64,
}
pub(crate) fn codec() -> transport::DecodeLimits {
    transport::DecodeLimits {
        transactions: 8,
        transaction_bytes: 1024,
        body_bytes: 8192,
        message_bytes: 64 * 1024,
    }
}
impl Mesh {
    pub(crate) fn new(keys: &[FixtureSigningKey], domain: MessageDomain) -> Result<Self> {
        Self::with_codec(keys, domain, codec())
    }

    pub(crate) fn with_codec(
        keys: &[FixtureSigningKey],
        domain: MessageDomain,
        codec: transport::DecodeLimits,
    ) -> Result<Self> {
        let transport_keys = (0..keys.len())
            .map(component_transport_key)
            .collect::<Vec<_>>();
        let bindings = split_bindings(&domain, keys, &transport_keys)?;
        let sockets = (0..keys.len())
            .map(|_| UdpSocket::bind("127.0.0.1:0"))
            .collect::<std::io::Result<Vec<_>>>()?;
        let addresses = sockets
            .iter()
            .map(UdpSocket::local_addr)
            .collect::<std::io::Result<Vec<_>>>()?;
        let start = Instant::now();
        let mut channels = Vec::new();
        for (i, socket) in sockets.into_iter().enumerate() {
            let peers = (0..keys.len())
                .filter(|&j| j != i)
                .map(|j| NativePeer {
                    key: transport_keys[j].public_key().to_vec(),
                    address: addresses[j],
                })
                .collect();
            let endpoint = NativeEndpoint::bind(
                socket,
                transport_keys[i].clone(),
                peers,
                NativeHandshakeBudget {
                    lifetime: Duration::from_secs(30),
                    retry: Duration::from_millis(10),
                },
                1000,
                start,
            )?;
            let lanes = std::array::from_fn(|_| LaneLimits {
                receive: ReassemblyLimits {
                    max_message_bytes: codec.message_bytes,
                    messages: 12,
                    bytes: 12 * codec.message_bytes,
                    peer_messages: 4,
                    peer_bytes: 4 * codec.message_bytes,
                    ttl: Duration::from_secs(30),
                },
                send: NativeSendLimits {
                    messages: 12,
                    bytes: 12 * codec.message_bytes,
                    peer_messages: 4,
                    peer_bytes: 4 * codec.message_bytes,
                },
            });
            channels.push(NativeChannel::new(
                endpoint,
                domain.clone(),
                bindings.clone(),
                codec,
                lanes,
                NativeSendPolicy {
                    window: NovoRudpWindowConfig {
                        packet_copies: 1,
                        tail_packet_copies: 1,
                        batch_size: 16,
                        batch_pause_ms: 0,
                        ack_wait_ms: 10,
                        no_progress_backoff: false,
                        ..Default::default()
                    },
                    pacing: NovoRudpPacingProfile {
                        packet_copies: 1,
                        tail_packet_copies: 1,
                        batch_size: 16,
                        batch_pause_ms: 0,
                        ack_wait_ms: 10,
                        no_progress_backoff: false,
                    },
                    ttl: Duration::from_secs(30),
                },
            )?);
        }
        Self {
            channels,
            start,
            wall_base: 1000,
        }
        .establish()
    }

    fn establish(self) -> Result<Self> {
        let mut mesh = self;
        let start = mesh.start;
        // Configured responders retain a provisional transcript until ordinary
        // AEAD traffic proves the fresh secret. Production uses RequestDecision;
        // this transport-only fixture exchanges/drains an existing exact request.
        let mut probe_id = rand::random::<[u8; 32]>();
        probe_id[0] = 0xf5;
        let probe = transport::Message::RequestBody { body_id: probe_id };
        let probes = mesh
            .channels
            .iter()
            .map(|c| c.prepare(&probe))
            .collect::<Result<Vec<_>>>()?;
        let mut sent = mesh
            .channels
            .iter()
            .map(|c| vec![false; c.peer_count()])
            .collect::<Vec<_>>();
        let expected = sent.iter().map(Vec::len).sum::<usize>();
        let mut completed = 0;
        while completed < expected
            || mesh
                .channels
                .iter()
                .any(|c| (0..c.peer_count()).any(|p| c.session_id(p).is_none()))
        {
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "native mesh handshake deadline"
            );
            for (index, channel) in mesh.channels.iter_mut().enumerate() {
                for (peer, admitted) in sent[index].iter_mut().enumerate() {
                    if !*admitted {
                        *admitted = channel.try_send(peer, &probes[index], Instant::now())?;
                    }
                }
            }
            completed += mesh.pump().context("establishing native mesh")?;
            for channel in &mut mesh.channels {
                while let Some(event) = channel.poll_receive_lane(0, Instant::now(), 64)? {
                    match event {
                        ReceiveEvent::Message(value) => {
                            ensure!(value.message == probe, "unexpected handshake probe")
                        }
                        ReceiveEvent::Rejected { error, .. } => {
                            anyhow::bail!("handshake probe rejected: {error}")
                        }
                    }
                }
            }
        }
        Ok(mesh)
    }
    pub(crate) fn pump(&mut self) -> Result<usize> {
        let mut finished = 0;
        for (index, c) in self.channels.iter_mut().enumerate() {
            let r = c.poll_io(
                self.wall_base + self.start.elapsed().as_millis() as u64,
                Instant::now(),
                64,
            )?;
            ensure!(
                r.rejected == 0 && r.backpressured == 0,
                "valid native fixture rejected/backpressured packets: node={index}, elapsed={:?}, rejected={}, reasons={:?}, backpressured={}, accepted={}, duplicate={}, data_sent={}, feedback_sent={}, handshake_send_failures={}, receive_errors={}, send_failures={}, completed={}, session_changes={:?}",
                self.start.elapsed(),
                r.rejected,
                r.rejection_reasons,
                r.backpressured,
                r.accepted_fragments,
                r.duplicate_fragments,
                r.data_sent,
                r.feedback_sent,
                r.handshake_send_failures,
                r.receive_errors,
                r.send_failures,
                r.completed.len(),
                r.session_changes
            );
            for done in r.completed {
                ensure!(
                    done.state == ObjectSendState::Delivered,
                    "native fixture send expired"
                );
                finished += 1;
            }
        }
        Ok(finished)
    }
    /// A real socket broadcast, including independent remote verification.
    /// The local origin does not send its own message through UDP.
    pub(crate) fn broadcast(
        &mut self,
        sender: usize,
        message: &transport::Message,
    ) -> Result<Vec<transport::Message>> {
        let prepared = self.channels[sender].prepare(message)?;
        for peer in 0..self.channels[sender].peer_count() {
            ensure!(
                self.channels[sender].try_send(peer, &prepared, Instant::now())?,
                "fixture send backpressure"
            );
        }
        let mut result = vec![None; self.channels.len()];
        result[sender] = Some(message.clone());
        let mut done = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while result.iter().any(Option::is_none) || done < self.channels.len() - 1 {
            ensure!(
                Instant::now() < deadline,
                "native protocol broadcast deadline"
            );
            done += self.pump()?;
            for (i, c) in self.channels.iter_mut().enumerate() {
                if let Some(event) = c.poll_receive(Instant::now(), 64)? {
                    match event {
                        ReceiveEvent::Message(received) => {
                            ensure!(
                                i != sender && result[i].is_none(),
                                "duplicate native application handoff"
                            );
                            ensure!(
                                received.fragment_id == prepared.fragment_id(),
                                "wrong object completed"
                            );
                            ensure!(
                                &received.message == message,
                                "native codec changed signed content"
                            );
                            result[i] = Some(received.message);
                        }
                        ReceiveEvent::Rejected { error, .. } => {
                            anyhow::bail!("valid native message rejected: {error}")
                        }
                    }
                }
            }
            std::thread::yield_now();
        }
        Ok(result.into_iter().map(Option::unwrap).collect())
    }
}

// Test transport identity is independently generated, never truncated or
// inferred from a validator public key. This helper is not a production key API.
pub(crate) fn component_transport_key(index: usize) -> TransportIdentity {
    component_transport_identity([151 + index as u8; 32])
}

type SeparatedMaterial = (
    Vec<FixtureSigningKey>,
    Vec<TransportIdentity>,
    MessageDomain,
    VoteContext,
);

#[test]
fn far_round_witness_survives_native_udp_and_respects_vote_window() -> Result<()> {
    use novovm_consensus::round_bft::collector::{CollectorLimits, VoteCollector};

    let (keys, _, domain, context) = separated_material()?;
    let mut votes = keys[..2]
        .iter()
        .map(|key| {
            test_vectors::sign_vote(
                context,
                580,
                Phase::Precommit,
                None,
                &domain.validators,
                key,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    votes.sort_by_key(|vote| vote.validator_id);
    let limits = CollectorLimits {
        max_retained_rounds: 2,
        max_future_round_span: 64,
        max_votes: 28,
    };
    let mut sender = VoteCollector::new(context, domain.validators.clone(), 580, limits)?;
    sender.insert(&votes[0])?;
    assert!(sender.current_far_round_reply().is_none());
    sender.insert(&votes[1])?;
    let message = transport::Message::FarRoundWitness(sender.current_far_round_reply().unwrap());
    let mut mesh = Mesh::new(&keys, domain.clone())?;
    let frame = transport::encode(&message, codec())?;
    assert_eq!(transport::message_lane(&frame)?, 0);
    assert!(transport::decode(&frame[..frame.len() - 1], codec()).is_err());
    assert!(mesh.channels[0]
        .prepare(&transport::Message::FarRoundWitness(vec![votes[0].clone()]))
        .is_err());
    let received = mesh.broadcast(0, &message)?;
    let mut collector = VoteCollector::new(context, domain.validators.clone(), 294, limits)?;
    assert!(collector.insert(&votes[0]).is_err());
    let super::message_evidence::VerifiedEvidence::FarRoundWitness(verified) =
        mesh.channels[2].qualify_control_for_test(&received[2])?
    else {
        anyhow::bail!("witness lost qualification");
    };
    collector.admit_verified_far_round_witness(&verified)?;
    assert_eq!(collector.catch_up().unwrap().round(), 580);
    assert_eq!(collector.current_round(), 294);
    assert!(collector.quorum(580, Phase::Precommit, None)?.is_none());
    Ok(())
}

pub(crate) fn separated_material() -> Result<SeparatedMaterial> {
    let signing = (101..105)
        .map(|seed| FixtureSigningKey::from_bytes(&[seed; 32]))
        .collect::<Vec<_>>();
    let transport = (151..155)
        .map(|seed| component_transport_identity([seed; 32]))
        .collect::<Vec<_>>();
    let validators = Arc::new(ValidatorSet::new_for_test(
        292,
        1,
        1,
        signing
            .iter()
            .map(|key| Validator::new(key.verifying_key().to_bytes(), 1))
            .collect::<Result<Vec<_>>>()?,
    )?);
    let context = VoteContext {
        chain_id: 292,
        genesis_config_commitment: [0x71; 32],
        protocol_commitment: [0x72; 32],
        epoch: 1,
        validator_set_hash: validators.hash(),
        height: 1,
        parent_block_hash: [0; 32],
        parent_decision_hash: [0; 32],
    };
    Ok((
        signing,
        transport,
        MessageDomain {
            chain_id: 292,
            genesis: context.genesis_config_commitment,
            protocol: context.protocol_commitment,
            validators,
        },
        context,
    ))
}

pub(crate) fn split_bindings(
    domain: &MessageDomain,
    signing: &[FixtureSigningKey],
    transport: &[TransportIdentity],
) -> Result<ValidatorTransportBindings> {
    ValidatorTransportBindings::new(
        &domain.validators,
        signing.iter().zip(transport).map(|(signing, transport)| {
            (
                signing.verifying_key().to_bytes(),
                transport.public_key().to_vec(),
            )
        }),
    )
}

pub(crate) fn split_lanes() -> [LaneLimits; 3] {
    std::array::from_fn(|_| LaneLimits {
        receive: ReassemblyLimits {
            max_message_bytes: codec().message_bytes,
            messages: 12,
            bytes: 12 * codec().message_bytes,
            peer_messages: 4,
            peer_bytes: 4 * codec().message_bytes,
            ttl: Duration::from_secs(30),
        },
        send: NativeSendLimits {
            messages: 12,
            bytes: 12 * codec().message_bytes,
            peer_messages: 4,
            peer_bytes: 4 * codec().message_bytes,
        },
    })
}

fn split_policy() -> NativeSendPolicy {
    NativeSendPolicy {
        window: NovoRudpWindowConfig::default(),
        pacing: NovoRudpPacingProfile {
            packet_copies: 1,
            tail_packet_copies: 1,
            batch_size: 16,
            batch_pause_ms: 0,
            ack_wait_ms: 10,
            no_progress_backoff: false,
        },
        ttl: Duration::from_secs(30),
    }
}

#[test]
fn validator_transport_bindings_are_bijective_separated_and_canonical() -> Result<()> {
    let (signing, transport, domain, _) = separated_material()?;
    let pairs = signing
        .iter()
        .zip(&transport)
        .map(|(s, t)| (s.verifying_key().to_bytes(), t.public_key().to_vec()))
        .collect::<Vec<_>>();
    let bindings = ValidatorTransportBindings::new(&domain.validators, pairs.clone())?;
    let reversed =
        ValidatorTransportBindings::new(&domain.validators, pairs.iter().rev().cloned())?;
    assert_eq!(
        bindings.canonical_commitment(),
        reversed.canonical_commitment()
    );
    for (validator, transport) in &pairs {
        assert_eq!(bindings.transport_public_key(validator)?, *transport);
        assert_eq!(
            bindings.validator_for_peer(&peer_id_from_mldsa65_public_key_v1(transport))?,
            Validator::new(validator.clone(), 1)?.id()
        );
    }
    assert!(bindings
        .validator_for_peer(&peer_id_from_mldsa65_public_key_v1(
            component_transport_identity([200; 32]).public_key()
        ))
        .is_err());
    let mut swapped = pairs.clone();
    swapped[0].1 = pairs[1].1.clone();
    swapped[1].1 = pairs[0].1.clone();
    assert_ne!(
        bindings.canonical_commitment(),
        ValidatorTransportBindings::new(&domain.validators, swapped)?.canonical_commitment()
    );
    assert!(
        ValidatorTransportBindings::new(&domain.validators, pairs[..3].iter().cloned()).is_err()
    );
    for variant in 0..6 {
        let mut bad = pairs.clone();
        match variant {
            0 => bad[1].0 = bad[0].0.clone(),
            1 => bad[1].1 = bad[0].1.clone(),
            2 => bad[0].0 = bad[0].1.to_vec(),
            3 => bad[0].0 = bad[1].1.to_vec(),
            4 => {
                bad[0].0 = FixtureSigningKey::from_bytes(&[200; 32])
                    .verifying_key()
                    .to_bytes()
            }
            _ => bad[0].1 = vec![0; 1952],
        }
        assert!(
            ValidatorTransportBindings::new(&domain.validators, bad).is_err(),
            "variant {variant}"
        );
    }
    let another_epoch =
        ValidatorSet::new_for_test(292, 2, 1, domain.validators.members().to_vec())?;
    assert!(bindings.validate_for(&another_epoch).is_err());
    assert!(bindings.transport_public_key(&[0; 32]).is_err());
    Ok(())
}

#[test]
fn original_transport_rejects_unbound_local_and_remote_identities() -> Result<()> {
    let (signing, transport, domain, _) = separated_material()?;
    let foreign = component_transport_identity([200; 32]);
    let bindings = split_bindings(&domain, &signing, &transport)?;
    for variant in 0..4 {
        let socket = UdpTransport::bind_for_chain(
            novovm_protocol::NodeId(1),
            "127.0.0.1:0",
            domain.chain_id,
        )?;
        let identity = if variant == 0 {
            foreign.clone()
        } else {
            transport[0].clone()
        };
        let peers = match variant {
            0 => Vec::new(),
            1 => vec![NativePeer {
                key: foreign.public_key().to_vec(),
                address: "127.0.0.1:19001".parse()?,
            }],
            2 => vec![NativePeer {
                key: transport[0].public_key().to_vec(),
                address: "127.0.0.1:19001".parse()?,
            }],
            _ => vec![
                NativePeer {
                    key: transport[1].public_key().to_vec(),
                    address: "127.0.0.1:19001".parse()?,
                },
                NativePeer {
                    key: transport[1].public_key().to_vec(),
                    address: "127.0.0.1:19002".parse()?,
                },
            ],
        };
        assert!(
            NativeChannel::from_transport(
                socket,
                identity,
                bindings.clone(),
                peers,
                0,
                domain.clone(),
                codec(),
                split_lanes(),
                split_policy(),
            )
            .is_err(),
            "variant {variant}"
        );
    }
    Ok(())
}

#[test]
fn original_udp_split_keys_preserve_signed_evidence_and_reject_transport_forgery() -> Result<()> {
    let (signing, transport_keys, domain, context) = separated_material()?;
    let bindings = split_bindings(&domain, &signing, &transport_keys)?;
    let transports = (0..signing.len())
        .map(|i| {
            UdpTransport::bind_for_chain(
                novovm_protocol::NodeId(i as u64 + 1),
                "127.0.0.1:0",
                domain.chain_id,
            )
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let addresses = transports
        .iter()
        .map(UdpTransport::local_addr)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let start = Instant::now();
    let wall_base = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let channels = transports
        .into_iter()
        .enumerate()
        .map(|(i, transport)| {
            NativeChannel::from_transport(
                transport,
                transport_keys[i].clone(),
                bindings.clone(),
                (0..signing.len())
                    .filter(|&j| i != j)
                    .map(|j| NativePeer {
                        key: transport_keys[j].public_key().to_vec(),
                        address: addresses[j],
                    })
                    .collect(),
                0,
                domain.clone(),
                codec(),
                split_lanes(),
                split_policy(),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let mut mesh = Mesh {
        channels,
        start,
        wall_base,
    }
    .establish()?;
    for (local, channel) in mesh.channels.iter().enumerate() {
        for (peer, remote) in (0..signing.len()).filter(|&i| i != local).enumerate() {
            assert_eq!(
                channel.peer_id(peer)?,
                peer_id_from_mldsa65_public_key_v1(transport_keys[remote].public_key())
            );
            assert_eq!(
                channel.validator_for_peer(peer)?,
                Validator::new(signing[remote].verifying_key().to_bytes(), 1)?.id()
            );
        }
    }
    let vote = test_vectors::sign_vote(
        context,
        0,
        Phase::Prevote,
        Some([7; 32]),
        &domain.validators,
        &signing[0],
    )?;
    mesh.broadcast(0, &transport::Message::Vote(vote.clone()))?;
    // A valid vote can be relayed by a different configured transport owner;
    // the original validator's signature, not the forwarding key, authorizes it.
    let relayed = test_vectors::sign_vote(
        context,
        1,
        Phase::Prevote,
        Some([7; 32]),
        &domain.validators,
        &signing[0],
    )?;
    mesh.broadcast(1, &transport::Message::Vote(relayed))?;
    let mut forged = vote.clone();
    assert!(
        test_vectors::sign_vote(
            context,
            0,
            Phase::Prevote,
            Some([7; 32]),
            &domain.validators,
            &FixtureSigningKey::from_bytes(&[151; 32])
        )
        .is_err(),
        "transport key must not acquire validator signing membership"
    );
    let transport_signature = transport_keys[0].sign(
        b"transport possession is not a vote",
        b"fixture-transport-context",
    )?;
    forged.signature = vec![0; novovm_consensus::round_bft::crypto::MLDSA65_SIGNATURE_BYTES];
    forged.signature[..transport_signature.len()].copy_from_slice(&transport_signature);
    assert!(mesh.channels[0]
        .prepare(&transport::Message::Vote(forged.clone()))
        .is_err());
    // Authenticated hostile peer bypasses local preparation only. Remote
    // qualification must still reject, and then keep the valid session usable.
    let object = Arc::new(OutgoingMessage::with_profile(
        transport::fragment_domain(
            context.chain_id,
            context.genesis_config_commitment,
            context.protocol_commitment,
        ),
        transport::encode(&transport::Message::Vote(forged), codec())?,
        codec().message_bytes,
        FragmentProfile::NativeUdpV2,
    )?);
    assert!(mesh.channels[0]
        .link
        .try_send(0, STREAMS[0], &object, Instant::now())?);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut rejected = false;
    let mut completed = 0;
    while !rejected || completed == 0 {
        ensure!(
            Instant::now() < deadline,
            "split-key hostile object deadline"
        );
        completed += mesh.pump()?;
        if let Some(event) = mesh.channels[1].poll_receive_lane(0, Instant::now(), 64)? {
            assert!(matches!(event, ReceiveEvent::Rejected { .. }));
            rejected = true;
        }
    }
    let after_rejection = test_vectors::sign_vote(
        context,
        2,
        Phase::Prevote,
        Some([7; 32]),
        &domain.validators,
        &signing[0],
    )?;
    mesh.broadcast(0, &transport::Message::Vote(after_rejection))?;
    Ok(())
}

fn setup() -> Result<(Mesh, Vec<FixtureSigningKey>, VoteContext)> {
    let keys = (101..105)
        .map(|seed| FixtureSigningKey::from_bytes(&[seed; 32]))
        .collect::<Vec<_>>();
    let set = Arc::new(ValidatorSet::new_for_test(
        292,
        1,
        1,
        keys.iter()
            .map(|k| Validator::new(k.verifying_key().to_bytes(), 1))
            .collect::<Result<_>>()?,
    )?);
    let context = VoteContext {
        chain_id: 292,
        genesis_config_commitment: [0x71; 32],
        protocol_commitment: [0x72; 32],
        epoch: 1,
        validator_set_hash: set.hash(),
        height: 1,
        parent_block_hash: [0; 32],
        parent_decision_hash: [0; 32],
    };
    let mesh = Mesh::new(
        &keys,
        MessageDomain {
            chain_id: 292,
            genesis: [0x71; 32],
            protocol: [0x72; 32],
            validators: set,
        },
    )?;
    Ok((mesh, keys, context))
}

#[test]
fn unconsumed_native_input_lane_does_not_block_control_completion() -> Result<()> {
    let (mut mesh, _, context) = setup()?;
    let input = transport::Message::Transactions {
        scope: transport::TransactionsScope {
            chain_id: context.chain_id,
            genesis: context.genesis_config_commitment,
            protocol: context.protocol_commitment,
            epoch: context.epoch,
            validator_set_hash: context.validator_set_hash,
            session: [8; 32],
            sequence: 1,
        },
        raw_transactions: vec![vec![5; 1024]; 8],
    };
    let input = mesh.channels[0].prepare(&input)?;
    let control =
        mesh.channels[0].prepare(&transport::Message::RequestBody { body_id: [9; 32] })?;
    assert!(mesh.channels[0].try_send(0, &input, Instant::now())?);
    assert!(mesh.channels[0].try_send(0, &control, Instant::now())?);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(
            Instant::now() < deadline,
            "control blocked behind unconsumed input"
        );
        mesh.pump()?;
        // Deliberately do not poll lane 2; it grants no wallet admission.
        if let Some(ReceiveEvent::Message(message)) =
            mesh.channels[1].poll_receive_lane(0, Instant::now(), 64)?
        {
            assert_eq!(message.fragment_id, control.fragment_id());
            break;
        }
    }
    assert!(mesh.channels[1]
        .poll_receive_lane(3, Instant::now(), 64)
        .is_err());
    loop {
        ensure!(Instant::now() < deadline, "retained input disappeared");
        mesh.pump()?;
        if let Some(ReceiveEvent::Message(message)) =
            mesh.channels[1].poll_receive_lane(2, Instant::now(), 64)?
        {
            assert_eq!(message.fragment_id, input.fragment_id());
            break;
        }
    }
    Ok(())
}

#[test]
fn original_signed_vote_crosses_native_channel_without_relabeling() -> Result<()> {
    let (mut mesh, keys, context) = setup()?;
    let vote = test_vectors::sign_vote(
        context,
        0,
        Phase::Prevote,
        Some([7; 32]),
        &mesh.channels[0].domain.validators,
        &keys[0],
    )?;
    let msg = transport::Message::Vote(vote);
    mesh.broadcast(0, &msg)?;
    let prepared = mesh.channels[0].prepare(&msg)?;
    assert!(mesh.channels[1]
        .try_send(0, &prepared, Instant::now())
        .is_err());
    Ok(())
}

#[test]
fn hostile_signed_domain_wrong_lane_and_bad_signature_cannot_become_evidence() -> Result<()> {
    let (mut mesh, keys, context) = setup()?;
    let mut wrong = context;
    wrong.genesis_config_commitment = [9; 32];
    let foreign = transport::Message::Vote(test_vectors::sign_vote(
        wrong,
        0,
        Phase::Prevote,
        None,
        &mesh.channels[0].domain.validators,
        &keys[0],
    )?);
    assert!(mesh.channels[0].prepare(&foreign).is_err());
    let vote = test_vectors::sign_vote(
        context,
        0,
        Phase::Prevote,
        None,
        &mesh.channels[0].domain.validators,
        &keys[0],
    )?;
    let mut bad = vote.clone();
    bad.signature[0] ^= 1;
    assert!(mesh.channels[0]
        .prepare(&transport::Message::Vote(bad.clone()))
        .is_err());
    // Bypass only LOCAL preparation to emulate an authenticated hostile peer.
    // Remote message qualification still rejects its lane, signature or domain.
    for (message, lane) in [
        (foreign, 0),
        (transport::Message::Vote(bad), 0),
        (transport::Message::Vote(vote.clone()), 1),
    ] {
        let bytes = transport::encode(&message, codec())?;
        let object = Arc::new(OutgoingMessage::with_profile(
            transport::fragment_domain(
                context.chain_id,
                context.genesis_config_commitment,
                context.protocol_commitment,
            ),
            bytes,
            codec().message_bytes,
            FragmentProfile::NativeUdpV2,
        )?);
        assert!(mesh.channels[0]
            .link
            .try_send(0, STREAMS[lane], &object, Instant::now())?);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut rejected = false;
        let mut done = 0;
        while !rejected || done == 0 {
            ensure!(Instant::now() < deadline, "hostile object test deadline");
            done += mesh.pump()?;
            if let Some(event) = mesh.channels[1].poll_receive(Instant::now(), 64)? {
                assert!(matches!(event, ReceiveEvent::Rejected { .. }));
                rejected = true;
            }
        }
    }
    // Invalid messages do not tear down the healthy bound session.
    mesh.broadcast(0, &transport::Message::Vote(vote))?;
    Ok(())
}
