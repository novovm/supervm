//! A's ASAS application consumes the existing NOVONET-authenticated principal.
//! This module owns only bounded IPC dispatch, never a socket or node key.
use anyhow::{ensure, Context, Result};
use novovm_asas_plugin::{Worker, MAX_FRAME_BYTES};
use novovm_network::native_application::{
    ApplicationFutureV1, AuthenticatedApplicationPeerV1, NativeApplicationHandlerV1,
    NativeApplicationRouteV1, MAX_JOBS,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
pub(crate) mod auth;

pub(crate) const LOCATOR_CHANGE: u8 = 0x40;
// Only on native desktop startup. V1 native handoff receipts intentionally
// omit the catalog. V2 asks for the full, fixed subscription after login.
pub(crate) const NATIVE_CATALOG_V2: u64 = 2;

fn initial_catalog(operation: &str, input: &Value, native: bool) -> bool {
    native && operation == "login_complete" && input["initialHealth"] == NATIVE_CATALOG_V2
}
pub const STREAM: u64 = u64::from_be_bytes(*b"NVASAS01");
pub fn domain() -> [u8; 32] {
    Sha256::digest(b"novonet.application.asas.v1\0").into()
}

// Opt-in correlation for one authenticated principal. Never log its name,
// peer identifier or network address.
fn observed_transport(
    target: Option<&str>,
    principal: &str,
    source: Option<std::net::SocketAddr>,
) -> Option<&'static str> {
    if principal.is_empty() || target != Some(principal) {
        return None;
    }
    Some(match source {
        Some(std::net::SocketAddr::V4(_)) => "udp4",
        Some(std::net::SocketAddr::V6(_)) => "udp6",
        None => "carrier",
    })
}

fn timing(event: &str, operation: &str, result: &str) {
    novovm_network::native_application::timing::record(
        "router",
        format_args!("{event} {operation} {result}"),
    );
    let Ok(until) = std::env::var("NOVOVM_ASAS_TIMING_UNTIL") else {
        return;
    };
    if let (Ok(until), Ok(now)) = (
        until.parse::<u64>(),
        novovm_network::product_rendezvous_daemon::now_ms(),
    ) {
        if now < until {
            eprintln!("ASAS timing {now} router {event} {operation} {result}");
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    operation: String,
    #[serde(default)]
    input: Value,
}
struct Work {
    peer: AuthenticatedApplicationPeerV1,
    principal: String,
    request: Request,
    reply: oneshot::Sender<Result<Vec<u8>>>,
}
use novovm_network::uca_devices::NumberedDevices;
struct Handler {
    devices: Arc<NumberedDevices>,
    uca_login: bool,
    wake: Arc<tokio::sync::Notify>,
    peers: BTreeMap<String, String>,
    queue: mpsc::Sender<Work>,
    available: Arc<AtomicBool>,
}
impl NativeApplicationHandlerV1 for Handler {
    fn permits_application_carrier(&self, id: &str) -> bool {
        self.uca_login
            && self.available.load(Ordering::Acquire)
            && (self.peers.contains_key(id) || self.devices.registered(id).is_some()
              // V8, application stream only. Pending slots allow a login challenge,
              // never mailbox, worker access or a persistent principal.
              || self.devices.has_pending())
    }
    fn locator_wake(&self) -> Option<Arc<tokio::sync::Notify>> {
        Some(self.wake.clone())
    }
    fn closed(&self) {
        self.available.store(false, Ordering::Release);
    }
    fn request(&self, peer: AuthenticatedApplicationPeerV1, input: Vec<u8>) -> ApplicationFutureV1 {
        let pinned = self.peers.get(peer.id()).cloned();
        let devices = self.devices.clone();
        let queue = self.queue.clone();
        let available = self.available.clone();
        Box::pin(async move {
            ensure!(
                available.load(Ordering::Acquire) && peer.is_current(),
                "ASAS unavailable or session retired"
            );

            ensure!(
                input.len() < MAX_FRAME_BYTES,
                "ASAS application request budget"
            );
            let mut request: Request = serde_json::from_slice(&input)?;
            ensure!(
                [
                    "capabilities",
                    "submit",
                    "events",
                    "result",
                    "cancel",
                    "claude_input",
                    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                    "network_attach",
                    "login_begin",
                    "login_resume",
                    "login_complete"
                ]
                .contains(&request.operation.as_str()),
                "ASAS unsupported network operation"
            );
            let number = if pinned.is_some() {
                None
            } else if let Some(n) = devices.registered(peer.id()) {
                Some(n)
            } else {
                ensure!(
                    devices.has_pending()
                        && matches!(request.operation.as_str(), "login_begin" | "login_complete"),
                    "ASAS node has no application grant"
                );
                None
            };
            if pinned.is_none() && request.operation == "login_begin" {
                let n = request.input["uca_number"]
                    .as_str()
                    .context("missing number")?;
                ensure!(
                    devices.accepts_candidate(n, peer.id())
                        && number.as_deref().is_none_or(|old| old == n),
                    "ASAS number not permitted"
                );
            }
            // Empty principal is restricted to the two login messages. Only the
            // verified gate can promote it, never a request-supplied principal.
            let principal = pinned.unwrap_or_default();
            if request.operation == "events" {
                let object = request
                    .input
                    .as_object_mut()
                    .context("ASAS event input required")?;
                object.insert(
                    "waitMs".into(),
                    if object.get("waitMs").and_then(Value::as_u64) == Some(0) {
                        0.into()
                    } else {
                        1000.into()
                    },
                );
            }
            #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
            let nic = if request.operation == "network_attach" {
                ensure!(
                    principal.is_empty()
                        && number.as_deref().is_some()
                        && number.as_deref() == request.input["uca_number"].as_str()
                        && peer.local_nic_configured(),
                    "unprovisioned NIC peer"
                );
                Some(peer.clone())
            } else {
                None
            };
            let (reply, result) = oneshot::channel();
            queue
                .try_send(Work {
                    peer,
                    principal,
                    request,
                    reply,
                })
                .map_err(|_| anyhow::anyhow!("ASAS busy or unavailable"))?;
            let response = result
                .await
                .context("ASAS worker disconnected; inspect original task")??;
            #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
            if let Some(peer) = nic {
                if crate::asas_sync::check_reply("network_attach", &response).is_err() {
                    return Ok(response);
                }
                if let Err(error) = peer.local_nic_ready(false).await {
                    peer.retire_local_nic();
                    // Only after the worker verified the current device grant.
                    // A driver failure confers neither login nor application access.
                    if peer.managed_nic_granted() {
                        return Ok(serde_json::to_vec(&serde_json::json!({"networkAttached":0}))?);
                    }
                    return Err(error);
                }
            }
            Ok(response)
        })
    }
}
/// Live bound sockets. Keep the primary port for old peers and the
/// separately bound IPv4 socket for negotiated on-link hints.
#[derive(Default)]
pub struct ListenerAddresses {
    primary: std::sync::OnceLock<std::net::SocketAddr>,
    paired: std::sync::RwLock<Option<std::net::SocketAddr>>,
}

impl ListenerAddresses {
    pub fn set_primary(&self, addr: std::net::SocketAddr) {
        let _ = self.primary.set(addr);
    }

    pub fn set_paired(&self, addr: std::net::SocketAddr) {
        if addr.is_ipv4() {
            if let Ok(mut bound) = self.paired.write() {
                *bound = Some(addr);
            }
        }
    }

    fn ipv4(&self) -> Option<std::net::SocketAddr> {
        let primary = *self.primary.get()?;
        if primary.is_ipv4() {
            Some(primary)
        } else {
            *self.paired.read().ok()?
        }
    }
}

pub type ObservationAuthority = (
    (u64, [u8; 32], [u8; 32]),
    Arc<novovm_network::discovery_control::UcaLocatorAuthorityV2>,
);
type LoginObservation = Box<dyn FnMut(&str, Option<std::net::SocketAddr>) + Send>;

pub struct RouteDriverV1 {
    devices: Arc<NumberedDevices>,
    numbers: BTreeMap<String, String>,
    binding: novovm_network::novorudp::stun::Mapping,
    wake: Arc<tokio::sync::Notify>,
    observe_login: Option<LoginObservation>,
    worker: Worker,
    queue: mpsc::Receiver<Work>,
    available: Arc<AtomicBool>,
    login: Option<auth::LoginGate>,
    listener_address: Arc<ListenerAddresses>,
}
impl RouteDriverV1 {
    pub fn new(
        worker: Worker,
        peers: BTreeMap<String, String>,
    ) -> (Self, NativeApplicationRouteV1) {
        Self::with_admission(worker, peers, false, Arc::default())
    }
    fn with_admission(
        worker: Worker,
        peers: BTreeMap<String, String>,
        uca_login: bool,
        devices: Arc<NumberedDevices>,
    ) -> (Self, NativeApplicationRouteV1) {
        let (queue, receive) = mpsc::channel(MAX_JOBS);
        let available = Arc::new(AtomicBool::new(true));
        let wake = Arc::new(tokio::sync::Notify::new());
        let numbers = peers
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix("uca:")?.to_owned(), v.clone())))
            .collect();
        let handler = Arc::new(Handler {
            devices: devices.clone(),
            uca_login,
            wake: wake.clone(),
            peers,
            queue,
            available: available.clone(),
        });
        (
            Self {
                devices,
                numbers,
                worker,
                wake,
                queue: receive,
                available,
                login: None,
                observe_login: None,
                listener_address: Arc::default(),
                binding: Default::default(),
            },
            NativeApplicationRouteV1 {
                stream: STREAM,
                domain: domain(),
                handler,
            },
        )
    }
    /// Start the two pinned subprocesses together. Neither route nor handler is
    /// available until both the worker health check and authority hello succeed.
    pub async fn start(
        config: &novovm_asas_plugin::Config,
        identity: novovm_network::product_overlay::TransportIdentity,
    ) -> Result<(Self, NativeApplicationRouteV1)> {
        config.validate()?;
        let Some(authority) = &config.uca_authority else {
            return Ok(Self::new(
                Worker::start(config).await?,
                config.network_peers.clone(),
            ));
        };
        let dir = config
            .service_config
            .with_extension("uca-devices")
            .join(format!("{:x}", Sha256::digest(identity.public_key())));
        let devices = NumberedDevices::open(
            &dir,
            config
                .network_peers
                .keys()
                .filter_map(|key| key.strip_prefix("uca:")),
        )?;
        // Worker::start checks the entry digest before its first await.
        // Both child handles kill on drop if the other initialization fails.
        let (worker, gate) = tokio::try_join!(
            biased;
            Worker::start(config),
            auth::LoginGate::start(authority, identity),
        )?;
        let (mut driver, route) = Self::with_admission(
            worker,
            config.network_peers.clone(),
            true,
            Arc::new(devices),
        );
        driver.login = Some(gate);
        Ok((driver, route))
    }
    pub fn observation_authority(&self) -> Option<ObservationAuthority> {
        self.login.as_ref()?.locator()
    }
    pub fn observe_udp_login(
        &mut self,
        mut observe: impl FnMut(&str, std::net::SocketAddr) + Send + 'static,
    ) {
        self.observe_route_login(move |id, source| {
            if let Some(addr) = source {
                observe(id, addr);
            }
        });
    }
    /// Notify the service owner after authentication. A carrier has no UDP source.
    pub fn observe_route_login(
        &mut self,
        observe: impl FnMut(&str, Option<std::net::SocketAddr>) + Send + 'static,
    ) {
        self.observe_login = Some(Box::new(observe));
    }
    /// Set once by the owner of this listener, never by the worker.
    pub fn binding(&self) -> novovm_network::novorudp::stun::Mapping {
        self.binding.clone()
    }
    pub fn listener_address(&self) -> Arc<ListenerAddresses> {
        self.listener_address.clone()
    }
    pub async fn run(&mut self) -> Result<()> {
        let result = self.run_inner().await;
        self.available.store(false, Ordering::Release);
        self.queue.close();
        result
    }
    async fn run_inner(&mut self) -> Result<()> {
        let mut subscriptions =
            BTreeMap::<[u8; 16], (String, AuthenticatedApplicationPeerV1, bool)>::new();
        loop {
            subscriptions.retain(|_, (_, peer, _)| peer.is_current());
            let mut work = tokio::select! {
                _ = self.wake.notified() => {
                    for (_, peer, opted_in) in subscriptions.values() {
                        if *opted_in && peer.is_current() { peer.notify_change(LOCATOR_CHANGE); }
                    }
                    continue;
                },
                changes = self.worker.next_changes() => {
                    let changes = changes?;
                    for (principal,peer,_) in subscriptions.values() {
                        if let Some(bits)=changes.get(&(principal.clone(),peer.id().to_owned())) {
                            if peer.is_current() { peer.notify_change(*bits & !LOCATOR_CHANGE); }
                        }
                    }
                    continue;
                },
                work = self.queue.recv() => match work {
                    Some(work) => work,
                    None => anyhow::bail!("ASAS route closed; other L3 services continue"),
                },
            };
            if work.reply.is_closed() || !work.peer.is_current() {
                continue;
            }
            let numbered = work.principal.is_empty();
            if numbered {
                if let Some(n) = self.devices.registered(work.peer.id()) {
                    if let Some(p) = self.numbers.get(&n) {
                        work.principal = p.clone();
                    }
                }
            }
            let operation = work.request.operation;
            let mut input = work.request.input;
            let native = work.peer.authenticated_udp_source().is_some();
            let format = (operation == "login_begin")
                .then(|| input.as_object_mut()?.remove("compactChallenge"))
                .flatten();
            let offer_catalog = native && format == Some(NATIVE_CATALOG_V2.into());
            let offer_lan = !native && format == Some(crate::asas_lan::CHALLENGE.into());
            let compact = offer_catalog || offer_lan || format == Some(1.into());
            let lan_scope = (operation == "login_complete" && !native)
                .then(|| input.as_object_mut()?.remove("onLinkScope"))
                .flatten();
            let continuity = operation == "capabilities"
                && input
                    .as_object_mut()
                    .and_then(|v| v.remove("continuityOnly"))
                    == Some(1.into())
                && work.peer.authenticated_udp_source().is_none()
                && self.login.is_some()
                && input["subscribeChanges"] == 1
                && subscriptions.get(&work.peer.session_id()).is_some_and(
                    |(principal, peer, _)| {
                        principal == &work.principal
                            && peer.id() == work.peer.id()
                            && peer.is_current()
                    },
                );
            // Only the fixed read-only subscription may accompany a device proof.
            // Never take an operation, principal or worker input from this flag.
            let resume = operation == "login_resume";
            let full_catalog = initial_catalog(&operation, &input, native);
            let initial = resume
                || full_catalog
                || (operation == "login_complete"
                    && input.get("initialHealth") == Some(&Value::from(1)));
            if initial && !resume {
                input.as_object_mut().unwrap().remove("initialHealth");
            }
            let reverse = resume
                || (initial
                    && work.peer.authenticated_udp_source().is_some()
                    && input
                        .as_object_mut()
                        .and_then(|v| v.remove("nativeReverseDial"))
                        == Some(1.into()));
            let split_pulse = resume
                || (reverse
                    && input
                        .as_object_mut()
                        .and_then(|v| v.remove("separateUdpPulses"))
                        == Some(1.into()));
            let locator = initial
                || operation == "capabilities"
                    && input
                        .as_object_mut()
                        .and_then(|v| v.remove("nativeLocatorChange"))
                        == Some(1.into());
            let refresh_binding = operation == "capabilities"
                && input
                    .as_object_mut()
                    .and_then(|v| v.remove("refreshPrivateBinding"))
                    == Some(1.into());
            let mut candidate = if matches!(operation.as_str(), "capabilities" | "login_complete") {
                input
                    .as_object_mut()
                    .and_then(|v| v.remove("privateBinding"))
                    .and_then(|v| v.as_str()?.parse::<std::net::SocketAddr>().ok())
            } else {
                None
            };
            let pulse = (initial && work.peer.authenticated_udp_source().is_some())
                || (operation == "capabilities" || initial)
                    && input
                        .as_object_mut()
                        .and_then(|v| v.remove("nativeIdlePulse"))
                        == Some(1.into());
            timing("start", &operation, "-");
            let mut stage = "authorization";
            let result = async {
                let mut operation = operation.as_str();
                #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                if operation == "network_attach" {
                    let n = input["uca_number"].as_str().context("missing NIC owner")?;
                    ensure!(
                        numbered
                            && self.numbers.contains_key(n)
                            && self.devices.registered(work.peer.id()).as_deref() == Some(n),
                        "NIC requires an existing device registration"
                    );
                    let gate = self.login.as_mut().context("missing device authority")?;
                    let reply = gate
                        .request(&work.peer, operation, &input)
                        .await?
                        .context("missing NIC response")?;
                    return Ok(serde_json::to_vec(&reply)?);
                }
                let mut completion = None;
                let mut original = None;
                if let Some(gate) = &mut self.login {
                    // Start alongside the authority lookup for a pinned carrier peer.
                    // Release the result only after the bound session passes authorization.
                    if operation == "login_begin" && work.peer.authenticated_udp_source().is_none()
                    {
                        self.binding.request();
                    }
                    let authorized = if resume {
                        let channels: [u8; 32] = serde_json::from_value(input.clone())?;
                        let source = subscriptions
                            .values()
                            .find(|(principal, peer, opted)| {
                                *opted
                                    && principal == &work.principal
                                    && work.peer.native_continuation(peer).ok() == Some(channels)
                            })
                            .context("no matching carrier subscription")?
                            .1
                            .clone();
                        let response = gate.resume_native(&work.peer, &source, channels).await?;
                        original = Some(source);
                        Some(response)
                    } else {
                        gate.request(&work.peer, operation, &input).await?
                    };
                    if numbered && operation != "login_begin" {
                        let (n, key) = gate
                            .current_device(&work.peer)
                            .context("numbered login required")?;
                        let principal = self.numbers.get(n).context("no numbered grant")?;
                        if operation == "login_complete" {
                            self.devices.bind_verified(n, &work.peer, key)?;
                        }
                        ensure!(
                            self.devices.registered(work.peer.id()).as_deref() == Some(n),
                            "device not registered"
                        );
                        work.principal = principal.clone();
                    }
                    if let Some(mut response) = authorized {
                        ensure!(work.peer.is_current(), "login session retired");
                        if compact {
                            response = novovm_network::native_application::compact_login_challenge(
                                response,
                            )?;
                            if offer_catalog {
                                response["nativeCatalog"] = NATIVE_CATALOG_V2.into();
                            } else if offer_lan {
                                response["onLinkVersion"] = 1.into();
                            }
                        }
                        if (resume || operation == "login_complete")
                            && response["status"] == "authenticated"
                        {
                            // Only after the bound proof and the live session are verified.
                            if work.peer.authenticated_udp_source().is_none() {
                                if let Some(addr) =
                                    candidate.and_then(|a| self.binding.return_once(a))
                                {
                                    response["privateBinding"] = addr.to_string().into();
                                    candidate = None;
                                }
                            }
                            if let Some(observe) = &mut self.observe_login {
                                observe(work.peer.id(), work.peer.authenticated_udp_source());
                            }
                            if let Some(port) = self.listener_address.primary.get() {
                                attach_listener(&mut response, *port);
                                // Private to this already-authorized carrier. Do not add
                                // interface lists to worker, directory or subscription data.
                                if let Some(endpoint) = lan_scope.as_ref().and_then(|scope| {
                                    let local = self.listener_address.ipv4()?;
                                    let ip = crate::asas_lan::listener_hint(
                                        local, work.peer.session_id(), scope,
                                    )?;
                                    Some(std::net::SocketAddr::from((ip, local.port())))
                                }) {
                                    response["onLinkEndpoint"] = endpoint.to_string().into();
                                }
                            }
                        }
                        if !initial {
                            if operation == "login_complete"
                                && work.peer.authenticated_udp_source().is_none()
                            {
                                response["nativeContinuation"] = 1.into();
                            }
                            return Ok(serde_json::to_vec(&response)?);
                        }
                        ensure!(
                            response["status"] == "authenticated",
                            "initial login rejected"
                        );
                        completion = Some(response);
                        operation = "capabilities";
                        input = serde_json::json!({"subscribeChanges":1,"acceptEditsCapability":1});
                        // No await or caller-controlled operation between the fresh
                        // grant read and this fixed, read-only initial subscription.
                        ensure!(
                            work.peer.is_current()
                                && gate.status(&work.peer)["status"] == "authenticated",
                            "initial subscription not authorized"
                        );
                    }
                } else {
                    ensure!(
                        !operation.starts_with("login_"),
                        "UCA login not configured on A"
                    );
                }
                let subscribe = operation == "capabilities" && input["subscribeChanges"] == 1;
                ensure!(
                    !work.principal.is_empty() && (!numbered || self.login.is_some()),
                    "missing verified principal"
                );
                stage = "worker";
                let mut value = self
                    .worker
                    .request_from_node(
                        &work.principal,
                        Some(work.peer.id()),
                        self.login.is_some(),
                        operation,
                        input,
                    )
                    .await?;
                stage = "reply";
                ensure!(
                    work.peer.is_current() && original.as_ref().is_none_or(|p| p.is_current()),
                    "ASAS session retired while executing; no replay"
                );
                if operation == "capabilities" {
                    if let Some(obj) = value.as_object_mut() {
                        obj.remove("privateBinding");
                    }
                    if subscribe && value["workerChanges"] == 1 {
                        subscriptions.insert(
                            work.peer.session_id(),
                            (
                                work.principal.clone(),
                                work.peer.clone(),
                                locator && self.login.is_some(),
                            ),
                        );
                        value["changeStream"] = 1.into();
                        if pulse {
                            work.peer.enable_idle_pulse();
                            if reverse && self.login.is_some() {
                                work.peer.enable_reverse_dial();
                                if split_pulse {
                                    work.peer.enable_separate_udp_pulses();
                                }
                            }
                            if work.peer.authenticated_udp_source().is_some()
                                && self.login.is_some()
                            {
                                let mut matching =
                                    subscriptions.values().filter(|(principal, peer, opted)| {
                                        *opted
                                            && principal == &work.principal
                                            && peer.id() == work.peer.id()
                                            && peer.is_current()
                                            && peer.authenticated_udp_source().is_none()
                                    });
                                if let Some((_, spare, _)) = matching.next() {
                                    if matching.next().is_none() {
                                        work.peer.signal_loss_via(
                                            spare,
                                            novovm_network::native_application::REVERSE_PULSE_LOST,
                                        );
                                    }
                                }
                            }
                            value["nativeIdlePulse"] = 1.into();
                            if work.peer.authenticated_udp_source().is_some() {
                                value["nativeReversePulse"] = 1.into();
                            }
                            value["nativeIdlePulseMs"] =
                                (novovm_network::native_application::PULSE_INTERVAL.as_millis()
                                    as u64)
                                    .into();
                        }
                    }
                    value["remoteRouteReady"] = true.into();
                    value["ucaLogin"] = self
                        .login
                        .as_ref()
                        .map(|gate| gate.status(&work.peer))
                        .unwrap_or_else(
                            || serde_json::json!({"version":1,"status":"not_configured"}),
                        );
                    if value["ucaLogin"]["status"] == "authenticated" {
                        if value["remoteRouteReady"] == true && work.peer.is_current() {
                            static TARGET: std::sync::OnceLock<Option<String>> =
                                std::sync::OnceLock::new();
                            let target = TARGET
                                .get_or_init(|| std::env::var("NOVOVM_ASAS_TIMING_PRINCIPAL").ok());
                            if let Some(path) = observed_transport(
                                target.as_deref(),
                                &work.principal,
                                work.peer.authenticated_udp_source(),
                            ) {
                                let path = work.peer.current_carrier_kind().unwrap_or(path);
                                novovm_network::native_application::timing::record(
                                    "target",
                                    format_args!("authenticated capabilities ready path={path}"),
                                );
                            }
                        }
                        // The listener's observation can arrive during the worker read.
                        // Login consumes the offer only on an actual return probe.
                        if locator && subscribe && work.peer.authenticated_udp_source().is_none() {
                            if let Some(peer_addr) = candidate {
                                let reply = if refresh_binding {
                                    self.binding.refresh_return_once(peer_addr).await
                                } else {
                                    self.binding.return_once(peer_addr)
                                };
                                ensure!(work.peer.is_current(), "retired during address refresh");
                                if let Some(addr) = reply {
                                    value["privateBinding"] = addr.to_string().into();
                                }
                            }
                        }
                        if let Some(port) = self.listener_address.primary.get() {
                            attach_listener(&mut value["ucaLogin"], *port);
                        }
                    }
                }
                if continuity {
                    value = novovm_network::native_application::carrier_continuity_receipt(value)?;
                }
                if let Some(mut login) = completion {
                    if native && !full_catalog {
                        value = novovm_network::native_application::native_handoff_receipt(
                            &login, value,
                        )?;
                    } else if !native && value["changeStream"] == 1 {
                        value["carrierDeviceReference"] = 1.into();
                        login["nativeContinuation"] = 1.into();
                    }
                    if !resume {
                        login["initialHealth"] = value;
                        value = login;
                    }
                }
                let bytes = serde_json::to_vec(&value)?;
                ensure!(bytes.len() < MAX_FRAME_BYTES, "ASAS result budget");
                Ok(bytes)
            }
            .await;
            let waiting = crate::asas_sync::waiting_reply(&operation, stage, &result);
            if result.is_err() {
                #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
                if stage == "authorization" {
                    work.peer.retire_local_nic();
                }
                if waiting.is_none() {
                    timing("reject_at", &operation, stage);
                }
            }
            if let Some(status) = waiting {
                timing("finish", &operation, "authority_syncing");
                let _ = work.reply.send(Ok(status));
                continue;
            }
            timing(
                "finish",
                &operation,
                if result.is_ok() {
                    "accepted"
                } else {
                    "rejected"
                },
            );
            let _ = work.reply.send(result);
        }
    }
    pub async fn shutdown(&mut self) -> Result<()> {
        self.available.store(false, Ordering::Release);
        self.queue.close();
        tokio::time::timeout(Duration::from_secs(31), self.worker.shutdown()).await?
    }
}

#[cfg(test)]
#[path = "asas_route_tests.rs"]
mod tests;

#[test]
fn lan_uses_bound_companion_port_and_tracks_rebinding() {
    let addresses = ListenerAddresses::default();
    addresses.set_primary("[2001:db8::5]:55000".parse().unwrap());
    assert!(addresses.ipv4().is_none());
    let a = "192.168.7.1:51000".parse().unwrap();
    let b = "10.0.2.2:51222".parse().unwrap();
    addresses.set_paired(a);
    assert_eq!(addresses.ipv4(), Some(a));
    addresses.set_paired(b);
    assert_eq!(addresses.ipv4(), Some(b));
    assert_eq!(addresses.primary.get().unwrap().port(), 55000);
}

// Only authenticated peers receive a private overlay locator. Never export
// host LAN addresses, interface lists or relay addresses to a directory.
pub(crate) fn overlay_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => u32::from(v) >> 22 == 0x64400000 >> 22,
        std::net::IpAddr::V6(v) => v.segments()[0] & 0xfe00 == 0xfc00,
    }
}
fn attach_listener(login: &mut serde_json::Value, addr: std::net::SocketAddr) {
    login["nativePort"] = addr.port().into();
    if overlay_ip(addr.ip()) {
        login["nativeOverlayIp"] = addr.ip().to_string().into();
    }
}
