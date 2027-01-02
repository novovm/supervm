//! Optional on-link hint on an authenticated ASAS carrier. No directory
//! entry, multicast discovery, durable trust, or alternate login path.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

pub(crate) const CHALLENGE: u64 = 3;
type Interface = (u32, u32, Ipv4Addr, u8);

// MIB_IF_ROW2 describes the adapter the OS actually selected. Names are
// user-controlled, and a virtual Ethernet switch is not an IP tunnel.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteKind {
    Hardware,
    Tunnel,
    Virtual,
    Unknown,
}

#[cfg(windows)]
fn classify(row: &windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2) -> RouteKind {
    use windows_sys::Win32::NetworkManagement::{
        IpHelper::{IF_TYPE_PROP_VIRTUAL, IF_TYPE_TUNNEL},
        Ndis::{NdisMediumIP, NdisMediumTunnel, TUNNEL_TYPE_NONE},
    };
    if row.Type == IF_TYPE_TUNNEL
        || row.TunnelType != TUNNEL_TYPE_NONE
        || row.MediaType == NdisMediumTunnel
        || (row.Type == IF_TYPE_PROP_VIRTUAL && row.MediaType == NdisMediumIP)
    {
        RouteKind::Tunnel
    } else if row.InterfaceAndOperStatusFlags._bitfield & 1 != 0 {
        RouteKind::Hardware
    } else {
        RouteKind::Virtual
    }
}

#[cfg(windows)]
pub(crate) fn route_to(ip: Ipv4Addr) -> (Option<u32>, RouteKind) {
    use windows_sys::Win32::NetworkManagement::{
        IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2},
        Ndis::IfOperStatusUp,
    };
    let mut index = 0;
    // SAFETY: network-order address and initialized, writable IP Helper buffers.
    unsafe {
        if GetBestInterface(u32::from_ne_bytes(ip.octets()), &mut index) != 0 || index == 0 {
            return (None, RouteKind::Unknown);
        }
        let mut row = MIB_IF_ROW2 {
            InterfaceIndex: index,
            ..Default::default()
        };
        if GetIfEntry2(&mut row) != 0 || row.OperStatus != IfOperStatusUp {
            return (None, RouteKind::Unknown);
        }
        (Some(index), classify(&row))
    }
}

#[cfg(windows)]
pub(crate) fn interfaces() -> std::io::Result<Vec<Interface>> {
    use std::{io, net::Ipv4Addr};
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::{IpDadStatePreferred, AF_INET, SOCKADDR_IN},
    };
    let mut size = 15_360u32;
    let mut candidates = Vec::new();
    for _ in 0..3 {
        let mut storage = vec![0u64; (size as usize).div_ceil(8)];
        let mut ptr = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the aligned buffer owns all linked entries for this iteration.
        // Only copy indices, metrics and IPv4 values out of it.
        unsafe {
            let err = GetAdaptersAddresses(
                AF_INET as u32,
                GAA_FLAG_INCLUDE_GATEWAYS,
                std::ptr::null(),
                ptr,
                &mut size,
            );
            if err == ERROR_BUFFER_OVERFLOW {
                continue;
            }
            if err != 0 {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            while let Some(adapter) = ptr.as_ref() {
                ptr = adapter.Next;
                if adapter.OperStatus != IfOperStatusUp || adapter.FirstGatewayAddress.is_null() {
                    continue;
                }
                let index = adapter.Anonymous1.Anonymous.IfIndex;
                let mut row = MIB_IF_ROW2 {
                    InterfaceIndex: index,
                    ..Default::default()
                };
                if index == 0 || GetIfEntry2(&mut row) != 0 || classify(&row) != RouteKind::Hardware
                {
                    continue;
                }
                let mut addr = adapter.FirstUnicastAddress;
                while let Some(item) = addr.as_ref() {
                    addr = item.Next;
                    let raw = item.Address.lpSockaddr;
                    if item.DadState != IpDadStatePreferred
                        || raw.is_null()
                        || item.Address.iSockaddrLength < std::mem::size_of::<SOCKADDR_IN>() as i32
                        || (*raw).sa_family != AF_INET
                    {
                        continue;
                    }
                    let ip = Ipv4Addr::from(
                        (*raw.cast::<SOCKADDR_IN>())
                            .sin_addr
                            .S_un
                            .S_addr
                            .to_ne_bytes(),
                    );
                    if !ip.is_link_local() && !ip.is_loopback() && !ip.is_unspecified() {
                        candidates.push((adapter.Ipv4Metric, index, ip, item.OnLinkPrefixLength));
                    }
                }
            }
        }
        break;
    }
    Ok(candidates)
}

#[cfg(not(windows))]
fn interfaces() -> std::io::Result<Vec<Interface>> {
    Ok(Vec::new())
}

// Only usable unicast hosts in an actual RFC1918 subnet qualify.
// The session tag avoids transmitting a list of client addresses. It is
// neither a secret nor evidence that the remote peer owns any address.
fn subnet(ip: Ipv4Addr, prefix: u8) -> Option<u32> {
    if !ip.is_private() || !(1..=30).contains(&prefix) {
        return None;
    }
    let mask = u32::MAX << (32 - prefix);
    let bits = u32::from(ip);
    let net = bits & mask;
    let end = net | !mask;
    (bits != net
        && bits != end
        && Ipv4Addr::from(net).is_private()
        && Ipv4Addr::from(end).is_private())
    .then_some(net)
}

fn tag(session: [u8; 16], ip: Ipv4Addr, prefix: u8) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let network = subnet(ip, prefix)?;
    let digest = Sha256::new()
        .chain_update(b"ASAS/on-link/v1")
        .chain_update(session)
        .chain_update([prefix])
        .chain_update(network.to_be_bytes())
        .finalize();
    Some(STANDARD.encode(digest))
}

pub(crate) fn offer(session: [u8; 16]) -> Vec<String> {
    let mut tags: Vec<_> = interfaces()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, _, ip, p)| tag(session, ip, p))
        .collect();
    tags.sort_unstable();
    tags.dedup();
    tags
}

pub(crate) fn listener_hint(
    listener: SocketAddr,
    session: [u8; 16],
    offered: &Value,
) -> Option<Ipv4Addr> {
    select(listener, session, offered.as_array()?, &interfaces().ok()?)
}

fn select(
    listener: SocketAddr,
    session: [u8; 16],
    offered: &[Value],
    local: &[Interface],
) -> Option<Ipv4Addr> {
    if !listener.is_ipv4() || listener.port() < 1024 {
        return None;
    }
    local
        .iter()
        .copied()
        .filter(|&(_, _, ip, p)| {
            (listener.ip().is_unspecified() || listener.ip() == ip)
                && tag(session, ip, p)
                    .is_some_and(|key| offered.iter().any(|v| v.as_str() == Some(&key)))
        })
        .min()
        .map(|(_, _, ip, _)| ip)
}

fn matches_link(peer: Ipv4Addr, index: u32, local: &[Interface]) -> bool {
    !local.iter().any(|&(_, _, ip, _)| ip == peer)
        && local.iter().any(|&(_, i, ip, p)| {
            i == index && subnet(ip, p).is_some_and(|n| subnet(peer, p) == Some(n))
        })
}

pub(crate) fn on_link(addr: SocketAddr) -> bool {
    let IpAddr::V4(ip) = addr.ip() else {
        return false;
    };
    if !ip.is_private() || addr.port() < 1024 {
        return false;
    }
    let Some(index) = preferred_interface(ip) else {
        return false;
    };
    interfaces().is_ok_and(|local| matches_link(ip, index, &local))
}

#[cfg(windows)]
fn preferred_interface(ip: Ipv4Addr) -> Option<u32> {
    route_to(ip).0
}

#[cfg(not(windows))]
fn preferred_interface(_: Ipv4Addr) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn distinguish_tun_from_virtual_ethernet_and_hardware() {
        use windows_sys::Win32::NetworkManagement::{
            IpHelper::{
                IF_TYPE_ETHERNET_CSMACD, IF_TYPE_PROP_VIRTUAL, IF_TYPE_TUNNEL, MIB_IF_ROW2,
            },
            Ndis::NdisMediumIP,
        };
        let mut row = MIB_IF_ROW2 {
            Type: IF_TYPE_ETHERNET_CSMACD,
            ..Default::default()
        };
        assert_eq!(classify(&row), RouteKind::Virtual);
        row.InterfaceAndOperStatusFlags._bitfield = 1;
        assert_eq!(classify(&row), RouteKind::Hardware);
        row.Type = IF_TYPE_TUNNEL;
        assert_eq!(classify(&row), RouteKind::Tunnel);
        row.Type = IF_TYPE_PROP_VIRTUAL;
        row.InterfaceAndOperStatusFlags._bitfield = 0;
        assert_eq!(classify(&row), RouteKind::Virtual);
        row.MediaType = NdisMediumIP;
        assert_eq!(classify(&row), RouteKind::Tunnel);
    }

    #[test]
    fn only_matching_session_subnet_and_listener_can_offer_a_lan_host() {
        let me = Ipv4Addr::new(192, 168, 7, 8);
        let peer = Ipv4Addr::new(192, 168, 7, 9);
        let local = [(5, 1, me, 24)];
        let offer = [Value::String(tag([1; 16], peer, 24).unwrap())];
        let bind = SocketAddr::from(([0; 4], 4200));
        assert_eq!(select(bind, [1; 16], &offer, &local), Some(me));
        assert_eq!(select(bind, [2; 16], &offer, &local), None);
        assert_eq!(select(bind, [1; 16], &offer, &[(5, 1, me, 25)]), None);
        assert_eq!(
            select(SocketAddr::from((peer, 4200)), [1; 16], &offer, &local),
            None
        );
        assert_eq!(
            select(SocketAddr::from((me, 53)), [1; 16], &offer, &local),
            None
        );
        assert!(matches_link(peer, 1, &local));
        assert!(!matches_link(peer, 2, &local));
        for bad in [
            "192.168.7.0",
            "192.168.7.255",
            "192.168.7.8",
            "192.168.8.9",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.8.1",
            "10.9.8.1",
            "8.8.8.8",
        ] {
            assert!(!matches_link(bad.parse().unwrap(), 1, &local));
        }
        assert!(subnet(me, 0).is_none());
        assert!(subnet(me, 31).is_none());
        assert!(subnet(me, 8).is_none());
    }
}
