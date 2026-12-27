//! Bounded, process-local rendezvous records. No network or file IO. Private
//! capability slots and explicitly public, publisher-owned node metadata use
//! separate index domains within the same store and shared quotas.
//!
//! The caller authenticates `owner`, authorizes access before calling, supplies
//! fresh unguessable 32-byte slot capabilities and a fresh service instance, and
//! schedules expiry checks or drops the store. A record is opaque ciphertext:
//! neither ownership nor a receipt proves the enclosed address/identity valid.
//! No record, slot capability, owner, digest or instance is exposed by Debug.
use crate::{
    product_overlay::MLDSA65_PUBLIC_KEY_BYTES,
    service_concurrency::{ServiceConcurrencyV1, ServiceRequestBodyPermitV1},
};
use novovm_protocol::uca_number::ProofPositionV2;
use rand::seq::IteratorRandom;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound::{Excluded, Included},
    sync::Arc,
    time::{Duration, Instant},
};
use thiserror::Error;

pub const RENDEZVOUS_MAX_CIPHERTEXT_BYTES_V1: usize = 4096;
pub const RENDEZVOUS_MAX_LIVE_RECORDS_V1: usize = 16;
pub const RENDEZVOUS_MAX_LIVE_BYTES_V1: usize = 64 * 1024;
pub const RENDEZVOUS_MAX_OWNER_SLOTS_V1: usize = 8;
pub const RENDEZVOUS_MAX_RETAINED_SLOTS_V1: usize = 64;
pub const RENDEZVOUS_MAX_TTL_V1: Duration = Duration::from_secs(30);
pub const RENDEZVOUS_MAX_INSTANCE_TTL_V1: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum RendezvousErrorV1 {
    #[error("invalid rendezvous instance or lifetime")]
    InvalidInstance,
    #[error("invalid rendezvous owner or slot capability")]
    InvalidCapability,
    #[error("invalid rendezvous revision, TTL or ciphertext length")]
    InvalidRecord,
    #[error("rendezvous service has expired")]
    Expired,
    #[error("rendezvous monotonic clock moved backwards")]
    ClockRegression,
    #[error("rendezvous slot belongs to another authenticated owner")]
    OwnerMismatch,
    #[error("rendezvous revision is stale")]
    StaleRevision,
    #[error("rendezvous revision has conflicting ciphertext")]
    Conflict,
    #[error("rendezvous revision was consumed or expired")]
    RetiredRevision,
    #[error("rendezvous owner slot budget exhausted")]
    OwnerQuota,
    #[error("rendezvous retained slot budget exhausted")]
    RetainedQuota,
    #[error("rendezvous live record or byte budget exhausted")]
    LiveQuota,
    #[error("rendezvous bounded allocation unavailable")]
    Allocation,
    #[error("rendezvous counter exhausted")]
    CounterExhausted,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RendezvousReceiptV1 {
    pub revision: u64,
    pub digest: [u8; 32],
    /// Truncated milliseconds until the fixed original expiry. A positive
    /// submillisecond remainder is reported as zero, never as an extension.
    pub remaining_ttl_ms: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RendezvousRecordV1 {
    pub revision: u64,
    pub digest: [u8; 32],
    pub ciphertext: Vec<u8>,
    pub remaining_ttl_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RendezvousStatsV1 {
    pub live_records: usize,
    pub live_bytes: usize,
    /// Includes consumed/expired slots, whose owner and revision remain bound.
    pub retained_slots: usize,
}

struct Entry {
    // Hash the capability with an instance/domain binding instead of retaining
    // the bearer secret. Guessable slots are not made safe by this hash.
    slot_hash: [u8; 32],
    owner: [u8; 32],
    revision: u64,
    digest: [u8; 32],
    expires_at: Instant,
    ciphertext: Option<Box<[u8]>>,
    publisher_key: Option<Box<[u8]>>,
    observation_uca: Option<ProofPositionV2>,
}

impl Entry {
    fn live_bytes(&self) -> usize {
        self.ciphertext.as_ref().map_or(0, |body| body.len())
            + self.publisher_key.as_ref().map_or(0, |key| key.len())
    }

    fn retire(&mut self) {
        self.ciphertext = None;
        self.publisher_key = None;
        self.observation_uca = None;
    }
}

type UcaLocatorKey = (ProofPositionV2, [u8; 32]);

struct UcaLocatorEntry {
    share_udp: bool,
    revision: u64,
    digest: [u8; 32],
    expires_at: Instant,
    live: Option<(Box<[u8]>, Box<[u8]>)>,
    // Retained revisions stay charged until the directory instance rotates.
    _memory: ServiceRequestBodyPermitV1,
}

#[derive(Default)]
struct UcaLocatorDirectory {
    resources: Option<Arc<ServiceConcurrencyV1>>,
    entries: BTreeMap<UcaLocatorKey, UcaLocatorEntry>,
    expiry: BTreeSet<(Instant, UcaLocatorKey)>,
    live_bytes: usize,
}

impl UcaLocatorDirectory {
    fn expire(&mut self, now: Instant) {
        while let Some(&(deadline, key)) = self.expiry.first() {
            if deadline > now {
                break;
            }
            self.expiry.pop_first();
            if let Some((publisher, payload)) = self
                .entries
                .get_mut(&key)
                .and_then(|entry| entry.live.take())
            {
                self.live_bytes -= publisher.len() + payload.len();
            }
        }
    }
}

pub(crate) fn publisher_id(key: &[u8]) -> Result<[u8; 32], RendezvousErrorV1> {
    if key.len() != MLDSA65_PUBLIC_KEY_BYTES || key.iter().all(|&byte| byte == 0) {
        return Err(RendezvousErrorV1::InvalidCapability);
    }
    let mut hash = Sha256::new();
    hash.update(b"NOVONET/discovery-owner/ML-DSA-65/v2\0");
    hash.update(key);
    Ok(hash.finalize().into())
}

/// At most 64 metadata entries and 64 KiB of live payloads are retained. Input
/// Vec capacity is not trusted; accepted bytes are copied into bounded storage.
/// Returned record copies belong to the caller, which must bound its own IO.
pub struct RendezvousStoreV1 {
    instance: [u8; 32],
    expires_at: Instant,
    last_now: Instant,
    terminal: Option<RendezvousErrorV1>,
    entries: Vec<Entry>,
    uca: UcaLocatorDirectory,
}

impl RendezvousStoreV1 {
    pub fn new(instance: [u8; 32], expires_at: Instant) -> Result<Self, RendezvousErrorV1> {
        Self::with_resources(instance, expires_at, None)
    }

    /// The native directory shares adaptive retained-memory admission with the
    /// carrier. Existing private rendezvous retains its original contract.
    pub fn with_service_resources(
        instance: [u8; 32],
        expires_at: Instant,
        resources: Arc<ServiceConcurrencyV1>,
    ) -> Result<Self, RendezvousErrorV1> {
        Self::with_resources(instance, expires_at, Some(resources))
    }

    fn with_resources(
        instance: [u8; 32],
        expires_at: Instant,
        resources: Option<Arc<ServiceConcurrencyV1>>,
    ) -> Result<Self, RendezvousErrorV1> {
        let now = Instant::now();
        if instance == [0; 32]
            || expires_at <= now
            || expires_at.duration_since(now) > RENDEZVOUS_MAX_INSTANCE_TTL_V1
        {
            return Err(RendezvousErrorV1::InvalidInstance);
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(RENDEZVOUS_MAX_RETAINED_SLOTS_V1)
            .map_err(|_| RendezvousErrorV1::Allocation)?;
        Ok(Self {
            instance,
            expires_at,
            last_now: now,
            terminal: None,
            entries,
            uca: UcaLocatorDirectory {
                resources,
                ..UcaLocatorDirectory::default()
            },
        })
    }

    pub fn instance(&self) -> [u8; 32] {
        self.instance
    }

    /// Rotate a public bootstrap directory under its owner lock. Move the
    /// still-live signed routes and their memory permits, never a private
    /// capability, retired revision or freshly extended deadline.
    pub fn rotate_public_directory(
        &mut self,
        instance: [u8; 32],
        expires_at: Instant,
    ) -> Result<Self, RendezvousErrorV1> {
        if instance == self.instance || expires_at < self.expires_at {
            return Err(RendezvousErrorV1::InvalidInstance);
        }
        let mut next = Self::with_resources(instance, expires_at, self.uca.resources.clone())?;
        let now = Instant::now();
        if now < self.expires_at {
            self.observe(now)?;
            for mut entry in std::mem::take(&mut self.entries)
                .into_iter()
                .filter(|e| e.ciphertext.is_some())
            {
                let owner = entry.owner;
                entry.slot_hash = if entry.slot_hash == self.node_slot_hash(owner)? {
                    next.node_slot_hash(owner)?
                } else if entry.slot_hash == self.public_read_slot_hash(owner)? {
                    next.public_read_slot_hash(owner)?
                } else {
                    continue;
                };
                next.entries.push(entry);
            }
            self.uca.entries.retain(|_, entry| entry.live.is_some());
            std::mem::swap(&mut self.uca, &mut next.uca);
        }
        // A session holding the old Arc cannot acknowledge a lost update.
        self.terminal = Some(RendezvousErrorV1::Expired);
        Ok(next)
    }

    /// First write binds an authenticated owner for the entire instance.
    /// Higher revisions may replace a live/retired record in the same slot.
    /// Repeating a live revision with identical bytes returns its ORIGINAL
    /// expiry; a consumed/expired revision can never be resurrected.
    pub fn put(
        &mut self,
        owner: [u8; 32],
        slot: [u8; 32],
        revision: u64,
        ttl: Duration,
        ciphertext: Vec<u8>,
        now: Instant,
    ) -> Result<RendezvousReceiptV1, RendezvousErrorV1> {
        self.observe(now)?;
        let slot_hash = self.slot_hash(slot)?;
        self.put_hashed((owner, slot_hash), revision, ttl, ciphertext, None, now)
    }

    /// Explicit public routing metadata, owned by the authenticated publisher.
    /// This is not a contact capability. It shares the SAME storage/quotas but
    /// has a domain-separated index: opaque PUT/GET/ACK cannot claim or consume
    /// a public publisher's record, and no caller supplies a different owner.
    pub fn put_node_locator_v1(
        &mut self,
        owner: [u8; 32],
        revision: u64,
        ttl: Duration,
        bytes: Vec<u8>,
        now: Instant,
    ) -> Result<RendezvousReceiptV1, RendezvousErrorV1> {
        self.observe(now)?;
        let slot_hash = self.node_slot_hash(owner)?;
        self.put_hashed((owner, slot_hash), revision, ttl, bytes, None, now)
    }

    /// Only a purpose-signed public read service is admitted here by the
    /// authenticated RPC. Its key and locator expire together in the same slot.
    pub fn put_public_read_locator_v1(
        &mut self,
        publisher: &[u8],
        signed_sequence: u64,
        ttl: Duration,
        bytes: Vec<u8>,
        now: Instant,
    ) -> Result<RendezvousReceiptV1, RendezvousErrorV1> {
        self.observe(now)?;
        let owner = publisher_id(publisher)?;
        let slot = self.public_read_slot_hash(owner)?;
        self.put_hashed(
            (owner, slot),
            signed_sequence,
            ttl,
            bytes,
            Some(publisher),
            now,
        )
    }

    /// Opt in only this public read lease and this UCA. A later signed read
    /// revision must opt in again. The UCA lease may arrive in either order.
    pub fn put_observation_provider_v1(
        &mut self,
        publisher: &[u8],
        address: ProofPositionV2,
        signed_sequence: u64,
        ttl: Duration,
        bytes: Vec<u8>,
        now: Instant,
    ) -> Result<RendezvousReceiptV1, RendezvousErrorV1> {
        if address.proof_index != ProofPositionV2::IDENTITY || address.block_height == 0 {
            return Err(RendezvousErrorV1::InvalidCapability);
        }
        let receipt =
            self.put_public_read_locator_v1(publisher, signed_sequence, ttl, bytes, now)?;
        self.opt_in_observation_v1(publisher, address, signed_sequence, now)?;
        Ok(receipt)
    }

    pub(crate) fn opt_in_observation_v1(
        &mut self,
        publisher: &[u8],
        address: ProofPositionV2,
        signed_sequence: u64,
        now: Instant,
    ) -> Result<(), RendezvousErrorV1> {
        self.observe(now)?;
        let owner = publisher_id(publisher)?;
        let slot = self.public_read_slot_hash(owner)?;
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.slot_hash == slot && e.owner == owner)
            .ok_or(RendezvousErrorV1::InvalidRecord)?;
        if entry.revision != signed_sequence
            || entry.publisher_key.as_deref() != Some(publisher)
            || remaining_ms(entry.expires_at, now) == 0
            || entry.observation_uca.is_some_and(|prior| prior != address)
        {
            return Err(RendezvousErrorV1::Conflict);
        }
        entry.observation_uca = Some(address);
        Ok(())
    }

    // Only the authenticated publisher may share its current signed locator.
    // Never enumerate ordinary UCA records or carry consent across revisions.
    pub(crate) fn share_udp_lease(
        &mut self,
        publisher: &[u8],
        address: ProofPositionV2,
        revision: u64,
        now: Instant,
    ) -> Result<(), RendezvousErrorV1> {
        self.observe(now)?;
        let owner = publisher_id(publisher)?;
        let lease = self
            .uca
            .entries
            .get_mut(&(address, owner))
            .ok_or(RendezvousErrorV1::InvalidRecord)?;
        if lease.revision != revision
            || remaining_ms(lease.expires_at, now) == 0
            || !lease
                .live
                .as_ref()
                .is_some_and(|(key, _)| key.as_ref() == publisher)
        {
            return Err(RendezvousErrorV1::Conflict);
        }
        lease.share_udp = true;
        Ok(())
    }

    /// One random hint, never an authorization proof. Consumers must reverify
    /// the current UCA grant and signed UDP locator before probing.
    pub fn sample_observation_provider_v1(
        &mut self,
        now: Instant,
    ) -> Result<Option<(ProofPositionV2, Vec<u8>)>, RendezvousErrorV1> {
        self.observe(now)?;
        self.entries
            .iter()
            .filter_map(|entry| {
                let address = entry.observation_uca?;
                let key = entry.publisher_key.as_deref()?;
                let lease = self.uca.entries.get(&(address, entry.owner))?;
                let (device, _) = lease.live.as_ref()?;
                (device.as_ref() == key
                    && remaining_ms(entry.expires_at, now) > 0
                    && remaining_ms(lease.expires_at, now) > 0)
                    .then_some((address, key))
            })
            .chain(
                self.uca
                    .entries
                    .iter()
                    .filter_map(|(&(address, _), lease)| {
                        let (key, _) = lease.live.as_ref()?;
                        (lease.share_udp && remaining_ms(lease.expires_at, now) > 0)
                            .then_some((address, key.as_ref()))
                    }),
            )
            .choose(&mut rand::thread_rng())
            .map(|(address, key)| copy_bounded(key).map(|key| (address, key)))
            .transpose()
    }

    /// A directory must check the owner's current NOVONET device grant before
    /// adding this signed locator. Each authorized device has its own lease.
    pub(crate) fn put_uca_locator_v2(
        &mut self,
        publisher: &[u8],
        address: ProofPositionV2,
        revision: u64,
        ttl: Duration,
        bytes: Vec<u8>,
        now: Instant,
    ) -> Result<RendezvousReceiptV1, RendezvousErrorV1> {
        self.observe(now)?;
        if address.proof_index != ProofPositionV2::IDENTITY || address.block_height == 0 {
            return Err(RendezvousErrorV1::InvalidCapability);
        }
        if revision == 0
            || ttl.is_zero()
            || ttl > RENDEZVOUS_MAX_TTL_V1
            || bytes.is_empty()
            || bytes.len() > RENDEZVOUS_MAX_CIPHERTEXT_BYTES_V1
        {
            return Err(RendezvousErrorV1::InvalidRecord);
        }
        let key = (address, publisher_id(publisher)?);
        let digest = Sha256::digest(&bytes).into();
        if let Some(prior) = self.uca.entries.get(&key) {
            if prior.revision > revision {
                return Err(RendezvousErrorV1::StaleRevision);
            }
            if prior.revision == revision {
                let (key, ciphertext) = prior
                    .live
                    .as_ref()
                    .ok_or(RendezvousErrorV1::RetiredRevision)?;
                if prior.digest != digest
                    || key.as_ref() != publisher
                    || ciphertext.as_ref() != bytes.as_slice()
                {
                    return Err(RendezvousErrorV1::Conflict);
                }
                return Ok(RendezvousReceiptV1 {
                    revision,
                    digest,
                    remaining_ttl_ms: remaining_ms(prior.expires_at, now),
                });
            }
        }
        let expires_at = now
            .checked_add(ttl)
            .ok_or(RendezvousErrorV1::InvalidRecord)?
            .min(self.expires_at);
        let memory = self
            .uca
            .resources
            .as_ref()
            .ok_or(RendezvousErrorV1::InvalidInstance)?
            .try_reserve_request_body(
                publisher.len()
                    + bytes.len()
                    + std::mem::size_of::<(UcaLocatorKey, UcaLocatorEntry)>()
                    + std::mem::size_of::<(Instant, UcaLocatorKey)>(),
            )
            .ok_or(RendezvousErrorV1::LiveQuota)?;
        let payload = Some((
            copy_bounded(publisher)?.into_boxed_slice(),
            copy_bounded(&bytes)?.into_boxed_slice(),
        ));
        let entry = UcaLocatorEntry {
            share_udp: false,
            revision,
            digest,
            expires_at,
            live: payload,
            _memory: memory,
        };
        if let Some(prior) = self.uca.entries.insert(key, entry) {
            self.uca.expiry.remove(&(prior.expires_at, key));
            if let Some((publisher, payload)) = prior.live {
                self.uca.live_bytes -= publisher.len() + payload.len();
            }
        }
        self.uca.live_bytes += publisher.len() + bytes.len();
        self.uca.expiry.insert((expires_at, key));
        Ok(RendezvousReceiptV1 {
            revision,
            digest,
            remaining_ttl_ms: remaining_ms(expires_at, now),
        })
    }

    pub(crate) fn uca_locator_v2(
        &mut self,
        publisher: &[u8],
        address: ProofPositionV2,
        now: Instant,
    ) -> Result<Option<RendezvousRecordV1>, RendezvousErrorV1> {
        self.observe(now)?;
        let key = (address, publisher_id(publisher)?);
        let Some(entry) = self.uca.entries.get(&key) else {
            return Ok(None);
        };
        let Some((_, bytes)) = &entry.live else {
            return Ok(None);
        };
        let remaining_ttl_ms = remaining_ms(entry.expires_at, now);
        if remaining_ttl_ms == 0 {
            return Ok(None);
        }
        Ok(Some(RendezvousRecordV1 {
            revision: entry.revision,
            digest: entry.digest,
            ciphertext: copy_bounded(bytes)?,
            remaining_ttl_ms,
        }))
    }

    /// Enumerate devices of a single UCA using an ordered opaque key cursor.
    pub(crate) fn next_uca_locator_key_v2(
        &mut self,
        address: ProofPositionV2,
        after: [u8; 32],
        now: Instant,
    ) -> Result<Option<Vec<u8>>, RendezvousErrorV1> {
        self.observe(now)?;
        self.uca
            .entries
            .range((Excluded((address, after)), Included((address, [255; 32]))))
            .find_map(|(_, entry)| {
                entry
                    .live
                    .as_ref()
                    .filter(|_| remaining_ms(entry.expires_at, now) > 0)
                    .map(|(publisher, _)| copy_bounded(publisher))
            })
            .transpose()
    }

    fn put_hashed(
        &mut self,
        (owner, slot_hash): ([u8; 32], [u8; 32]),
        revision: u64,
        ttl: Duration,
        ciphertext: Vec<u8>,
        publisher_key: Option<&[u8]>,
        now: Instant,
    ) -> Result<RendezvousReceiptV1, RendezvousErrorV1> {
        if owner == [0; 32] {
            return Err(RendezvousErrorV1::InvalidCapability);
        }
        if revision == 0
            || ttl.is_zero()
            || ttl > RENDEZVOUS_MAX_TTL_V1
            || ciphertext.is_empty()
            || ciphertext.len() > RENDEZVOUS_MAX_CIPHERTEXT_BYTES_V1
        {
            return Err(RendezvousErrorV1::InvalidRecord);
        }
        let digest: [u8; 32] = Sha256::digest(&ciphertext).into();
        let existing = self
            .entries
            .iter()
            .position(|entry| entry.slot_hash == slot_hash);
        if let Some(index) = existing {
            let entry = &self.entries[index];
            if entry.owner != owner {
                return Err(RendezvousErrorV1::OwnerMismatch);
            }
            if revision < entry.revision {
                return Err(RendezvousErrorV1::StaleRevision);
            }
            if revision == entry.revision {
                if digest != entry.digest {
                    return Err(RendezvousErrorV1::Conflict);
                }
                let bytes = entry
                    .ciphertext
                    .as_ref()
                    .ok_or(RendezvousErrorV1::RetiredRevision)?;
                if bytes.as_ref() != ciphertext.as_slice() {
                    return Err(RendezvousErrorV1::Conflict);
                }
                return Ok(receipt(entry, now));
            }
            let minimum = entry
                .revision
                .checked_add(1)
                .ok_or(RendezvousErrorV1::CounterExhausted)?;
            if revision < minimum {
                return Err(RendezvousErrorV1::StaleRevision);
            }
        } else {
            if self.entries.len() >= RENDEZVOUS_MAX_RETAINED_SLOTS_V1 {
                return Err(RendezvousErrorV1::RetainedQuota);
            }
            if self
                .entries
                .iter()
                .filter(|entry| entry.owner == owner)
                .count()
                >= RENDEZVOUS_MAX_OWNER_SLOTS_V1
            {
                return Err(RendezvousErrorV1::OwnerQuota);
            }
        }
        let usage = self.usage()?;
        let old_size = existing.map_or(0, |index| self.entries[index].live_bytes());
        let live_records = usage
            .live_records
            .checked_sub(usize::from(old_size > 0))
            .and_then(|value| value.checked_add(1))
            .ok_or(RendezvousErrorV1::CounterExhausted)?;
        let live_bytes = usage
            .live_bytes
            .checked_sub(old_size)
            .and_then(|value| {
                value.checked_add(ciphertext.len() + publisher_key.map_or(0, <[u8]>::len))
            })
            .ok_or(RendezvousErrorV1::CounterExhausted)?;
        if live_records > RENDEZVOUS_MAX_LIVE_RECORDS_V1
            || live_bytes > RENDEZVOUS_MAX_LIVE_BYTES_V1
        {
            return Err(RendezvousErrorV1::LiveQuota);
        }
        let expires_at = now
            .checked_add(ttl)
            .ok_or(RendezvousErrorV1::InvalidRecord)?
            .min(self.expires_at);
        // All ownership, revision, quota, time and allocation checks precede
        // a new binding/replacement. Failed writes cannot consume a slot.
        let payload = copy_bounded(&ciphertext)?.into_boxed_slice();
        let entry = Entry {
            slot_hash,
            owner,
            revision,
            digest,
            expires_at,
            ciphertext: Some(payload),
            observation_uca: None,
            publisher_key: publisher_key
                .map(copy_bounded)
                .transpose()?
                .map(Vec::into_boxed_slice),
        };
        let result = receipt(&entry, now);
        match existing {
            Some(index) => self.entries[index] = entry,
            None => self.entries.push(entry),
        }
        Ok(result)
    }

    /// The unguessable slot capability authorizes this bounded copy. Retrieval
    /// does not consume the record; use an exact conditional acknowledgement.
    pub fn get(
        &mut self,
        slot: [u8; 32],
        now: Instant,
    ) -> Result<Option<RendezvousRecordV1>, RendezvousErrorV1> {
        self.observe(now)?;
        let slot_hash = self.slot_hash(slot)?;
        self.get_hashed(slot_hash, now)
    }

    /// Public metadata is fetched by publisher identity, never by enumerating
    /// the store. The consumer must independently verify its signature/domain
    /// and expiry before admitting a route; storage possession proves neither.
    pub fn node_locator_v1(
        &mut self,
        owner: [u8; 32],
        now: Instant,
    ) -> Result<Option<RendezvousRecordV1>, RendezvousErrorV1> {
        self.observe(now)?;
        let slot_hash = self.node_slot_hash(owner)?;
        self.get_hashed(slot_hash, now)
    }

    pub fn public_read_locator_v1(
        &mut self,
        owner: [u8; 32],
        now: Instant,
    ) -> Result<Option<RendezvousRecordV1>, RendezvousErrorV1> {
        self.observe(now)?;
        Ok(self
            .get_hashed(self.public_read_slot_hash(owner)?, now)?
            .filter(|record| record.remaining_ttl_ms > 0))
    }

    /// Sample one live opt-in key, with no stable index, cursor or caller hint.
    pub fn sample_public_read_key_v1(
        &mut self,
        now: Instant,
    ) -> Result<Option<Vec<u8>>, RendezvousErrorV1> {
        self.observe(now)?;
        self.entries
            .iter()
            .filter(|entry| remaining_ms(entry.expires_at, now) > 0)
            .filter_map(|entry| entry.publisher_key.as_deref())
            .choose(&mut rand::thread_rng())
            .map(copy_bounded)
            .transpose()
    }

    fn get_hashed(
        &self,
        slot_hash: [u8; 32],
        now: Instant,
    ) -> Result<Option<RendezvousRecordV1>, RendezvousErrorV1> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.slot_hash == slot_hash)
        else {
            return Ok(None);
        };
        let Some(ciphertext) = &entry.ciphertext else {
            return Ok(None);
        };
        Ok(Some(RendezvousRecordV1 {
            revision: entry.revision,
            digest: entry.digest,
            ciphertext: copy_bounded(ciphertext)?,
            remaining_ttl_ms: remaining_ms(entry.expires_at, now),
        }))
    }

    /// A stale acknowledgement cannot delete a replacement revision. The first
    /// exact acknowledgement consumes it; repeats/misses return false.
    pub fn ack(
        &mut self,
        slot: [u8; 32],
        revision: u64,
        digest: [u8; 32],
        now: Instant,
    ) -> Result<bool, RendezvousErrorV1> {
        self.observe(now)?;
        let slot_hash = self.slot_hash(slot)?;
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.slot_hash == slot_hash)
        else {
            return Ok(false);
        };
        if entry.revision != revision || entry.digest != digest || entry.ciphertext.is_none() {
            return Ok(false);
        }
        entry.retire();
        Ok(true)
    }

    pub fn stats(&mut self, now: Instant) -> Result<RendezvousStatsV1, RendezvousErrorV1> {
        self.observe(now)?;
        let mut usage = self.usage()?;
        usage.live_bytes += self.uca.live_bytes;
        usage.live_records += self.uca.expiry.len();
        usage.retained_slots += self.uca.entries.len();
        Ok(usage)
    }

    fn slot_hash(&self, slot: [u8; 32]) -> Result<[u8; 32], RendezvousErrorV1> {
        if slot == [0; 32] {
            return Err(RendezvousErrorV1::InvalidCapability);
        }
        let mut hasher = Sha256::new();
        hasher.update(b"novovm.opaque-rendezvous.slot.v1\0");
        hasher.update(self.instance);
        hasher.update(slot);
        Ok(hasher.finalize().into())
    }

    fn node_slot_hash(&self, owner: [u8; 32]) -> Result<[u8; 32], RendezvousErrorV1> {
        self.publisher_slot_hash(b"NOVONET/public-node-locator/v1\0", owner)
    }

    fn public_read_slot_hash(&self, owner: [u8; 32]) -> Result<[u8; 32], RendezvousErrorV1> {
        self.publisher_slot_hash(b"NOVONET/public-read-locator/v1\0", owner)
    }

    fn publisher_slot_hash(
        &self,
        domain: &[u8],
        owner: [u8; 32],
    ) -> Result<[u8; 32], RendezvousErrorV1> {
        if owner == [0; 32] {
            return Err(RendezvousErrorV1::InvalidCapability);
        }
        let mut hash = Sha256::new();
        hash.update(domain);
        hash.update(self.instance);
        hash.update(owner);
        Ok(hash.finalize().into())
    }

    fn observe(&mut self, now: Instant) -> Result<(), RendezvousErrorV1> {
        if let Some(error) = self.terminal {
            return Err(error);
        }
        let failure = if now < self.last_now {
            Some(RendezvousErrorV1::ClockRegression)
        } else if now >= self.expires_at {
            Some(RendezvousErrorV1::Expired)
        } else {
            None
        };
        if let Some(error) = failure {
            self.terminal = Some(error);
            self.uca.entries.clear();
            self.uca.expiry.clear();
            self.uca.live_bytes = 0;
            for entry in &mut self.entries {
                entry.retire();
            }
            return Err(error);
        }
        self.last_now = now;
        self.uca.expire(now);
        for entry in &mut self.entries {
            if now >= entry.expires_at {
                entry.retire();
            }
        }
        Ok(())
    }

    fn usage(&self) -> Result<RendezvousStatsV1, RendezvousErrorV1> {
        let mut stats = RendezvousStatsV1 {
            retained_slots: self.entries.len(),
            ..RendezvousStatsV1::default()
        };
        for entry in &self.entries {
            if entry.ciphertext.is_some() {
                stats.live_records = stats
                    .live_records
                    .checked_add(1)
                    .ok_or(RendezvousErrorV1::CounterExhausted)?;
                stats.live_bytes = stats
                    .live_bytes
                    .checked_add(entry.live_bytes())
                    .ok_or(RendezvousErrorV1::CounterExhausted)?;
            }
        }
        Ok(stats)
    }
}

fn copy_bounded(bytes: &[u8]) -> Result<Vec<u8>, RendezvousErrorV1> {
    if bytes.len() > RENDEZVOUS_MAX_CIPHERTEXT_BYTES_V1 {
        return Err(RendezvousErrorV1::InvalidRecord);
    }
    let mut result = Vec::new();
    result
        .try_reserve_exact(bytes.len())
        .map_err(|_| RendezvousErrorV1::Allocation)?;
    result.extend_from_slice(bytes);
    Ok(result)
}

fn remaining_ms(expires_at: Instant, now: Instant) -> u64 {
    // Stored deadlines are at most 30 seconds ahead; this conversion is bounded.
    expires_at.saturating_duration_since(now).as_millis() as u64
}

fn receipt(entry: &Entry, now: Instant) -> RendezvousReceiptV1 {
    RendezvousReceiptV1 {
        revision: entry.revision,
        digest: entry.digest,
        remaining_ttl_ms: remaining_ms(entry.expires_at, now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_preserves_live_public_routes_without_renewing_or_copying_private_slots() {
        let mut old = RendezvousStoreV1::with_service_resources(
            [1; 32],
            Instant::now() + Duration::from_secs(60),
            ServiceConcurrencyV1::from_host(),
        )
        .unwrap();
        let now = Instant::now();
        let ttl = Duration::from_secs(12);
        let address = ProofPositionV2 {
            block_height: 2,
            transaction_index: 0,
            proof_index: ProofPositionV2::IDENTITY,
        };
        let key = vec![5; MLDSA65_PUBLIC_KEY_BYTES];
        let owner = publisher_id(&key).unwrap();
        old.put_uca_locator_v2(&key, address, 3, ttl, vec![11], now)
            .unwrap();
        old.put_node_locator_v1(owner, 3, ttl, vec![12], now)
            .unwrap();
        old.put(owner, [8; 32], 1, ttl, vec![13], now).unwrap();
        let mut new = old
            .rotate_public_directory([2; 32], now + Duration::from_secs(90))
            .unwrap();
        let read = Instant::now();
        assert!(old
            .put_node_locator_v1(owner, 4, ttl, vec![14], read)
            .is_err());
        assert!(new.get([8; 32], read).unwrap().is_none());
        assert_eq!(
            new.next_uca_locator_key_v2(address, [0; 32], read)
                .unwrap()
                .unwrap(),
            key
        );
        assert_eq!(
            new.node_locator_v1(owner, read)
                .unwrap()
                .unwrap()
                .ciphertext,
            vec![12]
        );
        assert!(new
            .put_uca_locator_v2(&key, address, 2, ttl, vec![15], read)
            .is_err());
        assert!(new.node_locator_v1(owner, now + ttl).unwrap().is_none());
        assert!(new
            .uca_locator_v2(&key, address, now + ttl)
            .unwrap()
            .is_none());
    }

    #[test]
    fn uca_directory_uses_shared_memory_and_retains_each_device_revision() {
        let resources = ServiceConcurrencyV1::from_host();
        let mut directory = RendezvousStoreV1::with_service_resources(
            [1; 32],
            Instant::now() + Duration::from_secs(60),
            resources.clone(),
        )
        .unwrap();
        let now = Instant::now();
        let address = ProofPositionV2 {
            block_height: 14,
            transaction_index: 2,
            proof_index: 0,
        };
        let other = ProofPositionV2 {
            transaction_index: 3,
            ..address
        };
        let key = |byte| vec![byte; MLDSA65_PUBLIC_KEY_BYTES];
        let devices = RENDEZVOUS_MAX_LIVE_RECORDS_V1 + 1;
        for byte in 1..=u8::try_from(devices).unwrap() {
            directory
                .put_uca_locator_v2(
                    &key(byte),
                    address,
                    1,
                    Duration::from_secs(5),
                    vec![byte],
                    now,
                )
                .unwrap();
        }
        assert_eq!(directory.stats(now).unwrap().live_records, devices);
        assert!(directory.sample_public_read_key_v1(now).unwrap().is_none());
        assert!(directory
            .next_uca_locator_key_v2(other, [0; 32], now)
            .unwrap()
            .is_none());
        directory
            .put_uca_locator_v2(&key(1), address, 2, Duration::from_secs(5), vec![99], now)
            .unwrap();
        let mut count = 0;
        let mut after = [0; 32];
        while let Some(publisher) = directory
            .next_uca_locator_key_v2(address, after, now)
            .unwrap()
        {
            after = publisher_id(&publisher).unwrap();
            count += 1;
        }
        assert_eq!(count, devices);
        assert_eq!(
            directory
                .put_uca_locator_v2(&key(1), address, 1, Duration::from_secs(5), vec![1], now)
                .err(),
            Some(RendezvousErrorV1::StaleRevision),
        );
        assert_eq!(
            directory
                .uca_locator_v2(&key(1), address, now)
                .unwrap()
                .unwrap()
                .ciphertext,
            vec![99]
        );
        let expired = now + Duration::from_secs(6);
        assert!(directory
            .next_uca_locator_key_v2(address, [0; 32], expired)
            .unwrap()
            .is_none());
        assert_eq!(
            directory
                .put_uca_locator_v2(
                    &key(1),
                    address,
                    2,
                    Duration::from_secs(5),
                    vec![99],
                    expired
                )
                .err(),
            Some(RendezvousErrorV1::RetiredRevision),
        );
        assert!(resources.snapshot().reserved_bytes > 0);
        drop(directory);
        assert_eq!(resources.snapshot().reserved_bytes, 0);
    }

    #[test]
    fn observer_hint_requires_explicit_same_device_and_two_live_leases() {
        let now = Instant::now();
        let mut store = RendezvousStoreV1::with_service_resources(
            [1; 32],
            now + Duration::from_secs(60),
            ServiceConcurrencyV1::from_host(),
        )
        .unwrap();
        let now = Instant::now();
        let key = vec![7; MLDSA65_PUBLIC_KEY_BYTES];
        let other = vec![8; MLDSA65_PUBLIC_KEY_BYTES];
        let address = ProofPositionV2 {
            block_height: 14,
            transaction_index: 2,
            proof_index: ProofPositionV2::IDENTITY,
        };
        let second = ProofPositionV2 {
            transaction_index: 3,
            ..address
        };
        let ttl = Duration::from_secs(10);
        // A signed UCA lease alone is private. Its owner can make it eligible
        // without advertising a read service. Consent never follows a renewal.
        store
            .put_uca_locator_v2(&other, second, 1, ttl, vec![9], now)
            .unwrap();
        assert!(store.sample_observation_provider_v1(now).unwrap().is_none());
        assert!(store.share_udp_lease(&key, second, 1, now).is_err());
        assert!(store.share_udp_lease(&other, second, 2, now).is_err());
        store.share_udp_lease(&other, second, 1, now).unwrap();
        assert_eq!(
            store.sample_observation_provider_v1(now).unwrap(),
            Some((second, other.clone()))
        );
        store
            .put_uca_locator_v2(&other, second, 2, ttl, vec![8], now)
            .unwrap();
        assert!(store.sample_observation_provider_v1(now).unwrap().is_none());
        store
            .put_public_read_locator_v1(&key, 1, ttl, vec![1], now)
            .unwrap();
        store
            .put_uca_locator_v2(&key, second, 1, ttl, vec![2], now)
            .unwrap();
        store
            .put_uca_locator_v2(&other, address, 1, ttl, vec![3], now)
            .unwrap();
        assert!(store.sample_observation_provider_v1(now).unwrap().is_none());
        store
            .put_observation_provider_v1(&key, address, 2, ttl, vec![4], now)
            .unwrap();
        assert!(store.sample_observation_provider_v1(now).unwrap().is_none());
        store
            .put_uca_locator_v2(&key, address, 3, Duration::from_secs(2), vec![5], now)
            .unwrap();
        assert_eq!(
            store.sample_observation_provider_v1(now).unwrap(),
            Some((address, key.clone()))
        );
        let later = now + Duration::from_secs(3);
        assert!(store
            .sample_observation_provider_v1(later)
            .unwrap()
            .is_none());
        store
            .put_uca_locator_v2(&key, address, 4, ttl, vec![6], later)
            .unwrap();
        assert!(store
            .sample_observation_provider_v1(later)
            .unwrap()
            .is_some());
        store
            .put_public_read_locator_v1(&key, 3, ttl, vec![7], later)
            .unwrap();
        assert!(store
            .opt_in_observation_v1(&key, address, 2, later)
            .is_err());
        assert!(store
            .sample_observation_provider_v1(later)
            .unwrap()
            .is_none());
        store
            .opt_in_observation_v1(&key, address, 3, later)
            .unwrap();
        assert!(store.opt_in_observation_v1(&key, second, 3, later).is_err());
        store
            .put_uca_locator_v2(
                &key,
                address,
                5,
                ttl,
                vec![8],
                later + Duration::from_secs(5),
            )
            .unwrap();
        assert!(store
            .sample_observation_provider_v1(later + ttl)
            .unwrap()
            .is_none());
    }

    #[test]
    fn public_read_sample_requires_a_live_opt_in_and_shares_the_byte_budget() {
        let (mut store, now) = fixture();
        let key = vec![13; MLDSA65_PUBLIC_KEY_BYTES];
        let owner = publisher_id(&key).unwrap();
        let ttl = Duration::from_secs(2);
        store.put(owner, owner, 1, ttl, vec![1; 10], now).unwrap();
        store
            .put_node_locator_v1(owner, 1, ttl, vec![2; 20], now)
            .unwrap();
        assert!(store.sample_public_read_key_v1(now).unwrap().is_none());
        assert!(store.public_read_locator_v1(owner, now).unwrap().is_none());

        let receipt = store
            .put_public_read_locator_v1(&key, 3, ttl, vec![3; 30], now)
            .unwrap();
        assert_eq!(store.stats(now).unwrap().live_bytes, 60 + key.len());
        assert!(!store.ack(owner, 3, receipt.digest, now).unwrap());
        assert_eq!(store.sample_public_read_key_v1(now).unwrap().unwrap(), key);
        assert_eq!(
            store
                .public_read_locator_v1(owner, now)
                .unwrap()
                .unwrap()
                .ciphertext,
            vec![3; 30]
        );
        assert_eq!(
            store
                .node_locator_v1(owner, now)
                .unwrap()
                .unwrap()
                .ciphertext,
            vec![2; 20]
        );
        assert_eq!(
            store.get(owner, now).unwrap().unwrap().ciphertext,
            vec![1; 10]
        );

        let after = now + ttl;
        assert!(store.sample_public_read_key_v1(after).unwrap().is_none());
        assert_eq!(store.stats(after).unwrap().live_bytes, 0);
        assert_eq!(
            store
                .put_public_read_locator_v1(&key, 3, ttl, vec![3; 30], after)
                .err(),
            Some(RendezvousErrorV1::RetiredRevision)
        );
        assert_eq!(
            store
                .put_public_read_locator_v1(&key, 2, ttl, vec![3; 30], after)
                .err(),
            Some(RendezvousErrorV1::StaleRevision)
        );
    }

    #[test]
    fn public_locator_and_private_slots_share_quota_but_not_ownership_or_ack_namespace() {
        let (mut store, now) = fixture();
        let owner = [2; 32];
        let public = store
            .put_node_locator_v1(owner, 1, Duration::from_secs(2), vec![8; 100], now)
            .unwrap();
        assert!(store.get(owner, now).unwrap().is_none());
        assert!(!store.ack(owner, 1, public.digest, now).unwrap());
        store
            .put([3; 32], owner, 1, Duration::from_secs(2), vec![9; 100], now)
            .unwrap();
        assert_eq!(
            store
                .node_locator_v1(owner, now)
                .unwrap()
                .unwrap()
                .ciphertext,
            vec![8; 100]
        );
        assert_eq!(
            store.get(owner, now).unwrap().unwrap().ciphertext,
            vec![9; 100]
        );
        assert_eq!(store.stats(now).unwrap().live_records, 2);
        let repeated = store
            .put_node_locator_v1(
                owner,
                1,
                Duration::from_secs(30),
                vec![8; 100],
                now + Duration::from_secs(1),
            )
            .unwrap();
        assert!(
            repeated.remaining_ttl_ms <= 1000,
            "same revision must not extend its original expiry"
        );
        assert!(store
            .node_locator_v1(owner, now + Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert_eq!(
            store
                .put_node_locator_v1(
                    owner,
                    1,
                    Duration::from_secs(2),
                    vec![8; 100],
                    now + Duration::from_secs(2)
                )
                .err()
                .unwrap(),
            RendezvousErrorV1::RetiredRevision
        );
        store
            .put_node_locator_v1(
                owner,
                2,
                Duration::from_secs(2),
                vec![10; 100],
                now + Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(
            store
                .node_locator_v1(owner, now + Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .revision,
            2
        );
    }

    fn fixture() -> (RendezvousStoreV1, Instant) {
        let store =
            RendezvousStoreV1::new([1; 32], Instant::now() + RENDEZVOUS_MAX_INSTANCE_TTL_V1)
                .unwrap();
        (store, Instant::now())
    }

    fn put(
        store: &mut RendezvousStoreV1,
        slot: u8,
        revision: u64,
        now: Instant,
    ) -> RendezvousReceiptV1 {
        store
            .put(
                [2; 32],
                [slot; 32],
                revision,
                Duration::from_secs(30),
                vec![3; 32],
                now,
            )
            .unwrap()
    }

    #[test]
    fn instance_and_input_bounds() {
        let now = Instant::now();
        assert!(matches!(
            RendezvousStoreV1::new([0; 32], now + Duration::from_secs(60)),
            Err(RendezvousErrorV1::InvalidInstance)
        ));
        assert!(matches!(
            RendezvousStoreV1::new([1; 32], now),
            Err(RendezvousErrorV1::InvalidInstance)
        ));
        assert!(matches!(
            RendezvousStoreV1::new([1; 32], now + Duration::from_secs(121)),
            Err(RendezvousErrorV1::InvalidInstance)
        ));
        let (mut store, now) = fixture();
        assert_eq!(store.instance(), [1; 32]);
        for ttl in [Duration::ZERO, Duration::from_secs(31)] {
            assert!(matches!(
                store.put([2; 32], [3; 32], 1, ttl, vec![4], now),
                Err(RendezvousErrorV1::InvalidRecord)
            ));
        }
        for bytes in [Vec::new(), vec![1; 4097]] {
            assert!(matches!(
                store.put([2; 32], [3; 32], 1, Duration::from_secs(1), bytes, now),
                Err(RendezvousErrorV1::InvalidRecord)
            ));
        }
        assert!(matches!(
            store.put([2; 32], [3; 32], 0, Duration::from_secs(1), vec![4], now),
            Err(RendezvousErrorV1::InvalidRecord)
        ));
        assert!(matches!(
            store.put([0; 32], [3; 32], 1, Duration::from_secs(1), vec![4], now),
            Err(RendezvousErrorV1::InvalidCapability)
        ));
        assert!(matches!(
            store.get([0; 32], now),
            Err(RendezvousErrorV1::InvalidCapability)
        ));
        assert_eq!(store.stats(now).unwrap(), RendezvousStatsV1::default());
    }

    #[test]
    fn retry_returns_original_expiry_and_exact_payload() {
        let (mut store, now) = fixture();
        let first = put(&mut store, 3, 1, now);
        let later = now + Duration::from_secs(11);
        let retry = put(&mut store, 3, 1, later);
        assert_eq!(first.remaining_ttl_ms, 30_000);
        assert_eq!(retry.remaining_ttl_ms, 19_000);
        assert_eq!(retry.digest, first.digest);
        let record = store.get([3; 32], later).unwrap().unwrap();
        assert_eq!(record.ciphertext, vec![3; 32]);
        assert_eq!(record.remaining_ttl_ms, 19_000);
        assert!(store
            .get([3; 32], now + Duration::from_secs(30))
            .unwrap()
            .is_none());
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                1,
                Duration::from_secs(30),
                vec![3; 32],
                now + Duration::from_secs(30)
            ),
            Err(RendezvousErrorV1::RetiredRevision)
        ));
    }

    #[test]
    fn ownership_survives_ack_and_expiry() {
        let (mut store, now) = fixture();
        let receipt = put(&mut store, 3, 1, now);
        assert!(store.ack([3; 32], 1, receipt.digest, now).unwrap());
        for time in [now, now + Duration::from_secs(31)] {
            assert!(matches!(
                store.put([4; 32], [3; 32], 2, Duration::from_secs(30), vec![5], time),
                Err(RendezvousErrorV1::OwnerMismatch)
            ));
        }
        let later = now + Duration::from_secs(31);
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                1,
                Duration::from_secs(30),
                vec![3; 32],
                later
            ),
            Err(RendezvousErrorV1::RetiredRevision)
        ));
        assert_eq!(put(&mut store, 3, 2, later).revision, 2);
    }

    #[test]
    fn conflicts_and_old_revisions_never_replace() {
        let (mut store, now) = fixture();
        let receipt = put(&mut store, 3, 2, now);
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                1,
                Duration::from_secs(30),
                vec![3; 32],
                now
            ),
            Err(RendezvousErrorV1::StaleRevision)
        ));
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                2,
                Duration::from_secs(30),
                vec![4; 32],
                now
            ),
            Err(RendezvousErrorV1::Conflict)
        ));
        let record = store.get([3; 32], now).unwrap().unwrap();
        assert_eq!(record.digest, receipt.digest);
        assert_eq!(record.ciphertext, vec![3; 32]);
    }

    #[test]
    fn acknowledgements_are_conditional_and_cannot_delete_replacements() {
        let (mut store, now) = fixture();
        let old = put(&mut store, 3, 1, now);
        let new = put(&mut store, 3, 2, now);
        assert!(!store.ack([3; 32], 1, old.digest, now).unwrap());
        assert!(!store.ack([3; 32], 2, [0; 32], now).unwrap());
        assert!(!store.ack([4; 32], 2, new.digest, now).unwrap());
        assert!(store.get([3; 32], now).unwrap().is_some());
        assert!(store.ack([3; 32], 2, new.digest, now).unwrap());
        assert!(!store.ack([3; 32], 2, new.digest, now).unwrap());
        assert!(store.get([3; 32], now).unwrap().is_none());
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                2,
                Duration::from_secs(30),
                vec![3; 32],
                now
            ),
            Err(RendezvousErrorV1::RetiredRevision)
        ));
        assert_eq!(
            store.stats(now).unwrap(),
            RendezvousStatsV1 {
                live_records: 0,
                live_bytes: 0,
                retained_slots: 1
            }
        );
    }

    #[test]
    fn expiry_is_exclusive_and_millisecond_rounding_never_extends_it() {
        let (mut store, now) = fixture();
        let receipt = store
            .put([2; 32], [3; 32], 1, Duration::from_nanos(1), vec![1], now)
            .unwrap();
        assert_eq!(receipt.remaining_ttl_ms, 0);
        assert!(store.get([3; 32], now).unwrap().is_some());
        let expired = now + Duration::from_nanos(1);
        assert!(store.get([3; 32], expired).unwrap().is_none());
        assert!(!store.ack([3; 32], 1, receipt.digest, expired).unwrap());
    }

    #[test]
    fn owner_quota_includes_retired_slots() {
        let (mut store, now) = fixture();
        for slot in 1..=8 {
            let receipt = put(&mut store, slot, 1, now);
            assert!(store.ack([slot; 32], 1, receipt.digest, now).unwrap());
        }
        assert!(matches!(
            store.put([2; 32], [9; 32], 1, Duration::from_secs(30), vec![3], now),
            Err(RendezvousErrorV1::OwnerQuota)
        ));
        assert_eq!(put(&mut store, 1, 2, now).revision, 2);
        assert_eq!(store.stats(now).unwrap().retained_slots, 8);
    }

    #[test]
    fn live_full_budget_allows_replacement_but_no_seventeenth_record() {
        let (mut store, now) = fixture();
        for slot in 1..=16u8 {
            let owner = [1 + (slot - 1) / 8; 32];
            store
                .put(
                    owner,
                    [slot; 32],
                    1,
                    Duration::from_secs(30),
                    vec![slot; 4096],
                    now,
                )
                .unwrap();
        }
        assert_eq!(
            store.stats(now).unwrap(),
            RendezvousStatsV1 {
                live_records: 16,
                live_bytes: 65_536,
                retained_slots: 16
            }
        );
        assert!(matches!(
            store.put([3; 32], [17; 32], 1, Duration::from_secs(30), vec![1], now),
            Err(RendezvousErrorV1::LiveQuota)
        ));
        store
            .put(
                [1; 32],
                [1; 32],
                2,
                Duration::from_secs(30),
                vec![2; 4096],
                now,
            )
            .unwrap();
        let saved = store.get([2; 32], now).unwrap().unwrap();
        store.ack([2; 32], 1, saved.digest, now).unwrap();
        store
            .put(
                [3; 32],
                [17; 32],
                1,
                Duration::from_secs(30),
                vec![7; 4096],
                now,
            )
            .unwrap();
        assert_eq!(
            store.stats(now).unwrap(),
            RendezvousStatsV1 {
                live_records: 16,
                live_bytes: 65_536,
                retained_slots: 17
            }
        );
    }

    #[test]
    fn tombstone_budget_never_evicts_to_allow_old_writes() {
        let (mut store, now) = fixture();
        for slot in 1..=64u8 {
            let owner = [1 + (slot - 1) / 8; 32];
            let receipt = store
                .put(
                    owner,
                    [slot; 32],
                    1,
                    Duration::from_secs(30),
                    vec![slot],
                    now,
                )
                .unwrap();
            assert!(store.ack([slot; 32], 1, receipt.digest, now).unwrap());
        }
        assert_eq!(
            store.stats(now).unwrap(),
            RendezvousStatsV1 {
                live_records: 0,
                live_bytes: 0,
                retained_slots: 64
            }
        );
        assert!(matches!(
            store.put([9; 32], [65; 32], 1, Duration::from_secs(30), vec![1], now),
            Err(RendezvousErrorV1::RetainedQuota)
        ));
        assert!(matches!(
            store.put([1; 32], [1; 32], 1, Duration::from_secs(30), vec![1], now),
            Err(RendezvousErrorV1::RetiredRevision)
        ));
        store
            .put([1; 32], [1; 32], 2, Duration::from_secs(30), vec![1], now)
            .unwrap();
        assert_eq!(store.stats(now).unwrap().retained_slots, 64);
    }

    #[test]
    fn expired_payloads_release_live_budget_but_keep_high_water() {
        let (mut store, now) = fixture();
        for slot in 1..=16u8 {
            store
                .put(
                    [1 + (slot - 1) / 8; 32],
                    [slot; 32],
                    1,
                    Duration::from_secs(1),
                    vec![slot; 4096],
                    now,
                )
                .unwrap();
        }
        let later = now + Duration::from_secs(1);
        store
            .put(
                [3; 32],
                [17; 32],
                1,
                Duration::from_secs(30),
                vec![3],
                later,
            )
            .unwrap();
        assert_eq!(
            store.stats(later).unwrap(),
            RendezvousStatsV1 {
                live_records: 1,
                live_bytes: 1,
                retained_slots: 17
            }
        );
        assert!(matches!(
            store.put(
                [1; 32],
                [1; 32],
                1,
                Duration::from_secs(30),
                vec![1; 4096],
                later
            ),
            Err(RendezvousErrorV1::RetiredRevision)
        ));
    }

    #[test]
    fn service_expiry_is_final_and_bounds_record_expiry() {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut store = RendezvousStoreV1::new([1; 32], deadline).unwrap();
        let now = Instant::now();
        let receipt = put(&mut store, 3, 1, now);
        assert!(receipt.remaining_ttl_ms <= 10_000);
        assert!(matches!(
            store.get([3; 32], deadline),
            Err(RendezvousErrorV1::Expired)
        ));
        assert!(matches!(store.stats(now), Err(RendezvousErrorV1::Expired)));
        assert!(matches!(
            store.ack([3; 32], 1, receipt.digest, deadline),
            Err(RendezvousErrorV1::Expired)
        ));
    }

    #[test]
    fn clock_regression_fails_closed_permanently() {
        let (mut store, now) = fixture();
        put(&mut store, 3, 1, now);
        store.stats(now + Duration::from_secs(2)).unwrap();
        assert!(matches!(
            store.get([3; 32], now),
            Err(RendezvousErrorV1::ClockRegression)
        ));
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                2,
                Duration::from_secs(30),
                vec![3],
                now + Duration::from_secs(3)
            ),
            Err(RendezvousErrorV1::ClockRegression)
        ));
    }

    #[test]
    fn maximum_revision_does_not_wrap_or_restore_an_older_value() {
        let (mut store, now) = fixture();
        put(&mut store, 3, u64::MAX, now);
        assert_eq!(put(&mut store, 3, u64::MAX, now).revision, u64::MAX);
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                1,
                Duration::from_secs(30),
                vec![3; 32],
                now
            ),
            Err(RendezvousErrorV1::StaleRevision)
        ));
        assert!(matches!(
            store.put(
                [2; 32],
                [3; 32],
                0,
                Duration::from_secs(30),
                vec![3; 32],
                now
            ),
            Err(RendezvousErrorV1::InvalidRecord)
        ));
    }

    #[test]
    fn retained_payload_does_not_inherit_input_vec_capacity() {
        let (mut store, now) = fixture();
        let mut input = Vec::with_capacity(1024 * 1024);
        input.push(7);
        store
            .put([2; 32], [3; 32], 1, Duration::from_secs(30), input, now)
            .unwrap();
        assert_eq!(store.entries[0].ciphertext.as_ref().unwrap().len(), 1);
        assert_eq!(store.stats(now).unwrap().live_bytes, 1);
    }
}
