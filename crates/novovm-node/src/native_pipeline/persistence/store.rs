//! Single-owner candidate store. All content and the complete marker share ONE
//! AOEM atomic WAL-synchronous batch. No legacy slots, whole Store serialization,
//! per-transaction sync, intent catalog, implicit repair, or head promotion.

use super::packet::{marker_key, node_key, PacketBudget, PreparedCandidate, StoredCandidate};
use super::packet::{RecoveredPrivatePaymentArchive, StagedPrivatePaymentArchive};
use crate::native_pipeline::{
    business::nov_privacy::note_state::{PrivateNovBatchStatePlan, PrivateNovPaymentRules},
    execution::plan::BatchContext,
    state::{
        frontier::CaptureBudget,
        tree::{
            empty_root, validate_state_node_bytes, NodeHash, StagedStateUpdate, StateNodeReader,
        },
    },
};
use anyhow::{ensure, Context, Result};
use novovm_exec::nov_payment_proof::NovPaymentProofSession;
use novovm_exec::resident::{StorageConfig, StorageSession, StorageWrite};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "store_guard_tests.rs"]
mod guard_tests;

pub(super) const BULK_KEYS: usize = 64;
const FORMAT_KEY: &[u8] = b"novovm/replacement/candidate-store/format";
const FORMAT: &[u8] = b"novovm/replacement/candidate-store/v1\0";
const DOMAIN_GUARD: &str = "NOVOVM-CANDIDATE-DOMAIN";
const DOMAIN_BYTES: usize = FORMAT.len() + 8 + 32 + 32;

fn is_redirect(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers directory junctions.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// No link/junction traversal for the configured store or its ancestry. These
/// local files remain operator-owned: this is not protection against a hostile
/// administrator replacing the directory concurrently with an AOEM path open.
fn reject_redirects(path: &Path) -> Result<std::fs::Metadata> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut leaf = None;
    for component in absolute.ancestors() {
        let metadata = std::fs::symlink_metadata(component)
            .context("candidate store pre-open path missing")?;
        ensure!(
            !is_redirect(&metadata),
            "candidate store pre-open rejects redirected path"
        );
        if leaf.is_none() {
            leaf = Some(metadata);
        }
    }
    leaf.context("candidate store pre-open empty path")
}

fn guard_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Open the reparse point itself, not its target, if it changes after
        // the path check. Handle metadata below rejects such an object.
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn create_domain_guard(database: &Path, format: &[u8]) -> Result<()> {
    ensure!(
        format.len() == DOMAIN_BYTES,
        "candidate store guard encoding size"
    );
    let parent = database
        .parent()
        .context("candidate store parent missing")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    ensure!(
        reject_redirects(parent)?.is_dir(),
        "candidate store parent not a directory"
    );
    std::fs::create_dir(database)
        .context("create new candidate database directory (must not exist)")?;
    ensure!(
        reject_redirects(database)?.is_dir(),
        "candidate store new directory missing"
    );
    let mut file = guard_options()
        .write(true)
        .create_new(true)
        .open(database.join(DOMAIN_GUARD))
        .context("create exclusive candidate store domain guard")?;
    ensure!(
        !is_redirect(&file.metadata()?),
        "candidate store guard redirected"
    );
    file.write_all(format)?;
    file.sync_all()
        .context("sync candidate store domain guard")?;
    #[cfg(unix)]
    std::fs::File::open(database)?
        .sync_all()
        .context("sync candidate store guard directory")?;
    // Failure intentionally leaves the incomplete directory in place. Neither
    // CreateNew nor Existing silently repairs or overwrites it on the next try.
    Ok(())
}

fn check_domain_guard(database: &Path, format: &[u8]) -> Result<()> {
    ensure!(
        reject_redirects(database)?.is_dir(),
        "candidate store pre-open database is not a directory"
    );
    let path = database.join(DOMAIN_GUARD);
    let metadata = reject_redirects(&path)
        .context("candidate store pre-open domain guard missing; no implicit migration")?;
    ensure!(
        metadata.is_file() && metadata.len() == DOMAIN_BYTES as u64,
        "candidate store pre-open domain guard size/type mismatch"
    );
    let mut file = guard_options()
        .read(true)
        .open(&path)
        .context("read candidate store pre-open domain guard")?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && !is_redirect(&metadata) && metadata.len() == DOMAIN_BYTES as u64,
        "candidate store pre-open domain guard changed"
    );
    let mut bytes = [0; DOMAIN_BYTES];
    file.read_exact(&mut bytes)?;
    let mut tail = [0; 1];
    ensure!(
        file.read(&mut tail)? == 0 && bytes.as_slice() == format,
        "candidate store pre-open format/domain mismatch"
    );
    reject_redirects(&path)?;
    let current = reject_redirects(&database.join("CURRENT")).context(
        "candidate store pre-open CURRENT missing; incomplete initialization is not repaired",
    )?;
    ensure!(
        current.is_file() && current.len() > 0 && current.len() <= 256,
        "candidate store pre-open CURRENT type/size mismatch"
    );
    // This file can only deny opening. The ORIGINAL in-database FORMAT_KEY
    // remains mandatory after opening; neither file certifies balances, roots,
    // candidate completeness, consensus finality or asset authorization.
    Ok(())
}

/// Explicit configured scope, not an assertion that a parent is trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageDomain {
    pub chain_id: u64,
    pub genesis_config_commitment: NodeHash,
    pub protocol_commitment: NodeHash,
}

impl StorageDomain {
    fn encoding(self) -> Result<Vec<u8>> {
        ensure!(
            self.chain_id != 0
                && self.genesis_config_commitment != [0; 32]
                && self.protocol_commitment != [0; 32],
            "invalid storage domain"
        );
        let mut bytes = FORMAT.to_vec();
        bytes.extend_from_slice(&self.chain_id.to_be_bytes());
        bytes.extend_from_slice(&self.genesis_config_commitment);
        bytes.extend_from_slice(&self.protocol_commitment);
        Ok(bytes)
    }

    fn matches(self, context: &BatchContext) -> bool {
        self.chain_id == context.chain_id
            && self.genesis_config_commitment == context.genesis_config_commitment
            && self.protocol_commitment == context.protocol_commitment
    }
}

#[derive(Clone, Debug)]
pub struct StoreConfig {
    pub library: PathBuf,
    pub database: PathBuf,
    pub domain: StorageDomain,
    pub storage: StorageConfig,
    pub packet_budget: PacketBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Exclusively create an absent directory. Its parent must already exist.
    CreateNew,
    /// Require a matching pre-open guard, RocksDB CURRENT and DB domain marker.
    /// The underlying ABI has no read-only/existing-only flag.
    Existing,
}

/// Observed durable local content, not chain status or an execution proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistedCandidate {
    pub candidate_id: NodeHash,
    pub state_root: NodeHash,
    pub statement_commitment: NodeHash,
    pub document_digest: NodeHash,
    pub already_present: bool,
}

pub struct CandidateStore {
    pub(super) storage: RefCell<StorageSession>,
    archive_branches: RefCell<crate::native_pipeline::state::tree::capacity::BranchIndex>,
    domain: StorageDomain,
    prefix: Vec<u8>,
    budget: PacketBudget,
    pub(super) storage_config: StorageConfig,
    pub(super) write_frozen: Cell<bool>,
}

/// Read an operator-selected, detached archive without opening AOEM's
/// writable store or reconstructing a validator or consensus owner.
#[cfg(feature = "iroh-transport")]
pub(crate) struct DetachedCandidateArchive {
    database: rocksdb::DB,
    prefix: Vec<u8>,
}

fn candidate_prefix(format: &[u8]) -> Vec<u8> {
    [
        b"nv/candidate/v1/".as_slice(),
        Sha256::digest(format).as_slice(),
    ]
    .concat()
}

#[cfg(feature = "iroh-transport")]
impl DetachedCandidateArchive {
    pub(crate) fn open(path: &Path, domain: StorageDomain) -> Result<Self> {
        ensure!(
            reject_redirects(path)?.is_dir(),
            "archive is not a plain directory"
        );
        let format = domain.encoding()?;
        let database = rocksdb::DB::open_for_read_only(&rocksdb::Options::default(), path, false)
            .context("open detached finalized archive read-only")?;
        ensure!(
            database.get(FORMAT_KEY)?.as_ref() == Some(&format),
            "archive store belongs to another domain"
        );
        Ok(Self {
            database,
            prefix: candidate_prefix(&format),
        })
    }

    /// Detached H2/H3 qualification only. A marker is a locator, never finality.
    /// Do not expose database enumeration as a wallet recovery interface.
    #[cfg(all(test, windows, feature = "genesis-pair-qualification"))]
    pub(crate) fn isolated_reward_at(
        &self,
        height: u64,
        root: NodeHash,
    ) -> Result<StoredCandidate> {
        ensure!(
            matches!(height, 2 | 3) && root != [0; 32],
            "invalid isolated reward locator"
        );
        let mut prefix = self.prefix.clone();
        prefix.extend_from_slice(&marker_key([0; 32])[..1]);
        let mut found = None;
        for row in self.database.prefix_iterator(&prefix) {
            let (key, _) = row?;
            let Some(id) = key.strip_prefix(prefix.as_slice()) else {
                break;
            };
            let body = StoredCandidate::load(id.try_into()?, PacketBudget::default(), |keys| {
                self.read_relative(keys)
            })?
            .context("missing detached candidate")?;
            if body.context().height == height && body.state_root() == root {
                ensure!(found.is_none(), "ambiguous isolated reward");
                found = Some(body);
            }
        }
        found.context("missing isolated reward candidate")
    }

    pub(crate) fn read_finalized_body(
        &self,
        id: NodeHash,
        context: &BatchContext,
    ) -> Result<Option<StoredCandidate>> {
        StoredCandidate::load_finalized_body(id, context, PacketBudget::default(), |keys| {
            self.read_relative(keys)
        })
    }

    pub(crate) fn read_private_payment(
        &self,
        id: NodeHash,
        budget: PacketBudget,
    ) -> Result<Option<RecoveredPrivatePaymentArchive>> {
        RecoveredPrivatePaymentArchive::load(id, budget, |keys| self.read_relative(keys))
    }

    fn read_relative(&self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>> {
        self.database
            .multi_get(
                keys.iter()
                    .map(|key| [self.prefix.as_slice(), key.as_slice()].concat()),
            )
            .into_iter()
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}

#[cfg(feature = "iroh-transport")]
impl StateNodeReader for DetachedCandidateArchive {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        let key = [self.prefix.as_slice(), node_key(*hash).as_slice()].concat();
        let value = self.database.get(key)?;
        if let Some(bytes) = &value {
            validate_state_node_bytes(hash, bytes)?;
        }
        Ok(value)
    }
}

impl CandidateStore {
    /// Blocking startup, on the eventual I/O-owner thread. A failure never
    /// removes or clears the directory; an incomplete initialization is not
    /// silently accepted as an existing store.
    pub fn open(config: StoreConfig, mode: OpenMode) -> Result<Self> {
        let format = config.domain.encoding()?;
        let prefix = candidate_prefix(&format);
        ensure!(
            config.packet_budget.max_bytes > 0,
            "empty candidate storage budget"
        );
        match mode {
            OpenMode::CreateNew => create_domain_guard(&config.database, &format)?,
            OpenMode::Existing => check_domain_guard(&config.database, &format)?,
        }
        let mut storage = StorageSession::open(&config.library, &config.database, config.storage)
            .context("open AOEM after candidate pre-open guard")?;
        match mode {
            OpenMode::CreateNew => {
                ensure!(
                    storage.get(FORMAT_KEY)?.is_none(),
                    "new store already initialized"
                );
                storage.atomic_write_batch(&[StorageWrite::Put {
                    key: FORMAT_KEY.to_vec(),
                    value: format.clone(),
                }])?;
                ensure!(
                    storage.get(FORMAT_KEY)?.as_ref() == Some(&format),
                    "store initialization readback mismatch"
                );
            }
            OpenMode::Existing => ensure!(
                storage.get(FORMAT_KEY)?.as_ref() == Some(&format),
                "candidate store format/domain missing or different"
            ),
        }
        Ok(Self {
            storage: RefCell::new(storage),
            archive_branches: Default::default(),
            domain: config.domain,
            prefix,
            budget: config.packet_budget,
            storage_config: config.storage,
            write_frozen: Cell::new(false),
        })
    }

    /// Deterministic scope mapping, also useful for explicit offline integrity
    /// checks. Never grants mutation or publication permission.
    pub fn scoped_key(&self, relative: &[u8]) -> Vec<u8> {
        [&self.prefix, relative].concat()
    }

    pub fn is_write_frozen(&self) -> bool {
        self.write_frozen.get() || self.storage.borrow().is_poisoned()
    }

    pub(super) fn writable(&self) -> Result<()> {
        ensure!(
            !self.is_write_frozen(),
            "candidate store write outcome unknown/corrupt; explicit recovery required"
        );
        Ok(())
    }

    pub(super) fn read_relative(&self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>> {
        ensure!(
            keys.len() <= BULK_KEYS,
            "candidate bulk read exceeds key bound"
        );
        let keys: Vec<_> = keys.iter().map(|key| self.scoped_key(key)).collect();
        self.storage.borrow_mut().multi_get_bounded(&keys)
    }

    fn check_root(&self, root: NodeHash) -> Result<()> {
        if root != empty_root() {
            let bytes = self
                .read_node(&root)?
                .context("candidate root node unavailable")?;
            validate_state_node_bytes(&root, &bytes)?;
        }
        Ok(())
    }

    /// Startup/cold recovery only: bulk-reads this candidate, not inherited
    /// history. The configured chain must independently authorize its parent.
    /// Missing complete marker is None; present-but-damaged never auto-repairs.
    pub fn recover(&self, id: NodeHash) -> Result<Option<StoredCandidate>> {
        let candidate = StoredCandidate::load(id, self.budget, |keys| self.read_relative(keys))?;
        self.check_recovered_roots(candidate)
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn recover_journaled(
        &self,
        id: NodeHash,
        document_digest: NodeHash,
    ) -> Result<Option<StoredCandidate>> {
        let candidate = StoredCandidate::load_journaled(
            id,
            document_digest,
            self.budget,
            |keys| self.read_relative(keys),
            self,
        )?;
        self.check_recovered_roots(candidate)
    }

    fn check_recovered_roots(
        &self,
        candidate: Option<StoredCandidate>,
    ) -> Result<Option<StoredCandidate>> {
        if let Some(candidate) = &candidate {
            ensure!(
                self.domain.matches(candidate.context()),
                "recovered candidate domain mismatch"
            );
            self.check_root(candidate.parent_state_root())?;
            self.check_root(candidate.state_root())?;
        }
        Ok(candidate)
    }

    /// Blocking convenience for startup/tests, never the node control loop.
    /// The I/O service drives this same state machine cooperatively instead.
    pub fn persist(&self, packet: &PreparedCandidate) -> Result<PersistedCandidate> {
        let mut progress = PersistProgress::new(self, packet)?;
        loop {
            if let Some(done) = progress.step(self, packet)? {
                return Ok(done);
            }
        }
    }

    /// Writes the complete private payment archive in the existing atomic
    /// candidate transaction. Archive persistence never issues a vote handle.
    pub fn persist_private_payment_archive(
        &self,
        archive: &StagedPrivatePaymentArchive,
    ) -> Result<()> {
        self.persist(archive.packet()).map(|_| ())
    }

    /// Verify payments against the parent authorized by the caller, then
    /// commit the ordered candidate and its complete write set atomically.
    /// This local archive operation does not advance the chain head or vote.
    pub fn verify_and_persist_private_payment_archive(
        &self,
        context: BatchContext,
        transactions: Vec<Vec<u8>>,
        verifier: &mut NovPaymentProofSession,
        rules: &PrivateNovPaymentRules<'_>,
        capture_budget: CaptureBudget,
    ) -> Result<PersistedCandidate> {
        self.writable()?;
        ensure!(
            self.domain.matches(&context),
            "private payment belongs to a different archive domain"
        );
        let (payments, plan) =
            PrivateNovBatchStatePlan::new(context, transactions, self.budget.plan())?;
        let rules = rules.for_parent(
            &mut self.archive_branches.borrow_mut(),
            self,
            context.parent_state_root,
            self.budget.max_bytes,
        )?;
        let input = plan.capture(self, capture_budget)?;
        let executed = payments.verify_and_stage(input, verifier, &rules)?;
        let archive = StagedPrivatePaymentArchive::from_executed(&executed, self.budget)?;
        self.persist(archive.packet())
    }

    pub fn recover_private_payment_archive(
        &self,
        id: NodeHash,
    ) -> Result<Option<RecoveredPrivatePaymentArchive>> {
        let archive =
            RecoveredPrivatePaymentArchive::load(id, self.budget, |keys| self.read_relative(keys))?;
        if let Some(archive) = &archive {
            ensure!(
                self.domain.matches(archive.context()),
                "recovered private payment domain mismatch"
            );
            self.check_root(archive.context().parent_state_root)?;
            self.check_root(archive.state_root())?;
            archive.verify_persisted_writes(self, self.budget)?;
        }
        Ok(archive)
    }

    /// Install a content-only empty-parent state during local initialization.
    /// This is NOT genesis activation, minting, an executed batch, or a trusted
    /// parent capability. No complete-candidate marker/head is manufactured.
    pub fn install_unpublished_state(&self, update: &StagedStateUpdate) -> Result<()> {
        self.writable()?;
        ensure!(
            update.parent_root() == empty_root(),
            "initial content must start from empty state"
        );
        ensure!(
            update.root() == empty_root() || update.nodes().contains_key(&update.root()),
            "initial root missing"
        );
        ensure!(
            self.budget.max_nodes > 0,
            "initial state empty operation budget"
        );
        for (hash, value) in update.nodes() {
            validate_state_node_bytes(hash, value)?;
            let key = node_key(*hash);
            ensure!(
                self.scoped_key(&key)
                    .len()
                    .checked_add(value.len())
                    .is_some_and(|bytes| bytes <= self.budget.max_bytes)
                    && value.len() <= self.budget.max_value_bytes,
                "initial state value exceeds operation budget"
            );
        }
        let read_limit = self.storage_config.limits.read_capacity()?.min(BULK_KEYS);
        let mut remaining = update.nodes().iter().peekable();
        while remaining.peek().is_some() {
            let mut chunk = Vec::new();
            let mut bytes = 0usize;
            while let Some((hash, value)) = remaining.peek() {
                let key = node_key(**hash);
                let next = self
                    .scoped_key(&key)
                    .len()
                    .checked_add(value.len())
                    .context("initial state size overflow")?;
                if !chunk.is_empty()
                    && (chunk.len() >= read_limit.min(self.budget.max_nodes)
                        || bytes
                            .checked_add(next)
                            .is_none_or(|n| n > self.budget.max_bytes))
                {
                    break;
                }
                let (_, value) = remaining.next().expect("peeked initial node");
                chunk.push((key, value));
                bytes += next;
            }
            let keys: Vec<_> = chunk.iter().map(|(key, _)| key.clone()).collect();
            let mut writes = Vec::new();
            for ((key, expected), actual) in chunk.iter().zip(self.read_relative(&keys)?) {
                match actual {
                    Some(value) => {
                        ensure!(&value == *expected, "immutable initial content conflict")
                    }
                    None => writes.push(StorageWrite::Put {
                        key: self.scoped_key(key),
                        value: (*expected).clone(),
                    }),
                }
            }
            // Immutable content can be resumed after interruption; this does
            // not write a chain head, genesis pin or candidate marker.
            if !writes.is_empty() {
                self.storage.borrow_mut().atomic_write_batch(&writes)?;
            }
            for ((_, expected), actual) in chunk.iter().zip(self.read_relative(&keys)?) {
                if actual.as_ref() != Some(*expected) {
                    self.write_frozen.set(true);
                    anyhow::bail!("initial content readback mismatch");
                }
            }
        }
        Ok(())
    }
}

impl StateNodeReader for CandidateStore {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        let value = self.read_relative(&[node_key(*hash)])?.pop().flatten();
        if let Some(bytes) = &value {
            validate_state_node_bytes(hash, bytes)?;
        }
        Ok(value)
    }
}

enum Phase {
    Start,
    Preflight,
    Write,
    Readback,
    Done,
}

/// Exactly one active writer per store. A step performs at most one bounded
/// content multi_get or one atomic write (Start also checks two root records).
/// The latter is deliberately indivisible and may take device-dependent time.
pub(super) struct PersistProgress {
    keys: Vec<Vec<u8>>,
    writes: Vec<StorageWrite>,
    offset: usize,
    phase: Phase,
    existed: bool,
}

impl PersistProgress {
    pub(super) fn new(store: &CandidateStore, packet: &PreparedCandidate) -> Result<Self> {
        store.writable()?;
        packet.validate_budget(store.budget)?;
        ensure!(
            store.domain.matches(packet.context()),
            "candidate storage domain mismatch"
        );
        let mut total = 0usize;
        let mut wire = 12usize + 12;
        for (key, value) in packet.records() {
            total = total
                .checked_add(key.len())
                .and_then(|n| n.checked_add(value.len()))
                .context("candidate record size overflow")?;
            let scoped_len = store.prefix.len() + key.len();
            ensure!(
                scoped_len <= store.storage_config.limits.max_key_bytes
                    && value.len() <= store.budget.max_value_bytes
                    && value.len() <= store.storage_config.limits.max_value_bytes,
                "candidate storage record bound exceeded"
            );
            wire = wire
                .checked_add(9 + scoped_len)
                .and_then(|n| n.checked_add(value.len()))
                .context("candidate write wire size overflow")?;
        }
        ensure!(
            total <= store.budget.max_bytes
                && packet.records().len() <= store.storage_config.limits.max_items
                && wire <= store.storage_config.limits.max_request_bytes,
            "candidate atomic batch budget exceeded"
        );
        // Packet construction already validates all codec/semantic bounds. A
        // smaller store profile must not silently accept its larger packet.
        ensure!(packet.context().height > 0, "invalid candidate height");
        Ok(Self {
            keys: packet.records().keys().cloned().collect(),
            writes: Vec::new(),
            offset: 0,
            phase: Phase::Start,
            existed: false,
        })
    }

    pub(super) fn step(
        &mut self,
        store: &CandidateStore,
        packet: &PreparedCandidate,
    ) -> Result<Option<PersistedCandidate>> {
        store.writable()?;
        match self.phase {
            Phase::Start => {
                store.check_root(packet.parent_state_root())?;
                if !packet
                    .records()
                    .contains_key(&node_key(packet.state_root()))
                {
                    store.check_root(packet.state_root())?;
                }
                let marker = marker_key(packet.candidate_id());
                if let Some(actual) = store
                    .read_relative(std::slice::from_ref(&marker))?
                    .pop()
                    .flatten()
                {
                    ensure!(
                        Some(&actual) == packet.records().get(&marker),
                        "candidate identity has a different completion"
                    );
                    self.existed = true;
                }
                // Even exact replay may not ignore an unexpected document tail.
                let documents = self
                    .keys
                    .iter()
                    .filter(|key| key.first() == Some(&b'd'))
                    .count();
                let tail =
                    super::packet::document_key(packet.candidate_id(), u32::try_from(documents)?);
                ensure!(
                    store.read_relative(&[tail])?.pop().flatten().is_none(),
                    "candidate has an unexpected document tail"
                );
                self.phase = Phase::Preflight;
            }
            Phase::Preflight | Phase::Readback => {
                let readback = matches!(self.phase, Phase::Readback);
                // Keep each owner turn to one content read, even on a small
                // response budget. Phase::Write still commits all keys at once.
                let limit = store.storage_config.limits.read_capacity()?.min(BULK_KEYS);
                let end = (self.offset + limit).min(self.keys.len());
                let keys = &self.keys[self.offset..end];
                for (key, actual) in keys.iter().zip(store.read_relative(keys)?) {
                    let expected = &packet.records()[key];
                    if readback {
                        if actual.as_ref() != Some(expected) {
                            store.write_frozen.set(true);
                            anyhow::bail!("completed candidate content readback mismatch");
                        }
                    } else {
                        match actual {
                            Some(value) => {
                                ensure!(&value == expected, "immutable candidate content conflict")
                            }
                            None => {
                                ensure!(
                                    !self.existed,
                                    "completed candidate content missing; refusing repair"
                                );
                                self.writes.push(StorageWrite::Put {
                                    key: store.scoped_key(key),
                                    value: expected.clone(),
                                });
                            }
                        }
                    }
                }
                self.offset = end;
                if end == self.keys.len() {
                    self.offset = 0;
                    self.phase = if readback { Phase::Done } else { Phase::Write };
                }
            }
            Phase::Write => {
                if !self.writes.is_empty() {
                    store
                        .storage
                        .borrow_mut()
                        .atomic_write_batch(&self.writes)?;
                }
                self.writes.clear();
                self.phase = Phase::Readback;
            }
            Phase::Done => {
                return Ok(Some(PersistedCandidate {
                    candidate_id: packet.candidate_id(),
                    state_root: packet.state_root(),
                    statement_commitment: packet.statement_commitment(),
                    document_digest: packet.document_digest(),
                    already_present: self.existed,
                }))
            }
        }
        Ok(None)
    }
}
