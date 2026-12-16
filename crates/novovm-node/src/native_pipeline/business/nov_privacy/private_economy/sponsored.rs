//! Join one proof-verified NOV payment to one signed enrollment before atomic execution.
//! The payment token is consumed. No separate debit, receipt or commit API.
use super::super::{payment_changes, reserve_payment, ExecutedPrivatePayments};
use super::*;
use crate::native_pipeline::business::{
    uca_number::identity_number_key,
    uca_registration::{origin_batch, paid_enrollment::PaidEnrollment},
};
use novovm_protocol::{
    native_economics::{EnrollmentSponsorKind, SignedEconomicEnrollmentV1},
    private_nov::PrivateNovTransactionV1,
    uca_number::UcaOriginV1,
};

/// Local inputs for the independent hidden-witness check. The proposed root
/// commits to both halves. It is never a substitute for that check.
#[must_use]
pub struct PendingSponsoredEnrollment {
    parent: NodeHash,
    enrollment: NodeHash,
    payment: NodeHash,
    debit_atoms: u128,
    update: StagedStateUpdate,
}

impl PendingSponsoredEnrollment {
    pub fn admission_inputs(&self) -> (NodeHash, NodeHash, NodeHash, u128) {
        (self.parent, self.enrollment, self.payment, self.debit_atoms)
    }

    pub fn proposed_root(&self) -> NodeHash {
        self.update.root()
    }
}

impl Domain {
    /// Position and time come from the ordered block. Never serialize the
    /// sponsor record, its controller or the applicant's identity into a receipt.
    pub fn prepare_sponsored_enrollment(
        &self,
        runtime: &novovm_exec::AoemExecFacade,
        reader: &dyn StateNodeReader,
        origin: UcaOriginV1,
        raw: &[u8],
        verified: ExecutedPrivatePayments,
    ) -> Result<PendingSponsoredEnrollment> {
        let (effects, receipts) = verified.parts();
        let ctx = effects.context();
        let parent = ctx.parent_state_root;
        ensure!(
            effects.update().parent_root() == parent
                && ctx.chain_id == self.chain
                && ctx.genesis_config_commitment == self.signing_domain
                && origin.height > 1
                && ctx.parent_height.checked_add(1) == Some(origin.height),
            "sponsor payment and enrollment domain or height mismatch"
        );
        let [row] = effects
            .plan()
            .raw_transactions_if_materialized()
            .context("missing payment")?
        else {
            anyhow::bail!("one sponsor payment required")
        };
        let tx = PrivateNovTransactionV1::decode(row, row.len())?;
        let public = &tx.public;
        let payment = public.digest()?;
        ensure!(
            receipts == [payment] && public.outputs.len() == 3 && !public.nullifiers.is_empty(),
            "wrong sponsor payment shape or receipt"
        );
        let mut keys = BTreeSet::new();
        let slots = reserve_payment(ctx, public, &mut keys, MAX_BATCH_READ_KEYS)?;
        let mut writes = payment_changes(slots, public)?;
        let domain = self.economic_domain()?;
        let key = [SUPPLY, domain.as_slice()].concat();
        let mut supply = Supply::decode(
            &read_state_value(reader, parent, &key)?.context("missing private genesis")?,
        )?;
        let debit_atoms = supply.sponsored()?;

        let signed = SignedEconomicEnrollmentV1::decode(raw)?;
        let (_, binding) = signed.check_shape()?;
        let sponsor = signed.sponsor.as_ref().context("missing sponsor")?.intent;
        let first = runtime.verify_paid_first_enrollment(
            &signed,
            self.chain,
            self.signing_domain,
            origin.height,
        )?;
        let treasury = signed.treasury_account;
        let paid = PaidEnrollment::verify(runtime, signed, &first, binding)?;
        let owner = binding.receiving_account()?;
        let beneficiary = private_nov_owner_reference(&owner);
        ensure!(
            binding.founder_asset_account.is_none()
                && matches!(owner, AccountId::Bytes32(_))
                && matches!(sponsor.payer, AccountId::Bytes32(_))
                && matches!(treasury, AccountId::Bytes32(_))
                && private_nov_owner_reference(&treasury) == self.treasury_binding
                && beneficiary != self.founder_binding
                && owner != treasury
                && sponsor.payer != treasury
                && owner != sponsor.payer,
            "invalid sponsored enrollment roles"
        );
        let payer = Account::try_from(sponsor.payer.as_bytes()).map_err(anyhow::Error::msg)?;
        let authority =
            read_account_authority_with(self.chain, &self.signing_domain, &payer, |k| {
                read_state_value(reader, parent, k)
            })?;
        ensure!(
            authority.active
                && authority.current_spend_epoch == sponsor.authorization_epoch
                && authority.management_key_ref == sponsor.payer_key_ref
                && (sponsor.kind != EnrollmentSponsorKind::Voucher
                    || authority.recovery_key_ref.is_none()),
            "sponsor controller no longer authorized"
        );
        let id = &first.intent().registration;
        let number = identity_number_key(self.chain, &self.signing_domain, id.identity.as_str())?;
        ensure!(
            read_state_value(reader, parent, &number)?.is_none(),
            "identity already numbered"
        );
        let enrollment: NodeHash = Sha256::digest(raw).into();
        let mut records = origin_batch::private_enrollment_records(
            &first,
            origin,
            enrollment,
            ctx.timestamp_unix_ms,
        )?;
        records.extend(paid.credential_changes(origin, enrollment)?);
        records.extend(account_record_changes(
            self.chain,
            &self.signing_domain,
            &AssetAccountAuthorityV2 {
                account: owner.as_bytes().to_vec(),
                asset: NATIVE_NOV_ASSET,
                active: true,
                current_spend_epoch: 1,
                management_key_ref: binding.receiving_key_ref,
                recovery_key_ref: None,
            },
        )?);
        let nonce: NodeHash = Sha256::new()
            .chain_update(sponsor.payer.as_bytes())
            .chain_update(sponsor.authorization_epoch.to_be_bytes())
            .chain_update(sponsor.nonce.to_be_bytes())
            .finalize()
            .into();
        for (tag, value) in [(0u8, first.intent_digest()), (1, beneficiary), (2, nonce)] {
            let marker = Sha256::new()
                .chain_update(REQUEST)
                .chain_update(domain)
                .chain_update([tag])
                .chain_update(value)
                .finalize();
            records.push(StateChange::Put {
                key: [REQUEST, marker.as_slice()].concat(),
                value: vec![1],
            });
        }
        for change in records {
            let k = match &change {
                StateChange::Put { key, .. } | StateChange::Delete { key } => key,
            };
            ensure!(k != &key, "supply key collision");
            reserve_fresh(&mut keys, k)?;
            if matches!(change, StateChange::Put { .. }) {
                writes.push(change);
            }
        }
        ensure!(
            keys.len() <= MAX_BATCH_READ_KEYS,
            "sponsor read budget exceeded"
        );
        require_absent(&read_state_values(
            reader,
            parent,
            &keys.into_iter().collect::<Vec<_>>(),
        )?)?;
        writes.push(StateChange::Put {
            key,
            value: supply.encode(),
        });
        let update = stage_private_issuance(reader, parent, &writes)?;
        Ok(PendingSponsoredEnrollment {
            parent,
            enrollment,
            payment,
            debit_atoms,
            update,
        })
    }
}
