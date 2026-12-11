//! A non-voting role of the native discovery service.
use super::discovery::{followed_locator_authority, serve_with_uca, Pins};
use super::{
    publication_endpoint, wall_ms, CarrierStreamV1, IrohConfigV1, IrohEndpointOwnerV1, IrohScopeV1,
    ServiceConcurrencyV1, DISCOVERY_ENTRY,
};
use anyhow::{ensure, Context, Result};
use novovm_network::{
    discovery_control::{
        encode_node_locator_v1, native_locator_id_v1, node_owner_id_v1, UcaLocatorAuthorityV2,
    },
    iroh_transport::{HttpsNameserverV1, IrohAddressV1},
    opaque_rendezvous::RendezvousStoreV1,
    product_directory::{sign_relay_record_v1, validate_relay_record_v1, PeerSignedRelayRecordV1},
    product_overlay::TransportIdentity,
    product_service_lease::IrohServiceEndpointV1,
};
#[cfg(target_os = "linux")]
use novovm_relay::linux_owner_files as owner_files;
#[cfg(windows)]
use novovm_relay::windows_owner_files as owner_files;
use novovm_relay::{purpose_keys::carrier, transport_identity::provision_transport_identity};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    future::{poll_fn, Future},
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    task::Poll,
    time::{Duration, Instant},
};

const STORE_TTL: Duration = Duration::from_secs(120);
const STORE_ROTATE: Duration = Duration::from_secs(100);
const LOCATOR_TTL_MS: u64 = 120_000;
const REFRESH: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    chain_id: u64,
    genesis: [u8; 32],
    protocol: [u8; 32],
    library: PathBuf,
    library_sha256: String,
    state_directory: PathBuf,
    nameserver: IpAddr,
    #[serde(default)]
    https_nameservers: Vec<HttpsNameserverV1>,
    #[serde(default)]
    relays: Vec<String>,
    bind: Option<SocketAddr>,
    advertised_direct: Option<SocketAddr>,
    #[serde(default)]
    uca_state: Option<UcaStateProfile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UcaStateProfile {
    profile: PathBuf,
    profile_sha256: String,
}

fn bootstrap_bind(
    bind: Option<SocketAddr>,
    advertised: Option<SocketAddr>,
    has_approved_relay: bool,
) -> Result<SocketAddr> {
    let bind = bind.unwrap_or_else(|| (Ipv4Addr::UNSPECIFIED, 0).into());
    ensure!(bind.is_ipv4(), "bootstrap requires an IPv4 UDP bind");
    if let Some(advertised) = advertised {
        ensure!(
            advertised.is_ipv4()
                && bind.port() != 0
                && advertised.port() == bind.port()
                && !advertised.ip().is_unspecified()
                && !advertised.ip().is_multicast()
                && advertised.ip().is_loopback() == bind.ip().is_loopback(),
            "fixed IPv4 bind and advertised UDP coordinates required for direct publication"
        );
    } else {
        ensure!(
            has_approved_relay,
            "bootstrap without an advertised direct address requires an approved relay"
        );
    }
    Ok(bind)
}

fn publication_address(observed: &IrohAddressV1, advertised: Option<SocketAddr>) -> IrohAddressV1 {
    let mut address = observed.clone();
    address.direct.clear();
    address.direct.extend(advertised.filter(|entry| {
        let IpAddr::V4(ip) = entry.ip() else {
            return false;
        };
        // Private interface coordinates move with the host. A provisioned
        // public NAT mapping can legitimately be absent from local candidates.
        !(ip.is_private() || ip.is_link_local()) || observed.direct.contains(entry)
    }));
    address
}

pub fn run_discovery_bootstrap(path: &Path, sha256: &str) -> Result<()> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(16_385).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16_384 && format!("{:x}", Sha256::digest(&bytes)) == sha256,
        "bootstrap configuration size or SHA-256 mismatch"
    );
    let config: Config = serde_json::from_slice(&bytes)?;
    ensure!(
        config.chain_id > 0 && config.genesis != [0; 32] && config.protocol != [0; 32],
        "explicit native chain domain required"
    );
    let advertised = config.advertised_direct;
    let bind = bootstrap_bind(config.bind, advertised, !config.relays.is_empty())?;
    ensure!(
        config.library.is_absolute() && config.state_directory.is_absolute(),
        "bootstrap state and AOEM paths must be absolute"
    );
    let state = config.state_directory;
    #[cfg(target_os = "linux")]
    owner_files::check_private_root(&state)?;
    #[cfg(windows)]
    {
        owner_files::check_path(&state)?;
        ensure!(
            fs::metadata(&state)?.is_dir(),
            "private bootstrap state directory required"
        );
    }
    let lock_path = state.join("bootstrap.lock");
    if !lock_path.try_exists()? {
        match owner_files::create(&lock_path, b"") {
            Ok(()) => {}
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists) => {}
            Err(error) => return Err(error),
        }
    }
    #[cfg(target_os = "linux")]
    owner_files::check_private_file(&lock_path)?;
    #[cfg(windows)]
    owner_files::check_path(&lock_path)?;
    let lock = OpenOptions::new().read(true).write(true).open(lock_path)?;
    lock.try_lock()
        .context("another bootstrap owns this state")?;
    let key = state.join("transport.protected");
    let seed = state.join("carrier.protected");
    let locator = state.join("locator.json");
    let prior = locator.try_exists()?;
    ensure!(
        !prior || (key.try_exists()? && seed.try_exists()?),
        "bootstrap identity missing after publication"
    );
    let carrier_config = IrohConfigV1::new(&config.relays, config.nameserver)?
        .with_https_nameservers(&config.https_nameservers)?
        .with_bind_address(bind)?;
    let identity = provision_transport_identity(
        &key,
        config.chain_id,
        &config.library,
        &config.library_sha256,
    )?;
    if !seed.try_exists()? {
        carrier::create(&seed, config.chain_id, identity.public_key())?;
    }
    let resources = ServiceConcurrencyV1::from_host();
    let carrier = carrier_config
        .with_service_concurrency(resources.clone())
        .with_owned_service_identity(carrier::read(
            &seed,
            config.chain_id,
            identity.public_key(),
        )?)?;
    let pins = (config.chain_id, config.genesis, config.protocol);
    let authority = config
        .uca_state
        .map(|state| {
            ensure!(
                state.profile.is_absolute(),
                "bootstrap UCA state profile must be absolute"
            );
            followed_locator_authority(state.profile, state.profile_sha256, pins, resources)
        })
        .transpose()?;
    let previous = if prior {
        let old: PeerSignedRelayRecordV1 =
            serde_json::from_slice(&owner_files::read_bounded(&locator, 64 * 1024)?)?;
        ensure!(
            old.record_id == native_locator_id_v1(pins)
                && old.relay_public_key == identity.public_key(),
            "stored bootstrap locator identity or domain changed"
        );
        validate_relay_record_v1(&old, old.issued_at_ms, &identity)?;
        let endpoint = IrohServiceEndpointV1::from_record(&old)?;
        Some((old.sequence, endpoint.address.endpoint_key))
    } else {
        None
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            #[cfg(target_os = "linux")]
            use tokio::signal::unix::{signal, SignalKind};
            #[cfg(target_os = "linux")]
            let mut terminate = signal(SignalKind::terminate())?;
            #[cfg(target_os = "linux")]
            let mut interrupt = signal(SignalKind::interrupt())?;
            #[cfg(windows)]
            let mut terminate = tokio::signal::windows::ctrl_break()?;
            #[cfg(windows)]
            let mut interrupt = tokio::signal::windows::ctrl_c()?;
            let owner = tokio::time::timeout(
                Duration::from_secs(8),
                IrohEndpointOwnerV1::bind(carrier, || Ok(())),
            )
            .await??;
            let service = owner.with_continuous_service_v4(
                || Ok(()),
                |scope| {
                    Box::pin(run(
                        scope, identity, pins, advertised, locator, previous, authority,
                    ))
                },
            );
            let result = tokio::select! {
                result = service => result,
                _ = terminate.recv() => Ok(()),
                _ = interrupt.recv() => Ok(()),
            };
            let closed = owner.close().await;
            result.and(closed)
        })
}

async fn run(
    scope: &IrohScopeV1,
    identity: TransportIdentity,
    pins: Pins,
    advertised: Option<SocketAddr>,
    locator: PathBuf,
    previous: Option<(u64, [u8; 32])>,
    authority: Option<Arc<UcaLocatorAuthorityV2>>,
) -> Result<()> {
    let bound_udp_port = scope
        .bound_udp_addresses()?
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .context("bootstrap IPv4 UDP socket is missing")?
        .port();
    let mut sequence = previous.map_or(0, |(sequence, _)| sequence);
    type Session<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;
    let mut sessions: Vec<Session<'_>> = Vec::new();
    let now = Instant::now();
    let resources = scope
        .service_concurrency()
        .unwrap_or_else(ServiceConcurrencyV1::from_host);
    let mut store = new_store(now, &resources)?;
    let mut rotate_at = now + STORE_ROTATE;
    let mut next = now;
    let mut ready = false;
    let mut observed = scope.service_address()?;
    let mut address = publication_address(&observed, advertised);
    loop {
        let now = Instant::now();
        if now >= rotate_at {
            store = new_store(now, &resources)?;
            rotate_at = now + STORE_ROTATE;
            next = now;
        }
        if now >= next {
            observed = scope.service_address()?;
            address = publication_address(&observed, advertised);
            ensure!(
                previous.is_none_or(|(_, key)| key == address.endpoint_key),
                "persisted bootstrap Iroh endpoint identity changed"
            );
            next = now + REFRESH;
            // Before the first relay connection or during a relay outage,
            // keep the process alive without refreshing an unreachable route.
            if address.direct.is_empty() && address.relays.is_empty() {
                continue;
            }
            let instance = store
                .lock()
                .map_err(|_| anyhow::anyhow!("bootstrap store poisoned"))?
                .instance();
            let endpoint = publication_endpoint(
                IrohServiceEndpointV1 {
                    instance,
                    address: address.clone(),
                },
                None,
                None,
            )?
            .context("bootstrap endpoint unavailable")?;
            let wall = wall_ms()?;
            sequence = wall.max(
                sequence
                    .checked_add(1)
                    .context("locator sequence exhausted")?,
            );
            let record = sign_relay_record_v1(
                &identity,
                native_locator_id_v1(pins),
                vec![endpoint],
                wall,
                wall.checked_add(LOCATOR_TTL_MS)
                    .context("locator expiry overflow")?,
                sequence,
            )?;
            let value = encode_node_locator_v1(&record, pins)?;
            owner_files::atomic(&locator, &serde_json::to_vec(&record)?)?;
            store
                .lock()
                .map_err(|_| anyhow::anyhow!("bootstrap store poisoned"))?
                .put_node_locator_v1(
                    node_owner_id_v1(identity.public_key())?,
                    sequence,
                    Duration::from_secs(30),
                    value,
                    Instant::now(),
                )?;
            if !ready {
                writeln!(
                    std::io::stdout().lock(),
                    "{}",
                    serde_json::json!({
                        "event": "discovery_bootstrap_ready",
                        "chain_id": pins.0,
                        "announced_direct": address.direct.first(),
                        "bound_udp_port": bound_udp_port,
                        "transport_identity_sha256": format!("{:x}", Sha256::digest(identity.public_key())),
                    })
                )?;
                ready = true;
            }
        }
        tokio::select! {
            _ = tokio::time::sleep_until(next.min(rotate_at).into()) => {}
            changed = scope.service_address_changed(&observed) => {
                observed = changed?;
                let updated = publication_address(&observed, advertised);
                if updated != address {
                    address = updated;
                    next = Instant::now();
                }
            }
            _ = poll_fn(|cx| {
                let before = sessions.len();
                sessions.retain_mut(|session| session.as_mut().poll(cx).is_pending());
                if before == sessions.len() { Poll::Pending } else { Poll::Ready(()) }
            }) => {}
            incoming = scope.accept_inbound(), if sessions.len() < scope.connection_capacity() => {
                let Ok(stream) = incoming else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                let identity = identity.clone();
                let store = Arc::clone(&store);
                let authority = authority.clone();
                sessions.push(Box::pin(async move {
                    let mut stream: CarrierStreamV1<'_> = stream.into();
                    if matches!(
                        tokio::time::timeout(Duration::from_secs(3), stream.read_frame()).await,
                        Ok(Ok(entry)) if entry == DISCOVERY_ENTRY
                    ) {
                        let _ = serve_with_uca(stream, identity, pins, store, authority.as_deref()).await;
                    }
                }));
            }
        }
    }
}

fn new_store(
    now: Instant,
    resources: &Arc<ServiceConcurrencyV1>,
) -> Result<Arc<Mutex<RendezvousStoreV1>>> {
    Ok(Arc::new(Mutex::new(
        RendezvousStoreV1::with_service_resources(
            rand::random(),
            now + STORE_TTL,
            resources.clone(),
        )?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_bootstrap_binding_requires_a_relay_and_accepts_port_zero() -> Result<()> {
        assert_eq!(
            bootstrap_bind(None, None, true)?,
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        );
        let loopback: SocketAddr = "127.0.0.1:0".parse()?;
        assert_eq!(bootstrap_bind(Some(loopback), None, true)?, loopback);
        assert!(bootstrap_bind(None, None, false).is_err());
        assert!(bootstrap_bind(None, Some("127.0.0.1:41050".parse()?), true).is_err());
        Ok(())
    }

    #[test]
    fn direct_bootstrap_binding_keeps_configured_port_and_checks_publication() -> Result<()> {
        let bind: SocketAddr = "0.0.0.0:41050".parse()?;
        assert_eq!(
            bootstrap_bind(Some(bind), Some("192.0.2.1:41050".parse()?), false)?,
            bind
        );
        assert!(bootstrap_bind(Some(bind), Some("192.0.2.1:41051".parse()?), true).is_err());
        assert!(bootstrap_bind(Some(bind), Some("127.0.0.1:41050".parse()?), true).is_err());
        Ok(())
    }

    #[test]
    fn private_bootstrap_route_expires_after_interface_change() -> Result<()> {
        let old = "10.17.0.2:41050".parse()?;
        let new = "172.31.20.3:41050".parse()?;
        let mut observed = IrohAddressV1 {
            endpoint_key: [1; 32],
            direct: vec![old],
            relays: vec!["https://relay.example/".into()],
        };
        let first = publication_address(&observed, Some(old));
        assert_eq!(first.direct, vec![old]);
        observed.direct = vec![new];
        let after = publication_address(&observed, Some(old));
        assert!(after.direct.is_empty());
        assert_eq!(after.relays, first.relays);
        assert_eq!(after.endpoint_key, first.endpoint_key);
        assert!(publication_address(&observed, None).direct.is_empty());
        let mapped = "192.0.2.1:41050".parse()?;
        assert_eq!(
            publication_address(&observed, Some(mapped)).direct,
            vec![mapped]
        );
        Ok(())
    }
}
