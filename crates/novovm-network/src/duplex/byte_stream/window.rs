use super::{
    Duration, Instant, RELAY_BYTE_STREAM_CHUNK_BYTES_V1 as CHUNK,
    RELAY_BYTE_STREAM_QUEUE_BYTES_V1 as INITIAL,
};
use crate::duplex::product_relay::PRODUCT_RELAY_DELIVERY_WINDOW_V1;

use crate::duplex::product_relay_client::{
    PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_BYTES_V1 as BYTE_BUDGET,
    PRODUCT_RELAY_CLIENT_FORWARD_OUTCOME_PENDING_EVENTS_V1 as EVENTS,
};

// Reserve space for a complete inbound v1 flight and control event. Outbound
// forwarding tickets are independent of the daemon's unconsumed-delivery cap.
pub(super) const STREAM_DEPTH: usize = EVENTS - PRODUCT_RELAY_DELIVERY_WINDOW_V1 as usize - 1;
const CEILING: usize = STREAM_DEPTH * CHUNK;
const _: () = assert!(CEILING * super::RELAY_BYTE_STREAM_MAX_OWNERS_V1 <= BYTE_BUDGET);

// Return existing v1 credits earlier when the reader drains the queue.
// A stalled reader retains bounded backpressure. Never grant extra wire credit.
pub(super) fn credit_batch(buffered: usize) -> u64 {
    let half = PRODUCT_RELAY_DELIVERY_WINDOW_V1 / 2;
    let minimum = half.div_ceil(INITIAL as u64 / CHUNK as u64);
    minimum + (half - minimum) * buffered.min(INITIAL) as u64 / INITIAL as u64
}

#[derive(Debug, Clone, Copy)]
pub struct RelayForwardMetricsV1 {
    pub send_limit_bytes: usize,
    pub peak_limit_bytes: usize,
    pub accepted_frames: u64,
    pub total_forward_time: Duration,
    pub last_forward_time: Duration,
    pub max_forward_time: Duration,
    pub queued_by_relay: u64,
}

pub(super) struct SendWindow {
    stats: RelayForwardMetricsV1,
    start: Option<Instant>,
    accepted: usize,
    base: Duration,
    saturated: bool,
}

impl Default for SendWindow {
    fn default() -> Self {
        Self {
            stats: RelayForwardMetricsV1 {
                send_limit_bytes: INITIAL,
                peak_limit_bytes: INITIAL,
                accepted_frames: 0,
                total_forward_time: Duration::ZERO,
                last_forward_time: Duration::ZERO,
                max_forward_time: Duration::ZERO,
                queued_by_relay: 0,
            },
            start: None,
            accepted: 0,
            base: Duration::MAX,
            saturated: false,
        }
    }
}

impl SendWindow {
    pub(super) fn metrics(&self) -> RelayForwardMetricsV1 {
        self.stats
    }

    pub(super) fn available(&self, outstanding: usize) -> usize {
        // Shrinking must never discard a byte or free unacknowledged credit.
        self.stats.send_limit_bytes.saturating_sub(outstanding)
    }

    pub(super) fn observe(
        &mut self,
        now: Instant,
        rtt: Duration,
        bytes: usize,
        occupied: usize,
        forwarded: bool,
    ) {
        let s = &mut self.stats;
        s.accepted_frames = s.accepted_frames.saturating_add(1);
        s.total_forward_time = s.total_forward_time.saturating_add(rtt);
        s.max_forward_time = s.max_forward_time.max(rtt);
        s.last_forward_time = rtt;
        let limit = s.send_limit_bytes;
        if !forwarded {
            s.queued_by_relay = s.queued_by_relay.saturating_add(1);
            s.send_limit_bytes = (limit / 2).max(CHUNK);
            self.start = None;
            self.accepted = 0;
            self.saturated = false;
            self.base = Duration::MAX;
            return;
        }
        let rtt = rtt.max(Duration::from_nanos(1));
        let elapsed = now.duration_since(*self.start.get_or_insert_with(|| now - rtt));
        self.base = self.base.min(rtt);
        self.saturated |= occupied >= limit;
        self.accepted = self.accepted.saturating_add(bytes);
        // Accumulate a complete flight. A burst of coalesced outcomes must
        // not be interpreted as independent instantaneous bandwidth samples.
        if self.accepted < limit && occupied > bytes {
            return;
        }
        let period = elapsed.max(rtt);
        let bdp = (self.accepted as u128 * self.base.as_nanos() / period.as_nanos())
            .min(CEILING as u128) as usize;
        if self.saturated {
            // Probe up to one additional BDP per round. A growing queue
            // delay reduces the target instead of allocating more memory.
            let target = (2 * bdp).clamp(INITIAL, CEILING);
            s.send_limit_bytes = target.min(limit * 2);
        } else if occupied <= bytes {
            s.send_limit_bytes = limit.min(INITIAL);
        }
        s.peak_limit_bytes = s.peak_limit_bytes.max(s.send_limit_bytes);
        self.start = (occupied > bytes).then_some(now);
        self.accepted = 0;
        self.saturated = false;
        self.base = Duration::MAX;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pressure_probes_credit_and_backpressure_preserves_outstanding() {
        let mut w = SendWindow::default();
        let rtt = Duration::from_millis(317);
        let mut now = Instant::now();
        for _ in 0..4 {
            let limit = w.metrics().send_limit_bytes;
            now += rtt;
            for i in 0..limit.div_ceil(CHUNK) {
                w.observe(now, rtt, CHUNK, limit - i * CHUNK, true);
            }
        }
        assert_eq!(w.metrics().send_limit_bytes, CEILING);
        w.observe(now, rtt, CHUNK, CEILING, false);
        assert_eq!(w.available(CEILING), 0);
        assert_eq!(w.metrics().send_limit_bytes, CEILING / 2);
        assert_eq!(w.metrics().queued_by_relay, 1);
        assert_eq!(
            w.metrics().total_forward_time,
            rtt * w.metrics().accepted_frames as u32
        );
    }
    #[test]
    fn receive_pressure_bounds_watermark_batch() {
        let half = PRODUCT_RELAY_DELIVERY_WINDOW_V1 / 2;
        assert!(credit_batch(0) > 0);
        assert!(credit_batch(0) < credit_batch(INITIAL / 2));
        assert!(credit_batch(INITIAL / 2) < half);
        assert_eq!(credit_batch(usize::MAX), half);
    }
    #[test]
    fn sparse_writes_and_slow_delivery_do_not_expand() {
        let mut w = SendWindow::default();
        let mut now = Instant::now();
        let rtt = Duration::from_millis(5);
        for _ in 0..30 {
            now += rtt;
            w.observe(now, rtt, 1, 1, true);
        }
        for _ in 0..INITIAL / CHUNK {
            now += rtt * 4;
            w.observe(now, rtt, CHUNK, INITIAL, true);
        }
        assert_eq!(w.metrics().peak_limit_bytes, INITIAL);
    }
}
