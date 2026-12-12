use super::*;
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"NVRECV01";
const HEADER_BYTES: usize = 8 + 32 + 32 + 8 + 8 + 4;
const CHECKPOINT_LIMIT: usize = crate::product_service_file::MAX_SERVICE_CHECKPOINT_BYTES;

impl Reassembler {
    /// Snapshot one pending object for encrypted custody by the application.
    /// Completed objects and any application delivery decision are excluded.
    pub(crate) fn checkpoint_pending(
        &self,
        peer: &str,
        id: Hash,
        scope: Hash,
        now: Instant,
        unix_ms: u64,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let Some(entry) = self.entries.get(&(peer.to_owned(), id)) else {
            return Ok(None);
        };
        let age = now
            .checked_duration_since(entry.created)
            .context("checkpoint precedes fragment admission")?;
        if age >= self.limits.ttl {
            return Ok(None);
        }
        let created = unix_ms
            .checked_sub(u64::try_from(age.as_nanos().div_ceil(1_000_000))?)
            .context("receive checkpoint timestamp underflow")?;
        let payload_bytes: usize = entry
            .chunks
            .iter()
            .flatten()
            .map(|chunk| chunk.len() + 4)
            .sum();
        ensure!(
            HEADER_BYTES + payload_bytes <= CHECKPOINT_LIMIT,
            "receive checkpoint exceeds journal state size"
        );
        let mut out = Zeroizing::new(Vec::with_capacity(HEADER_BYTES + payload_bytes));
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&scope);
        out.extend_from_slice(&id);
        out.extend_from_slice(&unix_ms.to_be_bytes());
        out.extend_from_slice(&created.to_be_bytes());
        out.extend_from_slice(&u32::try_from(entry.length)?.to_be_bytes());
        for (index, chunk) in entry.chunks.iter().enumerate() {
            if let Some(chunk) = chunk {
                out.extend_from_slice(&u32::try_from(index)?.to_be_bytes());
                out.extend_from_slice(chunk);
            }
        }
        Ok(Some(out))
    }

    /// A new authenticated ACK generation can report the same durable state.
    /// Only new fragment bytes invalidate the committed checkpoint.
    pub(crate) fn commit_pending_checkpoint(
        &mut self,
        peer: &str,
        id: Hash,
        scope: Hash,
        now: Instant,
        unix_ms: u64,
        commit: impl FnOnce(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let key = (peer.to_owned(), id);
        let entry = self
            .entries
            .get(&key)
            .context("pending ACK has no checkpoint")?;
        ensure!(
            now.saturating_duration_since(entry.created) < self.limits.ttl,
            "pending ACK checkpoint expired"
        );
        if entry.checkpoint_current {
            return Ok(());
        }
        let snapshot = self
            .checkpoint_pending(peer, id, scope, now, unix_ms)?
            .context("pending ACK has no checkpoint")?;
        commit(&snapshot)?;
        self.entries
            .get_mut(&key)
            .context("pending checkpoint disappeared")?
            .checkpoint_current = true;
        Ok(())
    }

    pub(crate) fn restore_pending(
        &mut self,
        peer: &str,
        scope: Hash,
        saved: &[u8],
        now: Instant,
        unix_ms: u64,
    ) -> Result<Option<Hash>> {
        ensure!(self.peers.contains(peer), "unconfigured checkpoint peer");
        ensure!(
            (HEADER_BYTES..=CHECKPOINT_LIMIT).contains(&saved.len())
                && &saved[..8] == MAGIC
                && saved[8..40] == scope,
            "receive checkpoint format or scope mismatch"
        );
        let id: Hash = saved[40..72].try_into()?;
        let written = u64::from_be_bytes(saved[72..80].try_into()?);
        let created = u64::from_be_bytes(saved[80..88].try_into()?);
        ensure!(
            created <= written && written <= unix_ms,
            "receive checkpoint clock rollback"
        );
        let age = Duration::from_millis(unix_ms - created);
        if age >= self.limits.ttl {
            return Ok(None);
        }
        let created = now
            .checked_sub(age)
            .context("receive checkpoint age out of range")?;
        let length = u32::from_be_bytes(saved[88..92].try_into()?) as usize;
        ensure!(
            (1..=self.limits.max_message_bytes).contains(&length),
            "receive checkpoint message size"
        );
        self.expire(now);
        let key = (peer.to_owned(), id);
        ensure!(
            !self.entries.contains_key(&key) && !self.completed.contains_key(&key),
            "receive checkpoint would overwrite live object state"
        );
        ensure!(
            self.can_reserve(peer, length),
            "receive checkpoint exceeds reassembly budget"
        );
        let width = self.profile.chunk_bytes();
        let count = length.div_ceil(width);
        let mut chunks = vec![None; count];
        let mut received = 0;
        let mut previous = None;
        let mut tail = &saved[HEADER_BYTES..];
        while !tail.is_empty() {
            let index = u32::from_be_bytes(
                tail.get(..4)
                    .context("truncated checkpoint index")?
                    .try_into()?,
            ) as usize;
            ensure!(
                index < count && previous.is_none_or(|old| old < index),
                "noncanonical receive checkpoint index"
            );
            let end = 4 + (length - index * width).min(width);
            let chunk = tail.get(4..end).context("truncated checkpoint fragment")?;
            chunks[index] = Some(chunk.to_vec());
            received += 1;
            previous = Some(index);
            tail = &tail[end..];
        }
        ensure!(received != 0, "empty receive checkpoint");
        let first_missing = chunks.iter().position(Option::is_none).unwrap_or(count);
        self.entries.insert(
            key,
            Entry {
                length,
                created,
                chunks,
                next_hash: 0,
                received,
                checkpoint_current: true,
                first_missing,
                hash: digest(self.domain, length),
            },
        );
        self.reserved += length;
        self.oldest_created = Some(
            self.oldest_created
                .map_or(created, |oldest| oldest.min(created)),
        );
        Ok(Some(id))
    }
}
