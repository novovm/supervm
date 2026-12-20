//! Explicit offline signatures over reviewed native intents; never submits or opens a network.
use super::ClientConfigV1;
use crate::purpose_keys::{self, PurposeV1};
use anyhow::{ensure, Context, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_protocol::{
    uca_application::ApplicationGrantIntentV1,
    uca_registration::{RegistrationCommand, UcaOriginClaimV1, UcaRegistrationIntentV1},
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Clone, Copy)]
pub enum SigningKind {
    Registration,
    NumberClaim,
    OriginClaim,
    Application,
    NovonetDevice,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Review<I> {
    version: u8,
    execution_height: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation: Option<String>,
    intent: I,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedOrigin {
    registration: UcaRegistrationIntentV1,
    claim: UcaOriginClaimV1,
}

/// Canonical review shared by installed offline recovery and the protected signer.
pub fn origin_review_bytes(
    execution_height: u64,
    registration: UcaRegistrationIntentV1,
    claim: UcaOriginClaimV1,
) -> Result<Vec<u8>> {
    ensure!(
        claim.origin.height < execution_height
            && (registration.valid_from_height..registration.valid_until_height)
                .contains(&execution_height),
        "original position or signing height outside reviewed bounds"
    );
    claim.signing_bytes(&registration)?;
    Ok(serde_json::to_vec(&Review {
        version: 1,
        execution_height,
        operation: Some("claim-uca-origin".into()),
        intent: ReviewedOrigin {
            registration,
            claim,
        },
    })?)
}

#[derive(Serialize)]
pub struct SigningReceipt {
    version: u8,
    wire: &'static str,
    bytes: usize,
    sha256: String,
    submitted: bool,
}

fn explicit_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && !path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir)),
        "explicit non-traversing signing path required"
    );
    Ok(())
}

fn reviewed_bytes(path: &Path, expected: &str, limit: usize) -> Result<Vec<u8>> {
    explicit_path(path)?;
    ensure!(
        expected.len() == 64
            && expected
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "explicit lowercase request digest required"
    );
    #[cfg(target_os = "linux")]
    let bytes = crate::linux_owner_files::read_bounded(path, limit)?;
    #[cfg(windows)]
    let bytes = crate::windows_owner_files::read_bounded(path, limit)?;
    #[cfg(not(any(target_os = "linux", windows)))]
    let bytes: Vec<u8> = anyhow::bail!("protected signing unavailable on this platform");
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == expected,
        "reviewed signing request changed"
    );
    Ok(bytes)
}

fn review<I: DeserializeOwned + Serialize>(bytes: &[u8], kind: SigningKind) -> Result<Review<I>> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    let review: Review<I> = serde_json::from_slice(bytes)?;
    ensure!(
        serde_json::to_value(&review)? == value,
        "unsupported signing request fields"
    );
    ensure!(
        review.version == 1 && review.execution_height > 0,
        "explicit reviewed execution height required"
    );
    let required_operation = match kind {
        SigningKind::NumberClaim => Some("claim-uca-number"),
        SigningKind::OriginClaim => Some("claim-uca-origin"),
        SigningKind::NovonetDevice => Some("authorize-novonet-device"),
        _ => None,
    };
    ensure!(
        review.operation.as_deref() == required_operation,
        "reviewed operation differs from requested signing action"
    );
    Ok(review)
}

fn output_available(output: &Path) -> Result<()> {
    explicit_path(output)?;
    #[cfg(target_os = "linux")]
    {
        crate::linux_owner_files::check_path(output)?;
        crate::linux_owner_files::check_private_root(output.parent().context("output parent")?)?;
    }
    #[cfg(windows)]
    {
        crate::windows_owner_files::check_path(output)?;
        ensure!(
            output.parent().context("output parent")?.is_dir(),
            "existing private output directory required"
        );
    }
    match std::fs::symlink_metadata(output) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => anyhow::bail!("signing output exists; refusing replacement"),
    }
}

/// Profile and request bytes are independently pinned by the CLI. A reviewed
/// height is not a live activation certificate; no chain authority is inferred.
pub fn sign_to_file(
    config: &ClientConfigV1,
    kind: SigningKind,
    request: &Path,
    request_sha256: &str,
    identity_key: &Path,
    output: &Path,
) -> Result<SigningReceipt> {
    match kind {
        SigningKind::Registration | SigningKind::NumberClaim | SigningKind::OriginClaim => {
            config.validate_material()?;
        }
        SigningKind::Application | SigningKind::NovonetDevice => config.validate()?,
    }
    config.check_custody_environment()?;
    explicit_path(identity_key)?;
    output_available(output)?;
    // The explicitly selected/hashed origin review contains the public QC in JSON.
    let limit = if matches!(kind, SigningKind::OriginClaim) {
        5 * novovm_protocol::uca_registration::MAX_ORIGIN_CLAIM_BYTES
    } else {
        8192
    };
    let bytes = reviewed_bytes(request, request_sha256, limit)?;
    let selection = config
        .uca
        .as_ref()
        .context("pinned UCA selection required")?;
    let (owner, runtime) =
        crate::transport_identity::load_qualified_runtime(&config.library, &config.library_sha256)?;
    let key = purpose_keys::load_mldsa(
        identity_key,
        PurposeV1::Identity,
        config.chain_id,
        |public, secret, challenge| {
            runtime.sign(
                public,
                secret,
                challenge,
                PurposeV1::Identity.pair_context(),
            )?;
            Ok(())
        },
    )?;
    let reference: [u8; 32] =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key)
            .try_into()
            .map_err(|_| anyhow::anyhow!("identity reference width"))?;
    let (wire, encoded) = match kind {
        SigningKind::Registration | SigningKind::NumberClaim => {
            let reviewed: Review<UcaRegistrationIntentV1> = review(&bytes, kind)?;
            let intent = reviewed.intent;
            ensure!(
                intent.chain_id == config.chain_id
                    && intent.genesis == selection.genesis
                    && intent.identity == selection.identity
                    && intent.primary_key_ref == reference,
                "registration intent differs from pinned UCA or root"
            );
            ensure!(
                (intent.valid_from_height..intent.valid_until_height)
                    .contains(&reviewed.execution_height),
                "registration execution height outside reviewed window"
            );
            let (wire, command) = match kind {
                SigningKind::NumberClaim => ("NUIR2", RegistrationCommand::ClaimNumber),
                _ => ("NUIR", RegistrationCommand::Register),
            };
            let signed = owner.sign_registration_command(
                command,
                intent,
                &key.public_key,
                &key.expanded_secret_key,
                config.chain_id,
                selection.genesis,
                reviewed.execution_height,
            )?;
            (wire, signed.encode_command(command)?)
        }
        SigningKind::OriginClaim => {
            let reviewed: Review<ReviewedOrigin> = review(&bytes, kind)?;
            let intent = reviewed.intent.registration;
            let claim = reviewed.intent.claim;
            ensure!(
                intent.chain_id == config.chain_id
                    && intent.genesis == selection.genesis
                    && intent.identity == selection.identity
                    && intent.primary_key_ref == reference,
                "origin intent differs from pinned UCA or root"
            );
            ensure!(
                claim.origin.height < reviewed.execution_height,
                "origin must precede claim"
            );
            if let Some(old) = &claim.registration {
                ensure!(
                    old.intent.chain_id == intent.chain_id
                        && old.intent.genesis == intent.genesis
                        && old.intent.identity == intent.identity
                        && old.intent.primary_key_ref == intent.primary_key_ref,
                    "reviewed historical evidence belongs to another UCA"
                );
            }
            let signed = owner.sign_uca_origin_claim(
                intent,
                claim,
                &key.public_key,
                &key.expanded_secret_key,
                reviewed.execution_height,
            )?;
            (
                "NUIR3",
                signed.encode_command(RegistrationCommand::ClaimOrigin)?,
            )
        }
        SigningKind::Application | SigningKind::NovonetDevice => {
            let reviewed: Review<ApplicationGrantIntentV1> = review(&bytes, kind)?;
            let intent = reviewed.intent;
            let selector = if matches!(kind, SigningKind::NovonetDevice) {
                use novovm_protocol::uca_application::{
                    ApplicationGrantActionV1, ApplicationGrantSelectorV1,
                };
                let device = config.identity()?;
                ensure!(
                    device.public_key() != key.public_key.as_slice()
                        && matches!(intent.action, ApplicationGrantActionV1::Authorize { .. }),
                    "expected a distinct local NOVONET device and an authorization"
                );
                ApplicationGrantSelectorV1::novonet_self_device(
                    config.chain_id,
                    selection.genesis,
                    selection.identity.clone(),
                    device.public_key(),
                )
            } else {
                config.uca_selector()?
            };
            ensure!(
                intent.selector == selector
                    && intent.issuer_key_ref == reference
                    && reference != intent.selector.device,
                "application intent differs from pinned selector or root"
            );
            ensure!(
                (intent.valid_from_height..intent.valid_until_height)
                    .contains(&reviewed.execution_height),
                "application execution height outside reviewed window"
            );
            intent.validate()?;
            let signed = owner.application_grant_signer_v1()?.sign(
                intent,
                &key.public_key,
                &key.expanded_secret_key,
            )?;
            owner
                .application_grant_verifier_v1()?
                .verify(signed.clone())?;
            ("NUAP", signed.encode()?)
        }
    };
    #[cfg(target_os = "linux")]
    crate::linux_owner_files::create(output, &encoded)?;
    #[cfg(windows)]
    crate::windows_owner_files::create(output, &encoded)?;
    Ok(SigningReceipt {
        version: 1,
        wire,
        bytes: encoded.len(),
        sha256: format!("{:x}", Sha256::digest(&encoded)),
        submitted: false,
    })
}

#[cfg(test)]
mod tests;
