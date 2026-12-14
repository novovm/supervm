//! Local reference relation for confidential UCA asset review. Do not send
//! openings to a node. This computes a binding, never an admission receipt.
//! The caller must authenticate the state reader and controller, verify both
//! signatures and validate recovery encryption inside the protected boundary.
pub mod rep4;
use super::*;
use crate::{private_nov_k13, uca_spend::AssetSpendAuthorityV3};

/// Independent snapshot, not copied from the proposed payment.
pub struct Parent<'a> {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub height: u64,
    pub block_hash: [u8; 32],
    pub root: [u8; 32],
    pub effect_contract: [u8; 32],
    pub controller_account: [u8; 32],
    pub active_controller: Option<([u8; 32], u64)>,
    pub fee: &'a PrivateNovFeePolicyV1,
}

impl Parent<'_> {
    /// Recompute the public statement from an independently authorized intent
    /// and the exact note openings. No proof verdict is an input. Read must
    /// distinguish authenticated absence from unavailable or invalid state.
    /// The caller wraps the private authorization bytes immediately in a
    /// zeroizing owner, including on later state-read failures.
    pub fn review_statement<E: From<PrivateNovInputError>, M>(
        &self,
        public: &PrivateNovPublicInputsV1,
        intent: &AssetSpendIntentV3,
        payment: &PrivateNovPaymentWitnessV1<'_>,
        one_time_key: &[u8],
        protect: impl FnOnce(Vec<u8>) -> M,
        mut read: impl FnMut(&[u8; 32], &[u8]) -> Result<Option<Vec<u8>>, E>,
    ) -> Result<([u8; 96], M), E> {
        use PrivateNovInputError::*;
        if self.chain_id != public.chain_id
            || self.genesis != public.genesis
            || self.height != public.anchor_height
            || self.block_hash != public.anchor_block_hash
            || self.root != public.anchor_state_root
            || self.effect_contract != public.effect_contract
        {
            return Err(Domain.into());
        }
        if intent.authority != AssetSpendAuthorityV3::Controller
            || self.controller_account.as_slice() != intent.payer
            || intent.recipient.len() != 32
            || self.active_controller != Some((intent.spend_key_ref, intent.authorization_epoch))
            || one_time_key.iter().all(|b| *b == 0)
        {
            return Err(Payment.into());
        }
        if payment.consumed.len() != 1
            || payment.produced.len() != 3
            || payment.fee_outputs.len() != 1
            || payment.fee_outputs[0].recipient.as_bytes().len() != 32
            || payment
                .consumed
                .iter()
                .chain(payment.produced)
                .any(|n| n.recovery_ciphertext.len() != 137)
        {
            return Err(Shape.into());
        }
        self.fee.check_private_witness(intent, payment)?;
        let message = protect(public.checked_private_signing_bytes(intent, payment)?);
        let digest = self
            .fee
            .digest(self.chain_id, &self.genesis, &self.effect_contract)?;
        let statement =
            private_nov_k13::statement(public, &digest, one_time_key).map_err(|_| Payment)?;
        if statement[64..] == intent.spend_key_ref {
            return Err(Payment.into());
        }
        let input = payment.consumed[0].output;
        let note_key = |id| private_note_state_key_v1(self.chain_id, &self.genesis, id);
        if read(&self.root, &note_key(&input.note_commitment)?)?.as_deref()
            != Some(input.recovery_ciphertext_digest.as_slice())
        {
            return Err(Note.into());
        }
        let spent =
            private_nullifier_state_key_v1(self.chain_id, &self.genesis, &public.nullifiers[0])?;
        if read(&self.root, &spent)?.is_some() {
            return Err(Nullifier.into());
        }
        for output in &public.outputs {
            if read(&self.root, &note_key(&output.note_commitment)?)?.is_some() {
                return Err(Note.into());
            }
        }
        Ok((statement, message))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, NATIVE_NOV_ASSET};

    #[test]
    fn private_relation_rejects_faults_even_if_proof_is_accepted() {
        use PrivateNovInputError::*;
        // Local relation vectors only. No accounts, signatures or chain state issued.
        let key = [13; 32];
        let note = |owner, amount| PrivateNovNoteOpeningV2 {
            owner: AccountId::Bytes32([owner; 32]),
            amount,
            blinding: [owner; 32],
            nullifier_key_commitment: private_nov_nullifier_key_commitment_v1(&key),
        };
        let old = note(1, 100);
        let send = note(2, 60);
        let change = note(1, 39);
        let vault = note(3, 1);
        let fee = PrivateNovFeePolicyV1 {
            vault: vault.owner_reference(),
            rate_bps: 100,
            round_up: true,
            minimum: 1,
            maximum: 10,
        };
        let mut parent = Parent {
            chain_id: 1,
            genesis: [2; 32],
            height: 3,
            block_hash: [4; 32],
            root: [5; 32],
            effect_contract: [6; 32],
            controller_account: [1; 32],
            active_controller: Some(([7; 32], 1)),
            fee: &fee,
        };
        let mut intent = AssetSpendIntentV3 {
            authority: AssetSpendAuthorityV3::Controller,
            chain_id: 1,
            genesis: [2; 32],
            payer: vec![1; 32],
            recipient: vec![2; 32],
            asset: NATIVE_NOV_ASSET,
            amount: 60,
            max_fee: 1,
            nonce: 1,
            not_before_height: 4,
            expires_at_height: 5,
            authority_update: None,
            recipient_creation: None,
            authorization_epoch: 1,
            spend_key_ref: [7; 32],
        };
        fn witness(opening: &PrivateNovNoteOpeningV2) -> PrivateNovNoteWitnessV1<'_> {
            let recovery_ciphertext = &[9; 137];
            PrivateNovNoteWitnessV1 {
                opening,
                output: opening.output(1, &[2; 32], recovery_ciphertext).unwrap(),
                recovery_ciphertext,
            }
        }
        let input = witness(&old).output;
        let input_key = private_note_state_key_v1(1, &[2; 32], &input.note_commitment).unwrap();
        let evaluate = |p: &Parent<'_>,
                        intent: &AssetSpendIntentV3,
                        send: &PrivateNovNoteOpeningV2,
                        change: &PrivateNovNoteOpeningV2,
                        spent: bool,
                        missing: bool| {
            let outputs = [witness(send), witness(change), witness(&vault)];
            let public = PrivateNovPublicInputsV1 {
                chain_id: 1,
                genesis: [2; 32],
                anchor_height: 3,
                anchor_block_hash: [4; 32],
                anchor_state_root: [5; 32],
                effect_contract: [6; 32],
                nullifiers: vec![private_nov_note_nullifier_v1(1, &[2; 32], &input, &key)],
                outputs: outputs.iter().map(|n| n.output).collect(),
            };
            let payment = PrivateNovPaymentWitnessV1 {
                consumed: &[witness(&old)],
                input_nullifier_keys: &[&key],
                produced: &outputs,
                recipient_index: 0,
                fee_outputs: &[PrivateNovFeeOutputV1 {
                    index: 2,
                    recipient: &vault.owner,
                    amount: 1,
                }],
            };
            p.review_statement::<PrivateNovInputError, _>(
                &public,
                intent,
                &payment,
                &[8; MLDSA65_PUBLIC_KEY_BYTES],
                drop,
                |root, k| {
                    assert_eq!(*root, [5; 32]);
                    Ok(if k == input_key {
                        (!missing).then(|| input.recovery_ciphertext_digest.to_vec())
                    } else {
                        spent.then(Vec::new)
                    })
                },
            )
        };
        assert!(evaluate(&parent, &intent, &send, &change, false, false).is_ok());
        // Even a correctly declared fee cannot cover a treasury input
        // hidden among user notes or a fee note directed elsewhere.
        let allocations = [PrivateNovFeeOutputV1 {
            index: 2,
            recipient: &vault.owner,
            amount: 1,
        }];
        let outputs = [witness(&send), witness(&change), witness(&vault)];
        let inputs = [witness(&old)];
        let review = PrivateNovPaymentWitnessV1 {
            consumed: &inputs,
            input_nullifier_keys: &[&key],
            produced: &outputs,
            recipient_index: 0,
            fee_outputs: &allocations,
        };
        fee.check_private_witness(&intent, &review).unwrap();
        let mixed = [witness(&old), witness(&vault)];
        let mixed_review = PrivateNovPaymentWitnessV1 {
            consumed: &mixed,
            input_nullifier_keys: &[&key, &key],
            ..review
        };
        assert_eq!(fee.check_private_witness(&intent, &mixed_review), Err(Payment));
        let redirected = note(4, 1);
        let forged = [witness(&send), witness(&change), witness(&redirected)];
        let wrong_output = PrivateNovPaymentWitnessV1 {
            produced: &forged,
            ..review
        };
        assert_eq!(fee.check_private_witness(&intent, &wrong_output), Err(FeePolicy));
        let mut locked_intent = intent.clone();
        locked_intent.payer = vault.owner.as_bytes().to_vec();
        // Directing the payment back to the vault is not proof of a valid
        // restricted route. Neither is an empty fee schedule.
        locked_intent.recipient = locked_intent.payer.clone();
        assert_eq!(fee.check_private_payment(&locked_intent, &[]), Err(Payment));
        assert_eq!(fee.check_private_payment(&locked_intent, &allocations), Err(Payment));
        let locked = PrivateNovFeePolicyV1 {
            vault: old.owner_reference(),
            ..fee
        };
        parent.fee = &locked;
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Payment)
        );
        parent.fee = &fee;
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, true, false),
            Err(Nullifier)
        );
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, true),
            Err(Note)
        );
        assert_eq!(
            evaluate(&parent, &intent, &send, &note(1, 40), false, false),
            Err(Value)
        );
        assert_eq!(
            evaluate(&parent, &intent, &note(4, 60), &change, false, false),
            Err(Witness)
        );
        assert_eq!(
            evaluate(&parent, &intent, &send, &note(4, 39), false, false),
            Err(Witness)
        );
        intent.recipient.truncate(20);
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Payment)
        );
        intent.recipient = vec![2; 32];
        intent.authorization_epoch = 2;
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Payment)
        );
        intent.authorization_epoch = 1;
        intent.payer[31] ^= 1;
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Payment)
        );
        intent.payer[31] ^= 1;
        intent.spend_key_ref[31] ^= 1;
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Payment)
        );
        intent.spend_key_ref[31] ^= 1;
        parent.active_controller = None;
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Payment)
        );
        parent.root = [11; 32];
        assert_eq!(
            evaluate(&parent, &intent, &send, &change, false, false),
            Err(Domain)
        );
    }
}

/// Local protected adapter for the existing hidden_query_joint program.
/// Only the wallet's outgoing proposal is checked here. No participant or
/// coordinator receives all shares, and old state shares are never opened.
/// The caller must supply independent state pins and check BOTH signatures
/// with review_k13_uca32_authorizations before distributing any private pins.
#[cfg(feature = "k13-uca32")]
impl Parent<'_> {
    #[allow(clippy::too_many_arguments)]
    pub fn rep4_qualification_pins<E: From<PrivateNovInputError>, M>(
        &self,
        packet: &[u8],
        limit: usize,
        approved_statement: &[u8; 96],
        intent: &AssetSpendIntentV3,
        payment: &PrivateNovPaymentWitnessV1<'_>,
        epoch: u64,
        session: [u8; 32],
        state: &[[u8; 32]; 4],
        proposal: &[[i64; 28]; 4],
        protect: impl FnOnce(Vec<u8>) -> M,
        read: impl FnMut(&[u8; 32], &[u8]) -> Result<Option<Vec<u8>>, E>,
    ) -> Result<[[u8; rep4::PIN_BYTES]; 4], E> {
        use PrivateNovInputError::*;
        if epoch == 0 || session == [0; 32] || state.contains(&[0; 32]) {
            return Err(Domain.into());
        }
        let tx = PrivateNovTransactionV1::decode(packet, limit)?;
        let auth = private_nov_k13::Authorization::decode(tx.proof).map_err(|_| Wire)?;
        let (statement, _request) =
            self.review_statement(&tx.public, intent, payment, auth.public_key, protect, read)?;
        if statement != *approved_statement {
            return Err(Payment.into());
        }
        let fee = &payment.fee_outputs[0];
        if fee.amount != crate::native_economics::NOV_ATOMS_PER_NOV {
            return Err(FeePolicy.into());
        }
        let change = (0..3)
            .find(|i| *i != fee.index && *i != payment.recipient_index)
            .ok_or(Witness)?;
        let input = &payment.consumed[0];
        let value = |i: usize| {
            proposal
                .iter()
                .fold(0u64, |sum, row| sum.wrapping_add(row[i] as u64))
        };
        let mut diff = 0u64;
        for (i, word) in input.output.note_commitment.chunks_exact(4).enumerate() {
            diff |= value(i) ^ u64::from(u32::from_be_bytes(word.try_into().unwrap()));
        }
        for (j, n) in [
            input.opening.amount,
            intent.amount,
            payment.produced[payment.recipient_index].opening.amount,
            payment.produced[change].opening.amount,
            fee.amount,
        ]
        .into_iter()
        .enumerate()
        {
            for i in 0..4 {
                diff |= value(8 + 4 * j + i) ^ ((n >> (32 * i)) as u32 as u64);
            }
        }
        if diff != 0 {
            return Err(Witness.into());
        }
        let mut header = [0; rep4::HEADER];
        header[..8].copy_from_slice(&self.chain_id.to_be_bytes());
        header[8..40].copy_from_slice(&self.genesis);
        header[40..44].copy_from_slice(&rep4::PROFILE);
        header[44..52].copy_from_slice(&epoch.to_be_bytes());
        header[52..84].copy_from_slice(&self.block_hash);
        header[84..116].copy_from_slice(&self.root);
        header[116..].copy_from_slice(&session);
        Ok(rep4::bind(
            &header,
            packet,
            &statement,
            &tx.public.nullifiers[0],
            &std::array::from_fn(|i| tx.public.outputs[i].note_commitment),
            state,
            &std::array::from_fn(|i| rep4::share_hash(i, false, &proposal[i])),
        ))
    }
}
