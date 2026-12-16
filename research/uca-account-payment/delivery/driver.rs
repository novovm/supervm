#![allow(dead_code, unused_imports)]
mod hpke_chacha;
mod hpke_kdf;
mod hpke_poly1305;
mod hpke_recovery;
mod hpke_x25519;
mod mldsa65_signature;
mod private_value;
mod sha256;
use hpke_recovery::RecoveryIpa;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use zeroize::Zeroizing;
fn main() {
    let result = std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(run)
        .unwrap()
        .join();
    if !matches!(result, Ok(Ok(()))) {
        std::process::exit(1)
    }
}
fn run() -> Result<(), ()> {
    let mode = std::env::args().nth(1).ok_or(())?;
    let width = match mode.as_str() {
        "prove" => 449,
        "verify" | "verify-stream" => 49264,
        _ => return Err(()),
    };
    let mut buf = Zeroizing::new(vec![0; 3 * width]);
    let mut stdin = std::io::stdin().lock();
    stdin.read_exact(&mut buf).map_err(|_| ())?;
    if mode != "verify-stream" && stdin.read(&mut [0]).map_err(|_| ())? != 0 {
        return Err(());
    }
    let start = std::time::Instant::now();
    let ipa = RecoveryIpa::new().map_err(|_| ())?;
    eprintln!("delivery setup_us={}", start.elapsed().as_micros());
    if mode == "verify-stream" {
        loop {
            verify_frame(&ipa, &buf)?;
            let mut out = std::io::stdout().lock();
            out.write_all(b"verified\n").map_err(|_| ())?;
            out.flush().map_err(|_| ())?;
            drop(out);
            if stdin.read(&mut buf[..1]).map_err(|_| ())? == 0 {
                return Ok(());
            }
            stdin.read_exact(&mut buf[1..]).map_err(|_| ())?;
        }
    }
    if mode == "verify" {
        verify_frame(&ipa, &buf)?;
        return std::io::stdout().write_all(b"verified\n").map_err(|_| ());
    }
    let mut output = Vec::new();
    let mut scope = None;
    let mut ids = std::collections::BTreeSet::new();
    for input in buf.chunks_exact(width) {
        let start = std::time::Instant::now();
        let mut encoded = [0; 144];
        let secret: &[u8; 241] = input[208..].try_into().unwrap();
        let epoch = u64::try_from(u128::from_be_bytes(input[48..64].try_into().unwrap()))
            .map_err(|_| ())?;
        if epoch == 0 || input[64..80] != secret[33..49] {
            return Err(());
        }
        encoded[..48].copy_from_slice(&input[..48]);
        encoded[48..80].copy_from_slice(
            &Sha256::new()
                .chain_update(b"NOV/payment-view/v1\0")
                .chain_update(&input[112..144])
                .chain_update(&secret[49..81])
                .finalize(),
        );
        encoded[80..].copy_from_slice(&input[144..208]);
        let proof = ipa.prove(&words(&encoded), epoch, secret).map_err(|_| ())?;
        output.extend(encoded);
        output.extend(proof);
        if scope
            .replace(&input[..48])
            .is_some_and(|prev| prev != &input[..48])
            || !ids.insert(encoded[80..112].to_vec())
        {
            return Err(());
        }
        eprintln!("delivery {mode}_us={}", start.elapsed().as_micros());
    }
    std::io::stdout().write_all(&output).map_err(|_| ())
}
// Each public frame is independently checked. A failure closes the stream,
// so subsequent replies cannot be attributed to the wrong payment.
fn verify_frame(ipa: &RecoveryIpa, frame: &[u8]) -> Result<(), ()> {
    let mut ids = std::collections::BTreeSet::new();
    for input in frame.chunks_exact(49264) {
        let start = std::time::Instant::now();
        let encoded = input[..144].try_into().unwrap();
        if input[..48] != frame[..48]
            || !ids.insert(&input[80..112])
            || !ipa.verify(&words(encoded), &input[144..])
        {
            return Err(());
        }
        eprintln!("delivery verify_us={}", start.elapsed().as_micros());
    }
    Ok(())
}
fn words(data: &[u8; 144]) -> [u128; 9] {
    std::array::from_fn(|i| u128::from_be_bytes(data[i * 16..i * 16 + 16].try_into().unwrap()))
}
