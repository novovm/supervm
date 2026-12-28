//! Bounded, single native I/O owner. Submission/polling performs no disk I/O and
//! never waits for a candidate. Preflight/readback yield every 64 keys; queued
//! point/bulk reads run between those steps. Only one writer is active, so two
//! candidates cannot race read-before-write immutability checks.
//!
//! The atomic WAL write itself is a synchronous indivisible I/O quantum, not a
//! hard latency guarantee. Packet preparation and startup recovery run outside
//! the node control loop. This is not yet a node scheduler or measured TPS.

use super::metadata::{MetaKey, MetaOutcome, MetaTransition, MetadataSnapshot};
use super::store::{PersistProgress, BULK_KEYS};
pub(crate) const STATE_READ_BOUND: usize = BULK_KEYS;
use super::{
    CandidateStore, OpenMode, PersistedCandidate, PreparedCandidate, StoreConfig, StoredCandidate,
};
use crate::native_pipeline::state::tree::{
    capacity::{BranchIndex, BranchScan},
    read_state_value, validate_state_node_bytes, NodeHash, StagedStateUpdate, StateNodeReader,
};
use anyhow::{ensure, Context, Result};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{mpsc, Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};

pub type NodeReadReply = Vec<Option<Vec<u8>>>;

/// Local admission limits. Bytes count retained logical request content plus
/// bounded reply payload, not Rust/FFI/DB allocator overhead or shared Arc copies.
#[derive(Clone, Copy, Debug)]
pub struct IoBudget {
    pub requests: usize,
    pub bytes: usize,
}

impl Default for IoBudget {
    fn default() -> Self {
        Self {
            requests: 16,
            bytes: 128 * 1024 * 1024,
        }
    }
}

#[derive(Default)]
struct Usage {
    requests: usize,
    bytes: usize,
    notify: [Option<thread::Thread>; 2],
}

struct Permit {
    usage: Arc<Mutex<Usage>>,
    bytes: usize,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut usage = self.usage.lock().unwrap_or_else(|error| error.into_inner());
        usage.requests -= 1;
        usage.bytes -= self.bytes;
        let notify = usage.notify.clone();
        drop(usage);
        for thread in notify.iter().flatten() {
            thread.unpark();
        }
    }
}

/// Dropping a ticket abandons notification, not accepted storage work. A permit
/// remains owned by the worker until it finishes, and by this ticket until the
/// reply is consumed/dropped. A disconnected reply is an UNKNOWN outcome; the
/// caller must explicitly reopen/recover, never infer that no write occurred.
pub struct IoTicket<T> {
    receiver: mpsc::Receiver<Result<T>>,
    permit: Option<Arc<Permit>>,
}

impl<T> IoTicket<T> {
    pub fn try_take(&mut self) -> Result<Option<T>> {
        ensure!(self.permit.is_some(), "I/O ticket already consumed");
        match self.receiver.try_recv() {
            Ok(result) => {
                self.permit.take();
                result.map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.permit.take();
                anyhow::bail!("I/O owner disconnected; operation outcome unknown")
            }
        }
    }

    /// Blocking test/startup convenience, never a node-control-loop operation.
    pub fn wait(self) -> Result<T> {
        self.receiver
            .recv()
            .context("I/O owner disconnected; operation outcome unknown")?
    }
}

pub(crate) enum RecoveryProfile {
    Consensus,
    #[cfg(feature = "iroh-transport")]
    Journal {
        document_digest: NodeHash,
    },
    #[cfg(feature = "iroh-transport")]
    PrivatePayment,
}

enum Operation {
    Recover {
        candidate: NodeHash,
        profile: RecoveryProfile,
        reply: mpsc::Sender<Result<Option<StoredCandidate>>>,
    },
    MetadataRead {
        keys: Vec<MetaKey>,
        reply: mpsc::Sender<Result<MetadataSnapshot>>,
    },
    MetadataApply {
        transition: MetaTransition,
        reply: mpsc::Sender<Result<MetaOutcome>>,
    },
    Persist {
        packet: Arc<PreparedCandidate>,
        reply: mpsc::Sender<Result<PersistedCandidate>>,
    },
    Nodes {
        hashes: Vec<NodeHash>,
        reply: mpsc::Sender<Result<Vec<Option<Vec<u8>>>>>,
    },
    B2Capacity {
        root: NodeHash,
        reply: mpsc::Sender<Result<u16>>,
    },
    Value {
        root: NodeHash,
        key: Vec<u8>,
        reply: mpsc::Sender<Result<Option<Vec<u8>>>>,
    },
}

struct Command {
    operation: Operation,
    permit: Arc<Permit>,
}

struct WriteJob {
    packet: Arc<PreparedCandidate>,
    progress: PersistProgress,
    reply: mpsc::Sender<Result<PersistedCandidate>>,
    _permit: Arc<Permit>,
}

/// One lane per driver. A long scan must leave the capture/write permit
/// available even when the resident only has one outstanding I/O slot.
#[derive(Default)]
pub(crate) struct CapacityLane(Arc<Mutex<Usage>>);

struct CapacityRequest {
    reply: mpsc::Sender<Result<u16>>,
    _permit: Arc<Permit>,
}

/// All requests share this owner's immutable-subtree index. Only the first
/// root has a cursor. Equal roots, including the active one, share its result.
#[derive(Default)]
struct CapacityReads {
    index: BranchIndex,
    scan: Option<BranchScan>,
    roots: VecDeque<NodeHash>,
    requests: BTreeMap<NodeHash, Vec<CapacityRequest>>,
}

impl CapacityReads {
    fn enqueue(&mut self, root: NodeHash, reply: mpsc::Sender<Result<u16>>, permit: Arc<Permit>) {
        let requests = self.requests.entry(root).or_default();
        if requests.is_empty() {
            self.roots.push_back(root);
        }
        requests.push(CapacityRequest {
            reply,
            _permit: permit,
        });
    }

    fn step(&mut self, reader: &dyn StateNodeReader, cache_bytes: usize) -> bool {
        let Some(&root) = self.roots.front() else {
            return false;
        };
        let _span =
            crate::native_pipeline::profile::span(crate::native_pipeline::profile::Phase::IoNodes);
        let scan = self
            .scan
            .get_or_insert_with(|| self.index.start(root, cache_bytes));
        let result = match self.index.step(scan, reader, BULK_KEYS) {
            Ok(None) => return false,
            Ok(Some(depth)) => Ok(depth),
            Err(error) => Err(error),
        };
        self.scan = None;
        self.roots.pop_front();
        for request in self.requests.remove(&root).expect("queued capacity root") {
            let answer = result
                .as_ref()
                .copied()
                .map_err(|error| anyhow::anyhow!("{error:#}"));
            let _ = request.reply.send(answer);
        }
        true
    }
}

pub struct IoService {
    sender: mpsc::SyncSender<Command>,
    worker: JoinHandle<()>,
    usage: Arc<Mutex<Usage>>,
    budget: IoBudget,
    recovery_bytes: usize,
}

/// A read-only admission lane, sharing the SAME native owner and database.
/// Separate bounded reply accounting prevents unconsumed public query replies
/// from reserving every candidate-capture/write permit and deadlocking drain.
pub(crate) struct IoReadClient {
    sender: mpsc::SyncSender<Command>,
    usage: Arc<Mutex<Usage>>,
    budget: IoBudget,
}

/// Separate bounded control-metadata admission, not another database/owner.
/// Neither abandoned public-query replies nor held metadata replies reserve
/// the internal candidate-capture/write quota. Only the pipeline creates this.
pub(crate) struct IoMetadataClient {
    sender: mpsc::SyncSender<Command>,
    usage: Arc<Mutex<Usage>>,
    budget: IoBudget,
    recovery_bytes: usize,
}

impl IoMetadataClient {
    /// Cold-start only. The caller must not use complete-candidate recovery in
    /// an ordinary consensus tick. One candidate may occupy the I/O owner.
    pub(crate) fn try_recover(
        &self,
        candidate: NodeHash,
        profile: RecoveryProfile,
    ) -> Result<Option<IoTicket<Option<StoredCandidate>>>> {
        enqueue(
            &self.sender,
            reserve(&self.usage, self.budget, self.recovery_bytes)?,
            |reply| Operation::Recover {
                candidate,
                profile,
                reply,
            },
        )
    }
    pub(crate) fn try_read(
        &self,
        keys: Vec<MetaKey>,
    ) -> Result<Option<IoTicket<MetadataSnapshot>>> {
        ensure!(
            (1..=8).contains(&keys.len()),
            "invalid metadata read key count"
        );
        let bytes = keys.len() * (512 * 1024 + 128);
        enqueue(
            &self.sender,
            reserve(&self.usage, self.budget, bytes)?,
            |reply| Operation::MetadataRead { keys, reply },
        )
    }

    pub(crate) fn try_apply(
        &self,
        transition: MetaTransition,
    ) -> Result<Option<IoTicket<MetaOutcome>>> {
        // Account for the owned expected/new values and bounded actual/readback
        // contents. The native allocator and DB cache are not a heap hard cap.
        let bytes = transition.retained_bytes() + 8 * 512 * 1024 + 1024;
        enqueue(
            &self.sender,
            reserve(&self.usage, self.budget, bytes)?,
            |reply| Operation::MetadataApply { transition, reply },
        )
    }
}

impl IoReadClient {
    /// Bounded frontier batches on the same read-only lane and storage owner.
    /// This does not borrow candidate-capture/write permits or add parallel I/O.
    pub(crate) fn try_read_nodes(
        &self,
        hashes: Vec<NodeHash>,
    ) -> Result<Option<IoTicket<NodeReadReply>>> {
        ensure!(
            !hashes.is_empty() && hashes.len() <= BULK_KEYS,
            "I/O node request must contain 1..=64 hashes"
        );
        let bytes = hashes.len() * (32 + 291 + 1);
        enqueue(
            &self.sender,
            reserve(&self.usage, self.budget, bytes)?,
            |reply| Operation::Nodes { hashes, reply },
        )
    }

    pub(crate) fn try_read_value(
        &self,
        root: NodeHash,
        key: Vec<u8>,
    ) -> Result<Option<IoTicket<Option<Vec<u8>>>>> {
        ensure!(
            !key.is_empty() && key.len() <= 256,
            "I/O state key length invalid"
        );
        let permit = reserve(&self.usage, self.budget, key.len() + 32 + 257)?;
        enqueue(&self.sender, permit, |reply| Operation::Value {
            root,
            key,
            reply,
        })
    }
}

fn reserve(
    accounting: &Arc<Mutex<Usage>>,
    budget: IoBudget,
    bytes: usize,
) -> Result<Option<Arc<Permit>>> {
    ensure!(bytes <= budget.bytes, "request exceeds I/O byte budget");
    let mut usage = match accounting.try_lock() {
        Ok(usage) => usage,
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Poisoned(_)) => anyhow::bail!("I/O admission accounting poisoned"),
    };
    if usage.requests >= budget.requests || bytes > budget.bytes - usage.bytes {
        return Ok(None);
    }
    usage.requests += 1;
    usage.bytes += bytes;
    Ok(Some(Arc::new(Permit {
        usage: accounting.clone(),
        bytes,
    })))
}

fn enqueue<T>(
    sender: &mpsc::SyncSender<Command>,
    permit: Option<Arc<Permit>>,
    operation: impl FnOnce(mpsc::Sender<Result<T>>) -> Operation,
) -> Result<Option<IoTicket<T>>> {
    let Some(permit) = permit else {
        return Ok(None);
    };
    let (reply, receiver) = mpsc::channel();
    let command = Command {
        operation: operation(reply),
        permit: permit.clone(),
    };
    match sender.try_send(command) {
        Ok(()) => Ok(Some(IoTicket {
            receiver,
            permit: Some(permit),
        })),
        Err(mpsc::TrySendError::Full(_)) => Ok(None),
        Err(mpsc::TrySendError::Disconnected(_)) => {
            anyhow::bail!("candidate I/O owner unavailable")
        }
    }
}

impl IoService {
    /// Blocking initialization on a new thread; call before activating network
    /// service. Opening never transfers a live native handle across threads.
    pub fn start(config: StoreConfig, mode: OpenMode, budget: IoBudget) -> Result<Self> {
        Self::start_with_notify(config, mode, budget, [None, None], None)
    }

    /// Completion wakeups for the pipeline and its control thread. Notification
    /// has no data/authority; the receiving ticket still owns the exact result.
    pub(crate) fn start_with_notify(
        config: StoreConfig,
        mode: OpenMode,
        budget: IoBudget,
        notify: [Option<thread::Thread>; 2],
        initial: Option<StagedStateUpdate>,
    ) -> Result<Self> {
        ensure!(
            budget.requests > 0 && budget.requests <= 65_536 && budget.bytes > 0,
            "invalid I/O admission budget"
        );
        let (sender, receiver) = mpsc::sync_channel(budget.requests);
        // A single optional memo for the entire owner, bounded by one local
        // packet and an equal share of the configured I/O byte allowance.
        let cache_bytes = config
            .packet_budget
            .max_bytes
            .min(budget.bytes / budget.requests);
        let recovery_bytes = config
            .packet_budget
            .max_bytes
            .checked_mul(2)
            .and_then(|n| n.checked_add(4096))
            .context("recovery reservation overflow")?;
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let usage = Arc::new(Mutex::new(Usage {
            notify: notify.clone(),
            ..Usage::default()
        }));
        let worker = thread::Builder::new()
            .name("novovm-candidate-io".into())
            .spawn(move || {
                let opened = (|| {
                    let store = CandidateStore::open(config, mode)?;
                    if let Some(initial) = initial {
                        // Reinstall only the immutable content of the fully
                        // approved/pinned initializer. This resumes a partial
                        // startup write, never replaces a journal or chain head.
                        store.install_unpublished_state(&initial)?;
                    }
                    Ok::<_, anyhow::Error>(store)
                })();
                match opened {
                    Ok(store) => {
                        if ready_tx.send(Ok(())).is_ok() {
                            run_owner(store, receiver, notify, cache_bytes);
                        }
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }
            })
            .context("start candidate I/O owner")?;
        if let Err(error) = ready_rx
            .recv()
            .context("candidate I/O owner failed during startup")
            .and_then(|result| result)
        {
            // A failed startup must finish relinquishing the native owner
            // before its caller can attempt a separate recovery operation.
            let _ = worker.join();
            return Err(error);
        }
        Ok(Self {
            sender,
            worker,
            usage,
            budget,
            recovery_bytes,
        })
    }

    fn reserve(&self, bytes: usize) -> Result<Option<Arc<Permit>>> {
        reserve(&self.usage, self.budget, bytes)
    }

    fn enqueue<T>(
        &self,
        bytes: usize,
        operation: impl FnOnce(mpsc::Sender<Result<T>>) -> Operation,
    ) -> Result<Option<IoTicket<T>>> {
        enqueue(&self.sender, self.reserve(bytes)?, operation)
    }

    /// One separately bounded public query lane for the pipeline. This opens no
    /// new engine or DB. Must drop its sender before joining the I/O owner.
    pub(crate) fn read_client(&self) -> Result<IoReadClient> {
        let budget = IoBudget {
            requests: self.budget.requests,
            // A lane ticket can own either one point result or one existing
            // 64-node frontier reply, never both. Keep the request count and
            // owner unchanged while accounting for the actual reply shape.
            bytes: (self.budget.requests * (256 + 32 + 257).max(BULK_KEYS * (32 + 291 + 1)))
                .min(self.budget.bytes),
        };
        let notify = self
            .usage
            .lock()
            .map_err(|_| anyhow::anyhow!("I/O accounting poisoned"))?
            .notify
            .clone();
        Ok(IoReadClient {
            sender: self.sender.clone(),
            budget,
            usage: Arc::new(Mutex::new(Usage {
                notify,
                ..Usage::default()
            })),
        })
    }

    pub(crate) fn metadata_client(&self) -> Result<IoMetadataClient> {
        let notify = self
            .usage
            .lock()
            .map_err(|_| anyhow::anyhow!("I/O accounting poisoned"))?
            .notify
            .clone();
        Ok(IoMetadataClient {
            sender: self.sender.clone(),
            budget: self.budget,
            recovery_bytes: self.recovery_bytes,
            usage: Arc::new(Mutex::new(Usage {
                notify,
                ..Usage::default()
            })),
        })
    }

    /// None is backpressure, NOT acceptance. The caller retains its Arc and can
    /// submit later. Once accepted, a lost reply never authorizes blind retry.
    pub fn try_persist(
        &self,
        packet: Arc<PreparedCandidate>,
    ) -> Result<Option<IoTicket<PersistedCandidate>>> {
        let bytes = packet
            .record_bytes()
            .checked_mul(2)
            .and_then(|n| n.checked_add(256))
            .context("candidate I/O retained byte size overflow")?;
        self.enqueue(bytes, |reply| Operation::Persist { packet, reply })
    }

    /// Bulk frontier reads, not one cross-thread RPC per state key. A consumer
    /// must schedule bounded frontier levels; no synchronous proxy is provided.
    pub fn try_read_nodes(&self, hashes: Vec<NodeHash>) -> Result<Option<IoTicket<NodeReadReply>>> {
        ensure!(
            !hashes.is_empty() && hashes.len() <= BULK_KEYS,
            "I/O node request must contain 1..=64 hashes"
        );
        let bytes = hashes.len() * (32 + 291 + 1);
        self.enqueue(bytes, |reply| Operation::Nodes { hashes, reply })
    }

    pub(crate) fn try_b2_capacity(
        &self,
        lane: &CapacityLane,
        root: NodeHash,
    ) -> Result<Option<IoTicket<u16>>> {
        let bytes = root.len() + std::mem::size_of::<u16>();
        enqueue(
            &self.sender,
            reserve(&lane.0, self.budget, bytes)?,
            |reply| Operation::B2Capacity { root, reply },
        )
    }

    /// One authenticated-tree path, at most 257 nodes; not a whole-state scan.
    pub fn try_read_value(
        &self,
        root: NodeHash,
        key: Vec<u8>,
    ) -> Result<Option<IoTicket<Option<Vec<u8>>>>> {
        ensure!(
            !key.is_empty() && key.len() <= 256,
            "I/O state key length invalid"
        );
        self.enqueue(key.len() + 32 + 257, |reply| Operation::Value {
            root,
            key,
            reply,
        })
    }

    /// Explicit blocking administrative drain. Ordinary Drop only disconnects
    /// submission and lets the thread finish accepted work without joining.
    pub fn shutdown(self) -> Result<()> {
        drop(self.sender);
        self.worker
            .join()
            .map_err(|_| anyhow::anyhow!("candidate I/O owner panicked; in-flight outcome unknown"))
    }
}

fn run_owner(
    store: CandidateStore,
    receiver: mpsc::Receiver<Command>,
    notify: [Option<thread::Thread>; 2],
    cache_bytes: usize,
) {
    let mut pending = VecDeque::new();
    let mut active: Option<WriteJob> = None;
    let mut capacity = CapacityReads::default();
    let wake = || {
        for thread in notify.iter().flatten() {
            thread.unpark();
        }
    };
    let mut connected = true;
    while connected || active.is_some() || !pending.is_empty() || !capacity.roots.is_empty() {
        let mut completed = false;
        // Give each admitted command, the writer, and the active capacity
        // cursor a turn. Never sleep on the channel with an unfinished scan.
        let idle = active.is_none() && pending.is_empty() && capacity.roots.is_empty();
        let command = if idle {
            receiver.recv().ok()
        } else {
            match receiver.try_recv() {
                Ok(command) => Some(command),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    connected = false;
                    None
                }
            }
        };
        if let Some(command) = command {
            match command.operation {
                Operation::Recover {
                    candidate,
                    profile,
                    reply,
                } => {
                    let _span = crate::native_pipeline::profile::span(
                        crate::native_pipeline::profile::Phase::IoRecover,
                    );
                    let recovered = match profile {
                        RecoveryProfile::Consensus => store.recover(candidate),
                        #[cfg(feature = "iroh-transport")]
                        RecoveryProfile::Journal { document_digest } => {
                            store.recover_journaled(candidate, document_digest)
                        }
                        #[cfg(feature = "iroh-transport")]
                        RecoveryProfile::PrivatePayment => store
                            .recover_private_payment_archive(candidate)
                            .map(|archive| archive.map(|archive| archive.into_stored())),
                    };
                    let _ = reply.send(recovered);
                    completed = true;
                }
                Operation::MetadataRead { keys, reply } => {
                    let _span = crate::native_pipeline::profile::span(
                        crate::native_pipeline::profile::Phase::IoMetadataRead,
                    );
                    let _ = reply.send(store.read_metadata(&keys));
                    completed = true;
                }
                Operation::MetadataApply { transition, reply } => {
                    let _span = crate::native_pipeline::profile::span(
                        crate::native_pipeline::profile::Phase::IoMetadataWrite,
                    );
                    let _ = reply.send(store.apply_metadata(&transition));
                    completed = true;
                }
                Operation::Persist { packet, reply } => {
                    pending.push_back((packet, reply, command.permit))
                }
                Operation::B2Capacity { root, reply } => {
                    capacity.enqueue(root, reply, command.permit);
                    // The queue slot is free again. Wake a backpressured
                    // sender now, even if the scan takes many more turns.
                    wake();
                }
                Operation::Nodes { hashes, reply } => {
                    let _span = crate::native_pipeline::profile::span(
                        crate::native_pipeline::profile::Phase::IoNodes,
                    );
                    let keys: Vec<_> = hashes
                        .iter()
                        .map(|hash| super::packet::node_key(*hash))
                        .collect();
                    let result = store.read_relative(&keys).and_then(|values| {
                        for (hash, value) in hashes.iter().zip(&values) {
                            if let Some(bytes) = value {
                                validate_state_node_bytes(hash, bytes)?;
                            }
                        }
                        Ok(values)
                    });
                    let _ = reply.send(result);
                    completed = true;
                }
                Operation::Value { root, key, reply } => {
                    let _ = reply.send(read_state_value(&store, root, &key));
                    completed = true;
                }
            }
        } else if idle {
            connected = false;
        }
        if active.is_none() {
            if let Some((packet, reply, permit)) = pending.pop_front() {
                match PersistProgress::new(&store, &packet) {
                    Ok(progress) => {
                        active = Some(WriteJob {
                            packet,
                            progress,
                            reply,
                            _permit: permit,
                        })
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        completed = true;
                    }
                }
            }
        }
        if let Some(job) = &mut active {
            let _span = crate::native_pipeline::profile::span(
                crate::native_pipeline::profile::Phase::IoPersist,
            );
            match job.progress.step(&store, &job.packet) {
                Ok(None) => {}
                result => {
                    let result = result
                        .and_then(|done| done.context("candidate persistence completion missing"));
                    let _ = job.reply.send(result);
                    completed = true;
                    active = None;
                }
            }
        }
        if completed {
            wake();
        }
        if capacity.step(&store, cache_bytes) {
            wake();
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod frontier_query_tests {
    use super::*;

    #[test]
    fn b2_capacity_yields_shares_the_active_root_and_rejects_missing_nodes() -> Result<()> {
        use crate::native_pipeline::state::tree::{empty_root, stage_state_update, StateChange};
        use std::cell::Cell;

        #[derive(Default)]
        struct Tree {
            nodes: BTreeMap<NodeHash, Vec<u8>>,
            reads: Cell<usize>,
        }
        impl StateNodeReader for Tree {
            fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
                self.reads.set(self.reads.get() + 1);
                Ok(self.nodes.get(hash).cloned())
            }
        }
        let mut tree = Tree::default();
        let changes = (0..BULK_KEYS)
            .map(|i| StateChange::Put {
                key: i.to_be_bytes().to_vec(),
                value: vec![1],
            })
            .collect::<Vec<_>>();
        let update = stage_state_update(&tree, empty_root(), &changes)?;
        tree.nodes = update.nodes().clone();
        tree.reads.set(0);
        let root = update.root();
        let lane = CapacityLane::default();
        let mut reads = CapacityReads::default();
        let submit = |reads: &mut CapacityReads, root: NodeHash| -> Result<_> {
            let (reply, receiver) = mpsc::channel();
            let bytes = root.len() + std::mem::size_of::<u16>();
            let permit = reserve(&lane.0, IoBudget::default(), bytes)?.unwrap();
            reads.enqueue(root, reply, permit);
            Ok(receiver)
        };
        let first = submit(&mut reads, root)?;
        assert!(!reads.step(&tree, 0));
        assert_eq!(tree.reads.get(), BULK_KEYS);
        assert!(matches!(first.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let missing = submit(&mut reads, [0; 32])?;
        let second = submit(&mut reads, root)?;
        let also_missing = submit(&mut reads, [0; 32])?;
        // Disable caching so a second walk would be visible in the read count.
        assert!(reads.step(&tree, 0));
        assert_eq!(first.try_recv()??, second.try_recv()??);
        assert_eq!(tree.reads.get(), tree.nodes.len());
        assert_eq!(lane.0.lock().unwrap().requests, 2);
        assert!(reads.step(&tree, 0));
        assert!(missing.try_recv()?.is_err());
        assert!(also_missing.try_recv()?.is_err());
        assert_eq!(tree.reads.get(), tree.nodes.len() + 1);
        assert_eq!(lane.0.lock().unwrap().requests, 0);
        assert!(!reads.step(&tree, 0));
        Ok(())
    }

    #[test]
    fn query_frontier_counts_one_bounded_reply_and_keeps_candidate_quota_separate() {
        let (sender, receiver) = mpsc::sync_channel(2);
        let mut service = IoService {
            sender,
            worker: thread::spawn(|| {}),
            usage: Arc::new(Mutex::new(Usage::default())),
            budget: IoBudget {
                requests: 1,
                bytes: 128 * 1024,
            },
            recovery_bytes: 1024,
        };
        let client = service.read_client().unwrap();
        let lane = CapacityLane::default();
        let mut capacity = service.try_b2_capacity(&lane, [7; 32]).unwrap().unwrap();
        assert!(service.try_b2_capacity(&lane, [7; 32]).unwrap().is_none());
        let Command { operation, permit } = receiver.try_recv().unwrap();
        let Operation::B2Capacity { root, reply } = operation else {
            panic!("capacity lane changed operation")
        };
        assert_eq!(root, [7; 32]);
        assert_eq!(service.usage.lock().unwrap().requests, 0);
        reply.send(Ok(16)).unwrap();
        drop(permit);
        assert!(service.try_b2_capacity(&lane, [7; 32]).unwrap().is_none());
        assert_eq!(client.budget.requests, 1);
        assert_eq!(client.budget.bytes, BULK_KEYS * (32 + 291 + 1));
        assert!(client.try_read_nodes(Vec::new()).is_err());
        assert!(client.try_read_nodes(vec![[1; 32]; 65]).is_err());
        let mut ticket = client.try_read_nodes(vec![[1; 32]; 64]).unwrap().unwrap();
        assert!(client.try_read_nodes(vec![[2; 32]]).unwrap().is_none());
        // Neither the held query nor the capacity reply reserves a candidate slot.
        let candidate = service.try_read_nodes(vec![[3; 32]]).unwrap().unwrap();
        assert_eq!(service.usage.lock().unwrap().requests, 1);
        assert_eq!(client.usage.lock().unwrap().requests, 1);
        assert_eq!(capacity.try_take().unwrap(), Some(16));
        assert_eq!(lane.0.lock().unwrap().requests, 0);
        let Command { operation, permit } = receiver.recv().unwrap();
        let Operation::Nodes { hashes, reply } = operation else {
            panic!("frontier lane changed operation")
        };
        assert_eq!(hashes.len(), 64);
        reply.send(Ok(vec![None; 64])).unwrap();
        drop(permit);
        // Completed but unconsumed data still owns the full reply reservation.
        assert!(client.try_read_nodes(vec![[2; 32]]).unwrap().is_none());
        assert_eq!(ticket.try_take().unwrap().unwrap().len(), 64);
        assert_eq!(client.usage.lock().unwrap().requests, 0);
        assert!(ticket.try_take().is_err());
        drop(candidate);
        // Reply-shape accounting must not override an owner's smaller limit
        // or multiply a large request count into an unconfigured byte budget.
        service.budget.bytes = 1024;
        let limited = service.read_client().unwrap();
        assert_eq!(limited.budget.bytes, 1024);
        assert!(limited.try_read_nodes(vec![[4; 32]; 64]).is_err());
        drop(limited);
        service.budget.requests = 65_536;
        service.budget.bytes = 128 * 1024 * 1024;
        let many = service.read_client().unwrap();
        assert_eq!(many.budget.bytes, service.budget.bytes);
        drop(many);
        drop(receiver);
        service.shutdown().unwrap();
    }
}
