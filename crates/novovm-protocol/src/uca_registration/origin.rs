//! Owner-reviewed evidence for a pre-V8 identity's original authorization.
use super::*;
use crate::uca_number::UcaOriginV1;
use sha2::{Digest, Sha256};

// The existing durable packet maximum per transaction. Only NUIR3 can cross
// the normal 8 KiB ingress limit; the original total body bound still applies.
pub const MAX_ORIGIN_CLAIM_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UcaOriginParentV1 {
    pub height: u64,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub receipt_batch_commitment: [u8; 32],
    pub state_version: u64,
    pub decision_hash: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeRegistrationOriginV1 {
    pub intent: UcaRegistrationIntentV1,
    pub parent: UcaOriginParentV1,
    /// Present only when the original registration produced the V7 NUIE2 receipt.
    pub original_number: Option<u64>,
    pub finalized_header: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UcaOriginClaimV1 {
    pub origin: UcaOriginV1,
    /// Genesis ranks are independently recomputed from the approved initialization.
    pub registration: Option<NativeRegistrationOriginV1>,
}

impl UcaOriginClaimV1 {
    pub fn origin(&self) -> UcaOriginV1 {
        self.origin
    }

    fn validate(&self) -> Result<()> {
        match &self.registration {
            None if self.origin.height == 0 => Ok(()),
            Some(old)
                if self.origin.height > 0
                    && self.origin.index == 0
                    && old.parent.height.checked_add(1) == Some(self.origin.height)
                    && !old.finalized_header.is_empty()
                    && old.finalized_header.len() <= MAX_ORIGIN_CLAIM_BYTES =>
            {
                old.intent.encoded()?;
                Ok(())
            }
            _ => Err(RegistrationEncodingError),
        }
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let bytes = postcard::to_allocvec(self).map_err(|_| RegistrationEncodingError)?;
        if bytes.len() > MAX_ORIGIN_CLAIM_BYTES {
            return Err(RegistrationEncodingError);
        }
        Ok(bytes)
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_ORIGIN_CLAIM_BYTES {
            return Err(RegistrationEncodingError);
        }
        let (claim, tail): (Self, _) =
            postcard::take_from_bytes(bytes).map_err(|_| RegistrationEncodingError)?;
        if !tail.is_empty() || claim.encode()? != bytes {
            return Err(RegistrationEncodingError);
        }
        Ok(claim)
    }

    pub fn signing_bytes(&self, intent: &UcaRegistrationIntentV1) -> Result<Vec<u8>> {
        let mut message = ORIGIN_MAGIC.to_vec();
        let intent = intent.encoded()?;
        message.extend_from_slice(&(intent.len() as u16).to_be_bytes());
        message.extend_from_slice(&intent);
        message.extend_from_slice(&self.origin.to_bytes());
        message.extend_from_slice(&Sha256::digest(self.encode()?));
        Ok(message)
    }
}
