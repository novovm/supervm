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

/// Completed AOEM outputs in applicant, treasury order. No opening or private
/// key is serialized. Obtain the economic pin, context and both authorities
/// independently from the same authenticated parent, never from an envelope.
pub struct EnrollmentRewardPacket<'a> {
    pub request: &'a [u8],
    pub recipients: [SignedNovViewingKey<'a>; 2],
    pub frame: &'a [u8],
    pub recovery_proofs: [&'a [u8]; 2],
}

impl EnrollmentRewardPacket<'_> {
    /// Assemble NUIR08 without re-encoding the signed NUIR06 request.
    /// Both verification callbacks must use the host's pinned AOEM verifier.
    /// The returned bytes grant no admission, finality or spending privilege.
    pub fn assemble(
        &self,
        owner: &novovm_exec::AoemExecFacade,
        context: &RewardContext,
        economic_pin: [u8; 32],
        authorities: [&ExpectedNovRecipientAuthority<'_>; 2],
        verify_pair: impl FnOnce(&[u8; 647], u64, &[u8; 27968]) -> Result<bool>,
        mut verify_recovery: impl FnMut(&[u128; 13], &[u8]) -> Result<bool>,
    ) -> Result<Vec<u8>> {
        use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
        ensure!(
            economic_pin != [0; 32],
            "missing authenticated economic domain"
        );
        let signed = SignedEconomicEnrollmentV1::decode(self.request)?;
        ensure!(
            signed.receiving_public_key == self.recipients[0].controller_public_key
                && signed.treasury_account == context.treasury
                && signed.founder_asset_account.is_none()
                && signed.sponsor.is_none(),
            "wrong enrollment recipient or fee source"
        );
        let first = owner.verify_paid_first_enrollment(
            &signed,
            context.chain,
            context.genesis,
            context.position.height,
        )?;
        owner.verify_enrollment_economics(
            context.chain,
            context.genesis,
            first.intent_digest(),
            first.root_public_key(),
            novovm_exec::economic_enrollment::EnrollmentAccountProof {
                intent: signed.check_shape()?.1,
                receiving_public_key: &signed.receiving_public_key,
                receiving_signature: &signed.receiving_signature,
            },
            None,
        )?;
        let verifier =
            owner.mldsa_runtime_v1(novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65)?;
        for (authority, grant) in authorities.into_iter().zip(&self.recipients) {
            crate::verify_receiving_viewing_key(&verifier, authority, grant)?;
        }
        let envelope = packet::encode(
            economic_pin,
            self.request,
            self.frame,
            self.recipients.each_ref().map(|r| r.claim),
            self.recipients.each_ref().map(|r| r.signature),
            self.recipients[1].controller_public_key,
        )?;
        let raw = packet::encode_with_recovery(&envelope, self.recovery_proofs)?;
        let decoded = packet::decode(&raw)?;
        let actual = &decoded.context;
        ensure!(
            decoded.request == self.request
                && decoded.economic_pin == economic_pin
                && actual.chain == context.chain
                && actual.genesis == context.genesis
                && actual.position == context.position
                && actual.parent == context.parent
                && actual.treasury == context.treasury,
            "reward packet differs from authenticated enrollment"
        );
        let instances = decoded.recovery_instances(context.prior_count)?;
        ensure!(
            verify_pair(
                decoded.frame[..647].try_into()?,
                decoded.claims[1].authorization_epoch,
                decoded.frame[683..].try_into()?,
            )?,
            "invalid reward proof"
        );
        let proofs = decoded
            .recovery_proofs
            .ok_or_else(|| anyhow::anyhow!("missing recovery proofs"))?;
        for (instance, proof) in instances.iter().zip(proofs) {
            ensure!(
                verify_recovery(instance, proof)?,
                "invalid ordered recovery proof"
            );
        }
        Ok(raw)
    }
}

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
