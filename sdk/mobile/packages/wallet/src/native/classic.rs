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

impl ApprovedClassicSpend<'_> {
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
    ) -> Result<(Signature, Signature)> {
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
        batch.sign_local_review(
            resolver,
            verifier,
            self.review,
            check_consent,
            approve,
            sign_once,
        )
    }
}
