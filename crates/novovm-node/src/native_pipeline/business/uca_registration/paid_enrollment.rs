//! Native account creation and identity fee effects, staged with the UCA grant.
#[cfg(test)]
mod tests;
use super::*;
use crate::native_pipeline::business::{
    nov_transfer_batch::{balance_key, nonce_key},
    quoted_transfer::Account,
    record_pages,
    uca_spend_state::{
        account_read_declarations, account_record_changes, account_write_declarations,
        identity_association_changes, read_account_authority_with, AssetAccountAuthorityV2,
    },
};
use anyhow::Context;
use novovm_exec::economic_enrollment::{EnrollmentAccountProof, EnrollmentSponsorProof};
use novovm_protocol::{
    native_economics::{
        EnrollmentAccountIntent, EnrollmentAmounts, EnrollmentFeeSource, EnrollmentSponsorIntent,
        EnrollmentSponsorKind, FounderReceivingRecordV1, NativeEconomicStateV1,
        SignedEconomicEnrollmentV1, UCA_FEE_ATOMS,
    },
    native_query::AccountId,
    uca_number::{ProofPositionV2, UcaOriginV1},
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, NATIVE_NOV_ASSET},
};
use serde::{Deserialize, Serialize};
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
    public_key: Vec<u8>,
    sponsor: Option<EnrollmentSponsorIntent>,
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
            public_key: signed.receiving_public_key,
            sponsor: signed.sponsor.map(|sponsor| sponsor.intent),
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

fn declaration(key: Vec<u8>, may_put: bool) -> DeclaredAccess {
    DeclaredAccess {
        key,
        may_put,
        may_delete: false,
    }
}

fn account(address: AccountId) -> Result<Account> {
    Account::try_from(address.as_bytes()).map_err(anyhow::Error::msg)
}

fn account_nonce_key(context: &BatchContext, account: AccountId) -> Vec<u8> {
    nonce_key(&novovm_protocol::uca_spend::asset_spend_nonce_identity(
        context.chain_id,
        &context.genesis_config_commitment,
        account.as_bytes(),
    ))
}

pub(crate) fn declarations(
    context: &BatchContext,
    signed: &SignedEconomicEnrollmentV1,
    binding: &EnrollmentAccountIntent,
    origin: UcaOriginV1,
) -> Result<Vec<DeclaredAccess>> {
    ensure!(super::is_economic_enrollment_profile(context), "legacy economic enrollment required");
    let receiver_id = binding.receiving_account()?;
    let receiver = account(receiver_id)?;
    let treasury = account(signed.treasury_account)?;
    ensure!(
        receiver != treasury,
        "treasury cannot be its own receiving registration"
    );
    let mut access = account_write_declarations(
        context.chain_id,
        &context.genesis_config_commitment,
        &receiver,
    )?;
    access.extend([
        declaration(NativeEconomicStateV1::STATE_KEY.to_vec(), true),
        declaration(balance_key(&treasury), true),
        declaration(balance_key(&receiver), true),
        declaration(account_nonce_key(context, receiver_id), true),
        declaration(
            FounderReceivingRecordV1::state_key(
                context.chain_id,
                &context.genesis_config_commitment,
            ),
            false,
        ),
        declaration(
            receiving_key_index(
                context.chain_id,
                &context.genesis_config_commitment,
                &binding.receiving_key_ref,
            ),
            true,
        ),
    ]);
    let prefix = receiving_prefix(context.chain_id, &context.genesis_config_commitment, origin);
    access.push(declaration(prefix.clone(), true));
    access.extend(record_pages::declarations(
        &public_key_prefix(&prefix),
        RECEIVING_KEY_BYTES,
        true,
    )?);
    let (first, _) = signed.check_shape()?;
    for change in identity_association_changes(
        context.chain_id,
        &context.genesis_config_commitment,
        first.intent.registration.identity.as_str(),
        &receiver,
    )? {
        if let StateChange::Put { key, .. } = change {
            access.push(declaration(key, true));
        }
    }
    if let Some(sponsor) = &signed.sponsor {
        let payer = account(sponsor.intent.payer)?;
        ensure!(payer != treasury, "treasury cannot sponsor an identity");
        access.extend(account_read_declarations(
            context.chain_id,
            &context.genesis_config_commitment,
            &payer,
        )?);
        access.extend([
            declaration(balance_key(&payer), true),
            declaration(account_nonce_key(context, sponsor.intent.payer), true),
        ]);
    }
    Ok(access)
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

#[derive(Default)]
pub(crate) struct LedgerOverlay {
    values: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl LedgerOverlay {
    fn read(&self, input: &OwnedBatchInput, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(value) = self.values.get(key) {
            Ok(Some(value.clone()))
        } else {
            input.read(key)
        }
    }

    fn balance(&self, input: &OwnedBatchInput, account: &Account) -> Result<u128> {
        let bytes = self
            .read(input, &balance_key(account))?
            .context("missing NOV balance")?;
        Ok(u128::from_le_bytes(bytes.as_slice().try_into()?))
    }

    pub(crate) fn changes(self) -> impl Iterator<Item = StateChange> {
        self.values
            .into_iter()
            .map(|(key, value)| StateChange::Put { key, value })
    }

    pub(crate) fn stage(
        &mut self,
        input: &OwnedBatchInput,
        row: &PaidEnrollment,
        identity: &str,
        request_hash: NodeHash,
        origin: UcaOriginV1,
    ) -> Result<(EnrollmentAmounts, Vec<StateChange>)> {
        let context = input.plan().context();
        ensure!(super::is_economic_enrollment_profile(context), "legacy economic enrollment required");
        let ledger_key = NativeEconomicStateV1::STATE_KEY;
        let data = self
            .read(input, ledger_key)?
            .context("missing native economic genesis")?;
        let mut ledger: NativeEconomicStateV1 = postcard::from_bytes(&data)?;
        ensure!(
            ledger.treasury == row.treasury,
            "incorrect treasury for this chain"
        );
        let treasury = account(ledger.treasury)?;
        let receiver = row.binding.receiving_account()?;
        let receiving_account = account(receiver)?;
        let genesis = &context.genesis_config_commitment;
        let founder_key = FounderReceivingRecordV1::state_key(context.chain_id, genesis);
        let founder = input
            .read(&founder_key)?
            .context("missing finalized founder receiving account")?;
        ensure!(
            FounderReceivingRecordV1::from_state(&founder)?.asset_key_ref
                != row.binding.receiving_key_ref,
            "receiving key is already bound to the founder account"
        );
        let key_index =
            receiving_key_index(context.chain_id, genesis, &row.binding.receiving_key_ref);
        ensure!(
            self.read(input, &key_index)?.is_none(),
            "receiving key is already bound to an account"
        );
        self.values.insert(
            key_index,
            ProofPositionV2::receiving(origin).to_bytes().to_vec(),
        );

        let receiving_balance_key = balance_key(&receiving_account);
        let receiving_nonce_key = account_nonce_key(context, receiver);
        ensure!(
            self.read(input, &receiving_balance_key)?.is_none()
                && self.read(input, &receiving_nonce_key)?.is_none(),
            "receiving account already has a balance or nonce"
        );
        for item in account_write_declarations(
            context.chain_id,
            &context.genesis_config_commitment,
            &receiving_account,
        )? {
            ensure!(
                input.read(&item.key)?.is_none(),
                "receiving key already owns an account"
            );
        }
        let source = if row.sponsor.is_some() {
            EnrollmentFeeSource::Sponsor
        } else {
            EnrollmentFeeSource::Reward
        };
        let amounts = ledger.apply_enrollment(source)?;
        let treasury_balance = self
            .balance(input, &treasury)?
            .checked_add(amounts.treasury_atoms)
            .context("treasury balance exhausted")?;
        if let Some(sponsor) = row.sponsor {
            self.debit_sponsor(input, sponsor, amounts.sponsor_debit_atoms)?;
        }
        self.values.insert(
            balance_key(&treasury),
            treasury_balance.to_le_bytes().to_vec(),
        );
        self.values.insert(
            receiving_balance_key,
            amounts.recipient_atoms.to_le_bytes().to_vec(),
        );
        self.values.insert(receiving_nonce_key, 0u64.to_le_bytes().to_vec());
        self.values
            .insert(ledger_key.to_vec(), postcard::to_allocvec(&ledger)?);

        let mut changes = account_record_changes(
            context.chain_id,
            &context.genesis_config_commitment,
            &AssetAccountAuthorityV2 {
                account: receiving_account.as_bytes().to_vec(),
                asset: NATIVE_NOV_ASSET,
                active: true,
                current_spend_epoch: 1,
                management_key_ref: row.binding.receiving_key_ref,
                recovery_key_ref: None,
            },
        )?;
        let associations = identity_association_changes(
            context.chain_id,
            &context.genesis_config_commitment,
            identity,
            &receiving_account,
        )?;
        for change in &associations {
            if let StateChange::Put { key, .. } = change {
                ensure!(
                    input.read(key)?.is_none(),
                    "receiving account already has a UCA association"
                );
            }
        }
        changes.extend(associations);
        let prefix = receiving_prefix(context.chain_id, &context.genesis_config_commitment, origin);
        ensure!(
            input.read(&prefix)?.is_none(),
            "receiving proof position already exists"
        );
        changes.extend(record_pages::record_changes(
            &public_key_prefix(&prefix),
            &row.public_key,
            RECEIVING_KEY_BYTES,
        )?);
        changes.push(StateChange::Put {
            key: prefix,
            value: postcard::to_allocvec(&ReceivingRecord {
                account: receiver,
                key_ref: row.binding.receiving_key_ref,
                enrollment_hash: request_hash,
            })?,
        });
        Ok((amounts, changes))
    }

    fn debit_sponsor(
        &mut self,
        input: &OwnedBatchInput,
        sponsor: EnrollmentSponsorIntent,
        debit: u128,
    ) -> Result<()> {
        let context = input.plan().context();
        ensure!(super::is_economic_enrollment_profile(context), "legacy economic enrollment required");
        let payer = account(sponsor.payer)?;
        let authority = read_account_authority_with(
            context.chain_id,
            &context.genesis_config_commitment,
            &payer,
            |key| input.read(key),
        )?;
        ensure!(
            authority.active
                && authority.current_spend_epoch == sponsor.authorization_epoch
                && authority.management_key_ref == sponsor.payer_key_ref,
            "sponsor no longer controls the NOV account"
        );
        let nonce = account_nonce_key(context, sponsor.payer);
        let current_nonce = self.read(input, &nonce)?;
        ensure!(
            sponsor.kind != EnrollmentSponsorKind::Voucher || current_nonce.is_some(),
            "voucher nonce is uninitialized"
        );
        let next = current_nonce
            .map(|value| <[u8; 8]>::try_from(value.as_slice()).map(u64::from_le_bytes))
            .transpose()?
            .unwrap_or(0);
        ensure!(
            next == sponsor.nonce,
            "identity fee nonce already used or out of order"
        );
        let before = self.balance(input, &payer)?;
        if sponsor.kind == EnrollmentSponsorKind::Voucher {
            ensure!(
                next == 0 && before == UCA_FEE_ATOMS,
                "voucher must be unused and funded with exactly one NOV"
            );
        }
        let balance = before
            .checked_sub(debit)
            .context("insufficient balance for the identity fee")?;
        self.values
            .insert(balance_key(&payer), balance.to_le_bytes().to_vec());
        self.values.insert(
            nonce,
            next.checked_add(1)
                .context("identity fee nonce exhausted")?
                .to_le_bytes()
                .to_vec(),
        );
        Ok(())
    }
}
