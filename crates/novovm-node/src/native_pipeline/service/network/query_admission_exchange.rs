//! A private role-credential exchange inside the Finished-bound query carrier.
use super::{decode_iroh_envelope_v1, encode_iroh_envelope_v1, CarrierStreamV1, Frame, Kind};
use crate::native_pipeline::service::network::discovery::{
    AdmissionEvidence, PresentedGrant, MAX_UCA_AUTHORITY_PROOF_BYTES,
};
use anyhow::{ensure, Context, Result};
use novovm_network::transport_binding::BoundSecureChannelV1;
use std::num::NonZeroU64;

const STREAM: u64 = u64::from_be_bytes(*b"NVUCAAZ1");
const PRESENTATION: u64 = 1;
const PROOF: u64 = 2;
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

pub(super) async fn receive_grant(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
) -> Result<PresentedGrant> {
    let encoded = read(stream, channel, PRESENTATION, 0).await?;
    let (grant, remaining) = postcard::take_from_bytes(&encoded)?;
    ensure!(remaining.is_empty(), "trailing UCA credential data");
    Ok(grant)
}

pub(super) async fn send_evidence(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    evidence: AdmissionEvidence,
) -> Result<()> {
    ensure!(
        (1..=MAX_UCA_AUTHORITY_PROOF_BYTES).contains(&evidence.proof.len()),
        "UCA admission proof size"
    );
    let mut head = evidence.height.get().to_be_bytes().to_vec();
    head.extend(u32::try_from(evidence.proof.len())?.to_be_bytes());
    write(stream, channel, PROOF, 0, head).await?;
    for (index, chunk) in evidence.proof.chunks(CHUNK).enumerate() {
        write(
            stream,
            channel,
            PROOF,
            u64::try_from(index)? + 1,
            chunk.to_vec(),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn present(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    grant: &PresentedGrant,
) -> Result<AdmissionEvidence> {
    write(
        stream,
        channel,
        PRESENTATION,
        0,
        postcard::to_allocvec(grant)?,
    )
    .await?;
    let head = read(stream, channel, PROOF, 0).await?;
    let head: [u8; 12] = head
        .try_into()
        .ok()
        .context("invalid UCA admission proof header")?;
    let height = NonZeroU64::new(u64::from_be_bytes(head[..8].try_into()?))
        .context("zero UCA admission height")?;
    let length = usize::try_from(u32::from_be_bytes(head[8..].try_into()?))?;
    ensure!(
        (1..=MAX_UCA_AUTHORITY_PROOF_BYTES).contains(&length),
        "UCA admission proof size"
    );
    let mut proof = Vec::with_capacity(length);
    let mut sequence = 1;
    while proof.len() < length {
        let chunk = read(stream, channel, PROOF, sequence).await?;
        ensure!(
            chunk.len() == (length - proof.len()).min(CHUNK),
            "UCA admission proof chunk does not match its declared size"
        );
        proof.extend(chunk);
        sequence += 1;
    }
    Ok(AdmissionEvidence { height, proof })
}
