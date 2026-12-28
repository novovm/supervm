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
use novovm_network::{
    discovery_control::{
        encode_uca_node_locator_v2, native_observation_endpoint, uca_node_locator_id_v2,
        NativeLocatorDiscoveryV1, ObserverProbeV1, NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE,
    },
    endpoint_observation::{is_public_observed_endpoint_v2, ENDPOINT_OBSERVATION_STREAM},
    novorudp::endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
    product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
};
use novovm_protocol::uca_number::{parse_identity_number, ProofPositionV2};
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
    native_observer: Option<ObserverConfig>,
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

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObserverConfig {
    bind: SocketAddr,
    /// Optional inclusive host allocation for a public observer bound to :0.
    /// The advertised address still comes exclusively from verified observations.
    bind_port_range: Option<[u16; 2]>,
    probe_ip: Option<IpAddr>,
    peer_contact: Option<ObserverContact>,
    #[serde(skip)]
    peer_directory: Option<NativeLocatorDiscoveryV1>,
    uca: String,
    witnesses: [Witness; 2],
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObserverContact {
    dynamic_probe: ObserverProbeV1,
    contact: IrohAddressV1,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Witness {
    address: Option<SocketAddr>,
    uca: String,
    public_key_hex: String,
}

fn position(number: &str) -> Result<ProofPositionV2> {
    Ok(ProofPositionV2::identity(
        parse_identity_number(number).map_err(|_| anyhow::anyhow!("invalid observer UCA"))?,
    ))
}

impl Witness {
    fn key(&self) -> Result<Vec<u8>> {
        let hex = &self.public_key_hex;
        ensure!(
            hex.len() == 2 * MLDSA65_PUBLIC_KEY_BYTES && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid witness key"
        );
        Ok((0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?)
    }
}

impl ObserverConfig {
    fn bind_socket(&self) -> Result<std::net::UdpSocket> {
        use rand::Rng;
        use std::{io::ErrorKind, net::UdpSocket};
        let Some([first, last]) = self.bind_port_range else {
            return Ok(UdpSocket::bind(self.bind)?);
        };
        ensure!(
            self.bind.port() == 0 && first >= 1024 && first <= last,
            "observer port range requires :0 and ordered nonprivileged ports"
        );
        let start = rand::thread_rng().gen_range(first..=last);
        let mut addr = self.bind;
        // Reserve on the real socket. Never fall back outside the configured range.
        for port in (start..=last).chain(first..start) {
            addr.set_port(port);
            match UdpSocket::bind(addr) {
                Ok(socket) => return Ok(socket),
                Err(err) if err.kind() == ErrorKind::AddrInUse => continue,
                Err(err) => return Err(err.into()),
            }
        }
        anyhow::bail!("native observer port range occupied")
    }

    fn peers(&self, owner: &[u8]) -> Result<Vec<(Option<SocketAddr>, Vec<u8>)>> {
        ensure!(
            !self.bind.ip().is_multicast() && !self.bind.ip().is_loopback(),
            "invalid observer bind"
        );
        let mut positions = vec![position(&self.uca)?];
        let mut networks = Vec::new();
        let mut peers: Vec<(Option<SocketAddr>, Vec<u8>)> = Vec::new();
        for w in &self.witnesses {
            let id = position(&w.uca)?;
            ensure!(
                !positions.contains(&id)
                    && w.address
                        .is_none_or(|addr| addr.is_ipv4() == self.bind.is_ipv4()
                            && is_public_observed_endpoint_v2(addr)),
                "distinct public witnesses required"
            );
            positions.push(id);
            let key = w.key()?;
            let mut ip = w.address.map(|a| a.ip());
            if let Some(directory) = &self.peer_directory {
                ensure!(
                    directory.seeds.len() == 1 && w.address.is_none(),
                    "one dynamic peer and one reverse witness required"
                );
                let seed = &directory.seeds[0];
                if seed.transport_key == key {
                    let policy = seed
                        .dynamic_probe
                        .as_ref()
                        .context("missing dynamic probe scope")?;
                    ensure!(
                        position(&policy.uca)? == id
                            && Some(policy.ip) != self.probe_ip
                            && policy.ip != self.bind.ip()
                            && policy.ip.is_ipv4() == self.bind.is_ipv4(),
                        "witness pin mismatch"
                    );
                    ip = Some(policy.ip);
                }
            }
            ensure!(
                key != owner && peers.iter().all(|p| p.1 != key) && !networks.contains(&ip),
                "duplicate observer key or network"
            );
            networks.push(ip);
            peers.push((w.address, key));
        }
        Ok(peers)
    }

    async fn verify(
        &self,
        owner: &[u8],
        peers: &[(Option<SocketAddr>, Vec<u8>)],
        check: &UcaLocatorAuthorityV2,
    ) -> Result<()> {
        for (w, peer) in self.witnesses.iter().zip(peers) {
            check(position(&w.uca)?, peer.1.clone()).await?;
        }
        check(position(&self.uca)?, owner.to_vec()).await
    }
}

// A fixed witness may only accept inbound sessions. After it restarts it
// cannot initiate a replacement, while our old session still looks established.
// Use the existing observation freshness boundary after polling for replies.
// Missing sessions are already retried by renew_configured_handshakes.
fn stale_fixed_witness(endpoint: &NativeEndpoint, configured: usize, now: Instant) -> bool {
    (0..configured).any(|peer| {
        endpoint.session_id(peer).is_some() && !endpoint.configured_observer_recent_v1(peer, now)
    })
}

// The bootstrap owns both sockets. Store rotation and shutdown follow the Iroh owner.
async fn run_observer(
    scope: &IrohScopeV1,
    config: Option<ObserverConfig>,
    identity: TransportIdentity,
    pins: Pins,
    authority: Option<Arc<UcaLocatorAuthorityV2>>,
    capacity: usize,
    mut stores: tokio::sync::watch::Receiver<Arc<Mutex<RendezvousStoreV1>>>,
) -> Result<()> {
    let Some(config) = config else {
        return std::future::pending().await;
    };
    let check = authority.context("native observer requires followed UCA state")?;
    let mut peers = config.peers(identity.public_key())?;
    let socket = Arc::new(config.bind_socket()?);
    let local_probe = match config.probe_ip {
        Some(ip) => Some(ObserverProbeV1 {
            ip,
            uca: config.uca.clone(),
            ports: config
                .bind_port_range
                .context("probe requires bounded ports")?,
        }),
        None => None,
    };
    let dynamic = if let Some(directory) = &config.peer_directory {
        directory.validate()?;
        ensure!(
            directory.pins() == pins
                && directory.seeds.len() == 1
                && peers.iter().all(|p| p.0.is_none()),
            "dynamic witness needs one same-domain directory and no static targets"
        );
        let seed = &directory.seeds[0];
        let index = peers
            .iter()
            .position(|p| p.1 == seed.transport_key)
            .context("unconfigured witness key")?;
        Some((directory, index))
    } else {
        None
    };
    let mut last_revision = 0;
    let mut prior: Option<NativeEndpoint> = None;
    let hint_stores = stores.clone();
    let share_hint = || -> Result<()> {
        if let Some(policy) = &local_probe {
            let store = hint_stores.borrow().clone();
            policy.publish(pins, &identity, &socket, &store)?;
        }
        Ok(())
    };
    let owner = position(&config.uca)?;
    let budget = NativeHandshakeBudget {
        lifetime: Duration::from_secs(4),
        retry: Duration::from_millis(40),
    };
    loop {
        if config
            .verify(identity.public_key(), &peers, &*check)
            .await
            .is_err()
        {
            eprintln!("native observer awaiting current device grants");
            tokio::time::sleep(REFRESH).await;
            continue;
        }
        share_hint()?;
        let mut deadline = u64::MAX;
        if let Some((directory, index)) = dynamic {
            // One receive owner even during first contact: answer authenticated
            // observation requests on the same bound socket while NODE_GET runs.
            let mut waiting = NativeEndpoint::listen_clients_shared(
                socket.clone(),
                identity.clone(),
                capacity,
                vec![ENDPOINT_OBSERVATION_STREAM],
                budget.clone(),
            )?;
            waiting.enable_client_reconnect_v1()?;
            waiting.observe_configured_udp_v1()?;
            if let Some(previous) = prior.take() {
                waiting.inherit_observer_admission_v1(previous)?;
            } else {
                waiting
                    .set_wire_budget_v1(NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE, Instant::now())?;
            }
            let expected = novovm_network::product_overlay::peer_id_from_mldsa65_public_key_v1(
                &peers[index].1,
            );
            let arrived = tokio::sync::Notify::new();
            let receive = async {
                let mut notified = false;
                let mut tick = tokio::time::interval(budget.retry);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    waiting.poll(wall_ms()?, Instant::now(), capacity)?;
                    if !notified
                        && waiting.peer_indices().any(|p| {
                            waiting.session_id(p).is_some()
                                && waiting.peer_id(p).ok() == Some(expected.as_str())
                        })
                    {
                        notified = true;
                        arrived.notify_one();
                    }
                }
                #[allow(unreachable_code)]
                Ok::<(), anyhow::Error>(())
            };
            let read = async {
                let refresh = tokio::time::sleep(REFRESH);
                tokio::pin!(refresh);
                // Coalesce all authenticated arrivals into at most one early
                // retry per renewal. No packet or unverified header wakes a dial.
                let mut retried = false;
                loop {
                    let result = tokio::time::timeout(
                        budget.lifetime,
                        directory.query_observer_probe(scope, &identity, &*check),
                    )
                    .await;
                    if let Ok(Ok((address, revision, expires))) = result {
                        if revision > last_revision && expires > wall_ms()? {
                            return Ok::<_, anyhow::Error>(Some((address, revision, expires)));
                        }
                    }
                    tokio::select! {
                        _=&mut refresh=>return Ok(None),
                        _=arrived.notified(), if !retried=>retried=true,
                    }
                }
            };
            let hint = tokio::select! {
                result=receive=>{result?;continue;},
                result=read=>result?,
            };
            prior = Some(waiting);
            let Some((address, revision, expires)) = hint else {
                continue;
            };
            peers[index].0 = Some(address);
            last_revision = revision;
            deadline = expires;
        }
        let configured = peers.iter().filter(|(addr, _)| addr.is_some()).count();
        let mut endpoint = NativeEndpoint::bind_shared(
            socket.clone(),
            identity.clone(),
            peers
                .iter()
                .filter_map(|(addr, key)| {
                    addr.map(|address| NativePeer {
                        address,
                        key: key.clone(),
                    })
                })
                .collect(),
            budget.clone(),
            wall_ms()?,
            Instant::now(),
        )?;
        endpoint.enable_configured_reconnect_v1()?;
        endpoint.enable_configured_route_learning_v1()?;
        endpoint.allow_clients(
            identity.clone(),
            capacity,
            vec![ENDPOINT_OBSERVATION_STREAM],
            budget.clone(),
        )?;
        endpoint.enable_client_reconnect_v1()?;
        let observations = endpoint.observe_configured_udp_v1()?;
        if let Some(previous) = prior.take() {
            endpoint.inherit_observer_admission_v1(previous)?;
        } else {
            endpoint
                .set_wire_budget_v1(NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE, Instant::now())?;
        }
        if let Some((_, key)) = peers.iter().find(|(addr, _)| addr.is_none()) {
            endpoint.enable_reverse_witness_v1(key)?;
        }
        ensure!(
            observations.responder_available_v1(),
            "observer admission unavailable"
        );
        let bound = endpoint.local_addr()?;
        let changed = tokio::sync::Notify::new();
        let mut tick = tokio::time::interval(budget.retry);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let connected = std::cell::Cell::new(false);
        let pump = async {
            let mut previous = None;
            loop {
                tick.tick().await;
                let wall = wall_ms()?;
                let now = Instant::now();
                let fresh = endpoint.configured_observer_recent_v1(0, now);
                if dynamic.is_some() && wall >= deadline && !fresh {
                    return Ok::<(), anyhow::Error>(());
                }
                let result = endpoint.poll(wall, now, capacity)?;
                if dynamic.is_none() && stale_fixed_witness(&endpoint, configured, now) {
                    // Re-enter grant verification and the normal admission
                    // handoff on the same socket. Never renew an old mapping.
                    eprintln!("native observer reauthenticating silent fixed witness");
                    return Ok(());
                }
                connected.set(fresh);
                let current = super::select_native_publication_address(
                    bound,
                    previous,
                    &[],
                    observations.current(wall),
                    wall,
                )
                .map(|w| w.address);
                if current != previous {
                    previous = current;
                    if current.is_some() {
                        changed.notify_one();
                    }
                }
                if !result.session_changes.is_empty() {
                    eprintln!(
                        "native observer session_changes={}",
                        result.session_changes.len()
                    );
                }
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let publish = async {
            loop {
                tokio::select! {
                    _ = changed.notified() => {},
                    _ = tokio::time::sleep(REFRESH) => {},
                    result = stores.changed() => result?,
                }
                if config
                    .verify(identity.public_key(), &peers, &*check)
                    .await
                    .is_err()
                {
                    return Ok::<(), anyhow::Error>(());
                }
                let wall = wall_ms()?;
                if dynamic.is_some() && !connected.get() {
                    // Re-resolve at the existing refresh boundary, never poll a port range.
                    return Ok(());
                }
                share_hint()?;
                let Some(witness) = super::select_native_publication_address(
                    bound,
                    None,
                    &[],
                    observations.current(wall),
                    wall,
                ) else {
                    eprintln!("native observer awaiting independent mapping");
                    continue;
                };
                let expires = witness.expires_at_ms.min(wall.saturating_add(30_000));
                let record = sign_relay_record_v1(
                    &identity,
                    uca_node_locator_id_v2(pins, owner)?,
                    vec![native_observation_endpoint(witness.address)?],
                    wall,
                    expires,
                    wall,
                )?;
                let bytes = encode_uca_node_locator_v2(&record, pins, owner)?;
                let store = stores.borrow().clone();
                let shared = store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("bootstrap store poisoned"))?
                    .share_own_udp_locator(&identity, pins, owner, &bytes);
                if let Err(error) = shared {
                    eprintln!("native observer publication deferred: {error}");
                    continue;
                }
                eprintln!("native observer published sequence={wall} expires={expires}");
            }
        };
        tokio::select! {
            result = pump => result?,
            result = publish => result?,
        }
        prior = Some(endpoint);
    }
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

fn read_bootstrap_config(path: &Path, sha256: &str) -> Result<Config> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(16_385).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16_384 && format!("{:x}", Sha256::digest(&bytes)) == sha256,
        "bootstrap configuration size or SHA-256 mismatch"
    );
    let mut config: Config = serde_json::from_slice(&bytes)?;
    ensure!(
        config.chain_id > 0 && config.genesis != [0; 32] && config.protocol != [0; 32],
        "explicit native chain domain required"
    );
    // One source of truth for domain, approved relays and the witness key.
    // Only the contact and signed probe scope belong in local observer config.
    if let Some(observer) = &mut config.native_observer {
        if let Some(peer) = observer.peer_contact.take() {
            let id = position(&peer.dynamic_probe.uca)?;
            let witness = observer
                .witnesses
                .iter()
                .find(|w| position(&w.uca).ok() == Some(id))
                .context("probe UCA has no pinned witness")?;
            let directory = NativeLocatorDiscoveryV1 {
                chain_id: config.chain_id,
                genesis: config.genesis,
                protocol: config.protocol,
                nameserver: config.nameserver,
                secondary_nameserver: None,
                https_nameservers: config.https_nameservers.clone(),
                relays: config.relays.clone(),
                seeds: vec![novovm_network::discovery_control::NativeLocatorSeedV1 {
                    dynamic_probe: Some(peer.dynamic_probe),
                    observer_probe: None,
                    transport_key: witness.key()?,
                    contact: peer.contact,
                }],
            };
            directory.validate()?;
            observer.peer_directory = Some(directory);
        }
    }
    Ok(config)
}

pub fn run_discovery_bootstrap(path: &Path, sha256: &str) -> Result<()> {
    let config = read_bootstrap_config(path, sha256)?;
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
                        scope,
                        identity,
                        pins,
                        advertised,
                        locator,
                        previous,
                        (authority, config.native_observer),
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
    (authority, observer): (Option<Arc<UcaLocatorAuthorityV2>>, Option<ObserverConfig>),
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
    let (store_tx, store_rx) = tokio::sync::watch::channel(store.clone());
    let native = async {
        loop {
            // Keep the directory available when the optional UDP port is occupied
            // or the interface changes. A new socket starts without evidence.
            if let Err(err) = run_observer(
                scope,
                observer.clone(),
                identity.clone(),
                pins,
                authority.clone(),
                scope.connection_capacity(),
                store_rx.clone(),
            )
            .await
            {
                eprintln!("native observer unavailable: {err}");
            }
            tokio::time::sleep(REFRESH).await;
        }
    };
    tokio::pin!(native);
    let mut listener = scope.inbound_listener()?;
    let trace = std::env::var_os("NOVOVM_TLS_DIRECTORY_TRACE").is_some();
    let mut rotate_at = now + STORE_ROTATE - REFRESH;
    let mut rotate_by = now + STORE_ROTATE;
    let mut next = now;
    let mut ready = false;
    let mut observed = scope.service_address()?;
    let mut address = publication_address(&observed, advertised);
    loop {
        let now = Instant::now();
        // Prefer a gap between sessions. A busy peer cannot hold a generation
        // open beyond the original rotation deadline.
        if now >= rotate_at && (sessions.is_empty() || now >= rotate_by) {
            let rotated = store
                .lock()
                .map_err(|_| anyhow::anyhow!("bootstrap store poisoned"))?
                .rotate_public_directory(rand::random(), now + STORE_TTL)?;
            store = Arc::new(Mutex::new(rotated));
            store_tx.send_replace(store.clone());
            rotate_at = now + STORE_ROTATE - REFRESH;
            rotate_by = now + STORE_ROTATE;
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
            _ = tokio::time::sleep_until(next.min(if now < rotate_at { rotate_at } else { rotate_by }).into()) => {}
            _ = &mut native => unreachable!(),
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
            incoming = listener.accept_setup(), if sessions.len() < scope.connection_capacity() => {
                let Ok(setup) = incoming else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                let identity = identity.clone();
                let current_store = store_tx.subscribe();
                let authority = authority.clone();
                sessions.push(Box::pin(async move {
                    // Keep setup in this session across timer/address wakes. A
                    // store rotation may have occurred while TLS was pending.
                    let Ok(stream) = setup.await else {
                        if trace {
                            eprintln!("directory inbound setup failed");
                        }
                        return;
                    };
                    let mut stream: CarrierStreamV1<'_> = stream.into();
                    if matches!(
                        tokio::time::timeout(Duration::from_secs(3), stream.read_frame()).await,
                        Ok(Ok(entry)) if entry == DISCOVERY_ENTRY
                    ) {
                        let store = current_store.borrow().clone();
                        let _ = serve_with_uca(stream, identity, pins, store, authority.as_deref()).await;
                    } else if trace {
                        eprintln!("directory inbound entry unavailable");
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
    fn static_observer_recovers_after_inbound_only_witness_restarts() -> Result<()> {
        use crate::native_pipeline::consensus::native::tests::separated_material;
        use std::net::UdpSocket;

        let (_, keys, _, _) = separated_material()?;
        let local = Arc::new(UdpSocket::bind("127.0.0.1:0")?);
        let remote = UdpSocket::bind("127.0.0.1:0")?;
        let target = remote.local_addr()?;
        let budget = NativeHandshakeBudget {
            lifetime: Duration::from_secs(4),
            retry: Duration::from_millis(40),
        };
        let start = Instant::now();
        let wall = wall_ms()?;
        let listener = || -> Result<NativeEndpoint> {
            let mut b = NativeEndpoint::listen_clients(
                remote.try_clone()?,
                keys[1].clone(),
                1,
                vec![ENDPOINT_OBSERVATION_STREAM],
                budget.clone(),
            )?;
            b.enable_client_reconnect_v1()?;
            b.observe_configured_udp_v1()?;
            Ok(b)
        };
        let observer = |prior: Option<NativeEndpoint>| -> Result<NativeEndpoint> {
            let mut g = NativeEndpoint::bind_shared(
                local.clone(),
                keys[0].clone(),
                vec![NativePeer {
                    key: keys[1].public_key().to_vec(),
                    address: target,
                }],
                budget.clone(),
                wall,
                start,
            )?;
            g.enable_configured_reconnect_v1()?;
            g.allow_clients(
                keys[0].clone(),
                1,
                vec![ENDPOINT_OBSERVATION_STREAM],
                budget.clone(),
            )?;
            g.observe_configured_udp_v1()?;
            if let Some(previous) = prior {
                g.inherit_observer_admission_v1(previous)?;
            } else {
                g.set_wire_budget_v1(NATIVE_LOCATOR_V2_RELAY_BYTES_PER_MINUTE, start)?;
            }
            Ok(g)
        };
        let connect = |g: &mut NativeEndpoint, b: &mut NativeEndpoint| -> Result<_> {
            let begin = Instant::now();
            while begin.elapsed() < budget.lifetime {
                let now = Instant::now();
                let stamp = wall + now.duration_since(start).as_millis() as u64;
                g.poll(stamp, now, 8)?;
                b.poll(stamp, now, 8)?;
                if let Some(id) = g.session_id(0) {
                    if b.session_id(0) == Some(id) {
                        return Ok(id);
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            anyhow::bail!("observer did not authenticate")
        };
        let mut g = observer(None)?;
        let mut b = listener()?;
        assert!(!stale_fixed_witness(&g, 1, start));
        let original = connect(&mut g, &mut b)?;
        assert!(!stale_fixed_witness(&g, 1, Instant::now()));
        drop(b);
        let mut b = listener()?;
        let silent = Instant::now() + STORE_TTL;
        assert!(stale_fixed_witness(&g, 1, silent));
        assert!(!stale_fixed_witness(&g, 0, silent));
        let mut replacement = observer(Some(g))?;
        assert_eq!(replacement.local_addr()?, local.local_addr()?);
        assert!(replacement.session_id(0).is_none());
        assert_ne!(connect(&mut replacement, &mut b)?, original);
        Ok(())
    }

    #[test]
    fn observer_requires_two_distinct_granted_witnesses() -> Result<()> {
        let w = |address, uca: &str, key: &str| Witness {
            address: Some(address),
            uca: uca.to_owned(),
            public_key_hex: key.repeat(MLDSA65_PUBLIC_KEY_BYTES),
        };
        let mut config = ObserverConfig {
            bind: "0.0.0.0:51000".parse()?,
            bind_port_range: None,
            probe_ip: None,
            peer_contact: None,
            peer_directory: None,
            uca: "101230".into(),
            witnesses: [
                w("8.8.8.8:51000".parse()?, "101231", "ab"),
                w("1.1.1.1:51001".parse()?, "101130", "cd"),
            ],
        };
        let owner = vec![5; MLDSA65_PUBLIC_KEY_BYTES];
        config.bind = "0.0.0.0:0".parse()?;
        let peers = config.peers(&owner)?;
        let socket = config.bind_socket()?;
        let bound = socket.local_addr()?;
        assert_ne!(bound.port(), 0);
        assert!(std::net::UdpSocket::bind(bound).is_err());
        config.bind_port_range = Some([bound.port(), bound.port()]);
        assert!(config.bind_socket().is_err());
        config.bind_port_range = Some([0, bound.port()]);
        assert!(config.bind_socket().is_err());
        config.bind_port_range = Some([bound.port(), bound.port()]);
        drop(socket);
        let socket = config.bind_socket()?;
        assert_eq!(socket.local_addr()?, bound);
        config.bind_port_range = None;
        use novovm_network::novorudp::endpoint::ObservedUdpAddressV1;
        let witness = ObservedUdpAddressV1 {
            address: "8.8.4.4:52001".parse()?,
            expires_at_ms: 200,
            independent_observers: 2,
        };
        assert_eq!(
            super::super::select_native_publication_address(bound, None, &[], [witness], 199)
                .unwrap()
                .address,
            witness.address
        );
        assert!(super::super::select_native_publication_address(
            bound,
            Some(witness.address),
            &[],
            [witness],
            200
        )
        .is_none());
        let deny: Arc<UcaLocatorAuthorityV2> =
            Arc::new(|_, _| Box::pin(async { anyhow::bail!("grant mismatch") }));
        assert!(tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(config.verify(&owner, &peers, &*deny))
            .is_err());
        assert!(config.peers(&peers[0].1).is_err());
        config.witnesses[1].address = None;
        assert!(config.peers(&owner).is_ok());
        let mut dynamic = config.clone();
        dynamic.witnesses[0].address = None;
        assert!(dynamic.peers(&owner).is_err());
        dynamic.probe_ip = Some("1.1.1.1".parse()?);
        dynamic.peer_directory = Some(NativeLocatorDiscoveryV1 {
            chain_id: 25,
            genesis: [21; 32],
            protocol: [22; 32],
            nameserver: "127.0.0.1".parse()?,
            secondary_nameserver: None,
            https_nameservers: vec![],
            relays: vec!["https://relay.example.com/".into()],
            seeds: vec![novovm_network::discovery_control::NativeLocatorSeedV1 {
                transport_key: peers[0].1.clone(),
                observer_probe: None,
                dynamic_probe: Some(ObserverProbeV1 {
                    uca: dynamic.witnesses[0].uca.clone(),
                    ip: "8.8.8.8".parse()?,
                    ports: [31056, 31057],
                }),
                contact: IrohAddressV1 {
                    endpoint_key: [3; 32],
                    direct: vec!["8.8.8.8:42054".parse()?],
                    relays: vec![],
                },
            }],
        });
        assert!(dynamic.peers(&owner)?.iter().all(|p| p.0.is_none()));
        dynamic.probe_ip = Some("8.8.8.8".parse()?);
        assert!(dynamic.peers(&owner).is_err());
        dynamic.probe_ip = None;
        dynamic.witnesses.swap(0, 1);
        assert!(dynamic.peers(&owner).is_ok());
        dynamic.peer_directory.as_mut().unwrap().seeds[0].transport_key = peers[1].1.clone();
        assert!(dynamic.peers(&owner).is_err());
        config.witnesses[1].address = Some("8.8.8.8:51001".parse()?);
        assert!(config.peers(&owner).is_err());
        config.witnesses[1].address = Some("1.1.1.1:51001".parse()?);
        config.witnesses[1].uca = config.uca.clone();
        assert!(config.peers(&owner).is_err());
        assert!(
            super::super::select_native_publication_address(config.bind, None, &[], [], 123)
                .is_none()
        );
        Ok(())
    }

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
