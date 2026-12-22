//! Public inputs for an independent proof of a private NOV payment.
//! A transcript digest authenticates neither the anchor nor the proof.
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use thiserror::Error;

use crate::{native_query::AccountId, uca_spend::AssetSpendIntentV3};

pub mod independent;
pub mod segmented;
mod transaction;
pub use transaction::check_recovery as check_private_nov_recovery_v1;
pub use transaction::PrivateNovTransactionV1;

pub const NOV_VIEWING_KEY_CONTEXT_V2: &[u8] = b"NOVOVM/asset/NOV-viewing-key/v2";
const VIEWING_KEY_HEADER: &[u8; 5] = b"NVVK\x02";
pub const PRIVATE_NOV_SPEND_CONTEXT_V1: &[u8] = b"NOVOVM/asset/NOV-private-spend/v1";
const PUBLIC_INPUT_DOMAIN: &[u8] = b"NOVOVM/asset/private-payment-public-inputs/v1\0";
const NOTE_DOMAIN: &[u8] = b"NOVOVM/private-note/v2\0";
const NULLIFIER_SEED_DOMAIN: &[u8] = b"NOVOVM/private-nullifier-seed/v1\0";
const NULLIFIER_KEY_DOMAIN: &[u8] = b"NOVOVM/private-nullifier-key/v1\0";
const NULLIFIER_DOMAIN: &[u8] = b"NOVOVM/private-note-nullifier/v1\0";
const OWNER_DOMAIN: &[u8] = b"NOVOVM/private-note-owner/v1\0";
const FEE_POLICY_DOMAIN: &[u8] = b"NOVOVM/private-payment/fee-policy/v1\0";
const RECOVERY_DOMAIN: &[u8] = b"NOVOVM/private-recovery/v1\0";
const NOTE_STATE_KEY_V1: &[u8] = b"NOVOVM/asset/private-note-state/v1\0";
const SPENT_STATE_KEY_V1: &[u8] = b"NOVOVM/asset/private-nullifier-state/v1\0";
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
    #[error("private NOV note witnesses do not match the approved payment")]
    Witness,
    #[error("private NOV amounts do not conserve value within the approved fee ceiling")]
    Value,
    #[error("invalid private NOV note opening or recovery payload")]
    Note,
    #[error("invalid NOV viewing key or account authorization epoch")]
    ViewingKey,
    #[error("private NOV input uses a different nullifier key or identifier")]
    Nullifier,
    #[error("invalid private NOV transaction encoding or size")]
    Wire,
    #[error("invalid private NOV fee policy")]
    FeePolicy,
}

/// Account state is reserved even before the corresponding payment program
/// is active. A malformed page or a foreign domain must not evade ownership.
pub const INCOME_PREFIX: &[u8] = b"nov/income/v1/";
pub const DEBIT_PREFIX: &[u8] = b"nov/account/debit/v1/";
pub const DIRECTORY_PREFIX: &[u8] = b"nov/account/directory/v3/";

pub fn is_private_account_state_key(key: &[u8]) -> bool {
    [INCOME_PREFIX, DEBIT_PREFIX, DIRECTORY_PREFIX]
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

/// Reserved even when a foreign program supplies a malformed or cross-domain key.
pub fn is_private_nov_state_key(key: &[u8]) -> bool {
    key.starts_with(NOTE_STATE_KEY_V1)
        || key.starts_with(SPENT_STATE_KEY_V1)
        || key.starts_with(crate::private_nov_b2::GRANT_PREFIX)
        || key.starts_with(crate::private_nov_b2::USED_PREFIX)
        || is_private_account_state_key(key)
}

fn private_state_key(
    domain: &[u8],
    chain_id: u64,
    genesis: &[u8; 32],
    id: &[u8; 32],
) -> Result<Vec<u8>, PrivateNovInputError> {
    if chain_id == 0 || *genesis == [0; 32] {
        return Err(PrivateNovInputError::Domain);
    }
    if *id == [0; 32] {
        return Err(PrivateNovInputError::Shape);
    }
    Ok([domain, &chain_id.to_be_bytes(), genesis, id].concat())
}

/// Native tree key for an output. Its value is precisely the 32-byte recovery
/// ciphertext digest. The note commitment is part of the key, not the value.
pub fn private_note_state_key_v1(
    chain_id: u64,
    genesis: &[u8; 32],
    commitment: &[u8; 32],
) -> Result<Vec<u8>, PrivateNovInputError> {
    private_state_key(NOTE_STATE_KEY_V1, chain_id, genesis, commitment)
}

/// The presence of any authenticated value at this key marks a spent identifier.
pub fn private_nullifier_state_key_v1(
    chain_id: u64,
    genesis: &[u8; 32],
    nullifier: &[u8; 32],
) -> Result<Vec<u8>, PrivateNovInputError> {
    private_state_key(SPENT_STATE_KEY_V1, chain_id, genesis, nullifier)
}

/// A receiving account's authorization for a viewing key. The signature
/// must be verified against the current account controller at a trusted root.
pub struct NovViewingKeyClaimV2 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub account: AccountId,
    pub authorization_epoch: u64,
    pub viewing_public_key: [u8; 32],
    pub nullifier_key_commitment: [u8; 32],
}

impl NovViewingKeyClaimV2 {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, PrivateNovInputError> {
        if self.chain_id == 0 || self.genesis == [0; 32] {
            return Err(PrivateNovInputError::Domain);
        }
        if self.authorization_epoch == 0
            || self.viewing_public_key == [0; 32]
            || self.nullifier_key_commitment == [0; 32]
        {
            return Err(PrivateNovInputError::ViewingKey);
        }
        let account = self.account.as_bytes();
        let mut bytes =
            Vec::with_capacity(VIEWING_KEY_HEADER.len() + 8 + 32 + 1 + account.len() + 8 + 64);
        bytes.extend_from_slice(VIEWING_KEY_HEADER);
        bytes.extend_from_slice(&self.chain_id.to_be_bytes());
        bytes.extend_from_slice(&self.genesis);
        bytes.push(account.len() as u8);
        bytes.extend_from_slice(account);
        bytes.extend_from_slice(&self.authorization_epoch.to_be_bytes());
        bytes.extend_from_slice(&self.viewing_public_key);
        bytes.extend_from_slice(&self.nullifier_key_commitment);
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
pub struct PrivateNovNoteOpeningV2 {
    pub owner: AccountId,
    pub amount: u128,
    pub blinding: [u8; 32],
    pub nullifier_key_commitment: [u8; 32],
}

impl PrivateNovNoteOpeningV2 {
    /// Hidden owner reference used by the note commitment and spend circuit.
    pub fn owner_reference(&self) -> [u8; 32] {
        private_nov_owner_reference(&self.owner)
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
        if self.blinding == [0; 32]
            || self.nullifier_key_commitment == [0; 32]
            || recovery_ciphertext.is_empty()
        {
            return Err(PrivateNovInputError::Note);
        }

        let recovery_ciphertext_digest = recovery_digest(recovery_ciphertext);

        let mut note = Sha256::new();
        note.update(NOTE_DOMAIN);
        note.update(chain_id.to_be_bytes());
        note.update(genesis);
        note.update(self.owner_reference());
        note.update(self.amount.to_be_bytes());
        note.update(self.blinding);
        note.update(recovery_ciphertext_digest);
        note.update(self.nullifier_key_commitment);
        Ok(PrivateNovOutputV1 {
            note_commitment: note.finalize().into(),
            recovery_ciphertext_digest,
        })
    }
}

/// The proof uses the same account reference for note ownership and the vault.
pub fn private_nov_owner_reference(account: &AccountId) -> [u8; 32] {
    let owner = account.as_bytes();
    Sha256::new()
        .chain_update(OWNER_DOMAIN)
        .chain_update([owner.len() as u8])
        .chain_update(owner)
        .finalize()
        .into()
}

/// Public fee inputs committed by the complete NOV payment circuit.
pub struct PrivateNovFeePolicyV1 {
    pub vault: [u8; 32],
    pub rate_bps: u16,
    pub round_up: bool,
    pub minimum: u128,
    pub maximum: u128,
}

impl PrivateNovFeePolicyV1 {
    fn validate(&self) -> Result<(), PrivateNovInputError> {
        if self.vault == [0; 32]
            || !(1..=10_000).contains(&self.rate_bps)
            || self.maximum == 0
            || self.minimum > self.maximum
        {
            return Err(PrivateNovInputError::FeePolicy);
        }
        Ok(())
    }

    /// Canonical linked-circuit policy inputs. The vault is authenticated
    /// separately because the 35-byte arithmetic statement omits its identity.
    pub fn linked_policy(
        &self,
        payer: &AccountId,
        treasury: &AccountId,
    ) -> Result<[u8; 35], PrivateNovInputError> {
        self.validate()?;
        if !matches!(
            (payer, treasury),
            (AccountId::Bytes32(_), AccountId::Bytes32(_))
        ) || private_nov_owner_reference(treasury) != self.vault
            || private_nov_owner_reference(payer) == self.vault
        {
            return Err(PrivateNovInputError::FeePolicy);
        }
        let mut bytes = [0; 35];
        bytes[..2].copy_from_slice(&self.rate_bps.to_be_bytes());
        bytes[2] = u8::from(self.round_up);
        bytes[3..19].copy_from_slice(&self.minimum.to_be_bytes());
        bytes[19..].copy_from_slice(&self.maximum.to_be_bytes());
        Ok(bytes)
    }

    /// The authenticated NOV vault may receive fees but cannot spend into
    /// circulation. A caller-supplied channel label is not policy evidence.
    /// The current relation proves no restricted destination, so deny all
    /// vault inputs until an approved non-M1 route can be authenticated.
    pub fn check_private_payment(
        &self,
        intent: &AssetSpendIntentV3,
        outputs: &[PrivateNovFeeOutputV1<'_>],
    ) -> Result<(), PrivateNovInputError> {
        let payer = AccountId::Bytes32(
            intent
                .payer
                .as_slice()
                .try_into()
                .map_err(|_| PrivateNovInputError::Payment)?,
        );
        if private_nov_owner_reference(&payer) == self.vault {
            return Err(PrivateNovInputError::Payment);
        }
        self.check_allocations(intent.amount, outputs)
    }

    /// Enforce custody against the actual hidden input owners, including
    /// additional notes. The vault reference must come from the authenticated
    /// parent policy, never from a fee output or a channel in the proposal.
    /// The caller must also verify the signed note commitments and state.
    pub fn check_private_witness(
        &self,
        intent: &AssetSpendIntentV3,
        payment: &PrivateNovPaymentWitnessV1<'_>,
    ) -> Result<(), PrivateNovInputError> {
        use PrivateNovInputError::{FeePolicy, Payment, Shape, Witness};
        if !(1..=MAX_INPUTS).contains(&payment.consumed.len())
            || !(1..=MAX_OUTPUTS).contains(&payment.produced.len())
            || payment.fee_outputs.len() >= payment.produced.len()
            || payment.recipient_index >= payment.produced.len()
        {
            return Err(Shape);
        }
        if intent.recipient.len() != 32 || intent.asset != crate::uca_spend::NATIVE_NOV_ASSET {
            return Err(Payment);
        }
        self.check_private_payment(intent, payment.fee_outputs)?;
        for input in payment.consumed {
            if input.opening.owner_reference() == self.vault {
                return Err(Payment);
            }
            if input.opening.owner.as_bytes() != intent.payer {
                return Err(Witness);
            }
        }
        // Recheck the committed fee role, not just the allocation descriptor.
        // A treasury credit never grants authority over that output.
        let mut assigned = [false; MAX_OUTPUTS];
        for fee in payment.fee_outputs {
            let output = payment.produced.get(fee.index).ok_or(Witness)?;
            if fee.index == payment.recipient_index || assigned[fee.index] {
                return Err(Witness);
            }
            assigned[fee.index] = true;
            if !matches!(output.opening.owner, AccountId::Bytes32(_))
                || output.opening.owner_reference() != self.vault
                || output.opening.amount != fee.amount
            {
                return Err(FeePolicy);
            }
        }
        Ok(())
    }

    /// Check private fee allocations against the locally authenticated rules.
    /// The signing request separately binds each allocation to its actual note.
    pub fn check_allocations(
        &self,
        transfer: u128,
        outputs: &[PrivateNovFeeOutputV1<'_>],
    ) -> Result<(), PrivateNovInputError> {
        self.validate()?;
        let expected = crate::native_arithmetic::bounded_proportional_fee(
            transfer,
            u32::from(self.rate_bps),
            self.round_up,
            self.minimum,
            self.maximum,
        );
        let mut total = 0u128;
        for output in outputs {
            if private_nov_owner_reference(output.recipient) != self.vault {
                return Err(PrivateNovInputError::FeePolicy);
            }
            total = total
                .checked_add(output.amount)
                .ok_or(PrivateNovInputError::Value)?;
        }
        if total != expected {
            return Err(PrivateNovInputError::FeePolicy);
        }
        Ok(())
    }

    /// Public input to the payment proof, with no payer or recipient data.
    pub fn digest(
        &self,
        chain_id: u64,
        genesis: &[u8; 32],
        effect_contract: &[u8; 32],
    ) -> Result<[u8; 32], PrivateNovInputError> {
        if chain_id == 0 || *genesis == [0; 32] || *effect_contract == [0; 32] {
            return Err(PrivateNovInputError::Domain);
        }
        self.validate()?;
        Ok(Sha256::new()
            .chain_update(FEE_POLICY_DOMAIN)
            .chain_update(chain_id.to_be_bytes())
            .chain_update(genesis)
            .chain_update(effect_contract)
            .chain_update(self.vault)
            .chain_update(self.rate_bps.to_be_bytes())
            .chain_update([u8::from(self.round_up)])
            .chain_update(self.minimum.to_be_bytes())
            .chain_update(self.maximum.to_be_bytes())
            .finalize()
            .into())
    }
}

/// Public commitment to recovery bytes. Does not establish decryptability.
pub fn recovery_digest(ciphertext: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(RECOVERY_DOMAIN);
    hash.update(ciphertext);
    hash.finalize().into()
}

/// Domain separation on the existing wallet recovery seed. This creates no
/// signing credential. The seed is retained by the wallet owner on restore.
pub fn private_nov_nullifier_key_v1(
    chain_id: u64,
    genesis: &[u8; 32],
    account: &AccountId,
    recovery_seed: &[u8; 32],
) -> Result<[u8; 32], PrivateNovInputError> {
    if chain_id == 0 || *genesis == [0; 32] || *recovery_seed == [0; 32] {
        return Err(PrivateNovInputError::Domain);
    }
    let account = account.as_bytes();
    let mut h = Sha256::new();
    h.update(NULLIFIER_SEED_DOMAIN);
    h.update(chain_id.to_be_bytes());
    h.update(genesis);
    h.update([account.len() as u8]);
    h.update(account);
    h.update(recovery_seed);
    Ok(h.finalize().into())
}

/// Sent to the payer only as part of the receiving account's signed claim.
pub fn private_nov_nullifier_key_commitment_v1(key: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(NULLIFIER_KEY_DOMAIN);
    h.update(key);
    h.finalize().into()
}

/// The same output and secret always give the same identifier, independently
/// of controller epochs and subsequent signing keys.
pub fn private_nov_note_nullifier_v1(
    chain_id: u64,
    genesis: &[u8; 32],
    output: &PrivateNovOutputV1,
    key: &[u8; 32],
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(NULLIFIER_DOMAIN);
    h.update(chain_id.to_be_bytes());
    h.update(genesis);
    h.update(output.note_commitment);
    h.update(key);
    h.finalize().into()
}

/// No stable account ID, signing key, amount, fee or per-account nonce is a
/// public input. Consensus must authenticate the anchor and enforce freshness,
/// current authorization and nullifier uniqueness against the current parent.
#[derive(Clone)]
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

/// Wallet-local opening, commitment and exact encrypted recovery body.
pub struct PrivateNovNoteWitnessV1<'a> {
    pub opening: &'a PrivateNovNoteOpeningV2,
    pub output: PrivateNovOutputV1,
    pub recovery_ciphertext: &'a [u8],
}

/// One expected allocation from the selected fee policy. The caller and the
/// proof must independently authenticate the policy and its destinations.
pub struct PrivateNovFeeOutputV1<'a> {
    pub index: usize,
    pub recipient: &'a AccountId,
    pub amount: u128,
}

/// Private inputs to a payment. Input order corresponds to nullifier order.
/// Output roles are local to the wallet and must never be sent with the proof.
pub struct PrivateNovPaymentWitnessV1<'a> {
    pub consumed: &'a [PrivateNovNoteWitnessV1<'a>],
    pub input_nullifier_keys: &'a [&'a [u8; 32]],
    pub produced: &'a [PrivateNovNoteWitnessV1<'a>],
    pub recipient_index: usize,
    pub fee_outputs: &'a [PrivateNovFeeOutputV1<'a>],
}

fn amount_sum(values: impl IntoIterator<Item = u128>) -> (u128, u128) {
    // Protocol-bounded note counts can exceed a single u128 in aggregate.
    values
        .into_iter()
        .fold((0u128, 0u128), |(high, low), next| {
            let (low, carry) = low.overflowing_add(next);
            (high + u128::from(carry), low)
        })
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

    /// Check the exact notes used to form a wallet-local signing request. This
    /// is not a proof of chain membership, authorization or nullifier validity.
    pub fn checked_private_signing_bytes(
        &self,
        intent: &AssetSpendIntentV3,
        witness: &PrivateNovPaymentWitnessV1<'_>,
    ) -> Result<Vec<u8>, PrivateNovInputError> {
        let height = self
            .anchor_height
            .checked_add(1)
            .ok_or(PrivateNovInputError::Domain)?;
        if !(intent.not_before_height..intent.expires_at_height).contains(&height) {
            return Err(PrivateNovInputError::Payment);
        }
        let transcript = self.private_signing_bytes(intent)?;
        if witness.consumed.len() != self.nullifiers.len()
            || witness.input_nullifier_keys.len() != self.nullifiers.len()
            || witness.produced.len() != self.outputs.len()
            || witness.recipient_index >= witness.produced.len()
        {
            return Err(PrivateNovInputError::Witness);
        }

        let mut positions = vec![None; witness.produced.len()];
        for fee in witness.fee_outputs {
            let slot = positions
                .get_mut(fee.index)
                .ok_or(PrivateNovInputError::Witness)?;
            if fee.index == witness.recipient_index || slot.replace(fee).is_some() {
                return Err(PrivateNovInputError::Witness);
            }
        }

        let mut spent = BTreeSet::new();
        for ((note, key), identifier) in witness
            .consumed
            .iter()
            .zip(witness.input_nullifier_keys)
            .zip(&self.nullifiers)
        {
            if note.opening.owner.as_bytes() != intent.payer
                || !spent.insert(note.output.note_commitment)
                || note
                    .opening
                    .output(self.chain_id, &self.genesis, note.recovery_ciphertext)?
                    != note.output
            {
                return Err(PrivateNovInputError::Witness);
            }
            if **key == [0; 32]
                || private_nov_nullifier_key_commitment_v1(key)
                    != note.opening.nullifier_key_commitment
                || private_nov_note_nullifier_v1(self.chain_id, &self.genesis, &note.output, key)
                    != *identifier
            {
                return Err(PrivateNovInputError::Nullifier);
            }
        }
        for (index, (note, commitment)) in witness.produced.iter().zip(&self.outputs).enumerate() {
            let opening = note.opening;
            let owner = opening.owner.as_bytes();
            let role_matches = match positions[index] {
                Some(fee) => owner == fee.recipient.as_bytes() && opening.amount == fee.amount,
                None if index == witness.recipient_index => {
                    owner == intent.recipient && opening.amount == intent.amount
                }
                None => owner == intent.payer,
            };
            if !role_matches
                || note.output != *commitment
                || spent.contains(&commitment.note_commitment)
                || opening.output(self.chain_id, &self.genesis, note.recovery_ciphertext)?
                    != *commitment
            {
                return Err(PrivateNovInputError::Witness);
            }
        }

        let (fee_high, fee) = amount_sum(witness.fee_outputs.iter().map(|fee| fee.amount));
        let consumed = amount_sum(witness.consumed.iter().map(|note| note.opening.amount));
        let produced = amount_sum(witness.produced.iter().map(|note| note.opening.amount));
        if fee_high != 0 || fee > intent.max_fee || consumed != produced {
            return Err(PrivateNovInputError::Value);
        }
        Ok(transcript)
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

#[test]
fn reserve_all_private_account_pages_and_malformed_suffixes() {
    for prefix in [INCOME_PREFIX, DEBIT_PREFIX, DIRECTORY_PREFIX] {
        for suffix in [
            b"".as_slice(),
            &[0; 32],
            &[0xff; 64],
            b"/len",
            b"/page/\0\x01",
        ] {
            let key = [prefix, suffix].concat();
            assert!(is_private_nov_state_key(&key));
            assert!(is_private_account_state_key(&key));
        }
    }
    assert!(!is_private_nov_state_key(b"nov/account/other/"));
    assert!(is_private_nov_state_key(NOTE_STATE_KEY_V1));
    assert!(is_private_nov_state_key(SPENT_STATE_KEY_V1));
}

#[cfg(test)]
mod fee_policy_tests {
    #[test]
    fn linked_fee_binds_actual_vault_and_excludes_vault_spending() {
        let payer = AccountId::Bytes32([1; 32]);
        let vault = AccountId::Bytes32([2; 32]);
        let mut p = PrivateNovFeePolicyV1 {
            vault: private_nov_owner_reference(&vault),
            rate_bps: 2570,
            round_up: true,
            minimum: 260,
            maximum: u128::MAX,
        };
        let bytes = p.linked_policy(&payer, &vault).unwrap();
        assert_eq!(&bytes[..3], &[10, 10, 1]);
        assert_eq!(&bytes[3..17], &[0; 14]);
        assert_eq!(&bytes[17..19], &[1, 4]);
        assert_eq!(&bytes[19..], &[255; 16]);
        assert!(p.linked_policy(&payer, &payer).is_err());
        assert!(p.linked_policy(&vault, &vault).is_err());
        p.maximum = 259;
        assert!(p.linked_policy(&payer, &vault).is_err());
    }

    use super::*;

    #[test]
    fn wallet_checks_the_fee_rate_rounding_bounds_and_destination() {
        let vault = AccountId::Bytes32([1; 32]);
        let other = AccountId::Bytes32([2; 32]);
        let mut policy = PrivateNovFeePolicyV1 {
            vault: private_nov_owner_reference(&vault),
            rate_bps: 200,
            round_up: false,
            minimum: 0,
            maximum: 10,
        };
        let allocation = |amount| PrivateNovFeeOutputV1 {
            index: 0,
            recipient: &vault,
            amount,
        };
        assert!(policy.check_allocations(49, &[]).is_ok());
        assert_eq!(
            policy.check_allocations(100, &[allocation(1)]),
            Err(PrivateNovInputError::FeePolicy)
        );
        assert!(policy.check_allocations(100, &[allocation(2)]).is_ok());
        let wrong = PrivateNovFeeOutputV1 {
            recipient: &other,
            ..allocation(2)
        };
        assert_eq!(
            policy.check_allocations(100, &[wrong]),
            Err(PrivateNovInputError::FeePolicy)
        );
        policy.round_up = true;
        assert!(policy.check_allocations(51, &[allocation(2)]).is_ok());
        policy.minimum = 3;
        assert!(policy.check_allocations(1, &[allocation(3)]).is_ok());
        assert!(policy
            .check_allocations(u128::MAX, &[allocation(10)])
            .is_ok());
        policy.rate_bps = 10_000;
        policy.maximum = u128::MAX;
        assert!(policy
            .check_allocations(u128::MAX, &[allocation(u128::MAX)])
            .is_ok());
        assert_eq!(
            policy.check_allocations(u128::MAX, &[allocation(u128::MAX), allocation(1)]),
            Err(PrivateNovInputError::Value)
        );
    }

    #[test]
    fn fee_digest_matches_the_independently_verified_k19_payment() {
        let mut policy = PrivateNovFeePolicyV1 {
            vault: private_nov_owner_reference(&AccountId::Bytes32([0x23; 32])),
            rate_bps: 200,
            round_up: false,
            minimum: 0,
            maximum: 1_000,
        };
        let genesis = [0x1a; 32];
        let effect = [0x43; 32];
        let expected = [
            186, 157, 100, 142, 234, 3, 164, 105, 61, 138, 144, 118, 56, 91, 195, 128, 158, 123,
            252, 1, 33, 145, 148, 54, 90, 73, 56, 21, 231, 88, 18, 95,
        ];
        assert_eq!(policy.digest(31, &genesis, &effect), Ok(expected));
        assert_ne!(policy.digest(32, &genesis, &effect), Ok(expected));
        assert_ne!(policy.digest(31, &genesis, &[0x44; 32]), Ok(expected));
        policy.round_up = true;
        assert_ne!(policy.digest(31, &genesis, &effect), Ok(expected));
        policy.maximum = 0;
        assert_eq!(
            policy.digest(31, &genesis, &effect),
            Err(PrivateNovInputError::FeePolicy)
        );
    }
}
