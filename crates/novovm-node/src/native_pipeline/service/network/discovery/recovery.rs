use super::*;
use novovm_network::{
    discovery_control::native_chain_query_address,
    novorudp::endpoint::{NativeRecoveryAuthorityV1, NativeRecoveryLocatorV1},
};
use std::collections::BTreeMap;

type Targets = Vec<(ProofPositionV2, Vec<u8>)>;
type RecoveryJob<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

#[derive(Clone)]
pub(in crate::native_pipeline::service::network) struct RecoveryDirectory {
    targets: Arc<Targets>,
    business_count: usize,
    leases: Arc<Mutex<BTreeMap<Vec<u8>, CheckedLocator>>>,
}

struct CheckedLocator {
    head: relay::CertifiedHead,
    record: PeerSignedRelayRecordV1,
    revision: u64,
    address: Option<SocketAddr>,
}

impl RecoveryDirectory {
    pub(in crate::native_pipeline::service::network) fn new(targets: Targets) -> Self {
        Self {
            business_count: targets.len(),
            targets: Arc::new(targets),
            leases: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub(in crate::native_pipeline::service::network) fn keys(&self) -> BTreeSet<Vec<u8>> {
        self.targets[..self.business_count]
            .iter()
            .map(|(_, key)| key.clone())
            .collect()
    }

    pub(in crate::native_pipeline::service::network) fn add_observers(
        &mut self,
        pins: [(ProofPositionV2, Vec<u8>); 2],
    ) -> Result<()> {
        ensure!(
            self.targets.len() == self.business_count,
            "observer pins already installed"
        );
        for (uca, key) in &pins {
            ensure!(
                !self.targets.iter().any(|(u, k)| u == uca || k == key),
                "observer cannot double as a recovery peer"
            );
        }
        Arc::make_mut(&mut self.targets).extend(pins);
        Ok(())
    }

    pub(in crate::native_pipeline::service::network) fn authority(
        &self,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    ) -> NativeRecoveryAuthorityV1 {
        let leases = self.leases.clone();
        Arc::new(move |key, wall| {
            let head = (*finality.borrow())?;
            let leases = leases.lock().ok()?;
            let known = leases.get(key)?;
            (known.head == head && wall < known.record.expires_at_ms).then_some(())?;
            Some(NativeRecoveryLocatorV1 {
                address: known.address?,
                sequence: known.record.sequence,
                grant_revision: known.revision,
                expires_at_ms: known.record.expires_at_ms,
            })
        })
    }

    fn accept(&self, key: Vec<u8>, proved: CheckedLocator) {
        let Ok(mut leases) = self.leases.lock() else {
            return;
        };
        if let Some(prior) = leases.get(&key) {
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
    }
}

pub(super) struct RecoveryPoll<'a> {
    directory: RecoveryDirectory,
    reader: query_carrier::Ingress,
    finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    interval: Duration,
    next: Instant,
    jobs: Vec<RecoveryJob<'a>>,
    turn: usize,
}

impl<'a> RecoveryPoll<'a> {
    pub(super) fn new(
        directory: RecoveryDirectory,
        reader: query_carrier::Ingress,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
        interval: Duration,
    ) -> Self {
        Self {
            directory,
            reader,
            finality,
            interval,
            next: Instant::now(),
            jobs: Vec::new(),
            turn: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn maintain(
        &mut self,
        seeds: &mut [Seed<'a>],
        scope: &'a IrohScopeV1,
        identity: &TransportIdentity,
        pins: Pins,
        failures: &Arc<NetworkFailures>,
        now: Instant,
        wall: u64,
    ) {
        if now < self.next || !self.jobs.is_empty() || self.finality.borrow().is_none() {
            return;
        }
        self.next = now + self.interval;
        let count = self.directory.targets.len();
        let targets = (0..count)
            .map(|offset| &self.directory.targets[(self.turn + offset) % count])
            .filter(|(_, key)| key.as_slice() != identity.public_key())
            .cloned()
            .collect::<Targets>();
        self.turn = (self.turn + 1) % count;
        for seed in seeds {
            let Ok(Some(candidate)) = seed.dial_candidate(wall) else {
                continue;
            };
            let directory = self.directory.clone();
            let reader = self.reader.clone();
            let finality = self.finality.clone();
            let identity = identity.clone();
            let failures = failures.clone();
            let targets = targets.clone();
            let interval = self.interval;
            self.jobs.push(Box::pin(async move {
                let lookup = query(
                    scope,
                    identity,
                    candidate,
                    pins,
                    Exchange::RecoveryReader(targets),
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
                for record in found.records {
                    let key = record.relay_public_key.clone();
                    let Some((position, _)) = directory
                        .targets
                        .iter()
                        .find(|(_, expected)| *expected == key)
                    else {
                        continue;
                    };
                    let grant = tokio::time::timeout(
                        interval,
                        locator_device_grant(reader.clone(), pins, *position, key.clone()),
                    )
                    .await;
                    let Ok(Ok(grant)) = grant else { continue };
                    let head = (grant.height, grant.state_root);
                    if *finality.borrow() != Some(head) {
                        continue;
                    }
                    let Ok(address) = native_chain_query_address(&record) else {
                        continue;
                    };
                    directory.accept(
                        key,
                        CheckedLocator {
                            head,
                            record,
                            revision: grant.revision,
                            address,
                        },
                    );
                }
            }));
        }
    }

    pub(super) fn poll(&mut self, cx: &mut std::task::Context<'_>) {
        self.jobs
            .retain_mut(|job| job.as_mut().poll(cx).is_pending());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observer_pins_cannot_enter_business_recovery() -> Result<()> {
        let peer = ("301400".parse()?, vec![1]);
        let a = ("301100".parse()?, vec![2]);
        let b = ("301500".parse()?, vec![3]);
        let mut directory = RecoveryDirectory::new(vec![peer.clone()]);
        assert!(directory.add_observers([peer, b.clone()]).is_err());
        directory.add_observers([a, b])?;
        assert_eq!(directory.targets.len(), 3);
        assert_eq!(directory.keys(), BTreeSet::from([vec![1]]));
        Ok(())
    }

    #[test]
    fn resident_recovery_rechecks_head_revision_sequence_and_expiry() -> Result<()> {
        let key = vec![1];
        let root = (7, [2; 32]);
        let next = (8, [3; 32]);
        let (finality, observed) = tokio::sync::watch::channel(Some(root));
        let directory = RecoveryDirectory {
            business_count: 0,
            targets: Arc::new(Vec::new()),
            leases: Arc::new(Mutex::new(BTreeMap::new())),
        };
        let lookup = directory.authority(observed);
        let address = "192.0.2.1:1234".parse()?;
        let record = |head, sequence, revision, address| CheckedLocator {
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
