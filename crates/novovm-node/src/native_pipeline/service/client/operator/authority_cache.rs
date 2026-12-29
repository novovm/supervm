use anyhow::{ensure, Result};
use std::{collections::VecDeque, io::Write, path::Path};

// Bound memory and the single optional snapshot. Never cache a grant or decision.
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"ASASPF01";

#[derive(Default)]
pub(super) struct ProofCache {
    entries: VecDeque<([u8; 32], Vec<u8>)>,
    bytes: usize,
}

impl ProofCache {
    pub(super) fn get(&mut self, key: &[u8; 32]) -> Option<Vec<u8>> {
        let i = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(i)?;
        let bytes = entry.1.clone();
        self.entries.push_back(entry);
        Some(bytes)
    }

    pub(super) fn insert(&mut self, key: [u8; 32], proof: Vec<u8>) {
        let len = 36 + proof.capacity();
        if len > MAX_BYTES {
            return;
        }
        // A damaged entry was moved to the back by get() before reproving.
        if self.entries.back().is_some_and(|(old, _)| *old == key) {
            if let Some((_, old)) = self.entries.pop_back() {
                self.bytes -= 36 + old.capacity();
            }
        }
        while self.bytes + len > MAX_BYTES {
            let Some((k, v)) = self.entries.pop_front() else {
                return;
            };
            self.bytes -= 4 + k.len() + v.capacity();
        }
        self.bytes += len;
        self.entries.push_back((key, proof));
    }

    // Profile-scoped snapshot of public proof bytes. All restored entries are
    // untrusted until verify_origin checks the exact fresh claim on use.
    pub(super) fn restore(path: &Path) -> Result<Self> {
        let meta = std::fs::symlink_metadata(path)?;
        ensure!(meta.is_file(), "expected regular ASAS proof snapshot");
        let bytes = super::read_bounded(path, MAX_BYTES + MAGIC.len())?;
        let mut input = bytes
            .strip_prefix(MAGIC)
            .ok_or_else(|| anyhow::anyhow!("snapshot format"))?;
        let mut cache = Self::default();
        let mut keys = std::collections::HashSet::new();
        while !input.is_empty() {
            ensure!(input.len() >= 36, "truncated proof entry");
            let key = input[..32].try_into()?;
            ensure!(keys.insert(key), "duplicate proof entry");
            let len = u32::from_be_bytes(input[32..36].try_into()?) as usize;
            input = &input[36..];
            ensure!(len > 0 && len <= input.len(), "bad proof entry length");
            cache.insert(key, input[..len].to_vec());
            input = &input[len..];
        }
        Ok(cache)
    }

    pub(super) fn save(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing proof directory"))?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(MAGIC)?;
        for (key, proof) in &self.entries {
            file.write_all(key)?;
            file.write_all(&u32::try_from(proof.len())?.to_be_bytes())?;
            file.write_all(proof)?;
        }
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternating_devices_and_head_changes() {
        let mut cache = ProofCache::default();
        cache.insert([1; 32], vec![1]);
        cache.insert([2; 32], vec![2]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("authority.proofs");
        cache.save(&path).unwrap();
        let mut cache = ProofCache::restore(&path).unwrap();
        assert_eq!(cache.get(&[1; 32]), Some(vec![1]));
        assert_eq!(cache.get(&[3; 32]), None);
        assert_eq!(cache.get(&[2; 32]), Some(vec![2]));
        cache.insert([2; 32], vec![4]);
        cache.save(&path).unwrap();
        assert_eq!(
            ProofCache::restore(&path).unwrap().get(&[2; 32]),
            Some(vec![4])
        );
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.pop();
        std::fs::write(&path, bytes).unwrap();
        assert!(ProofCache::restore(&path).is_err());
    }

    #[test]
    fn protect_recent_proof_under_memory_pressure() {
        let mut cache = ProofCache::default();
        for key in 1..=2 {
            cache.insert([key; 32], Vec::with_capacity(MAX_BYTES / 3));
        }
        assert!(cache.get(&[1; 32]).is_some());
        cache.insert([3; 32], Vec::with_capacity(MAX_BYTES / 2));
        assert!(cache.get(&[2; 32]).is_none());
        assert!(cache.get(&[1; 32]).is_some());
        assert!(cache.bytes <= MAX_BYTES);
    }
}
