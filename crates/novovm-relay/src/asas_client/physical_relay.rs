//! Process-local connector for the single configured TLS relay. Iroh owns TLS.
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::URL_SAFE, Engine};
use novovm_network::{
    endpoint_observation::is_public_observed_endpoint_v2, iroh_transport::IrohConfigV1,
};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    task::{JoinHandle, JoinSet},
};

pub(super) struct Guard(JoinHandle<()>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn accepts(head: &str, host: &str, auth: &str) -> bool {
    let mut rows = head.split("\r\n");
    if rows.next() != Some(format!("CONNECT {host}:443 HTTP/1.1").as_str()) {
        return false;
    }
    let (mut target, mut token) = (false, false);
    for row in rows {
        if row.is_empty() {
            return target && token;
        }
        let Some((key, value)) = row.split_once(": ") else {
            return false;
        };
        // iroh-relay sends the bare host. hyper-util's CONNECT tunnel
        // repeats the authority with its port. Both must match our pin.
        if key.eq_ignore_ascii_case("host")
            && !target
            && (value == host || value.strip_suffix(":443") == Some(host))
        {
            target = true;
        } else if key.eq_ignore_ascii_case("proxy-authorization") && !token && value == auth {
            token = true;
        } else if !key.eq_ignore_ascii_case("proxy-connection") || value != "Keep-Alive" {
            return false;
        }
    }
    false
}

// A successful bind only proves that the local address exists. In explicit
// physical mode race TCP establishment on distinct eligible NICs within the
// original CONNECT deadline. Drop all losers before forwarding any TLS bytes.
async fn connect_hardware(peer: std::net::SocketAddr) -> std::io::Result<TcpStream> {
    use futures_util::{stream::FuturesUnordered, StreamExt};
    let std::net::SocketAddr::V4(v4) = peer else {
        return Err(std::io::ErrorKind::Unsupported.into());
    };
    let mut nics = crate::asas_lan::interfaces()?;
    let preferred = crate::asas_lan::route_to(*v4.ip()).0;
    super::order_egress(&mut nics, Some(*v4.ip()), preferred, None);
    let mut pending = FuturesUnordered::new();
    let mut bound = std::collections::HashSet::new();
    for (_, index, ip, _) in nics {
        if bound.contains(&index) {
            continue;
        }
        let sock = TcpSocket::new_v4()?;
        if sock.bind((ip, 0).into()).is_err() {
            continue;
        }
        if let Ok(sock) = super::pin_interface(sock, index) {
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

async fn connect(local: &mut TcpStream, host: &str, auth: &str) -> Result<TcpStream> {
    let mut buf = [0u8; 2048];
    let mut n = 0;
    while !buf[..n].ends_with(b"\r\n\r\n") {
        let read = local.read(&mut buf[n..]).await?;
        ensure!(read > 0, "invalid header");
        n += read;
    }
    ensure!(
        accepts(std::str::from_utf8(&buf[..n])?, host, auth),
        "unapproved connection"
    );
    // Resolve the configured name only. Never use request bytes to choose a destination.
    for peer in tokio::net::lookup_host((host, 443)).await? {
        if !peer.is_ipv4() || !is_public_observed_endpoint_v2(peer) {
            continue;
        }
        if let Ok(upstream) = connect_hardware(peer).await {
            // TLS and relay control frames alternate on both halves of CONNECT.
            // Do not hold small writes behind outstanding TCP acknowledgements.
            upstream.set_nodelay(true)?;
            local.set_nodelay(true)?;
            local
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            return Ok(upstream);
        }
    }
    anyhow::bail!("physical relay unavailable")
}

pub(super) async fn start(config: &mut IrohConfigV1) -> Result<Guard> {
    // The standalone client installs no subscriber. Iroh 1.3 debug includes
    // proxy_url and CONNECT headers: refuse diagnostic hosts with a logger.
    ensure!(
        log::max_level() == log::LevelFilter::Off
            && tracing::level_filters::LevelFilter::current()
                == tracing::level_filters::LevelFilter::OFF,
        "relay connector requires non-logging host"
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let secret = rand::random::<[u8; 32]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let host = config
        .physical_relay(listener.local_addr()?.port(), &secret)?
        .to_owned();
    let auth = format!("Basic {}", URL_SAFE.encode(format!("acode:{secret}")));
    Ok(Guard(tokio::spawn(async move {
        let mut active = JoinSet::new();
        loop {
            tokio::select! {
                _ = active.join_next(), if !active.is_empty()=>{},
                incoming=listener.accept(), if active.len()<8=>{
                    let Ok((mut local,addr))=incoming else {break};
                    if addr.ip()!=Ipv4Addr::LOCALHOST {continue;}
                    let host=host.clone();
                    let auth=auth.clone();
                    active.spawn(async move {
                        if let Ok(Ok(mut upstream))=tokio::time::timeout(Duration::from_secs(5),connect(&mut local,&host,&auth)).await {
                            let _=tokio::io::copy_bidirectional(&mut local,&mut upstream).await;
                        }
                    });
                }
            }
        }
    })))
}

#[test]
fn only_configured_relay_connect() {
    let head="CONNECT relay.example:443 HTTP/1.1\r\nhost: relay.example\r\nproxy-authorization: Basic test\r\n\r\n";
    let valid = |s: &str| accepts(s, "relay.example", "Basic test");
    assert!(valid(head));
    assert!(valid(
        &head.replace("host: relay.example", "Host: relay.example:443")
    ));
    assert!(!valid(
        &head.replace("host: relay.example", "Host: relay.example:8443")
    ));
    assert!(!valid(
        &head.replace("host: relay.example", "Host: other.example:443")
    ));
    for invalid in [
        head.replace("443", "80"),
        head.replace("CONNECT", "GET"),
        head.replace("test", "bad"),
        head.replace("relay.example", "other.example"),
        head.replace("host:", "host: relay.example\r\nhost:"),
    ] {
        assert!(!valid(&invalid));
    }
}
