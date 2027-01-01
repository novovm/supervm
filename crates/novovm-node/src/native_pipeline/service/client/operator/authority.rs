//! Read-only private pipe over the original pinned-node native query client.
use super::*;
#[cfg(all(feature = "iroh-transport", feature = "uca-record-layouts"))]
#[path = "authority_cache.rs"]
mod authority_cache;
#[cfg(feature = "iroh-transport")]
#[path = "authority_local.rs"]
mod authority_local;
use crate::native_pipeline::consensus::native::NATIVE_QUERY_IDLE_TIMEOUT;
#[cfg(feature = "iroh-transport")]
use authority_local::{observe_certified_local, LocalStatePolicy};
use novovm_protocol::{
    native_query::{ApplicationGrantStateV1, ApplicationGrantViewV1, Status},
    uca_application::ApplicationGrantSelectorV1,
};
use sha2::{Digest, Sha256};
use std::io::{BufRead, Write};

fn timing(until: Option<u64>, id: u64, stage: &str) {
    #[cfg(feature = "iroh-transport")]
    novovm_network::native_application::timing::record("authority", format_args!("{id} {stage}"));
    if let Some(until) = until {
        if let Ok(now) = wall_ms() {
            if now < until {
                eprintln!("ASAS timing {now} authority {id} {stage}");
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadRequest {
    id: u64,
    selector: ApplicationGrantSelectorV1,
    uca_number: Option<String>,
}

// Private, pinned ASAS pipe only. A locator read cannot authorize an ASAS login.
#[cfg(feature = "iroh-transport")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocatorRequest {
    id: u64,
    locator_position: novovm_protocol::uca_number::ProofPositionV2,
    device_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NumberPolicy {
    profile: PathBuf,
    profile_sha256: String,
    proof_directory: PathBuf,
    #[cfg(all(feature = "iroh-transport", feature = "uca-record-layouts"))]
    #[serde(default)]
    prove_from_followed_state: bool,
    #[cfg(all(feature = "iroh-transport", feature = "uca-record-layouts"))]
    #[serde(skip)]
    proofs: std::sync::Mutex<authority_cache::ProofCache>,
    #[cfg(all(feature = "iroh-transport", feature = "uca-record-layouts"))]
    #[serde(skip)]
    snapshot: std::sync::OnceLock<PathBuf>,
    // Accept the old field so existing pinned profiles remain readable.
    #[serde(default, rename = "max_age_ms")]
    _legacy_max_age_ms: Option<std::num::NonZeroU64>,
}

// Leave time to reply before the ASAS authority pipe's 16-second deadline.
#[cfg(feature = "iroh-transport")]
const PUBLISHED_AUTHORITY_QUERY_TIMEOUT_MS: u64 = 14_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityConfig {
    native: ClientConfig,
    #[serde(default)]
    v8: Option<NumberPolicy>,
    #[cfg(feature = "iroh-transport")]
    #[serde(default)]
    discovery: Option<novovm_network::discovery_control::NativeLocatorDiscoveryV1>,
    #[cfg(feature = "iroh-transport")]
    #[serde(default)]
    local_state: Option<LocalStatePolicy>,
    /// A transport key from the original validator set. Use its signed
    /// NOVONET query carrier when the validator does not publish a UDP lane.
    #[cfg(feature = "iroh-transport")]
    #[serde(default)]
    signed_query_validator: Option<Vec<u8>>,
}

#[cfg(feature = "iroh-transport")]
fn resolve_query_peer(
    runtime: &tokio::runtime::Runtime,
    discovery: &novovm_network::discovery_control::NativeLocatorDiscoveryV1,
    config: &ClientConfig,
    identity: &TransportIdentity,
) -> Result<NativePeerConfig> {
    use novovm_network::iroh_transport::{IrohControlV1, IrohEndpointOwnerV1};
    let validators = config.validators.clone();
    let lookup = discovery.clone();
    let identity = identity.clone();
    let budget = Duration::from_millis(config.timeout_ms.min(8000));
    runtime.block_on(async {
        tokio::time::timeout(budget, async {
            let owner = IrohEndpointOwnerV1::bind(discovery.carrier_config()?, || Ok(())).await?;
            let result = owner
                .with_operation(
                    IrohControlV1::new(Instant::now() + budget, || Ok(()))?,
                    |scope| {
                        Box::pin(async move {
                            for validator in validators {
                                if let Ok(address) = lookup
                                    .lookup_chain_query(
                                        scope,
                                        &identity,
                                        &validator.transport_public_key,
                                    )
                                    .await
                                {
                                    return Ok(NativePeerConfig {
                                        public_key: validator.public_key,
                                        address,
                                    });
                                }
                            }
                            anyhow::bail!("no signed original validator query route")
                        })
                    },
                )
                .await;
            let closed = owner.close().await;
            let peer = result?;
            closed?;
            Ok::<_, anyhow::Error>(peer)
        })
        .await?
    })
}

#[cfg(feature = "iroh-transport")]
use crate::native_pipeline::service::network::{InstalledUcaAuthority, UcaAuthorityReviewV1};

#[cfg(feature = "iroh-transport")]
impl NumberPolicy {
    fn verify(
        &self,
        verifier: &mut Option<InstalledUcaAuthority>,
        selector: ApplicationGrantSelectorV1,
        view: &ApplicationGrantViewV1,
        number: &str,
        trace: &dyn Fn(&'static str),
    ) -> Result<crate::native_pipeline::proof::uca_authority::UcaAuthorityStatementV1> {
        use crate::native_pipeline::proof::uca_authority::UcaAuthorityClaimV1;
        use novovm_protocol::uca_number::parse_identity_number;
        let origin = parse_identity_number(number)?;
        let authority = match verifier.as_mut() {
            Some(open) => open,
            None => verifier.insert(InstalledUcaAuthority::open(
                &self.profile,
                &self.profile_sha256,
            )?),
        };
        ensure!(
            authority.uses_uca_proof_positions() == number.starts_with('3'),
            "UCA number format differs from the installed chain protocol"
        );
        let review = UcaAuthorityReviewV1 {
            height: view.height.try_into()?,
            max_age_ms: None,
            claim: UcaAuthorityClaimV1::DeviceGrant {
                selector,
                revision: view.revision,
            },
        };
        trace("number_verifier_ready");
        #[cfg(feature = "uca-record-layouts")]
        let local = self.prove_from_followed_state;
        #[cfg(not(feature = "uca-record-layouts"))]
        let local = false;
        let proof = if local {
            #[cfg(feature = "uca-record-layouts")]
            {
                // Cache only proof bytes. Verify the exact claim again on every use.
                let key: [u8; 32] =
                    Sha256::digest(serde_json::to_vec(&(number, &review, view.state_root))?).into();
                let mut proofs = self
                    .proofs
                    .lock()
                    .map_err(|_| anyhow::anyhow!("proof cache unavailable"))?;
                if let Some(bytes) = proofs.get(&key) {
                    if let Ok(verified) = authority.verify_origin(&review, origin, &bytes) {
                        ensure!(
                            verified.authority.state_root == view.state_root,
                            "cached proof differs from followed root"
                        );
                        trace("number_proof_cached");
                        trace("number_proof_verified");
                        return Ok(verified.authority);
                    }
                    // Corruption cannot authorize a login or cause a retry of
                    // an application request. Rebuild only from followed state.
                    trace("number_proof_cache_invalid");
                }
                let bytes = authority.prove_origin(&review, origin)?;
                trace("number_proof_created");
                let verified = authority.verify_origin(&review, origin, &bytes)?;
                ensure!(
                    verified.authority.state_root == view.state_root,
                    "new proof differs from followed root"
                );
                trace("number_proof_verified");
                proofs.insert(key, bytes);
                if let Some(path) = self.snapshot.get() {
                    if proofs.save(path).is_err() {
                        trace("proof_snapshot_unavailable");
                    }
                }
                return Ok(verified.authority);
            }
            #[cfg(not(feature = "uca-record-layouts"))]
            unreachable!()
        } else {
            let bytes = read_bounded(
                &self.proof_directory.join(format!("{origin}.proof")),
                1024 * 1024,
            )?;
            trace("number_proof_read");
            bytes
        };
        let verified = authority.verify_origin(&review, origin, &proof)?;
        trace("number_proof_verified");
        Ok(verified.authority)
    }
}

pub(super) fn query(
    client: &mut NativeApplicationClient,
    selector: Query,
    deadline: Instant,
) -> Result<Answer> {
    let answer = query_reply(client, selector, deadline)?;
    ensure!(
        !matches!(answer, Answer::Error(_)),
        "native query unavailable: {answer:?}"
    );
    if let Answer::Status(status) = &answer {
        ensure!(!status.projection_failed, "node archive projection failed");
    }
    Ok(answer)
}

pub(super) fn query_reply(
    client: &mut NativeApplicationClient,
    selector: Query,
    deadline: Instant,
) -> Result<Answer> {
    let request = client.prepare_query(selector)?;
    finish_query(client, request, false, deadline)
}

pub(super) fn finish_query(
    client: &mut NativeApplicationClient,
    request: super::super::PreparedQuery,
    mut sent: bool,
    deadline: Instant,
) -> Result<Answer> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            client.abandon_query(&request)?;
            anyhow::bail!("native query deadline; no fresh node observation");
        }
        let progress = client.poll(wall_ms()?, now, 64)?;
        if !sent && client.try_send_query(&request, now)? {
            // Admission only queues the request. Drive the sender before
            // sleeping; a response cannot precede this generation's send.
            sent = true;
            continue;
        }
        if let Some(reply) = client.poll_query_response(&request, now)? {
            let _ = client.poll(wall_ms()?, Instant::now(), 64)?;
            return Ok(reply.answer);
        }
        // Drain a progressing response without sleeping between fragments.
        // Backpressure, duplicate traffic and idle polls still back off.
        if progress.backpressured == 0
            && (progress.accepted_fragments > 0
                || progress.data_sent > 0
                || progress.ack_progress > 0)
        {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
fn status(client: &mut NativeApplicationClient, deadline: Instant) -> Result<Status> {
    let Answer::Status(status) = query(client, Query::Status, deadline)? else {
        anyhow::bail!("native status missing")
    };
    ensure!(
        !status.recovering && !status.projection_failed && status.indexed_height == status.height,
        "published authority projection unavailable"
    );
    Ok(status)
}
fn observe(
    client: &mut NativeApplicationClient,
    selector: ApplicationGrantSelectorV1,
    deadline: Instant,
) -> Result<ApplicationGrantViewV1> {
    loop {
        ensure!(
            Instant::now() < deadline,
            "published authority capture deadline"
        );
        let before = status(client, deadline)?;
        let Answer::UcaApplicationGrant(grant) = query(
            client,
            Query::UcaApplicationGrant {
                selector: selector.clone(),
            },
            deadline,
        )?
        else {
            anyhow::bail!("application observation missing")
        };
        if matches!(grant, ApplicationGrantStateV1::Pending) {
            // The node queues its state capture and returns the result on a later query.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let after = status(client, deadline)?;
        if before.height != after.height
            || before.block_hash != after.block_hash
            || before.state_root != after.state_root
        {
            continue;
        }
        match grant {
            ApplicationGrantStateV1::Present(view)
                if view.height == after.height && view.state_root == after.state_root =>
            {
                return Ok(view);
            }
            _ => anyhow::bail!("application grant absent or stale"),
        }
    }
}

/// No query supplied by B can choose a node, profile, root, or authority result.
pub fn serve_authority(path: &Path, expected_sha256: &str) -> Result<()> {
    let timing_until = std::env::var("NOVOVM_ASAS_TIMING_UNTIL")
        .ok()
        .and_then(|value| value.parse().ok());
    let path = path.canonicalize()?;
    let bytes = read_bounded(&path, MAX_CLIENT_CONFIG_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == expected_sha256,
        "authority profile digest mismatch"
    );
    let AuthorityConfig {
        native: config,
        v8: number_policy,
        #[cfg(feature = "iroh-transport")]
        discovery,
        #[cfg(feature = "iroh-transport")]
        local_state,
        #[cfg(feature = "iroh-transport")]
        signed_query_validator,
    } = match serde_json::from_slice::<ClientConfig>(&bytes) {
        Ok(native) => AuthorityConfig {
            native,
            v8: None,
            #[cfg(feature = "iroh-transport")]
            discovery: None,
            #[cfg(feature = "iroh-transport")]
            local_state: None,
            #[cfg(feature = "iroh-transport")]
            signed_query_validator: None,
        },
        Err(_) => serde_json::from_slice(&bytes)?,
    };
    #[cfg(feature = "iroh-transport")]
    if let Some(key) = &signed_query_validator {
        ensure!(
            discovery.is_some()
                && local_state.is_some()
                && config
                    .validators
                    .iter()
                    .any(|validator| validator.transport_public_key == *key),
            "signed query authority requires certified local state, matching discovery and a pinned original validator"
        );
    }
    #[cfg(feature = "iroh-transport")]
    let runtime = discovery
        .as_ref()
        .map(|discovery| {
            ensure!(
                config.node.is_none()
                    && discovery.pins() == (config.chain_id, config.genesis, config.protocol),
                "authority discovery requires matching chain pins and no fixed query endpoint"
            );
            discovery.validate()?;
            let mut runtime = if local_state.is_some() {
                // The pipe reads stdin synchronously. Keep the retained
                // carrier's I/O driver running between serial requests.
                let mut runtime = tokio::runtime::Builder::new_multi_thread();
                runtime.worker_threads(1);
                runtime
            } else {
                tokio::runtime::Builder::new_current_thread()
            };
            Ok::<_, anyhow::Error>(runtime.enable_all().build()?)
        })
        .transpose()?;
    #[cfg(feature = "iroh-transport")]
    let needs_fixed_node = discovery.is_none();
    #[cfg(not(feature = "iroh-transport"))]
    let needs_fixed_node = true;
    ensure!(
        !needs_fixed_node || config.node.is_some(),
        "fixed authority requires a pinned query endpoint"
    );
    if let Some(v8) = &number_policy {
        ensure!(
            cfg!(feature = "iroh-transport"),
            "numbered UCA requires native proof verification"
        );
        ensure!(
            v8.profile.is_absolute() && v8.proof_directory.is_absolute(),
            "explicit V8 authority paths required"
        );
    }
    #[cfg(feature = "iroh-transport")]
    let background_follow = local_state
        .as_ref()
        .is_some_and(|state| state.background_follow);
    #[cfg(feature = "iroh-transport")]
    ensure!(
        !background_follow || signed_query_validator.is_none(),
        "background follow conflicts with a required live validator"
    );
    #[cfg(feature = "iroh-transport")]
    #[cfg(feature = "uca-record-layouts")]
    if let Some(policy) = number_policy
        .as_ref()
        .filter(|p| p.prove_from_followed_state)
    {
        ensure!(
            background_follow
                && local_state
                    .as_ref()
                    .is_some_and(|state| state.profile == policy.profile
                        && state.profile_sha256 == policy.profile_sha256),
            "local proof requires the pinned background follower"
        );
        let path = policy
            .proof_directory
            .join(format!("asas-{expected_sha256}.proofs"));
        if let Ok(cache) = authority_cache::ProofCache::restore(&path) {
            *policy
                .proofs
                .lock()
                .map_err(|_| anyhow::anyhow!("proof cache unavailable"))? = cache;
            timing(timing_until, 0, "proof_snapshot_loaded");
        }
        let _ = policy.snapshot.set(path);
    }
    #[cfg(feature = "iroh-transport")]
    let warm_path = local_state
        .as_ref()
        .filter(|_| background_follow && number_policy.is_some())
        .map(|state| {
            state
                .state_dir
                .join(format!("asas-last-proof-{expected_sha256}.json"))
        });
    #[cfg(feature = "iroh-transport")]
    let local_authority = local_state.map(|state| {
        ensure!(runtime.is_some() && state.profile.is_absolute() && state.state_dir.is_absolute(),
            "local authority requires signed live status discovery and absolute installed state paths");
        InstalledUcaAuthority::open_with_state_dir(&state.profile, &state.profile_sha256, &state.state_dir)
            .map(|authority| std::rc::Rc::new(std::cell::RefCell::new(authority)))
    }).transpose()?;
    #[cfg(feature = "iroh-transport")]
    let authority_carriers = std::rc::Rc::new(authority_local::AuthorityCarriers::default());
    let (identity, domain) = config.identity(path.parent().context("authority directory")?)?;
    #[cfg(feature = "iroh-transport")]
    let read_signed_carrier = |selector, local, trace: &dyn Fn(&'static str)| {
        trace("start_signed_validator_carrier");
        authority_carriers.read_published(
            runtime.as_ref().context("signed query runtime missing")?,
            discovery
                .as_ref()
                .context("signed query discovery missing")?,
            signed_query_validator
                .as_deref()
                .context("signed query validator missing")?,
            &identity,
            &domain,
            local,
            selector,
            // Leave time for the parent pipe's 16-second response deadline
            // after discovery, transport authentication and the grant read.
            Duration::from_millis(config.timeout_ms.min(PUBLISHED_AUTHORITY_QUERY_TIMEOUT_MS)),
        )
    };
    // The pipe may sit idle before ASAS sees its first login. Start the
    // bounded native handshake only once there is a verified read to serve.
    let mut client = None;
    let mut output = std::io::stdout().lock();
    let hello = json!({"version":1,"role":"asas-published-authority", "chain_id":config.chain_id,"genesis":config.genesis});
    #[cfg(feature = "iroh-transport")]
    let hello = if background_follow && local_authority.is_some() {
        let mut hello = hello;
        hello["locator_protocol"] = json!(config.protocol);
        hello
    } else {
        hello
    };
    writeln!(output, "{hello}")?;
    output.flush()?;
    // Overlap the pinned SDK load with listener startup. A warm verifier
    // carries no grant. On transient failure retry normally at first use.
    #[cfg(feature = "iroh-transport")]
    let mut verifier = number_policy.as_ref().and_then(|policy| {
        timing(timing_until, 0, "number_verifier_open");
        let loaded = InstalledUcaAuthority::open(&policy.profile, &policy.profile_sha256).ok();
        timing(
            timing_until,
            0,
            if loaded.is_some() {
                "number_verifier_loaded"
            } else {
                "number_verifier_retry"
            },
        );
        loaded
    });
    // A hint only supplies the last lookup key. Never persist a grant or a
    // verification result. Normal requests always re-read the current head.
    #[cfg(feature = "iroh-transport")]
    let mut last_hint = None;
    #[cfg(feature = "iroh-transport")]
    if let (Some(path), Some(local), Some(policy), Some(_)) =
        (&warm_path, &local_authority, &number_policy, &verifier)
    {
        let trace = |stage| timing(timing_until, 0, stage);
        let result = (|| -> Result<_> {
            let hint: (ApplicationGrantSelectorV1, String) =
                serde_json::from_slice(&read_bounded(path, 4096)?)?;
            let (selector, number) = &hint;
            ensure!(
                selector.chain_id == config.chain_id && selector.genesis == config.genesis,
                "warmup domain mismatch"
            );
            novovm_protocol::uca_number::parse_identity_number(number)?;
            let view = local
                .borrow_mut()
                .read_current_device_grant(selector.clone())?;
            ensure!(
                view.permits_device_at_observed_height(selector, view.revision),
                "no current device grant for warmup"
            );
            let proof = policy.verify(&mut verifier, selector.clone(), &view, number, &trace)?;
            ensure!(
                proof.height == view.height
                    && proof.state_root == view.state_root
                    && local.borrow().authenticated_grant_block_hash() == Some(proof.block_hash),
                "warmup head changed"
            );
            Ok(hint)
        })();
        last_hint = result.ok();
        trace(if last_hint.is_some() {
            "proof_warmed"
        } else {
            "proof_cold"
        });
    }
    let mut input = std::io::stdin().lock();
    let mut previous = None;
    let mut observed = None;
    loop {
        let mut bytes = Vec::new();
        let n = (&mut input).take(4097).read_until(b'\n', &mut bytes)?;
        if n == 0 {
            #[cfg(feature = "iroh-transport")]
            if let Some(runtime) = runtime.as_ref() {
                authority_carriers.close(runtime)?;
            }
            return Ok(());
        }
        ensure!(
            bytes.len() <= 4096 && bytes.last() == Some(&b'\n'),
            "authority request bound"
        );
        #[cfg(feature = "iroh-transport")]
        if background_follow {
            if let Ok(probe) = serde_json::from_slice::<LocatorRequest>(&bytes) {
                use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
                ensure!(
                    previous.is_none_or(|id| probe.id > id),
                    "authority sequence"
                );
                previous = Some(probe.id);
                let allowed = (|| -> Result<bool> {
                    let position = probe.locator_position;
                    ensure!(
                        position.block_height != 0
                            && position.proof_index
                                == novovm_protocol::uca_number::ProofPositionV2::IDENTITY,
                        "observer requires an identity position"
                    );
                    let key = URL_SAFE_NO_PAD.decode(probe.device_key)?;
                    let mut local = local_authority
                        .as_ref()
                        .context("no certified local grant")?
                        .borrow_mut();
                    local.permits_uca_directory_device(
                        (config.chain_id, config.genesis, config.protocol),
                        position,
                        &key,
                    )
                })()
                .unwrap_or(false);
                let reply = json!({"id":probe.id,"locator_permitted":allowed});
                writeln!(output, "{reply}")?;
                output.flush()?;
                continue;
            }
        }
        let request: ReadRequest = serde_json::from_slice(&bytes)?;
        ensure!(
            previous.is_none_or(|id| request.id > id),
            "authority sequence"
        );
        previous = Some(request.id);
        let trace = |stage| timing(timing_until, request.id, stage);
        trace("start");
        let result = (|| {
            ensure!(
                request.selector.chain_id == config.chain_id
                    && request.selector.genesis == config.genesis,
                "authority domain mismatch"
            );
            ensure!(
                number_policy.is_some() == request.uca_number.is_some(),
                "V8 account proof is required by the configured authority"
            );

            #[cfg(feature = "iroh-transport")]
            let local = match (&local_authority, &runtime, &discovery) {
                (Some(local), _, _) if background_follow => {
                    // Re-read on every challenge and protected operation. A newer
                    // header with missing state must fail closed, never use an older grant.
                    trace("read_latest_certified_device_grant");
                    Some(
                        local
                            .borrow_mut()
                            .read_followed_device_grant(request.selector.clone())?,
                    )
                }
                (Some(local), Some(_), Some(_)) if signed_query_validator.is_some() => {
                    Some(read_signed_carrier(request.selector.clone(), local.clone(), &trace)?.0)
                }
                (Some(local), Some(runtime), Some(discovery)) => {
                    trace("read_certified_local_grant_with_live_head");
                    Some(observe_certified_local(
                        runtime,
                        discovery,
                        &config,
                        &identity,
                        &domain,
                        local.clone(),
                        authority_carriers.clone(),
                        request.selector.clone(),
                    )?)
                }
                _ => None,
            };
            #[cfg(not(feature = "iroh-transport"))]
            let local: Option<ApplicationGrantViewV1> = None;
            let view = if let Some(view) = local {
                view
            } else {
                // The resident can reclaim an idle query peer under admission pressure.
                // Redial before the first read so it does not wait on a retired session.
                if client
                    .as_ref()
                    .is_some_and(|native: &NativeApplicationClient| {
                        native
                            .link
                            .peer_last_authenticated(0)
                            .is_none_or(|last| last.elapsed() >= NATIVE_QUERY_IDLE_TIMEOUT)
                    })
                {
                    client = None;
                    trace("retire_idle_query_session");
                }
                let native = match client.as_mut() {
                    Some(native) => {
                        trace("reuse_query_session");
                        native
                    }
                    None => {
                        trace("start_query_handshake");
                        let open = || {
                            #[cfg(feature = "iroh-transport")]
                            if let (Some(runtime), Some(discovery)) = (&runtime, &discovery) {
                                trace("start_signed_query_discovery");
                                let mut selected = config.clone();
                                selected.node = Some(resolve_query_peer(
                                    runtime, discovery, &config, &identity,
                                )?);
                                trace("signed_query_peer_resolved");
                                return selected.connect(identity.clone(), domain.clone());
                            }
                            config.connect(identity.clone(), domain.clone())
                        };
                        client.insert(open()?)
                    }
                };
                observe(
                    native,
                    request.selector.clone(),
                    Instant::now() + Duration::from_millis(config.timeout_ms.min(8000)),
                )?
            };
            trace("observed_current_grant");
            #[cfg(feature = "iroh-transport")]
            if let (Some(policy), Some(number)) = (&number_policy, &request.uca_number) {
                ensure!(
                    view.permits_device_at_observed_height(&request.selector, view.revision),
                    "current V8 device grant unavailable"
                );
                let selector = request.selector.clone();
                let proof = policy.verify(
                    &mut verifier,
                    request.selector.clone(),
                    &view,
                    number,
                    &trace,
                )?;
                if background_follow {
                    let local = local_authority
                        .as_ref()
                        .context("missing followed authority")?;
                    let mut local = local.borrow_mut();
                    let latest = local.read_followed_device_grant(selector)?;
                    ensure!(
                        proof.height == view.height
                            && proof.state_root == view.state_root
                            && latest.height == view.height
                            && latest.state_root == view.state_root
                            && local.authenticated_grant_block_hash() == Some(proof.block_hash),
                        "V8 proof differs from the latest certified grant head"
                    );
                } else {
                    let head = match (&local_authority, &runtime, &discovery) {
                        (Some(local), Some(_), Some(_)) if signed_query_validator.is_some() => {
                            read_signed_carrier(selector, local.clone(), &trace)?.1
                        }
                        (Some(local), Some(runtime), Some(discovery)) => {
                            authority_local::certified_local_with_head(
                                runtime,
                                discovery,
                                &config,
                                &identity,
                                &domain,
                                local.clone(),
                                authority_carriers.clone(),
                                selector,
                            )?
                            .1
                        }
                        _ => status(
                            client.as_mut().context("authority query session missing")?,
                            Instant::now() + Duration::from_millis(config.timeout_ms.min(8000)),
                        )?,
                    };
                    ensure!(
                        proof.height == view.height
                            && proof.state_root == view.state_root
                            && head.height == proof.height
                            && head.block_hash == proof.block_hash
                            && head.state_root == proof.state_root,
                        "V8 proof does not match the current published authority head"
                    );
                }
            }
            ensure!(
                observed.is_none_or(|(height, root)| view.height > height
                    || view.height == height && view.state_root == root),
                "authority rollback"
            );
            observed = Some((view.height, view.state_root));
            Ok::<_, anyhow::Error>(view)
        })();
        let reply = match result {
            Ok(view) => {
                #[cfg(feature = "iroh-transport")]
                if let (Some(path), Some(number)) = (&warm_path, request.uca_number.as_ref()) {
                    let hint = (request.selector.clone(), number.clone());
                    if last_hint.as_ref() != Some(&hint) {
                        let saved = (|| -> Result<()> {
                            let mut tmp = tempfile::NamedTempFile::new_in(
                                path.parent().context("missing hint directory")?,
                            )?;
                            serde_json::to_writer(tmp.as_file_mut(), &hint)?;
                            tmp.persist(path)?;
                            Ok(())
                        })();
                        if saved.is_ok() {
                            last_hint = Some(hint);
                        } else {
                            trace("proof_hint_unavailable");
                        }
                    }
                }
                trace("success");
                json!({"id":request.id,"result":view})
            }
            #[cfg(feature = "iroh-transport")]
            Err(error)
                if background_follow && InstalledUcaAuthority::grant_state_syncing(&error) =>
            {
                trace("authority_state_syncing");
                json!({"id":request.id,"error":"authority_state_syncing"})
            }
            Err(_) => {
                trace("rejected");
                client = None;
                json!({"id":request.id,"error":"published authority unavailable"})
            }
        };
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
}
