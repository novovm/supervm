//! Opt-in bounded qualification evidence, flushed outside timed work.
use super::*;
use std::io::Write;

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
        let us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros();
        self.rows.push((us, h, r, origin, id, kind));
    }
    fn flush(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(path)?);
        writeln!(out, "unix_us,height,round,source,command,event")?;
        for (us, h, r, src, id, event) in &self.rows {
            let key = id.as_ref().map(|v| hex(v)).unwrap_or_default();
            writeln!(out, "{us},{h},{r},{src:?},{key},{event}")?;
        }
        writeln!(out, "# dropped={}", self.dropped)?;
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
