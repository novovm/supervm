//! One post-genesis UCA enrollment command. Both holders sign the same intent.
use crate::{
    uca_application::{
        ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
    },
    uca_registration::{RegistrationCommand, SignedUcaRegistrationV1, UcaRegistrationIntentV1},
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAGIC: &[u8; 6] = b"NUIR\x04\x41";
const MAX_INTENT: usize = 640;
const HEADER: usize = MAGIC.len() + 2;
const AUTHENTICATION: usize = 2 * (MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES);
pub const MAX_FIRST_ENROLLMENT_BYTES: usize = HEADER + MAX_INTENT + AUTHENTICATION;
pub const FIRST_ENROLLMENT_ROOT_CONTEXT: &[u8] = b"NOVOVM/UCA/first-enrollment/root/v1";
pub const FIRST_ENROLLMENT_DEVICE_CONTEXT: &[u8] = b"NOVOVM/UCA/first-enrollment/device/v1";

pub fn is_first_enrollment(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// Decode only the intake fields. Authorization and feature activation belong to the node.
pub fn decode_registration_intake(
    bytes: &[u8],
) -> Result<(UcaRegistrationIntentV1, Option<RegistrationCommand>)> {
    if let Some(first) = decode_first_enrollment(bytes)? {
        return Ok((first.intent.registration, None));
    }
    let (signed, command) =
        SignedUcaRegistrationV1::decode_command(bytes).map_err(|_| EnrollmentEncodingError)?;
    Ok((signed.intent, Some(command)))
}

/// Unwrap the existing signed first enrollment without discarding its device.
/// Only execution and a finalized state check establish the grant.
pub fn decode_first_enrollment(bytes: &[u8]) -> Result<Option<SignedUcaFirstEnrollmentV1>> {
    if is_first_enrollment(bytes) {
        return SignedUcaFirstEnrollmentV1::decode(bytes).map(Some);
    }
    use crate::native_economics::{is_economic_enrollment, SignedEconomicEnrollmentV1};
    let bytes = if crate::native_economics::reward::packet::is_packet(bytes) {
        crate::native_economics::reward::packet::decode(bytes)
            .map_err(|_| EnrollmentEncodingError)?
            .request
    } else {
        bytes
    };
    if is_economic_enrollment(bytes) {
        let signed =
            SignedEconomicEnrollmentV1::decode(bytes).map_err(|_| EnrollmentEncodingError)?;
        let (first, _) = signed.check_shape().map_err(|_| EnrollmentEncodingError)?;
        return Ok(Some(first));
    }
    Ok(None)
}

#[derive(Debug, Error)]
#[error("invalid UCA first enrollment encoding or scope")]
pub struct EnrollmentEncodingError;
type Result<T> = std::result::Result<T, EnrollmentEncodingError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaFirstEnrollmentIntentV1 {
    pub registration: UcaRegistrationIntentV1,
    pub device_scope: ApplicationGrantSelectorV1,
    /// Uses the existing application authority expiry semantics, including no expiry.
    pub expires_at_height: u64,
}

impl UcaFirstEnrollmentIntentV1 {
    /// Only the enrollment transaction authorizes this derived state transition.
    pub fn first_grant(&self) -> Result<ApplicationGrantIntentV1> {
        let owner = &self.registration;
        let selector = &self.device_scope;
        owner.signing_bytes().map_err(|_| EnrollmentEncodingError)?;
        if selector.chain_id != owner.chain_id
            || selector.genesis != owner.genesis
            || selector.identity != owner.identity
            || selector.device == owner.primary_key_ref
        {
            return Err(EnrollmentEncodingError);
        }
        let grant = ApplicationGrantIntentV1 {
            selector: selector.clone(),
            issuer_key_ref: owner.primary_key_ref,
            expected_revision: 0,
            valid_from_height: owner.valid_from_height,
            valid_until_height: owner.valid_until_height,
            action: ApplicationGrantActionV1::Authorize {
                not_before_height: owner.valid_from_height,
                expires_at_height: self.expires_at_height,
            },
        };
        grant.validate().map_err(|_| EnrollmentEncodingError)?;
        Ok(grant)
    }

    /// The economic genesis enrollment includes the device's network scope.
    /// The same signed input commits its device key, chosen scope and expiry.
    /// The founder also receives the local NOVOCHAT scope from the same action.
    pub fn economic_device_grants(
        &self,
        device_public_key: &[u8],
        founder: bool,
    ) -> Result<Vec<ApplicationGrantIntentV1>> {
        use crate::uca_application::{novochat_application_id_v1, APPLICATION_GRANT_NO_EXPIRY};

        let declared = self.first_grant()?;
        let owner = &self.registration;
        let identity = owner.identity.clone();
        let network = ApplicationGrantSelectorV1::novonet_self_device(
            owner.chain_id,
            owner.genesis,
            identity.clone(),
            device_public_key,
        );
        let mut grants = vec![declared.clone()];
        if declared.selector != network {
            grants.push(ApplicationGrantIntentV1 {
                selector: network,
                action: ApplicationGrantActionV1::Authorize {
                    not_before_height: owner.valid_from_height,
                    expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
                },
                ..declared.clone()
            });
        }
        if founder || declared.selector.application == novochat_application_id_v1() {
            let chat = ApplicationGrantSelectorV1::novochat_self_device(
                owner.chain_id,
                owner.genesis,
                identity,
                device_public_key,
            );
            if declared.selector != chat {
                grants.push(ApplicationGrantIntentV1 {
                    selector: chat,
                    ..declared
                });
            }
        }
        for grant in &grants {
            grant.validate().map_err(|_| EnrollmentEncodingError)?;
        }
        Ok(grants)
    }

    fn encoded(&self) -> Result<Vec<u8>> {
        self.first_grant()?;
        let bytes = postcard::to_allocvec(self).map_err(|_| EnrollmentEncodingError)?;
        if bytes.len() > MAX_INTENT {
            return Err(EnrollmentEncodingError);
        }
        Ok(bytes)
    }

    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(self.encoded()?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedUcaFirstEnrollmentV1 {
    pub intent: UcaFirstEnrollmentIntentV1,
    pub root_public_key: Vec<u8>,
    pub device_public_key: Vec<u8>,
    pub root_signature: Vec<u8>,
    pub device_signature: Vec<u8>,
}

impl SignedUcaFirstEnrollmentV1 {
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.root_public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.device_public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.root_public_key == self.device_public_key
            || self.root_signature.len() != MLDSA65_SIGNATURE_BYTES
            || self.device_signature.len() != MLDSA65_SIGNATURE_BYTES
        {
            return Err(EnrollmentEncodingError);
        }
        let intent = self.intent.encoded()?;
        let mut bytes = Vec::with_capacity(HEADER + intent.len() + AUTHENTICATION);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&(intent.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&intent);
        bytes.extend_from_slice(&self.root_public_key);
        bytes.extend_from_slice(&self.device_public_key);
        bytes.extend_from_slice(&self.root_signature);
        bytes.extend_from_slice(&self.device_signature);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if !(HEADER + 1 + AUTHENTICATION..=MAX_FIRST_ENROLLMENT_BYTES).contains(&bytes.len())
            || !is_first_enrollment(bytes)
        {
            return Err(EnrollmentEncodingError);
        }
        let count = usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
        let end = HEADER + count;
        if count == 0 || count > MAX_INTENT || bytes.len() != end + AUTHENTICATION {
            return Err(EnrollmentEncodingError);
        }
        let intent: UcaFirstEnrollmentIntentV1 =
            postcard::from_bytes(&bytes[HEADER..end]).map_err(|_| EnrollmentEncodingError)?;
        if intent.encoded()? != bytes[HEADER..end] {
            return Err(EnrollmentEncodingError);
        }
        let (root, rest) = bytes[end..].split_at(MLDSA65_PUBLIC_KEY_BYTES);
        let (device, rest) = rest.split_at(MLDSA65_PUBLIC_KEY_BYTES);
        let (root_signature, device_signature) = rest.split_at(MLDSA65_SIGNATURE_BYTES);
        if root == device {
            return Err(EnrollmentEncodingError);
        }
        Ok(Self {
            intent,
            root_public_key: root.to_vec(),
            device_public_key: device.to_vec(),
            root_signature: root_signature.to_vec(),
            device_signature: device_signature.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{native_query::UcaIdentityIdV1, uca_application::APPLICATION_GRANT_NO_EXPIRY};

    #[test]
    fn one_command_binds_first_device_and_purpose() -> Result<()> {
        let identity = UcaIdentityIdV1::new("uca:fixture").unwrap();
        let mut signed = SignedUcaFirstEnrollmentV1 {
            intent: UcaFirstEnrollmentIntentV1 {
                registration: UcaRegistrationIntentV1 {
                    chain_id: 17,
                    genesis: [7; 32],
                    identity: identity.clone(),
                    primary_key_ref: [1; 32],
                    valid_from_height: 21,
                    valid_until_height: 28,
                },
                device_scope: ApplicationGrantSelectorV1 {
                    chain_id: 17,
                    genesis: [7; 32],
                    identity,
                    application: [2; 32],
                    service: [3; 32],
                    device: [4; 32],
                },
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
            },
            root_public_key: vec![5; MLDSA65_PUBLIC_KEY_BYTES],
            device_public_key: vec![6; MLDSA65_PUBLIC_KEY_BYTES],
            root_signature: vec![7; MLDSA65_SIGNATURE_BYTES],
            device_signature: vec![8; MLDSA65_SIGNATURE_BYTES],
        };
        let wire = signed.encode()?;
        assert_eq!(SignedUcaFirstEnrollmentV1::decode(&wire)?, signed);
        assert!(crate::uca_registration::SignedUcaRegistrationV1::decode(&wire).is_err());
        assert!(SignedUcaFirstEnrollmentV1::decode(&wire[..wire.len() - 1]).is_err());
        let message = signed.intent.signing_bytes()?;
        signed.intent.device_scope.application[0] ^= 1;
        assert_ne!(message, signed.intent.signing_bytes()?);
        signed.intent.device_scope.application[0] ^= 1;
        signed.intent.device_scope.service[0] ^= 1;
        assert_ne!(message, signed.intent.signing_bytes()?);
        signed.intent.device_scope.service[0] ^= 1;
        assert_eq!(message, signed.intent.signing_bytes()?);
        signed.intent.device_scope.chain_id += 1;
        assert!(signed.encode().is_err());
        Ok(())
    }
}
