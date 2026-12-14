//! Verify enrollment signatures only. Asset effects require private NOV notes.
#[cfg(test)]
mod tests;
use super::*;
#[cfg(test)]
use crate::native_pipeline::business::{
    nov_transfer_batch::{balance_key, nonce_key},
    quoted_transfer::Account,
    uca_spend_state::{account_record_changes, AssetAccountAuthorityV2},
};
#[cfg(test)]
use anyhow::Context;
use novovm_exec::economic_enrollment::{EnrollmentAccountProof, EnrollmentSponsorProof};
#[cfg(test)]
use novovm_protocol::{
    native_economics::{
        EnrollmentFeeSource, EnrollmentSponsorIntent, EnrollmentSponsorKind,
        FounderReceivingRecordV1, NativeEconomicStateV1, UCA_FEE_ATOMS,
    },
    uca_spend::NATIVE_NOV_ASSET,
};
use novovm_protocol::{
    native_economics::{EnrollmentAccountIntent, SignedEconomicEnrollmentV1},
    native_query::AccountId,
    uca_number::{ProofPositionV2, UcaOriginV1},
    uca_spend::MLDSA65_PUBLIC_KEY_BYTES,
};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::BTreeMap;

const RECEIVING_KEY_BYTES: usize = MLDSA65_PUBLIC_KEY_BYTES;
pub(crate) const ROW_KEYS: usize = super::origin_batch::ECONOMIC_ENROLLMENT_ROW_KEYS + 23;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivingRecord {
    pub account: AccountId,
    pub key_ref: NodeHash,
    pub enrollment_hash: NodeHash,
}

pub(crate) struct PaidEnrollment {
    pub(super) treasury: AccountId,
    pub(super) binding: EnrollmentAccountIntent,
}

impl PaidEnrollment {
    pub(crate) fn verify(
        owner: &AoemExecFacade,
        signed: SignedEconomicEnrollmentV1,
        first: &novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1,
        binding: EnrollmentAccountIntent,
    ) -> Result<Self> {
        let intent = &first.intent().registration;
        let sponsor = signed
            .sponsor
            .as_ref()
            .map(|sponsor| EnrollmentSponsorProof {
                intent: sponsor.intent,
                public_key: &sponsor.public_key,
                signature: &sponsor.signature,
            });
        owner.verify_enrollment_economics(
            intent.chain_id,
            intent.genesis,
            first.intent_digest(),
            first.root_public_key(),
            EnrollmentAccountProof {
                intent: binding,
                receiving_public_key: &signed.receiving_public_key,
                receiving_signature: &signed.receiving_signature,
            },
            sponsor,
        )?;
        Ok(Self {
            treasury: signed.treasury_account,
            binding,
        })
    }
}

pub(crate) fn receiving_prefix(
    chain_id: u64,
    genesis: &NodeHash,
    transaction: UcaOriginV1,
) -> Vec<u8> {
    [
        b"novovm/uca/receiving/enrollment-proof-position-v2/".as_slice(),
        &chain_id.to_be_bytes(),
        genesis,
        &ProofPositionV2::identity(transaction).to_bytes(),
        &ProofPositionV2::receiving(transaction).to_bytes(),
    ]
    .concat()
}

pub(crate) fn receiving_key_index(
    chain_id: u64,
    genesis: &NodeHash,
    key_ref: &NodeHash,
) -> Vec<u8> {
    [
        b"novovm/uca/receiving/key-index-v2/".as_slice(),
        &chain_id.to_be_bytes(),
        genesis,
        key_ref,
    ]
    .concat()
}

pub(crate) fn public_key_prefix(prefix: &[u8]) -> Vec<u8> {
    [prefix, b"/key"].concat()
}

#[cfg(test)]
fn account(address: AccountId) -> Result<Account> {
    Account::try_from(address.as_bytes()).map_err(anyhow::Error::msg)
}

pub(crate) fn declarations(
    context: &BatchContext,
    signed: &SignedEconomicEnrollmentV1,
    binding: &EnrollmentAccountIntent,
    origin: UcaOriginV1,
) -> Result<Vec<DeclaredAccess>> {
    let _ = (context, signed, binding, origin);
    anyhow::bail!("direct NOV enrollment retired; require private allocation evidence")
}

pub(crate) fn merge_access(access: &mut Vec<DeclaredAccess>) {
    access.sort_by(|a, b| a.key.cmp(&b.key));
    access.dedup_by(|next, current| {
        if next.key != current.key {
            return false;
        }
        current.may_put |= next.may_put;
        current.may_delete |= next.may_delete;
        true
    });
}
