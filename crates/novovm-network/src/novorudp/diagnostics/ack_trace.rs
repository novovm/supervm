//! Qualification only. One buffer owned by the link and its existing senders.
//! Little endian <8sQQ> magic, row count, dropped; <QQQQIIIIIIHBB> rows.
//! No identity, session bytes, address, original transaction or frame payload.
use super::{io_cost_enabled, Traffic};
use crate::novorudp::{
    NovoRudpAckFrame, NovoRudpTransportFrameKindV0 as Kind, NovoRudpTransportFrameV0 as Frame,
};
use std::{
    collections::BTreeMap,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const INPUT: u64 = u64::from_be_bytes(*b"NVINPUT1");
const BODY: u64 = u64::from_be_bytes(*b"NVBODY01");
const MAX_ROWS: usize = 1 << 20;

#[derive(Default)]
struct Buffer {
    rows: Vec<[u8; 60]>,
    dropped: u64,
    sessions: BTreeMap<[u8; 16], u32>,
}

pub(crate) struct Trace {
    path: PathBuf,
    buffer: Mutex<Buffer>,
}

/// Derived from the validated ACK being sent, not a later receiver snapshot.
#[derive(Clone, Copy, Default)]
pub(crate) struct Window {
    first: u32,
    mask: u64,
    missing: u32,
    total: u32,
    done: bool,
}
impl From<&NovoRudpAckFrame> for Window {
    fn from(ack: &NovoRudpAckFrame) -> Self {
        let first = ack.current_window.map_or(u32::MAX, |w| w.start as u32);
        let mut mask = 0;
        for r in &ack.current_window_missing_ranges {
            let width = r.end_inclusive - r.start + 1;
            mask |= (u64::MAX >> (64 - width)) << (r.start - u64::from(first));
        }
        Self {
            first,
            mask,
            missing: ack.missing_count as u32,
            total: ack.expected_total as u32,
            done: ack.receiver_done,
        }
    }
}

impl Trace {
    pub(crate) fn open(streams: &[u64]) -> Option<Arc<Self>> {
        if !io_cost_enabled() || !streams.iter().any(|&s| matches!(s, INPUT | BODY)) {
            return None;
        }
        let path = PathBuf::from(std::env::var_os("NOVOVM_NUAP_TRACE")?);
        Some(Arc::new(Self {
            path: path.with_extension("ack.bin"),
            buffer: Mutex::default(),
        }))
    }

    pub(crate) fn fragment(&self, peer: usize, frame: &Frame, event: Traffic, bytes: usize) {
        let code = match event {
            Traffic::InitialSent => 1,
            Traffic::RepairSent => 2,
            Traffic::ProbeSent => 3,
            Traffic::FragmentAccepted => 4,
            Traffic::FragmentDuplicate => 5,
            Traffic::FragmentHistory => 6,
            Traffic::FragmentBackpressure => 7,
            Traffic::FragmentRejected => 8,
            _ => return,
        };
        let w = Window {
            first: frame.sequence as u32,
            ..Default::default()
        };
        self.record(peer, frame, code, w, 0, bytes);
    }

    pub(crate) fn sent_ack(&self, peer: usize, frame: &Frame, window: Window) {
        self.record(peer, frame, 9, window, 0, 0);
    }

    pub(crate) fn received_ack(
        &self,
        peer: usize,
        frame: &Frame,
        ack: &NovoRudpAckFrame,
        initial: usize,
        stale: bool,
    ) {
        self.record(
            peer,
            frame,
            if stale { 11 } else { 10 },
            ack.into(),
            initial,
            0,
        );
    }

    fn record(
        &self,
        peer: usize,
        frame: &Frame,
        code: u8,
        w: Window,
        initial: usize,
        bytes: usize,
    ) {
        let stream = match frame.stream_id {
            INPUT => b'I',
            BODY => b'B',
            _ => return,
        };
        let mut b = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if b.rows.len() == MAX_ROWS
            || peer > u32::MAX as usize
            || frame.sequence > u64::from(u32::MAX)
            || bytes > u16::MAX as usize
        {
            b.dropped += 1;
            return;
        }
        let next = b.sessions.len() as u32 + 1;
        let serial = *b.sessions.entry(frame.session_id).or_insert(next);
        let us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        let mut row = [0u8; 60];
        row[0..8].copy_from_slice(&us.to_le_bytes());
        row[8..16].copy_from_slice(&frame.object_id.to_le_bytes());
        row[16..24].copy_from_slice(&frame.ack_epoch.to_le_bytes());
        row[24..32].copy_from_slice(&w.mask.to_le_bytes());
        row[32..36].copy_from_slice(&(peer as u32).to_le_bytes());
        row[36..40].copy_from_slice(&serial.to_le_bytes());
        row[40..44].copy_from_slice(&w.first.to_le_bytes());
        row[44..48].copy_from_slice(&w.missing.to_le_bytes());
        row[48..52].copy_from_slice(&w.total.to_le_bytes());
        row[52..56].copy_from_slice(&(initial as u32).to_le_bytes());
        row[56..58].copy_from_slice(&(bytes as u16).to_le_bytes());
        row[58] = code | (u8::from(w.done || frame.kind == Kind::Repair) << 7);
        row[59] = stream;
        b.rows.push(row);
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let b = self.buffer.get_mut().unwrap_or_else(|e| e.into_inner());
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(&self.path)?);
        out.write_all(b"NVACKT01")?;
        out.write_all(&(b.rows.len() as u64).to_le_bytes())?;
        out.write_all(&b.dropped.to_le_bytes())?;
        out.write_all(b.rows.as_flattened())?;
        out.flush()
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            eprintln!("NUAP fragment trace incomplete: {e}");
        }
    }
}

#[test]
fn trace_preserves_window_edges_and_separates_peers_without_session_bytes() {
    use crate::novorudp::{
        object_ack::encode_object_ack, NovoRudpFrameHeader, NovoRudpFrameKind, NovoRudpRange,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.nuap.ack.bin");
    let trace = Trace {
        path: path.clone(),
        buffer: Mutex::default(),
    };
    let mut ack = NovoRudpAckFrame {
        header: NovoRudpFrameHeader {
            version: 1,
            kind: NovoRudpFrameKind::Ack,
            session_id: [0x81; 16],
            epoch: 1,
            sequence: None,
            window_id: Some(1),
        },
        expected_total: 200,
        receiver_done: false,
        missing_count: 65,
        current_window: Some(NovoRudpRange::new(70, 133)),
        current_window_missing_ranges: vec![NovoRudpRange::new(70, 133)],
    };
    let id = [0x25; 32];
    let frame = encode_object_ack(id, INPUT, &ack).unwrap();
    trace.sent_ack(2, &frame, (&ack).into());
    ack.header.session_id = [0x82; 16];
    ack.current_window_missing_ranges =
        vec![NovoRudpRange::new(70, 70), NovoRudpRange::new(133, 133)];
    ack.missing_count = 3;
    let other = encode_object_ack(id, INPUT, &ack).unwrap();
    trace.received_ack(3, &other, &ack, 135, true);
    let unrelated = encode_object_ack(id, 1, &ack).unwrap();
    trace.sent_ack(3, &unrelated, (&ack).into());
    drop(trace);
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[..8], b"NVACKT01");
    assert_eq!(&bytes[8..16], &2u64.to_le_bytes());
    assert_eq!(bytes.len(), 24 + 2 * 60);
    let (a, b) = bytes[24..].split_at(60);
    assert_eq!(&a[24..32], &u64::MAX.to_le_bytes());
    assert_eq!(&b[24..32], &(1u64 | 1 << 63).to_le_bytes());
    assert_eq!(&a[32..40], &[2, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(&b[32..40], &[3, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(&b[52..56], &135u32.to_le_bytes());
    assert_eq!(&b[58..], &[11, b'I']);
    assert!(!bytes
        .windows(16)
        .any(|s| s == [0x81; 16] || s == [0x82; 16]));
}
