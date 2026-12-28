use super::*;
use crate::native_pipeline::state::tree::{digest_node, stage_state_update, StateChange};
use std::cell::Cell;
use std::collections::BTreeMap;

#[derive(Default)]
struct Tree {
    nodes: BTreeMap<NodeHash, Vec<u8>>,
    reads: Cell<usize>,
}

impl StateNodeReader for Tree {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        self.reads.set(self.reads.get() + 1);
        Ok(self.nodes.get(hash).cloned())
    }
}

fn right(mut prefix: NodeHash, bit: u16) -> NodeHash {
    prefix[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
    prefix
}

impl Tree {
    fn add(&mut self, node: Node) -> NodeHash {
        let bytes = node.encode();
        let hash = digest_node(&bytes);
        self.nodes.insert(hash, bytes);
        hash
    }

    fn leaf(&mut self, key: NodeHash) -> NodeHash {
        self.add(Node::Leaf {
            key,
            value: vec![1],
        })
    }

    fn branch(&mut self, prefix: NodeHash, bit: u16, left: NodeHash, right: NodeHash) -> NodeHash {
        self.add(Node::Branch {
            bit,
            prefix,
            left,
            right,
        })
    }

    // Canonical codec vectors with exact branch positions, including bit 255.
    fn spine(&mut self, prefix: NodeHash, bits: std::ops::Range<u16>) -> NodeHash {
        let mut left = self.leaf(prefix);
        for bit in bits.rev() {
            let right = self.leaf(right(prefix, bit));
            left = self.branch(prefix, bit, left, right);
        }
        left
    }

    fn apply(&mut self, root: NodeHash, changes: &[StateChange]) -> Result<NodeHash> {
        let update = stage_state_update(self, root, changes)?;
        self.nodes.extend(update.nodes);
        Ok(update.root)
    }
}

#[test]
fn capacity_boundaries_include_empty_root_and_skipped_positions() -> Result<()> {
    let mut index = BranchIndex::default();
    let mut tree = Tree::default();
    assert_eq!(index.capacity(&tree, empty_root(), 0)?, 16);
    assert_eq!(tree.reads.get(), 0);
    for (count, expected) in [
        (0, 16),
        (1, 16),
        (16, 16),
        (17, 32),
        (32, 32),
        (33, 64),
        (64, 64),
        (65, 128),
        (128, 128),
        (129, 256),
        (256, 256),
    ] {
        let root = tree.spine([0; 32], 256 - count..256);
        tree.reads.set(0);
        assert_eq!(index.capacity(&tree, root, 0)?, expected);
        assert_eq!(tree.reads.get(), 2 * usize::from(count) + 1);
        assert_eq!(index.capacity(&tree, root, usize::MAX)?, expected);
    }
    Ok(())
}

#[test]
fn capacity_counts_the_union_across_paths_without_double_counting() -> Result<()> {
    let mut tree = Tree::default();
    let mut index = BranchIndex::default();
    let zero = [0; 32];
    let one = right(zero, 0);
    let left = tree.spine(zero, 1..16);
    let same = tree.spine(one, 1..16);
    let root = tree.branch(zero, 0, left, same);
    assert_eq!(index.capacity(&tree, root, 65536)?, 16);
    // Longest path is still 16. The new single split adds a seventeenth bit.
    let other = tree.spine(one, 255..256);
    let new_root = tree.branch(zero, 0, left, other);
    assert_eq!(index.capacity(&tree, new_root, 65536)?, 32);
    assert_eq!(index.capacity(&tree, root, 65536)?, 16);
    Ok(())
}

#[test]
fn capacity_rechecks_ancestor_direction_and_minimum_bit_on_cache_hits() -> Result<()> {
    let mut tree = Tree::default();
    let zero = [0; 32];
    let subtree = tree.spine(zero, 1..3);
    let sibling = tree.leaf(right(zero, 0));
    let reversed = tree.branch(zero, 0, sibling, subtree);
    let late = tree.leaf(right(zero, 2));
    let nonincreasing = tree.branch(zero, 2, subtree, late);
    // A valid left leaf makes the incoming direction of the cached right
    // subtree the first error. Its prefix cannot belong under a right edge.
    let plain = tree.leaf(zero);
    let wrong_side = tree.branch(zero, 0, plain, subtree);
    for malformed in [reversed, nonincreasing, wrong_side] {
        assert!(BranchIndex::default()
            .capacity(&tree, malformed, 0)
            .is_err());
        let mut index = BranchIndex::default();
        index.capacity(&tree, subtree, 8192)?;
        tree.reads.set(0);
        assert!(index.capacity(&tree, malformed, 8192).is_err());
        assert_eq!(tree.reads.get(), if malformed == reversed { 2 } else { 1 });
    }
    Ok(())
}

#[test]
fn capacity_never_publishes_an_incomplete_or_corrupt_subtree() -> Result<()> {
    let mut tree = Tree::default();
    let zero = [0; 32];
    let left = tree.spine(zero, 1..17);
    let right = tree.leaf(right(zero, 0));
    let root = tree.branch(zero, 0, left, right);
    let original = tree.nodes.remove(&right).unwrap();
    let mut index = BranchIndex::default();
    let mut scan = index.start(root, 65536);
    assert!(index.step(&mut scan, &tree, usize::MAX).is_err());
    assert!(index.step(&mut scan, &tree, usize::MAX).is_err());
    let mut corrupt = original.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    tree.nodes.insert(right, corrupt);
    assert!(index.capacity(&tree, root, 65536).is_err());
    tree.nodes.insert(right, original);
    assert_eq!(index.capacity(&tree, root, 65536)?, 32);
    let noncanonical = tree.branch([1; 32], 0, left, right);
    assert!(index.capacity(&tree, noncanonical, 65536).is_err());
    Ok(())
}

#[test]
fn capacity_interleaved_scans_yield_to_the_actual_read_budget() -> Result<()> {
    let mut tree = Tree::default();
    let first = tree.spine([0; 32], 0..256);
    let second = tree.spine([0; 32], 10..27);
    let mut index = BranchIndex::default();
    let mut a = index.start(first, 65536);
    assert_eq!(index.step(&mut a, &tree, 0)?, None);
    assert_eq!(tree.reads.get(), 0);
    assert_eq!(index.step(&mut a, &tree, 300)?, None);
    assert_eq!(tree.reads.get(), 300);
    // A smaller budget evicts the previous cache without invalidating a.
    let mut b = index.start(second, std::mem::size_of::<Option<Entry>>() - 1);
    assert_eq!(index.slots.capacity(), 0);
    for n in 1..=213 {
        let before = tree.reads.get();
        let finished = index.step(&mut a, &tree, 1)?;
        assert_eq!(finished, (n == 213).then_some(256));
        assert_eq!(tree.reads.get(), before + 1);
        assert!(a.stack.len() <= 256);
        if n <= 35 {
            assert_eq!(index.step(&mut b, &tree, 1)?, (n == 35).then_some(32));
            assert_eq!(tree.reads.get(), before + 2);
        }
    }
    assert_eq!(index.slots.capacity(), 0);
    Ok(())
}

#[test]
fn capacity_reuses_unchanged_subtrees_and_rebuilds_after_puts_and_deletes() -> Result<()> {
    let mut tree = Tree::default();
    let put = |id: u32, value| StateChange::Put {
        key: id.to_be_bytes().to_vec(),
        value: vec![value],
    };
    let changes = (0..2048).map(|id| put(id, 1)).collect::<Vec<_>>();
    let first = tree.apply(empty_root(), &changes)?;
    let mut index = BranchIndex::default();
    let budget = 4 * 1024 * 1024;
    let tier = index.capacity(&tree, first, budget)?;
    // Adjacent sorted hashes of these V1 keys first differ at bits 0..=19.
    assert_eq!(tier, 32);
    tree.reads.set(0);
    assert_eq!(index.capacity(&tree, first, budget)?, tier);
    assert_eq!(tree.reads.get(), 0);

    let changed = tree.apply(first, &[put(0, 2)])?;
    tree.reads.set(0);
    assert_eq!(index.capacity(&tree, changed, budget)?, tier);
    let warm_reads = tree.reads.replace(0);
    assert_eq!(BranchIndex::default().capacity(&tree, changed, 0)?, tier);
    assert!(warm_reads > 0 && warm_reads < tree.reads.get() / 2);
    let deletes = (1u32..2048)
        .map(|id| StateChange::Delete {
            key: id.to_be_bytes().to_vec(),
        })
        .collect::<Vec<_>>();
    let small = tree.apply(changed, &deletes)?;
    assert_eq!(index.capacity(&tree, small, budget)?, 16);
    assert_eq!(BranchIndex::default().capacity(&tree, small, 0)?, 16);
    let restored = tree.apply(small, &changes)?;
    assert_eq!(restored, first);
    let tiny = std::mem::size_of::<Option<Entry>>();
    assert_eq!(index.capacity(&tree, restored, tiny)?, tier);
    assert!(index.slots.capacity() <= 1);
    tree.reads.set(0);
    assert_eq!(index.capacity(&tree, restored, tiny)?, tier);
    assert_eq!(tree.reads.get(), 0);
    Ok(())
}
