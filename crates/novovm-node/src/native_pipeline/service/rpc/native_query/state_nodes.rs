use super::*;
use crate::native_pipeline::{
    persistence::io::{IoTicket, NodeReadReply},
    state::tree::{validate_state_node_bytes, verify_state_node_ancestry},
};
use novovm_protocol::native_query::{StateNodePayload, StateNodeSelector};

/// A bounded read of immutable nodes through the original state I/O owner.
#[derive(Default)]
pub(in super::super) struct StateNodeQueries {
    batches: Vec<PathRead>,
    snapshot: Option<(u64, Hash, Instant)>,
    reading: Option<(Hash, IoTicket<NodeReadReply>)>,
    completed: Option<(Hash, Option<StateNodePayload>, Instant)>,
}

impl StateNodeQueries {
    pub(super) fn poll(&mut self, node: &ResidentNode, now: Instant) {
        self.batches.retain_mut(|batch| {
            now < batch.until && (batch.ready.is_some() || batch.advance(node, now).is_ok())
        });
        if self.completed.as_ref().is_some_and(|entry| entry.2 <= now) {
            self.completed = None;
        }
        let Some((hash, ticket)) = &mut self.reading else {
            return;
        };
        let payload = match ticket.try_take() {
            Ok(None) => return,
            Ok(Some(mut nodes)) if nodes.len() == 1 => nodes.pop().flatten().and_then(|bytes| {
                validate_state_node_bytes(hash, &bytes).ok()?;
                Some(StateNodePayload(bytes))
            }),
            Ok(Some(_)) | Err(_) => None,
        };
        self.completed = Some((*hash, payload, now + Duration::from_secs(3)));
        self.reading = None;
    }

    pub(super) fn answer(
        &mut self,
        node: &ResidentNode,
        request: &StateNodeSelector,
        now: Instant,
    ) -> Answer {
        let unavailable = Answer::Error(QueryError::Unavailable);
        if !node.public_state_sync {
            return unavailable;
        }
        let parent = node.controller.parent();
        let current = (parent.height, parent.state_root) == (request.height, request.root);
        let pinned = self.snapshot.is_some_and(|(height, root, until)| {
            (height, root) == (request.height, request.root) && now < until
        });
        if !(current || pinned)
            || verify_state_node_ancestry(request.root, request.hash, &request.ancestry).is_err()
        {
            return unavailable;
        }
        if current && !pinned {
            self.snapshot = Some((request.height, request.root, now + Duration::from_secs(30)));
        }
        if let Some((_, payload, _)) = self
            .completed
            .as_ref()
            .filter(|entry| entry.0 == request.hash)
        {
            return payload.clone().map_or(unavailable, Answer::StateNode);
        }
        if self.reading.is_none() {
            match node.pipeline.try_read_state_nodes(vec![request.hash]) {
                Ok(Some(ticket)) => self.reading = Some((request.hash, ticket)),
                Ok(None) => (),
                Err(_) => return unavailable,
            }
        }
        Answer::Error(QueryError::Busy)
    }
}

use crate::native_pipeline::state::tree::PathFrontier;
use novovm_protocol::native_query::{ARCHIVE_CHUNK_BYTES, MAX_RECEIPTS};
struct PathRead {
    query: Query,
    frontier: PathFrontier,
    reading: Option<(usize, IoTicket<NodeReadReply>)>,
    nodes: Vec<StateNodePayload>,
    bytes: usize,
    ready: Option<Answer>,
    until: Instant,
}
impl PathRead {
    fn advance(&mut self, node: &ResidentNode, now: Instant) -> anyhow::Result<()> {
        if let Some((count, ticket)) = &mut self.reading {
            let Some(rows) = ticket.try_take()? else {
                return Ok(());
            };
            anyhow::ensure!(rows.len() == *count, "short state read");
            self.reading = None;
            for row in rows {
                let bytes = row.ok_or_else(|| anyhow::anyhow!("missing path node"))?;
                if self.bytes + bytes.len() > ARCHIVE_CHUNK_BYTES {
                    return self.finish(now);
                }
                self.frontier.accept(&bytes)?;
                self.bytes += bytes.len();
                self.nodes.push(StateNodePayload(bytes));
            }
        }
        let limit = (MAX_RECEIPTS - self.nodes.len())
            .min(crate::native_pipeline::persistence::io::STATE_READ_BOUND);
        let hashes: Vec<_> = self.frontier.hashes().take(limit).collect();
        let count = hashes.len();
        if count == 0 {
            return self.finish(now);
        }
        self.reading = node
            .pipeline
            .try_read_state_nodes(hashes)?
            .map(|ticket| (count, ticket));
        Ok(())
    }
    fn finish(&mut self, now: Instant) -> anyhow::Result<()> {
        let nodes = std::mem::take(&mut self.nodes)
            .try_into()
            .map_err(anyhow::Error::msg)?;
        self.ready = Some(Answer::StatePaths(nodes));
        self.until = now + Duration::from_secs(3);
        Ok(())
    }
}
impl StateNodeQueries {
    pub(super) fn paths(&mut self, node: &ResidentNode, query: &Query, now: Instant) -> Answer {
        let Query::StatePaths { height, root, keys } = query else {
            return Answer::Error(QueryError::Unavailable);
        };
        let parent = node.controller.parent();
        let current = (parent.height, parent.state_root) == (*height, *root);
        let pinned = self
            .snapshot
            .is_some_and(|(h, r, t)| (h, r) == (*height, *root) && now < t);
        if !node.public_state_sync || !(current || pinned) {
            return Answer::Error(QueryError::Unavailable);
        }
        if current && !pinned {
            self.snapshot = Some((*height, *root, now + Duration::from_secs(30)));
        }
        self.request_paths(
            query,
            *root,
            keys.as_slice(),
            crate::native_pipeline::consensus::native::QUERY_SLOTS,
            now,
        )
    }
    fn request_paths(
        &mut self,
        query: &Query,
        root: Hash,
        keys: &[(Hash, bool)],
        capacity: usize,
        now: Instant,
    ) -> Answer {
        // One immutable result can satisfy distinct authenticated requests.
        // Each response is independently bound to its requesting session.
        self.batches.retain(|b| now < b.until);
        if let Some(batch) = self.batches.iter().find(|b| b.query == *query) {
            return batch
                .ready
                .clone()
                .unwrap_or(Answer::Error(QueryError::Busy));
        }
        if self.batches.len() >= capacity {
            return Answer::Error(QueryError::Busy);
        }
        self.batches.push(PathRead {
            query: query.clone(),
            frontier: PathFrontier::new(root, keys),
            reading: None,
            nodes: Vec::new(),
            bytes: 0,
            ready: None,
            until: now + Duration::from_secs(3),
        });
        Answer::Error(QueryError::Busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn state_paths_two_readers_do_not_consume_each_others_result() {
        let now = Instant::now();
        let mut owner = StateNodeQueries::default();
        let request = |n| Query::StatePaths {
            height: 12,
            root: [1; 32],
            keys: vec![([n; 32], false)].try_into().unwrap(),
        };
        let read = |owner: &mut StateNodeQueries, n, now| {
            owner.request_paths(&request(n), [1; 32], &[([n; 32], false)], 2, now)
        };
        for n in [1, 2, 3] {
            assert_eq!(read(&mut owner, n, now), Answer::Error(QueryError::Busy));
        }
        assert_eq!(owner.batches.len(), 2);
        for (i, entry) in owner.batches.iter_mut().enumerate() {
            entry.ready = Some(Answer::StatePaths(
                vec![StateNodePayload(vec![i as u8; 99])]
                    .try_into()
                    .unwrap(),
            ));
        }
        for n in [2, 1, 2, 1] {
            let Answer::StatePaths(nodes) = read(&mut owner, n, now) else {
                panic!("reply displaced")
            };
            assert_eq!(nodes.as_slice()[0].0, vec![n - 1; 99]);
        }
        assert_eq!(
            read(&mut owner, 3, now + Duration::from_secs(3)),
            Answer::Error(QueryError::Busy)
        );
        assert_eq!(owner.batches.len(), 1);
    }
}
