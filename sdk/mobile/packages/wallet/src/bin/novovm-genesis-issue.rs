//! Offline H0 packaging. No broadcast. Windows custody can authorize only a bound viewing key.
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
    // Keep the native prover off the small Windows executable entry stack.
    if std::env::args_os().len() == 9 {
        return std::thread::Builder::new()
            .name("h0-issuance".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(run)?
            .join()
            .map_err(|_| anyhow::anyhow!("H0 issuance worker panicked"))?;
    }
    run()
}

fn run() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    const USAGE: &str = concat!(
        "novovm-genesis-issue MANIFEST DOMAIN_HEX APPROVALS FOUNDER_VIEW TREASURY_VIEW AOEM_DLL SHA256 OUTPUT",
        "\nWindows custody: create-view|reopen-view ROLE MANAGEMENT_KEY PRIVATE_VIEW_STORE MANIFEST DOMAIN_HEX APPROVALS AOEM_DLL SHA256 PUBLIC_OUTPUT"
    );
    let (manifest, domain, approvals, library, pin, out) = match args.as_slice() {
        [manifest, domain, approvals, _, _, library, pin, out] => {
            (manifest, domain, approvals, library, pin, out)
        }
        #[cfg(all(windows, feature = "genesis-custody"))]
        [verb, _, _, _, manifest, domain, approvals, library, pin, out]
            if matches!(verb.to_str(), Some("create-view" | "reopen-view")) =>
        {
            (manifest, domain, approvals, library, pin, out)
        }
        _ => anyhow::bail!("{USAGE}"),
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
    #[cfg(all(windows, feature = "genesis-custody"))]
    if let [verb, role, key, store, _, _, _, _, _, _] = args.as_slice() {
        let create = verb == Path::new("create-view");
        use novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65;
        use novovm_relay::purpose_keys::{read_mldsa_material, PurposeV1};
        use novovm_wallet::{enrollment_reward::genesis_view_windows, NOV_VIEWING_KEY_CONTEXT_V2};
        manifest.verify_allocation_approvals(4, &owner, expected, &approvals)?;
        let [first] = manifest.accounts.as_slice() else {
            anyhow::bail!("expected one founder")
        };
        let (account, controller) = match role.to_str() {
            Some("founder") => (
                AccountId::Bytes32(first.asset_account.as_slice().try_into()?),
                &first.management_public_key,
            ),
            Some("treasury") => (
                manifest
                    .genesis
                    .economic_treasury_account()?
                    .ok_or_else(|| anyhow::anyhow!("missing treasury"))?,
                &manifest.treasury_controller,
            ),
            _ => anyhow::bail!("expected founder or treasury"),
        };
        let chain_id = manifest.genesis.chain_id;
        let key = read_mldsa_material(key, PurposeV1::AssetManagement, chain_id)?;
        ensure!(key.public_key == *controller, "wrong role controller");
        let id = account.as_bytes().try_into()?;
        let view = genesis_view_windows(store, expected, id, create)?;
        let claim = NovViewingKeyClaimV2 {
            chain_id,
            genesis: expected,
            authorization_epoch: 1,
            viewing_public_key: view.public_key(),
            nullifier_key_commitment: view
                .nullifier_key_commitment(chain_id, &expected, &account)?,
            account,
        };
        let msg = claim.signing_bytes()?;
        let signature = owner.mldsa_signer_v1(MlDsa65)?.sign(
            controller,
            &key.expanded_secret_key,
            &msg,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?;
        drop(key);
        owner.mldsa_runtime_v1(MlDsa65)?.verify(
            controller,
            &msg,
            NOV_VIEWING_KEY_CONTEXT_V2,
            &signature,
        )?;
        check()?;
        let public = GenesisView {
            account: id,
            controller: controller.clone(),
            viewing_public: claim.viewing_public_key,
            nullifier_commitment: claim.nullifier_key_commitment,
            signature: signature.to_vec(),
        };
        return publish(out, &serde_json::to_vec(&public)?);
    }
    let [_, _, _, founder, treasury, _, _, _] = args.as_slice() else {
        anyhow::bail!("expected two signed views")
    };
    let views = [read_view(founder)?, read_view(treasury)?];
    let claims = views.each_ref().map(|v| NovViewingKeyClaimV2 {
        chain_id: manifest.genesis.chain_id,
        genesis: expected,
        account: AccountId::Bytes32(v.account),
        authorization_epoch: 1,
        viewing_public_key: v.viewing_public,
        nullifier_key_commitment: v.nullifier_commitment,
    });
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
    publish(out, &serde_json::to_vec(&issue)?)
}
fn publish(out: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(out)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    ensure!(std::fs::read(out)? == bytes, "H0 package readback mismatch");
    println!("H0 public artifact SHA256 {:x}", Sha256::digest(bytes));
    Ok(())
}
