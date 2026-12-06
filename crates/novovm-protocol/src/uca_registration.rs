//! Canonical proof of possession for a post-genesis UCA registration.
use crate::{
    native_query::UcaIdentityIdV1,
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
mod origin;
pub use origin::{
    NativeRegistrationOriginV1, UcaOriginClaimV1, UcaOriginParentV1, MAX_ORIGIN_CLAIM_BYTES,
};

pub const ORDINARY_UCA_NUMBER_MIN: u64 = 100_000_000_000;
pub const ORDINARY_UCA_NUMBER_MAX: u64 = 199_999_999_999;

pub const REGISTRATION_CONTEXT_V1: &[u8] = b"NOVOVM/UCA/identity-registration/v1";
const MAGIC: &[u8; 6] = b"NUIR\x01\x41";
const CLAIM_MAGIC: &[u8; 6] = b"NUIR\x02\x41";
const ORIGIN_MAGIC: &[u8; 6] = b"NUIR\x03\x41";
pub fn is_origin_claim(bytes: &[u8]) -> bool {
    bytes.starts_with(ORIGIN_MAGIC)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistrationCommand {
    Register,
    ClaimNumber,
    ClaimOrigin,
}
impl RegistrationCommand {
    fn magic(self) -> &'static [u8; 6] {
        match self {
            Self::Register => MAGIC,
            Self::ClaimNumber => CLAIM_MAGIC,
            Self::ClaimOrigin => ORIGIN_MAGIC,
        }
    }
    pub fn signature_context(self) -> &'static [u8] {
        match self {
            Self::Register => REGISTRATION_CONTEXT_V1,
            Self::ClaimNumber => b"NOVOVM/UCA/identity-number-claim/v1",
            Self::ClaimOrigin => b"NOVOVM/UCA/identity-origin-claim/v1",
        }
    }
}
const MAX_INTENT_BYTES: usize = 256;
pub const UCA_REGISTRATION_MAX_WINDOW: u64 = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaRegistrationIntentV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: UcaIdentityIdV1,
    pub primary_key_ref: [u8; 32],
    pub valid_from_height: u64,
    pub valid_until_height: u64,
}

#[derive(Debug, Error)]
#[error("invalid UCA registration encoding or bounds")]
pub struct RegistrationEncodingError;

type Result<T> = std::result::Result<T, RegistrationEncodingError>;

impl UcaRegistrationIntentV1 {
    fn encoded(&self) -> Result<Vec<u8>> {
        if self.chain_id == 0
            || self.genesis == [0; 32]
            || self.primary_key_ref == [0; 32]
            || self.valid_from_height == 0
            || self.valid_until_height <= self.valid_from_height
            || self.valid_until_height - self.valid_from_height > UCA_REGISTRATION_MAX_WINDOW
        {
            return Err(RegistrationEncodingError);
        }
        let bytes = postcard::to_allocvec(self).map_err(|_| RegistrationEncodingError)?;
        if bytes.len() > MAX_INTENT_BYTES {
            return Err(RegistrationEncodingError);
        }
        Ok(bytes)
    }

    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        self.signing_bytes_for(RegistrationCommand::Register)
    }
    pub fn signing_bytes_for(&self, command: RegistrationCommand) -> Result<Vec<u8>> {
        if command == RegistrationCommand::ClaimOrigin {
            return Err(RegistrationEncodingError);
        }
        let mut bytes = command.magic().to_vec();
        bytes.extend_from_slice(&self.encoded()?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedUcaRegistrationV1 {
    pub intent: UcaRegistrationIntentV1,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
    pub origin_claim: Option<UcaOriginClaimV1>,
}

impl SignedUcaRegistrationV1 {
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.encode_command(RegistrationCommand::Register)
    }
    pub fn encode_command(&self, command: RegistrationCommand) -> Result<Vec<u8>> {
        if self.public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.signature.len() != MLDSA65_SIGNATURE_BYTES
        {
            return Err(RegistrationEncodingError);
        }
        let intent = self.intent.encoded()?;
        let mut bytes = command.magic().to_vec();
        bytes.extend_from_slice(&(intent.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&intent);
        bytes.extend_from_slice(&self.public_key);
        bytes.extend_from_slice(&self.signature);
        match (command, &self.origin_claim) {
            (RegistrationCommand::ClaimOrigin, Some(claim)) => {
                bytes.extend_from_slice(&claim.encode()?)
            }
            (RegistrationCommand::Register | RegistrationCommand::ClaimNumber, None) => (),
            _ => return Err(RegistrationEncodingError),
        }
        if bytes.len() > MAX_ORIGIN_CLAIM_BYTES {
            return Err(RegistrationEncodingError);
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let (signed, command) = Self::decode_command(bytes)?;
        if command != RegistrationCommand::Register {
            return Err(RegistrationEncodingError);
        }
        Ok(signed)
    }
    pub fn decode_command(bytes: &[u8]) -> Result<(Self, RegistrationCommand)> {
        let command = if bytes.starts_with(MAGIC) {
            RegistrationCommand::Register
        } else if is_origin_claim(bytes) {
            RegistrationCommand::ClaimOrigin
        } else if bytes.starts_with(CLAIM_MAGIC) {
            RegistrationCommand::ClaimNumber
        } else {
            return Err(RegistrationEncodingError);
        };
        if bytes.len() < 8 {
            return Err(RegistrationEncodingError);
        }
        let count = usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
        let public_end = 8 + count + MLDSA65_PUBLIC_KEY_BYTES;
        if count == 0
            || count > MAX_INTENT_BYTES
            || bytes.len() < public_end + MLDSA65_SIGNATURE_BYTES
            || bytes.len() > MAX_ORIGIN_CLAIM_BYTES
        {
            return Err(RegistrationEncodingError);
        }
        let (intent, tail): (UcaRegistrationIntentV1, _) =
            postcard::take_from_bytes(&bytes[8..8 + count])
                .map_err(|_| RegistrationEncodingError)?;
        if !tail.is_empty() || intent.encoded()? != bytes[8..8 + count] {
            return Err(RegistrationEncodingError);
        }
        let signature_end = public_end + MLDSA65_SIGNATURE_BYTES;
        let origin_claim = if command == RegistrationCommand::ClaimOrigin {
            Some(UcaOriginClaimV1::decode(&bytes[signature_end..])?)
        } else {
            if bytes.len() != signature_end {
                return Err(RegistrationEncodingError);
            }
            None
        };
        Ok((
            Self {
                intent,
                public_key: bytes[8 + count..public_end].to_vec(),
                signature: bytes[public_end..signature_end].to_vec(),
                origin_claim,
            },
            command,
        ))
    }
}
