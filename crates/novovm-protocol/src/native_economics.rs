//! Consensus arithmetic for initial NOV issuance, UCA enrollment and subscription pricing.
//!
//! Money is expressed in NOV base units and costs in millionths of a US dollar.
//! Callers derive enrollment order and price inputs from authenticated chain state.

pub mod contribution;
mod enrollment;
pub mod reward;
use crate::native_query::AccountId;
pub use enrollment::*;
use serde::{Deserialize, Serialize};

pub const NOV_ATOMS_PER_NOV: u128 = 1_000_000_000;
pub const USD_MICROS_PER_DOLLAR: u128 = 1_000_000;
pub const GENESIS_ALLOCATION_ATOMS: u128 = 100_000_000 * NOV_ATOMS_PER_NOV;
pub const INITIAL_SUPPLY_ATOMS: u128 = 2 * GENESIS_ALLOCATION_ATOMS;
pub const UCA_FEE_ATOMS: u128 = NOV_ATOMS_PER_NOV;
pub const NOVOCHAT_MONTHLY_USD_MICROS: u128 = 10 * USD_MICROS_PER_DOLLAR;

/// The source of the identity fee. Authorization of a sponsor is verified by
/// the native asset executor against the same parent state as the enrollment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnrollmentFeeSource {
    Reward,
    Sponsor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnrollmentAmounts {
    pub next_nonfounder_count: u64,
    pub total_issuance_atoms: u128,
    pub recipient_atoms: u128,
    pub treasury_atoms: u128,
    pub sponsor_debit_atoms: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EconomicError {
    #[error("native economic arithmetic overflow")]
    Overflow,
    #[error("enrollment fee source disagrees with reward eligibility")]
    InvalidFeeSource,
    #[error("founder enrollment must be the first block's initialization")]
    InvalidFounderBlock,
    #[error("a reference price requires positive observed cost and qualifying issuance")]
    MissingPriceInput,
    #[error("the monthly reference price can only be scheduled by a newer observation")]
    NonIncreasingPricePeriod,
}

// Inclusive upper rank and gross NOV. Both per-enrollment pricing and
// authenticated prefix checks must use the same schedule.
const REWARD_TIERS: [(u64, u128); 4] = [(100, 50), (500, 22), (5_000, 12), (10_000, 2)];

/// Total enrollment issuance only. Sponsored enrollments add no issuance.
pub fn enrollment_issuance_atoms(count: u64) -> Result<u128, EconomicError> {
    let mut lower = 0;
    let mut total = 0u128;
    for (upper, gross) in REWARD_TIERS {
        let width = count
            .min(upper)
            .checked_sub(lower)
            .ok_or(EconomicError::Overflow)?;
        total = gross
            .checked_mul(u128::from(width))
            .and_then(|nov| total.checked_add(nov))
            .ok_or(EconomicError::Overflow)?;
        if count <= upper {
            break;
        }
        lower = upper;
    }
    total
        .checked_mul(NOV_ATOMS_PER_NOV)
        .ok_or(EconomicError::Overflow)
}

pub fn enrollment_amounts(
    nonfounder_count: u64,
    fee_source: EnrollmentFeeSource,
) -> Result<EnrollmentAmounts, EconomicError> {
    let next_nonfounder_count = nonfounder_count
        .checked_add(1)
        .ok_or(EconomicError::Overflow)?;
    let reward_nov = REWARD_TIERS
        .iter()
        .find(|(upper, _)| next_nonfounder_count <= *upper)
        .map_or(0, |&(_, gross)| gross);
    let total_issuance_atoms = reward_nov * NOV_ATOMS_PER_NOV;
    let (recipient_atoms, sponsor_debit_atoms) = match (reward_nov, fee_source) {
        (0, EnrollmentFeeSource::Sponsor) => (0, UCA_FEE_ATOMS),
        (1.., EnrollmentFeeSource::Reward) => (total_issuance_atoms - UCA_FEE_ATOMS, 0),
        _ => return Err(EconomicError::InvalidFeeSource),
    };
    Ok(EnrollmentAmounts {
        next_nonfounder_count,
        total_issuance_atoms,
        recipient_atoms,
        treasury_atoms: UCA_FEE_ATOMS,
        sponsor_debit_atoms,
    })
}

/// The founder's genesis balance is already included in initial supply. The
/// first block binds the founder's credentials without moving any NOV or
/// consuming an ordinary enrollment position.
pub fn founder_genesis_enrollment_amounts(
    height: u64,
    nonfounder_count: u64,
) -> Result<EnrollmentAmounts, EconomicError> {
    if height != 1 || nonfounder_count != 0 {
        return Err(EconomicError::InvalidFounderBlock);
    }
    Ok(EnrollmentAmounts {
        next_nonfounder_count: 0,
        total_issuance_atoms: 0,
        recipient_atoms: 0,
        treasury_atoms: 0,
        sponsor_debit_atoms: 0,
    })
}

/// A rational USD price whose numerator and denominator cover the same
/// accounting period. Retaining the ratio avoids rounding the price before
/// computing a subscription quote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthlyReferencePrice {
    effective_month: u64,
    cost_usd_micros: u128,
    qualifying_issued_atoms: u128,
}

impl MonthlyReferencePrice {
    pub fn genesis(effective_month: u64) -> Self {
        Self {
            effective_month,
            cost_usd_micros: USD_MICROS_PER_DOLLAR,
            qualifying_issued_atoms: NOV_ATOMS_PER_NOV,
        }
    }

    pub fn schedule_from_closed_cost_period(
        self,
        observation_month: u64,
        cost_usd_micros: u128,
        qualifying_issued_atoms: u128,
    ) -> Result<Self, EconomicError> {
        if observation_month < self.effective_month {
            return Err(EconomicError::NonIncreasingPricePeriod);
        }
        if cost_usd_micros == 0 || qualifying_issued_atoms == 0 {
            return Err(EconomicError::MissingPriceInput);
        }
        let next = Self {
            effective_month: observation_month
                .checked_add(1)
                .ok_or(EconomicError::Overflow)?,
            cost_usd_micros,
            qualifying_issued_atoms,
        };
        next.novochat_monthly_atoms()?;
        Ok(next)
    }

    pub fn effective_month(self) -> u64 {
        self.effective_month
    }

    pub fn novochat_monthly_atoms(self) -> Result<u128, EconomicError> {
        let numerator = NOVOCHAT_MONTHLY_USD_MICROS
            .checked_mul(self.qualifying_issued_atoms)
            .ok_or(EconomicError::Overflow)?;
        Ok(numerator.div_ceil(self.cost_usd_micros))
    }
}

/// Ledger of the native treasury's supply, registration fees and reference
/// price. The treasury balance is stored in the normal NOV balance tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeEconomicStateV1 {
    pub treasury: AccountId,
    pub nonfounder_count: u64,
    pub issued_atoms: u128,
    pub identity_fees_atoms: u128,
    pub reference_price: MonthlyReferencePrice,
}

impl NativeEconomicStateV1 {
    pub const STATE_KEY: &'static [u8] = b"novovm/native-economics/ledger/v1";

    pub fn genesis(treasury: AccountId, month: u64) -> Self {
        Self {
            treasury,
            nonfounder_count: 0,
            issued_atoms: INITIAL_SUPPLY_ATOMS,
            identity_fees_atoms: 0,
            reference_price: MonthlyReferencePrice::genesis(month),
        }
    }

    pub fn apply_enrollment(
        &mut self,
        fee_source: EnrollmentFeeSource,
    ) -> Result<EnrollmentAmounts, EconomicError> {
        let amounts = enrollment_amounts(self.nonfounder_count, fee_source)?;
        let issued = self
            .issued_atoms
            .checked_add(amounts.total_issuance_atoms)
            .ok_or(EconomicError::Overflow)?;
        let fees = self
            .identity_fees_atoms
            .checked_add(amounts.treasury_atoms)
            .ok_or(EconomicError::Overflow)?;
        self.nonfounder_count = amounts.next_nonfounder_count;
        self.issued_atoms = issued;
        self.identity_fees_atoms = fees;
        Ok(amounts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewards_charge_once_and_conserve_gross_issuance_at_every_cutoff() {
        let mut minted = 0;
        let boundaries = [
            (1, 50),
            (100, 50),
            (101, 22),
            (500, 22),
            (501, 12),
            (5_000, 12),
            (5_001, 2),
            (10_000, 2),
        ];
        for index in 1..=10_000 {
            let result = enrollment_amounts(index - 1, EnrollmentFeeSource::Reward).unwrap();
            assert_eq!(result.next_nonfounder_count, index);
            assert_eq!(result.treasury_atoms, NOV_ATOMS_PER_NOV);
            assert_eq!(result.sponsor_debit_atoms, 0);
            assert_eq!(
                result.recipient_atoms + result.treasury_atoms,
                result.total_issuance_atoms
            );
            if let Some((_, expected)) = boundaries.iter().find(|&&(cutoff, _)| index == cutoff) {
                assert_eq!(result.total_issuance_atoms, expected * NOV_ATOMS_PER_NOV);
            }
            minted += result.total_issuance_atoms;
            assert_eq!(enrollment_issuance_atoms(index).unwrap(), minted);
        }
        assert_eq!(enrollment_issuance_atoms(0).unwrap(), 0);
        assert_eq!(enrollment_issuance_atoms(u64::MAX).unwrap(), minted);
        assert_eq!(minted, 77_800 * NOV_ATOMS_PER_NOV);
        assert_eq!(
            INITIAL_SUPPLY_ATOMS + minted,
            200_077_800 * NOV_ATOMS_PER_NOV
        );
        let founder = founder_genesis_enrollment_amounts(1, 0).unwrap();
        assert_eq!(founder.next_nonfounder_count, 0);
        assert_eq!(founder.total_issuance_atoms, 0);
        assert_eq!(founder.treasury_atoms, 0);
        assert_eq!(founder.sponsor_debit_atoms, 0);
        assert_eq!(
            founder_genesis_enrollment_amounts(0, 0),
            Err(EconomicError::InvalidFounderBlock)
        );
        assert_eq!(
            founder_genesis_enrollment_amounts(2, 0),
            Err(EconomicError::InvalidFounderBlock)
        );
        assert_eq!(
            founder_genesis_enrollment_amounts(1, 1),
            Err(EconomicError::InvalidFounderBlock)
        );
        let next = enrollment_amounts(10_000, EnrollmentFeeSource::Sponsor).unwrap();
        assert_eq!(next.next_nonfounder_count, 10_001);
        assert_eq!(next.total_issuance_atoms, 0);
        assert_eq!(next.recipient_atoms, 0);
        assert_eq!(next.sponsor_debit_atoms, next.treasury_atoms);
        assert_eq!(
            enrollment_amounts(10_000, EnrollmentFeeSource::Reward),
            Err(EconomicError::InvalidFeeSource)
        );
        assert_eq!(
            enrollment_amounts(0, EnrollmentFeeSource::Sponsor),
            Err(EconomicError::InvalidFeeSource)
        );
    }

    #[test]
    fn cost_is_divided_by_same_period_issuance_and_changes_the_next_month_only() {
        let genesis = MonthlyReferencePrice::genesis(20);
        assert_eq!(
            genesis.novochat_monthly_atoms().unwrap(),
            10 * NOV_ATOMS_PER_NOV
        );
        let doubled = genesis
            .schedule_from_closed_cost_period(20, 2 * USD_MICROS_PER_DOLLAR, NOV_ATOMS_PER_NOV)
            .unwrap();
        assert_eq!(doubled.effective_month(), 21);
        assert_eq!(
            doubled.novochat_monthly_atoms().unwrap(),
            5 * NOV_ATOMS_PER_NOV
        );
        assert_eq!(
            genesis.novochat_monthly_atoms().unwrap(),
            10 * NOV_ATOMS_PER_NOV
        );
        assert_eq!(
            doubled.schedule_from_closed_cost_period(20, 1, 1),
            Err(EconomicError::NonIncreasingPricePeriod)
        );
        assert_eq!(
            genesis.schedule_from_closed_cost_period(20, 0, 1),
            Err(EconomicError::MissingPriceInput)
        );
        assert_eq!(
            genesis.schedule_from_closed_cost_period(20, 1, 0),
            Err(EconomicError::MissingPriceInput)
        );
        let nonintegral = doubled
            .schedule_from_closed_cost_period(21, 3 * USD_MICROS_PER_DOLLAR, NOV_ATOMS_PER_NOV)
            .unwrap();
        assert_eq!(nonintegral.novochat_monthly_atoms().unwrap(), 3_333_333_334);
    }
}
