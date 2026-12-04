//! Offline review and command assembly for the canonical NOV spend.
mod mobile;

pub use novovm_protocol::private_nov::{
    PrivateNovFeeOutputV1, PrivateNovNoteWitnessV1, PrivateNovOutputV1, PrivateNovPaymentWitnessV1,
    PrivateNovPublicInputsV1, PRIVATE_NOV_SPEND_CONTEXT_V1,
};
use novovm_protocol::private_nov::{PrivateNovInputError, PrivateNovTransactionV1};
use novovm_protocol::uca_spend::{spend_key_ref_v1, SpendEncodingError, SPEND_CONTEXT_V3};
pub use novovm_protocol::uca_spend::{
    AssetSpendAuthorityV3, AssetSpendIntentV3, SignedAssetSpendV3,
};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ReviewError {
    #[error(transparent)]
    Encoding(#[from] SpendEncodingError),
    #[error(transparent)]
    PrivateInput(#[from] PrivateNovInputError),
    #[error("payment uses the wrong chain, payer or asset signing key")]
    AccountScope,
    #[error("expected a canonical ordinary NOV transfer")]
    PaymentKind,
    #[error("the approved recipient, amount or fee differs from the imported payment")]
    ApprovalMismatch,
}

/// Must come from offline wallet configuration and its locally owned public key.
pub struct ReviewScope<'a> {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub payer: &'a [u8],
    pub public_key: &'a [u8],
}

pub struct ReviewedPayment {
    intent: AssetSpendIntentV3,
    transcript: Vec<u8>,
    public_key: Vec<u8>,
}

#[derive(Serialize)]
pub struct PaymentDetails<'a> {
    pub chain_id: String,
    pub genesis: &'a [u8; 32],
    pub payer: &'a [u8],
    pub authority: AssetSpendAuthorityV3,
    pub authorization_epoch: String,
    pub recipient: &'a [u8],
    pub amount_base_units: String,
    pub max_fee_base_units: String,
    pub nonce: String,
    pub not_before_height: String,
    pub expires_at_height: String,
}

impl ReviewedPayment {
    pub fn import(bytes: &[u8], scope: ReviewScope<'_>) -> Result<Self, ReviewError> {
        let intent = AssetSpendIntentV3::decode_signing_bytes(bytes)?;
        if intent.chain_id != scope.chain_id
            || intent.genesis != scope.genesis
            || intent.payer != scope.payer
            || intent.spend_key_ref != spend_key_ref_v1(scope.public_key)?
        {
            return Err(ReviewError::AccountScope);
        }
        if intent.amount == 0
            || intent.authority_update.is_some()
            || intent.recipient_creation.is_some()
            || intent.signing_bytes()? != bytes
        {
            return Err(ReviewError::PaymentKind);
        }
        Ok(Self {
            intent,
            transcript: bytes.to_vec(),
            public_key: scope.public_key.to_vec(),
        })
    }

    pub fn details(&self) -> PaymentDetails<'_> {
        let intent = &self.intent;
        PaymentDetails {
            chain_id: intent.chain_id.to_string(),
            genesis: &intent.genesis,
            payer: &intent.payer,
            authority: intent.authority,
            authorization_epoch: intent.authorization_epoch.to_string(),
            recipient: &intent.recipient,
            amount_base_units: intent.amount.to_string(),
            max_fee_base_units: intent.max_fee.to_string(),
            nonce: intent.nonce.to_string(),
            not_before_height: intent.not_before_height.to_string(),
            expires_at_height: intent.expires_at_height.to_string(),
        }
    }

    /// Consume the reviewed bytes only after matching the user's approval.
    pub fn approve(
        self,
        recipient: &[u8],
        amount_base_units: u128,
        max_fee_base_units: u128,
    ) -> Result<ApprovedPayment, ReviewError> {
        if self.intent.recipient != recipient
            || self.intent.amount != amount_base_units
            || self.intent.max_fee != max_fee_base_units
        {
            return Err(ReviewError::ApprovalMismatch);
        }
        Ok(ApprovedPayment(self))
    }
}

pub struct ApprovedPayment(ReviewedPayment);

impl ApprovedPayment {
    /// The exact approved spend and its original ML-DSA public key.
    pub fn spend_identity(&self) -> (&AssetSpendIntentV3, &[u8]) {
        (&self.0.intent, &self.0.public_key)
    }

    /// The protected signing owner receives the context and message separately.
    pub fn signing_request(&self) -> (&'static [u8], &[u8]) {
        (SPEND_CONTEXT_V3, &self.0.transcript)
    }

    /// Prepare the reviewed payment for the private proof. The message and the
    /// resulting signature are prover witnesses and must stay on the wallet.
    /// This does not construct a network transaction.
    pub fn private_signing_request(
        &self,
        public_inputs: &PrivateNovPublicInputsV1,
        witness: &PrivateNovPaymentWitnessV1<'_>,
    ) -> Result<(&'static [u8], Vec<u8>), ReviewError> {
        Ok((
            PRIVATE_NOV_SPEND_CONTEXT_V1,
            public_inputs.checked_private_signing_bytes(&self.0.intent, witness)?,
        ))
    }

    /// Carry the already-generated wallet proof into the native candidate.
    /// Review the same private openings again before using their encrypted
    /// recovery bodies. The network receives no signing message, signature,
    /// account key, note opening or private output role.
    pub fn assemble_private_payment(
        self,
        public_inputs: PrivateNovPublicInputsV1,
        witness: &PrivateNovPaymentWitnessV1<'_>,
        proof: &[u8],
        max_transaction_bytes: usize,
    ) -> Result<Vec<u8>, ReviewError> {
        public_inputs.checked_private_signing_bytes(&self.0.intent, witness)?;
        let candidate = PrivateNovTransactionV1 {
            public: public_inputs,
            recovery_ciphertexts: witness
                .produced
                .iter()
                .map(|note| note.recovery_ciphertext)
                .collect(),
            proof,
        };
        Ok(candidate.encode(max_transaction_bytes)?)
    }

    /// Package a detached signature. The online wallet verifies it before submission.
    pub fn assemble(self, signature: Vec<u8>) -> Result<Vec<u8>, ReviewError> {
        let approved = self.0;
        Ok(SignedAssetSpendV3 {
            intent: approved.intent,
            signature,
            public_key: approved.public_key,
        }
        .encode()?)
    }
}
