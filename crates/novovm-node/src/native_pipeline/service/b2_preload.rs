//! Speculative work consists only of public parameters for the committed
//! parent. No untrusted statement or transaction can request a different tier.
use super::ResidentNode;
use crate::native_pipeline::{
    persistence::io::{CapacityLane, IoTicket},
    state::tree::NodeHash,
};
use std::sync::mpsc;

#[derive(Default)]
pub(super) struct Preload {
    lane: CapacityLane,
    reading: Option<(NodeHash, IoTicket<u16>)>,
    last_parent: Option<NodeHash>,
    inactive_height: Option<u64>,
    scheduled: Option<u16>,
    scheduling: Option<(NodeHash, u16, mpsc::Receiver<anyhow::Result<()>>)>,
}

impl Preload {
    // Success means only that a hint may be sent. It is never consulted
    // by execution, which independently binds and verifies the actual tier.
    fn selected(&mut self, requested: NodeHash, current: NodeHash, depth: u16) -> bool {
        if current != requested {
            return false;
        }
        if self.scheduled == Some(depth) {
            self.last_parent = Some(current);
            return false;
        }
        true
    }

    fn waiting(&mut self) -> bool {
        let Some((parent, depth, reply)) = &self.scheduling else {
            return false;
        };
        match reply.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return true,
            // Either bounded queue was full. No work was acknowledged.
            Err(mpsc::TryRecvError::Disconnected) => {}
            Ok(Ok(())) => {
                self.last_parent = Some(*parent);
                self.scheduled = Some(*depth);
            }
            Ok(Err(error)) => {
                // Fall back to verification on demand for this root. Retry on
                // the next root even if the same public tier is requested.
                self.last_parent = Some(*parent);
                self.scheduled = None;
                eprintln!("B2 verifier scheduling unavailable: {error:#}");
            }
        }
        self.scheduling = None;
        false
    }
}

impl ResidentNode {
    pub(super) fn poll_b2_preload(&mut self) {
        let parent = self.controller.parent();
        let root = parent.state_root;
        if self.b2_preload.waiting() || self.b2_preload.last_parent == Some(root) {
            return;
        }
        let Some(schedule) = &self.pipeline.business_schedule else {
            return;
        };
        let position = self.controller.context();
        // The validated business schedule is immutable for this resident.
        if self.b2_preload.inactive_height == Some(position.height) {
            return;
        }
        let Some((runtime, pin)) =
            schedule.adaptive_verifier(position, parent, &self.business_context(position.height))
        else {
            self.b2_preload.inactive_height = Some(position.height);
            return;
        };
        let state = &mut self.b2_preload;
        // At most one speculative scan. The I/O owner coalesces with real
        // requests for this root. A busy queue is retried on normal polls.
        if let Some((requested, ticket)) = &mut state.reading {
            let requested = *requested;
            let result = match ticket.try_take() {
                Ok(None) => return,
                Ok(Some(depth)) => Ok(depth),
                Err(error) => Err(error),
            };
            state.reading = None;
            match result {
                Ok(depth) if state.selected(requested, root, depth) => {
                    let receipt = self.pipeline.schedule_b2(runtime, pin, depth);
                    state.scheduling = Some((root, depth, receipt));
                }
                Err(error) => {
                    state.last_parent = Some(requested);
                    eprintln!("B2 preload parent unavailable: {error:#}");
                }
                _ => {}
            }
        } else {
            match self.pipeline.try_parent_capacity(&state.lane, root) {
                Ok(ticket) => state.reading = ticket.map(|ticket| (root, ticket)),
                Err(error) => {
                    state.last_parent = Some(root);
                    eprintln!("B2 preload request unavailable: {error:#}");
                }
            }
        }
    }
}

#[test]
fn b2_preload_discards_stale_results_and_tracks_tier_changes() {
    let mut state = Preload::default();
    assert!(!state.selected([1; 32], [2; 32], 32));
    assert_eq!(state.last_parent, None);
    assert!(state.selected([2; 32], [2; 32], 16));
    let (reply, rx) = mpsc::channel();
    state.scheduling = Some(([2; 32], 16, rx));
    assert!(state.waiting());
    drop(reply);
    assert!(!state.waiting());
    assert!(state.selected([2; 32], [2; 32], 16));
    let (reply, rx) = mpsc::channel();
    state.scheduling = Some(([2; 32], 16, rx));
    reply.send(Ok(())).unwrap();
    assert!(!state.waiting());
    assert!(!state.selected([3; 32], [3; 32], 16));
    assert_eq!(state.last_parent, Some([3; 32]));
    assert!(!state.selected([3; 32], [4; 32], 32));
    assert!(state.selected([4; 32], [4; 32], 32));
    let (reply, rx) = mpsc::channel();
    state.scheduling = Some(([4; 32], 32, rx));
    reply.send(Err(anyhow::anyhow!("busy"))).unwrap();
    assert!(!state.waiting());
    assert!(state.selected([5; 32], [5; 32], 32));
    assert!(state.selected([5; 32], [5; 32], 16));
}
