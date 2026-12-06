//! Verify both roles of a receiving binding through the qualified AOEM owner.
use crate::{
    pq_signature::{AoemMldsaParameterSet, MldsaVerifier},
    AoemExecFacade,
};
use anyhow::{ensure, Context, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_protocol::{
    uca_receiving::{
        ReceivingBindingIntentV1, SignedReceivingBindingV1, ACCOUNT_SIGNATURE_CONTEXT_V1,
        OWNER_SIGNATURE_CONTEXT_V1,
    },
    uca_spend::spend_key_ref_v1,
};

/// Cryptographically verified request. The native execution owner still has to
/// check both current controllers and the account/revision against parent state.
pub struct CheckedReceivingBindingV1(SignedReceivingBindingV1);

impl CheckedReceivingBindingV1 {
    pub fn intent(&self) -> &ReceivingBindingIntentV1 {
        &self.0.intent
    }

    pub fn receiving_public_key(&self) -> &[u8] {
        &self.0.controller.public_key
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
            derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &signed.owner.public_key)
                == signed.intent.owner_key_ref,
            "UCA owner key reference does not match the receiving intent"
        );
        ensure!(
            spend_key_ref_v1(&signed.controller.public_key)? == signed.intent.controller_key_ref,
            "asset account controller key reference does not match the receiving intent"
        );
        self.0
            .verify(
                &signed.owner.public_key,
                &message,
                OWNER_SIGNATURE_CONTEXT_V1,
                &signed.owner.signature,
            )
            .context("verify UCA owner receiving signature")?;
        self.0
            .verify(
                &signed.controller.public_key,
                &message,
                ACCOUNT_SIGNATURE_CONTEXT_V1,
                &signed.controller.signature,
            )
            .context("verify asset account controller receiving signature")?;
        Ok(CheckedReceivingBindingV1(signed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_protocol::{
        native_query::{AccountId, UcaIdentityIdV1},
        uca_receiving::{ReceivingPurposeV1, ReceivingSignatureV1},
    };

    #[test]
    #[ignore = "requires an explicitly supplied qualified AOEM runtime"]
    fn aoem_checks_original_and_separate_receiving_keys() -> Result<()> {
        let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM test library")?;
        let facade = AoemExecFacade::open(std::path::Path::new(&path), Default::default())?;
        let signer = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let owner = signer.generate_keypair()?;
        let separate = signer.generate_keypair()?;
        let intent = ReceivingBindingIntentV1 {
            chain_id: 11,
            genesis: [1; 32],
            identity: UcaIdentityIdV1::new("uca:receipt").map_err(anyhow::Error::msg)?,
            account: AccountId::Bytes32([2; 32]),
            purpose: ReceivingPurposeV1::NodeService,
            owner_key_ref: derive_primary_key_ref_from_binding_v1(
                UcaKeyAlgo::Mldsa65,
                &owner.public_key,
            )
            .try_into()
            .map_err(|_| anyhow::anyhow!("unexpected owner reference width"))?,
            controller_key_ref: spend_key_ref_v1(&owner.public_key)?,
            account_epoch: 1,
            expected_revision: 0,
            valid_from_height: 30,
            valid_until_height: 40,
        };
        let verifier = ReceivingBindingVerifierV1::new(&facade)?;
        for controller in [&owner, &separate] {
            let intent = ReceivingBindingIntentV1 {
                controller_key_ref: spend_key_ref_v1(&controller.public_key)?,
                ..intent.clone()
            };
            let message = intent.signing_bytes()?;
            let signed = SignedReceivingBindingV1 {
                intent,
                owner: ReceivingSignatureV1 {
                    public_key: owner.public_key.clone(),
                    signature: signer.sign(
                        &owner.public_key,
                        &owner.expanded_secret_key,
                        &message,
                        OWNER_SIGNATURE_CONTEXT_V1,
                    )?,
                },
                controller: ReceivingSignatureV1 {
                    public_key: controller.public_key.clone(),
                    signature: signer.sign(
                        &controller.public_key,
                        &controller.expanded_secret_key,
                        &message,
                        ACCOUNT_SIGNATURE_CONTEXT_V1,
                    )?,
                },
            };
            let checked = verifier.verify(SignedReceivingBindingV1::decode(&signed.encode()?)?)?;
            assert_eq!(checked.intent(), &signed.intent);
            assert_eq!(checked.receiving_public_key(), controller.public_key);
            let mut replayed = signed.clone();
            replayed.controller.signature = replayed.owner.signature.clone();
            assert!(verifier.verify(replayed).is_err());
            let mut changed = signed;
            changed.intent.purpose = ReceivingPurposeV1::Wallet;
            assert!(verifier.verify(changed).is_err());
        }
        Ok(())
    }
}
