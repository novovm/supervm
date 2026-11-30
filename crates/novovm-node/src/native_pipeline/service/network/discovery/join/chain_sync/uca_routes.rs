//! Authorized UCA rendezvous on the existing NOVONET node-locator directory.
use super::{previous_worker_sequence, staged_proof_file};
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use novovm_network::{
    discovery_control::{encode_node_locator_v1, native_locator_id_v1},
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
        query, Exchange, LocalLocators,
    },
    NetworkFailures,
};

// Existing ordinary locator RPC accepts a lease of at most 30 seconds.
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

pub(super) async fn publish_worker_routes(
    scope: &IrohScopeV1,
    identity: &TransportIdentity,
    profile: &Profile,
    base: &Path,
    locator_path: &Path,
    instance: [u8; 32],
    lease_ms: u64,
) -> Result<()> {
    let pins = profile.pins();
    let lease_ms = lease_ms.min(DIRECTORY_LEASE_MS);
    let period = Duration::from_millis(lease_ms / 3);
    let mut previous = previous_worker_sequence(locator_path, identity, pins)?;
    let mut current = scope.service_address()?;
    loop {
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
            native_locator_id_v1(pins),
            vec![IrohServiceEndpointV1 { instance, address }.endpoint()?],
            now,
            now.checked_add(lease_ms)
                .context("UCA directory lease overflow")?,
            sequence,
        )?;
        let bytes = encode_node_locator_v1(&record, pins)?;
        // Reserve the sequence before a bootstrap can acknowledge publication.
        staged_proof_file(locator_path, &serde_json::to_vec(&record)?)?.persist(locator_path)?;
        previous = sequence;
        let renewal = async {
            let _ = tokio::time::timeout_at(
                next,
                publish_to_seeds(scope, identity, profile, base, &bytes),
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
    bytes: &[u8],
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
                    Exchange::Publisher(LocalLocators {
                        ordinary: bytes.to_vec(),
                        read_service: None,
                    }),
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
