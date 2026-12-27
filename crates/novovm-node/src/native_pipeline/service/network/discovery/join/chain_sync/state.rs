use super::*;
use crate::native_pipeline::state::tree::{
    empty_root, state_node_children, visit_state_leaves, NodeHash, StateNodeReader,
};
use novovm_protocol::native_query::{
    QueryError, StateNodePayload, StateNodeSelector, MAX_STATE_NODE_BYTES, STATE_BRANCH_BYTES,
};

const MAX_NEW_NODES_PER_ATTEMPT: usize = 4096;

pub(super) struct StateCache {
    root: PathBuf,
    downloaded: usize,
    pub(super) last_paths_peer: Option<String>,
    pub(super) path_batches: usize,
    pub(super) path_busy: usize,
    pub(super) single_reads: usize,
}

#[derive(Clone, Copy)]
pub(super) struct StateProgress {
    pub nodes: usize,
    pub leaves: usize,
    pub downloaded: usize,
}

impl StateCache {
    pub(super) fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            downloaded: 0,
            last_paths_peer: None,
            path_batches: 0,
            path_busy: 0,
            single_reads: 0,
        })
    }

    fn path(&self, hash: &NodeHash) -> PathBuf {
        use super::super::super::super::super::rpc::hex;
        self.root.join(format!("{}.node", hex(hash)))
    }

    /// Publish immutable nodes from the execution owner after its certified
    /// candidate check. Reusing a local node still checks its content address.
    pub(super) fn store_executed_node(&self, hash: &NodeHash, bytes: &[u8]) -> Result<()> {
        if let Some(current) = self.read_node(hash)? {
            ensure!(
                current == bytes,
                "replayed node differs from the installed cache"
            );
            return Ok(());
        }
        state_node_children(hash, bytes)?;
        store_checkpoint(&self.path(hash), bytes)
    }

    /// One authenticated request per key set. Validate the whole prefix
    /// against the certified root before publishing any immutable node.
    pub(super) async fn prefetch_paths(
        &mut self,
        session: &mut QuerySession<'_>,
        tip: ParentPoint,
        keys: Vec<(NodeHash, bool)>,
    ) -> Result<()> {
        use crate::native_pipeline::state::tree::PathFrontier;
        let mut wanted = std::collections::BTreeMap::new();
        for (key, sibling) in keys {
            *wanted.entry(key).or_insert(false) |= sibling;
        }
        let keys: Vec<_> = wanted.into_iter().collect();
        let mut frontier = PathFrontier::new(tip.state_root, &keys);
        let query = Query::StatePaths {
            height: tip.height,
            root: tip.state_root,
            keys: keys.try_into().map_err(anyhow::Error::msg)?,
        };
        let deadline = query_deadline();
        // Old endpoints silently drop the new tag. Bound only the first
        // capability probe by the carrier answer budget, never the full read.
        let mut until = deadline.min(Instant::now() + Duration::from_secs(2));
        let nodes = loop {
            match session.query_until(query.clone(), until).await? {
                Answer::StatePaths(nodes) => break nodes,
                Answer::Error(QueryError::Busy) => {
                    until = deadline;
                    self.path_busy += 1;
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Answer::Error(QueryError::Unavailable) => return Ok(()),
                _ => anyhow::bail!("unexpected state path answer"),
            }
        };
        let checked = nodes
            .iter()
            .map(|node| frontier.accept(&node.0))
            .collect::<Result<Vec<_>>>()?;
        self.path_batches += 1;
        for (hash, bytes) in checked.into_iter().zip(nodes.into_vec()) {
            if self.read_node(&hash)?.is_none() {
                self.store_executed_node(&hash, &bytes.0)?;
                self.downloaded += 1;
            }
        }
        Ok(())
    }

    pub(super) async fn lookup(
        &mut self,
        session: &mut QuerySession<'_>,
        tip: ParentPoint,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>> {
        self.lookup_witness(session, tip, key, false).await
    }

    pub(super) async fn lookup_witness(
        &mut self,
        session: &mut QuerySession<'_>,
        tip: ParentPoint,
        key: &[u8],
        may_delete: bool,
    ) -> Result<Option<Vec<u8>>> {
        use crate::native_pipeline::state::tree::{lookup_child, read_state_value};
        let mut hash = tip.state_root;
        let mut ancestry = Vec::new();
        while hash != empty_root() {
            ensure!(
                ancestry.len() <= 256 * STATE_BRANCH_BYTES,
                "registration path too deep"
            );
            let bytes = self.path_node(session, tip, hash, &ancestry).await?;
            let Some(child) = lookup_child(&hash, &bytes, key)? else {
                break;
            };
            // OwnedStateInput::capture needs the sibling on each traversed
            // edge of a deletable grant page, never its whole subtree.
            let children = if may_delete {
                state_node_children(&hash, &bytes)?
            } else {
                None
            };
            ancestry.extend(bytes);
            if let Some([left, right]) = children {
                let sibling = if child == left { right } else { left };
                self.path_node(session, tip, sibling, &ancestry).await?;
            }
            hash = child;
        }
        read_state_value(self, tip.state_root, key)
    }

    async fn path_node(
        &mut self,
        session: &mut QuerySession<'_>,
        tip: ParentPoint,
        hash: NodeHash,
        ancestry: &[u8],
    ) -> Result<Vec<u8>> {
        if let Some(bytes) = self.read_node(&hash)? {
            return Ok(bytes);
        }
        self.single_reads += 1;
        let StateNodePayload(bytes) = fetch_node(
            session,
            StateNodeSelector {
                height: tip.height,
                root: tip.state_root,
                hash,
                ancestry: ancestry.to_vec(),
            },
        )
        .await?;
        self.store_executed_node(&hash, &bytes)?;
        self.downloaded += 1;
        Ok(bytes)
    }

    pub(super) async fn sync(
        &mut self,
        session: &mut QuerySession<'_>,
        tip: ParentPoint,
    ) -> Result<StateProgress> {
        let at_start = self.downloaded;
        if tip.state_root != empty_root() {
            let mut pending = vec![(tip.state_root, 0)];
            let mut ancestry = Vec::new();
            while let Some((hash, depth)) = pending.pop() {
                ancestry.truncate(depth * STATE_BRANCH_BYTES);
                let existing = self.read_node(&hash)?;
                let missing = existing.is_none();
                let bytes = if let Some(bytes) = existing {
                    bytes
                } else {
                    ensure!(
                        self.downloaded - at_start < MAX_NEW_NODES_PER_ATTEMPT,
                        "state download step budget reached"
                    );
                    let selector = StateNodeSelector {
                        height: tip.height,
                        root: tip.state_root,
                        hash,
                        ancestry: ancestry.clone(),
                    };
                    let StateNodePayload(bytes) = fetch_node(session, selector).await?;
                    bytes
                };
                let children = state_node_children(&hash, &bytes).with_context(|| {
                    format!("verifying state node {}", self.path(&hash).display())
                })?;
                if missing {
                    store_checkpoint(&self.path(&hash), &bytes)?;
                    self.downloaded += 1;
                }
                if let Some([left, right]) = children {
                    ensure!(depth < 256, "state snapshot exceeds Patricia depth");
                    ancestry.extend(bytes);
                    pending.push((right, depth + 1));
                    pending.push((left, depth + 1));
                }
            }
        }

        let mut leaves = 0;
        let nodes = visit_state_leaves(self, tip.state_root, usize::MAX, &mut |_, _| {
            leaves += 1;
            Ok(())
        })?;
        Ok(StateProgress {
            nodes,
            leaves,
            downloaded: self.downloaded,
        })
    }
}

impl StateNodeReader for StateCache {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        let file = match fs::File::open(self.path(hash)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take((MAX_STATE_NODE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }
}

pub(super) async fn verify_remote_root(
    session: &mut QuerySession<'_>,
    height: u64,
    root: NodeHash,
) -> Result<()> {
    ensure!(root != empty_root(), "empty state has no node to verify");
    let selector = StateNodeSelector {
        height,
        root,
        hash: root,
        ancestry: Vec::new(),
    };
    let StateNodePayload(bytes) = fetch_node(session, selector).await?;
    state_node_children(&root, &bytes)?;
    Ok(())
}

async fn fetch_node(
    session: &mut QuerySession<'_>,
    selector: StateNodeSelector,
) -> Result<StateNodePayload> {
    let deadline = query_deadline();
    loop {
        match session
            .query_until(Query::StateNode(selector.clone()), deadline)
            .await?
        {
            Answer::StateNode(payload) => return Ok(payload),
            Answer::Error(QueryError::Busy) => tokio::time::sleep(Duration::from_millis(10)).await,
            _ => anyhow::bail!("authenticated peer cannot serve the certified state snapshot"),
        }
    }
}
