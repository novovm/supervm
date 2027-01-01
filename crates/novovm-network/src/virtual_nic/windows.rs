use super::*;
use crate::{
    native_application::AuthenticatedApplicationPeerV1,
    novorudp::{fragments::OutgoingMessage, object_link::NativeObjectLink},
    product_overlay::SlidingReplayWindowV1,
};
use anyhow::Context;
use std::{io::ErrorKind, os::windows::fs::OpenOptionsExt, sync::Arc, time::Instant};

/// Signed Wintun 0.14.1 amd64. Never load by search path or from the working directory.
fn device(pair: Pair, client: bool) -> Result<tun_rs::SyncDevice> {
    nic_event("adapter-request");
    let ip = if client { pair.client } else { pair.service };
    let name = format!("NOVONET-{}-{}", std::process::id(), ip);
    let interfaces = netdev::get_interfaces();
    ensure!(
        !interfaces.is_empty()
            && interfaces
                .iter()
                .all(|nic| nic.friendly_name.as_deref() != Some(name.as_str())
                    && nic.name != name
                    && nic.ipv4.iter().all(|n| !n.contains(&pair.client)
                        && !n.contains(&pair.service)
                        && u32::from(n.addr()) >> 2 != u32::from(ip) >> 2)),
        "interface or subnet conflict"
    );
    // Managed desktop clients never accept a DLL path from the renderer,
    // the process environment, the profile, or a remote service.
    let path = if pair.managed {
        let root = windows_registry::LOCAL_MACHINE
            .open(r"SOFTWARE\Microsoft\Windows\CurrentVersion")?
            .get_string("ProgramFilesDir")?;
        let base = std::path::Path::new(&root);
        ensure!(base.is_absolute(), "invalid system install root");
        base.join(r"NOVONET\ASAS\Wintun\amd64\wintun.dll")
    } else {
        std::env::current_exe()?
            .parent()
            .context("missing installed runtime")?
            .join("wintun.dll")
    };
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize())
            == "e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce",
        "unexpected Wintun runtime"
    );
    let nic = tun_rs::DeviceBuilder::new()
        .name(name)
        .wintun_file(path.to_str().context("invalid driver path")?.to_owned())
        .ipv4(ip, 30, None)
        .mtu(MTU as u16)
        .enable(true)
        .build_sync()
        .inspect_err(|_| nic_event("driver-failed"))?;
    nic_event("driver-open");
    drop(file);
    Ok(nic)
}

/// Confirm delivery through both kernel interfaces, not merely adapter creation.
/// Both endpoints are local policy. No unauthenticated network input supplies
/// a route. A reply has no application authority and is scoped to this link.
pub(crate) async fn probe(pair: Pair, client: bool, binding: [u8; 32]) -> Result<()> {
    use crate::native_application::PULSE_INTERVAL;
    use tokio::net::UdpSocket;
    let a = (pair.client, pair.client_port);
    let b = (pair.service, pair.service_port);
    let (local, remote) = if client { (a, b) } else { (b, a) };
    nic_event("opening-socket");
    let socket = loop {
        let attempt = async {
            let s = UdpSocket::bind(local).await?;
            s.connect(remote).await?;
            Ok::<_, std::io::Error>(s)
        }
        .await;
        match attempt {
            Ok(socket) => break socket,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::AddrNotAvailable
                        | ErrorKind::NetworkUnreachable
                        | ErrorKind::HostUnreachable
                ) =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };
    // Both hosts initiate traffic on their connected sockets. An unsolicited
    // first packet may be filtered, or arrive before the remote bind.
    let mut frame = [0u8; 34];
    let mut packet = [0u8; 33];
    packet[1..].copy_from_slice(&binding);
    packet[0] = if client { 0 } else { 1 };
    // Open the local UDP flow once. Repeating ready packets faster than
    // the carrier can drain them strands the challenge reply behind them.
    // The service retries its challenge, including after a lost opener.
    if client {
        ensure!(
            socket.send(&packet).await? == packet.len(),
            "short NIC opener"
        );
        nic_event("opener-sent");
    }
    let mut retry = tokio::time::interval(PULSE_INTERVAL / 6);
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    nic_event("bound");
    loop {
        tokio::select! {
            _ = retry.tick(), if !client => {
                ensure!(socket.send(&packet).await? == packet.len(), "short NIC probe");
                nic_event("probe-sent");
            }
            received = socket.recv(&mut frame) => {
                let n = match received {
                    Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused) => continue,
                    result => result?,
                };
                if n != packet.len() || frame[1..n] != binding { continue; }
                match (client, frame[0]) {
                    (true, 1) => {
                        packet[0] = 2;
                        ensure!(socket.send(&packet).await? == n, "short NIC reply");
                        nic_event("challenge-answered");
                        return Ok(());
                    }
                    (false, 2) => {
                        nic_event("reply-received");
                        return Ok(());
                    }
                    (false, 0) => nic_event("peer-ready"),
                    _ => {}
                }
            }
        }
    }
}

fn nic_event(stage: &'static str) {
    crate::native_application::timing::record("application", format_args!("nic-{stage}"));
}

/// Session-scoped. Drop on revoke or any error. Never transfer queued IP packets to another session.
pub struct Adapter {
    nic: tun_rs::SyncDevice,
    peer: AuthenticatedApplicationPeerV1,
    index: usize,
    client: bool,
    pair: Pair,
    next: u64,
    replay: SlidingReplayWindowV1,
    outbound: Option<Arc<OutgoingMessage>>,
    inbound: Option<Vec<u8>>,
}
impl Adapter {
    pub fn open(
        link: &mut NativeObjectLink,
        peer: &AuthenticatedApplicationPeerV1,
        role: Role,
        pair: Pair,
        approved_key: &[u8],
    ) -> Result<Self> {
        ensure!(
            peer.is_current() && peer.authenticates_mldsa65_key(approved_key),
            "NIC device not authorized"
        );
        ensure!(
            link.peer_count() == 1,
            "NIC requires a dedicated authenticated peer"
        );
        let index = link.peer_index(peer.id()).context("unknown NIC peer")?;
        ensure!(
            link.application_session_id(index) == Some(peer.session_id()),
            "stale NIC session"
        );
        let client = role == Role::Client;
        let nic = device(pair, client)?;
        link.claim_application_session(index, STREAM, domain(), role)?;
        Ok(Self {
            nic,
            peer: peer.clone(),
            index,
            client,
            pair,
            next: 1,
            replay: SlidingReplayWindowV1::new(128),
            outbound: None,
            inbound: None,
        })
    }

    /// The transport owner continues polling its normal link. False means wait for readiness.
    pub fn progress(
        &mut self,
        link: &mut NativeObjectLink,
        now: Instant,
        quantum: usize,
        approved_key: &[u8],
    ) -> Result<bool> {
        let sid = self.peer.session_id();
        ensure!(
            self.peer.is_current()
                && self.peer.authenticates_mldsa65_key(approved_key)
                && link.peer_count() == 1
                && link.application_session_id(self.index) == Some(sid)
                && link.peer_id(self.index)? == self.peer.id(),
            "NIC peer retired"
        );
        let mut progress = false;
        if self.inbound.is_none() {
            let (done, busy) = link.poll_complete_with_progress(STREAM, now, quantum)?;
            progress |= busy;
            if let Some(message) = done {
                progress = true;
                if message.peer == self.peer.id() {
                    let bytes = message.chunks.concat();
                    if (HEADER..=LIMIT).contains(&bytes.len())
                        && bytes[..16] == sid
                        && self.pair.permits(&bytes[HEADER..], !self.client)
                        && self
                            .replay
                            .mark_authenticated(u64::from_be_bytes(bytes[16..HEADER].try_into()?))
                    {
                        self.inbound = Some(bytes);
                    }
                }
            }
        }
        if let Some(bytes) = &self.inbound {
            match self.nic.try_send(&bytes[HEADER..]) {
                Ok(n) => {
                    ensure!(n == bytes.len() - HEADER, "short NIC write");
                    if self.next < 16 {
                        nic_event("kernel-injected");
                    }
                    self.inbound = None;
                    progress = true;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        if self.outbound.is_none() {
            let mut packet = [0u8; MTU];
            match self.nic.try_recv(&mut packet) {
                Ok(n) => {
                    progress = true;
                    if self.pair.permits(&packet[..n], self.client) {
                        self.outbound = Some(frame(sid, self.next, &packet[..n])?);
                        self.next = self.next.checked_add(1).context("NIC sequence exhausted")?;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(body) = &self.outbound {
            if link.try_send(self.index, STREAM, body, now)? {
                if self.next < 16 {
                    nic_event("link-queued");
                }
                self.outbound = None;
                progress = true;
            }
        }
        Ok(progress)
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires approved Windows driver installation and an unused private /30"]
fn virtual_nic_windows_udp_roundtrip() -> Result<()> {
    use std::net::UdpSocket;
    let client: Ipv4Addr = std::env::var("NOVONET_TEST_NIC_CLIENT")?.parse()?;
    let service = Ipv4Addr::from(u32::from(client).checked_add(1).context("bad address")?);
    let pair = Pair::test_kernel_pair(client, service)?;
    let nic = device(pair, true)?;
    let start = Instant::now();
    let socket = loop {
        match UdpSocket::bind((client, pair.client_port)) {
            Ok(s) => break s,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e.into()),
        }
    };
    socket.connect((service, pair.service_port))?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    let payload = b"NOVONET-NIC";
    socket.send(payload)?;
    let mut packet = [0; MTU];
    let start = Instant::now();
    loop {
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "no kernel UDP packet"
        );
        match nic.try_recv(&mut packet) {
            Ok(n) if pair.permits(&packet[..n], true) && &packet[28..n] == payload => {
                // Swapping source and destination preserves IP and UDP checksums.
                for i in 12..16 {
                    packet.swap(i, i + 4);
                }
                packet.swap(20, 22);
                packet.swap(21, 23);
                ensure!(pair.permits(&packet[..n], false));
                ensure!(nic.try_send(&packet[..n])? == n);
                break;
            }
            Ok(_) => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e.into()),
        }
    }
    let n = socket.recv(&mut packet)?;
    ensure!(&packet[..n] == payload);
    Ok(())
}
