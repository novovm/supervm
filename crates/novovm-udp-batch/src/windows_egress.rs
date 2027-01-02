//! Windows IP Helper and socket adapter. No admission, peer selection or
//! global route updates. Callers must apply the host's egress policy.
use std::net::Ipv4Addr;

pub type Interface = (u32, u32, Ipv4Addr, u8);

// MIB_IF_ROW2 describes the adapter the OS actually selected. Names are
// user-controlled, and a virtual Ethernet switch is not an IP tunnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    Hardware,
    Tunnel,
    Virtual,
    Unknown,
}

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

pub fn route_to(ip: Ipv4Addr) -> (Option<u32>, RouteKind) {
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

pub fn interfaces() -> std::io::Result<Vec<Interface>> {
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

pub fn pin_interface<T: std::os::windows::io::AsRawSocket>(
    socket: T,
    index: u32,
) -> std::io::Result<T> {
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, WSAGetLastError, IPPROTO_IP, IP_UNICAST_IF,
    };
    // SAFETY: live socket and a network-order DWORD valid throughout the call.
    unsafe {
        if setsockopt(
            socket.as_raw_socket() as _,
            IPPROTO_IP,
            IP_UNICAST_IF,
            index.to_be_bytes().as_ptr(),
            4,
        ) != 0
        {
            return Err(std::io::Error::from_raw_os_error(WSAGetLastError()));
        }
    }
    Ok(socket)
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
}
