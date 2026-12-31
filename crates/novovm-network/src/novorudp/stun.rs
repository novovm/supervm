//! Opportunistic RFC 8489 Binding for private rendezvous only. No directory
//! authority, stable identifier, credential, or application bytes on the wire.
use crate::endpoint_observation::is_public_observed_endpoint_v2 as public;
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
/// Give a recent same-family local binding one chance to retain its port across
/// an owner restart. Never use a remote port as a local preference or
/// override an explicit bind. The caller still owns interface selection,
/// STUN and authentication; this conveys no mapping or peer authority.
pub fn bind_after_restart<T>(
    bind: SocketAddr,
    previous_local_port: Option<u16>,
    mut open: impl FnMut(SocketAddr) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if let Some(port) = previous_local_port.filter(|p| *p >= 1024 && bind.port() == 0) {
        let mut preferred = bind;
        preferred.set_port(port);
        match open(preferred) {
            Err(error)
                if error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                    )
                }) => {}
            result => return result,
        }
    }
    open(bind)
}

async fn resolve(name: &'static str, ipv4: bool) -> Option<SocketAddr> {
    tokio::net::lookup_host(name)
        .await
        .ok()?
        .find(|a| a.is_ipv4() == ipv4 && public(*a))
}

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const LIFE: Duration = Duration::from_secs(15);
const WINDOW: Duration = Duration::from_millis(800);
const DEFAULTS: &str = include_str!("stun-services.txt");

fn binding() -> [u8; 20] {
    let mut b = [0; 20];
    b[1] = 1;
    b[4..8].copy_from_slice(&COOKIE);
    b[8..].copy_from_slice(&rand::random::<[u8; 12]>());
    b
}

fn mapped(reply: &[u8], request: &[u8; 20]) -> Option<SocketAddr> {
    if reply.len() < 20
        || reply[..2] != [1, 1]
        || reply[4..20] != request[4..]
        || usize::from(u16::from_be_bytes([reply[2], reply[3]])) + 20 != reply.len()
    {
        return None;
    }
    let mut body = &reply[20..];
    let mut found = None;
    while !body.is_empty() {
        let header = body.get(..4)?;
        let len = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let v = body.get(4..4 + len)?;
        body = body.get(4 + len.next_multiple_of(4)..)?;
        if header[..2] != [0, 0x20] {
            continue;
        }
        if found.is_some() || v.first() != Some(&0) {
            return None;
        }
        let port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]) ^ 0x2112;
        let mut bytes = [0u8; 16];
        match (v[1], len) {
            (1, 8) | (2, 20) => {}
            _ => return None,
        }
        for (i, x) in v[4..].iter().enumerate() {
            bytes[i] = x ^ request[4 + i];
        }
        let ip = if len == 8 {
            IpAddr::from(<[u8; 4]>::try_from(&bytes[..4]).ok()?)
        } else {
            IpAddr::from(bytes)
        };
        found = Some(SocketAddr::new(ip, port));
    }
    found.filter(|a| public(*a))
}

#[derive(Default)]
struct State {
    requested: bool,
    fresh_request: Option<Instant>,
    hint: Option<(SocketAddr, Instant)>,
    punch: Option<SocketAddr>,
    last: Option<Instant>,
}
/// One handle per UDP owner. Only its receiver can populate a mapping.
#[derive(Default, Clone)]
pub struct Mapping(
    Arc<Mutex<State>>,
    Arc<std::sync::atomic::AtomicBool>,
    Arc<tokio::sync::Notify>,
);
impl Mapping {
    /// One bounded refresh on the listener's original socket. Only a new
    /// response can satisfy this request, never the previous cached address.
    pub async fn refresh_return_once(&self, addr: SocketAddr) -> Option<SocketAddr> {
        if !public(addr) || addr.port() < 1024 {
            return None;
        }
        self.refresh_local_candidate().await?;
        self.return_once(addr)
    }

    /// Refresh the mapping on the active link without scheduling another
    /// punch. The authenticated control exchange owns the remote response.
    pub async fn refresh_local_candidate(&self) -> Option<SocketAddr> {
        let done = self.2.notified();
        tokio::pin!(done);
        done.as_mut().enable();
        let start = Instant::now();
        {
            let mut state = self.0.lock().ok()?;
            if [state.last, state.fresh_request]
                .into_iter()
                .flatten()
                .any(|at| start.saturating_duration_since(at) < Duration::from_secs(2))
            {
                return None;
            }
            state.fresh_request = Some(start);
            state.requested = true;
            self.1.store(true, std::sync::atomic::Ordering::Release);
        }
        tokio::time::timeout(WINDOW, done).await.ok()?;
        if self.0.lock().ok()?.hint?.1 < start {
            return None;
        }
        self.candidate()
    }

    // A mapping belongs to the bound socket, never to its replacement.
    pub(crate) fn reset_for_rebind(&self) -> anyhow::Result<()> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("mapping lock unavailable"))?;
        // Keep request and punch rate limits across interface changes.
        state.hint = None;
        state.punch = None;
        state.requested = true;
        self.1.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub fn request(&self) {
        if let Ok(mut s) = self.0.lock() {
            s.requested = true;
            self.1.store(true, std::sync::atomic::Ordering::Release);
        }
    }
    pub fn candidate(&self) -> Option<SocketAddr> {
        let (addr, at) = self.0.lock().ok()?.hint?;
        (at.elapsed() < LIFE).then_some(addr)
    }
    /// Called only after peer authorization. One small return datagram,
    /// no retries or allocation of peer state for an unverified address.
    pub fn return_once(&self, addr: SocketAddr) -> Option<SocketAddr> {
        let own = self.candidate()?;
        if !public(addr)
            || addr.port() < 1024
            || addr.ip() == own.ip()
            || addr.is_ipv4() != own.is_ipv4()
        {
            return None;
        }
        let mut s = self.0.lock().ok()?;
        if s.last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return None;
        }
        s.punch = Some(addr);
        s.last = Some(Instant::now());
        self.1.store(true, std::sync::atomic::Ordering::Release);
        Some(own)
    }
}

#[derive(Clone, Copy)]
struct Score {
    due: Instant,
    rtt: Option<Duration>,
    failures: u32,
}
// No addresses or identities are retained. Only release-provided names
// can populate the bounded, process-local preference table.
static SCORES: Mutex<std::collections::BTreeMap<(&'static str, bool), Score>> =
    Mutex::new(std::collections::BTreeMap::new());
struct Server {
    name: &'static str,
    score: Score,
    attempted: bool,
}
struct Flight {
    index: usize,
    dns: oneshot::Receiver<Option<SocketAddr>>,
    sent: Option<SocketAddr>,
    start: Instant,
    wire: [u8; 20],
}
pub(crate) struct Bindings {
    handle: Mapping,
    servers: Vec<Server>,
    flights: Vec<Flight>,
    late: Vec<(SocketAddr, [u8; 20], Instant)>,
    active: bool,
    ipv4: bool,
    wake: Arc<tokio::sync::Notify>,
    pub(crate) runtime: Option<tokio::runtime::Handle>,
}
impl Bindings {
    pub(crate) fn new(handle: Mapping, ipv4: bool) -> Self {
        let now = Instant::now();
        let scores = SCORES.lock().ok();
        let servers = DEFAULTS
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| {
                let score = scores
                    .as_ref()
                    .and_then(|s| s.get(&(name, ipv4)))
                    .copied()
                    .unwrap_or(Score {
                        due: now,
                        rtt: None,
                        failures: 0,
                    });
                Server {
                    name,
                    score,
                    attempted: false,
                }
            })
            .collect();
        Self {
            handle,
            servers,
            flights: Vec::new(),
            late: Vec::new(),
            active: false,
            ipv4,
            wake: Arc::default(),
            runtime: None,
        }
    }
    fn record(&mut self, i: usize, now: Instant, rtt: Option<Duration>) {
        let server = &mut self.servers[i];
        let s = &mut server.score;
        if let Some(elapsed) = rtt {
            s.rtt = Some(elapsed);
            s.failures = 0;
            s.due = now;
        } else {
            s.failures = (s.failures + 1).min(6);
            s.due = now + Duration::from_secs(1 << s.failures);
        }
        if let Ok(mut scores) = SCORES.lock() {
            scores.insert((server.name, self.ipv4), *s);
        }
    }
    fn deadline(&self) -> Option<Instant> {
        let first = self.flights.first()?;
        let mut due = first.start + WINDOW;
        // One outstanding primary and at most one hedge. No full-list fanout.
        if self.flights.len() == 1
            && self
                .servers
                .iter()
                .any(|s| !s.attempted && s.score.due <= first.start)
        {
            let delay = self.servers[first.index]
                .score
                .rtt
                .unwrap_or(Duration::from_millis(120));
            due = first.start + delay.clamp(Duration::from_millis(60), Duration::from_millis(200));
        }
        Some(due)
    }
    pub(crate) fn poll(&mut self, now: Instant, mut send: impl FnMut(SocketAddr, &[u8]) -> bool) {
        // An idle native endpoint need not lock shared state on each pump.
        if !self.active
            && (!self.handle.1.load(std::sync::atomic::Ordering::Acquire)
                || !self
                    .handle
                    .1
                    .swap(false, std::sync::atomic::Ordering::AcqRel))
        {
            return;
        }
        let punch = {
            let Ok(mut s) = self.handle.0.lock() else {
                return;
            };
            if std::mem::take(&mut s.requested)
                && !self.active
                && s.hint.is_none_or(|(_, at)| {
                    now.saturating_duration_since(at) > LIFE / 2
                        || s.fresh_request.is_some_and(|requested| requested > at)
                })
            {
                self.active = true;
                for server in &mut self.servers {
                    server.attempted = false;
                }
            }
            s.punch.take().filter(|_| {
                s.last
                    .is_some_and(|t| now.saturating_duration_since(t) < WINDOW)
            })
        };
        if let Some(addr) = punch {
            send(addr, b"NVRPATH1");
        }
        if !self.active {
            return;
        }
        for i in (0..self.flights.len()).rev() {
            let f = &mut self.flights[i];
            if now.saturating_duration_since(f.start) < WINDOW {
                if f.sent.is_some() {
                    continue;
                }
                match f.dns.try_recv() {
                    Ok(Some(addr)) if send(addr, &f.wire) => {
                        f.sent = Some(addr);
                        continue;
                    }
                    Err(oneshot::error::TryRecvError::Empty) => continue,
                    _ => {}
                }
            }
            let failed = self.flights.remove(i);
            self.record(failed.index, now, None);
        }
        if self.deadline().is_some_and(|due| now < due) {
            return;
        }
        let Some((index, s)) = self
            .servers
            .iter_mut()
            .enumerate()
            .filter(|(_, s)| !s.attempted && s.score.due <= now)
            .min_by_key(|(_, s)| (s.score.failures, s.score.rtt.unwrap_or(WINDOW)))
        else {
            self.active = !self.flights.is_empty();
            return;
        };
        let Some(runtime) = self
            .runtime
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
        else {
            self.active = false;
            return;
        };
        s.attempted = true;
        let (tx, dns) = oneshot::channel();
        let ipv4 = self.ipv4;
        let name = s.name;
        let wake = self.wake.clone();
        runtime.spawn(async move {
            let addr = tokio::time::timeout(WINDOW, resolve(name, ipv4))
                .await
                .ok()
                .flatten();
            let _ = tx.send(addr);
            wake.notify_one();
        });
        self.flights.push(Flight {
            index,
            dns,
            sent: None,
            start: now,
            wire: binding(),
        });
    }
    pub(crate) fn receive(&mut self, src: SocketAddr, bytes: &[u8], now: Instant) -> bool {
        // Another reflector may already have replied while the first
        // result was travelling over the authenticated carrier. Consume
        // only the exact outstanding transaction, once, without ever
        // updating the chosen mapping, lease, or authentication state.
        if !self.late.is_empty() {
            self.late
                .retain(|(_, _, sent)| now.saturating_duration_since(*sent) < LIFE);
            if let Some(i) = self.late.iter().position(|(source, request, _)| {
                src == *source && mapped(bytes, request).is_some_and(|a| a.is_ipv4() == self.ipv4)
            }) {
                self.late.swap_remove(i);
                return true;
            }
        }
        let Some((index, start, addr)) = self.flights.iter().find_map(|f| {
            if f.sent != Some(src) || now.saturating_duration_since(f.start) >= WINDOW {
                return None;
            }
            let addr = mapped(bytes, &f.wire).filter(|a| a.is_ipv4() == self.ipv4)?;
            Some((f.index, f.start, addr))
        }) else {
            return false;
        };
        self.record(index, now, Some(now.saturating_duration_since(start)));
        if let Ok(mut s) = self.handle.0.lock() {
            s.hint = Some((addr, now));
            if s.fresh_request.is_some_and(|at| start >= at) {
                self.handle.2.notify_waiters();
            }
        }
        self.late = self
            .flights
            .iter()
            .filter(|f| f.index != index)
            .filter_map(|f| Some((f.sent?, f.wire, f.start)))
            .collect();
        self.flights.clear();
        self.active = false;
        true
    }
}

/// Keep the retired socket bound while negotiating a replacement. A delayed
/// packet for the old session must never enter the new unauthenticated flight.
/// The caller supplies the platform-specific physical interface binding.
pub async fn replace_paired_path(
    retired: &std::net::UdpSocket,
    bind: impl FnOnce() -> std::io::Result<std::net::UdpSocket>,
    control: &tokio::sync::mpsc::Sender<(SocketAddr, Instant, oneshot::Sender<Option<SocketAddr>>)>,
) -> Option<(std::net::UdpSocket, SocketAddr, Instant, Handoff)> {
    let fresh = bind().ok()?;
    let local = fresh.local_addr().ok()?;
    if !local.is_ipv4() || local.port() == retired.local_addr().ok()?.port() {
        return None;
    }
    fresh.set_nonblocking(true).ok()?;
    let (peer, at, handoff) = refresh_paired_path(&fresh, control).await?;
    Some((fresh, peer, at, handoff))
}

/// Exchange a fresh private tuple on an already authenticated stream.
/// Neither a directory lookup nor an old mapping can satisfy this handoff.
pub async fn refresh_paired_path(
    socket: &std::net::UdpSocket,
    control: &tokio::sync::mpsc::Sender<(SocketAddr, Instant, oneshot::Sender<Option<SocketAddr>>)>,
) -> Option<(SocketAddr, Instant, Handoff)> {
    let (own, handoff) = before_handshake_with_handoff(socket).await?;
    let at = Instant::now();
    let (tx, rx) = oneshot::channel();
    control.try_send((own, at, tx)).ok()?;
    let ttl = Duration::from_secs(15);
    let addr = tokio::time::timeout(ttl, rx).await.ok()?.ok()??;
    (at.elapsed() < ttl
        && addr.is_ipv4()
        && addr.ip() != own.ip()
        && addr.port() >= 1024
        && public(addr))
    .then_some((addr, at, handoff))
}

/// Opaque remainder of a single binding race. No further requests are scheduled.
pub struct Handoff(pub(crate) SocketAddr, pub(crate) Bindings);

impl Handoff {
    /// Share only the measurement handle. The endpoint that accepts this
    /// handoff retains the socket, outstanding transactions and sole reader.
    pub(crate) fn mapping(&self) -> Mapping {
        self.1.handle.clone()
    }
}

/// Sole reader before the socket passes to NativeEndpoint. No additional
/// port, listener, polling timer or registration. Drop cancels the race.
pub async fn before_handshake(socket: &std::net::UdpSocket) -> Option<SocketAddr> {
    before_handshake_with_handoff(socket)
        .await
        .map(|(addr, _)| addr)
}

pub async fn before_handshake_with_handoff(
    socket: &std::net::UdpSocket,
) -> Option<(SocketAddr, Handoff)> {
    let local = socket.local_addr().ok()?;
    let ipv4 = local.is_ipv4();
    socket.set_nonblocking(true).ok()?;
    let udp = tokio::net::UdpSocket::from_std(socket.try_clone().ok()?).ok()?;
    let mut buf = [0; 1500];
    let handle = Mapping::default();
    handle.request();
    let mut bindings = Bindings::new(handle.clone(), ipv4);
    loop {
        bindings.poll(Instant::now(), |addr, wire| {
            socket.send_to(wire, addr).ok() == Some(wire.len())
        });
        let due = bindings.deadline()?;
        tokio::select! {
            _=bindings.wake.notified()=>{},
            _=tokio::time::sleep_until(due.into())=>{},
            packet=udp.recv_from(&mut buf)=>{
                let (n,src)=packet.ok()?;
                if bindings.receive(src,&buf[..n],Instant::now()){
                    return Some((handle.candidate()?, Handoff(local, bindings)))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_prefers_free_local_socket_and_never_takes_over_busy_port() -> anyhow::Result<()> {
        for local in ["127.0.0.1:0", "[::1]:0"] {
            check_restart(local.parse()?)?;
        }
        Ok(())
    }

    fn check_restart(local: SocketAddr) -> anyhow::Result<()> {
        let open = |addr| Ok(std::net::UdpSocket::bind(addr)?);
        let old = bind_after_restart(local, None, open)?;
        let port = old.local_addr()?.port();
        let another = bind_after_restart(local, Some(port), open)?;
        assert_ne!(another.local_addr()?.port(), port);
        assert!(bind_after_restart(old.local_addr()?, Some(port), open).is_err());
        drop(old);
        let restored = bind_after_restart(local, Some(port), open)?;
        assert_eq!(restored.local_addr()?.port(), port);
        Ok(())
    }

    #[test]
    fn replacement_cannot_reuse_a_previous_mapping() -> anyhow::Result<()> {
        let handle = Mapping::default();
        let now = Instant::now();
        let mapped = "8.8.8.8:40000".parse()?;
        {
            let mut state = handle.0.lock().unwrap();
            state.hint = Some((mapped, now));
            state.punch = Some(mapped);
            state.last = Some(now);
            state.fresh_request = Some(now);
        }
        handle.reset_for_rebind()?;
        assert!(handle.candidate().is_none());
        let state = handle.0.lock().unwrap();
        assert!(state.punch.is_none() && state.requested);
        assert_eq!((state.last, state.fresh_request), (Some(now), Some(now)));
        Ok(())
    }

    #[tokio::test]
    async fn replacement_rejects_retired_socket_before_sending() {
        let old = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        assert!(replace_paired_path(&old, || old.try_clone(), &tx)
            .await
            .is_none());
        assert!(rx.try_recv().is_err());
        assert!(std::net::UdpSocket::bind(old.local_addr().unwrap()).is_err());
    }
    #[tokio::test]
    async fn stun_refresh_requires_a_fresh_reply_and_rate_limits_duplicate_requests() {
        let mapping = Mapping::default();
        let peer = "1.1.1.1:3478".parse().unwrap();
        let addr = "8.8.8.8:5000".parse().unwrap();
        mapping.0.lock().unwrap().hint = Some((addr, Instant::now()));
        let refresh = mapping.refresh_return_once(peer);
        tokio::pin!(refresh);
        tokio::select! {
            biased;
            _ = &mut refresh => panic!("cached result used as a fresh mapping"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(mapping.refresh_return_once(peer).await, None);
        assert!(mapping.0.lock().unwrap().punch.is_none());
        mapping.0.lock().unwrap().hint = Some((addr, Instant::now()));
        mapping.2.notify_waiters();
        assert_eq!(refresh.await, Some(addr));
        assert_eq!(mapping.0.lock().unwrap().punch, Some(peer));
    }

    #[test]
    fn stun_requires_matching_transaction_source_and_public_mapping() {
        let request = binding();
        let mut reply = request.to_vec();
        reply[0] = 1;
        reply[3] = 12;
        reply.extend_from_slice(&[0, 32, 0, 8, 0, 1, 0x32, 0x9a, 0x29, 0x1a, 0xac, 0x4a]);
        let source = "1.1.1.1:3478".parse().unwrap();
        let h = Mapping::default();
        let mut b = Bindings::new(h.clone(), true);
        let now = Instant::now();
        b.flights.push(Flight {
            index: 1,
            dns: oneshot::channel().1,
            sent: Some(source),
            start: now,
            wire: binding(),
        });
        let other = b.flights[0].wire;
        assert!(b.deadline().unwrap() < now + WINDOW);
        b.flights.push(Flight {
            index: 0,
            dns: oneshot::channel().1,
            sent: Some(source),
            start: now,
            wire: request,
        });
        assert!(!b.receive("1.1.1.2:3478".parse().unwrap(), &reply, now));
        reply[8] ^= 1;
        assert!(!b.receive(source, &reply, now));
        reply[8] ^= 1;
        reply[28] ^= 2;
        assert!(!b.receive(source, &reply, now));
        reply[28] ^= 2;
        assert!(b.receive(source, &reply, now));
        assert!(b.flights.is_empty());
        assert_eq!(h.candidate(), Some("8.8.8.8:5000".parse().unwrap()));
        assert!(!b.receive(source, &reply, now));
        reply[8..20].copy_from_slice(&other[8..20]);
        let later = now + WINDOW + WINDOW;
        assert!(!b.receive("1.1.1.2:3478".parse().unwrap(), &reply, later));
        assert!(b.receive(source, &reply, later));
        assert!(!b.receive(source, &reply, later));
        assert_eq!(h.candidate(), Some("8.8.8.8:5000".parse().unwrap()));
        assert_eq!(h.return_once("127.0.0.1:1234".parse().unwrap()), None);
        assert!(h.return_once(source).is_some());
        assert!(h.return_once(source).is_none());
    }
}
