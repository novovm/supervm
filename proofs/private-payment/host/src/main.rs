use anyhow::{bail, ensure, Result};
use bincode::Options;
use nov_private_statement::delegated::{
    receipt_journal, signature_digest, statement, verify_payment_signature, Authorization,
    SignaturePlacement,
};
use novovm_protocol::private_nov::PrivateNovTransactionV1;
use novovm_protocol::uca_spend::spend_key_ref_v1;
use risc0_zkvm::{InnerReceipt, Receipt, VerifierContext};
use std::{env, fs, io::Read, time::Instant};

// The current native packet budget is one MiB per transaction.
const NATIVE_FRAME_BYTES: usize = 1024 * 1024;

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [mode, user, output] if mode == "pack" => {
            let user = fs::read(user)?;
            let program =
                risc0_binfmt::ProgramBinary::new(&user, risc0_zkos_v1compat::V1COMPAT_ELF);
            println!("guest_image_id={}", program.compute_image_id()?);
            fs::write(output, program.encode())?;
        }
        [mode, trusted_program, trusted_anchor, frame]
            if mode == "verify" || mode == "verify-inside" || mode == "verify-outside" =>
        {
            // Both paths come from the verifier's installation or authenticated state.
            let start = Instant::now();
            let image_id = risc0_binfmt::compute_image_id(&fs::read(trusted_program)?)?;
            let anchor = fs::read(trusted_anchor)?;
            let mut raw = Vec::new();
            fs::File::open(frame)?
                .take(NATIVE_FRAME_BYTES as u64 + 1)
                .read_to_end(&mut raw)?;
            let timer = Instant::now();
            let tx = PrivateNovTransactionV1::decode(&raw, NATIVE_FRAME_BYTES)?;
            let p = &tx.public;
            let domain = [
                p.chain_id.to_be_bytes().as_slice(),
                &p.genesis,
                &p.anchor_height.to_be_bytes(),
                &p.anchor_block_hash,
                &p.anchor_state_root,
                &p.effect_contract,
            ]
            .concat();
            ensure!(
                anchor.len() == domain.len() + 32 && anchor.starts_with(&domain),
                "parent mismatch"
            );
            let mut digests = [0; 64];
            digests[..32].copy_from_slice(&p.digest()?);
            digests[32..].copy_from_slice(&anchor[domain.len()..]);
            let (expected, proof) = if mode == "verify" {
                (digests.to_vec(), tx.proof)
            } else {
                let auth = Authorization::decode(tx.proof).map_err(anyhow::Error::msg)?;
                let message = statement(&digests, &spend_key_ref_v1(auth.public_key)?);
                let placement = if mode == "verify-outside" {
                    let clock = Instant::now();
                    verify_payment_signature(&message, auth.public_key, auth.signature)
                        .map_err(anyhow::Error::msg)?;
                    println!(
                        "independent_signature_ms={:.3}",
                        clock.elapsed().as_secs_f64() * 1000.0
                    );
                    SignaturePlacement::Outside
                } else {
                    SignaturePlacement::Inside
                };
                (
                    receipt_journal(&message, &signature_digest(auth.signature), placement)
                        .to_vec(),
                    auth.receipt,
                )
            };
            let proof_clock = Instant::now();
            ensure!(
                proof.starts_with(&1u32.to_le_bytes()),
                "expected a succinct receipt"
            );
            let receipt: Receipt = bincode::DefaultOptions::new()
                .with_fixint_encoding()
                .with_limit(proof.len() as u64)
                .reject_trailing_bytes()
                .deserialize(proof)?;
            ensure!(
                matches!(receipt.inner, InnerReceipt::Succinct(_)),
                "unexpected proof suite"
            );
            ensure!(
                receipt.journal.bytes == expected,
                "payment or fee digest mismatch"
            );
            receipt
                .verify_with_context(&VerifierContext::default().with_dev_mode(false), image_id)?;
            println!(
                "proof_verify_ms={:.3}",
                proof_clock.elapsed().as_secs_f64() * 1000.0
            );
            println!(
                "verified=true verify_ms={:.3} including_setup_ms={:.3}",
                timer.elapsed().as_secs_f64() * 1000.0,
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
        _ => bail!(
            "expected pack USER_ELF PROGRAM or verify TRUSTED_PROGRAM TRUSTED_ANCHOR TRANSACTION"
        ),
    }
    Ok(())
}
