//! Opt-in bounded qualification evidence, flushed outside timed work.
use super::*;
use std::io::Write;

struct Reservation {
    unix_us: u128,
    height: u64,
    round: u64,
    fragment: Hash,
    reserved_mask: u64,
    repair_peer: Option<usize>,
    commands: Vec<Hash>,
}

impl AdmissionState {
    // Local queue reservation only. The offer is about to be retired, so move
    // its ordered IDs without copying or hashing the signed inputs again.
    pub(in super::super) fn trace_reservation(
        &mut self,
        height: u64,
        round: u64,
        fragment: Hash,
        reserved_mask: u64,
        offer: &mut GossipOffer,
    ) {
        let trace = &mut self.trace;
        if !trace.enabled() || offer.hashes.is_empty() {
            return;
        }
        if offer.hashes.len() > MAX_POOL - trace.object_rows {
            trace.object_dropped += offer.hashes.len();
            return;
        }
        trace.object_rows += offer.hashes.len();
        trace.objects.push(Reservation {
            unix_us: unix_us(),
            height,
            round,
            fragment,
            reserved_mask,
            repair_peer: offer.repair_peer,
            commands: std::mem::take(&mut offer.hashes),
        });
    }
}

fn unix_us() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
}

#[derive(Default)]
pub(super) struct Trace {
    path: std::sync::OnceLock<Option<std::path::PathBuf>>,
    rows: Vec<(
        u128,
        u64,
        u64,
        Option<TransactionOrigin>,
        Option<Hash>,
        &'static str,
    )>,
    dropped: usize,
    objects: Vec<Reservation>,
    object_rows: usize,
    object_dropped: usize,
}
impl Trace {
    pub(super) fn enabled(&self) -> bool {
        self.path
            .get_or_init(|| std::env::var_os("NOVOVM_NUAP_TRACE").map(Into::into))
            .is_some()
    }
    pub(super) fn record(
        &mut self,
        h: u64,
        r: u64,
        origin: Option<TransactionOrigin>,
        id: Option<Hash>,
        kind: &'static str,
    ) {
        if self.rows.len() >= MAX_POOL {
            self.dropped += 1;
            return;
        }
        self.rows.push((unix_us(), h, r, origin, id, kind));
    }
    fn flush(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(path)?);
        writeln!(out, "unix_us,height,round,source,command,event")?;
        for (us, h, r, src, id, event) in &self.rows {
            let key = id.as_ref().map(|v| hex(v)).unwrap_or_default();
            writeln!(out, "{us},{h},{r},{src:?},{key},{event}")?;
        }
        writeln!(out, "# dropped={}", self.dropped)?;
        out.flush()?;
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(
            path.with_extension("objects.csv"),
        )?);
        writeln!(
            out,
            "unix_us,height,round,fragment,reserved_mask,repair_peer,position,command"
        )?;
        for row in &self.objects {
            let fragment = hex(&row.fragment);
            let peer = row.repair_peer.map(|v| v.to_string()).unwrap_or_default();
            for (position, command) in row.commands.iter().enumerate() {
                writeln!(
                    out,
                    "{},{},{},{fragment},{},{peer},{position},{}",
                    row.unix_us,
                    row.height,
                    row.round,
                    row.reserved_mask,
                    hex(command)
                )?;
            }
        }
        writeln!(out, "# dropped={}", self.object_dropped)?;
        out.flush()
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        if let Some(Some(path)) = self.path.get() {
            if let Err(e) = self.flush(path) {
                eprintln!("NUAP trace incomplete: {e}");
            }
        }
    }
}
