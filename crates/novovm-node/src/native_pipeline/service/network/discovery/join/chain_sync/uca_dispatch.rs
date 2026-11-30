//! Request leases for authorized native UCA proof workers.
use super::*;
use crate::native_pipeline::consensus::native::MessageDomain;
use crate::native_pipeline::service::client::operator::receipt_proof::Download;
use crate::native_pipeline::service::network::query_carrier::{connect_route, QuerySession};
use novovm_network::{
    iroh_transport::IrohEndpointOwnerV1,
    product_directory::{validate_relay_record_v1, PeerSignedRelayRecordV1},
    product_overlay::TransportIdentity,
};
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
    jobs: Vec<ProofSpec>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerPin {
    locator: PathBuf,
    transport_sha256: String,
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
    let mut pins = BTreeSet::new();
    for worker in &config.workers {
        ensure!(
            worker.locator.is_absolute()
                && worker.transport_sha256.len() == 64
                && worker
                    .transport_sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && pins.insert(worker.transport_sha256.clone()),
            "UCA worker locator and unique transport SHA-256 required"
        );
    }
    ensure!(
        super::super::super::read_snapshot::plain_directory(&config.state),
        "dispatcher state directory must be plain"
    );
    let state = config.state.canonicalize()?;
    let _writer = local_locator::lock(&state.join("dispatch.json"))?;
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    let (domain, _) = profile.verification_domain()?;
    let identity = client_identity(
        &installed_state_base()?,
        profile_base(profile_path)?,
        &profile,
        true,
    )?;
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
    let key = &pin.transport_sha256;
    while Instant::now() < coord.deadline && coord.batch.borrow().completed.len() < coord.total {
        let outcome = super::super::super::boxed_read(|| async {
            let record: PeerSignedRelayRecordV1 =
                serde_json::from_slice(&read_cache_file(&pin.locator, 64 * 1024)?)?;
            let now = wall_ms()?;
            let pins = (
                coord.domain.chain_id,
                coord.domain.genesis,
                coord.domain.protocol,
            );
            ensure!(
                record.record_id == native_locator_id_v1(pins)
                    && format!("{:x}", Sha256::digest(&record.relay_public_key)) == *key,
                "UCA worker locator does not match the installed worker pin"
            );
            validate_relay_record_v1(&record, now, &coord.identity)?;
            let address = IrohServiceEndpointV1::from_record(&record)?.address;
            let coord = coord.clone();
            let key = key.clone();
            owner
                .with_continuous_service_v4(
                    || Ok(()),
                    move |scope| {
                        super::super::super::boxed_read(|| async move {
                            let budget = coord
                                .attempt
                                .min(coord.deadline.saturating_duration_since(Instant::now()));
                            let (mut stream, channel) = tokio::time::timeout(
                                budget,
                                connect_route(
                                    scope,
                                    &address,
                                    &record.relay_public_key,
                                    coord.identity.clone(),
                                    &coord.domain,
                                ),
                            )
                            .await??;
                            let mut session =
                                QuerySession::attach(&mut stream, channel, coord.domain.clone())?;
                            let mut running = BTreeMap::new();
                            let outcome = super::super::super::boxed_read(|| {
                                serve_work(&coord, &key, &mut running, &mut session)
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
                    report["worker_transport_sha256"] = key.into();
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
