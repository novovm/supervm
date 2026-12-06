//! Verifies authorizations for the asset side of native UCA enrollment.
use crate::{pq_signature::AoemMldsaParameterSet, AoemExecFacade};
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    native_economics::{
        founder_genesis_enrollment_amounts, EnrollmentAccountIntent, EnrollmentAmounts,
        EnrollmentSponsorIntent, FounderEnrollmentIntent, ENROLLMENT_RECEIVING_CONTEXT,
        ENROLLMENT_SPONSOR_CONTEXT, FOUNDER_ENROLLMENT_CONTEXT,
    },
    native_query::AccountId,
    uca_spend::spend_key_ref_v1,
};

pub struct EnrollmentAccountProof<'a> {
    pub intent: EnrollmentAccountIntent,
    pub receiving_public_key: &'a [u8],
    pub receiving_signature: &'a [u8],
}

pub struct EnrollmentSponsorProof<'a> {
    pub intent: EnrollmentSponsorIntent,
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
}

/// Read by the state owner from the approved genesis and the already
/// authenticated first-enrollment intent. Never supplied by an applicant.
#[derive(Clone, Copy)]
pub struct FounderEnrollmentAuthority {
    pub height: u64,
    pub nonfounder_count: u64,
    pub intent: FounderEnrollmentIntent,
}

pub struct FounderEnrollmentProof<'a> {
    pub asset_public_key: &'a [u8],
    pub signature: &'a [u8],
}

/// This result carries signature evidence only. The executor still checks the
/// current sponsor controller, nonce, balance and enrollment eligibility.
pub struct VerifiedEnrollmentEconomics {
    receiving_account: AccountId,
    sponsor: Option<EnrollmentSponsorIntent>,
}

impl VerifiedEnrollmentEconomics {
    pub fn receiving_account(&self) -> AccountId {
        self.receiving_account
    }

    pub fn sponsor(&self) -> Option<EnrollmentSponsorIntent> {
        self.sponsor
    }
}

impl AoemExecFacade {
    pub fn verify_founder_enrollment(
        &self,
        authority: FounderEnrollmentAuthority,
        proof: FounderEnrollmentProof<'_>,
    ) -> Result<EnrollmentAmounts> {
        let amounts =
            founder_genesis_enrollment_amounts(authority.height, authority.nonfounder_count)?;
        ensure!(
            spend_key_ref_v1(proof.asset_public_key)? == authority.intent.asset_key_ref,
            "founder receiving proof must use the asset key approved by genesis"
        );
        self.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?
            .verify(
                proof.asset_public_key,
                &authority.intent.signing_bytes()?,
                FOUNDER_ENROLLMENT_CONTEXT,
                proof.signature,
            )
            .context("verify the genesis founder's first receiving binding")?;
        Ok(amounts)
    }

    /// The expected domain, digest and owner must come from the independently
    /// verified native first-enrollment proof, never an untrusted asset packet.
    pub fn verify_enrollment_economics(
        &self,
        chain_id: u64,
        genesis: [u8; 32],
        enrollment_intent_digest: [u8; 32],
        identity_owner_public_key: &[u8],
        account: EnrollmentAccountProof<'_>,
        sponsor: Option<EnrollmentSponsorProof<'_>>,
    ) -> Result<VerifiedEnrollmentEconomics> {
        ensure!(
            account.intent.chain_id == chain_id
                && account.intent.genesis == genesis
                && account.intent.enrollment_intent_digest == enrollment_intent_digest,
            "receiving proof does not bind to the accepted UCA intent"
        );
        ensure!(
            spend_key_ref_v1(account.receiving_public_key)? == account.intent.receiving_key_ref,
            "receiving proof must use its declared asset key"
        );
        let verifier = self.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?;
        let account_message = account.intent.signing_bytes()?;
        verifier
            .verify(
                account.receiving_public_key,
                &account_message,
                ENROLLMENT_RECEIVING_CONTEXT,
                account.receiving_signature,
            )
            .context("verify receiving account key possession")?;

        let sponsor = sponsor
            .map(|proof| -> Result<_> {
                ensure!(
                    proof.public_key != identity_owner_public_key
                        && spend_key_ref_v1(proof.public_key)? == proof.intent.payer_key_ref,
                    "enrollment sponsor key differs from the signed payer key"
                );
                verifier
                    .verify(
                        proof.public_key,
                        &proof.intent.signing_bytes(&account.intent)?,
                        ENROLLMENT_SPONSOR_CONTEXT,
                        proof.signature,
                    )
                    .context("verify sponsor authorization for the identity fee")?;
                Ok(proof.intent)
            })
            .transpose()?;
        Ok(VerifiedEnrollmentEconomics {
            receiving_account: account.intent.receiving_account()?,
            sponsor,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AoemExecOpenOptions;
    use std::path::Path;

    #[test]
    #[ignore = "requires the packaged AOEM ML-DSA-65 runtime"]
    fn verifies_the_exact_asset_appointment_and_sponsor_with_aoem() -> Result<()> {
        let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM runtime path")?;
        let facade = AoemExecFacade::open(Path::new(&library), AoemExecOpenOptions::default())?;
        let signer = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let owner = signer.generate_keypair()?;
        let receiving = signer.generate_keypair()?;
        let payer = signer.generate_keypair()?;
        let intent = EnrollmentAccountIntent {
            founder_asset_account: None,
            chain_id: 123,
            genesis: [1; 32],
            enrollment_intent_digest: [2; 32],
            receiving_key_ref: spend_key_ref_v1(&receiving.public_key)?,
        };
        let fee = EnrollmentSponsorIntent {
            kind: novovm_protocol::native_economics::EnrollmentSponsorKind::Direct,
            payer: AccountId::Bytes20([3; 20]),
            payer_key_ref: spend_key_ref_v1(&payer.public_key)?,
            authorization_epoch: 4,
            nonce: 5,
        };
        let payload = intent.signing_bytes()?;
        let receiving_signature = signer.sign(
            &receiving.public_key,
            &receiving.expanded_secret_key,
            &payload,
            ENROLLMENT_RECEIVING_CONTEXT,
        )?;
        let sponsor_signature = signer.sign(
            &payer.public_key,
            &payer.expanded_secret_key,
            &fee.signing_bytes(&intent)?,
            ENROLLMENT_SPONSOR_CONTEXT,
        )?;
        let proof = || EnrollmentAccountProof {
            intent,
            receiving_public_key: &receiving.public_key,
            receiving_signature: &receiving_signature,
        };
        let sponsor = |intent| EnrollmentSponsorProof {
            intent,
            public_key: &payer.public_key,
            signature: &sponsor_signature,
        };
        let verify = |digest, account, sponsor| {
            facade.verify_enrollment_economics(
                intent.chain_id,
                intent.genesis,
                digest,
                &owner.public_key,
                account,
                sponsor,
            )
        };
        let approved = verify(intent.enrollment_intent_digest, proof(), Some(sponsor(fee)))?;
        assert_eq!(approved.receiving_account(), intent.receiving_account()?);
        assert_eq!(approved.sponsor(), Some(fee));
        assert!(verify([9; 32], proof(), Some(sponsor(fee))).is_err());
        let changed = EnrollmentSponsorIntent {
            nonce: fee.nonce + 1,
            ..fee
        };
        assert!(verify(
            intent.enrollment_intent_digest,
            proof(),
            Some(sponsor(changed))
        )
        .is_err());
        let swapped = EnrollmentAccountProof {
            receiving_signature: &sponsor_signature,
            ..proof()
        };
        assert!(verify(intent.enrollment_intent_digest, swapped, None).is_err());

        let founder_intent = FounderEnrollmentIntent {
            chain_id: intent.chain_id,
            genesis: intent.genesis,
            enrollment_intent_digest: intent.enrollment_intent_digest,
            asset_account: intent.receiving_account()?,
            asset_key_ref: intent.receiving_key_ref,
        };
        let founder_signature = signer.sign(
            &receiving.public_key,
            &receiving.expanded_secret_key,
            &founder_intent.signing_bytes()?,
            FOUNDER_ENROLLMENT_CONTEXT,
        )?;
        let first = FounderEnrollmentAuthority {
            height: 1,
            nonfounder_count: 0,
            intent: founder_intent,
        };
        let founder_proof = || FounderEnrollmentProof {
            asset_public_key: &receiving.public_key,
            signature: &founder_signature,
        };
        let founder_amounts = facade.verify_founder_enrollment(first, founder_proof())?;
        assert_eq!(founder_amounts.treasury_atoms, 0);
        assert_eq!(founder_amounts.total_issuance_atoms, 0);
        assert_eq!(founder_amounts.next_nonfounder_count, 0);
        let later = FounderEnrollmentAuthority { height: 2, ..first };
        assert!(facade
            .verify_founder_enrollment(later, founder_proof())
            .is_err());
        let other = FounderEnrollmentProof {
            asset_public_key: &payer.public_key,
            ..founder_proof()
        };
        assert!(facade.verify_founder_enrollment(first, other).is_err());
        Ok(())
    }
}
