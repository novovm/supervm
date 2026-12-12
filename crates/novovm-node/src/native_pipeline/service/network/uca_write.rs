//! Finished-bound NOVONET fallback for signed UCA commands. This service only
//! hands canonical owner-signed inputs to the existing native client ingress.
use super::*;
use crate::native_pipeline::service::client::{
    uca_application_status_query, uca_registration_status_query,
};
use novovm_network::transport_binding::BoundSecureChannelV1;
use novovm_protocol::{
    native_economics::MAX_ECONOMIC_ENROLLMENT_BYTES,
    native_query::{Answer, ApplicationCommandStatusV1, Query, RegistrationStatusV1},
    uca_application::SignedApplicationGrantV1,
    uca_enrollment::decode_registration_intake,
};
use sha2::{Digest, Sha256};

pub(super) const ENTRY: &[u8; 8] = b"NVUCAWR1";
const SELECTOR: &[u8; 8] = b"NUCAW001";
const REF: u64 = u64::from_be_bytes(*SELECTOR);
const CHUNK_BYTES: usize = 12 * 1024;
const MAX_WIRE: usize = MAX_ECONOMIC_ENROLLMENT_BYTES;
const SERVICE_DEADLINE: Duration = Duration::from_secs(8);

#[derive(Clone)]
pub(super) struct Ingress {
    pub(super) writes: mpsc::SyncSender<Command>,
    pub(super) resources: Arc<ServiceConcurrencyV1>,
}

pub(crate) struct Command {
    pub(crate) query: Query,
    pub(crate) signed: Vec<u8>,
    pub(crate) submit: bool,
    pub(crate) reply: oneshot::Sender<Outcome>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Outcome {
    Status(Box<Answer>),
    DeliveryOnly,
    Busy,
    Unavailable,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    request_hash: [u8; 32],
    outcome: Outcome,
}

pub(super) fn command_query(
    raw: &[u8],
    application: bool,
    pins: (u64, [u8; 32], [u8; 32]),
) -> Result<Query> {
    ensure!(
        (1..=MAX_WIRE).contains(&raw.len()),
        "signed UCA command size"
    );
    if application {
        let signed = SignedApplicationGrantV1::decode(raw)?;
        ensure!(
            (
                signed.intent.selector.chain_id,
                signed.intent.selector.genesis
            ) == (pins.0, pins.1),
            "application command differs from the authenticated chain"
        );
        uca_application_status_query(raw)
    } else {
        let (intent, _) = decode_registration_intake(raw)?;
        ensure!(
            (intent.chain_id, intent.genesis) == (pins.0, pins.1),
            "registration command differs from the authenticated chain"
        );
        uca_registration_status_query(raw)
    }
}

pub(super) fn pending(status: &Answer) -> bool {
    matches!(
        status,
        Answer::UcaRegistration(RegistrationStatusV1::Received | RegistrationStatusV1::Verified)
            | Answer::UcaApplicationCommand(ApplicationCommandStatusV1::Received)
    )
}

pub(crate) fn may_submit(status: &Answer) -> bool {
    matches!(
        status,
        Answer::UcaRegistration(
            RegistrationStatusV1::NotRecent
                | RegistrationStatusV1::RetryQueueFull
                | RegistrationStatusV1::RetryVerification
        ) | Answer::UcaApplicationCommand(ApplicationCommandStatusV1::NotRecent)
    )
}

pub(super) fn finalized(status: &Answer) -> bool {
    matches!(
        status,
        Answer::UcaRegistration(RegistrationStatusV1::Finalized { .. })
            | Answer::UcaApplicationCommand(ApplicationCommandStatusV1::Finalized { .. })
    )
}

async fn send_frame(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    object: u64,
    sequence: u64,
    data: Vec<u8>,
) -> Result<()> {
    let frame = Frame::new(
        Kind::Data,
        channel.session_id(),
        REF,
        object,
        sequence,
        0,
        data,
    );
    stream
        .write_frame(&encode_iroh_envelope_v1(
            &channel.seal_novorudp_frame(&frame)?,
        )?)
        .await
}

async fn receive_frame(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    object: u64,
    sequence: u64,
) -> Result<Vec<u8>> {
    let frame =
        channel.open_novorudp_frame(&decode_iroh_envelope_v1(&stream.read_frame().await?)?)?;
    ensure!(
        frame.kind == Kind::Data
            && frame.stream_id == REF
            && frame.object_id == object
            && frame.sequence == sequence
            && frame.ack_epoch == 0
            && (1..=CHUNK_BYTES).contains(&frame.payload.len()),
        "invalid UCA command carrier frame"
    );
    Ok(frame.payload)
}

pub(super) async fn accept(
    mut stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    pins: (u64, [u8; 32], [u8; 32]),
    ingress: Ingress,
) -> Result<()> {
    tokio::time::timeout(SERVICE_DEADLINE, async {
        let (mut channel, _) = authenticate_structured_service_client_observed(
            &mut stream,
            &identity,
            ServicePeerPolicyV1::AnyAuthenticated,
            &mut HandshakeReplayCacheV1::new(8),
            &mut |_, _| Ok(()),
        )
        .await?;
        select_chain_service(&mut stream, &mut channel, SELECTOR, pins, false).await?;
        let header = receive_frame(&mut stream, &mut channel, 1, 0).await?;
        let [mode, kind, a, b, c, d] = header.as_slice() else {
            anyhow::bail!("invalid signed UCA command header");
        };
        ensure!(
            *mode <= 1 && *kind <= 1,
            "unsupported UCA command operation"
        );
        let len = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
        ensure!((1..=MAX_WIRE).contains(&len), "invalid UCA command length");
        let mut permit = ingress
            .resources
            .try_acquire_work(len)
            .context("UCA command ingress is busy before reading input")?;
        let mut signed = Vec::with_capacity(len);
        for index in 0..len.div_ceil(CHUNK_BYTES) {
            let chunk = receive_frame(&mut stream, &mut channel, 1, index as u64 + 1).await?;
            ensure!(
                chunk.len() == (len - signed.len()).min(CHUNK_BYTES),
                "signed UCA command chunk length differs"
            );
            signed.extend(chunk);
        }
        let request_hash = Sha256::digest(&signed).into();
        let query = command_query(&signed, *kind == 1, pins)?;
        let (reply, receiving) = oneshot::channel();
        let outcome = match ingress.writes.try_send(Command {
            query,
            signed,
            submit: *mode == 1,
            reply,
        }) {
            Ok(()) => receiving.await?,
            Err(mpsc::TrySendError::Full(_)) => Outcome::Busy,
            Err(mpsc::TrySendError::Disconnected(_)) => Outcome::Unavailable,
        };
        permit.completed();
        send_frame(
            &mut stream,
            &mut channel,
            2,
            0,
            postcard::to_allocvec(&Reply {
                request_hash,
                outcome,
            })?,
        )
        .await?;
        stream.finish().await
    })
    .await?
}

pub(super) async fn exchange(
    scope: &IrohScopeV1,
    record: &PeerSignedRelayRecordV1,
    identity: &TransportIdentity,
    pins: (u64, [u8; 32], [u8; 32]),
    raw: &[u8],
    application: bool,
    submit: bool,
) -> Result<Outcome> {
    ensure!(
        (1..=MAX_WIRE).contains(&raw.len()),
        "signed UCA command size"
    );
    tokio::time::timeout(SERVICE_DEADLINE, async {
        let target = IrohServiceEndpointV1::from_record(record)?.address;
        let mut stream: CarrierStreamV1<'_> = scope.connect(&target).await?.into();
        stream.write_frame(ENTRY).await?;
        let mut channel = authenticate_structured_bound_session_observed(
            &mut stream,
            identity,
            record.relay_public_key.clone(),
            true,
            &mut HandshakeReplayCacheV1::new(8),
            &mut |_, _| Ok(()),
        )
        .await?;
        select_chain_service(&mut stream, &mut channel, SELECTOR, pins, true).await?;
        let mut header = vec![u8::from(submit), u8::from(application)];
        header.extend(u32::try_from(raw.len())?.to_be_bytes());
        send_frame(&mut stream, &mut channel, 1, 0, header).await?;
        for (index, chunk) in raw.chunks(CHUNK_BYTES).enumerate() {
            send_frame(
                &mut stream,
                &mut channel,
                1,
                index as u64 + 1,
                chunk.to_vec(),
            )
            .await?;
        }
        let response = receive_frame(&mut stream, &mut channel, 2, 0).await?;
        let reply: Reply = postcard::from_bytes(&response)?;
        ensure!(
            reply.request_hash == <[u8; 32]>::from(Sha256::digest(raw)),
            "UCA command reply references another signed input"
        );
        Ok(reply.outcome)
    })
    .await?
}
