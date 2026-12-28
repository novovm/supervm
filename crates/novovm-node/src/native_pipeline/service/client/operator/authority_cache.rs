use std::collections::VecDeque;

// Memory protection only. Never cache a grant or an authorization decision.
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ProofCache {
    entries: VecDeque<(Vec<u8>, Vec<u8>)>,
    bytes: usize,
}

impl ProofCache {
    pub(super) fn get(&mut self, key: &[u8]) -> Option<Vec<u8>> {
        let i = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(i)?;
        let bytes = entry.1.clone();
        self.entries.push_back(entry);
        Some(bytes)
    }

    // Called only on a miss while holding the same mutex.
    pub(super) fn insert(&mut self, key: Vec<u8>, proof: Vec<u8>) {
        let len = key.capacity() + proof.capacity();
        if len > MAX_BYTES {
            return;
        }
        while self.bytes + len > MAX_BYTES {
            let Some((k, v)) = self.entries.pop_front() else {
                return;
            };
            self.bytes -= k.capacity() + v.capacity();
        }
        self.bytes += len;
        self.entries.push_back((key, proof));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternating_devices_and_head_changes() {
        let mut cache = ProofCache::default();
        cache.insert(b"a1".to_vec(), vec![1]);
        cache.insert(b"b1".to_vec(), vec![2]);
        assert_eq!(cache.get(b"a1"), Some(vec![1]));
        assert_eq!(cache.get(b"a2"), None);
        assert_eq!(cache.get(b"b1"), Some(vec![2]));
    }

    #[test]
    fn protect_recent_proof_under_memory_pressure() {
        let mut cache = ProofCache::default();
        for key in 1..=2 {
            cache.insert(vec![key], Vec::with_capacity(MAX_BYTES / 3));
        }
        assert!(cache.get(&[1]).is_some());
        cache.insert(vec![3], Vec::with_capacity(MAX_BYTES / 2));
        assert!(cache.get(&[2]).is_none());
        assert!(cache.get(&[1]).is_some());
        assert!(cache.bytes <= MAX_BYTES);
    }
}
