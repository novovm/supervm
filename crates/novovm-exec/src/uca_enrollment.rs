//! Cryptographic admission of the root and first device for the same enrollment.
use crate::{
    pq_signature::AoemMldsaParameterSet, uca_registration::registration_transcript_v1,
    AoemExecFacade,
};
use anyhow::{ensure, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_protocol::{
    native_query::UcaIdentityIdV1,
    uca_application::{application_grant_allows_height, ApplicationGrantSelectorV1},
    uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_registration::SignedUcaRegistrationV1,
    uca_spend::MLDSA65_PUBLIC_KEY_BYTES,
};
use sha2::{Digest, Sha256};

/// Keep existing deployed selector derivations for NOVONET and application services.
pub fn first_enrollment_selector(
    chain_id: u64,
    genesis: [u8; 32],
    identity: UcaIdentityIdV1,
    application: [u8; 32],
    service: [u8; 32],
    device_public_key: &[u8],
) -> Result<ApplicationGrantSelectorV1> {
    ensure!(
        device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
        "invalid first device public key"
    );
    let novonet = ApplicationGrantSelectorV1::novonet_self_device(
        chain_id,
        genesis,
        identity.clone(),
        device_public_key,
    );
    if application == novonet.application || service == novonet.service {
        ensure!(
            application == novonet.application && service == novonet.service,
            "incomplete NOVONET self-device scope"
        );
        novonet.validate()?;
        return Ok(novonet);
    }
    let chat = ApplicationGrantSelectorV1::novochat_self_device(
        chain_id,
        genesis,
        identity.clone(),
        device_public_key,
    );
    if service == chat.service {
        ensure!(
            application == chat.application,
            "incomplete NOVOCHAT self-device scope"
        );
        chat.validate()?;
        return Ok(chat);
    }
    let selector = ApplicationGrantSelectorV1 {
        chain_id,
        genesis,
        identity,
        application,
        service,
        device: derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, device_public_key)
            .as_slice()
            .try_into()?,
    };
    selector.validate()?;
    Ok(selector)
}

/// Checks scope and key references without signature authority. Both signers use this transcript.
pub fn first_enrollment_transcript(
    signed: &SignedUcaFirstEnrollmentV1,
    chain_id: u64,
    genesis: [u8; 32],
    height: u64,
) -> Result<Vec<u8>> {
    ensure!(
        signed.root_public_key != signed.device_public_key,
        "root and device keys must be distinct"
    );
    let intent = &signed.intent;
    let registration = SignedUcaRegistrationV1 {
        intent: intent.registration.clone(),
        public_key: signed.root_public_key.clone(),
        signature: Vec::new(),
        origin_claim: None,
    };
    registration_transcript_v1(&registration, chain_id, genesis, height)?;
    let expected = first_enrollment_selector(
        chain_id,
        genesis,
        registration.intent.identity,
        intent.device_scope.application,
        intent.device_scope.service,
        &signed.device_public_key,
    )?;
    ensure!(
        intent.device_scope == expected,
        "first enrollment device key or scope differs"
    );
    ensure!(
        application_grant_allows_height(intent.expires_at_height, height),
        "first device authority has expired"
    );
    Ok(intent.signing_bytes()?)
}

/// Carries cryptographically checked material into the original immutable-parent executor.
pub struct VerifiedUcaFirstEnrollmentV1 {
    signed: SignedUcaFirstEnrollmentV1,
    height: u64,
    intent_digest: [u8; 32],
}

impl VerifiedUcaFirstEnrollmentV1 {
    pub fn intent(&self) -> &UcaFirstEnrollmentIntentV1 {
        &self.signed.intent
    }

    pub fn root_public_key(&self) -> &[u8] {
        &self.signed.root_public_key
    }

    pub fn device_public_key(&self) -> &[u8] {
        &self.signed.device_public_key
    }

    pub fn height(&self) -> u64 {
        self.height
    }

    pub fn intent_digest(&self) -> [u8; 32] {
        self.intent_digest
    }
}

impl AoemExecFacade {
    pub fn verify_first_enrollment(
        &self,
        signed: SignedUcaFirstEnrollmentV1,
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<VerifiedUcaFirstEnrollmentV1> {
        let message = first_enrollment_transcript(&signed, chain_id, genesis, height)?;
        let intent_digest = Sha256::digest(&message).into();
        self.verify_first_enrollment_signatures(signed, height, intent_digest, &message)
    }

    pub fn verify_paid_first_enrollment(
        &self,
        envelope: &novovm_protocol::native_economics::SignedEconomicEnrollmentV1,
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<VerifiedUcaFirstEnrollmentV1> {
        let (signed, binding) = envelope.check_shape()?;
        let canonical = first_enrollment_transcript(&signed, chain_id, genesis, height)?;
        let intent_digest = Sha256::digest(canonical).into();
        ensure!(
            binding.enrollment_intent_digest == intent_digest,
            "paid enrollment is outside its signed UCA intent"
        );
        let message = novovm_protocol::native_economics::SignedEconomicEnrollmentV1::registration_signing_bytes(
            &binding, envelope.treasury_account,
        )?;
        self.verify_first_enrollment_signatures(signed, height, intent_digest, &message)
    }

    fn verify_first_enrollment_signatures(
        &self,
        signed: SignedUcaFirstEnrollmentV1,
        height: u64,
        intent_digest: [u8; 32],
        message: &[u8],
    ) -> Result<VerifiedUcaFirstEnrollmentV1> {
        let verifier = self.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?;
        verifier.verify(
            &signed.root_public_key,
            message,
            FIRST_ENROLLMENT_ROOT_CONTEXT,
            &signed.root_signature,
        )?;
        verifier.verify(
            &signed.device_public_key,
            message,
            FIRST_ENROLLMENT_DEVICE_CONTEXT,
            &signed.device_signature,
        )?;
        Ok(VerifiedUcaFirstEnrollmentV1 {
            signed,
            height,
            intent_digest,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AoemExecOpenOptions;
    use novovm_protocol::{
        uca_application::APPLICATION_GRANT_NO_EXPIRY, uca_registration::UcaRegistrationIntentV1,
    };
    use std::path::Path;

    #[test]
    #[ignore = "requires explicitly qualified AOEM library"]
    fn first_enrollment_requires_both_holders_and_exact_scope() -> Result<()> {
        let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
            .ok_or_else(|| anyhow::anyhow!("set qualified library path"))?;
        let owner = AoemExecFacade::open(Path::new(&library), AoemExecOpenOptions::default())?;
        let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let root = runtime.generate_keypair()?;
        let device = runtime.generate_keypair()?;
        let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root.public_key);
        let hex = key_ref
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let identity = UcaIdentityIdV1::new(&format!("uca:{hex}")).map_err(anyhow::Error::msg)?;
        let selector = first_enrollment_selector(
            7,
            [9; 32],
            identity.clone(),
            [3; 32],
            [4; 32],
            &device.public_key,
        )?;
        let mut signed = SignedUcaFirstEnrollmentV1 {
            intent: UcaFirstEnrollmentIntentV1 {
                registration: UcaRegistrationIntentV1 {
                    chain_id: 7,
                    genesis: [9; 32],
                    identity,
                    primary_key_ref: key_ref.as_slice().try_into()?,
                    valid_from_height: 10,
                    valid_until_height: 15,
                },
                device_scope: selector,
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
            },
            root_public_key: root.public_key.clone(),
            device_public_key: device.public_key.clone(),
            root_signature: Vec::new(),
            device_signature: Vec::new(),
        };
        let message = first_enrollment_transcript(&signed, 7, [9; 32], 10)?;
        signed.root_signature = runtime.sign(
            &root.public_key,
            &root.expanded_secret_key,
            &message,
            FIRST_ENROLLMENT_ROOT_CONTEXT,
        )?;
        signed.device_signature = runtime.sign(
            &device.public_key,
            &device.expanded_secret_key,
            &message,
            FIRST_ENROLLMENT_DEVICE_CONTEXT,
        )?;
        let wire = signed.encode()?;
        let verified = owner.verify_first_enrollment(
            SignedUcaFirstEnrollmentV1::decode(&wire)?,
            7,
            [9; 32],
            10,
        )?;
        assert_eq!(verified.intent(), &signed.intent);
        assert_eq!(verified.root_public_key(), root.public_key);
        assert_eq!(verified.height(), 10);
        assert_eq!(
            verified.intent_digest(),
            <[u8; 32]>::from(Sha256::digest(message))
        );
        assert!(owner
            .verify_first_enrollment(signed.clone(), 8, [9; 32], 10)
            .is_err());
        assert!(owner
            .verify_first_enrollment(signed.clone(), 7, [9; 32], 15)
            .is_err());
        let mut wrong_purpose = signed.clone();
        wrong_purpose.intent.device_scope.application[0] ^= 1;
        assert!(owner
            .verify_first_enrollment(wrong_purpose, 7, [9; 32], 10)
            .is_err());
        let mut missing_device_signature = signed.clone();
        missing_device_signature.device_signature.clear();
        assert!(owner
            .verify_first_enrollment(missing_device_signature, 7, [9; 32], 10)
            .is_err());
        std::mem::swap(&mut signed.root_signature, &mut signed.device_signature);
        assert!(owner
            .verify_first_enrollment(signed, 7, [9; 32], 10)
            .is_err());
        Ok(())
    }
}
