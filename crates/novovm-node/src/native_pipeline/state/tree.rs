#![forbid(unsafe_code)]

//! Pure immutable content-addressed Patricia tree.
//!
//! Reviewed algorithm and pure tests migrated from
//! `legacy/supervm-20261002/crates/novovm-node/src/native_state_tree.rs`,
//! source baseline `ee80271`. Codec bytes, SHA-256 domains, deterministic update
//! ordering, and local resource bounds are preserved. No legacy crate is used.
//!
//! This module stages nodes only. It does not store them, schedule AOEM, own a
//! candidate, or establish finality. Parent roots must already be independently
//! trusted and structurally validated. Only accessed paths are checked; an
//! empty update does not validate its parent. No tree scanning or GC is implicit.

use anyhow::{bail, Context, Result};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

mod batch;
#[cfg(test)]
mod batch_conformance;
pub(crate) mod capacity;
mod initial;
mod read_batch;

#[cfg(test)]
// Retained for the historical controller workload comparison; native tree
// regressions exercise the counter directly in read_batch::tests.
#[allow(unused_imports)]
pub(crate) use read_batch::read_batch_stats_for_test;
pub use read_batch::{read_state_values, MAX_BATCH_READ_KEYS};

pub type NodeHash = [u8; 32];
pub type StateLeafVisitor<'a> = dyn FnMut(NodeHash, &[u8]) -> Result<()> + 'a;
pub const STATE_TREE_CODEC_V1: &str = "novovm-state-patricia-sha256/v1";
const MAX_KEY_BYTES: usize = 256;
const MAX_VALUE_BYTES: usize = 256;
const MAX_BATCH_CHANGES: usize = MAX_BATCH_READ_KEYS;
const MAX_STAGED_NODES: usize = 65_536;
const MAX_CACHED_NODES: usize = 4096;
// At most 256 branches, one leaf, and one collapse survivor per changed key.
// This limits one operation's reads, never the size of the persisted ledger.
const MAX_READER_READS: usize = MAX_BATCH_CHANGES * 258;

/// The provider must read immutable node bytes by their exact content hash.
pub trait StateNodeReader {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>>;
}

#[derive(Debug, Clone)]
pub enum StateChange {
    Put { key: Vec<u8>, value: Vec<u8> },
    Delete { key: Vec<u8> },
}

#[derive(Debug)]
pub struct StagedStateUpdate {
    parent_root: NodeHash,
    root: NodeHash,
    /// Reachable staged nodes; some content may already exist in the provider.
    /// These writes do not publish authority.
    nodes: BTreeMap<NodeHash, Vec<u8>>,
    loaded_nodes: usize,
    #[cfg(test)]
    staged_calls: usize,
    #[cfg(test)]
    max_batched_puts: usize,
}

impl StagedStateUpdate {
    pub fn parent_root(&self) -> NodeHash {
        self.parent_root
    }

    pub fn root(&self) -> NodeHash {
        self.root
    }

    pub fn nodes(&self) -> &BTreeMap<NodeHash, Vec<u8>> {
        &self.nodes
    }

    pub fn loaded_nodes(&self) -> usize {
        self.loaded_nodes
    }

    #[cfg(test)]
    pub(crate) fn staged_calls(&self) -> usize {
        self.staged_calls
    }

    #[cfg(test)]
    pub(crate) fn max_batched_puts(&self) -> usize {
        self.max_batched_puts
    }
}

#[derive(Clone)]
pub(crate) enum Node {
    Leaf {
        key: NodeHash,
        value: Vec<u8>,
    },
    Branch {
        bit: u16,
        prefix: NodeHash,
        left: NodeHash,
        right: NodeHash,
    },
}

// Immutable codec identity, not a cache of any account or candidate state.
// Traversal/branch validation calls this for every edge: recomputing the same
// SHA-256 there does no authentication work. The domain is pinned by a test.
const EMPTY_ROOT_V1: NodeHash = [
    0x6c, 0x01, 0xd2, 0x25, 0x3f, 0x58, 0x22, 0x38, 0x5d, 0x8d, 0xc8, 0x29, 0x8f, 0x1b, 0xf4, 0x78,
    0xe7, 0xfa, 0x62, 0x1d, 0xaa, 0x75, 0x2c, 0xfe, 0xda, 0x2e, 0x31, 0x8d, 0xa0, 0xef, 0xe7, 0x2c,
];

#[cfg(test)]
thread_local! {
    static EMPTY_ROOT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REACHABILITY_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_reachability_decodes_for_test() -> usize {
    REACHABILITY_DECODES.with(|count| count.replace(0))
}

pub fn empty_root() -> NodeHash {
    #[cfg(test)]
    EMPTY_ROOT_LOOKUPS.with(|count| count.set(count.get() + 1));
    EMPTY_ROOT_V1
}

fn digest_key(key: &[u8]) -> Result<NodeHash> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES {
        bail!("state key must contain 1..=256 bytes");
    }
    let mut hash = Sha256::new();
    hash.update(b"novovm-state-patricia-v1:key\0");
    hash.update((key.len() as u64).to_be_bytes());
    hash.update(key);
    Ok(hash.finalize().into())
}

/// The canonical tree-key digest, used to bind recoverable record keys to leaves.
pub fn state_key_hash(key: &[u8]) -> Result<NodeHash> {
    digest_key(key)
}

fn digest_node(bytes: &[u8]) -> NodeHash {
    let mut hash = Sha256::new();
    hash.update(b"novovm-state-patricia-v1:node\0");
    hash.update(bytes);
    hash.finalize().into()
}

/// Validate one content-addressed node's bytes and local canonical encoding.
/// This does not prove child availability, parent-path validity, or root trust.
pub fn validate_state_node_bytes(hash: &NodeHash, bytes: &[u8]) -> Result<()> {
    decode_state_node(hash, bytes).map(|_| ())
}

pub(crate) fn state_node_children(hash: &NodeHash, bytes: &[u8]) -> Result<Option<[NodeHash; 2]>> {
    Ok(match decode_state_node(hash, bytes)? {
        Node::Leaf { .. } => None,
        Node::Branch { left, right, .. } => Some([left, right]),
    })
}

/// Select only the authenticated child on a single key's lookup path.
pub(crate) fn lookup_child(hash: &NodeHash, bytes: &[u8], key: &[u8]) -> Result<Option<NodeHash>> {
    let key = digest_key(key)?;
    Ok(match decode_state_node(hash, bytes)? {
        Node::Branch {
            bit,
            prefix,
            left,
            right,
        } if common_prefix(&key, &prefix) >= bit => {
            Some(if bit_at(&key, bit) { right } else { left })
        }
        _ => None,
    })
}

/// Deterministic breadth-first order shared by the public reader and verifier.
/// Only descendants reached through validated branches may enter the next level.
pub(crate) struct PathFrontier {
    current: BTreeMap<NodeHash, Vec<(NodeHash, bool)>>,
    next: BTreeMap<NodeHash, Vec<(NodeHash, bool)>>,
}
impl PathFrontier {
    pub(crate) fn new(root: NodeHash, keys: &[(NodeHash, bool)]) -> Self {
        Self {
            current: BTreeMap::from([(root, keys.to_vec())]),
            next: BTreeMap::new(),
        }
    }
    pub(crate) fn hashes(&self) -> impl Iterator<Item = NodeHash> + '_ {
        self.current.keys().copied()
    }
    pub(crate) fn accept(&mut self, bytes: &[u8]) -> Result<NodeHash> {
        let (hash, paths) = self.current.pop_first().context("excess path node")?;
        if let Node::Branch {
            bit,
            prefix,
            left,
            right,
        } = decode_state_node(&hash, bytes)?
        {
            for (key, sibling) in paths {
                if common_prefix(&key, &prefix) < bit {
                    continue;
                }
                let (child, other) = if bit_at(&key, bit) {
                    (right, left)
                } else {
                    (left, right)
                };
                self.next.entry(child).or_default().push((key, sibling));
                if sibling {
                    self.next.entry(other).or_default();
                }
            }
        }
        if self.current.is_empty() {
            std::mem::swap(&mut self.current, &mut self.next);
        }
        Ok(hash)
    }
}

/// Authorize a raw node read by its canonical path from a published state root.
pub(crate) fn verify_state_node_ancestry(
    root: NodeHash,
    target: NodeHash,
    ancestry: &[u8],
) -> Result<()> {
    use novovm_protocol::native_query::STATE_BRANCH_BYTES;
    anyhow::ensure!(root != empty_root(), "cannot read an empty tree");
    let mut branches = ancestry.chunks_exact(STATE_BRANCH_BYTES);
    anyhow::ensure!(
        branches.remainder().is_empty() && branches.len() <= 256,
        "invalid state ancestry length"
    );
    let mut branches = branches.by_ref().peekable();
    let mut expected = root;
    let mut path = [0; 32];
    let mut min_bit = 0;
    while let Some(bytes) = branches.next() {
        let node = decode_state_node(&expected, bytes)?;
        node.validate_path(&path, min_bit)?;
        let Node::Branch {
            bit,
            prefix,
            left,
            right,
        } = node
        else {
            bail!("state ancestry contains a leaf");
        };
        expected = branches.peek().map_or(target, |next| digest_node(next));
        path = prefix;
        if expected == right {
            path[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
        } else {
            anyhow::ensure!(
                expected == left,
                "state ancestry does not reach requested node"
            );
        }
        min_bit = bit + 1;
    }
    anyhow::ensure!(
        expected == target,
        "state node is outside the published tree"
    );
    Ok(())
}

pub(super) fn decode_state_node(hash: &NodeHash, bytes: &[u8]) -> Result<Node> {
    if bytes.len() > 35 + MAX_VALUE_BYTES || digest_node(bytes) != *hash {
        bail!("state node content hash or byte bound mismatch");
    }
    Node::decode(bytes)
}

fn bit_at(key: &NodeHash, bit: u16) -> bool {
    key[usize::from(bit / 8)] & (0x80 >> (bit % 8)) != 0
}

fn prefix_of(key: &NodeHash, length: u16) -> NodeHash {
    let mut result = *key;
    if let Some((first, rest)) = result[usize::from(length.min(256) / 8)..].split_first_mut() {
        // Prefix bits are MSB-first. At a byte boundary the entire suffix is zero.
        *first &= !(u8::MAX >> (length % 8));
        rest.fill(0);
    }
    result
}

fn common_prefix(left: &NodeHash, right: &NodeHash) -> u16 {
    for (index, (a, b)) in left.iter().zip(right).enumerate() {
        let different = a ^ b;
        if different != 0 {
            return index as u16 * 8 + different.leading_zeros() as u16;
        }
    }
    256
}

impl Node {
    fn representative(&self) -> NodeHash {
        match self {
            Self::Leaf { key, .. } => *key,
            Self::Branch { prefix, .. } => *prefix,
        }
    }

    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Leaf { key, value } => {
                let mut bytes = vec![1];
                bytes.extend_from_slice(key);
                bytes.extend_from_slice(&(value.len() as u16).to_be_bytes());
                bytes.extend_from_slice(value);
                bytes
            }
            Self::Branch {
                bit,
                prefix,
                left,
                right,
            } => {
                let mut bytes = vec![2];
                bytes.extend_from_slice(&bit.to_be_bytes());
                bytes.extend_from_slice(prefix);
                bytes.extend_from_slice(left);
                bytes.extend_from_slice(right);
                bytes
            }
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        match bytes.first() {
            Some(1) if bytes.len() >= 35 => {
                let length = usize::from(u16::from_be_bytes(bytes[33..35].try_into()?));
                if length > MAX_VALUE_BYTES || bytes.len() != 35 + length {
                    bail!("invalid state leaf value length");
                }
                Ok(Self::Leaf {
                    key: bytes[1..33].try_into()?,
                    value: bytes[35..].to_vec(),
                })
            }
            Some(2) if bytes.len() == 99 => {
                let bit = u16::from_be_bytes(bytes[1..3].try_into()?);
                let prefix: NodeHash = bytes[3..35].try_into()?;
                let left: NodeHash = bytes[35..67].try_into()?;
                let right: NodeHash = bytes[67..99].try_into()?;
                if bit >= 256
                    || prefix_of(&prefix, bit) != prefix
                    || left == empty_root()
                    || right == empty_root()
                    || left == right
                {
                    bail!("non-canonical state branch");
                }
                Ok(Self::Branch {
                    bit,
                    prefix,
                    left,
                    right,
                })
            }
            _ => bail!("invalid state node encoding"),
        }
    }

    fn validate_path(&self, key: &NodeHash, minimum_bit: u16) -> Result<u16> {
        let common = common_prefix(&self.representative(), key);
        if common < minimum_bit || matches!(self, Self::Branch { bit, .. } if *bit < minimum_bit) {
            bail!("state node violates its authenticated parent path");
        }
        Ok(common)
    }
}

struct Planner<'a> {
    runtime: Option<&'a novovm_exec::AoemExecFacade>,
    reader: &'a dyn StateNodeReader,
    nodes: BTreeMap<NodeHash, Vec<u8>>,
    cache: BTreeMap<NodeHash, Node>,
    loaded_nodes: usize,
    #[cfg(test)]
    staged_calls: usize,
    #[cfg(test)]
    max_batched_puts: usize,
}

impl<'a> Planner<'a> {
    fn new(reader: &'a dyn StateNodeReader) -> Self {
        Self {
            reader,
            runtime: None,
            nodes: BTreeMap::new(),
            cache: BTreeMap::new(),
            loaded_nodes: 0,
            #[cfg(test)]
            staged_calls: 0,
            #[cfg(test)]
            max_batched_puts: 0,
        }
    }

    fn load(&mut self, hash: &NodeHash) -> Result<Node> {
        if let Some(bytes) = self.nodes.get(hash) {
            return decode_state_node(hash, bytes);
        }
        if let Some(node) = self.cache.get(hash) {
            return Ok(node.clone());
        }
        if self.loaded_nodes >= MAX_READER_READS {
            bail!("state update exceeds reader budget");
        }
        self.loaded_nodes += 1;
        let bytes = self
            .reader
            .read_node(hash)?
            .context("state node is missing")?;
        let node = decode_state_node(hash, &bytes)?;
        if self.cache.len() < MAX_CACHED_NODES {
            self.cache.insert(*hash, node.clone());
        }
        Ok(node)
    }

    fn key_digest(&self, key: &[u8]) -> Result<NodeHash> {
        if let Some(runtime) = self.runtime {
            if key.is_empty() || key.len() > MAX_KEY_BYTES {
                bail!("invalid state key length");
            }
            return runtime.sha256_v1(
                &[
                    b"novovm-state-patricia-v1:key\0".as_slice(),
                    &(key.len() as u64).to_be_bytes(),
                    key,
                ]
                .concat(),
            );
        }
        digest_key(key)
    }
    fn node_digest(&self, bytes: &[u8]) -> Result<NodeHash> {
        if let Some(runtime) = self.runtime {
            return runtime
                .sha256_v1(&[b"novovm-state-patricia-v1:node\0".as_slice(), bytes].concat());
        }
        Ok(digest_node(bytes))
    }
    fn stage(&mut self, node: Node) -> Result<NodeHash> {
        #[cfg(test)]
        {
            self.staged_calls += 1;
        }
        let bytes = node.encode();
        let hash = self.node_digest(&bytes)?;
        if self.nodes.len() >= MAX_STAGED_NODES && !self.nodes.contains_key(&hash) {
            bail!("state update exceeds staged-node budget");
        }
        self.nodes.insert(hash, bytes);
        Ok(hash)
    }

    fn change(
        &mut self,
        current: NodeHash,
        key: NodeHash,
        value: Option<&[u8]>,
        minimum_bit: u16,
    ) -> Result<NodeHash> {
        if current == empty_root() {
            return match value {
                Some(value) => self.stage(Node::Leaf {
                    key,
                    value: value.to_vec(),
                }),
                None => Ok(current),
            };
        }
        let node = self.load(&current)?;
        let common = node.validate_path(&key, minimum_bit)?;
        let node_bit = match &node {
            Node::Leaf { .. } => 256,
            Node::Branch { bit, .. } => *bit,
        };
        if common < node_bit {
            let Some(value) = value else {
                return Ok(current);
            };
            let new_leaf = self.stage(Node::Leaf {
                key,
                value: value.to_vec(),
            })?;
            let (left, right) = if bit_at(&key, common) {
                (current, new_leaf)
            } else {
                (new_leaf, current)
            };
            return self.stage(Node::Branch {
                bit: common,
                prefix: prefix_of(&key, common),
                left,
                right,
            });
        }
        match node {
            Node::Leaf {
                key: previous,
                value: old_value,
            } => {
                if previous != key {
                    bail!("state leaf comparison invariant");
                }
                match value {
                    Some(value) if value == old_value => Ok(current),
                    Some(value) => self.stage(Node::Leaf {
                        key,
                        value: value.to_vec(),
                    }),
                    None => Ok(empty_root()),
                }
            }
            Node::Branch {
                bit,
                prefix,
                mut left,
                mut right,
            } => {
                if bit_at(&key, bit) {
                    let next = self.change(right, key, value, bit + 1)?;
                    if next == right {
                        return Ok(current);
                    }
                    right = next;
                } else {
                    let next = self.change(left, key, value, bit + 1)?;
                    if next == left {
                        return Ok(current);
                    }
                    left = next;
                }
                if left == empty_root() || right == empty_root() {
                    let survives_right = left == empty_root();
                    let survivor = if survives_right { right } else { left };
                    let mut child_path = prefix;
                    if survives_right {
                        child_path[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
                    }
                    self.load(&survivor)?.validate_path(&child_path, bit + 1)?;
                    return Ok(survivor);
                }
                self.stage(Node::Branch {
                    bit,
                    prefix,
                    left,
                    right,
                })
            }
        }
    }

    fn retain_reachable(&mut self, root: NodeHash) -> Result<()> {
        let mut stack = vec![root];
        let mut reachable = BTreeSet::new();
        while let Some(hash) = stack.pop() {
            let Some(bytes) = self.nodes.get(&hash) else {
                continue;
            };
            if !reachable.insert(hash) {
                continue;
            }
            #[cfg(test)]
            REACHABILITY_DECODES.with(|count| count.set(count.get() + 1));
            if let Node::Branch { left, right, .. } = Node::decode(bytes)? {
                stack.push(left);
                stack.push(right);
            }
        }
        self.nodes.retain(|hash, _| reachable.contains(hash));
        Ok(())
    }
}

/// Construct a new root without mutating the provider or any authority pointer.
/// Consecutive distinct puts share ancestor construction. Deletes retain their
/// supplied position; a put run with a repeated tree-key digest stays ordered.
/// Puts are never coalesced across a delete.
/// `parent_root` must be an already validated, durably completed root, not an
/// untrusted import. Only accessed paths are checked; untouched subtrees are not
/// scanned. In particular, an empty change set does not validate its parent.
pub fn stage_state_update(
    reader: &dyn StateNodeReader,
    parent_root: NodeHash,
    changes: &[StateChange],
) -> Result<StagedStateUpdate> {
    stage_planned(Planner::new(reader), parent_root, changes)
}

pub(super) fn stage_on_runtime(
    reader: &dyn StateNodeReader,
    parent_root: NodeHash,
    changes: &[StateChange],
    runtime: &novovm_exec::AoemExecFacade,
) -> Result<StagedStateUpdate> {
    let mut planner = Planner::new(reader);
    planner.runtime = Some(runtime);
    stage_planned(planner, parent_root, changes)
}

fn stage_planned(
    mut planner: Planner<'_>,
    parent_root: NodeHash,
    changes: &[StateChange],
) -> Result<StagedStateUpdate> {
    if changes.len() > MAX_BATCH_CHANGES {
        bail!("too many state changes");
    }
    let mut root = parent_root;
    let mut remaining = changes;
    let mut final_put_tree = false;
    while !remaining.is_empty() {
        let run_len = remaining
            .iter()
            .take_while(|change| matches!(change, StateChange::Put { .. }))
            .count();
        if run_len == 0 {
            let StateChange::Delete { key } = &remaining[0] else {
                unreachable!("a non-put change is a delete");
            };
            root = planner.change(root, planner.key_digest(key)?, None, 0)?;
            remaining = &remaining[1..];
            continue;
        }
        let (run, rest) = remaining.split_at(run_len);
        if let Some(puts) = batch::unique_puts_with(run, |key| planner.key_digest(key))? {
            // One distinct-put run builds each changed subtree only once from
            // its final children. Every staged node is reachable by construction;
            // there are no intermediate versions to prune. Ordered duplicates,
            // deletes and mixed runs still require the original reachability pass.
            final_put_tree = run.len() == changes.len();
            #[cfg(test)]
            {
                planner.max_batched_puts = planner.max_batched_puts.max(puts.len());
            }
            root = planner.change_many(root, &puts, 0)?;
        } else {
            for change in run {
                let (key, value) = match change {
                    StateChange::Put { key, value } => {
                        if value.len() > MAX_VALUE_BYTES {
                            bail!("state leaf value exceeds 256 bytes");
                        }
                        (key.as_slice(), Some(value.as_slice()))
                    }
                    StateChange::Delete { key } => (key.as_slice(), None),
                };
                root = planner.change(root, planner.key_digest(key)?, value, 0)?;
            }
        }
        remaining = rest;
    }
    if !final_put_tree {
        planner.retain_reachable(root)?;
    }
    Ok(StagedStateUpdate {
        parent_root,
        root,
        nodes: planner.nodes,
        loaded_nodes: planner.loaded_nodes,
        #[cfg(test)]
        staged_calls: planner.staged_calls,
        #[cfg(test)]
        max_batched_puts: planner.max_batched_puts,
    })
}

/// Read from an already trusted, structurally validated root. Missing or corrupt
/// accessed nodes are errors; a valid path that excludes the key returns None.
pub fn read_state_value(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    key: &[u8],
) -> Result<Option<Vec<u8>>> {
    walk_state_value(reader, root, key, |_| {})
}

/// One branch along an authenticated path, in root-to-leaf order. The key
/// determines the branch prefix and child direction. A wallet keeps paths
/// for selected inputs local.
pub struct StateMembershipBranchV1 {
    pub bit: u16,
    pub sibling: NodeHash,
}

pub fn read_state_membership_v1(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    key: &[u8],
    expected: &[u8],
) -> Result<Option<Vec<StateMembershipBranchV1>>> {
    let (value, path) = read_state_value_with_path(reader, root, key)?;
    Ok((value.as_deref() == Some(expected)).then_some(path))
}

pub(crate) fn read_state_value_with_path(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    key: &[u8],
) -> Result<(Option<Vec<u8>>, Vec<StateMembershipBranchV1>)> {
    let mut path = Vec::new();
    let value = walk_state_value(reader, root, key, |branch| path.push(branch))?;
    Ok((value, path))
}

fn walk_state_value(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    key: &[u8],
    mut on_branch: impl FnMut(StateMembershipBranchV1),
) -> Result<Option<Vec<u8>>> {
    let key = digest_key(key)?;
    let mut planner = Planner::new(reader);
    let mut current = root;
    let mut minimum_bit = 0;
    while current != empty_root() {
        let node = planner.load(&current)?;
        node.validate_path(&key, minimum_bit)?;
        match node {
            Node::Leaf { key: stored, value } => return Ok((stored == key).then_some(value)),
            Node::Branch {
                bit,
                prefix,
                left,
                right,
            } => {
                if common_prefix(&key, &prefix) < bit {
                    return Ok(None);
                }
                let goes_right = bit_at(&key, bit);
                current = if goes_right { right } else { left };
                on_branch(StateMembershipBranchV1 {
                    bit,
                    sibling: if goes_right { left } else { right },
                });
                minimum_bit = bit + 1;
            }
        }
    }
    Ok(None)
}

/// Capture the immutable parent nodes required by one planned key. A capturing
/// reader owns the returned bytes; this helper itself holds no database handle,
/// snapshot, or permission to publish a root.
///
/// Query/put needs only the authenticated lookup path, including the terminal
/// node that proves absence. A possible delete also needs each descended
/// branch's immediate sibling root: path compression may promote that node.
/// Sibling descendants are not fetched. New nodes produced by subsequent
/// planned updates belong to the caller's overlay, not this parent frontier.
///
/// The root must already be trusted. Success is not proof that the key exists,
/// nor full-tree validation. Missing, malformed, or misdirected accessed nodes
/// are errors. A failed capture may have fetched a prefix; discard that capture.
pub fn capture_update_path_v1(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    key: &[u8],
    may_delete: bool,
) -> Result<()> {
    let key = digest_key(key)?;
    let mut planner = Planner::new(reader);
    let mut current = root;
    let mut minimum_bit = 0;
    while current != empty_root() {
        let node = planner.load(&current)?;
        node.validate_path(&key, minimum_bit)?;
        match node {
            Node::Leaf { .. } => return Ok(()),
            Node::Branch {
                bit,
                prefix,
                left,
                right,
            } => {
                if common_prefix(&key, &prefix) < bit {
                    return Ok(());
                }
                let goes_right = bit_at(&key, bit);
                if may_delete {
                    let sibling = if goes_right { left } else { right };
                    let mut sibling_path = prefix;
                    if !goes_right {
                        sibling_path[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
                    }
                    // Validate placement on every incoming edge, even if the
                    // capturing reader already has these content-addressed bytes.
                    planner
                        .load(&sibling)?
                        .validate_path(&sibling_path, bit + 1)?;
                }
                current = if goes_right { right } else { left };
                minimum_bit = bit + 1;
            }
        }
    }
    Ok(())
}

/// One retained lookup/deletion frontier cursor. Each call consumes exactly
/// one authenticated incoming edge, including a deletion's immediate sibling.
/// Shared node bytes do not let a different edge skip placement validation.
pub(crate) struct CaptureCursor {
    key: NodeHash,
    may_delete: bool,
    state: CaptureCursorState,
}

enum CaptureCursorState {
    Path {
        hash: NodeHash,
        minimum_bit: u16,
    },
    Sibling {
        hash: NodeHash,
        path: NodeHash,
        minimum_bit: u16,
        next: NodeHash,
    },
    Complete,
}

impl CaptureCursor {
    pub(crate) fn new(root: NodeHash, key: &[u8], may_delete: bool) -> Result<Self> {
        Ok(Self {
            key: digest_key(key)?,
            may_delete,
            state: if root == empty_root() {
                CaptureCursorState::Complete
            } else {
                CaptureCursorState::Path {
                    hash: root,
                    minimum_bit: 0,
                }
            },
        })
    }

    pub(crate) fn needed_hash(&self) -> Option<NodeHash> {
        match self.state {
            CaptureCursorState::Path { hash, .. } | CaptureCursorState::Sibling { hash, .. } => {
                Some(hash)
            }
            CaptureCursorState::Complete => None,
        }
    }

    pub(crate) fn advance(&mut self, bytes: &[u8]) -> Result<()> {
        let state = match self.state {
            CaptureCursorState::Complete => anyhow::bail!("capture cursor already complete"),
            CaptureCursorState::Sibling {
                hash,
                path,
                minimum_bit,
                next,
            } => {
                decode_state_node(&hash, bytes)?.validate_path(&path, minimum_bit)?;
                CaptureCursorState::Path {
                    hash: next,
                    minimum_bit,
                }
            }
            CaptureCursorState::Path { hash, minimum_bit } => {
                let node = decode_state_node(&hash, bytes)?;
                node.validate_path(&self.key, minimum_bit)?;
                match node {
                    Node::Leaf { .. } => CaptureCursorState::Complete,
                    Node::Branch {
                        bit,
                        prefix,
                        left,
                        right,
                    } => {
                        if common_prefix(&self.key, &prefix) < bit {
                            CaptureCursorState::Complete
                        } else {
                            let goes_right = bit_at(&self.key, bit);
                            let next = if goes_right { right } else { left };
                            if self.may_delete {
                                let mut path = prefix;
                                if !goes_right {
                                    path[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
                                }
                                CaptureCursorState::Sibling {
                                    hash: if goes_right { left } else { right },
                                    path,
                                    minimum_bit: bit + 1,
                                    next,
                                }
                            } else {
                                CaptureCursorState::Path {
                                    hash: next,
                                    minimum_bit: bit + 1,
                                }
                            }
                        }
                    }
                }
            }
        };
        self.state = state;
        Ok(())
    }
}

/// Stream leaves of a trusted root in canonical hashed-key order. Every visited
/// node, including each child's authenticated direction, is checked. The stack
/// is bounded by the 256-bit key depth, not by the size of the ledger.
///
/// `max_nodes` is the caller's budget for this explicit scan, not a state-size
/// limit. A failure can follow earlier callbacks: callers must discard any
/// partially reconstructed view and must not publish state from callbacks.
pub fn visit_state_leaves(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    max_nodes: usize,
    visitor: &mut StateLeafVisitor<'_>,
) -> Result<usize> {
    if root == empty_root() {
        return Ok(0);
    }
    let mut stack = vec![(root, [0; 32], 0u16)];
    let mut visited = 0usize;
    while let Some((hash, path, minimum_bit)) = stack.pop() {
        if visited >= max_nodes {
            bail!("state scan exceeds node budget");
        }
        visited += 1;
        let bytes = reader
            .read_node(&hash)?
            .context("state scan node missing")?;
        let node = decode_state_node(&hash, &bytes)?;
        node.validate_path(&path, minimum_bit)?;
        match node {
            Node::Leaf { key, value } => visitor(key, &value)?,
            Node::Branch {
                bit,
                prefix,
                left,
                right,
            } => {
                let mut right_path = prefix;
                right_path[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
                stack.push((right, right_path, bit + 1));
                stack.push((left, prefix, bit + 1));
            }
        }
    }
    Ok(visited)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_mask_matches_bitwise_definition_at_every_depth() {
        for key in [[0xff; 32], [0xa5; 32], [0x5a; 32]] {
            let mut expected = key;
            for length in (0u16..=256).rev() {
                if length < 256 {
                    expected[usize::from(length / 8)] &= !(0x80 >> (length % 8));
                }
                assert_eq!(prefix_of(&key, length), expected);
            }
        }
    }

    #[derive(Default)]
    struct Memory(BTreeMap<NodeHash, Vec<u8>>);
    impl StateNodeReader for Memory {
        fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(hash).cloned())
        }
    }
    fn put(index: u32, value: u8) -> StateChange {
        StateChange::Put {
            key: index.to_be_bytes().to_vec(),
            value: vec![value],
        }
    }
    fn persist(memory: &mut Memory, update: StagedStateUpdate) -> NodeHash {
        memory.0.extend(update.nodes);
        update.root
    }

    struct Capturing<'a> {
        source: &'a Memory,
        nodes: std::cell::RefCell<BTreeMap<NodeHash, Vec<u8>>>,
    }

    impl<'a> Capturing<'a> {
        fn new(source: &'a Memory) -> Self {
            Self {
                source,
                nodes: std::cell::RefCell::new(BTreeMap::new()),
            }
        }

        fn into_owned(self) -> Memory {
            Memory(self.nodes.into_inner())
        }
    }

    impl StateNodeReader for Capturing<'_> {
        fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
            let bytes = self.source.read_node(hash)?;
            if let Some(bytes) = &bytes {
                self.nodes.borrow_mut().insert(*hash, bytes.clone());
            }
            Ok(bytes)
        }
    }

    #[test]
    fn state_paths_frontier_matches_independent_witness_and_rejects_reordering() {
        let mut source = Memory::default();
        let changes = (1..=32).map(|i| put(i, i as u8)).collect::<Vec<_>>();
        let initial = stage_state_update(&source, empty_root(), &changes).unwrap();
        let root = persist(&mut source, initial);
        let reference = Capturing::new(&source);
        let mut keys = Vec::new();
        for (id, sibling) in [
            (1u32, true),
            (5, false),
            (15, true),
            (32, false),
            (99, false),
        ] {
            let key = id.to_be_bytes();
            capture_update_path_v1(&reference, root, &key, sibling).unwrap();
            keys.push((state_key_hash(&key).unwrap(), sibling));
        }
        let mut paths = PathFrontier::new(root, &keys);
        let mut fetched = Memory::default();
        let mut wire = Vec::new();
        let mut wide = false;
        loop {
            let level = paths.hashes().collect::<Vec<_>>();
            if level.is_empty() {
                break;
            }
            wide |= level.len() > 1;
            for hash in level {
                let bytes = &source.0[&hash];
                assert_eq!(paths.accept(bytes).unwrap(), hash);
                fetched.0.insert(hash, bytes.clone());
                wire.push(bytes);
            }
        }
        assert!(wide);
        assert_eq!(fetched.0, reference.into_owned().0);
        assert!(paths.accept(wire[0]).is_err());
        let mut replay = PathFrontier::new(root, &keys);
        replay.accept(wire[0]).unwrap();
        assert!(replay.accept(wire[2]).is_err());
    }

    #[test]
    fn capture_delete_includes_the_survivor_missing_from_a_query_path() {
        for key in [1u32, 2] {
            let mut source = Memory::default();
            let initial =
                stage_state_update(&source, empty_root(), &[put(1, 7), put(2, 8)]).unwrap();
            let root = persist(&mut source, initial);
            let query = Capturing::new(&source);
            capture_update_path_v1(&query, root, &key.to_be_bytes(), false).unwrap();
            let query_only = query.into_owned();
            assert_eq!(query_only.0.len(), 2);
            let delete = StateChange::Delete {
                key: key.to_be_bytes().to_vec(),
            };
            assert!(stage_state_update(&query_only, root, std::slice::from_ref(&delete)).is_err());

            let capture = Capturing::new(&source);
            capture_update_path_v1(&capture, root, &key.to_be_bytes(), true).unwrap();
            let owned = capture.into_owned();
            assert_eq!(owned.0.len(), 3);
            let actual = stage_state_update(&owned, root, std::slice::from_ref(&delete)).unwrap();
            let expected = stage_state_update(&source, root, &[delete]).unwrap();
            assert_eq!(actual.root(), expected.root());
            assert_eq!(actual.nodes(), expected.nodes());
        }
    }

    #[test]
    fn capture_rejects_missing_misdirected_and_malformed_siblings() {
        let mut source = Memory::default();
        let initial = stage_state_update(&source, empty_root(), &[put(1, 7), put(2, 8)]).unwrap();
        let root = persist(&mut source, initial);
        let Node::Branch {
            bit,
            prefix,
            left,
            right,
        } = Node::decode(&source.0[&root]).unwrap()
        else {
            panic!("expected branch")
        };
        let key = 1u32.to_be_bytes();
        let key_hash = digest_key(&key).unwrap();
        let goes_right = bit_at(&key_hash, bit);
        let sibling = if goes_right { left } else { right };
        let original = source.0.remove(&sibling).unwrap();
        capture_update_path_v1(&source, root, &key, false).unwrap();
        let error = capture_update_path_v1(&source, root, &key, true).unwrap_err();
        assert!(error.to_string().contains("missing"));

        let mut corrupted = original;
        corrupted[0] ^= 1;
        source.0.insert(sibling, corrupted);
        assert!(capture_update_path_v1(&source, root, &key, true).is_err());

        // This sibling has valid content bytes/hash, but belongs on the lookup
        // side. Byte validation alone must not accept its parent direction.
        let wrong = Node::Leaf {
            key: key_hash,
            value: vec![99],
        }
        .encode();
        let wrong_hash = digest_node(&wrong);
        source.0.insert(wrong_hash, wrong);
        let branch = Node::Branch {
            bit,
            prefix,
            left: if goes_right { wrong_hash } else { left },
            right: if goes_right { right } else { wrong_hash },
        }
        .encode();
        let wrong_root = digest_node(&branch);
        source.0.insert(wrong_root, branch);
        let error = capture_update_path_v1(&source, wrong_root, &key, true).unwrap_err();
        assert!(error.to_string().contains("authenticated parent path"));

        let malformed = vec![1, 2, 3];
        let hash = digest_node(&malformed);
        source.0.insert(hash, malformed);
        assert!(capture_update_path_v1(&source, hash, &key, true).is_err());
    }

    #[test]
    fn capture_stops_at_immediate_sibling_root_and_proves_absence() {
        let mut source = Memory::default();
        let initial: Vec<_> = (0..128).map(|key| put(key, 7)).collect();
        let staged = stage_state_update(&source, empty_root(), &initial).unwrap();
        let root = persist(&mut source, staged);
        let Node::Branch {
            bit, left, right, ..
        } = Node::decode(&source.0[&root]).unwrap()
        else {
            panic!("expected root branch")
        };
        let key = 7u32.to_be_bytes();
        let sibling = if bit_at(&digest_key(&key).unwrap(), bit) {
            left
        } else {
            right
        };
        let Node::Branch {
            left: sibling_child,
            ..
        } = Node::decode(&source.0[&sibling]).unwrap()
        else {
            panic!("large fixture must have a sibling subtree")
        };
        source.0.remove(&sibling_child);
        let capture = Capturing::new(&source);
        capture_update_path_v1(&capture, root, &key, true).unwrap();
        let owned = capture.into_owned();
        assert!(owned.0.contains_key(&sibling));
        assert!(!owned.0.contains_key(&sibling_child));
        assert!(owned.0.len() < source.0.len());

        let mut leaf_source = Memory::default();
        let staged = stage_state_update(&leaf_source, empty_root(), &[put(1, 7)]).unwrap();
        let leaf_root = persist(&mut leaf_source, staged);
        let capture = Capturing::new(&leaf_source);
        capture_update_path_v1(&capture, leaf_root, &99u32.to_be_bytes(), true).unwrap();
        assert_eq!(
            read_state_value(&capture.into_owned(), leaf_root, &99u32.to_be_bytes()).unwrap(),
            None
        );
        let empty_source = Memory::default();
        let empty = Capturing::new(&empty_source);
        capture_update_path_v1(&empty, empty_root(), &key, true).unwrap();
        assert!(empty.nodes.borrow().is_empty());
        assert!(capture_update_path_v1(&leaf_source, leaf_root, &[], false).is_err());
    }

    #[test]
    fn captured_parent_closes_repeated_planned_puts_and_deletes_without_live_reads() {
        let mut full = Memory::default();
        let initial: Vec<_> = (0..128).map(|key| put(key, 7)).collect();
        let staged = stage_state_update(&full, empty_root(), &initial).unwrap();
        let mut root = persist(&mut full, staged);
        let keys = [1u32, 2, 3, 4, 999, 1_000];
        let capture = Capturing::new(&full);
        for key in keys {
            capture_update_path_v1(&capture, root, &key.to_be_bytes(), true).unwrap();
        }
        let mut owned = capture.into_owned();
        assert!(owned.0.len() < full.0.len());
        // No source reference remains in owned. Exercise absent inserts,
        // deleting original/new leaves, repeated puts, and path compression.
        for round in 0..48 {
            for (position, key) in keys.iter().enumerate() {
                let change = if (round + position) % 3 == 0 {
                    StateChange::Delete {
                        key: key.to_be_bytes().to_vec(),
                    }
                } else {
                    put(*key, u8::try_from(round).unwrap())
                };
                let actual =
                    stage_state_update(&owned, root, std::slice::from_ref(&change)).unwrap();
                let expected = stage_state_update(&full, root, &[change]).unwrap();
                assert_eq!(actual.root(), expected.root());
                assert_eq!(actual.nodes(), expected.nodes());
                root = persist(&mut full, expected);
                assert_eq!(persist(&mut owned, actual), root);
                for key in keys {
                    assert_eq!(
                        read_state_value(&owned, root, &key.to_be_bytes()).unwrap(),
                        read_state_value(&full, root, &key.to_be_bytes()).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn roots_are_order_independent_and_old_versions_remain_readable() {
        let mut memory = Memory::default();
        let changes: Vec<_> = (0..128).map(|key| put(key, 7)).collect();
        let a = stage_state_update(&memory, empty_root(), &changes).unwrap();
        let b = stage_state_update(
            &memory,
            empty_root(),
            &changes.iter().rev().cloned().collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(a.root, b.root);
        let old = persist(&mut memory, a);
        let change = stage_state_update(&memory, old, &[put(1, 9)]).unwrap();
        assert!(change.nodes.len() < 32);
        assert!(change.loaded_nodes < 32);
        let new = persist(&mut memory, change);
        assert_ne!(new, old);
        assert_eq!(
            read_state_value(&memory, old, &1u32.to_be_bytes()).unwrap(),
            Some(vec![7])
        );
        assert_eq!(
            read_state_value(&memory, new, &1u32.to_be_bytes()).unwrap(),
            Some(vec![9])
        );
        for key in 2u32..128 {
            assert_eq!(
                read_state_value(&memory, new, &key.to_be_bytes()).unwrap(),
                Some(vec![7])
            );
        }
        assert_eq!(
            read_state_value(&memory, new, &999u32.to_be_bytes()).unwrap(),
            None
        );
    }

    #[test]
    fn deletion_compresses_paths_and_restores_canonical_empty_root() {
        let mut memory = Memory::default();
        let changes: Vec<_> = (0..32).map(|key| put(key, 3)).collect();
        let staged = stage_state_update(&memory, empty_root(), &changes).unwrap();
        let mut root = persist(&mut memory, staged);
        for index in 0u32..32 {
            let removed = StateChange::Delete {
                key: index.to_be_bytes().to_vec(),
            };
            let update = stage_state_update(&memory, root, &[removed]).unwrap();
            root = persist(&mut memory, update);
            let expected: Vec<_> = (index + 1..32).map(|key| put(key, 3)).collect();
            assert_eq!(
                root,
                stage_state_update(&memory, empty_root(), &expected)
                    .unwrap()
                    .root
            );
        }
        assert_eq!(root, empty_root());
    }

    #[test]
    fn streaming_scan_validates_all_child_paths_and_respects_budget() {
        let mut memory = Memory::default();
        let changes: Vec<_> = (0..25).map(|key| put(key, 3)).collect();
        let update = stage_state_update(&memory, empty_root(), &changes).unwrap();
        let root = persist(&mut memory, update);
        let mut keys = Vec::new();
        assert_eq!(
            visit_state_leaves(&memory, root, 49, &mut |key, value| {
                assert_eq!(value, &[3]);
                keys.push(key);
                Ok(())
            })
            .unwrap(),
            49
        );
        assert_eq!(keys.len(), 25);
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(visit_state_leaves(&memory, root, 48, &mut |_, _| Ok(())).is_err());
        let Node::Branch {
            bit,
            prefix,
            left,
            right,
        } = Node::decode(&memory.0[&root]).unwrap()
        else {
            panic!("expected branch");
        };
        let bad = Node::Branch {
            bit,
            prefix,
            left: right,
            right: left,
        }
        .encode();
        let bad_root = digest_node(&bad);
        memory.0.insert(bad_root, bad);
        assert!(visit_state_leaves(&memory, bad_root, 49, &mut |_, _| Ok(())).is_err());
        memory.0.remove(&left);
        assert!(visit_state_leaves(&memory, root, 49, &mut |_, _| Ok(())).is_err());
        assert_eq!(
            visit_state_leaves(&memory, empty_root(), 0, &mut |_, _| Ok(())).unwrap(),
            0
        );
    }

    #[test]
    fn corrupt_missing_and_noncanonical_nodes_fail_closed() {
        let mut memory = Memory::default();
        let update = stage_state_update(&memory, empty_root(), &[put(1, 7)]).unwrap();
        let root = persist(&mut memory, update);
        memory.0.get_mut(&root).unwrap()[35] ^= 1;
        assert!(read_state_value(&memory, root, &1u32.to_be_bytes()).is_err());
        memory.0.clear();
        assert!(read_state_value(&memory, root, &1u32.to_be_bytes()).is_err());
        let node = Node::Branch {
            bit: 256,
            prefix: [0; 32],
            left: [1; 32],
            right: [2; 32],
        };
        assert!(Node::decode(&node.encode()).is_err());
        assert!(Node::decode(&[1, 2, 3]).is_err());
    }

    #[test]
    fn updates_are_bounded_and_never_write_to_reader() {
        let memory = Memory::default();
        let changes = [
            put(1, 7),
            put(1, 8),
            StateChange::Delete {
                key: 1u32.to_be_bytes().to_vec(),
            },
        ];
        let update = stage_state_update(&memory, empty_root(), &changes).unwrap();
        assert_eq!(update.root, empty_root());
        assert!(update.nodes.is_empty());
        assert!(memory.0.is_empty());
        let oversized = StateChange::Put {
            key: vec![1],
            value: vec![0; MAX_VALUE_BYTES + 1],
        };
        assert!(stage_state_update(&memory, empty_root(), &[oversized]).is_err());
        assert!(read_state_value(&memory, empty_root(), &[]).is_err());
        assert!(stage_state_update(
            &memory,
            empty_root(),
            &vec![put(1, 7); MAX_BATCH_CHANGES + 1]
        )
        .is_err());
    }

    #[test]
    fn no_op_changes_do_not_restage_ancestor_nodes() {
        let mut memory = Memory::default();
        let initial: Vec<_> = (0..128).map(|key| put(key, 7)).collect();
        let update = stage_state_update(&memory, empty_root(), &initial).unwrap();
        let root = persist(&mut memory, update);
        let changes = [
            put(1, 7),
            StateChange::Delete {
                key: 999u32.to_be_bytes().to_vec(),
            },
        ];
        let update = stage_state_update(&memory, root, &changes).unwrap();
        assert_eq!(update.parent_root(), root);
        assert_eq!(update.root(), root);
        assert!(update.nodes().is_empty());
        assert!(update.loaded_nodes() > 0);
    }

    #[test]
    fn collapsing_a_branch_checks_survivor_availability_and_direction() {
        // Exercise collapse on both sides, including a valid hash whose leaf
        // belongs on the wrong side of the original authenticated branch.
        for delete_index in [1u32, 2u32] {
            let mut memory = Memory::default();
            let update =
                stage_state_update(&memory, empty_root(), &[put(1, 7), put(2, 8)]).unwrap();
            let root = persist(&mut memory, update);
            let Node::Branch {
                bit,
                prefix,
                left,
                right,
            } = Node::decode(memory.0.get(&root).unwrap()).unwrap()
            else {
                panic!("two distinct keys require a branch")
            };
            let deleted_key = digest_key(&delete_index.to_be_bytes()).unwrap();
            let deleting_right = bit_at(&deleted_key, bit);
            let survivor = if deleting_right { left } else { right };
            let removed = memory.0.remove(&survivor).unwrap();
            let delete = StateChange::Delete {
                key: delete_index.to_be_bytes().to_vec(),
            };
            let error =
                stage_state_update(&memory, root, std::slice::from_ref(&delete)).unwrap_err();
            assert!(error.to_string().contains("missing"));

            memory.0.insert(survivor, removed);
            let wrong_bytes = Node::Leaf {
                key: deleted_key,
                value: vec![99],
            }
            .encode();
            let wrong_hash = digest_node(&wrong_bytes);
            memory.0.insert(wrong_hash, wrong_bytes);
            let wrong_branch = Node::Branch {
                bit,
                prefix,
                left: if deleting_right { wrong_hash } else { left },
                right: if deleting_right { right } else { wrong_hash },
            }
            .encode();
            let wrong_root = digest_node(&wrong_branch);
            memory.0.insert(wrong_root, wrong_branch);
            let error = stage_state_update(&memory, wrong_root, &[delete]).unwrap_err();
            assert!(error.to_string().contains("authenticated parent path"));
        }
    }

    #[test]
    fn invalid_child_direction_is_not_reported_as_absence() {
        let mut memory = Memory::default();
        let update = stage_state_update(&memory, empty_root(), &[put(1, 7), put(2, 8)]).unwrap();
        let root = persist(&mut memory, update);
        let Node::Branch {
            bit,
            prefix,
            left,
            right,
        } = Node::decode(memory.0.get(&root).unwrap()).unwrap()
        else {
            panic!("two distinct keys require a branch")
        };
        let bytes = Node::Branch {
            bit,
            prefix,
            left: right,
            right: left,
        }
        .encode();
        let bad_root = digest_node(&bytes);
        memory.0.insert(bad_root, bytes);
        for key in [1u32, 2u32] {
            assert!(read_state_value(&memory, bad_root, &key.to_be_bytes()).is_err());
            assert!(stage_state_update(&memory, bad_root, &[put(key, 9)]).is_err());
        }
    }

    #[test]
    fn randomized_changes_match_ordered_map_across_batch_boundaries() {
        // Fixed xorshift input avoids a random dependency or nondeterministic CI.
        let mut seed = 0x37a5_239f_012b_6ed1u64;
        let mut changes = Vec::new();
        for _ in 0..192 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let key = ((seed >> 8) as u32 % 64).to_be_bytes().to_vec();
            changes.push(if seed & 3 == 0 {
                StateChange::Delete { key }
            } else {
                StateChange::Put {
                    key,
                    value: seed.to_be_bytes()[..3].to_vec(),
                }
            });
        }
        let expected_root = stage_state_update(&Memory::default(), empty_root(), &changes)
            .unwrap()
            .root;
        for chunk_size in [1, 7, 48, 192] {
            let mut memory = Memory::default();
            let mut expected = BTreeMap::<Vec<u8>, Vec<u8>>::new();
            let mut root = empty_root();
            for chunk in changes.chunks(chunk_size) {
                let update = stage_state_update(&memory, root, chunk).unwrap();
                root = persist(&mut memory, update);
                for change in chunk {
                    match change {
                        StateChange::Put { key, value } => {
                            expected.insert(key.clone(), value.clone());
                        }
                        StateChange::Delete { key } => {
                            expected.remove(key);
                        }
                    }
                }
                for index in 0u32..64 {
                    let key = index.to_be_bytes();
                    assert_eq!(
                        read_state_value(&memory, root, &key).unwrap(),
                        expected.get(key.as_slice()).cloned()
                    );
                }
                let rebuilt: Vec<_> = expected
                    .iter()
                    .map(|(key, value)| StateChange::Put {
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect();
                assert_eq!(
                    root,
                    stage_state_update(&Memory::default(), empty_root(), &rebuilt)
                        .unwrap()
                        .root
                );
            }
            assert_eq!(root, expected_root);
        }
    }

    #[test]
    fn node_validation_and_reader_budget_are_local_and_bounded() {
        let mut memory = Memory::default();
        let update = stage_state_update(&memory, empty_root(), &[put(1, 7)]).unwrap();
        let root = persist(&mut memory, update);
        let bytes = memory.0.get(&root).unwrap();
        validate_state_node_bytes(&root, bytes).unwrap();
        assert!(validate_state_node_bytes(&empty_root(), bytes).is_err());
        let malformed = vec![1, 2, 3];
        assert!(validate_state_node_bytes(&digest_node(&malformed), &malformed).is_err());
        let mut planner = Planner::new(&memory);
        planner.load(&root).unwrap();
        planner.load(&root).unwrap();
        assert_eq!(
            planner.loaded_nodes, 1,
            "repeated immutable reads use the cache"
        );
        let mut exhausted = Planner::new(&memory);
        exhausted.loaded_nodes = MAX_READER_READS;
        assert!(exhausted.load(&root).is_err());
    }

    #[test]
    #[ignore = "large incremental-state capacity fixture; explicitly run"]
    fn current_state_larger_than_eight_mib_has_bounded_single_key_updates() {
        // This exercises only the pure tree primitive, not mainchain
        // protocol integration or AOEM persistence. Every value is legal;
        // capacity comes from real distinct current-state entries.
        const KEYS: u32 = 32_768;
        const CHUNK: u32 = 512;
        let mut memory = Memory::default();
        let mut root = empty_root();
        for first in (0..KEYS).step_by(CHUNK as usize) {
            let changes: Vec<_> = (first..first + CHUNK)
                .map(|index| StateChange::Put {
                    key: index.to_be_bytes().to_vec(),
                    value: vec![7; MAX_VALUE_BYTES],
                })
                .collect();
            let update = stage_state_update(&memory, root, &changes).unwrap();
            root = persist(&mut memory, update);
        }

        // Count only nodes reachable from the CURRENT root, not the retained
        // obsolete versions, so historical garbage cannot satisfy the test.
        let mut stack = vec![root];
        let mut reachable = BTreeSet::new();
        let mut current_bytes = 0usize;
        let mut leaves = 0usize;
        while let Some(hash) = stack.pop() {
            assert!(
                reachable.insert(hash),
                "canonical tree must not share a child"
            );
            let bytes = memory.0.get(&hash).expect("all current nodes are present");
            current_bytes += bytes.len();
            match decode_state_node(&hash, bytes).unwrap() {
                Node::Leaf { value, .. } => {
                    assert_eq!(value, vec![7; MAX_VALUE_BYTES]);
                    leaves += 1;
                }
                Node::Branch { left, right, .. } => {
                    stack.push(left);
                    stack.push(right);
                }
            }
        }
        assert_eq!(leaves, KEYS as usize);
        assert_eq!(reachable.len(), 2 * KEYS as usize - 1);
        assert_eq!(
            current_bytes,
            KEYS as usize * (35 + MAX_VALUE_BYTES) + (KEYS as usize - 1) * 99
        );
        assert!(current_bytes > 8 * 1024 * 1024);

        let old_root = root;
        let changed_key = KEYS / 2;
        let update = stage_state_update(
            &memory,
            root,
            &[StateChange::Put {
                key: changed_key.to_be_bytes().to_vec(),
                value: vec![9; MAX_VALUE_BYTES],
            }],
        )
        .unwrap();
        assert!(
            update.nodes().len() <= 64,
            "one key must not rewrite the whole state"
        );
        assert!(
            update.loaded_nodes() <= 64,
            "one key must not load the whole state"
        );
        let staged_bytes: usize = update.nodes().values().map(Vec::len).sum();
        assert!(staged_bytes < 32 * 1024);
        assert_ne!(update.root(), old_root);
        eprintln!(
            "state-tree-only scale evidence: keys={KEYS} current_bytes={current_bytes} loaded_nodes={} staged_nodes={} staged_bytes={staged_bytes}",
            update.loaded_nodes(), update.nodes().len(),
        );
        let new_root = persist(&mut memory, update);
        assert_eq!(
            read_state_value(&memory, old_root, &changed_key.to_be_bytes()).unwrap(),
            Some(vec![7; MAX_VALUE_BYTES])
        );
        assert_eq!(
            read_state_value(&memory, new_root, &changed_key.to_be_bytes()).unwrap(),
            Some(vec![9; MAX_VALUE_BYTES])
        );
        for unchanged in [0u32, KEYS - 1] {
            assert_eq!(
                read_state_value(&memory, new_root, &unchanged.to_be_bytes()).unwrap(),
                Some(vec![7; MAX_VALUE_BYTES])
            );
        }
        assert_eq!(
            read_state_value(&memory, new_root, &KEYS.to_be_bytes()).unwrap(),
            None
        );
    }
}
