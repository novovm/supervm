//! One signer and one durable authorization book. Endorsed and explicitly
//! locally pinned trust are separate policies, sharing the same signed offers.
use super::*;

enum CarrierBulk {
    Disabled,
    Bulk,
    Retained,
}

impl CarrierBulk {
    fn from_record(record: &PeerSignedRelayRecordV1) -> Result<Self> {
        if NativeCarrierMailboxEndpointV8::supports_retained_bulk_v1(record)? {
            Ok(Self::Retained)
        } else if NativeCarrierMailboxEndpointV8::supports_bulk_v1(record)? {
            Ok(Self::Bulk)
        } else {
            Ok(Self::Disabled)
        }
    }

    fn endpoint(self, value: NativeCarrierMailboxEndpointV8) -> Result<RelayEndpointV1> {
        match self {
            Self::Disabled => value.endpoint(),
            Self::Bulk => value.endpoint_bulk_v1(),
            Self::Retained => value.endpoint_retained_bulk_v1(),
        }
    }
}

pub(crate) const PAIRED_V8: &[u8; 8] = b"NVPAIR08";
pub(crate) const PAIRED_COMPACT: &[u8; 8] = b"NVPAIR09";
const REQUEST_V2: &[u8; 8] = b"NVLSRQ02";
const MAILBOX_REQUEST_V1: &[u8; 8] = b"NVMBOX01";
const MAILBOX_REQUEST_V2: &[u8; 8] = b"NVMBOX02";
const MAILBOX_REQUEST_V3: &[u8; 8] = b"NVMBOX03";
const MAILBOX_REQUEST_V4: &[u8; 8] = b"NVMBOX04";
const MAILBOX_REQUEST_V6: &[u8] = b"NVMBOX06";
const MAILBOX_REQUEST_V7: &[u8; 8] = b"NVMBOX07";
const MAILBOX_REQUEST_V8: &[u8; 8] = b"NVMBOX08";
const MAILBOX_REQUEST_V5: &[u8; 8] = b"NVMBOX05";
const RESPONSE_CHUNK_V3: &[u8; 8] = b"NVLSRS03";
// Reuse the existing mailbox control-message chunk size on the same framed
// reliable carrier. This pre-Finished offer does not borrow mailbox AEAD state.
const OFFER_CHUNK: usize = 8192;
const OFFER_CHUNK_HEADER: usize = 16;
const _: () = assert!(OFFER_CHUNK + OFFER_CHUNK_HEADER <= crate::iroh_transport::IROH_MAX_FRAME_V1);
#[cfg(feature = "tls-transport")]
const _: () = assert!(OFFER_CHUNK + OFFER_CHUNK_HEADER <= crate::tls_transport::TLS_MAX_FRAME_V1);
// At most four sources with eight ML-DSA signatures and two records each.
// 4 sources * (8 signatures * <22KiB + 2 records * 32KiB + <2KiB
// metadata), plus one 32KiB online lease, fits below 1MiB.
pub(super) const MAX_OFFER_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceLeaseOfferV2 {
    pub version: u8,
    pub sources: Vec<BootstrapSourceV1>,
    pub lease: Option<PeerSignedRelayRecordV1>,
}

pub struct ServiceLeaseHostV1 {
    key: TransportIdentity,
    book: Mutex<ServiceLeaseBookV1>,
    lease_ms: u64,
}

impl ServiceLeaseHostV1 {
    pub fn check_continuous_native_carrier_v7(&self, transport: [u8; 32], now: u64) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_continuous_native_carrier_v7(self.key.public_key(), transport, now)
    }

    /// Explicit publication/removal of NVMBOX07 on the existing carrier.
    /// This changes a signed capability, not the node identity, custody or
    /// network participation policy. Old clients reject the versioned locator;
    /// callers must coordinate client upgrades before enabling it.
    pub fn rotate_native_carrier_mailbox_v7(
        &self,
        enabled: bool,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        ensure!(book.is_self_owned(), "self-owned policy required");
        let entry = book
            .entries
            .get(self.key.public_key())
            .context("service revoked")?;
        let route = IrohServiceEndpointV1::from_record(&entry.current)?;
        if !enabled {
            ensure!(
                NativeCarrierMailboxEndpointV8::from_record(&entry.current)?.is_none(),
                "different native carrier version active"
            );
        }
        let mut endpoints = entry.current.endpoints.clone();
        let endpoint = endpoints
            .iter_mut()
            .find(|e| e.transport == RelayTransportV1::IrohRendezvousV1)
            .context("Iroh service endpoint required")?;
        // Resource policy belongs to the node; toggling a codec cannot reset it.
        endpoint.uri = if enabled {
            NativeCarrierMailboxEndpointV7 { iroh: route }
                .endpoint()?
                .uri
        } else {
            route.endpoint()?.uri
        };
        let record = directory::sign_relay_record_v1(
            &self.key,
            entry.grant.record_id.clone(),
            endpoints,
            now,
            expires,
            entry
                .current
                .sequence
                .checked_add(1)
                .context("host sequence exhausted")?,
        )?;
        book.replace_self_owned_records(vec![record.clone()], now)?;
        Ok(record)
    }

    pub fn check_continuous_native_carrier_v8(&self, transport: [u8; 32], now: u64) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_continuous_native_carrier_v8(self.key.public_key(), transport, now)
    }

    /// Explicit publication/removal of NVMBOX08 on the existing carrier.
    /// This changes a signed capability, not the node identity, custody or
    /// network participation policy. Old clients reject the versioned locator;
    /// callers must coordinate client upgrades before enabling it.
    pub fn rotate_native_carrier_mailbox_v8(
        &self,
        enabled: bool,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        self.rotate_native_carrier_mailbox_v8_mode(enabled, None, now, expires)
    }
    /// Explicit bulk publication, same signer/service and unchanged resource policy.
    pub fn rotate_native_carrier_mailbox_bulk_v1(
        &self,
        enabled: bool,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mode = if enabled {
            CarrierBulk::Bulk
        } else {
            CarrierBulk::Disabled
        };
        self.rotate_native_carrier_mailbox_v8_mode(true, Some(mode), now, expires)
    }

    /// Publication is opt-in. When disabled, keep the original bulk capability.
    pub fn rotate_native_carrier_mailbox_retained_bulk_v1(
        &self,
        enabled: bool,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mode = if enabled {
            CarrierBulk::Retained
        } else {
            CarrierBulk::Bulk
        };
        self.rotate_native_carrier_mailbox_v8_mode(true, Some(mode), now, expires)
    }

    fn rotate_native_carrier_mailbox_v8_mode(
        &self,
        enabled: bool,
        bulk: Option<CarrierBulk>,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        ensure!(book.is_self_owned(), "self-owned policy required");
        let entry = book
            .entries
            .get(self.key.public_key())
            .context("service revoked")?;
        let route = IrohServiceEndpointV1::from_record(&entry.current)?;
        let bulk = bulk.unwrap_or(CarrierBulk::from_record(&entry.current)?);
        if !enabled {
            ensure!(
                NativeCarrierMailboxEndpointV7::from_record(&entry.current)?.is_none(),
                "different native carrier version active"
            );
        }
        let mut endpoints = entry.current.endpoints.clone();
        let endpoint = endpoints
            .iter_mut()
            .find(|e| e.transport == RelayTransportV1::IrohRendezvousV1)
            .context("Iroh service endpoint required")?;
        // Resource policy belongs to the node; toggling a codec cannot reset it.
        endpoint.uri = if enabled {
            bulk.endpoint(NativeCarrierMailboxEndpointV8 { iroh: route })?
                .uri
        } else {
            route.endpoint()?.uri
        };
        let record = directory::sign_relay_record_v1(
            &self.key,
            entry.grant.record_id.clone(),
            endpoints,
            now,
            expires,
            entry
                .current
                .sequence
                .checked_add(1)
                .context("host sequence exhausted")?,
        )?;
        book.replace_self_owned_records(vec![record.clone()], now)?;
        Ok(record)
    }

    pub fn check_continuous_native_peer_v7(&self, now: u64) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_continuous_native_peer_v7(self.key.public_key(), now)
    }

    /// Publish/remove an explicitly running native listener using the SAME
    /// signer and durable sequence/revocation owner. Also works for native-only
    /// records; does not manufacture an Iroh endpoint or extend live requests.
    pub fn rotate_native_mailbox_v7(
        &self,
        endpoint: Option<&NativeMailboxEndpointV7>,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        ensure!(book.is_self_owned(), "self-owned policy required");
        let entry = book
            .entries
            .get(self.key.public_key())
            .context("service revoked")?;
        let mut endpoints: Vec<_> = entry
            .current
            .endpoints
            .iter()
            .filter(|e| e.transport != RelayTransportV1::Udp)
            .cloned()
            .collect();
        if let Some(endpoint) = endpoint {
            endpoints.push(endpoint.endpoint()?);
        }
        let record = directory::sign_relay_record_v1(
            &self.key,
            entry.grant.record_id.clone(),
            endpoints,
            now,
            expires,
            entry
                .current
                .sequence
                .checked_add(1)
                .context("host sequence exhausted")?,
        )?;
        book.replace_self_owned_records(vec![record.clone()], now)?;
        Ok(record)
    }

    pub fn check_continuous_tls_peer_v1(
        &self,
        endpoint: &TlsServiceEndpointV1,
        now: u64,
    ) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_continuous_tls_peer_v1(self.key.public_key(), endpoint, now)
    }
    pub fn check_continuous_native_tls_v8(
        &self,
        endpoint: &TlsServiceEndpointV1,
        now: u64,
    ) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_continuous_native_tls_v8(self.key.public_key(), endpoint, now)
    }
    /// Local stable service identity supervision for the explicit V4 protocol.
    /// It issues no lease, updates no locator and does not bypass tombstones.
    pub fn check_continuous_peer_v4(&self, endpoint: [u8; 32], now: u64) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_continuous_peer_v4(self.key.public_key(), endpoint, now)
    }
    /// Fast local supervision; does not renew or perform file/network IO.
    pub fn check_route(&self, endpoint: [u8; 32], instance: [u8; 32], now: u64) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .check_route(self.key.public_key(), endpoint, instance, now)
    }
    /// Only an already durable book is accepted. The caller must explicitly
    /// enroll or restore it with the install owner's unchanged trust policy.
    pub fn new(key: TransportIdentity, book: ServiceLeaseBookV1) -> Result<Self> {
        ensure!(
            book.persistence.is_some() && !book.failed,
            "durable host required"
        );
        // A revoked host may reopen solely to publish the signed revocation.
        let pin = key.public_key();
        ensure!(
            book.entries.contains_key(pin) || book.tombstones.contains(pin),
            "host not enrolled"
        );
        Ok(Self {
            key,
            book: Mutex::new(book),
            lease_ms: MAX_SERVICE_LEASE_MS,
        })
    }

    /// A local operator can shorten online leases, never exceed protocol limits
    /// or extend the independently signed bootstrap authorization.
    pub fn with_lease_limit(mut self, lease_ms: u64) -> Result<Self> {
        ensure!(
            (1..=MAX_SERVICE_LEASE_MS).contains(&lease_ms),
            "host lease limit"
        );
        self.lease_ms = lease_ms;
        Ok(self)
    }

    /// This receives externally signed sources. It has no publisher private
    /// key and cannot manufacture an authorized source, rotate roots or revive
    /// a revoked node. The same durable CAS covers imported grants and leases.
    pub fn replace_sources(&self, sources: Vec<BootstrapSourceV1>, now: u64) -> Result<()> {
        self.book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?
            .replace_sources(sources, now)
    }

    /// Reuse the live published lease. Never remint a future-dated invitation
    /// on the critical path and never send one beyond this store generation.
    pub(crate) fn current_paired_offer(&self, now: u64, until: u64) -> Result<ServiceLeaseOfferV2> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        book.observe(now)?;
        ensure!(book.is_self_owned(), "paired owner required");
        let entry = book
            .entries
            .get(self.key.public_key())
            .context("service revoked")?;
        let record = &entry.current;
        ensure!(
            record.issued_at_ms <= now
                && now < record.expires_at_ms
                && record.expires_at_ms <= until.min(entry.expires)
                && NativeCarrierMailboxEndpointV8::from_record(record)?.is_some(),
            "no live paired offer"
        );
        Ok(ServiceLeaseOfferV2 {
            version: 2,
            sources: Vec::new(),
            lease: Some(record.clone()),
        })
    }

    pub fn offer(&self, now: u64) -> Result<ServiceLeaseOfferV2> {
        self.offer_until(now, u64::MAX)
    }

    /// Bound each online lease to the selected store's unchanged deadline.
    pub fn offer_until(&self, now: u64, store_expires_ms: u64) -> Result<ServiceLeaseOfferV2> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        book.observe(now)?;
        // Do not serve expired source sets, even when a lease was once valid.
        if let ServiceTrustV1::Endorsed(policy) = &book.policy {
            validated_sources(&book.sources, policy, now, &book.verifier)?;
        }
        let pin = self.key.public_key();
        let lease = match book.entries.get(pin) {
            Some(entry) => {
                ensure!(entry.expires > now, "host authority expired");
                let record = directory::sign_relay_record_v1(
                    &self.key,
                    entry.grant.record_id.clone(),
                    entry.grant.endpoints.clone(),
                    now,
                    now.saturating_add(self.lease_ms)
                        .min(entry.expires)
                        .min(store_expires_ms),
                    entry
                        .current
                        .sequence
                        .checked_add(1)
                        .context("host sequence exhausted")?,
                )?;
                Some(record)
            }
            None => None,
        };
        let offer = ServiceLeaseOfferV2 {
            version: 2,
            sources: book.sources(),
            lease,
        };
        // Check response bounds BEFORE consuming a sequence or writing disk.
        encode(&offer)?;
        if let Some(record) = &offer.lease {
            let endpoint = IrohServiceEndpointV1::from_record(record)?;
            book.accept_renewal(
                record.clone(),
                pin,
                endpoint.address.endpoint_key,
                endpoint.instance,
                now,
            )?;
        }
        Ok(offer)
    }

    /// Local service owner starts a fresh bounded store on the SAME transport.
    /// This is never available to the Publisher-endorsed policy.
    pub fn rotate_self_owned(
        &self,
        endpoint: &IrohServiceEndpointV1,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        let entry = book
            .entries
            .get(self.key.public_key())
            .context("service revoked")?;
        let tls = TlsServiceEndpointV1::from_record(&entry.current)?;
        self.rotate_with_routes(&mut book, endpoint, tls.as_ref(), None, now, expires)
    }

    /// Explicit owner publication/removal of the optional TLS listener. This
    /// signs the existing node record and commits through the same durable book.
    pub fn rotate_self_owned_with_tls_v1(
        &self,
        endpoint: &IrohServiceEndpointV1,
        tls: Option<&TlsServiceEndpointV1>,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        self.rotate_with_routes(&mut book, endpoint, tls, None, now, expires)
    }

    /// Refresh resource hints for the currently running listeners in one
    /// existing signing transaction. A hint is not a reservation or permission;
    /// live admission can shrink without killing accepted operations.
    pub(crate) fn rotate_self_owned_resources_v1(
        &self,
        endpoint: &IrohServiceEndpointV1,
        tls: Option<&TlsServiceEndpointV1>,
        native: Option<&NativeMailboxEndpointV7>,
        inbound_capacity: u16,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        ensure!(inbound_capacity > 0, "empty service capacity hint");
        let mut book = self
            .book
            .lock()
            .map_err(|_| anyhow::anyhow!("host unavailable"))?;
        self.rotate_with_routes(
            &mut book,
            endpoint,
            tls,
            Some((native, inbound_capacity)),
            now,
            expires,
        )
    }

    fn rotate_with_routes(
        &self,
        book: &mut ServiceLeaseBookV1,
        endpoint: &IrohServiceEndpointV1,
        tls: Option<&TlsServiceEndpointV1>,
        resources: Option<(Option<&NativeMailboxEndpointV7>, u16)>,
        now: u64,
        expires: u64,
    ) -> Result<PeerSignedRelayRecordV1> {
        ensure!(book.is_self_owned(), "self-owned policy required");
        let pin = self.key.public_key();
        let entry = book.entries.get(pin).context("service revoked")?;
        ensure!(
            IrohServiceEndpointV1::from_record(&entry.current)?
                .address
                .endpoint_key
                == endpoint.address.endpoint_key,
            "self-owned transport changed"
        );
        let mut carrier = if NativeCarrierMailboxEndpointV8::from_record(&entry.current)?.is_some()
        {
            let value = NativeCarrierMailboxEndpointV8 {
                iroh: endpoint.clone(),
            };
            CarrierBulk::from_record(&entry.current)?.endpoint(value)?
        } else if NativeCarrierMailboxEndpointV7::from_record(&entry.current)?.is_some() {
            NativeCarrierMailboxEndpointV7 {
                iroh: endpoint.clone(),
            }
            .endpoint()?
        } else {
            endpoint.endpoint()?
        };
        // Address/instance renewal does not reset node-owned resource policy.
        let previous = entry
            .current
            .endpoints
            .iter()
            .find(|e| e.transport == RelayTransportV1::IrohRendezvousV1)
            .context("Iroh service endpoint required")?;
        carrier.priority = previous.priority;
        carrier.max_sessions = resources.map_or(previous.max_sessions, |(_, n)| u32::from(n));
        carrier.max_bytes_per_minute = previous.max_bytes_per_minute;
        let mut endpoints = vec![carrier];
        if let Some(tls) = tls {
            let mut current = tls.clone();
            if let Some((_, capacity)) = resources {
                current.max_connections = current.max_connections.min(capacity);
            }
            endpoints.push(current.endpoint()?);
        }
        // Normal Iroh/TLS declaration renewal preserves the independent native
        // service. Only explicit native publication/removal changes that route.
        if let Some((native, capacity)) = resources {
            if let Some(native) = native {
                let mut current = native.clone();
                current.max_connections = current.max_connections.min(capacity);
                endpoints.push(current.endpoint()?);
            }
        } else if let Some(native) = entry
            .current
            .endpoints
            .iter()
            .find(|e| e.transport == RelayTransportV1::Udp)
        {
            endpoints.push(native.clone());
        }
        let record = directory::sign_relay_record_v1(
            &self.key,
            entry.grant.record_id.clone(),
            endpoints,
            now,
            expires,
            entry
                .current
                .sequence
                .checked_add(1)
                .context("host sequence exhausted")?,
        )?;
        book.replace_self_owned_records(vec![record.clone()], now)?;
        Ok(record)
    }
}

impl ServiceLeaseBookV1 {
    /// A separately approved mirror can deliver fresh signed sources after all
    /// service routes expire. It cannot introduce source IDs, replace local
    /// priorities, omit an admitted publisher, or mint a service lease.
    pub fn accept_bootstrap_sources(
        &mut self,
        updates: Vec<BootstrapSourceV1>,
        now: u64,
    ) -> Result<()> {
        ensure!(
            updates.len() == self.sources.len(),
            "incomplete bootstrap refresh"
        );
        validated_sources(&updates, self.policy.endorsed()?, now, &self.verifier)?;
        let mut sources = self.sources();
        for update in updates {
            let source = sources
                .iter_mut()
                .find(|old| old.manifest.manifest_id == update.manifest.manifest_id)
                .context("unapproved bootstrap source identity")?;
            source.manifest = update.manifest;
        }
        self.replace_sources(sources, now)
    }

    /// Persist trustworthy revocations even if the accompanying lease is absent
    /// or invalid. A bad lease never authorizes discovery or application IO.
    /// The caller pins the carrier and checks its own path policy before dialing.
    pub fn accept_offer(
        &mut self,
        offer: ServiceLeaseOfferV2,
        pin: &[u8],
        endpoint: [u8; 32],
        instance: [u8; 32],
        now: u64,
    ) -> Result<u64> {
        self.accept_offer_sources(&offer, pin, endpoint, instance, now)?;
        let record = offer.lease.context("service no longer authorized")?;
        let expiry = record.expires_at_ms;
        self.accept_renewal(record, pin, endpoint, instance, now)?;
        Ok(expiry)
    }

    fn accept_offer_sources(
        &mut self,
        offer: &ServiceLeaseOfferV2,
        pin: &[u8],
        endpoint: [u8; 32],
        instance: [u8; 32],
        now: u64,
    ) -> Result<()> {
        ensure!(offer.version == 2, "service offer version");
        encode(offer)?;
        if matches!(self.policy, ServiceTrustV1::SelfOwned(_)) {
            ensure!(
                offer.sources.is_empty(),
                "self-owned offer cannot import endorsements"
            );
            return self.check_bootstrap_route(pin, endpoint, instance, now);
        }
        // A peer only refreshes source IDs the install owner already admitted.
        // Missing sources are not revocations: retain independent publishers.
        validated_sources(&offer.sources, self.policy.endorsed()?, now, &self.verifier)?;
        let mut sources = self.sources();
        for update in &offer.sources {
            let source = sources
                .iter_mut()
                .find(|old| old.manifest.manifest_id == update.manifest.manifest_id)
                .context("unapproved online source identity")?;
            // Source kind and local priority are not covered by the manifest
            // signature. Keep these local admission attributes unchanged.
            source.manifest = update.manifest.clone();
        }
        self.replace_sources(sources, now)?;
        self.check_route(pin, endpoint, instance, now)
    }
}

/// Bounded activation wait, NOT a clock correction or an expiry grace period.
/// Sources/revocations are validated and persisted at the caller's real time
/// first. Only a cryptographically checked, pinned online renewal may wait.
/// No discovery/application IO is authorized until the ORIGINAL validator
/// accepts it at real local time; the original carrier/operation guard remains
/// active. The book mutex is never held across an await.
pub async fn accept_service_offer_with_activation_v2(
    book: &Mutex<ServiceLeaseBookV1>,
    offer: ServiceLeaseOfferV2,
    pin: &[u8],
    expected: &IrohServiceEndpointV1,
    now: impl Fn() -> Result<u64>,
    check: impl Fn() -> Result<()>,
) -> Result<u64> {
    use std::time::{Duration, Instant};
    const WAIT: Duration = Duration::from_millis(2000);
    let until = Instant::now() + WAIT;
    check()?;
    let record = {
        let mut owner = book
            .lock()
            .map_err(|_| anyhow::anyhow!("lease owner unavailable"))?;
        // Sampling inside the owner lock prevents contention from looking like
        // a clock rollback. Never substitute a peer's timestamp for this sample.
        let current = now()?;
        owner.accept_offer_sources(
            &offer,
            pin,
            expected.address.endpoint_key,
            expected.instance,
            current,
        )?;
        let record = offer.lease.context("service no longer authorized")?;
        if record.issued_at_ms <= current {
            let expiry = record.expires_at_ms;
            owner.accept_renewal(
                record,
                pin,
                expected.address.endpoint_key,
                expected.instance,
                current,
            )?;
            return Ok(expiry);
        }
        // This verification at issued_at only checks the candidate signature,
        // shape and lifetime. It does not publish it, advance the book clock,
        // confer authority, or qualify the candidate for application traffic.
        let address = verify(
            &record,
            record.issued_at_ms,
            MAX_SERVICE_LEASE_MS,
            &owner.verifier,
        )?;
        ensure!(
            record.relay_public_key == pin
                && address.address.endpoint_key == expected.address.endpoint_key
                && address.instance == expected.instance,
            "renewal identity differs"
        );
        let entry = owner.entries.get(pin).context("service revoked")?;
        ensure!(
            record.expires_at_ms <= entry.expires,
            "renewal exceeds authority"
        );
        newer(&entry.current, &record)?;
        ensure!(
            record.issued_at_ms - current <= WAIT.as_millis() as u64,
            "service lease activation wait exceeded"
        );
        record
    };
    loop {
        check()?;
        ensure!(
            Instant::now() < until,
            "service lease activation wait exceeded"
        );
        {
            let mut owner = book
                .lock()
                .map_err(|_| anyhow::anyhow!("lease owner unavailable"))?;
            let current = now()?;
            owner.check_bootstrap_route(
                pin,
                expected.address.endpoint_key,
                expected.instance,
                current,
            )?;
            if current >= record.issued_at_ms {
                let expiry = record.expires_at_ms;
                owner.accept_renewal(
                    record,
                    pin,
                    expected.address.endpoint_key,
                    expected.instance,
                    current,
                )?;
                return Ok(expiry);
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn encode(offer: &ServiceLeaseOfferV2) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(offer)?;
    ensure!(bytes.len() <= MAX_OFFER_BYTES, "service offer budget");
    Ok(bytes)
}

pub(super) async fn write_control_message(
    stream: &mut CarrierStreamV1<'_>,
    tag: &[u8; 8],
    bytes: &[u8],
    limit: usize,
) -> Result<()> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= limit,
        "service offer budget"
    );
    for (index, chunk) in bytes.chunks(OFFER_CHUNK).enumerate() {
        let mut frame = Vec::with_capacity(OFFER_CHUNK_HEADER + chunk.len());
        frame.extend_from_slice(tag);
        frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        frame.extend_from_slice(&((index * OFFER_CHUNK) as u32).to_be_bytes());
        frame.extend_from_slice(chunk);
        stream.write_frame(&frame).await?;
    }
    Ok(())
}

fn append_control_chunk(
    bytes: &[u8],
    tag: &[u8; 8],
    body: &mut Vec<u8>,
    total: &mut usize,
    limit: usize,
) -> Result<()> {
    ensure!(
        bytes.len() > OFFER_CHUNK_HEADER
            && bytes.len() <= OFFER_CHUNK_HEADER + OFFER_CHUNK
            && bytes.starts_with(tag),
        "service offer response version/chunk"
    );
    let length = u32::from_be_bytes(bytes[8..12].try_into()?) as usize;
    let offset = u32::from_be_bytes(bytes[12..16].try_into()?) as usize;
    ensure!(
        length > 0 && length <= limit && offset == body.len(),
        "service offer response size/offset"
    );
    if body.is_empty() {
        *total = length;
    }
    ensure!(
        length == *total
            && body.len() < *total
            && bytes.len() - OFFER_CHUNK_HEADER == (*total - body.len()).min(OFFER_CHUNK),
        "service offer response framing"
    );
    if body.is_empty() {
        body.reserve_exact(length);
    }
    body.extend_from_slice(&bytes[OFFER_CHUNK_HEADER..]);
    Ok(())
}

pub(super) async fn read_control_message(
    stream: &mut CarrierStreamV1<'_>,
    tag: &[u8; 8],
    limit: usize,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut total = 0;
    for _ in 0..limit.div_ceil(OFFER_CHUNK) {
        let frame = stream
            .read_frame()
            .await
            .context(ServiceOfferStepV2::Read)?;
        append_control_chunk(&frame, tag, &mut bytes, &mut total, limit)
            .context(ServiceOfferStepV2::Decode)?;
        if bytes.len() == total {
            return Ok(bytes);
        }
    }
    anyhow::bail!("service control response incomplete")
}

/// Explicit V2, with no V1 probing/fallback. This precedes the existing
/// Finished-bound service handshake; it does not replace that authentication.
pub async fn request_service_offer_v2(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<ServiceLeaseOfferV2> {
    request_offer(stream, REQUEST_V2).await
}

/// Explicit mailbox selection on the same service endpoint; old servers reject
/// this prelude. Never probe or fall back to the rendezvous payload protocol.
pub async fn request_mailbox_offer_v1(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<ServiceLeaseOfferV2> {
    request_offer(stream, MAILBOX_REQUEST_V1).await
}
/// Explicit continuous-connection and cursor notification support. No fallback.
pub async fn request_mailbox_offer_v2(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<ServiceLeaseOfferV2> {
    request_offer(stream, MAILBOX_REQUEST_V2).await
}
/// Same mailbox operations, explicitly selecting a lease-bounded authenticated
/// window instead of the legacy 30s stream. Unsupported hosts reject, no fallback.
pub async fn request_mailbox_offer_v3(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<ServiceLeaseOfferV2> {
    request_offer(stream, MAILBOX_REQUEST_V3).await
}
// Carry the exact two fixed-width byte arrays as bytes, not decimal
// JSON. All remaining signed fields use the original bounded V2 codec.
fn compact_offer(mut offer: ServiceLeaseOfferV2) -> Result<Vec<u8>> {
    use crate::product_overlay::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
    ensure!(
        offer.version == 2 && offer.sources.is_empty(),
        "unexpected paired sources"
    );
    let lease = offer.lease.as_mut().context("missing invitation")?;
    ensure!(
        lease.relay_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES
            && lease.signature.len() == MLDSA65_SIGNATURE_BYTES,
        "invitation width"
    );
    let mut out = std::mem::take(&mut lease.relay_public_key);
    out.append(&mut lease.signature);
    out.extend_from_slice(&encode(&offer)?);
    ensure!(out.len() <= MAX_OFFER_BYTES, "oversized invitation");
    Ok(out)
}

fn unpack_offer(bytes: &[u8]) -> Result<ServiceLeaseOfferV2> {
    use crate::product_overlay::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
    let offset = MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES;
    ensure!(
        bytes.len() > offset && bytes.len() <= MAX_OFFER_BYTES,
        "invitation length"
    );
    let mut offer: ServiceLeaseOfferV2 = serde_json::from_slice(&bytes[offset..])?;
    ensure!(
        offer.version == 2 && offer.sources.is_empty(),
        "unexpected paired sources"
    );
    let lease = offer.lease.as_mut().context("missing invitation")?;
    ensure!(
        lease.relay_public_key.is_empty() && lease.signature.is_empty(),
        "ambiguous invitation"
    );
    lease.relay_public_key = bytes[..MLDSA65_PUBLIC_KEY_BYTES].to_vec();
    lease.signature = bytes[MLDSA65_PUBLIC_KEY_BYTES..offset].to_vec();
    Ok(offer)
}

pub(crate) async fn request_paired_offer(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<ServiceLeaseOfferV2> {
    stream
        .write_frame(PAIRED_COMPACT)
        .await
        .context(ServiceOfferStepV2::Write)?;
    let bytes = read_control_message(stream, RESPONSE_CHUNK_V3, MAX_OFFER_BYTES).await?;
    unpack_offer(&bytes).context(ServiceOfferStepV2::Decode)
}

async fn request_offer(
    stream: &mut CarrierStreamV1<'_>,
    request: &[u8; 8],
) -> Result<ServiceLeaseOfferV2> {
    stream
        .write_frame(request)
        .await
        .context(ServiceOfferStepV2::Write)?;
    let bytes = read_control_message(stream, RESPONSE_CHUNK_V3, MAX_OFFER_BYTES).await?;
    (|| {
        let offer: ServiceLeaseOfferV2 = serde_json::from_slice(&bytes)?;
        ensure!(offer.version == 2, "service offer version");
        Ok(offer)
    })()
    .context(ServiceOfferStepV2::Decode)
}

/// An anyhow context preserves the original sealed carrier error for the
/// existing retry predicate. This phase is diagnostic only, never authority.
#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum ServiceOfferStepV2 {
    #[error("service offer request write")]
    Write,
    #[error("service offer response read")]
    Read,
    #[error("service offer response decode")]
    Decode,
}

pub async fn serve_service_offer_v2(
    stream: &mut CarrierStreamV1<'_>,
    host: &ServiceLeaseHostV1,
    now: impl FnOnce() -> Result<u64>,
) -> Result<()> {
    serve_service_offer_selected_v2(stream, || Ok((host.offer(now()?)?, ()))).await
}

/// Select the store and its offer together AFTER receiving the V2 request.
/// A generation switch cannot pair a new lease with an older store instance.
pub async fn serve_service_offer_selected_v2<T>(
    stream: &mut CarrierStreamV1<'_>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
) -> Result<T> {
    ensure!(
        stream.read_frame().await?.as_slice() == REQUEST_V2,
        "service offer request version"
    );
    let (offer, selected) = select()?;
    write_control_message(stream, RESPONSE_CHUNK_V3, &encode(&offer)?, MAX_OFFER_BYTES).await?;
    Ok(selected)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NodeServiceV1 {
    MailboxNative,
    MailboxNativeV8,
    MailboxPrefetch,
    Rendezvous,
    Mailbox,
    MailboxRealtime,
    MailboxWindow,
    MailboxContinuous,
    MailboxMultiplex,
}

/// Explicit transport-sharing version. Existing V4 business requests, storage
/// and continuous owner rules remain, but Finished is bound to each QUIC stream.
/// An old peer rejects this selector; callers must not silently retry V4.
pub async fn request_mailbox_multiplex_v5<'scope>(
    stream: &mut CarrierStreamV1<'scope>,
) -> Result<crate::carrier_stream::CarrierMultiplexV1<'scope>> {
    ensure!(!stream.is_multiplexed(), "multiplex root already selected");
    request_multiplex_selector(stream).await?;
    stream.multiplex_v1()
}

pub async fn request_mailbox_multiplex_lane_v5(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    ensure!(
        stream.is_multiplexed(),
        "multiplex lane requires shared carrier"
    );
    request_multiplex_selector(stream).await
}

async fn request_multiplex_selector(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    stream.write_frame(MAILBOX_REQUEST_V5).await?;
    ensure!(
        stream.read_frame().await?.as_slice() == MAILBOX_REQUEST_V5,
        "mailbox multiplex version rejected"
    );
    Ok(())
}

pub(crate) async fn accept_mailbox_multiplex_lane_v5(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<()> {
    ensure!(
        stream.is_multiplexed(),
        "multiplex lane requires shared carrier"
    );
    ensure!(
        stream.read_frame().await?.as_slice() == MAILBOX_REQUEST_V5,
        "mailbox multiplex lane version rejected"
    );
    stream.write_frame(MAILBOX_REQUEST_V5).await
}

pub async fn request_mailbox_multiplex_v6<'scope>(
    stream: &mut CarrierStreamV1<'scope>,
) -> Result<crate::carrier_stream::CarrierMultiplexV1<'scope>> {
    ensure!(!stream.is_multiplexed(), "multiplex root already selected");
    request_prefetch_selector(stream).await?;
    stream.multiplex_v1()
}

/// Select the same NVMBOX06 service on one owned, authenticated byte stream.
/// This selects a protocol only: the bound identity handshake and encrypted
/// V6 negotiation still follow. It does not claim QUIC multiplexing or privacy.
pub async fn request_mailbox_continuous_v6(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    request_prefetch_selector(stream).await
}

/// Explicit structured mailbox service. A matching echo is only selection;
/// structured Finished on this exact carrier MUST precede NativeCarrierPump.
/// Unsupported peers fail here; there is no fallback to a JSON mailbox codec.
pub async fn request_mailbox_native_v7(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    stream.write_frame(MAILBOX_REQUEST_V7).await?;
    ensure!(
        stream.read_frame().await?.as_slice() == MAILBOX_REQUEST_V7,
        "native mailbox version rejected"
    );
    Ok(())
}

pub async fn request_mailbox_multiplex_lane_v6(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    ensure!(
        stream.is_multiplexed(),
        "multiplex lane requires shared carrier"
    );
    request_prefetch_selector(stream).await
}

async fn request_prefetch_selector(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    stream.write_frame(MAILBOX_REQUEST_V6).await?;
    ensure!(
        stream.read_frame().await?.as_slice() == MAILBOX_REQUEST_V6,
        "mailbox multiplex version rejected"
    );
    Ok(())
}

pub(crate) async fn accept_mailbox_multiplex_lane_v6(
    stream: &mut CarrierStreamV1<'_>,
) -> Result<()> {
    ensure!(
        stream.is_multiplexed(),
        "multiplex lane requires shared carrier"
    );
    ensure!(
        stream.read_frame().await?.as_slice() == MAILBOX_REQUEST_V6,
        "mailbox multiplex lane version rejected"
    );
    stream.write_frame(MAILBOX_REQUEST_V6).await
}

/// V4 selects the same mailbox operations under local peer trust, without a
/// service lease. This prelude carries NO credentials or authority; fresh
/// Finished plus encrypted BeginContinuousV4/ContinuousReadyV4 must follow.
/// There is no negotiation fallback to the old lease-bound versions.
pub async fn request_mailbox_continuous_v4(stream: &mut CarrierStreamV1<'_>) -> Result<()> {
    stream.write_frame(MAILBOX_REQUEST_V4).await?;
    ensure!(
        stream.read_frame().await?.as_slice() == MAILBOX_REQUEST_V4,
        "mailbox continuous version rejected"
    );
    Ok(())
}

/// Only the self-owned runtime exposes V4. Selecting it performs local stable
/// identity supervision, NOT offer issuance or rendezvous-store allocation.
pub async fn serve_self_owned_node_selected_v4<T>(
    stream: &mut CarrierStreamV1<'_>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
    continuous: impl FnOnce() -> Result<()>,
) -> Result<(NodeServiceV1, Option<T>)> {
    serve_self_owned_node_selected_v7(stream, select, continuous, || {
        anyhow::bail!("native mailbox not enabled on this listener")
    })
    .await
}

/// The same service dispatcher with an explicit native capability check.
/// Legacy callers use the wrapper above and continue rejecting NVMBOX07.
pub async fn serve_self_owned_node_selected_v7<T>(
    stream: &mut CarrierStreamV1<'_>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
    continuous: impl FnOnce() -> Result<()>,
    native: impl FnOnce() -> Result<()>,
) -> Result<(NodeServiceV1, Option<T>)> {
    let (kind, selected, _) = dispatch_self_owned_node(
        stream,
        select,
        continuous,
        native,
        || anyhow::bail!("session-clock mailbox not enabled on this listener"),
        false,
    )
    .await?;
    Ok((kind, selected))
}

/// Explicit V8 listener. The selector only selects the existing mailbox and
/// captures a local clock candidate before callback work. Authentication and
/// encrypted time exchange still follow; the candidate is not trusted UTC.
/// An unavailable local wall clock must not prevent identity authentication.
pub async fn serve_self_owned_node_selected_v8<T>(
    stream: &mut CarrierStreamV1<'_>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
    continuous: impl FnOnce() -> Result<()>,
    native_v7: impl FnOnce() -> Result<()>,
    native_v8: impl FnOnce() -> Result<()>,
) -> Result<(
    NodeServiceV1,
    Option<T>,
    Option<crate::network_time::ClockAnchorV1>,
)> {
    dispatch_self_owned_node(stream, select, continuous, native_v7, native_v8, true).await
}

fn self_owned_node_service(request: &[u8], allow_v8: bool) -> Result<NodeServiceV1> {
    Ok(
        if (request == MAILBOX_REQUEST_V8 || request == PAIRED_V8 || request == PAIRED_COMPACT)
            && allow_v8
        {
            NodeServiceV1::MailboxNativeV8
        } else if request == MAILBOX_REQUEST_V7 {
            NodeServiceV1::MailboxNative
        } else if request == MAILBOX_REQUEST_V6 {
            NodeServiceV1::MailboxPrefetch
        } else if request == MAILBOX_REQUEST_V5 {
            NodeServiceV1::MailboxMultiplex
        } else if request == MAILBOX_REQUEST_V4 {
            NodeServiceV1::MailboxContinuous
        } else {
            legacy_node_service(request)?
        },
    )
}

async fn dispatch_self_owned_node<T>(
    stream: &mut CarrierStreamV1<'_>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
    continuous: impl FnOnce() -> Result<()>,
    native_v7: impl FnOnce() -> Result<()>,
    native_v8: impl FnOnce() -> Result<()>,
    allow_v8: bool,
) -> Result<(
    NodeServiceV1,
    Option<T>,
    Option<crate::network_time::ClockAnchorV1>,
)> {
    let request = stream.read_frame().await?;
    dispatch_self_owned_node_frame(
        stream, request, select, continuous, native_v7, native_v8, allow_v8,
    )
    .await
}

pub(crate) async fn dispatch_self_owned_node_frame<T>(
    stream: &mut CarrierStreamV1<'_>,
    request: Vec<u8>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
    continuous: impl FnOnce() -> Result<()>,
    native_v7: impl FnOnce() -> Result<()>,
    native_v8: impl FnOnce() -> Result<()>,
    allow_v8: bool,
) -> Result<(
    NodeServiceV1,
    Option<T>,
    Option<crate::network_time::ClockAnchorV1>,
)> {
    let anchor = if (request.as_slice() == MAILBOX_REQUEST_V8
        || request.as_slice() == PAIRED_V8
        || request.as_slice() == PAIRED_COMPACT)
        && allow_v8
    {
        crate::network_time::ClockAnchorV1::capture().ok()
    } else {
        None
    };
    let kind = self_owned_node_service(&request, allow_v8)?;
    #[cfg(all(feature = "iroh-transport", feature = "mailbox-seal"))]
    if stream.is_private() {
        ensure!(
            matches!(
                kind,
                NodeServiceV1::Rendezvous | NodeServiceV1::MailboxNativeV8
            ),
            "private circuit requires APFL discovery or mailbox V8"
        );
    }
    match kind {
        NodeServiceV1::MailboxNativeV8 => {
            native_v8()?;
            if request == PAIRED_V8 || request == PAIRED_COMPACT {
                // Send the existing signed V2 offer instead of a bare selector echo.
                // Keep the original stream and V8 authentication deadline.
                let (offer, _) = select()?;
                ensure!(
                    offer.sources.is_empty() && offer.lease.is_some(),
                    "paired service unavailable"
                );
                let bytes = if request == PAIRED_COMPACT {
                    compact_offer(offer)?
                } else {
                    encode(&offer)?
                };
                write_control_message(stream, RESPONSE_CHUNK_V3, &bytes, MAX_OFFER_BYTES).await?;
            } else {
                stream.write_frame(MAILBOX_REQUEST_V8).await?;
            }
            Ok((kind, None, anchor))
        }
        NodeServiceV1::MailboxNative => {
            native_v7()?;
            stream.write_frame(MAILBOX_REQUEST_V7).await?;
            Ok((kind, None, None))
        }
        NodeServiceV1::MailboxPrefetch
        | NodeServiceV1::MailboxMultiplex
        | NodeServiceV1::MailboxContinuous => {
            continuous()?;
            stream.write_frame(&request).await?;
            Ok((kind, None, None))
        }
        _ => {
            let (offer, selected) = select()?;
            write_control_message(stream, RESPONSE_CHUNK_V3, &encode(&offer)?, MAX_OFFER_BYTES)
                .await?;
            Ok((kind, Some(selected), None))
        }
    }
}

/// The bounded service selector only chooses a protocol, never trust or privacy.
/// Both paths still require the unchanged offer verification and Finished binding.
pub async fn serve_node_offer_selected_v1<T>(
    stream: &mut CarrierStreamV1<'_>,
    select: impl FnOnce() -> Result<(ServiceLeaseOfferV2, T)>,
) -> Result<(NodeServiceV1, T)> {
    let kind = legacy_node_service(&stream.read_frame().await?)?;
    let (offer, selected) = select()?;
    write_control_message(stream, RESPONSE_CHUNK_V3, &encode(&offer)?, MAX_OFFER_BYTES).await?;
    Ok((kind, selected))
}

fn legacy_node_service(request: &[u8]) -> Result<NodeServiceV1> {
    let kind = if request == REQUEST_V2 {
        NodeServiceV1::Rendezvous
    } else if request == MAILBOX_REQUEST_V1 {
        NodeServiceV1::Mailbox
    } else if request == MAILBOX_REQUEST_V2 {
        NodeServiceV1::MailboxRealtime
    } else if request == MAILBOX_REQUEST_V3 {
        NodeServiceV1::MailboxWindow
    } else {
        anyhow::bail!("unknown node service version");
    };
    Ok(kind)
}

/// Source-only distributor using the existing V2 prelude. Its owner supplies a
/// bounded, audience-specific bundle; it has no signing key and grants no path
/// qualification. Consumers MUST validate/persist with their original book.
pub async fn serve_bootstrap_sources_v2(
    stream: &mut CarrierStreamV1<'_>,
    sources: Vec<BootstrapSourceV1>,
) -> Result<()> {
    ensure!((1..=4).contains(&sources.len()), "bootstrap source budget");
    let bytes = encode(&ServiceLeaseOfferV2 {
        version: 2,
        sources,
        lease: None,
    })?;
    ensure!(
        stream.read_frame().await?.as_slice() == REQUEST_V2,
        "bootstrap request version"
    );
    write_control_message(stream, RESPONSE_CHUNK_V3, &bytes, MAX_OFFER_BYTES).await
}

pub(crate) async fn accept_mailbox_multiplex_lane(
    stream: &mut CarrierStreamV1<'_>,
    prefetch: bool,
) -> Result<()> {
    if prefetch {
        accept_mailbox_multiplex_lane_v6(stream).await
    } else {
        accept_mailbox_multiplex_lane_v5(stream).await
    }
}

#[cfg(test)]
mod v8_selector_tests {
    use super::*;

    #[test]
    fn selector_v8_is_explicit_and_legacy_entrypoints_reject_it() -> Result<()> {
        assert!(self_owned_node_service(MAILBOX_REQUEST_V8, false).is_err());
        assert!(legacy_node_service(MAILBOX_REQUEST_V8).is_err());
        assert!(legacy_node_service(PAIRED_V8).is_err());
        assert!(legacy_node_service(PAIRED_COMPACT).is_err());
        assert!(self_owned_node_service(PAIRED_COMPACT, false).is_err());
        assert!(matches!(
            self_owned_node_service(PAIRED_COMPACT, true)?,
            NodeServiceV1::MailboxNativeV8
        ));
        assert!(unpack_offer(&[]).is_err());
        assert!(self_owned_node_service(PAIRED_V8, false).is_err());
        assert!(matches!(
            self_owned_node_service(PAIRED_V8, true)?,
            NodeServiceV1::MailboxNativeV8
        ));
        assert!(matches!(
            self_owned_node_service(MAILBOX_REQUEST_V8, true)?,
            NodeServiceV1::MailboxNativeV8
        ));
        for allow_v8 in [false, true] {
            assert!(matches!(
                self_owned_node_service(MAILBOX_REQUEST_V7, allow_v8)?,
                NodeServiceV1::MailboxNative
            ));
            for invalid in [
                b"NVMBOX09".as_slice(),
                b"NVMBOX08x",
                b"NVMBOX0",
                b"nvmBOX08",
            ] {
                assert!(self_owned_node_service(invalid, allow_v8).is_err());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod control_chunk_tests {
    use super::*;

    fn frame(total: usize, offset: usize, bytes: &[u8]) -> Vec<u8> {
        let mut frame = b"NVLSRS03".to_vec();
        frame.extend_from_slice(&(total as u32).to_be_bytes());
        frame.extend_from_slice(&(offset as u32).to_be_bytes());
        frame.extend_from_slice(bytes);
        frame
    }

    #[test]
    fn control_chunks_require_complete_canonical_order_and_bound_total_before_allocation(
    ) -> Result<()> {
        let payload = vec![17; OFFER_CHUNK * 2 + 7];
        let mut body = Vec::new();
        let mut total = 0;
        for (index, bytes) in payload.chunks(OFFER_CHUNK).enumerate() {
            append_control_chunk(
                &frame(payload.len(), index * OFFER_CHUNK, bytes),
                RESPONSE_CHUNK_V3,
                &mut body,
                &mut total,
                MAX_OFFER_BYTES,
            )?;
        }
        assert_eq!(body, payload);
        assert_eq!(body.len(), total);
        for bytes in [
            b"NVLSRS02{\"version\":2}".to_vec(),
            frame(MAX_OFFER_BYTES + 1, 0, &[1]),
            frame(1, 1, &[1]),
            frame(OFFER_CHUNK + 1, 0, &[1]),
            frame(1, 0, &[1, 2]),
        ] {
            let mut body = Vec::new();
            let mut total = 0;
            assert!(append_control_chunk(
                &bytes,
                RESPONSE_CHUNK_V3,
                &mut body,
                &mut total,
                MAX_OFFER_BYTES
            )
            .is_err());
            assert!(body.is_empty());
            assert_eq!(body.capacity(), 0);
        }
        let first = frame(OFFER_CHUNK + 1, 0, &vec![1; OFFER_CHUNK]);
        let mut body = Vec::new();
        let mut total = 0;
        append_control_chunk(
            &first,
            RESPONSE_CHUNK_V3,
            &mut body,
            &mut total,
            MAX_OFFER_BYTES,
        )?;
        assert!(body.len() < total); // Partial receipt is not a completed message.
        assert!(append_control_chunk(
            &first,
            RESPONSE_CHUNK_V3,
            &mut body,
            &mut total,
            MAX_OFFER_BYTES
        )
        .is_err());
        assert!(append_control_chunk(
            &frame(OFFER_CHUNK + 2, OFFER_CHUNK, &[2]),
            RESPONSE_CHUNK_V3,
            &mut body,
            &mut total,
            MAX_OFFER_BYTES
        )
        .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn control_chunks_truncated_carrier_never_produces_a_complete_offer() -> Result<()> {
        use crate::iroh_transport::{with_iroh_scope_v1, IrohConfigV1, IrohControlV1};
        use std::time::{Duration, Instant};
        let end = Instant::now() + Duration::from_secs(10);
        let config = || {
            IrohConfigV1::new(&[], "127.0.0.1".parse()?)?.with_bind_address("127.0.0.1:0".parse()?)
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let server = with_iroh_scope_v1(
            config()?,
            IrohControlV1::new(end, || Ok(()))?,
            move |scope| {
                Box::pin(async move {
                    tx.send(scope.address()?)
                        .map_err(|_| anyhow::anyhow!("fixture receiver ended"))?;
                    let mut stream: CarrierStreamV1<'_> = scope.accept_inbound().await?.into();
                    assert_eq!(stream.read_frame().await?, REQUEST_V2);
                    stream
                        .write_frame(&frame(OFFER_CHUNK + 1, 0, &vec![1; OFFER_CHUNK]))
                        .await?;
                    let _ = stream.finish().await; // Deliberately omit the final byte.
                    Ok(())
                })
            },
        );
        let receiver = async move {
            let address = rx.await?;
            with_iroh_scope_v1(
                config()?,
                IrohControlV1::new(end, || Ok(()))?,
                move |scope| {
                    Box::pin(async move {
                        let mut stream: CarrierStreamV1<'_> = scope.connect(&address).await?.into();
                        let error = request_service_offer_v2(&mut stream)
                            .await
                            .err()
                            .context("truncated offer accepted")?;
                        assert!(crate::carrier_stream::is_carrier_io_failure(&error));
                        assert!(matches!(
                            error.downcast_ref::<ServiceOfferStepV2>(),
                            Some(ServiceOfferStepV2::Read)
                        ));
                        Ok(())
                    })
                },
            )
            .await
        };
        let (s, c) = tokio::join!(server, receiver);
        s?;
        c?;
        Ok(())
    }
}
