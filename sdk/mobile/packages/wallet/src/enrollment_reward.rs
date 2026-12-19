//! Sender-side preparation for the detached NVRWD001 proof.
//! The node must separately authenticate the ordered prefix, registration and
//! current authorities. This helper cannot approve admission or issuance.
use crate::{
    private_recovery::prepare_reward_note, ExpectedNovRecipientAuthority, PreparedPrivateNote,
    SignedNovViewingKey,
};
use anyhow::{ensure, Result};
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_protocol::native_economics::{
    enrollment_amounts,
    reward::{Delivery, RewardContext, RewardStatement},
    EnrollmentFeeSource,
};
use zeroize::Zeroizing;

pub struct PreparedEnrollmentReward {
    notes: [PreparedPrivateNote; 2],
    viewing_public_keys: [[u8; 32]; 2],
    treasury_epoch: u64,
    statement: RewardStatement,
}

impl PreparedEnrollmentReward {
    /// Supply the applicant first and the treasury second. Both authorities
    /// must come from independently authenticated inputs, never from claims.
    pub fn prepare(
        verifier: &MldsaRuntime,
        context: &RewardContext,
        request: &[u8],
        recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
    ) -> Result<Self> {
        Self::prepare_inner(verifier, context, request, recipients, |_, _| Ok(()))
    }

    /// Local proof generation only. The callback must verify each proof
    /// against the supplied public instance before returning. Neither secret
    /// witness may escape the protected proving boundary.
    pub fn prepare_with_recovery(
        verifier: &MldsaRuntime,
        context: &RewardContext,
        request: &[u8],
        recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
        mut prove_and_verify: impl FnMut(&[u128; 13], &[u8; 241]) -> Result<Vec<u8>>,
    ) -> Result<(Self, [Vec<u8>; 2])> {
        let mut proofs = Vec::with_capacity(2);
        let prepared = Self::prepare_inner(
            verifier,
            context,
            request,
            recipients,
            |instance, witness| {
                let proof = prove_and_verify(instance, witness)?;
                ensure!(proof.len() == 49120, "invalid recovery proof width");
                proofs.push(proof);
                Ok(())
            },
        )?;
        Ok((
            prepared,
            proofs
                .try_into()
                .map_err(|_| anyhow::anyhow!("missing recovery proof"))?,
        ))
    }

    fn prepare_inner(
        verifier: &MldsaRuntime,
        context: &RewardContext,
        request: &[u8],
        recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
        mut prove: impl FnMut(&[u128; 13], &[u8; 241]) -> Result<()>,
    ) -> Result<Self> {
        let cost = enrollment_amounts(context.prior_count, EnrollmentFeeSource::Reward)?;
        let [(user, applicant), (treasury, vault)] = recipients;
        let notes = [
            prepare_reward_note(verifier, user, applicant, cost.recipient_atoms, &mut prove)?,
            prepare_reward_note(verifier, treasury, vault, cost.treasury_atoms, &mut prove)?,
        ];
        let deliveries = std::array::from_fn(|i| Delivery {
            claim: recipients[i].1.claim,
            output: &notes[i].output,
            ciphertext: &notes[i].recovery_ciphertext,
        });
        let statement = context.statement(request, deliveries)?;
        ensure!(
            statement.public_inputs().len() == 647,
            "unexpected reward statement"
        );
        Ok(Self {
            notes,
            viewing_public_keys: recipients.map(|(_, cert)| cert.claim.viewing_public_key),
            treasury_epoch: treasury.authorization_epoch,
            statement,
        })
    }

    /// Local AOEM call only. Never serialize or log the witness. The opening
    /// is the sender's original randomness, not recovered recipient plaintext.
    pub fn with_local_witness<T>(
        &self,
        prove: impl FnOnce(&[u8; 647], u64, &[u8; 256]) -> Result<T>,
    ) -> Result<T> {
        let mut witness = Zeroizing::new([0u8; 256]);
        for (i, part) in witness.as_chunks_mut::<128>().0.iter_mut().enumerate() {
            let opening = self.notes[i].opening();
            part[..32].copy_from_slice(opening.owner.as_bytes());
            part[32..64].copy_from_slice(&self.viewing_public_keys[i]);
            part[64..96].copy_from_slice(&opening.nullifier_key_commitment);
            part[96..].copy_from_slice(&opening.blinding);
        }
        prove(
            self.statement.public_inputs().try_into()?,
            self.treasury_epoch,
            &witness,
        )
    }

    pub fn into_notes(self) -> [PreparedPrivateNote; 2] {
        self.notes
    }
}
