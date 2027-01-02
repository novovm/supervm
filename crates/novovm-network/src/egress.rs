//! Per-session selection of permitted local interfaces for NOVONET.
//! A route lookup never authorizes or promotes a peer. The native application
//! owner must authenticate the new path before moving the existing session.
//! Explicit addresses stay on the OS route. Non-Windows hosts use the system
//! selector until an equivalent platform implementation is available.
use std::net::{SocketAddr, UdpSocket};

/// Open one system-routed datagram socket for a verified destination group.
/// A shared socket must not be pinned to the first peer's interface. The
/// host retains its route generation, permissions and transport budget.
pub fn bind_datagram_group(
    destinations: impl IntoIterator<Item = SocketAddr>,
) -> std::io::Result<UdpSocket> {
    let mut peers = destinations.into_iter();
    let peer = peers.next().ok_or(std::io::ErrorKind::InvalidInput)?;
    if peers.any(|addr| addr.is_ipv4() != peer.is_ipv4()) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    if peer.is_ipv4() {
        UdpSocket::bind(SocketAddr::from(([0; 4], 0)))
    } else {
        UdpSocket::bind(SocketAddr::from(([0; 16], 0)))
    }
}

#[cfg(windows)]
use novovm_udp_batch::windows_egress::pin_interface;
#[cfg(windows)]
pub use novovm_udp_batch::windows_egress::{interfaces, route_to, Interface, RouteKind};
#[cfg(all(windows, feature = "iroh-transport"))]
use tokio::net::{TcpSocket, TcpStream};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    System,
    Hardware,
    HardwareUnavailable,
}

// Per authenticated recovery loop. Only a paired automatic route can try
// another adapter. Do not change TLS, discovery, explicit binds or login.
pub struct RecoveryEgress {
    attempt: Option<usize>,
    #[cfg(windows)]
    destination: Option<SocketAddr>,
}

impl RecoveryEgress {
    pub fn new(opt_in: bool, paired: bool, bind: SocketAddr, direct: Option<SocketAddr>) -> Self {
        let adaptive =
            opt_in && paired && bind == SocketAddr::from(([0; 4], 0)) && direct.is_none();
        Self {
            attempt: adaptive.then_some(0),
            #[cfg(windows)]
            destination: None,
        }
    }

    #[cfg(windows)]
    pub fn after_carrier(&mut self, peer: Option<SocketAddr>) -> Option<RouteKind> {
        self.after_system_probe(peer)
    }

    /// A paired reconnect may have a fresh signed destination before either
    /// transport is ready. Only the retry of the same public peer may change
    /// NIC. Keep new addresses, first contact and explicit binds on policy.
    #[cfg(windows)]
    pub fn before_login_retry(&mut self, previous: Option<SocketAddr>, peer: SocketAddr) -> bool {
        previous == Some(peer) && self.after_system_probe(Some(peer)) == Some(RouteKind::Tunnel)
    }

    #[cfg(windows)]
    fn after_system_probe(&mut self, peer: Option<SocketAddr>) -> Option<RouteKind> {
        if self.attempt != Some(0) {
            return None;
        }
        let Some(peer @ SocketAddr::V4(v4)) =
            peer.filter(|p| crate::endpoint_observation::is_public_observed_endpoint_v2(*p))
        else {
            return None;
        };
        self.destination = Some(peer);
        // The system has already had the native dial opportunity. If it
        // selected a TUN, give hardware the next NAT measurement, then
        // alternate as usual. A route lookup alone never promotes a path.
        let kind = route_to(*v4.ip()).1;
        if kind == RouteKind::Tunnel {
            self.unavailable();
        }
        Some(kind)
    }

    pub fn enabled(&self) -> bool {
        self.attempt.is_some()
    }

    pub fn unavailable(&mut self) {
        if let Some(n) = self.attempt.as_mut() {
            *n = n.wrapping_add(1);
        }
    }

    // Alternate system and hardware. Rotate through eligible interfaces on
    // successive physical turns, re-enumerating after network changes.
    fn physical_turn(&self) -> Option<usize> {
        self.attempt.filter(|n| n % 2 == 1).map(|n| n / 2)
    }

    pub fn bind(&self, addr: SocketAddr) -> std::io::Result<(UdpSocket, Binding)> {
        self.bind_with(addr, |turn| {
            #[cfg(windows)]
            return bind_physical_ipv4_turn(self.destination, Some(turn), |ip| {
                UdpSocket::bind((ip, 0))
            });
            #[cfg(not(windows))]
            {
                let _ = turn;
                Err(std::io::ErrorKind::Unsupported.into())
            }
        })
    }

    fn bind_with(
        &self,
        addr: SocketAddr,
        hardware: impl FnOnce(usize) -> std::io::Result<UdpSocket>,
    ) -> std::io::Result<(UdpSocket, Binding)> {
        if addr == SocketAddr::from(([0; 4], 0)) {
            if let Some(turn) = self.physical_turn() {
                if let Ok(socket) = hardware(turn) {
                    return Ok((socket, Binding::Hardware));
                }
                return UdpSocket::bind(addr).map(|s| (s, Binding::HardwareUnavailable));
            }
        }
        UdpSocket::bind(addr).map(|s| (s, Binding::System))
    }
}

#[cfg(windows)]
pub fn bind_physical_ipv4_for<T: std::os::windows::io::AsRawSocket>(
    destination: Option<SocketAddr>,
    create: impl Fn(std::net::Ipv4Addr) -> std::io::Result<T>,
) -> std::io::Result<T> {
    bind_physical_ipv4_turn(destination, None, create)
}

// Group addresses by interface so secondary addresses cannot consume the
// next adapter's turn. Keep every eligible source for local bind failures.
#[cfg(any(windows, test))]
fn order_egress(
    candidates: &mut [(u32, u32, std::net::Ipv4Addr, u8)],
    target: Option<std::net::Ipv4Addr>,
    preferred: Option<u32>,
    recovery: Option<usize>,
) {
    candidates.sort_unstable_by_key(|&(metric, index, ip, _)| {
        let default_nic = Some(index) == preferred;
        let defer = if recovery.is_some() {
            default_nic
        } else {
            Some(ip) != target
        };
        (defer, !default_nic, metric, index, ip)
    });
    if let Some(turn) = recovery {
        let starts: Vec<_> = (0..candidates.len())
            .filter(|&i| i == 0 || candidates[i].1 != candidates[i - 1].1)
            .collect();
        if !starts.is_empty() {
            candidates.rotate_left(starts[turn % starts.len()]);
        }
    }
}

#[cfg(windows)]
fn bind_physical_ipv4_turn<T: std::os::windows::io::AsRawSocket>(
    destination: Option<SocketAddr>,
    recovery: Option<usize>,
    create: impl Fn(std::net::Ipv4Addr) -> std::io::Result<T>,
) -> std::io::Result<T> {
    use std::io;
    let mut candidates = interfaces()?;
    // Prefer the destination route only within the original eligible hardware
    // set. A virtual default route must not defeat physical-only mode.
    let target = destination.and_then(|addr| match addr {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        _ => None,
    });
    let preferred = target.and_then(|ip| route_to(ip).0);
    order_egress(&mut candidates, target, preferred, recovery);
    let mut failure = io::Error::from(io::ErrorKind::AddrNotAvailable);
    for (_, index, ip, _) in candidates {
        match create(ip).and_then(|socket| pin_interface(socket, index)) {
            Ok(socket) => return Ok(socket),
            Err(e) => failure = e,
        }
    }
    Err(failure)
}

/// Only for the caller's approved public relay. The caller owns the timeout,
/// TLS verification and authenticated relay protocol.
#[cfg(all(windows, feature = "iroh-transport"))]
// A successful bind only proves that the local address exists. In explicit
// physical mode race TCP establishment on distinct eligible NICs within the
// original CONNECT deadline. Drop all losers before forwarding any TLS bytes.
pub async fn connect_relay_tcp(peer: std::net::SocketAddr) -> std::io::Result<TcpStream> {
    use futures_util::{stream::FuturesUnordered, StreamExt};
    if peer.port() != 443 || !crate::endpoint_observation::is_public_observed_endpoint_v2(peer) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let std::net::SocketAddr::V4(v4) = peer else {
        return Err(std::io::ErrorKind::Unsupported.into());
    };
    let mut nics = interfaces()?;
    let preferred = route_to(*v4.ip()).0;
    order_egress(&mut nics, Some(*v4.ip()), preferred, None);
    let mut pending = FuturesUnordered::new();
    let mut bound = std::collections::HashSet::new();
    for (_, index, ip, _) in nics {
        if bound.contains(&index) {
            continue;
        }
        let Ok(sock) = TcpSocket::new_v4() else {
            continue;
        };
        if sock.bind((ip, 0).into()).is_err() {
            continue;
        }
        if let Ok(sock) = pin_interface(sock, index) {
            bound.insert(index);
            pending.push(sock.connect(peer));
        }
    }
    while let Some(result) = pending.next().await {
        if let Ok(upstream) = result {
            return Ok(upstream);
        }
    }
    Err(std::io::ErrorKind::NotConnected.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_route_history_distinguishes_tunnel_and_underlay() {
        use crate::adaptive::NetworkKind as N;
        for (mask, expected) in [
            (1, N::Wifi),
            (2, N::Cellular),
            (4, N::Ethernet),
            (8, N::Tunnel),
            (9, N::Tunnel),
            (10, N::Tunnel),
            (12, N::Tunnel),
            (3, N::Other),
            (16, N::Other),
            (0, N::Unknown),
            (40, N::Unknown),
        ] {
            assert_eq!(N::from_transport_mask(mask), expected);
        }
    }

    #[test]
    fn group_never_pins_one_peers_interface_or_mixes_families() {
        let a = SocketAddr::from(([127, 0, 0, 1], 12345));
        let b = SocketAddr::from(([192, 0, 2, 1], 12345));
        let c = SocketAddr::from(([0; 16], 12345));
        let bound = bind_datagram_group([a, b]).unwrap().local_addr().unwrap();
        assert!(bound.is_ipv4() && bound.ip().is_unspecified() && bound.port() > 0);
        for result in [bind_datagram_group([]), bind_datagram_group([a, c])] {
            assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
        }
    }
    #[test]
    #[cfg(windows)]
    fn system_route_classification_is_limited_to_public_automatic_recovery() {
        let any = SocketAddr::from(([0; 4], 0));
        let local = SocketAddr::from(([192, 168, 7, 9], 4000));
        let mut policy = RecoveryEgress::new(true, true, any, None);
        for peer in [None, Some(local), Some("[::1]:4000".parse().unwrap())] {
            policy.after_carrier(peer);
            assert!(policy.destination.is_none());
            assert!(policy.physical_turn().is_none());
        }
        let public = SocketAddr::from(([8, 8, 8, 8], 4000));
        // Route lookup only. No packet is sent.
        for mut disabled in [
            RecoveryEgress::new(false, true, any, None),
            RecoveryEgress::new(true, false, any, None),
            RecoveryEgress::new(true, true, any, Some(public)),
            RecoveryEgress::new(true, true, local, None),
        ] {
            disabled.after_carrier(Some(public));
            assert!(disabled.destination.is_none());
            assert!(disabled.physical_turn().is_none());
        }
    }

    #[test]
    #[cfg(windows)]
    fn prelogin_retry_preserves_first_contact_explicit_binds_and_private_routes() {
        let any = SocketAddr::from(([0; 4], 0));
        let private = SocketAddr::from(([192, 168, 1, 7], 45000));
        let public = SocketAddr::from(([8, 8, 8, 8], 45000));
        let mut auto = RecoveryEgress::new(true, true, any, None);
        assert!(!auto.before_login_retry(None, public));
        assert!(!auto.before_login_retry(Some(private), public));
        assert!(!auto.before_login_retry(Some(private), private));
        assert!(auto.destination.is_none());
        for mut mode in [
            RecoveryEgress::new(false, true, any, None),
            RecoveryEgress::new(true, false, any, None),
            RecoveryEgress::new(true, true, private, None),
            RecoveryEgress::new(true, true, any, Some(public)),
        ] {
            assert!(!mode.before_login_retry(Some(public), public));
            assert!(mode.destination.is_none());
        }
    }

    #[test]
    fn recovery_egress_rotates_adapters_not_addresses_and_defers_system_nic() {
        let a = std::net::Ipv4Addr::new(192, 168, 7, 8);
        let b = std::net::Ipv4Addr::new(192, 168, 7, 9);
        let c = std::net::Ipv4Addr::new(192, 168, 8, 8);
        let mut nics = [(2, 4, c, 24), (1, 3, b, 24), (1, 3, a, 24)];
        order_egress(&mut nics, None, Some(3), Some(0));
        assert_eq!(nics[0].1, 4);
        order_egress(&mut nics, None, Some(3), Some(1));
        assert_eq!(nics[0].1, 3);
        for (turn, index) in [(0, 3), (1, 4), (2, 3)] {
            order_egress(&mut nics, None, Some(7), Some(turn));
            assert_eq!(nics[0].1, index);
        }
        order_egress(&mut nics, Some(b), Some(4), None);
        assert_eq!(nics[0].2, b);
        order_egress(&mut [], None, None, Some(usize::MAX));
    }

    #[test]
    fn private_egress_requires_local_opt_in_pair_and_automatic_route() {
        let any = SocketAddr::from(([0; 4], 0));
        let fixed = SocketAddr::from(([127, 0, 0, 1], 0));
        let peer = SocketAddr::from(([192, 0, 2, 17], 3456));
        for mut policy in [
            RecoveryEgress::new(false, true, any, None),
            RecoveryEgress::new(true, false, any, None),
            RecoveryEgress::new(true, true, fixed, None),
            RecoveryEgress::new(true, true, SocketAddr::from(([0; 4], 1267)), None),
            RecoveryEgress::new(true, true, any, Some(peer)),
        ] {
            policy.unavailable();
            assert_eq!(policy.physical_turn(), None);
        }
    }

    #[test]
    fn private_egress_rotates_after_loss_and_survives_absent_hardware() {
        let any = SocketAddr::from(([0; 4], 0));
        let mut policy = RecoveryEgress::new(true, true, any, None);
        assert_eq!(policy.physical_turn(), None);
        policy.unavailable();
        let local = SocketAddr::from(([127, 0, 0, 1], 0));
        let pinned = policy
            .bind_with(local, |_| panic!("explicit address"))
            .unwrap();
        assert_eq!(pinned.0.local_addr().unwrap().ip(), local.ip());
        let fallback = policy
            .bind_with(any, |turn| {
                assert_eq!(turn, 0);
                Err(std::io::ErrorKind::AddrNotAvailable.into())
            })
            .unwrap();
        assert_eq!(fallback.1, Binding::HardwareUnavailable);
        assert_ne!(fallback.0.local_addr().unwrap().port(), 0);
        policy.unavailable();
        assert_eq!(policy.physical_turn(), None);
        policy.unavailable();
        let socket = policy
            .bind_with(any, |turn| {
                assert_eq!(turn, 1);
                Ok(pinned.0)
            })
            .unwrap();
        assert_eq!(socket.1, Binding::Hardware);
        assert_eq!(socket.0.local_addr().unwrap().ip(), local.ip());
    }
}
