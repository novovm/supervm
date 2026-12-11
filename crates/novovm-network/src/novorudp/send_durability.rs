use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::{fragments::OutgoingMessage, NovoRudpAckFrame, NovoRudpRange};

/// Persisted feedback is tied to the logical object. The receiver's new
/// authenticated ACK supplies its current epoch and authoritative repair window.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeSendProgressV1 {
    pub missing: u64,
    pub window: Option<NovoRudpRange>,
    pub repair_ranges: Vec<NovoRudpRange>,
    pub done: bool,
}

impl From<&NovoRudpAckFrame> for NativeSendProgressV1 {
    fn from(ack: &NovoRudpAckFrame) -> Self {
        Self {
            missing: ack.missing_count,
            window: ack.current_window,
            repair_ranges: ack.current_window_missing_ranges.clone(),
            done: ack.receiver_done,
        }
    }
}

/// Contains plaintext application bytes until encrypted by the custody owner.
/// Keep only pending records in the startup enumeration.
#[derive(Serialize, Deserialize)]
pub struct NativeSendCheckpointV1 {
    pub object: [u8; 32],
    pub logical_session: [u8; 16],
    pub body: Vec<u8>,
    pub enqueued_unix_ms: u64,
    pub expires_unix_ms: u64,
    pub progress: Option<NativeSendProgressV1>,
}

impl NativeSendCheckpointV1 {
    pub(crate) fn remaining(
        &self,
        wall_ms: u64,
        now: Instant,
        ttl: Duration,
    ) -> Result<Option<Instant>> {
        ensure!(
            self.enqueued_unix_ms <= wall_ms && self.enqueued_unix_ms < self.expires_unix_ms,
            "outbox clock rollback or invalid deadline"
        );
        let expiry = self.expires_unix_ms.min(
            self.enqueued_unix_ms
                .saturating_add(u64::try_from(ttl.as_millis())?),
        );
        if expiry <= wall_ms {
            return Ok(None);
        }
        Ok(Some(
            now.checked_add(Duration::from_millis(expiry - wall_ms))
                .context("outbox deadline overflow")?,
        ))
    }

    pub(crate) fn staged(
        body: &OutgoingMessage,
        logical_session: [u8; 16],
        wall_ms: u64,
        ttl: Duration,
    ) -> Result<Self> {
        let expires_unix_ms = wall_ms
            .checked_add(u64::try_from(ttl.as_millis())?)
            .context("outbox deadline overflow")?;
        ensure!(expires_unix_ms > wall_ms, "outbox deadline already elapsed");
        Ok(Self {
            object: body.id(),
            logical_session,
            body: body.body_bytes().to_vec(),
            enqueued_unix_ms: wall_ms,
            expires_unix_ms,
            progress: None,
        })
    }
}

/// Protected, single-owner outbox for a dedicated application lane. Each
/// operation checks live authorization for the authenticated scope. The peer
/// must implement durable receive ACK and DONE for this lane.
pub trait NativeSendDurabilityV1: Send {
    /// Open only unfinished records under exactly this scope, without
    /// extending their lifetime or enumerating delivered work.
    fn restore_pending(
        &mut self,
        scope: [u8; 32],
        restore: &mut dyn FnMut(NativeSendCheckpointV1) -> Result<()>,
    ) -> Result<()>;

    /// Before packets are sent, commit the payload and its original deadline.
    /// A known completed ID must not silently create a new queued object.
    fn commit_enqueue(&mut self, scope: [u8; 32], pending: &NativeSendCheckpointV1) -> Result<()>;

    /// Before publishing ACK progress, persist the receiver's authenticated
    /// observation. DONE retires the pending object atomically. Payload may
    /// be reclaimed only after the completed record is durable.
    fn commit_feedback(
        &mut self,
        scope: [u8; 32],
        object: [u8; 32],
        progress: &NativeSendProgressV1,
    ) -> Result<()>;

    /// Make an acknowledged local cancellation durable before releasing work.
    fn commit_cancel(&mut self, scope: [u8; 32], object: [u8; 32]) -> Result<()>;
}
