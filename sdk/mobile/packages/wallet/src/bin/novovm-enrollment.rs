//! Windows desktop wallet worker. Stdin contains only public review data.
#[cfg(not(windows))]
fn main() {
    std::process::exit(1)
}

#[cfg(windows)]
fn main() {
    let result = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(run)
        .ok()
        .and_then(|worker| worker.join().ok());
    match result {
        Some(Ok(reply)) => println!("{reply}"),
        Some(Err(error)) => {
            // Never send file paths, raw packets or credentials to the desktop.
            for cause in error.chain() {
                let detail = cause.to_string().to_ascii_lowercase();
                let class = [
                    "timeout",
                    "timed out",
                    "unavailable",
                    "checkpoint",
                    "route",
                    "profile",
                    "validator",
                    "envelope",
                    "proof",
                    "signature",
                    "digest",
                    "transport",
                    "mismatch",
                    "invalid",
                    "registry",
                    "registration",
                    "discovery",
                    "missing",
                    "expired",
                    "limit",
                    "status",
                    "not found",
                    "permission",
                    "busy",
                    "closed",
                    "rejected",
                    "frame",
                    "connection",
                ]
                .into_iter()
                .find(|label| detail.contains(label))
                .unwrap_or("unknown");
                eprintln!("enrollment: {class}");
            }
            std::process::exit(1)
        }
        None => std::process::exit(1),
    }
}

#[cfg(windows)]
fn run() -> anyhow::Result<serde_json::Value> {
    use anyhow::{ensure, Context};
    use novovm_node::native_pipeline::{
        business::nov_privacy::note_state::private_allocations::view_authority::GenesisView,
        service::network::InstalledUcaAuthority,
    };
    use novovm_protocol::{native_economics::SignedEconomicEnrollmentV1, native_query::AccountId};
    use novovm_wallet::{
        enrollment_reward::installed::*, NovViewingKeyClaimV2, SignedNovViewingKey,
    };
    use serde_json::json;
    use std::{fs::OpenOptions, io::Read, path::PathBuf};

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        action: String,
        profile: PathBuf,
        pin: String,
        directory: PathBuf,
        public: Vec<u8>,
        height: u64,
        treasury: GenesisView,
        signature: Option<Vec<u8>>,
        digest: Option<[u8; 32]>,
    }
    let mut bytes = Vec::new();
    std::io::stdin().take(131073).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 131072, "oversized input");
    let input: Input = serde_json::from_slice(&bytes)?;
    let dir = &input.directory;
    ensure!(
        dir.is_absolute() && dir.is_dir() && input.public.len() == 1952,
        "invalid enrollment scope"
    );
    use std::os::windows::fs::MetadataExt;
    for path in dir.ancestors() {
        ensure!(
            path.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "invalid directory"
        );
    }
    let lock = dir.join("enrollment.worker");
    if lock.try_exists()? {
        ensure!(
            lock.symlink_metadata()?.is_file()
                && lock.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "invalid worker lock"
        );
    }
    let guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)?;
    guard.try_lock()?;
    let device = dir.join("enrollment.device");
    let receiving = dir.join("enrollment.receiving");
    let retained = dir.join("enrollment.review").try_exists()?;
    let sent = dir.join("enrollment.delivery").try_exists()?;
    let sealed = dir.join("enrollment.sealed").try_exists()?;
    ensure!(retained || (!sent && !sealed), "restore original review");
    let vault = input.treasury;
    if input.action == "keys" {
        ensure!(
            !retained && input.signature.is_none() && input.digest.is_none(),
            "request retained"
        );
        let authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
        let (device, receiving) = authority.enrollment_public_keys(&device, &receiving, true)?;
        return Ok(json!({"device":device,"receiving":receiving,"treasury":vault.account}));
    }
    let raw = if !retained {
        ensure!(
            input.action == "prove" && input.digest.is_none(),
            "missing reviewed packet"
        );
        let authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
        let completed = authority.complete_isolated_enrollment(
            &input.public,
            input
                .signature
                .as_deref()
                .context("missing isolated approval")?,
            &device,
            &receiving,
            vault.account,
            input.height,
        )?;
        retain_reviewed(dir, Some(&completed.signed.context("unsigned enrollment")?))?
    } else {
        retain_reviewed(dir, None)?
    };
    let signed = SignedEconomicEnrollmentV1::decode(&raw)?;
    let (first, binding) = signed.check_shape()?;
    ensure!(
        first.root_public_key == input.public
            && first.intent.registration.valid_from_height == input.height
            && signed.treasury_account == AccountId::Bytes32(vault.account),
        "different review"
    );
    let view = enrollment_view(dir, input.action == "prove")?;
    let owner = InstalledEnrollment {
        profile: &input.profile,
        profile_sha256: &input.pin,
        directory: dir,
        reviewed_request: &raw,
        view: &view,
    };
    match input.action.as_str() {
        "verify-retained" => {
            ensure!(sealed && retained && input.digest.is_none(), "missing original packet");
            let (digest, delivery) = owner.verify_retained()?;
            Ok(json!({"digest":digest,"delivery":delivery}))
        }
        "prove" => {
            let claim = NovViewingKeyClaimV2 {
                chain_id: binding.chain_id,
                genesis: binding.genesis,
                account: signed.treasury_account,
                authorization_epoch: 1,
                viewing_public_key: vault.viewing_public,
                nullifier_key_commitment: vault.nullifier_commitment,
            };
            let digest = owner.prepare_reviewed(
                &device,
                &receiving,
                SignedNovViewingKey {
                    claim: &claim,
                    controller_public_key: &vault.controller,
                    signature: &vault.signature,
                },
            )?;
            Ok(json!({"digest":digest,"delivery":sent}))
        }
        "certify" => {
            use sha2::{Digest, Sha256};
            let packet = novovm_wallet::enrollment_reward::reopen_windows_enrollment(
                &dir.join("enrollment.sealed"),
                &raw,
                &view,
            )?;
            ensure!(
                Some(<[u8; 32]>::from(Sha256::digest(&*packet))) == input.digest,
                "packet changed"
            );
            let authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
            let Some([identity, receiving]) = authority.prove_economic_enrollment(&packet)? else {
                return Ok(json!({"pending":true}));
            };
            let verified = authority.verify_first_enrollment(&packet, &identity)?;
            let wallet = authority.verify_paid_receiving(&packet, &receiving)?;
            ensure!(
                verified.number == wallet.owner_number
                    && verified.enrollment_id == wallet.enrollment_id
                    && verified.origin == wallet.position.transaction()
                    && verified.block_hash == wallet.block_hash
                    && verified.state_root == wallet.state_root
                    && wallet.asset_public_key == signed.receiving_public_key
                    && verified.device_scope.identity == first.intent.registration.identity,
                "enrollment proofs disagree"
            );
            authority.verify_node_enrollment(
                &verified.number,
                &first.device_public_key,
                &wallet.receiving_number,
            )?;
            Ok(
                json!({"number":verified.number,"height":verified.origin.height,
                "identity":verified.device_scope.identity,"block":verified.block_hash,"state":verified.state_root,
                "chain":binding.chain_id,"genesis":binding.genesis}),
            )
        }
        "resume-rejected" => owner.resume_rejected(input.digest.context("missing packet digest")?),
        "check" | "submit" => owner.check_or_submit(
            input.digest.context("missing packet digest")?,
            input.action == "submit",
        ),
        _ => anyhow::bail!("unsupported action"),
    }
}
