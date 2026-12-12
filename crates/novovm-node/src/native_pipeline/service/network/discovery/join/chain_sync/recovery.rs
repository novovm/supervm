//! Scoped recovery only. No spawned probes, background lease or reusable session keys.
use super::*;
use std::sync::Mutex;
use tokio::sync::oneshot;

struct Trace {
    start: Instant,
    marks: Mutex<Vec<(&'static str, u64)>>,
}
impl Trace {
    fn mark(&self, name: &'static str) {
        self.marks
            .lock()
            .unwrap()
            .push((name, self.start.elapsed().as_micros() as u64));
    }
}
tokio::task_local! {
    static TRACE: Trace;
    static FIRST: Mutex<Option<oneshot::Sender<PeerSignedRelayRecordV1>>>;
}
pub(in crate::native_pipeline::service::network::discovery) fn mark(name: &'static str) {
    let _ = TRACE.try_with(|t| t.mark(name));
}
pub(in crate::native_pipeline::service::network::discovery) fn offer(
    record: &PeerSignedRelayRecordV1,
) {
    let _ = FIRST.try_with(|slot| {
        if let Some(sender) = slot.lock().unwrap().take() {
            mark("first_signed_locator");
            let _ = sender.send(record.clone());
        }
    });
}
pub(super) async fn measured<F: std::future::Future<Output = Result<serde_json::Value>>>(
    f: F,
    observe: impl FnOnce(&serde_json::Value),
) -> Result<serde_json::Value> {
    let trace = Trace {
        start: Instant::now(),
        marks: Mutex::default(),
    };
    TRACE
        .scope(trace, async {
            let mut result = f.await;
            mark(if result.is_ok() {
                "sdk_return"
            } else {
                "sdk_error"
            });
            let timings = TRACE.with(|t| {
                let events = t.marks.lock().unwrap();
                serde_json::json!({"version":1,"unit":"us","ok":result.is_ok(),"events":*events})
            });
            observe(&timings);
            if let Ok(report) = &mut result {
                report["recovery_timing"] = timings;
            }
            result
        })
        .await
}

// Each source must finish every pinned lookup. Public referrals cannot
// supersede a pinned key (InstalledLookups::accepts_public_reader). Do not
// shortcut when a second route could still win for the same directory.
struct Completion {
    sources: [Vec<u8>; 2],
    replies: [Option<PeerSignedRelayRecordV1>; 2],
    matched: Option<PeerSignedRelayRecordV1>,
    ready: tokio::sync::watch::Sender<bool>,
    elided: bool,
}
impl Completion {
    fn new(sources: [Vec<u8>; 2]) -> Self {
        Self {
            sources,
            replies: [None, None],
            matched: None,
            elided: false,
            ready: tokio::sync::watch::channel(false).0,
        }
    }
    fn reply(&mut self, source: &[u8], records: &[PeerSignedRelayRecordV1]) {
        let [only] = records else { return };
        let Some(index) = self.sources.iter().position(|k| k == source) else {
            return;
        };
        self.replies[index] = Some(only.clone());
        self.check();
    }
    fn check(&self) {
        if let Some(record) = &self.matched {
            if self.replies.iter().all(|r| r.as_ref() == Some(record))
                && wall_ms()
                    .is_ok_and(|now| record.issued_at_ms <= now && now < record.expires_at_ms)
            {
                self.ready.send_replace(true);
            }
        }
    }
}
tokio::task_local! {
    static COMPLETION: Option<Mutex<Completion>>;
}
pub(in crate::native_pipeline::service::network::discovery) fn pinned_replies(
    source: &[u8],
    records: &[PeerSignedRelayRecordV1],
) -> Option<tokio::sync::watch::Receiver<bool>> {
    COMPLETION
        .try_with(|c| {
            let mut gate = c.as_ref()?.lock().ok()?;
            gate.reply(source, records);
            Some(gate.ready.subscribe())
        })
        .ok()
        .flatten()
}
pub(in crate::native_pipeline::service::network::discovery) async fn optional_tail(
    mut signal: Option<tokio::sync::watch::Receiver<bool>>,
    tail: impl std::future::Future<Output = Result<LookupResult>>,
    records: &[PeerSignedRelayRecordV1],
) -> Result<LookupResult> {
    let Some(ref mut ready) = signal else {
        return tail.await;
    };
    tokio::pin!(tail);
    tokio::select! {
        biased;
        completed=&mut tail=>completed,
        fired=ready.wait_for(|v|*v)=>{
            if fired.is_err(){return tail.await}
            let _=COMPLETION.try_with(|gate| {
                if let Some(g)=gate {g.lock().unwrap().elided=true;}
            });
            mark("optional_referral_elided");
            Ok(LookupResult{records:records.to_vec(),referral_status:Some("matched_pinned_tip"),..Default::default()})
        }
    }
}
// One process-local hint. No persisted key, no external trust input.
// A cached locator only permits a speculative authenticated Status request.
// The final merged report must independently contain the identical record.
type Key = [u8; 32];
static LAST: Mutex<Option<(Key, PeerSignedRelayRecordV1)>> = Mutex::new(None);
pub(super) fn remember(key: Key, record: &PeerSignedRelayRecordV1) {
    if let Ok(mut last) = LAST.lock() {
        *last = Some((key, record.clone()));
    }
}
fn eligible(
    record: &PeerSignedRelayRecordV1,
    profile: &Profile,
    identity: &TransportIdentity,
) -> bool {
    wall_ms().is_ok_and(|t| record.issued_at_ms <= t && t < record.expires_at_ms)
        && profile
            .lookup_transport_keys
            .contains(&record.relay_public_key)
        && record.record_id == native_locator_id_v1(profile.pins())
        && verify_relay_record_authenticity_v1(record, identity).is_ok()
}
fn confirmed(record: &PeerSignedRelayRecordV1, report: &DiscoveryReport) -> bool {
    !report
        .conflicting_locator_keys
        .contains_key(&record.relay_public_key)
        && report.records.get(&record.relay_public_key) == Some(record)
        && wall_ms().is_ok_and(|t| record.issued_at_ms <= t && t < record.expires_at_ms)
}
pub(super) async fn discover_and_probe(
    scope: &IrohScopeV1,
    identity: TransportIdentity,
    profile: &Profile,
    seeds: SeedInputs,
    domain: &MessageDomain,
    tip: ParentPoint,
    key: Key,
) -> Result<(DiscoveryReport, Option<PeerSignedRelayRecordV1>)> {
    let candidates = prepare_seed_candidates(profile, &identity, seeds)?;
    let plan = InstalledLookups::new(profile);
    let (tx, rx) = oneshot::channel();
    let cached = LAST
        .lock()
        .ok()
        .and_then(|mut last| last.take())
        .filter(|(k, _)| *k == key);
    let cached = cached.filter(|(_, record)| eligible(record, profile, &identity));
    mark(if cached.is_some() {
        "route_hit"
    } else {
        "route_miss"
    });
    let gate = if candidates
        .iter()
        .all(|c| c.as_ref().is_ok_and(|s| s.fallback.is_none()))
        && profile.public_read_referrals()
        && !plan.fixed.is_empty()
    {
        Some(Mutex::new(Completion::new(
            profile.seeds.each_ref().map(|s| s.transport_key.clone()),
        )))
    } else {
        None
    };
    let lookup = FIRST.scope(
        Mutex::new(Some(tx)),
        lookup_sources(
            scope,
            identity.clone(),
            plan,
            candidates,
            INSTALLED_SOURCE_BUDGET,
        ),
    );
    let probe = async {
        let record = match cached {
            Some((_, record)) => record,
            None => rx.await.ok()?,
        };
        // Fresh hints have just passed decode_node_locator_v1 in this task.
        // Cached hints were checked again before entering the probe.
        if !profile
            .lookup_transport_keys
            .contains(&record.relay_public_key)
            || record.record_id != native_locator_id_v1(profile.pins())
        {
            return None;
        }
        let route = ReadRoute::new(&record, profile).ok()?;
        mark("probe_start");
        let response = route
            .run_borrowed(scope, INSTALLED_SOURCE_BUDGET, async |scope, address| {
                let (mut stream, channel) =
                    super::super::super::super::query_carrier::connect_route_observed(
                        scope,
                        &address,
                        &record.relay_public_key,
                        identity.clone(),
                        domain,
                        mark,
                    )
                    .await?;
                let mut session = QuerySession::attach(&mut stream, channel, domain.clone())?;
                let status = peer_status(&mut session, tip).await?;
                mark("probe_status");
                Ok(status.height)
            })
            .await;
        match response {
            Ok(h) if h == tip.height => Some(record),
            _ => {
                mark("probe_fallback");
                None
            }
        }
    };
    COMPLETION.scope(gate,async {
    // A probe never delays a completed lookup. Drop all unfinished I/O
    // before leaving the existing owner's operation.
    tokio::pin!(lookup);
    let (mut report, hint) = tokio::select! {
        biased;
        hint=probe=>{
            if hint.is_some() && wall_ms().is_ok_and(|now|state_tip_readiness(minimum_checkpoint(profile),tip.height,now).is_ok()){
                COMPLETION.with(|gate|{
                    if let Some(gate)=gate{
                        let mut g=gate.lock().unwrap();
                        g.matched=hint.clone();
                        g.check();
                    }
                });
            }
            (lookup.await?,hint)
        },
        report=&mut lookup=>(report?,None),
    };
    // Never use a single public referral if its counterpart was cancelled.
    // Public keys cannot participate in the fixed-key conflict namespace.
    COMPLETION.with(|gate|{
        if gate.as_ref().is_some_and(|g|g.lock().unwrap().elided){
            report.records.retain(|key,_|profile.lookup_transport_keys.contains(key));
        }
    });
    mark("sources_merged");
    let usable = hint.filter(|record| confirmed(record, &report));
    mark(if usable.is_some() {
        "probe_reused"
    } else {
        "normal_route"
    });
    Ok((report, usable))
    }).await
}

// Cache one fully verified prefix, never a disk-supplied trust bit.
// Hash each file again, including height and length. Revalidate the entire
// chain if the profile, directory, validator pins or prefix bytes change.
#[derive(Clone)]
struct Checkpoint {
    key: Key,
    digest: Key,
    point: ParentPoint,
}
static PREFIX: Mutex<Option<Checkpoint>> = Mutex::new(None);
fn extend(digest: Key, height: u64, bytes: &[u8]) -> Key {
    Sha256::new()
        .chain_update(digest)
        .chain_update(height.to_be_bytes())
        .chain_update((bytes.len() as u64).to_be_bytes())
        .chain_update(bytes)
        .finalize()
        .into()
}
fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((finalized_header::MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= finalized_header::MAX_BYTES,
        "oversized checkpoint"
    );
    Ok(bytes)
}
pub(super) fn reopen(
    root: &Path,
    key: Key,
    anchor: ParentPoint,
    verifier: &FinalityVerifier,
    minimum: Option<MinimumFinalizedCheckpoint>,
) -> Result<ParentPoint> {
    let files = cached_header_paths(root)?;
    let old = PREFIX
        .lock()
        .ok()
        .and_then(|v| v.clone())
        .filter(|p| p.key == key);
    let mut tip = anchor;
    let mut digest = key;
    if let Some(ref old) = old {
        ensure!(
            files
                .last_key_value()
                .is_some_and(|(h, _)| *h >= old.point.height),
            "installed checkpoint rollback"
        );
        let mut candidate = key;
        for (&height, path) in files.range(..=old.point.height) {
            candidate = extend(candidate, height, &read(path)?);
        }
        if candidate == old.digest {
            tip = old.point;
            digest = candidate;
            mark("verified_prefix_hit");
        } else {
            mark("verified_prefix_changed");
        }
    }

    for (&height, path) in &files {
        if height <= tip.height && tip.height > anchor.height {
            continue;
        }
        ensure!(
            tip.height.checked_add(1) == Some(height),
            "header checkpoint has a height gap"
        );
        let bytes = read(path)?;
        let next = verifier.verify_header(&bytes, &tip)?.point();
        if let Some(expected) = old.as_ref().filter(|p| p.point.height == height) {
            ensure!(next == expected.point, "conflicting certified checkpoint");
        }
        if let Some(pin) = minimum {
            pin.check(next)?;
        }
        digest = extend(digest, height, &bytes);
        tip = next;
        mark("header_verified");
    }
    if tip.height > anchor.height {
        if let Ok(mut v) = PREFIX.lock() {
            *v = Some(Checkpoint {
                key,
                digest,
                point: tip,
            });
        }
    }
    Ok(tip)
}

#[cfg(test)]
pub(in crate::native_pipeline::service::network::discovery::join) fn check_records(
    profile: &Profile,
    identity: &TransportIdentity,
    record: PeerSignedRelayRecordV1,
    conflict: PeerSignedRelayRecordV1,
    expired: PeerSignedRelayRecordV1,
) {
    assert!(eligible(&record, profile, identity));
    assert!(!eligible(&expired, profile, identity));
    let mut bad = record.clone();
    bad.signature[0] ^= 1;
    assert!(!eligible(&bad, profile, identity));
    let mut gate = Completion::new([vec![1], vec![2]]);
    gate.matched = Some(record.clone());
    gate.reply(&[1], std::slice::from_ref(&record));
    gate.reply(&[1], std::slice::from_ref(&record));
    gate.reply(&[9], std::slice::from_ref(&record));
    gate.reply(&[2], &[record.clone(), conflict.clone()]);
    assert!(!*gate.ready.borrow());
    gate.reply(&[2], std::slice::from_ref(&conflict));
    assert!(!*gate.ready.borrow());
    let mut valid = Completion::new([vec![1], vec![2]]);
    for key in [1, 2] {
        valid.reply(&[key], std::slice::from_ref(&record));
    }
    assert!(!*valid.ready.borrow());
    valid.matched = Some(record.clone());
    valid.check();
    assert!(*valid.ready.borrow());
    let mut report = DiscoveryReport::default();
    assert!(!confirmed(&record, &report));
    report.record_locator("first", record.clone(), "");
    assert!(confirmed(&record, &report));
    report.record_locator("second", conflict, "");
    assert!(!confirmed(&record, &report));
    report.record_locator("first", record.clone(), "");
    assert!(!confirmed(&record, &report));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn optional_lookup_releases_only_on_positive_signal() {
        let (sender, rx) = tokio::sync::watch::channel(false);
        let tail = optional_tail(Some(rx), std::future::pending(), &[]);
        tokio::pin!(tail);
        tokio::select! {biased; _=&mut tail=>panic!("premature completion"),_=tokio::task::yield_now()=>{}}
        sender.send_replace(true);
        let report = tokio::time::timeout(Duration::from_secs(1), tail)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report.referral_status, Some("matched_pinned_tip"));
        let (sender, rx) = tokio::sync::watch::channel(false);
        drop(sender);
        let fail = async {
            tokio::task::yield_now().await;
            anyhow::bail!("original lookup failed")
        };
        assert!(optional_tail(Some(rx), fail, &[]).await.is_err());
    }

    #[test]
    fn prefix_commits_to_domain_position_bytes_and_order() {
        let d = [1; 32];
        let a = extend(d, 1, b"first");
        let b = extend(a, 2, b"second");
        assert_ne!(b, extend(extend([2; 32], 1, b"first"), 2, b"second"));
        assert_ne!(b, extend(extend(d, 1, b"First"), 2, b"second"));
        assert_ne!(b, extend(a, 3, b"second"));
        assert_ne!(b, extend(extend(d, 1, b"second"), 2, b"first"));
    }
    #[tokio::test]
    async fn failure_offsets_are_request_local_and_no_error_text_escapes() {
        for ok in [false, true] {
            let mut called = false;
            let result = measured(
                async {
                    mark("test_boundary");
                    ensure!(ok, "private test failure");
                    Ok(serde_json::json!({}))
                },
                |timing| {
                    called = true;
                    assert_eq!(timing["ok"], ok);
                    assert_eq!(timing["events"].as_array().unwrap().len(), 2);
                    assert_eq!(timing["events"][0][0], "test_boundary");
                    assert!(!timing.to_string().contains("private"));
                },
            )
            .await;
            assert!(called);
            assert_eq!(result.is_ok(), ok);
        }
    }
    #[tokio::test]
    async fn cancellation_releases_pending_hint_channel() {
        let (tx, mut rx) = oneshot::channel::<PeerSignedRelayRecordV1>();
        {
            let pending = FIRST.scope(Mutex::new(Some(tx)), std::future::pending::<()>());
            tokio::pin!(pending);
            tokio::select! {biased; _=&mut pending=>panic!(),_=tokio::task::yield_now()=>{}}
        }
        assert!(rx
            .try_recv()
            .is_err_and(|e| matches!(e, oneshot::error::TryRecvError::Closed)));
    }
    #[test]
    #[ignore = "requires pinned H42 network archive and reviewed AOEM; no network"]
    fn h42_recovery_measurement() -> Result<()> {
        let profile_path =
            PathBuf::from(std::env::var_os("NOV_L4_PROFILE").context("missing profile")?);
        let pin = "930d0dd8c3cfa04c15b2411a97a994185bca7dc4aef720976a88d1f53b503abc";
        let profile = read_installed_profile(&profile_path, Some(pin))?;
        let (domain, anchor) = profile.verification_domain()?;
        validate_parent(&anchor)?;
        let verifier = FinalityVerifier::new(
            &domain,
            load_transport_verifier(
                &PathBuf::from(std::env::var_os("NOVOVM_DISCOVERY_AOEM").context("missing AOEM")?),
                &std::env::var("NOVOVM_DISCOVERY_AOEM_SHA256")?,
            )?,
        );
        let source =
            PathBuf::from(std::env::var_os("NOV_L4_CHECKPOINT").context("missing archive")?);
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        let policy = minimum_checkpoint(&profile);
        let key = Sha256::digest(pin.as_bytes()).into();
        let name = |h| format!("{h:020}.proof");
        for h in 1..=41 {
            fs::copy(source.join(name(h)), root.join(name(h)))?;
        }
        let open = || reopen(root, key, anchor, &verifier, policy);
        let cold = Instant::now();
        ensure!(open()?.height == 41);
        println!("cold_41_us={}", cold.elapsed().as_micros());
        fs::copy(source.join(name(42)), root.join(name(42)))?;
        let delta = Instant::now();
        let expected = open()?;
        ensure!(expected.height == 42);
        println!("append_42_us={}", delta.elapsed().as_micros());
        for _ in 0..10 {
            let start = Instant::now();
            let mut tip = anchor;
            for (h, p) in cached_header_paths(root)? {
                tip = verify_cached_header(&verifier, tip, h, &p, policy)?;
            }
            ensure!(tip == expected);
            let full = start.elapsed().as_micros();
            let start = Instant::now();
            ensure!(open()? == expected);
            println!("full_us={full} warm_us={}", start.elapsed().as_micros());
        }
        let file = root.join(name(3));
        let bytes = fs::read(&file)?;
        let mut bad = bytes.clone();
        bad[0] ^= 1;
        fs::write(&file, &bad)?;
        ensure!(open().is_err());
        fs::write(&file, bytes)?;
        ensure!(open()? == expected);
        fs::remove_file(root.join(name(42)))?;
        ensure!(open().is_err());
        Ok(())
    }
}
