//! Import the exact signed output of native-genesis node-enrollment. Never
//! complete a detached signature, create purpose keys, or retry a submission.
use super::Input;
use anyhow::{ensure, Context, Result};
use novovm_node::native_pipeline::service::network::{
    InstalledUcaAuthority, NativeNodeEnrollmentCustody, NativeNodeEnrollmentMode,
};
use novovm_protocol::native_economics::{
    SignedEconomicEnrollmentV1, MAX_ECONOMIC_ENROLLMENT_BYTES,
};
use novovm_wallet::enrollment_reward::installed::retain_reviewed;
#[cfg(target_os = "linux")]
use novovm_wallet::enrollment_reward::open_owner_file;
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::fs::OpenOptions;
use std::{fs::File, io::Read, path::PathBuf};
use zeroize::Zeroizing;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeEnrollment {
    reviewed_request: PathBuf,
    request_sha256: String,
    identity_key_file: PathBuf,
    pub(super) device_key_file: PathBuf,
    pub(super) receiving_key_file: PathBuf,
}

pub(super) fn check_action(input: &Input) -> Result<()> {
    let requires_packet = match input.action.as_str() {
        "prove" | "verify-retained" => false,
        #[cfg(target_os = "linux")]
        "handoff" => true,
        "check" | "submit" | "certify" | "inventory" => true,
        _ => anyhow::bail!("unsupported node enrollment action"),
    };
    ensure!(
        input.signature.is_none()
            && input.activation.is_none()
            && input.digest.is_some() == requires_packet,
        "invalid node enrollment input"
    );
    Ok(())
}

impl NodeEnrollment {
    fn custody(&self) -> NativeNodeEnrollmentCustody<'_> {
        NativeNodeEnrollmentCustody {
            identity: &self.identity_key_file,
            device: &self.device_key_file,
            receiving: &self.receiving_key_file,
        }
    }

    pub(super) fn reviewed(&self, input: &Input, retained: bool) -> Result<Zeroizing<Vec<u8>>> {
        ensure!(
            retained || input.action == "prove",
            "missing original review"
        );
        let path = &self.reviewed_request;
        #[cfg(windows)]
        let file = {
            use std::{os::windows::fs::OpenOptionsExt, path::Component};
            ensure!(
                path.is_absolute() && !path.components().any(|p| matches!(p, Component::ParentDir)),
                "invalid reviewed request path"
            );
            check_path(path)?;
            ensure!(
                path.symlink_metadata()?.is_file(),
                "invalid reviewed request"
            );
            OpenOptions::new().read(true).share_mode(1).open(path)?
        };
        #[cfg(target_os = "linux")]
        let file = open_owner_file(path, false)?;
        let mut raw = Zeroizing::new(Vec::new());
        file.take((MAX_ECONOMIC_ENROLLMENT_BYTES + 1) as u64)
            .read_to_end(&mut raw)?;
        ensure!(
            raw.len() <= MAX_ECONOMIC_ENROLLMENT_BYTES
                && format!("{:x}", Sha256::digest(&*raw)) == self.request_sha256,
            "node enrollment digest mismatch"
        );
        let signed = SignedEconomicEnrollmentV1::decode(&raw)?;
        let (first, binding) = signed.check_shape()?;
        ensure!(
            first.root_public_key == input.public
                && first.intent.registration.valid_from_height == input.height
                && signed.sponsor.is_none()
                && signed.founder_asset_account.is_none(),
            "node enrollment review mismatch"
        );
        let authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
        authority.verify_native_node_enrollment(
            self.custody(),
            input.treasury.account,
            input.height,
            &raw,
        )?;
        if retained {
            // A finalized identity is no longer eligible for a new quote. Its
            // original signed bytes must still match the protected journal.
            let original = retain_reviewed(&input.directory, None)?;
            ensure!(
                original.as_slice() == raw.as_slice(),
                "different node enrollment already retained"
            );
            return Ok(original);
        }
        ensure!(
            !authority.supports_deferred_enrollment_at_latest_finalized(None)?,
            "node requires combined registration and reward"
        );
        let quote = authority.prepare_native_node_enrollment(
            self.custody(),
            input.treasury.account,
            Some(input.height),
            NativeNodeEnrollmentMode::Review,
        )?;
        ensure!(
            quote.reward_covers_fee && quote.binding == binding,
            "node enrollment quote mismatch"
        );
        retain_reviewed(&input.directory, Some(&raw))
    }
}

#[cfg(windows)]
fn check_path(path: &std::path::Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    for part in path.ancestors() {
        ensure!(
            part.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "invalid owner path"
        );
    }
    Ok(())
}

pub(super) fn worker_lock(input: &Input) -> Result<File> {
    let path = input.directory.join("enrollment.worker");
    #[cfg(windows)]
    let file = {
        check_path(&input.directory)?;
        if path.try_exists()? {
            check_path(&path)?;
            ensure!(path.symlink_metadata()?.is_file(), "invalid worker lock");
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?
    };
    #[cfg(target_os = "linux")]
    let file = open_owner_file(&path, input.action == "prove")?;
    file.try_lock()?;
    Ok(file)
}

pub(super) fn state_base() -> Result<PathBuf> {
    // Same owner and base as InstalledUcaAuthority::open and sync-chain.
    #[cfg(windows)]
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "linux")]
    let data = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/state")));
    data.context("missing user state")
}
