//! Shared client for the original NOVONET node-locator directory.
use super::*;
use crate::{
    bound_session::authenticate_bound_session_inner,
    duplex::HandshakeReplayCacheV1,
    iroh_transport::{
        approved_read_relay, HttpsNameserverV1, IrohAddressV1, IrohConfigV1, IrohScopeV1,
    },
    product_directory::{sign_relay_record_v1, PeerSignedRelayRecordV1},
    product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
    product_rendezvous_daemon::now_ms,
    product_service_lease::{
        IrohServiceEndpointV1, NativeCarrierMailboxEndpointV8, NativeMailboxEndpointV7,
    },
};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};

const PAIRED_OFFER_BUDGET: Duration = Duration::from_secs(8);

type PairedLane<'s> = (
    crate::carrier_stream::CarrierStreamV1<'s>,
    crate::iroh_transport::IrohPathObserverV1,
    crate::bound_session::peer_time::PendingPeerTimeV8,
);

/// A directory may supply a new UDP address while the original relay is
/// still opening. Keep that exact invitation and its original deadline alive.
type PendingOffer<'a, 's> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Option<(u64, PairedLane<'s>)>>> + Send + 'a>,
>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairedDirectoryAction {
    UseDirectory,
    WaitForOffer,
    RaceNative,
}

fn paired_directory_action(
    record: &PeerSignedRelayRecordV1,
    key: [u8; 32],
    relays: &[String],
) -> Result<PairedDirectoryAction> {
    let native = NativeMailboxEndpointV7::from_record(record)?.is_some();
    if let Some(route) = NativeCarrierMailboxEndpointV8::from_record(record)? {
        let addr = route.iroh.address;
        if addr.endpoint_key != key || !addr.direct.is_empty() || addr.relays != relays {
            return Ok(PairedDirectoryAction::UseDirectory);
        }
        if !native {
            return Ok(PairedDirectoryAction::WaitForOffer);
        }
    }
    // fit_application_routes can remove the entire carrier entry. A UDP-only
    // record grants no relay route, but it must not cancel the independent
    // request for a fresh, signed invitation from the already paired owner.
    Ok(if native {
        PairedDirectoryAction::RaceNative
    } else {
        PairedDirectoryAction::UseDirectory
    })
}

// Only race read-only selections. Login belongs to the single winner.
async fn paired_selection_or_directory<T>(
    offer: impl std::future::Future<Output = Result<Option<T>>>,
    directory: impl std::future::Future<Output = Result<T>>,
    delay: Duration,
    redundant: impl FnOnce(&T) -> Result<bool>,
) -> Result<T> {
    tokio::pin!(offer, directory);
    tokio::select! {
        biased;
        result = &mut offer => return match result? {
            Some(value) => Ok(value),
            None => directory.await,
        },
        _ = tokio::time::sleep(delay) => {}
    }
    tokio::select! {
        biased;
        result = &mut offer => match result? {
            Some(value) => Ok(value),
            None => directory.await,
        },
        result = &mut directory => match result {
            // A directory result for the very same carrier cannot improve
            // a live selection. Keep its verified fallback until the original
            // offer budget ends. Never mask an invalid invitation.
            Ok(value) if redundant(&value)? => Ok(offer.await?.unwrap_or(value)),
            Ok(value) => Ok(value),
            Err(error) => offer.await?.ok_or(error),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("publication lease elapsed at {0}")]
struct PublicationExpired(&'static str);

// A cold carrier dial is outside the directory's RPC lifetime. Start the
// second clock once, on the first stream, never on a page or a retry.
#[derive(Default)]
struct DirectoryBudget {
    connected_at: std::sync::OnceLock<tokio::time::Instant>,
    relay_verified_at: std::sync::OnceLock<tokio::time::Instant>,
    awaiting_relay_response: std::sync::atomic::AtomicBool,
    lookup_start: Option<tokio::time::Instant>,
    path: std::sync::OnceLock<crate::iroh_transport::IrohPathObserverV1>,
}

impl DirectoryBudget {
    const SLOT: Duration = Duration::from_secs(8);

    // A lost first offer leaves no key hint for the usual read continuation.
    // Allow one fresh authenticated read only on a local timeout, never on a
    // received error. Both attempts must fit the original cold lookup budget.
    fn silent_offer_end(&self, timed_out: bool) -> Option<tokio::time::Instant> {
        let end = self.lookup_start? + Self::SLOT * 2;
        (timed_out
            && self
                .awaiting_relay_response
                .load(std::sync::atomic::Ordering::Relaxed)
            && self.relay_verified_at.get().is_none()
            && tokio::time::Instant::now() < end)
            .then_some(end)
    }

    fn connected(&self) {
        let _ = self.connected_at.set(tokio::time::Instant::now());
    }

    // Only the first authenticated relay flight may spend unused dial time.
    // Never grant time for a queued offer, a missing Finished or another page.
    fn verified_read_end(
        &self,
        dial_end: tokio::time::Instant,
        slot: Duration,
    ) -> Option<tokio::time::Instant> {
        let connected = *self.connected_at.get()?;
        let verified = *self.relay_verified_at.get()?;
        (connected <= dial_end && verified >= connected && verified <= connected + slot)
            .then(|| (verified + slot).min(dial_end + slot))
    }

    fn trace_io(&self, seed: usize, stage: &'static str) {
        if self.lookup_start.is_some() {
            if let Some(path) = self.path.get() {
                path.trace_directory_io(seed, stage);
            }
        }
    }

    fn observe_publication(&self, stream: &CarrierStreamV1<'_>, sequence: u64, seed: usize) {
        if std::env::var_os("NOVOVM_ASAS_TIMING_DIRECTORY").is_some() {
            if let Some(observer) = stream.iroh_path_observer() {
                observer.record_directory_paths(sequence, seed, "connected");
                let _ = self.path.set(observer);
            }
        }
    }

    async fn run<F: std::future::Future>(
        &self,
        work: F,
    ) -> std::result::Result<F::Output, tokio::time::error::Elapsed> {
        let slot = Self::SLOT;
        let dial_end = tokio::time::Instant::now() + slot;
        tokio::pin!(work);
        match tokio::time::timeout_at(dial_end, &mut work).await {
            Ok(value) => Ok(value),
            Err(err) => match self.connected_at.get() {
                Some(connected) if *connected <= dial_end => {
                    let auth_end = *connected + slot;
                    let result = tokio::time::timeout_at(auth_end, &mut work).await;
                    if result.is_err() {
                        if let Some(until) = self.verified_read_end(dial_end, slot) {
                            if until > tokio::time::Instant::now() {
                                return tokio::time::timeout_at(until, work).await;
                            }
                        }
                    }
                    result
                }
                _ => Err(err),
            },
        }
    }
}

// Diagnostics are a closed vocabulary. Do not print transport errors, remote
// disconnect reasons, locator contents, transport keys or device identifiers.
fn lookup_trace(seed: usize, event: &str, elapsed: Duration) {
    if std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1")) {
        eprintln!("ASAS directory {seed} {event} {}", elapsed.as_millis());
    }
}

fn locator_failure(error: &anyhow::Error) -> &'static str {
    use crate::product_directory::ProductDirectoryErrorV1 as E;
    match error.downcast_ref::<E>() {
        Some(E::Expired) => "expired",
        Some(E::NotYetValid) => "future",
        Some(E::InvalidSignature) => "signature",
        Some(E::RelayIdentityMismatch) => "identity",
        _ => "invalid",
    }
}

const PUBLICATION_PAUSE: Duration = Duration::from_secs(5);

// Charge only the interrupted directory's own transport wait to its pause.
// Optional observer work after PUT cannot undo the joint acknowledgement.
fn retry_publication<T>(
    result: &std::result::Result<Result<T>, tokio::time::error::Elapsed>,
    pending_uca: bool,
) -> bool {
    let interrupted = match result {
        Err(_) => true,
        Ok(Err(error)) => is_service_transport_failure(error) || error.is::<PublicationExpired>(),
        Ok(Ok(_)) => false,
    };
    pending_uca && interrupted
}

// Keep the normal batch together, but never make a failed seed wait on a
// different seed's success timer. A retry must not wake a healthy peer early.
#[derive(Clone, Copy)]
enum PublicationSlot {
    Ready,
    Writing,
    Cooling(tokio::time::Instant),
}

async fn wait_for_publication<F>(
    writes: &mut futures_util::stream::FuturesUnordered<F>,
    slots: &mut [PublicationSlot],
) where
    F: std::future::Future<Output = (usize, Option<tokio::time::Instant>)>,
{
    use futures_util::StreamExt;
    use tokio::time::{sleep_until, Instant};
    // No publishable route yet. Address changes still interrupt this wait.
    if writes.is_empty() && slots.iter().all(|s| matches!(s, PublicationSlot::Ready)) {
        tokio::time::sleep(PUBLICATION_PAUSE).await;
        return;
    }
    let mut batch = None;
    loop {
        let due = slots
            .iter()
            .filter_map(|slot| match slot {
                PublicationSlot::Cooling(at) => Some(*at),
                _ => None,
            })
            .min();
        let timer = async {
            match due {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            Some((index, retry_at)) = writes.next(), if !writes.is_empty() => {
                let at = retry_at.unwrap_or_else(|| {
                    *batch.get_or_insert_with(|| Instant::now() + PUBLICATION_PAUSE)
                });
                slots[index] = PublicationSlot::Cooling(at);
            }
            _ = timer => {
                let now = Instant::now();
                for slot in slots.iter_mut() {
                    if matches!(slot, PublicationSlot::Cooling(at) if *at <= now) {
                        *slot = PublicationSlot::Ready;
                    }
                }
                return;
            }
        }
    }
}

// Watch both carriers throughout publication, including slow dials and
// observer sampling. Extending the same mapping must not cancel an RPC.
async fn publication_changed<T, A>(
    renewal: impl std::future::Future<Output = ()>,
    carrier: impl std::future::Future<Output = Result<A>>,
    native: &mut tokio::sync::watch::Receiver<Option<(T, u64)>>,
    advertised: Option<&T>,
) -> Result<bool>
where
    T: PartialEq,
{
    tokio::pin!(renewal, carrier);
    loop {
        tokio::select! {
            changed = &mut carrier => { changed?; return Ok(true); }
            changed = native.changed() => {
                changed?;
                if native.borrow_and_update().as_ref().map(|n| &n.0) != advertised {
                    return Ok(true);
                }
            }
            _ = &mut renewal => return Ok(false),
        }
    }
}

fn notify_mapping(
    last: &std::sync::Mutex<Option<(SocketAddr, u64)>>,
    next: Option<SocketAddr>,
    expires: u64,
    wake: &tokio::sync::Notify,
) {
    let (Ok(mut previous), Ok(now)) = (last.lock(), now_ms()) else {
        return;
    };
    if expires <= now || previous.is_some_and(|(a, until)| Some(a) == next && until >= expires) {
        return;
    }
    let changed =
        previous.as_ref().map(|p| p.0) != next || previous.is_some_and(|(_, until)| until <= now);
    *previous = next.map(|a| (a, expires));
    if changed {
        wake.notify_one();
    }
}

fn observer_cause(error: &anyhow::Error) -> &'static str {
    use crate::iroh_transport::{iroh_stream_failure_kind_v1, IrohStreamFailureKindV1::*};
    if error.is::<PublicReadReferralUnsupported>() {
        return "unsupported";
    }
    let source = error
        .downcast_ref::<DiscoveryServiceTransportFailure>()
        .map_or(error, |failure| &failure.0);
    if is_service_deadline_failure(source) {
        return "carrier-deadline";
    }
    match iroh_stream_failure_kind_v1(source) {
        Some(Connection(_)) => "connection-lost",
        Some(FinishedEarly) => "early-fin",
        Some(Reset) => "reset",
        Some(Stopped) => "stopped",
        Some(Closed) => "closed",
        Some(ZeroRttRejected) => "zero-rtt-rejected",
        None if is_service_transport_failure(error) => "carrier-io",
        None => "unclassified",
    }
}

pub const NATIVE_DISCOVERY_ENTRY: &[u8; 8] = b"NVNETDS1";
const TAG: &[u8; 8] = b"NVDISC01";

#[derive(Debug, thiserror::Error)]
#[error("native discovery domain selection differs")]
pub struct NativeLocatorSelectionMismatch;

/// The existing encrypted domain/instance exchange, shared with node discovery.
pub async fn select_native_locator_domain_v1(
    stream: &mut CarrierStreamV1<'_>,
    channel: &mut BoundSecureChannelV1,
    pins: (u64, [u8; 32], [u8; 32]),
    instance: Option<[u8; 32]>,
) -> Result<[u8; 32]> {
    let mut prefix = TAG.to_vec();
    prefix.extend_from_slice(&pins.0.to_be_bytes());
    prefix.extend_from_slice(&pins.1);
    prefix.extend_from_slice(&pins.2);
    let session = channel.session_id();
    let frame = |payload| {
        NovoRudpTransportFrameV0::new(
            NovoRudpTransportFrameKindV0::Data,
            session,
            0,
            u64::from_be_bytes(*TAG),
            0,
            0,
            payload,
        )
    };
    if let Some(instance) = instance {
        let mut payload = prefix.clone();
        payload.extend_from_slice(&instance);
        stream
            .write_frame(&encode_iroh_envelope_v1(
                &channel.seal_novorudp_frame(&frame(payload))?,
            )?)
            .await?;
    }
    let wire = stream.read_frame().await?;
    let decoded = channel
        .open_novorudp_frame(
            &decode_iroh_envelope_v1(&wire).context(NativeLocatorSelectionMismatch)?,
        )
        .context(NativeLocatorSelectionMismatch)?;
    ensure!(
        decoded == frame(decoded.payload.clone())
            && decoded.payload.len() == prefix.len() + 32
            && decoded.payload.starts_with(&prefix),
        NativeLocatorSelectionMismatch
    );
    let remote: [u8; 32] = decoded.payload[prefix.len()..].try_into()?;
    ensure!(
        remote != [0; 32] && instance.is_none_or(|expected| expected == remote),
        NativeLocatorSelectionMismatch
    );
    if instance.is_none() {
        stream
            .write_frame(&encode_iroh_envelope_v1(
                &channel.seal_novorudp_frame(&decoded)?,
            )?)
            .await?;
    }
    Ok(remote)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeLocatorSeedV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_probe: Option<ObserverProbeV1>,
    /// Release-pinned UCA and UDP probe destination, never a published locator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observer_probe: Option<(String, SocketAddr)>,
    pub transport_key: Vec<u8>,
    pub contact: IrohAddressV1,
}

/// Explicit release-approved bootstrap trust, not a replacement service pin.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeLocatorDiscoveryV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub protocol: [u8; 32],
    pub nameserver: IpAddr,
    pub secondary_nameserver: Option<IpAddr>,
    #[serde(default)]
    pub https_nameservers: Vec<HttpsNameserverV1>,
    pub relays: Vec<String>,
    #[serde(default)]
    pub seeds: Vec<NativeLocatorSeedV1>,
}

// A domain-separated NODE_GET index, never a routable node/UCA locator.
// Only the port travels on the wire. The EIP and device are locally pinned.
const PROBE_CONTEXT: &[u8] = b"novonet.observer.probe.v1";
const PROBE_MS: u64 = 20_000;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObserverProbeV1 {
    pub uca: String,
    pub ip: IpAddr,
    pub ports: [u16; 2],
}

impl ObserverProbeV1 {
    fn position(&self) -> Result<ProofPositionV2> {
        ensure!(
            self.ports[0] >= 1024
                && self.ports[0] <= self.ports[1]
                && crate::endpoint_observation::is_public_observed_endpoint_v2(SocketAddr::new(
                    self.ip,
                    self.ports[0]
                )),
            "invalid pinned probe scope"
        );
        Ok(ProofPositionV2::identity(
            novovm_protocol::uca_number::parse_identity_number(&self.uca)?,
        ))
    }

    fn slot(
        &self,
        pins: (u64, [u8; 32], [u8; 32]),
        key: &[u8],
        instance: [u8; 32],
    ) -> Result<[u8; 32]> {
        let mut hash = Sha256::new();
        hash.update(PROBE_CONTEXT);
        hash.update(native_locator_id_v1(pins).as_bytes());
        hash.update(uca_locator_slot(self.position()?)?);
        hash.update(node_owner_id_v1(key)?);
        hash.update(instance);
        hash.update(self.ip.to_string().as_bytes());
        Ok(hash.finalize().into())
    }

    fn message(&self, slot: [u8; 32], issued: u64, port: u16) -> Result<Vec<u8>> {
        ensure!(
            (self.ports[0]..=self.ports[1]).contains(&port),
            "probe outside pinned range"
        );
        let mut bytes = slot.to_vec();
        bytes.extend_from_slice(&issued.to_be_bytes());
        bytes.extend_from_slice(&port.to_be_bytes());
        Ok(bytes)
    }

    /// Called by the authorized listener only, on its actual bound socket.
    pub fn publish(
        &self,
        pins: (u64, [u8; 32], [u8; 32]),
        identity: &TransportIdentity,
        socket: &std::net::UdpSocket,
        store: &Mutex<RendezvousStoreV1>,
    ) -> Result<()> {
        let bound = socket.local_addr()?;
        ensure!(
            bound.is_ipv4() == self.ip.is_ipv4(),
            "probe family mismatch"
        );
        let instance = store
            .lock()
            .map_err(|_| anyhow::anyhow!("directory lock"))?
            .instance();
        let slot = self.slot(pins, identity.public_key(), instance)?;
        let issued = now_ms()?;
        let mut bytes = bound.port().to_be_bytes().to_vec();
        bytes.extend(identity.sign(&self.message(slot, issued, bound.port())?, PROBE_CONTEXT)?);
        store
            .lock()
            .map_err(|_| anyhow::anyhow!("directory lock"))?
            .put_node_locator_v1(
                slot,
                issued,
                Duration::from_millis(PROBE_MS),
                bytes,
                Instant::now(),
            )?;
        Ok(())
    }

    fn verify(
        &self,
        identity: &TransportIdentity,
        key: &[u8],
        slot: [u8; 32],
        wire: &RendezvousRecordV1,
        now: u64,
    ) -> Result<SocketAddr> {
        let issued = wire.revision;
        ensure!(
            issued <= now && now - issued < PROBE_MS && wire.remaining_ttl_ms > 0,
            "expired or future probe"
        );
        let bytes = &wire.ciphertext;
        let port = u16::from_be_bytes(bytes.get(..2).context("short probe")?.try_into()?);
        identity.verify(
            key,
            &self.message(slot, issued, port)?,
            PROBE_CONTEXT,
            &bytes[2..],
        )?;
        Ok(SocketAddr::new(self.ip, port))
    }
}

impl NativeLocatorSeedV1 {
    async fn read_probe(
        &self,
        client: &mut DiscoveryClient<'_, '_>,
        pins: (u64, [u8; 32], [u8; 32]),
        identity: &TransportIdentity,
        check: &UcaLocatorAuthorityV2,
    ) -> Result<(SocketAddr, u64, u64)> {
        let policy = self.dynamic_probe.as_ref().context("probe scope missing")?;
        ensure!(
            self.observer_probe.is_none() && self.transport_key != identity.public_key(),
            "ambiguous probe"
        );
        let slot = policy.slot(pins, &self.transport_key, client.instance)?;
        let start = now_ms()?;
        let wire = client
            .get_inner(NODE_GET, slot)
            .await?
            .context("no probe")?;
        let addr = policy.verify(identity, &self.transport_key, slot, &wire, now_ms()?)?;
        check(policy.position()?, self.transport_key.clone()).await?;
        let expires = wire
            .revision
            .saturating_add(PROBE_MS)
            .min(start.saturating_add(wire.remaining_ttl_ms));
        ensure!(expires > now_ms()?, "stale probe");
        Ok((addr, wire.revision, expires))
    }
}

// A seed pin or a signed UCA referral with a current device grant is required. A carrier contact is
// never a UDP observation address. Keep evidence in this listener's lifetime.
#[derive(Clone)]
pub(crate) struct ListenerObservers {
    local: SocketAddr,
    pub(crate) pinned: Vec<(String, Vec<u8>, SocketAddr)>,
    probe_versions: Arc<Mutex<std::collections::BTreeMap<Vec<u8>, u64>>>,
    pub(crate) authority: Option<Arc<UcaLocatorAuthorityV2>>,
    entries: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<Vec<u8>, ObserverLease>>>,
}

struct ObserverLease {
    probe_only: bool,
    position: Option<ProofPositionV2>,
    address: SocketAddr,
    sequence: u64,
    expires: u64,
    deadline: std::time::Instant,
}

impl ListenerObservers {
    pub(crate) fn new(local: SocketAddr) -> Self {
        Self {
            local,
            authority: None,
            pinned: Vec::new(),
            probe_versions: Default::default(),
            entries: Default::default(),
        }
    }

    pub(crate) fn select_paired_socket(&mut self, local: SocketAddr) {
        self.local = local;
    }

    pub(crate) fn peers(&self) -> Vec<crate::novorudp::endpoint::NativePeer> {
        self.sources(false)
    }

    pub(crate) fn sources(
        &self,
        include_probes: bool,
    ) -> Vec<crate::novorudp::endpoint::NativePeer> {
        let (Ok(now), Ok(entries)) = (now_ms(), self.entries.lock()) else {
            return vec![];
        };
        let instant = std::time::Instant::now();
        let mut ips = std::collections::BTreeSet::new();
        let mut owners = std::collections::BTreeSet::new();
        entries
            .iter()
            .filter(|(_, e)| !e.probe_only)
            .chain(
                entries
                    .iter()
                    .filter(|(_, e)| include_probes && e.probe_only),
            )
            .filter(|(_, e)| {
                e.expires > now
                    && e.deadline > instant
                    && !ips.contains(&e.address.ip())
                    && e.position.is_none_or(|position| owners.insert(position))
                    && ips.insert(e.address.ip())
            })
            .take(2)
            .map(|(key, e)| crate::novorudp::endpoint::NativePeer {
                key: key.clone(),
                address: e.address,
            })
            .collect()
    }

    // Called only after an authenticated seed has returned its own verified
    // carrier-only locator. The hint cannot be used for traffic or referrals.
    async fn probe_seed(&self, seed: &NativeLocatorSeedV1, expires: u64) -> Result<()> {
        let Some((number, address)) = &seed.observer_probe else {
            return Ok(());
        };
        self.probe_device(number, &seed.transport_key, address, expires)
            .await
    }

    async fn probe_device(
        &self,
        number: &str,
        key: &[u8],
        address: &SocketAddr,
        expires: u64,
    ) -> Result<()> {
        let Some(check) = &self.authority else {
            return Ok(());
        };
        ensure!(
            key.len() == MLDSA65_PUBLIC_KEY_BYTES && key.iter().any(|b| *b != 0),
            "invalid probe key"
        );
        ensure!(
            address.is_ipv4() == self.local.is_ipv4()
                && address.ip() != self.local.ip()
                && crate::endpoint_observation::is_public_observed_endpoint_v2(*address),
            "invalid observation probe"
        );
        let id =
            ProofPositionV2::identity(novovm_protocol::uca_number::parse_identity_number(number)?);
        check(id, key.to_vec()).await?;
        let now = now_ms()?;
        let lifetime = expires.saturating_sub(now).min(30_000);
        ensure!(lifetime > 0, "expired bootstrap hint");
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| anyhow::anyhow!("observer lock"))?;
        if entries.get(key).is_some_and(|entry| {
            !entry.probe_only && entry.expires > now && entry.deadline > Instant::now()
        }) {
            return Ok(());
        }
        entries.insert(
            key.to_vec(),
            ObserverLease {
                probe_only: true,
                position: Some(id),
                address: *address,
                sequence: 0,
                expires: now + lifetime,
                deadline: Instant::now() + Duration::from_millis(lifetime),
            },
        );
        Ok(())
    }

    fn accept(&self, record: PeerSignedRelayRecordV1, expires: u64) -> Result<&'static str> {
        self.insert(record, expires, None)
    }

    // The same authenticated socket answers challenges for both canonical
    // mailbox and chain locators. Never substitute an Iroh contact address.
    fn socket(record: &PeerSignedRelayRecordV1) -> Result<Option<SocketAddr>> {
        if let Some(address) = super::node_locator::observation_address(record)? {
            return Ok(Some(address));
        }
        if let Some(route) = NativeMailboxEndpointV7::from_record(record)? {
            return Ok(Some(route.address));
        }
        if NativeCarrierMailboxEndpointV8::from_record(record)?.is_some() {
            return Ok(None);
        }
        super::native_chain_query_address(record)
    }

    async fn accept_referral(
        &self,
        position: ProofPositionV2,
        record: PeerSignedRelayRecordV1,
        expires: u64,
    ) -> Result<&'static str> {
        let Some(check) = &self.authority else {
            return Ok(match Self::socket(&record)? {
                None => "no-native",
                Some(udp) if udp.is_ipv4() != self.local.is_ipv4() => "family-mismatch",
                Some(_) => "requires-current-device-grant",
            });
        };
        if check(position, record.relay_public_key.clone())
            .await
            .is_err()
        {
            return Ok("grant-unavailable");
        }
        self.insert(record, expires, Some(position))
    }

    // Recheck on directory maintenance, never perform authority I/O in UDP poll.
    async fn refresh_grants(&self) {
        let Some(check) = &self.authority else { return };
        let pending = {
            let Ok(mut entries) = self.entries.lock() else {
                return;
            };
            entries.retain(|_, e| e.deadline > Instant::now());
            entries
                .iter()
                .filter_map(|(key, lease)| Some((key.clone(), lease.position?)))
                .collect::<Vec<_>>()
        };
        for (key, position) in pending {
            if check(position, key.clone()).await.is_err() {
                if let Ok(mut entries) = self.entries.lock() {
                    entries.remove(&key);
                }
            }
        }

        // Independent pins can bootstrap an observation without a live directory
        // lease. Only use them for signed challenges on the listener socket.
        for (number, key, addr) in &self.pinned {
            let Ok(now) = now_ms() else { return };
            let fresh = self.entries.lock().is_ok_and(|entries| {
                entries.get(key).is_some_and(|e| {
                    e.expires > now + 10_000
                        && e.deadline > Instant::now() + Duration::from_secs(10)
                })
            });
            if !fresh {
                let ok = self
                    .probe_device(number, key, addr, now.saturating_add(30_000))
                    .await
                    .is_ok();
                crate::native_application::timing::record(
                    "observer",
                    format_args!("pinned_grant={ok} sources={}", self.sources(true).len()),
                );
            }
        }
    }

    fn insert(
        &self,
        record: PeerSignedRelayRecordV1,
        expires: u64,
        position: Option<ProofPositionV2>,
    ) -> Result<&'static str> {
        let now = now_ms()?;
        let lifetime = expires.min(record.expires_at_ms).saturating_sub(now);
        ensure!(lifetime > 0, "expired observer locator");
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| anyhow::anyhow!("observer lock"))?;
        let key = record.relay_public_key.clone();
        if let Some(old) = entries
            .get(&key)
            .filter(|e| !e.probe_only && e.expires > now && e.deadline > Instant::now())
        {
            if old.position == position && old.sequence >= record.sequence {
                return Ok("unchanged");
            }
            // A carrier-only seed record must not erase a distinct UCA lease.
            // Their sequence counters belong to different signed namespaces.
            if old.position != position {
                return Ok("already-selected");
            }
        }
        let address = Self::socket(&record)?;
        if let Some(position) = position {
            if entries.iter().any(|(other, e)| {
                other != &key
                    && !e.probe_only
                    && Some(e.address.ip()) == address.map(|a| a.ip())
                    && e.expires > now
                    && e.deadline > Instant::now()
            }) {
                return Ok("same-ip");
            }
            // Concurrent seeds may refer the same UCA through different devices.
            if entries.iter().any(|(other, e)| {
                other != &key
                    && !e.probe_only
                    && e.position == Some(position)
                    && e.expires > now
                    && e.deadline > Instant::now()
            }) {
                return Ok("same-owner");
            }
            if !entries.get(&key).is_some_and(|entry| !entry.probe_only)
                && entries
                    .values()
                    .filter(|e| !e.probe_only && e.position.is_some())
                    .count()
                    >= 2
            {
                return Ok("full");
            }
        }
        // A carrier refresh must not erase a newer, independently signed
        // probe before its replacement has passed verification.
        if address.is_none()
            && entries.get(&key).is_some_and(|e| {
                e.probe_only && (e.sequence > 0 || self.pinned.iter().any(|(_, k, _)| k == &key))
            })
        {
            return Ok("no-native");
        }
        entries.remove(&key);
        let Some(address) = address else {
            return Ok("no-native");
        };
        if address.is_ipv4() != self.local.is_ipv4() {
            return Ok("family-mismatch");
        }
        if address.ip() == self.local.ip()
            || !crate::endpoint_observation::is_public_observed_endpoint_v2(address)
        {
            return Ok("ineligible");
        }
        entries.insert(
            key,
            ObserverLease {
                probe_only: false,
                position,
                address,
                sequence: record.sequence,
                expires: now + lifetime,
                deadline: std::time::Instant::now() + Duration::from_millis(lifetime),
            },
        );
        Ok("eligible")
    }
}

impl NativeLocatorDiscoveryV1 {
    /// Import public dial hints from a separately pinned installation. A saved
    /// account still owns the seed identities, relay policy and service trust.
    /// Ignore bootstrap locators here: they may already have expired.
    pub fn fill_installed_seed_routes(&mut self, bytes: &[u8], sha256: &str) -> Result<usize> {
        #[derive(Deserialize)]
        struct Routes {
            chain_id: u64,
            genesis: [u8; 32],
            protocol: [u8; 32],
            #[serde(default)]
            nameserver: Option<IpAddr>,
            #[serde(default)]
            https_nameservers: Vec<HttpsNameserverV1>,
            #[serde(default)]
            relays: Vec<String>,
            seeds: Vec<Seed>,
            #[serde(default)]
            discovery_peers: Vec<Seed>,
        }
        #[derive(Deserialize)]
        struct Seed {
            transport_key: Vec<u8>,
            contact: IrohAddressV1,
        }
        ensure!(
            bytes.len() <= 1024 * 1024 && format!("{:x}", Sha256::digest(bytes)) == sha256,
            "installed directory pin mismatch"
        );
        let routes: Routes = serde_json::from_slice(bytes)?;
        ensure!(
            self.pins() == (routes.chain_id, routes.genesis, routes.protocol)
                && (1..=8).contains(&routes.seeds.len()),
            "installed discovery domain mismatch"
        );
        self.validate_application_transport()?;
        if self.seeds.is_empty() {
            // Respect an explicit paired-only deployment.
            return Ok(0);
        }
        let mut updated = self.clone();
        let mut filled = 0;
        let mut matched = std::collections::BTreeSet::new();
        for seed in &mut updated.seeds {
            let mut matches = routes.seeds.iter().filter(|entry| {
                entry.transport_key == seed.transport_key
                    && entry.contact.endpoint_key == seed.contact.endpoint_key
            });
            let Some(entry) = matches.next() else {
                continue;
            };
            ensure!(matches.next().is_none(), "ambiguous installed seed");
            matched.insert(entry.contact.endpoint_key);
            if !seed.contact.direct.is_empty() {
                continue;
            }
            let direct = &entry.contact.direct;
            if direct.is_empty() {
                continue;
            }
            ensure!(
                direct
                    .iter()
                    .copied()
                    .all(crate::endpoint_observation::is_public_observed_endpoint_v2),
                "nonpublic installed seed"
            );
            seed.contact.direct.clone_from(direct);
            filled += 1;
        }
        // A paired account can outlive the installer that created it. Allow
        // the pinned bundle to add HTTPS on its existing public DNS address
        // only. Never import a new resolver, change a custom policy, or learn
        // a resolver from the network. This upgrade is in memory only.
        if updated.https_nameservers.is_empty()
            && !routes.https_nameservers.is_empty()
            && matched.len() == updated.seeds.len()
            && routes.seeds.len() == matched.len()
            && routes.relays == updated.relays
            && routes.nameserver == Some(updated.nameserver)
            && crate::endpoint_observation::is_public_observed_endpoint_v2(SocketAddr::new(
                updated.nameserver,
                443,
            ))
        {
            updated.https_nameservers = routes
                .https_nameservers
                .into_iter()
                .filter(|dns| dns.address == updated.nameserver)
                .collect();
        }
        // Only the pinned installed profile can supply additional introducers.
        // A custom domain, bootstrap set or relay policy stays independent.
        if matched.len() == updated.seeds.len()
            && routes.seeds.len() == matched.len()
            && routes.relays == updated.relays
            && routes.nameserver == Some(updated.nameserver)
        {
            for peer in &routes.discovery_peers {
                ensure!(
                    peer.contact
                        .direct
                        .iter()
                        .copied()
                        .all(crate::endpoint_observation::is_public_observed_endpoint_v2),
                    "nonpublic installed discovery peer"
                );
            }
            filled += updated.include_discovery_peers(
                routes.discovery_peers.into_iter().map(|p| (p.transport_key, p.contact)),
            )?;
        }
        updated.validate()?;
        *self = updated;
        Ok(filled)
    }

    /// Include independent lookup contacts from an authenticated local profile.
    /// They carry no observer role or authority to attest a UCA binding.
    pub fn include_discovery_peers(
        &mut self,
        peers: impl IntoIterator<Item = (Vec<u8>, IrohAddressV1)>,
    ) -> Result<usize> {
        let mut next = self.clone();
        for (transport_key, contact) in peers {
            if let Some(existing) = next.seeds.iter().find(|s| {
                s.transport_key == transport_key || s.contact.endpoint_key == contact.endpoint_key
            }) {
                ensure!(
                    existing.transport_key == transport_key
                        && existing.contact.endpoint_key == contact.endpoint_key,
                    "conflicting discovery peer pins"
                );
                continue;
            }
            ensure!(next.seeds.len() < 8, "too many directory contacts");
            next.seeds.push(NativeLocatorSeedV1 {
                transport_key,
                contact,
                dynamic_probe: None,
                observer_probe: None,
            });
        }
        next.validate_application_transport()?;
        let added = next.seeds.len() - self.seeds.len();
        *self = next;
        Ok(added)
    }

    pub fn pins(&self) -> (u64, [u8; 32], [u8; 32]) {
        (self.chain_id, self.genesis, self.protocol)
    }
    /// A directory read/write needs an actual target. A pre-existing
    /// authenticated pairing can negotiate a fresh offer without any directory.
    pub fn validate(&self) -> Result<()> {
        self.validate_application_transport()?;
        ensure!(!self.seeds.is_empty(), "no directory contact configured");
        Ok(())
    }

    /// Domain, relay and per-contact checks remain mandatory even if a
    /// deployment only uses authenticated cache and pairing for rendezvous.
    pub fn validate_application_transport(&self) -> Result<()> {
        ensure!(
            self.chain_id != 0
                && self.genesis != [0; 32]
                && self.protocol != [0; 32]
                && self.seeds.len() <= 8
                && !self.relays.is_empty(),
            "invalid native discovery domain or transport policy"
        );
        for seed in &self.seeds {
            ensure!(
                seed.transport_key.len() == MLDSA65_PUBLIC_KEY_BYTES
                    && seed.transport_key.iter().any(|b| *b != 0),
                "native discovery seed key required"
            );
            if let Some(policy) = &seed.dynamic_probe {
                policy.position()?;
                ensure!(
                    seed.observer_probe.is_none(),
                    "conflicting observation policies"
                );
            }
            IrohServiceEndpointV1::validate_address(&seed.contact)?;
            ensure!(
                seed.contact
                    .relays
                    .iter()
                    .all(|r| approved_read_relay(&self.relays, r)),
                "bootstrap relay is not release-approved"
            );
        }
        self.carrier_config()?;
        Ok(())
    }
    pub async fn query_observer_probe(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        check: &UcaLocatorAuthorityV2,
    ) -> Result<(SocketAddr, u64, u64)> {
        let [seed] = self.seeds.as_slice() else {
            anyhow::bail!("one pinned witness required")
        };
        let (mut stream, channel, instance) = self
            .open_directory(scope, identity, seed, None, None)
            .await?;
        let mut client =
            DiscoveryClient::from_authenticated_node_locators_v1(&mut stream, channel, instance)?;
        let hint = seed
            .read_probe(&mut client, self.pins(), identity, check)
            .await?;
        let _ = tokio::time::timeout(Duration::from_millis(250), client.close()).await;
        Ok(hint)
    }
    pub fn carrier_config(&self) -> Result<IrohConfigV1> {
        let config = IrohConfigV1::new(&self.relays, self.nameserver)?
            .with_https_nameservers(&self.https_nameservers)?;
        match self.secondary_nameserver {
            Some(address) => config.with_secondary_nameserver(address),
            None => Ok(config),
        }
    }
    fn publication_routes(
        &self,
        mut carrier: IrohServiceEndpointV1,
        native: Option<(NativeMailboxEndpointV7, u64)>,
        now: u64,
    ) -> Result<(Vec<crate::product_directory::RelayEndpointV1>, u64)> {
        carrier.address.direct.clear();
        carrier
            .address
            .relays
            .retain(|relay| approved_read_relay(&self.relays, relay));
        let mut routes = Vec::new();
        if !carrier.address.relays.is_empty() {
            routes.push(NativeCarrierMailboxEndpointV8 { iroh: carrier }.endpoint()?);
        }
        let mut expires = now
            .checked_add(30_000)
            .context("discovery lease overflow")?;
        if let Some((route, until)) = native {
            if until > now
                && crate::endpoint_observation::is_public_observed_endpoint_v2(route.address)
            {
                routes.push(route.endpoint()?);
                expires = expires.min(until);
            }
        }
        Ok((routes, expires))
    }
    async fn open_directory<'scope>(
        &self,
        scope: &'scope IrohScopeV1,
        identity: &TransportIdentity,
        seed: &NativeLocatorSeedV1,
        sequence: Option<u64>,
        budget: Option<&DirectoryBudget>,
    ) -> Result<(CarrierStreamV1<'scope>, BoundSecureChannelV1, [u8; 32])> {
        let index = self
            .seeds
            .iter()
            .position(|s| std::ptr::eq(s, seed))
            .map_or(0, |i| i + 1);
        let phase = |stage| {
            if let Some(sequence) = sequence {
                crate::native_application::timing::record(
                    "locator",
                    format_args!("publish sequence={sequence} phase={stage} seed={index}"),
                );
            }
        };
        // Only emit bounded facts. Do not expose peer addresses, errors or credentials.
        let started = budget
            .and_then(|b| b.lookup_start)
            .unwrap_or_else(tokio::time::Instant::now);
        let failure = |step: &str, error: &anyhow::Error| {
            use crate::iroh_transport::{
                IrohConnectRefusedV1, IrohConnectUnavailableV1, IrohConnectionCapacityV1,
            };
            if sequence.is_some()
                || std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref()
                    != Some(std::ffi::OsStr::new("1"))
            {
                return;
            }
            let cause = if error.is::<IrohConnectRefusedV1>() {
                "refused"
            } else if error.is::<IrohConnectUnavailableV1>() {
                "unavailable"
            } else if error.is::<IrohConnectionCapacityV1>() {
                "capacity"
            } else if error.is::<NativeLocatorSelectionMismatch>() {
                "domain-mismatch"
            } else {
                observer_cause(error)
            };
            eprintln!(
                "ASAS directory-open {index} {step} {cause} {}",
                started.elapsed().as_millis()
            );
        };
        let dial = std::sync::Mutex::new("dial");
        phase("dial");
        let mut stream: CarrierStreamV1<'_> = scope
            .connect_observed(&seed.contact, |progress| {
                use crate::iroh_transport::IrohConnectProgressV1::*;
                if sequence.is_none() {
                    let step = match progress {
                        DialStarted => "address",
                        AddressReady => "quic",
                        QuicReady => "stream",
                        _ => return,
                    };
                    if let Ok(mut current) = dial.lock() {
                        *current = step;
                    }
                    return;
                }
                if let Some(sequence) = sequence {
                    crate::native_application::timing::record(
                        "locator",
                        format_args!("publish sequence={sequence} dial={progress:?} seed={index}"),
                    );
                }
            })
            .await
            .inspect_err(|error| {
                failure(dial.lock().map(|step| *step).unwrap_or("dial"), error);
            })?
            .into();
        if let Some(budget) = budget {
            budget.connected();
            if sequence.is_none() {
                lookup_trace(index, "uca-stream", started.elapsed());
                if std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref()
                    == Some(std::ffi::OsStr::new("1"))
                {
                    if let Some(path) = stream.iroh_path_observer() {
                        let _ = budget.path.set(path);
                        budget.trace_io(index, "connected");
                    }
                }
            }
        }
        phase("connected");
        if let Some(sequence) = sequence {
            if let Some(budget) = budget {
                budget.observe_publication(&stream, sequence, index);
            }
        }
        stream
            .write_frame(NATIVE_DISCOVERY_ENTRY)
            .await
            .inspect_err(|e| failure("entry", e))?;
        phase("authenticating");
        let trace_tag = std::sync::OnceLock::new();
        let tracing = if sequence.is_some() {
            std::env::var_os("NOVOVM_ASAS_TIMING_DIRECTORY").is_some()
        } else {
            std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1"))
        };
        let mut channel = authenticate_bound_session_inner(
            &mut stream,
            identity,
            seed.transport_key.clone(),
            true,
            &mut HandshakeReplayCacheV1::new(8),
            &mut |stage, path| {
                if let Some(tag) = trace_tag
                    .get()
                    .filter(|_| stage == crate::bound_session::BoundSessionStage::OfferWritten)
                {
                    if let Some(sequence) = sequence {
                        crate::native_application::timing::record(
                            "locator-auth",
                            format_args!(
                                "publish sequence={sequence} seed={index} session={tag:016x}"
                            ),
                        );
                    } else {
                        eprintln!("ASAS directory-tag {index} session={tag:016x} path={path}");
                    }
                }
                // Record progress before the next await: a deadline drops this future.
                // Keep high-frequency diagnostics out of the renewal history.
                if let Some(sequence) = sequence {
                    let route = match path {
                        "direct" => "direct",
                        "relay" => "relay",
                        _ => "unknown",
                    };
                    crate::native_application::timing::record(
                        "locator-auth",
                        format_args!(
                            "publish sequence={sequence} seed={index} step={} path={route}",
                            stage.as_str()
                        ),
                    );
                } else if let Some(budget) = budget {
                    use crate::bound_session::BoundSessionStage::*;
                    budget.awaiting_relay_response.store(
                        stage == OfferWritten && path == "relay",
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    // Record completed local steps even when the next await times out.
                    let step = match stage {
                        OfferWritten => "uca-offer-written",
                        ResponseVerified => "uca-response-verified",
                        FinishedWritten => "uca-finished-written",
                        FinishedVerified => "uca-finished-verified",
                        OfferVerified | ResponseWritten => return Ok(()),
                    };
                    lookup_trace(index, step, started.elapsed());
                }
                Ok(())
            },
            tracing.then_some(&trace_tag),
        )
        .await
        .inspect_err(|e| {
            use crate::bound_session::BoundSessionError::*;
            match e {
                Transport(source) => failure("auth-io", source),
                Authentication(source) => failure("auth-proof", source),
                Local(source) => failure("auth-local", source),
            }
        })?;
        if let Some(budget) = budget {
            if budget.lookup_start.is_some() && stream.selected_path()? == "relay" {
                let _ = budget.relay_verified_at.set(tokio::time::Instant::now());
            }
        }
        phase("domain");
        let instance =
            select_native_locator_domain_v1(&mut stream, &mut channel, self.pins(), None)
                .await
                .inspect_err(|e| failure("domain", e))?;
        Ok((stream, channel, instance))
    }

    // Number resolution and pinned service dialing use distinct signed domains.
    // Reuse one lease and one signature per domain across all directory seeds.
    fn service_pin_wire(
        &self,
        identity: &TransportIdentity,
        mut routes: Vec<crate::product_directory::RelayEndpointV1>,
        now: u64,
        expires: u64,
        sequence: u64,
    ) -> Result<Vec<u8>> {
        super::node_locator::fit_application_routes(&mut routes, false)?;
        let pinned = sign_relay_record_v1(
            identity,
            native_locator_id_v1(self.pins()),
            routes,
            now,
            expires,
            sequence,
        )?;
        encode_node_locator_v1(&pinned, self.pins())
    }

    #[allow(clippy::too_many_arguments)]
    async fn exchange(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        seed: &NativeLocatorSeedV1,
        target: Option<(&[u8], Option<&std::sync::atomic::AtomicBool>)>,
        publication: Option<&PeerSignedRelayRecordV1>,
        observers: Option<&ListenerObservers>,
        indexed: Option<(ProofPositionV2, &[u8])>,
        on_progress: Option<&(dyn Fn() + Sync)>,
        budget: Option<&DirectoryBudget>,
    ) -> Result<Option<PeerSignedRelayRecordV1>> {
        let seed_index = self
            .seeds
            .iter()
            .position(|s| std::ptr::eq(s, seed))
            .map_or(0, |i| i + 1);
        let opened = tokio::time::Instant::now();
        let (mut stream, channel, instance) = self
            .open_directory(
                scope,
                identity,
                seed,
                publication.map(|record| record.sequence),
                budget,
            )
            .await
            .inspect_err(|_| {
                if target.is_some() {
                    lookup_trace(seed_index, "open", opened.elapsed());
                }
            })?;
        let mut client =
            DiscoveryClient::from_authenticated_node_locators_v1(&mut stream, channel, instance)?;
        if let Some(record) = publication {
            crate::native_application::timing::record(
                "locator",
                format_args!(
                    "publish sequence={} phase=put seed={seed_index}",
                    record.sequence
                ),
            );
            if let Some((address, pinned)) = indexed {
                let ttl = record.expires_at_ms.saturating_sub(now_ms()?).min(30_000);
                ensure!(ttl > 0, PublicationExpired("before-uca"));
                client
                    .put_uca_locator_v2(
                        address,
                        record.sequence,
                        ttl.try_into()?,
                        encode_uca_node_locator_v2(record, self.pins(), address)?,
                    )
                    .await?;
                // A later mirror timeout must not hide the confirmed number write.
                // Only the existing joint receipt below can notify the listener.
                crate::native_application::timing::record(
                    "locator",
                    format_args!(
                        "publish sequence={} phase=uca_ack seed={seed_index}",
                        record.sequence
                    ),
                );
                // Only mirror a UCA publication after this same directory acknowledged it.
                let remaining = record.expires_at_ms.saturating_sub(now_ms()?).min(ttl);
                ensure!(remaining > 0, PublicationExpired("after-uca"));
                client
                    .put_node_locator_v1(record.sequence, remaining.try_into()?, pinned.to_vec())
                    .await?;
            } else {
                client
                    .put_node_locator_v1(
                        record.sequence,
                        30_000,
                        encode_node_locator_v1(record, self.pins())?,
                    )
                    .await?;
            }
            if let Some(ack) = on_progress {
                ack();
            }
            crate::native_application::timing::record(
                "locator",
                format_args!(
                    "publish sequence={} phase=put_ack seed={seed_index}",
                    record.sequence
                ),
            );
        }
        // Optional NODE_GET on the already authenticated publication stream.
        // No new dial, timer loop or external source of transport keys. A
        // failed/legacy read cannot undo an acknowledged publication.
        if let (Some(pool), Some(record)) = (observers, publication) {
            let deadline = opened + Duration::from_millis(7900);
            let read = async {
                let key = &seed.transport_key;
                ensure!(key != identity.public_key(), "self observation");
                let requested = now_ms()?;
                let Some(wire) = client.get_node_locator_v1(key).await? else {
                    return Ok("missing");
                };
                let locator = decode_node_locator_v1(
                    &wire.ciphertext,
                    key,
                    self.pins(),
                    now_ms()?,
                    identity,
                )?;
                ensure!(
                    locator.sequence == wire.revision,
                    "observer revision differs"
                );
                let expiry = locator
                    .expires_at_ms
                    .min(requested.saturating_add(wire.remaining_ttl_ms));
                if let (Some(policy), Some(check)) =
                    (&seed.dynamic_probe, pool.authority.as_deref())
                {
                    if ListenerObservers::socket(&locator)?.is_none() {
                        // Keep probe versions separate from signed locator sequence numbers.
                        // A failed lookup cannot fall through to a fixed port.
                        let status = pool.accept(locator, expiry)?;
                        if status != "no-native" {
                            return Ok(status);
                        }
                        let Ok((address, revision, until)) = seed
                            .read_probe(&mut client, self.pins(), identity, check)
                            .await
                        else {
                            return Ok("probe-unavailable");
                        };
                        let now = now_ms()?;
                        let expires = until.min(expiry);
                        ensure!(
                            address.ip() != pool.local.ip()
                                && address.is_ipv4() == pool.local.is_ipv4()
                                && expires > now,
                            "invalid local probe"
                        );
                        let mut versions = pool
                            .probe_versions
                            .lock()
                            .map_err(|_| anyhow::anyhow!("probe versions"))?;
                        let previous = versions.entry(key.clone()).or_default();
                        ensure!(revision >= *previous, "older probe");
                        let mut entries = pool
                            .entries
                            .lock()
                            .map_err(|_| anyhow::anyhow!("observer lock"))?;
                        if entries.get(key).is_some_and(|e| !e.probe_only) {
                            return Ok("already-selected");
                        }
                        *previous = revision;
                        entries.insert(
                            key.clone(),
                            ObserverLease {
                                probe_only: true,
                                position: Some(policy.position()?),
                                address,
                                sequence: revision,
                                expires,
                                deadline: Instant::now() + Duration::from_millis(expires - now),
                            },
                        );
                        return Ok("probe-only");
                    }
                }
                let result = pool.accept(locator, expiry)?;
                if result == "no-native" {
                    // An optional hint is independent of the authenticated
                    // referral RPC. Never admit a failed hint or skip that RPC.
                    if let Err(error) = pool.probe_seed(seed, expiry).await {
                        crate::native_application::timing::record(
                            "observer",
                            format_args!("probe=unavailable cause={}", observer_cause(&error)),
                        );
                        return Ok("probe-unavailable");
                    }
                }
                Ok(result)
            };
            let result = tokio::time::timeout_at(deadline, read).await;
            let (outcome, cause) = match &result {
                Ok(Ok(status)) => (*status, "ok"),
                Ok(Err(error)) => ("unavailable", observer_cause(error)),
                Err(_) => ("timeout", "local-deadline"),
            };
            let seed_index = self
                .seeds
                .iter()
                .position(|s| std::ptr::eq(s, seed))
                .map_or(0, |i| i + 1);
            crate::native_application::timing::record("observer",
                format_args!("publication={} source={outcome} eligible={} seed={seed_index} rpc={} cause={cause} elapsed_ms={}",
                    record.sequence, pool.peers().len(), client.rpc_phase, opened.elapsed().as_millis()));
            if matches!(result, Ok(Ok(_))) {
                let diagnostics_until = std::env::var("NOVOVM_ASAS_TIMING_UNTIL")
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or_default();
                if (pool.authority.is_some() || record.sequence < diagnostics_until)
                    // A seed with a selected UCA lease can rotate its UDP
                    // mapping before expiry. Refresh on this existing stream.
                    && (pool.peers().len() < 2 || outcome == "already-selected")
                {
                    // A referral is only a hint. Verify this exact UCA and key at
                    // the local finalized head before admitting it as a source.
                    let local_position = indexed.map(|(position, _)| position);
                    let mut stage = "sample";
                    let sample = async {
                        let Some((address, key)) = client.sample_observation_provider_v1().await?
                        else {
                            return Ok::<_, anyhow::Error>("none");
                        };
                        if Some(address) == local_position || key == identity.public_key() {
                            return Ok("self");
                        }
                        stage = "uca-get";
                        let requested = now_ms()?;
                        let Some(wire) = client.get_uca_locator_v2(address, &key).await? else {
                            return Ok("missing");
                        };
                        stage = "verify-locator";
                        let candidate = decode_uca_node_locator_v2(
                            &wire.ciphertext,
                            &key,
                            self.pins(),
                            address,
                            now_ms()?,
                            identity,
                        )?;
                        ensure!(
                            candidate.sequence == wire.revision
                                && now_ms()? < requested.saturating_add(wire.remaining_ttl_ms),
                            "observer referral expired or superseded"
                        );
                        stage = "admit";
                        pool.accept_referral(
                            address,
                            candidate,
                            requested.saturating_add(wire.remaining_ttl_ms),
                        )
                        .await
                    };
                    let started = tokio::time::Instant::now();
                    let budget_ms = deadline.saturating_duration_since(started).as_millis();
                    let (referral, cause) = match tokio::time::timeout_at(deadline, sample).await {
                        Ok(Ok(status)) => (status, "ok"),
                        Ok(Err(e)) if e.is::<PublicReadReferralUnsupported>() => {
                            ("unsupported", "unsupported")
                        }
                        Ok(Err(e)) => ("unavailable", observer_cause(&e)),
                        Err(_) => ("timeout", "local-deadline"),
                    };
                    crate::native_application::timing::record("observer",
                        format_args!("publication={} referral={referral} stage={stage} eligible={} seed={seed_index} rpc={} cause={cause} budget_ms={budget_ms} elapsed_ms={}",
                            record.sequence, pool.peers().len(), client.rpc_phase, started.elapsed().as_millis()));
                }
                let _ = tokio::time::timeout_at(
                    deadline.min(tokio::time::Instant::now() + Duration::from_millis(250)),
                    client.close(),
                )
                .await;
            }
            return Ok(None);
        }
        let found = if let Some((key, recovering)) = target {
            if let Some(authenticated) = on_progress {
                authenticated();
            }
            lookup_trace(seed_index, "opened", opened.elapsed());
            let sent = tokio::time::Instant::now();
            let read_error = |_: &anyhow::Error| lookup_trace(seed_index, "read", opened.elapsed());
            let mut reply = client
                .get_node_locator_v1(key)
                .await
                .inspect_err(read_error)?;
            // A listener may still be publishing after a move. Reuse this
            // authenticated stream on MISSING only, inside the original deadline.
            if let Some(first) = recovering.filter(|_| reply.is_none()) {
                lookup_trace(seed_index, "missing", opened.elapsed());
                // Stagger the two existing reads. Keep a publication grace period
                // on the other seed (or the sole seed), not on every stream.
                if self.seeds.len() == 1 || first.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tokio::time::sleep(sent.elapsed()).await;
                }
                reply = client
                    .get_node_locator_v1(key)
                    .await
                    .inspect_err(read_error)?;
            }
            if let Some(record) = reply {
                let decode = || -> Result<_> {
                    decode_node_locator_v1(
                        &record.ciphertext,
                        key,
                        self.pins(),
                        now_ms()?,
                        identity,
                    )
                    .inspect_err(|err| {
                        lookup_trace(seed_index, locator_failure(err), opened.elapsed())
                    })
                };
                let decoded = decode();
                if recovering.is_some()
                    && decoded.as_ref().is_err_and(|err| {
                        matches!(
                            err.downcast_ref::<crate::product_directory::ProductDirectoryErrorV1>(),
                            Some(crate::product_directory::ProductDirectoryErrorV1::NotYetValid)
                        )
                    })
                {
                    // A freshly signed locator can arrive slightly before local time.
                    // Stay inside the same deadline and race the other seed. Verify
                    // the entire record again with actual wall time, never skew it.
                    if let Some(wait) =
                        node_locator::issuance_wait(&record.ciphertext, now_ms()?, sent.elapsed())
                    {
                        tokio::time::sleep(wait).await;
                        Some(decode()?)
                    } else {
                        Some(decoded?)
                    }
                } else {
                    Some(decoded?)
                }
            } else {
                None
            }
        } else {
            None
        };
        // MISSING is already authenticated. Bound its close just like a hit.
        finish_verified_locator_lookup(client.close()).await?;
        Ok(found)
    }
    /// Re-run for each new connection; cached IPs never replace the target key.
    pub async fn lookup(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        target: &[u8],
    ) -> Result<PeerSignedRelayRecordV1> {
        self.lookup_service(scope, identity, target, false).await
    }

    /// Only recovery after a silent peer may retry a missing publication.
    pub async fn lookup_service(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        target: &[u8],
        recovering: bool,
    ) -> Result<PeerSignedRelayRecordV1> {
        self.lookup_matching(scope, identity, target, recovering, |record| {
            self.validate_service_routes(record).map(|()| true)
        })
        .await
    }

    /// Resolve a signed node-query route for an already trusted validator key.
    pub async fn lookup_chain_query(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        target: &[u8],
    ) -> Result<SocketAddr> {
        let record = self
            .lookup_matching(scope, identity, target, false, |record| {
                Ok(
                    super::native_chain_query_address(record)
                        .is_ok_and(|address| address.is_some()),
                )
            })
            .await?;
        super::native_chain_query_address(&record)?.context("signed native query address missing")
    }

    /// A pinned validator uses the chain-query carrier, not the ASAS mailbox.
    pub async fn lookup_original_chain_carrier(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        target: &[u8],
    ) -> Result<PeerSignedRelayRecordV1> {
        use futures_util::{stream::FuturesUnordered, StreamExt};
        self.validate()?;
        ensure!(
            target.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "pinned validator transport key required"
        );
        let mut readers = self
            .seeds
            .iter()
            .map(|seed| {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    self.exchange(
                        scope,
                        identity,
                        seed,
                        Some((target, None)),
                        None,
                        None,
                        None,
                        None,
                        None,
                    ),
                )
            })
            .collect::<FuturesUnordered<_>>();
        while let Some(reply) = readers.next().await {
            if let Ok(Ok(Some(record))) = reply {
                if record.expires_at_ms > now_ms()?
                    && crate::product_service_lease::IrohServiceEndpointV1::from_record(&record)
                        .is_ok()
                {
                    return Ok(record);
                }
            }
        }
        anyhow::bail!("pinned validator has no current signed query carrier")
    }
    async fn lookup_matching(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        target: &[u8],
        recovering: bool,
        accepts: impl Fn(&PeerSignedRelayRecordV1) -> Result<bool>,
    ) -> Result<PeerSignedRelayRecordV1> {
        self.validate()?;
        ensure!(
            target.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "pinned discovery target required"
        );
        use futures_util::{stream::FuturesUnordered, StreamExt};
        let claimed = std::sync::atomic::AtomicBool::new(false);
        let retry = recovering.then_some(&claimed);
        let mut readers = self
            .seeds
            .iter()
            .enumerate()
            .map(|(index, seed)| async move {
                let start = tokio::time::Instant::now();
                // Spend the existing second attempt per seed. A failed open
                // must not wait for a slow sibling to finish its entire round.
                // Overlap one pinned QUIC dial with home-relay setup. Keep a
                // protected first attempt on every other seed (and a sole seed).
                // Never spend the recovery attempt before relay readiness.
                let slot = Duration::from_secs(8);
                let end = start + if recovering { slot * 2 } else { slot };
                let attempt = |wait_online: bool| async move {
                    let opened = std::sync::OnceLock::new();
                    let mark = || {
                        let _ = opened.set(tokio::time::Instant::now());
                    };
                    let exchange = async {
                        if wait_online
                            && scope.is_relay_only()
                            && scope.connected_relay_address()?.relays.is_empty()
                        {
                            scope.online().await?;
                        }
                        self.exchange(
                            scope,
                            identity,
                            seed,
                            Some((target, retry)),
                            None,
                            None,
                            None,
                            Some(&mark),
                            None,
                        )
                        .await
                    };
                    read_within_budget(exchange, &opened, slot, end).await
                };
                let mut reply = attempt(recovering && (index != 0 || self.seeds.len() == 1)).await;
                if recovering
                    && tokio::time::Instant::now() < end
                    && !matches!(reply, Ok(Ok(Some(_))))
                {
                    let event = match &reply {
                        Ok(Ok(None)) => "missing",
                        Ok(Err(_)) => "failed",
                        Err(_) => "timeout",
                        _ => unreachable!(),
                    };
                    lookup_trace(index + 1, event, start.elapsed());
                    reply = attempt(true).await;
                }
                (index + 1, start.elapsed(), reply)
            })
            .collect::<FuturesUnordered<_>>();
        while let Some((seed, elapsed, reply)) = readers.next().await {
            match reply {
                Ok(Ok(Some(record))) => {
                    if accepts(&record).inspect_err(|_| lookup_trace(seed, "route", elapsed))? {
                        lookup_trace(seed, "verified", elapsed);
                        return Ok(record);
                    }
                    lookup_trace(seed, "unusable", elapsed);
                }
                Ok(Ok(None)) => lookup_trace(seed, "missing", elapsed),
                Ok(Err(_)) => lookup_trace(seed, "failed", elapsed),
                Err(_) => lookup_trace(seed, "timeout", elapsed),
            }
        }
        anyhow::bail!("pinned service has no current authenticated discovery locator")
    }
    /// Resolve an application route by UCA using the original directory seeds.
    /// The caller must independently authorize each device against a certified
    /// root. The returned key is the expected peer for the normal handshake.
    pub async fn lookup_uca_device(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        address: ProofPositionV2,
        authorized: impl Fn(&[u8]) -> Result<bool>,
    ) -> Result<PeerSignedRelayRecordV1> {
        self.lookup_uca_record(scope, identity, address, |record| {
            authorized(&record.relay_public_key)
        })
        .await
    }

    /// Same verified directory traversal, retaining the original signed route
    /// for consumers that must check the entire set before choosing a device.
    pub async fn lookup_uca_record(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        address: ProofPositionV2,
        authorized: impl Fn(&PeerSignedRelayRecordV1) -> Result<bool>,
    ) -> Result<PeerSignedRelayRecordV1> {
        self.race_uca_records(scope, identity, address, authorized, false)
            .await
    }

    /// Finish on the first authenticated directory that has enumerated this
    /// number completely and supplied a live certified device. Check every
    /// already observed answer for conflicts, without waiting for silent seeds.
    pub async fn lookup_unique_uca_record(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        address: ProofPositionV2,
        authorized: impl Fn(&PeerSignedRelayRecordV1) -> Result<bool>,
    ) -> Result<PeerSignedRelayRecordV1> {
        self.race_uca_records(scope, identity, address, authorized, true)
            .await
    }

    async fn race_uca_records(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        address: ProofPositionV2,
        authorized: impl Fn(&PeerSignedRelayRecordV1) -> Result<bool>,
        unique: bool,
    ) -> Result<PeerSignedRelayRecordV1> {
        use futures_util::{stream::FuturesUnordered, StreamExt};
        self.validate()?;
        uca_locator_slot(address)?;
        let authorized = &authorized;
        let selection = std::sync::Mutex::new(None::<PeerSignedRelayRecordV1>);
        let selection = &selection;
        let failure = std::sync::OnceLock::new();
        let failure = &failure;
        // Hints never leave this one number lookup. A slow directory can fetch
        // the signed record first, then still enumerate its own keys from zero.
        let hint = std::sync::OnceLock::<Vec<u8>>::new();
        let hint = &hint;
        let signed = std::sync::atomic::AtomicBool::new(false);
        let signed = &signed;
        let readers = self
            .seeds
            .iter()
            .enumerate()
            .map(|(index, seed)| async move {
                let started = tokio::time::Instant::now();
                let trace = |event| lookup_trace(index + 1, event, started.elapsed());
                let mut certified_here = false;
                let mut pending = None;
                let mut after = [0; 32];
                let mut resumed = false;
                let mut cold_end = None;
                loop {
                    let budget = DirectoryBudget {
                        lookup_start: Some(started),
                        ..Default::default()
                    };
                    let read = async {
                        loop {
                            let (mut stream, channel, instance) = self
                                .open_directory(scope, identity, seed, None, Some(&budget))
                                .await?;
                            trace("uca-opened");
                            let mut client = DiscoveryClient::from_authenticated_node_locators_v1(
                                &mut stream,
                                channel,
                                instance,
                            )?;
                            let mut suggested = if after == [0; 32] {
                                hint.get().cloned()
                            } else {
                                None
                            };
                            while client.can_read_uca_locator_v2() {
                                let key = if let Some(key) =
                                    pending.take().or_else(|| suggested.take())
                                {
                                    trace("uca-key-hint");
                                    key
                                } else if let Some(key) =
                                    client.next_uca_locator_key_v2(address, after).await?
                                {
                                    after = node_owner_id_v1(&key)?;
                                    let _ = hint.set(key.clone());
                                    trace("uca-key");
                                    key
                                } else {
                                    trace("uca-no-more-keys");
                                    finish_verified_locator_lookup(client.close()).await?;
                                    return Ok::<_, anyhow::Error>(if certified_here {
                                        selection.lock().map_err(|_|anyhow::anyhow!("directory selection lock"))?.clone()
                                    } else { None });
                                };
                                pending = Some(key.clone());
                                let wire = client.get_uca_locator_v2(address, &key).await?;
                                pending = None;
                                let Some(wire) = wire else {
                                    trace("uca-missing");
                                    continue;
                                };
                                trace("uca-record");
                                if let Ok(record) = decode_uca_node_locator_v2(
                                    &wire.ciphertext,
                                    &key,
                                    self.pins(),
                                    address,
                                    now_ms()?,
                                    identity,
                                )
                                .inspect_err(|err| trace(locator_failure(err)))
                                {
                                    if record.sequence != wire.revision {
                                        trace("uca-revision");
                                    } else if self.validate_service_routes(&record).is_err() {
                                        trace("uca-route");
                                    } else {
                                        trace("uca-signed");
                                        signed.store(true, std::sync::atomic::Ordering::Relaxed);
                                        if unique {
                                            let check = || -> Result<bool> {
                                                let mut selected = selection.lock().map_err(|_|anyhow::anyhow!("directory selection lock"))?;
                                                if let Some(old) = selected.as_ref() {
                                                    if old.relay_public_key == record.relay_public_key {
                                                        if crate::product_service_lease::service_lease_advances_v1(old,&record)? {
                                                            *selected = Some(record.clone());
                                                        }
                                                        return Ok(true);
                                                    }
                                                }
                                                if !authorized(&record)? { return Ok(false); }
                                                ensure!(selected.is_none(),"ambiguous authorized UCA service devices");
                                                *selected=Some(record.clone());
                                                Ok(true)
                                            };
                                            match check() {
                                                Ok(valid) => certified_here |= valid,
                                                Err(error) => {
                                                    let _=failure.set(error);
                                                    anyhow::bail!("directory selection failed");
                                                }
                                            }
                                            continue;
                                        }
                                        if !authorized(&record)? {
                                            continue;
                                        }
                                        finish_verified_locator_lookup(client.close()).await?;
                                        return Ok(Some(record));
                                    }
                                }
                            }
                            finish_verified_locator_lookup(client.close()).await?;
                        }
                    };
                    let result = match cold_end {
                        Some(end) => tokio::time::timeout_at(end, budget.run(read)).await.unwrap_or_else(Err),
                        None => budget.run(read).await,
                    }.inspect_err(|_| trace("uca-timeout"));
                    budget.trace_io(index + 1, "end");
                    let interrupted = match &result {
                        Err(_) => true,
                        Ok(Err(e)) => is_service_transport_failure(e),
                        _ => false,
                    };
                    // One read-only continuation on a fresh authenticated stream.
                    // Never retry an invalid reply or reset a lease or page cursor.
                    if resumed
                        || !interrupted
                        || signed.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        return result;
                    }
                    if pending.is_none() && hint.get().is_none() {
                        let Some(end) = budget.silent_offer_end(result.is_err()) else {
                            return result;
                        };
                        cold_end = Some(end);
                        trace("uca-reopen-silent-offer");
                    } else {
                        trace("uca-resume-read");
                    }
                    resumed = true;
                }
            });
        let mut readers = readers.collect::<FuturesUnordered<_>>();
        while let Some(outcome) = readers.next().await {
            if let Some(error) = failure.get() {
                anyhow::bail!("{error:#}");
            }
            if let Ok(Ok(Some(record))) = outcome {
                if record.expires_at_ms > now_ms()? {
                    return Ok(record);
                }
            }
        }
        if unique {
            anyhow::bail!("no signed directory key authorized at the certified UCA position");
        }
        anyhow::bail!("UCA has no current, authorized application route")
    }

    /// Borrow the existing endpoint. No socket, credentials or task owner is added.
    pub async fn maintain(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        stop: &std::sync::atomic::AtomicBool,
        native: tokio::sync::watch::Receiver<Option<(NativeMailboxEndpointV7, u64)>>,
    ) -> Result<()> {
        self.maintain_application(scope, identity, stop, native, None, None, None)
            .await
    }

    /// Re-publish the owner's current address for a previously certified UCA
    /// whenever the underlying carrier observes an address change.
    pub async fn maintain_uca(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        stop: &std::sync::atomic::AtomicBool,
        native: tokio::sync::watch::Receiver<Option<(NativeMailboxEndpointV7, u64)>>,
        address: ProofPositionV2,
    ) -> Result<()> {
        uca_locator_slot(address)?;
        self.maintain_application(scope, identity, stop, native, Some(address), None, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn maintain_application(
        &self,
        scope: &IrohScopeV1,
        identity: &TransportIdentity,
        stop: &std::sync::atomic::AtomicBool,
        mut native: tokio::sync::watch::Receiver<Option<(NativeMailboxEndpointV7, u64)>>,
        address: Option<ProofPositionV2>,
        observers: Option<ListenerObservers>,
        wake: Option<Arc<tokio::sync::Notify>>,
    ) -> Result<()> {
        let last = std::sync::Mutex::new(None);
        if let Some(address) = address {
            uca_locator_slot(address)?;
        }
        self.validate()?;
        let instance = rand::random();
        let mut sequence = 0u64;
        use futures_util::stream::FuturesUnordered;
        // At most one exchange per approved seed. A slow directory retains its
        // own RPC deadline without holding up renewal on responsive peers.
        let mut writes = FuturesUnordered::new();
        let mut slots = vec![PublicationSlot::Ready; self.seeds.len()];
        'publish: while !stop.load(std::sync::atomic::Ordering::Acquire) {
            if let Some(pool) = &observers {
                pool.refresh_grants().await;
            }
            let current = scope.service_address()?;
            let now = now_ms()?;
            let native_lease = native.borrow_and_update().clone();
            let advertised = native_lease.clone();
            let (mut routes, expires) = self.publication_routes(
                IrohServiceEndpointV1 {
                    instance,
                    address: current.clone(),
                },
                native_lease,
                now,
            )?;
            if !routes.is_empty() {
                sequence = now.max(
                    sequence
                        .checked_add(1)
                        .context("locator sequence exhausted")?,
                );
                // Sign the pinned NODE slot from the original routes before
                // applying the smaller UCA body budget. Both reuse the same
                // generation, expiry, owner and independently verified routes.
                let mut pinned = None;
                let record_id = if let Some(position) = address {
                    let wire =
                        self.service_pin_wire(identity, routes.clone(), now, expires, sequence)?;
                    super::node_locator::fit_application_routes(&mut routes, true)?;
                    crate::native_application::timing::record(
                        "locator",
                        format_args!(
                            "publish generation={now} uca_routes={} pin_bytes={}",
                            routes.len(),
                            wire.len()
                        ),
                    );
                    pinned = Some(Arc::new(wire));
                    uca_node_locator_id_v2(self.pins(), position)?
                } else {
                    super::node_locator::fit_application_routes(&mut routes, false)?;
                    native_locator_id_v1(self.pins())
                };
                let record =
                    sign_relay_record_v1(identity, record_id, routes, now, expires, sequence)?;
                let published = NativeMailboxEndpointV7::from_record(&record)?.map(|v| v.address);
                let record = Arc::new(record);
                for (index, seed) in self.seeds.iter().enumerate() {
                    if !matches!(slots[index], PublicationSlot::Ready) {
                        continue;
                    }
                    slots[index] = PublicationSlot::Writing;
                    let (record, pinned) = (record.clone(), pinned.clone());
                    let (observers, wake, last) = (&observers, &wake, &last);
                    writes.push(async move {
                        let started = tokio::time::Instant::now();
                        let indexed = address.zip(pinned.as_ref().map(|p| p.as_slice()));
                        let acknowledged = std::sync::atomic::AtomicBool::new(false);
                        let ack = || {
                            acknowledged.store(true, std::sync::atomic::Ordering::Relaxed);
                            if let Some(wake) = wake {
                                notify_mapping(last, published, expires, wake);
                            }
                        };
                        let budget = DirectoryBudget::default();
                        let result = budget
                            .run(self.exchange(
                                scope,
                                identity,
                                seed,
                                None,
                                Some(&record),
                                observers.as_ref(),
                                indexed,
                                Some(&ack),
                                Some(&budget),
                            ))
                            .await;
                        if let Some(path) = budget.path.get() {
                            path.record_directory_paths(sequence, index + 1, "end");
                        }
                        let pending_uca = address.is_some() && !acknowledged.into_inner();
                        let outcome = match &result {
                            Ok(Ok(_)) => "acknowledged",
                            Ok(Err(error)) => {
                                let cause = match error.to_string().as_str() {
                                    "native locator exceeds original discovery budget" => {
                                        "wire-budget"
                                    }
                                    "canonical application locator routes required" => {
                                        "route-format"
                                    }
                                    "bounded application locator lease required" => "lease",
                                    "discovery receipt differs" => "receipt",
                                    _ if error.is::<PublicationExpired>() => "lease-elapsed",
                                    _ => observer_cause(error),
                                };
                                crate::native_application::timing::record(
                                    "locator",
                                    format_args!(
                                        "publish seed={} sequence={sequence} cause={cause}",
                                        index + 1
                                    ),
                                );
                                "failed"
                            }
                            Err(_) => "timed_out",
                        };
                        crate::native_application::timing::record(
                            "locator",
                            format_args!(
                                "publish seed={} sequence={sequence} {outcome}",
                                index + 1
                            ),
                        );
                        let retry_at = retry_publication(&result, pending_uca)
                            .then(|| started + PUBLICATION_PAUSE);
                        (index, retry_at)
                    });
                }
            }
            let renewal = wait_for_publication(&mut writes, &mut slots);
            if !publication_changed(
                renewal,
                scope.service_address_changed(&current),
                &mut native,
                advertised.as_ref().map(|n| &n.0),
            )
            .await?
            {
                continue 'publish;
            }
            // Obsolete routes must not hold a seed or notify a new mapping.
            writes.clear();
            slots.fill(PublicationSlot::Ready);
        }
        Ok(())
    }
    /// Recover only the transport identity of an already paired service. A
    /// historical signature never supplies a dial address or application grant.
    pub fn paired_transport_key_v1(
        &self,
        wire: &[u8],
        pin: &[u8],
        verifier: &dyn crate::product_overlay::TransportVerifier,
    ) -> Result<[u8; 32]> {
        let issued =
            u64::from_be_bytes(wire.get(8..16).context("short pairing proof")?.try_into()?);
        ensure!(issued <= now_ms()?, "future pairing proof");
        // As in new_self_owned_bootstrap, validate the original signature and
        // domain at issuance. Do not return the record to a live route consumer.
        let original = decode_node_locator_v1(wire, pin, self.pins(), issued, verifier)?;
        let binding = NativeCarrierMailboxEndpointV8::from_record(&original)?
            .context("no paired transport")?;
        Ok(binding.iroh.address.endpoint_key)
    }

    /// Reverify a number-scoped pairing at issuance. Only the endpoint key
    /// survives the lease. A caller must fetch a fresh signed invitation
    /// before using the service, even if the device has not changed IP.
    pub fn paired_uca_transport_key_v2(
        &self,
        wire: &[u8],
        position: ProofPositionV2,
        pin: &[u8],
        verifier: &dyn crate::product_overlay::TransportVerifier,
    ) -> Result<[u8; 32]> {
        let issued = u64::from_be_bytes(
            wire.get(8..16)
                .context("short UCA pairing proof")?
                .try_into()?,
        );
        ensure!(issued <= now_ms()?, "future UCA pairing proof");
        let original =
            decode_uca_node_locator_v2(wire, pin, self.pins(), position, issued, verifier)?;
        self.validate_service_routes(&original)?;
        Ok(NativeCarrierMailboxEndpointV8::from_record(&original)?
            .context("no paired UCA transport")?
            .iroh
            .address
            .endpoint_key)
    }

    /// A healthy pairing never opens a directory. If its pre-login transport
    /// is gone, resolve the same pinned service under the original deadline.
    /// Invalid offers, changed keys and authorization errors stay terminal.
    pub async fn resolve_paired_service_v1<'s>(
        &self,
        scope: &'s IrohScopeV1,
        deadline: std::time::Instant,
        key: [u8; 32],
        pin: &[u8],
        identity: &TransportIdentity,
    ) -> Result<(
        PeerSignedRelayRecordV1,
        Option<(
            crate::carrier_stream::CarrierStreamV1<'s>,
            crate::iroh_transport::IrohPathObserverV1,
            crate::bound_session::peer_time::PendingPeerTimeV8,
        )>,
    )> {
        self.resolve_paired_service_with_directory_v1(scope, deadline, key, pin, identity, false)
            .await
    }

    // A relay-only application stream must remain relay-only. A caller that
    // permits direct directory access may recover via its signed bootstrap
    // contacts without exposing any application traffic on that endpoint.
    pub async fn resolve_paired_service_with_directory_v1<'s>(
        &self,
        scope: &'s IrohScopeV1,
        deadline: std::time::Instant,
        key: [u8; 32],
        pin: &[u8],
        identity: &TransportIdentity,
        allow_direct_directory: bool,
    ) -> Result<(
        PeerSignedRelayRecordV1,
        Option<(
            crate::carrier_stream::CarrierStreamV1<'s>,
            crate::iroh_transport::IrohPathObserverV1,
            crate::bound_session::peer_time::PendingPeerTimeV8,
        )>,
    )> {
        let (record, lane, _) = self
            .resolve_paired_routes_v1(scope, deadline, key, pin, identity, allow_direct_directory)
            .await?;
        Ok((record, lane))
    }

    /// A cached native-only locator can skip directory lookup, but cannot
    /// authorize relay use. Request a fresh signed offer on the original
    /// pairing, with the same transport-only timeout as a directory race.
    pub async fn bounded_paired_invitation_v1<'s>(
        &self,
        scope: &'s IrohScopeV1,
        deadline: std::time::Instant,
        key: [u8; 32],
        pin: &[u8],
        identity: &TransportIdentity,
    ) -> Result<Option<(PeerSignedRelayRecordV1, PairedLane<'s>)>> {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        ensure!(!remaining.is_zero(), "paired service deadline");
        let offer = self.request_paired_invitation_v1(scope, deadline, key, pin, identity);
        match tokio::time::timeout(remaining.min(PAIRED_OFFER_BUDGET), offer).await {
            Ok(Ok((record, lane, observer, pending))) => {
                Ok(Some((record, (lane, observer, pending))))
            }
            Ok(Err(error))
                if !error.is::<crate::iroh_transport::IrohConnectUnavailableV1>()
                    && !is_service_transport_failure(&error) =>
            {
                Err(error)
            }
            _ => Ok(None),
        }
    }

    /// Keep the in-flight invitation while probing a verified native route
    /// unless the record names a different carrier. The offer must independently
    /// verify the original endpoint, service key, relay policy and expiry.
    pub async fn resolve_paired_routes_v1<'a, 's: 'a>(
        &'a self,
        scope: &'s IrohScopeV1,
        deadline: std::time::Instant,
        key: [u8; 32],
        pin: &'a [u8],
        identity: &'a TransportIdentity,
        allow_direct_directory: bool,
    ) -> Result<(
        PeerSignedRelayRecordV1,
        Option<PairedLane<'s>>,
        Option<PendingOffer<'a, 's>>,
    )> {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        ensure!(!remaining.is_zero(), "paired service deadline");
        let offer = self.bounded_paired_invitation_v1(scope, deadline, key, pin, identity);
        let budget = remaining.min(PAIRED_OFFER_BUDGET);
        let mut paired = Box::pin(async move {
            offer
                .await
                .map(|result| result.map(|(record, lane)| (record, Some(lane))))
        });
        let directory = async {
            scope.check_authority()?;
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            ensure!(!remaining.is_zero(), "paired service deadline");
            let record = tokio::time::timeout(
                remaining,
                self.lookup_after_pairing_loss(
                    scope,
                    deadline,
                    identity,
                    pin,
                    allow_direct_directory,
                ),
            )
            .await
            .context("paired service recovery deadline")??;
            Ok((record, None))
        };
        // Avoid competing on the same relay. Only overlap an independently
        // approved direct directory with a slow paired invitation.
        let delay =
            if allow_direct_directory && self.seeds.iter().any(|s| !s.contact.direct.is_empty()) {
                budget.min(Duration::from_millis(500))
            } else {
                budget
            };
        let mut retain = false;
        let selected =
            paired_selection_or_directory(&mut paired, directory, delay, |(record, _)| {
                let action = paired_directory_action(record, key, &self.relays)?;
                retain = action == PairedDirectoryAction::RaceNative;
                Ok(action == PairedDirectoryAction::WaitForOffer)
            })
            .await?;
        scope.check_authority()?;
        ensure!(
            std::time::Instant::now() < deadline && selected.0.expires_at_ms > now_ms()?,
            "expired paired selection"
        );
        // The classifier only runs while the offer is pending. A timed-out
        // or already consumed offer must never be polled a second time.
        let pending: Option<PendingOffer<'a, 's>> = if retain {
            Some(Box::pin(async move {
                let result = paired.await?;
                scope.check_authority()?;
                ensure!(
                    std::time::Instant::now() < deadline,
                    "paired selection expired"
                );
                let Some((invitation, Some(lane))) = result else {
                    return Ok(None);
                };
                ensure!(
                    invitation.expires_at_ms > now_ms()?,
                    "expired paired invitation"
                );
                Ok(Some((invitation.expires_at_ms, lane)))
            }))
        } else {
            None
        };
        Ok((selected.0, selected.1, pending))
    }

    async fn lookup_after_pairing_loss(
        &self,
        scope: &IrohScopeV1,
        deadline: std::time::Instant,
        identity: &TransportIdentity,
        pin: &[u8],
        allow_direct_directory: bool,
    ) -> Result<PeerSignedRelayRecordV1> {
        if !allow_direct_directory
            || !self
                .seeds
                .iter()
                .any(|seed| !seed.contact.direct.is_empty())
        {
            return self.lookup_service(scope, identity, pin, true).await;
        }
        let control = scope.directory_control(deadline)?;
        let discovery = self.clone();
        let device = identity.clone();
        let key = pin.to_vec();
        let record = crate::iroh_transport::with_iroh_scope_v1(
            self.carrier_config()?,
            control,
            move |directory| {
                Box::pin(async move {
                    discovery
                        .lookup_service(directory, &device, &key, true)
                        .await
                })
            },
        )
        .await?;
        scope.check_authority()?;
        ensure!(record.expires_at_ms > now_ms()?, "expired recovery locator");
        Ok(record)
    }

    /// Contact the paired public key via the current approved relay set. V2
    /// returns a fresh signed offer. No cached address or directory is queried.
    pub async fn request_paired_invitation_v1<'s>(
        &self,
        scope: &'s IrohScopeV1,
        deadline: std::time::Instant,
        key: [u8; 32],
        pin: &[u8],
        verifier: &dyn crate::product_overlay::TransportVerifier,
    ) -> Result<(
        PeerSignedRelayRecordV1,
        crate::carrier_stream::CarrierStreamV1<'s>,
        crate::iroh_transport::IrohPathObserverV1,
        crate::bound_session::peer_time::PendingPeerTimeV8,
    )> {
        use crate::product_service_lease::{request_paired_offer, verified_carrier_invitation_v1};
        scope.check_authority()?;
        ensure!(scope.is_relay_only(), "paired lookup requires relay scope");
        let peer = IrohAddressV1 {
            endpoint_key: key,
            direct: Vec::new(),
            relays: self.relays.clone(),
        };
        IrohServiceEndpointV1::validate_address(&peer)?;
        // A stale relay stream may close before the first offer arrives.
        // Retry only this read-only selection, on the same pinned endpoint
        // and within the original deadline. Never retry validation or login.
        let mut retried = false;
        let trace =
            std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1"));
        let dial = std::time::Instant::now();
        let (offer, stream, observer, pending) = loop {
            scope.check_authority()?;
            ensure!(
                std::time::Instant::now() < deadline,
                "paired selection expired"
            );
            // Share one retry across dial and read. A refused peer, a local
            // capacity error or an invalid offer must not start another dial.
            let lane = match scope.connect(&peer).await {
                Err(e) if !retried && e.is::<crate::iroh_transport::IrohConnectUnavailableV1>() => {
                    retried = true;
                    continue;
                }
                result => result?,
            };
            let observer = lane.path_observer();
            let mut stream = lane.into();
            let pending = crate::bound_session::peer_time::paired_selection(deadline)?;
            if trace {
                eprintln!("route-ms paired-dial={}", dial.elapsed().as_millis());
            }
            let read = std::time::Instant::now();
            match request_paired_offer(&mut stream).await {
                Ok(offer) => {
                    if trace {
                        eprintln!(
                            "route-ms invitation-transfer={}",
                            read.elapsed().as_millis()
                        );
                    }
                    break (offer, stream, observer, pending);
                }
                Err(error)
                    if !retried
                        && crate::carrier_stream::is_carrier_io_failure(&error)
                        && matches!(
                            error
                                .downcast_ref::<crate::product_service_lease::ServiceOfferStepV2>(),
                            Some(crate::product_service_lease::ServiceOfferStepV2::Read)
                        ) =>
                {
                    retried = true;
                }
                Err(error) => return Err(error),
            }
        };
        scope.check_authority()?;
        ensure!(offer.sources.is_empty(), "unexpected paired endorsements");
        let lease = offer.lease.context("paired service unavailable")?;
        let record = verified_carrier_invitation_v1(
            &serde_json::to_vec(&lease)?,
            pin,
            &self.relays,
            now_ms()?,
            verifier,
        )?;
        let current = IrohServiceEndpointV1::from_record(&record)?;
        ensure!(
            current.address.endpoint_key == key,
            "paired transport changed"
        );
        Ok((record, stream, observer, pending))
    }

    pub fn validate_service_routes(&self, record: &PeerSignedRelayRecordV1) -> Result<()> {
        let native = NativeMailboxEndpointV7::from_record(record)?;
        if let Some(route) = &native {
            ensure!(
                crate::endpoint_observation::is_public_observed_endpoint_v2(route.address),
                "discovery must not expose a private or guessed native address"
            );
        }
        let carrier = NativeCarrierMailboxEndpointV8::from_record(record)?;
        if let Some(route) = &carrier {
            let address = &route.iroh.address;
            ensure!(
                address.direct.is_empty()
                    && !address.relays.is_empty()
                    && address
                        .relays
                        .iter()
                        .all(|r| approved_read_relay(&self.relays, r)),
                "discovered service must use release-approved routes"
            );
        }
        ensure!(
            native.is_some() || carrier.is_some(),
            "service locator has no native path or explicit carrier capability"
        );
        Ok(())
    }
}

// A slow but authenticated open must not discard the in-flight GET at the
// slot boundary. Borrow only from this seed's remaining retry budget.
async fn read_within_budget<F: std::future::Future>(
    exchange: F,
    opened: &std::sync::OnceLock<tokio::time::Instant>,
    slot: Duration,
    end: tokio::time::Instant,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    tokio::pin!(exchange);
    let cutoff = end.min(tokio::time::Instant::now() + slot);
    let first = tokio::time::timeout_at(cutoff, &mut exchange).await;
    if first.is_err() {
        if let Some(at) = opened.get() {
            let limit = end.min(*at + slot);
            if limit > tokio::time::Instant::now() {
                return tokio::time::timeout_at(limit, exchange).await;
            }
        }
    }
    first
}

// The signed record is complete before the directory's closing handshake.
async fn finish_verified_locator_lookup(
    close: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    match tokio::time::timeout(Duration::from_millis(100), close).await {
        Ok(Err(error)) if !is_service_transport_failure(&error) => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn compact_directory_keeps_pending_offer_when_ipv6_is_unreachable() -> Result<()> {
        use crate::native_application::paired::{select_paths, TransportChoice};
        let config = pinned_discovery_fixture()?;
        let key = config.seeds[0].contact.endpoint_key;
        let signer = TransportIdentity::from_bytes(&[11; 32]);
        let udp = NativeMailboxEndpointV7 {
            address: "[2606:4700:4700::1111]:60316".parse()?,
            max_connections: 4,
            max_bytes_per_minute: 67108864,
        };
        let record = sign_relay_record_v1(
            &signer,
            native_locator_id_v1(config.pins()),
            vec![udp.endpoint()?],
            1000,
            1500,
            1,
        )?;
        let wire = encode_node_locator_v1(&record, config.pins())?;
        let record =
            decode_node_locator_v1(&wire, signer.public_key(), config.pins(), 1100, &signer)?;
        config.validate_service_routes(&record)?;
        assert!(NativeCarrierMailboxEndpointV8::from_record(&record)?.is_none());

        // Resolve the signed UDP record first, then fail the transport probe.
        // There is no socket or application login in this scheduling test.
        let (send, receive) = tokio::sync::oneshot::channel();
        let mut offer = Box::pin(async { Ok(Some(receive.await?)) });
        let mut retain = false;
        let selected = paired_selection_or_directory(
            &mut offer,
            async { Ok((record, None::<u8>)) },
            Duration::ZERO,
            |(record, _)| {
                let action = paired_directory_action(record, key, &config.relays)?;
                retain = action == PairedDirectoryAction::RaceNative;
                Ok(action == PairedDirectoryAction::WaitForOffer)
            },
        );
        let (record, lane) = tokio::time::timeout(Duration::from_secs(1), selected).await??;
        assert!(retain && lane.is_none());
        let winner = select_paths(
            async {
                assert!(send.send((record, Some(7))).is_ok());
                Ok(None::<()>)
            },
            async {
                offer
                    .await?
                    .and_then(|(_, lane)| lane)
                    .context("lost offer")
            },
        )
        .await?;
        assert!(matches!(winner, TransportChoice::Carrier(7)));
        Ok(())
    }

    #[tokio::test]
    async fn dual_route_can_finish_the_original_invitation_after_directory_returns() -> Result<()> {
        let (deliver, receive) = tokio::sync::oneshot::channel();
        let mut invitation = Box::pin(async { Ok(Some(receive.await?)) });
        let mut in_flight = false;
        let selected = paired_selection_or_directory(
            &mut invitation,
            async { Ok(11) },
            Duration::ZERO,
            |_| {
                in_flight = true;
                Ok(false)
            },
        )
        .await?;
        assert_eq!(selected, 11);
        assert!(in_flight);
        deliver.send(17).unwrap();
        assert_eq!(invitation.await?, Some(17));

        // A prior timeout must never return the completed future for reuse.
        let immediate = paired_selection_or_directory(
            async { Ok(None) },
            async { Ok(5) },
            Duration::ZERO,
            |_| panic!("no offer in flight"),
        )
        .await?;
        assert_eq!(immediate, 5);
        Ok(())
    }

    #[tokio::test]
    async fn paired_selection_skips_unneeded_lookup_and_preserves_rejection() {
        let unused = || async { panic!("directory should not start") };
        assert_eq!(
            paired_selection_or_directory(async { Ok(Some(1)) }, unused(), Duration::ZERO, |_| Ok(
                false
            ))
            .await
            .unwrap(),
            1
        );
        assert!(paired_selection_or_directory::<u8>(
            async { anyhow::bail!("invalid signature") },
            unused(),
            Duration::ZERO,
            |_| Ok(false)
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn paired_selection_overlaps_stall_and_keeps_live_offer() -> Result<()> {
        let selected = tokio::time::timeout(
            Duration::from_secs(1),
            paired_selection_or_directory(
                std::future::pending(),
                async { Ok(2) },
                Duration::ZERO,
                |_| Ok(false),
            ),
        )
        .await??;
        assert_eq!(selected, 2);
        let (tx, rx) = tokio::sync::oneshot::channel();
        assert_eq!(
            paired_selection_or_directory(
                async { Ok(Some(rx.await?)) },
                async {
                    tx.send(3).unwrap();
                    anyhow::bail!("directory unavailable")
                },
                Duration::ZERO,
                |_| Ok(false)
            )
            .await?,
            3
        );
        Ok(())
    }

    #[tokio::test]
    async fn same_carrier_retains_selection_without_masking_rejection() -> Result<()> {
        for (outcome, expected) in [
            (Ok(Some(7)), Some(7)),
            (Ok(None), Some(3)),
            (Err(anyhow::anyhow!("rejected")), None),
        ] {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let selected = paired_selection_or_directory(
                async { rx.await? },
                async {
                    tx.send(outcome).unwrap();
                    Ok(3)
                },
                Duration::ZERO,
                |_| Ok(true),
            )
            .await;
            match selected {
                Ok(n) => assert_eq!(Some(n), expected),
                Err(e) if e.to_string() == "rejected" => assert_eq!(expected, None),
                _ => panic!("unexpected selection"),
            }
        }
        Ok(())
    }

    #[test]
    fn locator_failure_keeps_only_the_verified_error_class() {
        let mut header = [0u8; 16];
        header[8..16].copy_from_slice(&1250u64.to_be_bytes());
        let budget = Duration::from_millis(250);
        assert_eq!(
            node_locator::issuance_wait(&header, 1000, budget),
            Some(budget)
        );
        assert_eq!(node_locator::issuance_wait(&header, 999, budget), None);
        assert_eq!(
            node_locator::issuance_wait(&header[..15], 1000, budget),
            None
        );
        use crate::product_directory::ProductDirectoryErrorV1 as E;
        for (error, expected) in [
            (E::Expired, "expired"),
            (E::NotYetValid, "future"),
            (E::InvalidSignature, "signature"),
            (E::RelayIdentityMismatch, "identity"),
        ] {
            assert_eq!(
                locator_failure(&anyhow::Error::new(error).context("private")),
                expected
            );
        }
        assert_eq!(locator_failure(&anyhow::anyhow!("private")), "invalid");
    }

    #[tokio::test]
    async fn publication_timeout_only_spends_the_unacknowledged_uca_pause() {
        let timed_out =
            tokio::time::timeout(Duration::ZERO, std::future::pending::<Result<()>>()).await;
        assert!(retry_publication(&timed_out, true));
        // Confirmed UCA + optional read timeout, plain NODE, success and
        // unclassified rejection all retain the full pause.
        assert!(!retry_publication(&timed_out, false));
        assert!(!retry_publication(&Ok(Ok(())), true));
        let rejection = Ok(Err::<(), _>(anyhow::anyhow!("rejected")));
        assert!(!retry_publication(&rejection, true));
        let expired = Ok(Err::<(), _>(PublicationExpired("after-uca").into()));
        assert!(retry_publication(&expired, true));
        assert!(!retry_publication(&expired, false));
    }

    #[tokio::test]
    async fn slow_second_failure_does_not_wait_for_or_relaunch_healthy_seed() {
        use futures_util::{future::ready, stream::FuturesUnordered};
        use tokio::time::{timeout, Instant};
        let mut writes = FuturesUnordered::new();
        let mut slots = [PublicationSlot::Writing; 2];
        writes.push(ready((0, None)));
        writes.push(ready((1, Some(Instant::now() - Duration::from_secs(1)))));
        timeout(
            Duration::from_secs(1),
            wait_for_publication(&mut writes, &mut slots),
        )
        .await
        .expect("overdue second seed blocked by healthy peer");
        assert!(matches!(slots[0], PublicationSlot::Cooling(_)));
        assert!(matches!(slots[1], PublicationSlot::Ready));
        assert!(writes.is_empty());
    }

    #[tokio::test]
    async fn retry_preserves_other_inflight_exchange_and_its_deadline() {
        use futures_util::{future::ready, stream::FuturesUnordered};
        use tokio::time::{timeout, Instant};
        let now = Instant::now();
        let later = now + PUBLICATION_PAUSE;
        let mut slots = [
            PublicationSlot::Writing,
            PublicationSlot::Cooling(later),
            PublicationSlot::Writing,
        ];
        let mut writes = FuturesUnordered::new();
        writes.push(futures_util::future::Either::Left(ready((0, Some(now)))));
        writes.push(futures_util::future::Either::Right(std::future::pending()));
        timeout(
            Duration::from_secs(1),
            wait_for_publication(&mut writes, &mut slots),
        )
        .await
        .unwrap();
        assert!(matches!(slots[0], PublicationSlot::Ready));
        assert!(matches!(slots[1], PublicationSlot::Cooling(at) if at == later));
        assert!(matches!(slots[2], PublicationSlot::Writing));
        assert_eq!(writes.len(), 1);
    }

    #[tokio::test]
    async fn publication_change_interrupts_pending_writes_but_not_lease_refresh() -> Result<()> {
        use futures_util::FutureExt;
        use std::future::pending;
        let (tx, mut rx) = tokio::sync::watch::channel(Some((1, 100)));
        tx.send(Some((1, 200)))?;
        assert!(
            publication_changed(pending(), pending::<Result<()>>(), &mut rx, Some(&1))
                .now_or_never()
                .is_none()
        );
        assert!(!rx.has_changed()?);
        assert!(publication_changed(pending(), async { Ok(()) }, &mut rx, Some(&1)).await?);
        tx.send(Some((2, 300)))?;
        assert!(publication_changed(pending(), pending::<Result<()>>(), &mut rx, Some(&1)).await?);
        assert!(!publication_changed(async {}, pending::<Result<()>>(), &mut rx, Some(&2)).await?);
        Ok(())
    }

    #[tokio::test]
    async fn listener_observers_notify_only_acknowledged_mapping_edges() -> Result<()> {
        let last = std::sync::Mutex::new(None);
        let wake = tokio::sync::Notify::new();
        let first = Some("8.8.8.8:5001".parse()?);
        let second = Some("8.8.8.8:5002".parse()?);
        let until = now_ms()? + 30_000;
        for (addr, expiry, expected) in [
            (None, until, false),
            (first, until, true),
            (first, until, false),
            (first, until + 1, false),
            (second, 1, false),
            (second, until, true),
            (None, until, true),
            (None, until, false),
            (second, until, true),
        ] {
            notify_mapping(&last, addr, expiry, &wake);
            assert_eq!(
                futures_util::FutureExt::now_or_never(wake.notified()).is_some(),
                expected
            );
        }
        notify_mapping(&last, second, until + 500, &wake);
        notify_mapping(&last, second, until, &wake);
        assert_eq!(last.lock().unwrap().unwrap().1, until + 500);
        Ok(())
    }

    #[test]
    fn listener_observers_redact_untyped_errors_and_keep_typed_rejection() {
        let error = anyhow::anyhow!("carrier-deadline reset secret token");
        assert_eq!(observer_cause(&error), "unclassified");
        let rejection = anyhow::Error::new(PublicReadReferralUnsupported(())).context("secret");
        assert_eq!(observer_cause(&rejection), "unsupported");
    }

    #[test]
    fn listener_observers_require_distinct_signed_live_native_routes() -> Result<()> {
        let pool = ListenerObservers::new("[::]:55497".parse()?);
        let pins = (25, [21; 32], [22; 32]);
        let now = now_ms()?;
        let add = |index: u8, sequence: u64, addr: &str, until: u64| -> Result<&'static str> {
            let device = TransportIdentity::from_bytes(&[index; 32]);
            let endpoint = IrohServiceEndpointV1 {
                instance: [24; 32],
                address: IrohAddressV1 {
                    endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[index; 32])
                        .verifying_key()
                        .to_bytes(),
                    direct: Vec::new(),
                    relays: vec!["https://relay.example.com/".to_owned()],
                },
            };
            let route = native_chain_query_endpoint(&endpoint, addr.parse()?)?;
            let record = sign_relay_record_v1(
                &device,
                native_locator_id_v1(pins),
                vec![route],
                now,
                now + 20_000,
                sequence,
            )?;
            let wire = encode_node_locator_v1(&record, pins)?;
            let decoded =
                decode_node_locator_v1(&wire, device.public_key(), pins, now_ms()?, &device)?;
            pool.accept(decoded, until)
        };
        let until = now + 10_000;
        assert_eq!(add(1, 1, "8.8.8.8:3000", until)?, "family-mismatch");
        let first = "[2606:4700::1]:3000";
        let second = "[2606:4700::2]:3000";
        assert!(add(2, 1, first, now).is_err());
        assert_eq!(add(2, 1, first, until)?, "eligible");
        assert_eq!(add(3, 1, first, until)?, "eligible");
        assert_eq!(pool.peers().len(), 1);
        assert_eq!(add(3, 2, second, until)?, "eligible");
        assert_eq!(add(3, 1, first, until)?, "unchanged");
        assert_eq!(pool.peers().len(), 2);
        Ok(())
    }

    #[test]
    fn listener_observers_signed_probe_is_scoped_and_not_a_lease() -> Result<()> {
        let identity = TransportIdentity::from_bytes(&[43; 32]);
        let key = identity.public_key();
        let pins = (25, [21; 32], [22; 32]);
        let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let port = socket.local_addr()?.port();
        let policy = ObserverProbeV1 {
            uca: "101230".into(),
            ip: "8.8.8.8".parse()?,
            ports: [port, port],
        };
        let store = Mutex::new(RendezvousStoreV1::with_service_resources(
            [24; 32],
            Instant::now() + Duration::from_secs(60),
            crate::service_concurrency::ServiceConcurrencyV1::from_host(),
        )?);
        policy.publish(pins, &identity, &socket, &store)?;
        let slot = policy.slot(pins, key, [24; 32])?;
        let mut db = store.lock().unwrap();
        assert!(db
            .node_locator_v1(node_owner_id_v1(key)?, Instant::now())?
            .is_none());
        assert!(db.sample_observation_provider_v1(Instant::now())?.is_none());
        let mut wire = db.node_locator_v1(slot, Instant::now())?.unwrap();
        let now = now_ms()?;
        assert_eq!(
            policy.verify(&identity, key, slot, &wire, now)?,
            SocketAddr::new(policy.ip, port)
        );
        assert!(policy
            .verify(&identity, key, slot, &wire, wire.revision + PROBE_MS)
            .is_err());
        for wrong in [
            policy.slot((26, pins.1, pins.2), key, [24; 32])?,
            policy.slot(pins, key, [25; 32])?,
            ObserverProbeV1 {
                ip: "1.1.1.1".parse()?,
                ..policy.clone()
            }
            .slot(pins, key, [24; 32])?,
        ] {
            assert!(policy.verify(&identity, key, wrong, &wire, now).is_err());
        }
        let outside = ObserverProbeV1 {
            ports: [1024, 1024],
            ..policy.clone()
        };
        if port != 1024 {
            assert!(outside.verify(&identity, key, slot, &wire, now).is_err());
        }
        wire.ciphertext[2] ^= 1;
        assert!(policy.verify(&identity, key, slot, &wire, now).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn listener_observers_hints_are_not_leases_or_independent_by_ip_alone() -> Result<()> {
        let mut pool = ListenerObservers::new("0.0.0.0:0".parse()?);
        let seed = |n: u8, uca: &str, address| NativeLocatorSeedV1 {
            transport_key: TransportIdentity::from_bytes(&[n; 32])
                .public_key()
                .to_vec(),
            contact: IrohAddressV1 {
                endpoint_key: [n; 32],
                direct: Vec::new(),
                relays: Vec::new(),
            },
            dynamic_probe: None,
            observer_probe: Some((uca.to_owned(), address)),
        };
        let first = seed(31, "101230", "8.8.8.8:31055".parse()?);
        let second = seed(32, "101230", "1.1.1.1:31055".parse()?);
        let expires = now_ms()? + 10_000;
        pool.pinned = vec![
            (
                "101230".into(),
                first.transport_key.clone(),
                first.observer_probe.as_ref().unwrap().1,
            ),
            (
                "101231".into(),
                second.transport_key.clone(),
                second.observer_probe.as_ref().unwrap().1,
            ),
        ];
        pool.refresh_grants().await;
        assert!(pool.sources(true).is_empty());
        pool.authority = Some(Arc::new(|_, _| Box::pin(async { Ok(()) })));
        pool.refresh_grants().await;
        assert_eq!(pool.sources(true).len(), 2);
        assert!(pool.peers().is_empty());
        pool.authority = Some(Arc::new(|_, _| {
            Box::pin(async { anyhow::bail!("revoked") })
        }));
        pool.refresh_grants().await;
        assert!(pool.sources(true).is_empty());
        pool.pinned.clear();
        pool.authority = None;
        pool.probe_seed(&first, expires).await?;
        assert!(pool.sources(true).is_empty());
        pool.authority = Some(Arc::new(|_, _| Box::pin(async { Ok(()) })));
        pool.probe_seed(&first, expires).await?;
        pool.probe_seed(&second, expires).await?;
        assert_eq!(pool.sources(true).len(), 1);
        let other = seed(33, "101231", "9.9.9.9:31055".parse()?);
        pool.probe_seed(&other, expires).await?;
        assert_eq!(pool.sources(true).len(), 2);
        assert!(pool.peers().is_empty());
        pool.authority = Some(Arc::new(|_, _| {
            Box::pin(async { anyhow::bail!("revoked") })
        }));
        pool.refresh_grants().await;
        assert!(pool.sources(true).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn listener_observers_bootstrap_lease_roundtrip() -> Result<()> {
        use crate::opaque_rendezvous::RendezvousStoreV1;
        let mut pool = ListenerObservers::new("0.0.0.0:55497".parse()?);
        let pins = (25, [21; 32], [22; 32]);
        let now = now_ms()?;
        let until = now + 10_000;
        let mut grants = Vec::new();
        let mut referrals = Vec::new();
        for (index, ip) in [(1, "8.8.8.8:51001"), (2, "1.1.1.1:51002")] {
            let key = TransportIdentity::from_bytes(&[index; 32]);
            let id = ProofPositionV2 {
                block_height: 23,
                transaction_index: index.into(),
                proof_index: 0,
            };
            let mut store = RendezvousStoreV1::with_service_resources(
                [index; 32],
                Instant::now() + Duration::from_secs(60),
                crate::service_concurrency::ServiceConcurrencyV1::from_host(),
            )?;
            assert!(store
                .sample_observation_provider_v1(Instant::now())?
                .is_none());
            let record = sign_relay_record_v1(
                &key,
                uca_node_locator_id_v2(pins, id)?,
                vec![crate::discovery_control::native_observation_endpoint(
                    ip.parse()?,
                )?],
                now,
                until,
                1,
            )?;
            let wire = encode_uca_node_locator_v2(&record, pins, id)?;
            store.share_own_udp_locator(&key, pins, id, &wire)?;
            let (position, device) = store
                .sample_observation_provider_v1(Instant::now())?
                .unwrap();
            let got = store
                .uca_locator_v2(&device, position, Instant::now())?
                .unwrap();
            let candidate = decode_uca_node_locator_v2(
                &got.ciphertext,
                &device,
                pins,
                position,
                now_ms()?,
                &key,
            )?;
            assert_eq!(
                pool.accept_referral(position, candidate.clone(), until)
                    .await?,
                "requires-current-device-grant"
            );
            grants.push((id, key.public_key().to_vec()));
            referrals.push((position, candidate));
            assert!(store
                .sample_observation_provider_v1(Instant::now() + Duration::from_secs(11))?
                .is_none());
        }
        pool.authority = Some(Arc::new(move |id, key| {
            let authorized = grants.contains(&(id, key));
            Box::pin(async move {
                ensure!(authorized, "wrong device");
                Ok(())
            })
        }));
        let (owner, original) = referrals[0].clone();
        for (id, record) in referrals {
            assert_eq!(pool.accept_referral(id, record, until).await?, "eligible");
        }
        assert_eq!(pool.peers().len(), 2);
        let rotated = sign_relay_record_v1(
            &TransportIdentity::from_bytes(&[1; 32]),
            uca_node_locator_id_v2(pins, owner)?,
            vec![crate::discovery_control::native_observation_endpoint(
                "8.8.8.8:52001".parse()?,
            )?],
            now,
            until,
            2,
        )?;
        assert_eq!(
            pool.accept_referral(owner, rotated, until).await?,
            "eligible"
        );
        assert_eq!(
            pool.accept_referral(owner, original, until).await?,
            "unchanged"
        );
        let peers = pool.peers();
        assert_eq!(peers.len(), 2);
        assert!(peers.iter().any(|p| p.address.port() == 52001));
        assert!(!peers.iter().any(|p| p.address.port() == 51001));
        Ok(())
    }

    #[tokio::test]
    async fn listener_observers_require_current_grants_for_signed_uca_mailbox_routes() -> Result<()>
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut pool = ListenerObservers::new("[::]:55497".parse()?);
        let pins = (25, [21; 32], [22; 32]);
        let now = now_ms()?;
        let until = now + 10_000;
        let first = ProofPositionV2 {
            block_height: 14,
            transaction_index: 2,
            proof_index: 0,
        };
        let second = ProofPositionV2 {
            transaction_index: 3,
            ..first
        };
        let signed = |device: u8, position: ProofPositionV2, address: &str| -> Result<_> {
            let key = TransportIdentity::from_bytes(&[device; 32]);
            let native = NativeMailboxEndpointV7 {
                address: address.parse()?,
                max_connections: 4,
                max_bytes_per_minute: 67108864,
            };
            let record = sign_relay_record_v1(
                &key,
                uca_node_locator_id_v2(pins, position)?,
                vec![native.endpoint()?],
                now,
                until,
                1,
            )?;
            let wire = encode_uca_node_locator_v2(&record, pins, position)?;
            decode_uca_node_locator_v2(&wire, key.public_key(), pins, position, now, &key)
        };
        let a = signed(11, first, "[2606:4700::1]:3000")?;
        let b = signed(12, second, "[2606:4700::2]:3000")?;
        assert_eq!(
            pool.accept_referral(first, a.clone(), until).await?,
            "requires-current-device-grant"
        );
        let live = Arc::new(AtomicBool::new(false));
        let grant = live.clone();
        pool.authority = Some(Arc::new(move |_, _| {
            let allowed = grant.load(Ordering::Acquire);
            Box::pin(async move {
                ensure!(allowed, "revoked");
                Ok(())
            })
        }));
        assert_eq!(
            pool.accept_referral(first, a.clone(), until).await?,
            "grant-unavailable"
        );
        assert!(pool.peers().is_empty());
        live.store(true, Ordering::Release);
        assert_eq!(pool.accept_referral(first, a, until).await?, "eligible");
        let same = signed(13, first, "[2606:4700::3]:3000")?;
        assert_eq!(
            pool.accept_referral(first, same, until).await?,
            "same-owner"
        );
        assert_eq!(
            pool.accept_referral(second, b.clone(), until).await?,
            "eligible"
        );
        assert_eq!(pool.peers().len(), 2);
        live.store(false, Ordering::Release);
        pool.refresh_grants().await;
        assert!(pool.peers().is_empty());
        live.store(true, Ordering::Release);
        assert!(pool.accept_referral(second, b, now).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn shared_application_directory_resolves_authorized_uca_after_endpoint_change(
    ) -> Result<()> {
        use crate::iroh_transport::{with_iroh_scope_v1, IrohControlV1};
        use tokio::sync::oneshot;
        let _guard = crate::SERVICE_TEST_SERIAL.acquire().await?;
        let config = || -> Result<IrohConfigV1> {
            IrohConfigV1::new(&[], "127.0.0.1".parse()?)?.with_bind_address("127.0.0.1:0".parse()?)
        };
        let deadline = Instant::now() + Duration::from_secs(12);
        let server = TransportIdentity::from_bytes(&[146; 32]);
        let device = TransportIdentity::from_bytes(&[147; 32]);
        let server_key = server.public_key().to_vec();
        let device_key = device.public_key().to_vec();
        let pins = (25, [21; 32], [22; 32]);
        let position = ProofPositionV2 {
            block_height: 14,
            transaction_index: 2,
            proof_index: 0,
        };
        let instance = [24; 32];
        let store = Arc::new(Mutex::new(RendezvousStoreV1::with_service_resources(
            instance,
            deadline,
            crate::service_concurrency::ServiceConcurrencyV1::from_host(),
        )?));
        let directory = store.clone();
        let (server_tx, server_rx) = oneshot::channel();
        let (device_tx, device_rx) = oneshot::channel();
        let discovery = with_iroh_scope_v1(
            config()?,
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    server_tx
                        .send(scope.address()?)
                        .map_err(|_| anyhow::anyhow!("client ended"))?;
                    let peer: IrohAddressV1 = device_rx.await?;
                    let verify: Box<UcaLocatorAuthorityV2> =
                        Box::new(move |address, claimed_key| {
                            let device_key = device_key.clone();
                            Box::pin(async move {
                                ensure!(address == position && claimed_key == device_key);
                                Ok(())
                            })
                        });
                    for index in 0..8 {
                        let mut stream: CarrierStreamV1<'_> = if index == 7 {
                            // Recovery owns a fresh ephemeral directory endpoint.
                            scope.accept_inbound().await?.into()
                        } else {
                            scope.accept(peer.endpoint_key).await?.into()
                        };
                        ensure!(stream.read_frame().await? == NATIVE_DISCOVERY_ENTRY);
                        let (mut channel, _) =
                            crate::bound_session::authenticate_structured_service_client_observed(
                                &mut stream,
                                &server,
                                crate::bound_session::ServicePeerPolicyV1::AnyAuthenticated,
                                &mut HandshakeReplayCacheV1::new(8),
                                &mut |_, _| Ok(()),
                            )
                            .await?;
                        select_native_locator_domain_v1(
                            &mut stream,
                            &mut channel,
                            pins,
                            Some(instance),
                        )
                        .await?;
                        serve_authenticated_node_locators_with_uca_v2(
                            &mut stream,
                            channel,
                            store.clone(),
                            pins,
                            &server,
                            Some(&*verify),
                        )
                        .await?;
                    }
                    Ok(())
                })
            },
        );
        let application = with_iroh_scope_v1(
            config()?,
            IrohControlV1::new(deadline, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    device_tx
                        .send(scope.address()?)
                        .map_err(|_| anyhow::anyhow!("directory ended"))?;
                    let seed = NativeLocatorSeedV1 {
                        dynamic_probe: None,
                        observer_probe: Some(("101230".into(), "127.0.0.1:1".parse()?)),
                        transport_key: server_key,
                        contact: server_rx.await?,
                    };
                    let discovery = NativeLocatorDiscoveryV1 {
                        chain_id: pins.0,
                        genesis: pins.1,
                        protocol: pins.2,
                        nameserver: "127.0.0.1".parse()?,
                        secondary_nameserver: None,
                        https_nameservers: Vec::new(),
                        seeds: vec![seed.clone()],
                        relays: vec!["https://relay.example.com/".to_owned()],
                    };
                    let mut last = None;
                    let mut pool = ListenerObservers::new("0.0.0.0:0".parse()?);
                    let observer = ProofPositionV2 {
                        transaction_index: 3,
                        ..position
                    };
                    let approved = seed.transport_key.clone();
                    pool.authority = Some(Arc::new(move |id, key| {
                        let ok = id == observer && key == approved;
                        Box::pin(async move {
                            ensure!(ok);
                            Ok(())
                        })
                    }));
                    let service = TransportIdentity::from_bytes(&[146; 32]);
                    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
                    let port = socket.local_addr()?.port();
                    let policy = ObserverProbeV1 {
                        uca: observer.transaction().to_string(),
                        ip: "8.8.8.8".parse()?,
                        ports: [port, port],
                    };
                    policy.publish(pins, &service, &socket, &directory)?;
                    let mut dynamic = discovery.clone();
                    dynamic.seeds[0].dynamic_probe = Some(policy);
                    dynamic.seeds[0].observer_probe = None;
                    let (candidate, _, _) = dynamic
                        .query_observer_probe(scope, &device, pool.authority.as_deref().unwrap())
                        .await?;
                    assert_eq!(candidate.port(), port);
                    for sequence in [1, 2, 3] {
                        let endpoint_key = ed25519_dalek::SigningKey::from_bytes(&[sequence; 32])
                            .verifying_key()
                            .to_bytes();
                        let route = NativeCarrierMailboxEndpointV8 {
                            iroh: IrohServiceEndpointV1 {
                                instance,
                                address: IrohAddressV1 {
                                    endpoint_key,
                                    direct: Vec::new(),
                                    relays: discovery.relays.clone(),
                                },
                            },
                        }
                        .endpoint()?;
                        let now = now_ms()?;
                        // Probe only, then rejected static hint with a valid referral,
                        // then a full pool which must still learn the new port.
                        let revision = u64::from(sequence);
                        let carrier = sign_relay_record_v1(
                            &service,
                            native_locator_id_v1(pins),
                            vec![IrohServiceEndpointV1 {
                                instance,
                                address: seed.contact.clone(),
                            }
                            .endpoint()?],
                            now,
                            now + 10_000,
                            revision,
                        )?;
                        let endpoint = |port| {
                            crate::discovery_control::native_observation_endpoint(
                                format!("8.8.8.8:{port}").parse()?,
                            )
                        };
                        let port = 51000u16 + u16::from(sequence);
                        let lease = sign_relay_record_v1(
                            &service,
                            uca_node_locator_id_v2(pins, observer)?,
                            vec![endpoint(port)?],
                            now,
                            now + 10_000,
                            revision,
                        )?;
                        {
                            let mut db = directory.lock().unwrap();
                            db.put_node_locator_v1(
                                node_owner_id_v1(service.public_key())?,
                                revision,
                                Duration::from_secs(10),
                                encode_node_locator_v1(&carrier, pins)?,
                                Instant::now(),
                            )?;
                            if sequence > 1 {
                                db.share_own_udp_locator(
                                    &service,
                                    pins,
                                    observer,
                                    &encode_uca_node_locator_v2(&lease, pins, observer)?,
                                )?;
                            }
                        }
                        if sequence == 3 {
                            let other = sign_relay_record_v1(
                                &TransportIdentity::from_bytes(&[148; 32]),
                                native_locator_id_v1(pins),
                                vec![crate::discovery_control::native_observation_endpoint(
                                    "1.1.1.1:51003".parse()?,
                                )?],
                                now,
                                now + 10_000,
                                1,
                            )?;
                            pool.accept(other, now + 10_000)?;
                            assert_eq!(pool.peers().len(), 2);
                        }
                        let record = sign_relay_record_v1(
                            &device,
                            uca_node_locator_id_v2(pins, position)?,
                            vec![route],
                            now,
                            now + 10_000,
                            u64::from(sequence),
                        )?;
                        let publisher = if sequence == 1 { &dynamic } else { &discovery };
                        publisher
                            .exchange(
                                scope,
                                &device,
                                &publisher.seeds[0],
                                None,
                                Some(&record),
                                Some(&pool),
                                Some((
                                    position,
                                    &publisher.service_pin_wire(
                                        &device,
                                        record.endpoints.clone(),
                                        record.issued_at_ms,
                                        record.expires_at_ms,
                                        record.sequence,
                                    )?,
                                )),
                                None,
                                None,
                            )
                            .await?;
                        if sequence == 1 {
                            assert!(pool.peers().is_empty());
                            assert!(pool.sources(true).iter().any(|p| p.address == candidate));
                        } else {
                            assert!(pool.peers().iter().any(|p| p.address.port() == port));
                        }
                        last = Some(record);
                    }
                    let found = discovery
                        .lookup_uca_device(scope, &device, position, |key| {
                            Ok(key == device.public_key())
                        })
                        .await?;
                    // The other authenticated seed is configured, but its UDP
                    // socket deliberately never responds. Its dial budget is 8s.
                    let silent = std::net::UdpSocket::bind("127.0.0.1:0")?;
                    let mut missing = discovery.seeds[0].clone();
                    missing.contact.direct = vec![silent.local_addr()?];
                    missing.contact.endpoint_key = ed25519_dalek::SigningKey::from_bytes(&[82; 32])
                        .verifying_key()
                        .to_bytes();
                    missing.transport_key = TransportIdentity::from_bytes(&[83; 32])
                        .public_key()
                        .to_vec();
                    let mut race = discovery.clone();
                    let live = race.seeds.remove(0);
                    race.seeds.insert(0, missing);
                    assert_eq!(
                        race.include_discovery_peers([(live.transport_key, live.contact)])?,
                        1
                    );
                    let selected = tokio::time::timeout(
                        Duration::from_secs(3),
                        race.lookup_unique_uca_record(scope, &device, position, |r| {
                            Ok(r.relay_public_key == device.public_key())
                        }),
                    )
                    .await??;
                    ensure!(selected == found);
                    let dial = discovery
                        .lookup_service(scope, &device, device.public_key(), false)
                        .await?;
                    ensure!(dial.record_id == native_locator_id_v1(pins));
                    ensure!(
                        dial.endpoints == found.endpoints
                            && dial.issued_at_ms == found.issued_at_ms
                            && dial.expires_at_ms == found.expires_at_ms
                            && dial.sequence == found.sequence
                    );
                    let fallback = discovery
                        .lookup_after_pairing_loss(
                            scope,
                            deadline,
                            &device,
                            device.public_key(),
                            true,
                        )
                        .await?;
                    ensure!(fallback == dial);
                    ensure!(Some(found) == last);
                    Ok(())
                })
            },
        );
        let (discovery, application) = tokio::join!(discovery, application);
        application?;
        discovery
    }

    #[test]
    fn silent_offer_recovery_requires_relay_timeout_and_keeps_original_end() {
        let start = tokio::time::Instant::now();
        let mut budget = DirectoryBudget {
            lookup_start: Some(start),
            ..Default::default()
        };
        assert_eq!(budget.silent_offer_end(true), None);
        *budget.awaiting_relay_response.get_mut() = true;
        assert_eq!(budget.silent_offer_end(false), None);
        assert_eq!(
            budget.silent_offer_end(true),
            Some(start + Duration::from_secs(16))
        );
        budget.lookup_start = None;
        assert_eq!(budget.silent_offer_end(true), None);
        budget.lookup_start = Some(start);
        budget.relay_verified_at.set(start).unwrap();
        assert_eq!(budget.silent_offer_end(true), None);
    }

    #[test]
    fn only_verified_relay_can_reuse_dial_slack_within_original_two_slots() {
        let start = tokio::time::Instant::now();
        let slot = Duration::from_secs(8);
        let end = start + slot;
        let budget = DirectoryBudget::default();
        let connected = start + Duration::from_secs(2);
        budget.connected_at.set(connected).unwrap();
        assert_eq!(budget.verified_read_end(end, slot), None);
        budget.relay_verified_at.set(connected + slot).unwrap();
        assert_eq!(budget.verified_read_end(end, slot), Some(end + slot));
        assert!(budget.relay_verified_at.set(end + slot).is_err());
        let late = DirectoryBudget::default();
        late.connected_at.set(connected).unwrap();
        late.relay_verified_at
            .set(connected + slot + Duration::from_millis(1))
            .unwrap();
        assert_eq!(late.verified_read_end(end, slot), None);
    }

    #[tokio::test]
    async fn authenticated_lookup_keeps_one_read_within_two_slots() {
        use tokio::time::{sleep, Instant};
        let slot = Duration::from_millis(400);
        let opened = std::sync::OnceLock::new();
        let end = Instant::now() + slot * 2;
        let read = async {
            sleep(slot / 2).await;
            opened.set(Instant::now()).unwrap();
            sleep(slot * 3 / 4).await;
            1
        };
        assert_eq!(
            read_within_budget(read, &opened, slot, end).await.unwrap(),
            1
        );
        assert!(
            read_within_budget(std::future::pending::<()>(), &opened, slot, end)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn verified_locator_lookup_survives_slow_or_interrupted_close() -> Result<()> {
        finish_verified_locator_lookup(std::future::pending()).await?;
        finish_verified_locator_lookup(async {
            Err(DiscoveryServiceTransportFailure(anyhow::anyhow!("transport closed")).into())
        })
        .await?;

        let error = finish_verified_locator_lookup(async {
            Err(anyhow::anyhow!("invalid discovery close"))
        })
        .await
        .expect_err("unexpected authenticated reply must still fail");
        assert_eq!(error.to_string(), "invalid discovery close");
        Ok(())
    }
    fn pinned_discovery_fixture() -> Result<NativeLocatorDiscoveryV1> {
        Ok(NativeLocatorDiscoveryV1 {
            chain_id: 7,
            genesis: [1; 32],
            protocol: [2; 32],
            nameserver: "127.0.0.1".parse()?,
            secondary_nameserver: None,
            https_nameservers: Vec::new(),
            relays: vec!["https://relay.example.com/".into()],
            seeds: vec![NativeLocatorSeedV1 {
                dynamic_probe: None,
                observer_probe: None,
                transport_key: vec![1; MLDSA65_PUBLIC_KEY_BYTES],
                contact: IrohAddressV1 {
                    endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[3; 32])
                        .verifying_key()
                        .to_bytes(),
                    direct: Vec::new(),
                    relays: vec!["https://relay.example.com/".into()],
                },
            }],
        })
    }

    #[test]
    fn installed_peers_are_optional_pinned_introducers_only() -> Result<()> {
        let base = pinned_discovery_fixture()?;
        let mut peer = base.seeds[0].clone();
        peer.transport_key[0] ^= 1;
        peer.contact.endpoint_key = ed25519_dalek::SigningKey::from_bytes(&[4; 32])
            .verifying_key()
            .to_bytes();
        peer.contact.direct = vec!["8.8.8.8:42054".parse()?];
        let apply = |saved: &mut NativeLocatorDiscoveryV1, peer: &NativeLocatorSeedV1| {
            let mut bundle = serde_json::to_value(&base)?;
            bundle["discovery_peers"] = serde_json::json!([peer]);
            let bytes = serde_json::to_vec(&bundle)?;
            let digest = format!("{:x}", Sha256::digest(&bytes));
            saved.fill_installed_seed_routes(&bytes, &digest)
        };
        let mut saved = base.clone();
        assert_eq!(apply(&mut saved, &peer)?, 1);
        assert_eq!(apply(&mut saved, &peer)?, 0);
        assert_eq!(saved.seeds.len(), 2);
        let added = &saved.seeds[1];
        assert_eq!(added.transport_key, peer.transport_key);
        assert!(added.dynamic_probe.is_none() && added.observer_probe.is_none());

        let mut custom = base.clone();
        custom.nameserver = "1.1.1.1".parse()?;
        assert_eq!(apply(&mut custom, &peer)?, 0);
        let mut paired = base.clone();
        paired.seeds.clear();
        paired.validate_application_transport()?;
        assert!(paired.validate().is_err());
        assert_eq!(apply(&mut paired, &peer)?, 0);
        assert!(paired.seeds.is_empty());

        let mut rejected = base.clone();
        let mut bad = peer.clone();
        bad.transport_key.clone_from(&base.seeds[0].transport_key);
        assert!(apply(&mut rejected, &bad).is_err());
        bad = peer.clone();
        bad.contact.endpoint_key = base.seeds[0].contact.endpoint_key;
        assert!(apply(&mut rejected, &bad).is_err());
        bad = peer.clone();
        bad.contact.relays = vec!["https://unapproved.example.com/".into()];
        assert!(apply(&mut rejected, &bad).is_err());
        bad = peer;
        bad.contact.direct = vec!["127.0.0.1:42054".parse()?];
        assert!(apply(&mut rejected, &bad).is_err());
        assert_eq!(rejected.seeds.len(), 1);
        Ok(())
    }

    #[test]
    fn installed_seed_routes_require_both_keys_domain_and_pin() -> Result<()> {
        let original = pinned_discovery_fixture()?;
        let mut saved = original.clone();
        let mut updated = original.clone();
        updated.seeds[0]
            .contact
            .direct
            .push("8.8.8.8:42054".parse()?);
        let encode = |d: &NativeLocatorDiscoveryV1| {
            let bytes = serde_json::to_vec(d).unwrap();
            let pin = format!("{:x}", Sha256::digest(&bytes));
            (bytes, pin)
        };
        let (bytes, pin) = encode(&updated);
        assert!(saved
            .fill_installed_seed_routes(&bytes, &"0".repeat(64))
            .is_err());
        let mut other_transport = updated.clone();
        other_transport.seeds[0].transport_key[0] ^= 1;
        let mut other_endpoint = updated.clone();
        other_endpoint.seeds[0].contact.endpoint_key[0] ^= 1;
        for other in [other_transport, other_endpoint] {
            let (other, pin) = encode(&other);
            assert_eq!(saved.fill_installed_seed_routes(&other, &pin)?, 0);
        }
        let mut invalid = updated.clone();
        invalid.protocol[0] ^= 1;
        let (bad, digest) = encode(&invalid);
        assert!(saved.fill_installed_seed_routes(&bad, &digest).is_err());
        invalid = updated.clone();
        invalid.seeds[0].contact.direct[0] = "127.0.0.1:42054".parse()?;
        let (bad, digest) = encode(&invalid);
        assert!(saved.fill_installed_seed_routes(&bad, &digest).is_err());
        invalid = updated.clone();
        invalid.seeds.push(invalid.seeds[0].clone());
        let (bad, digest) = encode(&invalid);
        assert!(saved.fill_installed_seed_routes(&bad, &digest).is_err());
        assert_eq!(encode(&saved), encode(&original));
        assert_eq!(saved.fill_installed_seed_routes(&bytes, &pin)?, 1);
        assert_eq!(encode(&saved), encode(&updated));
        assert_eq!(saved.fill_installed_seed_routes(&bytes, &pin)?, 0);
        Ok(())
    }

    #[test]
    fn installed_https_requires_existing_public_resolver_and_same_trust() -> Result<()> {
        let mut original = pinned_discovery_fixture()?;
        original.nameserver = "223.5.5.5".parse()?;
        original.seeds[0]
            .contact
            .direct
            .push("8.8.8.8:42054".parse()?);
        let mut bundle = original.clone();
        bundle.https_nameservers.push(HttpsNameserverV1 {
            address: original.nameserver,
            server_name: "dns.alidns.com".into(),
        });
        let install = |saved: &mut NativeLocatorDiscoveryV1, new: &NativeLocatorDiscoveryV1| {
            let bytes = serde_json::to_vec(new)?;
            let pin = format!("{:x}", Sha256::digest(&bytes));
            saved.fill_installed_seed_routes(&bytes, &pin)
        };
        let mut saved = original.clone();
        assert_eq!(install(&mut saved, &bundle)?, 0);
        assert_eq!(saved.https_nameservers, bundle.https_nameservers);
        let mut custom = original.clone();
        custom.https_nameservers.push(HttpsNameserverV1 {
            address: original.nameserver,
            server_name: "resolver.example.org".into(),
        });
        let policy = custom.https_nameservers.clone();
        install(&mut custom, &bundle)?;
        assert_eq!(custom.https_nameservers, policy);
        for i in 0..5 {
            let mut foreign = bundle.clone();
            match i {
                0 => foreign.nameserver = "8.8.8.8".parse()?,
                1 => foreign.https_nameservers[0].address = "8.8.8.8".parse()?,
                2 => foreign.relays.clear(),
                3 => foreign.seeds[0].transport_key[0] ^= 1,
                _ => foreign.seeds[0].contact.endpoint_key[0] ^= 1,
            }
            let mut saved = original.clone();
            install(&mut saved, &foreign)?;
            assert!(saved.https_nameservers.is_empty());
        }
        let mut bad = bundle;
        bad.https_nameservers[0].server_name = "invalid name".into();
        assert!(install(&mut original, &bad).is_err());
        assert!(original.https_nameservers.is_empty());
        Ok(())
    }

    #[test]
    fn discovery_requires_approved_bootstrap_and_does_not_infer_target_trust() -> Result<()> {
        let config = pinned_discovery_fixture()?;
        config.validate()?;
        let carrier = IrohServiceEndpointV1 {
            instance: [3; 32],
            address: config.seeds[0].contact.clone(),
        };
        let public = NativeMailboxEndpointV7 {
            address: "8.8.8.8:60316".parse()?,
            max_connections: 4,
            max_bytes_per_minute: 67108864,
        };
        let (routes, until) =
            config.publication_routes(carrier.clone(), Some((public.clone(), 1500)), 1000)?;
        assert_eq!(routes.len(), 2);
        let signer = TransportIdentity::from_bytes(&[11; 32]);
        let record = sign_relay_record_v1(
            &signer,
            native_locator_id_v1(config.pins()),
            routes,
            1000,
            until,
            1,
        )?;
        let key = carrier.address.endpoint_key;
        use PairedDirectoryAction::{RaceNative, UseDirectory, WaitForOffer};
        assert_eq!(
            paired_directory_action(&record, key, &config.relays)?,
            RaceNative
        );
        let mut other = key;
        other[0] ^= 1;
        assert_eq!(
            paired_directory_action(&record, other, &config.relays)?,
            UseDirectory
        );
        assert_eq!(paired_directory_action(&record, key, &[])?, UseDirectory);
        for endpoint in &record.endpoints {
            let action = if endpoint.transport == crate::product_directory::RelayTransportV1::Udp {
                RaceNative
            } else {
                WaitForOffer
            };
            let single = sign_relay_record_v1(
                &signer,
                native_locator_id_v1(config.pins()),
                vec![endpoint.clone()],
                1000,
                until,
                2,
            )?;
            config.validate_service_routes(&single)?;
            assert_eq!(
                paired_directory_action(&single, key, &config.relays)?,
                action
            );
        }
        assert_eq!(
            until, 1500,
            "a directory lease must not extend the native observation"
        );
        let (routes, until) =
            config.publication_routes(carrier.clone(), Some((public.clone(), 999)), 1000)?;
        assert_eq!(routes.len(), 1);
        assert_eq!(until, 31000);
        let mut private = public.clone();
        private.address = "192.168.71.73:60316".parse()?;
        let (routes, _) =
            config.publication_routes(carrier.clone(), Some((private, 1500)), 1000)?;
        assert_eq!(
            routes.len(),
            1,
            "never publish LAN addresses into the public directory"
        );
        let mut native_only = carrier.clone();
        native_only.address.relays.clear();
        assert!(config
            .publication_routes(native_only.clone(), None, 1000)?
            .0
            .is_empty());
        assert_eq!(
            config
                .publication_routes(native_only, Some((public, 1500)), 1000)?
                .0
                .len(),
            1
        );
        let mut bad = config.clone();
        bad.seeds.clear();
        assert!(bad.validate().is_err());
        let mut bad = config.clone();
        bad.genesis = [0; 32];
        assert!(bad.validate().is_err());
        let mut bad = config.clone();
        bad.seeds[0].transport_key.clear();
        assert!(bad.validate().is_err());
        let mut bad = config;
        bad.seeds[0].contact.relays = vec!["https://unapproved.example.com/".into()];
        assert!(bad.validate().is_err());
        Ok(())
    }
}
