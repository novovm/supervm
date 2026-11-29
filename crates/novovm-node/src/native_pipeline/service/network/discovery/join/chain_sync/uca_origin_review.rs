//! Export the unsigned ASAS owner review from a public observation and independently pinned history.
use super::*;
use crate::native_pipeline::{
    business::uca_registration_origin::{origin_parent, verify_origin_receipt},
    service::config::{uca_genesis::UcaGenesisManifestV2, MAX_STARTUP_DOCUMENT_BYTES},
};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_protocol::{
    native_query::UcaOriginMaterialV1,
    uca_registration::{NativeRegistrationOriginV1, UcaOriginClaimV1, UcaRegistrationIntentV1},
};
use novovm_relay::transport_identity::load_transport_verifier;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerInput {
    pub execution_height: u64,
    pub registration: UcaRegistrationIntentV1,
    pub origin: UcaOriginV1,
}

/// The local file is the release's public genesis manifest. Its canonical hash, not its path,
/// authenticates the ordering and public keys. Only the selected rank goes into the signed review.
fn validate_genesis(
    input: &OwnerInput,
    expected_digest: [u8; 32],
    manifest: &UcaGenesisManifestV2,
    version: u32,
) -> Result<()> {
    ensure!(
        input.origin.height == 0
            && manifest.signing_domain_for_version(version)? == input.registration.genesis,
        "genesis identity manifest differs from the installed chain"
    );
    let mut entries: Vec<_> = manifest.identities.iter().collect();
    entries.sort_unstable_by(|a, b| a.uca_id.cmp(&b.uca_id));
    let owner = entries
        .get(usize::try_from(input.origin.index)?)
        .context("genesis rank outside manifest")?;
    let reference =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &owner.identity_public_key);
    let digest: [u8; 32] = Sha256::digest(&owner.identity_public_key).into();
    ensure!(
        owner.uca_id == input.registration.identity.as_str()
            && reference.as_slice() == input.registration.primary_key_ref
            && digest == expected_digest,
        "genesis rank, key or identity differs from the independently reviewed owner"
    );
    Ok(())
}

fn read_material(bytes: &[u8]) -> Result<UcaOriginMaterialV1> {
    let observation: serde_json::Value = serde_json::from_slice(bytes)?;
    Ok(serde_json::from_value(
        observation
            .pointer("/result/answer/UcaOriginMaterial")
            .or_else(|| observation.pointer("/answer/UcaOriginMaterial"))
            .unwrap_or(&observation)
            .clone(),
    )?)
}

/// The material can come from an untrusted carrier. Registration history is checked against the
/// pinned validator set and the committed original receipt. This operation never signs or submits.
pub fn export(
    profile_path: &Path,
    profile_sha256: &str,
    input_path: &Path,
    input_sha256: &str,
    material_path: &Path,
    output: &Path,
    genesis_manifest: Option<(u32, &Path)>,
) -> Result<serde_json::Value> {
    let input: OwnerInput = read_review(input_path, input_sha256)?;
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    let (domain, anchor) = profile.verification_domain()?;
    validate_parent(&anchor)?;
    let minimum = minimum_checkpoint(&profile);
    checkpoint_validity(minimum, wall_ms()?)?;
    input.registration.signing_bytes()?;
    ensure!(
        (input.registration.chain_id, input.registration.genesis)
            == (domain.chain_id, domain.genesis)
            && input.origin.height < input.execution_height
            && (input.registration.valid_from_height..input.registration.valid_until_height)
                .contains(&input.execution_height),
        "owner review differs from the installed chain, origin or execution window"
    );
    let bytes = read_cache_file(material_path, novovm_protocol::native_query::MAX_BYTES)?;
    let material = read_material(&bytes)?;
    let library = profile_base(profile_path)?.join(&profile.library);
    let verifier = FinalityVerifier::new(
        &domain,
        load_transport_verifier(&library, &profile.library_sha256)?,
    );
    let history = cached_header_paths(&checkpoint_root(&profile, anchor)?)?;
    let (registration, point, evidence) = match material {
        UcaOriginMaterialV1::Genesis {
            origin,
            primary_key_digest,
        } => {
            ensure!(
                origin == input.origin,
                "genesis observation differs from selected origin"
            );
            ensure!(
                origin.height == 0 && primary_key_digest != [0; 32],
                "invalid genesis origin material"
            );
            let evidence = if let Some((version, path)) = genesis_manifest {
                let manifest =
                    serde_json::from_slice(&read_cache_file(path, MAX_STARTUP_DOCUMENT_BYTES)?)?;
                validate_genesis(&input, primary_key_digest, &manifest, version)?;
                "original_genesis_manifest"
            } else {
                // The signed intent asks validators to check this rank against their approved
                // genesis. Only a later finalized mapping confirms the unsigned candidate.
                "genesis_rank_pending_consensus"
            };
            (None, anchor, evidence)
        }
        UcaOriginMaterialV1::Registration {
            origin,
            intent,
            original_number,
        } => {
            ensure!(
                genesis_manifest.is_none()
                    && origin == input.origin
                    && origin.height > anchor.height
                    && origin.index == 0,
                "original registration height or index is outside the installed history"
            );
            ensure!(
                intent.chain_id == input.registration.chain_id
                    && intent.genesis == input.registration.genesis
                    && intent.identity == input.registration.identity
                    && intent.primary_key_ref == input.registration.primary_key_ref,
                "original registration differs from the selected owner"
            );
            let mut parent = anchor;
            for (&height, path) in history.range(..origin.height) {
                parent = verify_cached_header(&verifier, parent, height, path, minimum)?;
            }
            ensure!(
                parent.height.checked_add(1) == Some(origin.height),
                "original parent missing from the certified prefix"
            );
            let path = history
                .get(&origin.height)
                .context("original finalized header missing; sync the installed chain first")?;
            let header = read_cache_file(path, finalized_header::MAX_BYTES)?;
            let certified = verifier.verify_header(&header, &parent)?;
            let point = certified.point();
            if let Some(pin) = minimum {
                pin.check(point)?;
            }
            verify_origin_receipt(&intent, original_number, &certified)?;
            (
                Some(NativeRegistrationOriginV1 {
                    intent,
                    parent: origin_parent(parent),
                    original_number,
                    finalized_header: header,
                }),
                point,
                "certified_original_registration_receipt",
            )
        }
        _ => {
            anyhow::bail!("original registration metadata is unavailable at the requested position")
        }
    };
    super::super::super::verify_through_minimum(
        &verifier,
        &history,
        point,
        minimum,
        "origin owner review",
    )?;
    let claim = UcaOriginClaimV1 {
        origin: input.origin,
        registration,
    };
    let bytes = novovm_relay::asas_client::offline::origin_review_bytes(
        input.execution_height,
        input.registration,
        claim,
    )?;
    let file = staged_proof_file(output, &bytes)?;
    checkpoint_validity(minimum, wall_ms()?)?;
    file.persist_noclobber(output)?;
    Ok(
        serde_json::json!({"operation":"claim-uca-origin","signed":false,"submitted":false,"origin_evidence":evidence,
        "uca_number":input.origin.to_string(),"origin":input.origin,"review_sha256":format!("{:x}",Sha256::digest(&bytes))}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_native_client_observation_and_the_public_sdk_value() -> Result<()> {
        let original = UcaOriginMaterialV1::Genesis {
            origin: UcaOriginV1 {
                height: 0,
                index: 7,
            },
            primary_key_digest: [7; 32],
        };
        let value = serde_json::to_value(&original)?;
        for input in [
            value.clone(),
            serde_json::json!({"result":{
                "kind":"node_observation", "answer":{"UcaOriginMaterial":value},
                "independently_verified_finality":false
            }}),
        ] {
            assert_eq!(read_material(&serde_json::to_vec(&input)?)?, original);
        }
        assert!(read_material(br#"{"result":{"answer":{"UcaOrigin":"Missing"}}}"#).is_err());
        Ok(())
    }
}
