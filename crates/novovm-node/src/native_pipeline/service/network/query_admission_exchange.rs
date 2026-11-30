//! A private role-credential exchange inside the Finished-bound query carrier.
use super::{decode_iroh_envelope_v1, encode_iroh_envelope_v1, CarrierStreamV1, Frame, Kind};
use crate::native_pipeline::service::network::discovery::{
    AdmissionEvidence, MAX_UCA_AUTHORITY_PROOF_BYTES,
};
use anyhow::{ensure, Context, Result};
use novovm_network::transport_binding::BoundSecureChannelV1;
use novovm_protocol::native_query::UcaIdentityIdV1;
use std::num::NonZeroU64;

const STREAM: u64 = u64::from_be_bytes(*b"NVUCAAZ1");
const PRESENTATION: u64 = 1;
const REMOTE_PROOF: u64 = 2;
const LOCAL_PROOF: u64 = 3;
// Leave room for the canonical envelope and frame under the existing carrier cap.
const CHUNK: usize = 12 * 1024;

async fn write(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    object: u64,
    sequence: u64,
    body: Vec<u8>,
) -> Result<()> {
    ensure!(
        (1..=CHUNK).contains(&body.len()),
        "UCA admission frame size"
    );
    let frame = Frame::new(
        Kind::Data,
        channel.session_id(),
        STREAM,
        object,
        sequence,
        0,
        body,
    );
    let bytes = encode_iroh_envelope_v1(&channel.seal_novorudp_frame(&frame)?)?;
    stream.write_frame(&bytes).await
}

async fn read(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    object: u64,
    sequence: u64,
) -> Result<Vec<u8>> {
    let bytes = stream.read_frame().await?;
    let envelope = decode_iroh_envelope_v1(&bytes)?;
    let frame = channel.open_novorudp_frame(&envelope)?;
    ensure!(
        frame.kind == Kind::Data
            && frame.stream_id == STREAM
            && frame.object_id == object
            && frame.sequence == sequence
            && frame.ack_epoch == 0
            && (1..=CHUNK).contains(&frame.payload.len()),
        "UCA admission frame differs from the expected exchange"
    );
    Ok(frame.payload)
}

pub(super) async fn receive_identity(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
) -> Result<UcaIdentityIdV1> {
    let encoded = read(stream, channel, PRESENTATION, 0).await?;
    UcaIdentityIdV1::new(std::str::from_utf8(&encoded)?).map_err(anyhow::Error::msg)
}

async fn write_evidence(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    object: u64,
    evidence: AdmissionEvidence,
) -> Result<()> {
    ensure!(
        (1..=MAX_UCA_AUTHORITY_PROOF_BYTES).contains(&evidence.proof.len()),
        "UCA admission proof size"
    );
    let mut head = evidence.height.get().to_be_bytes().to_vec();
    head.extend(evidence.revision.get().to_be_bytes());
    head.extend(u32::try_from(evidence.proof.len())?.to_be_bytes());
    head.extend(evidence.identity.as_str().as_bytes());
    write(stream, channel, object, 0, head).await?;
    for (index, chunk) in evidence.proof.chunks(CHUNK).enumerate() {
        write(
            stream,
            channel,
            object,
            u64::try_from(index)? + 1,
            chunk.to_vec(),
        )
        .await?;
    }
    Ok(())
}

async fn read_evidence(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    object: u64,
) -> Result<AdmissionEvidence> {
    let head = read(stream, channel, object, 0).await?;
    if head == [0] {
        anyhow::bail!("a current self-authorized NOVONET device grant could not be proven");
    }
    ensure!(head.len() > 20, "invalid UCA admission proof header");
    let height = NonZeroU64::new(u64::from_be_bytes(head[..8].try_into()?))
        .context("zero UCA admission height")?;
    let revision = NonZeroU64::new(u64::from_be_bytes(head[8..16].try_into()?))
        .context("zero NOVONET authorization revision")?;
    let length = usize::try_from(u32::from_be_bytes(head[16..20].try_into()?))?;
    let identity =
        UcaIdentityIdV1::new(std::str::from_utf8(&head[20..])?).map_err(anyhow::Error::msg)?;
    ensure!(
        (1..=MAX_UCA_AUTHORITY_PROOF_BYTES).contains(&length),
        "UCA admission proof size"
    );
    let mut proof = Vec::with_capacity(length);
    let mut sequence = 1;
    while proof.len() < length {
        let chunk = read(stream, channel, object, sequence).await?;
        ensure!(
            chunk.len() == (length - proof.len()).min(CHUNK),
            "UCA admission proof chunk does not match its declared size"
        );
        proof.extend(chunk);
        sequence += 1;
    }
    Ok(AdmissionEvidence {
        identity,
        height,
        revision,
        proof,
    })
}

pub(super) async fn send_denied(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
) -> Result<()> {
    write(stream, channel, REMOTE_PROOF, 0, vec![0]).await
}

pub(super) async fn send_evidence(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    remote: AdmissionEvidence,
    local: AdmissionEvidence,
) -> Result<()> {
    write_evidence(stream, channel, REMOTE_PROOF, remote).await?;
    write_evidence(stream, channel, LOCAL_PROOF, local).await
}

pub(super) async fn exchange(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    identity: &UcaIdentityIdV1,
) -> Result<(AdmissionEvidence, AdmissionEvidence)> {
    write(
        stream,
        channel,
        PRESENTATION,
        0,
        identity.as_str().as_bytes().to_vec(),
    )
    .await?;
    let own = read_evidence(stream, channel, REMOTE_PROOF).await?;
    let peer = read_evidence(stream, channel, LOCAL_PROOF).await?;
    ensure!(
        &own.identity == identity && own.height == peer.height,
        "NOVONET proof pair differs from the requested identity or finalized height"
    );
    Ok((own, peer))
}
