//! Windows per-message egress. Never change the options of a shared socket.
use std::{
    io,
    net::{SocketAddr, UdpSocket},
};

pub fn send_datagram_to(socket: &UdpSocket, bytes: &[u8], target: SocketAddr) -> io::Result<usize> {
    #[cfg(windows)]
    if let SocketAddr::V4(dst) = target {
        if let Some(rule) = win::rule()? {
            if dst == rule.target && rule.matches(socket.local_addr()?) {
                return win::send(socket, bytes, rule);
            }
        }
    }
    socket.send_to(bytes, target)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::{
        mem::size_of,
        net::{Ipv4Addr, SocketAddrV4},
        os::windows::io::AsRawSocket,
        sync::OnceLock,
    };
    use windows_sys::Win32::Networking::WinSock::*;

    pub(super) struct Route {
        local: SocketAddrV4,
        index: u32,
        pub(super) target: SocketAddrV4,
    }
    impl Route {
        pub(super) fn matches(&self, bound: SocketAddr) -> bool {
            matches!(bound,SocketAddr::V4(a) if a.port()==self.local.port() && (a.ip().is_unspecified() || a.ip()==self.local.ip()))
        }
    }
    // Process environment: localIPv4:boundPort,interfaceIndex,peerIPv4:port
    fn parse(s: &str) -> Option<Route> {
        let mut fields = s.split(',');
        let local: SocketAddrV4 = fields.next()?.parse().ok()?;
        let index = fields.next()?.parse().ok()?;
        let target: SocketAddrV4 = fields.next()?.parse().ok()?;
        if fields.next().is_some()
            || index == 0
            || [local, target].iter().any(|a| {
                a.port() == 0
                    || a.ip().is_unspecified()
                    || a.ip().is_multicast()
                    || a.ip().is_broadcast()
                    || a.ip().is_loopback()
            })
        {
            return None;
        }
        Some(Route {
            local,
            index,
            target,
        })
    }
    pub(super) fn rule() -> io::Result<Option<&'static Route>> {
        static RULE: OnceLock<Result<Option<Route>, ()>> = OnceLock::new();
        RULE.get_or_init(|| {
            std::env::var_os("NOVOVM_UDP_EGRESS_V4")
                .map(|s| s.to_str().and_then(parse).ok_or(()))
                .transpose()
        })
        .as_ref()
        .map(Option::as_ref)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid NOVOVM_UDP_EGRESS_V4"))
    }
    #[repr(C)]
    struct Control {
        header: CMSGHDR,
        info: IN_PKTINFO,
    }
    fn addr(ip: Ipv4Addr) -> IN_ADDR {
        IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes(ip.octets()),
            },
        }
    }
    pub(super) fn send(socket: &UdpSocket, bytes: &[u8], rule: &Route) -> io::Result<usize> {
        let mut dst = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: rule.target.port().to_be(),
            sin_addr: addr(*rule.target.ip()),
            sin_zero: [0; 8],
        };
        let mut c = Control {
            header: CMSGHDR {
                cmsg_len: size_of::<Control>(),
                cmsg_level: IPPROTO_IP,
                cmsg_type: IP_PKTINFO,
            },
            info: IN_PKTINFO {
                ipi_addr: addr(*rule.local.ip()),
                ipi_ifindex: rule.index,
            },
        };
        let mut data = WSABUF {
            len: bytes
                .len()
                .try_into()
                .map_err(|_| io::ErrorKind::InvalidInput)?,
            buf: bytes.as_ptr().cast_mut(),
        };
        let msg = WSAMSG {
            name: (&mut dst as *mut SOCKADDR_IN).cast(),
            namelen: size_of::<SOCKADDR_IN>() as i32,
            lpBuffers: &mut data,
            dwBufferCount: 1,
            Control: WSABUF {
                len: size_of::<Control>() as u32,
                buf: (&mut c as *mut Control).cast(),
            },
            dwFlags: 0,
        };
        let mut n = 0;
        // SAFETY: synchronous call, stack data and socket remain live, payload is input only.
        if unsafe {
            WSASendMsg(
                socket.as_raw_socket() as SOCKET,
                &msg,
                0,
                &mut n,
                std::ptr::null_mut(),
                None,
            )
        } == SOCKET_ERROR
        {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
        Ok(n as usize)
    }
    #[test]
    fn exact_binding() {
        let r = parse("192.0.2.1:1001,7,192.0.2.2:1002").unwrap();
        assert!(r.matches("0.0.0.0:1001".parse().unwrap()));
        assert!(!r.matches("127.0.0.1:1001".parse().unwrap()));
        assert!(!r.matches("0.0.0.0:1002".parse().unwrap()));
        assert!(parse("192.0.2.1:1001,0,192.0.2.2:1002").is_none());
    }

    #[test]
    fn packet_info_preserves_source_port_and_following_plain_send() -> io::Result<()> {
        let rx = UdpSocket::bind("127.0.0.1:0")?;
        rx.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        let tx = UdpSocket::bind("0.0.0.0:0")?;
        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, tx.local_addr()?.port());
        let SocketAddr::V4(target) = rx.local_addr()? else {
            unreachable!()
        };
        let route = Route {
            local,
            index: 0,
            target,
        };
        let mut buf = [0; 8];
        for data in [b"info", b"next"] {
            if data == b"info" {
                assert_eq!(send(&tx, data, &route)?, data.len());
            } else {
                assert_eq!(
                    super::send_datagram_to(&tx, data, target.into())?,
                    data.len()
                );
            }
            let (n, from) = rx.recv_from(&mut buf)?;
            assert_eq!(from, SocketAddr::V4(local));
            assert_eq!(&buf[..n], data);
        }
        Ok(())
    }
}
