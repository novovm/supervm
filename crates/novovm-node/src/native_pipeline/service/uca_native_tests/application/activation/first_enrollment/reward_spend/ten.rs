use super::*;
use crate::native_pipeline::state::tree::StateMembershipBranchV1;
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::Instant,
};
pub(super) const CONTEXT: &[u8] = b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-TEN-V1";

fn note(b: &mut Vec<u8>, n: &PrivateNovNoteWitnessV1<'_>) {
    b.extend(n.opening.owner_reference());
    b.extend(n.opening.amount.to_be_bytes());
    b.extend(n.opening.blinding);
    b.extend(n.output.recovery_ciphertext_digest);
    b.extend(n.opening.nullifier_key_commitment);
}
#[allow(clippy::too_many_arguments)]
pub(super) fn prove(
    statement: &[u8; 96],
    public: &PrivateNovPublicInputsV1,
    i: &AssetSpendIntentV3,
    w: &PrivateNovPaymentWitnessV1<'_>,
    fee: &PrivateNovFeePolicyV1,
    seed: &[u8; 32],
    path: &[StateMembershipBranchV1],
    crypto: &MldsaRuntime,
    key: &[u8],
    signature: &[u8],
) -> Result<Vec<u8>> {
    ensure!(
        path.len() <= 10
            && w.consumed.len() == 1
            && w.produced.len() == 3
            && w.recipient_index == 0
            && w.fee_outputs.len() == 1
            && w.fee_outputs[0].index == 2,
        "ten-slot shape"
    );
    fee.check_private_witness(i, w)?;
    let h = header(statement, public, fee)?;
    let run = |mode: &str, data: &[u8]| bridge(&h, mode, data);
    let proof = {
        let mut b = Zeroizing::new(Vec::with_capacity(2048));
        b.extend(&i.payer);
        b.extend(&i.recipient);
        b.extend(i.authorization_epoch.to_be_bytes());
        b.extend(i.amount.to_be_bytes());
        b.extend(i.max_fee.to_be_bytes());
        b.extend(i.nonce.to_be_bytes());
        b.extend(i.not_before_height.to_be_bytes());
        b.extend(i.expires_at_height.to_be_bytes());
        b.extend(i.spend_key_ref);
        note(&mut b, &w.consumed[0]);
        b.extend(w.consumed[0].recovery_ciphertext);
        b.push(u8::try_from(path.len())?);
        for branch in path {
            b.push(u8::try_from(branch.bit)?);
            b.extend(branch.sibling);
        }
        b.extend(seed);
        b.extend([0; 36]);
        for (j, o) in w.produced.iter().enumerate() {
            b.push(j as u8);
            note(&mut b, o);
        }
        b.extend(&h[480..]);
        ensure!(b.len() <= 1342, "oversized frame {}", b.len());
        let start = Instant::now();
        let proof = run("prove", &b)?;
        ensure!(proof.len() == 29408, "proof size {}", proof.len());
        println!(
            "H3 ten cold prover_ms={} proof_bytes={} sha256={:X}",
            start.elapsed().as_millis(),
            proof.len(),
            Sha256::digest(&proof)
        );
        proof
    };
    // Qualification-only envelope. Never pass it as an admitted node suite.
    use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
    let authorization = [b"NVK13A10".as_slice(), key, signature, &proof].concat();
    ensure!(
        private_nov_k13::Authorization::decode(&authorization).is_err(),
        "profile collision"
    );
    let limit = usize::from(u16::MAX);
    let bytes = PrivateNovTransactionV1 {
        public: public.clone(),
        recovery_ciphertexts: w.produced.iter().map(|o| o.recovery_ciphertext).collect(),
        proof: &authorization,
    }
    .encode(limit)?;
    let decoded = PrivateNovTransactionV1::decode(&bytes, limit)?;
    let payload = decoded
        .proof
        .strip_prefix(b"NVK13A10")
        .context("ten envelope")?;
    let (pk, rest) = payload
        .split_at_checked(MLDSA65_PUBLIC_KEY_BYTES)
        .context("missing key")?;
    let (sig, body) = rest
        .split_at_checked(MLDSA65_SIGNATURE_BYTES)
        .context("missing signature")?;
    let fee_hash = fee.digest(
        decoded.public.chain_id,
        &decoded.public.genesis,
        &decoded.public.effect_contract,
    )?;
    let reconstructed = private_nov_k13::statement(&decoded.public, &fee_hash, pk)?;
    ensure!(
        reconstructed == *statement
            && private_nov_k13::public_bytes(&decoded.public)? == h[112..480],
        "wire statement mismatch"
    );
    crypto.verify(pk, &reconstructed, CONTEXT, sig)?;
    ensure!(
        crypto
            .verify(pk, &reconstructed, private_nov_k13::SPEND_CONTEXT, sig)
            .is_err(),
        "wrong context accepted"
    );
    println!(
        "H3 ten wire_bytes={} sha256={:X}",
        bytes.len(),
        Sha256::digest(&bytes)
    );
    let result = run("verify", body)?;
    println!("H3 ten public {}", std::str::from_utf8(&result)?);
    Ok(bytes)
}

fn header(
    statement: &[u8; 96],
    public: &PrivateNovPublicInputsV1,
    fee: &PrivateNovFeePolicyV1,
) -> Result<Vec<u8>> {
    let mut h = b"AONK1310".to_vec();
    h.extend(1u64.to_le_bytes());
    h.extend(statement);
    h.extend(private_nov_k13::public_bytes(public)?);
    h.extend(fee.vault);
    h.extend(fee.rate_bps.to_be_bytes());
    h.push(u8::from(fee.round_up));
    h.extend(fee.minimum.to_be_bytes());
    h.extend(fee.maximum.to_be_bytes());
    ensure!(h.len() == 547, "bad public frame");
    Ok(h)
}

fn bridge(h: &[u8], mode: &str, data: &[u8]) -> Result<Vec<u8>> {
    let exe = std::env::var("NOV_TEN_EXE")?;
    ensure!(
        format!("{:X}", Sha256::digest(std::fs::read(&exe)?)) == std::env::var("NOV_TEN_SHA256")?,
        "untrusted bridge"
    );
    let params = std::fs::read(std::env::var("NOV_TEN_PARAMS")?)?;
    ensure!(
        format!("{:X}", Sha256::digest(&params))
            == "76EBE6B75B5281CB1DCC2EB04888968573758672B521522F62ABEDF6366BB876",
        "unexpected parameters"
    );
    let mut child = Command::new(&exe)
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().context("stdin")?;
    pipe.write_all(&u32::try_from(params.len())?.to_le_bytes())?;
    pipe.write_all(&params)?;
    pipe.write_all(&h)?;
    pipe.write_all(data)?;
    drop(pipe);
    let result = child.wait_with_output()?;
    ensure!(result.status.success(), "AOEM ten {mode} failed");
    Ok(result.stdout)
}

pub(super) fn verify_packet(
    tx: &PrivateNovTransactionV1<'_>,
    fee: &PrivateNovFeePolicyV1,
    crypto: &MldsaRuntime,
) -> Result<()> {
    use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
    let payload = tx
        .proof
        .strip_prefix(b"NVK13A10")
        .context("wrong ten-slot suite")?;
    let (pk, rest) = payload
        .split_at_checked(MLDSA65_PUBLIC_KEY_BYTES)
        .context("short key")?;
    let (sig, proof) = rest
        .split_at_checked(MLDSA65_SIGNATURE_BYTES)
        .context("short signature")?;
    ensure!(proof.len() == 29408, "wrong ten-slot proof size");
    let p = &tx.public;
    let fee_hash = fee.digest(p.chain_id, &p.genesis, &p.effect_contract)?;
    let statement = private_nov_k13::statement(p, &fee_hash, pk)?;
    crypto.verify(pk, &statement, CONTEXT, sig)?;
    let result = bridge(&header(&statement, p, fee)?, "verify", proof)?;
    ensure!(
        result.starts_with(b"verified_us="),
        "no ten-slot verification result"
    );
    Ok(())
}
