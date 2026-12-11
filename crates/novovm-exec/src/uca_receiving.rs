//! Verify an account opening signature through the qualified AOEM owner.
use crate::{
    pq_signature::{AoemMldsaParameterSet, MldsaVerifier},
    AoemExecFacade,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    native_query::AccountId,
    uca_receiving::{
        ReceivingBindingIntentV1, SignedReceivingBindingV1, ACCOUNT_SIGNATURE_CONTEXT_V1,
    },
    uca_spend::spend_key_ref_v1,
};

/// Account-key signature evidence. Native execution still resolves the UCA
/// number and checks issuance against the authenticated chain state.
pub struct CheckedReceivingBindingV1(SignedReceivingBindingV1);

impl CheckedReceivingBindingV1 {
    pub fn intent(&self) -> &ReceivingBindingIntentV1 {
        &self.0.intent
    }

    pub fn receiving_public_key(&self) -> &[u8] {
        &self.0.account_public_key
    }

    pub fn account(&self) -> Result<AccountId> {
        Ok(self.0.intent.account()?)
    }
}

pub struct ReceivingBindingVerifierV1<'a>(MldsaVerifier<'a>);

impl<'a> ReceivingBindingVerifierV1<'a> {
    pub fn new(facade: &'a AoemExecFacade) -> Result<Self> {
        Ok(Self(
            facade.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?,
        ))
    }

    pub fn verify(&self, signed: SignedReceivingBindingV1) -> Result<CheckedReceivingBindingV1> {
        let message = signed.intent.signing_bytes()?;
        ensure!(
            spend_key_ref_v1(&signed.account_public_key)? == signed.intent.account_key_ref,
            "asset account public key reference does not match the receiving intent"
        );
        self.0
            .verify(
                &signed.account_public_key,
                &message,
                ACCOUNT_SIGNATURE_CONTEXT_V1,
                &signed.signature,
            )
            .context("verify NOV account opening signature")?;
        Ok(CheckedReceivingBindingV1(signed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_protocol::{uca_number::UcaOriginV1, uca_receiving::ReceivingPurposeV1};

    #[test]
    #[ignore = "requires an explicitly supplied qualified AOEM runtime"]
    fn aoem_checks_one_account_signature_and_the_signed_uca_number() -> Result<()> {
        let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM test library")?;
        let facade = AoemExecFacade::open(std::path::Path::new(&path), Default::default())?;
        let signer = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let account_key = signer.generate_keypair()?;
        let other_key = signer.generate_keypair()?;
        let intent = ReceivingBindingIntentV1 {
            chain_id: 11,
            genesis: [1; 32],
            uca_number: UcaOriginV1 {
                height: 8,
                index: 1,
            },
            purpose: ReceivingPurposeV1::NodeService,
            account_key_ref: spend_key_ref_v1(&account_key.public_key)?,
            valid_from_height: 30,
            valid_until_height: 40,
        };
        let verifier = ReceivingBindingVerifierV1::new(&facade)?;
        let message = intent.signing_bytes()?;
        let signed = SignedReceivingBindingV1 {
            intent,
            account_public_key: account_key.public_key.clone(),
            signature: signer.sign(
                &account_key.public_key,
                &account_key.expanded_secret_key,
                &message,
                ACCOUNT_SIGNATURE_CONTEXT_V1,
            )?,
        };
        let checked = verifier.verify(SignedReceivingBindingV1::decode(&signed.encode()?)?)?;
        assert_eq!(checked.intent(), &signed.intent);
        assert_eq!(checked.receiving_public_key(), account_key.public_key);
        assert_eq!(checked.account()?, signed.intent.account()?);

        let mut wrong_signature = signed.clone();
        wrong_signature.signature = signer.sign(
            &other_key.public_key,
            &other_key.expanded_secret_key,
            &message,
            ACCOUNT_SIGNATURE_CONTEXT_V1,
        )?;
        assert!(verifier.verify(wrong_signature).is_err());
        let mut wrong_key = signed.clone();
        wrong_key.account_public_key = other_key.public_key;
        assert!(verifier.verify(wrong_key).is_err());
        let mut wrong_purpose = signed.clone();
        wrong_purpose.intent.purpose = ReceivingPurposeV1::Wallet;
        assert!(verifier.verify(wrong_purpose).is_err());
        let mut wrong_number = signed;
        wrong_number.intent.uca_number.index += 1;
        assert!(verifier.verify(wrong_number).is_err());
        Ok(())
    }
}
