//! Adapt the shared discovery RPC/store to this SAME native network owner.
//! Public node coordinates are separate from private chat/contact capabilities.
use super::*;
use novovm_network::{
    discovery_control::{
        decode_node_locator_v1, decode_public_read_locator_v1, decode_uca_node_locator_v2,
        encode_node_locator_v1, encode_public_read_locator_v1, encode_uca_node_locator_v2,
        native_locator_id_v1, node_owner_id_v1, serve_authenticated_node_locators_with_uca_v2,
        uca_node_locator_id_v2, DiscoveryClient, PublicReadReferralUnsupported,
        UcaLocatorAuthorityV2,
    },
    iroh_transport::IrohSelectedPathV1,
    opaque_rendezvous::RendezvousStoreV1,
    transport_binding::BoundSecureChannelV1,
};

use novovm_protocol::uca_number::ProofPositionV2;

pub(super) type Pins = (u64, [u8; 32], [u8; 32]);
type Lookup<'a> = Pin<Box<dyn Future<Output = Result<LookupResult>> + 'a>>;
#[cfg(test)]
mod dial_tests;
#[cfg(test)]
pub(in crate::native_pipeline::service) use dial_tests::assert_resident_uca_publication;
mod join;
mod recovery;
pub use join::chain_sync::read_snapshot::ReadSnapshot;
pub(super) use join::chain_sync::uca_network_admission::{AdmissionEvidence, NetworkUcaAdmission};
pub(crate) use join::chain_sync::ReadRoute;
#[cfg(test)]
pub(in crate::native_pipeline::service) use join::test_slow_cached_receipt;
#[cfg(test)]
pub(in crate::native_pipeline::service) use join::validated_uca_node_locator;
pub use join::{
    check_installed_profile, discover_acode_pairing_routes_v1,
    discover_existing_verified_receipt_at, discover_installed, discover_installed_from_profile,
    discover_uca_command_routes, discover_uca_command_routes_in, discover_verified_receipt,
    discover_verified_receipt_at, discover_verified_receipt_from_profile, export_activation_parent,
    export_discovered_receipt_proof, follow_and_serve_installed_state, follow_installed_execution,
    follow_installed_first_enrollment, follow_installed_registration, follow_installed_state,
    prepare_uca_authority_transfer, prove_installed_uca_authority, run_installed_acode_pairing,
    run_installed_native_locator_publisher, run_installed_native_uca_locator_publisher,
    run_installed_public_read_archive, run_installed_public_read_snapshot,
    run_installed_uca_application, run_installed_uca_registration,
    serve_installed_public_read_snapshot, serve_installed_read_snapshot,
    submit_reviewed_registration, sync_installed_chain, sync_installed_chain_observed,
    sync_installed_chain_with_identity, sync_installed_state, sync_installed_state_from_validator,
    sync_installed_state_with_identity, uca_number_proof, verify_installed_receipt_at_parent,
    verify_installed_receipt_at_parent_in, verify_installed_receipt_proof,
    verify_installed_registration_evidence, verify_installed_uca_authority,
    verify_installed_uca_execution, verify_transferred_uca_authority, verify_uca_authority_object,
    write_economic_genesis_discovery_profile, InstalledUcaAuthority, NativeNodeEnrollment,
    NativeNodeEnrollmentCustody, NativeNodeEnrollmentMode, ReceiptLocation, ResolvedReceivingV2,
    ResolvedUcaAddressV2, UcaAuthorityReviewV1, VerifiedEnrollmentVoucher, VerifiedFirstEnrollment,
    VerifiedFounderReceiving, VerifiedNativeEconomics, VerifiedPaidReceiving,
    MAX_UCA_AUTHORITY_PROOF_BYTES,
};
pub use join::{
    replay_discovered_private_payment_body, replay_installed_private_payment_body,
    verify_installed_private_payment_archive, CertifiedNovRecipientAuthority,
    CertifiedNovSpendPaths, InstalledNovRecipientState, PreparedPrivatePaymentProposal,
};
pub(super) use recovery::RecoveryDirectory;
const LOOKUPS_PER_EXCHANGE: usize = 28;

struct Seed<'a> {
    path: PathBuf,
    book: Option<ServiceLeaseBookV1>,
    key: Option<Vec<u8>>,
    // At most one validated configured seed, never a second authority record.
    bootstrap: Option<IrohAddressV1>,
    fallback: bool,
    job: Option<Lookup<'a>>,
    uca_job: Option<Lookup<'a>>,
    uca_sequence: Option<u64>,
    next: Instant,
    quarantined: Option<u64>,
    lookup_turn: usize,
}
#[derive(Clone)]
struct DialCandidate {
    key: Vec<u8>,
    route: IrohAddressV1,
    source: &'static str,
    sequence: u64,
}
#[derive(Debug)]
struct BootstrapDialUnavailable;
impl std::fmt::Display for BootstrapDialUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("discovery dial coordinates unavailable before QUIC establishment")
    }
}
impl std::error::Error for BootstrapDialUnavailable {}
impl Seed<'_> {
    fn new(path: PathBuf, now: Instant, index: usize) -> Self {
        Self {
            path,
            book: None,
            key: None,
            bootstrap: None,
            fallback: false,
            job: None,
            uca_job: None,
            uca_sequence: None,
            next: now,
            quarantined: None,
            lookup_turn: index * LOOKUPS_PER_EXCHANGE,
        }
    }

    // A seed can be offline or know only a subset of the signed locators.
    // Each must eventually query the entire pinned set, even if its sibling stalls.
    fn next_lookups(&mut self, keys: &[Vec<u8>]) -> Vec<Vec<u8>> {
        if keys.is_empty() {
            return Vec::new();
        }
        let count = keys.len().min(LOOKUPS_PER_EXCHANGE);
        let batch = (0..count)
            .map(|i| keys[(self.lookup_turn + i) % keys.len()].clone())
            .collect();
        self.lookup_turn = (self.lookup_turn + count) % keys.len();
        batch
    }

    fn dial_candidate(&mut self, wall: u64) -> Result<Option<DialCandidate>> {
        if self.quarantined.is_some() {
            return Ok(None);
        }
        let Some(book) = &mut self.book else {
            return Ok(None);
        };
        // Query the original authority owner first, including local revocation.
        let Some(current) = book.bootstrap_candidates(wall)?.into_iter().next() else {
            return Ok(None);
        };
        let sequence = book
            .self_owned_records()?
            .first()
            .context("bootstrap record missing")?
            .sequence;
        let hint = self.bootstrap.as_ref().filter(|hint| {
            self.fallback
                && hint.endpoint_key == current.endpoint.address.endpoint_key
                && (hint.direct != current.endpoint.address.direct
                    || hint.relays != current.endpoint.address.relays)
        });
        Ok(Some(DialCandidate {
            key: current.public_key,
            route: hint.cloned().unwrap_or(current.endpoint.address),
            source: if hint.is_some() {
                "configured_seed"
            } else {
                "latest_signed_record"
            },
            sequence,
        }))
    }
    fn finish(&mut self, result: &Result<LookupResult>) {
        match result {
            Ok(_) => self.fallback = false,
            Err(error) if terminal_session_rejection(error) => {
                self.quarantined = self
                    .book
                    .as_ref()
                    .and_then(|b| b.self_owned_records().ok())
                    .and_then(|r| r.first().map(|r| r.sequence));
            }
            Err(error) if error.is::<BootstrapDialUnavailable>() => self.fallback = !self.fallback,
            Err(_) => {}
        }
    }
}
#[derive(Clone)]
struct PublicReadPublication {
    bytes: Vec<u8>,
    sequence: u64,
    expires_at_ms: u64,
}

#[derive(Clone)]
struct LocalLocators {
    provider: Option<ProofPositionV2>,
    ordinary: Vec<u8>,
    read_service: Option<PublicReadPublication>,
}

struct LocalUcaLocator {
    active: bool,
    share_udp: bool,
    address: ProofPositionV2,
    pending: Option<Pin<Box<dyn Future<Output = Result<PublicReadPublication>>>>>,
    authorized: Option<PublicReadPublication>,
    _ownership: std::fs::File,
}

impl LocalUcaLocator {
    fn claim(config: &Config, address: ProofPositionV2) -> Result<Self> {
        Ok(Self {
            active: true,
            share_udp: false,
            address,
            pending: None,
            authorized: None,
            _ownership: join::lock_native_uca_locator(&config.public_record_file, address)?,
        })
    }
}

enum Exchange {
    Publisher(LocalLocators),
    PublicReader(PublicReadPublication),
    UcaPublisher {
        share_udp: bool,
        address: ProofPositionV2,
        publication: PublicReadPublication,
    },
    UcaReader {
        address: ProofPositionV2,
        after: [u8; 32],
    },
    ObservationReader,
    ProbeReader,
    RecoveryReader(Vec<(ProofPositionV2, Vec<u8>)>),
    Reader {
        source_deadline: Instant,
        sample: bool,
    },
}

pub(super) struct Discovery<'a> {
    tls_updates: std::collections::BTreeMap<Vec<u8>, tokio::sync::watch::Sender<TlsPhase>>,
    scope: Option<&'a IrohScopeV1>,
    resources: Arc<ServiceConcurrencyV1>,
    identity: TransportIdentity,
    keys: Vec<Vec<u8>>,
    pins: Pins,
    pub(super) store: Arc<Mutex<RendezvousStoreV1>>,
    rotate_at: Instant,
    local: Option<LocalLocators>,
    uca: Option<LocalUcaLocator>,
    publish_at: Instant,
    revision: u64,
    seeds: Vec<Seed<'a>>,
    failures: Arc<NetworkFailures>,
    cache_path: PathBuf,
    cached: Vec<PeerSignedRelayRecordV1>,
    recovery: Option<recovery::RecoveryPoll<'a>>,
}
impl<'a> Discovery<'a> {
    #[cfg(test)]
    pub(super) fn new(
        scope: &'a IrohScopeV1,
        config: &Config,
        identity: &TransportIdentity,
        keys: &[Vec<u8>],
        pins: Pins,
        failures: Arc<NetworkFailures>,
    ) -> Result<Self> {
        let resources = scope
            .service_concurrency()
            .unwrap_or_else(ServiceConcurrencyV1::from_host);
        Self::with_owner(
            Some(scope),
            resources,
            config,
            identity,
            keys,
            pins,
            failures,
            false,
        )
    }

    pub(super) fn with_owner(
        scope: Option<&'a IrohScopeV1>,
        resources: Arc<ServiceConcurrencyV1>,
        config: &Config,
        identity: &TransportIdentity,
        keys: &[Vec<u8>],
        pins: Pins,
        failures: Arc<NetworkFailures>,
        defer_uca: bool,
    ) -> Result<Self> {
        let now = Instant::now();
        let cache_path = config
            .public_record_file
            .with_extension("discovery-cache.json");
        let cached: Vec<PeerSignedRelayRecordV1> = if cache_path.try_exists()? {
            read_document(&cache_path)?
        } else {
            Vec::new()
        };
        ensure!(
            cached.len() <= 2
                && cached
                    .iter()
                    .map(|r| &r.relay_public_key)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == cached.len(),
            "bounded unique discovery bootstrap checkpoint"
        );
        Ok(Self {
            tls_updates: Default::default(),
            resources: resources.clone(),
            scope,
            identity: identity.clone(),
            keys: keys.to_vec(),
            pins,
            store: Arc::new(Mutex::new(RendezvousStoreV1::with_service_resources(
                rand::random(),
                now + Duration::from_secs(120),
                resources,
            )?)),
            rotate_at: now + Duration::from_secs(100),
            local: None,
            uca: config
                .publication_uca(pins.2)?
                .filter(|_| !defer_uca)
                .map(|address| LocalUcaLocator::claim(config, address))
                .transpose()?,
            publish_at: now,
            revision: 0,
            seeds: config
                .discovery_seeds
                .iter()
                .enumerate()
                .map(|(index, path)| Seed::new(path.clone(), now, index))
                .collect(),
            failures,
            cache_path,
            cached,
            recovery: None,
        })
    }
    pub(super) fn subscribe_tls(&mut self, key: &[u8]) -> tokio::sync::watch::Receiver<TlsPhase> {
        let (tx, rx) = tokio::sync::watch::channel(self.tls_phase(key));
        self.tls_updates.insert(key.to_vec(), tx);
        rx
    }

    pub(super) fn tls_phase(&self, peer: &[u8]) -> TlsPhase {
        TlsPhase {
            store: self.store.clone(),
            recovery: self
                .recovery
                .as_ref()
                .map(recovery::RecoveryPoll::directory),
            seed: self
                .seeds
                .iter()
                .find(|seed| seed.key.as_deref() == Some(peer))
                .and_then(|seed| seed.key.clone()),
            share_udp: self.uca.as_ref().is_some_and(|u| u.share_udp),
            publication: self
                .uca
                .as_ref()
                .and_then(|u| u.authorized.clone().map(|record| (u.address, record))),
        }
    }

    pub(super) fn instance(&self) -> Result<[u8; 32]> {
        Ok(self
            .store
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery store poisoned"))?
            .instance())
    }
    pub(super) fn rotate_if_due(&mut self, now: Instant) -> Result<bool> {
        if now < self.rotate_at {
            return Ok(false);
        }
        // Old RPCs keep their original Arc/expiry. Existing object sessions are
        // NOT coupled to an ephemeral discovery instance or its publication TTL.
        self.store = Arc::new(Mutex::new(RendezvousStoreV1::with_service_resources(
            rand::random(),
            now + Duration::from_secs(120),
            self.resources.clone(),
        )?));
        self.rotate_at = now + Duration::from_secs(100);
        self.local = None;
        self.publish_at = now;
        self.revision = 0;
        Ok(true)
    }
    pub(super) fn active_uca(&self) -> Option<ProofPositionV2> {
        self.uca
            .as_ref()
            .filter(|uca| uca.active)
            .map(|uca| uca.address)
    }

    /// Return a number only on the first claim. Keep its lock across head
    /// refreshes; never sign for a replacement address in the same owner.
    pub(super) fn bind_enrollment(
        &mut self,
        config: &Config,
        address: Option<ProofPositionV2>,
    ) -> Result<Option<ProofPositionV2>> {
        if let Some(uca) = &mut self.uca {
            if Some(uca.address) == address {
                uca.active = true;
                return Ok(None);
            }
            uca.active = false;
            uca.share_udp = false;
            self.suspend_uca();
            if let Some(local) = &mut self.local {
                local.provider = None;
            }
            for (key, tx) in &self.tls_updates {
                tx.send_replace(self.tls_phase(key));
            }
            ensure!(address.is_none(), "local UCA owner changed");
            return Ok(None);
        }
        let Some(address) = address else {
            return Ok(None);
        };
        let configured = config.publication_uca(self.pins.2)?;
        ensure!(
            config.uca_bootstrap_only || configured == Some(address),
            "registered UCA differs from the configured owner"
        );
        config.check_locator_address(self.pins.2, address)?;
        self.uca = Some(LocalUcaLocator::claim(config, address)?);
        Ok(Some(address))
    }

    pub(super) fn suspend_local(&mut self) {
        if self.local.take().is_some() {
            for seed in &mut self.seeds {
                seed.job = None;
            }
        }
        self.suspend_uca();
    }
    fn suspend_uca(&mut self) {
        if let Some(uca) = &mut self.uca {
            uca.pending = None;
            uca.authorized = None;
            for seed in &mut self.seeds {
                seed.uca_job = None;
            }
        }
    }

    // With Iroh disabled publish only fresh public evidence from the existing
    // listener. Keep the ordinary sequence file and the same finality gate.
    pub(super) fn authorize_native_only(
        &mut self,
        queries: &query_carrier::Ingress,
        witness: QualifiedNativeEndpoint,
        sequence: u64,
        issued: u64,
        share: bool,
        sequence_path: PathBuf,
    ) {
        let Some(uca) = self.uca.as_mut().filter(|uca| uca.active) else {
            return;
        };
        uca.authorized = None;
        uca.share_udp = share;
        let (identity, pins, address, queries) = (
            self.identity.clone(),
            self.pins,
            uca.address,
            queries.clone(),
        );
        uca.pending = Some(Box::pin(async move {
            authorize_locator_device(queries, pins, address, identity.public_key().to_vec())
                .await?;
            let expiry = witness.expires_at_ms.min(issued.saturating_add(120_000));
            ensure!(
                wall_ms()? < expiry,
                "native observation expired during authorization"
            );
            let endpoint =
                novovm_network::discovery_control::native_only_query_endpoint(witness.address)?;
            let sign = |kind: &str| {
                sign_relay_record_v1(
                    &identity,
                    kind,
                    vec![endpoint.clone()],
                    issued,
                    expiry,
                    sequence,
                )
            };
            let record = sign(&uca_node_locator_id_v2(pins, address)?)?;
            let bytes = encode_uca_node_locator_v2(&record, pins, address)?;
            publish(&sequence_path, &sign(&native_locator_id_v1(pins))?)?;
            Ok(PublicReadPublication {
                sequence,
                expires_at_ms: expiry,
                bytes,
            })
        }));
    }

    pub(super) fn authorize_local_uca(
        &mut self,
        ordinary: &PeerSignedRelayRecordV1,
        queries: &query_carrier::Ingress,
        qualified: Option<QualifiedNativeEndpoint>,
    ) {
        let Some(uca) = self.uca.as_mut().filter(|uca| uca.active) else {
            return;
        };
        for seed in &mut self.seeds {
            seed.uca_job = None;
        }
        uca.authorized = None;
        let address = uca.address;
        uca.share_udp = self
            .local
            .as_ref()
            .is_some_and(|l| l.provider == Some(address));
        let ordinary = ordinary.clone();
        let pins = self.pins;
        let identity = self.identity.clone();
        let queries = queries.clone();
        // Read the same certified state that admits remote publications. This
        // future is polled by the carrier while the resident advances normally.
        uca.pending = Some(Box::pin(async move {
            authorize_locator_device(queries, pins, address, identity.public_key().to_vec())
                .await?;
            let record = join::sign_uca_node_coordinates(
                &identity,
                uca_node_locator_id_v2(pins, address)?,
                &ordinary,
                qualified,
                wall_ms()?,
            )?;
            Ok(PublicReadPublication {
                sequence: record.sequence,
                expires_at_ms: record.expires_at_ms,
                bytes: encode_uca_node_locator_v2(&record, pins, address)?,
            })
        }));
    }

    pub(super) fn set_local(
        &mut self,
        record: &PeerSignedRelayRecordV1,
        read_service: Option<&PeerSignedRelayRecordV1>,
        provider: Option<ProofPositionV2>,
        now: Instant,
    ) -> Result<()> {
        let public = read_service
            .map(|read| -> Result<_> {
                ensure!(
                    read.relay_public_key == record.relay_public_key
                        && read.sequence == record.sequence
                        && read.issued_at_ms == record.issued_at_ms
                        && read.expires_at_ms <= record.expires_at_ms,
                    "public read locator differs from its local owner or issuance"
                );
                Ok(PublicReadPublication {
                    bytes: encode_public_read_locator_v1(read, self.pins)?,
                    sequence: read.sequence,
                    expires_at_ms: read.expires_at_ms,
                })
            })
            .transpose()?;
        self.local = Some(LocalLocators {
            provider,
            ordinary: encode_node_locator_v1(record, self.pins)?,
            read_service: public,
        });
        // The owner publishes the local record and polls the public RPC in
        // this same turn. Make it eligible before accepting that first read.
        self.publish_at = now;
        Ok(())
    }
    // The native-only publisher emits a signed public chain-query URI, not a
    // mailbox or Iroh service offer. In TLS-only mode the configured file can
    // pin the directory identity, never a data route or a current UCA grant.
    fn restore_native_pin(
        seed: &mut Seed<'a>,
        configured: &PeerSignedRelayRecordV1,
        cache: &[PeerSignedRelayRecordV1],
        pins: Pins,
        identity: &TransportIdentity,
        wall: u64,
    ) -> Result<()> {
        use novovm_network::{
            discovery_control::native_chain_query_address,
            product_directory::verify_relay_record_authenticity_v1,
            product_service_lease::MAX_SERVICE_LEASE_MS,
        };
        ensure!(
            seed.key.is_none()
                && seed.book.is_none()
                && configured.record_id == native_locator_id_v1(pins)
                && configured.sequence > 0
                && configured.issued_at_ms <= wall
                && configured
                    .expires_at_ms
                    .checked_sub(configured.issued_at_ms)
                    .is_some_and(|ttl| (1..=MAX_SERVICE_LEASE_MS).contains(&ttl))
                && native_chain_query_address(configured)?.is_some(),
            "invalid native directory pin"
        );
        verify_relay_record_authenticity_v1(configured, identity)?;
        if let Some(saved) = cache.iter().find(|r| {
            r.relay_public_key == configured.relay_public_key && r.sequence >= configured.sequence
        }) {
            ensure!(
                saved.sequence != configured.sequence || saved == configured,
                "conflicting signed bootstrap checkpoint"
            );
            if saved.sequence > configured.sequence {
                // Preserve the existing Iroh checkpoint checks across a mode
                // change. Never adopt its address or promote a cache-only pin.
                let mut previous = Seed::new(PathBuf::new(), Instant::now(), 0);
                Self::update_seed(&mut previous, saved, pins, identity, wall)?;
            }
        }
        seed.key = Some(configured.relay_public_key.clone());
        Ok(())
    }

    fn restore_seed(
        seed: &mut Seed<'a>,
        configured: &PeerSignedRelayRecordV1,
        cache: &[PeerSignedRelayRecordV1],
        pins: Pins,
        identity: &TransportIdentity,
        wall: u64,
    ) -> Result<()> {
        Self::update_seed(seed, configured, pins, identity, wall)?;
        if let Some(saved) = cache.iter().find(|r| {
            r.relay_public_key == configured.relay_public_key && r.sequence >= configured.sequence
        }) {
            // An old address can only bootstrap a fresh pinned handshake.
            // Never expose even a transient pin after a failed checkpoint check.
            if saved.issued_at_ms > wall
                || Self::update_seed(seed, saved, pins, identity, saved.issued_at_ms).is_err()
            {
                seed.book = None;
                seed.key = None;
                seed.bootstrap = None;
                seed.fallback = false;
                anyhow::bail!("cached bootstrap is future-dated or invalid");
            }
        }
        Ok(())
    }
    fn update_seed(
        seed: &mut Seed<'a>,
        record: &PeerSignedRelayRecordV1,
        pins: Pins,
        identity: &TransportIdentity,
        wall: u64,
    ) -> Result<()> {
        ensure!(
            record.record_id == native_locator_id_v1(pins),
            "discovery seed domain differs"
        );
        if let Some(book) = &mut seed.book {
            ensure!(
                seed.key.as_deref() == Some(record.relay_public_key.as_slice()),
                "discovery seed key changed"
            );
            book.replace_self_owned_records(vec![record.clone()], wall)?;
        } else {
            // The existing self-owned policy may use a historical coordinate
            // ONLY for a new pinned handshake, never as a renewed data lease.
            ensure!(record.issued_at_ms <= wall, "future discovery seed");
            seed.book = Some(ServiceLeaseBookV1::new_self_owned(
                SelfOwnedTrustV1 {
                    version: 2,
                    node_pins: BTreeSet::from([record.relay_public_key.clone()]),
                },
                vec![record.clone()],
                record.issued_at_ms,
                identity.clone(),
            )?);
            seed.key = Some(record.relay_public_key.clone());
            seed.bootstrap = seed
                .book
                .as_mut()
                .unwrap()
                .bootstrap_candidates(record.issued_at_ms)?
                .into_iter()
                .next()
                .map(|candidate| candidate.endpoint.address);
        }
        if seed.quarantined.is_some_and(|old| record.sequence > old) {
            seed.quarantined = None;
        }
        Ok(())
    }
    pub(super) fn update_bootstraps(&mut self, records: &[PeerSignedRelayRecordV1], wall: u64) {
        for seed in &mut self.seeds {
            for record in records {
                if seed.key.as_deref() == Some(record.relay_public_key.as_slice()) {
                    let _ = Self::update_seed(seed, record, self.pins, &self.identity, wall);
                }
            }
        }
    }
    pub(super) fn persist_bootstraps(&mut self) -> Result<()> {
        let mut checkpoint = self
            .cached
            .iter()
            .map(|r| (r.relay_public_key.clone(), r.clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut active = BTreeSet::new();
        for seed in &self.seeds {
            if let Some(book) = &seed.book {
                for record in book.self_owned_records()? {
                    active.insert(record.relay_public_key.clone());
                    if let Some(old) = checkpoint.get(&record.relay_public_key) {
                        ensure!(
                            record.sequence != old.sequence || record == *old,
                            "conflicting signed bootstrap checkpoint"
                        );
                        if record.sequence < old.sequence {
                            continue;
                        }
                    }
                    checkpoint.insert(record.relay_public_key.clone(), record);
                }
            }
        }
        if checkpoint.len() > 2 {
            checkpoint.retain(|key, _| active.contains(key));
        }
        let records = checkpoint.into_values().collect::<Vec<_>>();
        if !records.is_empty() && records != self.cached {
            publish(&self.cache_path, &records)
                .context("persist signed NOVONET bootstrap checkpoint")?;
            self.cached = records;
        }
        Ok(())
    }
    pub(super) fn enable_recovery(
        &mut self,
        directory: RecoveryDirectory,
        probe: Option<ObserverProbePin>,
        reader: query_carrier::Ingress,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
        interval: Duration,
    ) {
        self.recovery = Some(recovery::RecoveryPoll::new(
            directory, probe, reader, finality, interval,
        ));
    }

    pub(super) fn maintain(
        &mut self,
        now: Instant,
        wall: u64,
    ) -> Result<Vec<PeerSignedRelayRecordV1>> {
        // Resolve the configured pin before either carrier starts a lookup.
        // A cold Iroh endpoint may have no local publication yet. It must not
        // delay the TLS lane or make the first exchange use unpinned mode.
        for seed in &mut self.seeds {
            if now < seed.next || seed.job.is_some() {
                continue;
            }
            let dial_due = self.scope.is_some() && self.local.is_some();
            if !dial_due {
                seed.next = now + Duration::from_secs(10);
                if seed.key.is_some() {
                    continue;
                }
            }
            if let Ok(record) = read_document::<PeerSignedRelayRecordV1>(&seed.path) {
                if seed.book.is_some() {
                    // A stale configured record cannot roll back a signed update.
                    let _ = Self::update_seed(seed, &record, self.pins, &self.identity, wall);
                } else {
                    let restore = if self.scope.is_none()
                        && record.endpoints.iter().any(|e| {
                            e.transport == novovm_network::product_directory::RelayTransportV1::Udp
                        })
                        && matches!(
                            novovm_network::discovery_control::native_chain_query_address(&record),
                            Ok(Some(_))
                        ) {
                        Self::restore_native_pin
                    } else {
                        Self::restore_seed
                    };
                    if let Err(error) =
                        restore(seed, &record, &self.cached, self.pins, &self.identity, wall)
                    {
                        self.failures.record("discovery_checkpoint", None, &error);
                    }
                }
            }
        }
        self.tls_updates.retain(|_, tx| tx.receiver_count() > 0);
        for (key, tx) in &self.tls_updates {
            let old = tx.borrow();
            let pinned = self
                .seeds
                .iter()
                .any(|seed| seed.key.as_deref() == Some(key.as_slice()));
            if !Arc::ptr_eq(&old.store, &self.store)
                || pinned != old.seed.is_some()
                || old.recovery.is_some() != self.recovery.is_some()
                || old.share_udp != self.uca.as_ref().is_some_and(|u| u.share_udp)
                || old.publication.as_ref().map(|(_, p)| p.sequence)
                    != self
                        .uca
                        .as_ref()
                        .and_then(|u| u.authorized.as_ref())
                        .map(|p| p.sequence)
            {
                drop(old);
                tx.send_replace(self.tls_phase(key));
            }
        }
        let local_owner = self.active_uca();
        if let Some(recovery) = &mut self.recovery {
            recovery.maintain(
                &mut self.seeds,
                local_owner,
                self.scope,
                &self.identity,
                self.pins,
                &self.failures,
                now,
                wall,
            );
        }
        let Some((scope, local)) = self.scope.zip(self.local.clone()) else {
            return Ok(Vec::new());
        };
        if now >= self.publish_at {
            self.revision = self
                .revision
                .checked_add(1)
                .context("discovery revision exhausted")?;
            let result = {
                let mut store = self
                    .store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("discovery store poisoned"))?;
                // The tick may predate a rotation or an intervening RPC. Use
                // admission time under this SAME store's lock, not tick time.
                let ordinary = store.put_node_locator_v1(
                    node_owner_id_v1(self.identity.public_key())?,
                    self.revision,
                    Duration::from_secs(30),
                    local.ordinary.clone(),
                    Instant::now(),
                );
                if let Some(read) = &local.read_service {
                    let ttl = read.expires_at_ms.saturating_sub(wall).min(30_000);
                    if ttl > 0 {
                        let result = store.put_public_read_locator_v1(
                            self.identity.public_key(),
                            read.sequence,
                            Duration::from_millis(ttl),
                            read.bytes.clone(),
                            Instant::now(),
                        );
                        if let Err(error) = result {
                            self.failures.record(
                                "discovery_local_read_publication",
                                None,
                                &error.into(),
                            );
                        }
                    }
                }
                ordinary
            };
            if let Err(error) = result {
                self.failures
                    .record("discovery_local_publish", None, &error.into());
            }
            self.publish_at = now + Duration::from_secs(10);
        }
        for seed in &mut self.seeds {
            if let Some((address, publication)) = self
                .uca
                .as_ref()
                .and_then(|uca| uca.authorized.as_ref().map(|record| (uca.address, record)))
            {
                if seed.uca_job.is_none() && seed.uca_sequence != Some(publication.sequence) {
                    if let Some(candidate) = seed.dial_candidate(wall)? {
                        seed.uca_sequence = Some(publication.sequence);
                        seed.uca_job = Some(Box::pin(query(
                            scope,
                            self.identity.clone(),
                            candidate,
                            self.pins,
                            Exchange::UcaPublisher {
                                address,
                                publication: publication.clone(),
                                share_udp: local.provider == Some(address),
                            },
                            Vec::new(),
                            self.failures.clone(),
                        )));
                    }
                }
            }
            if seed.job.is_some() || now < seed.next {
                continue;
            }
            seed.next = now + Duration::from_secs(10);
            let Some(candidate) = seed.dial_candidate(wall)? else {
                continue;
            };
            let identity = self.identity.clone();
            let pins = self.pins;
            let own = Exchange::Publisher(local.clone());

            let lookups = seed.next_lookups(&self.keys);
            seed.job = Some(Box::pin(query(
                scope,
                identity,
                candidate,
                pins,
                own,
                lookups,
                self.failures.clone(),
            )));
        }
        let mut records = Vec::new();
        let mut store = self
            .store
            .lock()
            .map_err(|_| anyhow::anyhow!("discovery store poisoned"))?;
        let observed = Instant::now();
        for key in &self.keys {
            if let Some(record) = store.node_locator_v1(node_owner_id_v1(key)?, observed)? {
                if let Ok(record) =
                    decode_node_locator_v1(&record.ciphertext, key, self.pins, wall, &self.identity)
                {
                    records.push(record);
                }
            }
        }
        Ok(records)
    }
    pub(super) fn poll(&mut self, cx: &mut std::task::Context<'_>) -> Vec<PeerSignedRelayRecordV1> {
        let mut records = Vec::new();
        if let Some(recovery) = &mut self.recovery {
            recovery.poll(cx);
        }
        if let Some(uca) = &mut self.uca {
            if let Some(pending) = &mut uca.pending {
                if let Poll::Ready(result) = pending.as_mut().poll(cx) {
                    uca.pending = None;
                    match result {
                        Ok(publication) => {
                            if uca.share_udp {
                                let result = self
                                    .store
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("directory store poisoned"))
                                    .and_then(|mut store| {
                                        store.share_own_udp_locator(
                                            &self.identity,
                                            self.pins,
                                            uca.address,
                                            &publication.bytes,
                                        )
                                    });
                                if let Err(error) = result {
                                    self.failures.record("local_udp_directory", None, &error);
                                }
                            }
                            uca.authorized = Some(publication);
                        }
                        Err(error) => {
                            self.failures
                                .record("discovery_local_uca_authority", None, &error)
                        }
                    }
                }
            }
        }
        for seed in &mut self.seeds {
            if let Some(job) = &mut seed.uca_job {
                if let Poll::Ready(result) = job.as_mut().poll(cx) {
                    seed.uca_job = None;
                    if let Err(error) = result {
                        self.failures
                            .record("discovery_uca_publication", None, &error);
                    }
                }
            }
            let Some(job) = &mut seed.job else { continue };
            if let Poll::Ready(result) = job.as_mut().poll(cx) {
                seed.finish(&result);
                match result {
                    Ok(found) => records.extend(found.records),
                    Err(error) => {
                        self.failures.record("discovery_lookup", None, &error);
                    }
                }
                seed.job = None;
            }
        }
        records
    }
}
async fn query(
    scope: &IrohScopeV1,
    identity: TransportIdentity,
    candidate: DialCandidate,
    pins: Pins,
    exchange: Exchange,
    lookups: Vec<Vec<u8>>,
    failures: Arc<NetworkFailures>,
) -> Result<LookupResult> {
    use novovm_network::iroh_transport::{IrohConnectProgressV1, IrohConnectUnavailableV1};
    // Both installed routes, the handshake and all reads spend the same
    // absolute source budget. A late fallback cannot restart the clock.
    let deadline = match &exchange {
        Exchange::Reader {
            source_deadline, ..
        } => tokio::time::Instant::from_std(*source_deadline),
        _ => tokio::time::Instant::now() + Duration::from_secs(8),
    };
    let mut observation = failures.carrier.start(
        candidate.source,
        candidate.sequence,
        &candidate.route,
        deadline.saturating_duration_since(tokio::time::Instant::now()),
    );
    let quic_ready = AtomicBool::new(false);
    let attempt = observation.attempt;
    let started = observation.started;
    let mut phase_started_ms = 0;
    let mut connected_ms = None;
    let result = async {
        let dial = async {
            scope
                .connect_observed(&candidate.route, |progress| {
                    if matches!(
                        progress,
                        IrohConnectProgressV1::QuicReady
                            | IrohConnectProgressV1::StreamReady
                            | IrohConnectProgressV1::Retained
                    ) {
                        quic_ready.store(true, Ordering::Relaxed);
                    }
                    failures.carrier.event(|| {
                        serde_json::json!({"direction":"outbound", "attempt":attempt,
                    "phase":format!("{progress:?}"), "elapsed_ms":started.elapsed().as_millis()})
                    });
                })
                .await
                .map_err(|error| {
                    if error.is::<IrohConnectUnavailableV1>() {
                        error.context(BootstrapDialUnavailable)
                    } else {
                        error
                    }
                })
                .context("discovery carrier connect")
        };
        let stream = match tokio::time::timeout_at(deadline, dial).await? {
            Ok(stream) => stream,
            Err(error) => return Ok(Err(error)),
        };
        failures.carrier.event(|| {
            let selected = stream.selected_route_observation();
            serde_json::json!({"direction":"outbound", "attempt":attempt,
            "phase":"selected_path", "kind":selected.as_ref().map(|s|s.0),
            "selected_remote":selected.as_ref().map(|s|&s.1),
            "elapsed_ms":started.elapsed().as_millis()})
        });
        connected_ms = Some(started.elapsed().as_millis());
        let dial = &mut observation;
        let phase_start = &mut phase_started_ms;
        tokio::time::timeout_at(
            deadline,
            exchange_on_carrier(
                stream.into(),
                identity,
                candidate.key,
                pins,
                exchange,
                lookups,
                deadline,
                move |phase| {
                    *phase_start = started.elapsed().as_millis();
                    dial.stage(phase);
                },
            ),
        )
        .await
    }
    .await;
    let result = match result {
        Ok(result) => {
            observation.finish(
                if result.is_ok() {
                    "completed"
                } else {
                    "failed"
                },
                result.as_ref().err(),
            );
            result
        }
        Err(error) => {
            let mut error = anyhow::Error::new(error).context(format!(
                "discovery deadline at {} (connected_ms={connected_ms:?}, phase_started_ms={phase_started_ms})",
                observation.phase.get()
            ));
            // A stream/RPC timeout is NOT evidence that dial coordinates failed.
            if observation.phase.get() == "carrier connect" && !quic_ready.load(Ordering::Relaxed) {
                error = error.context(BootstrapDialUnavailable);
            }
            observation.finish("deadline", Some(&error));
            Err(error)
        }
    };
    result
}

/// Snapshot of the existing owner's store and finality-bound recovery cache.
/// No transport handle escapes the authenticated handoff.
#[derive(Clone)]
pub(super) struct TlsPhase {
    store: Arc<Mutex<RendezvousStoreV1>>,
    recovery: Option<RecoveryDirectory>,
    seed: Option<Vec<u8>>,
    share_udp: bool,
    publication: Option<(ProofPositionV2, PublicReadPublication)>,
}

impl TlsPhase {
    // Both directions share the admitted carrier but never a cipher counter.
    // Only a signed seed receives third-party queries or publication uploads.
    pub(super) async fn run(
        mut stream: CarrierStreamV1<'static>,
        mut updates: tokio::sync::watch::Receiver<Self>,
        identity: &TransportIdentity,
        peer: &[u8],
        pins: Pins,
        initiator: bool,
        reader: query_carrier::Ingress,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    ) -> Result<()> {
        let mut replay = HandshakeReplayCacheV1::new(8);
        let role = if initiator { "query" } else { "serve" };
        let trace = std::env::var_os("NOVOVM_TLS_DIRECTORY_TRACE").is_some();
        loop {
            if initiator {
                updates.wait_for(|p| p.recovery.is_some()).await?;
            }
            let channel = authenticate_structured_bound_session_observed(
                &mut stream,
                identity,
                peer.to_vec(),
                initiator,
                &mut replay,
                &mut |_, _| Ok(()),
            )
            .await?;
            let phase = updates.borrow_and_update().clone();
            let started = Instant::now();
            let last = Mutex::new("authenticated");
            let mark = |stage: &'static str| {
                if let Ok(mut current) = last.lock() {
                    *current = stage;
                }
                if trace {
                    eprintln!(
                        "tls_directory role={role} elapsed_ms={} stage={stage}",
                        started.elapsed().as_millis()
                    );
                }
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
            let exchange = phase.exchange(
                &mut stream,
                channel,
                identity,
                pins,
                initiator,
                reader.clone(),
                finality.clone(),
                deadline,
                mark,
            );
            tokio::pin!(exchange);
            let result = tokio::time::timeout_at(deadline, &mut exchange).await;
            if tokio::time::Instant::now() >= deadline || result.is_err() {
                let stage = last.lock().map(|v| *v).unwrap_or("unknown");
                eprintln!("TLS directory {role} expired during {stage}");
                // Never restart on a partial ciphertext or reuse a stale response.
                // Finish the outstanding frame and authenticated CLOSE only. No
                // proof job from this round may enter recovery, even on timer races.
                // The publication cadence cannot bound an in-flight stream write.
                // Keep polling the SAME future under the existing carrier lease,
                // frame limits and live authorization until both sides are aligned.
                // No new RPC may start after deadline, including referral follow-ups.
                match result {
                    Ok(done) => drop(done?),
                    Err(_) => drop(exchange.await?),
                }
                mark("expired round retired");
                // The expired round itself already exceeded the refresh cadence.
                // Reauthenticate immediately instead of sleeping a second time.
                continue;
            } else {
                let (_, check) = result??;
                mark("closed");
                if let Some(check) = check {
                    check.await?;
                }
            }
            if initiator {
                tokio::time::sleep(LOCATOR_PUBLICATION_INTERVAL / 2).await;
            }
        }
    }

    pub(super) async fn exchange(
        self,
        stream: &mut CarrierStreamV1<'_>,
        mut channel: BoundSecureChannelV1,
        identity: &TransportIdentity,
        pins: Pins,
        initiator: bool,
        reader: query_carrier::Ingress,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
        deadline: tokio::time::Instant,
        mark: impl Fn(&'static str),
    ) -> Result<(BoundSecureChannelV1, Option<Job<'static>>)> {
        if !initiator {
            let authority = resident_locator_authority(reader, pins)
                .context("TLS directory requires final UCA authority")?;
            let instance = self
                .store
                .lock()
                .map_err(|_| anyhow::anyhow!("discovery store poisoned"))?
                .instance();
            mark("select");
            select(stream, &mut channel, pins, Some(instance)).await?;
            mark("serve RPC");
            let (_, channel) = novovm_network::discovery_control::serve_locator_phase_until_v1(
                stream,
                channel,
                self.store,
                pins,
                identity,
                Some(authority.as_ref()),
                Some(deadline),
            )
            .await?;
            return Ok((channel, None));
        }
        let remote = channel.remote_identity_public_key();
        let trusted_seed = self.seed.is_some();
        let recovery = self
            .recovery
            .context("TLS directory recovery owner missing")?;
        if trusted_seed {
            ensure!(
                self.seed.as_deref() == Some(remote),
                "TLS directory differs from signed seed"
            );
        }
        let publication = self.publication.filter(|_| trusted_seed);
        let turn = recovery.tls_exchange(remote, trusted_seed, publication.is_some())?;
        let publish = turn.is_none();
        let targets = turn.unwrap_or_else(|| Exchange::RecoveryReader(Vec::new()));
        let (mut rpc, records) = begin_locator_exchange(
            stream,
            channel,
            identity,
            pins,
            &targets,
            Vec::new(),
            Some(deadline),
            &mark,
        )
        .await?;
        let active = || tokio::time::Instant::now() < deadline;
        let hints = if active()
            && matches!(targets, Exchange::ObservationReader)
            && rpc.can_read_uca_locator_v2()
        {
            mark("observation sample");
            read_observation(&mut rpc, identity, pins, Some(deadline)).await?
        } else {
            LookupResult::default()
        };
        if let Some((address, publication)) = publication.filter(|_| active() && publish) {
            let ttl = publication
                .expires_at_ms
                .saturating_sub(wall_ms()?)
                .min(30_000);
            if ttl > 0 && rpc.can_read_uca_locator_v2() {
                mark("publish");
                rpc.put_uca_locator_v2(
                    address,
                    publication.sequence,
                    ttl as u32,
                    publication.bytes,
                )
                .await?;
                if active() && self.share_udp {
                    mark("share UDP");
                    rpc.share_udp_lease_v1(address, publication.sequence)
                        .await?;
                }
            }
        }
        mark("close");
        let channel = rpc.close_locator_phase_v1().await?;
        if !records.records.is_empty() {
            mark("signed record");
        }
        if hints.provider.is_some() {
            mark("observer hint");
        }
        let own = identity.public_key().to_vec();
        // Only proof rechecks run beside the pump. Never run two encrypted
        // readers on a single stream or delay delivery on a finality lookup.
        let check = Box::pin(async move {
            recovery
                .check_tls(reader, finality, own, pins, [records, hints])
                .await;
            Ok(())
        });
        Ok((channel, Some(check)))
    }
}

async fn read_observation(
    client: &mut DiscoveryClient<'_, '_>,
    identity: &TransportIdentity,
    pins: Pins,
    deadline: Option<tokio::time::Instant>,
) -> Result<LookupResult> {
    let mut found = LookupResult::default();
    let hint = client.sample_observation_provider_v1().await?;
    if let Some((address, key)) =
        hint.filter(|_| deadline.is_none_or(|d| tokio::time::Instant::now() < d))
    {
        // A referral is only a hint. Verify the signed UCA record
        // and recheck the device at the current finalized head.
        let requested = wall_ms()?;
        if let Some(wire) = client.get_uca_locator_v2(address, &key).await? {
            let record = decode_uca_node_locator_v2(
                &wire.ciphertext,
                &key,
                pins,
                address,
                wall_ms()?,
                identity,
            )?;
            ensure!(wire.revision == record.sequence, "peer sequence differs");
            found.provider = Some((
                address,
                record
                    .expires_at_ms
                    .min(requested.saturating_add(wire.remaining_ttl_ms)),
            ));
            found.records.push(record);
        }
    }
    Ok(found)
}

/// Run the same signed lookup on a freshly authenticated carrier or one
/// handed over by its exclusive owner. The caller owns CLOSE and stream FIN.
async fn begin_locator_exchange<'a, 'scope>(
    stream: &'a mut CarrierStreamV1<'scope>,
    mut channel: BoundSecureChannelV1,
    identity: &TransportIdentity,
    pins: Pins,
    exchange: &Exchange,
    lookups: Vec<Vec<u8>>,
    deadline: Option<tokio::time::Instant>,
    mut stage: impl FnMut(&'static str),
) -> Result<(DiscoveryClient<'a, 'scope>, LookupResult)> {
    stage("domain selection");
    let instance = select(stream, &mut channel, pins, None)
        .await
        .context("discovery domain selection")?;
    let mut found = LookupResult::default();
    if matches!(exchange, Exchange::Reader { .. }) {
        // Sample the selected path on this authenticated connection. The
        // observation never grants trust or substitutes for packet evidence.
        found.path_at_authentication = stream
            .iroh_path_observer()
            .and_then(|observer| observer.selected())
            .zip(wall_ms().ok())
            .map(|(path, observed_unix_ms)| AuthenticatedDiscoveryPath {
                path,
                observed_unix_ms,
            });
    }
    let mut client =
        DiscoveryClient::from_authenticated_node_locators_v1(stream, channel, instance)?;
    if let Exchange::Publisher(own) = exchange {
        let publication_revision = wall_ms()?;
        stage("remote publication");
        client
            .put_node_locator_v1(publication_revision, 30_000, own.ordinary.clone())
            .await
            .context("discovery remote publication")?;
    }
    if !lookups.is_empty() {
        stage("remote lookup");
        client
            .read_node_locators_v1(&lookups, |key, record| {
                let decoded =
                    decode_node_locator_v1(&record.ciphertext, key, pins, wall_ms()?, identity)?;
                if matches!(exchange, Exchange::Reader { .. }) {
                    join::chain_sync::recovery::offer(&decoded);
                }
                found.records.push(decoded);
                Ok(())
            })
            .await
            .context("discovery remote lookup")?;
    }
    if let Exchange::RecoveryReader(targets) = exchange {
        if !targets.is_empty() {
            stage("UCA recovery lookup");
        }
        for &(address, ref key) in targets {
            if deadline.is_some_and(|d| tokio::time::Instant::now() >= d)
                || !client.can_read_uca_locator_v2()
            {
                break;
            }
            if let Some(wire) = client.get_uca_locator_v2(address, key).await? {
                let record = decode_uca_node_locator_v2(
                    &wire.ciphertext,
                    key,
                    pins,
                    address,
                    wall_ms()?,
                    identity,
                )?;
                ensure!(
                    wire.revision == record.sequence,
                    "UCA directory sequence differs"
                );
                found.records.push(record);
            }
        }
    }
    Ok((client, found))
}

/// Consume one exclusive directory stream. The caller owns the single deadline
/// for connect + RPC. This standalone RPC closes its stream,
/// so this must never borrow a carrier already handed to the object pump.
/// The directory signing key is pinned independently of the carrier endpoint.
#[allow(clippy::too_many_arguments)]
async fn exchange_on_carrier(
    mut stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    directory_key: Vec<u8>,
    pins: Pins,
    exchange: Exchange,
    lookups: Vec<Vec<u8>>,
    deadline: tokio::time::Instant,
    mut stage: impl FnMut(&'static str) + Send,
) -> Result<LookupResult> {
    stage("entry write");
    stream
        .write_frame(DISCOVERY_ENTRY)
        .await
        .context("discovery entry write")?;
    stage("bound authentication");
    let channel = authenticate_structured_bound_session_observed(
        &mut stream,
        &identity,
        directory_key.clone(),
        true,
        &mut HandshakeReplayCacheV1::new(8),
        &mut |step, _| {
            stage(step.as_str());
            Ok(())
        },
    )
    .await
    .context("discovery bound authentication")?;
    let (mut client, mut found) = begin_locator_exchange(
        &mut stream,
        channel,
        &identity,
        pins,
        &exchange,
        lookups,
        None,
        &mut stage,
    )
    .await?;
    let published = matches!(
        &exchange,
        Exchange::Publisher(_) | Exchange::UcaPublisher { .. } | Exchange::PublicReader(_)
    );
    match exchange {
        Exchange::Publisher(LocalLocators {
            read_service: Some(read),
            ..
        }) => {
            stage("public read publication");
            let ttl = read.expires_at_ms.saturating_sub(wall_ms()?).min(30_000);
            if ttl > 0 {
                // Only a canonical rejection of the capability probe identifies a legacy peer.
                match client.sample_public_read_key_v1().await {
                    Err(error) if error.is::<PublicReadReferralUnsupported>() => return Ok(found),
                    result => {
                        result.context("public read capability probe")?;
                    }
                }
                client
                    .put_public_read_locator_v1(read.sequence, ttl as u32, read.bytes)
                    .await
                    .context("public read publication")?;
            }
        }
        Exchange::PublicReader(read) => {
            stage("public read publication");
            let ttl = read.expires_at_ms.saturating_sub(wall_ms()?).min(30_000);
            ensure!(ttl > 0, "public reader lease expired before publication");
            client
                .put_public_read_locator_v1(read.sequence, ttl as u32, read.bytes)
                .await
                .context("public read publication")?;
        }
        Exchange::UcaPublisher {
            address,
            publication,
            share_udp,
        } => {
            stage("UCA locator publication");
            let ttl = publication
                .expires_at_ms
                .saturating_sub(wall_ms()?)
                .min(30_000);
            ensure!(ttl > 0, "UCA directory lease expired before publication");
            client
                .put_uca_locator_v2(
                    address,
                    publication.sequence,
                    ttl.try_into()?,
                    publication.bytes,
                )
                .await?;
            // The signed PUT has its own receipt. Legacy directories may
            // decline the optional referral without invalidating that PUT.
            if share_udp
                && !client
                    .share_udp_lease_v1(address, publication.sequence)
                    .await?
            {
                return Ok(found);
            }
        }
        Exchange::ProbeReader => {
            stage("signed observer seed lookup");
            let start = wall_ms()?;
            if let Some(wire) = client.get_node_locator_v1(&directory_key).await? {
                let record = decode_node_locator_v1(
                    &wire.ciphertext,
                    &directory_key,
                    pins,
                    wall_ms()?,
                    &identity,
                )?;
                ensure!(
                    wire.revision == record.sequence,
                    "observer seed revision differs"
                );
                // Never mix this carrier-only proof with referrals or validator records.
                found.probe = Some((record, start.saturating_add(wire.remaining_ttl_ms)));
            }
        }
        Exchange::ObservationReader => {
            stage("UDP observation provider referral");
            match read_observation(&mut client, &identity, pins, None).await {
                Err(e) if e.is::<PublicReadReferralUnsupported>() => return Ok(found),
                result => {
                    let hint = result?;
                    found.provider = hint.provider;
                    found.records.extend(hint.records);
                }
            }
        }
        Exchange::UcaReader { address, mut after } => {
            stage("UCA lookup");
            while client.can_read_uca_locator_v2() {
                let Some(key) = client.next_uca_locator_key_v2(address, after).await? else {
                    break;
                };
                after = node_owner_id_v1(&key)?;
                if let Some(wire) = client.get_uca_locator_v2(address, &key).await? {
                    let record = decode_uca_node_locator_v2(
                        &wire.ciphertext,
                        &key,
                        pins,
                        address,
                        wall_ms()?,
                        &identity,
                    )?;
                    ensure!(
                        wire.revision == record.sequence,
                        "UCA directory sequence differs"
                    );
                    found.records.push(record);
                }
                if !client.can_read_uca_locator_v2() {
                    found.uca_continuation = Some(after);
                }
            }
        }
        Exchange::Reader {
            source_deadline,
            sample: true,
        } => {
            let until = source_deadline - Duration::from_millis(100);
            stage("public read referral");
            let signal = join::chain_sync::recovery::pinned_replies(&directory_key, &found.records);
            let Some(signal) = signal else {
                return finish_reader_lookup(client, &identity, pins, until, found).await;
            };
            let records = found.records.clone();
            return join::chain_sync::recovery::optional_tail(
                Some(signal),
                finish_reader_lookup(client, &identity, pins, until, found),
                &records,
            )
            .await;
        }
        _ => {}
    }
    stage("close");
    finish_directory_close(
        client.close(),
        deadline,
        published || found.probe.is_some() || !found.records.is_empty(),
    )
    .await?;
    Ok(found)
}

// Only standalone streams reach here. Every required PUT receipt and signed
// record has already been checked. Keep explicit CLOSE errors and empty reads
// strict. A slow teardown cannot undo a completed operation.
async fn finish_directory_close(
    close: impl std::future::Future<Output = Result<()>>,
    deadline: tokio::time::Instant,
    completed: bool,
) -> Result<()> {
    if !completed {
        return close.await.context("discovery close");
    }
    let grace = Duration::from_millis(100);
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if let Ok(result) =
        tokio::time::timeout(remaining.saturating_sub(grace).min(grace), close).await
    {
        result.context("discovery close")?;
    }
    Ok(())
}

#[derive(Debug, Default)]
struct LookupResult {
    probe: Option<(PeerSignedRelayRecordV1, u64)>,
    provider: Option<(ProofPositionV2, u64)>,
    uca_continuation: Option<[u8; 32]>,
    records: Vec<PeerSignedRelayRecordV1>,
    referral_status: Option<&'static str>,
    path_at_authentication: Option<AuthenticatedDiscoveryPath>,
}

#[derive(Debug, serde::Serialize)]
struct AuthenticatedDiscoveryPath {
    observed_unix_ms: u64,
    path: IrohSelectedPathV1,
}

async fn finish_reader_lookup(
    mut client: DiscoveryClient<'_, '_>,
    identity: &TransportIdentity,
    pins: Pins,
    until: Instant,
    mut found: LookupResult,
) -> Result<LookupResult> {
    // Sampling and retrieving the locator take two round trips. Both share
    // the authenticated source deadline with the preceding pinned lookups.
    let referral = tokio::time::timeout_at(until.into(), async {
        let Some(key) = client.sample_public_read_key_v1().await? else {
            return Ok(None);
        };
        let Some(record) = client.get_public_read_locator_v1(&key).await? else {
            return Ok(None);
        };
        decode_public_read_locator_v1(&record.ciphertext, &key, pins, wall_ms()?, identity)
            .map(Some)
    })
    .await;
    let state = match referral {
        Ok(Ok(record)) => {
            let state = if record.is_some() {
                "verified_locator"
            } else {
                "no_live_locator"
            };
            found.records.extend(record);
            // A signed locator is complete before the closing handshake.
            // Give the peer a short opportunity to close without delaying
            // or discarding the verified result on a slow link.
            let _ = tokio::time::timeout(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100)),
                client.close(),
            )
            .await;
            state
        }
        Ok(Err(error)) if error.is::<PublicReadReferralUnsupported>() => "unsupported",
        Ok(Err(error)) if found.records.is_empty() => {
            return Err(error.context("public read referral"))
        }
        Ok(Err(_)) => "failed",
        Err(error) if found.records.is_empty() => {
            return Err(anyhow::Error::new(error).context("public read referral deadline"))
        }
        Err(_) => "timed_out",
    };
    found.referral_status = Some(state);
    Ok(found)
}

#[cfg(test)]
pub(super) async fn serve(
    stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    pins: Pins,
    store: Arc<Mutex<RendezvousStoreV1>>,
) -> Result<()> {
    serve_with_uca(stream, identity, pins, store, None).await
}

pub(super) async fn serve_with_uca(
    stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    pins: Pins,
    store: Arc<Mutex<RendezvousStoreV1>>,
    authority: Option<&UcaLocatorAuthorityV2>,
) -> Result<()> {
    serve_directory_stream(
        stream,
        identity,
        pins,
        store,
        authority,
        ServicePeerPolicyV1::AnyAuthenticated,
    )
    .await
}

/// A dedicated point-to-point carrier must pin the expected requesting
/// device. This policy only restricts admission. Locator writes still pass
/// through the same domain and current UCA authority checks.
async fn serve_directory_stream(
    mut stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    pins: Pins,
    store: Arc<Mutex<RendezvousStoreV1>>,
    authority: Option<&UcaLocatorAuthorityV2>,
    policy: ServicePeerPolicyV1<'_>,
) -> Result<()> {
    let trace = std::env::var_os("NOVOVM_TLS_DIRECTORY_TRACE").is_some();
    let started = Instant::now();
    let mut stage = "entry";
    let slot = Duration::from_secs(8);
    let auth_end = tokio::time::Instant::now() + slot;
    let mut verified_ms = None;
    let mut verified_path = "unknown";
    let tag = std::sync::OnceLock::new();
    let mut response_ms = None;
    let result = {
        let authenticate = async {
            novovm_network::bound_session::authenticate_structured_service_client_tagged(
                &mut stream,
                &identity,
                policy,
                &mut HandshakeReplayCacheV1::new(8),
                &mut |step, _| {
                    stage = step.as_str();
                    if trace
                        && step == novovm_network::bound_session::BoundSessionStage::ResponseWritten
                    {
                        response_ms = Some(started.elapsed().as_millis());
                    }
                    Ok(())
                },
                trace.then_some(&tag),
            )
            .await
        };
        match tokio::time::timeout_at(auth_end, authenticate).await {
            Err(timeout) => Err(timeout),
            Ok(Err(error)) => Ok(Err(anyhow::Error::from(error))),
            Ok(Ok((mut channel, _))) => {
                // Only a peer with a verified Finished gets an RPC window.
                // Domain selection, all requests and close share one deadline.
                let verified = tokio::time::Instant::now();
                verified_ms = Some(started.elapsed().as_millis());
                verified_path = stream.selected_path().unwrap_or("unknown");
                let end = directory_rpc_end(auth_end, verified, slot, verified_path == "relay");
                tokio::time::timeout_at(end, async {
                    let instance = store
                        .lock()
                        .map_err(|_| anyhow::anyhow!("discovery store poisoned"))?
                        .instance();
                    select(&mut stream, &mut channel, pins, Some(instance)).await?;
                    stage = "domain_selected";
                    serve_authenticated_node_locators_with_uca_v2(
                        &mut stream,
                        channel,
                        store,
                        pins,
                        &identity,
                        authority,
                    )
                    .await?;
                    stage = "served";
                    Ok(())
                })
                .await
            }
        }
    };
    if trace {
        let outcome = match &result {
            Ok(Ok(())) => "complete",
            Ok(Err(_)) => "failed",
            Err(_) => "deadline",
        };
        let session = tag
            .get()
            .map_or_else(|| "none".to_owned(), |v| format!("{v:016x}"));
        eprintln!(
            "directory inbound {outcome} last={stage} elapsed_ms={} verified_ms={verified_ms:?} path={verified_path} session={session} response_ms={response_ms:?}",
            started.elapsed().as_millis()
        );
    }
    result?
}

fn directory_rpc_end(
    auth_end: tokio::time::Instant,
    verified: tokio::time::Instant,
    slot: Duration,
    relay: bool,
) -> tokio::time::Instant {
    if relay && verified <= auth_end {
        verified + slot
    } else {
        auth_end
    }
}

pub(super) fn resident_locator_authority(
    queries: query_carrier::Ingress,
    pins: Pins,
) -> Option<Arc<UcaLocatorAuthorityV2>> {
    if !InstalledUcaAuthority::supports_directory_protocol(pins.2) {
        return None;
    }
    let authority: Arc<UcaLocatorAuthorityV2> = Arc::new(move |address, key| {
        Box::pin(authorize_locator_device(
            queries.clone(),
            pins,
            address,
            key,
        ))
    });
    Some(authority)
}

pub(super) fn followed_locator_authority(
    profile: PathBuf,
    profile_sha256: String,
    (chain, genesis, protocol): Pins,
    resources: Arc<ServiceConcurrencyV1>,
) -> Result<Arc<UcaLocatorAuthorityV2>> {
    ensure!(
        InstalledUcaAuthority::supports_directory_protocol(protocol),
        "unsupported UCA directory protocol"
    );
    let profile = profile.canonicalize()?;
    ensure!(
        join::installed_locator_pins(&profile, &profile_sha256)? == (chain, genesis, protocol),
        "bootstrap and verified profile domains differ"
    );
    let open = Arc::new(InstalledUcaAuthority::directory_opener(
        profile,
        profile_sha256,
    )?);
    Ok(Arc::new(move |address: ProofPositionV2, key: Vec<u8>| {
        let open = Arc::clone(&open);
        let resources = resources.clone();
        Box::pin(async move {
            let mut permit = resources
                .try_acquire_work(key.len())
                .context("UCA locator authority is busy; retry on a healthy directory")?;
            tokio::task::spawn_blocking(move || -> Result<()> {
                let mut authority = open()?;
                ensure!(
                    authority.permits_uca_directory_device(
                        (chain, genesis, protocol),
                        address,
                        &key
                    )?,
                    "publisher has no current UCA device grant at the certified address"
                );
                permit.completed();
                Ok(())
            })
            .await?
        })
    }))
}

pub(super) async fn authorize_locator_device(
    reader: query_carrier::Ingress,
    pins: Pins,
    address: ProofPositionV2,
    key: Vec<u8>,
) -> Result<()> {
    locator_device_grant(reader, pins, address, key)
        .await
        .map(|_| ())
}

async fn locator_device_grant(
    reader: query_carrier::Ingress,
    (chain_id, genesis, _): Pins,
    address: ProofPositionV2,
    key: Vec<u8>,
) -> Result<novovm_protocol::native_query::ApplicationGrantViewV1> {
    use novovm_protocol::{
        native_query::{
            Answer, ApplicationGrantStateV1, Query, UcaOriginSelectorV1, UcaOriginStateV1,
        },
        uca_application::ApplicationGrantSelectorV1,
    };

    ensure!(
        address.block_height != 0 && address.proof_index == ProofPositionV2::IDENTITY,
        "expected a finalized directory identity position"
    );
    let origin = address.transaction();
    let Answer::UcaOrigin(UcaOriginStateV1::Present {
        origin: actual,
        identity,
        height,
        state_root,
    }) = reader
        .locator_authority_read(Query::UcaOrigin {
            chain_id,
            genesis,
            selector: UcaOriginSelectorV1::Origin(origin),
        })
        .await?
    else {
        anyhow::bail!("UCA locator identity has no finalized origin");
    };
    ensure!(
        actual == origin && height >= origin.height,
        "UCA locator origin differs"
    );
    let selector =
        ApplicationGrantSelectorV1::novonet_self_device(chain_id, genesis, identity, &key);
    let Answer::UcaApplicationGrant(ApplicationGrantStateV1::Present(grant)) = reader
        .locator_authority_read(Query::UcaApplicationGrant {
            selector: selector.clone(),
        })
        .await?
    else {
        anyhow::bail!("UCA locator publisher has no current device grant");
    };
    ensure!(
        grant.height == height
            && grant.state_root == state_root
            && grant.permits_device_at_observed_height(&selector, grant.revision),
        "UCA locator publisher grant is inactive or finalized state advanced"
    );
    Ok(grant)
}

async fn select(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    pins: Pins,
    instance: Option<[u8; 32]>,
) -> Result<[u8; 32]> {
    use novovm_network::discovery_control::{
        select_native_locator_domain_v1, NativeLocatorSelectionMismatch,
    };
    // Only a Finished-verified channel reaches this point. Use a prefix of
    // the per-handshake random session ID, never an identity or locator.
    // Log entry too: the surrounding deadline can drop this future.
    let trace = (std::env::var_os("NOVOVM_TLS_DIRECTORY_TRACE").as_deref() == Some("1".as_ref()))
        .then(|| {
            let tag = u128::from_be_bytes(channel.session_id()) >> 64;
            let role = if instance.is_some() {
                "server"
            } else {
                "client"
            };
            eprintln!("directory role={role} session={tag:016x} stage=finished_verified");
            (Instant::now(), role, tag)
        });
    let result = select_native_locator_domain_v1(stream, channel, pins, instance)
        .await
        .map_err(|error| {
            if error.is::<NativeLocatorSelectionMismatch>() {
                error.context(ServiceSelectionMismatch)
            } else {
                error
            }
        });
    if let Some((started, role, tag)) = trace {
        let elapsed = started.elapsed().as_millis();
        let ok = result.is_ok();
        eprintln!("directory role={role} session={tag:016x} stage=domain_selection ok={ok} selection_ms={elapsed}");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::consensus::native::tests::separated_material;

    #[test]
    fn only_an_authenticated_relay_gets_one_bounded_rpc_window() {
        let start = tokio::time::Instant::now();
        let slot = Duration::from_secs(8);
        let end = start + slot;
        let verified = start + Duration::from_secs(6);
        assert_eq!(directory_rpc_end(end, verified, slot, false), end);
        assert_eq!(
            directory_rpc_end(end, verified, slot, true),
            verified + slot
        );
        assert_eq!(directory_rpc_end(end, end, slot, true), end + slot);
        assert_eq!(directory_rpc_end(end, end + slot, slot, true), end);
    }

    #[test]
    fn standalone_close_only_tolerates_timeout_after_verified_work() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?
            .block_on(async {
                let deadline = tokio::time::Instant::now();
                finish_directory_close(std::future::pending(), deadline, true).await?;
                for completed in [false, true] {
                    let bad = async { anyhow::bail!("invalid discovery close") };
                    assert!(finish_directory_close(bad, deadline, completed)
                        .await
                        .is_err());
                }
                let empty = finish_directory_close(std::future::pending(), deadline, false);
                assert!(tokio::time::timeout_at(deadline, empty).await.is_err());
                Ok(())
            })
    }

    #[test]
    fn rotated_discovery_store_uses_time_sampled_after_its_lock() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let owner = IrohEndpointOwnerV1::bind(
                    IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                        .with_bind_address("127.0.0.1:0".parse()?)?,
                    || Ok(()),
                )
                .await?;
                let result = owner
                    .with_continuous_service_v4(
                        || Ok(()),
                        |scope| {
                            Box::pin(async move {
                                let (_, keys, domain, _) = separated_material()?;
                                let pins = (domain.chain_id, domain.genesis, domain.protocol);
                                let config = Config {
                                    probe_control_file: None,
                                    relays: Vec::new(),
                                    nameserver: "127.0.0.1".parse()?,
                                    bind_address: "127.0.0.1:0".parse()?,
                                    public_record_file: std::env::temp_dir().join(format!(
                                        "novonet-clock-{:016x}.json",
                                        rand::random::<u64>()
                                    )),
                                    carrier_identity_file: None,
                                    peer_records: Vec::new(),
                                    discovery: true,
                                    discovery_seeds: Vec::new(),
                                    observer_probe: None,
                                    publish_native_query_address: false,
                                    publish_public_read_provider: false,
                                    uca_number: None,
                                    uca_bootstrap_only: false,
                                    relay_forwarding: false,
                                    native_tls_relay: None,
                                    fallback_after_ms: 1000,
                                    retry_ms: 1000,
                                    udp_recovery_ms: 5000,
                                };
                                let mut discovery = Discovery::new(
                                    scope,
                                    &config,
                                    &keys[0],
                                    &[keys[1].public_key().to_vec()],
                                    pins,
                                    Arc::new(NetworkFailures::default()),
                                )?;
                                for sequence in 1..=3 {
                                    // Reproduce the real 100-second rotation without a
                                    // sleep or changing production rotation/lifetime.
                                    let tick = Instant::now() - Duration::from_millis(1);
                                    discovery.rotate_at = tick;
                                    let previous = discovery.store.clone();
                                    ensure!(discovery.rotate_if_due(tick)?);
                                    ensure!(
                                        previous.lock().unwrap().instance()
                                            != discovery.instance()?
                                    );
                                    let wall = wall_ms()?;
                                    let record = sign_relay_record_v1(
                                        &keys[0],
                                        native_locator_id_v1(pins),
                                        vec![IrohServiceEndpointV1 {
                                            instance: discovery.instance()?,
                                            address: scope.address()?,
                                        }
                                        .endpoint()?],
                                        wall,
                                        wall + 120_000,
                                        sequence,
                                    )?;
                                    discovery.set_local(&record, None, None, tick)?;
                                    ensure!(discovery.maintain(tick, wall)?.is_empty());
                                    ensure!(discovery
                                        .store
                                        .lock()
                                        .unwrap()
                                        .node_locator_v1(
                                            node_owner_id_v1(keys[0].public_key())?,
                                            Instant::now()
                                        )?
                                        .is_some());
                                    // Old in-flight RPCs retain their original store;
                                    // rotation must not invalidate it or reset its TTL.
                                    previous.lock().unwrap().stats(Instant::now())?;
                                    // Also cover a sampled tick preceding an RPC store
                                    // observation, without weakening ClockRegression.
                                    discovery.maintain(tick, wall)?;
                                }
                                ensure!(discovery.failures.count.load(Ordering::Relaxed) == 0);
                                Ok(())
                            })
                        },
                    )
                    .await;
                owner.close().await?;
                result
            })
    }

    #[test]
    fn each_seed_covers_all_pinned_neighbors_even_when_the_other_stalls() {
        let now = Instant::now();
        let mut first = Seed::new(PathBuf::new(), now, 0);
        let mut second = Seed::new(PathBuf::new(), now, 1);
        let keys: Vec<_> = (0u8..56).map(|key| vec![key]).collect();
        assert!(first.next_lookups(&[]).is_empty());
        assert_eq!(first.next_lookups(&keys), keys[..28]);
        assert_eq!(second.next_lookups(&keys), keys[28..]);
        assert_eq!(first.next_lookups(&keys), keys[28..]);
        assert_eq!(first.next_lookups(&keys), keys[..28]);
        assert_eq!(second.next_lookups(&keys), keys[..28]);
    }

    #[test]
    fn native_bootstrap_pins_only_the_authenticated_directory() -> Result<()> {
        let (_, keys, domain, _) = separated_material()?;
        let pins = (domain.chain_id, domain.genesis, domain.protocol);
        let now = wall_ms()?;
        let record = sign_relay_record_v1(
            &keys[0],
            native_locator_id_v1(pins),
            vec![
                novovm_network::discovery_control::native_only_query_endpoint(
                    "12.1.1.8:41050".parse()?,
                )?,
            ],
            now,
            now + 120_000,
            4,
        )?;
        let empty = || Seed::new(PathBuf::new(), Instant::now(), 0);
        let mut seed = empty();
        Discovery::restore_native_pin(&mut seed, &record, &[], pins, &keys[1], now + 120_001)?;
        ensure!(seed.key.as_deref() == Some(keys[0].public_key()));
        ensure!(seed.dial_candidate(now + 120_001)?.is_none() && seed.book.is_none());
        let mut wrong = record.clone();
        wrong.signature[0] ^= 1;
        let mut invalid = empty();
        ensure!(
            Discovery::restore_native_pin(&mut invalid, &wrong, &[], pins, &keys[1], now).is_err()
        );
        ensure!(Discovery::restore_native_pin(
            &mut invalid,
            &record,
            &[wrong],
            pins,
            &keys[1],
            now
        )
        .is_err());
        ensure!(
            Discovery::restore_native_pin(&mut invalid, &record, &[], pins, &keys[1], now - 1)
                .is_err()
        );
        ensure!(Discovery::restore_native_pin(
            &mut invalid,
            &record,
            &[],
            (pins.0 + 1, pins.1, pins.2),
            &keys[1],
            now
        )
        .is_err());
        ensure!(invalid.key.is_none());
        Ok(())
    }

    #[test]
    fn bootstrap_rejects_bad_signature_domain_future_key_change_and_rollback() -> Result<()> {
        let (_, keys, domain, _) = separated_material()?;
        let pins = (domain.chain_id, domain.genesis, domain.protocol);
        let endpoint = IrohServiceEndpointV1 {
            instance: [1; 32],
            address: IrohAddressV1 {
                endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[17; 32])
                    .verifying_key()
                    .to_bytes(),
                direct: vec!["127.0.0.1:12345".parse()?],
                relays: Vec::new(),
            },
        }
        .endpoint()?;
        let now = wall_ms()?;
        let record = sign_relay_record_v1(
            &keys[0],
            native_locator_id_v1(pins),
            vec![endpoint],
            now,
            now + 120_000,
            2,
        )?;
        let empty = || Seed::new(PathBuf::new(), Instant::now(), 0);
        let mut seed = empty();
        Discovery::update_seed(&mut seed, &record, pins, &keys[1], now)?;
        // The original signed record and sequence owner, not another parser or
        // a checkpoint's alleged identity, remains authoritative.
        let mut tampered = record.clone();
        tampered.endpoints[0].uri.push('x');
        ensure!(Discovery::update_seed(&mut empty(), &tampered, pins, &keys[1], now).is_err());
        ensure!(Discovery::update_seed(
            &mut empty(),
            &record,
            (pins.0 + 1, pins.1, pins.2),
            &keys[1],
            now
        )
        .is_err());
        ensure!(Discovery::update_seed(&mut empty(), &record, pins, &keys[1], now - 1).is_err());
        let other = sign_relay_record_v1(
            &keys[2],
            &record.record_id,
            record.endpoints.clone(),
            now,
            now + 120_000,
            3,
        )?;
        ensure!(Discovery::update_seed(&mut seed, &other, pins, &keys[1], now).is_err());
        let older = sign_relay_record_v1(
            &keys[0],
            &record.record_id,
            record.endpoints.clone(),
            now,
            now + 120_000,
            1,
        )?;
        let mut cold = empty();
        Discovery::restore_seed(
            &mut cold,
            &older,
            &[other.clone(), record.clone()],
            pins,
            &keys[1],
            now,
        )?;
        ensure!(cold.dial_candidate(now)?.unwrap().sequence == record.sequence);
        let mut invalid = empty();
        ensure!(
            Discovery::restore_seed(&mut invalid, &older, &[tampered], pins, &keys[1], now)
                .is_err()
        );
        ensure!(invalid.key.is_none() && invalid.dial_candidate(now)?.is_none());
        ensure!(Discovery::update_seed(&mut seed, &older, pins, &keys[1], now).is_err());
        ensure!(seed.book.as_ref().unwrap().self_owned_records()?[0] == record);
        // Expired coordinates may locate a pinned fresh handshake, never become
        // an active data lease. This is the original bootstrap owner contract.
        let mut stale = empty();
        Discovery::update_seed(&mut stale, &record, pins, &keys[1], now + 120_001)?;
        ensure!(!stale
            .book
            .as_mut()
            .unwrap()
            .bootstrap_candidates(now + 120_001)?
            .is_empty());
        Ok(())
    }
}
