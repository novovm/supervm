use anyhow::{bail, ensure, Result};
use bincode::Options;
use novovm_protocol::private_nov::PrivateNovTransactionV1;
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
        [mode, trusted_program, trusted_anchor, frame] if mode == "verify" => {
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
            let receipt: Receipt = bincode::DefaultOptions::new()
                .with_fixint_encoding()
                .with_limit(tx.proof.len() as u64)
                .reject_trailing_bytes()
                .deserialize(tx.proof)?;
            ensure!(
                matches!(receipt.inner, InnerReceipt::Succinct(_)),
                "unexpected proof suite"
            );
            let expected = [p.digest()?.as_slice(), &anchor[domain.len()..]].concat();
            ensure!(
                receipt.journal.bytes == expected,
                "payment or fee digest mismatch"
            );
            receipt
                .verify_with_context(&VerifierContext::default().with_dev_mode(false), image_id)?;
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
