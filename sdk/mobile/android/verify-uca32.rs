use anyhow::{ensure, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet};
use novovm_protocol::{
    private_nov::{PrivateNovFeePolicyV1, PrivateNovTransactionV1},
    private_nov_k13::{public_bytes, statement, Authorization},
};
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, time::Instant};
// A separate executable explicitly selects the research VK. No selection by
// transaction contents. The V2 envelope carries the same fixed-width fields,
// but the one-time key signs under the six-slot suite's distinct context.
#[cfg(not(feature = "six-research-verifier"))]
use novovm_protocol::private_nov_k13::SPEND_CONTEXT;
#[cfg(not(feature = "six-research-verifier"))]
use zkvm_executor::native_uca::public_policy_qualification::K13WalletProofVerifier;
#[cfg(feature = "six-research-verifier")]
use zkvm_executor::native_uca::public_policy_qualification::{
    SixResearchVerifier as K13WalletProofVerifier, SIX_SUITE as SPEND_CONTEXT,
};

// Independent six-slot builds must link the native state reader. Never derive
// trust anchors from the wallet evidence directory or its environment hints.
#[cfg(feature = "six-research-verifier")]
mod certified {
    use super::*;
    use novovm_node::native_pipeline::{
        business::direct_nov_fee::DirectNovFeePolicy,
        consensus::business_activation::BusinessActivationConfig,
        service::network::InstalledNovRecipientState,
    };

    pub struct LocalState {
        reader: InstalledNovRecipientState,
        policy: DirectNovFeePolicy,
        approval: BusinessActivationConfig,
    }

    fn local_path(key: &str) -> Result<std::path::PathBuf> {
        let path = env::var_os(key).ok_or_else(|| anyhow::anyhow!("missing {key}"))?;
        let path = std::path::PathBuf::from(path);
        ensure!(path.is_absolute(), "expected absolute local path for {key}");
        Ok(path)
    }

    impl LocalState {
        pub fn open() -> Result<Self> {
            let profile = local_path("NOV_LOCAL_K13_PROFILE")?;
            let digest = env::var("NOV_LOCAL_K13_PROFILE_SHA256")?;
            let state = local_path("NOV_LOCAL_K13_STATE_DIR")?;
            let policy: DirectNovFeePolicy = serde_json::from_slice(
                &fs::read(local_path("NOV_LOCAL_K13_DIRECT_FEE")?)?,
            )?;
            policy.validate()?;
            let approval = serde_json::from_slice(
                &fs::read(local_path("NOV_LOCAL_K13_ACTIVATION")?)?,
            )?;
            let reader = InstalledNovRecipientState::open(&profile, &digest, &state)?;
            Ok(Self { reader, policy, approval })
        }

        pub fn pins(&mut self) -> Result<([u8; 32], Vec<u8>)> {
            let pins = self.reader.read_six_research_verifier_pins(
                &self.policy, &self.approval,
            )?;
            Ok((pins.parent_sha256, pins.policy_bytes))
        }
    }
}

fn main() -> Result<()> {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(verify)?
        .join()
        .map_err(|_| anyhow::anyhow!("independent verifier panicked"))?
}
fn verify() -> Result<()> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let [lib, params, dir] = args.as_slice() else {
        anyhow::bail!("expected pinned library, parameters and evidence directory");
    };
    let digest = "cfbe718b4993f864612bff75318bd59cbd1511df6948cda955933663154597d1";
    let mut pin = [0u8; 32];
    for (i, byte) in pin.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digest[i * 2..i * 2 + 2], 16)?;
    }
    let crypto = AoemCrypto::open(Path::new(lib), pin)?;
    let signer = crypto.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let start = Instant::now();
    let params = fs::read(params)?;
    ensure!(
        format!("{:x}", Sha256::digest(&params))
            == "76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876",
        "wrong k13 parameters"
    );
    let verifier = K13WalletProofVerifier::prepare(&params)?;
    println!(
        "verifier_prepare_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    ensure!(
        novovm_protocol::private_nov_k13::UCA32
            && zkvm_executor::native_uca::public_policy_qualification::K13_WALLET_SUITE_ID
                == b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-V2",
        "incorrect verifier build"
    );
    #[cfg(feature = "six-research-verifier")]
    {
        ensure!(
            SPEND_CONTEXT == b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-SIX-V1",
            "wrong six-slot verifier"
        );
        println!("six_research_only=true");
    }
    // Exactly one chain per executable. Never select the domain from a packet.
    let (chain, genesis) = match option_env!("NOV_K13_VERIFY_DOMAIN") {
        None | Some("original") => (
            91129655606029u64,
            "f8396bae7c0150eef98ab2f1532057b706a5576b89c149c12561ef5d6b847ec6",
        ),
        Some("v14-lab-781") => (
            781u64,
            "a2077733e289050229a72ca174724af7a729bb86ba5dc0b3f77161eb6bb55091",
        ),
        _ => anyhow::bail!("unknown build domain"),
    };
    println!("pinned_chain={chain} pinned_genesis={genesis}");
    if dir == "--prepare-only" {
        println!("uca32_k13_vk_ready=true payment_verified=false");
        return Ok(());
    }
    #[cfg(feature = "six-research-verifier")]
    let mut local = certified::LocalState::open()?;
    #[cfg(feature = "six-research-verifier")]
    let (expected_parent, policy_bytes) = local.pins()?;
    let dir = Path::new(dir);
    let start = Instant::now();
    let bytes = fs::read(dir.join("halo2-k13.nvnpay"))?;
    let tx = PrivateNovTransactionV1::decode(&bytes, 1048576)?;
    let auth = Authorization::decode(tx.proof)?;
    // Only a locally pinned digest, never a policy sent by the wallet.
    #[cfg(not(feature = "six-research-verifier"))]
    let policy_bytes = {
        let pin = env::var("NOV_LOCAL_K13_POLICY_SHA256")?;
        let policy_bytes = fs::read(
            env::var_os("NOV_LOCAL_K13_POLICY")
                .ok_or_else(|| anyhow::anyhow!("missing local fee policy"))?,
        )?;
        ensure!(
            format!("{:x}", Sha256::digest(&policy_bytes)) == pin,
            "policy pin mismatch"
        );
        policy_bytes
    };
    let (vault, rate_bps, round_up, minimum, maximum) = postcard::from_bytes(&policy_bytes)?;
    let fee = PrivateNovFeePolicyV1 {
        vault,
        rate_bps,
        round_up,
        minimum,
        maximum,
    };
    let mut policy = [0; 67];
    policy[..32].copy_from_slice(&fee.vault);
    policy[32..34].copy_from_slice(&fee.rate_bps.to_be_bytes());
    policy[34] = u8::from(fee.round_up);
    policy[35..51].copy_from_slice(&fee.minimum.to_be_bytes());
    policy[51..67].copy_from_slice(&fee.maximum.to_be_bytes());

    let fee_bytes = policy_bytes;
    ensure!(
        postcard::to_allocvec(&(vault, rate_bps, round_up, minimum, maximum))? == fee_bytes,
        "unexpected local policy"
    );
    ensure!(
        tx.encode(1048576)? == bytes
            && tx.public.outputs.len() == 3
            && tx.recovery_ciphertexts.len() == 3
            && tx.public.nullifiers.len() == 1,
        "shape"
    );
    let p = &tx.public;
    ensure!(
        p.chain_id == chain
            && p.anchor_height > 0
            && p.genesis
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                == genesis,
        "chain"
    );
    #[cfg(not(feature = "six-research-verifier"))]
    let expected = env::var("NOV_LOCAL_K13_PARENT_SHA256")?;
    #[cfg(feature = "six-research-verifier")]
    let parent_domain = b"NOV/UCA32/PARENT/SIX-RESEARCH/V1";
    #[cfg(not(feature = "six-research-verifier"))]
    let parent_domain = b"NOV/UCA32/PARENT/V2";
    let binding = Sha256::new()
        .chain_update(parent_domain)
        .chain_update(p.chain_id.to_be_bytes())
        .chain_update(p.genesis)
        .chain_update(p.anchor_height.to_be_bytes())
        .chain_update(p.anchor_block_hash)
        .chain_update(p.anchor_state_root)
        .chain_update(p.effect_contract)
        .finalize();
    #[cfg(not(feature = "six-research-verifier"))]
    ensure!(format!("{binding:x}") == expected, "local parent mismatch");
    #[cfg(feature = "six-research-verifier")]
    ensure!(binding[..] == expected_parent, "certified six-slot parent mismatch");
    let fee_hash = fee.digest(p.chain_id, &p.genesis, &p.effect_contract)?;
    let msg = statement(p, &fee_hash, auth.public_key)?;
    signer.verify(auth.public_key, &msg, SPEND_CONTEXT, auth.signature)?;
    let pubdata = public_bytes(p)?;
    let verify_start = Instant::now();
    #[cfg(feature = "six-research-verifier")]
    verifier.verify_tagged(SPEND_CONTEXT, &msg, &pubdata, &policy, auth.proof)?;
    #[cfg(not(feature = "six-research-verifier"))]
    verifier.verify(&msg, &pubdata, &policy, auth.proof)?;
    let proof_ms = verify_start.elapsed().as_secs_f64() * 1000.;
    let packet_ms = start.elapsed().as_secs_f64() * 1000.;
    #[cfg(feature = "six-research-verifier")]
    {
        let (parent, policy_now) = local.pins()?;
        ensure!(
            parent == expected_parent && policy_now == fee_bytes,
            "certified state changed during independent verification"
        );
    }
    println!("verify_proof_ms={proof_ms:.3} read_decode_signature_proof_ms={packet_ms:.3}");
    println!(
        "tx_sha256={:x} policy_sha256={:x}",
        Sha256::digest(&bytes),
        Sha256::digest(&fee_bytes)
    );
    println!("signature=ML-DSA-65:valid halo2_k13=valid outputs=3 recovery_blobs=3 tx_bytes={} proof_bytes={}",bytes.len(),auth.proof.len());
    let mut sig = *auth.signature;
    sig[0] ^= 1;
    ensure!(signer
        .verify(auth.public_key, &msg, SPEND_CONTEXT, &sig)
        .is_err());
    let mut wrong = tx.proof.to_vec();
    wrong[0] ^= 1;
    ensure!(Authorization::decode(&wrong).is_err());
    let mut bad = *auth.proof;
    bad[bad.len() - 1] ^= 1;
    ensure!(verifier.verify(&msg, &pubdata, &policy, &bad).is_err());
    let mut other = p.clone();
    other.outputs.swap(0, 1);
    let alt = statement(&other, &fee_hash, auth.public_key)?;
    ensure!(signer
        .verify(auth.public_key, &alt, SPEND_CONTEXT, auth.signature)
        .is_err());
    ensure!(verifier
        .verify(&alt, &public_bytes(&other)?, &policy, auth.proof)
        .is_err());
    let mut other_parent = p.clone();
    other_parent.anchor_state_root[0] ^= 1;
    let changed_statement = statement(&other_parent, &fee_hash, auth.public_key)?;
    ensure!(signer
        .verify(
            auth.public_key,
            &changed_statement,
            SPEND_CONTEXT,
            auth.signature
        )
        .is_err());
    ensure!(verifier
        .verify(
            &changed_statement,
            &public_bytes(&other_parent)?,
            &policy,
            auth.proof
        )
        .is_err());
    for ct in &tx.recovery_ciphertexts {
        let mut changed = bytes.clone();
        changed[ct.as_ptr() as usize - bytes.as_ptr() as usize] ^= 1;
        ensure!(PrivateNovTransactionV1::decode(&changed, 1048576).is_err());
    }
    println!("rejected=wrong_parent_signature,wrong_parent_proof,bad_signature,wrong_suite,bad_proof,reordered_outputs_signature,reordered_outputs_proof,all_three_modified_recovery_blobs");
    #[cfg(not(feature = "six-research-verifier"))]
    println!("offline_only=true trusted_parent=false asset_admission=false");
    #[cfg(feature = "six-research-verifier")]
    println!("offline_only=true certified_parent_checked=true asset_admission=false");
    Ok(())
}
