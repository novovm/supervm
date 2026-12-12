//! NOV payment details and authenticated native wallet operations.
mod mobile;
mod offline_k13;
mod private_payment;
mod private_recovery;

pub use private_payment::{
    prove_local_private_payment, LocalPrivateNovWitness, PrivateNovPaymentApproval,
    PrivateNovProofPaths,
};
pub use offline_k13::{export_k13_offline_payment, K13OfflinePayment};
pub use private_recovery::{
    prepare_private_note, recover_private_note, verify_receiving_viewing_key,
    ExpectedNovRecipientAuthority, NovNoteViewingKeyV1, NovViewingKeyClaimV2, PreparedPrivateNote,
    SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
};

use anyhow::{ensure, Context, Result};
use novovm_exec::uca_spend::{AssetSpendVerifierV3, SignatureCheckedAssetSpendV3};
use novovm_protocol::native_query::AccountId;
pub use novovm_protocol::private_nov::{PrivateNovNoteOpeningV2, PrivateNovOutputV1};
use novovm_protocol::uca_number::ProofPositionV2;
use novovm_protocol::uca_receiving_number::{UcaAssetAccountNumberV1, UcaReceivingNumberV2};
use novovm_protocol::uca_spend::{spend_key_ref_v1, NATIVE_NOV_ASSET};
pub use novovm_protocol::uca_spend::{
    AssetSpendAuthorityV3, AssetSpendIntentV3, SignedAssetSpendV3,
};

#[cfg(feature = "native-client")]
pub mod native;

const BASE_UNITS_PER_NOV: u128 = 1_000_000_000;

/// Locally decoded positions. Callers must authenticate the corresponding records separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetAccountLocator {
    Default(UcaReceivingNumberV2),
    Additional(UcaAssetAccountNumberV1),
}

impl std::str::FromStr for AssetAccountLocator {
    type Err = anyhow::Error;

    fn from_str(number: &str) -> Result<Self> {
        if number.starts_with('4') {
            Ok(Self::Additional(number.parse()?))
        } else {
            Ok(Self::Default(number.parse()?))
        }
    }
}

impl AssetAccountLocator {
    pub fn identity_position(self) -> ProofPositionV2 {
        match self {
            Self::Default(number) => number.identity(),
            Self::Additional(number) => number.identity(),
        }
    }

    pub fn opening_position(self) -> ProofPositionV2 {
        match self {
            Self::Default(number) => number.receiving(),
            Self::Additional(number) => number.opening(),
        }
    }
}

/// Exact parsing without binary floats, exponents, signs or locale separators.
pub fn parse_nov_decimal(value: &str) -> Result<u128> {
    let (whole, fractional) = value.split_once('.').unwrap_or((value, ""));
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && fractional.len() <= 9
            && fractional.bytes().all(|b| b.is_ascii_digit())
            && (!value.contains('.') || !fractional.is_empty()),
        "invalid NOV amount"
    );
    let whole: u128 = whole.parse()?;
    let fractional_units = if fractional.is_empty() {
        0
    } else {
        fractional.parse::<u128>()? * 10u128.pow(9 - fractional.len() as u32)
    };
    whole
        .checked_mul(BASE_UNITS_PER_NOV)
        .and_then(|units| units.checked_add(fractional_units))
        .context("NOV amount overflows base units")
}

/// Chain input must come from the selected account and the verified chain view.
/// Nonce, epoch and heights are left explicit so callers can retry idempotently.
pub struct TransferRequest {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub authority: AssetSpendAuthorityV3,
    pub payer: Vec<u8>,
    pub recipient: Vec<u8>,
    pub authorization_epoch: u64,
    pub amount_base_units: u128,
    pub max_fee_base_units: u128,
    pub nonce: u64,
    pub not_before_height: u64,
    pub expires_at_height: u64,
}

impl TransferRequest {
    pub fn into_intent(self, asset_public_key: &[u8]) -> Result<AssetSpendIntentV3> {
        ensure!(self.amount_base_units > 0, "payment sum must be positive");
        let intent = AssetSpendIntentV3 {
            authority: self.authority,
            chain_id: self.chain_id,
            genesis: self.genesis,
            payer: self.payer,
            authorization_epoch: self.authorization_epoch,
            spend_key_ref: spend_key_ref_v1(asset_public_key)?,
            recipient: self.recipient,
            asset: NATIVE_NOV_ASSET,
            amount: self.amount_base_units,
            max_fee: self.max_fee_base_units,
            nonce: self.nonce,
            not_before_height: self.not_before_height,
            expires_at_height: self.expires_at_height,
            authority_update: None,
            recipient_creation: None,
        };
        intent.validate()?;
        Ok(intent)
    }
}

/// Reject tampered, wrong-chain or substituted signed commands before native admission.
pub fn verify_signed_transfer(
    verifier: &AssetSpendVerifierV3,
    expected: &AssetSpendIntentV3,
    bytes: &[u8],
) -> Result<SignatureCheckedAssetSpendV3> {
    let signed = SignedAssetSpendV3::decode(bytes)?;
    ensure!(
        signed.intent == *expected,
        "signed payment differs from the intended payment"
    );
    verifier.verify(signed)
}

/// Check an authenticated decryption against the locally selected account
/// and an already authenticated output. This does not determine chain finality
/// or spendability.
pub fn check_recovered_note(
    chain_id: u64,
    genesis: &[u8; 32],
    account: &AccountId,
    output: &PrivateNovOutputV1,
    ciphertext: &[u8],
    opening: &PrivateNovNoteOpeningV2,
) -> Result<u128> {
    ensure!(
        opening.owner.as_bytes() == account.as_bytes()
            && opening.output(chain_id, genesis, ciphertext)? == *output,
        "recovered NOV note does not match the output and selected account"
    );
    Ok(opening.amount)
}

#[cfg(all(target_os = "android", feature = "k13-android-offline", not(feature="k13-uca32"), not(test)))]
#[allow(dead_code, unused_imports)]
mod android_k13;
#[cfg(all(target_os = "android", feature = "k13-android-offline", not(feature="k13-uca32"), not(test)))]
use android_k13::native_pipeline;

#[cfg(all(feature = "k13-uca32", feature = "k13-android-offline"))]
pub mod uca32;
