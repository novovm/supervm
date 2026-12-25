//! Build the original bounded RPC indexes during the existing cold archive
//! verification. Only the resident owner can move them into a live lifecycle,
//! after the full genesis-to-head check and signer reconciliation.
use super::*;
use crate::native_pipeline::persistence::StoredCandidate;

#[derive(Default)]
pub(in crate::native_pipeline) struct StartupProjection {
    checked: Option<ParentPoint>,
    invalid: bool,
    stop_before: Option<u64>,
    pub(super) indexed: Option<ParentPoint>,
    pub(super) receipts: BTreeMap<Hash, ApplicationCommandStatusV1>,
    pub(super) recent: VecDeque<Hash>,
    pub(super) registrations: registration::RegistrationQueue,
}

impl StartupProjection {
    pub(in crate::native_pipeline) fn new(
        grant: Option<&super::super::config::QualificationBodyRead>,
    ) -> Self {
        // Preserve the original post-open qualification order hints. Never
        // write even a local hint for a partially verified chain.
        Self {
            stop_before: grant.map(|grant| grant.first_height),
            ..Self::default()
        }
    }

    #[cfg(feature = "iroh-transport")]
    pub(in crate::native_pipeline::service) fn watch_device(&mut self, public: &[u8]) {
        self.registrations.watch_device(public);
    }

    pub(in crate::native_pipeline) fn observe(
        &mut self,
        parent: ParentPoint,
        point: ParentPoint,
        stored: &StoredCandidate,
    ) {
        if !self.advance(
            parent,
            point,
            stored.is_registration() || stored.is_application_grant(),
        ) {
            return;
        }
        if self.index(stored, point).is_err() {
            // A partial block is never consumed. The original ArchiveRead will
            // report a projection error without affecting journal recovery.
            self.invalid = true;
        }
    }

    fn advance(&mut self, parent: ParentPoint, point: ParentPoint, supported: bool) -> bool {
        if self.invalid
            || self
                .checked
                .map_or(parent.height != 0, |checked| checked != parent)
            || parent.height.checked_add(1) != Some(point.height)
        {
            self.invalid = true;
            return false;
        }
        // Once a block needs the original reader (assets/nonces, order hints,
        // other formats), leave it and the entire suffix to that same reader.
        let extend = supported
            && self.indexed == self.checked
            && self.stop_before.is_none_or(|height| point.height < height);
        self.checked = Some(point);
        extend
    }

    fn index(&mut self, stored: &StoredCandidate, point: ParentPoint) -> Result<()> {
        if stored.is_registration() {
            self.registrations.publish(stored, point)?;
        } else {
            for index in 0..stored.receipt_bytes().len() {
                let receipt = stored.application_receipt(index)?;
                application::remember_status(
                    &mut self.receipts,
                    &mut self.recent,
                    receipt.command_id,
                    application::finalized_status(receipt, point),
                );
                // The prefix ends before the first asset block.
                application::trim_recent(&mut self.receipts, &mut self.recent, |_| {});
            }
        }
        self.indexed = Some(point);
        Ok(())
    }

    pub(super) fn finish(self, head: Option<ParentPoint>) -> Option<Self> {
        (!self.invalid && self.indexed.is_some() && self.checked == head).then_some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Cursor checks only. The resident integration test compares real signed
    // grant receipts over the original transport before and after reopen.
    fn point(height: u64) -> ParentPoint {
        ParentPoint {
            height,
            block_hash: [1; 32],
            state_root: [2; 32],
            receipt_batch_commitment: [3; 32],
            state_version: height,
            decision_hash: [4; 32],
        }
    }

    fn first() -> StartupProjection {
        let mut state = StartupProjection::default();
        assert!(state.advance(point(0), point(1), true));
        state.indexed = Some(point(1));
        state
    }

    #[test]
    fn cold_nuap_projection_requires_contiguous_parents_and_exact_head() {
        let mut different = point(1);
        different.state_root[0] ^= 1;
        assert!(first().finish(Some(point(1))).is_some());
        assert!(first().finish(Some(different)).is_none());
        assert!(first().finish(None).is_none());
        let mut state = StartupProjection::default();
        assert!(!state.advance(point(1), point(2), true));
        assert!(state.finish(Some(point(2))).is_none());
        for (parent, next) in [
            (different, point(2)),
            (point(1), point(3)),
            (point(0), point(1)),
        ] {
            let mut state = first();
            assert!(!state.advance(parent, next, true));
            assert!(state.finish(Some(point(1))).is_none());
        }
    }

    #[test]
    fn cold_nuap_projection_stops_before_qualification_or_non_application() {
        for qualification in [false, true] {
            let mut state = first();
            if qualification {
                state.stop_before = Some(2);
            }
            assert!(!state.advance(point(1), point(2), qualification));
            assert!(!state.advance(point(2), point(3), true));
            assert_eq!(
                state.finish(Some(point(3))).unwrap().indexed,
                Some(point(1))
            );
        }
        let mut state = first();
        assert!(!state.advance(point(1), point(2), false));
        assert!(state.finish(Some(point(1))).is_none());
    }
}
