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
        let c = &packet.context;
        let bytes = read(&receiving_prefix(
            ctx.chain_id,
            &ctx.genesis_config_commitment,
            FOUNDER_UCA_ORIGIN,
        ))?
        .context("missing founder receiving record")?;
        let founder: ReceivingRecord = postcard::from_bytes(&bytes)?;
        ensure!(
            postcard::to_allocvec(&founder)? == bytes
                && matches!(founder.account, AccountId::Bytes32(_))
                && self.treasury == c.treasury,
            "wrong H1 or treasury binding"
        );
        let pin = private_economy::Domain {
            chain: ctx.chain_id,
            signing_domain: ctx.genesis_config_commitment,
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
        let current = read_account_authority_with(
            ctx.chain_id,
            &ctx.genesis_config_commitment,
            &account,
            &mut read,
        )?;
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
