//! Integer relation for proving the original proportional fee on hidden values.
use super::{ratio_parts, ProportionalFeeV3, SplitRemainderV2, BPS};
use anyhow::{ensure, Result};

/// Private openings for the fee relation. Keep them on the wallet side. This
/// type intentionally has no serialization or debug representation.
pub struct ConfidentialFeeWitness {
    pub transfer_units: u64,
    pub authorized_fee_cap_units: u64,
    pub charged_fee_units: u64,
    pub service_budget_units: u64,
    pub network_budget_units: u64,
    pub rate_quotient: u64,
    pub rate_remainder: u16,
    pub split_remainder: u16,
}

impl ProportionalFeeV3 {
    pub fn confidential_witness(
        &self,
        transfer_units: u64,
        authorized_fee_cap_units: u64,
    ) -> Result<ConfidentialFeeWitness> {
        self.validate()?;
        let amount = u128::from(transfer_units);
        let charged_fee = self.fee(amount);
        ensure!(
            charged_fee <= u128::from(authorized_fee_cap_units),
            "proportional NOV fee exceeds holder-authorized cap"
        );
        let [network, service, _] = self.split(charged_fee);
        let (quotient, remainder) = ratio_parts(amount, self.rate_bps);
        let (_, split_remainder) = ratio_parts(charged_fee, self.floored_share_bps());
        Ok(ConfidentialFeeWitness {
            transfer_units,
            authorized_fee_cap_units,
            charged_fee_units: u64::try_from(charged_fee)?,
            service_budget_units: u64::try_from(service)?,
            network_budget_units: u64::try_from(network)?,
            rate_quotient: u64::try_from(quotient)?,
            rate_remainder: u16::try_from(remainder)?,
            split_remainder: u16::try_from(split_remainder)?,
        })
    }

    /// Reference check for private proof openings. All products and sums fit
    /// u128, including u64::MAX amounts; a proof backend must enforce the same
    /// integer ranges and bind the openings to the actual spend commitments.
    pub fn check_confidential_witness(&self, witness: &ConfidentialFeeWitness) -> Result<()> {
        self.validate()?;
        let amount = u128::from(witness.transfer_units);
        let fee = u128::from(witness.charged_fee_units);
        let quotient = u128::from(witness.rate_quotient);
        let remainder = u128::from(witness.rate_remainder);
        ensure!(
            remainder < BPS && amount * u128::from(self.rate_bps) == quotient * BPS + remainder,
            "invalid proportional NOV quotient or remainder"
        );
        let rounded = self.rounded(quotient, remainder);
        ensure!(
            fee == rounded.clamp(self.minimum_fee_units, self.maximum_fee_units)
                && witness.charged_fee_units <= witness.authorized_fee_cap_units,
            "invalid rounded or capped proportional NOV fee"
        );
        let network = u128::from(witness.network_budget_units);
        let service = u128::from(witness.service_budget_units);
        let floored = match self.split_remainder {
            SplitRemainderV2::Service => network,
            SplitRemainderV2::Network => service,
        };
        let split_remainder = u128::from(witness.split_remainder);
        ensure!(
            network + service == fee
                && split_remainder < BPS
                && fee * u128::from(self.floored_share_bps()) == floored * BPS + split_remainder,
            "invalid network or service budget split for proportional NOV fee"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::business::direct_nov_fee::FeeRoundingV2;

    fn policy(rounding: FeeRoundingV2, split_remainder: SplitRemainderV2) -> ProportionalFeeV3 {
        ProportionalFeeV3 {
            rate_bps: 201,
            rounding,
            minimum_fee_units: 10,
            maximum_fee_units: 200,
            service_share_bps: 6234,
            network_share_bps: 3766,
            split_remainder,
        }
    }

    #[test]
    fn witness_preserves_the_original_fee_and_split_for_boundaries() -> Result<()> {
        for rounding in [FeeRoundingV2::Floor, FeeRoundingV2::Ceil] {
            for split_remainder in [SplitRemainderV2::Network, SplitRemainderV2::Service] {
                let policy = policy(rounding, split_remainder);
                for amount in (0..=10_000).chain([u64::MAX - 1, u64::MAX]) {
                    let expected_fee = policy.fee(u128::from(amount));
                    let expected_split = policy.split(expected_fee);
                    let witness =
                        policy.confidential_witness(amount, u64::try_from(expected_fee)?)?;
                    policy.check_confidential_witness(&witness)?;
                    assert_eq!(u128::from(witness.charged_fee_units), expected_fee);
                    assert_eq!(
                        [
                            u128::from(witness.network_budget_units),
                            u128::from(witness.service_budget_units),
                            0
                        ],
                        expected_split
                    );
                }
            }
        }
        let mut p = policy(FeeRoundingV2::Ceil, SplitRemainderV2::Service);
        p.rate_bps = 10_000;
        p.maximum_fee_units = u128::MAX;
        p.check_confidential_witness(&p.confidential_witness(u64::MAX, u64::MAX)?)?;
        p.minimum_fee_units = u128::from(u64::MAX) + 1;
        assert!(p.confidential_witness(u64::MAX, u64::MAX).is_err());
        Ok(())
    }

    #[test]
    fn witness_checks_reject_wrong_rounding_split_remainder_and_cap() -> Result<()> {
        let p = policy(FeeRoundingV2::Ceil, SplitRemainderV2::Network);
        let witness = || p.confidential_witness(3_010, 100);
        let valid = witness()?;
        p.check_confidential_witness(&valid)?;
        assert!(p
            .confidential_witness(3_010, valid.charged_fee_units - 1)
            .is_err());

        let mut edited = witness()?;
        edited.rate_remainder += 1;
        assert!(p.check_confidential_witness(&edited).is_err());
        let mut edited = witness()?;
        edited.charged_fee_units -= 1;
        edited.network_budget_units -= 1;
        assert!(p.check_confidential_witness(&edited).is_err());
        let mut edited = witness()?;
        edited.service_budget_units += 1;
        edited.network_budget_units -= 1;
        assert!(p.check_confidential_witness(&edited).is_err());
        let mut edited = witness()?;
        edited.split_remainder = 10_000;
        assert!(p.check_confidential_witness(&edited).is_err());
        let mut edited = witness()?;
        edited.authorized_fee_cap_units = valid.charged_fee_units - 1;
        assert!(p.check_confidential_witness(&edited).is_err());
        Ok(())
    }
}
