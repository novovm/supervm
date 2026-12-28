//! B2 proof dispatch. The public transaction never supplies the fee policy.
use super::*;
use crate::pq_signature::{AoemMldsaParameterSet, MldsaVerifyInput, OwnedMldsaVerifier};
use novovm_protocol::{
    private_nov::{
        PrivateNovFeePolicyV1, PrivateNovNoteWitnessV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1, PrivateNovTransactionV1,
    },
    private_nov_b2 as b2,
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

pub struct B2ControllerApproval<'a> {
    /// Public circuit capacity derived from the authenticated parent, never
    /// the actual branch count of a wallet path.
    pub depth: u16,
    pub recovery: Option<[u8; 32]>,
    pub length: &'a [Option<NovWalletPathBranch>],
    pub page: &'a [Option<NovWalletPathBranch>],
    pub controller: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
}

impl B2ControllerApproval<'_> {
    /// Validate both remaining paths before the one-time key is used.
    pub fn check_paths(&self) -> Result<()> {
        ensure!(
            b2::is_adaptive_depth(self.depth),
            "atomic B2 requires an authenticated capacity"
        );
        for path in [self.length, self.page] {
            checked_branch_count(path, self.depth)?;
        }
        Ok(())
    }
}

fn check_b2_proving_depth(depth: u16) -> Result<()> {
    ensure!(
        depth == b2::MAX_PATH_DEPTH || b2::is_adaptive_depth(depth),
        "unsupported B2 wallet capacity"
    );
    Ok(())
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
        if b2::is_adaptive_depth(depth) {
            return self.require_b2_adaptive();
        }
        ensure!(
            depth == if self.b2_path8 { b2::MAX_PATH_DEPTH } else { 5 },
            "AOEM B2 verifier differs from certified depth"
        );
        Ok(())
    }

    pub fn require_b2_prover(&self) -> Result<()> {
        self.require_b2_prover_for_depth(b2::MAX_PATH_DEPTH)
    }

    pub fn require_b2_prover_for_depth(&self, depth: u16) -> Result<()> {
        check_b2_proving_depth(depth)?;
        self.require_b2_depth(depth)?;
        ensure!(
            self.b2_prover && private_nov_k13::UCA32 && !private_nov_k13::SIX_RESEARCH,
            "AOEM B2 UCA32 prover unavailable"
        );
        Ok(())
    }

    /// Prepare the verifier in this session. No statement is verified here.
    pub fn prepare_b2_verifier(&mut self, depth: u16) -> Result<()> {
        self.require_b2_adaptive()?;
        self.prepare_b2_lane(
            depth,
            b"AONP0003",
            101,
            SEMANTIC,
            "novovm-nov-payment-b2-prepare-verifier",
        )
    }

    /// Node prefetch only. Acknowledges scheduling, not readiness or proof validity.
    pub fn schedule_b2_verifier(&mut self, depth: u16) -> Result<()> {
        self.require_b2_adaptive()?;
        self.prepare_b2_lane(
            depth,
            b"AONS0003",
            101,
            SEMANTIC,
            "novovm-nov-payment-b2-schedule-verifier",
        )
    }

    /// Prepare the wallet proving key before reserving the one-time signer.
    pub fn prepare_b2_prover(&mut self, depth: u16) -> Result<()> {
        self.require_b2_prover_for_depth(depth)?;
        self.prepare_b2_lane(
            depth,
            b"AONP0003",
            102,
            PROVE_SEMANTIC,
            "novovm-nov-payment-b2-prepare-prover",
        )
    }

    fn prepare_b2_lane(
        &mut self,
        depth: u16,
        magic: &[u8; 8],
        opcode: u8,
        semantic: &[u8],
        result_id: &str,
    ) -> Result<()> {
        ensure!(
            b2::is_adaptive_depth(depth),
            "invalid B2 preparation capacity"
        );
        ensure!(self.b2_prepare, "AOEM B2 preparation unavailable");
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV B2 sequence exhausted")?;
        let capacity = depth.to_be_bytes();
        let mut frame = [0u8; 18];
        frame[..8].copy_from_slice(magic);
        frame[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        frame[16..].copy_from_slice(&capacity);
        let reply = self.dispatch_payment(opcode, semantic, result_id, &frame, capacity.len())?;
        ensure!(
            reply.as_slice() == capacity,
            "AOEM B2 preparation capacity mismatch"
        );
        Ok(())
    }

    pub fn check_b2_wallet_shape(
        intent: &AssetSpendIntentV3,
        one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
    ) -> Result<()> {
        Self::check_b2_wallet_shape_at(intent, one_time_key, payment, input, b2::MAX_PATH_DEPTH)
    }

    pub fn check_b2_wallet_shape_at(
        intent: &AssetSpendIntentV3,
        one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        payment: &PrivateNovPaymentWitnessV1<'_>,
        input: &NovWalletInputPath<'_>,
        depth: u16,
    ) -> Result<()> {
        check_b2_proving_depth(depth)?;
        Self::check_wallet_shape(intent, one_time_key, payment, input, depth)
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
        checked_branch_count(input.state_path, limit)?;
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
        delegated: Option<&B2ControllerApproval<'_>>,
    ) -> Result<Vec<u8>> {
        let limit = if let Some(paths) = delegated {
            self.require_b2_prover_for_depth(paths.depth)?;
            paths.check_paths()?;
            paths.depth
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

        // Reserve before copying secrets. The controller key and signature
        // are witness-only, never part of the public envelope.
        let mut witness = Zeroizing::new(Vec::with_capacity(
            1672 + private_nov_k13::RECIPIENT_BYTES
                + 3 * (2 + usize::from(limit) * 33)
                + MLDSA65_PUBLIC_KEY_BYTES
                + MLDSA65_SIGNATURE_BYTES,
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
        encode_path(&mut witness, limit, input.state_path)?;
        witness.extend(input.nullifier_seed);
        if let Some(paths) = delegated {
            if let Some(key) = paths.recovery {
                witness.push(1);
                witness.extend(key);
            } else {
                witness.push(0);
            }
            encode_path(&mut witness, limit, paths.length)?;
            encode_path(&mut witness, limit, paths.page)?;
            ensure!(
                novovm_protocol::uca_spend::spend_key_ref_v1(paths.controller)?
                    == intent.spend_key_ref,
                "B2 authorized controller mismatch"
            );
            witness.extend_from_slice(paths.controller);
            witness.extend_from_slice(paths.signature);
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
            let proof_bytes = b2::proof_bytes_for_depth(limit).context("invalid B2 capacity")?;
            self.sequence = self
                .sequence
                .checked_add(1)
                .context("B2 sequence exhausted")?;
            let frame = b2_frame(
                self.sequence,
                limit,
                &statement,
                &private_nov_k13::public_bytes(public)?,
                &witness,
            );
            let receipt = self.dispatch_payment(
                102,
                PROVE_SEMANTIC,
                "novovm-nov-payment-b2-prove",
                &frame,
                proof_bytes,
            )?;
            ensure!(receipt.len() == proof_bytes, "B2 receipt length");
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
        let depth = if self.b2_path8 { b2::MAX_PATH_DEPTH } else { 5 };
        self.verify_b2_delegated_at(transaction, fee_digest, depth)
    }

    /// The caller supplies the common capacity for this certified parent.
    /// Do not infer it from the proof or try another verifier on failure.
    pub fn verify_b2_delegated_at(
        &mut self,
        transaction: &PrivateNovTransactionV1<'_>,
        fee_digest: &[u8; 32],
        depth: u16,
    ) -> Result<[u8; 32]> {
        self.require_b2_depth(depth)?;
        let proof_bytes = b2::proof_bytes_for_depth(depth).context("invalid B2 capacity")?;
        let auth = b2::Authorization::decode(transaction.proof).map_err(anyhow::Error::msg)?;
        ensure!(auth.receipt.len() == proof_bytes, "full B2 proof length");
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
        let frame = b2_frame(self.sequence, depth, &statement, &public, auth.receipt);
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

fn b2_frame(
    sequence: u64,
    depth: u16,
    statement: &[u8; 96],
    public: &[u8; private_nov_k13::PUBLIC_BYTES],
    payload: &[u8],
) -> Zeroizing<Vec<u8>> {
    let adaptive = b2::is_adaptive_depth(depth);
    let mut frame = Zeroizing::new(Vec::with_capacity(
        18 + statement.len() + public.len() + payload.len(),
    ));
    frame.extend(if adaptive {
        b2::ADAPTIVE_FRAME
    } else {
        b"AONB0001"
    });
    frame.extend(sequence.to_le_bytes());
    if adaptive {
        frame.extend(depth.to_be_bytes());
    }
    frame.extend_from_slice(statement);
    frame.extend_from_slice(public);
    frame.extend_from_slice(payload);
    frame
}

// Wallet paths are leaf-first, followed only by padding. The authenticated
// parent supplies the common padded width for all four adaptive paths.
fn checked_branch_count(path: &[Option<NovWalletPathBranch>], limit: u16) -> Result<u16> {
    if b2::is_adaptive_depth(limit) {
        ensure!(path.len() == usize::from(limit), "wrong B2 padded width");
    }
    let count = path.iter().take_while(|branch| branch.is_some()).count();
    ensure!(
        count <= usize::from(limit) && path[count..].iter().all(Option::is_none),
        "NOV B2 noncanonical or unsupported authenticated path"
    );
    let mut previous = b2::ADAPTIVE_MAX_DEPTH;
    for branch in path[..count].iter().flatten() {
        let bit = u16::from(branch.bit);
        ensure!(bit < previous, "invalid NOV B2 branch order");
        previous = bit;
    }
    Ok(u16::try_from(count)?)
}

fn encode_path(
    bytes: &mut Vec<u8>,
    limit: u16,
    path: &[Option<NovWalletPathBranch>],
) -> Result<()> {
    let count = checked_branch_count(path, limit)?;
    if b2::is_adaptive_depth(limit) {
        bytes.extend(count.to_be_bytes());
    } else {
        bytes.push(u8::try_from(count)?);
    }
    for branch in path.iter().rev().flatten() {
        bytes.push(branch.bit);
        bytes.extend(branch.sibling);
    }
    Ok(())
}

#[test]
fn b2_frame_uses_certified_capacity_and_all_256_branches() {
    let branches: Vec<_> = (0..=u8::MAX)
        .rev()
        .map(|bit| {
            Some(NovWalletPathBranch {
                bit,
                sibling: [bit; 32],
            })
        })
        .collect();
    let mut bytes = Vec::new();
    encode_path(&mut bytes, 256, &branches).unwrap();
    assert_eq!(bytes.len(), 2 + 256 * 33);
    assert_eq!(&bytes[..2], &[1, 0]);
    for (bit, pair) in bytes[2..].chunks_exact(33).enumerate() {
        assert_eq!(pair, &[bit as u8; 33]);
    }
    let statement = [4; 96];
    let public = [5; private_nov_k13::PUBLIC_BYTES];
    for depth in b2::ADAPTIVE_DEPTHS {
        let frame = b2_frame(9, depth, &statement, &public, &bytes);
        assert_eq!(&frame[..8], b2::ADAPTIVE_FRAME);
        assert_eq!(&frame[8..16], &9u64.to_le_bytes());
        assert_eq!(&frame[16..18], &depth.to_be_bytes());
        assert_eq!(&frame[18..114], &statement);
        assert_eq!(&frame[114..482], &public);
        assert_eq!(&frame[482..], bytes.as_slice());
    }
    bytes.clear();
    encode_path(&mut bytes, 8, &branches[..8]).unwrap();
    assert_eq!(bytes.len(), 1 + 8 * 33);
    assert_eq!(bytes[0], 8);
    let old = b2_frame(9, 8, &statement, &public, &bytes);
    assert_eq!(&old[..8], b"AONB0001");
    assert_eq!(&old[16..112], &statement);
    assert_eq!(&old[480..], bytes.as_slice());
}

#[test]
fn b2_delegation_rejects_mixed_width_and_invalid_branch_order() {
    let branch = |bit| {
        Some(NovWalletPathBranch {
            bit,
            sibling: [1; 32],
        })
    };
    let mut path = [None; 16];
    path[0] = branch(255);
    path[1] = branch(0);
    let mut paths = B2ControllerApproval {
        depth: 16,
        length: &path,
        page: &path,
        controller: &[1; MLDSA65_PUBLIC_KEY_BYTES],
        recovery: None,
        signature: &[2; MLDSA65_SIGNATURE_BYTES],
    };
    paths.check_paths().unwrap();
    paths.length = &path[..8];
    assert!(paths.check_paths().is_err());
    paths.length = &path;
    paths.depth = 9;
    assert!(paths.check_paths().is_err());
    paths.depth = 16;
    let mut invalid = path;
    invalid[1] = invalid[0];
    paths.page = &invalid;
    assert!(paths.check_paths().is_err());
    let mut gap = path;
    gap.swap(1, 2);
    paths.page = &path;
    paths.length = &gap;
    assert!(paths.check_paths().is_err());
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
