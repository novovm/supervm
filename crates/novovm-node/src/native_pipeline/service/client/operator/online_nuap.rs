//! Online QC verification for a known ordered qualification block, without a store.
use super::*;
use crate::native_pipeline::{
    business::uca_application::ApplicationGrantBodyV1,
    consensus::statement::ParentPoint,
    execution::plan::ordered_receipt_commitment,
    service::{config::GenesisConfig, native_asset_plan_budget},
};
use native_query::ApplicationCommandStatusV1;
use novovm_protocol::nov_network as net;
use novovm_protocol::uca_application::SignedApplicationGrantV1;
use receipt_proof::{Download, FinalityVerifier};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

/// A hint about order only. Even the first row can be in the middle of
/// the caller's manifest. Never remove anything until the original exact
/// set validator sees the completely decoded block.
struct LocalRows<'a> {
    paths: &'a [PathBuf],
    prefix_rows: Vec<Vec<u8>>,
    by_hash: HashMap<[u8; 32], usize>,
    by_command: HashMap<[u8; 32], usize>,
    remaining: BTreeSet<usize>,
}

impl LocalRows<'_> {
    fn input(&self, index: usize, limit: usize) -> Option<Vec<u8>> {
        if let Some(bytes) = self.prefix_rows.get(index) {
            return (bytes.len() <= limit).then(|| bytes.clone());
        }
        read_bounded(self.paths.get(index)?, limit).ok()
    }

    // IDs name local signed rows. Do not consume them until the existing
    // exact-set check. ML-DSA, certified plan and receipts are still mandatory.
    fn resolve_reference(
        &self,
        encoded: &[u8],
        count: usize,
        context: crate::native_pipeline::execution::plan::BatchContext,
        limits: DecodeLimits,
    ) -> Result<Vec<Vec<u8>>> {
        use crate::native_pipeline::consensus::transport;
        let transport::Message::ApplicationBodyReference {
            context: actual,
            transactions,
            body_id,
        } = transport::decode(encoded, limits)?
        else {
            anyhow::bail!("wrong application reference type")
        };
        ensure!(
            actual == context && transactions.len() == count,
            "wrong application reference context or count"
        );
        let originals = self.resolve_ids(&transactions, limits)?;
        ensure!(
            transport::body_id(&context, &originals, limits)? == body_id,
            "application reference differs from signed originals"
        );
        Ok(originals)
    }

    fn resolve_ids(&self, ids: &[[u8; 32]], limits: DecodeLimits) -> Result<Vec<Vec<u8>>> {
        ensure!(
            !ids.is_empty() && ids.len() <= limits.transactions,
            "application reference count"
        );
        let mut left = limits.body_bytes;
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(ids.len());
        for id in ids {
            let index = *self.by_command.get(id).context("unsubmitted command ID")?;
            ensure!(
                self.remaining.contains(&index) && seen.insert(index),
                "consumed or repeated command ID"
            );
            let row = self
                .input(index, left.min(limits.transaction_bytes))
                .context("missing or oversized original")?;
            left -= row.len();
            rows.push(row);
        }
        Ok(rows)
    }

    // A local trace can suggest the permutation, never its validity. Accept
    // only after an authorized first slice, matching the complete wire hash.
    // The original decoder, exact-set, QC, signatures, plan and receipts still run.
    fn hinted_body(
        &self,
        height: u64,
        prefix: &[u8],
        total: usize,
        digest: [u8; 32],
        count: usize,
        context: crate::native_pipeline::execution::plan::BatchContext,
    ) -> Option<Vec<u8>> {
        use crate::native_pipeline::consensus::transport;
        let dir = PathBuf::from(std::env::var_os("NOVOVM_ABCD_ORDER_HINT")?);
        if !dir.is_absolute() {
            return None;
        }
        let size = count.checked_mul(32)?;
        let hint = read_bounded(&dir.join(format!("{height}.sha256")), size).ok()?;
        if hint.len() != size {
            return None;
        }
        let mut raw_transactions = Vec::with_capacity(count);
        let budget = native_asset_plan_budget();
        let mut left = budget.body_bytes;
        let mut seen = BTreeSet::new();
        for hash in hint.chunks_exact(32) {
            let index = *self.by_hash.get(hash)?;
            if !self.remaining.contains(&index) || !seen.insert(index) {
                return None;
            }
            let raw = self.input(index, left.min(budget.transaction_bytes))?;
            left -= raw.len();
            raw_transactions.push(raw);
        }
        let limits = crate::native_pipeline::service::native_decode_limits(1, true);
        let bytes = transport::encode(
            &transport::Message::Body {
                context,
                raw_transactions,
            },
            limits,
        )
        .ok()?;
        if bytes.len() != total || !bytes.starts_with(prefix) {
            return None;
        }
        let observed: [u8; 32] = Sha256::digest(&bytes).into();
        (observed == digest).then_some(bytes)
    }

    fn reconstruct(
        &self,
        prefix: &[u8],
        total: usize,
        digest: [u8; 32],
        count: usize,
        context: crate::native_pipeline::execution::plan::BatchContext,
        limits: DecodeLimits,
    ) -> Option<Vec<u8>> {
        use crate::native_pipeline::consensus::transport;
        // Download has validated the consecutive slices, size and stable
        // digest. Use every complete row, including rows spanning slices.
        // A partial final row is covered by the full prefix comparison.
        let start = prefix.windows(4).position(|w| w == b"NUAP")?;
        let mut cursor = start.checked_sub(4)?;
        let mut seen = BTreeSet::new();
        let mut last = None;
        let mut raw_transactions = Vec::with_capacity(count);
        let budget = native_asset_plan_budget();
        let mut left = budget.body_bytes;
        while let Some(size) = prefix.get(cursor..cursor.checked_add(4)?) {
            let len = u32::from_be_bytes(size.try_into().ok()?) as usize;
            if len == 0 || len > left.min(budget.transaction_bytes) || seen.len() == count {
                return None;
            }
            cursor += 4;
            let Some(raw) = prefix.get(cursor..cursor.checked_add(len)?) else {
                break;
            };
            let key: [u8; 32] = Sha256::digest(raw).into();
            let index = *self.by_hash.get(&key)?;
            if !self.remaining.contains(&index) || !seen.insert(index) {
                return None;
            }
            last = Some(index);
            raw_transactions.push(raw.to_vec());
            left -= len;
            cursor += len;
        }
        let index = last?;
        for &i in self
            .remaining
            .range(index..)
            .chain(self.remaining.range(..index))
            .filter(|&i| !seen.contains(i))
            .take(count - seen.len())
        {
            let raw = self.input(i, left.min(budget.transaction_bytes))?;
            left -= raw.len();
            raw_transactions.push(raw);
        }
        let bytes = transport::encode(
            &transport::Message::Body {
                context,
                raw_transactions,
            },
            limits,
        )
        .ok()?;
        if bytes.len() != total || !bytes.starts_with(prefix) {
            return None;
        }
        let observed: [u8; 32] = Sha256::digest(&bytes).into();
        (observed == digest).then_some(bytes)
    }
}

/// Caller pins this entire file out of band. Parent is a previously verified
/// point, never the untrusted result of the node being queried.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    client: ClientConfig,
    genesis: GenesisConfig,
    initialization: crate::native_pipeline::service::config::uca_genesis::UcaInitializationConfigV2,
    parent: ParentPoint,
    /// Optional sibling file, never a trust anchor. The independent digest
    /// of the original novovmctl verification must be pinned at build time.
    #[serde(default)]
    verified_h0_report: Option<String>,
}

const TRUST_BYTES: usize = if net::ISOLATED_V4 {
    crate::native_pipeline::service::config::MAX_STARTUP_DOCUMENT_BYTES
} else {
    MAX_CLIENT_CONFIG_BYTES
};

fn checked_h0_report(raw: &[u8], pin: Option<&str>, trust: &[u8], library: &str) -> Result<()> {
    let pin = pin.context("missing build pin for verified V4 H0")?;
    ensure!(
        pin.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(raw))),
        "V4 H0 report digest mismatch"
    );
    let report: Value = serde_json::from_slice(raw)?;
    let data = &report["data"];
    let startup = &data["review_only_startup_fragment"];
    let trust: Value = serde_json::from_slice(trust)?;
    // The economic domain and roots alone do not commit to the randomized
    // approval signatures or all proof bytes. Match the entire verified input.
    ensure!(
        report["ok"] == true
            && report["command"] == "native-genesis"
            && data["action"] == "verify-approvals"
            && data["identity_and_asset_approvals_verified"] == true
            && data["expected_domain_verified"] == true
            && data["aoem_library_sha256"] == library
            && startup["genesis"].is_object()
            && startup["uca_initialization"].is_object()
            && startup["genesis"] == trust["genesis"]
            && startup["uca_initialization"] == trust["initialization"],
        "verified V4 H0 materials differ from pinned client inputs"
    );
    let hex = |hash: [u8; 32]| format!("{:x}", sha2::digest::Output::<Sha256>::from(hash));
    ensure!(
        data["observed_signing_domain"] == hex(net::GENESIS)
            && data["observed_initial_root"] == hex(net::INITIAL_ROOT)
            && data["observed_final_commitment"] == hex(net::FINAL_COMMITMENT)
            && data["isolated_v4_build"]
                == json!({
                    "NOVOVM_ISOLATED_V4_CHAIN": net::CHAIN_ID.to_string(),
                    "NOVOVM_ISOLATED_V4_GENESIS": hex(net::GENESIS),
                    "NOVOVM_ISOLATED_V4_INITIAL_ROOT": hex(net::INITIAL_ROOT),
                    "NOVOVM_ISOLATED_V4_FINAL_COMMITMENT": hex(net::FINAL_COMMITMENT),
                    "NOVOVM_ISOLATED_V4_VALIDATOR_SET": hex(net::VALIDATOR_SET),
                    "NOVOVM_ISOLATED_V4_TRANSPORT_BINDINGS": hex(net::TRANSPORT_BINDINGS),
                    "NOVOVM_ISOLATED_V4_ECONOMY": hex(net::ECONOMY),
                }),
        "verified V4 H0 report belongs to a different build"
    );
    Ok(())
}

#[test]
fn h0_success_claim_cannot_replace_the_independent_pin_or_approved_inputs() {
    // Malformed local input. The status booleans alone confer no authority.
    let raw = br#"{"ok":true,"command":"native-genesis","data":{"action":"verify-approvals","identity_and_asset_approvals_verified":true,"expected_domain_verified":true,"aoem_library_sha256":"lib","review_only_startup_fragment":{"genesis":{},"uca_initialization":{"approvals":[]}}}}"#;
    let changed = br#"{"genesis":{},"initialization":{"approvals":[1]}}"#;
    let pin = format!("{:x}", Sha256::digest(raw));
    assert!(checked_h0_report(raw, None, changed, "lib").is_err());
    let tampered = [&raw[..], b" "].concat();
    assert!(checked_h0_report(&tampered, Some(&pin), changed, "lib")
        .unwrap_err()
        .to_string()
        .contains("digest mismatch"));
    assert!(checked_h0_report(raw, Some(&pin), changed, "lib")
        .unwrap_err()
        .to_string()
        .contains("materials differ"));
}

impl Trust {
    fn check_h0(&self, path: &Path, trust_bytes: &[u8]) -> Result<()> {
        ensure!(
            net::ISOLATED_V4 && self.genesis.isolated_v4() && self.parent.height >= 2,
            "verified H0 reuse requires a post-enrollment isolated V4 checkpoint"
        );
        receipt_proof::validate_parent(&self.parent)?;
        self.initialization
            .validate_manifest(&self.genesis)?
            .v4_commitments(&self.initialization)?;
        if let Some(name) = &self.verified_h0_report {
            ensure!(
                name.ends_with(".json")
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "expected a sibling H0 report file"
            );
            let file = path.with_file_name(name);
            ensure!(
                file.symlink_metadata()?.is_file(),
                "expected a regular H0 report file"
            );
            checked_h0_report(
                &read_bounded(&file, TRUST_BYTES)?,
                option_env!("NOVOVM_ISOLATED_V4_H0_SHA256"),
                trust_bytes,
                &self.client.library_sha256,
            )?;
        }
        Ok(())
    }
}

fn qualification_client(config: &ClientConfig) -> bool {
    if net::ISOLATED_V4 {
        config.chain_id == net::CHAIN_ID
            && config.genesis == net::GENESIS
            && config.protocol == net::PROTOCOL
            && std::env::var_os("NOVOVM_ABCD_ORDER_HINT").is_none()
    } else {
        config.protocol == crate::native_pipeline::service::config::identity_only_protocol()
            && (7_000_000_000..8_000_000_000).contains(&config.chain_id)
    }
}

/// Check the verifier's identity and the signed requests' domain before
/// creating a submission marker. No network, signing or state mutation.
pub fn reader_id(path: &Path, pin: &str, requests: &[PathBuf]) -> Result<String> {
    let path = path.canonicalize()?;
    let bytes = read_bounded(&path, TRUST_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == pin,
        "trust pin mismatch"
    );
    let trust: Trust = serde_json::from_slice(&bytes)?;
    ensure!(qualification_client(&trust.client), "qualification only");
    if net::ISOLATED_V4 || trust.verified_h0_report.is_some() {
        ensure!(!requests.is_empty(), "missing V4 requests");
        trust.check_h0(&path, &bytes)?;
        let limit = native_asset_plan_budget().transaction_bytes;
        for file in requests {
            let raw = read_bounded(file, limit)?;
            let selector = SignedApplicationGrantV1::decode(&raw)?.intent.selector;
            ensure!(
                selector.chain_id == net::CHAIN_ID && selector.genesis == net::GENESIS,
                "wrong NUAP domain"
            );
        }
    }
    let (identity, _) = trust
        .client
        .identity(path.parent().context("trust directory")?)?;
    Ok(identity.peer_id())
}

/// A complete block is required: an isolated receipt cannot reconstruct the
/// candidate ID or ordered receipt commitment. No submission or signer RPC.
pub fn verify(path: &Path, sha256: &str, requests: &[PathBuf]) -> Result<Value> {
    run(path, sha256, requests, Scope::Block, None)
}

/// Verify a contiguous sequence of fresh authorizations in committed order.
/// One independently authenticated header per block. Reconstruct every receipt
/// from its signed input and reject any disagreement with the certified root.
pub fn series(path: &Path, sha256: &str, requests: &[PathBuf]) -> Result<Value> {
    run(path, sha256, requests, Scope::Series, None)
}

/// Match a set of signed inputs to the node's untrusted order. Release no
/// result until every block plan and ordered receipt root matches its QC.
pub fn unordered(path: &Path, sha256: &str, requests: &[PathBuf]) -> Result<Value> {
    run(path, sha256, requests, Scope::Unordered, None)
}

/// Start verification immediately after delivery, including H0 and input
/// indexing. The caller's original stage deadline also covers all waiting.
pub fn follow_unordered(
    path: &Path,
    sha256: &str,
    requests: &[PathBuf],
    until: Instant,
) -> Result<Value> {
    run(path, sha256, requests, Scope::Unordered, Some(until))
}

/// Read the next certificate only. No body request or transaction verification.
pub fn header(path: &Path, sha256: &str) -> Result<Value> {
    ensure!(net::ISOLATED_V4, "isolated V4 header only");
    run(path, sha256, &[], Scope::Header, None)
}

#[derive(Clone, Copy)]
enum Scope {
    Block,
    Series,
    Unordered,
    Header,
}

fn with_decision(
    mut report: Value,
    decision: &novovm_consensus::round_bft::VerifiedDecision,
    timestamp_unix_ms: u64,
) -> Value {
    use crate::native_pipeline::service::rpc::hex;
    let proposal = decision.proposal();
    report["round"] = json!(proposal.round);
    report["valid_round"] = json!(proposal.valid_round);
    report["proposer"] = json!(hex(&proposal.proposer_id));
    report["precommit_signers"] = json!(decision
        .certificate()
        .votes
        .iter()
        .map(|v| hex(&v.validator_id))
        .collect::<Vec<_>>());
    report["signed_weight"] = json!(decision.signed_weight());
    report["timestamp_unix_ms"] = json!(timestamp_unix_ms);
    report
}

// Status is an untrusted availability watermark from the same pinned peer.
// It cannot change the parent, supply a QC, or authorize any body read.
fn await_header(
    client: &mut NativeApplicationClient,
    height: u64,
    until: Instant,
    timeout: Duration,
) -> Result<u64> {
    let mut backoff = Duration::ZERO;
    loop {
        let now = Instant::now();
        ensure!(now < until, "H{height} finality observation deadline");
        match authority::query_reply(client, Query::Status, until.min(now + timeout))? {
            Answer::Status(status) => {
                ensure!(!status.projection_failed, "node archive projection failed");
                if !status.recovering && status.height >= height {
                    return Ok(status.height);
                }
            }
            Answer::Error(native_query::QueryError::Busy) => {}
            _ => anyhow::bail!("H{height} finality observation unavailable"),
        }
        // Back off on an unchanged tip using the observed reply time. Never
        // give a status request or the whole series a fresh stage budget.
        backoff = (backoff * 2).max(now.elapsed()).min(timeout / 32);
        std::thread::sleep(backoff.min(until.saturating_duration_since(Instant::now())));
    }
}

fn run(
    path: &Path,
    sha256: &str,
    requests: &[PathBuf],
    scope: Scope,
    until: Option<Instant>,
) -> Result<Value> {
    let series = matches!(scope, Scope::Series | Scope::Unordered);
    let discover = matches!(scope, Scope::Unordered);
    let header_only = matches!(scope, Scope::Header);
    let started = Instant::now();
    let path = path.canonicalize()?;
    let bytes = read_bounded(&path, TRUST_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == sha256,
        "trust pin mismatch"
    );
    let trust: Trust = serde_json::from_slice(&bytes)?;
    let config = &trust.client;
    let genesis = &trust.genesis;
    let initialization = &trust.initialization;
    let mut parent = trust.parent;

    receipt_proof::validate_parent(&parent)?;
    ensure!(
        qualification_client(config)
            && (genesis.identity_only()
                || (genesis.isolated_v4()
                    && initialization.version == 4
                    && parent.height >= 2
                    && (discover || header_only)))
            && config.chain_id == genesis.chain_id
            && config.genesis == genesis.genesis_config_commitment
            && config.protocol == genesis.protocol_commitment
            && config.validator_epoch == genesis.validator_epoch
            && serde_json::to_vec(&config.validators)? == serde_json::to_vec(&genesis.validators)?,
        "qualification domain mismatch"
    );
    let budget = native_asset_plan_budget();
    ensure!(
        (header_only && requests.is_empty())
            || (!header_only
                && !requests.is_empty()
                && (series || requests.len() <= budget.transactions)),
        "invalid NUAP count"
    );
    let base = path.parent().context("trust directory")?;
    let identity_start = Instant::now();
    let (identity, domain) = config.identity(base)?;
    let verifier = FinalityVerifier::new(&domain, identity.clone());
    let identity_us = identity_start.elapsed().as_micros();
    let runtime_start = Instant::now();
    let runtime = novovm_exec::AoemExecFacade::open(
        &base.join(&config.library),
        novovm_exec::AoemExecOpenOptions::default(),
    )?;
    let runtime_open_us = runtime_start.elapsed().as_micros();
    let genesis_start = Instant::now();
    let genesis_reused = trust.verified_h0_report.is_some();
    if genesis_reused {
        trust.check_h0(&path, &bytes)?;
    } else {
        let initial = initialization.verify(genesis, &runtime)?.into_state();
        if parent.height == 0 {
            ensure!(
                parent == crate::native_pipeline::service::native_genesis_parent(initial.root()),
                "wrong approved H0 parent"
            );
        }
    }
    let genesis_verify_us = genesis_start.elapsed().as_micros();
    let index_start = Instant::now();
    let mut expected = LocalRows {
        paths: requests,
        prefix_rows: Vec::new(),
        by_hash: HashMap::new(),
        by_command: HashMap::new(),
        remaining: BTreeSet::new(),
    };
    if discover {
        // Keep at most one plan's worth of already hashed input. Both prefix
        // guesses share these bytes, never authorization or signature results.
        let mut left = budget.body_bytes;
        for (i, file) in requests.iter().enumerate() {
            let raw = read_bounded(file, budget.transaction_bytes)?;
            let digest: [u8; 32] = Sha256::digest(&raw).into();
            if genesis.isolated_v4() {
                let id = SignedApplicationGrantV1::decode(&raw)?
                    .intent
                    .command_id()?;
                ensure!(
                    expected.by_command.insert(id, i).is_none(),
                    "duplicate application command ID"
                );
            }
            if i == expected.prefix_rows.len() && i < budget.transactions && raw.len() <= left {
                left -= raw.len();
                expected.prefix_rows.push(raw);
            }
            ensure!(
                expected.by_hash.insert(digest, i).is_none(),
                "duplicate input"
            );
            expected.remaining.insert(i);
        }
    }
    let input_index_us = index_start.elapsed().as_micros();
    let mut client = config.connect(identity, domain)?;
    let mut available = parent.height;
    let timeout = Duration::from_millis(config.timeout_ms);
    let mut ahead = None;
    let mut timings = Vec::new();
    let mut rest = requests;
    let mut blocks = 0usize;
    let mut query_us = 0u128;
    loop {
        let height = parent.height.checked_add(1).context("height overflow")?;
        let waiting = Instant::now();
        if let Some(limit) = until.filter(|_| height > available) {
            available = await_header(&mut client, height, limit, timeout)?;
        }
        let wait_us = waiting.elapsed().as_micros();
        let begin = Instant::now();
        let deadline = if series || header_only {
            begin
        } else {
            started
        } + timeout;
        let deadline = until.map_or(deadline, |limit| deadline.min(limit));
        let mut download = Download::header(height);
        let evidence = loop {
            ensure!(Instant::now() < deadline, "header verification deadline");
            let answer = if let Some((target, request, sent, expires)) = ahead.take() {
                ensure!(target == height, "prefetched height mismatch");
                authority::finish_query(&mut client, request, sent, deadline.min(expires))
            } else {
                authority::query_reply(&mut client, download.selector()?, deadline)
            }
            .with_context(|| format!("H{height} finalized header offset={}", download.offset()))?;
            if until.is_some() && matches!(&answer, Answer::Error(native_query::QueryError::Busy)) {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            if let Some(bytes) = download.accept(answer).with_context(|| {
                format!(
                    "H{height} finalized header rejected offset={}",
                    download.offset()
                )
            })? {
                break bytes;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let fetch_us = begin.elapsed().as_micros();
        let qc = Instant::now();
        let (header, decision) = verifier.verify_header_with_decision(&evidence, &parent)?;
        let qc_us = qc.elapsed().as_micros();
        let context = *header.execution_context();
        let point = header.point();
        query_us += begin.elapsed().as_micros();
        let count = usize::try_from(header.transaction_count())?;
        if header_only {
            ensure!(
                Instant::now() < deadline,
                "H{height} header verification deadline"
            );
            return Ok(with_decision(
                json!({
                    "kind": "certified_finalized_header_only",
                    "verified_header": true, "transactions_verified": false,
                    "chain_id": genesis.chain_id, "height": height, "point": point,
                    "header_sha256": format!("{:x}", Sha256::digest(&evidence)),
                    "certified_transaction_count": count,
                    "genesis_reused": genesis_reused, "genesis_verify_us": genesis_verify_us,
                    "header_fetch_us": fetch_us, "qc_us": qc_us,
                }),
                &decision,
                context.timestamp_unix_ms,
            ));
        }
        ensure!(
            count > 0
                && count <= budget.transactions
                && count <= rest.len()
                && (series || count == rest.len()),
            "unexpected certified count"
        );
        let (block, tail) = rest.split_at(count);
        let mut signed = Vec::new();
        let mut hashes = Vec::new();
        let mut remaining = budget.body_bytes;
        let body_start = Instant::now();
        let mut chunks = 0usize;
        let mut reconstructed = false;
        let mut hinted = false;
        let mut reference_chunks = 0usize;
        let mut reference_bytes = 0usize;
        let mut body_bytes = 0usize;
        // Request the validators' ordered locator under this reader's body
        // grant, within the same deadline. Only an explicitly unavailable
        // locator can fall back to the original authenticated body query.
        let reference = if discover && genesis.isolated_v4() {
            let limits = crate::native_pipeline::service::native_decode_limits(1, true);
            let size = crate::native_pipeline::consensus::transport::reference_size(count, limits)?;
            let mut download = Download::application_reference(height, size);
            loop {
                ensure!(
                    Instant::now() < deadline,
                    "H{height} reference verification deadline"
                );
                let reply = authority::query_reply(&mut client, download.selector()?, deadline)
                    .with_context(|| {
                        format!("H{height} finalized reference offset={}", download.offset())
                    })?;
                match &reply {
                    Answer::Error(native_query::QueryError::Busy) => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Answer::Error(native_query::QueryError::Unavailable)
                        if download.offset() == 0 =>
                    {
                        break None
                    }
                    Answer::FinalizedApplicationReference(chunk) => {
                        reference_chunks += 1;
                        reference_bytes += chunk.data.len();
                    }
                    _ => anyhow::bail!("unexpected reference response at H{height}"),
                }
                if let Some(bytes) = download.accept(reply)? {
                    break Some(expected.resolve_reference(&bytes, count, context, limits)?);
                }
            }
        } else {
            None
        };
        let used_reference = reference.is_some();
        let mut ordered = if let Some(rows) = reference {
            reconstructed = true;
            Some(rows.into_iter())
        } else if discover {
            use crate::native_pipeline::consensus::transport;
            let limits = crate::native_pipeline::service::native_decode_limits(1, true);
            let mut body = Download::body(height, limits.message_bytes);
            // Bound speculative work to the first slice and one retry with
            // its successor. Never restart the download on a failed guess.
            let mut prefix = Vec::new();
            let wire = loop {
                ensure!(
                    Instant::now() < deadline,
                    "H{height} body verification deadline offset={} chunks={chunks}",
                    body.offset()
                );
                let reply = authority::query_reply(&mut client, body.selector()?, deadline)
                    .with_context(|| {
                        format!(
                            "H{height} finalized body offset={} chunks={chunks} header_us={fetch_us} qc_us={qc_us} body_us={}",
                            body.offset(),
                            body_start.elapsed().as_micros()
                        )
                    })?;
                // A new head may require rechecking device authority between
                // chunks. Keep the existing deadline, digest and offset.
                if matches!(&reply, Answer::Error(native_query::QueryError::Busy)) {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                let hint = if let Answer::FinalizedBody(chunk) = &reply {
                    chunks += 1;
                    body_bytes += chunk.data.len();
                    let total = chunk.total_bytes as usize;
                    if chunks <= 2 && body.offset() + chunk.data.len() < total {
                        prefix.extend_from_slice(&chunk.data);
                        Some((total, chunk.digest))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(bytes) = body.accept(reply).with_context(|| {
                    format!(
                        "H{height} finalized body rejected offset={} chunks={chunks}",
                        body.offset()
                    )
                })? {
                    break bytes;
                }
                if let Some((total, digest)) = hint {
                    if chunks == 1 {
                        if let Some(bytes) =
                            expected.hinted_body(height, &prefix, total, digest, count, context)
                        {
                            hinted = true;
                            reconstructed = true;
                            break bytes;
                        }
                    }
                    if let Some(bytes) =
                        expected.reconstruct(&prefix, total, digest, count, context, limits)
                    {
                        reconstructed = true;
                        break bytes;
                    }
                }
            };
            let transport::Message::Body {
                context: actual,
                raw_transactions,
            } = transport::decode(&wire, limits)?
            else {
                anyhow::bail!("expected NUAP body")
            };
            ensure!(
                actual == context && raw_transactions.len() == count,
                "body context or count mismatch"
            );
            Some(raw_transactions.into_iter())
        } else {
            None
        };
        let body_us = body_start.elapsed().as_micros();
        // The current body is complete. Overlap only the next header's
        // first request with local verification. No parent advances here.
        if series && !tail.is_empty() && (until.is_none() || height < available) {
            let target = height.checked_add(1).context("height overflow")?;
            let request = client.prepare_query(Download::header(target).selector()?)?;
            let now = Instant::now();
            ensure!(now < deadline, "H{height} verification deadline");
            let sent = client.try_send_query(&request, now)?;
            let _ = client.poll(wall_ms()?, Instant::now(), 64)?;
            ahead = Some((
                target,
                request,
                sent,
                now + Duration::from_millis(config.timeout_ms),
            ));
        }
        let execution = Instant::now();
        for file in block {
            let raw = if let Some(rows) = &mut ordered {
                let raw = rows.next().context("missing row")?;
                ensure!(
                    raw.len() <= remaining.min(budget.transaction_bytes),
                    "NUAP size"
                );
                let digest: [u8; 32] = Sha256::digest(&raw).into();
                ensure!(
                    expected
                        .by_hash
                        .remove(&digest)
                        .is_some_and(|i| expected.remaining.remove(&i)),
                    "unexpected or repeated signed input"
                );
                raw
            } else {
                read_bounded(file, remaining.min(budget.transaction_bytes))?
            };
            remaining -= raw.len();
            let command = SignedApplicationGrantV1::decode(&raw)?;
            ensure!(command.encode()? == raw, "noncanonical input");
            signed.push(command);
            if !series {
                hashes.push(format!("{:x}", Sha256::digest(raw)));
            }
        }
        let facts = runtime
            .application_grant_verifier_v1()?
            .verify_batch(signed.clone())?
            .into_iter()
            .map(|checked| checked?.into_signature_fact())
            .collect::<Result<Vec<_>>>()?;
        let mut receipts = Vec::new();
        for command in &signed {
            let command_id = command.intent.command_id()?;
            if series {
                use novovm_protocol::uca_application::{
                    ApplicationGrantActionV1, ApplicationGrantReceiptV1,
                };
                let intent = &command.intent;
                ensure!(
                    intent.expected_revision == 0
                        && (intent.valid_from_height..intent.valid_until_height).contains(&height),
                    "expected fresh in-range grant"
                );
                let ApplicationGrantActionV1::Authorize {
                    not_before_height,
                    expires_at_height,
                } = intent.action
                else {
                    anyhow::bail!("expected authorization")
                };
                receipts.push(
                    ApplicationGrantReceiptV1 {
                        command_id,
                        grant_id: intent.selector.grant_id()?,
                        issuer_key_ref: intent.issuer_key_ref,
                        previous_revision: 0,
                        revision: 1,
                        revoked: false,
                        not_before_height,
                        expires_at_height,
                    }
                    .encode()?,
                );
                continue;
            }
            let answer = authority::query_reply(
                &mut client,
                Query::UcaApplicationCommand { command_id },
                deadline,
            )?;
            let Answer::UcaApplicationCommand(ApplicationCommandStatusV1::Finalized {
                receipt,
                height: h,
                block_hash,
                state_root,
            }) = answer
            else {
                anyhow::bail!("NUAP status unavailable or not finalized")
            };
            ensure!(
                h == height
                    && block_hash == point.block_hash
                    && state_root == point.state_root
                    && receipt.command_id == command_id
                    && receipt.grant_id == command.intent.selector.grant_id()?
                    && receipt.issuer_key_ref == command.intent.issuer_key_ref
                    && receipt.previous_revision == command.intent.expected_revision
                    && receipt.previous_revision.checked_add(1) == Some(receipt.revision),
                "different NUAP result"
            );
            receipts.push(receipt.encode()?);
        }
        let plan = ApplicationGrantBodyV1::prepare(signed, &facts, &genesis.policy, budget)?
            .bind(context)?;
        header.bind_execution_plan(plan.plan())?;
        ensure!(
            ordered_receipt_commitment(context.receipt_codec, &receipts)
                == point.receipt_batch_commitment,
            "receipt commitment mismatch"
        );
        ensure!(Instant::now() < deadline, "verification deadline");
        blocks += 1;
        if series {
            timings.push(with_decision(
                json!({
                    "height": height, "point": point, "plan_commitment": plan.plan().commitment(),
                    "rows": count, "wait_for_height_us": wait_us, "header_fetch_us": fetch_us,
                    "qc_us": qc_us, "body_fetch_decode_us": body_us, "body_chunks": chunks,
                    "body_reconstructed": reconstructed, "local_order_hint": hinted,
                    "body_bytes": body_bytes, "ordered_reference": used_reference,
                    "reference_chunks": reference_chunks, "reference_bytes": reference_bytes,
                    "input_plan_receipts_us": execution.elapsed().as_micros(),
                    "verified_elapsed_us": started.elapsed().as_micros()
                }),
                &decision,
                context.timestamp_unix_ms,
            ));
            parent = point;
            rest = tail;
            if !rest.is_empty() {
                continue;
            }
            ensure!(
                expected.by_hash.is_empty() && expected.remaining.is_empty(),
                "unmatched signed inputs"
            );
            return Ok(json!({
                "kind": "certified_online_nuap_series", "order_from_body": discover,
                "per_block": timings, "independently_verified_finality": true,
                "chain_id": genesis.chain_id, "point": parent, "blocks": blocks,
                "rows": requests.len(), "header_query_and_qc_us": query_us,
                "verify_process_us": started.elapsed().as_micros(), "follow": until.is_some(),
                "identity_us": identity_us, "runtime_open_us": runtime_open_us,
                "genesis_verify_us": genesis_verify_us, "genesis_reused": genesis_reused,
                "input_index_us": input_index_us
            }));
        }
        return Ok(
            json!({"kind":"certified_online_nuap_block","independently_verified_finality":true,
        "chain_id":genesis.chain_id,"height":height,"point":point,"requests":hashes,
        "verify_process_us":started.elapsed().as_micros()}),
        );
    }
}

/// One bounded input batch, no automatic retry after transport admission.
pub fn submit(path: &Path, pin: &str, requests: &[PathBuf]) -> Result<Value> {
    let bytes = read_bounded(path, MAX_CLIENT_CONFIG_BYTES)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == pin,
        "submission pin"
    );
    let config: ClientConfig = serde_json::from_slice(&bytes)?;
    ensure!(qualification_client(&config), "qualification only");
    let (id, domain) = config.identity(path.parent().context("config directory")?)?;
    let mut client = config.connect(id, domain)?;
    let budget = native_asset_plan_budget();
    use crate::native_pipeline::{
        ingress::batch::CheckedAdmission, pipeline::AdmittedTransfer, service::rpc::MAX_POOL_BYTES,
    };
    use novovm_exec::uca_application::ApplicationGrantSignatureFactV1;
    use std::mem::size_of;
    use std::sync::mpsc::{sync_channel, TryRecvError};

    ensure!(!requests.is_empty(), "empty submission");
    let start = Instant::now();
    let ttl = Duration::from_millis(config.timeout_ms);
    let mut pending = HashMap::new();
    let mut staged = None;
    let mut next = None;
    let mut sent = 0;
    let mut delivered = 0;
    let mut done = false;
    let mut blocked = 0u64;
    let mut credit_wait = Duration::ZERO;
    let mut outstanding = HashMap::<[u8; 32], usize>::new();
    let mut retained = 0usize;
    let hints = std::env::var_os("NOVOVM_ABCD_ORDER_HINT").map(PathBuf::from);
    let mut height = if hints.is_some() {
        std::env::var("NOVOVM_ABCD_FIRST_HEIGHT")?.parse::<u64>()?
    } else {
        0
    };
    let track = hints.is_some();
    let batch_size = budget.transactions;
    let (tx, rx) = sync_channel(0);
    std::thread::scope(|scope| -> Result<()> {
        scope.spawn(move || {
            for batch in requests.chunks(batch_size) {
                let result = (|| -> Result<_> {
                    let mut remaining = budget.body_bytes;
                    let mut raw = Vec::with_capacity(batch.len());
                    let mut charges = Vec::with_capacity(batch.len());
                    for f in batch {
                        let bytes = read_bounded(f, remaining.min(budget.transaction_bytes))?;
                        remaining -= bytes.len();
                        if track {
                            ensure!(bytes.len() >= 8, "short grant");
                            // Upper bound the variable selector by its enclosing intent.
                            // The server independently enforces its actual retained size.
                            let charge = bytes.len()
                                + size_of::<AdmittedTransfer>()
                                + size_of::<CheckedAdmission>()
                                + 2 * size_of::<usize>()
                                + size_of::<ApplicationGrantSignatureFactV1>()
                                + usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
                            charges.push((<[u8; 32]>::from(Sha256::digest(&bytes)), charge));
                        }
                        raw.push(bytes);
                    }
                    Ok((raw, charges))
                })();
                if tx.send(result).is_err() {
                    break;
                }
            }
        });
        // Drop the receiver on every error path before joining a blocked reader.
        let rx = rx;
        let mut waiting = Instant::now();
        loop {
            let now = Instant::now();
            for d in client
                .poll(wall_ms()?, now, requests.len().min(64))?
                .completed
            {
                let (offset, count, at): (usize, usize, Instant) = pending
                    .remove(&d.body.id())
                    .context("unexpected delivery")?;
                eprintln!(
                    "NUAP offset={offset} rows={count} end_us={} state={:?}",
                    start.elapsed().as_micros(),
                    d.state
                );
                ensure!(
                    d.state == ObjectSendState::Delivered && now.duration_since(at) < ttl,
                    "incomplete delivery at {offset}"
                );
                delivered += count;
            }
            ensure!(
                pending
                    .values()
                    .all(|(_, _, at)| now.duration_since(*at) < ttl),
                "delivery deadline sent={sent} delivered={delivered} unknown"
            );
            if staged.is_none() && next.is_none() && !done {
                match rx.try_recv() {
                    Ok(result) => {
                        staged = Some(result?);
                        waiting = Instant::now();
                    }
                    Err(TryRecvError::Disconnected) => done = true,
                    Err(TryRecvError::Empty) => {}
                }
            }
            if next.is_none() {
                if let Some((mut raw, mut charges)) = staged.take() {
                    // Release only projected exact inputs. Consume available credits before
                    // sizing a new object, never split an object already given to transport.
                    if let Some(dir) = &hints {
                        while charges.iter().map(|(_, n)| *n).sum::<usize>()
                            > MAX_POOL_BYTES - retained
                        {
                            let path = dir.join(format!("{height}.sha256"));
                            if !path.try_exists()? {
                                break;
                            }
                            let rows = read_bounded(&path, batch_size * 32)?;
                            ensure!(
                                !rows.is_empty() && rows.len() % 32 == 0,
                                "invalid order trace"
                            );
                            for hash in rows.chunks_exact(32) {
                                retained -= outstanding
                                    .remove(hash)
                                    .context("unexpected projected row")?;
                            }
                            height = height.checked_add(1).context("height overflow")?;
                            credit_wait += waiting.elapsed();
                            waiting = Instant::now();
                        }
                        let fit = credit_prefix(&charges, MAX_POOL_BYTES - retained);
                        if fit == 0 {
                            ensure!(charges[0].1 <= MAX_POOL_BYTES, "grant exceeds pool");
                            ensure!(waiting.elapsed()<ttl,"no credit progress sent={sent} delivered={delivered} retained={retained}");
                            staged = Some((raw, charges));
                            if pending.is_empty() {
                                std::thread::sleep(Duration::from_millis(1));
                            } else {
                                std::thread::yield_now();
                            }
                            continue;
                        }
                        if fit < raw.len() {
                            staged = Some((raw.split_off(fit), charges.split_off(fit)));
                        }
                    }
                    let count = raw.len();
                    let charge = charges.iter().map(|(_, n)| *n).sum::<usize>();
                    next = Some((
                        client.prepare_application_grants(raw)?,
                        count,
                        charges,
                        charge,
                    ));
                }
            }
            if let Some((input, count, charges, charge)) = &next {
                if client.try_send(input, Instant::now())? {
                    ensure!(
                        pending
                            .insert(input.id(), (sent, *count, Instant::now()))
                            .is_none(),
                        "duplicate input"
                    );
                    eprintln!("NUAP offset={sent} rows={count} start_us={} link_busy={blocked} retained={retained}",start.elapsed().as_micros());
                    for &(hash, n) in charges {
                        ensure!(outstanding.insert(hash, n).is_none(), "duplicate grant");
                    }
                    retained += charge;
                    sent += count;
                    waiting = Instant::now();
                    next = None;
                    blocked = 0;
                    continue;
                } else {
                    blocked += 1;
                }
                ensure!(waiting.elapsed()<ttl,"no submission progress sent={sent} delivered={delivered} retained={retained} link_busy={blocked}");
            }
            if done && pending.is_empty() {
                break;
            }
            std::thread::yield_now();
        }
        ensure!(delivered == requests.len(), "incomplete manifest");
        Ok(())
    })?;
    Ok(
        json!({"kind":"transport_delivery_only","rows":delivered,"delivery_us":start.elapsed().as_micros(),"credit_wait_us":credit_wait.as_micros()}),
    )
}

fn credit_prefix(charges: &[([u8; 32], usize)], mut available: usize) -> usize {
    for (i, (_, charge)) in charges.iter().enumerate() {
        let Some(rest) = available.checked_sub(*charge) else {
            return i;
        };
        available = rest;
    }
    charges.len()
}

#[test]
fn grant_credit_uses_largest_ordered_prefix() {
    let charges = [([1; 32], 6565), ([2; 32], 6565), ([3; 32], 1)];
    assert_eq!(credit_prefix(&charges, 6564), 0);
    assert_eq!(credit_prefix(&charges, 6566), 1);
    assert_eq!(credit_prefix(&charges, 13130), 2);
    assert_eq!(credit_prefix(&charges, 13131), 3);
    assert_eq!(
        credit_prefix(&[([0; 32], 6565); 1024], 67108864 - 62032685),
        773
    );
}

#[test]
fn ordered_nuap_reference_uses_only_remaining_originals_once() -> Result<()> {
    let rows = LocalRows {
        paths: &[],
        prefix_rows: vec![vec![11, 12], vec![22, 23]],
        by_hash: HashMap::new(),
        by_command: HashMap::from([([1; 32], 0), ([2; 32], 1)]),
        remaining: BTreeSet::from([0, 1]),
    };
    let mut limits = crate::native_pipeline::service::native_decode_limits(1, true);
    let ids = [[2; 32], [1; 32]];
    assert_eq!(
        rows.resolve_ids(&ids, limits)?,
        vec![vec![22, 23], vec![11, 12]]
    );
    assert!(rows.resolve_ids(&[[2; 32]; 2], limits).is_err());
    assert!(rows.resolve_ids(&[[3; 32]], limits).is_err());
    let mut rows = rows;
    assert!(rows.remaining.remove(&1));
    assert!(rows.resolve_ids(&ids, limits).is_err());
    limits.body_bytes = 1;
    assert!(rows.resolve_ids(&[[1; 32]], limits).is_err());
    Ok(())
}
