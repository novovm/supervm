use super::*;
use novovm_network::{
    discovery_control::{native_chain_query_address, native_observation_address},
    novorudp::endpoint::{NativeRecoveryAuthorityV1, NativeRecoveryLocatorV1},
};
use std::collections::BTreeMap;
mod seed_probe;
use seed_probe::SeedProbe;

type Targets = Vec<(ProofPositionV2, Vec<u8>)>;
type RecoveryJob<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

#[derive(Clone)]
pub(in crate::native_pipeline::service::network) struct RecoveryDirectory {
    targets: Arc<Targets>,
    // Bound to pre-authorized TLS peers. Persist turns across carrier replacement,
    // not across process restarts. No candidate is added to the business set.
    tls_turns: Arc<Mutex<BTreeMap<Vec<u8>, TlsTurn>>>,
    observers: Option<Arc<ObserverPolicy>>,
    observations_changed: Arc<AtomicBool>,
    leases: Arc<Mutex<BTreeMap<Vec<u8>, CheckedLocator>>>,
}

#[derive(Default)]
struct TlsTurn {
    lookup_next: bool,
    publish_next: bool,
    target: usize,
}

struct ObserverPolicy {
    local: ProofPositionV2,
    publication: NativePublication,
}

// A device can keep its key across a network change. The installed probe
// round belongs to the endpoints it started on, not to every future address
// for those keys. A same-address lease refresh need not cancel an active probe.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ObserverPair {
    keys: [Vec<u8>; 2],
    addresses: [SocketAddr; 2],
}

// A certified observer may already be calling the original socket. A
// lease permits answering on that session, never dialing it as a validator.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LeasedReverse {
    key: Vec<u8>,
    owner: ProofPositionV2,
    head: relay::CertifiedHead,
    revision: u64,
    address: SocketAddr,
}

impl ObserverPair {
    fn contains_route(&self, key: &[u8], address: Option<SocketAddr>) -> bool {
        self.keys
            .iter()
            .zip(self.addresses)
            .any(|(k, addr)| k.as_slice() == key && Some(addr) == address)
    }
}

struct CheckedLocator {
    observer_only: bool,
    provider: Option<(ProofPositionV2, u64)>,
    retry_after: Option<Instant>,
    head: relay::CertifiedHead,
    record: PeerSignedRelayRecordV1,
    revision: u64,
    address: Option<SocketAddr>,
}

impl RecoveryDirectory {
    pub(in crate::native_pipeline::service::network) fn new(targets: Targets) -> Self {
        Self {
            observers: None,
            observations_changed: Default::default(),
            targets: Arc::new(targets),
            tls_turns: Default::default(),
            leases: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub(in crate::native_pipeline::service::network) fn keys(&self) -> BTreeSet<Vec<u8>> {
        self.targets.iter().map(|(_, key)| key.clone()).collect()
    }

    pub(in crate::native_pipeline::service::network) fn discover_observers(
        &mut self,
        local: ProofPositionV2,
        publication: NativePublication,
    ) {
        self.observers = Some(Arc::new(ObserverPolicy { local, publication }));
    }

    // A sequence of lookups followed by SAMPLE and PUT regularly exhausted
    // the shared RPC deadline before CLOSE. Give each operation its own turn
    // on the same authenticated lane, advancing even when the carrier drops.
    pub(super) fn tls_exchange(
        &self,
        remote: &[u8],
        trusted_seed: bool,
        publication: bool,
    ) -> Result<Option<Exchange>> {
        let mut targets = self
            .targets
            .iter()
            .filter(|(_, key)| trusted_seed || key.as_slice() == remote);
        let first = targets.next();
        if !trusted_seed {
            ensure!(
                first.is_some() && targets.next().is_none(),
                "ambiguous TLS peer lookup"
            );
        }
        let mut turns = self
            .tls_turns
            .lock()
            .map_err(|_| anyhow::anyhow!("TLS directory cursor poisoned"))?;
        if !turns.contains_key(remote) {
            turns.insert(remote.to_vec(), TlsTurn::default());
        }
        let turn = turns.get_mut(remote).expect("installed directory cursor");
        if publication && trusted_seed && turn.publish_next {
            turn.publish_next = false;
            return Ok(None);
        }
        turn.publish_next = publication && trusted_seed;
        if self.observers.is_some() && (!turn.lookup_next || first.is_none()) {
            turn.lookup_next = true;
            return Ok(Some(Exchange::ObservationReader));
        }
        turn.lookup_next = false;
        let target = if trusted_seed && !self.targets.is_empty() {
            let entry = &self.targets[turn.target];
            turn.target = (turn.target + 1) % self.targets.len();
            Some(entry)
        } else {
            first
        };
        Ok(Some(Exchange::RecoveryReader(
            target.cloned().into_iter().collect(),
        )))
    }

    pub(super) async fn check_tls(
        self,
        reader: query_carrier::Ingress,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
        own: Vec<u8>,
        pins: Pins,
        records: [LookupResult; 2],
    ) {
        let timeout = Duration::from_secs(8);
        for found in records {
            check_records(&self, &reader, &finality, &own, pins, timeout, found).await;
        }
    }

    fn candidate(
        &self,
        key: &[u8],
        lease: &CheckedLocator,
        wall: u64,
        now: Instant,
    ) -> Option<(ProofPositionV2, SocketAddr)> {
        let policy = self.observers.as_ref()?;
        let (uca, expiry) = lease.provider.or_else(|| {
            self.targets
                .iter()
                .find(|(_, k)| k == key)
                .map(|(uca, _)| (*uca, lease.record.expires_at_ms))
        })?;
        let addr = lease.address?;
        (uca != policy.local
            && wall < lease.record.expires_at_ms
            && wall < expiry
            && lease.revision > 0
            && lease.record.sequence > 0
            && lease.retry_after.is_none_or(|t| now >= t)
            && addr.is_ipv4() == policy.publication.bound.is_ipv4()
            && novovm_network::endpoint_observation::is_public_observed_endpoint_v2(addr))
        .then_some((uca, addr))
    }

    // SAMPLE returns one peer per RPC. A new finalized block between replies
    // must not require collecting both signed records again. Only re-read the
    // independent partner's local grant when no current pair is available.
    fn partner_to_recheck(
        &self,
        fresh: &[u8],
        head: relay::CertifiedHead,
        wall: u64,
        now: Instant,
    ) -> Option<(Vec<u8>, ProofPositionV2, u64, u64)> {
        let leases = self.leases.lock().ok()?;
        let current = leases.get(fresh).filter(|l| l.head == head)?;
        let (owner, addr) = self.candidate(fresh, current, wall, now)?;
        let mut partner: Option<(&Vec<u8>, &CheckedLocator, ProofPositionV2)> = None;
        for (key, lease) in leases.iter() {
            let Some((uca, other)) = self.candidate(key, lease, wall, now) else {
                continue;
            };
            if owner == uca || addr.ip() == other.ip() {
                continue;
            }
            if lease.head == head {
                return None;
            }
            if lease.head.0 < head.0 && partner.is_none_or(|(_, l, _)| lease.head.0 > l.head.0) {
                partner = Some((key, lease, uca));
            }
        }
        let (key, lease, uca) = partner?;
        Some((key.clone(), uca, lease.record.sequence, lease.revision))
    }

    fn refresh_partner(
        &self,
        key: &[u8],
        uca: ProofPositionV2,
        sequence: u64,
        revision: u64,
        head: relay::CertifiedHead,
        wall: u64,
    ) {
        let Ok(mut leases) = self.leases.lock() else {
            return;
        };
        let Some(lease) = leases.get_mut(key) else {
            return;
        };
        if lease.record.sequence == sequence
            && lease.revision == revision
            && lease.head.0 < head.0
            && self
                .candidate(key, lease, wall, Instant::now())
                .is_some_and(|(owner, _)| owner == uca)
        {
            lease.head = head;
            self.observations_changed.store(true, Ordering::Release);
        }
    }

    fn leased_reverse(
        &self,
        key: &[u8],
        head: Option<relay::CertifiedHead>,
        wall: u64,
        now: Instant,
    ) -> Option<LeasedReverse> {
        let head = head?;
        let leases = self.leases.lock().ok()?;
        let lease = leases.get(key)?;
        let (owner, address) = self.candidate(key, lease, wall, now)?;
        (lease.head == head && lease.provider?.0 == owner && lease.observer_only).then(|| {
            LeasedReverse {
                key: key.to_vec(),
                owner,
                head,
                revision: lease.revision,
                address,
            }
        })
    }

    fn reverse_authority(
        &self,
        pin: LeasedReverse,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    ) -> NativeRecoveryAuthorityV1 {
        let leases = Arc::downgrade(&self.leases);
        Arc::new(move |key, wall| {
            if key != pin.key || *finality.borrow() != Some(pin.head) {
                return None;
            }
            let leases = leases.upgrade()?;
            let leases = leases.lock().ok()?;
            let grant = leases.get(key)?;
            let (owner, expires) = grant.provider?;
            let expires_at_ms = expires.min(grant.record.expires_at_ms);
            (grant.head == pin.head
                && owner == pin.owner
                && grant.revision == pin.revision
                && grant.address == Some(pin.address)
                && grant.record.issued_at_ms <= wall
                && wall < expires_at_ms
                && grant.observer_only)
                .then_some(NativeRecoveryLocatorV1 {
                    address: pin.address,
                    sequence: grant.record.sequence,
                    grant_revision: pin.revision,
                    expires_at_ms,
                })
        })
    }

    fn select(
        &self,
        head: Option<relay::CertifiedHead>,
        wall: u64,
        now: Instant,
        active: Option<&ObserverPair>,
        cooldown: Duration,
    ) -> Option<ObserverPair> {
        let policy = self.observers.as_ref()?;
        let failed = policy.publication.observations.failed_observer_v1();
        let mut leases = self.leases.lock().ok()?;
        leases.retain(|_, l| l.provider.is_none() || wall < l.record.expires_at_ms);
        // A late failure on the old route must not suppress a newly
        // authenticated endpoint for the same device.
        if let Some(key) = failed {
            if let Some(l) = leases
                .get_mut(&key)
                .filter(|l| active.is_some_and(|pair| pair.contains_route(&key, l.address)))
            {
                l.retry_after = Some(now + cooldown);
            }
        }
        let mut candidates = leases
            .iter()
            .filter_map(|(key, l)| {
                if l.head != head? {
                    return None;
                }
                let (uca, addr) = self.candidate(key, l, wall, now)?;
                Some((key, uca, addr))
            })
            .collect::<Vec<_>>();
        // Prefer live incumbents, without pinning one that prevents an independent pair.
        candidates.sort_by_key(|(k, _, _)| !active.is_some_and(|a| a.keys.contains(k)));
        for (i, (a, u, addr)) in candidates.iter().enumerate() {
            for (b, v, other) in &candidates[i + 1..] {
                if u != v && addr.ip() != other.ip() {
                    return Some(ObserverPair {
                        keys: [(*a).clone(), (*b).clone()],
                        addresses: [*addr, *other],
                    });
                }
            }
        }
        None
    }

    pub(in crate::native_pipeline::service::network) fn authority(
        &self,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    ) -> NativeRecoveryAuthorityV1 {
        self.locator_authority(finality, false)
    }

    fn locator_authority(
        &self,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
        allow_observers: bool,
    ) -> NativeRecoveryAuthorityV1 {
        let leases = self.leases.clone();
        Arc::new(move |key, wall| {
            let head = (*finality.borrow())?;
            let leases = leases.lock().ok()?;
            let known = leases.get(key)?;
            let mut expires_at_ms = known.record.expires_at_ms;
            if let Some((_, expiry)) = known.provider {
                if !allow_observers {
                    return None;
                }
                expires_at_ms = expires_at_ms.min(expiry);
            }
            (known.head == head && wall < expires_at_ms).then_some(())?;
            Some(NativeRecoveryLocatorV1 {
                address: known.address?,
                sequence: known.record.sequence,
                grant_revision: known.revision,
                expires_at_ms,
            })
        })
    }

    fn verified_address(
        &self,
        record: &PeerSignedRelayRecordV1,
        provider: Option<(ProofPositionV2, u64)>,
    ) -> Result<Option<SocketAddr>> {
        // A signed OBSERVATION_SAMPLE referral may advertise a responder
        // without a chain service. Never replace a configured business route
        // with that responder, even when the same device serves both roles.
        if provider.is_some()
            && self.observers.is_some()
            && !self
                .targets
                .iter()
                .any(|(_, key)| key == &record.relay_public_key)
        {
            if let Some(address) = native_observation_address(record)? {
                return Ok(Some(address));
            }
        }
        native_chain_query_address(record)
    }

    fn accept(&self, key: Vec<u8>, mut proved: CheckedLocator) {
        let Ok(mut leases) = self.leases.lock() else {
            return;
        };
        if let Some((uca, _)) = proved.provider {
            let Some(policy) = &self.observers else {
                return;
            };
            if policy.local == uca
                || self.targets.iter().any(|(u, k)| *k == key && *u != uca)
                || (!leases.contains_key(&key)
                    && leases.values().filter(|l| l.provider.is_some()).count()
                        >= novovm_network::opaque_rendezvous::RENDEZVOUS_MAX_LIVE_RECORDS_V1)
            {
                return;
            }
        }
        // Keep one monotonic lease per device. A directory referral for
        // a known peer must never replace its business authorization policy.
        if self.targets.iter().any(|(_, k)| *k == key) {
            proved.provider = None;
        }
        if let Some(prior) = leases.get(&key) {
            if prior.provider.map(|p| p.0) != proved.provider.map(|p| p.0) {
                return;
            }
            if prior.address == proved.address {
                proved.retry_after = prior.retry_after;
            }
            if proved.head.0 < prior.head.0
                || proved.revision < prior.revision
                || proved.record.sequence < prior.record.sequence
                || (proved.record.sequence == prior.record.sequence
                    && (proved.record != prior.record
                        || proved.revision != prior.revision
                        || proved.address != prior.address))
            {
                return;
            }
        }
        leases.insert(key, proved);
        if self.observers.is_some() {
            self.observations_changed.store(true, Ordering::Release);
        }
    }
}

async fn check_records(
    directory: &RecoveryDirectory,
    reader: &query_carrier::Ingress,
    finality: &tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    own: &[u8],
    pins: Pins,
    interval: Duration,
    found: LookupResult,
) {
    for record in found.records {
        let key = record.relay_public_key.clone();
        if key == own {
            continue;
        }
        let position = if let Some((uca, _)) = found.provider {
            uca
        } else if let Some((uca, _)) = directory.targets.iter().find(|(_, k)| *k == key) {
            *uca
        } else {
            continue;
        };
        let grant = tokio::time::timeout(
            interval,
            locator_device_grant(reader.clone(), pins, position, key.clone()),
        )
        .await;
        let Ok(Ok(grant)) = grant else { continue };
        let head = (grant.height, grant.state_root);
        if *finality.borrow() != Some(head) {
            continue;
        }
        let Ok(address) = directory.verified_address(&record, found.provider) else {
            continue;
        };
        directory.accept(
            key.clone(),
            CheckedLocator {
                observer_only: found.provider.is_some()
                    && address.is_some()
                    && native_observation_address(&record).ok().flatten() == address,
                provider: found.provider,
                retry_after: None,
                head,
                record,
                revision: grant.revision,
                address,
            },
        );
        if directory.observers.is_none() {
            continue;
        }
        let Ok(wall) = wall_ms() else { continue };
        let Some((peer, uca, sequence, revision)) =
            directory.partner_to_recheck(&key, head, wall, Instant::now())
        else {
            continue;
        };
        let Ok(Ok(other)) = tokio::time::timeout(
            interval,
            locator_device_grant(reader.clone(), pins, uca, peer.clone()),
        )
        .await
        else {
            continue;
        };
        if (other.height, other.state_root) == head
            && other.revision == revision
            && *finality.borrow() == Some(head)
        {
            if let Ok(wall) = wall_ms() {
                directory.refresh_partner(&peer, uca, sequence, revision, head, wall);
            }
        }
    }
}

pub(super) struct RecoveryPoll<'a> {
    directory: RecoveryDirectory,
    probe: Option<SeedProbe>,
    probing: bool,
    reverse: Option<LeasedReverse>,
    sample_next: bool,
    reader: query_carrier::Ingress,
    finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    interval: Duration,
    next: Instant,
    jobs: Vec<(bool, RecoveryJob<'a>)>,
    next_business: Instant,
    turn: usize,
    active: Option<ObserverPair>,
}

impl<'a> RecoveryPoll<'a> {
    pub(super) fn new(
        directory: RecoveryDirectory,
        probe: Option<ObserverProbePin>,
        reader: query_carrier::Ingress,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
        interval: Duration,
    ) -> Self {
        Self {
            directory,
            probe: probe.map(SeedProbe::new),
            probing: false,
            reverse: None,
            sample_next: false,
            reader,
            finality,
            interval,
            next: Instant::now(),
            jobs: Vec::new(),
            next_business: Instant::now(),
            turn: 0,
            active: None,
        }
    }

    pub(super) fn directory(&self) -> RecoveryDirectory {
        self.directory.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn maintain(
        &mut self,
        seeds: &mut [Seed<'a>],
        local_owner: Option<ProofPositionV2>,
        scope: Option<&'a IrohScopeV1>,
        identity: &TransportIdentity,
        pins: Pins,
        failures: &Arc<NetworkFailures>,
        now: Instant,
        wall: u64,
    ) {
        // A newly verified pair may have less lifetime left than the poll interval.
        // Reconcile local observers immediately without accelerating directory RPCs.
        let due = now >= self.next;
        let changed = self
            .directory
            .observations_changed
            .swap(false, Ordering::AcqRel);
        let probe_enabled = self.probe.is_some()
            && self
                .directory
                .observers
                .as_ref()
                .is_some_and(|policy| Some(policy.local) == local_owner);
        if !due
            && !changed
            && (!self.probing || probe_enabled)
            && (self.reverse.is_none() || local_owner.is_some())
        {
            return;
        }
        // Sample often enough to collect two independent leases even when the
        // business recovery interval is longer than the directory TTL.
        let cadence = if self.directory.observers.is_some() {
            self.interval.min(LOCATOR_PUBLICATION_INTERVAL / 2)
        } else {
            self.interval
        };
        let head = *self.finality.borrow();
        if let Some(policy) = &self.directory.observers {
            let selected = self
                .directory
                .select(head, wall, now, self.active.as_ref(), cadence);
            let single = self
                .probe
                .as_ref()
                .filter(|_| probe_enabled && selected.is_none())
                .and_then(|p| p.current(head, wall, now));
            // Only a currently authorized pinned seed with its own signed
            // observer-only record can contribute via an inbound session.
            // A bootstrap probe carries no such authority.
            let reverse = if selected.is_none()
                && self.probe.is_none()
                && local_owner == Some(policy.local)
            {
                seeds
                    .iter()
                    .filter(|s| s.quarantined.is_none())
                    .filter_map(|s| s.key.as_deref())
                    .find_map(|key| self.directory.leased_reverse(key, head, wall, now))
            } else {
                None
            };
            if selected != self.active
                || self.probing != single.is_some()
                || self.reverse != reverse
            {
                let handle = &policy.publication.observations;
                let result = match &selected {
                    Some(pair) => handle.install_observers_v1(
                        pair.keys.clone(),
                        self.directory
                            .locator_authority(self.finality.clone(), true),
                    ),
                    None => match (&self.probe, &single) {
                        (Some(probe), Some(key)) => handle.install_probe_only_v1(
                            key.clone(),
                            probe.resolver(self.finality.clone()),
                        ),
                        _ => match &reverse {
                            Some(pin) => handle.install_leased_reverse_v1(
                                pin.key.clone(),
                                self.directory
                                    .reverse_authority(pin.clone(), self.finality.clone()),
                            ),
                            None => handle.clear_observers_v1(),
                        },
                    },
                };
                match result {
                    Ok(()) => {
                        self.active = selected;
                        self.probing = single.is_some();
                        self.reverse = reverse;
                    }
                    Err(error) => failures.record("discovery_observer_update", None, &error),
                }
            }
        }
        if !due {
            return;
        }
        self.next = now + cadence;
        if head.is_none() {
            return;
        }
        // A slow referral must not block the original peer lookup or vice versa.
        let discover = self.directory.observers.is_some() && !self.jobs.iter().any(|(obs, _)| *obs);
        let business = now >= self.next_business && !self.jobs.iter().any(|(obs, _)| !*obs);
        if !discover && !business {
            return;
        }
        if business {
            self.next_business = now + self.interval;
        }
        let count = if business {
            self.directory.targets.len()
        } else {
            0
        };
        let targets = (0..count)
            .map(|offset| &self.directory.targets[(self.turn + offset) % count])
            .filter(|(_, key)| key.as_slice() != identity.public_key())
            .cloned()
            .collect::<Targets>();
        if count > 0 {
            self.turn = (self.turn + 1) % count;
        }
        let Some(scope) = scope else { return };
        for seed in seeds {
            let Ok(Some(candidate)) = seed.dial_candidate(wall) else {
                continue;
            };
            // Share the existing observation turn. A missing or slow seed proof
            // must never block sampling or take a business lookup slot.
            let mut observation = discover.then_some(Exchange::ObservationReader);
            if discover
                && probe_enabled
                && self.active.is_none()
                && self
                    .probe
                    .as_ref()
                    .is_some_and(|p| p.matches(&candidate.key))
                && candidate.key != identity.public_key()
                && !self
                    .directory
                    .targets
                    .iter()
                    .any(|(_, key)| key == &candidate.key)
            {
                if !self.sample_next {
                    observation = Some(Exchange::ProbeReader);
                }
                self.sample_next = !self.sample_next;
            }
            for exchange in [
                (!targets.is_empty()).then(|| Exchange::RecoveryReader(targets.clone())),
                observation,
            ]
            .into_iter()
            .flatten()
            {
                let candidate = candidate.clone();
                let directory = self.directory.clone();
                let reader = self.reader.clone();
                let finality = self.finality.clone();
                let identity = identity.clone();
                let failures = failures.clone();
                let own = identity.public_key().to_vec();
                let interval = self.interval;
                let floor = candidate.sequence;
                let probe = self.probe.clone();
                self.jobs.push((
                    matches!(
                        exchange,
                        Exchange::ObservationReader | Exchange::ProbeReader
                    ),
                    Box::pin(async move {
                        let lookup = query(
                            scope,
                            identity,
                            candidate,
                            pins,
                            exchange,
                            Vec::new(),
                            failures.clone(),
                        )
                        .await;
                        let found = match lookup {
                            Ok(found) => found,
                            Err(error) => {
                                failures.record("discovery_uca_recovery_lookup", None, &error);
                                return;
                            }
                        };
                        if let Some((record, expiry)) = found.probe.as_ref() {
                            if let Some(probe) = probe {
                                let verify =
                                    probe.verify(record, *expiry, floor, reader, pins, &finality);
                                match tokio::time::timeout(interval, verify).await {
                                    Ok(Ok(())) => directory
                                        .observations_changed
                                        .store(true, Ordering::Release),
                                    Ok(Err(e)) => {
                                        failures.record("discovery_observer_seed", None, &e)
                                    }
                                    Err(_) => failures.record(
                                        "discovery_observer_seed",
                                        None,
                                        &anyhow::anyhow!("observer authorization deadline"),
                                    ),
                                }
                            }
                            return;
                        }
                        check_records(&directory, &reader, &finality, &own, pins, interval, found)
                            .await;
                    }),
                ));
            }
        }
    }

    pub(super) fn poll(&mut self, cx: &mut std::task::Context<'_>) {
        self.jobs
            .retain_mut(|(_, job)| job.as_mut().poll(cx).is_pending());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_observer_referrals_can_probe_but_never_route_business() -> Result<()> {
        use crate::native_pipeline::consensus::native::tests::separated_material;
        use novovm_network::discovery_control::native_observation_endpoint;

        let (_, keys, domain, _) = separated_material()?;
        let pins = (domain.chain_id, domain.genesis, domain.protocol);
        let head = (7, [2; 32]);
        let (tip, finality) = tokio::sync::watch::channel(Some(head));
        let mut directory = RecoveryDirectory::new(vec![]);
        let mut business =
            RecoveryDirectory::new(vec![("301200".parse()?, keys[0].public_key().to_vec())]);
        for d in [&mut directory, &mut business] {
            d.discover_observers(
                "301500".parse()?,
                NativePublication {
                    bound: "0.0.0.0:43171".parse()?,
                    observations: Default::default(),
                },
            );
        }
        let lookup = directory.authority(finality.clone());
        let probe = directory.locator_authority(finality.clone(), true);
        let select =
            |wall| directory.select(Some(head), wall, Instant::now(), None, Duration::ZERO);
        for (i, number, addr) in [
            (0, "301200", "12.1.1.1:48001"),
            (1, "301300", "12.1.1.2:48002"),
        ] {
            let uca = number.parse()?;
            let address = addr.parse()?;
            let key = keys[i].public_key();
            let signed = sign_relay_record_v1(
                &keys[i],
                uca_node_locator_id_v2(pins, uca)?,
                vec![native_observation_endpoint(address)?],
                1000,
                2000,
                7,
            )?;
            let wire = encode_uca_node_locator_v2(&signed, pins, uca)?;
            let record = decode_uca_node_locator_v2(&wire, key, pins, uca, 1001, &keys[1])?;
            let provider = Some((uca, 1500));
            assert!(native_chain_query_address(&record).is_err());
            assert!(directory.verified_address(&record, None).is_err());
            if i == 0 {
                assert!(business.verified_address(&record, provider).is_err());
            }
            let verified = directory.verified_address(&record, provider)?;
            assert_eq!(verified, Some(address));
            directory.accept(
                key.to_vec(),
                CheckedLocator {
                    observer_only: true,
                    provider,
                    retry_after: None,
                    head,
                    record,
                    revision: 1,
                    address: verified,
                },
            );
            assert!(lookup(key, 1001).is_none());
            assert_eq!(probe(key, 1001).unwrap().expires_at_ms, 1500);
            assert!(probe(key, 1500).is_none());
            let lease = directory
                .leased_reverse(key, Some(head), 1001, Instant::now())
                .unwrap();
            let reverse = directory.reverse_authority(lease, finality.clone());
            assert_eq!(reverse(key, 1001).unwrap().address, address);
            assert!(reverse(key, 1500).is_none());
            assert!(reverse(keys[1 - i].public_key(), 1001).is_none());
            tip.send_replace(Some((8, [3; 32])));
            assert!(reverse(key, 1001).is_none());
            tip.send_replace(Some(head));
            assert_eq!(select(1001).is_some(), i == 1);
        }
        assert!(select(1500).is_none());
        tip.send_replace(Some((8, [3; 32])));
        assert!(probe(keys[0].public_key(), 1001).is_none());
        Ok(())
    }

    #[test]
    fn tls_discovery_survives_reconnect_and_limits_peer_disclosure() -> Result<()> {
        let mut directory = RecoveryDirectory::new(vec![
            ("301400".parse()?, vec![4]),
            ("301200".parse()?, vec![2]),
        ]);
        directory.discover_observers(
            "301100".parse()?,
            NativePublication {
                bound: "0.0.0.0:47293".parse()?,
                observations: Default::default(),
            },
        );
        assert!(directory.tls_exchange(&[7], false, true).is_err());
        for key in [4, 2] {
            assert!(matches!(
                directory.tls_exchange(&[key], false, true)?,
                Some(Exchange::ObservationReader)
            ));
            assert!(
                matches!(directory.clone().tls_exchange(&[key], false, true)?,
                Some(Exchange::RecoveryReader(keys)) if keys.len() == 1 && keys[0].1 == vec![key])
            );
        }
        for expected in [4, 2, 4] {
            assert!(matches!(
                directory.tls_exchange(&[8], true, true)?,
                Some(Exchange::ObservationReader)
            ));
            assert!(directory.tls_exchange(&[8], true, true)?.is_none());
            assert!(matches!(directory.clone().tls_exchange(&[8], true, true)?,
                Some(Exchange::RecoveryReader(keys)) if keys.len() == 1 && keys[0].1 == vec![expected]));
            assert!(directory.tls_exchange(&[8], true, true)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn observer_selection_checks_independence_expiry_replacement_and_finality() -> Result<()> {
        let mut directory = RecoveryDirectory::new(vec![("301400".parse()?, vec![4])]);
        directory.discover_observers(
            "301100".parse()?,
            NativePublication {
                bound: "0.0.0.0:47293".parse()?,
                observations: Default::default(),
            },
        );
        let head = (17, [2; 32]);
        let now = Instant::now();
        let publish = |k: u8, u: &str, ip: u8, port: u16, expiry, sequence| -> Result<()> {
            directory.accept(
                vec![k],
                CheckedLocator {
                    observer_only: false,
                    provider: Some((u.parse()?, expiry)),
                    retry_after: None,
                    head,
                    revision: 1,
                    address: Some(SocketAddr::from(([12, 1, 1, ip], port))),
                    record: PeerSignedRelayRecordV1 {
                        version: 1,
                        suite: 1,
                        record_id: String::new(),
                        relay_peer_id: String::new(),
                        relay_public_key: vec![k],
                        endpoints: Vec::new(),
                        issued_at_ms: 1,
                        expires_at_ms: 200,
                        sequence,
                        signature: Vec::new(),
                    },
                },
            );
            Ok(())
        };
        let candidate = |k: u8, u: &str, ip, expiry| publish(k, u, ip, 47000 + k as u16, expiry, 7);
        let select =
            |wall, active| directory.select(Some(head), wall, now, active, Duration::from_secs(1));
        candidate(1, "301100", 1, 100)?;
        candidate(4, "301800", 4, 100)?; // key bound to a different UCA
        assert!(!directory.observations_changed.load(Ordering::Acquire));
        candidate(2, "301200", 2, 50)?;
        candidate(3, "301300", 2, 100)?;
        assert_eq!(select(10, None), None);
        assert!(directory.observations_changed.swap(false, Ordering::AcqRel));
        candidate(5, "301300", 5, 100)?;
        assert!(directory.observations_changed.load(Ordering::Acquire));
        let pair = select(10, None).expect("two independent endpoints");
        assert_eq!(pair.keys, [vec![2], vec![5]]);
        // A signed renewal at the same address does not churn the probe owner.
        publish(2, "301200", 2, 47002, 50, 8)?;
        assert_eq!(select(10, Some(&pair)), Some(pair.clone()));
        // A NAT rebinding changes only the port. A second change moves the IP.
        publish(2, "301200", 2, 48002, 50, 9)?;
        let rebound = select(10, Some(&pair)).unwrap();
        assert_eq!(rebound.keys, pair.keys);
        assert_ne!(rebound, pair);
        assert!(!pair.contains_route(&[2], Some(rebound.addresses[0])));
        assert!(rebound.contains_route(&[2], Some(rebound.addresses[0])));
        publish(2, "301200", 7, 48002, 50, 10)?;
        let moved = select(10, Some(&rebound)).unwrap();
        assert_eq!(moved.keys, pair.keys);
        assert_ne!(moved, rebound);
        assert_eq!(moved.addresses[0], "12.1.1.7:48002".parse::<SocketAddr>()?);
        // A delayed response for the previous IP must not undo the new route.
        publish(2, "301200", 2, 48002, 50, 9)?;
        let pair = moved;
        candidate(6, "301600", 6, 100)?;
        assert_eq!(select(10, Some(&pair)), Some(pair.clone()));
        assert_eq!(select(50, Some(&pair)).unwrap().keys, [vec![5], vec![6]]);
        assert_eq!(select(100, None), None);
        assert!(directory
            .select(Some((18, [3; 32])), 10, now, None, Duration::ZERO)
            .is_none());
        // The move made 2 and 3 independent. Return to the shared IP with
        // a newer signed sequence before checking the configured peer path.
        assert_eq!(select(10, None).unwrap().keys, [vec![2], vec![3]]);
        publish(2, "301200", 2, 47002, 50, 11)?;
        candidate(4, "301400", 4, 100)?;
        assert_eq!(select(10, None).unwrap().keys, [vec![2], vec![4]]);
        assert_eq!(directory.keys(), BTreeSet::from([vec![4]]));
        // Only one sample arrived after the head advanced. The cached partner
        // stays ineligible until its unmodified grant is verified on that head.
        let next = (18, [3; 32]);
        let uca = "301200".parse()?;
        directory.refresh_partner(&[2], uca, 11, 1, next, 10);
        let choose = || directory.select(Some(next), 10, now, None, Duration::ZERO);
        assert!(choose().is_none());
        let (key, owner, sequence, revision) = directory
            .partner_to_recheck(&[2], next, 10, now)
            .expect("independent partner");
        assert_eq!(key, vec![4]);
        directory.refresh_partner(&key, uca, sequence, revision, next, 10);
        directory.refresh_partner(&key, owner, sequence, revision + 1, next, 10);
        directory.refresh_partner(&key, owner, sequence + 1, revision, next, 10);
        directory.refresh_partner(&key, owner, sequence, revision, next, 200);
        assert!(choose().is_none());
        directory.refresh_partner(&key, owner, sequence, revision, next, 10);
        assert_eq!(choose().unwrap().keys, [vec![2], vec![4]]);
        assert!(directory.partner_to_recheck(&[2], next, 10, now).is_none());
        assert!(directory
            .select(Some(next), 50, now, None, Duration::ZERO)
            .is_none());
        Ok(())
    }

    #[test]
    fn resident_recovery_rechecks_head_revision_sequence_and_expiry() -> Result<()> {
        let key = vec![1];
        let root = (7, [2; 32]);
        let next = (8, [3; 32]);
        let (finality, observed) = tokio::sync::watch::channel(Some(root));
        let directory = RecoveryDirectory::new(Vec::new());
        let lookup = directory.authority(observed);
        let address = "192.0.2.1:1234".parse()?;
        let record = |head, sequence, revision, address| CheckedLocator {
            observer_only: false,
            provider: None,
            retry_after: None,
            head,
            record: PeerSignedRelayRecordV1 {
                version: 1,
                suite: 1,
                record_id: String::new(),
                relay_peer_id: String::new(),
                relay_public_key: key.clone(),
                endpoints: Vec::new(),
                issued_at_ms: 3,
                expires_at_ms: 100,
                sequence,
                signature: Vec::new(),
            },
            revision,
            address,
        };

        directory.accept(key.clone(), record(root, 11, 2, Some(address)));
        assert_eq!(lookup(&key, 99).unwrap().sequence, 11);
        assert!(lookup(&key, 100).is_none());
        directory.accept(key.clone(), record(root, 10, 2, None));
        directory.accept(key.clone(), record(root, 11, 2, None));
        assert_eq!(lookup(&key, 99).unwrap().sequence, 11);
        finality.send_replace(Some(next));
        assert!(lookup(&key, 99).is_none());
        directory.accept(key.clone(), record(next, 11, 3, Some(address)));
        assert!(lookup(&key, 99).is_none());
        directory.accept(key.clone(), record(next, 12, 3, None));
        directory.accept(key.clone(), record(next, 11, 3, Some(address)));
        assert!(lookup(&key, 99).is_none());
        directory.accept(key.clone(), record(next, 13, 3, Some(address)));
        assert_eq!(lookup(&key, 99).unwrap().grant_revision, 3);
        finality.send_replace(None);
        assert!(lookup(&key, 99).is_none());
        Ok(())
    }
}
