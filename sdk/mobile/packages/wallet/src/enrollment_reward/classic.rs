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
        let (raw, approval) = self.prove_and_approve_first_destination(
            owner,
            viewing,
            reviewed,
            reopened,
            |raw| super::store_windows(path, raw),
            approve,
        )?;
        let stored = super::store_windows(
            &path.with_extension("destination.sealed"),
            &approval.signature,
        )?;
        ensure!(
            *stored == approval.signature,
            "protected destination consent mismatch"
        );
        Ok((raw, approval))
    }
}

/// Check the original wallet consent against a previously authenticated
/// issuance packet pin. Caller must obtain the pin and controller from
/// independently verified H2 evidence. This grants no spending authority.
#[cfg(windows)]
pub fn reopen_first_destination_windows(
    owner: &AoemExecFacade,
    path: &std::path::Path,
    expected_packet: &[u8; 32],
    expected_controller: &[u8; 32],
    expected_output: &novovm_protocol::private_nov::PrivateNovOutputV1,
    reopened: (&Zeroizing<[u8; 32]>, &Zeroizing<[u8; 32]>),
) -> Result<()> {
    use novovm_protocol::{
        native_economics::{reward::packet, SignedEconomicEnrollmentV1},
        uca_spend::spend_key_ref_v1,
    };
    use sha2::{Digest, Sha256};
    let raw = super::read_protected_packet(path)?;
    ensure!(
        Sha256::digest(raw.as_slice())[..] == expected_packet[..],
        "wrong finalized enrollment packet"
    );
    let packet = packet::decode(&raw)?;
    let request = SignedEconomicEnrollmentV1::decode(packet.request)?;
    ensure!(
        &packet.outputs[0] == expected_output
            && &spend_key_ref_v1(&request.receiving_public_key)? == expected_controller,
        "wrong issued reward or receiving controller"
    );
    let signature = super::read_protected_packet(&path.with_extension("destination.sealed"))?;
    let approval = DestinationApproval {
        destination: owner.classic_destination(reopened.0, reopened.1)?,
        signature: signature.to_vec(),
    };
    approval.check_signature(owner, &raw)
}
