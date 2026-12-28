//! Derive the public B2 capacity from an independently authenticated parent.
//! Only the union for this root matters. A cached subtree never contributes
//! unless a verified edge of this scan actually reaches its content hash.

use super::{common_prefix, decode_state_node, empty_root, Node, NodeHash, StateNodeReader};
use anyhow::{ensure, Context, Result};
use novovm_protocol::private_nov_b2::capacity_for_branch_count;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default)]
struct Summary {
    bits: [u64; 4],
    // A replacement priority only. Saturation cannot affect the selected tier.
    leaves: u64,
}

impl Summary {
    fn merge(mut self, bit: u16, right: Self) -> Self {
        for (word, other) in self.bits.iter_mut().zip(right.bits) {
            *word |= other;
        }
        self.bits[usize::from(bit / 64)] |= 1 << (bit % 64);
        self.leaves = self.leaves.saturating_add(right.leaves);
        self
    }

    fn capacity(self) -> Result<u16> {
        let count = self
            .bits
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum();
        capacity_for_branch_count(count).context("unsupported state branch capacity")
    }
}

struct Visit {
    hash: NodeHash,
    path: NodeHash,
    minimum_bit: u16,
}

struct Frame {
    hash: NodeHash,
    prefix: NodeHash,
    bit: u16,
    right: NodeHash,
    left: Option<Summary>,
}

/// An independent postorder cursor. Every descent increases minimum_bit, so at
/// most 256 frames survive a yield, even with no cache or interleaved readers.
pub(crate) struct BranchScan {
    next: Option<Visit>,
    stack: Vec<Frame>,
}

struct Entry {
    hash: NodeHash,
    prefix: NodeHash,
    bit: u16,
    summary: Summary,
    touched: u64,
}

/// Local, optional memoization of immutable subtree summaries. No leaf values,
/// persistence or shared lock. Bucket collisions affect read cost only.
#[derive(Default)]
pub(crate) struct BranchIndex {
    slots: Vec<Option<Entry>>,
    limit: usize,
    generation: u64,
}

impl BranchIndex {
    pub(crate) fn capacity(
        &mut self,
        reader: &dyn StateNodeReader,
        root: NodeHash,
        cache_bytes: usize,
    ) -> Result<u16> {
        let mut scan = self.start(root, cache_bytes);
        loop {
            if let Some(tier) = self.step(&mut scan, reader, usize::MAX)? {
                return Ok(tier);
            }
        }
    }

    pub(crate) fn start(&mut self, root: NodeHash, cache_bytes: usize) -> BranchScan {
        self.generation = self.generation.wrapping_add(1);
        let slots = cache_bytes / std::mem::size_of::<Option<Entry>>();
        self.limit = if slots == 0 { 0 } else { 1 << slots.ilog2() };
        if self.slots.capacity() > self.limit {
            self.slots = Vec::new();
        }
        BranchScan {
            next: Some(Visit {
                hash: root,
                path: [0; 32],
                minimum_bit: 0,
            }),
            stack: Vec::new(),
        }
    }

    /// Charge actual provider reads only. A missing or invalid node consumes
    /// the cursor, never turning a partially scanned root into an answer.
    pub(crate) fn step(
        &mut self,
        scan: &mut BranchScan,
        reader: &dyn StateNodeReader,
        mut read_budget: usize,
    ) -> Result<Option<u16>> {
        loop {
            let visit = scan.next.take().context("inactive branch scan")?;
            if visit.hash == empty_root() {
                // Canonical branches cannot have empty children.
                return Summary::default().capacity().map(Some);
            }
            let mut summary = if let Some(hit) = self.lookup(&visit)? {
                hit
            } else {
                if read_budget == 0 {
                    scan.next = Some(visit);
                    return Ok(None);
                }
                read_budget -= 1;
                let bytes = reader
                    .read_node(&visit.hash)?
                    .context("state capacity node missing")?;
                let node = decode_state_node(&visit.hash, &bytes)?;
                node.validate_path(&visit.path, visit.minimum_bit)?;
                match node {
                    Node::Leaf { key, .. } => {
                        let leaf = Summary {
                            bits: [0; 4],
                            leaves: 1,
                        };
                        self.remember(visit.hash, key, 256, leaf, scan.stack.is_empty());
                        leaf
                    }
                    Node::Branch {
                        bit,
                        prefix,
                        left,
                        right,
                    } => {
                        scan.stack.try_reserve(1)?;
                        scan.stack.push(Frame {
                            hash: visit.hash,
                            prefix,
                            bit,
                            right,
                            left: None,
                        });
                        scan.next = Some(Visit {
                            hash: left,
                            path: prefix,
                            minimum_bit: bit + 1,
                        });
                        continue;
                    }
                }
            };

            // Only publish a branch summary after both children were checked.
            loop {
                let Some(frame) = scan.stack.last_mut() else {
                    return summary.capacity().map(Some);
                };
                let Some(left) = frame.left else {
                    frame.left = Some(summary);
                    let bit = frame.bit;
                    let mut path = frame.prefix;
                    path[usize::from(bit / 8)] |= 0x80 >> (bit % 8);
                    scan.next = Some(Visit {
                        hash: frame.right,
                        path,
                        minimum_bit: bit + 1,
                    });
                    break;
                };
                let frame = scan.stack.pop().expect("active branch");
                summary = left.merge(frame.bit, summary);
                self.remember(
                    frame.hash,
                    frame.prefix,
                    frame.bit,
                    summary,
                    scan.stack.is_empty(),
                );
            }
        }
    }

    fn lookup(&mut self, visit: &Visit) -> Result<Option<Summary>> {
        let generation = self.generation;
        let Some(entry) = self
            .bucket(&visit.hash)
            .iter_mut()
            .flatten()
            .find(|e| e.hash == visit.hash)
        else {
            return Ok(None);
        };
        // Same incoming-edge checks as Node::validate_path. Even a completely
        // authenticated subtree can be grafted under a wrong parent.
        ensure!(
            entry.bit >= visit.minimum_bit
                && common_prefix(&entry.prefix, &visit.path) >= visit.minimum_bit,
            "cached state node violates its authenticated parent path"
        );
        entry.touched = generation;
        Ok(Some(entry.summary))
    }

    // Set-associative indexing keeps lookups bounded even for a cold scan.
    const WAYS: usize = 8;

    fn offset(hash: &NodeHash, len: usize) -> usize {
        let bucket = u64::from_le_bytes(*hash.first_chunk().expect("256-bit node hash")) as usize;
        (bucket & (len / Self::WAYS).saturating_sub(1)) * Self::WAYS
    }

    fn bucket(&mut self, hash: &NodeHash) -> &mut [Option<Entry>] {
        let len = self.slots.len();
        let start = Self::offset(hash, len);
        &mut self.slots[start..(start + Self::WAYS).min(len)]
    }

    // Grow only as the tree demands it. Doubling splits each old bucket in
    // two, preserving every old entry without a second table.
    fn grow(&mut self) {
        let old = self.slots.len();
        let new = (old * 2).max(Self::WAYS).min(self.limit);
        if self.slots.try_reserve_exact(new - old).is_err() {
            self.limit = old;
            return;
        }
        self.slots.resize_with(new, || None);
        for i in 0..old {
            if self.slots[i]
                .as_ref()
                .is_some_and(|e| Self::offset(&e.hash, new) >= old)
            {
                self.slots.swap(i, i + old);
            }
        }
    }

    fn remember(
        &mut self,
        hash: NodeHash,
        prefix: NodeHash,
        bit: u16,
        summary: Summary,
        root: bool,
    ) {
        if self.limit == 0 {
            return;
        }
        let generation = self.generation;
        let entry = Entry {
            hash,
            prefix,
            bit,
            summary,
            touched: generation,
        };
        if self.slots.len() < self.limit && self.bucket(&hash).iter().all(Option::is_some) {
            self.grow();
        }
        let bucket = self.bucket(&hash);
        if let Some(slot) = bucket
            .iter_mut()
            .find(|slot| slot.as_ref().is_none_or(|e| e.hash == hash))
        {
            *slot = Some(entry);
            return;
        }
        // Keep the subtrees that save most reads. Age out stale ancestors
        // from earlier roots rather than letting them pin the cache forever.
        let priority = |e: &Entry| {
            let age = generation.wrapping_sub(e.touched).min(64) as u32;
            e.summary.leaves.checked_shr(age).unwrap_or(0)
        };
        if let Some(victim) = bucket.iter_mut().flatten().min_by_key(|e| priority(e)) {
            if root || priority(victim) <= summary.leaves {
                *victim = entry;
            }
        }
    }
}
