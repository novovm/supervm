//! Deterministic contribution settlement audit. No dispatch, mint or price authority.
//! The caller must authenticate the closed period, policy, work measurements,
//! recipient bindings and output openings independently. Input amounts, work
//! references and beneficiary tags stay private. Do not serialize the rows.
use super::{EconomicError, MonthlyReferencePrice, INITIAL_SUPPLY_ATOMS};
use crate::private_nov::{private_note_state_key_v1, PrivateNovOutputV1};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Hash = [u8; 32];

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("inconsistent contribution period, budget or supply")]
    Period,
    #[error("work or output is empty, duplicated or already recorded")]
    Replay,
    #[error("allocation does not match measured work")]
    Allocation,
    #[error("unapproved tie at atom allocation boundary")]
    UnresolvedTie,
    #[error("arithmetic overflow")]
    Overflow,
    #[error(transparent)]
    Price(#[from] EconomicError),
}

pub struct Work {
    /// Canonical resource slice assigned before bidding, retries or classification
    /// as standby vs occupied. Never derive from a caller-selected receipt ID.
    pub slice: Hash,
    pub evidence: Hash,
    /// Same tag for all work of this beneficiary within one settlement.
    pub beneficiary: Hash,
    pub weight: u128,
}
pub struct Allocation {
    pub beneficiary: Hash,
    pub atoms: u128,
    pub output: PrivateNovOutputV1,
}

pub struct Day {
    pub chain: u64,
    pub genesis: Hash,
    pub parent_root: Hash,
    pub policy: Hash,
    pub day: u64,
    /// Supplied limits for contribution alone, after any enrollment reservation.
    pub annual_limit: u128,
    pub cumulative_limit: u128,
    pub prior_in_year: u128,
    pub daily_limit: u128,
    pub actual: u128,
}

pub struct Review {
    /// Private markers for one atomic state update with outputs and supply.
    /// Never persist or publish a marker before the whole batch is authorized.
    pub replay_keys: Vec<Hash>,
    pub statement: Hash,
    pub cumulative_atoms: u128,
    pub remaining_atoms: u128,
}

/// Neither policy changes, new recipients, different signatures nor a later
/// settlement day make a previously credited resource slice eligible again.
pub fn work_key(chain: u64, genesis: &Hash, slice: &Hash) -> Result<Hash, ReviewError> {
    if chain == 0 || *genesis == [0; 32] || *slice == [0; 32] {
        return Err(ReviewError::Replay);
    }
    Ok(Sha256::new()
        .chain_update(b"NOV/contribution/work/v1\0")
        .chain_update(chain.to_be_bytes())
        .chain_update(genesis)
        .chain_update(slice)
        .finalize()
        .into())
}

impl Day {
    // Changing a recipient, policy or reported slice cannot renew evidence.
    fn marker(&self, domain: &[u8], id: &[u8]) -> Hash {
        Sha256::new()
            .chain_update(domain)
            .chain_update(self.chain.to_be_bytes())
            .chain_update(self.genesis)
            .chain_update(id)
            .finalize()
            .into()
    }

    /// Day is an absolute protocol day, never a day-of-year.
    pub fn settlement_key(&self) -> Hash {
        self.marker(b"NOV/contribution/day/v1\0", &self.day.to_be_bytes())
    }

    pub fn evidence_key(&self, evidence: &Hash) -> Hash {
        self.marker(b"NOV/contribution/evidence/v1\0", evidence)
    }

    /// Inspect one proposed day against a single authenticated parent. Reads
    /// must distinguish absence from I/O failure. No state is written here.
    pub fn review<E>(
        &self,
        work: &[Work],
        outputs: &[Allocation],
        mut exists: impl FnMut(&Hash, &[u8]) -> Result<bool, E>,
    ) -> Result<Review, E>
    where
        E: From<ReviewError>,
    {
        use ReviewError::*;
        let cumulative = self
            .prior_in_year
            .checked_add(self.actual)
            .ok_or(Overflow)?;
        if self.chain == 0
            || [self.genesis, self.parent_root, self.policy].contains(&[0; 32])
            || self.cumulative_limit > self.annual_limit
            || cumulative > self.cumulative_limit
            || self.actual > self.daily_limit
        {
            return Err(Period.into());
        }
        let mut hash = Sha256::new()
            .chain_update(b"NOV/contribution/review/v1\0")
            .chain_update(self.chain.to_be_bytes())
            .chain_update(self.genesis)
            .chain_update(self.parent_root)
            .chain_update(self.policy)
            .chain_update(self.day.to_be_bytes());
        for n in [
            self.annual_limit,
            self.cumulative_limit,
            self.prior_in_year,
            self.daily_limit,
            self.actual,
        ] {
            hash.update(n.to_be_bytes());
        }
        let mut unique = BTreeMap::new();
        let mut markers = BTreeSet::from([self.settlement_key()]);
        if exists(&self.parent_root, &self.settlement_key())? {
            return Err(Replay.into());
        }
        let mut weights = BTreeMap::<Hash, u128>::new();
        let mut total = 0u128;
        for row in work {
            let evidence = self.evidence_key(&row.evidence);
            let key = work_key(self.chain, &self.genesis, &row.slice)?;
            if row.weight == 0
                || row.evidence == [0; 32]
                || row.beneficiary == [0; 32]
                || unique.insert(key, row).is_some()
                || !markers.insert(key)
                || !markers.insert(evidence)
                || exists(&self.parent_root, &evidence)?
                || exists(&self.parent_root, &key)?
            {
                return Err(Replay.into());
            }
            total = total.checked_add(row.weight).ok_or(Overflow)?;
            let amount = weights.entry(row.beneficiary).or_default();
            *amount = amount.checked_add(row.weight).ok_or(Overflow)?;
        }
        if total == 0 && self.actual != 0 {
            return Err(Allocation.into());
        }
        hash.update((work.len() as u64).to_be_bytes());
        for (key, row) in unique {
            hash.update(key);
            hash.update(row.evidence);
            hash.update(row.beneficiary);
            hash.update(row.weight.to_be_bytes());
        }
        // Largest-remainder scenario only. Reject unresolved ties; never
        // silently assign dust by key order. Merge beneficiaries first.
        let mut remaining = self.actual;
        let mut shares = Vec::new();
        for (tag, w) in weights {
            let numerator = self.actual.checked_mul(w).ok_or(Overflow)?;
            let floor = numerator / total;
            remaining = remaining.checked_sub(floor).ok_or(Overflow)?;
            shares.push((numerator % total, tag, floor));
        }
        shares.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
        let extra = usize::try_from(remaining).map_err(|_| Overflow)?;
        if extra > 0 && (extra >= shares.len() || shares[extra - 1].0 == shares[extra].0) {
            return Err(UnresolvedTie.into());
        }
        let mut expected = BTreeMap::new();
        for (index, (_, tag, floor)) in shares.into_iter().enumerate() {
            let n = floor
                .checked_add(u128::from(index < extra))
                .ok_or(Overflow)?;
            if n > 0 {
                expected.insert(tag, n);
            }
        }
        let mut notes = BTreeSet::new();
        let mut envelopes = BTreeSet::new();
        hash.update((outputs.len() as u64).to_be_bytes());
        for row in outputs {
            if expected.remove(&row.beneficiary) != Some(row.atoms) {
                return Err(Allocation.into());
            }
            let out = row.output;
            let key = private_note_state_key_v1(self.chain, &self.genesis, &out.note_commitment)
                .map_err(|_| Replay)?;
            if !notes.insert(out.note_commitment)
                || !envelopes.insert(out.recovery_ciphertext_digest)
                || out.recovery_ciphertext_digest == [0; 32]
                || exists(&self.parent_root, &key)?
            {
                return Err(Replay.into());
            }
            hash.update(row.beneficiary);
            hash.update(row.atoms.to_be_bytes());
            hash.update(out.note_commitment);
            hash.update(out.recovery_ciphertext_digest);
        }
        if !expected.is_empty() {
            return Err(Allocation.into());
        }
        Ok(Review {
            replay_keys: markers.into_iter().collect(),
            statement: hash.finalize().into(),
            cumulative_atoms: cumulative,
            remaining_atoms: self.annual_limit - cumulative,
        })
    }
}

/// Cumulative finalized counters, never balances. No service fees or treasury
/// transfers in issued atoms. Enrollment includes both beneficiary and treasury.
#[derive(Clone, Copy)]
pub struct ClosedSupply {
    pub chain: u64,
    pub genesis: Hash,
    pub month: u64,
    pub height: u64,
    pub root: Hash,
    pub issued: u128,
    pub nonfounder_count: u64,
    pub enrollment: u128,
    pub contribution: u128,
}
impl ClosedSupply {
    fn check(&self) -> Result<(), ReviewError> {
        // Replay the native reward schedule only until the sponsor-only tail.
        let mut gross = 0u128;
        for prior in 0..self.nonfounder_count {
            match super::enrollment_amounts(prior, super::EnrollmentFeeSource::Reward) {
                Ok(a) => {
                    gross = gross
                        .checked_add(a.total_issuance_atoms)
                        .ok_or(ReviewError::Overflow)?
                }
                Err(EconomicError::InvalidFeeSource) => {
                    let tail =
                        super::enrollment_amounts(prior, super::EnrollmentFeeSource::Sponsor)?;
                    if tail.total_issuance_atoms != 0 {
                        return Err(ReviewError::Period);
                    }
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if gross != self.enrollment {
            return Err(ReviewError::Period);
        }
        if self.chain == 0
            || self.genesis == [0; 32]
            || self.root == [0; 32]
            || INITIAL_SUPPLY_ATOMS
                .checked_add(self.enrollment)
                .and_then(|v| v.checked_add(self.contribution))
                != Some(self.issued)
        {
            return Err(ReviewError::Period);
        }
        Ok(())
    }
    pub fn next_price(
        &self,
        previous: &Self,
        current: MonthlyReferencePrice,
        certified_cost_micros: u128,
    ) -> Result<MonthlyReferencePrice, ReviewError> {
        self.check()?;
        previous.check()?;
        if self.chain != previous.chain
            || self.genesis != previous.genesis
            || self.height <= previous.height
            || self.root == previous.root
            || self.nonfounder_count < previous.nonfounder_count
            || previous.month.checked_add(1) != Some(self.month)
            || current.effective_month() != self.month
            || self.enrollment < previous.enrollment
        {
            return Err(ReviewError::Period);
        }
        let q = self
            .contribution
            .checked_sub(previous.contribution)
            .ok_or(ReviewError::Period)?;
        Ok(current.schedule_from_closed_cost_period(self.month, certified_cost_micros, q)?)
    }
}

#[cfg(test)]
mod tests {
    use super::super::NOV_ATOMS_PER_NOV;
    use super::*;
    fn work(i: u8, b: u8, w: u128) -> Work {
        Work {
            slice: [i; 32],
            beneficiary: [b; 32],
            weight: w,
            evidence: [i + 10; 32],
        }
    }
    fn out(i: u8, atoms: u128) -> Allocation {
        Allocation {
            beneficiary: [i; 32],
            atoms,
            output: PrivateNovOutputV1 {
                note_commitment: [i; 32],
                recovery_ciphertext_digest: [i + 20; 32],
            },
        }
    }
    fn day() -> Day {
        Day {
            chain: 1,
            genesis: [1; 32],
            parent_root: [2; 32],
            policy: [3; 32],
            day: 10,
            annual_limit: 500,
            cumulative_limit: 100,
            prior_in_year: 90,
            daily_limit: 10,
            actual: 10,
        }
    }
    fn absent(_: &Hash, _: &[u8]) -> Result<bool, ReviewError> {
        Ok(false)
    }
    #[test]
    fn aggregate_before_rounding_and_bind_output() {
        let mut w = [work(1, 1, 1), work(2, 2, 2), work(3, 3, 1), work(4, 3, 2)];
        let mut o = [out(1, 2), out(2, 3), out(3, 5)];
        let d = day();
        let a = d.review(&w, &o, absent).unwrap();
        assert_eq!((a.cumulative_atoms, a.remaining_atoms), (100, 400));
        w.reverse();
        assert_eq!(d.review(&w, &o, absent).unwrap().statement, a.statement);
        o[0].output.recovery_ciphertext_digest = [77; 32];
        assert_ne!(d.review(&w, &o, absent).unwrap().statement, a.statement);
        o[0].atoms += 1;
        assert!(d.review(&w, &o, absent).is_err());
        o[0].atoms -= 1;
        o[0].output = o[1].output;
        assert!(d.review(&w, &o, absent).is_err());
    }
    #[test]
    fn work_replay_is_independent_of_payment_spends() {
        let mut d = day();
        let used = work_key(d.chain, &d.genesis, &[1; 32]).unwrap();
        d.day += 1;
        d.policy = [99; 32];
        let w = [work(1, 5, 1)];
        let o = [out(5, 10)];
        assert!(matches!(
            d.review(&w, &o, |_, k| Ok::<_, ReviewError>(k == used)),
            Err(ReviewError::Replay)
        ));
        assert!(matches!(
            d.review(&[work(1, 5, 1), work(1, 6, 1)], &[], absent),
            Err(ReviewError::Replay)
        ));
        let k =
            private_note_state_key_v1(d.chain, &d.genesis, &o[0].output.note_commitment).unwrap();
        assert!(matches!(
            d.review(&w, &o, |_, key| Ok::<_, ReviewError>(key == k)),
            Err(ReviewError::Replay)
        ));
        assert!(d
            .review(&w, &o, |_, _| Err::<bool, _>(ReviewError::Period))
            .is_err());
    }
    #[test]
    fn replay_across_days_and_second_settlement_fail_closed() {
        let mut d = day();
        let w = [work(1, 5, 1)];
        let o = [out(5, 10)];
        let keys = d.review(&w, &o, absent).unwrap().replay_keys;
        assert_eq!(keys.len(), 3);
        let prior =
            |_: &Hash, k: &[u8]| Ok::<_, ReviewError>(keys.iter().any(|key| key.as_slice() == k));
        d.policy = [88; 32];
        d.parent_root = [89; 32];
        assert!(matches!(
            d.review(&[work(2, 5, 1)], &o, prior),
            Err(ReviewError::Replay)
        ));
        d.day += 1;
        let mut altered = work(2, 5, 1);
        altered.evidence = w[0].evidence;
        assert!(matches!(
            d.review(&[altered], &o, prior),
            Err(ReviewError::Replay)
        ));
        assert!(d.review(&[work(2, 5, 1)], &o, prior).is_ok());
    }
    #[test]
    fn no_unapproved_ties_no_overspend() {
        let mut d = day();
        assert!(d.review(&[], &[], absent).is_err());
        d.actual = 0;
        assert_eq!(d.review(&[], &[], absent).unwrap().cumulative_atoms, 90);
        d.actual = 1;
        assert!(matches!(
            d.review(&[work(1, 1, 1), work(2, 2, 1)], &[out(1, 1)], absent),
            Err(ReviewError::UnresolvedTie)
        ));
        d.actual = 10;
        d.cumulative_limit = 99;
        assert!(d.review(&[work(1, 1, 1)], &[out(1, 10)], absent).is_err());
        d.cumulative_limit = 100;
        d.annual_limit = 99;
        assert!(d.review(&[work(1, 1, 1)], &[out(1, 10)], absent).is_err());
        d.prior_in_year = u128::MAX;
        assert!(matches!(
            d.review(&[], &[], absent),
            Err(ReviewError::Overflow)
        ));
    }
    #[test]
    fn price_excludes_genesis_and_enrollment() {
        let p = ClosedSupply {
            chain: 1,
            genesis: [1; 32],
            month: 4,
            height: 10,
            root: [1; 32],
            issued: INITIAL_SUPPLY_ATOMS,
            nonfounder_count: 0,
            enrollment: 0,
            contribution: 0,
        };
        let mut c = ClosedSupply {
            height: 11,
            month: 5,
            root: [2; 32],
            issued: p.issued + 177800 * NOV_ATOMS_PER_NOV,
            nonfounder_count: 10000,
            enrollment: 77800 * NOV_ATOMS_PER_NOV,
            contribution: 100000 * NOV_ATOMS_PER_NOV,
            ..p
        };
        let price = MonthlyReferencePrice::genesis(5);
        let mut bad = c;
        bad.issued += NOV_ATOMS_PER_NOV;
        bad.enrollment += NOV_ATOMS_PER_NOV;
        assert_eq!(bad.check(), Err(ReviewError::Period));
        assert_eq!(
            ClosedSupply {
                nonfounder_count: 9999,
                ..c
            }
            .check(),
            Err(ReviewError::Period)
        );
        assert_eq!(
            ClosedSupply {
                nonfounder_count: 10001,
                ..c
            }
            .check(),
            Ok(())
        );
        let next = c.next_price(&p, price, 1_500_000_000_000).unwrap();
        assert_eq!(
            (
                next.effective_month(),
                next.novochat_monthly_atoms().unwrap()
            ),
            (6, 666666667)
        );
        assert!(c.next_price(&p, next, 1).is_err());
        assert!(c.next_price(&p, price, 0).is_err());
        c.chain = 2;
        assert!(c.next_price(&p, price, 1).is_err());
        c.chain = 1;
        c.issued -= 1;
        assert!(c.next_price(&p, price, 1).is_err());
        c.issued = p.issued + c.enrollment;
        c.contribution = 0;
        assert!(matches!(
            c.next_price(&p, price, 1),
            Err(ReviewError::Price(EconomicError::MissingPriceInput))
        ));
    }
}

pub mod content;
