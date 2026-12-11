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

impl NativeSendProgressV1 {
    pub(crate) fn matches_ack(&self, ack: &NovoRudpAckFrame) -> bool {
        self.missing == ack.missing_count
            && self.window == ack.current_window
            && self.repair_ranges == ack.current_window_missing_ranges
            && self.done == ack.receiver_done
    }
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
pub struct NativeSendCheckpointV1<Body = Vec<u8>> {
    pub object: [u8; 32],
    pub logical_session: [u8; 16],
    pub body: Body,
    pub enqueued_unix_ms: u64,
    pub expires_unix_ms: u64,
    pub progress: Option<NativeSendProgressV1>,
}

/// Borrow the current object's bytes at admission. Storage owners can
/// retain an existing durable reference indexed by the object ID. Restore
/// supplies the resolved bytes through the owned checkpoint type.
pub type NativeSendEnqueueV1<'a> = NativeSendCheckpointV1<&'a [u8]>;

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
}

impl<'a> NativeSendEnqueueV1<'a> {
    pub(crate) fn staged(
        body: &'a OutgoingMessage,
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
            body: body.body_bytes(),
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

    /// Before packets are sent, commit a reference to the existing durable
    /// payload and its original deadline, or admit a new payload through the
    /// existing product storage owner. Return success only once the reference
    /// resolves durably. A completed ID must not recreate pending work.
    fn commit_enqueue(&mut self, scope: [u8; 32], pending: &NativeSendEnqueueV1<'_>) -> Result<()>;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::novorudp::fragments::FragmentProfile;

    #[test]
    fn enqueue_borrows_the_existing_object_buffer() -> Result<()> {
        let size = 1024 * 1024;
        let body = OutgoingMessage::with_profile(
            [1; 32],
            vec![7; size],
            size,
            FragmentProfile::NativeUdpV2,
        )?;
        let staged = NativeSendEnqueueV1::staged(&body, [2; 16], 1000, Duration::from_secs(1))?;
        assert_eq!(staged.body.len(), size);
        assert!(std::ptr::eq(staged.body, body.body_bytes()));
        assert_eq!(staged.object, body.id());
        assert_eq!(staged.expires_unix_ms, 2000);
        Ok(())
    }
}
