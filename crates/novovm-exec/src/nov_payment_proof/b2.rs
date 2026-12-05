//! B2 proof dispatch. The public transaction never supplies the fee policy.
use super::*;
use crate::pq_signature::{AoemMldsaParameterSet, MldsaVerifyInput, OwnedMldsaVerifier};
use novovm_protocol::{
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovNoteWitnessV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1, PrivateNovTransactionV1,
    },
    private_nov_b2::{
        self, Authorization, SignedGrant, GRANT_CONTEXT, MAX_PATH_DEPTH, PROOF_BYTES, SPEND_CONTEXT,
    },
    uca_spend::{
        AssetSpendAuthorityV3, AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES,
        MLDSA65_SIGNATURE_BYTES,
    },
};
use zeroize::Zeroizing;

const PROVE_SEMANTIC: &[u8] = b"compute.zk.nov_payment_prove_v1";
const PROVE_RESULT: &str = "novovm-nov-payment-b2-prove";
const VERIFY_RESULT: &str = "novovm-nov-payment-b2-verify";

/// Controller intent is private. The one-time key signs the public B2 statement.
pub struct NovB2WalletApproval<'a> {
    pub intent: &'a AssetSpendIntentV3,
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
    pub grant_salt: &'a [u8; 32],
    pub grant_path: &'a [NovWalletPathBranch],
}

impl NovPaymentProofSession {
    pub fn require_b2(&self) -> Result<()> {
        ensure!(
            self.b2_available,
            "loaded AOEM does not support NOV B2 payment frames"
        );
        Ok(())
    }

    fn verify_b2_signature(
        &mut self,
        statement: &[u8],
        context: &[u8],
        key: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        if self.b2_signature.is_none() {
            self.b2_signature = Some(OwnedMldsaVerifier::new(
                std::sync::Arc::clone(&self.b2_runtime),
                AoemMldsaParameterSet::MlDsa65,
            )?);
        }
        self.b2_signature
            .as_ref()
            .expect("prepared ML-DSA verifier")
            .verify(MldsaVerifyInput {
                public_key: key,
                message: statement,
                context,
                signature,
            })?;
        Ok(())
    }

    pub fn verify_b2_grant(&mut self, grant: &SignedGrant<'_>) -> Result<()> {
        self.require_b2()?;
        self.verify_b2_signature(
            &grant.signing_bytes()?,
            GRANT_CONTEXT,
            grant.public_key,
            grant.signature,
        )
    }

    /// Call only with a transaction captured under authenticated B2 rules.
    pub fn verify_b2(
        &mut self,
        transaction: &PrivateNovTransactionV1<'_>,
        fee_digest: [u8; 32],
    ) -> Result<()> {
        self.require_b2()?;
        let authorization = Authorization::decode(transaction.proof)?;
        let statement =
            private_nov_b2::statement(&transaction.public, &fee_digest, authorization.public_key)?;
        self.verify_b2_signature(
            &statement,
            SPEND_CONTEXT,
            authorization.public_key,
            authorization.signature,
        )?;
        let response = self.execute_b2(
            101,
            SEMANTIC,
            VERIFY_RESULT,
            &statement,
            &transaction.public,
            authorization.proof,
            statement.len(),
        )?;
        ensure!(
            response == statement,
            "NOV B2 verifier acknowledged a different statement"
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prove_b2(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        fee: &PrivateNovFeePolicyV1,
        approval: &NovB2WalletApproval<'_>,
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
        recovery: Option<[u8; 32]>,
        controller_length: &[Option<NovWalletPathBranch>],
        controller_page: &[Option<NovWalletPathBranch>],
    ) -> Result<Vec<u8>> {
        self.require_b2()?;
        ensure!(self.b2_wallet_admitted, "NOV B2 wallet proving has no production side-channel approval");
        let intent = approval.intent;
        ensure!(
            intent.authority == AssetSpendAuthorityV3::Controller
                && intent.payer.len() == 32
                && intent.recipient.len() == 20,
            "unsupported NOV B2 wallet authority or address shape"
        );
        ensure!(
            payment.consumed.len() == 1
                && payment.produced.len() == 3
                && payment.consumed[0].recovery_ciphertext.len() == 137,
            "unsupported NOV B2 wallet proof shape"
        );
        fee.check_allocations(intent.amount, payment.fee_outputs)?;
        let _checked = Zeroizing::new(public.checked_private_signing_bytes(intent, payment)?);
        let fee_digest = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
        let statement = private_nov_b2::statement(public, &fee_digest, approval.public_key)?;
        self.verify_b2_signature(
            &statement,
            SPEND_CONTEXT,
            approval.public_key,
            approval.signature,
        )?;

        // Reserve the largest legal frame before copying any private opening.
        let mut witness = Zeroizing::new(Vec::with_capacity(1692));
        witness.extend(&intent.payer);
        witness.extend(&intent.recipient);
        witness.extend(intent.authorization_epoch.to_be_bytes());
        witness.extend(intent.amount.to_be_bytes());
        witness.extend(intent.max_fee.to_be_bytes());
        witness.extend(intent.nonce.to_be_bytes());
        witness.extend(intent.not_before_height.to_be_bytes());
        witness.extend(intent.expires_at_height.to_be_bytes());
        witness.extend(intent.spend_key_ref);
        encode_note(&mut witness, &payment.consumed[0]);
        witness.extend(payment.consumed[0].recovery_ciphertext);
        encode_path(&mut witness, input.state_path.iter().rev().flatten())?;
        witness.extend(input.nullifier_seed);
        witness.push(u8::from(recovery.is_some()));
        if let Some(key) = recovery {
            witness.extend(key);
        }
        encode_path(&mut witness, controller_length.iter().rev().flatten())?;
        encode_path(&mut witness, controller_page.iter().rev().flatten())?;
        witness.extend(approval.grant_salt);
        encode_path(&mut witness, approval.grant_path.iter())?;
        for (i, note) in payment.produced.iter().enumerate() {
            witness.push(if i == payment.recipient_index {
                0
            } else if payment
                .fee_outputs
                .iter()
                .any(|allocation| allocation.index == i)
            {
                2
            } else {
                1
            });
            encode_note(&mut witness, note);
        }
        witness.extend(fee.vault);
        witness.extend(fee.rate_bps.to_be_bytes());
        witness.push(u8::from(fee.round_up));
        witness.extend(fee.minimum.to_be_bytes());
        witness.extend(fee.maximum.to_be_bytes());
        let proof = self.execute_b2(
            102,
            PROVE_SEMANTIC,
            PROVE_RESULT,
            &statement,
            public,
            &witness,
            PROOF_BYTES,
        )?;
        let proof = proof
            .as_slice()
            .try_into()
            .context("invalid NOV B2 proof returned by AOEM")?;
        Ok(Authorization {
            public_key: approval.public_key,
            signature: approval.signature,
            proof,
        }
        .encode())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_b2(
        &mut self,
        opcode: u8,
        semantic: &[u8],
        result_id: &str,
        statement: &[u8; 96],
        public: &PrivateNovPublicInputsV1,
        body: &[u8],
        result_bytes: usize,
    ) -> Result<Vec<u8>> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV B2 sequence exhausted")?;
        let mut payload = Zeroizing::new(Vec::with_capacity(
            16 + statement.len() + private_nov_b2::PUBLIC_BYTES + body.len(),
        ));
        payload.extend(b"AONB0001");
        payload.extend(self.sequence.to_le_bytes());
        payload.extend(statement);
        payload.extend(private_nov_b2::public_bytes(public)?);
        payload.extend(body);
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode,
            flags: 0,
            reserved: 0,
            key: semantic,
            value: &payload,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let wire = Zeroizing::new(wire.finish().bytes);
        let result = self.runtime.execute_ops_wire_v1(&wire)?;
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "AOEM rejected NOV B2 computation"
        );
        self.runtime
            .handle
            .compute_result_take_v1(result_id, self.sequence, result_bytes)
    }
}

fn encode_note(bytes: &mut Vec<u8>, note: &PrivateNovNoteWitnessV1<'_>) {
    bytes.extend(note.opening.owner_reference());
    bytes.extend(note.opening.amount.to_be_bytes());
    bytes.extend(note.opening.blinding);
    bytes.extend(note.output.recovery_ciphertext_digest);
    bytes.extend(note.opening.nullifier_key_commitment);
}

fn encode_path<'a>(
    bytes: &mut Vec<u8>,
    branches: impl Iterator<Item = &'a NovWalletPathBranch>,
) -> Result<()> {
    let start = bytes.len();
    bytes.push(0);
    for branch in branches {
        ensure!(
            u16::from(bytes[start]) < MAX_PATH_DEPTH,
            "NOV B2 path exceeds the fixed circuit profile"
        );
        bytes[start] += 1;
        bytes.push(branch.bit);
        bytes.extend(branch.sibling);
    }
    Ok(())
}
