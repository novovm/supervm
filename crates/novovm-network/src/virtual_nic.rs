//! A single private ASAS IPv4 pair on the existing authenticated NOVONET link.
//! This lane never establishes a connection, owns a key or announces a locator.
use crate::novorudp::fragments::ReassemblyLimits;
use crate::novorudp::object_link::{
    NativeApplicationRole as Role, NativeLaneConfig, NativeSendLimits,
};
use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, time::Duration};

pub(crate) const STREAM: u64 = u64::from_be_bytes(*b"NVNIC001");
const MTU: usize = 1400;
const HEADER: usize = 16 + 8;
pub(crate) const LIMIT: usize = MTU + HEADER;

fn domain() -> [u8; 32] {
    Sha256::digest(b"NOVONET/ASAS/ipv4/v1").into()
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn reservation(bytes: usize) -> Result<usize> {
    let available = bytes.saturating_sub(crate::native_application::MAX_WIRE_BYTES);
    ensure!(available >= LIMIT, "no virtual packet reservation");
    // Share proportionally to the two maximum frame sizes, preserving the
    // entire application frame and never allocating a second wire budget.
    Ok((bytes / (crate::native_application::MAX_WIRE_BYTES + LIMIT)) * LIMIT)
}

/// Reserve from the caller's existing budget, before creating the object link.
pub fn lane(bytes: usize, ttl: Duration) -> Result<NativeLaneConfig> {
    ensure!(
        bytes >= LIMIT && !ttl.is_zero(),
        "invalid virtual NIC budget"
    );
    let messages = (bytes / LIMIT).min(4096); // NativeObjectLink protocol ceiling.
    Ok(NativeLaneConfig {
        stream: STREAM,
        domain: domain(),
        receive: ReassemblyLimits {
            max_message_bytes: LIMIT,
            messages,
            bytes,
            peer_messages: messages,
            peer_bytes: bytes,
            ttl,
        },
        send: NativeSendLimits {
            messages,
            bytes,
            peer_messages: messages,
            peer_bytes: bytes,
        },
    })
}

#[derive(Clone, Copy)]
pub struct Pair {
    client: Ipv4Addr,
    service: Ipv4Addr,
    client_port: u16,
    service_port: u16,
}
impl Pair {
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    pub fn local_policy(id: &str) -> Option<Self> {
        // Provisioned on the trusted host only, never via IPC or a peer's locator.
        if std::env::var("NOVONET_ASAS_NIC_PEER_ID").ok()? != id {
            return None;
        }
        let client: std::net::SocketAddrV4 = std::env::var("NOVONET_ASAS_NIC_CLIENT")
            .ok()?
            .parse()
            .ok()?;
        let service: std::net::SocketAddrV4 = std::env::var("NOVONET_ASAS_NIC_SERVICE")
            .ok()?
            .parse()
            .ok()?;
        Self::new(*client.ip(), *service.ip(), client.port(), service.port()).ok()
    }

    /// Both IPs are supplied by the local owner. A remote cannot assign routes.
    pub fn new(
        client: Ipv4Addr,
        service: Ipv4Addr,
        client_port: u16,
        service_port: u16,
    ) -> Result<Self> {
        ensure!(
            client.is_private()
                && u32::from(client) & 3 == 1
                && u32::from(client) + 1 == u32::from(service)
                && client_port != 0
                && service_port != 0,
            "expected a private /30 host pair and two bound UDP ports"
        );
        Ok(Self {
            client,
            service,
            client_port,
            service_port,
        })
    }

    fn permits(&self, packet: &[u8], from_client: bool) -> bool {
        // No IPv4 options, fragments, multicast, other services or forwarding.
        if !(28..=MTU).contains(&packet.len())
            || packet[0] != 0x45
            || packet[9] != 17
            || packet[8] == 0
            || packet[6] & 0xbf != 0
            || packet[7] != 0
        {
            return false;
        }
        let word = |i: usize| u16::from_be_bytes([packet[i], packet[i + 1]]);
        let client = (self.client, self.client_port);
        let service = (self.service, self.service_port);
        let (src, dst) = if from_client {
            (client, service)
        } else {
            (service, client)
        };
        word(2) as usize == packet.len()
            && word(24) as usize == packet.len() - 20
            && packet[12..16] == src.0.octets()
            && packet[16..20] == dst.0.octets()
            && word(20) == src.1
            && word(22) == dst.1
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use windows::Adapter;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use windows::probe;

pub(crate) fn frame(
    sid: [u8; 16],
    seq: u64,
    packet: &[u8],
) -> Result<std::sync::Arc<crate::novorudp::fragments::OutgoingMessage>> {
    use crate::novorudp::fragments::{FragmentProfile, OutgoingMessage};
    ensure!(packet.len() <= MTU, "NIC frame exceeds MTU");
    let mut body = Vec::with_capacity(HEADER + packet.len());
    body.extend_from_slice(&sid);
    body.extend_from_slice(&seq.to_be_bytes());
    body.extend_from_slice(packet);
    Ok(std::sync::Arc::new(OutgoingMessage::with_profile(
        domain(),
        body,
        LIMIT,
        FragmentProfile::NativeUdpV2,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_broad_routes_and_other_services() {
        let c = Ipv4Addr::new(172, 30, 21, 1);
        let s = Ipv4Addr::new(172, 30, 21, 2);
        assert!(Pair::new(c, Ipv4Addr::new(172, 30, 22, 2), 10, 20).is_err());
        assert!(Pair::new(Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(1, 1, 1, 2), 10, 20).is_err());
        assert!(Pair::new(c, s, 0, 20).is_err());
        let p = Pair::new(c, s, 10, 20).unwrap();
        let mut packet = [
            0x45, 0, 0, 29, 0, 0, 64, 0, 64, 17, 0, 0, 172, 30, 21, 1, 172, 30, 21, 2, 0, 10, 0,
            20, 0, 9, 0, 0, 1,
        ];
        assert!(p.permits(&packet, true));
        assert!(!p.permits(&packet, false));
        for len in 0..packet.len() {
            assert!(!p.permits(&packet[..len], true));
        }
        for i in [0, 3, 6, 7, 9, 12, 15, 16, 19, 21, 23, 25] {
            let mut altered = packet;
            altered[i] ^= 1;
            assert!(!p.permits(&altered, true));
        }
        packet.swap(15, 19);
        packet.swap(21, 23);
        assert!(p.permits(&packet, false));
    }

    #[test]
    fn lane_respects_owner_budget() {
        assert!(lane(LIMIT - 1, Duration::from_secs(1)).is_err());
        assert!(lane(LIMIT, Duration::ZERO).is_err());
        let l = lane(LIMIT * 2, Duration::from_secs(1)).unwrap();
        assert_eq!(l.send.messages, 2);
        assert_eq!(l.receive.peer_bytes, LIMIT * 2);
    }
}
