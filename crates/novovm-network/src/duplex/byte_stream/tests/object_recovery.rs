use super::*;
use crate::tls_transport::resident_objects::NativeRelayObjectRouteV1;
use crate::{
    bound_session::authenticate_bound_session,
    carrier_stream::CarrierStreamV1,
    novorudp::{
        carrier_io::NativeCarrierPump,
        endpoint::NativeEndpoint,
        fragments::{FragmentProfile, OutgoingMessage, ReassemblyLimits},
        object_link::{
            NativeApplicationRole, NativeLaneConfig, NativeObjectLink, NativeReceiveDurabilityV1,
            NativeSendLimits, NativeSendPolicy,
        },
        object_sender::ObjectSendState,
        send_durability::{
            NativeSendCheckpointV1, NativeSendDurabilityV1, NativeSendEnqueueV1,
            NativeSendProgressV1,
        },
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
    tls_transport::{TlsControlV1, TlsScopeV1},
    transport_binding::BoundSecureChannelV1,
};
use anyhow::Context;

async fn relay_pair<'a>(
    scopes: [&'a TlsScopeV1; 2],
    identities: &[TransportIdentity; 2],
    routes: &[ProductRelayClientConfigV1],
    deadline: Instant,
) -> Result<([(CarrierStreamV1<'a>, BoundSecureChannelV1); 2], String)> {
    let open = |i: usize| async move {
        let remote = 1 - i;
        let (stream, relay, _) = scopes[i]
            .open_native_relay(
                identities[i].clone(),
                routes.to_vec(),
                identities[remote].public_key().to_vec(),
                scopes[remote].endpoint_key(),
                i == 0,
                control(deadline, Arc::new(AtomicBool::new(false))),
            )
            .await?;
        let mut stream = CarrierStreamV1::from(stream);
        let channel = authenticate_bound_session(
            &mut stream,
            &identities[i],
            identities[remote].public_key().to_vec(),
            i == 0,
            &mut HandshakeReplayCacheV1::new(8),
        )
        .await?;
        Ok::<_, anyhow::Error>((stream, channel, relay))
    };
    let ((a, ac, ar), (b, bc, br)) = tokio::try_join!(open(0), open(1))?;
    ensure!(ar == br, "peers selected different relays");
    Ok(([(a, ac), (b, bc)], ar))
}

const MAX_OBJECT: usize = 128 * 1024;
const OBJECT_TTL: Duration = Duration::from_secs(10);

fn link(endpoint: NativeEndpoint) -> Result<NativeObjectLink> {
    let (lanes, policy) = link_config();
    NativeObjectLink::new(endpoint, lanes, policy)
}

fn link_config() -> (Vec<NativeLaneConfig>, NativeSendPolicy) {
    (
        vec![NativeLaneConfig {
            stream: 1,
            domain: [1; 32],
            receive: ReassemblyLimits {
                max_message_bytes: MAX_OBJECT,
                messages: 2,
                bytes: MAX_OBJECT * 2,
                peer_messages: 2,
                peer_bytes: MAX_OBJECT * 2,
                ttl: OBJECT_TTL,
            },
            send: NativeSendLimits {
                messages: 2,
                bytes: MAX_OBJECT * 2,
                peer_messages: 2,
                peer_bytes: MAX_OBJECT * 2,
            },
        }],
        NativeSendPolicy {
            window: NovoRudpWindowConfig {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 1,
                batch_pause_ms: 0,
                ack_wait_ms: 500,
                ..Default::default()
            },
            pacing: NovoRudpPacingProfile {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 1,
                batch_pause_ms: 0,
                ack_wait_ms: 500,
                no_progress_backoff: false,
            },
            ttl: OBJECT_TTL,
        },
    )
}

struct DurableReceiveFixture {
    directory: std::path::PathBuf,
    checkpoint: Option<(
        Arc<crate::product_service_file::ServiceLeaseFileV1>,
        zeroize::Zeroizing<Vec<u8>>,
    )>,
    allow_checkpoint: Arc<AtomicBool>,
    allow_delivery: Arc<AtomicBool>,
}

const FIXTURE_DONE_MAGIC: &[u8; 8] = b"NVDONE01";

impl DurableReceiveFixture {
    /// A one-object encrypted inbox for this regression. One journal record
    /// is authoritative for both the pending checkpoint and the committed
    /// payload. CAS directly replaces the pending state with completion.
    fn commit_record(&mut self, data: &[u8]) -> Result<()> {
        use crate::product_service_file::{ServiceLeaseFileV1, ServiceLeasePersistenceV1};

        if let Some((journal, last)) = &mut self.checkpoint {
            if last.as_slice() != data {
                ensure!(
                    !last.starts_with(FIXTURE_DONE_MAGIC),
                    "fixture completion is immutable"
                );
                journal.commit(last, data)?;
                *last = zeroize::Zeroizing::new(data.to_vec());
            }
        } else {
            let journal = ServiceLeaseFileV1::create(
                &self.directory.join("custody"),
                zeroize::Zeroizing::new([91; 32]),
                data,
            )?;
            self.checkpoint = Some((journal, zeroize::Zeroizing::new(data.to_vec())));
        }
        Ok(())
    }
}

impl NativeReceiveDurabilityV1 for DurableReceiveFixture {
    fn restore_checkpoints(
        &mut self,
        scope: [u8; 32],
        restore: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        use crate::product_service_file::ServiceLeaseFileV1;

        let path = self.directory.join("custody");
        if path.try_exists()? {
            let (journal, saved) =
                ServiceLeaseFileV1::open_existing(&path, zeroize::Zeroizing::new([91; 32]))?;
            let saved = zeroize::Zeroizing::new(saved);
            if saved.starts_with(FIXTURE_DONE_MAGIC) {
                ensure!(
                    saved.len() > 72 && saved[8..40] == scope,
                    "invalid fixture completion"
                );
            } else {
                restore(&saved)?;
            }
            self.checkpoint = Some((journal, saved));
        }
        Ok(())
    }

    fn commit_checkpoint(&mut self, _: [u8; 32], _: [u8; 32], data: &[u8]) -> Result<()> {
        ensure!(
            self.allow_checkpoint.load(Ordering::Acquire),
            "fixture checkpoint fault"
        );
        self.commit_record(data)
    }

    fn completed_length(&mut self, scope: [u8; 32], id: [u8; 32]) -> Result<Option<usize>> {
        let Some((_, record)) = &self.checkpoint else {
            return Ok(None);
        };
        if !record.starts_with(FIXTURE_DONE_MAGIC) {
            return Ok(None);
        }
        ensure!(
            record.len() > 72 && record[8..40] == scope,
            "invalid fixture completion"
        );
        Ok((record[40..72] == id).then_some(record.len() - 72))
    }

    fn commit_delivery(
        &mut self,
        scope: [u8; 32],
        id: [u8; 32],
        chunks: &mut dyn Iterator<Item = &[u8]>,
    ) -> Result<()> {
        ensure!(
            self.allow_delivery.load(Ordering::Acquire),
            "fixture delivery fault"
        );
        let mut record = zeroize::Zeroizing::new(FIXTURE_DONE_MAGIC.to_vec());
        record.extend_from_slice(&scope);
        record.extend_from_slice(&id);
        for chunk in chunks {
            record.extend_from_slice(chunk);
        }
        self.commit_record(&record)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredSendFixture {
    scope: [u8; 32],
    object: [u8; 32],
    pending: Option<NativeSendCheckpointV1>,
    delivered: bool,
}

struct DurableSendFixture {
    path: std::path::PathBuf,
    allow_done: Arc<AtomicBool>,
    journal: Option<Arc<crate::product_service_file::ServiceLeaseFileV1>>,
    last: zeroize::Zeroizing<Vec<u8>>,
}

impl DurableSendFixture {
    fn new(path: std::path::PathBuf, allow_done: Arc<AtomicBool>) -> Self {
        Self {
            path,
            allow_done,
            journal: None,
            last: Default::default(),
        }
    }
    fn open(&mut self) -> Result<StoredSendFixture> {
        use crate::product_service_file::ServiceLeaseFileV1;
        if self.journal.is_none() {
            let (journal, bytes) =
                ServiceLeaseFileV1::open_existing(&self.path, zeroize::Zeroizing::new([93; 32]))?;
            self.journal = Some(journal);
            self.last = zeroize::Zeroizing::new(bytes);
        }
        Ok(serde_json::from_slice(&self.last)?)
    }
    fn store(&mut self, record: &StoredSendFixture) -> Result<()> {
        use crate::product_service_file::{ServiceLeaseFileV1, ServiceLeasePersistenceV1};
        let next = zeroize::Zeroizing::new(serde_json::to_vec(record)?);
        if let Some(journal) = &self.journal {
            journal.commit(&self.last, &next)?;
        } else {
            self.journal = Some(ServiceLeaseFileV1::create(
                &self.path,
                zeroize::Zeroizing::new([93; 32]),
                &next,
            )?);
        }
        self.last = next;
        Ok(())
    }
}

impl NativeSendDurabilityV1 for DurableSendFixture {
    fn restore_pending(
        &mut self,
        scope: [u8; 32],
        restore: &mut dyn FnMut(NativeSendCheckpointV1) -> Result<()>,
    ) -> Result<()> {
        if self.path.try_exists()? {
            let record = self.open()?;
            ensure!(record.scope == scope, "outbox fixture scope changed");
            if let Some(pending) = record.pending {
                restore(pending)?;
            }
        }
        Ok(())
    }

    fn commit_enqueue(&mut self, scope: [u8; 32], record: &NativeSendEnqueueV1<'_>) -> Result<()> {
        ensure!(
            !self.path.try_exists()?,
            "fixture outbox object already recorded"
        );
        self.store(&StoredSendFixture {
            scope,
            object: record.object,
            pending: Some(serde_json::from_value(serde_json::to_value(record)?)?),
            delivered: false,
        })
    }

    fn commit_feedback(
        &mut self,
        scope: [u8; 32],
        object: [u8; 32],
        next: &NativeSendProgressV1,
    ) -> Result<()> {
        ensure!(
            !next.done || self.allow_done.load(Ordering::Acquire),
            "fixture outbound DONE fault"
        );
        let mut record = self.open()?;
        ensure!(
            record.scope == scope && record.object == object,
            "fixture outbound ACK scope"
        );
        if next.done {
            record.pending = None;
            record.delivered = true;
        } else {
            let pending = record
                .pending
                .as_mut()
                .context("pending outbox record required")?;
            ensure!(
                pending
                    .progress
                    .as_ref()
                    .is_none_or(|old| old.missing >= next.missing),
                "fixture outbound ACK regression"
            );
            pending.progress = Some(next.clone());
        }
        self.store(&record)
    }

    fn commit_cancel(&mut self, scope: [u8; 32], object: [u8; 32]) -> Result<()> {
        let mut record = self.open()?;
        ensure!(
            record.scope == scope && record.object == object,
            "fixture outbound cancellation scope"
        );
        record.pending = None;
        self.store(&record)
    }
}

#[test]
fn durable_outbox_survives_forced_exit_before_send_and_after_done() -> Result<()> {
    use std::{env, path::PathBuf, process::Command, thread};

    const CHILD: &str = "NOVOVM_DURABLE_OUTBOX_CRASH_FIXTURE";
    let body = OutgoingMessage::with_profile(
        [1; 32],
        vec![47; 1024],
        MAX_OBJECT,
        FragmentProfile::NativeUdpV2,
    )?;
    let scope = [18; 32];
    let allow_done = || Arc::new(AtomicBool::new(true));
    if let Some(path) = env::var_os(CHILD) {
        let directory = PathBuf::from(path);
        let mut store = DurableSendFixture::new(directory.join("outbox"), allow_done());
        let staged = NativeSendEnqueueV1 {
            object: body.id(),
            logical_session: [2; 16],
            body: body.body_bytes(),
            enqueued_unix_ms: 1000,
            expires_unix_ms: 2000,
            progress: None,
        };
        store.commit_enqueue(scope, &staged)?;
        if directory.join("finish").is_file() {
            store.commit_feedback(
                scope,
                body.id(),
                &NativeSendProgressV1 {
                    missing: 0,
                    window: None,
                    repair_ranges: vec![],
                    done: true,
                },
            )?;
        }
        std::fs::write(directory.join("committed"), [])?;
        loop {
            thread::park();
        }
    }

    for finished in [false, true] {
        let directory = tempfile::tempdir()?;
        if finished {
            std::fs::write(directory.path().join("finish"), [])?;
        }
        let mut child = Command::new(env::current_exe()?)
            .args(["--exact", "duplex::byte_stream::tests::object_recovery::durable_outbox_survives_forced_exit_before_send_and_after_done"])
            .env(CHILD, directory.path())
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !directory.path().join("committed").is_file() {
            if child.try_wait()?.is_some() || Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("outbox fixture writer failed before durable commit");
            }
            thread::sleep(Duration::from_millis(20));
        }
        child.kill()?;
        assert!(!child.wait()?.success());
        let mut store = DurableSendFixture::new(directory.path().join("outbox"), allow_done());
        let mut count = 0;
        store.restore_pending(scope, &mut |record| {
            count += 1;
            assert_eq!(record.object, body.id());
            assert_eq!(record.logical_session, [2; 16]);
            assert_eq!(record.body, body.body_bytes());
            let now = Instant::now();
            assert!(record.remaining(999, now, Duration::from_secs(1)).is_err());
            assert_eq!(record.remaining(2000, now, Duration::from_secs(1))?, None);
            assert_eq!(
                record.remaining(1500, now, Duration::from_secs(1))?,
                Some(now + Duration::from_millis(500))
            );
            Ok(())
        })?;
        assert_eq!(count, usize::from(!finished));
        assert_eq!(store.open()?.delivered, finished);
    }
    Ok(())
}

#[tokio::test]
async fn durable_receive_withholds_ack_and_done_until_storage_commits() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let relay = RelayFixture::start();
    let deadline = Instant::now() + OBJECT_TTL;
    let a = TlsScopeV1::new(TlsControlV1::new(deadline, || Ok(()))?)?;
    let b = TlsScopeV1::new(TlsControlV1::new(deadline, || Ok(()))?)?;
    let identities = [
        TransportIdentity::from_bytes(&[31; 32]),
        TransportIdentity::from_bytes(&[32; 32]),
    ];
    let ([(mut tx, tx_channel), (mut rx, rx_channel)], _) =
        relay_pair([&a, &b], &identities, &[relay.config.clone()], deadline).await?;
    let (tx_endpoint, mut tx_pump) = NativeCarrierPump::attach(&mut tx, tx_channel, vec![1])?;
    let (rx_endpoint, mut rx_pump) = NativeCarrierPump::attach(&mut rx, rx_channel, vec![1])?;
    let directory = tempfile::tempdir()?;
    let outbox_path = directory.path().join("outbox");
    let allow_done = Arc::new(AtomicBool::new(false));
    let mut sender = link(tx_endpoint)?.with_send_durability_v1(
        1,
        DurableSendFixture::new(outbox_path.clone(), allow_done.clone()),
    )?;
    let (lanes, policy) = link_config();
    let allow_checkpoint = Arc::new(AtomicBool::new(false));
    let allow_delivery = Arc::new(AtomicBool::new(false));
    let mut receiver = NativeObjectLink::new_with_receive_durability_v1(
        rx_endpoint,
        lanes,
        policy,
        1,
        DurableReceiveFixture {
            directory: directory.path().to_owned(),
            checkpoint: None,
            allow_checkpoint: allow_checkpoint.clone(),
            allow_delivery: allow_delivery.clone(),
        },
    )?;
    let bytes = vec![0xc5; MAX_OBJECT / 2];
    let body = Arc::new(OutgoingMessage::with_profile(
        [1; 32],
        bytes.clone(),
        MAX_OBJECT,
        FragmentProfile::NativeUdpV2,
    )?);
    let original_logical = sender.application_session_id(0).unwrap();
    assert!(sender.try_send(0, 1, &body, Instant::now())?);
    assert!(outbox_path.is_file());
    let mut checkpoint_failed = false;
    let mut delivery_failed = false;
    let mut observed_ack = false;
    tokio::time::timeout_at(deadline.into(), async {
        loop {
            let now = Instant::now();
            let wall = now_ms().map_err(Failure::error)?;
            let sent = sender.poll(wall, now, 4)?;
            if sent.ack_progress > 0 {
                assert!(checkpoint_failed && directory.path().join("custody").is_file());
                observed_ack = true;
            }
            assert!(
                sent.completed.is_empty(),
                "sender observed DONE before simulated loss"
            );
            match receiver.poll(wall, now, 4) {
                Ok(_) => {}
                Err(error) if format!("{error:#}").contains("fixture checkpoint fault") => {
                    assert!(!checkpoint_failed && !observed_ack);
                    checkpoint_failed = true;
                    allow_checkpoint.store(true, Ordering::Release);
                }
                Err(error) => return Err(error),
            }
            match receiver.poll_complete_with_progress(1, now, 64) {
                Ok((item, _)) => {
                    assert!(item.is_none(), "durable lane exposed a second delivery");
                    if delivery_failed && receiver.pending_messages(1)? == 0 {
                        assert!(checkpoint_failed && observed_ack);
                        // Commit is durable. Do not poll the receiver again to
                        // emit its queued DONE on this physical connection.
                        break Ok::<_, anyhow::Error>(());
                    }
                }
                Err(error) if format!("{error:#}").contains("fixture delivery fault") => {
                    assert!(!delivery_failed);
                    delivery_failed = true;
                    assert!(receiver.pending_messages(1)? > 0);
                    allow_delivery.store(true, Ordering::Release);
                }
                Err(error) => return Err(error),
            }
            tokio::select! {
                result = tx_pump.progress() => result?,
                result = rx_pump.progress() => result?,
                _ = tokio::time::sleep(POLL_INTERVAL) => {},
            }
        }
    })
    .await??;
    drop(receiver);
    drop(sender);
    drop((tx_pump, rx_pump));
    drop((tx, rx));
    {
        let mut journal = DurableSendFixture::new(outbox_path.clone(), allow_done.clone());
        let queued = journal
            .open()?
            .pending
            .context("outbox lost pending object")?;
        assert_eq!(queued.object, body.id());
        assert_eq!(queued.logical_session, original_logical);
        assert_eq!(queued.body, bytes);
        assert!(!queued.progress.context("outbox lost ACK")?.done);
    }
    let path = directory.path().join("custody");
    let committed = std::fs::read(&path)?;
    let (journal, record) = crate::product_service_file::ServiceLeaseFileV1::open_existing(
        &path,
        zeroize::Zeroizing::new([91; 32]),
    )?;
    assert_eq!(&record[..8], FIXTURE_DONE_MAGIC);
    assert_eq!(&record[40..72], &body.id());
    assert_eq!(&record[72..], &bytes);
    drop(journal);
    allow_delivery.store(false, Ordering::Release);
    let ([(mut tx, tx_channel), (mut rx, rx_channel)], _) =
        relay_pair([&a, &b], &identities, &[relay.config.clone()], deadline).await?;
    let (tx_endpoint, mut tx_pump) = NativeCarrierPump::attach(&mut tx, tx_channel, vec![1])?;
    let (rx_endpoint, mut rx_pump) = NativeCarrierPump::attach(&mut rx, rx_channel, vec![1])?;
    let (lanes, policy) = link_config();
    let mut reopened = NativeObjectLink::new_with_receive_durability_v1(
        rx_endpoint,
        lanes,
        policy,
        1,
        DurableReceiveFixture {
            directory: directory.path().to_owned(),
            checkpoint: None,
            allow_checkpoint,
            allow_delivery,
        },
    )?;
    assert_eq!(reopened.pending_messages(1)?, 0);
    assert_eq!(reopened.reserved_bytes(1)?, 0);
    let mut sender = link(tx_endpoint)?.with_send_durability_v1(
        1,
        DurableSendFixture::new(outbox_path.clone(), allow_done.clone()),
    )?;
    assert_eq!(sender.outbound_usage(1)?, (1, bytes.len()));
    assert_eq!(
        sender.durable_send_origin_v1(0, 1, body.id()),
        Some(original_logical)
    );
    let mut done_failed = false;
    tokio::time::timeout_at(deadline.into(), async {
        loop {
            let now = Instant::now();
            let wall = now_ms().map_err(Failure::error)?;
            match sender.poll(wall, now, 4) {
                Ok(report) => {
                    if let Some(done) = report.completed.first() {
                        assert!(done_failed);
                        assert_eq!(done.body.id(), body.id());
                        assert_eq!(done.state, ObjectSendState::Delivered);
                        break Ok::<_, anyhow::Error>(());
                    }
                }
                Err(error) if format!("{error:#}").contains("fixture outbound DONE fault") => {
                    assert!(!done_failed);
                    assert_eq!(sender.outbound_usage(1)?, (1, bytes.len()));
                    done_failed = true;
                    allow_done.store(true, Ordering::Release);
                }
                Err(error) => return Err(error),
            }
            assert_eq!(reopened.poll(wall, now, 4)?.accepted_fragments, 0);
            assert_eq!(reopened.pending_messages(1)?, 0);
            assert!(reopened.poll_complete(1, now, 64)?.is_none());
            tokio::select! {
                result = tx_pump.progress() => result?,
                result = rx_pump.progress() => result?,
                _ = tokio::time::sleep(POLL_INTERVAL) => {},
            }
        }
    })
    .await??;
    drop(reopened);
    assert_eq!(std::fs::read(&path)?, committed);
    assert_eq!(sender.outbound_usage(1)?, (0, 0));
    drop(sender);
    let mut journal = DurableSendFixture::new(outbox_path, allow_done);
    let send_record = journal.open()?;
    assert_eq!(send_record.object, body.id());
    assert!(send_record.delivered);
    assert!(send_record.pending.is_none());
    Ok(())
}

#[tokio::test]
async fn authenticated_outbox_reopen_repairs_only_missing_fragments() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let relay = RelayFixture::start();
    let a = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
    let b = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
    let identities = [
        TransportIdentity::from_bytes(&[31; 32]),
        TransportIdentity::from_bytes(&[32; 32]),
    ];
    let directory = tempfile::tempdir()?;
    let outbox = directory.path().join("outbox");
    let enabled = || Arc::new(AtomicBool::new(true));
    let receiver_store = || DurableReceiveFixture {
        directory: directory.path().to_owned(),
        checkpoint: None,
        allow_checkpoint: enabled(),
        allow_delivery: enabled(),
    };
    let bytes = vec![0x6d; MAX_OBJECT / 2];
    let body = Arc::new(OutgoingMessage::with_profile(
        [1; 32],
        bytes.clone(),
        MAX_OBJECT,
        FragmentProfile::NativeUdpV2,
    )?);
    let deadline = Instant::now() + OBJECT_TTL;
    let begin = || {
        relay_pair(
            [&a, &b],
            &identities,
            std::slice::from_ref(&relay.config),
            deadline,
        )
    };

    let logical = {
        let ([(mut tx, tx_channel), (mut rx, rx_channel)], _) = begin().await?;
        let (tx_endpoint, mut tx_pump) = NativeCarrierPump::attach(&mut tx, tx_channel, vec![1])?;
        let (rx_endpoint, mut rx_pump) = NativeCarrierPump::attach(&mut rx, rx_channel, vec![1])?;
        let mut sender = link(tx_endpoint)?
            .with_send_durability_v1(1, DurableSendFixture::new(outbox.clone(), enabled()))?;
        let (lanes, policy) = link_config();
        let mut receiver = NativeObjectLink::new_with_receive_durability_v1(
            rx_endpoint,
            lanes,
            policy,
            1,
            receiver_store(),
        )?;
        assert!(sender.try_send(0, 1, &body, Instant::now())?);
        tokio::time::timeout_at(deadline.into(), async {
            loop {
                let now = Instant::now();
                let wall = now_ms().map_err(Failure::error)?;
                if sender.poll(wall, now, 1)?.ack_progress > 0 {
                    break Ok::<_, anyhow::Error>(
                        sender.durable_send_origin_v1(0, 1, body.id()).unwrap(),
                    );
                }
                let _ = receiver.poll(wall, now, 1)?;
                tokio::select! {
                    result = tx_pump.progress() => result?,
                    result = rx_pump.progress() => result?,
                    _ = tokio::time::sleep(POLL_INTERVAL) => {},
                }
            }
        })
        .await??
    };
    let missing = {
        let mut store = DurableSendFixture::new(outbox.clone(), enabled());
        store
            .open()?
            .pending
            .context("outbox lost partial object")?
            .progress
            .context("outbox lost partial ACK")?
            .missing
    };
    assert!(missing > 0 && missing < body.frame_count() as u64);

    let ([(mut tx, tx_channel), (mut rx, rx_channel)], _) = begin().await?;
    let (tx_endpoint, mut tx_pump) = NativeCarrierPump::attach(&mut tx, tx_channel, vec![1])?;
    let (rx_endpoint, mut rx_pump) = NativeCarrierPump::attach(&mut rx, rx_channel, vec![1])?;
    let mut sender = link(tx_endpoint)?
        .with_send_durability_v1(1, DurableSendFixture::new(outbox, enabled()))?;
    let (lanes, policy) = link_config();
    let mut receiver = NativeObjectLink::new_with_receive_durability_v1(
        rx_endpoint,
        lanes,
        policy,
        1,
        receiver_store(),
    )?;
    assert_eq!(
        sender.durable_send_origin_v1(0, 1, body.id()),
        Some(logical)
    );
    assert_eq!(receiver.pending_messages(1)?, 1);
    let mut accepted = 0;
    let mut duplicates = 0;
    tokio::time::timeout_at(deadline.into(), async {
        loop {
            let now = Instant::now();
            let wall = now_ms().map_err(Failure::error)?;
            if let Some(done) = sender.poll(wall, now, 1)?.completed.first() {
                assert_eq!(done.state, ObjectSendState::Delivered);
                assert_eq!(done.body.id(), body.id());
                break Ok::<_, anyhow::Error>(());
            }
            let report = receiver.poll(wall, now, 4)?;
            accepted += report.accepted_fragments as u64;
            duplicates += report.duplicate_fragments;
            let _ = receiver.poll_complete_with_progress(1, now, 64)?;
            tokio::select! {
                result = tx_pump.progress() => result?,
                result = rx_pump.progress() => result?,
                _ = tokio::time::sleep(POLL_INTERVAL) => {},
            }
        }
    })
    .await??;
    assert_eq!(accepted, missing);
    assert!(
        duplicates <= 1,
        "restore duplicated previously confirmed fragments"
    );
    drop(receiver);
    let (_journal, committed) = crate::product_service_file::ServiceLeaseFileV1::open_existing(
        &directory.path().join("custody"),
        zeroize::Zeroizing::new([91; 32]),
    )?;
    assert_eq!(&committed[40..72], &body.id());
    assert_eq!(&committed[72..], &bytes);
    Ok(())
}

#[tokio::test]
async fn acknowledged_object_resumes_across_real_relays_without_duplicate_delivery() -> Result<()> {
    interrupted_receiver(false).await
}

#[tokio::test]
async fn single_restart_rejoins_retained_owner_after_partial_ack() -> Result<()> {
    interrupted_receiver(true).await
}

async fn interrupted_receiver(restart: bool) -> Result<()> {
    let _serial = SERIAL.lock().await;
    let mut primary = RelayFixture::start();
    let secondary = RelayFixture::start_with_identity(0x48);
    let candidates = [primary.config.clone(), secondary.config.clone()];
    let deadline = Instant::now() + OBJECT_TTL;
    let a = TlsScopeV1::new(TlsControlV1::new(deadline, || Ok(()))?)?;
    let b = TlsScopeV1::new(TlsControlV1::new(deadline, || Ok(()))?)?;
    let identities = [
        TransportIdentity::from_bytes(&[31; 32]),
        TransportIdentity::from_bytes(&[32; 32]),
    ];
    let ([(mut first_a, first_ac), (mut first_b, first_bc)], relay) =
        relay_pair([&a, &b], &identities, &candidates, deadline).await?;
    assert_eq!(relay, primary.config.expected_relay_peer_id);
    let (a_ep, mut a_pump) = NativeCarrierPump::attach(&mut first_a, first_ac, vec![1])?;
    let (b_ep, mut b_pump) = NativeCarrierPump::attach(&mut first_b, first_bc, vec![1])?;
    let (mut sender, mut receiver) = (link(a_ep)?, link(b_ep)?);
    let logical = sender.application_session_id(0).unwrap();
    assert_eq!(
        sender.claim_application_session(0, 1, [1; 32], NativeApplicationRole::Client)?,
        logical
    );
    let validity = receiver.session_validity(0)?;
    assert_eq!(receiver.application_session_id(0), Some(logical));
    let bytes = vec![0x3e; MAX_OBJECT / 2];
    let body = Arc::new(OutgoingMessage::with_profile(
        [1; 32],
        bytes.clone(),
        MAX_OBJECT,
        FragmentProfile::NativeUdpV2,
    )?);
    let id = body.id();
    assert!(sender.try_send(0, 1, &body, Instant::now())?);

    let mut before = 0;
    loop {
        let now = Instant::now();
        ensure!(
            now < deadline,
            "primary never acknowledged a partial object"
        );
        let tx = sender.poll(now_ms().map_err(Failure::error)?, now, 1)?;
        before += receiver
            .poll(now_ms().map_err(Failure::error)?, now, 1)?
            .accepted_fragments;
        if tx.ack_progress > 0 {
            assert!(before > 0 && before < body.frame_count());
            assert!(receiver.poll_complete(1, now, 1)?.is_none());
            break;
        }
        tokio::select! {
            result = a_pump.progress() => result?,
            result = b_pump.progress() => result?,
            _ = tokio::time::sleep(POLL_INTERVAL) => {},
        }
    }

    primary.stop();
    let fault = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                result = a_pump.progress() => if result.is_err() { break; },
                result = b_pump.progress() => if result.is_err() { break; },
            }
        }
    });
    fault.await?;
    drop((a_pump, b_pump));
    drop((first_a, first_b));

    let ([(mut next_a, next_ac), (mut next_b, next_bc)], relay) =
        relay_pair([&a, &b], &identities, &candidates, deadline).await?;
    assert_eq!(relay, secondary.config.expected_relay_peer_id);
    let (mut a_pump, mut b_pump) = if restart {
        use crate::bound_session::negotiate_object_continuity_v1;
        use crate::novorudp::endpoint::{NativeHandshakeBudget, NativePeer};
        use std::net::UdpSocket;

        drop(receiver);
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        let other = UdpSocket::bind("127.0.0.1:0")?;
        let mut cold = NativeEndpoint::bind(
            socket,
            identities[1].clone(),
            vec![NativePeer {
                key: identities[0].public_key().to_vec(),
                address: other.local_addr()?,
            }],
            NativeHandshakeBudget {
                lifetime: Duration::from_secs(5),
                retry: Duration::from_millis(10),
            },
            now_ms().map_err(Failure::error)?,
            Instant::now(),
        )?;
        cold.enable_configured_reconnect_v1()?;
        receiver = link(cold)?;
        assert_eq!(receiver.session_id(0), None);
        let (mut ac, mut bc) = (next_ac, next_bc);
        let previous = Some((logical, sender.session_id(0).unwrap()));
        let (ap, bp) = tokio::try_join!(
            negotiate_object_continuity_v1(&mut next_a, &mut ac, previous),
            negotiate_object_continuity_v1(&mut next_b, &mut bc, None),
        )?;
        let (ae, pa) = NativeCarrierPump::attach(&mut next_a, ac, vec![1])?;
        let (be, pb) = NativeCarrierPump::attach(&mut next_b, bc, vec![1])?;
        sender.resume_bound_carrier_v1(0, ap.unwrap(), ae, Instant::now(), || Ok(()))?;
        receiver.resume_bound_carrier_v1(0, bp.unwrap(), be, Instant::now(), || Ok(()))?;
        (pa, pb)
    } else {
        tokio::try_join!(
            NativeCarrierPump::resume(&mut next_a, next_ac, vec![1], &mut sender, 0, || Ok(())),
            NativeCarrierPump::resume(&mut next_b, next_bc, vec![1], &mut receiver, 0, || Ok(())),
        )?
    };
    assert_ne!(sender.session_id(0), Some(logical));
    assert_eq!(sender.application_session_id(0), Some(logical));
    assert_eq!(receiver.application_session_id(0), Some(logical));
    if !restart {
        assert!(validity.is_current());
    }
    assert!(sender
        .claim_application_session(0, 1, [1; 32], NativeApplicationRole::Client)
        .is_err());

    let mut after = 0;
    let mut delivered = false;
    let mut done = false;
    while !delivered || !done {
        let now = Instant::now();
        ensure!(now < deadline, "resumed object did not finish");
        let tx = sender.poll(now_ms().map_err(Failure::error)?, now, 4)?;
        let rx = receiver.poll(now_ms().map_err(Failure::error)?, now, 4)?;
        after += rx.accepted_fragments;
        assert_eq!(rx.duplicate_fragments, 0);
        for completion in tx.completed {
            assert!(!done);
            assert_eq!(completion.state, ObjectSendState::Delivered);
            assert_eq!(completion.body.id(), id);
            done = true;
        }
        if let Some(object) = receiver.poll_complete(1, now, 32)? {
            assert!(!delivered);
            assert_eq!(object.id, id);
            assert_eq!(object.chunks.concat(), bytes);
            delivered = true;
        }
        tokio::select! {
            result = a_pump.progress() => result?,
            result = b_pump.progress() => result?,
            _ = tokio::time::sleep(POLL_INTERVAL) => {},
        }
    }
    assert_eq!(
        if restart { after } else { before + after },
        body.frame_count()
    );
    assert!(receiver.poll_complete(1, Instant::now(), 1)?.is_none());
    eprintln!("native relay object recovery: bytes={}, primary_fragments={before}, repair_fragments={after}, presentations=1", bytes.len());
    Ok(())
}

#[tokio::test]
async fn receive_checkpoint_requires_live_authorization_on_fresh_native_relay() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let relay = RelayFixture::start();
    let routes = [relay.config.clone()];
    let deadline = Instant::now() + OBJECT_TTL;
    let a = TlsScopeV1::new(TlsControlV1::new(deadline, || Ok(()))?)?;
    let b = TlsScopeV1::new(TlsControlV1::new(deadline, || Ok(()))?)?;
    let identities = [
        TransportIdentity::from_bytes(&[31; 32]),
        TransportIdentity::from_bytes(&[32; 32]),
    ];
    let bytes = vec![0x9b; MAX_OBJECT / 2];
    let body = Arc::new(OutgoingMessage::with_profile(
        [1; 32],
        bytes.clone(),
        MAX_OBJECT,
        FragmentProfile::NativeUdpV2,
    )?);
    let id = body.id();

    let (saved, prior_session) = {
        let ([(mut tx, tx_channel), (mut rx, rx_channel)], _) =
            relay_pair([&a, &b], &identities, &routes, deadline).await?;
        let (tx_endpoint, mut tx_pump) = NativeCarrierPump::attach(&mut tx, tx_channel, vec![1])?;
        let (rx_endpoint, mut rx_pump) = NativeCarrierPump::attach(&mut rx, rx_channel, vec![1])?;
        let (mut sender, mut receiver) = (link(tx_endpoint)?, link(rx_endpoint)?);
        let prior_session = receiver.session_id(0).unwrap();
        assert!(sender.try_send(0, 1, &body, Instant::now())?);
        let saved = tokio::time::timeout_at(deadline.into(), async {
            loop {
                let now = Instant::now();
                sender.poll(now_ms().map_err(Failure::error)?, now, 1)?;
                receiver.poll(now_ms().map_err(Failure::error)?, now, 1)?;
                if let Some(saved) = receiver.checkpoint_pending_receive_v1(0, 1, id)? {
                    break Ok::<_, anyhow::Error>(saved);
                }
                tokio::select! {
                    result = tx_pump.progress() => result?,
                    result = rx_pump.progress() => result?,
                    _ = tokio::time::sleep(POLL_INTERVAL) => {},
                }
            }
        })
        .await??;
        (saved, prior_session)
    };

    let ([(mut tx, tx_channel), (mut rx, rx_channel)], _) =
        relay_pair([&a, &b], &identities, &routes, deadline).await?;
    let (tx_endpoint, _tx_pump) = NativeCarrierPump::attach(&mut tx, tx_channel, vec![1])?;
    let (rx_endpoint, _rx_pump) = NativeCarrierPump::attach(&mut rx, rx_channel, vec![1])?;
    let (mut other_device, mut receiver) = (link(tx_endpoint)?, link(rx_endpoint)?);
    assert_ne!(receiver.session_id(0), Some(prior_session));
    assert!(other_device
        .restore_pending_receive_v1(0, 1, &saved, || Ok(()))
        .is_err());
    assert!(receiver
        .restore_pending_receive_v1(0, 1, &saved, || anyhow::bail!("device grant revoked"))
        .is_err());
    assert_eq!(receiver.pending_messages(1)?, 0);
    assert_eq!(
        receiver.restore_pending_receive_v1(0, 1, &saved, || Ok(()))?,
        Some(id)
    );
    assert_eq!(receiver.pending_messages(1)?, 1);
    assert_eq!(receiver.reserved_bytes(1)?, bytes.len());
    assert!(receiver.poll_complete(1, Instant::now(), 64)?.is_none());
    Ok(())
}

#[tokio::test]
async fn resident_driver_resumes_after_primary_relay_loss() -> Result<()> {
    exercise_resident_driver(Cut::AfterAck).await
}

#[tokio::test]
async fn resident_driver_rejects_revoked_grant_at_replacement_adoption() -> Result<()> {
    exercise_resident_driver(Cut::AfterAckWithRevocation).await
}

#[tokio::test]
async fn resident_driver_recovers_object_without_an_ack() -> Result<()> {
    exercise_resident_driver(Cut::BeforeSend).await
}

#[tokio::test]
async fn resident_driver_recovers_lost_completion_without_presenting_again() -> Result<()> {
    exercise_resident_driver(Cut::AtPresentation).await
}

#[tokio::test]
async fn resident_driver_retains_partial_object_across_route_lease_expiry() -> Result<()> {
    exercise_resident_driver(Cut::LeaseExpiry).await
}

#[tokio::test]
async fn resident_driver_retains_one_object_across_two_natural_lease_expiries() -> Result<()> {
    exercise_resident_driver(Cut::TwoLeaseExpiries).await
}

#[tokio::test]
#[ignore = "real elapsed time: two consecutive 120-second authenticated relay leases"]
async fn resident_driver_retains_one_object_across_two_120s_leases() -> Result<()> {
    assert_eq!(MAX_LIFETIME, Duration::from_secs(120));
    exercise_with_lease(Cut::TwoLeaseExpiries, MAX_LIFETIME).await
}

#[tokio::test]
#[ignore = "real elapsed time: enqueue a 30-second object near a 120-second lease boundary"]
async fn resident_driver_delivers_30s_object_across_120s_lease() -> Result<()> {
    assert_eq!(MAX_LIFETIME, Duration::from_secs(120));
    exercise_with_lease(Cut::LeaseExpiry, MAX_LIFETIME).await
}

#[tokio::test]
async fn unavailable_relay_is_distinct_from_an_authorization_error() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let mut primary = RelayFixture::start();
    primary.stop();
    let mut path = primary.config.clone();
    // Use the exact stopped listener address. Windows may otherwise spend
    // the whole budget probing an unrelated IPv6 localhost address first.
    path.endpoint = path.endpoint.replace("localhost", "127.0.0.1");
    let result = RelayByteStreamV1::connect_authorized(
        TransportIdentity::from_bytes(&[31; 32]),
        vec![path],
        TransportIdentity::from_bytes(&[32; 32])
            .public_key()
            .to_vec(),
        true,
        control(
            Instant::now() + Duration::from_secs(8),
            Arc::new(AtomicBool::new(false)),
        ),
    )
    .await;
    let error = result.err().expect("unavailable relay connected");
    assert!(
        relay_paths_unavailable(&error),
        "unexpected dial result: {error:#}"
    );
    assert!(!relay_paths_unavailable(
        &io::Error::from(io::ErrorKind::ConnectionRefused).into()
    ));
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cut {
    AfterAck,
    AfterAckWithRevocation,
    LeaseExpiry,
    TwoLeaseExpiries,
    BeforeSend,
    AtPresentation,
}

async fn exercise_resident_driver(cut_at: Cut) -> Result<()> {
    exercise_with_lease(cut_at, Duration::from_secs(3)).await
}

async fn exercise_with_lease(cut_at: Cut, lease: Duration) -> Result<()> {
    use std::task::{Poll, Waker};

    let _serial = SERIAL.lock().await;
    // Set one send/receive TTL before enqueue. No renewal refreshes this TTL.
    let late_enqueue = lease == MAX_LIFETIME && cut_at == Cut::LeaseExpiry;
    let object_ttl = if late_enqueue {
        // Match the node's send and reassembly policies, independent of carrier age.
        Duration::from_secs(30)
    } else if lease == MAX_LIFETIME {
        lease * 2 + OBJECT_TTL
    } else {
        OBJECT_TTL
    };
    let enqueue_delay = if late_enqueue {
        lease - Duration::from_secs(5)
    } else {
        Duration::ZERO
    };
    let link = |endpoint| {
        let (mut lanes, mut policy) = link_config();
        lanes[0].receive.ttl = object_ttl;
        policy.ttl = object_ttl;
        NativeObjectLink::new(endpoint, lanes, policy)
    };
    let run_ms = (enqueue_delay + object_ttl + Duration::from_secs(20))
        .as_millis()
        .try_into()?;
    let mut primary = RelayFixture::start_with_lifetime(0x47, run_ms);
    let secondary = RelayFixture::start_with_lifetime(0x48, run_ms);
    let third =
        (cut_at == Cut::TwoLeaseExpiries).then(|| RelayFixture::start_with_lifetime(0x49, run_ms));
    let leasing = matches!(cut_at, Cut::LeaseExpiry | Cut::TwoLeaseExpiries);
    let candidates = vec![primary.config.clone(), secondary.config.clone()];
    let started = Instant::now();
    let deadline = started + enqueue_delay + object_ttl;
    let mut enqueue_timer = Box::pin(tokio::time::sleep_until((started + enqueue_delay).into()));
    let mut enqueued = None;
    let first_deadline = match cut_at {
        Cut::TwoLeaseExpiries => started + lease,
        Cut::LeaseExpiry if late_enqueue => started + lease,
        Cut::LeaseExpiry => started + Duration::from_secs(4),
        _ => deadline,
    };
    let second_deadline = if third.is_some() {
        started + lease * 2
    } else {
        deadline
    };
    let a = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
    let b = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
    let a_identity = TransportIdentity::from_bytes(&[31; 32]);
    let b_identity = TransportIdentity::from_bytes(&[32; 32]);
    let routes = |identity: TransportIdentity,
                  remote_device_key: Vec<u8>,
                  remote_endpoint_key,
                  initiator| {
        let first = NativeRelayObjectRouteV1 {
            identity: identity.clone(),
            remote_device_key: remote_device_key.clone(),
            remote_endpoint_key,
            initiator,
            deadline: first_deadline,
            candidates: candidates.clone(),
            streams: vec![1],
        };
        let second = leasing.then(|| NativeRelayObjectRouteV1 {
            identity: identity.clone(),
            remote_device_key: remote_device_key.clone(),
            remote_endpoint_key,
            initiator,
            deadline: second_deadline,
            candidates: vec![secondary.config.clone()],
            streams: vec![1],
        });
        let last = third.as_ref().map(|relay| NativeRelayObjectRouteV1 {
            identity,
            remote_device_key,
            remote_endpoint_key,
            initiator,
            deadline,
            candidates: vec![relay.config.clone()],
            streams: vec![1],
        });
        let mut routes = std::iter::once(first).chain(second).chain(last);
        move || std::future::ready(Ok(routes.next()))
    };
    let a_routes = routes(
        a_identity.clone(),
        b_identity.public_key().to_vec(),
        b.endpoint_key(),
        true,
    );
    let b_routes = routes(
        b_identity,
        a_identity.public_key().to_vec(),
        a.endpoint_key(),
        false,
    );
    let primary_id = primary.config.expected_relay_peer_id.clone();
    let secondary_id = secondary.config.expected_relay_peer_id.clone();
    let final_id = third
        .as_ref()
        .map_or(&secondary_id, |relay| &relay.config.expected_relay_peer_id);
    let generation = |relay: &str| {
        if relay == primary_id {
            0
        } else if relay == secondary_id {
            1
        } else {
            assert_eq!(relay, final_id);
            2
        }
    };
    let bytes = vec![0xa4; MAX_OBJECT / 2];
    let body = Arc::new(OutgoingMessage::with_profile(
        [1; 32],
        bytes.clone(),
        MAX_OBJECT,
        FragmentProfile::NativeUdpV2,
    )?);
    let id = body.id();
    let (cut, observed) = oneshot::channel();
    let cut = std::sync::Mutex::new(Some(cut));
    let signal_cut = || {
        if let Some(cut) = cut.lock().unwrap().take() {
            cut.send(()).unwrap();
        }
    };
    let mut sent_on = None;
    let completed = std::sync::Mutex::new(None::<Option<Waker>>);
    let initial_receiver = AtomicBool::new(false);
    let initial_sender_waker = std::sync::Mutex::new(None::<Waker>);
    let mut authenticated_generations = Vec::new();
    let revoked = AtomicBool::new(false);
    // Pause only application progress after a confirmed partial transfer.
    // Leave the TLS owners, relay servers and lease timers running normally.
    let lease_ack = [
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
    ];
    let second_progress = AtomicBool::new(false);
    let a_run = a.run_native_relay_objects_with_renewal(
        a_routes,
        || Ok(()),
        |channel| {
            assert!(!authenticated_generations.contains(&channel.session_id()));
            authenticated_generations.push(channel.session_id());
            ensure!(
                !revoked.load(Ordering::Acquire),
                "device grant revoked before carrier adoption"
            );
            Ok(())
        },
        link,
        |link, relay, cx| {
            let now = Instant::now();
            let logical = link.application_session_id(0);
            if let Some(initial) = sent_on {
                assert_eq!(logical, Some(initial));
            } else {
                assert_eq!(relay, primary_id);
                if late_enqueue
                    && std::future::Future::poll(enqueue_timer.as_mut(), cx).is_pending()
                {
                    return Poll::Pending;
                }
                enqueued = Some(now);
                assert!(link.try_send(0, 1, &body, now)?);
                sent_on = logical;
            }
            if relay == primary_id && cut_at == Cut::BeforeSend {
                if initial_receiver.load(Ordering::Acquire) {
                    signal_cut();
                } else {
                    *initial_sender_waker.lock().unwrap() = Some(cx.waker().clone());
                }
                return Poll::Pending;
            }
            let phase = generation(relay);
            if lease_ack[phase].load(Ordering::Acquire) {
                return Poll::Pending;
            }
            let report = link.poll(now_ms().map_err(Failure::error)?, now, 1)?;
            if report.ack_progress > 0
                && relay == primary_id
                && (leasing || matches!(cut_at, Cut::AfterAck | Cut::AfterAckWithRevocation))
            {
                lease_ack[phase].store(leasing, Ordering::Release);
                signal_cut();
            }
            if third.is_some()
                && phase == 1
                && report.ack_progress > 0
                && second_progress.load(Ordering::Acquire)
            {
                lease_ack[phase].store(true, Ordering::Release);
            }
            if let Some(completion) = report.completed.into_iter().next() {
                assert_eq!(relay, final_id);
                assert_eq!(completion.state, ObjectSendState::Delivered);
                assert_eq!(completion.body.id(), id);
                if let Some(waker) = completed.lock().unwrap().replace(None).flatten() {
                    waker.wake();
                }
                return Poll::Ready(Ok(()));
            }
            Poll::Pending
        },
    );
    let mut fragments = [0; 3];
    let mut objects = 0;
    let mut receiver_session = None;
    let b_run = b.run_native_relay_objects_with_renewal(
        b_routes,
        || Ok(()),
        |_| Ok(()),
        link,
        |link, relay, cx| {
            let logical = link
                .application_session_id(0)
                .context("missing receiver session")?;
            assert_eq!(*receiver_session.get_or_insert(logical), logical);
            if !initial_receiver.swap(true, Ordering::AcqRel) {
                if let Some(waker) = initial_sender_waker.lock().unwrap().take() {
                    waker.wake();
                }
            }
            let phase = generation(relay);
            if (relay == primary_id && objects > 0 && cut_at == Cut::AtPresentation)
                || lease_ack[phase].load(Ordering::Acquire)
            {
                return Poll::Pending;
            }
            let now = Instant::now();
            let report = link.poll(now_ms().map_err(Failure::error)?, now, 4)?;
            fragments[phase] += report.accepted_fragments;
            if phase == 1 && report.accepted_fragments > 0 {
                second_progress.store(true, Ordering::Release);
            }
            if phase != 0 {
                assert_eq!(report.duplicate_fragments, 0);
            }
            let (object, hashing) = link.poll_complete_with_progress(1, now, 32)?;
            if hashing || object.is_some() {
                cx.waker().wake_by_ref();
            }
            if let Some(object) = object {
                assert_eq!(
                    relay,
                    if cut_at == Cut::AtPresentation {
                        &primary_id
                    } else {
                        final_id
                    }
                );
                assert_eq!(object.id, id);
                assert_eq!(object.chunks.concat(), bytes);
                objects += 1;
                if cut_at == Cut::AtPresentation {
                    signal_cut();
                }
            }
            let mut state = completed.lock().unwrap();
            if matches!(*state, Some(None)) {
                assert_eq!(objects, 1);
                return Poll::Ready(Ok(()));
            }
            *state = Some(Some(cx.waker().clone()));
            Poll::Pending
        },
    );
    let fail_primary = async {
        observed.await?;
        revoked.store(cut_at == Cut::AfterAckWithRevocation, Ordering::Release);
        if !leasing {
            primary.stop();
        }
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::time::timeout_at(deadline.into(), async {
        tokio::try_join!(a_run, b_run, fail_primary)
    })
    .await
    .context("resident object did not complete within its original lifetime")?;
    assert_eq!(
        authenticated_generations.len(),
        2 + usize::from(third.is_some())
    );
    if cut_at == Cut::AfterAckWithRevocation {
        let error = result.expect_err("revoked grant installed a replacement carrier");
        assert!(error
            .to_string()
            .contains("device grant revoked before carrier adoption"));
        assert_eq!(fragments[1], 0);
        assert_eq!(objects, 0);
        return Ok(());
    }
    let (sent, received, ()) = result?;
    assert_eq!((sent, received), (Some(()), Some(())));
    assert_eq!(sent_on, receiver_session);
    if late_enqueue {
        let enqueued = enqueued.context("late object not queued")?;
        let finished = Instant::now();
        assert!(started + enqueue_delay <= enqueued && enqueued < first_deadline);
        assert!(first_deadline <= finished && finished < enqueued + object_ttl);
        assert!(lease_ack[0].load(Ordering::Acquire));
        eprintln!(
            "lease={lease:?} enqueue={:?} completion={:?} age={:?} ttl={object_ttl:?} object={id:?} fragments={fragments:?} presentations={objects}",
            enqueued - started, finished - started, finished - enqueued,
        );
    }
    match cut_at {
        Cut::BeforeSend => assert_eq!(fragments[0], 0),
        Cut::AtPresentation => assert_eq!(fragments[1], 0),
        Cut::TwoLeaseExpiries => {
            assert!(Instant::now() >= second_deadline);
            eprintln!(
                "lease={lease:?} elapsed={:?} object_ttl={object_ttl:?}",
                started.elapsed()
            );
            assert!(lease_ack[..2].iter().all(|ack| ack.load(Ordering::Acquire)));
            assert!(fragments.iter().all(|count| *count > 0));
            eprintln!("logical object {id:?}: generations=3, fragments={fragments:?}, presentations={objects}");
        }
        _ => assert!(fragments[0] > 0 && fragments[1] > 0),
    }
    assert_eq!(fragments.iter().sum::<usize>(), body.frame_count());
    assert_eq!(objects, 1);
    Ok(())
}
