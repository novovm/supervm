//! Consume original verified locators, candidate turns and native object pump.
//! No second router graph, executor, UDP socket or caller-supplied binder.
use super::*;
use novovm_network::relay::hop::{self, HopBudget, HopRoute, HopStream};
pub(super) struct Ingress<'a> {
    pub scope: &'a IrohScopeV1,
    pub routes: Arc<Mutex<Vec<Option<Candidate>>>>,
    pub budget: HopBudget,
    pub observer: Option<Arc<NativeTransferDiagnosticsV1>>,
    pub diagnostic: diagnostic::Shared,
    pub local_uca: Option<LocalUcaAdmission>,
}

pub(super) type CertifiedHead = (u64, [u8; 32]);
pub(super) type LocalUcaVerdict = (CertifiedHead, bool);

pub(super) struct LocalUcaAdmission {
    pub finality: tokio::sync::watch::Receiver<Option<CertifiedHead>>,
    pub checked: tokio::sync::watch::Receiver<Option<LocalUcaVerdict>>,
}

pub(super) async fn watch_local_uca(
    address: Option<novovm_protocol::uca_number::ProofPositionV2>,
    pins: (u64, [u8; 32], [u8; 32]),
    device: Vec<u8>,
    authority: query_carrier::Ingress,
    mut finality: tokio::sync::watch::Receiver<Option<CertifiedHead>>,
    checked: tokio::sync::watch::Sender<Option<LocalUcaVerdict>>,
) -> Result<()> {
    let Some(address) = address else {
        return std::future::pending().await;
    };
    loop {
        let head = *finality.borrow_and_update();
        if let Some(head) = head {
            let proof = tokio::time::timeout(
                Duration::from_secs(8),
                discovery::authorize_locator_device(
                    authority.clone(),
                    pins,
                    address,
                    device.clone(),
                ),
            );
            tokio::select! {
                biased;
                changed = finality.changed() => {
                    changed?;
                    continue;
                }
                checked_proof = proof => {
                    checked.send_replace(Some((head, matches!(checked_proof, Ok(Ok(()))))));
                }
            }
        } else {
            checked.send_replace(None);
        }
        finality.changed().await?;
    }
}

impl LocalUcaAdmission {
    pub(super) async fn serve(mut self, relay: impl Future<Output = Result<()>>) -> Result<()> {
        tokio::pin!(relay);
        loop {
            let current = (*self.finality.borrow_and_update())
                .context("local relay finalized state is unavailable")?;
            let decision = *self.checked.borrow_and_update();
            if let Some((head, authorized)) = decision.filter(|(head, _)| *head == current) {
                ensure!(
                    authorized,
                    "local relay UCA device is unauthorized at height {}",
                    head.0
                );
                tokio::select! {
                    biased;
                    changed = self.finality.changed() => changed?,
                    result = &mut relay => return result,
                }
            } else {
                // Keep the existing connection paused until this head is checked.
                tokio::select! {
                    changed = self.finality.changed() => changed?,
                    checked = self.checked.changed() => checked?,
                }
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn relay_pauses_on_successor_and_closes_after_revocation() {
    let first = (10, [1; 32]);
    let next = (11, [2; 32]);
    let (heads, finality) = tokio::sync::watch::channel(Some(first));
    let (verdicts, checked) = tokio::sync::watch::channel(Some((first, true)));
    let polls = std::cell::Cell::new(0);
    let relay = poll_fn(|_| {
        polls.set(polls.get() + 1);
        Poll::<Result<()>>::Pending
    });
    let operation = LocalUcaAdmission { finality, checked }.serve(relay);
    tokio::pin!(operation);
    async fn sample<T>(mut operation: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
        poll_fn(|cx| Poll::Ready(operation.as_mut().poll(cx))).await
    }
    assert!(sample(operation.as_mut()).await.is_pending());
    assert_eq!(polls.get(), 1);

    heads.send_replace(Some(next));
    assert!(sample(operation.as_mut()).await.is_pending());
    assert_eq!(
        polls.get(),
        1,
        "previous head must not authorize a new relay poll"
    );

    verdicts.send_replace(Some((next, false)));
    assert!(matches!(
        sample(operation.as_mut()).await,
        Poll::Ready(Err(_))
    ));
    assert_eq!(polls.get(), 1);
}

pub(super) fn context(pins: (u64, [u8; 32], [u8; 32])) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(novovm_network::discovery_control::native_locator_id_v1(pins).as_bytes()).into()
}
/// Bounded turns on the SAME known candidate set: direct, each single relay,
/// then ordered two-relay paths. No path is deemed delivered or reachable here.
pub(super) fn fallback_path(
    target: usize,
    turn: usize,
    candidates: &[Option<Candidate>],
    wall: u64,
) -> Vec<Candidate> {
    let relays = candidates
        .iter()
        .enumerate()
        .filter(|(i, c)| *i != target && c.as_ref().is_some_and(|c| c.expires > wall))
        .filter_map(|(_, c)| c.clone())
        .collect::<Vec<_>>();
    let n = relays.len();
    if n == 0 {
        return Vec::new();
    }
    let slot = turn % (1 + n + n * (n - 1));
    if slot == 0 {
        return Vec::new();
    }
    let mut path = if slot <= n {
        vec![relays[slot - 1].clone()]
    } else {
        let pair = slot - 1 - n;
        let first = pair / (n - 1);
        let mut second = pair % (n - 1);
        if second >= first {
            second += 1;
        }
        vec![relays[first].clone(), relays[second].clone()]
    };
    if let Some(candidate) = &candidates[target] {
        path.push(candidate.clone());
    }
    path
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn outgoing(
    scope: &IrohScopeV1,
    identity: TransportIdentity,
    key: Vec<u8>,
    peer: usize,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    adopted: Arc<AtomicBool>,
    path: Vec<Candidate>,
    budget: HopBudget,
    observer: Option<Arc<NativeTransferDiagnosticsV1>>,
) -> Result<()> {
    ensure!(
        path.iter()
            .all(|c| wall_ms().is_ok_and(|now| now < c.expires)),
        "relay locator expired before dial"
    );
    let route = HopRoute::new(
        identity.public_key().to_vec(),
        path.iter().map(|c| c.key.clone()).collect(),
        context(pins),
    )?;
    let mut hop = tokio::time::timeout(Duration::from_secs(24), async {
        HopStream::connect(
            scope.connect(&path[0].route).await?.into(),
            &identity,
            route,
            Some(budget),
        )
        .await
    })
    .await??;
    if let Some(observer) = observer {
        hop.observe(observer, &identity);
    }
    let proof = hop.authenticate_native(&identity, &key, true).await?;
    let (endpoint, pump) =
        NativeCarrierPump::attach_relayed_v1(&mut hop, proof, NativeChannel::carrier_streams())?;
    run_native_pump(endpoint, pump, peer, views, connected, adopted, None).await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn incoming(
    stream: CarrierStreamV1<'_>,
    identity: TransportIdentity,
    keys: Vec<Vec<u8>>,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    mut ingress: Ingress<'_>,
) -> Result<()> {
    let mut contexts = vec![context(pins)];
    if ingress
        .diagnostic
        .lock()
        .map_err(|_| anyhow::anyhow!("diagnostic state poisoned"))?
        .enabled()
    {
        contexts.push(diagnostic::context(pins));
    }
    let hop = tokio::time::timeout(
        Duration::from_secs(8),
        HopStream::accept_contexts(stream, &identity, &contexts, ingress.budget.clone()),
    )
    .await??;
    let admission = ingress.local_uca.take();
    let run = forward_authenticated(hop, identity, keys, pins, views, connected, ingress);
    if let Some(admission) = admission {
        admission.serve(run).await
    } else {
        run.await
    }
}

#[allow(clippy::too_many_arguments)]
async fn forward_authenticated(
    mut hop: HopStream<'_>,
    identity: TransportIdentity,
    keys: Vec<Vec<u8>>,
    pins: (u64, [u8; 32], [u8; 32]),
    views: Arc<Mutex<Vec<PeerView>>>,
    connected: mpsc::SyncSender<Connected>,
    ingress: Ingress<'_>,
) -> Result<()> {
    let is_diagnostic = hop.route().context() == diagnostic::context(pins);
    let _diagnostic_occupancy = if is_diagnostic {
        ensure!(
            (2..=3).contains(&hop.route().path().len())
                && keys.iter().any(|k| k.as_slice() == hop.route().origin())
                && hop
                    .route()
                    .path()
                    .iter()
                    .all(|k| k.as_slice() == identity.public_key() || keys.contains(k)),
            "diagnostic route must contain one or two known relays and one known target"
        );
        // Endpoint single-flight is independent of opaque forwarding. Each
        // forwarder is already charged to the SAME shared HopBudget and Iroh
        // connection allowance; taking the endpoint lock here serialized every
        // overlapping diagnostic route even when those budgets had capacity.
        if hop.route().next().is_none() {
            Some(diagnostic::Occupancy::acquire(&ingress.diagnostic)?)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(observer) = ingress.observer.clone() {
        hop.observe(observer, &identity);
    }
    if let Some(next) = hop.route().next() {
        let next = ingress
            .routes
            .lock()
            .map_err(|_| anyhow::anyhow!("NOVONET route view poisoned"))?
            .iter()
            .flatten()
            .find(|c| c.key == next && wall_ms().is_ok_and(|now| now < c.expires))
            .cloned()
            .context("no fresh verified next-hop locator")?;
        let route = hop.route().forwarded()?;
        let mut downstream = tokio::time::timeout(Duration::from_secs(24), async {
            HopStream::connect(
                ingress.scope.connect(&next.route).await?.into(),
                &identity,
                route,
                Some(ingress.budget),
            )
            .await
        })
        .await??;
        return if is_diagnostic {
            tokio::time::timeout(
                Duration::from_secs(60),
                hop::bridge(&mut hop, &mut downstream),
            )
            .await
            .context("diagnostic relay lease expired")?
        } else {
            hop::bridge(&mut hop, &mut downstream).await
        };
    }
    let origin = hop.route().origin().to_vec();
    let peer = keys
        .iter()
        .position(|key| *key == origin)
        .context("relay origin has no native peer authority")?;
    if hop.route().context() == diagnostic::context(pins) {
        let remote = ingress
            .diagnostic
            .lock()
            .map_err(|_| anyhow::anyhow!("diagnostic state poisoned"))?
            .identities
            .as_ref()
            .context("diagnostic disabled")?
            .1[peer];
        return diagnostic::incoming(
            hop,
            &identity,
            remote,
            pins,
            ingress.diagnostic,
            ingress.observer,
        )
        .await;
    }
    ensure!(
        origin.as_slice() < identity.public_key(),
        "native relayed initiation role differs"
    );
    hop.confirm().await?;
    let proof = hop.authenticate_native(&identity, &origin, false).await?;
    let (endpoint, pump) =
        NativeCarrierPump::attach_relayed_v1(&mut hop, proof, NativeChannel::carrier_streams())?;
    run_native_pump(
        endpoint,
        pump,
        peer,
        views,
        connected,
        Arc::new(AtomicBool::new(false)),
        None,
    )
    .await
}
