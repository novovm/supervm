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
        Self::verify_applicant_at(owner, raw, reviewed_request, domain, (1, parent), read)
    }

    pub(crate) fn verify_applicant_at(
        owner: &AoemExecFacade,
        raw: &[u8],
        reviewed_request: &[u8],
        domain: (u64, NodeHash),
        (height, parent): (u64, NodeHash),
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<()> {
        let packet = novovm_protocol::native_economics::reward::packet::decode(raw)?;
        ensure!(
            packet.recipient.is_none(),
            "installed verifier requires original enrollment envelope"
        );
        let c = &packet.context;
        ensure!(
            packet.request == reviewed_request
                && (c.chain, c.genesis) == domain
                && c.parent == parent
                && c.classic_applicant_position()
                && c.prior_count.checked_add(1) == Some(height)
                && (height == 1 || cfg!(all(test, feature = "isolated-classic-reward"))),
            "reward differs from reviewed enrollment or certified parent"
        );
        let proofs = packet
            .recovery_proofs
            .context("missing first reward recovery proofs")?;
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
        let instances = payment.authenticated_instances(domain.0, domain.1, &packet, &mut read)?;
        ensure!(
            instances[0][0] == u128::from(domain.0)
                && instances[0][1..3] == instances[1][1..3]
                && instances[0][9..11] != instances[1][9..11],
            "inconsistent recovery domains or duplicate reward commitment"
        );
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
        let (count, ..) = private_economy::verified_supply(pin, &mut read)?;
        ensure!(count == c.prior_count, "wrong reward tier prefix");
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
        Ok(packet.recovery_instances(count)?)
    }
}

#[cfg(all(test, feature = "genesis-pair-qualification"))]
pub(crate) fn reward_writes(
    packet: &Packet<'_>,
    binding: &EnrollmentAccountIntent,
    request: NodeHash,
) -> Result<Vec<DeclaredAccess>> {
    let mut access = credential_access(binding, packet.context.position, true)?;
    #[cfg(feature = "isolated-classic-reward")]
    if packet.recipient.is_some() && packet.context.prior_count > 0 {
        access.push(DeclaredAccess {
            key: private_economy::first_classic_slot(&packet.context),
            may_put: false,
            may_delete: false,
        });
    }
    for change in
        private_economy::qualified_reward_effects(packet, request, binding.receiving_key_ref)?
    {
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

#[cfg(all(test, feature = "genesis-pair-qualification"))]
impl PaidEnrollment {
    pub(in crate::native_pipeline::business::uca_registration) fn stage_qualified_reward(
        &self,
        packet: &Packet<'_>,
        request: NodeHash,
        hash: NodeHash,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<Vec<StateChange>> {
        let pin = packet.economic_pin;
        // verified_supply checks cumulative issuance and fees against the
        // protocol schedule. This isolated sequence excludes contributions.
        let (count, _, _, contribution) = private_economy::verified_supply(pin, &mut read)?;
        ensure!(
            count == packet.context.prior_count && contribution == 0,
            "reward requires the authenticated enrollment prefix without contributions"
        );
        let supply = private_economy::supply_keys(pin)?[0].clone();
        let mut writes = private_economy::qualified_reward_effects(
            packet,
            request,
            self.binding.receiving_key_ref,
        )?;
        writes.extend(self.credential_changes(packet.context.position, hash)?);
        #[cfg(feature = "isolated-classic-reward")]
        let cursor_key = private_economy::reward_cursor_key(&packet.context);
        #[cfg(feature = "isolated-classic-reward")]
        if let Some(r) = packet.recipient.as_ref().filter(|_| count != 0) {
            let initial = read(&private_economy::first_classic_slot(&packet.context))?
                .context("missing initial Classic output")?;
            ensure!(
                initial.len() == 64 && initial[..32] != r.evidence[192..224],
                "invalid or repeated initial Classic destination"
            );
        }
        for change in &writes {
            let StateChange::Put { key, .. } = change else {
                anyhow::bail!("unexpected reward deletion");
            };
            #[cfg(feature = "isolated-classic-reward")]
            if let Some(recipient) = &packet.recipient {
                if key == &cursor_key {
                    let cursor = read(key)?;
                    let expected = (count != 0).then(|| recipient.output_index.to_be_bytes());
                    ensure!(
                        cursor.as_deref() == expected.as_ref().map(|v| v.as_slice()),
                        "wrong authenticated Classic issuance cursor"
                    );
                    continue;
                }
            }
            if key != &supply {
                ensure!(read(key)?.is_none(), "occupied enrollment or reward slot");
            }
        }
        Ok(writes)
    }
}
