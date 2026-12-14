//! Shared mobile UCA command interface. The host owns keys and transport.
//! Command bytes only attest to a requested action until separately finalized.
mod challenge;
#[cfg(feature = "native-client")]
mod existing;
mod ffi;

pub use challenge::{DeviceChallenge, LoginDomain};
#[cfg(target_os = "android")]
mod jni;

use anyhow::{ensure, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::{
    uca_enrollment::{first_enrollment_selector, first_enrollment_transcript},
    uca_registration::registration_transcript_v1,
};
pub use novovm_protocol::{
    native_economics::{
        EnrollmentSponsorIntent, EnrollmentSponsorKind, SignedEconomicEnrollmentV1,
        SignedEnrollmentSponsorV1,
    },
    native_query::{AccountId, UcaIdentityIdV1},
    uca_application::{
        novochat_application_id_v1, ApplicationGrantActionV1, ApplicationGrantIntentV1,
        ApplicationGrantSelectorV1, SignedApplicationGrantV1, APPLICATION_GRANT_NO_EXPIRY,
    },
    uca_enrollment::{SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1},
    uca_number::ProofPositionV2,
    uca_receiving_number::UcaReceivingNumberV2,
    uca_registration::{SignedUcaRegistrationV1, UcaRegistrationIntentV1},
};
use novovm_protocol::{
    native_economics::{ENROLLMENT_RECEIVING_CONTEXT, ENROLLMENT_SPONSOR_CONTEXT},
    uca_application::APPLICATION_CONTEXT_V1,
    uca_enrollment::{FIRST_ENROLLMENT_DEVICE_CONTEXT, FIRST_ENROLLMENT_ROOT_CONTEXT},
    uca_registration::REGISTRATION_CONTEXT_V1,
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
            sync_installed_chain_with_identity, sync_installed_chain_observed, InstalledUcaAuthority, ResolvedReceivingV2,
            ResolvedUcaAddressV2, UcaAuthorityReviewV1, VerifiedEnrollmentVoucher,
            VerifiedFirstEnrollment, VerifiedFounderReceiving, VerifiedNativeEconomics,
            VerifiedPaidReceiving,
        },
    };


    pub use super::existing::{review_existing_novochat, ExistingNovochat};

    /// Prepare one owner signature request for the previous and replacement
    /// phone's NOVONET and NOVOCHAT authorizations.
    pub fn prepare_phone_replacement(
        authority: &InstalledUcaAuthority,
        number: &str,
        owner_public_key: &[u8],
        previous_device_public_key: &[u8],
        new_device_public_key: &[u8],
        valid_until_height: u64,
    ) -> anyhow::Result<(super::SignedApplicationGrantV1, super::SigningRequest)> {
        let intent = authority.prepare_phone_replacement(
            number, previous_device_public_key, new_device_public_key, valid_until_height,
        )?;
        super::prepare_device_command(intent, owner_public_key)
    }

    /// Prepare a recovery signature for the last certified phone. The
    /// owner still signs using the locally recovered UCA root.
    pub fn prepare_recovered_phone_replacement(
        authority: &InstalledUcaAuthority,
        number: &str,
        owner_public_key: &[u8],
        new_device_public_key: &[u8],
        valid_until_height: u64,
    ) -> anyhow::Result<(super::SignedApplicationGrantV1, super::SigningRequest)> {
        let intent = authority.prepare_recovered_phone_replacement(
            number, new_device_public_key, valid_until_height,
        )?;
        super::prepare_device_command(intent, owner_public_key)
    }

    pub fn verify_paid_credentials(
        authority: &InstalledUcaAuthority,
        signed_enrollment: &[u8],
        uca_proof: &[u8],
        receiving_proof: &[u8],
    ) -> anyhow::Result<(VerifiedFirstEnrollment, VerifiedPaidReceiving)> {
        let uca = authority.verify_first_enrollment(signed_enrollment, uca_proof)?;
        let receiving = authority.verify_paid_receiving(signed_enrollment, receiving_proof)?;
        anyhow::ensure!(
            uca.enrollment_id == receiving.enrollment_id
                && uca.position.is_some_and(
                    |position| position.transaction() == receiving.position.transaction()
                )
                && uca.number == receiving.owner_number
                && uca.block_hash == receiving.block_hash
                && uca.state_root == receiving.state_root,
            "paid enrollment credentials do not share one finalized state"
        );
        Ok((uca, receiving))
    }

    pub fn verify_founder_credentials(
        authority: &InstalledUcaAuthority,
        signed_enrollment: &[u8],
        uca_proof: &[u8],
        receiving_proof: &[u8],
    ) -> anyhow::Result<(VerifiedFirstEnrollment, VerifiedFounderReceiving)> {
        let uca = authority.verify_first_enrollment(signed_enrollment, uca_proof)?;
        let receiving = authority.verify_founder_receiving(signed_enrollment, receiving_proof)?;
        anyhow::ensure!(
            uca.enrollment_id == receiving.enrollment_id
                && uca.position.is_some_and(
                    |position| position.transaction() == receiving.position.transaction()
                )
                && uca.number == receiving.owner_number
                && uca.block_hash == receiving.block_hash
                && uca.state_root == receiving.state_root,
            "founder credentials do not share one finalized state"
        );
        Ok((uca, receiving))
    }
}

pub const ABI_VERSION: u32 = 1;

/// Compute the default account locator for a canonical UCA identity number.
/// Use the installed authority to verify that the account was finalized.
pub fn default_asset_account_locator(identity_number: &str) -> Result<UcaReceivingNumberV2> {
    let identity: ProofPositionV2 = identity_number.parse()?;
    let number = UcaReceivingNumberV2::for_enrollment(identity.transaction());
    ensure!(
        number.identity() == identity,
        "expected a UCA identity position"
    );
    Ok(number)
}

#[cfg(test)]
#[test]
fn default_asset_locator_requires_an_identity_position() {
    assert_eq!(
        default_asset_account_locator("301100").unwrap().to_string(),
        "301100301101"
    );
    assert!(default_asset_account_locator("301101").is_err());
}

#[derive(Clone, Copy, Deserialize)]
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
    let intent = registration_intent(request, public_key)?;
    let domain = (intent.chain_id, intent.genesis, intent.valid_from_height);
    let pending = SignedUcaRegistrationV1 {
        intent,
        public_key: public_key.to_vec(),
        signature: Vec::new(),
        origin_claim: None,
    };
    let message = registration_transcript_v1(&pending, domain.0, domain.1, domain.2)?;
    Ok((
        pending,
        SigningRequest {
            context: REGISTRATION_CONTEXT_V1,
            message,
        },
    ))
}

fn registration_intent(
    request: RegistrationRequest,
    public_key: &[u8],
) -> Result<UcaRegistrationIntentV1> {
    let primary_key_ref = checked_key_ref(public_key)?;
    let mut identity = String::from("uca:");
    for byte in primary_key_ref {
        use std::fmt::Write;
        write!(&mut identity, "{byte:02x}")?;
    }
    Ok(UcaRegistrationIntentV1 {
        chain_id: request.chain_id,
        genesis: request.genesis,
        identity: UcaIdentityIdV1::new(&identity).map_err(anyhow::Error::msg)?,
        primary_key_ref,
        valid_from_height: request.valid_from_height,
        valid_until_height: request.valid_until_height,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstEnrollmentRequest {
    pub registration: RegistrationRequest,
    pub application: [u8; 32],
    pub service: [u8; 32],
    pub expires_at_height: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FounderEnrollmentRequest {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub receiving_account: AccountId,
    pub receiving_public_key: Vec<u8>,
    pub treasury_account: AccountId,
}

/// H1 is the only founder signing window. The economic genesis rules add the
/// founder's local NOVOCHAT grant to the same finalized enrollment.
pub fn founder_enrollment_request(
    request: FounderEnrollmentRequest,
    root_public_key: &[u8],
    device_public_key: &[u8],
) -> Result<PaidEnrollmentRequest> {
    let registration = RegistrationRequest {
        chain_id: request.chain_id,
        genesis: request.genesis,
        valid_from_height: 1,
        valid_until_height: 2,
    };
    let identity = registration_intent(registration, root_public_key)?.identity;
    let scope = ApplicationGrantSelectorV1::novonet_self_device(
        request.chain_id,
        request.genesis,
        identity,
        device_public_key,
    );
    Ok(PaidEnrollmentRequest {
        first_enrollment: FirstEnrollmentRequest {
            registration,
            application: scope.application,
            service: scope.service,
            expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
        },
        root_public_key: root_public_key.to_vec(),
        device_public_key: device_public_key.to_vec(),
        treasury_account: request.treasury_account,
        receiving_public_key: request.receiving_public_key,
        founder_asset_account: Some(request.receiving_account),
        sponsor: None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaidEnrollmentRequest {
    pub first_enrollment: FirstEnrollmentRequest,
    pub root_public_key: Vec<u8>,
    pub device_public_key: Vec<u8>,
    pub treasury_account: AccountId,
    pub receiving_public_key: Vec<u8>,
    pub founder_asset_account: Option<AccountId>,
    pub sponsor: Option<EnrollmentSponsorIntent>,
}

#[derive(Serialize)]
pub struct PaidEnrollmentSigningRequests {
    pub root: SigningRequest,
    pub device: SigningRequest,
    pub receiving: SigningRequest,
    pub sponsor: Option<SigningRequest>,
}

pub fn prepare_paid_enrollment(
    request: PaidEnrollmentRequest,
) -> Result<(SignedUcaFirstEnrollmentV1, PaidEnrollmentSigningRequests)> {
    let registration = request.first_enrollment.registration;
    if request.founder_asset_account.is_some() {
        ensure!(
            registration.valid_from_height == 1
                && registration.valid_until_height == 2
                && request.sponsor.is_none(),
            "founder enrollment requires exactly the first block and no fee"
        );
    } else {
        ensure!(
            registration.valid_from_height >= 2,
            "ordinary enrollment starts after genesis founder"
        );
    }
    let (first, _) = prepare_first_enrollment(
        request.first_enrollment,
        &request.root_public_key,
        &request.device_public_key,
    )?;
    let binding = SignedEconomicEnrollmentV1::binding(
        &first,
        &request.receiving_public_key,
        request.founder_asset_account,
    )?;
    binding.check_asset_roles(request.treasury_account, request.sponsor)?;
    let command =
        SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, request.treasury_account)?;
    let sponsor = request
        .sponsor
        .map(|intent| -> Result<SigningRequest> {
            Ok(SigningRequest {
                context: ENROLLMENT_SPONSOR_CONTEXT,
                message: intent.signing_bytes(&binding)?,
            })
        })
        .transpose()?;
    Ok((
        first,
        PaidEnrollmentSigningRequests {
            root: SigningRequest {
                context: FIRST_ENROLLMENT_ROOT_CONTEXT,
                message: command.clone(),
            },
            device: SigningRequest {
                context: FIRST_ENROLLMENT_DEVICE_CONTEXT,
                message: command,
            },
            receiving: SigningRequest {
                context: ENROLLMENT_RECEIVING_CONTEXT,
                message: binding.signing_bytes()?,
            },
            sponsor,
        },
    ))
}

pub fn encode_paid_enrollment(
    request: PaidEnrollmentRequest,
    root_signature: Vec<u8>,
    device_signature: Vec<u8>,
    receiving_signature: Vec<u8>,
    sponsor: Option<SignedEnrollmentSponsorV1>,
) -> Result<Vec<u8>> {
    ensure!(
        sponsor.as_ref().map(|sponsor| sponsor.intent) == request.sponsor,
        "supplied sponsor does not match the fee authorization prepared by the SDK"
    );
    let treasury_account = request.treasury_account;
    let founder_asset_account = request.founder_asset_account;
    let receiving_public_key = request.receiving_public_key.clone();
    let (mut first, _) = prepare_paid_enrollment(request)?;
    first.root_signature = root_signature;
    first.device_signature = device_signature;
    Ok(SignedEconomicEnrollmentV1 {
        first_enrollment: first.encode()?,
        treasury_account,
        founder_asset_account,
        receiving_public_key,
        receiving_signature,
        sponsor,
    }
    .encode()?)
}

/// The host supplies the two signatures and encodes one enrollment command.
pub fn prepare_first_enrollment(
    request: FirstEnrollmentRequest,
    root_public_key: &[u8],
    device_public_key: &[u8],
) -> Result<(SignedUcaFirstEnrollmentV1, [SigningRequest; 2])> {
    let registration = registration_intent(request.registration, root_public_key)?;
    let domain = (
        registration.chain_id,
        registration.genesis,
        registration.valid_from_height,
    );
    let device_scope = first_enrollment_selector(
        domain.0,
        domain.1,
        registration.identity.clone(),
        request.application,
        request.service,
        device_public_key,
    )?;
    let pending = SignedUcaFirstEnrollmentV1 {
        intent: UcaFirstEnrollmentIntentV1 {
            registration,
            device_scope,
            expires_at_height: request.expires_at_height,
        },
        root_public_key: root_public_key.to_vec(),
        device_public_key: device_public_key.to_vec(),
        root_signature: Vec::new(),
        device_signature: Vec::new(),
    };
    let message = first_enrollment_transcript(&pending, domain.0, domain.1, domain.2)?;
    Ok((
        pending,
        [
            SigningRequest {
                context: FIRST_ENROLLMENT_ROOT_CONTEXT,
                message: message.clone(),
            },
            SigningRequest {
                context: FIRST_ENROLLMENT_DEVICE_CONTEXT,
                message,
            },
        ],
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

/// Construct the NOVOCHAT authorization selector using the service identity
/// authenticated under the host's existing product trust policy and the device
/// key used for the login challenge. Query and proof callers reuse this selector.
pub fn novochat_device_selector(
    chain_id: u64,
    genesis: [u8; 32],
    identity: UcaIdentityIdV1,
    authenticated_service_public_key: &[u8],
    device_public_key: &[u8],
) -> Result<ApplicationGrantSelectorV1> {
    let selector = ApplicationGrantSelectorV1 {
        chain_id,
        genesis,
        identity,
        application: novochat_application_id_v1(),
        service: checked_key_ref(authenticated_service_public_key)?,
        device: checked_key_ref(device_public_key)?,
    };
    selector.validate()?;
    Ok(selector)
}

/// Form the owner's local NOVOCHAT scope for UCA V2 enrollment and login.
pub fn novochat_local_device_selector(
    chain_id: u64,
    genesis: [u8; 32],
    identity: UcaIdentityIdV1,
    device_public_key: &[u8],
) -> Result<ApplicationGrantSelectorV1> {
    ensure!(
        device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
        "invalid ML-DSA-65 device key"
    );
    let selector = ApplicationGrantSelectorV1::novochat_self_device(
        chain_id,
        genesis,
        identity,
        device_public_key,
    );
    selector.validate()?;
    Ok(selector)
}

fn checked_key_ref(public_key: &[u8]) -> Result<[u8; 32]> {
    ensure!(
        public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
        "invalid ML-DSA-65 public key"
    );
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, public_key);
    Ok(reference.as_slice().try_into()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_enrollment_builds_one_message_for_both_signing_contexts() -> Result<()> {
        let request = || FirstEnrollmentRequest {
            registration: RegistrationRequest {
                chain_id: 17,
                genesis: [7; 32],
                valid_from_height: 21,
                valid_until_height: 28,
            },
            application: novochat_application_id_v1(),
            service: [3; 32],
            expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
        };
        let root = [1; MLDSA65_PUBLIC_KEY_BYTES];
        let device = [2; MLDSA65_PUBLIC_KEY_BYTES];
        let (pending, [root_request, device_request]) =
            prepare_first_enrollment(request(), &root, &device)?;
        assert_eq!(root_request.message, pending.intent.signing_bytes()?);
        assert_eq!(root_request.message, device_request.message);
        assert_ne!(root_request.context, device_request.context);
        assert_eq!(
            pending.intent.device_scope.device,
            checked_key_ref(&device)?
        );
        let (_, registration_request) = prepare_registration(request().registration, &root)?;
        assert_ne!(registration_request.message, root_request.message);
        assert!(prepare_first_enrollment(request(), &root, &root).is_err());
        assert!(prepare_first_enrollment(request(), &root, &[]).is_err());

        let self_device = ApplicationGrantSelectorV1::novonet_self_device(
            17,
            [7; 32],
            pending.intent.registration.identity,
            &device,
        );
        let mut mixed_scope = request();
        mixed_scope.application = self_device.application;
        assert!(prepare_first_enrollment(mixed_scope, &root, &device).is_err());
        let mut novonet = request();
        novonet.application = self_device.application;
        novonet.service = self_device.service;
        let (pending, _) = prepare_first_enrollment(novonet, &root, &device)?;
        assert_eq!(pending.intent.device_scope, self_device);
        Ok(())
    }

    #[test]
    fn novochat_scope_binds_the_service_and_device_keys() -> Result<()> {
        let identity =
            UcaIdentityIdV1::new(&format!("uca:{}", "1".repeat(64))).map_err(anyhow::Error::msg)?;
        let service_key = [1; MLDSA65_PUBLIC_KEY_BYTES];
        let device_key = [2; MLDSA65_PUBLIC_KEY_BYTES];
        let selector =
            novochat_device_selector(1, [3; 32], identity.clone(), &service_key, &device_key)?;
        let application = selector
            .application
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(
            application,
            "4188ccca2801ce6d05865157e270ccfd8aa580e25a619c8dd35da1a881313ab1"
        );
        assert_eq!(selector.service, checked_key_ref(&service_key)?);
        assert_eq!(selector.device, checked_key_ref(&device_key)?);
        let other_service =
            novochat_device_selector(1, [3; 32], identity.clone(), &device_key, &device_key)?;
        assert_ne!(selector.grant_id()?, other_service.grant_id()?);
        assert!(novochat_device_selector(1, [3; 32], identity, &[], &device_key).is_err());
        Ok(())
    }
}
