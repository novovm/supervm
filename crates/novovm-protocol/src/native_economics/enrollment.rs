use super::UCA_FEE_ATOMS;
use crate::{
    native_query::AccountId,
    uca_number::{ProofPositionV2, UcaOriginV1},
    uca_spend::AssetAccountCreationV2,
};
use crate::{
    uca_enrollment::{SignedUcaFirstEnrollmentV1, MAX_FIRST_ENROLLMENT_BYTES},
    uca_spend::{spend_key_ref_v1, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ENROLLMENT_RECEIVING_CONTEXT: &[u8] = b"NOVOVM/UCA/economic-enrollment/receiving/v1";
pub const ENROLLMENT_SPONSOR_CONTEXT: &[u8] = b"NOVOVM/UCA/economic-enrollment/sponsor/v1";
pub const FOUNDER_ENROLLMENT_CONTEXT: &[u8] = b"NOVOVM/UCA/economic-enrollment/founder/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid UCA economic enrollment intent")]
pub struct EnrollmentIntentError;

pub const FOUNDER_UCA_ORIGIN: UcaOriginV1 = UcaOriginV1 {
    height: 1,
    index: 0,
};
pub const FOUNDER_RECEIVING_POSITION: ProofPositionV2 =
    ProofPositionV2::receiving(FOUNDER_UCA_ORIGIN);

/// The first consensus command issues two distinct credentials. This record
/// links the second position to the first signed UCA command and already-funded
/// asset key. Neither position grants custody of either private key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FounderReceivingRecordV1 {
    pub account: AccountId,
    pub asset_key_ref: [u8; 32],
    pub enrollment_request_hash: [u8; 32],
}

impl FounderReceivingRecordV1 {
    pub fn state_key(chain_id: u64, genesis: &[u8; 32]) -> Vec<u8> {
        [
            b"novovm/uca/receiving/founder-proof-position-v2/".as_slice(),
            &chain_id.to_be_bytes(),
            genesis,
            &ProofPositionV2::identity(FOUNDER_UCA_ORIGIN).to_bytes(),
            &FOUNDER_RECEIVING_POSITION.to_bytes(),
        ]
        .concat()
    }

    pub fn from_state(bytes: &[u8]) -> Result<Self, EnrollmentIntentError> {
        let (record, remainder): (Self, _) =
            postcard::take_from_bytes(bytes).map_err(|_| EnrollmentIntentError)?;
        if !remainder.is_empty()
            || record.account.as_bytes().iter().all(|byte| *byte == 0)
            || record.asset_key_ref == [0; 32]
            || record.enrollment_request_hash == [0; 32]
            || postcard::to_allocvec(&record).map_err(|_| EnrollmentIntentError)? != bytes
        {
            return Err(EnrollmentIntentError);
        }
        Ok(record)
    }
}

/// The one founder account funded in genesis authorizes its association with
/// the UCA and NOVOCHAT device in the first block. Its existing balance stays
/// on the same native asset account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FounderEnrollmentIntent {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub enrollment_intent_digest: [u8; 32],
    pub asset_account: AccountId,
    pub asset_key_ref: [u8; 32],
}

impl FounderEnrollmentIntent {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, EnrollmentIntentError> {
        if self.chain_id == 0
            || self.genesis == [0; 32]
            || self.enrollment_intent_digest == [0; 32]
            || self.asset_key_ref == [0; 32]
            || self.asset_account.as_bytes().iter().all(|byte| *byte == 0)
        {
            return Err(EnrollmentIntentError);
        }
        Ok([
            b"NOVOVM/economic-enrollment/genesis-founder/v1\0".as_slice(),
            &self.chain_id.to_be_bytes(),
            &self.genesis,
            &1_u64.to_be_bytes(),
            &self.enrollment_intent_digest,
            &[self.asset_account.as_bytes().len() as u8],
            self.asset_account.as_bytes(),
            &self.asset_key_ref,
        ]
        .concat())
    }
}

/// The receiving key holder binds its account to the independently signed
/// enrollment. The digest excludes randomized signatures and block position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentAccountIntent {
    pub founder_asset_account: Option<AccountId>,
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub enrollment_intent_digest: [u8; 32],
    pub receiving_key_ref: [u8; 32],
}

impl EnrollmentAccountIntent {
    /// Shared live admission check before signing or accepting an enrollment.
    /// Historical decoding and all signing transcripts remain unchanged.
    /// This checks account roles only, never funding or spend authorization.
    pub fn check_asset_roles(
        &self,
        treasury: AccountId,
        sponsor: Option<EnrollmentSponsorIntent>,
    ) -> Result<(), EnrollmentIntentError> {
        let receiver = self.receiving_account()?;
        if !matches!(receiver, AccountId::Bytes32(_))
            || !matches!(treasury, AccountId::Bytes32(_))
            || treasury.as_bytes().iter().all(|b| *b == 0)
            || receiver == treasury
        {
            return Err(EnrollmentIntentError);
        }
        if let Some(payer) = sponsor {
            if self.founder_asset_account.is_some()
                || !matches!(payer.payer, AccountId::Bytes32(_))
                || payer.payer == treasury
            {
                return Err(EnrollmentIntentError);
            }
            payer.signing_bytes(self)?;
        }
        Ok(())
    }

    pub fn account_creation(&self) -> AssetAccountCreationV2 {
        AssetAccountCreationV2 {
            management_key_ref: self.receiving_key_ref,
            recovery_key_ref: None,
            grants: Vec::new(),
        }
    }

    pub fn receiving_account(&self) -> Result<AccountId, EnrollmentIntentError> {
        if let Some(account) = self.founder_asset_account {
            if account.as_bytes().iter().all(|byte| *byte == 0) {
                return Err(EnrollmentIntentError);
            }
            return Ok(account);
        }
        self.account_creation()
            .account(self.chain_id, &self.genesis)
            .map(AccountId::Bytes32)
            .map_err(|_| EnrollmentIntentError)
    }

    pub fn signing_bytes(&self) -> Result<Vec<u8>, EnrollmentIntentError> {
        if self.enrollment_intent_digest == [0; 32] {
            return Err(EnrollmentIntentError);
        }
        let account = self.receiving_account()?;
        Ok([
            b"NOVOVM/economic-enrollment/account/v1\0".as_slice(),
            &self.chain_id.to_be_bytes(),
            &self.genesis,
            &self.enrollment_intent_digest,
            &self.receiving_key_ref,
            &[
                u8::from(self.founder_asset_account.is_some()),
                account.as_bytes().len() as u8,
            ],
            account.as_bytes(),
        ]
        .concat())
    }
}

/// An existing asset account authorizes precisely one fee for the associated
/// initial ENROLLMENT, under its current controller and ordinary account nonce.
/// No authority over the beneficiary's wallet or identity is conveyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnrollmentSponsorKind {
    Direct,
    /// One dedicated, previously funded NOV account per purchase voucher.
    Voucher,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentSponsorIntent {
    pub kind: EnrollmentSponsorKind,
    pub payer: AccountId,
    pub payer_key_ref: [u8; 32],
    pub authorization_epoch: u64,
    pub nonce: u64,
}

impl EnrollmentSponsorIntent {
    pub fn voucher_account_creation(payer_key_ref: [u8; 32]) -> AssetAccountCreationV2 {
        AssetAccountCreationV2 {
            management_key_ref: payer_key_ref,
            recovery_key_ref: None,
            grants: Vec::new(),
        }
    }

    pub fn for_voucher(
        chain_id: u64,
        genesis: &[u8; 32],
        payer_key_ref: [u8; 32],
    ) -> Result<Self, EnrollmentIntentError> {
        let payer = Self::voucher_account_creation(payer_key_ref)
            .account(chain_id, genesis)
            .map(AccountId::Bytes32)
            .map_err(|_| EnrollmentIntentError)?;
        Ok(Self {
            kind: EnrollmentSponsorKind::Voucher,
            payer,
            payer_key_ref,
            authorization_epoch: 1,
            nonce: 0,
        })
    }

    pub fn signing_bytes(
        &self,
        account: &EnrollmentAccountIntent,
    ) -> Result<Vec<u8>, EnrollmentIntentError> {
        if self.payer.as_bytes().iter().all(|byte| *byte == 0)
            || self.payer_key_ref == [0; 32]
            || self.authorization_epoch == 0
            || self.payer == account.receiving_account()?
            || self.payer_key_ref == account.receiving_key_ref
        {
            return Err(EnrollmentIntentError);
        }
        if self.kind == EnrollmentSponsorKind::Voucher
            && *self != Self::for_voucher(account.chain_id, &account.genesis, self.payer_key_ref)?
        {
            return Err(EnrollmentIntentError);
        }
        let account_digest = Sha256::digest(account.signing_bytes()?);
        Ok([
            b"NOVOVM/economic-enrollment/fee/v2\0".as_slice(),
            &[match self.kind {
                EnrollmentSponsorKind::Direct => 0,
                EnrollmentSponsorKind::Voucher => 1,
            }],
            account_digest.as_slice(),
            &[self.payer.as_bytes().len() as u8],
            self.payer.as_bytes(),
            &self.payer_key_ref,
            &self.authorization_epoch.to_be_bytes(),
            &self.nonce.to_be_bytes(),
            &UCA_FEE_ATOMS.to_be_bytes(),
        ]
        .concat())
    }
}

const ECONOMIC_MAGIC: &[u8; 6] = b"NUIR\x06\x41";
const KEY_SIGNATURE_BYTES: usize = MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES;
pub const MAX_ECONOMIC_ENROLLMENT_BYTES: usize =
    ECONOMIC_MAGIC.len() + MAX_FIRST_ENROLLMENT_BYTES + 2 * KEY_SIGNATURE_BYTES + 160;

pub fn is_economic_enrollment(raw: &[u8]) -> bool {
    raw.starts_with(ECONOMIC_MAGIC)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEnrollmentSponsorV1 {
    pub intent: EnrollmentSponsorIntent,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEconomicEnrollmentV1 {
    /// Canonical NUIR04 bytes containing the UCA and its first device grant.
    pub first_enrollment: Vec<u8>,
    pub treasury_account: AccountId,
    pub founder_asset_account: Option<AccountId>,
    pub receiving_public_key: Vec<u8>,
    pub receiving_signature: Vec<u8>,
    pub sponsor: Option<SignedEnrollmentSponsorV1>,
}

impl SignedEconomicEnrollmentV1 {
    /// The original UCA and device signatures also commit to the first payout
    /// key. Observing the enrollment cannot let another wallet claim its mint.
    pub fn registration_signing_bytes(
        binding: &EnrollmentAccountIntent,
        treasury: AccountId,
    ) -> Result<Vec<u8>, EnrollmentIntentError> {
        Ok([
            b"NOVOVM/economic-enrollment/registration/v1\0".as_slice(),
            &binding.signing_bytes()?,
            &[treasury.as_bytes().len() as u8],
            treasury.as_bytes(),
        ]
        .concat())
    }

    pub fn binding(
        first_enrollment: &SignedUcaFirstEnrollmentV1,
        receiving_public_key: &[u8],
        founder_asset_account: Option<AccountId>,
    ) -> Result<EnrollmentAccountIntent, EnrollmentIntentError> {
        let identity = &first_enrollment.intent.registration;
        let transcript = first_enrollment
            .intent
            .signing_bytes()
            .map_err(|_| EnrollmentIntentError)?;
        Ok(EnrollmentAccountIntent {
            founder_asset_account,
            chain_id: identity.chain_id,
            genesis: identity.genesis,
            enrollment_intent_digest: Sha256::digest(transcript).into(),
            receiving_key_ref: spend_key_ref_v1(receiving_public_key)
                .map_err(|_| EnrollmentIntentError)?,
        })
    }

    pub fn check_shape(
        &self,
    ) -> Result<(SignedUcaFirstEnrollmentV1, EnrollmentAccountIntent), EnrollmentIntentError> {
        let first = SignedUcaFirstEnrollmentV1::decode(&self.first_enrollment)
            .map_err(|_| EnrollmentIntentError)?;
        if self.receiving_signature.len() != MLDSA65_SIGNATURE_BYTES {
            return Err(EnrollmentIntentError);
        }
        if self.founder_asset_account.is_some()
            && (self.sponsor.is_some()
                || first.intent.registration.valid_from_height != 1
                || first.intent.registration.valid_until_height != 2)
        {
            return Err(EnrollmentIntentError);
        }
        let account = Self::binding(
            &first,
            &self.receiving_public_key,
            self.founder_asset_account,
        )?;
        if let Some(sponsor) = &self.sponsor {
            if sponsor.signature.len() != MLDSA65_SIGNATURE_BYTES
                || sponsor.public_key == first.root_public_key
                || spend_key_ref_v1(&sponsor.public_key).map_err(|_| EnrollmentIntentError)?
                    != sponsor.intent.payer_key_ref
            {
                return Err(EnrollmentIntentError);
            }
            sponsor.intent.signing_bytes(&account)?;
        }
        Ok((first, account))
    }

    pub fn encode(&self) -> Result<Vec<u8>, EnrollmentIntentError> {
        self.check_shape()?;
        let mut raw = ECONOMIC_MAGIC.to_vec();
        raw.extend(postcard::to_allocvec(self).map_err(|_| EnrollmentIntentError)?);
        if raw.len() > MAX_ECONOMIC_ENROLLMENT_BYTES {
            return Err(EnrollmentIntentError);
        }
        Ok(raw)
    }

    pub fn decode(raw: &[u8]) -> Result<Self, EnrollmentIntentError> {
        if raw.len() > MAX_ECONOMIC_ENROLLMENT_BYTES || !is_economic_enrollment(raw) {
            return Err(EnrollmentIntentError);
        }
        let value: Self = postcard::from_bytes(&raw[ECONOMIC_MAGIC.len()..])
            .map_err(|_| EnrollmentIntentError)?;
        if value.encode()? != raw {
            return Err(EnrollmentIntentError);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_enrollment_keeps_asset_roles_separate_without_changing_wire_decoding() {
        let account = EnrollmentAccountIntent {
            founder_asset_account: None,
            chain_id: 1,
            genesis: [2; 32],
            enrollment_intent_digest: [3; 32],
            receiving_key_ref: [4; 32],
        };
        let treasury = AccountId::Bytes32([5; 32]);
        let payer = EnrollmentSponsorIntent::for_voucher(1, &[2; 32], [6; 32]).unwrap();
        let direct = EnrollmentSponsorIntent {
            kind: EnrollmentSponsorKind::Direct,
            ..payer
        };
        for sponsor in [payer, direct] {
            account.check_asset_roles(treasury, Some(sponsor)).unwrap();
            assert!(account
                .check_asset_roles(sponsor.payer, Some(sponsor))
                .is_err());
        }
        for invalid in [
            AccountId::Bytes20([5; 20]),
            AccountId::Bytes32([0; 32]),
            account.receiving_account().unwrap(),
        ] {
            assert!(account.check_asset_roles(invalid, None).is_err());
            assert!(account
                .check_asset_roles(
                    treasury,
                    Some(EnrollmentSponsorIntent {
                        payer: invalid,
                        ..direct
                    })
                )
                .is_err());
        }
        let founder = EnrollmentAccountIntent {
            founder_asset_account: Some(AccountId::Bytes32([7; 32])),
            ..account
        };
        founder.check_asset_roles(treasury, None).unwrap();
        assert!(founder.check_asset_roles(treasury, Some(direct)).is_err());
    }

    #[test]
    fn signatures_commit_to_the_same_enrollment_receiving_account_and_sponsor_nonce() {
        let account = EnrollmentAccountIntent {
            founder_asset_account: None,
            chain_id: 91129655606029,
            genesis: [1; 32],
            enrollment_intent_digest: [2; 32],
            receiving_key_ref: [3; 32],
        };
        let sponsor = EnrollmentSponsorIntent {
            kind: EnrollmentSponsorKind::Direct,
            payer: AccountId::Bytes20([4; 20]),
            payer_key_ref: [5; 32],
            authorization_epoch: 1,
            nonce: 0,
        };
        let original_account = account.signing_bytes().unwrap();
        let original_sponsor = sponsor.signing_bytes(&account).unwrap();
        for changed in [
            EnrollmentAccountIntent {
                chain_id: 1,
                ..account
            },
            EnrollmentAccountIntent {
                genesis: [7; 32],
                ..account
            },
            EnrollmentAccountIntent {
                enrollment_intent_digest: [8; 32],
                ..account
            },
            EnrollmentAccountIntent {
                receiving_key_ref: [9; 32],
                ..account
            },
        ] {
            assert_ne!(changed.signing_bytes().unwrap(), original_account);
            assert_ne!(sponsor.signing_bytes(&changed).unwrap(), original_sponsor);
        }
        let later = EnrollmentSponsorIntent {
            nonce: 1,
            ..sponsor
        };
        assert_ne!(later.signing_bytes(&account).unwrap(), original_sponsor);
        let self_paid = EnrollmentSponsorIntent {
            payer: account.receiving_account().unwrap(),
            ..sponsor
        };
        assert!(self_paid.signing_bytes(&account).is_err());
    }
}
