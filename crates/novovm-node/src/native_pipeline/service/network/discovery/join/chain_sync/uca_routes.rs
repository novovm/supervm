//! Authorized UCA rendezvous on the existing NOVONET node-locator directory.
use super::{previous_worker_sequence, staged_proof_file, NetworkUcaAdmission};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use novovm_network::{
    discovery_control::{
        encode_node_locator_v1, encode_uca_node_locator_v2, native_locator_id_v1,
        uca_node_locator_id_v2,
    },
    iroh_transport::{approved_read_relay, IrohScopeV1},
    product_directory::{sign_relay_record_v1, PeerSignedRelayRecordV1},
    product_overlay::TransportIdentity,
    product_service_lease::IrohServiceEndpointV1,
};

use crate::native_pipeline::service::network::{
    discovery::{
        join::{
            lookup_sources, prepare_seed_candidates, read_seeds, wall_ms, InstalledLookups, Profile,
        },
        query, Exchange, LocalLocators, PublicReadPublication,
    },
    NetworkFailures,
};

use novovm_protocol::uca_number::ProofPositionV2;

// Existing directory RPC accepts a lease of at most 30 seconds.
const DIRECTORY_LEASE_MS: u64 = 30_000;

pub(super) async fn lookup_worker_route(
    scope: &IrohScopeV1,
    profile: &Profile,
    base: &Path,
    identity: &TransportIdentity,
    key: &[u8],
    budget: Duration,
) -> Result<PeerSignedRelayRecordV1> {
    ensure!(
        !profile.relays.is_empty(),
        "authorized worker rendezvous requires a release-approved relay"
    );
    let seeds = prepare_seed_candidates(profile, identity, read_seeds(base, profile))?;
    let plan = InstalledLookups {
        peers: Vec::new(),
        pins: profile.pins(),
        fixed: vec![key.to_vec()],
        approved_relays: Vec::new(),
        voting_keys: BTreeSet::new(),
    };
    let mut report = lookup_sources(scope, identity.clone(), plan, seeds, budget).await?;
    let record = report
        .records
        .remove(key)
        .context("authorized worker has no current directory locator")?;
    let address = IrohServiceEndpointV1::from_record(&record)?.address;
    ensure!(
        address.direct.is_empty()
            && !address.relays.is_empty()
            && address
                .relays
                .iter()
                .all(|relay| approved_read_relay(&profile.relays, relay)),
        "worker directory locator must use release-approved relay routes only"
    );
    Ok(record)
}

pub(super) async fn lookup_uca_worker_routes(
    scope: &IrohScopeV1,
    profile: &Profile,
    base: &Path,
    identity: &TransportIdentity,
    address: ProofPositionV2,
    budget: Duration,
) -> Result<Vec<PeerSignedRelayRecordV1>> {
    let [first, second] = prepare_seed_candidates(profile, identity, read_seeds(base, profile))?;
    let pins = profile.pins();
    let failures = Arc::new(NetworkFailures::default());
    let started = tokio::time::Instant::now();
    let deadline = started + budget;
    let from_seed = |seed: Result<super::super::super::SeedCandidates>| {
        let failures = failures.clone();
        async move {
            let mut discovered = Vec::new();
            let Ok(seed) = seed else { return discovered };
            for route in seed.routes() {
                let mut after = [0; 32];
                loop {
                    let Ok(result) = query(
                        scope,
                        identity.clone(),
                        route.clone(),
                        pins,
                        Exchange::UcaReader { address, after },
                        Vec::new(),
                        failures.clone(),
                    )
                    .await
                    else {
                        break;
                    };
                    discovered.extend(result.records.into_iter().filter(|record| {
                        IrohServiceEndpointV1::from_record(record).is_ok_and(|carrier| {
                            carrier.address.direct.is_empty()
                                && !carrier.address.relays.is_empty()
                                && carrier
                                    .address
                                    .relays
                                    .iter()
                                    .all(|relay| approved_read_relay(&profile.relays, relay))
                        })
                    }));
                    let Some(next) = result.uca_continuation else {
                        if discovered.is_empty() {
                            break;
                        }
                        return discovered;
                    };
                    if next <= after {
                        return discovered;
                    }
                    after = next;
                }
            }
            discovered
        }
    };
    let first = std::pin::pin!(from_seed(first));
    let second = std::pin::pin!(from_seed(second));
    // Keep authenticated results from the faster directory even when the
    // other directory is offline. Spend at most the observed first lookup
    // time on collecting additional routes after a useful response.
    let (first, pending) = tokio::time::timeout_at(deadline, async {
        let mut first = first;
        let mut second = second;
        tokio::select! {
            ready = &mut first => (ready, second),
            ready = &mut second => (ready, first),
        }
    })
    .await
    .context("UCA directory lookup deadline")?;
    let now = tokio::time::Instant::now();
    let merge = if first.is_empty() {
        deadline
    } else {
        deadline.min(now + (now - started))
    };
    let second = tokio::time::timeout_at(merge, pending)
        .await
        .unwrap_or_default();
    let mut devices: BTreeMap<Vec<u8>, PeerSignedRelayRecordV1> = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for record in first.into_iter().chain(second) {
        let key = record.relay_public_key.clone();
        match devices.get(&key) {
            Some(prior) if prior.sequence > record.sequence => continue,
            Some(prior) if prior.sequence == record.sequence => {
                if *prior != record {
                    conflicts.insert(key);
                }
            }
            _ => {
                conflicts.remove(&key);
                devices.insert(key, record);
            }
        }
    }
    for key in conflicts {
        devices.remove(&key);
    }
    let mut devices: Vec<_> = devices.into_values().collect();
    devices.sort_by_key(|record| std::cmp::Reverse(record.sequence));
    ensure!(
        !devices.is_empty(),
        "UCA has no current signed worker locator"
    );
    Ok(devices)
}

pub(super) async fn publish_worker_routes(
    scope: &IrohScopeV1,
    identity: &TransportIdentity,
    profile: &Profile,
    base: &Path,
    locator_path: &Path,
    instance: [u8; 32],
    lease_ms: u64,
    admission: Arc<NetworkUcaAdmission>,
) -> Result<()> {
    let pins = profile.pins();
    let lease_ms = lease_ms.min(DIRECTORY_LEASE_MS);
    let period = Duration::from_millis(lease_ms / 3);
    let uses_uca = crate::native_pipeline::service::config::is_economic_genesis_protocol(pins.2);
    let mut published: Option<(String, u64)> = None;
    let mut current = scope.service_address()?;
    loop {
        let position = if uses_uca {
            let admission = admission.clone();
            let key = identity.public_key().to_vec();
            match tokio::task::spawn_blocking(move || admission.locator_address(pins, &key)).await?
            {
                Ok(address) => Some(address),
                Err(error) => {
                    eprintln!(
                        "UCA directory publication awaiting certified device grant: {error:#}"
                    );
                    current = tokio::select! {
                        changed = scope.service_address_changed(&current) => changed?,
                        _ = tokio::time::sleep(period) => scope.service_address()?,
                    };
                    continue;
                }
            }
        } else {
            None
        };
        let record_id = position
            .map(|position| uca_node_locator_id_v2(pins, position))
            .transpose()?
            .unwrap_or_else(|| native_locator_id_v1(pins));
        let previous = match &published {
            Some((known, sequence)) if known == &record_id => *sequence,
            _ => previous_worker_sequence(locator_path, identity, &record_id)?,
        };
        let mut address = current.clone();
        address.direct.clear();
        address
            .relays
            .retain(|relay| approved_read_relay(&profile.relays, relay));
        if address.relays.is_empty() {
            current = scope.service_address_changed(&current).await?;
            continue;
        }
        let next = tokio::time::Instant::now() + period;
        let now = wall_ms()?;
        let sequence = now.max(
            previous
                .checked_add(1)
                .context("UCA directory sequence overflow")?,
        );
        let record = sign_relay_record_v1(
            identity,
            record_id.clone(),
            vec![IrohServiceEndpointV1 { instance, address }.endpoint()?],
            now,
            now.checked_add(lease_ms)
                .context("UCA directory lease overflow")?,
            sequence,
        )?;
        let bytes = match position {
            Some(address) => encode_uca_node_locator_v2(&record, pins, address)?,
            None => encode_node_locator_v1(&record, pins)?,
        };
        // Reserve the sequence before a bootstrap can acknowledge publication.
        staged_proof_file(locator_path, &serde_json::to_vec(&record)?)?.persist(locator_path)?;
        published = Some((record_id, sequence));
        let publication = PublicReadPublication {
            bytes,
            sequence,
            expires_at_ms: record.expires_at_ms,
        };
        let renewal = async {
            let _ = tokio::time::timeout_at(
                next,
                publish_to_seeds(scope, identity, profile, base, position, &publication),
            )
            .await;
            tokio::time::sleep_until(next).await;
            scope.service_address()
        };
        current = tokio::select! {
            changed = scope.service_address_changed(&current) => changed?,
            renewed = renewal => renewed?,
        };
    }
}

async fn publish_to_seeds(
    scope: &IrohScopeV1,
    identity: &TransportIdentity,
    profile: &Profile,
    base: &Path,
    position: Option<ProofPositionV2>,
    publication: &PublicReadPublication,
) {
    let Ok([first, second]) = prepare_seed_candidates(profile, identity, read_seeds(base, profile))
    else {
        return;
    };
    let pins = profile.pins();
    let failures = Arc::new(NetworkFailures::default());
    let publish = |seed: Result<super::super::super::SeedCandidates>| {
        let failures = failures.clone();
        async move {
            let Ok(seed) = seed else { return };
            for route in seed.routes() {
                if query(
                    scope,
                    identity.clone(),
                    route.clone(),
                    pins,
                    match position {
                        Some(address) => Exchange::UcaPublisher {
                            share_udp: false,
                            address,
                            publication: publication.clone(),
                        },
                        None => Exchange::Publisher(LocalLocators {
                            provider: None,
                            ordinary: publication.bytes.clone(),
                            read_service: None,
                        }),
                    },
                    Vec::new(),
                    failures.clone(),
                )
                .await
                .is_ok()
                {
                    break;
                }
            }
        }
    };
    tokio::join!(publish(first), publish(second));
}
