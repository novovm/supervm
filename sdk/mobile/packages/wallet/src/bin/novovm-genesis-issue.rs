//! Offline H0 packaging. Takes public, signed inputs only. Never submits or signs.
use anyhow::{ensure, Result};
use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};
use novovm_node::native_pipeline::{
    business::nov_privacy::note_state::private_allocations::view_authority::GenesisView,
    service::config::uca_genesis::{UcaGenesisManifestV2, UcaInitializationConfigV2},
};
use novovm_protocol::{native_query::AccountId, private_nov::NovViewingKeyClaimV2};
use novovm_wallet::{enrollment_reward::prove_genesis_issuance, SignedNovViewingKey};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn digest(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn read_view(path: &Path) -> Result<GenesisView> {
    let mut b = Vec::new();
    File::open(path)?.take(65537).read_to_end(&mut b)?;
    ensure!(b.len() <= 65536, "oversized signed view");
    Ok(serde_json::from_slice(&b)?)
}
fn main() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [manifest, domain, approvals, founder, treasury, library, pin, out] = args.as_slice()
    else {
        anyhow::bail!("usage: novovm-genesis-issue MANIFEST DOMAIN_HEX APPROVALS FOUNDER_VIEW TREASURY_VIEW AOEM_DLL SHA256 OUTPUT")
    };
    ensure!(!out.try_exists()?, "output already exists");
    let manifest = UcaGenesisManifestV2::read_file(manifest)?;
    let expected = manifest.signing_domain_for_version(4)?;
    let hex: String = expected.iter().map(|b| format!("{b:02x}")).collect();
    ensure!(
        domain.to_str() == Some(hex.as_str()),
        "unexpected V4 domain"
    );
    let approvals = UcaInitializationConfigV2::read_approvals_file(approvals)?;
    let views = [read_view(founder)?, read_view(treasury)?];
    let claims = views.each_ref().map(|v| NovViewingKeyClaimV2 {
        chain_id: manifest.genesis.chain_id,
        genesis: expected,
        account: AccountId::Bytes32(v.account),
        authorization_epoch: 1,
        viewing_public_key: v.viewing_public,
        nullifier_key_commitment: v.nullifier_commitment,
    });
    let library = library.canonicalize()?;
    let check = || -> Result<()> {
        ensure!(
            digest(&library)?.eq_ignore_ascii_case(&pin.to_string_lossy()),
            "AOEM SHA256 mismatch"
        );
        Ok(())
    };
    check()?;
    let owner = AoemExecFacade::open(&library, AoemExecOpenOptions::default())?;
    check()?;
    let issue = prove_genesis_issuance(
        &owner,
        &manifest,
        expected,
        &approvals,
        std::array::from_fn(|i| SignedNovViewingKey {
            claim: &claims[i],
            controller_public_key: &views[i].controller,
            signature: &views[i].signature,
        }),
    )?;
    let bytes = serde_json::to_vec(&issue)?;
    let mut file = File::create_new(out)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    ensure!(std::fs::read(out)? == bytes, "H0 package readback mismatch");
    println!("H0 issuance SHA256 {:x}", Sha256::digest(&bytes));
    Ok(())
}
