//! An account key signs its NOV receiving request with a UCA number reference.
use crate::{
    native_query::AccountId,
    uca_application::MAX_COMMAND_WINDOW,
    uca_number::UcaOriginV1,
    uca_spend::{AssetAccountCreationV2, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ACCOUNT_SIGNATURE_CONTEXT_V1: &[u8] = b"NOVOVM/UCA/receiving/v1/account-opening";
const MAGIC: &[u8; 6] = b"NURB\x01\x42";
const MAX_INTENT_BYTES: usize = 512;
const SIGNER_BYTES: usize = MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES;
pub const MAX_SIGNED_RECEIVING_BINDING_BYTES: usize =
    MAGIC.len() + 2 + MAX_INTENT_BYTES + SIGNER_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ReceivingPurposeV1 {
    Wallet = 0,
    NodeService = 1,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceivingBindingIntentV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub uca_number: UcaOriginV1,
    pub purpose: ReceivingPurposeV1,
    pub account_key_ref: [u8; 32],
    pub valid_from_height: u64,
    pub valid_until_height: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid NOV receiving binding framing or intent")]
pub struct ReceivingBindingEncodingError;

type Result<T> = std::result::Result<T, ReceivingBindingEncodingError>;

impl ReceivingBindingIntentV1 {
    /// New accounts use the ordinary native account creation contract.
    pub fn account_descriptor(&self) -> AssetAccountCreationV2 {
        AssetAccountCreationV2 {
            management_key_ref: self.account_key_ref,
            recovery_key_ref: None,
            grants: Vec::new(),
        }
    }

    pub fn account(&self) -> Result<AccountId> {
        self.account_descriptor()
            .account(self.chain_id, &self.genesis)
            .map(AccountId::Bytes32)
            .map_err(|_| ReceivingBindingEncodingError)
    }

    /// Registry identity for one account and purpose under a UCA number.
    /// Retrying in another submission window retains the same binding.
    pub fn binding_id(&self) -> Result<[u8; 32]> {
        let account = self.account()?;
        let mut digest = Sha256::new();
        digest.update(b"NOVOVM/UCA/receiving-binding/v1\0");
        digest.update(self.chain_id.to_be_bytes());
        digest.update(self.genesis);
        digest.update(self.uca_number.to_bytes());
        digest.update(account.as_bytes());
        digest.update([self.purpose as u8]);
        Ok(digest.finalize().into())
    }

    fn encoded(&self) -> Result<Vec<u8>> {
        if self.chain_id == 0
            || self.genesis == [0; 32]
            || self.account_key_ref == [0; 32]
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
pub struct SignedReceivingBindingV1 {
    pub intent: ReceivingBindingIntentV1,
    pub account_public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

impl SignedReceivingBindingV1 {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let intent = self.intent.encoded()?;
        if self.account_public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.signature.len() != MLDSA65_SIGNATURE_BYTES
        {
            return Err(ReceivingBindingEncodingError);
        }
        let mut bytes = Vec::with_capacity(MAGIC.len() + 2 + intent.len() + SIGNER_BYTES);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&(intent.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&intent);
        bytes.extend_from_slice(&self.account_public_key);
        bytes.extend_from_slice(&self.signature);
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
        if !(1..=MAX_INTENT_BYTES).contains(&intent_len) || rest.len() != intent_len + SIGNER_BYTES
        {
            return Err(ReceivingBindingEncodingError);
        }
        let (encoded_intent, signatures) = rest.split_at(intent_len);
        let (intent, tail): (ReceivingBindingIntentV1, _) =
            postcard::take_from_bytes(encoded_intent).map_err(|_| ReceivingBindingEncodingError)?;
        if !tail.is_empty() || intent.encoded()? != encoded_intent {
            return Err(ReceivingBindingEncodingError);
        }
        let (public_key, signature) = signatures.split_at(MLDSA65_PUBLIC_KEY_BYTES);
        Ok(Self {
            intent,
            account_public_key: public_key.to_vec(),
            signature: signature.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uca_receiving_number::UcaReceivingNumberV1;

    #[test]
    fn receiving_binding_round_trip_and_intent_id() {
        let mut binding = SignedReceivingBindingV1 {
            intent: ReceivingBindingIntentV1 {
                chain_id: 10,
                genesis: [1; 32],
                uca_number: UcaOriginV1 {
                    height: 20,
                    index: 1,
                },
                purpose: ReceivingPurposeV1::NodeService,
                account_key_ref: [4; 32],
                valid_from_height: 40,
                valid_until_height: 44,
            },
            account_public_key: vec![7; MLDSA65_PUBLIC_KEY_BYTES],
            signature: vec![8; MLDSA65_SIGNATURE_BYTES],
        };
        let wire = binding.encode().unwrap();
        assert_eq!(SignedReceivingBindingV1::decode(&wire).unwrap(), binding);
        assert!(SignedReceivingBindingV1::decode(&wire[..wire.len() - 1]).is_err());
        let mut surplus_signature = wire.clone();
        surplus_signature.extend_from_slice(&binding.signature);
        assert!(SignedReceivingBindingV1::decode(&surplus_signature).is_err());
        let mut withdrawn_header = wire;
        withdrawn_header[MAGIC.len() - 1] = 0x41;
        assert!(SignedReceivingBindingV1::decode(&withdrawn_header).is_err());
        let original_id = binding.intent.command_id().unwrap();
        let account = binding.intent.account().unwrap();
        binding.signature[0] ^= 1;
        assert_eq!(binding.intent.command_id().unwrap(), original_id);
        binding.intent.uca_number.index += 1;
        assert_ne!(binding.intent.command_id().unwrap(), original_id);
        assert_eq!(binding.intent.account().unwrap(), account);
        binding.intent.uca_number.index -= 1;
        binding.intent.purpose = ReceivingPurposeV1::Wallet;
        assert_ne!(binding.intent.command_id().unwrap(), original_id);
        binding.intent.valid_until_height = binding.intent.valid_from_height;
        assert!(binding.encode().is_err());
    }

    #[test]
    fn same_uca_and_purpose_keep_multiple_accounts_and_retry_ids_independent() {
        let uca_number = UcaOriginV1 {
            height: 24,
            index: 1,
        };
        let first = ReceivingBindingIntentV1 {
            chain_id: 10,
            genesis: [1; 32],
            uca_number,
            purpose: ReceivingPurposeV1::NodeService,
            account_key_ref: [2; 32],
            valid_from_height: 40,
            valid_until_height: 45,
        };
        let second = ReceivingBindingIntentV1 {
            account_key_ref: [3; 32],
            ..first.clone()
        };
        assert_ne!(first.account().unwrap(), second.account().unwrap());
        let first_id = first.binding_id().unwrap();
        assert_ne!(first_id, second.binding_id().unwrap());
        let retry = ReceivingBindingIntentV1 {
            valid_from_height: 44,
            valid_until_height: 49,
            ..first.clone()
        };
        assert_eq!(first_id, retry.binding_id().unwrap());
        assert_ne!(first.command_id().unwrap(), retry.command_id().unwrap());
        let other_number = ReceivingBindingIntentV1 {
            uca_number: UcaOriginV1 {
                index: 2,
                ..uca_number
            },
            ..first.clone()
        };
        assert_ne!(first_id, other_number.binding_id().unwrap());
        let other_use = ReceivingBindingIntentV1 {
            purpose: ReceivingPurposeV1::Wallet,
            ..first
        };
        assert_ne!(first_id, other_use.binding_id().unwrap());
        let number = |index| {
            UcaReceivingNumberV1::new(uca_number, UcaOriginV1 { height: 41, index })
                .unwrap()
                .to_string()
        };
        assert_ne!(number(0), number(1));
    }
}
