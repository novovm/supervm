//! Request leases for authorized native UCA proof workers.
use super::super::super::sync_installed_chain_pinned;
use super::*;
use crate::native_pipeline::consensus::native::MessageDomain;
use crate::native_pipeline::service::client::operator::receipt_proof::Download;
use crate::native_pipeline::service::network::{
    discovery::join::Profile,
    query_carrier::{
        connect_route_observed, connect_selected_route, prove_novonet_device_pair, QuerySession,
        UCA_PROTECTED_SELECTOR,
    },
    CarrierStreamV1,
};
use novovm_network::{
    iroh_transport::{IrohAddressV1, IrohEndpointOwnerV1, IrohScopeV1},
    product_directory::{validate_relay_record_v1, PeerSignedRelayRecordV1},
    product_overlay::TransportIdentity,
    transport_binding::BoundSecureChannelV1,
};
use novovm_protocol::{native_query::UcaIdentityIdV1, uca_number::ProofPositionV2};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    num::NonZeroU64,
    rc::Rc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchConfig {
    state: PathBuf,
    #[serde(default)]
    bind: Option<SocketAddr>,
    deadline_seconds: NonZeroU64,
    attempt_seconds: NonZeroU64,
    workers: Vec<WorkerPin>,
    network_identity: Option<UcaIdentityIdV1>,
    #[serde(default)]
    jobs: Vec<ProofSpec>,
}

struct DeviceCredential {
    identity: UcaIdentityIdV1,
    profile: PathBuf,
    profile_pin: String,
}

impl DeviceCredential {
    fn open(
        identity: Option<UcaIdentityIdV1>,
        profile: &Path,
        profile_pin: &str,
    ) -> Result<Option<Rc<Self>>> {
        identity
            .map(|identity| {
                Ok(Rc::new(Self {
                    identity,
                    profile: profile.canonicalize()?,
                    profile_pin: profile_pin.to_owned(),
                }))
            })
            .transpose()
    }

    async fn present(
        &self,
        stream: &mut CarrierStreamV1<'_>,
        channel: &mut BoundSecureChannelV1,
        domain: &MessageDomain,
        expected_uca: Option<ProofPositionV2>,
    ) -> Result<()> {
        let (own, peer) = prove_novonet_device_pair(stream, channel, &self.identity)
            .await
            .context("verifying both devices on the original NOVONET chain")?;
        let profile = self.profile.clone();
        let profile_pin = self.profile_pin.clone();
        let own_review = own.review(
            domain.chain_id,
            domain.genesis,
            channel.local_identity_public_key(),
        );
        let peer_review = peer.review(
            domain.chain_id,
            domain.genesis,
            channel.remote_identity_public_key(),
        );
        tokio::task::spawn_blocking(move || {
            let mut authority = InstalledUcaAuthority::open(&profile, &profile_pin)?;
            if !authority.knows_finalized_height(own.height)? {
                sync_installed_chain_pinned(&profile, &profile_pin)
                    .context("synchronizing the original chain for NOVONET device proofs")?;
            }
            if authority.uses_uca_proof_positions()
                && authority.resolve_uca_identity(&own.identity).is_err()
            {
                super::super::super::sync_installed(&profile, Some(&profile_pin), true)
                    .context("synchronizing certified NOVONET UCA address state")?;
            }
            let own_statement = authority.verify(&own_review, &own.proof)?;
            let peer_statement = authority.verify(&peer_review, &peer.proof)?;
            ensure!(
                expected_uca.is_none() || authority.uses_uca_proof_positions(),
                "a UCA V2 route requires the UCA V2 genesis domain"
            );
            ensure!(
                own_statement.block_hash == peer_statement.block_hash
                    && own_statement.state_root == peer_statement.state_root,
                "NOVONET device proofs disagree on the finalized state"
            );
            if authority.uses_uca_proof_positions() {
                if let Some(expected) = expected_uca {
                    ensure!(
                        authority.resolve_uca_identity(&peer.identity)?.position == expected,
                        "authenticated worker does not own the addressed UCA"
                    );
                }
                for (identity, statement) in [
                    (&own.identity, &own_statement),
                    (&peer.identity, &peer_statement),
                ] {
                    let address = authority.resolve_uca_identity(identity)?;
                    ensure!(
                        address.state_root == statement.state_root,
                        "NOVONET device and logical address use different certified states"
                    );
                }
            }
            Ok::<(), anyhow::Error>(())
        })
        .await?
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerPin {
    #[serde(default)]
    locator: Option<PathBuf>,
    #[serde(default)]
    transport_sha256: String,
    #[serde(default)]
    discovery_transport_key: Option<Vec<u8>>,
    #[serde(default)]
    uca_number: Option<String>,
}

impl WorkerPin {
    fn identity(&self) -> &str {
        self.uca_number.as_deref().unwrap_or(&self.transport_sha256)
    }

    fn position(&self) -> Result<Option<ProofPositionV2>> {
        self.uca_number
            .as_deref()
            .map(|number| {
                let position: ProofPositionV2 = number.parse()?;
                ensure!(
                    position.proof_index == ProofPositionV2::IDENTITY && position.block_height > 0,
                    "worker number must name a UCA identity proof"
                );
                Ok(position)
            })
            .transpose()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lease {
    worker: String,
    until_ms: u64,
}

fn lease_path(state: &Path, job: &[u8; 32]) -> PathBuf {
    state.join(format!("{}.lease", hex(job)))
}

fn recover_lease(state: &Path, job: &[u8; 32]) -> Result<Option<Lease>> {
    match read_cache_file(&lease_path(state, job), 1024) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct Queued {
    spec: ProofSpec,
    wire: UcaProofJob,
    enqueued: Instant,
    attempts: usize,
    missed: BTreeMap<String, Instant>,
    recovered: Option<Lease>,
}

#[derive(Default)]
struct Batch {
    ready: VecDeque<Queued>,
    completed: BTreeMap<[u8; 32], serde_json::Value>,
    failures: BTreeMap<String, u64>,
    last_errors: BTreeMap<String, String>,
}

struct Coordinator {
    state: PathBuf,
    batch: RefCell<Batch>,
    profile: PathBuf,
    profile_pin: String,
    discovery_profile: Rc<Profile>,
    discovery_base: PathBuf,
    device_credential: Option<Rc<DeviceCredential>>,
    domain: MessageDomain,
    identity: TransportIdentity,
    deadline: Instant,
    attempt: Duration,
    total: usize,
}

pub fn dispatch_uca_proofs(
    profile_path: &Path,
    profile_sha256: &str,
    config_path: &Path,
    config_sha256: &str,
) -> Result<serde_json::Value> {
    let config: DispatchConfig = pinned(config_path, config_sha256)?;
    ensure!(
        config.state.is_absolute()
            && !config.workers.is_empty()
            && !config.jobs.is_empty()
            && config.attempt_seconds <= config.deadline_seconds,
        "explicit UCA dispatcher state, workers, jobs and deadlines required"
    );
    let pins = validate_worker_pins(&config.workers)?;
    ensure!(
        super::super::super::read_snapshot::plain_directory(&config.state),
        "dispatcher state directory must be plain"
    );
    let state = config.state.canonicalize()?;
    let _writer = local_locator::lock(&state.join("dispatch.json"))?;
    let profile = Rc::new(read_installed_profile(profile_path, Some(profile_sha256))?);
    let (domain, _) = profile.verification_domain()?;
    validate_directory_domain(&config, &domain)?;
    let identity = client_identity(
        &installed_state_base()?,
        profile_base(profile_path)?,
        &profile,
        true,
    )?;
    let device_credential =
        DeviceCredential::open(config.network_identity, profile_path, profile_sha256)?;
    let mut batch = Batch::default();
    let started = Instant::now();
    let mut seen = BTreeMap::new();
    let mut verifier = None;
    for spec in config.jobs {
        ensure!(
            spec.review.claim.domain() == (domain.chain_id, domain.genesis),
            "UCA work differs from installed chain"
        );
        let wire = spec.encode()?;
        if let Some(prior) = seen.insert(spec.request_id, wire.id) {
            ensure!(
                prior == wire.id,
                "workflow ID was reused for a different UCA proof"
            );
            continue;
        }
        reserve_workflow(&state, &spec.request_id, &wire.id)?;
        let path = result_path(&state, &wire.id);
        match read_cache_file(&path, MAX_UCA_NUMBER_PROOF_BYTES) {
            Ok(bytes) => {
                if verifier.is_none() {
                    verifier = Some(InstalledUcaAuthority::open(profile_path, profile_sha256)?);
                }
                let mut report = spec.verify(
                    verifier.as_mut().context("UCA verifier unavailable")?,
                    &bytes,
                )?;
                report["reused"] = true.into();
                batch.completed.insert(wire.id, report);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                batch.ready.push_back(Queued {
                    recovered: recover_lease(&state, &wire.id)?
                        .filter(|lease| pins.contains(&lease.worker)),
                    spec,
                    wire,
                    enqueued: started,
                    attempts: 0,
                    missed: BTreeMap::new(),
                });
            }
            Err(error) => return Err(error.into()),
        }
    }
    let total = seen.len();
    let input_count = total - batch.completed.len();
    let budget = Duration::from_secs(config.deadline_seconds.get());
    let coord = Rc::new(Coordinator {
        state,
        batch: RefCell::new(batch),
        profile: profile_path.canonicalize()?,
        profile_pin: profile_sha256.to_owned(),
        discovery_profile: profile.clone(),
        discovery_base: profile_base(profile_path)?.to_path_buf(),
        device_credential,
        domain,
        identity,
        deadline: started
            .checked_add(budget)
            .context("invalid UCA dispatch deadline")?,
        attempt: Duration::from_secs(config.attempt_seconds.get()),
        total,
    });
    if input_count != 0 {
        let mut carrier = profile
            .carrier_config()?
            .with_service_concurrency(ServiceConcurrencyV1::from_host());
        if let Some(bind) = config.bind {
            carrier = carrier.with_bind_address(bind)?;
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let local = tokio::task::LocalSet::new();
        local.block_on(
            &runtime,
            super::super::super::boxed_read(|| async {
                let owner = Rc::new(bind_carrier(carrier).await?);
                let mut workers = tokio::task::JoinSet::new();
                for pin in config.workers {
                    let owner = owner.clone();
                    let coord = coord.clone();
                    workers.spawn_local(super::super::super::boxed_read(|| {
                        drive_worker(owner, coord, pin)
                    }));
                }
                while let Some(result) = workers.join_next().await {
                    result?;
                }
                owner.close().await
            }),
        )?;
    }
    let elapsed = started.elapsed();
    let batch = coord.batch.borrow();
    let mut tails = batch
        .completed
        .values()
        .filter_map(|report| report["end_to_end_ms"].as_f64())
        .collect::<Vec<_>>();
    tails.sort_by(f64::total_cmp);
    let percentile = |q: f64| {
        let index = ((tails.len() as f64 * q).ceil() as usize).saturating_sub(1);
        tails.get(index).copied()
    };
    Ok(serde_json::json!({
        "requested": total,
        "finished": batch.completed.len(),
        "new_proofs": tails.len(),
        "elapsed_ms": elapsed.as_secs_f64() * 1000.0,
        "new_proofs_per_sec": tails.len() as f64 / elapsed.as_secs_f64().max(f64::MIN_POSITIVE),
        "p50_ms": percentile(0.5), "p95_ms": percentile(0.95), "p99_ms": percentile(0.99),
        "worker_failures": batch.failures,
        "worker_last_errors": batch.last_errors,
        "receipts": batch.completed.iter().map(|(id, result)| (hex(id), result)).collect::<BTreeMap<_, _>>(),
        "unresolved_jobs": batch.ready.iter().map(|job| hex(&job.wire.id)).collect::<Vec<_>>(),
    }))
}

fn validate_directory_domain(config: &DispatchConfig, domain: &MessageDomain) -> Result<()> {
    let uses_uca = domain.protocol
        == crate::native_pipeline::service::config::economic_genesis_protocol_commitment();
    ensure!(
        config
            .workers
            .iter()
            .all(|worker| worker.uca_number.is_some() == uses_uca)
            && (!uses_uca || config.network_identity.is_some()),
        "UCA V2 dispatch requires local UCA authorization and addresses workers by UCA number"
    );
    Ok(())
}

fn validate_worker_pins(workers: &[WorkerPin]) -> Result<BTreeSet<String>> {
    ensure!(
        !workers.is_empty(),
        "at least one authorized UCA worker is required"
    );
    let mut pins = BTreeSet::new();
    for worker in workers {
        if worker.position()?.is_some() {
            ensure!(
                worker.transport_sha256.is_empty()
                    && worker.locator.is_none()
                    && worker.discovery_transport_key.is_none()
                    && pins.insert(worker.identity().to_owned()),
                "UCA-addressed worker requires one unique UCA number"
            );
            continue;
        }
        ensure!(
            worker
                .locator
                .as_ref()
                .is_none_or(|path| path.is_absolute())
                && (worker.locator.is_some() || worker.discovery_transport_key.is_some())
                && worker.discovery_transport_key.as_ref().is_none_or(|key| {
                    key.len() == MLDSA65_PUBLIC_KEY_BYTES
                        && format!("{:x}", Sha256::digest(key)) == worker.transport_sha256
                })
                && worker.transport_sha256.len() == 64
                && worker
                    .transport_sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && pins.insert(worker.transport_sha256.clone()),
            "authorized UCA worker locator or discovery key and unique transport SHA-256 required"
        );
    }
    Ok(pins)
}

fn verified_worker(
    pin: &WorkerPin,
    domain: &MessageDomain,
    identity: &TransportIdentity,
    record: PeerSignedRelayRecordV1,
) -> Result<(IrohAddressV1, Vec<u8>)> {
    let pins = (domain.chain_id, domain.genesis, domain.protocol);
    ensure!(
        record.record_id == native_locator_id_v1(pins)
            && format!("{:x}", Sha256::digest(&record.relay_public_key)) == pin.transport_sha256,
        "UCA worker locator does not match the installed worker pin"
    );
    validate_relay_record_v1(&record, wall_ms()?, identity)?;
    let address = IrohServiceEndpointV1::from_record(&record)?.address;
    Ok((address, record.relay_public_key))
}

struct WorkerRouteContext<'scope, 'inputs> {
    scope: &'scope IrohScopeV1,
    profile: &'inputs Profile,
    base: &'inputs Path,
    domain: &'inputs MessageDomain,
    identity: &'inputs TransportIdentity,
    device_credential: Option<&'inputs DeviceCredential>,
}

impl<'scope> WorkerRouteContext<'scope, '_> {
    async fn connect(
        &self,
        pin: &WorkerPin,
        deadline: Instant,
        trace: &HandshakeTrace,
    ) -> Result<(CarrierStreamV1<'scope>, BoundSecureChannelV1)> {
        if let Some(position) = pin.position()? {
            let credentials = self
                .device_credential
                .context("UCA worker lookup requires local device authorization")?;
            trace.record("uca_directory_lookup_started");
            let remaining = deadline.saturating_duration_since(Instant::now());
            let routes = routes::lookup_uca_worker_routes(
                self.scope,
                self.profile,
                self.base,
                self.identity,
                position,
                remaining / 2,
            )
            .await?;
            let mut last = None;
            let total = routes.len();
            for (index, record) in routes.into_iter().enumerate() {
                let address = IrohServiceEndpointV1::from_record(&record)?.address;
                let remaining = deadline.saturating_duration_since(Instant::now());
                trace.record("uca_directory_locator_verified");
                let result = observed_worker_connect(
                    self.scope,
                    &address,
                    &record.relay_public_key,
                    self.identity.clone(),
                    self.domain,
                    Some(credentials),
                    Some(position),
                    remaining / u32::try_from(total - index)?,
                    trace,
                )
                .await;
                match result {
                    Ok(connected) => return Ok(connected),
                    Err(error) => last = Some(error),
                }
            }
            return Err(last.context("no current UCA device route")?)
                .context("connecting to the authenticated UCA proof worker");
        }
        let discovery_error = if let Some(key) = pin.discovery_transport_key.as_deref() {
            trace.record("directory_lookup_started");
            let remaining = deadline.saturating_duration_since(Instant::now());
            let lookup = routes::lookup_worker_route(
                self.scope,
                self.profile,
                self.base,
                self.identity,
                key,
                remaining / 2,
            )
            .await;
            let result = async {
                let (address, peer) = verified_worker(pin, self.domain, self.identity, lookup?)?;
                trace.record("directory_locator_verified");
                let remaining = deadline.saturating_duration_since(Instant::now());
                let budget = if pin.locator.is_some() {
                    remaining / 2
                } else {
                    remaining
                };
                observed_worker_connect(
                    self.scope,
                    &address,
                    &peer,
                    self.identity.clone(),
                    self.domain,
                    self.device_credential,
                    None,
                    budget,
                    trace,
                )
                .await
            }
            .await;
            match result {
                Ok(connected) => return Ok(connected),
                Err(error) if pin.locator.is_none() => {
                    return Err(error)
                        .context("connecting UCA worker through authenticated discovery");
                }
                Err(error) => Some(error),
            }
        } else {
            None
        };
        let connected = async {
            let path = pin
                .locator
                .as_ref()
                .context("UCA worker has no installed locator file")?;
            let record = serde_json::from_slice(&read_cache_file(path, 64 * 1024)?)?;
            let (address, peer) = verified_worker(pin, self.domain, self.identity, record)?;
            trace.record("file_locator_verified");
            observed_worker_connect(
                self.scope,
                &address,
                &peer,
                self.identity.clone(),
                self.domain,
                self.device_credential,
                None,
                deadline.saturating_duration_since(Instant::now()),
                trace,
            )
            .await
        }
        .await;
        connected.map_err(|error| match discovery_error {
            Some(discovery) => error.context(format!(
                "authenticated directory route failed: {discovery:#}"
            )),
            None => error,
        })
    }
}

struct HandshakeTrace {
    started: Instant,
    events: Mutex<Vec<(&'static str, u64)>>,
}

impl Default for HandshakeTrace {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            events: Mutex::default(),
        }
    }
}

impl HandshakeTrace {
    fn record(&self, step: &'static str) {
        if let Ok(mut events) = self.events.lock() {
            events.push((
                step,
                u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            ));
        }
    }

    fn snapshot(&self) -> Vec<(&'static str, u64)> {
        self.events
            .lock()
            .map(|events| events.clone())
            .unwrap_or_default()
    }
}

async fn observed_worker_connect<'a>(
    scope: &'a IrohScopeV1,
    address: &IrohAddressV1,
    peer: &[u8],
    identity: TransportIdentity,
    domain: &MessageDomain,
    device_credential: Option<&DeviceCredential>,
    expected_uca: Option<ProofPositionV2>,
    budget: Duration,
    trace: &HandshakeTrace,
) -> Result<(CarrierStreamV1<'a>, BoundSecureChannelV1)> {
    tokio::time::timeout(budget, async {
        let observe = |step| trace.record(step);
        if let Some(credential) = device_credential {
            let (mut stream, mut channel) = connect_selected_route(
                scope,
                address,
                peer,
                identity.clone(),
                domain,
                UCA_PROTECTED_SELECTOR,
                observe,
            )
            .await?;
            trace.record("uca_self_authorization_started");
            credential
                .present(&mut stream, &mut channel, domain, expected_uca)
                .await?;
            trace.record("uca_device_grant_verified");
            Ok((stream, channel))
        } else {
            connect_route_observed(scope, address, peer, identity, domain, observe).await
        }
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|result| result)
    .with_context(|| format!("UCA worker handshake stages (ms) {:?}", trace.snapshot()))
}

/// Queries the authorized worker's capacity over the same carrier as dispatch.
/// Does not open a proof cache, submit work or create transport credentials.
pub fn probe_uca_proof_workers(
    profile_path: &Path,
    profile_sha256: &str,
    config_path: &Path,
    config_sha256: &str,
) -> Result<serde_json::Value> {
    let config: DispatchConfig = pinned(config_path, config_sha256)?;
    validate_worker_pins(&config.workers)?;
    ensure!(
        config.attempt_seconds <= config.deadline_seconds,
        "invalid UCA probe deadline"
    );
    let profile = Rc::new(read_installed_profile(profile_path, Some(profile_sha256))?);
    let (domain, _) = profile.verification_domain()?;
    validate_directory_domain(&config, &domain)?;
    let identity = client_identity(
        &installed_state_base()?,
        profile_base(profile_path)?,
        &profile,
        false,
    )?;
    let device_credential =
        DeviceCredential::open(config.network_identity, profile_path, profile_sha256)?;
    let mut carrier = profile.carrier_config()?;
    let base = Rc::new(profile_base(profile_path)?.to_path_buf());
    if let Some(bind) = config.bind {
        carrier = carrier.with_bind_address(bind)?;
    }
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(config.deadline_seconds.get()))
        .context("invalid UCA probe deadline")?;
    let each = Duration::from_secs(config.attempt_seconds.get());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(super::super::super::boxed_read(|| async move {
        let owner = Rc::new(bind_carrier(carrier).await?);
        let local = tokio::task::LocalSet::new();
        local
            .run_until(super::super::super::boxed_read(|| async {
                let mut pending = tokio::task::JoinSet::new();
                for pin in config.workers {
                    let owner = owner.clone();
                    let domain = domain.clone();
                    let identity = identity.clone();
                    let profile = profile.clone();
                    let base = base.clone();
                    let device_credential = device_credential.clone();
                    pending.spawn_local(super::super::super::boxed_read(|| {
                        probe_one_worker(
                            owner,
                            pin,
                            domain,
                            identity,
                            profile,
                            base,
                            device_credential,
                            deadline,
                            each,
                        )
                    }));
                }
                let mut reports = Vec::new();
                while let Some(report) = pending.join_next().await {
                    reports.push(report?);
                }
                reports.sort_by(|a, b| {
                    a["worker_transport_sha256"]
                        .as_str()
                        .cmp(&b["worker_transport_sha256"].as_str())
                });
                owner.close().await?;
                Ok(serde_json::json!({"workers": reports}))
            }))
            .await
    }))
}

async fn probe_one_worker(
    owner: Rc<IrohEndpointOwnerV1>,
    pin: WorkerPin,
    domain: MessageDomain,
    identity: TransportIdentity,
    profile: Rc<Profile>,
    base: Rc<PathBuf>,
    device_credential: Option<Rc<DeviceCredential>>,
    deadline: Instant,
    each: Duration,
) -> serde_json::Value {
    let trace = Arc::new(HandshakeTrace::default());
    let seen = trace.clone();
    let result: Result<UcaProofStatus> = super::super::super::boxed_read(|| async {
        let worker = pin.clone();
        owner
            .with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    super::super::super::boxed_read(|| async move {
                        let now = Instant::now();
                        let attempt = now + each.min(deadline.saturating_duration_since(now));
                        let context = WorkerRouteContext {
                            scope,
                            profile: &profile,
                            base: &base,
                            domain: &domain,
                            identity: &identity,
                            device_credential: device_credential.as_deref(),
                        };
                        let (mut stream, channel) =
                            context.connect(&worker, attempt, &seen).await?;
                        let mut session = QuerySession::attach(&mut stream, channel, domain)?;
                        let result = ask(
                            &mut session,
                            UcaProofRequest::Capacity,
                            attempt.saturating_duration_since(Instant::now()),
                        )
                        .await
                        .context("querying UCA worker capacity")?;
                        match result {
                            Some(status @ UcaProofStatus::Capacity { .. }) => Ok(status),
                            _ => anyhow::bail!("worker did not return available capacity"),
                        }
                    })
                },
            )
            .await
    })
    .await;
    serde_json::json!({
        "worker_uca_number": pin.uca_number,
        "worker_transport_sha256": (!pin.transport_sha256.is_empty()).then_some(&pin.transport_sha256),
        "handshake_stages_ms": trace.snapshot(),
        "capacity": result.as_ref().ok(),
        "error": result.err().map(|error| format!("{error:#}")),
    })
}

fn reserve_workflow(state: &Path, request: &[u8; 32], id: &[u8; 32]) -> Result<()> {
    let path = state.join(format!("{}.request", hex(request)));
    match read_cache_file(&path, 32) {
        Ok(prior) => ensure!(
            prior == id,
            "stored workflow ID differs from this UCA proof"
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            staged_proof_file(&path, id)?.persist_noclobber(&path)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn result_path(state: &Path, id: &[u8; 32]) -> PathBuf {
    state.join(format!("{}.proof", hex(id)))
}

async fn drive_worker(owner: Rc<IrohEndpointOwnerV1>, coord: Rc<Coordinator>, pin: WorkerPin) {
    let key = pin.identity().to_owned();
    while Instant::now() < coord.deadline && coord.batch.borrow().completed.len() < coord.total {
        let outcome = super::super::super::boxed_read(|| async {
            let worker = pin.clone();
            let coord = coord.clone();
            let key = key.clone();
            owner
                .with_continuous_service_v4(
                    || Ok(()),
                    move |scope| {
                        super::super::super::boxed_read(|| async move {
                            let now = Instant::now();
                            let attempt = now
                                + coord
                                    .attempt
                                    .min(coord.deadline.saturating_duration_since(now));
                            let context = WorkerRouteContext {
                                scope,
                                profile: &coord.discovery_profile,
                                base: &coord.discovery_base,
                                domain: &coord.domain,
                                identity: &coord.identity,
                                device_credential: coord.device_credential.as_deref(),
                            };
                            let (mut stream, channel) = context
                                .connect(&worker, attempt, &HandshakeTrace::default())
                                .await?;
                            let fingerprint = format!(
                                "{:x}",
                                Sha256::digest(channel.remote_identity_public_key())
                            );
                            let mut session =
                                QuerySession::attach(&mut stream, channel, coord.domain.clone())?;
                            let mut running = BTreeMap::new();
                            let outcome = super::super::super::boxed_read(|| {
                                serve_work(&coord, &key, &fingerprint, &mut running, &mut session)
                            })
                            .await;
                            let mut batch = coord.batch.borrow_mut();
                            for (_, (mut job, _)) in running {
                                job.missed
                                    .insert(key.clone(), Instant::now() + coord.attempt);
                                batch.ready.push_back(job);
                            }
                            outcome
                        })
                    },
                )
                .await
        })
        .await;
        if let Err(error) = outcome {
            let mut batch = coord.batch.borrow_mut();
            *batch.failures.entry(key.clone()).or_default() += 1;
            batch.last_errors.insert(key.clone(), format!("{error:#}"));
            drop(batch);
            tokio::time::sleep(Duration::from_millis(100).min(coord.attempt)).await;
        }
    }
}

async fn serve_work(
    coord: &Coordinator,
    key: &str,
    transport_sha256: &str,
    running: &mut BTreeMap<[u8; 32], (Queued, Instant)>,
    session: &mut QuerySession<'_>,
) -> Result<()> {
    while Instant::now() < coord.deadline && coord.batch.borrow().completed.len() < coord.total {
        let budget = || {
            coord
                .attempt
                .min(coord.deadline.saturating_duration_since(Instant::now()))
        };
        let mut statuses = Vec::with_capacity(running.len());
        for (id, (_, until)) in running.iter() {
            if Instant::now() >= *until {
                statuses.push((*id, UcaProofStatus::Unknown));
                continue;
            }
            let reply = ask(session, UcaProofRequest::Status(*id), budget()).await?;
            if let Some(status) = reply {
                statuses.push((*id, status));
            }
        }
        for (id, status) in statuses {
            match status {
                UcaProofStatus::Complete(digest) => {
                    let transfer_started = Instant::now();
                    let bytes = tokio::time::timeout(
                        budget(),
                        session.fetch(Download::uca_origin_proof(
                            digest,
                            MAX_UCA_NUMBER_PROOF_BYTES,
                        )),
                    )
                    .await??;
                    let transfer_ms = transfer_started.elapsed().as_secs_f64() * 1000.0;
                    let (job, _) = running.get(&id).context("UCA lease missing")?;
                    let spec = job.spec.clone();
                    let profile = coord.profile.clone();
                    let pin = coord.profile_pin.clone();
                    let verify_started = Instant::now();
                    let (mut report, bytes) = tokio::task::spawn_blocking(move || -> Result<_> {
                        let report = with_sdk(&profile, &pin, |sdk| spec.verify(sdk, &bytes))?;
                        Ok((report, bytes))
                    })
                    .await??;
                    report["download_ms"] = transfer_ms.into();
                    report["offline_verify_ms"] =
                        (verify_started.elapsed().as_secs_f64() * 1000.0).into();
                    let path = result_path(&coord.state, &id);
                    staged_proof_file(&path, &bytes)?.persist_noclobber(&path)?;
                    report["end_to_end_ms"] =
                        (job.enqueued.elapsed().as_secs_f64() * 1000.0).into();
                    report["attempts"] = job.attempts.into();
                    report["worker_transport_sha256"] = transport_sha256.into();
                    if key != transport_sha256 {
                        report["worker_uca_number"] = key.into();
                    }
                    coord.batch.borrow_mut().completed.insert(id, report);
                    running.remove(&id);
                }
                UcaProofStatus::Unknown => {
                    let (mut job, _) = running.remove(&id).context("UCA lease missing")?;
                    job.missed
                        .insert(key.to_owned(), Instant::now() + coord.attempt);
                    coord.batch.borrow_mut().ready.push_back(job);
                }
                UcaProofStatus::Pending | UcaProofStatus::Capacity { .. } => {}
            }
        }
        let (slots, completion_us) = match ask(session, UcaProofRequest::Capacity, budget()).await?
        {
            Some(UcaProofStatus::Capacity {
                available,
                completion_us,
            }) => (available, completion_us),
            _ => (0, 0),
        };
        for _ in 0..slots {
            let now = wall_ms()?;
            let job = {
                let mut batch = coord.batch.borrow_mut();
                batch
                    .ready
                    .iter()
                    .position(|job| {
                        job.missed
                            .get(key)
                            .is_none_or(|after| Instant::now() >= *after)
                            && job
                                .recovered
                                .as_ref()
                                .is_none_or(|lease| now >= lease.until_ms || lease.worker == key)
                    })
                    .and_then(|index| batch.ready.remove(index))
            };
            let Some(mut job) = job else { break };
            job.attempts += 1;
            let id = job.wire.id;
            let command = UcaProofRequest::Submit(job.wire.clone());
            let active_for = budget();
            let until = Instant::now()
                .checked_add(active_for)
                .context("UCA lease deadline overflow")?;
            let path = lease_path(&coord.state, &id);
            let lease = Lease {
                worker: key.to_owned(),
                until_ms: now
                    .checked_add(u64::try_from(active_for.as_millis())?)
                    .context("persistent UCA lease deadline overflow")?,
            };
            job.recovered = None;
            running.insert(id, (job, until));
            staged_proof_file(&path, &serde_json::to_vec(&lease)?)?.persist(&path)?;
            match ask(session, command, budget()).await? {
                Some(UcaProofStatus::Pending | UcaProofStatus::Complete(_)) => {}
                None => {
                    let (job, _) = running.remove(&id).context("UCA lease missing")?;
                    coord.batch.borrow_mut().ready.push_front(job);
                    break;
                }
                _ => anyhow::bail!("UCA worker rejected the assigned proof"),
            }
        }
        let poll = Duration::from_micros((completion_us / 4).clamp(10_000, 200_000));
        tokio::time::sleep(poll.min(budget())).await;
    }
    Ok(())
}

async fn ask(
    session: &mut QuerySession<'_>,
    request: UcaProofRequest,
    budget: Duration,
) -> Result<Option<UcaProofStatus>> {
    match tokio::time::timeout(budget, session.query(Query::UcaProofWork(request))).await?? {
        Answer::UcaProofWork(status) => Ok(Some(status)),
        Answer::Error(QueryError::Busy) => Ok(None),
        _ => anyhow::bail!("authorized carrier did not answer UCA proof work"),
    }
}
