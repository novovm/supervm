//! Durable, independently verified block-header progress for an installed client.
use super::super::super::query_carrier::{connect_route, query_deadline, QuerySession};
use super::*;
use crate::native_pipeline::{
    consensus::statement::finalized_header,
    service::client::operator::receipt_proof::{validate_parent, Download, FinalityVerifier},
};
use novovm_protocol::native_query::{Answer, Query};
mod follow;
pub(super) use follow::application_peers;
pub(in crate::native_pipeline::service::network::discovery) mod recovery;
#[cfg(test)]
pub(super) use follow::check_locator_role_transition;
mod nov_recipient;
mod read_route;
mod receipt;
pub(super) use novovm_network::iroh_transport::approved_read_relay;
use read_route::boxed_read;
pub(super) use read_route::order_installed_candidates;
pub(crate) use read_route::ReadRoute;
pub(super) use receipt::ReceiptSearch;
pub(crate) mod read_snapshot;
mod state;
mod uca_authority;
pub(crate) mod uca_network_admission;
mod uca_registration_evidence;
pub use follow::{
    follow_and_serve_installed_state, follow_installed_execution,
    follow_installed_first_enrollment, follow_installed_registration, follow_installed_state,
};
pub use nov_recipient::{
    replay_discovered_private_payment_body, replay_installed_private_payment_body,
    verify_installed_private_payment_archive, CertifiedNovRecipientAuthority,
    CertifiedNovSpendPaths, InstalledNovRecipientState, PreparedPrivatePaymentProposal,
};
use state::{StateCache, StateProgress};
pub use uca_authority::{
    prepare_uca_authority_transfer, prove_installed_uca_authority, uca_number_proof,
    verify_installed_uca_authority, verify_transferred_uca_authority, verify_uca_authority_object,
    InstalledUcaAuthority, NativeNodeEnrollment, NativeNodeEnrollmentCustody,
    NativeNodeEnrollmentMode, ResolvedReceivingV2, ResolvedUcaAddressV2, UcaAuthorityReviewV1,
    VerifiedEnrollmentVoucher, VerifiedFirstEnrollment, VerifiedFounderReceiving,
    VerifiedNativeEconomics, VerifiedPaidReceiving, MAX_UCA_AUTHORITY_PROOF_BYTES,
};
pub use uca_registration_evidence::verify_installed_registration_evidence;

const MAX_HEADERS_PER_PASS: u64 = 128;

pub fn sync_installed_chain(path: &Path) -> Result<serde_json::Value> {
    sync_installed(path, None, false)
}

/// Synchronize headers into the same private directory used by the UCA verifier.
/// Reuse the application's existing NOVONET endpoint and protected transport identity.
pub async fn sync_installed_chain_with_identity(
    path: &Path,
    profile_sha256: &str,
    state_dir: &Path,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
) -> Result<serde_json::Value> {
    sync_installed_chain_observed(path, profile_sha256, state_dir, owner, identity, |_| {}).await
}

/// Monotonic, identifier-free offsets. Called once on success or failure.
pub async fn sync_installed_chain_observed(
    path: &Path,
    profile_sha256: &str,
    state_dir: &Path,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
    observe: impl FnOnce(&serde_json::Value),
) -> Result<serde_json::Value> {
    recovery::measured(
        sync_installed_in(
            path,
            Some(profile_sha256),
            state_dir,
            Some((owner, identity)),
            false,
            None,
        ),
        observe,
    )
    .await
}

pub fn sync_installed_state(path: &Path) -> Result<serde_json::Value> {
    sync_installed(path, None, true)
}

pub fn sync_installed_state_from_validator(
    path: &Path,
    profile_sha256: &str,
    validator_fingerprint: &str,
) -> Result<serde_json::Value> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(sync_installed_in(
            path,
            Some(profile_sha256),
            &installed_state_base()?,
            None,
            true,
            Some(validator_fingerprint),
        ))
}

/// Read certified state via the application's retained endpoint when the
/// installed read service already offers the consensus snapshot. A caller can
/// then derive the scoped device proof in its approved private cache.
pub async fn sync_installed_state_with_identity(
    path: &Path,
    profile_sha256: &str,
    state_dir: &Path,
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
) -> Result<serde_json::Value> {
    sync_installed_in(
        path,
        Some(profile_sha256),
        state_dir,
        Some((owner, identity)),
        true,
        None,
    )
    .await
}

fn sync_installed_chain_pinned(path: &Path, profile_sha256: &str) -> Result<serde_json::Value> {
    sync_installed(path, Some(profile_sha256), false)
}

pub fn verify_installed_uca_execution(
    path: &Path,
    profile_sha256: &str,
    archive: &Path,
) -> Result<serde_json::Value> {
    use crate::native_pipeline::proof::uca_replay::{read_bundle, ReplayBundle};
    use novovm_relay::transport_identity::load_transport_verifier;
    let profile = read_installed_profile(path, Some(profile_sha256))?;
    let (domain, anchor) = profile.verification_domain()?;
    validate_parent(&anchor)?;
    let minimum = minimum_checkpoint(&profile);
    checkpoint_validity(minimum, wall_ms()?)?;
    let bytes = read_bundle(archive)?;
    let bundle = ReplayBundle::decode(&bytes)?;
    let parent_height = bundle
        .height()
        .checked_sub(1)
        .context("UCA replay requires a successor block")?;
    let library = profile_base(path)?.join(&profile.library);
    let verifier = FinalityVerifier::new(
        &domain,
        load_transport_verifier(&library, &profile.library_sha256)?,
    );
    let root = checkpoint_root(&profile, anchor)?;
    // The writer publishes immutable headers by rename, so readers can verify
    // a committed prefix while follow-state holds the writer lock.
    let history = cached_header_paths(&root)?;
    let mut parent = anchor;
    for (height, path) in history.range(..=parent_height) {
        parent = verify_cached_header(&verifier, parent, *height, path, minimum)?;
    }
    ensure!(
        parent.height == parent_height,
        "certified parent height {parent_height} is not present in the installed checkpoint history"
    );
    let header = verifier.verify_header(bundle.header(), &parent)?;
    let point = header.point();
    if let Some(minimum) = minimum {
        minimum.check(point)?;
    }
    if let Some(path) = history.get(&point.height) {
        ensure!(
            point == verify_cached_header(&verifier, parent, point.height, path, minimum)?,
            "UCA replay archive conflicts with the certified local chain"
        );
    }
    verify_through_minimum(&verifier, &history, point, minimum, "UCA replay")?;
    let execution_journal = bundle.verify(&header, &library, &profile.library_sha256)?;
    checkpoint_validity(minimum, wall_ms()?)?;
    use crate::native_pipeline::service::rpc::hex;
    Ok(serde_json::json!({
        "verification":"independent_uca_execution_replay",
        "height":point.height, "parent_height":parent.height,
        "block_hash":hex(&point.block_hash), "state_root":hex(&point.state_root),
        "receipt_batch_commitment":hex(&point.receipt_batch_commitment), "state_version":point.state_version,
        "execution_journal_sha256": format!("{:x}", Sha256::digest(execution_journal.encode())),
    }))
}

fn verify_through_minimum(
    verifier: &FinalityVerifier,
    history: &BTreeMap<u64, PathBuf>,
    point: ParentPoint,
    minimum: Option<MinimumFinalizedCheckpoint>,
    artifact: &str,
) -> Result<()> {
    if let Some(checkpoint) = minimum.filter(|checkpoint| checkpoint.height > point.height) {
        let mut descendant = point;
        for (&height, path) in history.range((point.height + 1)..=checkpoint.height) {
            descendant = verify_cached_header(verifier, descendant, height, path, minimum)?;
        }
        ensure!(
            descendant.height == checkpoint.height,
            "{artifact} requires certified headers through the installed minimum checkpoint at height {}; run sync-chain first",
            checkpoint.height
        );
    }
    Ok(())
}

/// Re-verify the locally cached original prefix before exporting a checkpoint.
pub fn export_activation_parent(
    path: &Path,
    profile_sha256: &str,
    height: u64,
    output: &Path,
) -> Result<serde_json::Value> {
    use novovm_relay::transport_identity::load_transport_verifier;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    let profile = read_installed_profile(path, Some(profile_sha256))?;
    let (domain, anchor) = profile.verification_domain()?;
    validate_parent(&anchor)?;
    ensure!(
        height >= anchor.height,
        "activation parent precedes the installed trust anchor"
    );
    let minimum = minimum_checkpoint(&profile);
    checkpoint_validity(minimum, wall_ms()?)?;
    let mut point = anchor;
    if height > anchor.height || minimum.is_some_and(|pin| pin.height > anchor.height) {
        let library = profile_base(path)?.join(&profile.library);
        let verifier = FinalityVerifier::new(
            &domain,
            load_transport_verifier(&library, &profile.library_sha256)?,
        );
        let history = cached_header_paths(&checkpoint_root(&profile, anchor)?)?;
        for (height, header) in history.range(..=height) {
            point = verify_cached_header(&verifier, point, *height, header, minimum)?;
        }
        ensure!(
            point.height == height,
            "activation parent missing from the verified local prefix"
        );
        verify_through_minimum(&verifier, &history, point, minimum, "activation parent")?;
    }
    let bytes = serde_json::to_vec(&point)?;
    let directory = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut options = tempfile::Builder::new();
    options.prefix(".activation-parent-");
    #[cfg(unix)]
    options.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut file = options.tempfile_in(directory)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    checkpoint_validity(minimum, wall_ms()?)?;
    file.persist_noclobber(output)?;
    Ok(serde_json::json!({
        "kind":"pinned_native_chain_checkpoint",
        "height":point.height,
        "sha256":format!("{:x}", Sha256::digest(&bytes)),
    }))
}

fn sync_installed(
    path: &Path,
    profile_sha256: Option<&str>,
    with_state: bool,
) -> Result<serde_json::Value> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(sync_installed_in(
            path,
            profile_sha256,
            &installed_state_base()?,
            None,
            with_state,
            None,
        ))
}

async fn sync_installed_in(
    path: &Path,
    profile_sha256: Option<&str>,
    state_dir: &Path,
    app_owner: Option<(&IrohEndpointOwnerV1, TransportIdentity)>,
    with_state: bool,
    validator_fingerprint: Option<&str>,
) -> Result<serde_json::Value> {
    let mut profile = Arc::new(read_installed_profile(path, profile_sha256)?);
    let pinned_source = validator_fingerprint
        .map(|source| {
            profile
                .verification
                .as_ref()
                .context("missing original validator pins")?
                .validators
                .iter()
                .find(|validator| {
                    fingerprint(&validator.transport_public_key) == source
                        && profile
                            .lookup_transport_keys
                            .contains(&validator.transport_public_key)
                })
                .map(|validator| validator.transport_public_key.clone())
                .context("state source is not a pinned original validator")
        })
        .transpose()?;
    let (domain, anchor) = profile.verification_domain()?;
    validate_parent(&anchor)?;
    let base = profile_base(path)?;
    let root = checkpoint_root_in(state_dir, &profile, anchor)?;
    let (identity, verifier, existing_owner) = if let Some((owner, identity)) = app_owner {
        ensure!(
            profile.verification.as_ref().is_some_and(|pins| {
                pins.validators.iter().all(|validator| {
                    validator.public_key != identity.public_key()
                        && validator.transport_public_key != identity.public_key()
                })
            }),
            "installed application must not use a validator signing or transport key"
        );
        let library = base.join(&profile.library).canonicalize()?;
        let signatures = load_transport_verifier(&library, &profile.library_sha256)?;
        (
            identity,
            FinalityVerifier::new(&domain, signatures),
            Some(owner),
        )
    } else {
        let identity = local_identity(state_dir, base, &profile)?;
        let verifier = FinalityVerifier::new(&domain, identity.clone());
        (identity, verifier, None)
    };
    recovery::mark("local_profile_ready");
    let seeds = read_seeds(base, &profile);
    let context = if existing_owner.is_some() && !with_state {
        Some(
            Sha256::new()
                .chain_update(b"NOVONET/L4/recovery/v1")
                .chain_update(profile_sha256.context("missing profile pin")?.as_bytes())
                .chain_update(identity.public_key())
                .chain_update(root.as_os_str().as_encoded_bytes())
                .finalize()
                .into(),
        )
    } else {
        None
    };
    recovery::mark("checkpoint_start");
    let mut chain = VerifiedHeaders::open_cached(
        root,
        anchor,
        verifier,
        profile
            .verification
            .as_ref()
            .context("installed verification pins missing")?,
        context,
    )?;
    recovery::mark("checkpoint_end");
    let mut cache = with_state
        .then(|| StateCache::open(chain.root.join("state-nodes")))
        .transpose()?;
    let reopened_height = chain.tip.height;
    let local_owner = match existing_owner {
        Some(_) => None,
        None => Some(bind_carrier(profile.carrier_config()?).await?),
    };
    let owner = existing_owner
        .or(local_owner.as_ref())
        .context("missing NOVONET endpoint owner")?;
    let borrow_only = existing_owner.is_some();
    let result = async {
        // Only an installed, digest-pinned profile can opt into direct reads.
        // The address selects a route, never a finality or state trust root.
        if profile_sha256.is_some() && !profile.native_query_peers.is_empty() {
            let pins = profile
                .verification
                .as_ref()
                .context("missing validator pins")?;
            let cap = reopened_height.saturating_add(MAX_HEADERS_PER_PASS);
            let deadline = Instant::now() + Duration::from_secs(30);
            for peer in &profile.native_query_peers {
                if !pins
                    .validators
                    .iter()
                    .any(|v| v.transport_public_key == peer.transport_key)
                    || pinned_source
                        .as_ref()
                        .is_some_and(|key| key != &peer.transport_key)
                    || Instant::now() >= deadline
                {
                    continue;
                }
                let node = novovm_network::novorudp::endpoint::NativePeer {
                    key: peer.transport_key.clone(),
                    address: peer.address,
                };
                let Ok(session) =
                    QuerySession::connect_native(identity.clone(), node, domain.clone())
                else {
                    continue;
                };
                let budget = deadline.saturating_duration_since(Instant::now());
                let attempt = sync_session(session, &mut chain, cap, cache.as_mut());
                if let Ok(Ok((height, state))) = tokio::time::timeout(budget, attempt).await {
                    return Ok((chain.tip, Some(height), state));
                }
            }
        }
        recovery::mark("discovery_start");
        let peers = if borrow_only {
            let local = Arc::get_mut(&mut profile).context("shared discovery profile")?;
            Some(application_peers(state_dir, local, &identity)?)
        } else {
            None
        };
        let (mut report, early) = if let Some(key) = context {
            let probe_identity = identity.clone();
            let probe_domain = domain.clone();
            let probe_profile = profile.clone();
            let tip = chain.tip;
            owner
                .with_operation(
                    IrohControlV1::new(Instant::now() + Duration::from_secs(10), || Ok(()))?,
                    |scope| {
                        Box::pin(async move {
                            recovery::discover_and_probe(
                                scope,
                                probe_identity,
                                &probe_profile,
                                seeds,
                                &probe_domain,
                                tip,
                                key,
                            )
                            .await
                        })
                    },
                )
                .await?
        } else {
            (
                collect(owner, identity.clone(), &profile, seeds).await?,
                None,
            )
        };
        if let Some(peers) = peers {
            // Read referrals stay read-only and never enter the command inventory.
            let mut fixed = DiscoveryReport {
                conflicting_locator_keys: report.conflicting_locator_keys.clone(),
                ..DiscoveryReport::default()
            };
            for key in &profile.lookup_transport_keys {
                if let Some(record) = report.records.remove(key) {
                    fixed.records.insert(key.clone(), record);
                }
            }
            peers.refresh(&profile, identity.public_key(), &mut fixed)?;
            report.records.extend(fixed.records);
        }
        recovery::mark("discovery_end");
        owner
            .with_continuous_service_v4(
                || Ok(()),
                |scope| {
                    Box::pin(async move {
                        let deadline = Instant::now() + Duration::from_secs(30);
                        let cap = reopened_height.saturating_add(MAX_HEADERS_PER_PASS);
                        let mut last = None;
                        let mut best_advertised = None;
                        let candidates =
                            order_installed_candidates(report.records.into_values(), &profile);
                        recovery::mark("candidates_ready");
                        for candidate in candidates.into_iter().filter(|candidate| {
                            pinned_source
                                .as_ref()
                                .is_none_or(|key| candidate.relay_public_key == *key)
                        }) {
                            if candidate.expires_at_ms <= wall_ms()? || Instant::now() >= deadline {
                                continue;
                            }
                            let budget =
                                Duration::from_secs(if pinned_source.is_some() { 30 } else { 12 })
                                    .min(deadline.saturating_duration_since(Instant::now()));
                            if early.as_ref() == Some(&candidate)
                                && chain.tip.height == reopened_height
                            {
                                if let Some(key) = context {
                                    recovery::remember(key, &candidate);
                                }
                                recovery::mark("matched_certified_tip");
                                best_advertised = Some(reopened_height);
                                continue;
                            }
                            let route = match ReadRoute::new(&candidate, &profile) {
                                Ok(route) => route,
                                Err(error) => {
                                    last = Some(error);
                                    continue;
                                }
                            };
                            let operation = async |scope: &IrohScopeV1, address: IrohAddressV1| {
                                sync_peer(
                                    scope,
                                    &address,
                                    &candidate,
                                    identity.clone(),
                                    domain.clone(),
                                    &mut chain,
                                    cap,
                                    cache.as_mut(),
                                )
                                .await
                            };
                            recovery::mark("candidate_start");
                            let attempt = if borrow_only {
                                route.run_borrowed(scope, budget, operation).await
                            } else {
                                route.run(scope, Some(budget), operation).await
                            };
                            match attempt {
                                Ok((peer, Some(state))) => {
                                    return Ok((chain.tip, Some(peer), Some(state)));
                                }
                                Ok((peer, None)) => {
                                    if let Some(key) = context {
                                        recovery::remember(key, &candidate);
                                    }
                                    best_advertised = best_advertised.max(Some(peer));
                                    if chain.tip.height == cap {
                                        break;
                                    }
                                }
                                Err(error) => {
                                    recovery::mark("candidate_failed");
                                    last = Some(error)
                                }
                            }
                        }
                        if !with_state
                            && (best_advertised.is_some() || chain.tip.height > reopened_height)
                        {
                            return Ok((
                                chain.tip,
                                best_advertised.filter(|height| *height >= chain.tip.height),
                                None,
                            ));
                        }
                        Err(last.unwrap_or_else(|| {
                            anyhow::anyhow!("no usable authenticated chain candidate")
                        }))
                    })
                },
            )
            .await
    }
    .await;
    let closed = match local_owner {
        Some(owner) => owner.close().await,
        None => Ok(()),
    };
    let (tip, peer, state) = result?;
    closed?;
    let mut report = serde_json::json!({
        "reopened_height": reopened_height,
        "verified_height": tip.height,
        "verified_block_hash": super::super::super::super::rpc::hex(&tip.block_hash),
        "certified_state_root": super::super::super::super::rpc::hex(&tip.state_root),
        "verified_state_version": tip.state_version,
        "peer_advertised_height": peer,
        "reached_peer_advertised_height": peer == Some(tip.height),
    });
    if let Some(state) = state {
        report["verified_state_nodes"] = state.nodes.into();
        report["verified_state_leaves"] = state.leaves.into();
        report["downloaded_state_nodes"] = state.downloaded.into();
    }
    Ok(report)
}

fn open_checkpoint(
    profile: &Profile,
    identity: &TransportIdentity,
    domain: &MessageDomain,
    anchor: ParentPoint,
) -> Result<VerifiedHeaders> {
    open_checkpoint_at(
        checkpoint_root(profile, anchor)?,
        profile,
        anchor,
        FinalityVerifier::new(domain, identity.clone()),
    )
}

fn open_checkpoint_at(
    root: PathBuf,
    profile: &Profile,
    anchor: ParentPoint,
    verifier: FinalityVerifier,
) -> Result<VerifiedHeaders> {
    VerifiedHeaders::open(
        root,
        anchor,
        verifier,
        profile
            .verification
            .as_ref()
            .context("installed verification pins missing")?,
    )
}

/// Only authenticated validator locators can supply a command route.
/// Reader referrals never confer command authority.
pub(super) fn retained_command_locators(
    profile: &Profile,
    identity: &TransportIdentity,
) -> Result<Vec<PeerSignedRelayRecordV1>> {
    let (_, anchor) = profile.verification_domain()?;
    let root = checkpoint_root(profile, anchor)?;
    let id = native_locator_id_v1(profile.pins());
    Ok(
        follow::signed_followed_query_locators(&root, profile, identity)?
            .into_iter()
            .map(|(record, _)| record)
            .filter(|r| {
                r.record_id == id && profile.lookup_transport_keys.contains(&r.relay_public_key)
            })
            .collect(),
    )
}

fn checkpoint_root(profile: &Profile, anchor: ParentPoint) -> Result<PathBuf> {
    checkpoint_root_in(&installed_state_base()?, profile, anchor)
}

fn checkpoint_root_in(data: &Path, profile: &Profile, anchor: ParentPoint) -> Result<PathBuf> {
    ensure!(data.is_absolute(), "absolute user state directory required");
    Ok(state_path(data, profile).join(format!(
        "headers-{}-{}",
        anchor.height,
        fingerprint(&serde_json::to_vec(&anchor)?),
    )))
}

async fn sync_peer(
    scope: &IrohScopeV1,
    route: &IrohAddressV1,
    candidate: &PeerSignedRelayRecordV1,
    identity: TransportIdentity,
    domain: MessageDomain,
    chain: &mut VerifiedHeaders,
    cap: u64,
    cache: Option<&mut StateCache>,
) -> Result<(u64, Option<StateProgress>)> {
    let (mut stream, channel) = super::super::super::query_carrier::connect_route_observed(
        scope,
        route,
        &candidate.relay_public_key,
        identity,
        &domain,
        recovery::mark,
    )
    .await?;
    let session = QuerySession::attach(&mut stream, channel, domain)?;
    sync_session(session, chain, cap, cache).await
}

async fn sync_session(
    mut session: QuerySession<'_>,
    chain: &mut VerifiedHeaders,
    cap: u64,
    cache: Option<&mut StateCache>,
) -> Result<(u64, Option<StateProgress>)> {
    // Bound only the initial handshake/status. A dead UDP address must
    // leave time for discovery. Do not shorten verified state downloads.
    let advertised = tokio::time::timeout(
        INSTALLED_SOURCE_BUDGET,
        peer_status(&mut session, chain.tip),
    )
    .await
    .context("initial query status deadline")??;
    recovery::mark("status_received");
    sync_headers(&mut session, chain, cap, &advertised).await?;
    recovery::mark("finality_checked");
    let state = if let Some(cache) = cache {
        minimum_finality_readiness(chain.minimum, chain.tip.height)?;
        ensure!(
            chain.tip.height == advertised.height,
            "pass verified headers only; rerun to continue state synchronization"
        );
        Some(cache.sync(&mut session, chain.tip).await?)
    } else {
        None
    };
    Ok((advertised.height, state))
}

async fn peer_status(
    session: &mut QuerySession<'_>,
    tip: ParentPoint,
) -> Result<novovm_protocol::native_query::Status> {
    let Answer::Status(advertised) = session.query(Query::Status).await? else {
        anyhow::bail!("chain candidate returned no status");
    };
    ensure!(
        !advertised.recovering && !advertised.projection_failed,
        "chain candidate unavailable"
    );
    ensure!(
        advertised.height >= tip.height,
        "chain candidate is behind verified local height"
    );
    verify_same_height(tip, &advertised)?;
    Ok(advertised)
}

async fn sync_headers(
    session: &mut QuerySession<'_>,
    chain: &mut VerifiedHeaders,
    cap: u64,
    advertised: &novovm_protocol::native_query::Status,
) -> Result<()> {
    while chain.tip.height < advertised.height.min(cap) {
        let height = chain.tip.height + 1;
        let bytes = session.fetch(Download::header(height)).await?;
        chain.append(&bytes)?;
    }
    verify_same_height(chain.tip, advertised)
}

fn verify_same_height(
    tip: ParentPoint,
    advertised: &novovm_protocol::native_query::Status,
) -> Result<()> {
    if tip.height == advertised.height {
        ensure!(
            tip.block_hash == advertised.block_hash && tip.state_root == advertised.state_root,
            "peer advertised tip conflicts with certified header"
        );
    }
    Ok(())
}

struct VerifiedHeaders {
    root: PathBuf,
    _lock: fs::File,
    verifier: FinalityVerifier,
    tip: ParentPoint,
    minimum: Option<MinimumFinalizedCheckpoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PendingFinality {
    Checkpoint {
        required_height: u64,
        verified_height: u64,
    },
    ExpiredCheckpoint {
        valid_until_unix_ms: u64,
    },
}

impl std::fmt::Display for PendingFinality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Checkpoint { required_height, verified_height } => write!(f,
                "waiting for installed checkpoint at height {required_height}, verified height {verified_height}"),
            Self::ExpiredCheckpoint { valid_until_unix_ms } => write!(f,
                "installed checkpoint policy expired at UTC timestamp {valid_until_unix_ms}"),
        }
    }
}
impl std::error::Error for PendingFinality {}

impl VerifiedHeaders {
    fn open(
        root: PathBuf,
        anchor: ParentPoint,
        verifier: FinalityVerifier,
        pins: &VerificationPins,
    ) -> Result<Self> {
        Self::open_cached(root, anchor, verifier, pins, None)
    }

    fn open_cached(
        root: PathBuf,
        anchor: ParentPoint,
        verifier: FinalityVerifier,
        pins: &VerificationPins,
        context: Option<[u8; 32]>,
    ) -> Result<Self> {
        fs::create_dir_all(&root)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("writer.lock"))?;
        lock.try_lock()
            .context("another installed client owns the header checkpoint")?;
        let tip = if let Some(key) = context {
            recovery::reopen(
                &root,
                key,
                anchor,
                &verifier,
                pins.minimum_finalized_checkpoint,
            )?
        } else {
            let mut tip = anchor;
            for (height, path) in cached_header_paths(&root)? {
                tip = verify_cached_header(
                    &verifier,
                    tip,
                    height,
                    &path,
                    pins.minimum_finalized_checkpoint,
                )?;
            }
            tip
        };
        Ok(Self {
            root,
            _lock: lock,
            verifier,
            tip,
            minimum: pins.minimum_finalized_checkpoint,
        })
    }

    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let header = self.verifier.verify_header(bytes, &self.tip)?;
        let tip = header.point();
        if let Some(minimum) = self.minimum {
            minimum.check(tip)?;
        }
        let final_path = self.root.join(format!("{:020}.proof", tip.height));
        ensure!(
            !final_path.try_exists()?,
            "header checkpoint already exists"
        );
        store_checkpoint(&final_path, bytes)?;
        self.tip = tip;
        Ok(())
    }

    fn state_readiness(&self, now: u64) -> std::result::Result<(), PendingFinality> {
        state_tip_readiness(self.minimum, self.tip.height, now)
    }
}

fn minimum_checkpoint(profile: &Profile) -> Option<MinimumFinalizedCheckpoint> {
    profile.verification.as_ref()?.minimum_finalized_checkpoint
}

/// The pinned hash is always enforced by header verification. Once the pin's
/// readiness window lapses, only an independently verified successor is ready.
fn state_tip_readiness(
    minimum: Option<MinimumFinalizedCheckpoint>,
    verified_height: u64,
    now: u64,
) -> std::result::Result<(), PendingFinality> {
    minimum_finality_readiness(minimum, verified_height)?;
    if minimum.is_some_and(|pin| verified_height == pin.height) {
        checkpoint_validity(minimum, now)?;
    }
    Ok(())
}

/// The installed reader admits certified state through the pinned block hash.
/// Header verification enforces the hash before checking this height floor.
fn minimum_finality_readiness(
    minimum: Option<MinimumFinalizedCheckpoint>,
    verified_height: u64,
) -> std::result::Result<(), PendingFinality> {
    let Some(pin) = minimum else { return Ok(()) };
    if verified_height < pin.height {
        return Err(PendingFinality::Checkpoint {
            required_height: pin.height,
            verified_height,
        });
    }
    Ok(())
}

fn checkpoint_validity(
    minimum: Option<MinimumFinalizedCheckpoint>,
    now: u64,
) -> std::result::Result<(), PendingFinality> {
    if let Some(minimum) = minimum.filter(|minimum| now >= minimum.valid_until_unix_ms) {
        return Err(PendingFinality::ExpiredCheckpoint {
            valid_until_unix_ms: minimum.valid_until_unix_ms,
        });
    }
    Ok(())
}

fn cached_header_paths(root: &Path) -> Result<BTreeMap<u64, PathBuf>> {
    let mut paths = BTreeMap::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|suffix| suffix.to_str()) != Some("proof") {
            continue;
        }
        ensure!(
            entry.file_type()?.is_file(),
            "invalid header checkpoint entry"
        );
        let height = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .context("invalid header checkpoint name")?
            .parse()?;
        ensure!(
            paths.insert(height, path).is_none(),
            "duplicate header checkpoint height"
        );
    }
    Ok(paths)
}

fn verify_cached_header(
    verifier: &FinalityVerifier,
    parent: ParentPoint,
    height: u64,
    path: &Path,
    minimum: Option<MinimumFinalizedCheckpoint>,
) -> Result<ParentPoint> {
    Ok(certify_cached_header(verifier, parent, height, path, minimum)?.point())
}

fn certify_cached_header(
    verifier: &FinalityVerifier,
    parent: ParentPoint,
    height: u64,
    path: &Path,
    minimum: Option<MinimumFinalizedCheckpoint>,
) -> Result<finalized_header::VerifiedHeader> {
    ensure!(
        parent.height.checked_add(1) == Some(height),
        "header checkpoint has a height gap"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((finalized_header::MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let verified = verifier
        .verify_header(&bytes, &parent)
        .with_context(|| format!("verifying stored header at height {height}"))?;
    if let Some(minimum) = minimum {
        minimum.check(verified.point())?;
    }
    Ok(verified)
}

fn store_checkpoint(path: &Path, bytes: &[u8]) -> Result<()> {
    let pending = path.with_extension(format!("{:016x}.pending", rand::random::<u64>()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&pending, path)?;
    #[cfg(unix)]
    fs::File::open(path.parent().context("checkpoint directory missing")?)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;

    #[test]
    fn expired_checkpoint_requires_a_verified_successor_for_state_readiness() {
        let minimum = Some(MinimumFinalizedCheckpoint {
            height: 2,
            block_hash: [1; 32],
            valid_until_unix_ms: 100,
        });
        assert_eq!(state_tip_readiness(minimum, 2, 99), Ok(()));
        assert_eq!(
            state_tip_readiness(minimum, 2, 100),
            Err(PendingFinality::ExpiredCheckpoint {
                valid_until_unix_ms: 100
            })
        );
        assert_eq!(minimum_finality_readiness(minimum, 2), Ok(()));
        assert_eq!(minimum_finality_readiness(minimum, 3), Ok(()));
        assert_eq!(
            minimum_finality_readiness(minimum, 1),
            Err(PendingFinality::Checkpoint {
                required_height: 2,
                verified_height: 1
            })
        );
        assert_eq!(state_tip_readiness(minimum, 3, 100), Ok(()));
        assert_eq!(state_tip_readiness(minimum, 3, u64::MAX), Ok(()));
    }
}
