use super::*;
use crate::novorudp::{
    endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
    object_link::NativeSendPolicy,
    NovoRudpPacingProfile, NovoRudpWindowConfig,
};
use crate::product_overlay::peer_id_from_mldsa65_public_key_v1;
use std::{
    net::UdpSocket,
    sync::atomic::{AtomicUsize, Ordering},
};
const STREAM: u64 = 829;
const DOMAIN: [u8; 32] = [73; 32];

#[test]
fn closing_one_borrowed_carrier_does_not_close_the_shared_application_route() {
    struct Closing(Arc<AtomicUsize>);
    impl NativeApplicationHandlerV1 for Closing {
        fn request(&self, _: AuthenticatedApplicationPeerV1, _: Vec<u8>) -> ApplicationFutureV1 {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn closed(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let closes = Arc::new(AtomicUsize::new(0));
    let route = NativeApplicationRouteV1 {
        stream: STREAM,
        domain: DOMAIN,
        handler: Arc::new(Closing(closes.clone())),
    };
    let mut owner = NativeApplicationDispatcherV1::new(route.clone());
    let node_owner = NativeApplicationDispatcherV1::new(owner.share_route());
    drop(NativeApplicationDispatcherV1::borrowed(route.clone()));
    drop(NativeApplicationDispatcherV1::borrowed(route));
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(owner);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(node_owner);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}
struct Echo {
    allowed: String,
    calls: Arc<AtomicUsize>,
}
impl NativeApplicationHandlerV1 for Echo {
    fn request(&self, peer: AuthenticatedApplicationPeerV1, input: Vec<u8>) -> ApplicationFutureV1 {
        let allowed = self.allowed.clone();
        let calls = self.calls.clone();
        Box::pin(async move {
            ensure!(
                peer.is_current() && peer.id() == allowed,
                "application not granted"
            );
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(5)).await;
            Ok(input)
        })
    }
}
fn pair() -> Result<(NativeObjectLink, NativeObjectLink)> {
    pair_with_lanes(|| Ok(vec![lane(STREAM, DOMAIN, MAX_WIRE_BYTES * 2)?]))
}

fn pair_with_lanes(
    lanes: impl Fn() -> Result<Vec<NativeLaneConfig>>,
) -> Result<(NativeObjectLink, NativeObjectLink)> {
    let sockets = [
        UdpSocket::bind("127.0.0.1:0")?,
        UdpSocket::bind("127.0.0.1:0")?,
    ];
    let addresses = [sockets[0].local_addr()?, sockets[1].local_addr()?];
    let keys = [
        crate::test_identity::key(121),
        crate::test_identity::key(122),
    ];
    let now = Instant::now();
    let mut links = Vec::new();
    for (index, socket) in sockets.into_iter().enumerate() {
        let endpoint = NativeEndpoint::bind(
            socket,
            keys[index].clone(),
            vec![NativePeer {
                key: keys[1 - index].public_key().to_vec(),
                address: addresses[1 - index],
            }],
            NativeHandshakeBudget {
                lifetime: Duration::from_secs(5),
                retry: Duration::from_millis(10),
            },
            1000,
            now,
        )?;
        links.push(NativeObjectLink::new(
            endpoint,
            lanes()?,
            NativeSendPolicy {
                window: NovoRudpWindowConfig::default(),
                pacing: NovoRudpPacingProfile::default(),
                ttl: DEADLINE,
            },
        )?);
    }
    while links.iter().any(|link| link.session_id(0).is_none()) {
        ensure!(
            now.elapsed() < Duration::from_secs(5),
            "application fixture handshake timeout"
        );
        for link in &mut links {
            let _ = link.poll(1000, Instant::now(), 64)?;
        }
    }
    let client = links.pop().unwrap();
    let server = links.pop().unwrap();
    Ok((server, client))
}
fn dispatcher(allowed: String, calls: Arc<AtomicUsize>) -> NativeApplicationDispatcherV1 {
    NativeApplicationDispatcherV1::new(NativeApplicationRouteV1 {
        stream: STREAM,
        domain: DOMAIN,
        handler: Arc::new(Echo { allowed, calls }),
    })
}
async fn receive(
    server: &mut NativeObjectLink,
    client: &mut NativeObjectLink,
    dispatcher: &mut NativeApplicationDispatcherV1,
    request: &mut NativeApplicationClientV1,
) -> Result<Vec<u8>> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let now = Instant::now();
            let _ = server.poll(1000, now, 64)?;
            let _ = client.poll(1000, now, 64)?;
            dispatcher.poll(server, now, None)?;
            if let Some(response) = request.poll(client, now)? {
                return Ok(response);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await?
}
fn reconnect_pair() -> Result<(
    NativeObjectLink,
    crate::product_overlay::TransportIdentity,
    impl Fn(UdpSocket) -> Result<NativeObjectLink>,
    impl Fn() -> NativeHandshakeBudget,
)> {
    let service = crate::test_identity::key(125);
    let user = crate::test_identity::key(126);
    let budget = || NativeHandshakeBudget {
        lifetime: Duration::from_secs(2),
        retry: Duration::from_millis(10),
    };
    let link = |endpoint| {
        NativeObjectLink::new(
            endpoint,
            vec![lane(STREAM, DOMAIN, MAX_WIRE_BYTES * 2)?],
            NativeSendPolicy {
                window: NovoRudpWindowConfig::default(),
                pacing: NovoRudpPacingProfile::default(),
                ttl: DEADLINE,
            },
        )
    };
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let mut endpoint =
        NativeEndpoint::listen_clients(socket, service.clone(), 1, vec![STREAM], budget())?;
    endpoint.enable_client_reconnect_v1()?;
    let remote = NativePeer {
        key: service.public_key().to_vec(),
        address: endpoint.local_addr()?,
    };
    let server = link(endpoint)?;
    let key = user.clone();
    let open = move |socket| {
        link(NativeEndpoint::connect_client(
            socket,
            key.clone(),
            remote.clone(),
            budget(),
            1000,
            Instant::now(),
        )?)
    };

    Ok((server, user, open, budget))
}
#[tokio::test]
async fn expired_first_offer_does_not_steal_authenticated_reply_slot() -> Result<()> {
    let (mut server, user, open, budget) = reconnect_pair()?;
    let id = peer_id_from_mldsa65_public_key_v1(user.public_key());
    let start = Instant::now();
    server.retire_idle_clients(start, DEADLINE, &Default::default(), 1)?;
    let mut first = open(UdpSocket::bind("127.0.0.1:0")?)?;
    while server.peer_count() == 0 {
        ensure!(start.elapsed() < budget().lifetime, "offer not seen");
        let _ = first.poll(1000, Instant::now(), 64)?;
        let _ = server.poll(1000, Instant::now(), 64)?;
        tokio::task::yield_now().await;
    }
    assert!(server.session_id(0).is_none());
    // Keep the old port bound but never confirm that handshake.
    tokio::time::sleep(budget().lifetime + budget().retry).await;
    let _ = server.poll(1000, Instant::now(), 64)?;
    assert_eq!(server.peer_count(), 0);
    let mut next = open(UdpSocket::bind("127.0.0.1:0")?)?;
    let begin = Instant::now();
    while next.session_id(0).is_none() {
        ensure!(begin.elapsed() < budget().lifetime, "replacement handshake");
        let _ = next.poll(1000, Instant::now(), 64)?;
        let _ = server.poll(1000, Instant::now(), 64)?;
        tokio::task::yield_now().await;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut route = dispatcher(id.clone(), calls.clone());
    let mut request = NativeApplicationClientV1::attach(&mut next, 0, STREAM, DOMAIN)?;
    request.begin(b"current", Instant::now())?;
    assert_eq!(
        receive(&mut server, &mut next, &mut route, &mut request).await?,
        b"current"
    );
    assert_eq!(server.peer_index(&id), Some(1));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn new_authenticated_port_can_dispatch_after_a_retired_unanswered_request() -> Result<()> {
    let service = crate::test_identity::key(121);
    let user = crate::test_identity::key(122);
    let budget = || NativeHandshakeBudget {
        lifetime: Duration::from_secs(5),
        retry: Duration::from_millis(10),
    };
    let link = |endpoint| {
        NativeObjectLink::new(
            endpoint,
            vec![lane(STREAM, DOMAIN, MAX_WIRE_BYTES * 2)?],
            NativeSendPolicy {
                window: NovoRudpWindowConfig::default(),
                pacing: NovoRudpPacingProfile::default(),
                ttl: DEADLINE,
            },
        )
    };
    let mut endpoint = NativeEndpoint::listen_clients(
        UdpSocket::bind("127.0.0.1:0")?,
        service.clone(),
        1,
        vec![STREAM],
        budget(),
    )?;
    endpoint.enable_client_reconnect_v1()?;
    let remote = NativePeer {
        key: service.public_key().to_vec(),
        address: endpoint.local_addr()?,
    };
    let mut server = link(endpoint)?;
    let calls = Arc::new(AtomicUsize::new(0));
    let mut route = dispatcher(
        peer_id_from_mldsa65_public_key_v1(user.public_key()),
        calls.clone(),
    );
    let mut previous: Option<(NativeObjectLink, AuthenticatedApplicationPeerV1)> = None;
    for turn in 0..3 {
        let start = Instant::now();
        let mut client = link(NativeEndpoint::connect_client(
            UdpSocket::bind("127.0.0.1:0")?,
            user.clone(),
            remote.clone(),
            budget(),
            1000,
            start,
        )?)?;
        while client.session_id(0).is_none() {
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "handshake timeout"
            );
            let now = Instant::now();
            let _ = client.poll(1000, now, 64)?;
            let _ = server.poll(1000, now, 64)?;
            route.poll(&mut server, now, None)?;
        }
        let mut request = NativeApplicationClientV1::attach(&mut client, 0, STREAM, DOMAIN)?;
        request.begin(&[turn; 137], Instant::now())?;
        if turn == 0 {
            // Retain the old socket but never consume its response or ACK it.
            while calls.load(Ordering::SeqCst) == 0 {
                ensure!(
                    start.elapsed() < Duration::from_secs(5),
                    "no initial dispatch"
                );
                let now = Instant::now();
                let _ = client.poll(1000, now, 64)?;
                request.progress(&mut client, now)?;
                let _ = server.poll(1000, now, 64)?;
                route.poll(&mut server, now, None)?;
            }
        } else {
            assert_eq!(
                receive(&mut server, &mut client, &mut route, &mut request).await?,
                [turn; 137]
            );
        }
        if let Some((_, old)) = previous.take() {
            assert!(!old.is_current());
        }
        previous = Some((client, route.bindings[&0].peer.clone()));
        assert_eq!(calls.load(Ordering::SeqCst), turn as usize + 1);
    }
    Ok(())
}

#[tokio::test]
async fn candidate_requires_delivered_reverse_pulses_and_fresh_forward_notices() -> Result<()> {
    let (mut server, mut link) = pair()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let principal = peer_id_from_mldsa65_public_key_v1(link.local_identity());
    let mut route = dispatcher(principal, calls.clone());
    let mut client = NativeApplicationClientV1::attach(&mut link, 0, STREAM, DOMAIN)?;
    client.begin(b"subscribe", Instant::now())?;
    assert_eq!(
        receive(&mut server, &mut link, &mut route, &mut client).await?,
        b"subscribe"
    );
    assert!(client.begin_pulse_trial(true).is_err());
    client.authenticated_peer()?.enable_idle_pulse();
    let mut trial = client.begin_pulse_trial(true)?;
    route.bindings[&0].peer.enable_idle_pulse();
    let deadline = Instant::now() + PULSE_INTERVAL * 4;
    loop {
        let now = Instant::now();
        ensure!(
            now < deadline,
            "candidate did not prove bidirectional delivery"
        );
        let _ = server.poll(1000, now, 64)?;
        route.poll(&mut server, now, None)?;
        let report = link.poll(1000, now, 64)?;
        assert!(client.poll_subscribed(&mut link, now)?.is_none());
        if client.poll_pulse_trial(&mut link, &mut trial, &report, now)? {
            assert!(client.binding.change_sequence >= 2);
            assert!(route.bindings[&0].reverse_sequence >= 2);
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn unrelated_or_expired_completion_never_qualifies_a_candidate() -> Result<()> {
    use crate::novorudp::object_link::NativeSendCompletion;
    let body = encode(CHANGED, [1; 16], 0, &[IDLE_PULSE], DOMAIN)?;
    let other = encode(CHANGED, [1; 16], 1, &[IDLE_PULSE], DOMAIN)?;
    let now = Instant::now();
    let mut trial = NativePulseTrial {
        session: [1; 16],
        notice: 0,
        pending: Some(body.clone()),
        acknowledged: None,
        previous: Some(now),
        recovering: true,
    };
    let mut report = NativeLinkPoll::default();
    report.completed.push(NativeSendCompletion {
        peer: 0,
        stream: STREAM,
        state: ObjectSendState::Delivered,
        body: other.clone(),
        diagnostic_tag: None,
        traffic: None,
    });
    assert!(!trial.observe(&report, 1, now));
    report.completed[0].body = body;
    report.completed[0].state = ObjectSendState::Expired;
    assert!(!trial.observe(&report, 1, now));
    assert!(trial.previous.is_none());
    trial.pending = Some(other.clone());
    report.completed[0].body = other.clone();
    report.completed[0].state = ObjectSendState::Delivered;
    assert!(!trial.observe(&report, 1, now));
    report.completed.clear();
    trial.pending = Some(encode(CHANGED, [1; 16], 2, &[IDLE_PULSE], DOMAIN)?);
    assert!(!trial.observe(&report, 2, now));
    assert_eq!(trial.previous, Some(now));
    assert!(trial.acknowledged.is_none());
    trial.acknowledged = Some(now);
    assert!(!trial.observe(&report, 3, now + PULSE_INTERVAL));
    Ok(())
}

#[tokio::test]
async fn real_udp_application_roundtrip_preserves_utf8_and_exact_authenticated_principal(
) -> Result<()> {
    let (mut a, mut b) = pair()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let principal = peer_id_from_mldsa65_public_key_v1(b.local_identity());
    let mut route = dispatcher(principal, calls.clone());
    let mut client = NativeApplicationClientV1::attach(&mut b, 0, STREAM, DOMAIN)?;
    let service = client.authenticated_peer()?.clone();
    assert!(service.authenticates_mldsa65_key(a.local_identity()));
    assert!(!service.authenticates_mldsa65_key(b.local_identity()));
    assert!(!service.authenticates_mldsa65_key(&[]));
    for payload in [
        "B instruction: 读取文件\n".repeat(3000),
        "B tool receipt: 修改已验证".into(),
    ] {
        client.begin(payload.as_bytes(), Instant::now())?;
        assert_eq!(
            receive(&mut a, &mut b, &mut route, &mut client).await?,
            payload.as_bytes()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let claimant = &route.bindings[&0].peer;
    assert!(claimant.authenticates_mldsa65_key(b.local_identity()));
    assert_eq!(claimant.channel_binding()?, service.channel_binding()?);
    // Model the other already-authenticated endpoint pair with a different
    // transport session. Both sides calculate the same channel selector.
    let mut source = service.clone();
    let mut remote_source = claimant.clone();
    for carrier in [&mut source, &mut remote_source] {
        carrier.source = None;
        carrier.session[0] ^= 1;
        carrier.channel_binding[0] ^= 1;
    }
    let selected = service.native_continuation(&source)?;
    assert_eq!(selected, claimant.native_continuation(&remote_source)?);
    assert!(claimant.native_continuation(&source).is_err());
    assert!(service.native_continuation(&service).is_err());
    source.channel_binding[0] ^= 2;
    assert_ne!(selected, service.native_continuation(&source)?);
    let (_, mut other) = pair()?;
    let new_session = NativeApplicationClientV1::attach(&mut other, 0, STREAM, DOMAIN)?;
    assert_ne!(
        new_session.authenticated_peer()?.channel_binding()?,
        service.channel_binding()?
    );
    assert!(NativeApplicationClientV1::attach(&mut b, 0, STREAM, DOMAIN).is_err());
    drop(b);
    assert!(service.native_continuation(&source).is_err());
    assert!(!service.authenticates_mldsa65_key(a.local_identity()));
    assert!(service.channel_binding().is_err());
    assert!(client.authenticated_peer().is_err());
    Ok(())
}
#[tokio::test]
async fn spoofed_body_cannot_replace_transport_principal_or_retry_rejected_call() -> Result<()> {
    let (mut a, mut b) = pair()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let mut route = dispatcher("another authorized node".into(), calls.clone());
    let mut client = NativeApplicationClientV1::attach(&mut b, 0, STREAM, DOMAIN)?;
    client.begin(
        br#"{"peerId":"another authorized node","operation":"submit"}"#,
        Instant::now(),
    )?;
    let rejected = receive(&mut a, &mut b, &mut route, &mut client)
        .await
        .unwrap_err();
    assert!(rejected.is::<NativeApplicationRejected>());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(client.begin(b"retry", Instant::now()).is_err());
    Ok(())
}
#[tokio::test]
async fn changed_payload_at_old_sequence_is_not_executed_again() -> Result<()> {
    let (mut a, mut b) = pair()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let mut route = dispatcher(a.peer_id(0)?.into(), calls.clone());
    let mut client = NativeApplicationClientV1::attach(&mut b, 0, STREAM, DOMAIN)?;
    client.begin(b"first", Instant::now())?;
    receive(&mut a, &mut b, &mut route, &mut client).await?;
    let old = encode(
        REQUEST,
        b.session_id(0).unwrap(),
        0,
        b"different body, old sequence",
        DOMAIN,
    )?;
    assert!(b.try_send(0, STREAM, &old, Instant::now())?);
    for _ in 0..150 {
        let now = Instant::now();
        let _ = a.poll(1000, now, 64)?;
        let _ = b.poll(1000, now, 64)?;
        route.poll(&mut a, now, None)?;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(route.bindings[&0].busy);
    Ok(())
}
#[test]
fn retired_link_deadline_and_oversized_body_fail_closed() -> Result<()> {
    let (a, mut b) = pair()?;
    let mut client = NativeApplicationClientV1::attach(&mut b, 0, STREAM, DOMAIN)?;
    assert!(client
        .begin(&vec![0; MAX_WIRE_BYTES], Instant::now())
        .is_err());
    client.begin(b"original", Instant::now())?;
    assert!(client.poll(&mut b, Instant::now() + DEADLINE).is_err());
    assert!(client.begin(b"replay", Instant::now()).is_err());
    drop(a);
    drop(b);
    assert!(!client.binding.peer.is_current());
    Ok(())
}

#[test]
fn reverse_loss_notifies_once_per_authenticated_pulse() {
    let start = Instant::now();
    let mut last = None;
    let due = start + PULSE_INTERVAL * 2;
    assert!(!lost_reverse_pulse(&mut last, due));
    last = Some(start);
    assert!(!lost_reverse_pulse(&mut last, start + PULSE_INTERVAL));
    assert!(lost_reverse_pulse(&mut last, due));
    assert!(!lost_reverse_pulse(&mut last, due + DEADLINE));
    last = Some(due);
    assert!(lost_reverse_pulse(&mut last, due + PULSE_INTERVAL * 2));
}

#[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
#[test]
#[ignore = "requires approved local Wintun installation and unused /30"]
fn virtual_nic_kernel_through_authenticated_link() -> Result<()> {
    use crate::virtual_nic as nic;
    use std::net::Ipv4Addr;
    let client_ip: Ipv4Addr = std::env::var("NOVONET_TEST_NIC_CLIENT")?.parse()?;
    let service_ip = Ipv4Addr::from(u32::from(client_ip).checked_add(1).context("bad address")?);
    let pair = nic::Pair::new(client_ip, service_ip, 49190, 49191)?;
    let asas = u64::from_be_bytes(*b"NVASAS01");
    let (mut server, mut client) =
        pair_with_lanes(|| dedicated_lanes(asas, DOMAIN, MAX_WIRE_BYTES * 2))?;
    let mut app = NativeApplicationClientV1::attach(&mut client, 0, asas, DOMAIN)?;
    let peer = app.authenticated_peer()?.clone();
    let key = server.local_identity().to_vec();
    let wrong = client.local_identity().to_vec();
    let role = NativeApplicationRole::Client;
    ensure!(nic::Adapter::open(&mut client, &peer, role, pair, &wrong).is_err());
    // This test uses a loopback UDP carrier. Supply only the local grant;
    // production gates the grant on a dedicated carrier and application login.
    ensure!(peer.nic_grant.set((pair, key.clone())).is_ok());
    ensure!(app.poll_subscribed(&mut client, Instant::now())?.is_none());
    ensure!(app.binding.nic.is_some());
    let cfg = nic::lane(nic::reservation(MAX_WIRE_BYTES * 2)?, DEADLINE)?;
    let sid = server.claim_application_session(
        0,
        cfg.stream,
        cfg.domain,
        NativeApplicationRole::Service,
    )?;
    ensure!(sid == peer.session_id());
    let start = Instant::now();
    let socket = loop {
        match UdpSocket::bind((client_ip, 49190)) {
            Ok(s) => break s,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e.into()),
        }
    };
    socket.connect((service_ip, 49191))?;
    socket.set_nonblocking(true)?;
    let payload = [0x61u8; 1300];
    socket.send(&payload)?;
    let mut response = [0; 1400];
    let mut echoed = false;
    let start = Instant::now();
    loop {
        ensure!(
            start.elapsed() < Duration::from_secs(5),
            "driver/transport round trip timed out"
        );
        let now = Instant::now();
        let _ = client.poll(1000, now, 64)?;
        let _ = server.poll(1000, now, 64)?;
        ensure!(app.poll_subscribed(&mut client, now)?.is_none());
        if let Some(body) = server.poll_complete(cfg.stream, now, 64)? {
            let bytes = body.chunks.concat();
            ensure!(
                !echoed
                    && bytes.len() == 24 + 28 + payload.len()
                    && bytes[..16] == sid
                    && bytes[52..] == payload
            );
            let mut packet = bytes[24..].to_vec();
            for i in 12..16 {
                packet.swap(i, i + 4);
            }
            packet.swap(20, 22);
            packet.swap(21, 23);
            let reply = nic::frame(sid, 1, &packet)?;
            ensure!(server.try_send(0, cfg.stream, &reply, now)?);
            echoed = true;
        }
        match socket.recv(&mut response) {
            Ok(n) => {
                ensure!(echoed && response[..n] == payload);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(app
        .binding
        .nic
        .as_mut()
        .unwrap()
        .progress(&mut client, Instant::now(), 64, &wrong)
        .is_err());
    Ok(())
}

#[cfg(feature = "virtual-nic")]
#[test]
fn virtual_nic_isolated_authenticated_delivery() -> Result<()> {
    use crate::virtual_nic as nic;
    let (mut server, mut client) = pair_with_lanes(|| {
        Ok(vec![
            lane(STREAM, DOMAIN, MAX_WIRE_BYTES * 2)?,
            nic::lane(8192, DEADLINE)?,
        ])
    })?;
    let app = NativeApplicationClientV1::attach(&mut client, 0, STREAM, DOMAIN)?;
    let peer = app.authenticated_peer()?.clone();
    let sid = peer.session_id();
    ensure!(peer.authenticates_mldsa65_key(server.local_identity()));
    ensure!(!peer.authenticates_mldsa65_key(client.local_identity()));
    let cfg = nic::lane(8192, DEADLINE)?;
    let role = NativeApplicationRole::Client;
    ensure!(client.claim_application_session(0, cfg.stream, cfg.domain, role)? == sid);
    ensure!(client
        .claim_application_session(0, cfg.stream, cfg.domain, role)
        .is_err());
    let msg = nic::frame(sid, 1, &[9; 1400])?;
    let start = Instant::now();
    ensure!(client.try_send(0, cfg.stream, &msg, start)?);
    loop {
        ensure!(start.elapsed() < DEADLINE, "NIC lane timed out");
        let now = Instant::now();
        let _ = client.poll(1000, now, 64)?;
        let _ = server.poll(1000, now, 64)?;
        if let Some(got) = server.poll_complete(cfg.stream, now, 64)? {
            ensure!(got.peer == server.peer_id(0)?);
            let body = got.chunks.concat();
            ensure!(body[..16] == sid && body[24..] == [9; 1400]);
            ensure!(server.poll_complete(STREAM, now, 64)?.is_none());
            break;
        }
    }
    drop(client);
    ensure!(!peer.is_current());
    Ok(())
}

#[tokio::test]
async fn paired_finished_reauthorizes_before_second_miss_with_live_standby() -> Result<()> {
    let (mut server, user, open, budget) = reconnect_pair()?;
    let id = peer_id_from_mldsa65_public_key_v1(user.public_key());

    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let mut client = open(socket.try_clone()?)?;
    let start = Instant::now();
    while client.session_id(0).is_none() {
        ensure!(start.elapsed() < budget().lifetime, "initial handshake");
        let _ = client.poll(1000, Instant::now(), 64)?;
        let _ = server.poll(1000, Instant::now(), 64)?;
        tokio::task::yield_now().await;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut route = dispatcher(id, calls.clone());
    let mut app = NativeApplicationClientV1::attach(&mut client, 0, STREAM, DOMAIN)?;
    app.begin(b"subscribe", Instant::now())?;
    assert_eq!(
        receive(&mut server, &mut client, &mut route, &mut app).await?,
        b"subscribe"
    );
    app.authenticated_peer()?.enable_idle_pulse();
    let old = client.session_id(0);
    let last = client.peer_last_authenticated(0).unwrap();
    let mut watch = paired::SessionWatch::default();
    let armed = last + PULSE_INTERVAL;
    assert_eq!(
        watch.native(
            &mut app,
            &mut client,
            Some(&user),
            DEADLINE,
            false,
            Some((IDLE_PULSE, Some(armed))),
            armed
        )?,
        paired::NativeDecision::Healthy
    );
    assert_eq!(old, client.session_id(0));
    let dial = armed + PULSE_INTERVAL / 2;
    server.reverse_application(0, None, dial)?;
    for tick in 0..70 {
        let now = dial + Duration::from_millis(tick * 10);
        // Drop old-session application traffic on the return path.
        // Otherwise a real UDP ACK correctly cancels the silence watch.
        let _ = server.poll(3250 + tick * 10, now, 64)?;
        let _ = client.poll_with_receiver(3250 + tick * 10, now, 64, |wire| {
            match socket.recv_from(wire) {
                Ok((len, source))
                    if wire[..len].starts_with(b"NVHCONT1")
                        || wire[..len].starts_with(b"NVHSHK") =>
                {
                    Ok(Some((len, source)))
                }
                Ok(_) => Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            }
        })?;

        if let paired::NativeDecision::AuthorizeReverse(at) = watch.native(
            &mut app,
            &mut client,
            Some(&user),
            DEADLINE,
            false,
            Some((IDLE_PULSE, Some(now))),
            now,
        )? {
            assert_eq!(at, last);
            assert_ne!(old, client.session_id(0));
            assert_eq!(server.session_id(0), old);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            return Ok(());
        }
    }
    anyhow::bail!(
        "reverse flight incomplete: last unchanged={} offer={}",
        client.peer_last_authenticated(0) == Some(last),
        client.reverse_offer_received(dial)
    )
}
