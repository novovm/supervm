//! Explicit registration publication and authenticated multi-source delivery.
use super::super::{
    bind_carrier, client_identity, collect, fingerprint, installed_state_base,
    order_installed_candidates, profile_base, read_installed_profile, read_route, read_seeds,
    read_snapshot::{open_cache_file, plain_directory},
    Download, IrohEndpointOwnerV1, MessageDomain, PeerSignedRelayRecordV1, Profile,
    TransportIdentity,
};
use super::uca_number_proof::VerifiedUcaOriginV1;
use super::uca_number_proof::MAX_UCA_NUMBER_PROOF_BYTES;
use super::{
    read_cache_file, read_review, report, staged_proof_file, InstalledUcaAuthority,
    UcaAuthorityClaimV1, UcaAuthorityReviewV1,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    native_query::{ArchiveChunk, ObjectSelector, ARCHIVE_CHUNK_BYTES},
    uca_number::UcaOriginV1,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};

const STORE: &str = "published-uca-origin-proofs-v1";

fn object_name(digest: &[u8; 32]) -> String {
    format!("{}.proof", super::hex(digest))
}

fn publication_path(cache: &Path, digest: &[u8; 32]) -> std::path::PathBuf {
    cache.join(STORE).join(object_name(digest))
}

pub(in super::super) fn read_chunk(cache: &Path, selector: ObjectSelector) -> Option<ArchiveChunk> {
    if !selector.is_valid() {
        return None;
    }
    let path = publication_path(cache, &selector.digest);
    if !plain_directory(path.parent()?) {
        return None;
    }
    let (mut file, total) = open_cache_file(&path, MAX_UCA_NUMBER_PROOF_BYTES).ok()?;
    let total = u32::try_from(total).ok()?;
    let remaining = total.checked_sub(selector.offset)?;
    if remaining == 0 {
        return None;
    }
    let mut data = vec![0; (remaining as usize).min(ARCHIVE_CHUNK_BYTES)];
    file.seek(SeekFrom::Start(u64::from(selector.offset)))
        .ok()?;
    file.read_exact(&mut data).ok()?;
    Some(ArchiveChunk {
        digest: selector.digest,
        total_bytes: total,
        data,
    })
}

pub(super) fn store(cache: &Path, digest: &[u8; 32], bytes: &[u8]) -> Result<()> {
    ensure!(
        plain_directory(cache),
        "certified UCA cache must be a plain directory"
    );
    // The Windows rename API requires extended paths for installed cache names.
    let cache = cache.canonicalize()?;
    let path = publication_path(&cache, digest);
    let directory = path.parent().context("UCA publication path")?;
    match fs::create_dir(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    ensure!(
        plain_directory(directory),
        "UCA publication store must be a plain directory"
    );
    match staged_proof_file(&path, bytes)?.persist_noclobber(&path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                read_cache_file(&path, MAX_UCA_NUMBER_PROOF_BYTES)? == bytes,
                "published UCA object differs from the verified input"
            );
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// A read operator explicitly opts in to publishing a verified registration
/// association. Device-grant objects stay on the caller's authorized carrier.
pub fn publish_origin_proof_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: UcaOriginV1,
    proof: &Path,
) -> Result<serde_json::Value> {
    let review = read_review::<UcaAuthorityReviewV1>(review, review_sha256)?;
    require_registration(&review)?;
    let bytes = read_cache_file(proof, MAX_UCA_NUMBER_PROOF_BYTES)?;
    let mut authority = InstalledUcaAuthority::open(profile, profile_sha256)?;
    let verified = authority.verify_origin(&review, number, &bytes)?;
    let digest = Sha256::digest(&bytes).into();
    store(&authority.cache, &digest, &bytes)?;
    Ok(report(&verified.authority, &bytes, Some(number)))
}

fn require_registration(review: &UcaAuthorityReviewV1) -> Result<()> {
    ensure!(
        matches!(review.claim, UcaAuthorityClaimV1::Registration(_)),
        "public UCA proof distribution requires a registration claim"
    );
    Ok(())
}

/// Use the original NOVONET owner for discovery and proof transfer, then
/// independently verify the requested registration and its two-way number.
/// The mobile caller retains the approved profile and private header cache.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_origin_proof_with_identity(
    profile_path: &Path,
    profile_sha256: &str,
    state_dir: &Path,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
    review: &UcaAuthorityReviewV1,
    number: UcaOriginV1,
    digest: [u8; 32],
) -> Result<(VerifiedUcaOriginV1, Vec<u8>)> {
    require_registration(review)?;
    let mut authority =
        InstalledUcaAuthority::open_with_state_dir(profile_path, profile_sha256, state_dir)?;
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    let (bytes, _) = fetch_with_owner(
        owner,
        &profile,
        profile_base(profile_path)?,
        &identity,
        digest,
        true,
    )
    .await?;
    let verified = authority.verify_origin(review, number, &bytes)?;
    Ok((verified, bytes))
}

/// Fetch using the installed referral network and verify with the relying
/// application's own pinned review. The expected digest comes from the sender.
pub fn fetch_origin_proof_installed(
    profile_path: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: UcaOriginV1,
    digest: [u8; 32],
    output: &Path,
) -> Result<serde_json::Value> {
    ensure!(digest != [0; 32], "zero UCA proof digest");
    let review = read_review::<UcaAuthorityReviewV1>(review, review_sha256)?;
    require_registration(&review)?;
    let mut authority = InstalledUcaAuthority::open(profile_path, profile_sha256)?;
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    let base = profile_base(profile_path)?;
    let identity = client_identity(&installed_state_base()?, base, &profile, false)?;
    let carrier = profile.carrier_config()?;
    let (bytes, serving) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(read_route::boxed_read(|| async {
            let owner = read_route::boxed_read(|| bind_carrier(carrier)).await?;
            let outcome = read_route::boxed_read(|| {
                fetch_with_owner(&owner, &profile, base, &identity, digest, false)
            })
            .await;
            let closed = read_route::boxed_read(|| owner.close()).await;
            let value = outcome?;
            closed?;
            Ok::<_, anyhow::Error>(value)
        }))?;
    let verified = authority.verify_origin(&review, number, &bytes)?;
    let name = output.file_name().context("UCA proof output filename")?;
    let output = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?
        .join(name);
    staged_proof_file(&output, &bytes)?.persist_noclobber(&output)?;
    let mut result = report(&verified.authority, &bytes, Some(number));
    result["serving_transport_sha256"] = serving.into();
    Ok(result)
}

async fn fetch_with_owner(
    owner: &IrohEndpointOwnerV1,
    profile: &Profile,
    base: &Path,
    identity: &TransportIdentity,
    digest: [u8; 32],
    borrow_only: bool,
) -> Result<(Vec<u8>, String)> {
    ensure!(digest != [0; 32], "zero UCA proof digest");
    let (domain, _) = profile.verification_domain()?;
    let locations = collect(owner, identity.clone(), profile, read_seeds(base, profile)).await?;
    let readers = order_installed_candidates(locations.records.into_values(), profile);
    read_route::boxed_read(|| {
        fetch_from_readers(
            owner,
            profile,
            &domain,
            identity,
            readers,
            digest,
            borrow_only,
        )
    })
    .await
}

async fn fetch_from_readers(
    owner: &IrohEndpointOwnerV1,
    profile: &Profile,
    domain: &MessageDomain,
    identity: &TransportIdentity,
    readers: Vec<PeerSignedRelayRecordV1>,
    digest: [u8; 32],
    borrow_only: bool,
) -> Result<(Vec<u8>, String)> {
    let deadline = Instant::now() + Duration::from_secs(30);
    for candidate in readers {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let result = read_route::boxed_read(|| {
            read_route::query_archive_on(
                owner,
                &candidate,
                identity.clone(),
                domain.clone(),
                profile,
                Duration::from_secs(10).min(remaining),
                borrow_only,
                async move |session| {
                    session
                        .fetch(Download::uca_origin_proof(
                            digest,
                            MAX_UCA_NUMBER_PROOF_BYTES,
                        ))
                        .await
                },
            )
        })
        .await;
        if let Ok(bytes) = result {
            if <[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                continue;
            }
            return Ok((bytes, fingerprint(&candidate.relay_public_key)));
        }
    }
    anyhow::bail!("published UCA proof unavailable from discovered readers")
}

#[cfg(test)]
#[path = "uca_published_tests.rs"]
mod tests;
