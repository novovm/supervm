//! Signed request to attach a concrete NOV account to a UCA receiving purpose.
use crate::{
    native_query::{AccountId, UcaIdentityIdV1},
    uca_application::MAX_COMMAND_WINDOW,
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const OWNER_SIGNATURE_CONTEXT_V1: &[u8] = b"NOVOVM/UCA/receiving/v1/identity-owner";
pub const ACCOUNT_SIGNATURE_CONTEXT_V1: &[u8] = b"NOVOVM/UCA/receiving/v1/account-controller";
const MAGIC: &[u8; 6] = b"NURB\x01\x41";
const MAX_INTENT_BYTES: usize = 512;
const SIGNER_BYTES: usize = MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES;
pub const MAX_SIGNED_RECEIVING_BINDING_BYTES: usize =
    MAGIC.len() + 2 + MAX_INTENT_BYTES + 2 * SIGNER_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceivingPurposeV1 {
    Wallet,
    NodeService,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceivingBindingIntentV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: UcaIdentityIdV1,
    pub account: AccountId,
    pub purpose: ReceivingPurposeV1,
    pub owner_key_ref: [u8; 32],
    pub controller_key_ref: [u8; 32],
    pub account_epoch: u64,
    pub expected_revision: u64,
    pub valid_from_height: u64,
    pub valid_until_height: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid NOV receiving binding framing or intent")]
pub struct ReceivingBindingEncodingError;

type Result<T> = std::result::Result<T, ReceivingBindingEncodingError>;

impl ReceivingBindingIntentV1 {
    fn encoded(&self) -> Result<Vec<u8>> {
        if self.chain_id == 0
            || self.genesis == [0; 32]
            || self.account.as_bytes().iter().all(|&byte| byte == 0)
            || self.owner_key_ref == [0; 32]
            || self.controller_key_ref == [0; 32]
            || self.account_epoch == 0
            || self.expected_revision == u64::MAX
            || self.valid_from_height == 0
            || !(1..=MAX_COMMAND_WINDOW).contains(
                &self
                    .valid_until_height
                    .saturating_sub(self.valid_from_height),
            )
        {
            return Err(ReceivingBindingEncodingError);
        }
        let bytes = postcard::to_allocvec(self).map_err(|_| ReceivingBindingEncodingError)?;
        if bytes.len() > MAX_INTENT_BYTES {
            return Err(ReceivingBindingEncodingError);
        }
        Ok(bytes)
    }

    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        let intent = self.encoded()?;
        let mut bytes = Vec::with_capacity(MAGIC.len() + intent.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&intent);
        Ok(bytes)
    }

    /// Stable across new randomized signatures over the same reviewed intent.
    pub fn command_id(&self) -> Result<[u8; 32]> {
        let mut digest = Sha256::new();
        digest.update(b"NOVOVM/UCA/receiving-command/v1\0");
        digest.update(self.signing_bytes()?);
        Ok(digest.finalize().into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivingSignatureV1 {
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

impl ReceivingSignatureV1 {
    fn encode_into(&self, output: &mut Vec<u8>) -> Result<()> {
        if self.public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.signature.len() != MLDSA65_SIGNATURE_BYTES
        {
            return Err(ReceivingBindingEncodingError);
        }
        output.extend_from_slice(&self.public_key);
        output.extend_from_slice(&self.signature);
        Ok(())
    }

    fn decode(bytes: &[u8]) -> Self {
        let (public_key, signature) = bytes.split_at(MLDSA65_PUBLIC_KEY_BYTES);
        Self {
            public_key: public_key.to_vec(),
            signature: signature.to_vec(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedReceivingBindingV1 {
    pub intent: ReceivingBindingIntentV1,
    pub owner: ReceivingSignatureV1,
    pub controller: ReceivingSignatureV1,
}

impl SignedReceivingBindingV1 {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let intent = self.intent.encoded()?;
        let mut bytes = Vec::with_capacity(MAGIC.len() + 2 + intent.len() + 2 * SIGNER_BYTES);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&(intent.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&intent);
        self.owner.encode_into(&mut bytes)?;
        self.controller.encode_into(&mut bytes)?;
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < MAGIC.len() + 2
            || bytes.len() > MAX_SIGNED_RECEIVING_BINDING_BYTES
            || !bytes.starts_with(MAGIC)
        {
            return Err(ReceivingBindingEncodingError);
        }
        let mut rest = &bytes[MAGIC.len()..];
        let intent_len = usize::from(u16::from_be_bytes([rest[0], rest[1]]));
        rest = &rest[2..];
        if !(1..=MAX_INTENT_BYTES).contains(&intent_len)
            || rest.len() != intent_len + 2 * SIGNER_BYTES
        {
            return Err(ReceivingBindingEncodingError);
        }
        let (encoded_intent, signatures) = rest.split_at(intent_len);
        let (intent, tail): (ReceivingBindingIntentV1, _) =
            postcard::take_from_bytes(encoded_intent).map_err(|_| ReceivingBindingEncodingError)?;
        if !tail.is_empty() || intent.encoded()? != encoded_intent {
            return Err(ReceivingBindingEncodingError);
        }
        let (owner, controller) = signatures.split_at(SIGNER_BYTES);
        Ok(Self {
            intent,
            owner: ReceivingSignatureV1::decode(owner),
            controller: ReceivingSignatureV1::decode(controller),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiving_binding_round_trip_and_intent_id() {
        let mut binding = SignedReceivingBindingV1 {
            intent: ReceivingBindingIntentV1 {
                chain_id: 10,
                genesis: [1; 32],
                identity: UcaIdentityIdV1::new("uca:owner").unwrap(),
                account: AccountId::Bytes32([2; 32]),
                purpose: ReceivingPurposeV1::NodeService,
                owner_key_ref: [3; 32],
                controller_key_ref: [4; 32],
                account_epoch: 2,
                expected_revision: 1,
                valid_from_height: 40,
                valid_until_height: 44,
            },
            owner: ReceivingSignatureV1 {
                public_key: vec![5; MLDSA65_PUBLIC_KEY_BYTES],
                signature: vec![6; MLDSA65_SIGNATURE_BYTES],
            },
            controller: ReceivingSignatureV1 {
                public_key: vec![7; MLDSA65_PUBLIC_KEY_BYTES],
                signature: vec![8; MLDSA65_SIGNATURE_BYTES],
            },
        };
        let wire = binding.encode().unwrap();
        assert_eq!(SignedReceivingBindingV1::decode(&wire).unwrap(), binding);
        assert!(SignedReceivingBindingV1::decode(&wire[..wire.len() - 1]).is_err());
        let original_id = binding.intent.command_id().unwrap();
        binding.owner.signature[0] ^= 1;
        assert_eq!(binding.intent.command_id().unwrap(), original_id);
        binding.intent.purpose = ReceivingPurposeV1::Wallet;
        assert_ne!(binding.intent.command_id().unwrap(), original_id);
        binding.intent.valid_until_height = binding.intent.valid_from_height;
        assert!(binding.encode().is_err());
    }
}
