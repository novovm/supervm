//! Detached reward proof framing. Not an RPC opcode or an admission capability.
//! The verifier must independently authenticate context, claims, signatures
//! and the proof against these exact public inputs before staging any writes.
use super::{
    enrollment_amounts, EnrollmentFeeSource, EnrollmentIntentError as Error,
    SignedEconomicEnrollmentV1,
};
use crate::{
    native_query::AccountId,
    private_nov::{
        private_nov_owner_reference, recovery_digest, NovViewingKeyClaimV2, PrivateNovOutputV1,
    },
    uca_number::UcaOriginV1,
    uca_spend::NATIVE_NOV_ASSET,
};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"NVRWD001";

/// Supplied by the executor from the authenticated parent and ordered prefix.
/// Never accept these pins from the sender as authority.
pub struct RewardContext {
    pub chain: u64,
    pub genesis: [u8; 32],
    pub parent: [u8; 32],
    pub position: UcaOriginV1,
    pub prior_count: u64,
    pub treasury: AccountId,
}

pub struct Delivery<'a> {
    pub claim: &'a NovViewingKeyClaimV2,
    pub output: &'a PrivateNovOutputV1,
    pub ciphertext: &'a [u8],
}

/// Canonical public data only. No opening, private key or note randomness.
pub struct RewardStatement(Vec<u8>);

impl RewardContext {
    pub fn statement(
        &self,
        request: &[u8],
        deliveries: [Delivery<'_>; 2],
    ) -> Result<RewardStatement, Error> {
        let command = SignedEconomicEnrollmentV1::decode(request)?;
        let (first, binding) = command.check_shape()?;
        binding.check_asset_roles(self.treasury, None)?;
        let registration = &first.intent.registration;
        if self.chain == 0
            || self.genesis == [0; 32]
            || self.parent == [0; 32]
            || self.position.height < 2
            || !(registration.valid_from_height..registration.valid_until_height)
                .contains(&self.position.height)
            || self.chain != binding.chain_id
            || self.genesis != binding.genesis
            || command.treasury_account != self.treasury
            || command.sponsor.is_some()
            || command.founder_asset_account.is_some()
            || deliveries[0].claim.authorization_epoch != 1
            || deliveries[0].output.note_commitment == deliveries[1].output.note_commitment
            || deliveries[0].ciphertext == deliveries[1].ciphertext
        {
            return Err(Error);
        }
        let amounts =
            enrollment_amounts(self.prior_count, EnrollmentFeeSource::Reward).map_err(|_| Error)?;
        let mut bytes = MAGIC.to_vec();
        bytes.extend(self.chain.to_be_bytes());
        bytes.extend(self.genesis);
        bytes.extend(self.parent);
        bytes.extend(self.position.to_bytes());
        bytes.extend(self.prior_count.to_be_bytes());
        bytes.extend(Sha256::digest(request));
        bytes.push(NATIVE_NOV_ASSET);
        bytes.extend(amounts.total_issuance_atoms.to_be_bytes());
        for (slot, (account, amount)) in deliveries.into_iter().zip([
            (binding.receiving_account()?, amounts.recipient_atoms),
            (self.treasury, amounts.treasury_atoms),
        ]) {
            if slot.claim.account != account
                || slot.claim.chain_id != self.chain
                || slot.claim.genesis != self.genesis
                || slot.output.note_commitment == [0; 32]
                || slot.ciphertext.len() != 137
                || !slot.ciphertext.starts_with(b"NVNREC01")
                || recovery_digest(slot.ciphertext) != slot.output.recovery_ciphertext_digest
            {
                return Err(Error);
            }
            bytes.extend(private_nov_owner_reference(&account));
            bytes.extend(amount.to_be_bytes());
            bytes.extend(Sha256::digest(
                slot.claim.signing_bytes().map_err(|_| Error)?,
            ));
            bytes.extend(slot.output.note_commitment);
            bytes.extend_from_slice(slot.ciphertext);
        }
        Ok(RewardStatement(bytes))
    }
}

impl RewardStatement {
    pub fn public_inputs(&self) -> &[u8] {
        &self.0
    }

    /// Suite identifier and exact proof width are selected by the verifier's
    /// protocol configuration. No suite is enabled by this codec.
    pub fn frame(&self, suite: [u8; 32], proof: &[u8]) -> Result<Vec<u8>, Error> {
        if suite == [0; 32] || proof.is_empty() {
            return Err(Error);
        }
        let size = u32::try_from(proof.len()).map_err(|_| Error)?;
        Ok([self.public_inputs(), &suite, &size.to_be_bytes(), proof].concat())
    }

    /// Returns unverified proof bytes only. Match against the reconstructed
    /// statement before invoking the pinned cryptographic verifier.
    pub fn unverified_proof<'a>(
        &self,
        frame: &'a [u8],
        suite: [u8; 32],
        width: u32,
    ) -> Result<&'a [u8], Error> {
        if suite == [0; 32] || width == 0 {
            return Err(Error);
        }
        frame
            .strip_prefix(self.public_inputs())
            .and_then(|r| r.strip_prefix(&suite))
            .and_then(|r| r.strip_prefix(&width.to_be_bytes()))
            .filter(|proof| proof.len() == width as usize)
            .ok_or(Error)
    }
}

pub mod packet;
