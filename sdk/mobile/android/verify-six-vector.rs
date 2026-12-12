//! Windows offline test only. No profile, client, database, RPC or admission.
//! Never consume a witness. The first 547 public bytes are detached by the
//! vector generator. The verifier pins the offline chain and fee schedule.
use anyhow::{ensure, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet};
use novovm_protocol::{
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovOutputV1, PrivateNovPublicInputsV1,
        PrivateNovTransactionV1,
    },
    private_nov_k13::{self as k, Authorization},
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES as PK, MLDSA65_SIGNATURE_BYTES as SIG},
};
use sha2::{Digest, Sha256};
use std::{env, fs, io::Write, path::Path, time::Instant};
use zkvm_executor::native_uca::public_policy_qualification::{SixResearchVerifier, SIX_SUITE};

fn main() -> Result<()> {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(check)?
        .join()
        .map_err(|_| anyhow::anyhow!("vector verifier failed"))?
}
fn check() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [mode, dll, params, dir] = args.as_slice() else {
        anyhow::bail!("expected assemble|read|assemble-respend|read-respend DLL PARAMS VECTOR_DIR")
    };
    ensure!(k::SIX_RESEARCH && SIX_SUITE == k::SPEND_CONTEXT);
    let dir = Path::new(dir);
    let header = fs::read(dir.join("header.bin"))?;
    let (read, height, anchor) = match mode.to_str() {
        Some("read" | "assemble") => (
            mode == "read",
            4,
            b"NOV offline wallet qualification pre-grant".as_slice(),
        ),
        Some("read-respend" | "assemble-respend") => {
            (mode == "read-respend", 5, b"offline next parent".as_slice())
        }
        _ => anyhow::bail!("unknown offline operation"),
    };
    ensure!(header.len() == 547 && header.starts_with(b"AONK1306"));
    let bytes = &header[112..480];
    let policy: &[u8; 67] = header[480..].try_into()?;
    let genesis: [u8; 32] = Sha256::digest(b"OFFLINE ONLY / UCA32 SIX / NO LEDGER").into();
    let public = PrivateNovPublicInputsV1 {
        chain_id: 0x5553413332544553,
        genesis,
        anchor_height: height,
        anchor_block_hash: Sha256::digest(anchor).into(),
        anchor_state_root: bytes[80..112].try_into()?,
        effect_contract: Sha256::digest(b"NOV offline wallet qualification fee profile").into(),
        nullifiers: vec![bytes[144..176].try_into()?],
        outputs: bytes[176..]
            .chunks_exact(64)
            .map(|x| PrivateNovOutputV1 {
                note_commitment: x[..32].try_into().unwrap(),
                recovery_ciphertext_digest: x[32..].try_into().unwrap(),
            })
            .collect(),
    };
    ensure!(k::public_bytes(&public)? == bytes);
    let fee = PrivateNovFeePolicyV1 {
        vault: policy[..32].try_into()?,
        rate_bps: 200,
        round_up: false,
        minimum: 0,
        maximum: 1000,
    };
    ensure!(
        policy[32..34] == 200u16.to_be_bytes()
            && policy[34] == 0
            && policy[35..51] == [0; 16]
            && policy[51..] == 1000u128.to_be_bytes()
    );
    let path = dir.join("offline-only.nvnpay");
    let packet = if read {
        ensure!(fs::metadata(&path)?.len() <= 1048576);
        fs::read(&path)?
    } else {
        let side = fs::read(dir.join("public.bin"))?;
        let proof = fs::read(dir.join("six.proof"))?;
        ensure!(side.len() == PK + SIG + 3 * 137);
        let auth = Authorization {
            public_key: side[..PK].try_into()?,
            signature: side[PK..PK + SIG].try_into()?,
            proof: proof.as_slice().try_into()?,
        }
        .encode();
        PrivateNovTransactionV1 {
            public,
            proof: &auth,
            recovery_ciphertexts: side[PK + SIG..].chunks_exact(137).collect(),
        }
        .encode(1048576)?
    };
    let mut pin = [0; 32];
    let hex = "cfbe718b4993f864612bff75318bd59cbd1511df6948cda955933663154597d1";
    for (i, b) in pin.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    let crypto = AoemCrypto::open(Path::new(dll), pin)?;
    let signer = crypto.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let params = fs::read(params)?;
    ensure!(
        format!("{:x}", Sha256::digest(&params))
            == "76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876"
    );
    let vk = SixResearchVerifier::prepare(&params)?;
    let start = Instant::now();
    let tx = PrivateNovTransactionV1::decode(&packet, 1048576)?;
    let p = &tx.public;
    let a = Authorization::decode(tx.proof)?;
    let data = k::public_bytes(p)?;
    let msg = k::statement(
        p,
        &fee.digest(p.chain_id, &p.genesis, &p.effect_contract)?,
        a.public_key,
    )?;
    ensure!(msg == header[16..112] && data == bytes);
    signer.verify(a.public_key, &msg, SIX_SUITE, a.signature)?;
    let t = Instant::now();
    vk.verify_tagged(SIX_SUITE, &msg, &data, policy, a.proof)?;
    let proof_ms = t.elapsed().as_secs_f64() * 1000.;
    let total = start.elapsed().as_secs_f64() * 1000.;
    let mut wrong = data;
    wrong[80] ^= 1;
    ensure!(vk
        .verify_tagged(SIX_SUITE, &msg, &wrong, policy, a.proof)
        .is_err());
    let mut bad = *a.proof;
    bad[0] ^= 1;
    ensure!(vk
        .verify_tagged(SIX_SUITE, &msg, &data, policy, &bad)
        .is_err());
    ensure!(vk
        .verify_tagged(b"wrong-suite", &msg, &data, policy, a.proof)
        .is_err());
    let mut altered = msg;
    altered[0] ^= 1;
    ensure!(signer
        .verify(a.public_key, &altered, SIX_SUITE, a.signature)
        .is_err());
    ensure!(vk
        .verify_tagged(SIX_SUITE, &altered, &data, policy, a.proof)
        .is_err());
    for body in &tx.recovery_ciphertexts {
        let mut tampered = packet.clone();
        let i = tampered
            .windows(body.len())
            .position(|x| x == *body)
            .unwrap();
        tampered[i] ^= 1;
        ensure!(PrivateNovTransactionV1::decode(&tampered, 1048576).is_err());
    }
    if !read {
        fs::File::create_new(path)?.write_all(&packet)?;
    }
    println!("offline_only=true authenticated_ledger=false asset_admission=false outputs=3 proof_bytes={} packet_bytes={} verify_ms={proof_ms:.3} decode_signature_verify_ms={total:.3} rejected=8 sha256={:x}",a.proof.len(),packet.len(),Sha256::digest(&packet));
    Ok(())
}
