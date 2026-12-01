//! Shared mobile UCA command interface. The host owns keys and transport.
//! Command bytes only attest to a requested action until separately finalized.
mod challenge;
mod ffi;

pub use challenge::{DeviceChallenge, LoginDomain};
#[cfg(target_os = "android")]
mod jni;

use anyhow::{ensure, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::uca_registration::registration_transcript_v1;
pub use novovm_protocol::{
    native_query::UcaIdentityIdV1,
    uca_application::{
        ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
        SignedApplicationGrantV1, APPLICATION_GRANT_NO_EXPIRY,
    },
    uca_registration::{SignedUcaRegistrationV1, UcaRegistrationIntentV1},
};
use novovm_protocol::{
    uca_application::APPLICATION_CONTEXT_V1, uca_registration::REGISTRATION_CONTEXT_V1,
    uca_spend::MLDSA65_PUBLIC_KEY_BYTES,
};
use serde::{Deserialize, Serialize};

/// The native client feature exposes the real original-network verifier and
/// binds synchronization to the host's existing network endpoint.
#[cfg(feature = "native-client")]
pub mod native_client {
    pub use novovm_node::native_pipeline::service::{
        client::operator::ClientConfig,
        network::{
            sync_installed_chain_with_identity, InstalledUcaAuthority, UcaAuthorityReviewV1,
        },
    };
}

pub const ABI_VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrationRequest {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub valid_from_height: u64,
    pub valid_until_height: u64,
}

#[derive(Serialize)]
pub struct SigningRequest {
    /// External pure ML-DSA-65 context. Pass as a separate argument to the signer.
    pub context: &'static [u8],
    pub message: Vec<u8>,
}

pub fn prepare_registration(
    request: RegistrationRequest,
    public_key: &[u8],
) -> Result<(SignedUcaRegistrationV1, SigningRequest)> {
    let primary_key_ref = checked_key_ref(public_key)?;
    let mut identity = String::from("uca:");
    for byte in primary_key_ref {
        use std::fmt::Write;
        write!(&mut identity, "{byte:02x}")?;
    }
    let pending = SignedUcaRegistrationV1 {
        intent: UcaRegistrationIntentV1 {
            chain_id: request.chain_id,
            genesis: request.genesis,
            identity: UcaIdentityIdV1::new(&identity).map_err(anyhow::Error::msg)?,
            primary_key_ref,
            valid_from_height: request.valid_from_height,
            valid_until_height: request.valid_until_height,
        },
        public_key: public_key.to_vec(),
        signature: Vec::new(),
        origin_claim: None,
    };
    let message = registration_transcript_v1(
        &pending,
        request.chain_id,
        request.genesis,
        request.valid_from_height,
    )?;
    Ok((
        pending,
        SigningRequest {
            context: REGISTRATION_CONTEXT_V1,
            message,
        },
    ))
}

/// The derived key reference has to match the requested owner. Only verified
/// finalized state can determine whether that owner currently controls the UCA.
pub fn prepare_device_command(
    intent: ApplicationGrantIntentV1,
    public_key: &[u8],
) -> Result<(SignedApplicationGrantV1, SigningRequest)> {
    ensure!(
        checked_key_ref(public_key)? == intent.issuer_key_ref,
        "UCA key mismatch"
    );
    let message = intent.signing_bytes()?;
    Ok((
        SignedApplicationGrantV1 {
            intent,
            public_key: public_key.to_vec(),
            signature: Vec::new(),
        },
        SigningRequest {
            context: APPLICATION_CONTEXT_V1,
            message,
        },
    ))
}

fn checked_key_ref(public_key: &[u8]) -> Result<[u8; 32]> {
    ensure!(
        public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
        "invalid ML-DSA-65 public key"
    );
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, public_key);
    Ok(reference.as_slice().try_into()?)
}
