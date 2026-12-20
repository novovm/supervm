//! Detached applicant consent for isolated H2 verification only. Not a wire
//! version, issuance certificate, proof of opening or permission to spend.
use super::EnrollmentRewardRequest;
use anyhow::{ensure, Result};
use novovm_exec::{
    nov_payment_proof::{
        first_reward_destination_message, ClassicDestination, DestinationApproval,
        FIRST_REWARD_DESTINATION_CONTEXT,
    },
    AoemExecFacade,
};
use zeroize::Zeroizing;

impl EnrollmentRewardRequest<'_> {
    /// Call inside protected custody. Reopen the same sealed destination keys
    /// and compare against the reviewed pair. The callback must recheck user
    /// consent and the certified head immediately before using the receiving key.
    pub fn prove_and_approve_first_destination(
        self,
        owner: &AoemExecFacade,
        viewing: &crate::NovNoteViewingKeyV1,
        reviewed: &ClassicDestination,
        reopened: (&Zeroizing<[u8; 32]>, &Zeroizing<[u8; 32]>),
        persist_and_read: impl FnOnce(&[u8]) -> Result<Zeroizing<Vec<u8>>>,
        approve: impl FnOnce(&[u8], &[u8], &'static [u8]) -> Result<Vec<u8>>,
    ) -> Result<(Vec<u8>, DestinationApproval)> {
        ensure!(
            self.context.position.height == 2
                && self.context.position.index == 0
                && self.context.prior_count == 0
                && self.recipients[0].claim.authorization_epoch == 1,
            "expected first reward at H2"
        );
        let destination = owner.classic_destination(reopened.0, reopened.1)?;
        ensure!(
            &destination == reviewed,
            "reopened Classic destination changed"
        );
        let key = self.recipients[0].controller_public_key;
        let raw = self.prove_and_store(owner, viewing, persist_and_read)?;
        let signature = approve(
            key,
            &first_reward_destination_message(&raw, &destination)?,
            FIRST_REWARD_DESTINATION_CONTEXT,
        )?;
        let approval = DestinationApproval {
            destination,
            signature,
        };
        approval.check_signature(owner, &raw)?;
        Ok((raw, approval))
    }

    #[cfg(windows)]
    pub fn prove_and_approve_first_destination_windows(
        self,
        owner: &AoemExecFacade,
        viewing: &crate::NovNoteViewingKeyV1,
        reviewed: &ClassicDestination,
        reopened: (&Zeroizing<[u8; 32]>, &Zeroizing<[u8; 32]>),
        path: &std::path::Path,
        approve: impl FnOnce(&[u8], &[u8], &'static [u8]) -> Result<Vec<u8>>,
    ) -> Result<(Vec<u8>, DestinationApproval)> {
        self.prove_and_approve_first_destination(
            owner,
            viewing,
            reviewed,
            reopened,
            |raw| super::store_windows(path, raw),
            approve,
        )
    }
}
