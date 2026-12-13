//! Offline review only. Inputs must already be independently authenticated
//! against the closed period and the same policy used by Day::review.
//! No network receipt, price selection or issuance authority here.
use super::{Hash, ReviewError, Work};
use sha2::{Digest, Sha256};

/// One fixed metering slot per assigned replica, or one canonical chunk
/// of a validated demand. A retry, new sender or transport cannot change it.
pub enum Service {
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

impl Service {
    /// Prices are integer contribution weights per byte-second and per
    /// delivered byte, in the same scale as all other work in this day.
    pub fn review(
        self,
        evidence: Hash,
        beneficiary: Hash,
        storage_rate: u128,
        delivery_rate: u128,
    ) -> Result<Work, ReviewError> {
        let (kind, id, index, units, rate) = match self {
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
        let s = |n| storage(n).review([2; 32], [3; 32], 2, 3).unwrap();
        assert_eq!((s(50).weight, s(110).weight), (1000, 2000));
        let d = delivery(100).review([4; 32], [3; 32], 2, 3).unwrap();
        assert_ne!(s(100).slice, d.slice);
        assert_eq!(s(100).weight + d.weight, 2300);
    }
    #[test]
    fn reject_incomplete_and_overflow() {
        for n in [0, 99, 101] {
            assert!(delivery(n).review([2; 32], [3; 32], 1, 1).is_err());
        }
        assert!(storage(0).review([2; 32], [3; 32], 1, 1).is_err());
        assert!(matches!(
            storage(100).review([2; 32], [3; 32], u128::MAX, 1),
            Err(ReviewError::Overflow)
        ));
    }
    #[test]
    fn failover_cannot_credit_same_chunk_twice() {
        let rows = [
            delivery(100).review([2; 32], [3; 32], 2, 3).unwrap(),
            delivery(100).review([4; 32], [5; 32], 2, 4).unwrap(),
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
}
