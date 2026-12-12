//! Authorized proof work on the existing native query carrier.
use super::{
    published, read_cache_file, staged_proof_file, InstalledUcaAuthority, UcaAuthorityReviewV1,
};
use crate::native_pipeline::service::network::{
    discovery::join::{
        bind_carrier, client_identity, installed_state_base, profile_base, read_installed_profile,
        read_snapshot_service::{local_locator, serve, stop_requested},
    },
    query_carrier::{Ingress, QuerySlot, Read},
};
use anyhow::{ensure, Context, Result};
use novovm_network::{
    discovery_control::native_locator_id_v1,
    product_directory::sign_relay_record_v1,
    product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
    product_service_lease::IrohServiceEndpointV1,
    service_concurrency::{ServiceConcurrencyV1, ServiceWorkPermitV1},
};
use novovm_protocol::{
    native_query::{Answer, Query, QueryError, UcaProofJob, UcaProofRequest, UcaProofStatus},
    uca_number::UcaOriginV1,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use super::super::uca_network_admission::{NetworkAdmissionPolicy, NetworkUcaAdmission};
use super::uca_number_proof::MAX_UCA_NUMBER_PROOF_BYTES;
use super::{hex, wall_ms};
#[path = "uca_dispatch.rs"]
mod dispatch;
#[path = "uca_routes.rs"]
mod routes;
pub use dispatch::{dispatch_uca_proofs, probe_uca_proof_workers};

const CONTROL_BYTES: usize = 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProofSpec {
    /// Stable for retries of the same relying-party workflow.
    request_id: [u8; 32],
    review: UcaAuthorityReviewV1,
    number: UcaOriginV1,
    block_hash: [u8; 32],
    state_root: [u8; 32],
}

impl ProofSpec {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.request_id != [0; 32] && self.block_hash != [0; 32] && self.state_root != [0; 32],
            "UCA work requires a workflow ID and exact finalized point"
        );
        Ok(())
    }

    fn encode(&self) -> Result<UcaProofJob> {
        self.validate()?;
        UcaProofJob::new(serde_json::to_vec(self)?).map_err(anyhow::Error::msg)
    }

    fn prove(&self, sdk: &mut InstalledUcaAuthority) -> Result<Vec<u8>> {
        let header = sdk.local_header(self.review.height)?;
        let (statement, _) = sdk.statement(&self.review, &header)?;
        ensure!(
            statement.block_hash == self.block_hash && statement.state_root == self.state_root,
            "UCA worker finalized point differs from request"
        );
        sdk.prove_origin(&self.review, self.number)
    }

    fn verify(&self, sdk: &mut InstalledUcaAuthority, bytes: &[u8]) -> Result<serde_json::Value> {
        let output = sdk.verify_origin(&self.review, self.number, bytes)?;
        ensure!(
            output.authority.block_hash == self.block_hash
                && output.authority.state_root == self.state_root,
            "worker proof does not bind the requested finalized point"
        );
        Ok(super::report(&output.authority, bytes, Some(self.number)))
    }
}

fn pinned<T: DeserializeOwned>(path: &Path, sha256: &str) -> Result<T> {
    let bytes = read_cache_file(path, CONTROL_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == sha256,
        "UCA work config SHA-256 mismatch"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

// The FFI session is destroyed on the owner thread before that thread exits.
fn with_sdk<T>(
    profile: &Path,
    pin: &str,
    use_sdk: impl FnOnce(&mut InstalledUcaAuthority) -> Result<T>,
) -> Result<T> {
    use_sdk(&mut InstalledUcaAuthority::open(profile, pin)?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerConfig {
    state: PathBuf,
    #[serde(default)]
    bind: Option<SocketAddr>,
    #[serde(default)]
    publish_to_discovery: bool,
    stop: PathBuf,
    lease_seconds: std::num::NonZeroU64,
    #[serde(default)]
    dispatchers: Vec<Vec<u8>>,
    uca_admission: Option<NetworkAdmissionPolicy>,
}

#[derive(Default)]
struct Runtime {
    pending: BTreeSet<[u8; 32]>,
    completion_us: u64,
}

struct Worker {
    directory: PathBuf,
    profile: PathBuf,
    profile_pin: String,
    resources: Arc<ServiceConcurrencyV1>,
    runtime: Mutex<Runtime>,
}

impl Worker {
    fn receipt_path(&self, id: &[u8; 32]) -> PathBuf {
        self.directory.join(format!("{}.job", hex(id)))
    }

    fn status(&self, runtime: &Runtime, id: &[u8; 32]) -> Result<UcaProofStatus> {
        if runtime.pending.contains(id) {
            return Ok(UcaProofStatus::Pending);
        }
        match read_cache_file(&self.receipt_path(id), 32) {
            Ok(digest) => {
                let digest: [u8; 32] = digest
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid UCA job receipt"))?;
                ensure!(digest != [0; 32], "invalid UCA job receipt digest");
                Ok(UcaProofStatus::Complete(digest))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(UcaProofStatus::Unknown),
            Err(error) => Err(error.into()),
        }
    }

    fn answer(self: &Arc<Self>, query: Query) -> Result<Answer> {
        if let Query::UcaOriginProof(selector) = query {
            return Ok(published::read_chunk(&self.directory, selector)
                .map(Answer::UcaOriginProof)
                .unwrap_or(Answer::Error(QueryError::Unavailable)));
        }
        let Query::UcaProofWork(request) = query else {
            return Ok(Answer::Error(QueryError::Unavailable));
        };
        self.resources.refresh_host();
        let mut runtime = self
            .runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("UCA work owner poisoned"))?;
        let status = match request {
            UcaProofRequest::Capacity => {
                let resources = self.resources.snapshot();
                UcaProofStatus::Capacity {
                    available: resources.work_limit.saturating_sub(resources.active_work) as u32,
                    completion_us: runtime.completion_us,
                }
            }
            UcaProofRequest::Status(id) => self.status(&runtime, &id)?,
            UcaProofRequest::Submit(job) => {
                let known = self.status(&runtime, &job.id)?;
                if known != UcaProofStatus::Unknown {
                    return Ok(Answer::UcaProofWork(known));
                }
                let spec: ProofSpec = serde_json::from_slice(&job.spec)?;
                ensure!(spec.encode()?.id == job.id, "noncanonical UCA work spec");
                let Some(permit) = self.resources.try_acquire_work(MAX_UCA_NUMBER_PROOF_BYTES)
                else {
                    return Ok(Answer::Error(QueryError::Busy));
                };
                runtime.pending.insert(job.id);
                let worker = self.clone();
                tokio::task::spawn_blocking(move || worker.finish(job.id, spec, permit));
                UcaProofStatus::Pending
            }
        };
        Ok(Answer::UcaProofWork(status))
    }

    fn finish(self: Arc<Self>, id: [u8; 32], spec: ProofSpec, mut permit: ServiceWorkPermitV1) {
        let start = Instant::now();
        let result =
            with_sdk(&self.profile, &self.profile_pin, |sdk| spec.prove(sdk)).and_then(|proof| {
                let digest = Sha256::digest(&proof).into();
                published::store(&self.directory, &digest, &proof)?;
                let path = self.receipt_path(&id);
                staged_proof_file(&path, &digest)?.persist_noclobber(&path)?;
                Ok(())
            });
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.pending.remove(&id);
            if result.is_ok() {
                permit.completed();
                let elapsed = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
                runtime.completion_us = if runtime.completion_us == 0 {
                    elapsed
                } else {
                    runtime
                        .completion_us
                        .saturating_mul(3)
                        .saturating_add(elapsed)
                        / 4
                };
            }
        }
        if result.is_err() {
            // Do not send witness, local paths or supplier error strings over the carrier.
            eprintln!("UCA proof work {} did not complete", hex(&id));
        }
    }
}

/// Use the installed transport custody. Only the public pin is exported.
pub fn uca_proof_peer_identity(
    profile_path: &Path,
    profile_sha256: &str,
) -> Result<serde_json::Value> {
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    profile.verification_domain()?;
    let identity = client_identity(
        &installed_state_base()?,
        profile_base(profile_path)?,
        &profile,
        true,
    )?;
    Ok(serde_json::json!({
        "transport_public_key": identity.public_key(),
        "transport_sha256": format!("{:x}", Sha256::digest(identity.public_key())),
    }))
}

/// Construct the public NOVONET selector for the locally held device key.
pub fn uca_network_device_selector(
    profile_path: &Path,
    profile_sha256: &str,
    owner: &str,
) -> Result<serde_json::Value> {
    use novovm_protocol::native_query::UcaIdentityIdV1;
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    let (domain, _) = profile.verification_domain()?;
    let device = client_identity(
        &installed_state_base()?,
        profile_base(profile_path)?,
        &profile,
        false,
    )?;
    let selector = super::super::uca_network_admission::self_device_selector(
        domain.chain_id,
        domain.genesis,
        UcaIdentityIdV1::new(owner).map_err(anyhow::Error::msg)?,
        device.public_key(),
    );
    Ok(serde_json::json!({
        "selector": &selector,
        "grant_id": hex(&selector.grant_id()?),
    }))
}

/// Inspect an explicitly supplied public transport key against the installed
/// client's certified state. This does not load a device identity or sign.
pub fn check_uca_network_device(
    profile_path: &Path,
    profile_sha256: &str,
    owner: &str,
    public_key_path: &Path,
) -> Result<serde_json::Value> {
    use novovm_protocol::native_query::UcaIdentityIdV1;

    let public_key = read_cache_file(public_key_path, MLDSA65_PUBLIC_KEY_BYTES)?;
    ensure!(
        public_key.len() == MLDSA65_PUBLIC_KEY_BYTES && public_key.iter().any(|byte| *byte != 0),
        "expected a raw ML-DSA-65 transport public key"
    );
    let mut authority = InstalledUcaAuthority::open(profile_path, profile_sha256)?;
    let selector = super::super::uca_network_admission::self_device_selector(
        authority.domain.0,
        authority.domain.1,
        UcaIdentityIdV1::new(owner).map_err(anyhow::Error::msg)?,
        &public_key,
    );
    let grant = authority.read_current_device_grant(selector.clone())?;
    let block_hash = authority
        .authenticated_grant_block_hash()
        .context("verified NOVONET device grant has no finalized block hash")?;
    Ok(serde_json::json!({
        "kind": "certified_novonet_device_grant",
        "chain_id": selector.chain_id,
        "identity": selector.identity,
        "transport_key_sha256": hex(&selector.device),
        "grant_id": hex(&selector.grant_id()?),
        "height": grant.height,
        "block_hash": hex(&block_hash),
        "state_root": hex(&grant.state_root),
        "revision": grant.revision,
        "expires_at_height": grant.expires_at_height,
    }))
}

pub fn run_uca_proof_worker(
    profile_path: &Path,
    profile_sha256: &str,
    config_path: &Path,
    config_sha256: &str,
) -> Result<()> {
    let config: WorkerConfig = pinned(config_path, config_sha256)?;
    let pinned_dispatchers = !config.dispatchers.is_empty();
    let ip = config
        .bind
        .map(|address| address.ip())
        .filter(|ip| !ip.is_unspecified());
    ensure!(
        config.state.is_absolute()
            && config.stop.is_absolute()
            && ip.is_none_or(|ip| !ip.is_multicast())
            && (config.uca_admission.is_some() ^ pinned_dispatchers)
            && config
                .dispatchers
                .iter()
                .all(|key| key.len() == MLDSA65_PUBLIC_KEY_BYTES),
        "worker directory, stop marker and exactly one dispatcher admission policy required"
    );
    ensure!(
        super::super::read_snapshot::plain_directory(&config.state),
        "worker state directory must be plain"
    );
    let directory = config.state.canonicalize()?;
    let locator_path = directory.join("worker.json");
    let directory_locator = directory.join("worker-discovery.json");
    let _owner = local_locator::lock(&locator_path)?;
    let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
    profile.verification_domain()?;
    let discovery_base = profile_base(profile_path)?.to_path_buf();
    ensure!(
        !config.publish_to_discovery || !profile.relays.is_empty(),
        "automatic worker rendezvous requires a release-approved relay"
    );
    let pins = profile.pins();
    ensure!(
        !crate::native_pipeline::service::config::is_economic_genesis_protocol(pins.2)
            || config.uca_admission.is_some(),
        "UCA V2 workers must use their own UCA device authorization"
    );
    let identity = client_identity(
        &installed_state_base()?,
        profile_base(profile_path)?,
        &profile,
        true,
    )?;
    ensure!(
        !config
            .dispatchers
            .iter()
            .any(|key| key == identity.public_key()),
        "worker and dispatcher use separate identities"
    );
    let resources = ServiceConcurrencyV1::from_host();
    let uca_admission = config
        .uca_admission
        .map(|policy| {
            NetworkUcaAdmission::open(profile_path, profile_sha256, policy, resources.clone())
                .map(Arc::new)
        })
        .transpose()?;
    ensure!(
        !config.publish_to_discovery || uca_admission.is_some(),
        "a discovered NOVONET worker needs its own UCA device authorization"
    );
    let mut carrier = profile
        .carrier_config()?
        .with_service_concurrency(resources.clone());
    if let Some(bind) = config.bind {
        carrier = carrier.with_bind_address(bind)?;
    }
    let worker = Arc::new(Worker {
        directory,
        profile: profile_path.canonicalize()?,
        profile_pin: profile_sha256.to_owned(),
        resources: resources.clone(),
        runtime: Mutex::new(Runtime::default()),
    });
    let lease = Duration::from_secs(config.lease_seconds.get());
    let lease_ms = u64::try_from(lease.as_millis())?;
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(
        super::super::boxed_read(|| async move {
            let owner = bind_carrier(carrier).await?;
            let (requests, reads) = mpsc::sync_channel::<Read>(resources.snapshot().work_limit);
            let task = tokio::task::spawn_blocking(move || {
                while let Ok(read) = reads.recv() {
                    if !read.answer.is_closed() {
                        let answer = worker.answer(read.request.query)
                            .unwrap_or(Answer::Error(QueryError::Unavailable));
                        let _ = read.answer.send(answer);
                    }
                }
            });
            let observer = uca_admission.clone();
            let ingress = Ingress {
                requests,
                slot: Some(Arc::new(QuerySlot::with_controller(resources))),
                peers: pinned_dispatchers.then(|| config.dispatchers.into()),
                uca_admission,
                uca_writer: None,
            };
            let result = owner.with_continuous_service_v4(|| Ok(()), |scope| {
                super::super::boxed_read(|| async move {
                    let instance = rand::random();
                    let publish = async {
                        let mut current = scope.service_address()?;
                        let mut published = None;
                        let mut renew_at = Instant::now();
                        let mut previous = previous_worker_sequence(&locator_path, &identity, &native_locator_id_v1(pins))?;
                        loop {
                            let mut address = current.clone();
                            if let Some(ip) = ip {
                                address.direct.retain(|candidate| candidate.ip() == ip);
                            }
                            if address.direct.is_empty() && address.relays.is_empty() {
                                // An old signed lease can expire while the owner remains alive.
                                published = None;
                                current = scope.service_address_changed(&current).await?;
                                continue;
                            }
                            if published.as_ref() != Some(&address) || Instant::now() >= renew_at {
                                let now = wall_ms()?;
                                let sequence = now.max(previous.checked_add(1).context("UCA worker locator sequence overflow")?);
                                let endpoint = IrohServiceEndpointV1 {instance, address: address.clone()};
                                let signed = sign_relay_record_v1(
                                    &identity, native_locator_id_v1(pins), vec![endpoint.endpoint()?],
                                    now, now.checked_add(lease_ms).context("UCA worker lease overflow")?, sequence,
                                )?;
                                staged_proof_file(&locator_path, &serde_json::to_vec(&signed)?)?.persist(&locator_path)?;
                                previous = sequence;
                                renew_at = Instant::now().checked_add(lease / 2).context("UCA worker renewal deadline overflow")?;
                                published = Some(address);
                            }
                            current = tokio::select! {
                                address = scope.service_address_changed(&current) => address?,
                                _ = tokio::time::sleep_until(renew_at.into()) => scope.service_address()?,
                            };
                        }
                    };
                    let stop = async {
                        while !stop_requested(&config.stop)? {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                        Ok(())
                    };
                    let directory = async {
                        if config.publish_to_discovery {
                            routes::publish_worker_routes(
                                scope, &identity, &profile, &discovery_base, &directory_locator, instance, lease_ms,
                                observer.clone().context("worker discovery requires own UCA")?,
                            ).await
                        } else {
                            std::future::pending().await
                        }
                    };
                    let observe = async {
                        if let Some(policy) = &observer {
                            policy.observe().await
                        } else {
                            std::future::pending().await
                        }
                    };
                    let result = tokio::select! {
                        result = observe => result,
                        result = publish => result,
                        result = directory => result,
                        result = stop => result,
                        result = serve(scope, identity.clone(), pins, ingress, None) => result,
                    };
                    result
                })
            }).await;
            let closed = owner.close().await;
            task.await?;
            result.and(closed)
        })
    )
}

fn previous_worker_sequence(
    path: &Path,
    identity: &novovm_network::product_overlay::TransportIdentity,
    expected_record_id: &str,
) -> Result<u64> {
    use novovm_network::product_directory::{validate_relay_record_v1, PeerSignedRelayRecordV1};
    let bytes = match read_cache_file(path, CONTROL_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    let record: PeerSignedRelayRecordV1 = serde_json::from_slice(&bytes)?;
    ensure!(
        record.relay_public_key == identity.public_key()
            && record.record_id == expected_record_id,
        "previous worker locator differs from installed identity or chain"
    );
    validate_relay_record_v1(&record, record.issued_at_ms, identity)?;
    Ok(record.sequence)
}
