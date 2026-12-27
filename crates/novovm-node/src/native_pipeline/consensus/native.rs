//! Original-node protocol over the native NovoRUDP object owner. No Relay,
//! transport-owned chain head, signer, business executor or consensus rules.
//! Encoding, assembly and evidence verification belong to the assembly owner;
//! `poll_io` only progresses bounded native I/O. Its DONE is transport custody,
//! never transaction admission, a durable vote, or publication.

pub use super::message_evidence::{MessageDomain, VerifiedEvidence};
use super::{message_evidence, transport};
use crate::native_pipeline::profile::{self, Phase};
use anyhow::{ensure, Context, Result};
#[cfg(any(test, feature = "iroh-transport"))]
use novovm_network::novorudp::endpoint::NativeEndpoint;
#[cfg(test)]
use novovm_network::novorudp::object_link::NativeObjectLink;
use novovm_network::{
    novorudp::{
        diagnostics::{transfer_tag_v1, NativeTransferDiagnosticsV1},
        endpoint::{NativeHandshakeBudget, NativePeer},
        fragments::{CompletedMessage, FragmentProfile, OutgoingMessage, ReassemblyLimits},
        object_link::{NativeLaneConfig, NativeLinkPoll, NativeSendLimits, NativeSendPolicy},
    },
    product_overlay::{peer_id_from_mldsa65_public_key_v1, TransportIdentity},
    AuthenticatedUdpIngressV1, NativeUdpIngressConfigV1, NativeUdpPollV1, UdpTransport,
};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[derive(Clone, Copy, serde::Serialize)]
pub(super) struct ProbeTransport {
    pub session_id: Option<[u8; 16]>,
    pub path: &'static str,
    pub route: Option<novovm_network::novorudp::carrier::NativeRoute>,
}
mod bindings;
mod query;
pub use bindings::ValidatorTransportBindings;
pub(crate) use query::CLIENT_IDLE_TIMEOUT as NATIVE_QUERY_IDLE_TIMEOUT;
pub(crate) use query::{lane as query_lane, QUERY_SLOTS};
use query::{QueryDelivery, QueryInbox};

// Shape-only admission to the client lane. The resident signature/state owners
// still establish authorization; a client cannot inject body or vote traffic.
#[cfg(feature = "iroh-transport")]
pub(crate) fn check_b2_input(
    rows: &[Vec<u8>],
    chain: u64,
    genesis: &[u8; 32],
    mut parent: Option<(u64, [u8; 32], [u8; 32])>,
) -> anyhow::Result<[u8; 32]> {
    use novovm_protocol::{private_nov::PrivateNovTransactionV1, private_nov_b2 as b2};
    let Some(first) = rows.first() else {
        anyhow::bail!("empty B2 body")
    };
    let grants = b2::NoteGrant::tagged(first);
    let mut first_receipt = None;
    for row in rows {
        if grants {
            let grant = b2::NoteGrant::decode(row, chain, genesis).map_err(anyhow::Error::msg)?;
            if first_receipt.is_none() {
                first_receipt = Some(
                    grant
                        .issuer_message(chain, genesis)
                        .map_err(anyhow::Error::msg)?,
                );
            }
        } else {
            let tx = PrivateNovTransactionV1::decode(
                row,
                crate::native_pipeline::persistence::PacketBudget::default().max_transaction_bytes,
            )?;
            let payment = &tx.public;
            // Before the proposer checks the real head, all rows must still
            // agree on a single anchor. Never rebase a signed payment.
            let anchor = (
                payment.anchor_height,
                payment.anchor_block_hash,
                payment.anchor_state_root,
            );
            anyhow::ensure!(
                payment.chain_id == chain
                    && &payment.genesis == genesis
                    && *parent.get_or_insert(anchor) == anchor,
                "B2 domain or parent mismatch"
            );
            if first_receipt.is_none() {
                first_receipt = Some(payment.digest()?);
            }
            let auth = b2::Authorization::decode(tx.proof).map_err(anyhow::Error::msg)?;
            anyhow::ensure!(
                b2::valid_receipt_width(auth.receipt.len()),
                "invalid B2 proof size"
            );
        }
    }
    first_receipt.ok_or_else(|| anyhow::anyhow!("missing B2 receipt digest"))
}

fn application_input(message: &transport::Message) -> bool {
    match message {
        transport::Message::ApflTransactions { .. }
        | transport::Message::AssetTransactions { .. } => true,
        transport::Message::Transactions {
            raw_transactions, ..
        } => {
            if raw_transactions.first().is_some_and(|raw| {
                novovm_protocol::private_nov::PrivateNovTransactionV1::has_private_input_tag(raw)
            }) {
                #[cfg(feature = "iroh-transport")]
                if let transport::Message::Transactions { scope, .. } = message {
                    return check_b2_input(raw_transactions, scope.chain_id, &scope.genesis, None)
                        .is_ok();
                }
                return false;
            }
            if raw_transactions
                .first()
                .is_some_and(|raw| raw.starts_with(b"NUIR"))
            {
                return raw_transactions.iter().all(|raw| {
                    novovm_protocol::uca_enrollment::decode_registration_intake(raw).is_ok()
                });
            }
            !raw_transactions.is_empty()
                && raw_transactions.iter().all(|raw| {
                    novovm_protocol::uca_application::SignedApplicationGrantV1::decode(raw).is_ok()
                })
        }
        _ => false,
    }
}

const STREAMS: [u64; 3] = [
    u64::from_be_bytes(*b"NVBFT001"),
    u64::from_be_bytes(*b"NVBODY01"),
    u64::from_be_bytes(*b"NVINPUT1"),
];
/// Application inputs have an independent reassembly budget and cannot occupy
/// validator control/body/input lanes. Payload is the existing APFL message.
pub const APPLICATION_STREAM: u64 = u64::from_be_bytes(*b"NVAPP001");

fn message_window(message: &transport::Message) -> Option<(u64, Option<u64>)> {
    match message {
        transport::Message::Proposal { proposal, .. } => {
            Some((proposal.context.height, Some(proposal.round)))
        }
        transport::Message::Vote(vote) => Some((vote.context.height, Some(vote.round))),
        transport::Message::FarRoundWitness(votes) => votes
            .first()
            .map(|vote| (vote.context.height, Some(vote.round))),
        transport::Message::Decision { proposal, .. } => Some((proposal.context.height, None)),
        transport::Message::Body { context, .. }
        | transport::Message::ApflBody { context, .. }
        | transport::Message::AssetBody { context, .. }
        | transport::Message::ApplicationBodyReference { context, .. }
        | transport::Message::AssetBodyReference { context, .. } => Some((context.height, None)),
        transport::Message::RequestDecision { context } => Some((context.height, None)),
        _ => None,
    }
}

fn profile_asset_message(event: &'static str, message: &transport::Message, fragment: [u8; 32]) {
    match message {
        transport::Message::AssetTransactions { scope, batch } => {
            profile::asset_event(event, 0, || {
                serde_json::json!({
                    "kind":"asset_transactions", "source_ref":Arc::as_ptr(batch) as usize,
                    "rows":batch.len(), "session":scope.session, "sequence":scope.sequence,
                    "fragment":fragment
                })
            });
        }
        transport::Message::AssetBody { context, batch } => {
            profile::asset_event(event, context.height, || {
                serde_json::json!({
                    "kind":"asset_body", "source_ref":Arc::as_ptr(batch) as usize,
                    "rows":batch.len(), "fragment":fragment
                })
            });
        }
        _ => {}
    }
}

#[derive(Clone)]
pub struct LaneLimits {
    pub receive: ReassemblyLimits,
    pub send: NativeSendLimits,
}

/// Immutable bytes can be retried without re-encoding or re-hashing. The
/// caller budgets its retained handles; link admission separately accounts
/// every destination until DONE or an explicit returned expiry.
#[derive(Clone)]
pub struct PreparedMessage {
    owner: Arc<()>,
    stream: u64,
    object: Arc<OutgoingMessage>,
    // Realtime retirement only; archived replies override it at their caller.
    window: Option<(u64, Option<u64>)>,
    body_request: bool,
    durable_control: bool,
    // Diagnostic only: excludes the live/recovery tag, includes full context
    // and ordered body bytes. Never used for deduplication or authority.
    pub(super) traffic_payload: Option<[u8; 32]>,
}
impl PreparedMessage {
    /// A reference miss is owed until its target body height, not merely the
    /// height at which the request was queued. Wire identity is unchanged.
    pub(super) fn retain_body_request_until(mut self, height: u64) -> Self {
        self.window = Some((height, None));
        self.body_request = false;
        self
    }

    pub(super) fn is_durable_control(&self) -> bool {
        self.durable_control
    }
    pub(super) fn superseded(&self, height: u64, round: u64, enqueued_height: u64) -> bool {
        self.window
            .is_some_and(|(h, r)| h < height || (h == height && r.is_some_and(|r| r < round)))
            || (self.body_request && enqueued_height < height)
    }
    pub fn byte_len(&self) -> usize {
        self.object.byte_len()
    }
    pub fn fragment_id(&self) -> [u8; 32] {
        self.object.id()
    }
    pub(super) fn height(&self) -> Option<u64> {
        self.window.map(|(height, _)| height)
    }
    pub(crate) fn lane(&self) -> usize {
        STREAMS
            .iter()
            .position(|stream| *stream == self.stream)
            .expect("prepared native lane")
    }
}

pub struct ReceivedMessage {
    pub peer: String,
    pub fragment_id: [u8; 32],
    pub message: transport::Message,
    pub evidence: VerifiedEvidence,
}

pub enum ReceiveEvent {
    Message(Box<ReceivedMessage>),
    /// A peer's invalid object must not stop other peers or clear a signer.
    Rejected {
        peer: String,
        error: String,
    },
}

/// Counts legacy transport observations, not authenticated transaction admissions.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeIngressObservation {
    pub protocol_observed: u64,
    pub protocol_rejected: u64,
}

/// Local cooperative scheduling epoch, never an admission/finality permit.
/// Only compare for change; wrapping does not alter protocol state or budgets.
#[derive(Default)]
struct IoProgressHint(u64);
impl IoProgressHint {
    fn advance(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
    fn observe(&mut self, report: &NativeLinkPoll) {
        // ACK feedback can be produced by duplicates, so feedback/duplicates,
        // rejection, backpressure and pending counts cannot refresh the hint.
        // Actual sends include bounded timer-driven repair: a retry does not
        // permit spinning while its unchanged sender is awaiting the next ACK.
        if report.accepted_fragments > 0
            || report.data_sent > 0
            || !report.completed.is_empty()
            || !report.session_changes.is_empty()
        {
            self.advance();
        }
    }
}

pub struct NativeChannel {
    link: ChannelLink,
    domain: MessageDomain,
    bindings: ValidatorTransportBindings,
    codec: transport::DecodeLimits,
    control_send: NativeSendLimits,
    owner: Arc<()>,
    receive_turn: usize,
    applications: bool,
    query_replies: std::collections::VecDeque<QueryDelivery>,
    query_inbox: QueryInbox,
    ingress_observation: NativeIngressObservation,
    io_progress: IoProgressHint,
    input_trace: Option<Arc<NativeTransferDiagnosticsV1>>,
}
impl NativeChannel {
    /// Explicit deployment policy, after genesis-bound identities have been
    /// checked by from_transport and before any network traffic is progressed.
    pub fn enable_configured_route_learning_v1(&mut self) -> Result<()> {
        self.link.enable_configured_route_learning_v1()
    }

    // Explicit deployment budgets and domains remain distinct at owner transfer.
    #[allow(clippy::too_many_arguments)]
    pub fn from_transport(
        transport: UdpTransport,
        identity: TransportIdentity,
        bindings: ValidatorTransportBindings,
        peers: Vec<NativePeer>,
        client_slots: usize,
        domain: MessageDomain,
        codec: transport::DecodeLimits,
        lanes: [LaneLimits; 3],
        policy: NativeSendPolicy,
    ) -> Result<Self> {
        ensure!(
            transport.chain_id_v1() == domain.chain_id,
            "UDP transport chain differs from pinned native domain"
        );
        let applications = client_slots > 0;
        let control_send = lanes[0].send.clone();
        let configs = Self::lane_configs(&domain, codec, lanes, applications)?;
        bindings.validate_for(&domain.validators)?;
        let local_peer = identity.peer_id();
        let local_validator = bindings.validator_for_peer(&local_peer)?;
        let mut seen = BTreeSet::new();
        for peer in &peers {
            let remote =
                bindings.validator_for_peer(&peer_id_from_mldsa65_public_key_v1(&peer.key))?;
            ensure!(
                remote != local_validator && seen.insert(remote),
                "duplicate or local native validator route"
            );
        }
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        let mut link = transport.into_authenticated_objects_v1(
            NativeUdpIngressConfigV1 {
                identity,
                peers,
                client_slots,
                observe_legacy_protocol: false,
                client_streams: if applications {
                    vec![APPLICATION_STREAM, novovm_protocol::native_query::STREAM]
                } else {
                    Vec::new()
                },
                handshake: NativeHandshakeBudget {
                    lifetime: Duration::from_secs(30),
                    retry: Duration::from_millis(50),
                },
                lanes: configs,
                send: policy,
                bytes_per_minute: None,
            },
            wall_ms,
            Instant::now(),
        )?;
        // A query-only listener has no configured validator peers. Keep its
        // open-client contract separate; every pinned-validator owner opts in.
        if link.peer_count() != 0 {
            link.enable_configured_reconnect_v1()?;
        }
        if applications {
            // Enable authenticated waiting before the first offer can arrive.
            let capacity = link.peer_count() + client_slots;
            let _ = link.retire_idle_clients(
                Instant::now(),
                query::CLIENT_IDLE_TIMEOUT,
                &BTreeSet::new(),
                capacity,
            )?;
        }
        let link = ChannelLink::Original(link);
        Ok(Self::with_link(
            link,
            domain,
            bindings,
            codec,
            applications,
            control_send,
        ))
    }

    /// The same native message/evidence/object pipeline over NOVONET's
    /// exporter-bound carriers. The caller retains the original carrier pumps.
    /// This assembly seam does not select routes; the default UDP owner uses
    /// per-peer replacement rather than restarting as a carrier-only node.
    #[cfg(all(test, feature = "iroh-transport"))]
    pub fn from_bound_carriers(
        endpoint: NativeEndpoint,
        expected_local_key: &[u8],
        domain: MessageDomain,
        bindings: ValidatorTransportBindings,
        codec: transport::DecodeLimits,
        lanes: [LaneLimits; 3],
        policy: NativeSendPolicy,
    ) -> Result<Self> {
        ensure!(
            endpoint.local_identity() == expected_local_key,
            "carrier local identity differs from protected node transport identity"
        );
        endpoint.validate_bound_carriers_v1(&STREAMS)?;
        let control_send = lanes[0].send.clone();
        let configs = Self::lane_configs(&domain, codec, lanes, false)?;
        bindings.validate_for(&domain.validators)?;
        let local =
            bindings.validator_for_peer(&peer_id_from_mldsa65_public_key_v1(expected_local_key))?;
        let mut seen = BTreeSet::new();
        for peer in endpoint.peer_indices() {
            let remote = bindings.validator_for_peer(endpoint.peer_id(peer)?)?;
            ensure!(
                remote != local && seen.insert(remote),
                "duplicate or local native validator route"
            );
        }
        Ok(Self::with_link(
            ChannelLink::Objects(NativeObjectLink::new(endpoint, configs, policy)?),
            domain,
            bindings,
            codec,
            false,
            control_send,
        ))
    }

    /// Streams selected by the original native protocol, not peer-supplied IDs.
    #[cfg(feature = "iroh-transport")]
    pub fn carrier_streams() -> Vec<u64> {
        // A configured validator originally shares this owner's application
        // lanes as well. Preserve that contract on replacement while open UDP
        // clients retain their separate, application-only stream restriction.
        let mut streams = STREAMS.to_vec();
        streams.extend([APPLICATION_STREAM, novovm_protocol::native_query::STREAM]);
        streams
    }

    #[cfg(test)]
    pub fn new(
        mut endpoint: NativeEndpoint,
        domain: MessageDomain,
        bindings: ValidatorTransportBindings,
        codec: transport::DecodeLimits,
        lanes: [LaneLimits; 3],
        policy: NativeSendPolicy,
    ) -> Result<Self> {
        endpoint.enable_configured_reconnect_v1()?;
        let applications = endpoint.accepts_clients();
        let control_send = lanes[0].send.clone();
        let configs = Self::lane_configs(&domain, codec, lanes, applications)?;
        bindings.validate_for(&domain.validators)?;
        bindings.validator_for_peer(&peer_id_from_mldsa65_public_key_v1(
            endpoint.local_identity(),
        ))?;
        for peer in 0..endpoint.peer_count() {
            bindings.validator_for_peer(endpoint.peer_id(peer)?)?;
        }
        Ok(Self::with_link(
            ChannelLink::Objects(NativeObjectLink::new(endpoint, configs, policy)?),
            domain,
            bindings,
            codec,
            applications,
            control_send,
        ))
    }

    fn lane_configs(
        domain: &MessageDomain,
        codec: transport::DecodeLimits,
        lanes: [LaneLimits; 3],
        applications: bool,
    ) -> Result<Vec<NativeLaneConfig>> {
        ensure!(
            domain.chain_id == domain.validators.chain_id()
                && domain.genesis != [0; 32]
                && domain.protocol != [0; 32],
            "invalid pinned native protocol domain"
        );
        transport::encode(&transport::Message::RequestBody { body_id: [1; 32] }, codec)?;
        let fragment_domain =
            transport::fragment_domain(domain.chain_id, domain.genesis, domain.protocol);
        let application_limits = lanes[2].clone();
        let mut configs = lanes
            .into_iter()
            .zip(STREAMS)
            .map(|(limits, stream)| {
                ensure!(
                    limits.receive.max_message_bytes <= codec.message_bytes,
                    "native lane exceeds protocol decoder budget"
                );
                Ok(NativeLaneConfig {
                    stream,
                    domain: fragment_domain,
                    receive: limits.receive,
                    send: limits.send,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if applications {
            configs.push(query::lane(fragment_domain));
            configs.push(NativeLaneConfig {
                stream: APPLICATION_STREAM,
                domain: fragment_domain,
                receive: application_limits.receive,
                send: application_limits.send,
            });
        }
        Ok(configs)
    }

    fn with_link(
        mut link: ChannelLink,
        domain: MessageDomain,
        bindings: ValidatorTransportBindings,
        codec: transport::DecodeLimits,
        applications: bool,
        control_send: NativeSendLimits,
    ) -> Self {
        let input_trace = profile::asset_enabled().then(|| {
            let observer = Arc::new(NativeTransferDiagnosticsV1::for_stream(STREAMS[2]));
            link.set_diagnostics_v1(observer.clone());
            observer
        });
        Self {
            link,
            domain,
            bindings,
            codec,
            control_send,
            owner: Arc::new(()),
            receive_turn: 0,
            applications,
            query_replies: Default::default(),
            query_inbox: QueryInbox::default(),
            ingress_observation: NativeIngressObservation::default(),
            io_progress: IoProgressHint::default(),
            input_trace,
        }
    }
    pub fn ingress_observation(&self) -> NativeIngressObservation {
        self.ingress_observation
    }
    pub(super) fn control_send_limits(&self) -> &NativeSendLimits {
        &self.control_send
    }
    pub fn io_progress_generation(&self) -> u64 {
        self.io_progress.0
    }
    // Only the owner's false -> true handoff counts; duplicate try_send success does not.
    pub(super) fn note_send_admission(&mut self) {
        self.io_progress.advance();
    }
    pub(super) fn send_poll_evidence(
        &self,
    ) -> Option<novovm_network::novorudp::diagnostics::NativeLinkPollEvidenceV1> {
        self.input_trace.as_ref()?.snapshot_send_polls()
    }
    pub(super) fn receive_totals(
        &self,
    ) -> Option<novovm_network::novorudp::diagnostics::NativeReceiveTotalsV1> {
        self.input_trace.as_ref()?.snapshot_receive_totals()
    }
    pub fn peer_count(&self) -> usize {
        self.link.peer_count()
    }
    pub(crate) fn peer_indices(&self) -> Vec<usize> {
        match &self.link {
            ChannelLink::Original(link) => link.peer_indices().collect(),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.peer_indices().collect(),
        }
    }
    pub fn peer_id(&self, peer: usize) -> Result<&str> {
        self.link.peer_id(peer)
    }
    pub fn validator_for_peer(&self, peer: usize) -> Result<super::wire::Hash> {
        self.bindings.validator_for_peer(self.link.peer_id(peer)?)
    }
    pub fn session_id(&self, peer: usize) -> Option<[u8; 16]> {
        self.link.session_id(peer)
    }
    pub(super) fn input_offer_bytes(&self, peer: usize) -> usize {
        match &self.link {
            ChannelLink::Original(link) => link.outbound_offer_bytes(peer, STREAMS[2]),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.outbound_offer_bytes(peer, STREAMS[2]),
        }
    }

    pub(super) fn recovery_progress(
        &self,
        peer: usize,
        now: Instant,
        parent: &super::wire::Context,
    ) -> Option<([u8; 32], usize)> {
        self.session_id(peer)?;
        let matches = |bytes: &[u8]| transport::recovery_body_prefix(bytes, parent);
        match &self.link {
            ChannelLink::Original(link) => {
                link.pending_receive_progress(peer, STREAMS[1], now, matches)
            }
            #[cfg(test)]
            ChannelLink::Objects(link) => {
                link.pending_receive_progress(peer, STREAMS[1], now, matches)
            }
        }
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_uses_bound_carrier(&self, peer: usize) -> Result<bool> {
        Ok(matches!(
            self.peer_route(peer)?,
            novovm_network::novorudp::carrier::NativeRoute::Carrier(_)
        ))
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_route(
        &self,
        peer: usize,
    ) -> Result<novovm_network::novorudp::carrier::NativeRoute> {
        Ok(match &self.link {
            ChannelLink::Original(link) => link.peer_route(peer)?,
            #[cfg(test)]
            ChannelLink::Objects(link) => link.peer_route(peer)?,
        })
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_transport_key(&self, peer: usize) -> Result<Vec<u8>> {
        let id = self.bindings.validator_for_peer(self.link.peer_id(peer)?)?;
        let validator = self
            .domain
            .validators
            .members()
            .iter()
            .find(|validator| validator.id() == id)
            .context("unknown configured validator")?;
        self.bindings.transport_public_key(validator.public_key())
    }
    #[cfg(feature = "iroh-transport")]
    pub fn peer_last_authenticated(&self, peer: usize) -> Option<Instant> {
        match &self.link {
            ChannelLink::Original(link) => link.peer_last_authenticated(peer),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.peer_last_authenticated(peer),
        }
    }

    /// Full-body work, not the consensus tick. Reuses the reviewed canonical
    /// message and evidence contracts; only the fragment profile is native.
    pub fn prepare(&self, message: &transport::Message) -> Result<PreparedMessage> {
        self.prepare_kind(message, false)
    }

    #[cfg(test)]
    pub(super) fn qualify_control_for_test(
        &self,
        message: &transport::Message,
    ) -> Result<VerifiedEvidence> {
        message_evidence::verify(message, &self.domain)
    }

    /// Only solicited decision/body replies may use the recovery completion
    /// namespace. Evidence, execution identity and resource limits are unchanged.
    pub(super) fn prepare_recovery_reply(
        &self,
        message: &transport::Message,
    ) -> Result<PreparedMessage> {
        self.prepare_kind(message, true)
    }

    fn prepare_kind(
        &self,
        message: &transport::Message,
        recovery_reply: bool,
    ) -> Result<PreparedMessage> {
        message_evidence::verify(message, &self.domain)?;
        let window = message_window(message);
        let height = window.map_or(0, |(height, _)| height);
        let started = profile::mark();
        let bytes = if recovery_reply {
            transport::encode_recovery_reply(message, self.codec)?
        } else {
            transport::encode(message, self.codec)?
        };
        profile::work(Phase::NativePrepareEncode, started, height, None, None);
        let stream = STREAMS[transport::message_lane(&bytes)?];
        let traffic_payload =
            if stream == STREAMS[1] && novovm_network::novorudp::diagnostics::io_cost_enabled() {
                use sha2::{Digest, Sha256};
                Some(Sha256::digest(&bytes[11..]).into())
            } else {
                None
            };
        let started = profile::mark();
        let object = Arc::new(OutgoingMessage::with_profile(
            transport::fragment_domain(
                self.domain.chain_id,
                self.domain.genesis,
                self.domain.protocol,
            ),
            bytes,
            self.codec.message_bytes,
            FragmentProfile::NativeUdpV2,
        )?);
        profile::work(
            Phase::NativePrepareHash,
            started,
            height,
            None,
            Some(object.id()),
        );
        profile_asset_message("asset_prepared", message, object.id());
        Ok(PreparedMessage {
            owner: self.owner.clone(),
            stream,
            object,
            window,
            traffic_payload,
            body_request: matches!(message, transport::Message::RequestBody { .. }),
            durable_control: matches!(
                message,
                transport::Message::Proposal { .. }
                    | transport::Message::Vote(_)
                    | transport::Message::Decision { .. }
            ),
        })
    }

    /// False is backpressure/handshake pending, not acceptance or loss.
    pub fn try_send(
        &mut self,
        peer: usize,
        message: &PreparedMessage,
        now: Instant,
    ) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&message.owner, &self.owner),
            "foreign native channel prepared handle"
        );
        let admitted = self
            .link
            .try_send(peer, message.stream, &message.object, now)?;
        if admitted && message.stream == STREAMS[2] {
            if let (Some(observer), Some(session)) = (&self.input_trace, self.session_id(peer)) {
                let tag = transfer_tag_v1(session, message.stream, message.fragment_id());
                profile::asset_event("input_transport_admitted", 0, || {
                    serde_json::json!({
                        "peer": self.peer_id(peer).ok(), "peer_index":peer,
                        "fragment":message.fragment_id(), "tag":tag,
                        "observer_elapsed_us":observer.elapsed_us(Instant::now()),
                        "retention":observer.snapshot_retention(),
                        "rejections_cumulative":observer.snapshot_rejections(),
                        "evidence":observer.snapshot_transfer(tag)
                    })
                });
            }
        }
        Ok(admitted)
    }

    pub(super) fn enable_probe_observation(&mut self) {
        let observer = Arc::new(if self.input_trace.is_some() {
            NativeTransferDiagnosticsV1::new()
        } else {
            NativeTransferDiagnosticsV1::for_stream(STREAMS[0])
        });
        self.link.set_diagnostics_v1(observer.clone());
        self.input_trace = Some(observer);
    }

    pub(super) fn probe_observation(
        &self,
    ) -> Option<novovm_network::novorudp::diagnostics::NativeEvidenceSnapshotV1> {
        self.input_trace.as_ref()?.snapshot()
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn probe_diagnostics(&self) -> Option<Arc<NativeTransferDiagnosticsV1>> {
        self.input_trace.clone()
    }

    pub(super) fn try_send_probe(
        &mut self,
        peer: usize,
        message: &PreparedMessage,
        now: Instant,
        deadline: Instant,
    ) -> Result<bool> {
        ensure!(
            Arc::ptr_eq(&message.owner, &self.owner) && message.stream == STREAMS[0],
            "foreign probe handle"
        );
        self.link
            .try_send_until(peer, message.stream, &message.object, now, deadline)
    }

    pub(super) fn probe_transport(&self, peer: usize) -> ProbeTransport {
        use novovm_network::novorudp::carrier::NativeRoute;
        let route = match &self.link {
            ChannelLink::Original(link) => link.peer_route(peer).ok(),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.peer_route(peer).ok(),
        };
        ProbeTransport {
            session_id: self.session_id(peer),
            route,
            path: match route {
                Some(NativeRoute::Udp(_)) => "native_udp",
                Some(NativeRoute::Carrier(_)) => "authenticated_bound_carrier",
                None => "unavailable",
            },
        }
    }
    /// Replacement cannot bypass object generation invalidation or fabricate
    /// completion. The network owner must first authenticate the new carrier.
    #[cfg(feature = "iroh-transport")]
    pub fn replace_bound_carrier_v1(
        &mut self,
        peer: usize,
        replacement: NativeEndpoint,
        now: Instant,
    ) -> Result<NativeLinkPoll> {
        let report = match &mut self.link {
            ChannelLink::Original(link) => link.replace_bound_carrier_v1(peer, replacement, now)?,
            #[cfg(test)]
            ChannelLink::Objects(link) => link.replace_bound_carrier_v1(peer, replacement, now)?,
        };
        self.io_progress.observe(&report);
        self.poll_query_deliveries(report, now)
    }
    #[cfg(feature = "iroh-transport")]
    pub(crate) fn application_session_id(&self, peer: usize) -> Option<[u8; 16]> {
        match &self.link {
            ChannelLink::Original(link) => link.application_session_id(peer),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.application_session_id(peer),
        }
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn observe_configured_udp_v1(
        &mut self,
    ) -> Result<novovm_network::novorudp::endpoint::ConfiguredUdpObservationsV1> {
        match &mut self.link {
            ChannelLink::Original(link) => link.observe_configured_udp_v1(),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.observe_configured_udp_v1(),
        }
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn set_recovery_authority_v1(
        &mut self,
        keys: BTreeSet<Vec<u8>>,
        authority: novovm_network::novorudp::endpoint::NativeRecoveryAuthorityV1,
    ) -> Result<()> {
        match &mut self.link {
            ChannelLink::Original(link) => link.set_recovery_authority_v1(keys, authority),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.set_recovery_authority_v1(keys, authority),
        }
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn resume_bound_carrier_v1(
        &mut self,
        peer: usize,
        proof: novovm_network::bound_session::AuthenticatedObjectContinuityV1,
        replacement: NativeEndpoint,
        now: Instant,
    ) -> Result<()> {
        match &mut self.link {
            ChannelLink::Original(link) => {
                link.resume_bound_carrier_v1(peer, proof, replacement, now)
            }
            #[cfg(test)]
            ChannelLink::Objects(link) => {
                link.resume_bound_carrier_v1(peer, proof, replacement, now, || Ok(()))
            }
        }
    }
    /// A bounded probe does not interrupt a healthy fallback. Only the original
    /// authenticated UDP handshake can activate the preferred native route.
    #[cfg(feature = "iroh-transport")]
    pub fn request_udp_recovery_v1(
        &mut self,
        peer: usize,
        wall_ms: u64,
        now: Instant,
    ) -> Result<()> {
        match &mut self.link {
            ChannelLink::Original(link) => link.request_udp_recovery_v1(peer, wall_ms, now),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.request_udp_recovery_v1(peer, wall_ms, now),
        }
    }
    pub(super) fn observe_initial_send(&mut self, object: [u8; 32]) {
        match &mut self.link {
            ChannelLink::Original(link) => link.observe_initial_send(object),
            #[cfg(test)]
            ChannelLink::Objects(link) => link.observe_initial_send(object),
        }
    }

    pub fn poll_io(
        &mut self,
        wall_ms: u64,
        now: Instant,
        quantum: usize,
    ) -> Result<NativeLinkPoll> {
        let NativeUdpPollV1 {
            native,
            protocol,
            rejected_protocol,
        } = self.link.poll(wall_ms, now, quantum)?;
        if let Some(observer) = &self.input_trace {
            for completion in &native.completed {
                if let Some(tag) = completion.diagnostic_tag {
                    profile::asset_event("input_transport_returned", 0, || {
                        serde_json::json!({
                            "peer":self.peer_id(completion.peer).ok(),"peer_index":completion.peer,
                            "fragment":completion.body.id(), "tag":tag,
                            "state":format!("{:?}",completion.state),
                            "observer_elapsed_us":observer.elapsed_us(Instant::now()),
                            "retention":observer.snapshot_retention(),
                            "rejections_cumulative":observer.snapshot_rejections(),
                            "evidence":observer.snapshot_transfer(tag)
                        })
                    });
                }
            }
        }
        // Observe before query completions leave the protocol report. Otherwise
        // a query-only turn can make real progress while appearing idle above.
        self.io_progress.observe(&native);
        // The original UdpTransport has already applied its protocol observer.
        // These bounded observations do not acquire wallet/validator authority.
        self.ingress_observation.protocol_observed = self
            .ingress_observation
            .protocol_observed
            .saturating_add(protocol.len() as u64);
        self.ingress_observation.protocol_rejected = self
            .ingress_observation
            .protocol_rejected
            .saturating_add(rejected_protocol as u64);
        drop(protocol);
        let report = self.poll_query_deliveries(native, now)?;
        self.retire_idle_query_clients(now)?;
        Ok(report)
    }
    /// The caller must have a bounded free output slot BEFORE this call.
    /// Separate lanes are polled fairly; large body hashing never turns into
    /// a requirement to finish a body before receiving a control message.
    pub fn poll_receive(&mut self, now: Instant, quantum: usize) -> Result<Option<ReceiveEvent>> {
        let lane = self.receive_turn;
        self.receive_turn = (lane + 1) % STREAMS.len();
        self.poll_receive_lane(lane, now, quantum)
    }

    /// A full application input lane must not hold control/body completion.
    /// Caller reserves a bounded handoff independently for each lane.
    pub fn poll_receive_lane(
        &mut self,
        lane: usize,
        now: Instant,
        quantum: usize,
    ) -> Result<Option<ReceiveEvent>> {
        ensure!(lane < STREAMS.len(), "invalid native receive lane");
        self.receive_stream(STREAMS[lane], lane, false, now, quantum)
    }

    pub fn poll_application(
        &mut self,
        now: Instant,
        quantum: usize,
    ) -> Result<Option<ReceiveEvent>> {
        if !self.applications {
            return Ok(None);
        }
        self.receive_stream(APPLICATION_STREAM, 2, true, now, quantum)
    }

    fn receive_stream(
        &mut self,
        stream: u64,
        lane: usize,
        application: bool,
        now: Instant,
        quantum: usize,
    ) -> Result<Option<ReceiveEvent>> {
        let Some(complete) = self.poll_complete(stream, now, quantum)? else {
            return Ok(None);
        };
        if stream == STREAMS[2] {
            if let Some(observer) = &self.input_trace {
                let peer = self.link.peer_index(&complete.peer);
                if let Some(session) = peer.and_then(|peer| self.session_id(peer)) {
                    let tag = transfer_tag_v1(session, stream, complete.id);
                    profile::asset_event("input_transport_complete", 0, || {
                        serde_json::json!({
                            "peer":complete.peer,"peer_index":peer,"fragment":complete.id,"tag":tag,
                            "observer_elapsed_us":observer.elapsed_us(Instant::now()),
                            "retention":observer.snapshot_retention(),
                            "rejections_cumulative":observer.snapshot_rejections(),
                            "evidence":observer.snapshot_transfer(tag)
                        })
                    });
                }
            }
        }
        let started = profile::mark();
        let parsed = (|| -> Result<_> {
            let size = complete
                .chunks
                .iter()
                .try_fold(0usize, |n, c| n.checked_add(c.len()))
                .filter(|n| *n <= self.codec.message_bytes)
                .context("native completed message exceeds codec budget")?;
            // The prefix fits in the first native fragment. Check its lane
            // before allocating/decoding a potentially large body.
            ensure!(
                transport::message_lane(
                    complete.chunks.first().context("empty completed message")?
                )? == lane,
                "protocol message arrived on wrong native lane"
            );
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size)?;
            for chunk in &complete.chunks {
                bytes.extend_from_slice(chunk);
            }
            let message = transport::decode(&bytes, self.codec)?;
            ensure!(
                !application || application_input(&message),
                "application lane accepts only signed asset, registration or application inputs"
            );
            let evidence = message_evidence::verify(&message, &self.domain).inspect_err(|_| {
                if let transport::Message::Vote(vote) = &message {
                    if let Some(peer) = self
                        .link
                        .peer_index(&complete.peer)
                        .and_then(|index| self.validator_for_peer(index).ok())
                    {
                        profile::delivery_event(
                            "vote_rejected_evidence",
                            vote.context.height,
                            peer,
                            complete.id,
                            0,
                        );
                    }
                }
            })?;
            Ok((message, evidence))
        })();
        let height = parsed
            .as_ref()
            .ok()
            .and_then(|(message, _)| message_window(message))
            .map_or(0, |(height, _)| height);
        profile::work(
            Phase::NativeDecode,
            started,
            height,
            None,
            Some(complete.id),
        );
        if let Ok((message, _)) = &parsed {
            profile_asset_message("asset_received", message, complete.id);
        }
        Ok(Some(match parsed {
            Ok((message, evidence)) => ReceiveEvent::Message(Box::new(ReceivedMessage {
                peer: complete.peer,
                fragment_id: complete.id,
                message,
                evidence,
            })),
            Err(error) => ReceiveEvent::Rejected {
                peer: complete.peer,
                error: error.to_string().chars().take(512).collect(),
            },
        }))
    }

    /// All native assembly consumers, including queries, share this existing
    /// scheduling hint. Their independent custody and decoding rules stay at
    /// the caller; missing fragments are never reported as completed work.
    fn poll_complete(
        &mut self,
        stream: u64,
        now: Instant,
        quantum: usize,
    ) -> Result<Option<CompletedMessage>> {
        let (complete, hash_progress) = self
            .link
            .poll_complete_with_progress(stream, now, quantum)?;
        if hash_progress {
            // Hashing already-received fragments is real bounded work even
            // when the full object is not yet ready. Preserve the original
            // idle policy instead of parking between these continuation turns.
            self.io_progress.advance();
        }
        Ok(complete)
    }
}

/// Both entrypoints retain the SAME object owner and message/evidence consumer.
enum ChannelLink {
    Original(AuthenticatedUdpIngressV1),
    #[cfg(test)]
    Objects(NativeObjectLink),
}
impl ChannelLink {
    fn enable_configured_route_learning_v1(&mut self) -> Result<()> {
        match self {
            Self::Original(link) => link.enable_configured_route_learning_v1(),
            #[cfg(test)]
            Self::Objects(link) => link.enable_configured_route_learning_v1(),
        }
    }

    fn set_diagnostics_v1(&mut self, observer: Arc<NativeTransferDiagnosticsV1>) {
        match self {
            Self::Original(link) => link.set_diagnostics_v1(observer),
            #[cfg(test)]
            Self::Objects(link) => link.set_diagnostics_v1(observer),
        }
    }
    fn peer_count(&self) -> usize {
        match self {
            Self::Original(link) => link.peer_count(),
            #[cfg(test)]
            Self::Objects(link) => link.peer_count(),
        }
    }
    fn peer_index(&self, identity: &str) -> Option<usize> {
        match self {
            Self::Original(link) => link.peer_index(identity),
            #[cfg(test)]
            Self::Objects(link) => link.peer_index(identity),
        }
    }
    fn peer_id(&self, peer: usize) -> Result<&str> {
        match self {
            Self::Original(link) => link.peer_id(peer),
            #[cfg(test)]
            Self::Objects(link) => link.peer_id(peer),
        }
    }
    fn session_id(&self, peer: usize) -> Option<[u8; 16]> {
        match self {
            Self::Original(link) => link.session_id(peer),
            #[cfg(test)]
            Self::Objects(link) => link.session_id(peer),
        }
    }
    fn try_send(
        &mut self,
        peer: usize,
        stream: u64,
        body: &Arc<OutgoingMessage>,
        now: Instant,
    ) -> Result<bool> {
        match self {
            Self::Original(link) => link.try_send(peer, stream, body, now),
            #[cfg(test)]
            Self::Objects(link) => link.try_send(peer, stream, body, now),
        }
    }
    fn try_send_until(
        &mut self,
        peer: usize,
        stream: u64,
        body: &Arc<OutgoingMessage>,
        now: Instant,
        deadline: Instant,
    ) -> Result<bool> {
        match self {
            Self::Original(link) => link.try_send_until(peer, stream, body, now, deadline),
            #[cfg(test)]
            Self::Objects(link) => link.try_send_until(peer, stream, body, now, deadline),
        }
    }
    fn poll(&mut self, wall_ms: u64, now: Instant, quantum: usize) -> Result<NativeUdpPollV1> {
        match self {
            Self::Original(link) => link.poll(wall_ms, now, quantum),
            #[cfg(test)]
            Self::Objects(link) => Ok(NativeUdpPollV1 {
                native: link.poll(wall_ms, now, quantum)?,
                protocol: Vec::new(),
                rejected_protocol: 0,
            }),
        }
    }
    fn poll_complete_with_progress(
        &mut self,
        stream: u64,
        now: Instant,
        quantum: usize,
    ) -> Result<(
        Option<novovm_network::novorudp::fragments::CompletedMessage>,
        bool,
    )> {
        match self {
            Self::Original(link) => link.poll_complete_with_progress(stream, now, quantum),
            #[cfg(test)]
            Self::Objects(link) => link.poll_complete_with_progress(stream, now, quantum),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
