//! Wallet-local approval for a previously verified Classic spend.
//! No identity key, local signature or private review belongs on the wire.
use super::{
    InstalledNovRecipientState, LocalSpendReview, ReviewedParent, VerifiedFeeSealedOriginBatch,
};
use anyhow::{ensure, Result};
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_protocol::uca_spend::{
    spend_key_ref_v1, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES,
};
use zeroize::Zeroizing;

type Key = [u8; MLDSA65_PUBLIC_KEY_BYTES];
type Signature = Zeroizing<[u8; MLDSA65_SIGNATURE_BYTES]>;

/// The app retains these pins from its original review and protected key slot.
/// The slot reference must not be derived from an incoming signature request.
/// This checks custody continuity, not ownership of a hidden ring member.
pub struct ApprovedClassicSpend<'a> {
    pub parent: &'a ReviewedParent,
    pub one_time_slot_ref: [u8; 32],
    pub review: LocalSpendReview<'a>,
}

/// Deliberately excludes the stable UCA public key and its signature.
/// A valid second signature does not authorize ledger admission.
pub struct ClassicSignatureEvidence {
    key: Key,
    approval_digest: [u8; 32],
    signature: Signature,
}

impl ClassicSignatureEvidence {
    pub fn as_one_time_signature(
        &self,
    ) -> novovm_node::native_pipeline::business::nov_privacy::ClassicOneTimeSignature<'_> {
        novovm_node::native_pipeline::business::nov_privacy::ClassicOneTimeSignature {
            public_key: &self.key,
            approval_digest: self.approval_digest,
            signature: &self.signature,
        }
    }
}

impl ApprovedClassicSpend<'_> {
    /// Use only the protected local opening. Recheck live authorization after
    /// proving, before allowing the one-time signature to leave custody.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_grant(
        self,
        batch: &VerifiedFeeSealedOriginBatch<'_>,
        resolver: &mut InstalledNovRecipientState,
        verifier: &MldsaRuntime,
        runtime: &mut novovm_exec::nov_payment_proof::NovRewardSession,
        history: &novovm_node::native_pipeline::service::network::ReadSnapshot,
        controller_depths: [u16; 2],
        spend: &Zeroizing<[u8; 32]>,
        view: &Zeroizing<[u8; 32]>,
        position: u8,
        check_consent: impl FnMut() -> Result<()>,
        approve: impl FnOnce(&Key, &'static [u8], &[u8; 32]) -> Result<Signature>,
        sign_once: impl FnOnce(&Key, &'static [u8], &[u8; 32]) -> Result<Signature>,
    ) -> Result<(ClassicSignatureEvidence, Vec<u8>)> {
        let review = self.review;
        let paths = history.grant_controller_paths(batch, &review, controller_depths)?;
        let opening = novovm_exec::nov_payment_proof::ClassicGrantOpening {
            spend,
            view,
            position,
            recovery: paths.controller_recovery,
            paths: [&paths.controller_length, &paths.controller_page],
        };
        let mut proof = None;
        let evidence = self.sign(
            batch,
            resolver,
            verifier,
            check_consent,
            |key, context, request| {
                let first = approve(key, context, request)?;
                proof = Some(batch.prove_local_grant(runtime, &review, &first, &opening)?);
                Ok(first)
            },
            sign_once,
        )?;
        Ok((
            evidence,
            proof.ok_or_else(|| anyhow::anyhow!("missing grant proof"))?,
        ))
    }

    /// Consume a single approval. Recheck the live permit before each prompt
    /// and after the last callback. Never retry a cancelled request.
    pub fn sign(
        self,
        batch: &VerifiedFeeSealedOriginBatch<'_>,
        resolver: &mut InstalledNovRecipientState,
        verifier: &MldsaRuntime,
        check_consent: impl FnMut() -> Result<()>,
        approve: impl FnOnce(&Key, &'static [u8], &[u8; 32]) -> Result<Signature>,
        sign_once: impl FnOnce(&Key, &'static [u8], &[u8; 32]) -> Result<Signature>,
    ) -> Result<ClassicSignatureEvidence> {
        let p = batch.parent();
        ensure!(
            p.parent_height == self.parent.height
                && p.parent_block_hash == self.parent.block_hash
                && p.parent_state_root == self.parent.state_root
                && p.parent_receipt_root == self.parent.receipt_batch_commitment
                && p.parent_state_version == self.parent.state_version
                && p.parent_height.checked_add(1) == Some(p.height),
            "Classic spend parent changed since approval"
        );
        ensure!(
            spend_key_ref_v1(self.review.one_time)? == self.one_time_slot_ref,
            "Classic protected one-time slot changed since approval"
        );
        let key = *self.review.one_time;
        let (first, signature) = batch.sign_local_review(
            resolver,
            verifier,
            self.review,
            check_consent,
            approve,
            sign_once,
        )?;
        let approval_digest = LocalSpendReview::controller_commitment(&first);
        drop(first);
        Ok(ClassicSignatureEvidence {
            key,
            approval_digest,
            signature,
        })
    }
}
