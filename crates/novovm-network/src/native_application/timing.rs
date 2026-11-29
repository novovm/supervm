//! Local opt-in diagnostics for the ASAS transport and query owners.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    net::{IpAddr, SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use crate::{
    novorudp::carrier::{NativeDatagramIo, NativeRoute},
    product_rendezvous_daemon::now_ms,
};

const LIMIT: u64 = 1024 * 1024;
static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
static WRITER: Mutex<()> = Mutex::new(());

fn directory() -> Option<&'static PathBuf> {
    DIRECTORY
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os("NOVOVM_ASAS_TIMING_DIRECTORY")?);
            (path.is_absolute() && path.is_dir()).then_some(path)
        })
        .as_ref()
}

pub fn record(component: &str, event: std::fmt::Arguments<'_>) {
    let Some(directory) = directory() else {
        return;
    };
    let (Ok(now), Ok(_guard)) = (now_ms(), WRITER.lock()) else {
        return;
    };
    let path = directory.join(format!("{component}.log"));
    let line = format!("{now} {event}\n");
    if fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > LIMIT) {
        let previous = directory.join(format!("{component}.previous.log"));
        if let Err(error) = fs::remove_file(&previous) {
            if error.kind() != io::ErrorKind::NotFound {
                return;
            }
        }
        if fs::rename(&path, previous).is_err() {
            return;
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Observes the real ASAS UDP socket. Only a fixed header tag, direction,
/// length and the chosen device's ephemeral port are persisted.
pub(crate) struct HandshakeIo {
    socket: UdpSocket,
    peer: IpAddr,
}

impl HandshakeIo {
    pub(crate) fn peer() -> Option<IpAddr> {
        directory()?;
        std::env::var("NOVOVM_ASAS_TIMING_PEER").ok()?.parse().ok()
    }

    pub(crate) fn new(socket: UdpSocket, peer: IpAddr) -> Self {
        Self { socket, peer }
    }

    fn packet(&self, direction: &str, route: NativeRoute, bytes: &[u8]) {
        let NativeRoute::Udp(address) = route else {
            return;
        };
        if address.ip() != self.peer {
            return;
        }
        let kind = match bytes.get(..8) {
            Some(b"NVHCONT1") => match bytes.get(8) {
                Some(1) => "fragment_init",
                Some(2) => "fragment_challenge",
                Some(3) => "fragment_part",
                _ => return,
            },
            Some(b"NVHSHK02") => match bytes.get(8) {
                Some(1) => "offer",
                Some(2) => "response",
                _ => return,
            },
            Some(b"NVHSHK03") => "finished",
            _ => return,
        };
        record(
            "handshake",
            format_args!("{direction} {} {kind} {}", address.port(), bytes.len()),
        );
    }
}

impl NativeDatagramIo for HandshakeIo {
    fn try_receive(&self, bytes: &mut [u8]) -> io::Result<Option<(usize, NativeRoute)>> {
        let result = self.socket.try_receive(bytes)?;
        if let Some((size, route)) = result {
            self.packet("recv", route, &bytes[..size]);
        }
        Ok(result)
    }

    fn try_send(&self, bytes: &[u8], route: NativeRoute) -> io::Result<usize> {
        let size = self.socket.try_send(bytes, route)?;
        if size == bytes.len() {
            self.packet("send", route, bytes);
        }
        Ok(size)
    }

    fn local_udp_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}
