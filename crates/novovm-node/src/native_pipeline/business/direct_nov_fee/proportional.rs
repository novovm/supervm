//! Explicit amount pricing and budget allocation; no market-price lookup or
//! provider payout. The original fee owner retains the collected NOV once.
use super::*;
use novovm_protocol::native_arithmetic::{
    basis_point_parts as ratio_parts, bounded_proportional_fee,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeeRoundingV2 {
    Floor,
    Ceil,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitRemainderV2 {
    Service,
    Network,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProportionalFeeV3 {
    pub rate_bps: u32,
    pub rounding: FeeRoundingV2,
    /// Explicit base-unit bounds, applied after proportional rounding.
    pub minimum_fee_units: u128,
    pub maximum_fee_units: u128,
    pub service_share_bps: u32,
    pub network_share_bps: u32,
    pub split_remainder: SplitRemainderV2,
}

mod confidential;
pub use confidential::ConfidentialFeeWitness;

impl ProportionalFeeV3 {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=10_000).contains(&self.rate_bps),
            "explicit amount fee rate must be 1..=10000 bps"
        );
        ensure!(
            self.maximum_fee_units > 0 && self.minimum_fee_units <= self.maximum_fee_units,
            "amount fee requires 0 <= minimum <= positive maximum"
        );
        ensure!(
            u64::from(self.service_share_bps) + u64::from(self.network_share_bps) == 10_000,
            "service and network fee budgets must sum to 10000 bps"
        );
        Ok(())
    }

    pub(super) fn fee(&self, amount: u128) -> u128 {
        bounded_proportional_fee(
            amount,
            self.rate_bps,
            self.rounding == FeeRoundingV2::Ceil,
            self.minimum_fee_units,
            self.maximum_fee_units,
        )
    }

    fn rounded(&self, whole: u128, remainder: u128) -> u128 {
        whole + u128::from(self.rounding == FeeRoundingV2::Ceil && remainder != 0)
    }

    fn floored_share_bps(&self) -> u32 {
        match self.split_remainder {
            SplitRemainderV2::Service => self.network_share_bps,
            SplitRemainderV2::Network => self.service_share_bps,
        }
    }

    pub(super) fn split(&self, amount: u128) -> [u128; 3] {
        // These are disjoint budget views in the EXISTING balance: reserve is
        // network purposes, fee is service obligations, risk is unused in v3.
        let floored = ratio_parts(amount, self.floored_share_bps()).0;
        match self.split_remainder {
            SplitRemainderV2::Service => [floored, amount - floored, 0],
            SplitRemainderV2::Network => [amount - floored, floored, 0],
        }
    }
}
