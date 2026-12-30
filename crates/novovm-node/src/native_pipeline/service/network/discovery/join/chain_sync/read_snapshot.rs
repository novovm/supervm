//! Serve a certified, immutable client cache without a resident validator.
use super::{
    checkpoint_root_in, minimum_checkpoint, profile_base, read_installed_profile,
    state_tip_readiness, uca_authority::published, validate_parent, wall_ms, FinalityVerifier,
    MinimumFinalizedCheckpoint, ParentPoint,
};
use crate::native_pipeline::{
    consensus::statement::finalized_header,
    persistence::{DetachedCandidateArchive, StorageDomain},
    service::rpc::hex,
    state::tree::{
        validate_state_node_bytes, verify_state_node_ancestry, visit_state_leaves, NodeHash,
        StateNodeReader,
    },
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::native_query::{
    Answer, ArchiveChunk, ArchiveSelector, ObjectSelector, Query, QueryError, StateNodePayload,
    StateNodeSelector, Status, ARCHIVE_CHUNK_BYTES, MAX_ARCHIVE_PROOF_BYTES, MAX_STATE_NODE_BYTES,
};
use novovm_relay::transport_identity::load_transport_verifier;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

const MAX_DIGEST_INDEX_BYTES: u64 = 256 * 1024 * 1024;

struct Scan<'a> {
    deadline: Instant,
    cancelled: Option<Arc<AtomicBool>>,
    export: Option<&'a Path>,
    archive: Option<(&'a Path, &'a mut ArchiveAudit)>,
}

#[derive(Default)]
struct ArchiveAudit {
    body_bytes: u64,
    digest: Sha256,
}

// Only the hashes reached by the existing authenticated Patricia traversal
// enter the private staging directory. A failed scan never publishes it.
struct CopyNodes<'a> {
    input: &'a SnapshotNodes,
    output: PathBuf,
}

fn store_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

impl StateNodeReader for CopyNodes<'_> {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        let bytes = self.input.read_node(hash)?;
        if let Some(data) = &bytes {
            store_new(&self.output.join(format!("{}.node", hex(hash))), data)?;
        }
        Ok(bytes)
    }
}

pub struct ReadSnapshot {
    headers: PathBuf,
    nodes: SnapshotNodes,
    // One digest per height, on an anonymous private temporary file. Only one
    // verified header stays in memory while its chunks are being served.
    proof_index: fs::File,
    first_height: u64,
    cached_header: Option<(u64, [u8; 32], Vec<u8>)>,
    archive: Option<DetachedCandidateArchive>,
    cached_body: Option<(u64, [u8; 32], Vec<u8>)>,
    tip: ParentPoint,
    previous_tip: Option<ParentPoint>,
    minimum: Option<MinimumFinalizedCheckpoint>,
    verifier: Arc<FinalityVerifier>,
}

pub(in super::super) struct SnapshotRefresh {
    headers: PathBuf,
    nodes: PathBuf,
    first_height: u64,
    parent: ParentPoint,
    minimum: Option<MinimumFinalizedCheckpoint>,
    verifier: Arc<FinalityVerifier>,
}

pub(in super::super) struct SnapshotAdvance {
    parent: ParentPoint,
    tip: ParentPoint,
    suffix: fs::File,
}

impl ReadSnapshot {
    /// Opens a fixed snapshot through an explicitly selected certified height.
    /// The input is the installed Client data root. No identity file is opened.
    pub fn open(
        data: &Path,
        profile_path: &Path,
        profile_sha256: &str,
        height: u64,
        max_state_nodes: NonZeroUsize,
        verify_deadline: Instant,
    ) -> Result<Self> {
        Self::open_cancellable(
            data,
            profile_path,
            profile_sha256,
            height,
            max_state_nodes,
            verify_deadline,
            None,
        )
    }

    pub(in super::super) fn open_cancellable(
        data: &Path,
        profile_path: &Path,
        profile_sha256: &str,
        height: u64,
        max_state_nodes: NonZeroUsize,
        verify_deadline: Instant,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        Self::scan(
            data,
            profile_path,
            profile_sha256,
            height,
            max_state_nodes,
            Scan {
                deadline: verify_deadline,
                cancelled,
                export: None,
                archive: None,
            },
        )
        .map(|(snapshot, _)| snapshot)
    }

    /// Reverify the pinned header prefix and the entire selected state offline.
    /// When exporting, only publish a fresh, independently reopenable data root.
    /// No signing journal, node identity, candidate archive or prior states.
    pub fn checkpoint_state(
        data: &Path,
        profile_path: &Path,
        profile_sha256: &str,
        height: u64,
        max_state_nodes: NonZeroUsize,
        verify_deadline: Instant,
        output_parent: Option<&Path>,
    ) -> Result<serde_json::Value> {
        let stage = output_parent
            .map(|parent| -> Result<_> {
                ensure!(
                    parent.is_absolute() && plain_directory(parent),
                    "expected a local output directory without links"
                );
                let parent = parent.canonicalize()?;
                let source = data.canonicalize()?;
                ensure!(
                    !parent.starts_with(&source),
                    "output must be outside the original state cache"
                );
                Ok(tempfile::Builder::new()
                    .prefix(".current-")
                    .tempdir_in(parent)?)
            })
            .transpose()?;
        let (verified, count) = Self::scan(
            data,
            profile_path,
            profile_sha256,
            height,
            max_state_nodes,
            Scan {
                deadline: verify_deadline,
                cancelled: None,
                export: stage.as_ref().map(|dir| dir.path()),
                archive: None,
            },
        )?;
        let mut result = serde_json::json!({
            "kind":"verified_current_state",
            "height":verified.tip.height,
            "state_root":hex(&verified.tip.state_root),
            "block_hash":hex(&verified.tip.block_hash),
            "state_nodes":count,
            "headers":height - verified.first_height + 1,
        });
        if let Some(stage) = stage {
            result["data_root"] = serde_json::Value::String(
                stage
                    .path()
                    .to_str()
                    .context("checkpoint path is not UTF-8")?
                    .to_owned(),
            );
            let _ = stage.keep();
        }
        Ok(result)
    }

    /// Operator-only check of an offline, same-domain archive. Verify every
    /// canonical body against its own authenticated header as that header is
    /// read. Never copy private transactions into the public state snapshot.
    pub fn audit_archive(
        data: &Path,
        profile_path: &Path,
        profile_sha256: &str,
        height: u64,
        max_state_nodes: NonZeroUsize,
        deadline: Instant,
        archive: &Path,
    ) -> Result<serde_json::Value> {
        let start = Instant::now();
        let mut audit = ArchiveAudit::default();
        let (snapshot, nodes) = Self::scan(
            data,
            profile_path,
            profile_sha256,
            height,
            max_state_nodes,
            Scan {
                deadline,
                cancelled: None,
                export: None,
                archive: Some((archive, &mut audit)),
            },
        )?;
        Ok(serde_json::json!({
            "kind":"verified_detached_archive",
            "height":height,
            "block_hash":hex(&snapshot.tip.block_hash),
            "state_root":hex(&snapshot.tip.state_root),
            "state_nodes":nodes,
            "body_bytes":audit.body_bytes,
            "archive_digest":format!("{:x}", audit.digest.finalize()),
            "local_verify_ms":start.elapsed().as_millis(),
        }))
    }

    fn scan(
        data: &Path,
        profile_path: &Path,
        profile_sha256: &str,
        height: u64,
        max_state_nodes: NonZeroUsize,
        scan: Scan<'_>,
    ) -> Result<(Self, usize)> {
        let Scan {
            deadline: verify_deadline,
            cancelled,
            export,
            archive,
        } = scan;
        let profile = read_installed_profile(profile_path, Some(profile_sha256))?;
        let (domain, anchor) = profile.verification_domain()?;
        validate_parent(&anchor)?;
        ensure!(
            height > anchor.height,
            "snapshot must contain a finalized successor"
        );
        // Relative to the trusted anchor: cap temporary disk, not chain height.
        ensure!(
            height - anchor.height <= MAX_DIGEST_INDEX_BYTES / 32,
            "snapshot digest index exceeds 256 MiB; use a nearer trusted anchor"
        );
        let minimum = minimum_checkpoint(&profile);
        state_tip_readiness(minimum, height, wall_ms()?)?;
        let library = profile_base(profile_path)?.join(&profile.library);
        let verifier = Arc::new(FinalityVerifier::new(
            &domain,
            load_transport_verifier(&library, &profile.library_sha256)?,
        ));
        let headers = checkpoint_root_in(data, &profile, anchor)?;
        let nodes = headers.join("state-nodes");
        ensure!(
            data.is_absolute()
                && headers.strip_prefix(data).is_ok()
                && headers
                    .ancestors()
                    .take_while(|path| *path != data)
                    .all(plain_directory)
                && plain_directory(data)
                && plain_directory(&nodes),
            "snapshot cache must use existing directories without links"
        );
        // Canonical paths also allow ordinary Windows readers to use long cache names.
        let headers = headers.canonicalize()?;
        let nodes = nodes.canonicalize()?;
        ensure!(
            headers.starts_with(data.canonicalize()?) && nodes == headers.join("state-nodes"),
            "snapshot cache resolved outside its data root"
        );
        let mut nodes = SnapshotNodes {
            directory: nodes,
            verify_deadline: Some(verify_deadline),
            cancelled,
        };
        let destination = export
            .map(|data| checkpoint_root_in(data, &profile, anchor))
            .transpose()?;
        if let Some(path) = &destination {
            fs::create_dir_all(path.join("state-nodes"))?;
        }
        let mut audit = if let Some((path, result)) = archive {
            ensure!(
                anchor.height == 0 && path.is_absolute() && plain_directory(path),
                "full archive requires the genesis anchor and a detached directory"
            );
            let store = DetachedCandidateArchive::open(
                path,
                StorageDomain {
                    chain_id: profile.chain_id,
                    genesis_config_commitment: profile.genesis,
                    protocol_commitment: profile.protocol,
                },
            )?;
            result.digest.update(b"NOVONET/full-archive/v1\0");
            result.digest.update(profile.genesis);
            result.digest.update(profile.protocol);
            result.digest.update(profile.chain_id.to_be_bytes());
            Some((store, result))
        } else {
            None
        };
        let mut proof_index = BufWriter::new(tempfile::tempfile()?);
        let first_height = anchor.height + 1;
        let mut tip = anchor;
        for next in first_height..=height {
            ensure!(
                nodes
                    .cancelled
                    .as_ref()
                    .is_none_or(|stop| !stop.load(Ordering::Relaxed)),
                "snapshot verification stopped"
            );
            ensure!(
                Instant::now() < verify_deadline,
                "snapshot verification deadline elapsed"
            );
            let bytes = read_cache_file(&header_path(&headers, next), finalized_header::MAX_BYTES)
                .with_context(|| format!("reading cached header at height {next}"))?;
            tip = verifier
                .verify_header(&bytes, &tip)
                .with_context(|| format!("verifying cached header at height {next}"))?
                .point();
            ensure!(tip.height == next, "cached header height mismatch");
            if let Some(pin) = minimum {
                pin.check(tip)?;
            }
            if let Some(path) = &destination {
                store_new(&header_path(path, next), &bytes)?;
            }
            let digest: [u8; 32] = Sha256::digest(&bytes).into();
            if let Some((store, result)) = &mut audit {
                let body = finalized_header::archived_body(&bytes, digest, |id, context| {
                    store.read_finalized_body(id, context)
                })
                .with_context(|| format!("archive body verification failed at height {next}"))?;
                ensure!(
                    !body.is_empty() && body.len() <= MAX_ARCHIVE_PROOF_BYTES,
                    "archive body cannot be served"
                );
                let length = u64::try_from(body.len())?;
                result.body_bytes = result
                    .body_bytes
                    .checked_add(length)
                    .context("archive size overflow")?;
                result.digest.update(next.to_be_bytes());
                result.digest.update(tip.block_hash);
                result.digest.update(length.to_be_bytes());
                result.digest.update(&body);
            }
            proof_index.write_all(&digest)?;
        }
        let writer = destination.as_ref().map(|path| CopyNodes {
            input: &nodes,
            output: path.join("state-nodes"),
        });
        let reader: &dyn StateNodeReader = match &writer {
            Some(output) => output,
            None => &nodes,
        };
        let count = visit_state_leaves(
            reader,
            tip.state_root,
            max_state_nodes.get(),
            &mut |_, _| Ok(()),
        )
        .context("verifying complete cached snapshot state")?;
        state_tip_readiness(minimum, tip.height, wall_ms()?)?;
        ensure!(
            Instant::now() < verify_deadline,
            "snapshot verification deadline elapsed"
        );
        nodes.verify_deadline = None;
        nodes.cancelled = None;
        Ok((
            Self {
                headers,
                nodes,
                proof_index: proof_index.into_inner()?,
                first_height,
                cached_header: None,
                archive: None,
                cached_body: None,
                tip,
                previous_tip: None,
                minimum,
                verifier,
            },
            count,
        ))
    }

    pub(in super::super) fn attach_archive(
        &mut self,
        path: &Path,
        profile: &super::Profile,
    ) -> Result<()> {
        self.archive = Some(DetachedCandidateArchive::open(
            path,
            StorageDomain {
                chain_id: profile.chain_id,
                genesis_config_commitment: profile.genesis,
                protocol_commitment: profile.protocol,
            },
        )?);
        self.body(ArchiveSelector {
            height: self.tip.height,
            offset: 0,
            digest: [0; 32],
        })
        .context("detached archive cannot supply the verified snapshot tip")?;
        Ok(())
    }

    pub(in super::super) fn refresh(&self) -> SnapshotRefresh {
        SnapshotRefresh {
            headers: self.headers.clone(),
            nodes: self.nodes.directory.clone(),
            first_height: self.first_height,
            parent: self.tip,
            minimum: self.minimum,
            verifier: self.verifier.clone(),
        }
    }

    pub(in super::super) fn advance(&mut self, mut prepared: SnapshotAdvance) -> Result<u64> {
        ensure!(
            prepared.parent == self.tip,
            "snapshot refresh parent changed"
        );
        state_tip_readiness(self.minimum, prepared.tip.height, wall_ms()?)?;
        self.proof_index.seek(SeekFrom::Start(
            (self.tip.height - self.first_height + 1) * 32,
        ))?;
        // Until the copy succeeds, any bytes beyond the current tip are invisible.
        io::copy(&mut prepared.suffix, &mut self.proof_index)?;
        self.previous_tip = Some(self.tip);
        self.tip = prepared.tip;
        Ok(self.tip.height)
    }

    pub(in super::super) fn published_proofs(
        &self,
    ) -> impl Fn(ObjectSelector) -> Answer + Clone + Send + use<> {
        let headers = self.headers.clone();
        move |selector| {
            published::read_chunk(&headers, selector)
                .map(Answer::UcaOriginProof)
                .unwrap_or(Answer::Error(QueryError::Unavailable))
        }
    }

    pub fn answer(&mut self, query: &Query) -> Answer {
        let unavailable = Answer::Error(QueryError::Unavailable);
        if wall_ms()
            .and_then(|now| {
                state_tip_readiness(self.minimum, self.tip.height, now).map_err(Into::into)
            })
            .is_err()
        {
            return unavailable;
        }
        match query {
            Query::Status => Answer::Status(self.status()),
            Query::FinalizedHeader(selector) => self.header(*selector).unwrap_or(unavailable),
            Query::FinalizedBody(selector) => self.body(*selector).unwrap_or(unavailable),
            Query::StateNode(selector) => self.state_node(selector).unwrap_or(unavailable),
            Query::StatePaths { height, root, keys } => {
                let matches = |tip: ParentPoint| (*height, *root) == (tip.height, tip.state_root);
                if !matches(self.tip) && !self.previous_tip.is_some_and(matches) {
                    return unavailable;
                }
                let mut paths =
                    crate::native_pipeline::state::tree::PathFrontier::new(*root, keys.as_slice());
                let mut nodes = Vec::new();
                let mut total = 0;
                while nodes.len() < novovm_protocol::native_query::MAX_RECEIPTS {
                    let next = paths.hashes().next();
                    let Some(hash) = next else { break };
                    let Ok(Some(bytes)) = self.nodes.read_node(&hash) else {
                        return unavailable;
                    };
                    total += bytes.len();
                    if total > ARCHIVE_CHUNK_BYTES {
                        break;
                    }
                    if paths.accept(&bytes).is_err() {
                        return unavailable;
                    }
                    nodes.push(StateNodePayload(bytes));
                }
                nodes
                    .try_into()
                    .map(Answer::StatePaths)
                    .unwrap_or(unavailable)
            }
            Query::UcaOriginProof(selector) => published::read_chunk(&self.headers, *selector)
                .map(Answer::UcaOriginProof)
                .unwrap_or(unavailable),
            _ => unavailable,
        }
    }

    fn status(&self) -> Status {
        let tip = self.tip;
        Status {
            height: tip.height,
            block_hash: tip.block_hash,
            state_root: tip.state_root,
            receipt_batch_commitment: tip.receipt_batch_commitment,
            state_version: tip.state_version,
            indexed_height: tip.height,
            current_height: tip.height,
            round: 0,
            recovering: false,
            projection_failed: false,
            pending: 0,
            apfl_rows: 0,
            integer_rows: 0,
            integer_plans: 0,
            rejected_inputs: 0,
        }
    }

    fn header(&mut self, selector: ArchiveSelector) -> Option<Answer> {
        let start = selector.offset as usize;
        if !(self.first_height..=self.tip.height).contains(&selector.height)
            || start >= finalized_header::MAX_BYTES
            || !start.is_multiple_of(ARCHIVE_CHUNK_BYTES)
            || (start == 0 && selector.digest != [0; 32])
        {
            return None;
        }
        self.load_verified_header(selector.height, (start != 0).then_some(selector.digest))?;
        archive_chunk(self.cached_header.as_ref()?, selector).map(Answer::FinalizedHeader)
    }

    fn load_verified_header(&mut self, height: u64, continuation: Option<[u8; 32]>) -> Option<()> {
        if !self
            .cached_header
            .as_ref()
            .is_some_and(|(cached, _, _)| *cached == height)
        {
            // Check the small immutable index before reading a proof. A wrong
            // continuation digest cannot trigger a full file read or hashing.
            let offset = height.checked_sub(self.first_height)?.checked_mul(32)?;
            self.proof_index.seek(SeekFrom::Start(offset)).ok()?;
            let mut digest = [0; 32];
            self.proof_index.read_exact(&mut digest).ok()?;
            if continuation.is_some_and(|pin| pin != digest) {
                return None;
            }
            self.cached_header = None;
            let bytes = read_cache_file(
                &header_path(&self.headers, height),
                finalized_header::MAX_BYTES,
            )
            .ok()?;
            if <[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                return None;
            }
            self.cached_header = Some((height, digest, bytes));
        }
        Some(())
    }

    /// The index is built once from a trusted checkpoint by verify_header.
    /// Require the very same tip and one exact certified statement per source
    /// height, including the immediate parent. No fallback to a height lookup.
    pub(crate) fn check_spend_sources(
        &mut self,
        spend: &crate::native_pipeline::execution::plan::BatchContext,
        sources: &[&crate::native_pipeline::persistence::packet::ReplayedConfidentialArchive<'_>],
    ) -> Result<()> {
        finalized_header::check_spend_tip(spend, &self.tip)?;
        let mut heights = std::collections::BTreeSet::new();
        for source in sources {
            let context = source.source_context();
            let height = context.height;
            ensure!(
                context.chain_id == spend.chain_id
                    && context.genesis_config_commitment == spend.genesis_config_commitment
                    && context.protocol_commitment == spend.protocol_commitment
                    && (self.first_height..=self.tip.height).contains(&height)
                    && heights.insert(height),
                "wrong, duplicate or uncovered confidential source"
            );
            self.load_verified_header(height, None)
                .context("missing certified confidential source header")?;
            let (_, digest, bytes) = self
                .cached_header
                .as_ref()
                .context("missing indexed header")?;
            source.check_indexed_header(bytes, *digest)?;
        }
        ensure!(
            !heights.is_empty(),
            "missing certified confidential sources"
        );
        Ok(())
    }

    fn body(&mut self, selector: ArchiveSelector) -> Option<Answer> {
        self.archive.as_ref()?;
        if !(self.first_height..=self.tip.height).contains(&selector.height)
            || (selector.offset as usize) >= MAX_ARCHIVE_PROOF_BYTES
            || !(selector.offset as usize).is_multiple_of(ARCHIVE_CHUNK_BYTES)
            || ((selector.offset == 0) != (selector.digest == [0; 32]))
        {
            return None;
        }
        if !self
            .cached_body
            .as_ref()
            .is_some_and(|(height, _, _)| *height == selector.height)
        {
            if selector.offset != 0 {
                return None;
            }
            self.load_verified_header(selector.height, None)?;
            let (_, digest, header) = self.cached_header.as_ref()?;
            let archive = self.archive.as_ref()?;
            let body = finalized_header::archived_body(header, *digest, |id, context| {
                archive.read_finalized_body(id, context)
            })
            .ok()?;
            if body.len() > MAX_ARCHIVE_PROOF_BYTES {
                return None;
            }
            self.cached_body = Some((selector.height, Sha256::digest(&body).into(), body));
        }
        archive_chunk(self.cached_body.as_ref()?, selector).map(Answer::FinalizedBody)
    }

    fn state_node(&self, selector: &StateNodeSelector) -> Option<Answer> {
        let matches =
            |tip: ParentPoint| (selector.height, selector.root) == (tip.height, tip.state_root);
        if (!matches(self.tip) && !self.previous_tip.is_some_and(matches))
            || verify_state_node_ancestry(selector.root, selector.hash, &selector.ancestry).is_err()
        {
            return None;
        }
        let bytes = self.nodes.read_node(&selector.hash).ok()??;
        validate_state_node_bytes(&selector.hash, &bytes).ok()?;
        Some(Answer::StateNode(StateNodePayload(bytes)))
    }
}

fn archive_chunk(
    (_, digest, bytes): &(u64, [u8; 32], Vec<u8>),
    selector: ArchiveSelector,
) -> Option<ArchiveChunk> {
    let start = selector.offset as usize;
    if start >= bytes.len() || (start != 0 && selector.digest != *digest) {
        return None;
    }
    let end = (start + ARCHIVE_CHUNK_BYTES).min(bytes.len());
    Some(ArchiveChunk {
        digest: *digest,
        total_bytes: u32::try_from(bytes.len()).ok()?,
        data: bytes[start..end].to_vec(),
    })
}

impl SnapshotRefresh {
    pub(in super::super) fn prepare(
        self,
        max_nodes: NonZeroUsize,
        deadline: Instant,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Option<SnapshotAdvance>> {
        let mut tip = self.parent;
        let mut suffix: Option<BufWriter<fs::File>> = None;
        while let Some(next) = tip.height.checked_add(1) {
            ensure!(
                !cancelled.load(Ordering::Relaxed),
                "snapshot refresh stopped"
            );
            ensure!(
                Instant::now() < deadline,
                "snapshot refresh deadline elapsed"
            );
            let bytes = match read_cache_file(
                &header_path(&self.headers, next),
                finalized_header::MAX_BYTES,
            ) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error).context("reading cached snapshot successor"),
            };
            ensure!(
                next - self.first_height < MAX_DIGEST_INDEX_BYTES / 32,
                "snapshot digest index exceeds 256 MiB; use a nearer trusted anchor"
            );
            tip = self.verifier.verify_header(&bytes, &tip)?.point();
            ensure!(tip.height == next, "cached header height mismatch");
            if let Some(minimum) = self.minimum {
                minimum.check(tip)?;
            }
            let writer = match &mut suffix {
                Some(writer) => writer,
                None => suffix.insert(BufWriter::new(tempfile::tempfile()?)),
            };
            writer.write_all(&Sha256::digest(bytes))?;
        }
        let Some(suffix) = suffix else {
            return Ok(None);
        };
        let nodes = SnapshotNodes {
            directory: self.nodes,
            verify_deadline: Some(deadline),
            cancelled: Some(cancelled),
        };
        visit_state_leaves(&nodes, tip.state_root, max_nodes.get(), &mut |_, _| Ok(()))
            .context("verifying complete successor snapshot state")?;
        state_tip_readiness(self.minimum, tip.height, wall_ms()?)?;
        ensure!(
            Instant::now() < deadline,
            "snapshot refresh deadline elapsed"
        );
        let mut suffix = suffix.into_inner()?;
        suffix.rewind()?;
        Ok(Some(SnapshotAdvance {
            parent: self.parent,
            tip,
            suffix,
        }))
    }
}

pub(super) struct SnapshotNodes {
    directory: PathBuf,
    verify_deadline: Option<Instant>,
    cancelled: Option<Arc<AtomicBool>>,
}

impl SnapshotNodes {
    pub(super) fn proof_source(directory: PathBuf) -> Result<Self> {
        ensure!(
            plain_directory(&directory),
            "UCA proof state cache missing or linked"
        );
        Ok(Self {
            directory,
            verify_deadline: None,
            cancelled: None,
        })
    }
}

impl StateNodeReader for SnapshotNodes {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        ensure!(
            self.cancelled
                .as_ref()
                .is_none_or(|stop| !stop.load(Ordering::Relaxed)),
            "snapshot refresh stopped"
        );
        ensure!(
            self.verify_deadline.is_none_or(|end| Instant::now() < end),
            "snapshot verification deadline elapsed"
        );
        let path = self.directory.join(format!("{}.node", hex(hash)));
        match read_cache_file(&path, MAX_STATE_NODE_BYTES) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn header_path(directory: &Path, height: u64) -> PathBuf {
    directory.join(format!("{height:020}.proof"))
}

pub(super) fn plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(super) fn open_cache_file(path: &Path, max: usize) -> io::Result<(fs::File, u64)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid snapshot cache file");
    // Reject links and special files before opening, and check the opened handle again.
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || is_link(&metadata) || metadata.len() > max as u64 {
        return Err(invalid());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) || metadata.len() > max as u64 {
        return Err(invalid());
    }
    Ok((file, metadata.len()))
}

pub(super) fn read_cache_file(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let (file, _) = open_cache_file(path, max)?;
    let mut bytes = Vec::new();
    file.take((max + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid snapshot cache file",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
