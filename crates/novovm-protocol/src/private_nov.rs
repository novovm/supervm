//! Public inputs for an independent proof of a private NOV payment.
//! A transcript digest authenticates neither the anchor nor the proof.
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{native_query::AccountId, uca_spend::AssetSpendIntentV3};

pub const NOV_VIEWING_KEY_CONTEXT_V1: &[u8] = b"NOVOVM/asset/NOV-viewing-key/v1";
const VIEWING_KEY_HEADER: &[u8; 5] = b"NVVK\x01";
pub const PRIVATE_NOV_SPEND_CONTEXT_V1: &[u8] = b"NOVOVM/asset/NOV-private-spend/v1";
const PUBLIC_INPUT_DOMAIN: &[u8] = b"NOVOVM/asset/private-payment-public-inputs/v1\0";
const NOTE_DOMAIN: &[u8] = b"NOVOVM/private-note/v1\0";
const OWNER_DOMAIN: &[u8] = b"NOVOVM/private-note-owner/v1\0";
const RECOVERY_DOMAIN: &[u8] = b"NOVOVM/private-recovery/v1\0";
const MAX_INPUTS: usize = 32;
const MAX_OUTPUTS: usize = 16;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PrivateNovInputError {
    #[error("invalid private NOV chain, anchor or execution policy")]
    Domain,
    #[error("invalid or repeated private NOV nullifier or output")]
    Shape,
    #[error("private NOV authorization must be for a NOV payment on this chain")]
    Payment,
    #[error("invalid private NOV note opening or recovery payload")]
    Note,
    #[error("invalid NOV viewing key or account authorization epoch")]
    ViewingKey,
}

/// A receiving account's authorization for a viewing key. The signature
/// must be verified against the current account controller at a trusted root.
pub struct NovViewingKeyClaimV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub account: AccountId,
    pub authorization_epoch: u64,
    pub viewing_public_key: [u8; 32],
}

impl NovViewingKeyClaimV1 {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, PrivateNovInputError> {
        if self.chain_id == 0 || self.genesis == [0; 32] {
            return Err(PrivateNovInputError::Domain);
        }
        if self.authorization_epoch == 0 || self.viewing_public_key == [0; 32] {
            return Err(PrivateNovInputError::ViewingKey);
        }
        let account = self.account.as_bytes();
        let mut bytes =
            Vec::with_capacity(VIEWING_KEY_HEADER.len() + 8 + 32 + 1 + account.len() + 8 + 32);
        bytes.extend_from_slice(VIEWING_KEY_HEADER);
        bytes.extend_from_slice(&self.chain_id.to_be_bytes());
        bytes.extend_from_slice(&self.genesis);
        bytes.push(account.len() as u8);
        bytes.extend_from_slice(account);
        bytes.extend_from_slice(&self.authorization_epoch.to_be_bytes());
        bytes.extend_from_slice(&self.viewing_public_key);
        Ok(bytes)
    }
}

/// The commitment hides the note. The ciphertext digest binds the recovery
/// payload to that same output. The proof must check the note opening and
/// recipient independently of this public structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateNovOutputV1 {
    pub note_commitment: [u8; 32],
    pub recovery_ciphertext_digest: [u8; 32],
}

/// Wallet-only note data. The sender must use an independently generated
/// secret blinding value for each output. Never publish the opening.
pub struct PrivateNovNoteOpeningV1 {
    pub owner: AccountId,
    pub amount: u128,
    pub blinding: [u8; 32],
}

impl PrivateNovNoteOpeningV1 {
    /// Hidden owner reference used by the note commitment and spend circuit.
    pub fn owner_reference(&self) -> [u8; 32] {
        let owner = self.owner.as_bytes();
        let mut hash = Sha256::new();
        hash.update(OWNER_DOMAIN);
        hash.update([owner.len() as u8]);
        hash.update(owner);
        hash.finalize().into()
    }

    /// Derive the public output from its opening and exact ciphertext bytes.
    /// This binds already-encrypted bytes. Decryption and authentication are
    /// the receiving wallet's responsibility.
    pub fn output(
        &self,
        chain_id: u64,
        genesis: &[u8; 32],
        recovery_ciphertext: &[u8],
    ) -> Result<PrivateNovOutputV1, PrivateNovInputError> {
        if chain_id == 0 || *genesis == [0; 32] {
            return Err(PrivateNovInputError::Domain);
        }
        if self.blinding == [0; 32] || recovery_ciphertext.is_empty() {
            return Err(PrivateNovInputError::Note);
        }

        let mut recovery = Sha256::new();
        recovery.update(RECOVERY_DOMAIN);
        recovery.update(recovery_ciphertext);
        let recovery_ciphertext_digest: [u8; 32] = recovery.finalize().into();

        let mut note = Sha256::new();
        note.update(NOTE_DOMAIN);
        note.update(chain_id.to_be_bytes());
        note.update(genesis);
        note.update(self.owner_reference());
        note.update(self.amount.to_be_bytes());
        note.update(self.blinding);
        note.update(recovery_ciphertext_digest);
        Ok(PrivateNovOutputV1 {
            note_commitment: note.finalize().into(),
            recovery_ciphertext_digest,
        })
    }
}

/// No stable account ID, signing key, amount, fee or per-account nonce is a
/// public input. Consensus must authenticate the anchor and enforce freshness,
/// current authorization and nullifier uniqueness against the current parent.
pub struct PrivateNovPublicInputsV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub anchor_height: u64,
    pub anchor_block_hash: [u8; 32],
    pub anchor_state_root: [u8; 32],
    pub effect_contract: [u8; 32],
    pub nullifiers: Vec<[u8; 32]>,
    pub outputs: Vec<PrivateNovOutputV1>,
}

impl PrivateNovPublicInputsV1 {
    /// Canonical public-input digest for the prover and verifier. Order is
    /// significant. Counts are encoded as u8 after checking protocol bounds.
    pub fn digest(&self) -> Result<[u8; 32], PrivateNovInputError> {
        if self.chain_id == 0
            || self.genesis == [0; 32]
            || self.anchor_block_hash == [0; 32]
            || self.anchor_state_root == [0; 32]
            || self.effect_contract == [0; 32]
        {
            return Err(PrivateNovInputError::Domain);
        }
        if !(1..=MAX_INPUTS).contains(&self.nullifiers.len())
            || !(1..=MAX_OUTPUTS).contains(&self.outputs.len())
        {
            return Err(PrivateNovInputError::Shape);
        }
        let mut hash = Sha256::new();
        hash.update(PUBLIC_INPUT_DOMAIN);
        hash.update(self.chain_id.to_be_bytes());
        hash.update(self.genesis);
        hash.update(self.anchor_height.to_be_bytes());
        hash.update(self.anchor_block_hash);
        hash.update(self.anchor_state_root);
        hash.update(self.effect_contract);
        hash.update([self.nullifiers.len() as u8]);
        for (index, nullifier) in self.nullifiers.iter().enumerate() {
            if *nullifier == [0; 32] || self.nullifiers[..index].contains(nullifier) {
                return Err(PrivateNovInputError::Shape);
            }
            hash.update(nullifier);
        }
        hash.update([self.outputs.len() as u8]);
        for (index, output) in self.outputs.iter().enumerate() {
            if output.note_commitment == [0; 32]
                || output.recovery_ciphertext_digest == [0; 32]
                || self.outputs[..index]
                    .iter()
                    .any(|prior| prior.note_commitment == output.note_commitment)
            {
                return Err(PrivateNovInputError::Shape);
            }
            hash.update(output.note_commitment);
            hash.update(output.recovery_ciphertext_digest);
        }
        Ok(hash.finalize().into())
    }

    /// Witness-only message under PRIVATE_NOV_SPEND_CONTEXT_V1. A prover must
    /// verify ML-DSA-65 over these exact bytes and enforce that the hidden intent
    /// matches the note transition before exposing the public digest.
    pub fn private_signing_bytes(
        &self,
        intent: &AssetSpendIntentV3,
    ) -> Result<Vec<u8>, PrivateNovInputError> {
        if intent.chain_id != self.chain_id
            || intent.genesis != self.genesis
            || intent.amount == 0
            || intent.authority_update.is_some()
            || intent.recipient_creation.is_some()
        {
            return Err(PrivateNovInputError::Payment);
        }
        let mut bytes = intent
            .signing_bytes()
            .map_err(|_| PrivateNovInputError::Payment)?;
        bytes.extend_from_slice(&self.digest()?);
        Ok(bytes)
    }
}
