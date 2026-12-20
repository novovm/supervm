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
use novovm_protocol::{
    native_economics::{EnrollmentAccountIntent, SignedEconomicEnrollmentV1},
    native_query::AccountId,
    uca_number::{ProofPositionV2, UcaOriginV1},
    uca_spend::MLDSA65_PUBLIC_KEY_BYTES,
};
#[cfg(test)]
use novovm_protocol::{
    native_economics::{
        EnrollmentFeeSource, EnrollmentSponsorIntent, EnrollmentSponsorKind,
        FounderReceivingRecordV1, NativeEconomicStateV1, UCA_FEE_ATOMS,
    },
    uca_spend::NATIVE_NOV_ASSET,
};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::BTreeMap;

const RECEIVING_KEY_BYTES: usize = MLDSA65_PUBLIC_KEY_BYTES;
pub(crate) const ROW_KEYS: usize = super::origin_batch::ECONOMIC_ENROLLMENT_ROW_KEYS
    + 23
    + if cfg!(all(test, feature = "isolated-classic-reward")) {
        2
    } else {
        0
    };

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivingRecord {
    pub account: AccountId,
    pub key_ref: NodeHash,
    pub enrollment_hash: NodeHash,
}

pub(crate) struct PaidEnrollment {
    receiving_public_key: Vec<u8>,
    pub(super) treasury: AccountId,
    pub(super) binding: EnrollmentAccountIntent,
    sponsor: Option<novovm_protocol::native_economics::EnrollmentSponsorIntent>,
}

impl PaidEnrollment {
    /// Local protected review only. A matching sponsor is not a debit or
    /// admission. Consensus must authenticate the prefix, bind both intents
    /// to one verified transaction and atomically consume the note and enrollment.
    pub(crate) fn check_private_sponsor(
        &self,
        expected_treasury: AccountId,
        nonfounder_count: u64,
        height: u64,
        intent: &novovm_protocol::uca_spend::AssetSpendIntentV3,
    ) -> Result<()> {
        use novovm_protocol::{
            native_economics::{enrollment_amounts, EnrollmentFeeSource},
            uca_spend::{AssetSpendAuthorityV3, NATIVE_NOV_ASSET},
        };
        let sponsor = self
            .sponsor
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing sponsor"))?;
        let cost = enrollment_amounts(nonfounder_count, EnrollmentFeeSource::Sponsor)?;
        intent.validate()?;
        ensure!(
            self.binding.founder_asset_account.is_none()
                && matches!(sponsor.payer, AccountId::Bytes32(_))
                && matches!(expected_treasury, AccountId::Bytes32(_))
                && self.treasury == expected_treasury
                && self.binding.receiving_account()? != expected_treasury
                && sponsor.payer != expected_treasury
                && intent.chain_id == self.binding.chain_id
                && intent.genesis == self.binding.genesis
                && intent.authority == AssetSpendAuthorityV3::Controller
                && intent.payer == sponsor.payer.as_bytes()
                && intent.spend_key_ref == sponsor.payer_key_ref
                && intent.authorization_epoch == sponsor.authorization_epoch
                && intent.nonce == sponsor.nonce
                && (intent.not_before_height..intent.expires_at_height).contains(&height)
                && intent.authority_update.is_none()
                && intent.recipient_creation.is_none()
                && intent.asset == NATIVE_NOV_ASSET
                && intent.recipient == expected_treasury.as_bytes()
                && cost.total_issuance_atoms == 0
                && cost.recipient_atoms == 0
                && intent.amount == cost.sponsor_debit_atoms
                && intent.amount == cost.treasury_atoms,
            "private sponsor intent does not match approved enrollment"
        );
        Ok(())
    }

    /// Verify the exact NUIR06 bytes leaving local custody. The binding is
    /// retained from the local review. This grants no issuance or admission.
    pub(crate) fn verify_for_export(
        owner: &AoemExecFacade,
        raw: &[u8],
        reviewed: EnrollmentAccountIntent,
        height: u64,
    ) -> Result<()> {
        let signed = SignedEconomicEnrollmentV1::decode(raw)?;
        let first = owner.verify_paid_first_enrollment(
            &signed,
            reviewed.chain_id,
            reviewed.genesis,
            height,
        )?;
        Self::verify(owner, signed, &first, reviewed)?;
        Ok(())
    }

    pub(crate) fn verify(
        owner: &AoemExecFacade,
        signed: SignedEconomicEnrollmentV1,
        first: &novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1,
        binding: EnrollmentAccountIntent,
    ) -> Result<Self> {
        binding.check_asset_roles(
            signed.treasury_account,
            signed.sponsor.as_ref().map(|s| s.intent),
        )?;
        let verified = verified_signatures(owner, &signed, first, binding)?;
        Ok(Self {
            sponsor: verified.sponsor(),
            receiving_public_key: signed.receiving_public_key,
            treasury: signed.treasury_account,
            binding,
        })
    }
}

// The historical header and position are checked by the chain verifier. Never
// return a live admission object to a caller verifying an archived receipt.
pub(crate) fn verify_archived_signatures(
    owner: &AoemExecFacade,
    signed: &SignedEconomicEnrollmentV1,
    first: &novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1,
) -> Result<()> {
    let (_, binding) = signed.check_shape()?;
    verified_signatures(owner, signed, first, binding)?;
    Ok(())
}

fn verified_signatures(
    owner: &AoemExecFacade,
    signed: &SignedEconomicEnrollmentV1,
    first: &novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1,
    binding: EnrollmentAccountIntent,
) -> Result<novovm_exec::economic_enrollment::VerifiedEnrollmentEconomics> {
    let (_, expected) = signed.check_shape()?;
    ensure!(
        expected == binding,
        "enrollment binding differs from signed request"
    );
    let intent = &first.intent().registration;
    let sponsor = signed
        .sponsor
        .as_ref()
        .map(|sponsor| EnrollmentSponsorProof {
            intent: sponsor.intent,
            public_key: &sponsor.public_key,
            signature: &sponsor.signature,
        });
    let verified = owner.verify_enrollment_economics(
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
    Ok(verified)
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

// ML-DSA receiving credential only. It is neither a note viewing key nor an
// authorization to spend. Reuse the existing position codec for both roles.
pub(crate) const RECEIVING_KEYS: usize = 3 + MLDSA65_PUBLIC_KEY_BYTES.div_ceil(256);

pub(crate) fn credential_access(
    binding: &EnrollmentAccountIntent,
    origin: UcaOriginV1,
    write: bool,
) -> Result<Vec<DeclaredAccess>> {
    let prefix = receiving_prefix(binding.chain_id, &binding.genesis, origin);
    let index = receiving_key_index(
        binding.chain_id,
        &binding.genesis,
        &binding.receiving_key_ref,
    );
    let mut access =
        record_pages::declarations(&public_key_prefix(&prefix), RECEIVING_KEY_BYTES, write)?;
    for key in [prefix, index] {
        access.push(DeclaredAccess {
            key,
            may_put: write,
            may_delete: false,
        });
    }
    Ok(access)
}

impl PaidEnrollment {
    pub(crate) fn credential_changes(
        &self,
        origin: UcaOriginV1,
        enrollment_hash: NodeHash,
    ) -> Result<Vec<StateChange>> {
        let binding = &self.binding;
        ensure!(
            novovm_protocol::uca_spend::spend_key_ref_v1(&self.receiving_public_key)?
                == binding.receiving_key_ref,
            "unbound receiving key"
        );
        let key = receiving_prefix(binding.chain_id, &binding.genesis, origin);
        let mut writes = record_pages::record_changes(
            &public_key_prefix(&key),
            &self.receiving_public_key,
            RECEIVING_KEY_BYTES,
        )?;
        writes.push(StateChange::Put {
            key,
            value: postcard::to_allocvec(&ReceivingRecord {
                account: binding.receiving_account()?,
                key_ref: binding.receiving_key_ref,
                enrollment_hash,
            })?,
        });
        writes.push(StateChange::Put {
            key: receiving_key_index(
                binding.chain_id,
                &binding.genesis,
                &binding.receiving_key_ref,
            ),
            value: ProofPositionV2::receiving(origin).to_bytes().to_vec(),
        });
        Ok(writes)
    }
}

/// Historical enrollment evidence only. Never infer current spending authority
/// from an issuance key, which can have been rotated or revoked.
pub(crate) fn read_issued_credential(
    chain: u64,
    genesis: &NodeHash,
    position: ProofPositionV2,
    mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<(ReceivingRecord, Vec<u8>)> {
    use anyhow::Context;
    ensure!(
        position.proof_index == ProofPositionV2::RECEIVING,
        "wrong receiving position"
    );
    let key = receiving_prefix(chain, genesis, position.transaction());
    let encoded = read(&key)?.context("missing receiving credential")?;
    let record: ReceivingRecord = postcard::from_bytes(&encoded)?;
    ensure!(
        matches!(record.account, AccountId::Bytes32(_))
            && postcard::to_allocvec(&record)? == encoded
            && read(&receiving_key_index(chain, genesis, &record.key_ref))?.as_deref()
                == Some(position.to_bytes().as_slice()),
        "invalid receiving credential or reverse index"
    );
    let public = record_pages::read_with(&mut read, &public_key_prefix(&key), RECEIVING_KEY_BYTES)?;
    ensure!(
        novovm_protocol::uca_spend::spend_key_ref_v1(&public)? == record.key_ref,
        "invalid receiving credential key"
    );
    Ok((record, public))
}

pub(crate) fn read_current_credential(
    chain: u64,
    genesis: &NodeHash,
    position: ProofPositionV2,
    mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<(ReceivingRecord, Vec<u8>)> {
    use crate::native_pipeline::business::{
        quoted_transfer::Account, uca_spend_state::read_account_authority_with,
    };
    let (record, public) = read_issued_credential(chain, genesis, position, &mut read)?;
    let account = Account::try_from(record.account.as_bytes()).map_err(anyhow::Error::msg)?;
    let authority = read_account_authority_with(chain, genesis, &account, read)?;
    ensure!(
        authority.active && authority.management_key_ref == record.key_ref,
        "revoked, stale or invalid receiving credential"
    );
    Ok((record, public))
}

// Shared by live Prepare and archive decoding. Neither wire counts nor the
// supplied controller establish a trusted state prefix or spending capability.
pub(crate) fn check_reward_context(
    context: &BatchContext,
    index: usize,
    packet: &novovm_protocol::native_economics::reward::packet::Packet<'_>,
) -> Result<()> {
    let pins = &packet.context;
    ensure!(
        pins.chain == context.chain_id
            && pins.genesis == context.genesis_config_commitment
            && pins.parent == context.parent_state_root
            && pins.position.height == context.height
            && pins.position.index == u32::try_from(index)?,
        "reward differs from certified enrollment position or parent"
    );
    let isolated = cfg!(all(test, feature = "isolated-classic-reward"));
    ensure!(
        packet.recipient.is_some() == (isolated && context.height == 2),
        "wrong reward format for this enrollment domain"
    );
    Ok(())
}

impl PaidEnrollment {
    pub(super) fn check_reward_signatures(
        &self,
        owner: &AoemExecFacade,
        packet: &novovm_protocol::native_economics::reward::packet::Packet<'_>,
    ) -> Result<()> {
        use novovm_protocol::private_nov::NOV_VIEWING_KEY_CONTEXT_V2;
        let verifier =
            owner.mldsa_runtime_v1(novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65)?;
        for (i, key) in [self.receiving_public_key.as_slice(), packet.controller]
            .into_iter()
            .enumerate()
        {
            verifier.verify(
                key,
                &packet.claims[i].signing_bytes()?,
                NOV_VIEWING_KEY_CONTEXT_V2,
                packet.signatures[i],
            )?;
        }
        Ok(())
    }
}

mod reward_capture;
#[cfg(all(test, feature = "genesis-pair-qualification"))]
pub(crate) use reward_capture::{reward_access, reward_writes};
