//! Registration proof admission through the existing qualified ML-DSA owner.
use crate::{
    pq_signature::{AoemMldsaParameterSet, MldsaSigner, MldsaVerifyInput, OwnedMldsaVerifier},
    AoemExecFacade,
};
use anyhow::{ensure, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_protocol::uca_registration::{
    RegistrationCommand, SignedUcaRegistrationV1, UcaOriginClaimV1, UcaRegistrationIntentV1,
};
use novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES;
use sha2::{Digest, Sha256};

/// Proof of possession for a single chain and registration height. Name
/// availability and consensus activation still come from the state owner.
pub struct VerifiedUcaRegistrationV1 {
    command: RegistrationCommand,
    signed: SignedUcaRegistrationV1,
    height: u64,
    proof_id: [u8; 32],
}

impl VerifiedUcaRegistrationV1 {
    pub fn command(&self) -> RegistrationCommand {
        self.command
    }

    pub fn intent(&self) -> &UcaRegistrationIntentV1 {
        &self.signed.intent
    }

    pub fn public_key(&self) -> &[u8] {
        &self.signed.public_key
    }

    pub fn height(&self) -> u64 {
        self.height
    }

    pub fn origin_claim(&self) -> Option<&UcaOriginClaimV1> {
        self.signed.origin_claim.as_ref()
    }

    pub fn proof_id(&self) -> [u8; 32] {
        self.proof_id
    }
}

impl AoemExecFacade {
    pub fn sign_uca_registration_v1(
        &self,
        intent: UcaRegistrationIntentV1,
        public_key: &[u8],
        secret: &[u8],
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<SignedUcaRegistrationV1> {
        self.sign_registration_command(
            RegistrationCommand::Register,
            intent,
            public_key,
            secret,
            chain_id,
            genesis,
            height,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn sign_registration_command(
        &self,
        command: RegistrationCommand,
        intent: UcaRegistrationIntentV1,
        public_key: &[u8],
        secret: &[u8],
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<SignedUcaRegistrationV1> {
        let signed = SignedUcaRegistrationV1 {
            intent,
            public_key: public_key.to_vec(),
            signature: Vec::new(),
            origin_claim: None,
        };
        self.sign_registration(command, signed, secret, chain_id, genesis, height)
    }

    pub fn sign_uca_origin_claim(
        &self,
        intent: UcaRegistrationIntentV1,
        claim: UcaOriginClaimV1,
        public_key: &[u8],
        secret: &[u8],
        height: u64,
    ) -> Result<SignedUcaRegistrationV1> {
        let (chain_id, genesis) = (intent.chain_id, intent.genesis);
        let signed = SignedUcaRegistrationV1 {
            intent,
            public_key: public_key.to_vec(),
            signature: Vec::new(),
            origin_claim: Some(claim),
        };
        self.sign_registration(
            RegistrationCommand::ClaimOrigin,
            signed,
            secret,
            chain_id,
            genesis,
            height,
        )
    }

    fn sign_registration(
        &self,
        command: RegistrationCommand,
        mut signed: SignedUcaRegistrationV1,
        secret: &[u8],
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<SignedUcaRegistrationV1> {
        let message = registration_command_transcript(command, &signed, chain_id, genesis, height)?;
        signed.signature = MldsaSigner::new(&self.dynlib, AoemMldsaParameterSet::MlDsa65)?.sign(
            &signed.public_key,
            secret,
            &message,
            command.signature_context(),
        )?;
        signed.encode_command(command)?;
        self.verify_registration_command(command, signed.clone(), chain_id, genesis, height)?;
        Ok(signed)
    }

    pub fn verify_uca_registration_v1(
        &self,
        signed: SignedUcaRegistrationV1,
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<VerifiedUcaRegistrationV1> {
        self.verify_registration_command(
            RegistrationCommand::Register,
            signed,
            chain_id,
            genesis,
            height,
        )
    }

    pub fn verify_registration_command(
        &self,
        command: RegistrationCommand,
        signed: SignedUcaRegistrationV1,
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<VerifiedUcaRegistrationV1> {
        let message = registration_command_transcript(command, &signed, chain_id, genesis, height)?;
        self.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?
            .verify(
                &signed.public_key,
                &message,
                command.signature_context(),
                &signed.signature,
            )?;
        Ok(VerifiedUcaRegistrationV1 {
            command,
            proof_id: Sha256::digest(message).into(),
            signed,
            height,
        })
    }

    /// Verify all registration transcripts with the qualified ML-DSA vector
    /// owner and keep the exact original order for deterministic placement.
    pub fn verify_registration_batch(
        &self,
        commands: Vec<(SignedUcaRegistrationV1, RegistrationCommand)>,
        chain_id: u64,
        genesis: [u8; 32],
        height: u64,
    ) -> Result<Vec<VerifiedUcaRegistrationV1>> {
        ensure!(!commands.is_empty(), "empty UCA registration verification");
        let verifier = if commands.len() == 1 {
            None
        } else {
            self.registration_verifier
                .get_or_init(|| {
                    OwnedMldsaVerifier::new(self.dynlib.clone(), AoemMldsaParameterSet::MlDsa65)
                        .ok()
                })
                .as_ref()
        };
        let messages = commands
            .iter()
            .map(|(signed, command)| {
                registration_command_transcript(*command, signed, chain_id, genesis, height)
            })
            .collect::<Result<Vec<_>>>()?;
        let inputs = commands
            .iter()
            .zip(&messages)
            .map(|((signed, command), message)| MldsaVerifyInput {
                public_key: &signed.public_key,
                message,
                context: command.signature_context(),
                signature: &signed.signature,
            })
            .collect::<Vec<_>>();
        if let Some(Ok(outcomes)) = verifier.map(|verifier| verifier.verify_batch(&inputs)) {
            for outcome in outcomes {
                outcome?;
            }
        } else {
            // A backend or transport failure carries no verification result.
            // Keep consensus available through the same qualified scalar verifier.
            let scalar = self.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?;
            for input in inputs {
                scalar.verify(
                    input.public_key,
                    input.message,
                    input.context,
                    input.signature,
                )?;
            }
        }
        Ok(commands
            .into_iter()
            .zip(messages)
            .map(|((signed, command), message)| VerifiedUcaRegistrationV1 {
                command,
                proof_id: Sha256::digest(message).into(),
                signed,
                height,
            })
            .collect())
    }
}

/// Scope and key binding only. Callers cannot use this to grant signature authority.
pub fn registration_identity_from_key_ref(reference: &[u8]) -> String {
    use std::fmt::Write;
    let mut name = String::from("uca:");
    for byte in reference {
        write!(&mut name, "{byte:02x}").expect("String write");
    }
    name
}

pub fn registration_transcript_v1(
    signed: &SignedUcaRegistrationV1,
    chain_id: u64,
    genesis: [u8; 32],
    height: u64,
) -> Result<Vec<u8>> {
    registration_command_transcript(
        RegistrationCommand::Register,
        signed,
        chain_id,
        genesis,
        height,
    )
}

pub fn registration_command_transcript(
    command: RegistrationCommand,
    signed: &SignedUcaRegistrationV1,
    chain_id: u64,
    genesis: [u8; 32],
    height: u64,
) -> Result<Vec<u8>> {
    let intent = &signed.intent;
    ensure!(
        (command == RegistrationCommand::ClaimOrigin) == signed.origin_claim.is_some(),
        "origin evidence does not match registration command"
    );
    ensure!(
        intent.chain_id == chain_id
            && intent.genesis == genesis
            && (intent.valid_from_height..intent.valid_until_height).contains(&height),
        "registration proof is outside the chain or height scope"
    );
    ensure!(
        signed.public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
        "invalid registration public key length"
    );
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &signed.public_key);
    ensure!(
        reference.as_slice() == intent.primary_key_ref,
        "registration primary key reference does not match the signing key"
    );
    // A claim's name and full original key are authenticated against the captured parent state.
    if let Some(claim) = &signed.origin_claim {
        return Ok(claim.signing_bytes(intent)?);
    }
    if command == RegistrationCommand::ClaimNumber {
        return Ok(intent.signing_bytes_for(command)?);
    }
    // Legacy assigned names continue to live under their original binding.
    ensure!(
        intent.identity.as_str() == registration_identity_from_key_ref(&reference),
        "registration identity is not derived from the root key"
    );
    Ok(intent.signing_bytes()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AoemExecOpenOptions;
    use novovm_protocol::native_query::UcaIdentityIdV1;
    use std::path::Path;

    #[test]
    #[ignore = "requires explicitly qualified AOEM library"]
    fn native_uca_registration_verifies_exact_proof_and_scope() -> Result<()> {
        let library =
            std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").expect("set qualified library path");
        let owner = AoemExecFacade::open(Path::new(&library), AoemExecOpenOptions::default())?;
        let runtime = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let key = runtime.generate_keypair()?;
        let reference =
            derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key);
        let hex = reference
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let identity = UcaIdentityIdV1::new(&format!("uca:{hex}")).expect("canonical identity");
        let intent = UcaRegistrationIntentV1 {
            chain_id: 7,
            genesis: [9; 32],
            identity,
            primary_key_ref: reference.try_into().unwrap(),
            valid_from_height: 10,
            valid_until_height: 15,
        };
        let signed = owner.sign_uca_registration_v1(
            intent,
            &key.public_key,
            &key.expanded_secret_key,
            7,
            [9; 32],
            10,
        )?;
        let wire = signed.encode()?;
        assert_eq!(SignedUcaRegistrationV1::decode(&wire)?, signed);
        assert!(SignedUcaRegistrationV1::decode(&wire[..wire.len() - 1]).is_err());
        let verified = owner.verify_uca_registration_v1(signed.clone(), 7, [9; 32], 10)?;
        assert_eq!(verified.intent(), &signed.intent);
        assert_eq!(verified.height(), 10);
        assert_eq!(verified.public_key(), signed.public_key);
        assert!(owner
            .verify_uca_registration_v1(signed.clone(), 8, [9; 32], 10)
            .is_err());
        assert!(owner
            .verify_uca_registration_v1(signed.clone(), 7, [8; 32], 10)
            .is_err());
        assert!(owner
            .verify_uca_registration_v1(signed.clone(), 7, [9; 32], 15)
            .is_err());
        let mut different_name = signed.clone();
        different_name.intent.identity = UcaIdentityIdV1::new("uca:existing-name").unwrap();
        assert!(owner
            .verify_uca_registration_v1(different_name, 7, [9; 32], 10)
            .is_err());
        let mut tampered = signed;
        tampered.signature[0] ^= 1;
        assert!(owner
            .verify_uca_registration_v1(tampered, 7, [9; 32], 10)
            .is_err());
        Ok(())
    }
}
