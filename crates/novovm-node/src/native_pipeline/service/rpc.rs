//! Product RPC adapter for the resident core. No RPC handler mutates balances,
//! publishes a head, constructs votes or substitutes a receipt for execution.
//! This experimental profile has a bounded, NON-durable pool and best-effort
//! signed-input fanout over the existing authenticated native channel. Receipt
//! queries, not transport admission, determine execution/finality. Clients must
//! retain signed input until confirmed and may resubmit after loss/restart.

use super::{ResidentConfig, ResidentNode, StartMode};
use crate::native_fresh_rpc::FreshRpcServer;
use crate::native_pipeline::business::nov_transfer_batch::nonce_key;
use crate::native_pipeline::business::quoted_transfer::Account;
use crate::native_pipeline::consensus::transport::Message;
use crate::native_pipeline::consensus::wire::{Context as VoteContext, Hash};
use crate::native_pipeline::consensus::ArchiveRead;
use crate::native_pipeline::consensus::{proposal_time, statement::ParentPoint};
use crate::native_pipeline::ingress::apfl::{ApflLimits, ApflTransferBatch};
#[cfg(test)]
use crate::native_pipeline::ingress::authentication::authenticate_transfer_v3;
#[cfg(test)]
use crate::native_pipeline::ingress::wire::{canonical_tx_hash, decode_transfer_v3};
use crate::native_pipeline::ingress::wire::{decode_transfer_view_v3, TransferView};
use crate::native_pipeline::persistence::io::IoTicket;
use crate::native_pipeline::persistence::packet::{ReceiptProjection, ReceiptView};
use crate::native_pipeline::pipeline::{AdmissionInput, AdmittedTransfer};
use crate::native_pipeline::report::record;
use anyhow::{ensure, Context, Result};
use novovm_protocol::native_query::ApplicationCommandStatusV1;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_POOL: usize = 65_536;
pub(crate) const MAX_POOL_BYTES: usize = 64 * 1024 * 1024;
const RECENT_RECEIPTS: usize = 65_536;
// Cache working set, not a lifetime limit on chain accounts/nonce subjects.
const NONCE_CACHE_ENTRIES: usize = MAX_POOL;
// The SAME original plan/capture budget used by service::pipeline_config.
pub(super) const ASSET_PLAN_ACCESS_KEYS: usize = 31 * super::NATIVE_ASSET_MAX_ROWS + 42;

/// A local, non-authoritative projection trace for the identity-only profile.
/// Its presence never replaces authorization or any network evidence.
#[cfg(feature = "consensus-qualification")]
fn record_order_hint(
    grant: &super::config::QualificationBodyRead,
    height: u64,
    hashes: impl Iterator<Item = Hash>,
) -> Result<()> {
    use std::io::Write;

    let Some(dir) = std::env::var_os("NOVOVM_ABCD_ORDER_HINT") else {
        return Ok(());
    };
    let dir = Path::new(&dir);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    if !dir.is_absolute()
        || !(grant.first_height..=grant.last_height).contains(&height)
        || !(grant.valid_from_ms..grant.expires_ms).contains(&u64::try_from(now.as_millis())?)
    {
        return Ok(());
    }
    let path = dir.join(format!("{height}.sha256"));
    let tmp = path.with_extension("partial");
    let mut file = std::io::BufWriter::new(std::fs::File::create_new(&tmp)?);
    for hash in hashes {
        file.write_all(&hash)?;
    }
    file.flush()?;
    drop(file);
    std::fs::hard_link(&tmp, path)?;
    std::fs::remove_file(tmp)?;
    Ok(())
}

/// The original binary tick shares the node's opt-in stage counters.
pub enum TickStage {
    Status,
    Encode,
    Write,
    Output,
    Idle,
    Yield,
}

pub fn observe_tick<T>(stage: TickStage, run: impl FnOnce() -> T) -> T {
    use crate::native_pipeline::profile::{self, Phase};
    let phase = match stage {
        TickStage::Status => Phase::TickStatus,
        TickStage::Encode => Phase::TickEncode,
        TickStage::Write => Phase::TickWrite,
        TickStage::Output => Phase::TickOutput,
        TickStage::Idle => Phase::Idle,
        TickStage::Yield => Phase::Yield,
    };
    let start = profile::mark();
    let result = run();
    if matches!(stage, TickStage::Idle | TickStage::Yield) {
        profile::elapsed(phase, start);
    } else {
        profile::work(phase, start, 0, None, None);
    }
    result
}

/// Bounded cooperative handoff after real progress, then the original sleep.
/// Pending work alone cannot refresh the bound (offline peers/nonce gaps/slow
/// native owners must not cause an indefinite busy loop).
pub struct IdleBackoff {
    since: Instant,
    turns: u8,
}
impl IdleBackoff {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            turns: 0,
        }
    }
    pub fn should_sleep(&mut self, now: Instant, progress: bool) -> bool {
        if progress {
            self.since = now;
            self.turns = 0;
            return false;
        }
        self.turns = self.turns.saturating_add(1);
        self.turns >= 64 || now.saturating_duration_since(self.since) >= Duration::from_micros(250)
    }
}

mod admission;
#[cfg(test)]
mod admitted_tests;
mod application;
mod application_journal;
mod gossip;
mod pending_recovery;
mod registration;
pub use pending_recovery::{NilPrecommitRecovery, PendingAssetRecovery};
mod history;
mod native_query;
pub(super) use native_query::{AuthorityAccessV1, AuthorityReadV1};
mod nonce_cache;
#[cfg(all(test, windows, feature = "iroh-transport"))]
mod query_slot_snapshot;
#[cfg(test)]
mod selection_budget_tests;
mod startup_projection;
mod uca;
use nonce_cache::NonceCache;
use novovm_protocol::native_query::ReceiptState;
pub(in crate::native_pipeline) use startup_projection::StartupProjection;

struct Pending {
    input: AdmissionInput,
    // Parent-independent signature capability from this pipeline. Raw V3
    // alone discards its separately decoded duplicate transaction.
    admitted: Option<AdmittedTransfer>,
    canonical_len: usize,
    position: PendingPosition,
    /// Peers omitted from local fanout reservation, NOT delivery/finality bits.
    gossip_missing: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingPosition {
    Asset { signer: Hash, nonce: u64 },
    Application(application::ApplicationPosition),
}

impl Pending {
    fn asset_position(&self) -> Option<(Hash, u64)> {
        match self.position {
            PendingPosition::Asset { signer, nonce } => Some((signer, nonce)),
            PendingPosition::Application(_) => None,
        }
    }

    #[cfg(test)]
    fn asset_position_mut(&mut self) -> (&mut Hash, &mut u64) {
        match &mut self.position {
            PendingPosition::Asset { signer, nonce } => (signer, nonce),
            PendingPosition::Application(_) => panic!("application has no asset nonce"),
        }
    }

    /// Match the original pipeline's expanded-input budget. APFL sharing does
    /// not exempt the expanded transaction from resource accounting. Invalid
    /// metadata cannot be selected or advance the local nonce prefix.
    fn selection_input_bytes(&self) -> Option<usize> {
        match &self.input {
            AdmissionInput::Uca { batch, index } => {
                let bytes = batch.transaction_bytes(*index).ok()?;
                (bytes == self.canonical_len).then_some(bytes)
            }
            AdmissionInput::Raw(_) | AdmissionInput::Apfl { .. } => Some(self.canonical_len),
            AdmissionInput::Application(raw) => {
                (raw.len() == self.canonical_len).then_some(raw.len())
            }
        }
    }

    fn selection_access_keys(&self) -> Option<usize> {
        let AdmissionInput::Uca { batch, index } = &self.input else {
            return Some(0);
        };
        let count = |intent: &novovm_protocol::uca_spend::AssetSpendIntentV3| -> Result<usize> {
            if intent.authority_update.is_none() && intent.recipient_creation.is_none() {
                // Two authority ranges, balances and nonce; only a delegate reads a grant.
                return Ok(if intent.uses_grant() { 10 } else { 7 });
            }
            use crate::native_pipeline::business::uca_spend_state as state;
            let payer = Account::try_from(intent.payer.as_slice()).map_err(anyhow::Error::msg)?;
            let recipient =
                Account::try_from(intent.recipient.as_slice()).map_err(anyhow::Error::msg)?;
            let access =
                state::AssetSpendStateAccessV2::new(intent.clone(), payer.clone(), recipient)?;
            let mut keys = access
                .declarations()
                .iter()
                .map(|d| d.key.clone())
                .collect::<BTreeSet<_>>();
            if intent.uses_grant() {
                keys.extend(
                    state::grant_write_declarations(intent)?
                        .into_iter()
                        .map(|d| d.key),
                );
            }
            keys.extend(
                state::creation_declarations(intent)?
                    .into_iter()
                    .map(|d| d.key),
            );
            if let Some(update) = &intent.authority_update {
                keys.extend(
                    state::account_write_declarations(intent.chain_id, &intent.genesis, &payer)?
                        .into_iter()
                        .map(|d| d.key),
                );
                let mut location = intent.clone();
                location.authority_update = None;
                location.authorization_epoch = update.next_epoch;
                for grant in &update.grants {
                    location.spend_key_ref = grant.key_ref;
                    keys.extend(
                        state::grant_write_declarations(&location)?
                            .into_iter()
                            .map(|d| d.key),
                    );
                }
            }
            Ok(keys.len())
        };
        if let Some(checked) = self
            .admitted
            .as_ref()
            .and_then(AdmittedTransfer::checked_uca)
        {
            return count(checked.intent()).ok();
        }
        // Structural selection fixtures carry no cryptographic capability.
        #[cfg(test)]
        {
            count(&batch.row(*index).ok()?.intent).ok()
        }
        #[cfg(not(test))]
        {
            let _ = (batch, index);
            None
        }
    }

    fn retained_metadata_bytes(&self) -> usize {
        self.admitted
            .as_ref()
            .map_or(0, AdmittedTransfer::retained_metadata_bytes)
    }

    fn view(&self) -> Result<TransferView<'_>> {
        match &self.input {
            AdmissionInput::Raw(raw) => decode_transfer_view_v3(raw, 1024),
            AdmissionInput::Apfl { batch, index } => batch.row(*index),
            AdmissionInput::Uca { .. } => anyhow::bail!("NUAS is not a V3 transfer view"),
            AdmissionInput::Application(_) => {
                anyhow::bail!("application command is not a transfer")
            }
        }
    }

    fn matches(&self, view: TransferView<'_>) -> Result<bool> {
        match &self.input {
            AdmissionInput::Raw(raw) => view.matches_canonical_bytes(raw),
            AdmissionInput::Apfl { batch, index } => Ok(view == batch.row(*index)?),
            AdmissionInput::Uca { .. } | AdmissionInput::Application(_) => Ok(false),
        }
    }
}

/// Pool payload accounting. One retained row keeps its complete APFL owner
/// charged until the last pool reference is removed. Keys are allocation
/// identities, never dereferenced pointers or authentication identities.
#[derive(Default)]
struct PoolRetention {
    bytes: usize,
    metadata_bytes: usize,
    owners: BTreeMap<usize, (usize, usize)>, // references, retained owner bytes
}

#[derive(Debug)]
struct PoolBackpressure;

impl std::fmt::Display for PoolBackpressure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RPC retained pool backpressure; transaction not accepted")
    }
}

impl std::error::Error for PoolBackpressure {}

impl PoolRetention {
    fn reserve(&mut self, input: &AdmissionInput, metadata: usize, limit: usize) -> Result<()> {
        let (owner, payload) = match input {
            AdmissionInput::Raw(raw) | AdmissionInput::Application(raw) => (None, raw.capacity()),
            AdmissionInput::Apfl { batch, .. } => {
                let key = Arc::as_ptr(batch) as usize;
                let bytes = if self.owners.contains_key(&key) {
                    0
                } else {
                    batch.retained_bytes()?
                };
                (Some(key), bytes)
            }
            AdmissionInput::Uca { batch, .. } => {
                let key = Arc::as_ptr(batch) as usize;
                let bytes = if self.owners.contains_key(&key) {
                    0
                } else {
                    batch.retained_bytes()?
                };
                (Some(key), bytes)
            }
        };
        let additional = payload
            .checked_add(metadata)
            .context("pool capability retained bytes overflow")?;
        let next = self
            .bytes
            .checked_add(additional)
            .context("pool retained bytes overflow")?;
        if next > limit {
            return Err(PoolBackpressure.into());
        }
        if let Some(key) = owner {
            if !self.owners.contains_key(&key) && self.owners.len() >= MAX_POOL {
                return Err(PoolBackpressure.into());
            }
            let record = self.owners.entry(key).or_insert((0, payload));
            record.0 = record
                .0
                .checked_add(1)
                .context("pool owner reference overflow")?;
        }
        self.bytes = next;
        self.metadata_bytes += metadata;
        Ok(())
    }

    fn release(&mut self, input: &AdmissionInput, metadata: usize) {
        self.bytes -= metadata;
        self.metadata_bytes -= metadata;
        match input {
            AdmissionInput::Raw(raw) | AdmissionInput::Application(raw) => {
                self.bytes -= raw.capacity()
            }
            AdmissionInput::Apfl { batch, .. } => {
                let key = Arc::as_ptr(batch) as usize;
                let record = self.owners.get_mut(&key).expect("retained pool owner");
                record.0 -= 1;
                if record.0 == 0 {
                    self.bytes -= self.owners.remove(&key).unwrap().1;
                }
            }
            AdmissionInput::Uca { batch, .. } => {
                let key = Arc::as_ptr(batch) as usize;
                let record = self.owners.get_mut(&key).expect("retained UCA pool owner");
                record.0 -= 1;
                if record.0 == 0 {
                    self.bytes -= self.owners.remove(&key).unwrap().1;
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Position {
    height: u64,
    round: u64,
    parent: ParentPoint,
    // A private lookahead is tied to the source round, not just a parent hash.
    // This token never authorizes a proposal, vote, or published nonce update.
    source: Option<(VoteContext, u64)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SelectionStamp {
    pool_revision: u64,
    nonce_revision: u64,
    boundary: bool,
    awaiting_admission: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionWaitReason {
    SourceBoundary,
    NoReady,
}

#[derive(Clone, Copy)]
struct SelectionWait {
    position: Position,
    stamp: SelectionStamp,
    reason: SelectionWaitReason,
    selected: usize,
}

impl SelectionWait {
    fn matches(&self, position: Position, stamp: SelectionStamp) -> bool {
        self.position == position && self.stamp == stamp
    }
}

/// Last observation only: never consulted by selection, admission or execution.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SelectionDiagnostic {
    reason: &'static str,
    position: Position,
    indexed_height: u64,
    window_len: usize,
    selected: usize,
    budget_full: Option<bool>,
    boundary: bool,
    awaiting_admission: bool,
    pending: usize,
}

struct LocalOffer {
    position: Position,
    message: Arc<Message>,
    hashes: Vec<Hash>,
}

struct GossipOffer {
    hashes: Vec<Hash>,
    message: Arc<Message>,
    repair_peer: Option<usize>,
    repair_missing: u64,
    profile_wait: bool,
}

/// Derived query/admission projection only. Rebuilt from verified archive on
/// restart; never saved as a second authoritative state/head. A full cache does
/// not drop accepted input or manufacture finality.
#[derive(serde::Serialize)]
struct StatusSections<Base, Probe, Io, Traffic, Polls, Receives, Queue, Tail> {
    #[serde(flatten)]
    base: Base,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_network_probe: Option<Probe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_io_costs: Option<Io>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_delivery_traffic: Option<Traffic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_send_polls: Option<Polls>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_receive_totals: Option<Receives>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_receiver_queue: Option<Queue>,
    #[serde(flatten)]
    tail: Tail,
}

pub struct RpcLifecycle {
    application_journal: application_journal::Journal,
    pub node: ResidentNode,
    startup_nil_precommit: Option<Value>,
    batch_size: usize,
    pending: BTreeMap<Hash, Pending>,
    order: VecDeque<Hash>,
    reservations: BTreeSet<(Hash, u64)>,
    pending_bytes: usize,
    pending_retention: PoolRetention,
    pool_revision: u64,
    nonces: NonceCache,
    nonce_scan: usize,
    // References into the existing pool, not a second transaction queue. A
    // cold nonce cache must not turn a 1,024-row input into eight-row blocks.
    nonce_window: Option<(Position, VecDeque<Hash>)>,
    selection_wait: Option<SelectionWait>,
    selection_diagnostic: Option<SelectionDiagnostic>,
    receipts: BTreeMap<Hash, ReceiptState>,
    // Same bounded recent-receipt projection, never application authority.
    // Derived only from retained NUAP rows, rebuilt through normal admission.
    // One command may reserve several grant IDs. Count rows, not grants,
    // so even a mixed pool can decide whether nonce selection has work.
    application_rows: usize,
    pending_grants: BTreeSet<Hash>,
    application_receipts: BTreeMap<Hash, ApplicationCommandStatusV1>,
    recent: VecDeque<Hash>,
    indexed_height: u64,
    warm_projection_blocks: u64,
    archive_projection_blocks: u64,
    archive: Option<ArchiveRead>,
    offer: Option<LocalOffer>,
    offered: Option<Position>,
    proposal_timestamp: Option<(Position, u64)>,
    gossip_order: VecDeque<Hash>,
    gossip_queued: BTreeSet<Hash>,
    gossip_offer: Option<GossipOffer>,
    gossip_repair: gossip::RepairHints,
    incoming: Option<(Arc<Message>, usize)>,
    incoming_from_client: bool,
    ingress_batch_boundary: bool,
    gossip_verified: u64,
    gossip_rejected: u64,
    authentication_cache_hits: u64,
    projection_error: Option<String>,
    admission: admission::AdmissionState,
    history: history::ReceiptHistory,
    uca_queries: native_query::UcaQueries,
    archive_queries: native_query::ArchiveQueries,
    state_node_queries: native_query::StateNodeQueries,
    application_selection: Option<application::ApplicationSelection>,
    prefer_application: bool,
    registrations: registration::RegistrationQueue,
}

impl RpcLifecycle {
    fn body_context(
        &self,
        height: u64,
        parent: ParentPoint,
    ) -> Result<Option<crate::native_pipeline::execution::plan::BatchContext>> {
        let mut context = self.node.business_context(height);
        context.slot = height;
        context.timestamp_unix_ms = if proposal_time::enabled(&context) {
            // The intake precheck needs a canonical parent context only. The leader
            // supplies its actual frozen time when it offers a body.
            let Some(parent_time) = self.node.controller.parent_timestamp_ms() else {
                return Ok(None);
            };
            parent_time
        } else {
            context
                .timestamp_unix_ms
                .checked_add(height)
                .context("resident proposed timestamp overflow")?
        };
        context.parent_height = parent.height;
        context.parent_block_hash = parent.block_hash;
        context.parent_state_root = parent.state_root;
        context.parent_receipt_root = parent.receipt_batch_commitment;
        context.parent_state_version = parent.state_version;
        Ok(Some(context))
    }

    fn proposal_context(
        &mut self,
        position: Position,
    ) -> Result<Option<crate::native_pipeline::execution::plan::BatchContext>> {
        let Some(mut context) = self.body_context(position.height, position.parent)? else {
            return Ok(None);
        };
        if proposal_time::enabled(&context) {
            if position.source.is_some()
                || position.height != self.node.controller.context().height
                || position.parent != self.node.controller.parent()
                || position.round != self.node.controller.round()
                || !self.node.controller.is_local_leader()?
            {
                return Ok(None);
            }
            if let Some((_, time)) = self
                .proposal_timestamp
                .filter(|(owner, _)| *owner == position)
            {
                context.timestamp_unix_ms = time;
            } else {
                let Some(time) = proposal_time::proposer_timestamp(context.timestamp_unix_ms)
                else {
                    return Ok(None);
                };
                self.proposal_timestamp = Some((position, time));
                context.timestamp_unix_ms = time;
            }
        }
        Ok(Some(context))
    }

    /// Scheduling evidence only; pending work does not grant a busy-loop lease.
    pub fn admission_progress(&self) -> bool {
        self.admission.made_progress
    }
    pub fn new(mut node: ResidentNode, batch_size: usize) -> Result<Self> {
        ensure!((1..=1024).contains(&batch_size), "invalid RPC batch limit");
        let (registration_workers, registration_bytes) = node
            .pipeline
            .ingress_work_budget(super::uca_body_byte_limit(batch_size));
        let mut nonces = NonceCache::new(NONCE_CACHE_ENTRIES);
        if node.template.business_program
            == crate::native_pipeline::business::nov_transfer_batch::uca_program_id()
            || application::is_application_context(&node.template)
        {
            nonces.require_initialized_subjects();
        }
        let application_journal = application_journal::Journal::open(&node)?;
        let projection = node
            .pipeline
            .startup_projection
            .take()
            .and_then(|slot| slot.into_inner().ok())
            .and_then(|projection| projection.finish(node.controller.head()))
            .unwrap_or_default();
        let indexed_height = projection.indexed.map_or(0, |point| point.height);
        let registrations = projection
            .registrations
            .with_budget(registration_workers, registration_bytes);
        #[cfg(feature = "iroh-transport")]
        let registrations = {
            let mut registrations = registrations;
            if node.v14_node_startup == Some(super::node_admission::V14NodeStartup::Bootstrap) {
                registrations.watch_device(node.transport_identity.public_key());
            }
            registrations
        };
        if let Some(point) = projection.indexed {
            crate::native_pipeline::profile::critical_projection_visible(
                point.height,
                point.block_hash,
            );
        }
        Ok(Self {
            application_journal,
            node,
            startup_nil_precommit: None,
            batch_size,
            pending: BTreeMap::new(),
            order: VecDeque::new(),
            reservations: BTreeSet::new(),
            pending_bytes: 0,
            pending_retention: PoolRetention::default(),
            pool_revision: 0,
            nonces,
            nonce_scan: 0,
            nonce_window: None,
            selection_wait: None,
            selection_diagnostic: None,
            receipts: BTreeMap::new(),
            application_rows: 0,
            pending_grants: BTreeSet::new(),
            application_receipts: projection.receipts,
            recent: projection.recent,
            indexed_height,
            warm_projection_blocks: 0,
            archive_projection_blocks: indexed_height,
            archive: None,
            offer: None,
            offered: None,
            proposal_timestamp: None,
            gossip_order: VecDeque::new(),
            gossip_queued: BTreeSet::new(),
            gossip_offer: None,
            gossip_repair: gossip::RepairHints::default(),
            incoming: None,
            incoming_from_client: false,
            ingress_batch_boundary: false,
            gossip_verified: 0,
            gossip_rejected: 0,
            authentication_cache_hits: 0,
            projection_error: None,
            admission: admission::AdmissionState::default(),
            history: history::ReceiptHistory::default(),
            uca_queries: native_query::UcaQueries::default(),
            archive_queries: native_query::ArchiveQueries::default(),
            state_node_queries: native_query::StateNodeQueries::default(),
            application_selection: None,
            prefer_application: true,
            registrations,
        })
    }

    fn poll_consensus(&mut self, now: Instant) -> Result<()> {
        if let Some(reference) = self.node.controller.take_application_hint() {
            let Message::ApplicationBodyReference {
                context,
                body_id,
                transactions,
            } = reference.as_ref()
            else {
                unreachable!()
            };
            // A missing row or budget mismatch leaves ordinary RequestBody intact.
            let mut size = 0usize;
            let mut seen = BTreeSet::new();
            let mut originals = Vec::new();
            let mut facts = Vec::new();
            for id in transactions {
                let Some(entry) = self.pending.get(id) else {
                    break;
                };
                let (AdmissionInput::Application(raw), Some(fact)) =
                    (&entry.input, entry.admitted.as_ref())
                else {
                    break;
                };
                size = size.saturating_add(raw.len());
                if !seen.insert(id) || size > self.node.controller.application_reference_budget() {
                    break;
                }
                originals.push(raw.clone());
                facts.push(fact);
            }
            if originals.len() == transactions.len() {
                let body = Arc::new(Message::Body {
                    context: *context,
                    raw_transactions: originals,
                });
                self.node.controller.resolve_application_hint(
                    &body,
                    *body_id,
                    &self.node.pipeline,
                    &facts,
                );
            }
        }
        if let Some((source, reference)) = self.node.controller.take_asset_body_reference()? {
            let Message::AssetBodyReference { transactions, .. } = reference.as_ref() else {
                unreachable!("typed asset reference handoff");
            };
            let batch = self.retained_uca_reference(transactions)?;
            self.node.controller.resolve_asset_body_reference(
                source,
                &reference,
                batch,
                &self.node.pipeline,
            )?;
        }
        // A future body received on the preceding turn is still in the original
        // bounded Lookahead. Rebind complete pool-owned signed rows before its
        // authentication request is submitted; missing rows keep strict verification.
        if let Some(message) = self.node.controller.remote_successor_authentication_input() {
            if let Some(admitted) = admitted_for_body(&message, &self.pending)? {
                self.node.controller.reuse_remote_successor_admitted(
                    &message,
                    &self.node.pipeline,
                    &admitted,
                )?;
            }
        }
        let parent = self.node.controller.parent();
        let ready = self.indexed_height == parent.height
            && (!self.pending.is_empty() || self.registrations.verified_at(parent));
        self.node.controller.progress.observe_resident_demand(ready);
        let before = self.node.controller.round();
        let source = self.node.controller.context();
        let pending = &self.pending;
        self.node
            .controller
            .bind_local_grants(&self.node.pipeline, |rows| {
                admission::exact_application_rows(rows, pending)
            });
        self.node.poll(now)?;
        // Only the journal ACK moves this cursor. Do not discard the signed
        // pool rows or clear an in-flight delivery on a proposer change.
        if self.node.controller.parent() != parent {
            self.advance_application_selection(source, before);
        } else if self.node.controller.round() > before {
            self.application_selection = None;
            self.offer = None;
            self.offered = None;
            self.repair_application_leader()?;
        }
        Ok(())
    }

    pub fn poll(&mut self, now: Instant) -> Result<()> {
        let _span = crate::native_pipeline::profile::span(
            crate::native_pipeline::profile::Phase::Lifecycle,
        );
        self.poll_consensus(now)?;
        // An exact-ACK hint need not wait for the local receipt index. All
        // ordinary pool reads and new selections still require that index.
        let promoting = self.projection_error.is_none()
            && !self.node.controller.is_recovering()
            && self.poll_application_promotion();
        if self.projection_error.is_none() {
            let _span = crate::native_pipeline::profile::span(
                crate::native_pipeline::profile::Phase::Projection,
            );
            if let Err(error) = self.poll_projection() {
                self.projection_error = Some(format!("{error:#}"));
            }
        }
        #[cfg(feature = "iroh-transport")]
        if self.projection_error.is_none()
            && !self.node.controller.is_recovering()
            && self.node.v14_node_startup == Some(super::node_admission::V14NodeStartup::Bootstrap)
            && self.node.v14_device_authority.is_none()
        {
            if let Some((address, identity)) = self.registrations.own_enrollment.take() {
                let selector = novovm_protocol::uca_application::ApplicationGrantSelectorV1::novonet_self_device(
                    self.node.template.chain_id, self.node.template.genesis_config_commitment,
                    identity, self.node.transport_identity.public_key(),
                );
                self.node.v14_device_authority =
                    Some(super::node_admission::V14DeviceAuthority::enrolled(
                        address,
                        selector,
                        self.node.controller.parent(),
                        &self.node.pipeline,
                    )?);
            }
        }
        // Projection/consensus retain first use of the bounded I/O owner.
        // Optional historical queries must not stall current-height selection.
        self.history.poll(&self.node.pipeline);
        self.poll_admission()?;
        if !self.application_journal.restoring
            && self.application_journal.dirty
            && self.admission.application_idle()
        {
            self.checkpoint_applications()?;
        }
        self.poll_native_query(now)?;
        {
            let _span = crate::native_pipeline::profile::span(
                crate::native_pipeline::profile::Phase::Gossip,
            );
            self.poll_gossip()?;
            self.poll_pending_asset_pull(now)?;
        }
        if self.projection_error.is_some() || self.node.controller.is_recovering() {
            self.record_selection_gate(
                if self.projection_error.is_some() {
                    "projection_error"
                } else {
                    "recovering"
                },
                None,
                0,
                None,
                None,
            );
            return Ok(());
        }
        // The durable parent receipt overlay is meaningful only on top of this
        // exact published projection. Neither it nor selection mutates nonces.
        if self.indexed_height != self.node.controller.parent().height {
            self.record_selection_gate("projection_pending", None, 0, None, None);
            return Ok(());
        }
        if promoting || self.poll_registration(now)? || self.poll_application_selection()? {
            return Ok(());
        }
        // Followers already serviced admission, gossip and the controller.
        // Avoid scanning every grant for an asset nonce on each tick. Preserve
        // the original owner for outstanding reads and prepared asset offers.
        if application::skip_nonce_selection(
            self.pending.len(),
            self.application_rows,
            self.nonces.has_pending_reads(),
            self.offer
                .as_ref()
                .is_some_and(|offer| !matches!(offer.message.as_ref(), Message::Body { .. })),
        ) {
            return Ok(());
        }
        let awaiting_admission = self.incoming.is_some()
            || self.is_uca() && self.admission.has_pending_native_admission();
        // V3 retains its whole-source preference. Asset admission can overlap
        // selection of an already authenticated FULL candidate below; a later
        // source's authority capture cannot hold that older work hostage.
        if awaiting_admission && !self.ingress_batch_boundary && !self.is_uca() {
            // Strict admission gates selection, not completion of a previously
            // prepared window's read-only I/O. Otherwise every eight nonce
            // reads wait for another whole body to finish authentication.
            // Read ONLY the published parent here: even a private lookahead's
            // nonce override is not published by this prefetch. Selection below
            // still supplies its exact successor overlay and whole-body gate.
            if self.nonce_window.is_some() && self.nonces.has_pending_reads() {
                self.poll_window_nonces(&BTreeMap::new())?;
            }
            return Ok(());
        }
        let _span = crate::native_pipeline::profile::span(
            crate::native_pipeline::profile::Phase::NativeSelection,
        );
        let current_height = self.node.controller.context().height;
        // Independently authenticated local input may be executed while the
        // leader prepares its proposal. This is the SAME exact-parent body
        // owner, not permission to propose/vote or publish. Select at most one
        // local body per position; then leave the existing successor opportunity
        // available to the next leader. A promoted successor is never duplicated.
        let current_unselected = self.offered.is_none_or(|position| {
            position.height < current_height
                || position.height == current_height
                    && position.round != self.node.controller.round()
        });
        let may_select_current = self.node.controller.is_local_leader()?
            || (current_unselected
                && !proposal_time::enabled(&self.node.business_context(current_height)));
        // The activation parent must be canonical. The speculative asset path
        // still uses the original pinned profile, so defer V5 to current-height selection.
        let upgraded_successor = self
            .node
            .pipeline
            .business_schedule
            .as_ref()
            .is_some_and(|schedule| schedule.is_active_at(current_height.saturating_add(1)));
        if upgraded_successor && !may_select_current {
            return Ok(());
        }
        let successor = if upgraded_successor
            || (may_select_current && !self.node.controller.has_successor_target(current_height))
        {
            None
        } else {
            // Reuse one bounded lookahead within the existing body owner.
            // No duplicate body or repeated nonce projection while it runs.
            // UCA uses its typed body and the original candidate's complete
            // persisted state root. The local receipt nonce hint ONLY selects
            // rows; it is not an authority/budget snapshot. Bind/capture still
            // checks all grants, balances, fees and nonce at that exact root,
            // and promotion still requires the original parent journal ACK.
            let Some(next_height) = current_height.checked_add(1) else {
                self.record_selection_gate("height_exhausted", None, 0, None, None);
                return Ok(());
            };
            if self.node.controller.has_successor_target(next_height) {
                self.record_selection_gate("successor_target_exists", None, 0, None, None);
                return Ok(());
            }
            let Some(selection) = self.node.controller.successor_selection()? else {
                self.record_selection_gate("successor_unavailable", None, 0, None, None);
                return Ok(());
            };
            Some(selection)
        };
        let parent = successor
            .as_ref()
            .map_or_else(|| self.node.controller.parent(), |s| s.parent);
        let position = Position {
            height: parent
                .height
                .checked_add(1)
                .context("candidate height exhausted")?,
            round: successor
                .as_ref()
                .map_or_else(|| self.node.controller.round(), |_| 0),
            parent,
            source: successor.as_ref().map(|s| (s.source, s.source_round)),
        };
        if self.offered == Some(position) {
            self.record_selection_gate("position_offered", Some(position), 0, None, None);
            return Ok(());
        }
        if self
            .offer
            .as_ref()
            .is_none_or(|old| old.position != position)
        {
            let empty_next = BTreeMap::new();
            let next = successor
                .as_ref()
                .map_or(&empty_next, |s| s.nonce_after.as_ref());
            if self.is_uca() {
                if let Some(wait) = self.selection_wait {
                    if wait.matches(position, self.selection_stamp(awaiting_admission)) {
                        // A retained wait never suppresses the original I/O
                        // owner's completion/progress handling.
                        if self.nonces.has_pending_reads() {
                            self.poll_window_nonces(next)?;
                        }
                        if wait.matches(position, self.selection_stamp(awaiting_admission)) {
                            self.record_selection_gate(
                                match wait.reason {
                                    SelectionWaitReason::SourceBoundary => {
                                        "source_boundary_pending"
                                    }
                                    SelectionWaitReason::NoReady => "no_ordered_rows",
                                },
                                Some(position),
                                wait.selected,
                                Some(false),
                                None,
                            );
                            return Ok(());
                        }
                    }
                    self.selection_wait = None;
                    self.nonce_window = None;
                }
            }
            let mut known_empty = None;
            if self
                .nonce_window
                .as_ref()
                .is_none_or(|(old, _)| *old != position)
            {
                let window = if self.is_uca() {
                    let (window, no_ready) = asset_nonce_selection_window(
                        &self.order,
                        &self.pending,
                        &self.nonces.values,
                        next,
                        self.nonce_scan,
                        self.batch_size,
                    );
                    if no_ready {
                        known_empty = Some((self.pool_revision, self.nonces.revision()));
                    }
                    window
                } else {
                    nonce_selection_window(&self.order, self.nonce_scan, self.batch_size)
                };
                self.nonce_window = Some((position, window));
            }
            // Keep this bounded candidate window while the original I/O owner
            // resolves its exact-parent nonces. Eight read slots are an I/O
            // budget, not a smaller consensus/transaction batch size.
            self.poll_window_nonces(next)?;
            let window = &self.nonce_window.as_ref().expect("nonce window").1;
            let Some((selected, budget_full)) = select_prepared_nonce_window(
                window,
                &self.pending,
                &self.nonces.values,
                next,
                self.batch_size,
            ) else {
                self.record_selection_gate(
                    "nonce_pending",
                    Some(position),
                    0,
                    None,
                    successor
                        .as_ref()
                        .map(|selection| selection.nonce_after.as_ref()),
                );
                return Ok(());
            };
            let window_len = window.len();
            if self.is_uca()
                && should_expand_asset_nonce_window(
                    &self.order,
                    &self.pending,
                    window_len,
                    self.batch_size,
                    budget_full,
                )
            {
                // All reads for the old window are complete. Include newly
                // admitted suffix rows before releasing a whole-body turn.
                self.record_selection_gate(
                    "window_expand",
                    Some(position),
                    selected.len(),
                    Some(budget_full),
                    None,
                );
                self.nonce_window = None;
                return Ok(());
            }
            if awaiting_admission
                && !self.ingress_batch_boundary
                && !budget_full
                && !selected.is_empty()
            {
                // Do not turn a partially authenticated finite source into a
                // small block. Only completed, ordered
                // pool rows count toward fullness, never raw pending count.
                self.record_selection_gate(
                    "source_boundary_pending",
                    Some(position),
                    selected.len(),
                    Some(budget_full),
                    None,
                );
                if self.is_uca() {
                    self.selection_wait = Some(SelectionWait {
                        position,
                        stamp: self.selection_stamp(awaiting_admission),
                        reason: SelectionWaitReason::SourceBoundary,
                        selected: selected.len(),
                    });
                }
                return Ok(());
            }
            // Once per prepared window, not once per eight I/O completions.
            // Selection already skips stale nonces; no unknown/read-wait turn
            // needs a pool-wide cleanup. Publication retains its own cleanup.
            self.retire_stale_pending();
            if selected.is_empty() {
                self.record_selection_gate(
                    "no_ordered_rows",
                    Some(position),
                    0,
                    Some(budget_full),
                    None,
                );
                self.ingress_batch_boundary = false;
                if self.is_uca()
                    && known_empty == Some((self.pool_revision, self.nonces.revision()))
                {
                    self.selection_wait = Some(SelectionWait {
                        position,
                        stamp: self.selection_stamp(awaiting_admission),
                        reason: SelectionWaitReason::NoReady,
                        selected: 0,
                    });
                    self.prefer_application = true;
                    self.poll_application_selection()?;
                    return Ok(());
                }
                // All required reads are known: these are actual gaps/stale
                // entries, not temporary I/O. Try another finite window next
                // turn rather than allowing the prefix to starve ready work.
                self.nonce_scan =
                    advance_nonce_window(self.nonce_scan, window_len, self.order.len());
                self.nonce_window = None;
                // A real asset nonce gap is not permission to starve grants.
                // Keep the original fair asset scan progress before yielding.
                self.prefer_application = true;
                self.poll_application_selection()?;
                return Ok(());
            }
            let Some(context) = self.proposal_context(position)? else {
                return Ok(());
            };
            let body = if self.is_uca() {
                Message::AssetBody {
                    context,
                    batch: self.selected_uca_batch(&selected)?,
                }
            } else {
                Message::ApflBody {
                    context,
                    batch: selected_apfl_batch(&selected, &self.pending, self.batch_size)?,
                }
            };
            if crate::native_pipeline::profile::asset_enabled() {
                if let Message::AssetBody { batch, .. } = &body {
                    crate::native_pipeline::profile::asset_event(
                        "selection_body_prepared",
                        position.height,
                        || {
                            json!({"source_ref": Arc::as_ptr(batch) as usize,
                                "rows": selected.len(), "round": position.round,
                                "parent_height": parent.height,
                                "parent_state_root": hex(&parent.state_root),
                                "ordered_ids": crate::native_pipeline::profile::asset_ids(&selected),
                                "budget_full": budget_full,
                                "successor": position.source.is_some()})
                        },
                    );
                    for hash in &selected {
                        if !crate::native_pipeline::profile::asset_track(hash) {
                            continue;
                        }
                        if let Some(entry) = self.pending.get(hash) {
                            if let AdmissionInput::Uca { batch, index } = &entry.input {
                                crate::native_pipeline::profile::asset_event(
                                    "selection_row",
                                    position.height,
                                    || {
                                        json!({"source_ref": Arc::as_ptr(batch) as usize,
                                        "index": index, "tx": hex(hash),
                                        "parent_state_root": hex(&parent.state_root)})
                                    },
                                );
                            }
                        }
                    }
                }
            }
            self.offer = Some(LocalOffer {
                position,
                message: Arc::new(body),
                hashes: selected,
            });
        }
        let message = &self.offer.as_ref().expect("prepared native body").message;
        let admitted = admitted_for_body(message, &self.pending)?;
        let accepted =
            match (&successor, admitted) {
                (Some(selection), Some(admitted)) => self
                    .node
                    .controller
                    .offer_successor_admitted(message, selection, &self.node.pipeline, &admitted)?,
                (None, Some(admitted)) => {
                    self.node
                        .controller
                        .offer_admitted(message, &admitted, &self.node.pipeline)?
                }
                (Some(selection), None) => {
                    self.node
                        .controller
                        .offer_successor(message, selection, &self.node.pipeline)?
                }
                (None, None) => self.node.controller.offer(message)?,
            };
        if accepted {
            self.prefer_application = true;
            self.offered = Some(position);
            // Consume the whole-source opportunity only after the original
            // body owner accepts it. Parent projection, nonce I/O and owner
            // backpressure above must not erase an unserved opportunity.
            self.ingress_batch_boundary = false;
        }
        self.record_selection_gate(
            if accepted {
                "body_owner_accepted"
            } else {
                "body_owner_backpressure"
            },
            Some(position),
            match self.offer.as_ref().map(|offer| offer.message.as_ref()) {
                Some(Message::AssetBody { batch, .. }) => batch.len(),
                _ => 0,
            },
            None,
            None,
        );
        Ok(())
    }

    fn record_selection_gate(
        &mut self,
        reason: &'static str,
        position: Option<Position>,
        selected: usize,
        budget_full: Option<bool>,
        nonce_after: Option<&BTreeMap<Hash, u64>>,
    ) {
        if !self.is_uca() {
            return;
        }
        let position = position.unwrap_or(Position {
            height: self.node.controller.context().height,
            round: self.node.controller.round(),
            parent: self.node.controller.parent(),
            source: None,
        });
        let state = SelectionDiagnostic {
            reason,
            position,
            indexed_height: self.indexed_height,
            window_len: self.nonce_window.as_ref().map_or(0, |(_, rows)| rows.len()),
            selected,
            budget_full,
            boundary: self.ingress_batch_boundary,
            awaiting_admission: self.incoming.is_some()
                || self.admission.has_pending_native_admission(),
            pending: self.pending.len(),
        };
        if self.selection_diagnostic == Some(state) {
            return;
        }
        self.selection_diagnostic = Some(state);
        if !crate::native_pipeline::profile::asset_enabled() {
            return;
        }
        // Only a changed, enabled nonce-wait observation may inspect this
        // existing bounded window. Do not recreate ordered selection or infer
        // later rows' expected nonce from an unadvanced parent nonce.
        let first_unknown = (reason == "nonce_pending")
            .then(|| {
                self.nonce_window.as_ref().and_then(|(_, window)| {
                    window.iter().find_map(|hash| {
                        let entry = self.pending.get(hash)?;
                        let (signer, _) = entry.asset_position()?;
                        (!self.nonces.values.contains_key(&signer)
                            && !nonce_after.is_some_and(|next| next.contains_key(&signer)))
                        .then_some(*hash)
                    })
                })
            })
            .flatten();
        crate::native_pipeline::profile::asset_event("selection_gate", position.height, || {
            json!({"reason": reason, "round": position.round,
                "parent_height": position.parent.height,
                "parent_state_root": hex(&position.parent.state_root),
                "parent_block_hash": hex(&position.parent.block_hash),
                "parent_state_version": position.parent.state_version,
                "successor": position.source.is_some(),
                "indexed_height": state.indexed_height,
                "window_len": state.window_len,
                "window_first_tx": self.nonce_window.as_ref().and_then(|(_, rows)| rows.front()).map(|hash| hex(hash)),
                "nonce_scan": self.nonce_scan, "selected": selected,
                "budget_full": budget_full, "boundary": state.boundary,
                "awaiting_admission": state.awaiting_admission, "pending": state.pending,
                "first_unknown_nonce_tx": first_unknown.as_ref().map(|hash| hex(hash))})
        });
    }

    fn poll_projection(&mut self) -> Result<()> {
        let Some(head) = self.node.controller.head() else {
            return Ok(());
        };
        if self.indexed_height >= head.height {
            return Ok(());
        }
        // Only the next exact, locally acknowledged published head is eligible.
        // Never abandon an in-flight archive read (including its error) for a
        // cache hit. Cold/history/missed-slot paths retain the full validator.
        let packet =
            if self.archive.is_none() && self.indexed_height.checked_add(1) == Some(head.height) {
                self.node.controller.published_packet(head)
            } else {
                None
            };
        if let Some(packet) = packet {
            if let Some(rows) = packet.application_projection().cloned() {
                ensure!(
                    rows.len() == packet.transaction_count() && !rows.is_empty(),
                    "published application projection count mismatch"
                );
                self.project_application(head, rows.iter().map(|row| Ok(row.receipt.clone())))?;
                #[cfg(feature = "consensus-qualification")]
                self.record_application_hint(head.height, rows.iter().map(|row| row.raw_hash));
                self.finish_projection(head, true);
                return Ok(());
            }
        }
        // Registration and asset packets can share NUAP's activation profile.
        // Keep their original reader when the typed application view is absent.
        let warm = packet.is_some()
            && !self.b2_active()
            && !crate::native_pipeline::business::nov_privacy::note_state::is_payment_profile(
                &self.node.business_context(head.height),
            )
            && !application::is_application_context(&self.node.business_context(head.height));
        if !warm && self.archive.is_none() {
            self.archive = Some(ArchiveRead::new(
                self.indexed_height + 1,
                head,
                self.node.controller.context(),
                self.node.validators.clone(),
            )?);
        }
        let block = if warm {
            None
        } else {
            let Some(block) = self.archive.as_mut().unwrap().poll(&self.node.pipeline)? else {
                return Ok(());
            };
            Some(block.context("decided block missing during RPC projection")?)
        };
        let point = block.as_ref().map_or(head, |block| block.point());
        // Private receipt digests live in the verified archive. They carry no
        // public account nonce and cannot be decoded as public transfers.
        if block.as_ref().is_some_and(|b| {
            crate::native_pipeline::business::nov_privacy::note_state::is_payment_profile(
                b.stored().context(),
            )
        }) {
            self.finish_projection(point, false);
            return Ok(());
        }
        if let Some(block) = block
            .as_ref()
            .filter(|block| block.stored().is_registration())
        {
            self.registrations.publish(block.stored(), point)?;
            self.finish_projection(point, false);
            return Ok(());
        }
        if let Some(block) = block
            .as_ref()
            .filter(|block| block.stored().is_application_grant())
        {
            let stored = block.stored();
            self.project_application(
                point,
                (0..stored.receipt_bytes().len()).map(|index| stored.application_receipt(index)),
            )?;
            #[cfg(feature = "consensus-qualification")]
            {
                use sha2::{Digest, Sha256};
                self.record_application_hint(
                    point.height,
                    stored
                        .raw_transactions()
                        .iter()
                        .map(|row| Sha256::digest(row).into()),
                );
            }
            self.finish_projection(point, false);
            return Ok(());
        }
        let count = match &block {
            Some(block) => block.stored().receipt_bytes().len(),
            None => self
                .node
                .controller
                .published_packet(head)
                .context("published projection lost exact head")?
                .receipt_projection()
                .len(),
        };
        self.nonces.begin_published_parent(point);
        for index in 0..count {
            // Copy one fixed-size view, not a full packet/document/vector. No
            // business recomputation, persistence or signing capability here.
            let receipt = match &block {
                Some(block) => {
                    let receipt = block.stored().receipt_view(index)?;
                    ReceiptProjection {
                        tx_hash: receipt.tx_hash,
                        signer_identity: receipt.signer_identity,
                        nonce_after: receipt.nonce_after,
                        success: receipt.success,
                        charged_fee: receipt
                            .charged_fee
                            .parse()
                            .context("invalid archived fee width")?,
                    }
                }
                None => self
                    .node
                    .controller
                    .published_packet(head)
                    .context("published projection lost exact head")?
                    .receipt_projection()[index],
            };
            self.nonces
                .published(receipt.signer_identity, receipt.nonce_after);
            if let Some(entry) = self.pending.remove(&receipt.tx_hash) {
                self.pool_revision = self.pool_revision.wrapping_add(1);
                self.gossip_repair.remove(entry.gossip_missing);
                self.pending_bytes -= entry.canonical_len;
                self.pending_retention
                    .release(&entry.input, entry.retained_metadata_bytes());
                if let Some(position) = entry.asset_position() {
                    self.reservations.remove(&position);
                }
            }
            let hash = receipt.tx_hash;
            self.receipts.insert(
                hash,
                ReceiptState::Finalized {
                    success: receipt.success,
                    nonce_after: receipt.nonce_after,
                    charged_fee: receipt.charged_fee,
                    height: point.height,
                    block_hash: point.block_hash,
                },
            );
            self.recent.push_back(hash);
            self.trim_recent_receipts();
        }
        // Conflicting same-nonce input is not reported as an executed failure.
        self.retire_stale_pending();
        self.finish_projection(point, warm);
        Ok(())
    }

    fn project_application(
        &mut self,
        point: ParentPoint,
        receipts: impl Iterator<
            Item = Result<novovm_protocol::uca_application::ApplicationGrantReceiptV1>,
        >,
    ) -> Result<()> {
        let before = self.pending.len();
        for receipt in receipts {
            let receipt = receipt?;
            self.detach_application_pending(receipt.command_id);
            self.record_application_status(
                receipt.command_id,
                application::finalized_status(receipt, point),
            );
        }
        // No admission or gossip interleaves within this projection.
        let receipts = &self.application_receipts;
        self.node.controller.retire_finalized_gossip(|id| {
            matches!(
                receipts.get(id),
                Some(ApplicationCommandStatusV1::Finalized { .. })
            )
        })?;
        if self.pending.len() != before {
            self.retain_pending_order();
        }
        Ok(())
    }

    #[cfg(feature = "consensus-qualification")]
    fn record_application_hint(&self, height: u64, hashes: impl Iterator<Item = Hash>) {
        if novovm_protocol::nov_network::ISOLATED_V4 {
            return;
        }
        if let Some(grant) = self.node.qualification_body_read.as_ref() {
            if let Err(error) = record_order_hint(grant, height, hashes) {
                eprintln!("local NUAP order hint unavailable: {error}");
            }
        }
    }

    fn finish_projection(&mut self, point: ParentPoint, warm: bool) {
        self.indexed_height = point.height;
        crate::native_pipeline::profile::critical_projection_visible(
            point.height,
            point.block_hash,
        );
        if warm {
            self.warm_projection_blocks = self.warm_projection_blocks.saturating_add(1);
        } else {
            self.archive_projection_blocks = self.archive_projection_blocks.saturating_add(1);
        }
        self.archive = None;
    }

    fn poll_window_nonces(&mut self, successor: &BTreeMap<Hash, u64>) -> Result<()> {
        let parent = self.node.controller.parent();
        let pipeline = &self.node.pipeline;
        let pending = &self.pending;
        let subjects = self
            .nonce_window
            .as_ref()
            .expect("prepared nonce window")
            .1
            .iter()
            .filter_map(|hash| {
                pending
                    .get(hash)?
                    .asset_position()
                    .map(|(signer, _)| signer)
            })
            .filter(|subject| !successor.contains_key(subject));
        let progressed = self.nonces.poll(parent, subjects, |root, subject| {
            pipeline.try_read_value(root, nonce_key(&subject))
        })?;
        self.admission.made_progress |= progressed;
        // No pool-wide work here: a 1,024-subject cold window may need 128
        // eight-ticket completion turns. Its prepared selection/publication
        // boundaries, not each I/O tick, retire stale pending work.
        Ok(())
    }

    fn selection_stamp(&self, awaiting_admission: bool) -> SelectionStamp {
        SelectionStamp {
            pool_revision: self.pool_revision,
            nonce_revision: self.nonces.revision(),
            boundary: self.ingress_batch_boundary,
            awaiting_admission,
        }
    }

    fn retire_stale_pending(&mut self) {
        let stale: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(hash, entry)| {
                let (signer, nonce) = entry.asset_position()?;
                self.nonces
                    .get(&signer)
                    .is_some_and(|known| nonce < *known)
                    .then_some(*hash)
            })
            .collect();
        for hash in stale {
            let entry = self.pending.remove(&hash).expect("stale entry");
            self.pool_revision = self.pool_revision.wrapping_add(1);
            self.gossip_repair.remove(entry.gossip_missing);
            self.pending_bytes -= entry.canonical_len;
            self.pending_retention
                .release(&entry.input, entry.retained_metadata_bytes());
            if let Some(position) = entry.asset_position() {
                self.reservations.remove(&position);
            }
            self.receipts.insert(hash, ReceiptState::RejectedNonce);
            self.recent.push_back(hash);
        }
        self.trim_recent_receipts();
        self.retain_pending_order();
    }

    fn retain_pending_order(&mut self) {
        self.order.retain(|hash| self.pending.contains_key(hash));
        self.gossip_order
            .retain(|hash| self.pending.contains_key(hash));
        self.gossip_queued
            .retain(|hash| self.pending.contains_key(hash));
    }

    fn admit_checked(
        &mut self,
        input: crate::native_pipeline::pipeline::AdmissionInput,
        admitted: AdmittedTransfer,
        broadcast: bool,
    ) -> Result<Hash> {
        let _ = (input, admitted, broadcast);
        anyhow::bail!("direct NOV admission retired")
    }

    fn queue_gossip(&mut self, hash: Hash) {
        if self.gossip_queued.insert(hash) {
            self.gossip_order.push_back(hash);
        }
    }

    fn pending_status(&self, hash: Hash) -> Value {
        if let Some(Pending {
            position: PendingPosition::Application(position),
            ..
        }) = self.pending.get(&hash)
        {
            return json!({"tx_hash":hex(&hash),"state":"received_application",
                "admission_durable":self.application_journal.durable(&hash),
                "signature_verified":true,"finalized":false,"proof_verified":false,
                "grant_id":hex(&position.grant_id),"expected_revision":position.expected_revision});
        }
        json!({"tx_hash":hex(&hash),"state":"received","signature_verified":true,
            "admission_durable":false,"nonce_checked_at_execution":true,
            "nonce_projection_height":self.indexed_height,
            "executed":false,"finalized":false,"proof_verified":false})
    }

    #[cfg(test)]
    pub(in crate::native_pipeline::service) fn registration_load_counts(&self) -> [usize; 2] {
        self.registrations.load_counts
    }

    #[cfg(test)]
    pub(in crate::native_pipeline::service) fn start_registration_load_trace(
        &mut self,
        now: Instant,
    ) {
        self.registrations.load_trace.start(now);
    }

    #[cfg(test)]
    pub(in crate::native_pipeline::service) fn registration_load_milestones(
        &self,
    ) -> [Option<(u64, u64, u64)>; 4] {
        self.registrations.load_trace.milestones()
    }

    #[cfg(test)]
    pub(in crate::native_pipeline::service) fn registration_intake_bytes(&self) -> usize {
        self.registrations.capacity_bytes()
    }

    #[cfg(test)]
    pub(in crate::native_pipeline::service) fn registration_load_max_group_rows(&self) -> usize {
        self.registrations.load_trace.max_group_rows
    }

    pub fn status(&self) -> Value {
        serde_json::to_value(self.status_snapshot()).expect("status snapshots contain JSON fields")
    }

    pub fn status_snapshot(&self) -> impl serde::Serialize + Send + use<> {
        let core = &self.node.controller;
        let (strict_verified_rows, reused_rows) = self.node.pipeline.signature_counts();
        let backend = match self.node.pipeline.execution_backend() {
            crate::native_pipeline::pipeline::ExecutionBackend::CpuCallbacks => {
                "aoem_semantic_v2_cpu_callbacks"
            }
            crate::native_pipeline::pipeline::ExecutionBackend::AoemIntegerV7 => {
                "aoem_integer_complete_effect_composition"
            }
        };
        let (asset_prepared_at_startup, asset_startup_us) = self.node.pipeline.signature_startup();
        let costs = novovm_network::novorudp::diagnostics::native_io_cost_report_snapshot();
        let assets = crate::native_pipeline::profile::asset_enabled();
        let [auth, started, before_parent, promoted, discarded] = core.successor_metrics();
        StatusSections {
            base: record! {profile: self.node.profile.clone(),experimental: true,
            core: "novovm-node/native_pipeline -> novovm-exec/resident -> AOEM",
            transport: "native_novorudp_apfl",consensus: "novovm-consensus/round_bft/journal",
            chain_id: self.node.template.chain_id,head: core.head(),
            current_height: core.context().height,round: core.round(),
            scheduled_proposer: self.node.validators.leader(core.context().height,core.round()).ok().map(|h|hex(&h)),
            local_proposer: core.is_local_leader().ok(),recovery_in_progress: core.is_recovering(),
            pending: self.pending.len(),pending_bytes: self.pending_bytes,
            rpc_indexed_height: self.indexed_height,projection_error: self.projection_error.clone(),
            bootstrap_limited: self.node.bootstrap_limited(),
            warm_projection_blocks: self.warm_projection_blocks,
            archive_projection_blocks: self.archive_projection_blocks,
            executed_batches: core.executed(),durable_decisions: core.head().map_or(0,|h|h.height),
            execution_failures: core.rejected_execution(),execution_backend: backend,
            execution_integer_rows_total: core.integer_execution().0,
            execution_integer_plans_total: core.integer_execution().1,
            execution_apfl_view_transactions_total: core.apfl_execution_rows(),
            requested_bodies: core.requested_bodies,served_bodies: core.served_bodies,
            native_pending_deliveries: core.pending_deliveries(),native_rejected_messages: core.rejected_messages,
            native_expired_sends: core.expired_sends,
            successor_overlap_active: true,business_proof_required: false,business_proof_verified: false,
            mempool_gossip: true,gossip_delivery: "bounded_native_custody_not_durable_admission",
            gossip_repair: self.gossip_repair.status_snapshot(),gossip_verified_inputs: self.gossip_verified,
            gossip_rejected_inputs: self.gossip_rejected,authentication_cache_hits: self.authentication_cache_hits,
            rpc_authentication: self.admission.status_snapshot(),pending_survives_restart: false,
            nuap_recovery_active: self.application_journal.restoring,
            nuap_recovery_queued: self.application_journal.replay.len(),
            receipt_query_scope: "recent 65536 entries or explicit verified archive height",
            historical_receipt_queries: self.history.len(),
                pending_retained_payload_bytes: self.pending_retention.bytes - self.pending_retention.metadata_bytes,
                pending_retained_authentication_bytes: self.pending_retention.metadata_bytes,
                pending_retained_total_bytes: self.pending_retention.bytes,
                pending_retained_apfl_owners: self.pending_retention.owners.len(),
                signature_work: record! {strict_verified_rows: strict_verified_rows,
            reused_rows: reused_rows,uca_batch_calls: self.node.pipeline.signature_batch_calls(),
            asset_prepared_at_startup: asset_prepared_at_startup,asset_startup_us: asset_startup_us,
            scope: "local successful strict rows and prepare-consumed reused rows; UCA business batch calls include failures but exclude KAT; not unique transactions, nonce admission or finality"},
                stage_profile: crate::native_pipeline::profile::report_snapshot(),
                consensus_diagnostic: core.consensus_diagnostic(Instant::now()),
                startup_nil_precommit: self.startup_nil_precommit.clone(),
            },
            native_network_probe: core.network_probe_snapshot(),
            native_delivery_traffic: costs
                .as_ref()
                .map(|_| crate::native_pipeline::profile::traffic::report_snapshot()),
            native_io_costs: costs,
            native_send_polls: assets.then(|| core.send_poll_evidence()),
            native_receive_totals: assets.then(|| core.receive_totals()),
            native_receiver_queue: assets.then(|| {
                novovm_network::snapshot_network_runtime_receiver_queue_v1(
                    self.node.template.chain_id,
                )
            }),
            tail: record! {
                archive_work: record! {
            reads_started: core.archive_reads_started,
            verified_material_reused: core.archive_cache_reused,
            scope: "original archive read starts and same-context verified reply reuse; per-peer delivery remains independent, not wire completion"},
                successor: record! {authentication_started: auth,execution_started: started,
            completed_before_parent: before_parent,promoted: promoted,discarded: discarded,
            early_body_enqueued_peer_obligations: core.successor_body_enqueued,
            early_body_enqueued_bytes: core.successor_body_bytes,
            scope: "same local-or-remote successor owner; early body counters are logical peer enqueue obligations/bytes, not wire delivery or retransmission"},
                application_body_references: record! {
                    enqueued: core.application_references_sent,
                    received: core.application_references_received,
                    exact_body_reused: core.application_references_reused,
                },
                asset_body_references: record! {
            received: core.body_references_received,
            exact_body_reused: core.body_references_reused,
            full_body_requests_enqueued: core.body_reference_full_requests,
            scope: "original body lane and pool; logical reuse/request counts, not finality or actual wire bytes"},
            },
        }
    }

    pub fn handle(&mut self, request: Value) -> Value {
        if let Value::Array(requests) = request {
            if requests.is_empty()
                || requests.len() > 1024
                || requests.iter().any(|value| !value.is_object())
            {
                return error(Value::Null, "JSON-RPC batch count exceeds bound");
            }
            return Value::Array(
                requests
                    .into_iter()
                    .map(|request| self.handle(request))
                    .collect(),
            );
        }
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let result = (|| -> Result<Value> {
            ensure!(
                request["jsonrpc"] == "2.0" && (id.is_null() || id.is_string() || id.is_number()),
                "invalid JSON-RPC request"
            );
            match request["method"].as_str() {
                Some("nov_chainStatus") => Ok(self.status()),
                Some("nov_sendRawTransaction") => {
                    anyhow::bail!("signed admission requires deferred resident RPC")
                }
                Some("nov_getTransactionStatus") => {
                    let (hash, height) = history::parse_lookup(&request)?;
                    if let Some(height) = height {
                        ensure!(
                            !self.node.controller.is_recovering(),
                            "historical receipt query unavailable during chain recovery"
                        );
                        let head = self.node.controller.head().context(
                            "historical receipt query requires a locally validated decided head",
                        )?;
                        return self.history.lookup(
                            hash,
                            height,
                            head,
                            self.node.controller.context(),
                            self.node.validators.clone(),
                        );
                    }
                    Ok(self.receipt_status_json(hash))
                }
                _ => anyhow::bail!("method not connected to resident profile; no legacy fallback"),
            }
        })();
        match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err(err) => error(id, &err.to_string()),
        }
    }
}

/// Exclude a proposed prefix using only exact already-verified pool bytes.
/// The canonical transaction hash deliberately omits the signature; hash
/// equality alone is NOT authentication. Unknown/altered/gapped input makes
/// lookahead unavailable, never changes finalized nonce or removes pending.
#[cfg(test)]
fn pending_body_prefix(
    body: &Message,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
) -> Result<Option<BTreeMap<Hash, u64>>> {
    match body {
        Message::Body {
            raw_transactions, ..
        } => pending_raw_prefix(raw_transactions, pending, nonces),
        Message::ApflBody { batch, .. } => pending_apfl_prefix(batch, pending, nonces),
        _ => Ok(None),
    }
}

#[cfg(test)]
fn pending_apfl_prefix(
    batch: &ApflTransferBatch,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
) -> Result<Option<BTreeMap<Hash, u64>>> {
    let mut next = BTreeMap::new();
    for index in 0..batch.len() {
        let row = batch.row(index)?;
        let hash = row.canonical_tx_hash()?;
        let Some(entry) = pending.get(&hash) else {
            return Ok(None);
        };
        if !entry.matches(row)? {
            return Ok(None);
        }
        let Some((signer, nonce)) = entry.asset_position() else {
            return Ok(None);
        };
        let expected = match next.entry(signer) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let Some(known) = nonces.get(entry.key()) else {
                    return Ok(None);
                };
                entry.insert(*known)
            }
        };
        if *expected != nonce {
            return Ok(None);
        }
        *expected = expected.checked_add(1).context("hint nonce overflow")?;
    }
    Ok(Some(next))
}

#[cfg(test)]
fn pending_raw_prefix(
    raw_transactions: &[Vec<u8>],
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
) -> Result<Option<BTreeMap<Hash, u64>>> {
    let mut next = BTreeMap::new();
    for raw in raw_transactions {
        if !advance_pending_raw(raw, &mut next, pending, nonces)? {
            return Ok(None);
        }
    }
    Ok(Some(next))
}

#[cfg(test)]
fn advance_pending_raw(
    raw: &[u8],
    next: &mut BTreeMap<Hash, u64>,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
) -> Result<bool> {
    let decoded = match decode_transfer_v3(raw, 1024) {
        Ok(value) => value,
        Err(_) => return Ok(false),
    };
    let hash = canonical_tx_hash(&decoded)?;
    let Some(entry) = pending.get(&hash) else {
        return Ok(false);
    };
    if !entry.matches(decoded.as_view())? {
        return Ok(false);
    }
    let Some((signer, nonce)) = entry.asset_position() else {
        return Ok(false);
    };
    let expected = match next.entry(signer) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::btree_map::Entry::Vacant(entry) => {
            let Some(known) = nonces.get(entry.key()) else {
                return Ok(false);
            };
            entry.insert(*known)
        }
    };
    if *expected != nonce {
        return Ok(false);
    }
    *expected = expected.checked_add(1).context("hint nonce overflow")?;
    Ok(true)
}

#[cfg(test)]
fn apfl_batch(raw: &[Vec<u8>], batch_size: usize) -> Result<Arc<ApflTransferBatch>> {
    Ok(Arc::new(ApflTransferBatch::from_raw(
        raw,
        ApflLimits {
            transactions: batch_size,
            transaction_bytes: 1024,
            body_bytes: super::body_byte_limit(batch_size),
        },
    )?))
}

fn retain_admitted_for_pool(
    input: &AdmissionInput,
    admitted: AdmittedTransfer,
) -> Result<Option<AdmittedTransfer>> {
    match input {
        AdmissionInput::Application(raw) => {
            let fact = admitted
                .checked_application()
                .context("application signature fact missing")?;
            fact.reattach(
                novovm_protocol::uca_application::SignedApplicationGrantV1::decode(raw)?,
            )?;
            Ok(Some(admitted))
        }
        AdmissionInput::Apfl { batch, index } => {
            // Value equality alone does not identify retained memory: a token
            // from another dictionary could pin uncharged source bytes.
            ensure!(
                admitted.matches_apfl_source(batch, *index),
                "admission capability/input source mismatch"
            );
            Ok(Some(admitted))
        }
        // Admission has already compared all signed input fields. Only the
        // original raw bytes remain in this pool; discard the decoded copy.
        AdmissionInput::Raw(_) => Ok(None),
        AdmissionInput::Uca { batch, index } => {
            ensure!(
                admitted.matches_uca_source(batch, *index),
                "UCA admission source mismatch"
            );
            Ok(Some(admitted))
        }
    }
}

/// Reuse only a complete ordered body whose original signed rows are still
/// retained by the pool. Canonical hashes omit signatures: every row AND its
/// capability must match before the lifecycle may use the branded route.
/// Rebinding to the new dictionary/owner belongs to the original pipeline.
fn admitted_for_body<'a>(
    message: &Message,
    pending: &'a BTreeMap<Hash, Pending>,
) -> Result<Option<Vec<&'a AdmittedTransfer>>> {
    if let Message::AssetBody { batch, .. } = message {
        use sha2::{Digest, Sha256};
        let mut admitted = Vec::with_capacity(batch.len());
        let mut seen = BTreeSet::new();
        for index in 0..batch.len() {
            let view = batch.view(index)?;
            let hash: Hash = Sha256::digest(view.signing_bytes()?).into();
            // A peer may repeat an otherwise valid pool row. It is not a
            // reusable batch: let original strict authentication reject it,
            // rather than propagate rebind's duplicate error out of RPC poll.
            if !seen.insert(hash) {
                return Ok(None);
            }
            let Some(entry) = pending.get(&hash) else {
                return Ok(None);
            };
            let AdmissionInput::Uca {
                batch: original,
                index: original_index,
            } = &entry.input
            else {
                return Ok(None);
            };
            let Some(checked) = entry.admitted.as_ref() else {
                return Ok(None);
            };
            // Intent hashes deliberately omit signatures. Match complete
            // signed bytes, including concrete accounts, before reusing this fact.
            if original.view(*original_index)? != view
                || !checked.matches_uca_source(original, *original_index)
            {
                return Ok(None);
            }
            admitted.push(checked);
        }
        return Ok(Some(admitted));
    }
    let Message::ApflBody { batch, .. } = message else {
        return Ok(None);
    };
    let mut admitted = Vec::with_capacity(batch.len());
    for index in 0..batch.len() {
        let row = batch.row(index)?;
        let hash = row.canonical_tx_hash()?;
        let Some(entry) = pending.get(&hash) else {
            return Ok(None);
        };
        if !matches!(&entry.input, AdmissionInput::Apfl { .. }) || !entry.matches(row)? {
            return Ok(None);
        }
        let Some(checked) = entry.admitted.as_ref() else {
            return Ok(None);
        };
        if checked.is_uca()
            || checked.checked_application().is_some()
            || checked.checked().transfer() != row
            || checked.checked().tx_hash() != hash
        {
            return Ok(None);
        }
        admitted.push(checked);
    }
    Ok(Some(admitted))
}

fn selected_apfl_batch(
    selected: &[Hash],
    pending: &BTreeMap<Hash, Pending>,
    batch_size: usize,
) -> Result<Arc<ApflTransferBatch>> {
    let views = selected
        .iter()
        .map(|hash| {
            pending
                .get(hash)
                .context("selected pending row missing")?
                .view()
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Arc::new(ApflTransferBatch::from_views(
        &views,
        ApflLimits {
            transactions: batch_size,
            transaction_bytes: 1024,
            body_bytes: super::body_byte_limit(batch_size),
        },
    )?))
}

fn nonce_selection_window(
    order: &VecDeque<Hash>,
    start: usize,
    batch_size: usize,
) -> VecDeque<Hash> {
    let start = start.min(order.len());
    order
        .iter()
        .skip(start)
        .chain(order.iter().take(start))
        .take(batch_size)
        .copied()
        .collect()
}

fn advance_nonce_window(start: usize, count: usize, remaining: usize) -> usize {
    if remaining == 0 {
        0
    } else {
        (start.min(remaining) + count) % remaining
    }
}

fn should_expand_asset_nonce_window(
    order: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    window_len: usize,
    batch_size: usize,
    budget_full: bool,
) -> bool {
    !budget_full
        && window_len < batch_size
        && order
            .iter()
            .filter(|hash| {
                pending
                    .get(*hash)
                    .is_some_and(|entry| entry.asset_position().is_some())
            })
            .nth(window_len)
            .is_some()
}

/// Current-height rows remain queued until publication even while preparing a
/// successor. Do not let those stale-for-successor rows consume its entire
/// bounded read window when a full executable group is already known. The
/// ordinary nonce poll and ordered selection still recheck this window.
/// The second result is only the existing full-order scan's known-empty proof,
/// never a claim about an empty local read window.
fn asset_nonce_selection_window(
    order: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
    next: &BTreeMap<Hash, u64>,
    start: usize,
    batch_size: usize,
) -> (VecDeque<Hash>, bool) {
    let start = start.min(order.len());
    let ordinary: VecDeque<_> = order
        .iter()
        .skip(start)
        .chain(order.iter().take(start))
        .filter(|hash| {
            pending
                .get(*hash)
                .is_some_and(|entry| entry.asset_position().is_some())
        })
        .take(batch_size)
        .copied()
        .collect();
    // Preserve the original window's nonce reads before skipping any rows.
    // Otherwise a continuous full known stream could starve an older subject
    // whose nonce was evicted or invalidated by a parent change.
    if ordinary.iter().any(|hash| {
        pending.get(hash).is_some_and(|entry| {
            entry.asset_position().is_some_and(|(signer, _)| {
                !next.contains_key(&signer) && !nonces.contains_key(&signer)
            })
        })
    }) {
        return (ordinary, false);
    }
    let (selected, _, no_ready) =
        select_pending_batch_with_budget(order, pending, nonces, next.clone(), batch_size);
    if selected.len() == batch_size {
        (selected.into(), false)
    } else {
        (ordinary, no_ready)
    }
}

/// None is temporary nonce preparation, not an empty candidate. Some((empty, _))
/// means every extant row's parent nonce is known but the real order/gaps offer
/// no executable prefix; only then may the caller fairly rotate its window.
fn select_prepared_nonce_window(
    window: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
    next: &BTreeMap<Hash, u64>,
    batch_size: usize,
) -> Option<(Vec<Hash>, bool)> {
    if window.iter().any(|hash| {
        pending.get(hash).is_some_and(|entry| {
            entry.asset_position().is_some_and(|(signer, _)| {
                !next.contains_key(&signer) && !nonces.contains_key(&signer)
            })
        })
    }) {
        return None;
    }
    let (selected, full, _) =
        select_pending_batch_with_budget(window, pending, nonces, next.clone(), batch_size);
    Some((selected, full))
}

#[cfg(test)]
fn select_pending_batch(
    order: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
    next: BTreeMap<Hash, u64>,
    batch_size: usize,
) -> Vec<Hash> {
    select_pending_batch_with_budget(order, pending, nonces, next, batch_size).0
}

// Fullness comes from the SAME ordered nonce/byte selection, not a pool-wide
// count (which can include stale rows and gaps). Its third result proves that
// this traversal exhausted the supplied order, knew every subject and found no
// executable row. Neither early budget/metadata exits nor unknowns prove that.
fn select_pending_batch_with_budget(
    order: &VecDeque<Hash>,
    pending: &BTreeMap<Hash, Pending>,
    nonces: &BTreeMap<Hash, u64>,
    mut next: BTreeMap<Hash, u64>,
    batch_size: usize,
) -> (Vec<Hash>, bool, bool) {
    let mut selected = Vec::new();
    let mut raw_bytes = 0usize;
    let mut budget_full = false;
    let mut all_known = true;
    let mut exhausted = true;
    let mut access_keys = 42;
    let body_limit = if pending
        .values()
        .find(|entry| entry.asset_position().is_some())
        .is_some_and(|p| matches!(p.input, AdmissionInput::Uca { .. }))
    {
        super::uca_body_byte_limit(batch_size)
    } else {
        super::body_byte_limit(batch_size)
    };
    for hash in order {
        let Some(entry) = pending.get(hash) else {
            continue;
        };
        let Some((signer, nonce)) = entry.asset_position() else {
            continue;
        };
        let expected = match next.entry(signer) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let Some(known) = nonces.get(entry.key()) else {
                    // No completed state read/verified successor output, no
                    // nonce credit. An evicted subject is never assumed new.
                    all_known = false;
                    continue;
                };
                entry.insert(*known)
            }
        };
        if nonce == *expected {
            let Some(row_bytes) = entry.selection_input_bytes() else {
                exhausted = false;
                break;
            };
            let Some(row_keys) = entry.selection_access_keys() else {
                exhausted = false;
                break;
            };
            if row_bytes > body_limit.saturating_sub(raw_bytes)
                || row_keys > ASSET_PLAN_ACCESS_KEYS.saturating_sub(access_keys)
            {
                budget_full = true;
                exhausted = false;
                break;
            }
            raw_bytes += row_bytes;
            access_keys += row_keys;
            selected.push(*hash);
            *expected += 1;
            if selected.len() == batch_size || raw_bytes == body_limit {
                budget_full = true;
                exhausted = false;
                break;
            }
        }
    }
    let no_ready = exhausted && all_known && selected.is_empty();
    (selected, budget_full, no_ready)
}

fn receipt_json(receipt: ReceiptView, height: u64, block: Hash) -> Value {
    json!({"tx_hash":hex(&receipt.tx_hash),"state":if receipt.success {"finalized_success"} else {"finalized_business_failure"},
        "executed":true,"success":receipt.success,"nonce_after":receipt.nonce_after,
        "charged_fee":receipt.charged_fee,"block_height":height,"block_hash":hex(&block),
        "finalized":true,"finality_kind":"BFT_durable","proof_verified":false})
}

fn one_hex_param(request: &Value, max: usize) -> Result<Vec<u8>> {
    let params = request["params"]
        .as_array()
        .context("params array required")?;
    ensure!(params.len() == 1, "one parameter required");
    hex_param(&params[0], max)
}

fn hex_param(value: &Value, max: usize) -> Result<Vec<u8>> {
    let text = value.as_str().context("hex string required")?;
    ensure!(text.len() <= max * 2 + 2, "hex parameter exceeds bound");
    let text = text.strip_prefix("0x").unwrap_or(text);
    ensure!(
        !text.is_empty() && text.is_ascii() && text.len().is_multiple_of(2),
        "invalid hex parameter"
    );
    let bytes = text
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= max,
        "empty or oversized parameter"
    );
    Ok(bytes)
}

fn error(id: Value, text: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":text}})
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::from("0x");
    for byte in bytes {
        write!(&mut text, "{byte:02x}").expect("String write");
    }
    text
}

pub fn run(path: &Path, mode: StartMode, run_for: Option<Duration>) -> Result<()> {
    let config = ResidentConfig::load(path)?;
    // Never open an HTTP endpoint in the native release. Explicit historical
    // builds alone may observe the old RPC contract for same-core comparison.
    let mut rpc = config
        .historical_http_addr()?
        .map(|address| FreshRpcServer::bind_with_max_request(address, 4 * 1024 * 1024))
        .transpose()?;
    let batch_size = config.batch_size;
    let mut lifecycle = RpcLifecycle::new(ResidentNode::start(config, mode)?, batch_size)?;
    let started = Instant::now();
    let mut idle = IdleBackoff::new(started);
    if let Some(rpc) = &rpc {
        println!("historical_rpc_listening={}", rpc.local_addr()?);
    } else {
        println!("native_application_runtime=true http_json_rpc=false");
    }
    let result = (|| -> Result<()> {
        loop {
            let now = Instant::now();
            let before = control_progress(&lifecycle);
            lifecycle.poll(now)?;
            let rpc_progress = {
                let _span = crate::native_pipeline::profile::span(
                    crate::native_pipeline::profile::Phase::Http,
                );
                match &mut rpc {
                    Some(rpc) => rpc.poll_deferred(&mut lifecycle)?,
                    None => false,
                }
            };
            if run_for.is_some_and(|limit| started.elapsed() >= limit) {
                break;
            }
            // HTTP silence is not controller idleness. Allow bounded handoff
            // turns after actual progress, without changing protocol timers,
            // queue bounds or durability. Owner completions wake this control
            // thread; the 1ms watchdog still polls network arrivals/timers.
            let progress = rpc_progress
                || lifecycle.admission.made_progress
                || before != control_progress(&lifecycle);
            if idle.should_sleep(Instant::now(), progress) {
                let _span = crate::native_pipeline::profile::span(
                    crate::native_pipeline::profile::Phase::Idle,
                );
                std::thread::park_timeout(Duration::from_millis(1));
            } else if !progress {
                let _span = crate::native_pipeline::profile::span(
                    crate::native_pipeline::profile::Phase::Yield,
                );
                std::thread::yield_now();
            }
        }
        Ok(())
    })();
    let drain = lifecycle.node.shutdown();
    result.and(drain)
}

/// O(1) scheduling hint, never an execution, publication or signing permit.
pub fn control_progress(lifecycle: &RpcLifecycle) -> [u64; 10] {
    let core = &lifecycle.node.controller;
    [
        core.executed(),
        core.context().height,
        core.round(),
        core.pending_deliveries() as u64,
        core.requested_bodies,
        core.served_bodies,
        lifecycle.indexed_height,
        lifecycle.gossip_verified,
        core.io_progress_generation(),
        core.successor_metrics()
            .into_iter()
            .fold(0_u64, u64::wrapping_add),
    ]
}

/// Explicit mode selection in the original novovm-node executable. No flag
/// can silently select a legacy executor or upgrade an existing database.
pub fn run_from_env() -> Result<()> {
    let path = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_NATIVE_RESIDENT_CONFIG")
            .context("NOVOVM_NATIVE_RESIDENT_CONFIG required")?,
    );
    ensure!(
        std::env::var("NOVOVM_ALLOW_LEGACY_HOST_EXECUTION")
            .ok()
            .as_deref()
            != Some("1"),
        "resident profile must not be combined with legacy execution permission"
    );
    let mode = match std::env::var("NOVOVM_NATIVE_RESIDENT_START")
        .ok()
        .as_deref()
    {
        Some("create") => StartMode::CreateNew,
        Some("existing") => StartMode::Existing,
        _ => anyhow::bail!("explicit NOVOVM_NATIVE_RESIDENT_START=create|existing required"),
    };
    let run_for = std::env::var("NOVOVM_NATIVE_RESIDENT_RUN_MS")
        .ok()
        .map(|text| text.parse::<u64>().map(Duration::from_millis))
        .transpose()?;
    std::thread::Builder::new()
        .name("native-resident-node".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || run(&path, mode, run_for))?
        .join()
        .map_err(|_| anyhow::anyhow!("resident node thread panicked"))?
}

#[cfg(test)]
mod tests {
    #[test]
    fn idle_handoff_is_bounded_by_time_and_turns_and_only_progress_resets_it() {
        let now = std::time::Instant::now();
        let mut idle = super::IdleBackoff::new(now);
        for _ in 0..63 {
            assert!(!idle.should_sleep(now, false));
        }
        assert!(idle.should_sleep(now, false));
        for _ in 0..300 {
            assert!(idle.should_sleep(now, false));
        }
        assert!(!idle.should_sleep(now, true));
        assert!(!idle.should_sleep(now + std::time::Duration::from_micros(249), false));
        assert!(idle.should_sleep(now + std::time::Duration::from_micros(250), false));
        assert!(!idle.should_sleep(now + std::time::Duration::from_millis(3), true));
    }

    use super::*;

    #[test]
    fn prepared_selection_identity_includes_full_parent_and_source_round() {
        let parent = ParentPoint {
            height: 3,
            block_hash: [1; 32],
            state_root: [2; 32],
            receipt_batch_commitment: [3; 32],
            state_version: 12,
            decision_hash: [4; 32],
        };
        let source = VoteContext {
            chain_id: 71,
            genesis_config_commitment: [5; 32],
            protocol_commitment: [6; 32],
            epoch: 1,
            validator_set_hash: [7; 32],
            height: 3,
            parent_block_hash: [8; 32],
            parent_decision_hash: [9; 32],
        };
        let position = Position {
            height: 4,
            round: 0,
            parent,
            source: Some((source, 2)),
        };
        assert!(
            position
                != Position {
                    source: Some((source, 3)),
                    ..position
                }
        );
        assert!(
            position
                != Position {
                    source: None,
                    ..position
                }
        );
        assert!(
            position
                != Position {
                    source: Some((
                        VoteContext {
                            parent_decision_hash: [10; 32],
                            ..source
                        },
                        2
                    )),
                    ..position
                }
        );
        for changed in [
            ParentPoint {
                height: 4,
                ..parent
            },
            ParentPoint {
                block_hash: [11; 32],
                ..parent
            },
            ParentPoint {
                state_root: [12; 32],
                ..parent
            },
            ParentPoint {
                receipt_batch_commitment: [13; 32],
                ..parent
            },
            ParentPoint {
                state_version: 13,
                ..parent
            },
            ParentPoint {
                decision_hash: [14; 32],
                ..parent
            },
        ] {
            assert!(
                position
                    != Position {
                        parent: changed,
                        ..position
                    }
            );
        }
    }

    #[test]
    fn durable_successor_nonce_overlay_keeps_published_projection_and_pending_unchanged() {
        let (order, mut pending) = pending_fixture(4, 8);
        // The last row belongs to an independent sender and must use the
        // published prefix when the durable parent did not touch that sender.
        let independent = *order.back().unwrap();
        *pending
            .get_mut(&independent)
            .unwrap()
            .asset_position_mut()
            .0 = [2; 32];
        let published = BTreeMap::from([([1; 32], 0), ([2; 32], 3)]);
        // This is an already-executed parent result (success/failure nonce
        // semantics are covered by the real-pipeline tests), not guessed credit.
        let next = BTreeMap::from([([1; 32], 2)]);
        let selected = select_pending_batch(&order, &pending, &published, next.clone(), 4);
        assert_eq!(selected, vec![order[2], independent]);
        assert_eq!(published[&[1; 32]], 0);
        assert_eq!(next[&[1; 32]], 2);
        assert_eq!(pending.len(), 4);
        assert_eq!(order.len(), 4);
    }

    #[test]
    fn apfl_pending_prefix_uses_exact_original_signature_and_nonce_not_codec_trust() -> Result<()> {
        let raws: Vec<_> = (0..3)
            .map(|n| super::super::tests::signed_raw(19, n))
            .collect();
        let mut pending = BTreeMap::new();
        for raw in &raws {
            let checked = authenticate_transfer_v3(raw, 71, 1024)?;
            pending.insert(
                checked.tx_hash(),
                Pending {
                    input: AdmissionInput::Raw(raw.clone()),
                    admitted: None,
                    canonical_len: raw.len(),
                    position: PendingPosition::Asset {
                        signer: checked.nonce_identity(),
                        nonce: checked.transfer().nonce,
                    },
                    gossip_missing: 0,
                },
            );
        }
        let signer = authenticate_transfer_v3(&raws[0], 71, 1024)?.nonce_identity();
        // A protocol hint is never a verified candidate-body prefix.
        assert!(pending_body_prefix(
            &Message::RequestBody { body_id: [0; 32] },
            &pending,
            &BTreeMap::new(),
        )?
        .is_none());
        let mut altered = raws[0].clone();
        *altered.last_mut().unwrap() ^= 1;
        let cases = [
            (raws[..2].to_vec(), 0, true),
            (raws[1..].to_vec(), 0, false),
            (raws[1..].to_vec(), 1, true),
            (vec![raws[0].clone(), raws[0].clone()], 0, false),
            (vec![altered], 0, false),
            (vec![super::super::tests::signed_raw(20, 0)], 0, false),
        ];
        for (raw, nonce, accepted) in cases {
            let nonces = BTreeMap::from([(signer, nonce)]);
            let batch = apfl_batch(&raw, 8)?;
            let structured = pending_apfl_prefix(&batch, &pending, &nonces)?;
            assert_eq!(structured, pending_raw_prefix(&raw, &pending, &nonces)?);
            assert_eq!(structured.is_some(), accepted);
            assert_eq!(nonces[&signer], nonce);
            assert_eq!(pending.len(), 3);
        }
        Ok(())
    }

    #[test]
    fn early_selection_uses_exact_verified_bytes_and_never_mutates_parent_nonces() {
        let raws: Vec<_> = (0..3)
            .map(|n| super::super::tests::signed_raw(19, n))
            .collect();
        let mut pending = BTreeMap::new();
        let mut order = VecDeque::new();
        for raw in &raws {
            let checked = authenticate_transfer_v3(raw, 71, 1024).unwrap();
            order.push_back(checked.tx_hash());
            pending.insert(
                checked.tx_hash(),
                Pending {
                    input: AdmissionInput::Raw(raw.clone()),
                    admitted: None,
                    canonical_len: raw.len(),
                    position: PendingPosition::Asset {
                        signer: checked.nonce_identity(),
                        nonce: checked.transfer().nonce,
                    },
                    gossip_missing: 0,
                },
            );
        }
        let signer = authenticate_transfer_v3(&raws[0], 71, 1024)
            .unwrap()
            .nonce_identity();
        let nonces = BTreeMap::from([(signer, 0)]);
        let prefix = pending_raw_prefix(&raws[..2], &pending, &nonces)
            .unwrap()
            .unwrap();
        assert_eq!(prefix[&signer], 2);
        assert_eq!(
            selected_raw_for_test(
                &select_pending_batch(&order, &pending, &nonces, prefix, 1024),
                &pending
            ),
            vec![raws[2].clone()]
        );
        assert_eq!(nonces[&signer], 0);
        assert_eq!(pending.len(), 3);
        assert!(pending_raw_prefix(&raws[1..], &pending, &nonces)
            .unwrap()
            .is_none());
        assert!(
            pending_raw_prefix(&[raws[0].clone(), raws[0].clone()], &pending, &nonces)
                .unwrap()
                .is_none()
        );
        let mut tampered = raws[0].clone();
        *tampered.last_mut().unwrap() ^= 1;
        let canonical =
            |raw: &[u8]| canonical_tx_hash(&decode_transfer_v3(raw, 1024).unwrap()).unwrap();
        assert_eq!(
            canonical(&tampered),
            canonical(&raws[0]),
            "canonical ID omits signature"
        );
        assert!(pending_raw_prefix(&[tampered], &pending, &nonces)
            .unwrap()
            .is_none());
        let unknown = super::super::tests::signed_raw(20, 0);
        assert!(pending_raw_prefix(&[unknown], &pending, &nonces)
            .unwrap()
            .is_none());
        let advanced = BTreeMap::from([(signer, 1)]);
        assert!(pending_raw_prefix(&raws[..1], &pending, &advanced)
            .unwrap()
            .is_none());
        assert_eq!(
            pending_raw_prefix(&raws[1..], &pending, &advanced)
                .unwrap()
                .unwrap()[&signer],
            3
        );
    }

    fn pending_fixture(
        count: usize,
        raw_bytes: usize,
    ) -> (VecDeque<Hash>, BTreeMap<Hash, Pending>) {
        let mut order = VecDeque::new();
        let mut pending = BTreeMap::new();
        for nonce in 0..count {
            let mut hash = [0x55; 32];
            hash[..8].copy_from_slice(&(nonce as u64).to_le_bytes());
            let mut raw = vec![0; raw_bytes];
            raw[..8].copy_from_slice(&(nonce as u64).to_le_bytes());
            order.push_back(hash);
            pending.insert(
                hash,
                Pending {
                    canonical_len: raw.len(),
                    input: AdmissionInput::Raw(raw),
                    admitted: None,
                    position: PendingPosition::Asset {
                        signer: [1; 32],
                        nonce: nonce as u64,
                    },
                    gossip_missing: 0,
                },
            );
        }
        (order, pending)
    }

    #[test]
    fn mixed_pool_expands_asset_window_only_for_additional_asset_rows() {
        let (mut order, mut pending) = pending_fixture(1, 8);
        *pending.get_mut(&order[0]).unwrap().asset_position_mut().1 = 77;
        let application = [2; 32];
        order.push_back(application);
        pending.insert(
            application,
            Pending {
                input: AdmissionInput::Application(b"NUAPbad".to_vec()),
                admitted: None,
                canonical_len: 7,
                position: PendingPosition::Application(application::ApplicationPosition {
                    checked_parent: [0; 32],
                    additional_grant_ids: [None; 3],
                    grant_id: application,
                    expected_revision: 1,
                }),
                gossip_missing: 0,
            },
        );
        let known = BTreeMap::from([([1; 32], 0)]);
        let (window, no_ready) =
            asset_nonce_selection_window(&order, &pending, &known, &BTreeMap::new(), 0, 3);
        assert!(no_ready);
        let (selected, full) =
            select_prepared_nonce_window(&window, &pending, &known, &BTreeMap::new(), 3).unwrap();
        assert!(selected.is_empty() && !full);
        assert_eq!(window.len(), 1);
        assert!(
            !should_expand_asset_nonce_window(&order, &pending, window.len(), 3, full),
            "the application row must not prevent the empty-asset fallback"
        );

        let additional_asset = [3; 32];
        order.push_back(additional_asset);
        pending.insert(
            additional_asset,
            Pending {
                input: AdmissionInput::Raw(vec![0; 8]),
                admitted: None,
                canonical_len: 8,
                position: PendingPosition::Asset {
                    signer: [4; 32],
                    nonce: 0,
                },
                gossip_missing: 0,
            },
        );
        assert!(should_expand_asset_nonce_window(
            &order, &pending, 1, 3, false
        ));
        assert!(!should_expand_asset_nonce_window(
            &order, &pending, 1, 3, true
        ));
        assert!(!should_expand_asset_nonce_window(
            &order, &pending, 1, 1, false
        ));
        assert!(!should_expand_asset_nonce_window(
            &order, &pending, 2, 3, false
        ));
        assert_eq!(pending.len(), 3);
        assert_eq!(known[&[1; 32]], 0);
    }

    #[test]
    fn application_commands_share_retention_but_never_asset_nonce_selection() -> Result<()> {
        let input = AdmissionInput::Application(vec![0; 64]);
        let mut retention = PoolRetention::default();
        retention.reserve(&input, 64, 4096)?;
        assert_eq!(retention.bytes, 128);
        assert_eq!(retention.metadata_bytes, 64);
        assert!(retention.owners.is_empty());
        retention.release(&input, 64);
        assert_eq!(retention.bytes, 0);
        let entry = Pending {
            input,
            admitted: None,
            canonical_len: 64,
            position: PendingPosition::Application(application::ApplicationPosition {
                checked_parent: [0; 32],
                additional_grant_ids: [None; 3],
                grant_id: [1; 32],
                expected_revision: 0,
            }),
            gossip_missing: 0,
        };
        assert_eq!(entry.selection_input_bytes(), Some(64));
        assert!(entry.view().is_err());
        let raw = super::super::tests::signed_raw(19, 0);
        assert!(!entry.matches(decode_transfer_view_v3(&raw, 1024)?)?);
        let hash = [2; 32];
        assert!(select_pending_batch(
            &VecDeque::from([hash]),
            &BTreeMap::from([(hash, entry)]),
            &BTreeMap::from([([1; 32], 0)]),
            BTreeMap::new(),
            1,
        )
        .is_empty());
        Ok(())
    }

    #[test]
    fn batch_selection_obeys_network_byte_limit_without_dropping_pending_or_nonce_credit() {
        let (order, pending) = pending_fixture(1024, 1024);
        let known = BTreeMap::from([([1; 32], 0)]);
        let selected = select_pending_batch(&order, &pending, &known, BTreeMap::new(), 1024);
        assert_eq!(selected.len(), 384);
        assert_eq!(
            selected
                .iter()
                .map(|hash| pending[hash].canonical_len)
                .sum::<usize>(),
            super::super::body_byte_limit(1024)
        );
        assert_eq!(order.len(), 1024);
        assert_eq!(
            pending.len(),
            1024,
            "proposing must not discard unfinalized inputs"
        );
        let advanced = BTreeMap::from([([1; 32], 384)]);
        let next = select_pending_batch(&order, &pending, &advanced, BTreeMap::new(), 1024);
        assert_eq!(next.len(), 384);
        let next = selected_raw_for_test(&next, &pending);
        assert_eq!(u64::from_le_bytes(next[0][..8].try_into().unwrap()), 384);
        assert_eq!(
            u64::from_le_bytes(next.last().unwrap()[..8].try_into().unwrap()),
            767
        );
    }

    #[test]
    fn batch_selection_preserves_nonce_gaps_successor_prefix_and_count_cap() {
        let (mut order, pending) = pending_fixture(5, 8);
        let first = order.pop_front().unwrap();
        order.insert(2, first); // Future 1/2 appear before the required 0.
        let known = BTreeMap::from([([1; 32], 0)]);
        let selected = select_pending_batch(&order, &pending, &known, BTreeMap::new(), 5);
        assert_eq!(
            selected_raw_for_test(&selected, &pending),
            vec![0_u64.to_le_bytes().to_vec()]
        );
        let (order, pending) = pending_fixture(5, 8);
        let successor = BTreeMap::from([([1; 32], 2)]);
        let selected = select_pending_batch(&order, &pending, &BTreeMap::new(), successor, 2);
        assert_eq!(
            selected_raw_for_test(&selected, &pending),
            vec![2_u64.to_le_bytes().to_vec(), 3_u64.to_le_bytes().to_vec()]
        );
        assert_eq!(pending.len(), 5);
    }

    fn selected_raw_for_test(selected: &[Hash], pending: &BTreeMap<Hash, Pending>) -> Vec<Vec<u8>> {
        selected
            .iter()
            .map(|hash| match &pending[hash].input {
                AdmissionInput::Raw(raw) => raw.clone(),
                AdmissionInput::Application(_) => {
                    panic!("application cannot be selected as an asset")
                }
                AdmissionInput::Apfl { batch, index } => batch.canonical_raw(*index).unwrap(),
                AdmissionInput::Uca { batch, index } => batch.raw_transaction(*index).unwrap(),
            })
            .collect()
    }

    #[test]
    fn pending_apfl_selection_preserves_shared_rows_signature_and_nonce_order() -> Result<()> {
        let raws: Vec<_> = (0..4)
            .map(|n| super::super::tests::signed_raw(19, n))
            .collect();
        let source = apfl_batch(&raws, 8)?;
        let mut pending = BTreeMap::new();
        let mut order = VecDeque::new();
        for (index, raw) in raws.iter().enumerate() {
            let checked = authenticate_transfer_v3(raw, 71, 1024)?;
            order.push_back(checked.tx_hash());
            pending.insert(
                checked.tx_hash(),
                Pending {
                    input: AdmissionInput::Apfl {
                        batch: source.clone(),
                        index,
                    },
                    admitted: None,
                    canonical_len: raw.len(),
                    position: PendingPosition::Asset {
                        signer: checked.nonce_identity(),
                        nonce: checked.transfer().nonce,
                    },
                    gossip_missing: 0,
                },
            );
        }
        let known = BTreeMap::from([(pending[&order[0]].asset_position().unwrap().0, 0)]);
        let selected = select_pending_batch(&order, &pending, &known, BTreeMap::new(), 2);
        assert_eq!(selected, order.iter().take(2).copied().collect::<Vec<_>>());
        let batch = selected_apfl_batch(&selected, &pending, 2)?;
        assert_eq!(batch.len(), 2);
        for (index, raw) in raws.iter().take(2).enumerate() {
            assert!(batch.row(index)?.matches_canonical_bytes(raw)?);
        }
        for entry in pending.values() {
            let AdmissionInput::Apfl { batch, .. } = &entry.input else {
                panic!("APFL pending row expanded");
            };
            assert!(Arc::ptr_eq(batch, &source));
        }
        let entry = &pending[&order[0]];
        assert!(entry.matches(source.row(0)?)?);
        let mut bad = raws[0].clone();
        *bad.last_mut().unwrap() ^= 1;
        let bad_view = decode_transfer_view_v3(&bad, 1024)?;
        assert_eq!(
            bad_view.canonical_tx_hash()?,
            source.row(0)?.canonical_tx_hash()?
        );
        assert!(!entry.matches(bad_view)?, "hash-only signature cache reuse");
        // Raw compatibility and APFL rows can share one ordered selected body.
        let last = order[1];
        pending.get_mut(&last).unwrap().input = AdmissionInput::Raw(raws[1].clone());
        let mixed = selected_apfl_batch(&selected, &pending, 2)?;
        assert_eq!(mixed.encode()?, batch.encode()?);
        assert_eq!(pending.len(), 4);
        Ok(())
    }

    #[test]
    fn pool_retention_keeps_full_owner_charged_until_last_row_and_rejects_without_mutation(
    ) -> Result<()> {
        let raws: Vec<_> = (0..3)
            .map(|n| super::super::tests::signed_raw(19, n))
            .collect();
        let source = apfl_batch(&raws, 8)?;
        let owner_bytes = source.retained_bytes()?;
        let rows: Vec<_> = (0..3)
            .map(|index| AdmissionInput::Apfl {
                batch: source.clone(),
                index,
            })
            .collect();
        let mut retained = PoolRetention::default();
        assert!(retained.reserve(&rows[0], 0, owner_bytes - 1).is_err());
        assert_eq!(retained.bytes, 0);
        assert!(retained.owners.is_empty());
        for row in &rows {
            retained.reserve(row, 0, owner_bytes)?;
        }
        assert_eq!(retained.bytes, owner_bytes);
        assert_eq!(retained.owners.len(), 1);
        retained.release(&rows[0], 0);
        retained.release(&rows[1], 0);
        assert_eq!(
            retained.bytes, owner_bytes,
            "one remaining row pins the full owner"
        );
        let other = apfl_batch(&raws, 8)?;
        let other_row = AdmissionInput::Apfl {
            batch: other,
            index: 0,
        };
        assert!(retained.reserve(&other_row, 0, owner_bytes).is_err());
        assert_eq!(retained.bytes, owner_bytes);
        assert_eq!(retained.owners.len(), 1);
        retained.release(&rows[2], 0);
        assert_eq!(retained.bytes, 0);
        assert!(retained.owners.is_empty());
        retained.reserve(&other_row, 0, owner_bytes)?;
        retained.release(&other_row, 0);
        assert_eq!(retained.bytes, 0);
        Ok(())
    }

    #[test]
    fn raw_pool_retention_charges_capacity_not_only_visible_length() -> Result<()> {
        let mut raw = Vec::with_capacity(4096);
        raw.extend_from_slice(&[1; 8]);
        let capacity = raw.capacity();
        let input = AdmissionInput::Raw(raw);
        let mut retained = PoolRetention::default();
        assert!(retained.reserve(&input, 0, 8).is_err());
        assert_eq!(retained.bytes, 0);
        retained.reserve(&input, 0, capacity)?;
        assert_eq!(retained.bytes, capacity);
        retained.release(&input, 0);
        assert_eq!(retained.bytes, 0);
        Ok(())
    }

    #[test]
    fn full_signed_transfer_hex_reaches_the_real_authenticator() {
        let raw = super::super::tests::signed_raw(19, 0);
        assert!(raw.len() > 32);
        let decoded = one_hex_param(&json!({"params":[hex(&raw)]}), 1024).unwrap();
        assert_eq!(decoded, raw);
        authenticate_transfer_v3(&decoded, 71, 1024).unwrap();
        assert!(
            super::super::config::decode_hex(&hex(&raw)).is_err(),
            "account decoder stays bounded"
        );
        assert!(one_hex_param(&json!({"params":[hex(&raw)]}), raw.len() - 1).is_err());
        assert!(authenticate_transfer_v3(&decoded, 72, 1024).is_err());
        let mut tampered = decoded;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(authenticate_transfer_v3(&tampered, 71, 1024).is_err());
    }

    #[test]
    fn raw_and_hash_requests_are_bounded_and_canonical() {
        assert!(one_hex_param(&json!({"params":["0x00"]}), 1).is_ok());
        assert_eq!(
            one_hex_param(&json!({"params":["ab".repeat(300)]}), 1024)
                .unwrap()
                .len(),
            300
        );
        for params in [
            json!([]),
            json!(["0x"]),
            json!(["0x0000"]),
            json!(["z0"]),
            json!(["00", "00"]),
        ] {
            assert!(one_hex_param(&json!({"params":params}), 1).is_err());
        }
    }
    #[test]
    fn business_failure_is_not_counted_as_success_or_zk() {
        let view = ReceiptView {
            tx_hash: [1; 32],
            signer_identity: [2; 32],
            nonce_after: 1,
            success: false,
            charged_fee: "3".into(),
        };
        let value = receipt_json(view, 1, [4; 32]);
        assert_eq!(value["success"], false);
        assert_eq!(value["finalized"], true);
        assert_eq!(value["proof_verified"], false);
        assert_eq!(value["state"], "finalized_business_failure");
    }
}
