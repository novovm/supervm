//! Read-only pins for the isolated UCA payment verifiers. No payment input,
//! account lookup, activation write, key file, RPC, or authorization decision.
use super::{
    state_tip_readiness, wall_ms, DirectNovFeePolicy, InstalledNovRecipientState, PaymentAuthority,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::private_nov::PrivateNovFeePolicyV1;
use sha2::{Digest, Sha256};

pub struct CertifiedUca32Pins {
    pub height: u64,
    pub parent_sha256: [u8; 32],
    pub policy_sha256: [u8; 32],
    pub policy_bytes: Vec<u8>,
}

impl InstalledNovRecipientState {
    /// Re-check the installed head and the approved private payment rules.
    /// An absent certificate or an unsuitable profile yields no verifier pins.
    /// The result is local to this observed head; do not reuse across refreshes.
    pub fn read_uca32_verifier_pins(
        &mut self,
        policy: &DirectNovFeePolicy,
        activation: &dyn PaymentAuthority,
    ) -> Result<CertifiedUca32Pins> {
        self.read_profile_pins(policy, activation, 5)
    }

    /// For the explicitly selected six-slot research verifier only. Do not
    /// reuse a five-slot approval even when the actual note path is short.
    pub fn read_six_research_verifier_pins(
        &mut self,
        policy: &DirectNovFeePolicy,
        activation: &dyn PaymentAuthority,
    ) -> Result<CertifiedUca32Pins> {
        self.read_profile_pins(policy, activation, 6)
    }

    fn read_profile_pins(
        &mut self,
        policy: &DirectNovFeePolicy,
        activation: &dyn PaymentAuthority,
        slots: u16,
    ) -> Result<CertifiedUca32Pins> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        let profile = activation
            .genesis_b2()
            .map(|g| &g.profile)
            .or_else(|| activation.certificate()?.private_payment_profile.as_ref())
            .context("missing private payment profile")?;
        ensure!(
            profile.payer_bytes == 32
                && profile.recipient_bytes == 32
                && profile.outputs == 3
                && profile.input_path_depths.as_slice() == [slots],
            "UCA payment profile differs from requested verifier"
        );
        let rules = profile.payment_rules(policy)?;
        self.verify_private_payment_activation(&rules, activation)?;
        profile_pins(
            slots,
            self.chain_id,
            self.genesis,
            self.tip.height,
            self.tip.block_hash,
            self.tip.state_root,
            rules.effect_contract(),
            rules.verifier_fee_policy(),
        )
    }
}

fn profile_pins(
    slots: u16,
    chain: u64,
    genesis: [u8; 32],
    height: u64,
    block: [u8; 32],
    root: [u8; 32],
    contract: [u8; 32],
    fee: &PrivateNovFeePolicyV1,
) -> Result<CertifiedUca32Pins> {
    ensure!(
        height != 0 && block != [0; 32] && root != [0; 32],
        "invalid parent"
    );
    fee.digest(chain, &genesis, &contract)?;
    // Same canonical local format as verify-uca32. Never read pins from a packet.
    let policy_bytes = postcard::to_allocvec(&(
        fee.vault,
        fee.rate_bps,
        fee.round_up,
        fee.minimum,
        fee.maximum,
    ))?;
    let domain: &[u8] = match slots {
        5 => b"NOV/UCA32/PARENT/V2",
        6 => b"NOV/UCA32/PARENT/SIX-RESEARCH/V1",
        _ => anyhow::bail!("unknown verifier profile"),
    };
    let parent_sha256 = Sha256::new()
        .chain_update(domain)
        .chain_update(chain.to_be_bytes())
        .chain_update(genesis)
        .chain_update(height.to_be_bytes())
        .chain_update(block)
        .chain_update(root)
        .chain_update(contract)
        .finalize()
        .into();
    Ok(CertifiedUca32Pins {
        height,
        parent_sha256,
        policy_sha256: Sha256::digest(&policy_bytes).into(),
        policy_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uca32_pins_match_verifier_encoding() -> Result<()> {
        // Byte encoding vector only. No state, funds or signed material.
        let fee = PrivateNovFeePolicyV1 {
            vault: [6; 32],
            rate_bps: 1,
            round_up: true,
            minimum: 0,
            maximum: 200,
        };
        let p = profile_pins(5, 1, [2; 32], 3, [4; 32], [5; 32], [7; 32], &fee)?;
        let six = profile_pins(6, 1, [2; 32], 3, [4; 32], [5; 32], [7; 32], &fee)?;
        assert_eq!(
            six.parent_sha256,
            [
                224, 40, 189, 107, 22, 10, 107, 144, 196, 119, 13, 13, 159, 52, 155, 75, 22, 162,
                75, 88, 108, 203, 89, 203, 110, 32, 252, 184, 238, 164, 206, 232
            ]
        );
        assert_ne!(six.parent_sha256, p.parent_sha256);
        assert_eq!(six.policy_sha256, p.policy_sha256);
        assert_eq!(
            p.parent_sha256,
            [
                220, 248, 101, 43, 137, 249, 70, 249, 72, 139, 186, 7, 207, 205, 76, 119, 118, 205,
                85, 86, 13, 186, 114, 65, 66, 152, 152, 12, 84, 55, 41, 2
            ]
        );
        assert_eq!(
            p.policy_sha256,
            [
                60, 144, 253, 140, 107, 228, 232, 66, 3, 128, 45, 233, 142, 155, 151, 175, 223,
                160, 104, 95, 107, 166, 58, 102, 252, 38, 6, 134, 227, 88, 250, 47
            ]
        );
        assert_eq!(
            p.policy_bytes,
            [[6u8; 32].as_slice(), &[1, 1, 0, 200, 1]].concat()
        );
        assert!(profile_pins(5, 1, [2; 32], 3, [4; 32], [0; 32], [7; 32], &fee).is_err());
        assert_ne!(
            p.parent_sha256,
            profile_pins(5, 1, [2; 32], 3, [4; 32], [8; 32], [7; 32], &fee)?.parent_sha256
        );
        Ok(())
    }
}
