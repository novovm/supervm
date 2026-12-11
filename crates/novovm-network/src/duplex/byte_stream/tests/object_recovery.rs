use super::*;
use crate::{
    bound_session::authenticate_bound_session,
    carrier_stream::CarrierStreamV1,
    novorudp::{
        carrier_io::NativeCarrierPump,
        endpoint::NativeEndpoint,
        fragments::{FragmentProfile, OutgoingMessage, ReassemblyLimits},
        object_link::{
            NativeApplicationRole, NativeLaneConfig, NativeObjectLink, NativeSendLimits,
            NativeSendPolicy,
        },
        object_sender::ObjectSendState,
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
    tls_transport::{TlsControlV1, TlsScopeV1},
    transport_binding::BoundSecureChannelV1,
};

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
    NativeObjectLink::new(
        endpoint,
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

#[tokio::test]
async fn acknowledged_object_resumes_across_real_relays_without_duplicate_delivery() -> Result<()> {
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
    let (mut a_pump, mut b_pump) = tokio::try_join!(
        NativeCarrierPump::resume(&mut next_a, next_ac, vec![1], &mut sender, 0, || Ok(())),
        NativeCarrierPump::resume(&mut next_b, next_bc, vec![1], &mut receiver, 0, || Ok(())),
    )?;
    assert_ne!(sender.session_id(0), Some(logical));
    assert_eq!(sender.application_session_id(0), Some(logical));
    assert_eq!(receiver.application_session_id(0), Some(logical));
    assert!(validity.is_current());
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
    assert_eq!(before + after, body.frame_count());
    assert!(receiver.poll_complete(1, Instant::now(), 1)?.is_none());
    eprintln!("native relay object recovery: bytes={}, primary_fragments={before}, repair_fragments={after}, presentations=1", bytes.len());
    Ok(())
}
