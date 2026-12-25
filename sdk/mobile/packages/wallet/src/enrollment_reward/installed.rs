//! Enrollment for a single app-owned, chain-scoped registration directory.
//! The owner must reserve this directory and retain the original reviewed NUIR06.
//! No key, credential or opening is serialized into the transport file.
#[cfg(target_os = "linux")]
use super::linux::{
    check_private_path, read_protected_packet, reopen_linux_enrollment as reopen_enrollment,
    store_protected, write_marker,
};
use super::EnrollmentRewardRequest;
#[cfg(windows)]
use super::{
    check_private_path, read_protected_packet, reopen_windows_enrollment as reopen_enrollment,
    store_windows as store_protected,
};
use crate::NovNoteViewingKeyV1;
use anyhow::{ensure, Context, Result};
#[cfg(windows)]
use novovm_exec::AoemExecFacade;
#[cfg(windows)]
pub use novovm_node::native_pipeline::consensus::business_activation::BusinessActivationConfig;
use novovm_node::native_pipeline::service::network::{
    run_installed_uca_registration, submit_reviewed_registration, InstalledUcaAuthority,
};
use sha2::{Digest, Sha256};
use std::path::Path;
#[cfg(windows)]
use std::{fs::OpenOptions, io::Write};

/// The viewing seed stays protected, including across proof retries.
pub fn enrollment_view(directory: &Path, create: bool) -> Result<NovNoteViewingKeyV1> {
    #[cfg(target_os = "linux")]
    super::linux::require_isolated()?;
    let path = directory.join("enrollment.view");
    check_private_path(&path)?;
    let raw = if create && !path.try_exists()? {
        ensure!(
            !directory.join("enrollment.sealed").try_exists()?
                && !directory.join("enrollment.delivery").try_exists()?
                && !directory.join("enrollment.identity").try_exists()?
                && !directory
                    .join("enrollment.identity.delivery")
                    .try_exists()?,
            "missing original view"
        );
        let view = NovNoteViewingKeyV1::generate()?;
        let mut record = zeroize::Zeroizing::new(Vec::with_capacity(40));
        record.extend_from_slice(b"NUVIEW01");
        record.extend_from_slice(view.protected_seed().as_ref());
        store_protected(&path, &record)?
    } else {
        read_protected_packet(&path)?
    };
    ensure!(
        raw.len() == 40 && raw.starts_with(b"NUVIEW01"),
        "invalid enrollment view"
    );
    let mut seed = zeroize::Zeroizing::new([0; 32]);
    seed.copy_from_slice(&raw[8..]);
    NovNoteViewingKeyV1::restore(seed)
}

pub fn retain_reviewed(
    directory: &Path,
    request: Option<&[u8]>,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    ensure!(
        !directory.join("enrollment.identity").try_exists()?
            && !directory
                .join("enrollment.identity.delivery")
                .try_exists()?,
        "separate identity already retained"
    );
    let path = directory.join("enrollment.review");
    if let Some(raw) = request {
        novovm_protocol::native_economics::SignedEconomicEnrollmentV1::decode(raw)?;
        #[cfg(target_os = "linux")]
        identity_request(raw)?;
        let stored = store_protected(&path, raw)?;
        ensure!(
            stored.as_slice() == raw,
            "different enrollment already retained"
        );
        Ok(stored)
    } else {
        let stored = read_protected_packet(&path)?;
        #[cfg(target_os = "linux")]
        identity_request(&stored)?;
        Ok(stored)
    }
}

fn identity_request(raw: &[u8]) -> Result<()> {
    use novovm_protocol::{
        native_economics::SignedEconomicEnrollmentV1,
        nov_network::{CHAIN_ID, GENESIS},
    };
    let signed = SignedEconomicEnrollmentV1::decode(raw)?;
    let (_, binding) = signed.check_shape()?;
    ensure!(
        (binding.chain_id, binding.genesis) == (CHAIN_ID, GENESIS)
            && signed.sponsor.is_none()
            && signed.founder_asset_account.is_none(),
        "not a native ordinary enrollment"
    );
    Ok(())
}

/// Read the original reviewed identity, never an outer reward envelope.
#[cfg(windows)]
pub fn retained_identity(directory: &Path) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    ensure!(
        !directory.join("enrollment.review").try_exists()?,
        "mixed enrollment records"
    );
    let raw = read_protected_packet(&directory.join("enrollment.identity"))?;
    identity_request(&raw)?;
    Ok(raw)
}

pub struct InstalledEnrollment<'a> {
    pub profile: &'a Path,
    pub profile_sha256: &'a str,
    pub directory: &'a Path,
    pub reviewed_request: &'a [u8],
    pub view: &'a NovNoteViewingKeyV1,
}

#[cfg(windows)]
impl InstalledEnrollment<'_> {
    fn require_deferred(&self, activation: Option<&BusinessActivationConfig>) -> Result<()> {
        let view = enrollment_view(self.directory, false)?;
        ensure!(
            view.public_key() == self.view.public_key(),
            "different enrollment view"
        );
        ensure!(
            InstalledUcaAuthority::open(self.profile, self.profile_sha256)?
                .supports_deferred_enrollment_at_latest_finalized(activation)?,
            "missing certified deferred enrollment boundary"
        );
        Ok(())
    }

    /// Retain the signed NUIR06 before assigning a number or proving a reward.
    pub fn prepare_identity(
        &self,
        activation: Option<&BusinessActivationConfig>,
    ) -> Result<[u8; 32]> {
        let _guard = self.reserve()?;
        self.require_deferred(activation)?;
        identity_request(self.reviewed_request)?;
        for name in [
            "enrollment.review",
            "enrollment.sealed",
            "enrollment.delivery",
            "enrollment.rejected",
            "enrollment.continued",
            "enrollment.identity.delivery",
        ] {
            let path = self.directory.join(name);
            check_private_path(&path)?;
            ensure!(!path.try_exists()?, "existing enrollment journal");
        }
        let raw = store_protected(
            &self.directory.join("enrollment.identity"),
            self.reviewed_request,
        )?;
        ensure!(
            raw.as_slice() == self.reviewed_request,
            "different retained identity"
        );
        Ok(Sha256::digest(&*raw).into())
    }

    fn identity_record(&self) -> Result<([u8; 32], bool)> {
        let raw = retained_identity(self.directory)?;
        ensure!(
            raw.as_slice() == self.reviewed_request,
            "different identity review"
        );
        let digest = Sha256::digest(&*raw).into();
        let marker = self.directory.join("enrollment.identity.delivery");
        check_private_path(&marker)?;
        let sent = marker.try_exists()?;
        if sent {
            check_delivery(&marker, digest)?;
        }
        Ok((digest, sent))
    }

    /// Local delivery fence only. It never establishes finality or a balance.
    pub fn identity_status(&self) -> Result<([u8; 32], bool)> {
        let _guard = self.reserve()?;
        self.identity_record()
    }

    pub fn check_or_submit_identity(
        &self,
        digest: [u8; 32],
        submit: bool,
        activation: Option<&BusinessActivationConfig>,
    ) -> Result<serde_json::Value> {
        let _guard = self.reserve()?;
        let (actual, sent) = self.identity_record()?;
        ensure!(actual == digest, "identity digest mismatch");
        let dispatch = submit && !sent;
        if dispatch {
            self.require_deferred(activation)?;
            for name in [
                "enrollment.sealed",
                "enrollment.delivery",
                "enrollment.rejected",
                "enrollment.continued",
            ] {
                ensure!(
                    !self.directory.join(name).try_exists()?,
                    "reward already retained"
                );
            }
        }
        let marker = self.directory.join("enrollment.identity.delivery");
        self.exchange_raw(
            self.reviewed_request,
            digest,
            dispatch,
            sent,
            marker.clone(),
            marker,
        )
    }
}

impl InstalledEnrollment<'_> {
    fn ordinary_authority(&self) -> Result<InstalledUcaAuthority> {
        let authority = InstalledUcaAuthority::open(self.profile, self.profile_sha256)?;
        #[cfg(target_os = "linux")]
        ensure!(
            !authority.supports_deferred_enrollment_at_latest_finalized(None)?
                && authority
                    .first_enrollment_origin(self.reviewed_request)?
                    .is_none(),
            "ordinary enrollment requires an unassigned request before deferred enrollment"
        );
        Ok(authority)
    }

    /// The treasury certificate is public. Its key
    /// and epoch are checked against the same parent as the enrollment.
    pub fn prepare_reviewed(
        &self,
        device: &Path,
        receiving: &Path,
        vault: crate::SignedNovViewingKey<'_>,
    ) -> Result<[u8; 32]> {
        use crate::{ExpectedNovRecipientAuthority, NovViewingKeyClaimV2, SignedNovViewingKey};
        use novovm_protocol::native_economics::SignedEconomicEnrollmentV1;
        let _guard = self.reserve_for_proof()?;
        let path = self.directory.join("enrollment.sealed");
        check_private_path(&path)?;
        let marker = self.directory.join("enrollment.delivery");
        check_private_path(&marker)?;
        if path.try_exists()? {
            return self.recheck(&path, &marker);
        }
        ensure!(
            !marker.try_exists()?,
            "restore the original enrollment packet"
        );
        let signed = SignedEconomicEnrollmentV1::decode(self.reviewed_request)?;
        let (_, binding) = signed.check_shape()?;
        let account = binding.receiving_account()?;
        let claim = NovViewingKeyClaimV2 {
            chain_id: binding.chain_id,
            genesis: binding.genesis,
            account,
            authorization_epoch: 1,
            viewing_public_key: self.view.public_key(),
            nullifier_key_commitment: self.view.nullifier_key_commitment(
                binding.chain_id,
                &binding.genesis,
                &account,
            )?,
        };
        self.ordinary_authority()?.with_reviewed_enrollment_reward(
            device,
            receiving,
            self.reviewed_request,
            &claim,
            |owner, context, economic_pin, signature, epoch, controller| {
                let user = ExpectedNovRecipientAuthority {
                    chain_id: context.chain,
                    genesis: &context.genesis,
                    account: &account,
                    active: true,
                    authorization_epoch: 1,
                    management_key_ref: binding.receiving_key_ref,
                };
                let treasury = ExpectedNovRecipientAuthority {
                    chain_id: context.chain,
                    genesis: &context.genesis,
                    account: &context.treasury,
                    active: true,
                    authorization_epoch: epoch,
                    management_key_ref: controller,
                };
                EnrollmentRewardRequest {
                    request: self.reviewed_request,
                    context,
                    economic_pin,
                    authorities: [&user, &treasury],
                    recipients: [
                        SignedNovViewingKey {
                            claim: &claim,
                            controller_public_key: &signed.receiving_public_key,
                            signature,
                        },
                        vault,
                    ],
                }
                .prove_and_store(owner, self.view, |raw| store_protected(&path, raw))?;
                Ok(())
            },
        )?;
        self.recheck(&path, &marker)
    }
    #[cfg(windows)]
    fn reserve(&self) -> Result<std::fs::File> {
        let name = self.directory.join("enrollment.lock");
        check_private_path(&name)?;
        let guard = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(name)?;
        guard.try_lock().context("enrollment already in progress")?;
        Ok(guard)
    }

    #[cfg(target_os = "linux")]
    fn reserve(&self) -> Result<std::fs::File> {
        self.reserve_linux(false)
    }

    fn reserve_for_proof(&self) -> Result<std::fs::File> {
        #[cfg(windows)]
        return self.reserve();
        #[cfg(target_os = "linux")]
        self.reserve_linux(true)
    }

    #[cfg(target_os = "linux")]
    fn reserve_linux(&self, create: bool) -> Result<std::fs::File> {
        super::linux::require_isolated()?;
        let guard = super::linux::open_owner_file(&self.directory.join("enrollment.lock"), create)?;
        guard.try_lock().context("enrollment already in progress")?;
        ensure!(
            retain_reviewed(self.directory, None)?.as_slice() == self.reviewed_request
                && enrollment_view(self.directory, false)?.public_key() == self.view.public_key(),
            "different local enrollment review or view"
        );
        Ok(guard)
    }

    /// Construct the proof only when no protected packet or delivery marker exists.
    /// Reopening a retained packet must not invoke the prover, even after a crash.
    #[cfg(windows)]
    pub fn prepare(
        &self,
        owner: &AoemExecFacade,
        request: EnrollmentRewardRequest<'_>,
    ) -> Result<[u8; 32]> {
        let _guard = self.reserve()?;
        ensure!(
            request.request == self.reviewed_request,
            "different reviewed request"
        );
        let path = self.directory.join("enrollment.sealed");
        check_private_path(&path)?;
        let marker = self.directory.join("enrollment.delivery");
        check_private_path(&marker)?;
        if !path.try_exists()? {
            ensure!(
                !marker.try_exists()?,
                "restore the original enrollment packet"
            );
            request.prove_and_store_windows(owner, self.view, &path)?;
        }
        self.recheck(&path, &marker)
    }

    /// Read the exact delivered packet under the original wallet lock. This
    /// proves only local custody. The caller still checks certified inclusion.
    pub fn delivered_packet(&self) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        let _guard = self.reserve()?;
        let path = self.directory.join("enrollment.sealed");
        let marker = self.directory.join("enrollment.delivery");
        check_private_path(&path)?;
        check_private_path(&marker)?;
        let raw = reopen_enrollment(&path, self.reviewed_request, self.view)?;
        check_delivery(&marker, Sha256::digest(&*raw).into())?;
        Ok(raw)
    }

    /// Resume a completed seal without any key creation, proof generation or delivery.
    pub fn verify_retained(&self) -> Result<([u8; 32], bool)> {
        let _guard = self.reserve()?;
        let path = self.directory.join("enrollment.sealed");
        let marker = self.directory.join("enrollment.delivery");
        check_private_path(&path)?;
        check_private_path(&marker)?;
        let digest = self.recheck(&path, &marker)?;
        Ok((digest, marker.try_exists()?))
    }

    fn recheck(&self, path: &Path, marker: &Path) -> Result<[u8; 32]> {
        let raw = reopen_enrollment(path, self.reviewed_request, self.view)?;
        let digest: [u8; 32] = Sha256::digest(&*raw).into();
        if marker.try_exists()? {
            check_delivery(marker, digest)?;
        } else {
            InstalledUcaAuthority::open(self.profile, self.profile_sha256)?
                .verify_enrollment_reward_envelope(self.reviewed_request, &raw)?;
        }
        Ok(digest)
    }

    /// An isolated node without its own authorized intake can hand its signed
    /// wire packet to an enrolled validator's client. This consumes the same
    /// one-shot dispatch right as a direct send. It does not assert acceptance.
    #[cfg(target_os = "linux")]
    pub fn handoff_node_packet(&self, reviewed_digest: [u8; 32]) -> Result<()> {
        let _guard = self.reserve()?;
        let raw = reopen_enrollment(
            &self.directory.join("enrollment.sealed"),
            self.reviewed_request,
            self.view,
        )?;
        ensure!(
            <[u8; 32]>::from(Sha256::digest(&*raw)) == reviewed_digest,
            "enrollment digest changed"
        );
        self.ordinary_authority()?
            .verify_enrollment_reward_envelope(self.reviewed_request, &raw)?;
        super::linux::handoff(self.directory, &reviewed_digest, &raw)
    }

    /// A caller may request a write only on explicit confirmation of the
    /// displayed packet digest. The returned network observation is not finality.
    pub fn check_or_submit(
        &self,
        reviewed_digest: [u8; 32],
        submit: bool,
    ) -> Result<serde_json::Value> {
        self.exchange(reviewed_digest, submit, false)
    }

    /// Explicit continuation after a validator rejection. Only the original
    /// packet is eligible and a second durable fence precedes any write.
    #[cfg(windows)]
    pub fn resume_rejected(&self, reviewed_digest: [u8; 32]) -> Result<serde_json::Value> {
        self.exchange(reviewed_digest, true, true)
    }

    fn exchange(
        &self,
        reviewed_digest: [u8; 32],
        submit: bool,
        resume: bool,
    ) -> Result<serde_json::Value> {
        let _guard = self.reserve()?;
        let marker = self.directory.join("enrollment.delivery");
        check_private_path(&marker)?;
        let raw = reopen_enrollment(
            &self.directory.join("enrollment.sealed"),
            self.reviewed_request,
            self.view,
        )?;
        ensure!(
            <[u8; 32]>::from(Sha256::digest(&*raw)) == reviewed_digest,
            "enrollment digest changed"
        );
        let sent = marker.try_exists()?;
        if sent {
            check_delivery(&marker, reviewed_digest)?;
        }
        let rejected = self.directory.join("enrollment.rejected");
        let continued = self.directory.join("enrollment.continued");
        check_private_path(&rejected)?;
        check_private_path(&continued)?;
        let retried = continued.try_exists()?;
        if retried {
            ensure!(sent, "missing original delivery");
            check_delivery(&continued, reviewed_digest)?;
        }
        let prior_rejection = rejected.try_exists()?;
        if prior_rejection {
            ensure!(sent, "missing original delivery");
            check_delivery(&rejected, reviewed_digest)?;
        }
        if resume {
            ensure!(
                sent && prior_rejection && !retried,
                "continuation unavailable"
            );
        }
        let dispatch = submit && (!sent || resume);
        let target = if resume { continued } else { marker.clone() };
        if dispatch {
            self.ordinary_authority()?
                .verify_enrollment_reward_envelope(self.reviewed_request, &raw)?;
        }
        let observed = self.exchange_raw(&raw, reviewed_digest, dispatch, sent, target, marker)?;
        // Only an authenticated status for a previously fenced request
        // can establish a rejection. Never infer it from NotRecent or I/O.
        #[cfg(windows)]
        if sent
            && !retried
            && !prior_rejection
            && observed
                .pointer("/result/answer/UcaRegistration")
                .and_then(|v| v.as_str())
                == Some("RetryVerification")
        {
            write_marker(&rejected, &reviewed_digest)?;
        }
        Ok(observed)
    }
    fn exchange_raw(
        &self,
        raw: &[u8],
        reviewed_digest: [u8; 32],
        dispatch: bool,
        sent: bool,
        target: std::path::PathBuf,
        fence: std::path::PathBuf,
    ) -> Result<serde_json::Value> {
        // Keep a read-only handle denying writes/deletion for both route lookup
        // and submission. The SDK operator reopens this file for each read.
        #[cfg(windows)]
        let (file, held) = {
            use std::os::windows::fs::OpenOptionsExt;
            let mut stage = tempfile::Builder::new()
                .prefix(".nuir-")
                .tempfile_in(self.directory)?;
            stage.write_all(raw)?;
            stage.flush()?;
            let file = stage.into_temp_path();
            let held = OpenOptions::new().read(true).share_mode(1).open(&file)?;
            (file, held)
        };
        #[cfg(target_os = "linux")]
        let (file, held) = super::linux::transport(raw)?;
        ensure!(
            std::fs::metadata(&file)?.len() == raw.len() as u64,
            "enrollment transport size changed"
        );
        use std::io::Read;
        let mut reader = &held;
        let mut actual = Sha256::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            actual.update(&chunk[..n]);
        }
        ensure!(
            <[u8; 32]>::from(actual.finalize()) == reviewed_digest,
            "enrollment transport changed"
        );
        let commit = move || write_marker(&target, &reviewed_digest);
        let observed = if dispatch {
            submit_reviewed_registration(self.profile, self.profile_sha256, &file, commit)
        } else {
            run_installed_uca_registration(self.profile, self.profile_sha256, &file, false)
        }
        .context("registration route")?;
        if (cfg!(windows) || dispatch) && !sent && !fence.try_exists()? {
            let status = observed
                .pointer("/result/answer/UcaRegistration")
                .context("missing registration status")?;
            if matches!(
                status.as_str(),
                Some("Received" | "Verified" | "IdentityAlreadyRegistered")
            ) || status.get("Finalized").is_some()
            {
                write_marker(&fence, &reviewed_digest)?;
            }
        }
        Ok(observed)
    }
}

#[cfg(windows)]
fn write_marker(path: &Path, digest: &[u8; 32]) -> Result<()> {
    let mut journal = OpenOptions::new().write(true).create_new(true).open(path)?;
    journal.write_all(digest)?;
    journal.sync_all()?;
    Ok(())
}

fn check_delivery(path: &Path, digest: [u8; 32]) -> Result<()> {
    use std::io::Read;
    #[cfg(windows)]
    let mut file = std::fs::File::open(path)?;
    #[cfg(target_os = "linux")]
    let mut file = super::linux::open_owner_file(path, false)?;
    let mut saved = [0u8; 32];
    file.read_exact(&mut saved)?;
    ensure!(
        file.metadata()?.len() == 32 && saved == digest,
        "restore the original enrollment journal"
    );
    Ok(())
}

#[test]
fn delivery_marker_requires_exact_full_packet_digest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    let marker = dir.path().join("enrollment.delivery");
    // File-format regression only, no wallet or transaction is created.
    let data = b"delivery marker format";
    let digest = Sha256::digest(data).into();
    assert!(check_delivery(&marker, digest).is_err());
    write_marker(&marker, &digest)?;
    check_delivery(&marker, digest)?;
    assert!(check_delivery(&marker, Sha256::digest(&data[1..]).into()).is_err());
    std::fs::write(&marker, &digest[..31])?;
    assert!(check_delivery(&marker, digest).is_err());
    std::fs::write(&marker, [digest.as_slice(), &[0]].concat())?;
    assert!(check_delivery(&marker, digest).is_err());
    Ok(())
}
