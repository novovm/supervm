//! Fixed counters on the owning thread. Only format labels at snapshot time.
use novovm_network::novorudp::diagnostics::{NativeRejectCountsV1, NativeRejectReasonV1::*};
use serde_json::{json, Value};
#[derive(Default, serde::Serialize)]
pub(super) struct Counts {
    #[serde(skip)]
    transport: NativeRejectCountsV1,
    #[serde(skip)]
    pub(super) link_total: u64,
    pub(super) application_receive: u64,
    pub(super) network_time: u64,
    pub(super) peer_receive: u64,
    pub(super) future_declined: u64,
    pub(super) body_admission: u64,
    pub(super) pull_session: u64,
    pub(super) unsupported: u64,
    pub(super) future_invalid: u64,
    pub(super) proposal: u64,
    pub(super) vote: u64,
    pub(super) decision: u64,
    pub(super) far_round_witness: u64,
    pub(super) probe_disabled: u64,
    pub(super) probe_integrity_or_time: u64,
    pub(super) peer_time: u64,
    pub(super) archive_context: u64,
    pub(super) archive_parent: u64,
    pub(super) query_receive: u64,
    pub(super) reference_admission: u64,
    pub(super) reference_conflict: u64,
    pub(super) reference_body: u64,
}
impl Counts {
    pub(super) fn record(&mut self, total: &mut u64, select: impl FnOnce(&mut Self) -> &mut u64) {
        let v = select(self);
        *v = v.saturating_add(1);
        *total = total.saturating_add(1);
    }
    pub(super) fn link(&mut self, total: &mut u64, n: u64, reasons: NativeRejectCountsV1) {
        self.transport.merge(reasons);
        self.link_total = self.link_total.saturating_add(n);
        *total = total.saturating_add(n);
    }
    pub(super) fn snapshot(&self, total: u64) -> Value {
        let lifecycle = json!(self);
        let local = lifecycle
            .as_object()
            .unwrap()
            .values()
            .fold(0u64, |sum, v| sum.saturating_add(v.as_u64().unwrap()));
        let mut link = json!({});
        for reason in [
            WireBudget,
            Oversize,
            Handshake,
            UnknownSource,
            NoSession,
            SecureRoute,
            SecureNonce,
            SecureReplay,
            SecureAuthentication,
            WireOrFrame,
            StreamDenied,
            OpenOther,
            UnknownStream,
            AckShort,
            ObjectAck,
            ObjectFragment,
        ] {
            let count = self.transport.counts[reason as usize];
            if count > 0 {
                link[format!("{reason:?}")] = json!(count);
            }
        }
        json!({"total":total,"link_total":self.link_total,"link":link,"handshake_detail":self.transport.handshake,"lifecycle":lifecycle,
"balanced":self.link_total==self.transport.total() && local.saturating_add(self.link_total)==total})
    }
}
#[test]
fn rejection_counts_reconcile_without_double_counting() {
    let mut c = Counts::default();
    let mut n = 0;
    let mut link = NativeRejectCountsV1::default();
    link.record(SecureReplay);
    link.record(Handshake);
    c.link(&mut n, 2, link);
    c.record(&mut n, |r| &mut r.proposal);
    let s = c.snapshot(n);
    assert_eq!(n, 3);
    assert_eq!(s["balanced"], true);
    assert_eq!(s["link"]["SecureReplay"], 1);
    assert_eq!(s["lifecycle"]["proposal"], 1);
    c.link(&mut n, 1, Default::default());
    assert_eq!(c.snapshot(n)["balanced"], false);
}
