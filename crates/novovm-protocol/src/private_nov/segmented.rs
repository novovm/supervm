//! Candidate append-only index for authenticated NOV outputs. No consensus
//! dispatch or independent spend authority. Use only after checking issuance,
//! uniqueness and ciphertext binding in the native state transition. A caller
//! must commit the index anchor with that same transaction and nullifier set.
//!
//! Lower levels address a segment. Higher levels authenticate segment roots.
//! Carry across the boundary seals a full segment without rewriting its leaves.
//! A position and its siblings are wallet-local witness data, never RPC inputs.
//! This implements the native relation, not a zero-knowledge circuit.
use super::{PrivateNovInputError as Error, PrivateNovOutputV1 as Output};
use sha2::{Digest, Sha256};

type Hash = [u8; 32];
const DOMAIN: &[u8] = b"NOVOVM/private-note/segmented/candidate-v1\0";

#[derive(Clone)]
pub struct Layout {
    scope: Hash,
    segment: u8,
    depth: u8,
    empty: Vec<Hash>,
}

impl Layout {
    /// Both depths must be pinned by the caller, not selected by the sender.
    /// The full capacity must fit in the count, including the final insertion.
    pub fn new(chain: u64, genesis: Hash, segment: u8, directory: u8) -> Result<Self, Error> {
        let depth = segment.checked_add(directory).ok_or(Error::Domain)?;
        if chain == 0 || genesis == [0; 32] || segment == 0 || directory == 0 || depth >= 128 {
            return Err(Error::Domain);
        }
        let scope = Sha256::new()
            .chain_update(DOMAIN)
            .chain_update(chain.to_be_bytes())
            .chain_update(genesis)
            .chain_update([segment, directory])
            .finalize()
            .into();
        let mut layout = Self {
            scope,
            segment,
            depth,
            empty: Vec::new(),
        };
        layout.empty.push(layout.hasher(0).finalize().into());
        for level in 0..depth {
            let child = layout.empty[usize::from(level)];
            layout.empty.push(layout.join(level, child, child));
        }
        Ok(layout)
    }

    fn hasher(&self, tag: u8) -> Sha256 {
        Sha256::new().chain_update(self.scope).chain_update([tag])
    }

    fn leaf(&self, output: &Output) -> Result<Hash, Error> {
        if output.note_commitment == [0; 32] || output.recovery_ciphertext_digest == [0; 32] {
            return Err(Error::Note);
        }
        Ok(self
            .hasher(1)
            .chain_update(output.note_commitment)
            .chain_update(output.recovery_ciphertext_digest)
            .finalize()
            .into())
    }

    fn join(&self, level: u8, left: Hash, right: Hash) -> Hash {
        self.hasher(if level < self.segment { 2 } else { 3 })
            .chain_update([level])
            .chain_update(left)
            .chain_update(right)
            .finalize()
            .into()
    }

    fn anchor(&self, count: u128, root: Hash) -> Hash {
        self.hasher(4)
            .chain_update(count.to_be_bytes())
            .chain_update(root)
            .finalize()
            .into()
    }

    pub fn capacity(&self) -> u128 {
        1u128 << self.depth
    }

    pub fn start(&self) -> Frontier {
        Frontier {
            layout: self.clone(),
            count: 0,
            peaks: vec![None; self.empty.len()],
        }
    }

    /// Reopen only against an anchor independently authenticated by the parent.
    /// One completed subtree per set bit, from low to high. No leaf database.
    pub fn restore(&self, bytes: &[u8], expected: Hash) -> Result<Frontier, Error> {
        let (len, mut rest) = bytes.split_at_checked(16).ok_or(Error::Wire)?;
        let count = u128::from_be_bytes(len.try_into().map_err(|_| Error::Wire)?);
        if count > self.capacity() || rest.len() != 32 * count.count_ones() as usize {
            return Err(Error::Wire);
        }
        let mut tree = self.start();
        tree.count = count;
        for (level, peak) in tree.peaks.iter_mut().enumerate() {
            if count >> level & 1 != 0 {
                let (hash, tail) = rest.split_at(32);
                *peak = Some(hash.try_into().map_err(|_| Error::Wire)?);
                rest = tail;
            }
        }
        if tree.anchor() != expected {
            return Err(Error::Witness);
        }
        Ok(tree)
    }

    pub fn verify(&self, expected: Hash, output: &Output, path: &Witness) -> Result<(), Error> {
        if path.index >= path.count
            || path.count > self.capacity()
            || path.siblings.len() != usize::from(self.depth)
        {
            return Err(Error::Witness);
        }
        let hash = self.fold(output, path, usize::from(self.depth))?;
        if self.anchor(path.count, hash) != expected {
            return Err(Error::Witness);
        }
        Ok(())
    }
    fn fold(&self, output: &Output, path: &Witness, height: usize) -> Result<Hash, Error> {
        let mut hash = self.leaf(output)?;
        for (level, &sibling) in path.siblings[..height].iter().enumerate() {
            hash = if path.index >> level & 1 == 0 {
                self.join(level as u8, hash, sibling)
            } else {
                self.join(level as u8, sibling, hash)
            };
        }
        Ok(hash)
    }
}

#[derive(Clone)]
pub struct Frontier {
    layout: Layout,
    count: u128,
    peaks: Vec<Option<Hash>>,
}

#[derive(Clone)]
pub struct Witness {
    index: u128,
    count: u128,
    siblings: Vec<Hash>,
}

impl Frontier {
    pub fn checkpoint(&self) -> Vec<u8> {
        let mut bytes = self.count.to_be_bytes().to_vec();
        for hash in self.peaks.iter().flatten() {
            bytes.extend_from_slice(hash);
        }
        bytes
    }

    pub fn anchor(&self) -> Hash {
        let d = self.layout.depth;
        let root = self.peaks[usize::from(d)].unwrap_or_else(|| self.partial_root(d));
        self.layout.anchor(self.count, root)
    }

    // Rightmost incomplete subtree, padded with the canonical empty suffix.
    fn partial_root(&self, height: u8) -> Hash {
        let mut hash = self.layout.empty[0];
        for l in 0..height {
            let i = usize::from(l);
            hash = match self.peaks[i] {
                Some(left) => self.layout.join(l, left, hash),
                None => self.layout.join(l, hash, self.layout.empty[i]),
            };
        }
        hash
    }

    /// Append to a staged frontier in canonical execution order. Returned
    /// witness is valid at this insertion, before any subsequent outputs.
    pub fn append(&mut self, output: &Output) -> Result<Witness, Error> {
        if self.count == self.layout.capacity() {
            return Err(Error::Shape);
        }
        let mut hash = self.layout.leaf(output)?;
        let index = self.count;
        let siblings = (0..usize::from(self.layout.depth))
            .map(|l| self.peaks[l].unwrap_or(self.layout.empty[l]))
            .collect();
        let height = index.trailing_ones() as usize;
        for l in 0..height {
            let left = self.peaks[l].take().expect("frontier matches count");
            hash = self.layout.join(l as u8, left, hash);
        }
        self.peaks[height] = Some(hash);
        self.count += 1;
        Ok(Witness {
            index,
            count: self.count,
            siblings,
        })
    }

    /// Consume a position-independent public update stream locally. Commit
    /// neither path nor frontier on any failure, including a stale final root.
    pub fn refresh(
        &mut self,
        held: &Output,
        path: &mut Witness,
        updates: &[Output],
        expected: Hash,
    ) -> Result<(), Error> {
        self.layout.verify(self.anchor(), held, path)?;
        let mut next = self.clone();
        let mut proof = path.clone();
        for output in updates {
            let diff = proof.index ^ next.count;
            let l = diff.ilog2() as usize;
            let inserted = next.append(output)?;
            // Highest differing bit identifies the only changed sibling.
            proof.siblings[l] = next.layout.fold(output, &inserted, l)?;
            proof.count = next.count;
        }
        if next.anchor() != expected {
            return Err(Error::Witness);
        }
        next.layout.verify(expected, held, &proof)?;
        *self = next;
        *path = proof;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(i: u8) -> Output {
        Output {
            note_commitment: [i; 32],
            recovery_ciphertext_digest: [i + 1; 32],
        }
    }

    #[test]
    fn full_tree_rebuild_rollover_and_reopen() {
        let layout = Layout::new(9, [1; 32], 2, 3).unwrap();
        let mut tree = layout.start();
        let mut leaves = vec![layout.empty[0]; 32];
        let mut paths = Vec::new();
        for i in 1..=32u8 {
            let before = tree.clone();
            let proof = tree.append(&note(i)).unwrap();
            leaves[usize::from(i - 1)] = layout.leaf(&note(i)).unwrap();
            let mut row = leaves.clone();
            for level in 0..layout.depth {
                row = row
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| layout.join(level, p[0], p[1]))
                    .collect();
            }
            let root = layout.anchor(i.into(), row[0]);
            assert_eq!(tree.anchor(), root);
            for (j, path) in paths.iter_mut().enumerate() {
                let held = note(j as u8 + 1);
                assert!(layout.verify(root, &held, path).is_err());
                let mut wallet = before.clone();
                wallet.refresh(&held, path, &[note(i)], root).unwrap();
                layout.verify(root, &held, path).unwrap();
                assert_eq!(wallet.checkpoint(), tree.checkpoint());
            }
            layout.verify(root, &note(i), &proof).unwrap();
            paths.push(proof);
            tree = layout.restore(&tree.checkpoint(), root).unwrap();
        }
        let full = tree.checkpoint();
        assert!(tree.append(&note(33)).is_err());
        assert_eq!(full, tree.checkpoint());
    }

    #[test]
    fn authenticate_batched_updates_and_rollback() {
        let layout = Layout::new(5, [3; 32], 2, 3).unwrap();
        let mut tree = layout.start();
        let mut path = tree.append(&note(1)).unwrap();
        let mut wallet = tree.clone();
        let base = tree.anchor();
        let updates: Vec<_> = (2..=21).map(note).collect();
        for output in &updates {
            tree.append(output).unwrap();
        }
        let expected = tree.anchor();
        let mut altered = updates.clone();
        altered.swap(0, 5);
        assert!(wallet
            .refresh(&note(1), &mut path, &altered, expected)
            .is_err());
        assert!(wallet
            .refresh(&note(1), &mut path, &updates[..19], expected)
            .is_err());
        assert_eq!(wallet.anchor(), base);
        layout.verify(base, &note(1), &path).unwrap();
        wallet
            .refresh(&note(1), &mut path, &updates, expected)
            .unwrap();
        assert_eq!(wallet.anchor(), expected);
        assert!(wallet
            .refresh(&note(1), &mut path, &updates, expected)
            .is_err());
        assert_eq!(wallet.anchor(), expected);
        layout.verify(expected, &note(1), &path).unwrap();
        let mut corrupt = tree.checkpoint();
        corrupt[16] ^= 1;
        assert!(layout.restore(&corrupt, expected).is_err());
        assert!(layout.restore(&corrupt[..15], expected).is_err());
        assert!(layout.restore(&tree.checkpoint(), base).is_err());
        assert!(Layout::new(5, [3; 32], 3, 2)
            .unwrap()
            .restore(&tree.checkpoint(), expected)
            .is_err());
        for l in 0..5 {
            let mut changed = path.clone();
            changed.siblings[l][0] ^= 1;
            assert!(layout.verify(expected, &note(1), &changed).is_err());
        }
        let mut changed = note(1);
        changed.recovery_ciphertext_digest[1] ^= 1;
        assert!(layout.verify(expected, &changed, &path).is_err());
        assert!(layout.verify(expected, &note(2), &path).is_err());
        assert!(Layout::new(6, [3; 32], 2, 3)
            .unwrap()
            .verify(expected, &note(1), &path)
            .is_err());
        path.index += 4;
        assert!(layout.verify(expected, &note(1), &path).is_err());
    }

    #[test]
    fn checked_capacity_and_rejected_leaf() {
        assert!(Layout::new(1, [1; 32], 64, 64).is_err());
        assert!(Layout::new(1, [1; 32], 0, 40).is_err());
        let layout = Layout::new(1, [1; 32], 40, 40).unwrap();
        assert_eq!(layout.capacity(), 1u128 << 80);
        let mut tree = layout.start();
        let before = tree.anchor();
        assert!(tree.append(&note(0)).is_err());
        assert_eq!(before, tree.anchor());
        let proof = tree.append(&note(1)).unwrap();
        layout.verify(tree.anchor(), &note(1), &proof).unwrap();
    }
}
