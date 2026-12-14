//! Offline review only. Inputs must already be independently authenticated
//! against the closed period and the same policy used by Day::review.
//! No network receipt, price selection or issuance authority here.
use super::{Hash, ReviewError, Work};
use sha2::{Digest, Sha256};

/// One fixed metering slot per assigned replica, or one canonical chunk
/// of a validated demand. A retry, new sender or transport cannot change it.
pub enum Service {
    Compute {
        assignment: Hash,
        slot: u64,
        eligible_units: u64,
    },
    Storage {
        replica: Hash,
        slot: u64,
        assigned_bytes: u64,
        retrievable_bytes: u64,
        eligible_seconds: u64,
    },
    Delivery {
        demand: Hash,
        chunk: u64,
        canonical_bytes: u64,
        verified_bytes: u64,
    },
}

/// Candidate commitment only. No default rate or automatic activation.
/// None disables a class. The rules digest must cover qualification,
/// allocation, oracle and fiscal decisions in the approved manifest.
pub struct ContributionPolicy {
    pub rules: Hash,
    pub compute: Option<u128>,
    pub storage: Option<u128>,
    pub delivery: Option<u128>,
}

impl ContributionPolicy {
    pub fn commitment(&self) -> Result<Hash, ReviewError> {
        if self.rules == [0; 32] {
            return Err(ReviewError::Period);
        }
        let mut h = Sha256::new()
            .chain_update(b"NOV/contribution/policy/v1\0")
            .chain_update(self.rules);
        for rate in [self.compute, self.storage, self.delivery] {
            if rate == Some(0) {
                return Err(ReviewError::Allocation);
            }
            h.update(rate.unwrap_or_default().to_be_bytes());
        }
        Ok(h.finalize().into())
    }

    /// Caller independently authenticates Day and each measurement.
    pub fn review(
        &self,
        day: &super::Day,
        service: Service,
        evidence: Hash,
        beneficiary: Hash,
    ) -> Result<Work, ReviewError> {
        if day.policy != self.commitment()? {
            return Err(ReviewError::Period);
        }
        service.review(
            evidence,
            beneficiary,
            self.storage.unwrap_or_default(),
            self.delivery.unwrap_or_default(),
            self.compute.unwrap_or_default(),
        )
    }
}

impl Service {
    /// Prices are integer contribution weights per byte-second and per
    /// delivered byte, in the same scale as all other work in this day.
    fn review(
        self,
        evidence: Hash,
        beneficiary: Hash,
        storage_rate: u128,
        delivery_rate: u128,
        compute_rate: u128,
    ) -> Result<Work, ReviewError> {
        let (kind, id, index, units, rate) = match self {
            Self::Compute {
                assignment,
                slot,
                eligible_units,
            } => (
                2,
                assignment,
                slot,
                u128::from(eligible_units),
                compute_rate,
            ),
            Self::Storage {
                replica,
                slot,
                assigned_bytes,
                retrievable_bytes,
                eligible_seconds,
            } => (
                0u8,
                replica,
                slot,
                u128::from(assigned_bytes.min(retrievable_bytes)) * u128::from(eligible_seconds),
                storage_rate,
            ),
            Self::Delivery {
                demand,
                chunk,
                canonical_bytes,
                verified_bytes,
            } => {
                if verified_bytes != canonical_bytes {
                    return Err(ReviewError::Allocation);
                }
                (1, demand, chunk, u128::from(verified_bytes), delivery_rate)
            }
        };
        if [id, evidence, beneficiary].contains(&[0; 32]) || units == 0 || rate == 0 {
            return Err(ReviewError::Allocation);
        }
        let slice = Sha256::new()
            .chain_update(b"NOV/contribution/content/v1\0")
            .chain_update([kind])
            .chain_update(id)
            .chain_update(index.to_be_bytes())
            .finalize()
            .into();
        Ok(Work {
            slice,
            evidence,
            beneficiary,
            weight: units.checked_mul(rate).ok_or(ReviewError::Overflow)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_economics::contribution::Day;
    fn delivery(n: u64) -> Service {
        Service::Delivery {
            demand: [1; 32],
            chunk: 0,
            canonical_bytes: 100,
            verified_bytes: n,
        }
    }
    fn storage(n: u64) -> Service {
        Service::Storage {
            replica: [1; 32],
            slot: 0,
            assigned_bytes: 100,
            retrievable_bytes: n,
            eligible_seconds: 10,
        }
    }
    #[test]
    fn more_verified_storage_and_separate_delivery() {
        let s = |n| storage(n).review([2; 32], [3; 32], 2, 3, 1).unwrap();
        assert_eq!((s(50).weight, s(110).weight), (1000, 2000));
        let d = delivery(100).review([4; 32], [3; 32], 2, 3, 1).unwrap();
        assert_ne!(s(100).slice, d.slice);
        assert_eq!(s(100).weight + d.weight, 2300);
    }
    #[test]
    fn reject_incomplete_and_overflow() {
        for n in [0, 99, 101] {
            assert!(delivery(n).review([2; 32], [3; 32], 1, 1, 1).is_err());
        }
        assert!(storage(0).review([2; 32], [3; 32], 1, 1, 1).is_err());
        assert!(matches!(
            storage(100).review([2; 32], [3; 32], u128::MAX, 1, 1),
            Err(ReviewError::Overflow)
        ));
    }
    #[test]
    fn failover_cannot_credit_same_chunk_twice() {
        let rows = [
            delivery(100).review([2; 32], [3; 32], 2, 3, 1).unwrap(),
            delivery(100).review([4; 32], [5; 32], 2, 4, 1).unwrap(),
        ];
        let day = Day {
            chain: 1,
            genesis: [6; 32],
            parent_root: [7; 32],
            policy: [8; 32],
            day: 1,
            annual_limit: 10,
            cumulative_limit: 10,
            prior_in_year: 0,
            daily_limit: 10,
            actual: 1,
        };
        assert!(matches!(
            day.review::<ReviewError>(&rows, &[], |_, _| Ok(false)),
            Err(ReviewError::Replay)
        ));
    }

    #[test]
    fn committed_rates_only() {
        let mut policy = ContributionPolicy {
            rules: [1; 32],
            compute: Some(7),
            storage: Some(2),
            delivery: None,
        };
        let day = Day {
            chain: 1,
            genesis: [6; 32],
            parent_root: [7; 32],
            policy: policy.commitment().unwrap(),
            day: 1,
            annual_limit: 10,
            cumulative_limit: 10,
            prior_in_year: 0,
            daily_limit: 10,
            actual: 1,
        };
        let compute = || Service::Compute {
            assignment: [1; 32],
            slot: 0,
            eligible_units: 10,
        };
        let row = policy.review(&day, compute(), [2; 32], [3; 32]).unwrap();
        assert_eq!(row.weight, 70);
        assert_ne!(
            row.slice,
            policy
                .review(&day, storage(10), [4; 32], [3; 32])
                .unwrap()
                .slice
        );
        assert!(policy
            .review(&day, delivery(100), [2; 32], [3; 32])
            .is_err());
        assert!(policy.review(&day, compute(), [0; 32], [3; 32]).is_err());
        policy.delivery = Some(3);
        assert!(policy
            .review(&day, delivery(100), [2; 32], [3; 32])
            .is_err());
        policy.compute = Some(0);
        assert!(policy.commitment().is_err());
        policy.rules = [0; 32];
        policy.compute = Some(7);
        assert!(policy.commitment().is_err());
    }
}
