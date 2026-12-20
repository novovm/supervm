use super::*;
use novovm_exec::windows_custody::{protect, unprotect, MAX_PROTECTED_BYTES};
use novovm_relay::{
    purpose_keys::{generate_mldsa, load_mldsa, PurposeKeyMaterialV3, PurposeV1},
    windows_owner_files as files,
};
use novovm_wallet::NovNoteViewingKeyV1;
use std::path::Path;
use zeroize::Zeroizing;

const ROLES: [PurposeV1; 3] = [
    PurposeV1::Identity,
    PurposeV1::Transport,
    PurposeV1::AssetManagement,
];
pub(super) const DIR: &str = "NOVOVM_H2_NEW_WINDOWS_WALLET";

pub(super) fn save(
    dir: &Path,
    chain: u64,
    crypto: &MldsaRuntime,
    keys: [&MldsaKeyPair; 3],
    view: &NovNoteViewingKeyV1,
) -> Result<()> {
    files::check_path(dir)?;
    fs::create_dir(dir)?;
    for (purpose, key) in ROLES.into_iter().zip(keys) {
        generate_mldsa(
            &dir.join(format!("{purpose:?}.sealed")),
            purpose,
            chain,
            || PurposeKeyMaterialV3::new(key.public_key.clone(), key.expanded_secret_key.clone()),
            |pk, sk, msg| {
                crypto.sign(pk, sk, msg, purpose.pair_context())?;
                Ok(())
            },
        )?;
    }
    files::create(
        &dir.join("view.sealed"),
        &protect(view.protected_seed().as_ref())?,
    )?;
    ensure!(
        load_view(dir)?.public_key() == view.public_key(),
        "view readback"
    );
    Ok(())
}

fn load_view(dir: &Path) -> Result<NovNoteViewingKeyV1> {
    let raw = unprotect(&files::read_bounded(
        &dir.join("view.sealed"),
        MAX_PROTECTED_BYTES,
    )?)?;
    ensure!(raw.len() == 32, "view length");
    let mut seed = Zeroizing::new([0u8; 32]);
    seed.copy_from_slice(&raw);
    NovNoteViewingKeyV1::restore(seed)
}

// Only the authenticated H2 recovery input and public key fingerprints, never the opening.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Check {
    pub chain: u64,
    pub genesis: [u8; 32],
    pub account: Vec<u8>,
    pub keys: [[u8; 32]; 3],
    pub commitment: [u8; 32],
    pub digest: [u8; 32],
    pub ciphertext: Vec<u8>,
}

impl Check {
    pub(super) fn reopen(&self, dir: &Path) -> Result<()> {
        let bytes = Zeroizing::new(serde_json::to_vec(self)?);
        files::create(&dir.join("reward.sealed"), &protect(&bytes)?)?;
        let name = format!(
            "{}::restore_isolated_h2_wallet",
            module_path!().split_once("::").context("test module")?.1
        );
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name, "--ignored", "--nocapture"])
            .env(DIR, dir)
            .env(
                "NOVOVM_H2_EXPECTED",
                format!("{:x}", Sha256::digest(&bytes)),
            )
            .output()?;
        ensure!(
            child.status.success()
                && String::from_utf8_lossy(&child.stdout)
                    .lines()
                    .any(|s| s == "cold wallet verified 49000000000 atoms"),
            "wallet child verification failed: {}",
            child.status
        );
        println!("Separate Windows process reopened all three purpose keys and recovered 49000000000 atoms from authenticated H2");
        Ok(())
    }
}

#[test]
#[ignore = "requires the isolated Windows H2 wallet and parent-pinned recovery input"]
fn restore_isolated_h2_wallet() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os(DIR).context("wallet")?);
    let bytes = unprotect(&files::read_bounded(
        &dir.join("reward.sealed"),
        MAX_PROTECTED_BYTES,
    )?)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == std::env::var("NOVOVM_H2_EXPECTED")?,
        "wrong H2"
    );
    let check: Check = serde_json::from_slice(&bytes)?;
    let path =
        std::path::PathBuf::from(std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("library")?);
    ensure!(
        format!("{:X}", Sha256::digest(fs::read(&path)?))
            == std::env::var("NOVOVM_AOEM_TEST_SHA256")?,
        "runtime pin"
    );
    let owner = AoemExecFacade::open(&path, AoemExecOpenOptions::default())?;
    let crypto = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    for (purpose, expected) in ROLES.into_iter().zip(check.keys) {
        let key = load_mldsa(
            &dir.join(format!("{purpose:?}.sealed")),
            purpose,
            check.chain,
            |pk, sk, msg| {
                ensure!(Sha256::digest(pk)[..] == expected, "wrong key");
                crypto.sign(pk, sk, msg, purpose.pair_context())?;
                Ok(())
            },
        )?;
        drop(key);
    }
    use novovm_protocol::{native_query::AccountId, private_nov::PrivateNovOutputV1};
    let account = match check.account.len() {
        20 => AccountId::Bytes20(check.account.as_slice().try_into()?),
        32 => AccountId::Bytes32(check.account.as_slice().try_into()?),
        _ => anyhow::bail!("account length"),
    };
    let note = novovm_wallet::recover_private_note(
        check.chain,
        &check.genesis,
        &account,
        &load_view(&dir)?,
        &PrivateNovOutputV1 {
            note_commitment: check.commitment,
            recovery_ciphertext_digest: check.digest,
        },
        &check.ciphertext,
    )?;
    ensure!(
        note.amount == 49 * novovm_protocol::native_economics::NOV_ATOMS_PER_NOV,
        "reward amount"
    );
    println!("cold wallet verified 49000000000 atoms");
    Ok(())
}
