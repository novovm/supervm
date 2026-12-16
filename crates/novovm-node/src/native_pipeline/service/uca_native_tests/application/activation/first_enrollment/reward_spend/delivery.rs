//! Private delivery qualification. Never expose issuance inputs on the wire.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::Instant,
};

pub(super) fn verify(
    inputs: &[u8],
    public: &PrivateNovPublicInputsV1,
    claims: [&NovViewingKeyClaimV2; 3],
    w: &PrivateNovPaymentWitnessV1<'_>,
) -> Result<Vec<u8>> {
    ensure!(
        inputs.len() == 3 * 449 && public.outputs.len() == 3 && w.produced.len() == 3,
        "wrong delivery shape"
    );
    let start = Instant::now();
    let frame = invoke("prove", inputs)?;
    ensure!(
        frame.len() == 3 * 49264,
        "wrong delivery frame {}",
        frame.len()
    );
    println!(
        "H3 delivery prove_ms={} bytes={} sha256={:X}",
        start.elapsed().as_millis(),
        frame.len(),
        Sha256::digest(&frame)
    );
    let mut expected = Vec::new();
    for (j, claim) in claims.iter().enumerate() {
        let o = &public.outputs[j];
        let note = &w.produced[j];
        ensure!(
            note.output == *o
                && note.opening.output(
                    public.chain_id,
                    &public.genesis,
                    note.recovery_ciphertext
                )? == *o,
            "delivery opening"
        );
        let blind = Sha256::new()
            .chain_update(b"NOV/payment-view/v1\0")
            .chain_update(Sha256::digest(claim.signing_bytes()?))
            .chain_update(note.opening.blinding)
            .finalize();
        let mut h = u128::from(public.chain_id).to_be_bytes().to_vec();
        h.extend(public.genesis);
        h.extend(blind);
        h.extend(o.note_commitment);
        h.extend(o.recovery_ciphertext_digest);
        expected.push(h);
    }
    let bound = |bytes: &[u8]| {
        bytes.len() == 3 * 49264
            && bytes
                .chunks_exact(49264)
                .zip(&expected)
                .all(|(row, h)| row.starts_with(h))
    };
    ensure!(bound(&frame), "unbound delivery");
    let mut swapped = frame.clone();
    swapped[..2 * 49264].rotate_left(49264);
    ensure!(!bound(&swapped), "accepted reordered delivery");
    let now = Instant::now();
    ensure!(
        invoke("verify", &frame)? == b"verified\n",
        "missing delivery verdict"
    );
    println!(
        "H3 delivery public verify_ms={} ordered=3",
        now.elapsed().as_millis()
    );
    Ok(frame)
}

fn invoke(mode: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    let exe = std::env::var("NOV_H3_DELIVERY")?;
    ensure!(
        format!("{:X}", Sha256::digest(std::fs::read(&exe)?))
            == std::env::var("NOV_H3_DELIVERY_SHA256")?,
        "untrusted delivery binary"
    );
    let mut child = Command::new(&exe)
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let written = child.stdin.take().context("missing pipe")?.write_all(bytes);
    let result = child.wait_with_output()?;
    written?;
    ensure!(result.status.success(), "delivery {mode} failed");
    Ok(result.stdout)
}

// The blinded grant still requires an independent hidden authorization proof.
pub(super) fn check_order(p: &PrivateNovPublicInputsV1, frame: &[u8]) -> Result<()> {
    ensure!(
        frame.len() == 3 * 49264 && p.outputs.len() == 3,
        "delivery width"
    );
    for (output, row) in p.outputs.iter().zip(frame.chunks_exact(49264)) {
        ensure!(
            row[..16] == u128::from(p.chain_id).to_be_bytes()
                && row[16..48] == p.genesis
                && row[80..112] == output.note_commitment
                && row[112..144] == output.recovery_ciphertext_digest,
            "delivery scope/order"
        );
    }
    Ok(())
}
pub(super) fn verify_public(p: &PrivateNovPublicInputsV1, frame: &[u8]) -> Result<()> {
    check_order(p, frame)?;
    ensure!(
        invoke("verify", frame)? == b"verified\n",
        "delivery verdict"
    );
    Ok(())
}
