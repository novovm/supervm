//! Authenticate reward lookups against the captured UCA and supply prefix.
//! No admission token or writable asset effects until verifiable encryption.
use super::*;
use crate::native_pipeline::business::{
    nov_privacy::note_state::{private_allocations::view_authority, private_economy},
    quoted_transfer::Account as TreasuryAccount,
    uca_spend_state::{account_read_declarations, read_account_authority_with},
};
#[cfg(not(test))]
use anyhow::Context as _;
use novovm_protocol::{
    native_economics::{reward::packet::Packet, FOUNDER_UCA_ORIGIN},
    private_nov::private_nov_owner_reference,
    uca_spend::{spend_key_ref_v1, NATIVE_NOV_ASSET},
};
use sha2::{Digest, Sha256};

pub(crate) fn reward_access(packet: &Packet<'_>) -> Result<Vec<DeclaredAccess>> {
    let c = &packet.context;
    let account = TreasuryAccount::try_from(c.treasury.as_bytes()).map_err(anyhow::Error::msg)?;
    let mut access = account_read_declarations(c.chain, &c.genesis, &account)?;
    // BatchPlan adds the third key as a mandatory absence proof internally.
    let [supply, cursor, _] = private_economy::supply_keys(packet.economic_pin)?;
    access.extend([supply, cursor].map(|key| DeclaredAccess {
        key,
        may_put: false,
        may_delete: false,
    }));
    for key in [
        receiving_prefix(c.chain, &c.genesis, FOUNDER_UCA_ORIGIN),
        view_authority::view_key(packet.economic_pin, &c.treasury),
    ] {
        access.push(DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        });
    }
    Ok(access)
}

impl PaidEnrollment {
    pub(in crate::native_pipeline::business::uca_registration) fn check_reward_parent(
        &self,
        ctx: &BatchContext,
        packet: &Packet<'_>,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<[[u128; 13]; 2]> {
        self.authenticated_instances(
            ctx.chain_id,
            ctx.genesis_config_commitment,
            packet,
            &mut read,
        )
    }

    /// Independent verification only. No admission token, writes or activation.
    pub(crate) fn verify_first_reward_at(
        owner: &AoemExecFacade,
        raw: &[u8],
        reviewed_request: &[u8],
        domain: (u64, NodeHash),
        parent: NodeHash,
        read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<()> {
        Self::verify_reward_at(owner, raw, reviewed_request, domain, parent, 1, read)
    }

    pub(crate) fn verify_reward_at(
        owner: &AoemExecFacade,
        raw: &[u8],
        reviewed_request: &[u8],
        domain: (u64, NodeHash),
        parent: NodeHash,
        parent_height: u64,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<()> {
        let packet = novovm_protocol::native_economics::reward::packet::decode(raw)?;
        let c = &packet.context;
        ensure!(
            packet.request == reviewed_request
                && (c.chain, c.genesis) == domain
                && c.parent == parent
                && parent_height.checked_add(1) == Some(c.position.height)
                && c.position.index == 0,
            "reward differs from reviewed enrollment or parent"
        );
        let signed = SignedEconomicEnrollmentV1::decode(reviewed_request)?;
        ensure!(
            signed.founder_asset_account.is_none() && signed.sponsor.is_none(),
            "expected ordinary reward-funded enrollment"
        );
        let (_, binding) = signed.check_shape()?;
        let first =
            owner.verify_paid_first_enrollment(&signed, domain.0, domain.1, c.position.height)?;
        let payment = Self::verify(owner, signed, &first, binding)?;
        payment.check_reward_signatures(owner, &packet)?;
        // A device grant advances height without issuing a reward. Compare prior_count
        // to the certified supply in authenticated_instances, never to block height.
        let instances = payment.authenticated_instances(domain.0, domain.1, &packet, &mut read)?;
        ensure!(
            instances[0][0] == u128::from(domain.0)
                && instances[0][1..3] == instances[1][1..3]
                && instances[0][9..11] != instances[1][9..11],
            "inconsistent recovery domains or duplicate reward commitment"
        );
        Self::verify_reward_proofs(owner, &packet, &instances)
    }

    // Preparation proves the candidate only. Execute must independently derive
    // identical statements from the captured parent before any state effect.
    pub(in crate::native_pipeline::business::uca_registration) fn prepare_reward_proofs(
        &mut self,
        owner: &AoemExecFacade,
        packet: &Packet<'_>,
        height: u64,
    ) -> Result<()> {
        ensure!(
            self.sponsor.is_none(),
            "sponsor cannot claim an enrollment reward"
        );
        let max_prior = height.checked_sub(2).context("reward before H2")?;
        let ctx = &packet.context;
        ensure!(
            ctx.position.height == height
                && ctx.position.index == 0
                && ctx.prior_count <= max_prior,
            "invalid enrollment reward position"
        );
        // Prepare only binds the proposed prefix. Execution independently reads
        // verified_supply at the certified parent and compares the instances.
        let instances = packet.recovery_instances(ctx.prior_count)?;
        Self::verify_reward_proofs(owner, packet, &instances)?;
        self.verified_deliveries = Some(Box::new(instances));
        Ok(())
    }

    pub(super) fn verify_reward_proofs(
        owner: &AoemExecFacade,
        packet: &Packet<'_>,
        instances: &[[u128; 13]; 2],
    ) -> Result<()> {
        let proofs = packet
            .recovery_proofs
            .context("missing reward recovery proofs")?;
        let mut session = novovm_exec::nov_payment_proof::NovRewardSession::new(owner)?;
        session.verify_pair(
            packet.frame[..647].try_into()?,
            packet.claims[1].authorization_epoch,
            packet.frame[683..].try_into()?,
        )?;
        for (instance, proof) in instances.iter().zip(proofs) {
            session.verify_recovery(instance, proof)?;
        }
        Ok(())
    }

    fn authenticated_instances(
        &self,
        chain: u64,
        genesis: NodeHash,
        packet: &Packet<'_>,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<[[u128; 13]; 2]> {
        self.authenticate_treasury(chain, genesis, packet, &mut read)?;
        let (count, ..) = private_economy::verified_supply(packet.economic_pin, &mut read)?;
        ensure!(
            count == packet.context.prior_count,
            "wrong reward tier prefix"
        );
        Ok(packet.recovery_instances(count)?)
    }

    pub(super) fn authenticate_treasury(
        &self,
        chain: u64,
        genesis: NodeHash,
        packet: &Packet<'_>,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<()> {
        let c = &packet.context;
        let bytes = read(&receiving_prefix(chain, &genesis, FOUNDER_UCA_ORIGIN))?
            .context("missing founder receiving record")?;
        let founder: ReceivingRecord = postcard::from_bytes(&bytes)?;
        ensure!(
            postcard::to_allocvec(&founder)? == bytes
                && matches!(founder.account, AccountId::Bytes32(_))
                && self.treasury == c.treasury,
            "wrong H1 or treasury binding"
        );
        let pin = private_economy::Domain {
            chain,
            signing_domain: genesis,
            founder_binding: private_nov_owner_reference(&founder.account),
            treasury_binding: private_nov_owner_reference(&self.treasury),
        }
        .economic_domain()?;
        ensure!(
            pin == packet.economic_pin,
            "unauthenticated reward supply hint"
        );
        let account =
            TreasuryAccount::try_from(self.treasury.as_bytes()).map_err(anyhow::Error::msg)?;
        let current = read_account_authority_with(chain, &genesis, &account, &mut read)?;
        let claim = &packet.claims[1];
        let record = read(&view_authority::view_key(pin, &self.treasury))?
            .context("missing treasury view")?;
        let (spend, _, digest) = view_authority::decode_record(&record)?;
        ensure!(
            current.active
                && current.asset == NATIVE_NOV_ASSET
                && current.management_key_ref == spend_key_ref_v1(packet.controller)?
                && current.current_spend_epoch == spend
                && spend == claim.authorization_epoch
                && digest == NodeHash::from(Sha256::digest(claim.signing_bytes()?)),
            "unauthorized or superseded treasury receiver"
        );
        Ok(())
    }
}

pub(crate) fn reward_writes(
    packet: &Packet<'_>,
    binding: &EnrollmentAccountIntent,
    request: NodeHash,
) -> Result<Vec<DeclaredAccess>> {
    let mut access = credential_access(binding, packet.context.position, true)?;
    for change in private_economy::reward_effects(packet, request, binding.receiving_key_ref)? {
        let StateChange::Put { key, .. } = change else {
            anyhow::bail!("unexpected reward deletion")
        };
        access.push(DeclaredAccess {
            key,
            may_put: true,
            may_delete: false,
        });
    }
    Ok(access)
}

impl PaidEnrollment {
    pub(in crate::native_pipeline::business::uca_registration) fn stage_reward(
        &self,
        instances: [[u128; 13]; 2],
        packet: &Packet<'_>,
        request: NodeHash,
        hash: NodeHash,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<Vec<StateChange>> {
        ensure!(
            self.verified_deliveries.as_deref() == Some(&instances),
            "reward proofs differ from authenticated parent"
        );
        let pin = packet.economic_pin;
        // verified_supply checks cumulative issuance and fees against the
        // protocol schedule. This isolated sequence excludes contributions.
        let (count, _, _, contribution) = private_economy::verified_supply(pin, &mut read)?;
        ensure!(
            count == packet.context.prior_count && contribution == 0,
            "reward requires the authenticated enrollment prefix without contributions"
        );
        let supply = private_economy::supply_keys(pin)?[0].clone();
        let mut writes =
            private_economy::reward_effects(packet, request, self.binding.receiving_key_ref)?;
        writes.extend(self.credential_changes(packet.context.position, hash)?);
        for change in &writes {
            let StateChange::Put { key, .. } = change else {
                anyhow::bail!("unexpected reward deletion");
            };
            if key != &supply {
                ensure!(read(key)?.is_none(), "occupied enrollment or reward slot");
            }
        }
        Ok(writes)
    }
}
