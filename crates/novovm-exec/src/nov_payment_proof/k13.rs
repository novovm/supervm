//! B2 proof dispatch. The public transaction never supplies the fee policy.
use super::*;
use crate::pq_signature::{AoemMldsaParameterSet, MldsaVerifyInput, OwnedMldsaVerifier};
use novovm_protocol::{
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovNoteWitnessV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1, PrivateNovTransactionV1,
    },
    private_nov_k13::{self, Authorization, MAX_PATH_DEPTH, PROOF_BYTES, SPEND_CONTEXT},
    uca_spend::{
        AssetSpendAuthorityV3, AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES,
        MLDSA65_SIGNATURE_BYTES,
    },
};
use zeroize::Zeroizing;

const PROVE_SEMANTIC: &[u8] = if private_nov_k13::SIX_RESEARCH {
    b"compute.zk.nov_payment_prove_k13_six_v1"
} else {
    b"compute.zk.nov_payment_prove_v1"
};
const VERIFY_SEMANTIC: &[u8] = if private_nov_k13::SIX_RESEARCH {
    b"compute.zk.nov_payment_verify_k13_six_v1"
} else {
    SEMANTIC
};
const PROVE_RESULT: &str = "novovm-nov-payment-k13-prove";
const VERIFY_RESULT: &str = "novovm-nov-payment-k13-verify";

/// Controller intent is private. The one-time key signs the public B2 statement.
pub struct NovK13WalletApproval<'a> {
    pub intent: &'a AssetSpendIntentV3,
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
}

pub struct B2DelegationPaths<'a> {
    pub recovery: Option<[u8; 32]>,
    pub length: &'a [Option<NovWalletPathBranch>],
    pub page: &'a [Option<NovWalletPathBranch>],
    pub salt: &'a [u8; 32],
    pub grant: &'a [Option<NovWalletPathBranch>],
}

impl NovPaymentProofSession {
    pub fn require_k13(&self) -> Result<()> {
        ensure!(
            self.k13_available,
            "loaded AOEM does not support NOV B2 payment frames"
        );
        Ok(())
    }

    pub fn require_k13_prover(&self) -> Result<()> {
        self.require_k13()?;
        ensure!(
            self.k13_prover,
            "loaded AOEM does not provide the isolated k=13 wallet prover"
        );
        Ok(())
    }

    fn verify_k13_signature(
        &mut self,
        statement: &[u8; 96],
        key: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        self.verify_payment_signature(statement, key, signature, SPEND_CONTEXT)
    }

    pub fn verify_note_grant_signature(
        &mut self,
        grant: &novovm_protocol::private_nov_b2::NoteGrant,
        chain: u64,
        genesis: &[u8; 32],
    ) -> Result<[u8; 32]> {
        let message = grant
            .issuer_message(chain, genesis)
            .map_err(anyhow::Error::msg)?;
        self.verify_payment_signature(
            &message,
            &grant.controller,
            &grant.signature,
            novovm_protocol::private_nov_b2::APPROVAL_CONTEXT,
        )?;
        Ok(message)
    }

    fn verify_payment_signature(
        &mut self,
        statement: &[u8],
        key: &[u8],
        signature: &[u8],
        context: &[u8],
    ) -> Result<()> {
        if self.k13_signature.is_none() {
            self.k13_signature = Some(OwnedMldsaVerifier::new(
                std::sync::Arc::clone(&self.k13_runtime),
                AoemMldsaParameterSet::MlDsa65,
            )?);
        }
        self.k13_signature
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

    /// Call only with a transaction captured under authenticated B2 rules.
    pub fn verify_k13_offline(
        &mut self,
        transaction: &PrivateNovTransactionV1<'_>,
        fee: &PrivateNovFeePolicyV1,
    ) -> Result<()> {
        self.require_k13()?;
        let fee_digest = fee.digest(
            transaction.public.chain_id,
            &transaction.public.genesis,
            &transaction.public.effect_contract,
        )?;
        let authorization = Authorization::decode(transaction.proof)?;
        let statement =
            private_nov_k13::statement(&transaction.public, &fee_digest, authorization.public_key)?;
        self.verify_k13_signature(
            &statement,
            authorization.public_key,
            authorization.signature,
        )?;
        let response = self.execute_k13(
            101,
            VERIFY_SEMANTIC,
            VERIFY_RESULT,
            &statement,
            &transaction.public,
            fee,
            authorization.proof,
            statement.len(),
        )?;
        ensure!(
            response == statement,
            "NOV B2 verifier acknowledged a different statement"
        );
        Ok(())
    }

    /// Reject unrepresentable inputs before invoking the protected signer.
    pub fn check_k13_wallet_shape(
        intent: &AssetSpendIntentV3,
        one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
    ) -> Result<()> {
        Self::check_wallet_shape(intent, one_time_key, payment, input, MAX_PATH_DEPTH)
    }

    pub fn require_b2_depth(&self, depth: u16) -> Result<()> {
        ensure!(
            depth
                == if self.b2_path8 {
                    novovm_protocol::private_nov_b2::MAX_PATH_DEPTH
                } else {
                    5
                },
            "AOEM B2 verifier differs from certified depth"
        );
        Ok(())
    }

    pub fn require_b2_prover(&self) -> Result<()> {
        self.require_b2_depth(novovm_protocol::private_nov_b2::MAX_PATH_DEPTH)?;
        ensure!(
            self.b2_prover && private_nov_k13::UCA32 && !private_nov_k13::SIX_RESEARCH,
            "AOEM B2 path8 UCA32 prover unavailable"
        );
        Ok(())
    }

    pub fn check_b2_wallet_shape(
        intent: &AssetSpendIntentV3,
        one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
    ) -> Result<()> {
        Self::check_wallet_shape(
            intent,
            one_time_key,
            payment,
            input,
            novovm_protocol::private_nov_b2::MAX_PATH_DEPTH,
        )
    }

    fn check_wallet_shape(
        intent: &AssetSpendIntentV3,
        one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
        limit: u16,
    ) -> Result<()> {
        ensure!(
            intent.authority == AssetSpendAuthorityV3::Controller
                && intent.payer.len() == 32
                && intent.recipient.len() == private_nov_k13::RECIPIENT_BYTES
                && novovm_protocol::uca_spend::spend_key_ref_v1(one_time_key)?
                    != intent.spend_key_ref,
            "unsupported NOV B2 wallet authority or address shape"
        );
        ensure!(
            payment.consumed.len() == 1
                && payment.produced.len() == 3
                && payment.consumed[0].recovery_ciphertext.len() == 137,
            "unsupported NOV B2 wallet proof shape"
        );
        let depth = input.state_path.iter().take_while(|b| b.is_some()).count();
        ensure!(
            depth <= usize::from(limit) && input.state_path[depth..].iter().all(Option::is_none),
            "NOV B2 noncanonical or unsupported authenticated path"
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prove_k13_offline(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        fee: &PrivateNovFeePolicyV1,
        approval: &NovK13WalletApproval<'_>,
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
    ) -> Result<Vec<u8>> {
        self.prove_wallet_relation(public, fee, approval, payment, input, None)
    }

    pub fn prove_wallet_relation(
        &mut self,
        public: &PrivateNovPublicInputsV1,
        fee: &PrivateNovFeePolicyV1,
        approval: &NovK13WalletApproval<'_>,
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
        delegated: Option<&B2DelegationPaths<'_>>,
    ) -> Result<Vec<u8>> {
        use novovm_protocol::private_nov_b2 as b2;
        let limit = if delegated.is_some() {
            self.require_b2_prover()?;
            b2::MAX_PATH_DEPTH
        } else {
            self.require_k13_prover()?;
            MAX_PATH_DEPTH
        };
        let intent = approval.intent;
        Self::check_wallet_shape(intent, approval.public_key, payment, input, limit)?;
        fee.check_private_witness(intent, payment)?;
        let _checked = Zeroizing::new(public.checked_private_signing_bytes(intent, payment)?);
        let fee_digest = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
        let statement = private_nov_k13::statement(public, &fee_digest, approval.public_key)?;
        self.verify_payment_signature(
            &statement,
            approval.public_key,
            approval.signature,
            if delegated.is_some() {
                b2::SPEND_CONTEXT
            } else {
                SPEND_CONTEXT
            },
        )?;

        // Reserve the largest legal frame before copying any private opening.
        let mut witness = Zeroizing::new(Vec::with_capacity(
            1672 + private_nov_k13::RECIPIENT_BYTES
                + if delegated.is_some() {
                    32 + 3 * 5 * 33
                } else {
                    0
                },
        ));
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
        encode_path(&mut witness, limit, input.state_path.iter().rev().flatten())?;
        witness.extend(input.nullifier_seed);
        if let Some(paths) = delegated {
            if let Some(key) = paths.recovery {
                witness.push(1);
                witness.extend(key);
            } else {
                witness.push(0);
            }
            encode_path(&mut witness, limit, paths.length.iter().rev().flatten())?;
            encode_path(&mut witness, limit, paths.page.iter().rev().flatten())?;
            witness.extend(paths.salt);
            encode_path(&mut witness, limit, paths.grant.iter().rev().flatten())?;
        } else {
            witness.extend([0; 36]);
        }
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
        if delegated.is_some() {
            self.sequence = self
                .sequence
                .checked_add(1)
                .context("B2 sequence exhausted")?;
            let mut frame = Zeroizing::new(Vec::with_capacity(
                16 + 96 + private_nov_k13::PUBLIC_BYTES + witness.len(),
            ));
            frame.extend(b"AONB0001");
            frame.extend(self.sequence.to_le_bytes());
            frame.extend(statement);
            frame.extend(private_nov_k13::public_bytes(public)?);
            frame.extend_from_slice(&witness);
            let receipt = self.dispatch_payment(
                102,
                PROVE_SEMANTIC,
                "novovm-nov-payment-b2-prove",
                &frame,
                b2::PATH8_PROOF_BYTES,
            )?;
            ensure!(receipt.len() == b2::PATH8_PROOF_BYTES, "B2 receipt length");
            return b2::Authorization {
                public_key: approval.public_key,
                signature: approval.signature,
                receipt: &receipt,
            }
            .encode()
            .map_err(anyhow::Error::msg);
        }
        let proof = self.execute_k13(
            102,
            PROVE_SEMANTIC,
            PROVE_RESULT,
            &statement,
            public,
            fee,
            &witness,
            96 + PROOF_BYTES,
        )?;
        ensure!(
            proof.get(..96) == Some(statement.as_slice()),
            "k=13 prover acknowledged a different statement"
        );
        let proof = (&proof[96..])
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
    fn execute_k13(
        &mut self,
        opcode: u8,
        semantic: &[u8],
        result_id: &str,
        statement: &[u8; 96],
        public: &PrivateNovPublicInputsV1,
        fee: &PrivateNovFeePolicyV1,
        body: &[u8],
        result_bytes: usize,
    ) -> Result<Vec<u8>> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV B2 sequence exhausted")?;
        let mut payload = Zeroizing::new(Vec::with_capacity(
            16 + statement.len() + private_nov_k13::PUBLIC_BYTES + 67 + body.len(),
        ));
        payload.extend(private_nov_k13::FRAME);
        payload.extend(self.sequence.to_le_bytes());
        payload.extend(statement);
        payload.extend(private_nov_k13::public_bytes(public)?);
        payload.extend(fee.vault);
        payload.extend(fee.rate_bps.to_be_bytes());
        payload.push(u8::from(fee.round_up));
        payload.extend(fee.minimum.to_be_bytes());
        payload.extend(fee.maximum.to_be_bytes());
        payload.extend(body);
        self.dispatch_payment(opcode, semantic, result_id, &payload, result_bytes)
    }

    /// Full B2, never the offline K13 relation. The node supplies the fee
    /// digest from its authenticated execution profile.
    pub fn verify_b2_delegated(
        &mut self,
        transaction: &PrivateNovTransactionV1<'_>,
        fee_digest: &[u8; 32],
    ) -> Result<[u8; 32]> {
        use novovm_protocol::private_nov_b2 as b2;
        let auth = b2::Authorization::decode(transaction.proof).map_err(anyhow::Error::msg)?;
        ensure!(
            auth.receipt.len()
                == if self.b2_path8 {
                    b2::PATH8_PROOF_BYTES
                } else {
                    b2::PROOF_BYTES
                },
            "full B2 proof length"
        );
        let statement =
            private_nov_k13::statement(&transaction.public, fee_digest, auth.public_key)?;
        let public = private_nov_k13::public_bytes(&transaction.public)?;
        self.verify_payment_signature(
            &statement,
            auth.public_key,
            auth.signature,
            b2::SPEND_CONTEXT,
        )?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV B2 sequence exhausted")?;
        let mut frame =
            Vec::with_capacity(16 + statement.len() + public.len() + auth.receipt.len());
        frame.extend(b"AONB0001");
        frame.extend(self.sequence.to_le_bytes());
        frame.extend(statement);
        frame.extend(public);
        frame.extend(auth.receipt);
        let result = self.dispatch_payment(
            101,
            SEMANTIC,
            "novovm-nov-payment-b2-verify",
            &frame,
            statement.len(),
        )?;
        ensure!(
            result.as_slice() == statement,
            "AOEM full B2 acknowledgement mismatch"
        );
        Ok(statement[64..].try_into()?)
    }

    fn dispatch_payment(
        &mut self,
        opcode: u8,
        semantic: &[u8],
        result_id: &str,
        payload: &[u8],
        result_bytes: usize,
    ) -> Result<Vec<u8>> {
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode,
            flags: 0,
            reserved: 0,
            key: semantic,
            value: payload,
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
    limit: u16,
    branches: impl Iterator<Item = &'a NovWalletPathBranch>,
) -> Result<()> {
    let start = bytes.len();
    bytes.push(0);
    for branch in branches {
        ensure!(
            u16::from(bytes[start]) < limit,
            "NOV B2 path exceeds the fixed circuit profile"
        );
        bytes[start] += 1;
        bytes.push(branch.bit);
        bytes.extend(branch.sibling);
    }
    Ok(())
}

impl NovPaymentProofSession {
    /// Separate local UCA asset authorization review for the protected witness holder. The
    /// controller key/signature come from private approval, NOT the wire.
    /// The caller supplies a certified parent, its state reader and an
    /// authenticated AOEM runtime. Neither a proof nor its verdict can
    /// substitute for either signature. Local review alone cannot authorize node execution.
    #[allow(clippy::too_many_arguments)]
    pub fn review_k13_uca32_authorizations(
        verifier: &crate::pq_signature::MldsaRuntime,
        parent: &novovm_protocol::private_nov::independent::Parent<'_>,
        packet: &[u8],
        max_packet_bytes: usize,
        intent: &AssetSpendIntentV3,
        controller_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        controller_signature: &[u8; MLDSA65_SIGNATURE_BYTES],
        payment: &PrivateNovPaymentWitnessV1<'_>,
        read: impl FnMut(&[u8; 32], &[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<[u8; 96]> {
        use novovm_protocol::{
            private_nov::PRIVATE_NOV_SPEND_CONTEXT_V1, uca_spend::spend_key_ref_v1,
        };
        ensure!(
            private_nov_k13::UCA32
                && verifier.parameters() == AoemMldsaParameterSet::MlDsa65
                && spend_key_ref_v1(controller_key)? == intent.spend_key_ref,
            "UCA asset authorization review requires the authorized controller and ML-DSA-65"
        );
        let tx = PrivateNovTransactionV1::decode(packet, max_packet_bytes)?;
        let auth = Authorization::decode(tx.proof)?;
        let (statement, request) = parent.review_statement::<anyhow::Error, _>(
            &tx.public,
            intent,
            payment,
            auth.public_key,
            Zeroizing::new,
            read,
        )?;
        verifier.verify(
            controller_key,
            &request,
            PRIVATE_NOV_SPEND_CONTEXT_V1,
            controller_signature,
        )?;
        verifier.verify(auth.public_key, &statement, SPEND_CONTEXT, auth.signature)?;
        Ok(statement)
    }
}
