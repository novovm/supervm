use super::*;
use crate::{
    mailbox_rpc::MailboxRequestV1,
    mailbox_store::MailboxStore,
    mailbox_structured::native_session::NativeMailboxClient,
    native_application::{
        ApplicationFutureV1, AuthenticatedApplicationPeerV1, NativeApplicationClientV1,
        NativeApplicationHandlerV1,
    },
    novorudp::endpoint::NativePeer,
    service_concurrency::AdmissionKind,
};
use std::sync::atomic::AtomicUsize;
const APP: u64 = u64::from_be_bytes(*b"NVASAS01");
const APP_DOMAIN: [u8; 32] = [86; 32];

#[test]
fn shared_application_reserves_whole_frames_without_overcommitting() -> Result<()> {
    use crate::service_concurrency::{ResourcePressureV1, ResourceSnapshotV1};
    let resources = ResourceSnapshotV1 {
        cpu_parallelism: 32,
        available_memory_bytes: 256 * 1024 * 1024,
        pressure: ResourcePressureV1::Normal,
    };
    let owner = ServiceConcurrencyV1::new(resources);
    let app = NativeApplicationRouteV1 {
        stream: APP,
        domain: APP_DOMAIN,
        handler: Arc::new(SlowApplication(Arc::default(), Arc::default())),
    };
    let base = LIMITS.wire_bytes + crate::native_application::MAX_WIRE_BYTES;
    // Only ASAS multiplexes the additional authenticated IPv4 frame. Keep
    // the exact byte assertion for other application streams as well.
    #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
    let minimum = {
        let other = NativeApplicationRouteV1 {
            stream: APP + 1,
            domain: APP_DOMAIN,
            handler: app.handler.clone(),
        };
        let plain = reserve_link_transport(&owner, Some(&other))?;
        assert_eq!(plain.bytes_per_direction(), base);
        base + crate::virtual_nic::LIMIT
    };
    #[cfg(not(all(feature = "virtual-nic", windows, target_arch = "x86_64")))]
    let minimum = base;
    let budget = owner.snapshot();
    assert!(budget.transport_bytes / (budget.connection_limit + 1) / 2 < minimum);
    let mut permits = Vec::new();
    for _ in 0..budget.transport_bytes / (minimum * 2) {
        let permit = reserve_link_transport(&owner, Some(&app))?;
        assert_eq!(permit.bytes_per_direction(), minimum);
        permits.push(permit);
    }
    assert!(!permits.is_empty());
    assert!(reserve_link_transport(&owner, Some(&app)).is_err());
    assert!(owner.snapshot().reserved_transport_bytes <= budget.transport_bytes);
    drop(permits);
    assert_eq!(owner.snapshot().reserved_transport_bytes, 0);
    owner.update_resources(ResourceSnapshotV1 {
        available_memory_bytes: 16 * 1024 * 1024,
        ..resources
    });
    assert!(reserve_link_transport(&owner, Some(&app)).is_err());
    assert_eq!(owner.snapshot().reserved_transport_bytes, 0);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn shared_application_survives_two_authenticated_carrier_connections() -> Result<()> {
    use crate::{
        bound_session::peer_time::authenticate_mailbox_native_v8,
        iroh_transport::{IrohConfigV1, IrohEndpointOwnerV1},
        product_directory::sign_relay_record_v1,
        product_rendezvous_owned::run_self_owned_node_with_native_v7,
        product_service_lease::{
            IrohServiceEndpointV1, SelfOwnedTrustV1, ServiceLeaseBookV1, ServiceLeaseFileV1,
        },
    };
    use zeroize::Zeroizing;
    struct Echo(Arc<AtomicUsize>);
    impl NativeApplicationHandlerV1 for Echo {
        fn request(
            &self,
            peer: AuthenticatedApplicationPeerV1,
            bytes: Vec<u8>,
        ) -> ApplicationFutureV1 {
            let calls = self.0.clone();
            Box::pin(async move {
                ensure!(peer.is_current(), "retired carrier test peer");
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(bytes)
            })
        }
    }
    // The server and both carrier connections share the process-wide endpoint budget.
    let _guard = crate::SERVICE_TEST_SERIAL.acquire().await?;
    let directory = tempfile::tempdir()?;
    let key = crate::test_identity::key(87);
    let client = crate::test_identity::key(88);
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let resources = ServiceConcurrencyV1::from_host();
    let route = NativeApplicationRouteV1 {
        stream: APP,
        domain: APP_DOMAIN,
        handler: Arc::new(Echo(calls.clone())),
    };
    let listener = NativeMailboxListenerV7::bind_adaptive_observed_with_application_v2(
        "127.0.0.1:0".parse()?,
        key.clone(),
        stop.clone(),
        64 * 1024 * 1024,
        resources.clone(),
        Arc::new(Vec::new),
        route,
    )?;
    assert!(listener.observation().is_some());
    assert_eq!(listener.wire_ceiling(), None);
    let mailbox = Arc::new(MailboxServiceV1::new(
        MailboxStore::open_contributor(
            directory.path().join("mailbox.db"),
            Default::default(),
            true,
        )?,
        key.clone(),
    ));
    let journal = directory.path().join("service.journal");
    let activated_key = key.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    let send = std::sync::Mutex::new(Some(send));
    let local =
        || IrohConfigV1::new(&[], "127.0.0.1".parse()?)?.with_bind_address("127.0.0.1:0".parse()?);
    let server = run_self_owned_node_with_native_v7(
        local()?
            .with_owned_service_identity(Zeroizing::new([91; 32]))?
            .with_service_concurrency(resources),
        key.clone(),
        [client.public_key().to_vec()].into(),
        stop.clone(),
        mailbox,
        listener,
        move |endpoint, until| {
            let now = now_ms()?;
            let record = sign_relay_record_v1(
                &activated_key,
                "ASAS-carrier-component-test",
                vec![endpoint.endpoint()?],
                now,
                until,
                1,
            )?;
            let mut book = ServiceLeaseBookV1::new_self_owned(
                SelfOwnedTrustV1 {
                    version: 2,
                    node_pins: [activated_key.public_key().to_vec()].into(),
                },
                vec![record],
                now,
                crate::test_identity::key(90),
            )?;
            let bytes = book.checkpoint()?;
            book.attach_persistence(
                ServiceLeaseFileV1::create(&journal, Zeroizing::new([92; 32]), &bytes)?,
                &bytes,
            )?;
            let host = Arc::new(ServiceLeaseHostV1::new(activated_key, book)?);
            host.rotate_self_owned(endpoint, now, until)?;
            host.rotate_native_carrier_mailbox_bulk_v1(true, now, until)?;
            Ok(host)
        },
        move |record| {
            if let Some(send) = send.lock().unwrap().take() {
                let _ = send.send(record.clone());
            }
            Ok(())
        },
    );
    let testing = async {
        let record = receive.await?;
        let address = IrohServiceEndpointV1::from_record(&record)?.address;
        let owner = IrohEndpointOwnerV1::bind(local()?, || Ok(())).await?;
        let result = owner
            .with_continuous_service_v4(
                || Ok(()),
                move |scope| {
                    Box::pin(async move {
                        for payload in [
                            b"first ASAS carrier".as_slice(),
                            b"second ASAS carrier".as_slice(),
                        ] {
                            let mut stream = scope.connect(&address).await?.into();
                            let (channel, _) = authenticate_mailbox_native_v8(
                                &mut stream,
                                &client,
                                key.public_key().to_vec(),
                                Instant::now() + Duration::from_secs(10),
                                &mut HandshakeReplayCacheV1::new(8),
                                &mut |_, _| Ok(()),
                            )
                            .await?;
                            let (endpoint, mut pump) = NativeCarrierPump::attach_continuous_v7(
                                &mut stream,
                                channel,
                                vec![APP],
                            )?;
                            let mut link = NativeObjectLink::new(
                                endpoint,
                                vec![crate::native_application::lane(
                                    APP,
                                    APP_DOMAIN,
                                    crate::native_application::MAX_WIRE_BYTES * 2,
                                )?],
                                NativeSendPolicy::reliable_carrier_v1(REQUEST_DEADLINE),
                            )?;
                            let mut application =
                                NativeApplicationClientV1::attach(&mut link, 0, APP, APP_DOMAIN)?;
                            application.begin(payload, Instant::now())?;
                            tokio::time::timeout(Duration::from_secs(10), async {
                                loop {
                                    let now = Instant::now();
                                    let _ = link.poll(now_ms()?, now, 64)?;
                                    if let Some(reply) = application.poll(&mut link, now)? {
                                        ensure!(
                                            reply == payload,
                                            "carrier application reply differs"
                                        );
                                        break Ok::<(), anyhow::Error>(());
                                    }
                                    tokio::select! {
                                        progressed = pump.progress() => { progressed?; },
                                        _ = tokio::time::sleep(Duration::from_millis(1)) => {},
                                    }
                                }
                            })
                            .await??;
                        }
                        Ok::<(), anyhow::Error>(())
                    })
                },
            )
            .await;
        let closed = owner.close().await;
        result?;
        closed
    };
    let testing = async {
        let result = testing.await;
        stop.store(true, Ordering::Release);
        result
    };
    let (served, tested) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(server, testing)
    })
    .await?;
    tested?;
    if let Err(error) = served {
        ensure!(
            error.to_string() == "service stopped by owner",
            "unexpected owner failure: {error:#}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    Ok(())
}
struct SlowApplication(Arc<AtomicUsize>, Arc<tokio::sync::Notify>);
impl NativeApplicationHandlerV1 for SlowApplication {
    fn request(&self, peer: AuthenticatedApplicationPeerV1, input: Vec<u8>) -> ApplicationFutureV1 {
        let calls = self.0.clone();
        let gate = self.1.clone();
        Box::pin(async move {
            ensure!(peer.is_current(), "retired test peer");
            calls.fetch_add(1, Ordering::SeqCst);
            gate.notified().await;
            Ok(input)
        })
    }
}
#[tokio::test(flavor = "current_thread")]
async fn application_and_mailbox_share_the_real_listener_without_blocking_each_other() -> Result<()>
{
    exercise_application_listener(false, false, None).await
}

#[tokio::test(flavor = "current_thread")]
async fn paired_ipv4_uses_the_same_authenticated_listener_and_keeps_ipv6() -> Result<()> {
    exercise_application_listener(true, true, None).await?;
    exercise_application_listener(true, false, None).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a local IPv6 address and two different local IPv4 interfaces"]
async fn paired_rebind_on_selected_interfaces() -> Result<()> {
    let addresses = (
        std::env::var("ASAS_TEST_PRIMARY_V6")?.parse()?,
        std::env::var("ASAS_TEST_WIRED_V4")?.parse()?,
        std::env::var("ASAS_TEST_HOTSPOT_V4")?.parse()?,
    );
    exercise_application_listener(true, true, Some(addresses)).await?;
    exercise_application_listener(true, false, Some(addresses)).await
}

async fn exercise_application_listener(
    dual: bool,
    use_ipv4: bool,
    interfaces: Option<(std::net::Ipv6Addr, std::net::Ipv4Addr, std::net::Ipv4Addr)>,
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let server_key = crate::test_identity::key(87);
    let client_key = crate::test_identity::key(88);
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Notify::new());
    let controller = ServiceConcurrencyV1::new(crate::service_concurrency::ResourceSnapshotV1 {
        cpu_parallelism: 8,
        available_memory_bytes: 8 * 1024 * 1024 * 1024,
        pressure: crate::service_concurrency::ResourcePressureV1::Normal,
    });
    let route = NativeApplicationRouteV1 {
        stream: APP,
        domain: APP_DOMAIN,
        handler: Arc::new(SlowApplication(calls.clone(), gate.clone())),
    };
    let (v6, local, other) = interfaces.unwrap_or((
        std::net::Ipv6Addr::LOCALHOST,
        std::net::Ipv4Addr::LOCALHOST,
        std::net::Ipv4Addr::new(127, 0, 0, 2),
    ));
    let primary = if dual {
        std::net::SocketAddr::from((v6, 0))
    } else {
        std::net::SocketAddr::from((local, 0))
    };
    let mut listener = NativeMailboxListenerV7::bind_adaptive_with_application(
        primary,
        primary,
        server_key.clone(),
        stop.clone(),
        (Some(4), Some(64 * 1024 * 1024)),
        controller.clone(),
        route.clone(),
    )?;
    let mut server_address = listener.route().address;
    let mut live_update = None;
    if dual {
        let occupied = UdpSocket::bind((local, 0))?;
        let paired = listener.enable_paired_ipv4(
            local,
            Some(occupied.local_addr()?.port()),
            Default::default(),
        )?;
        assert_ne!(paired, occupied.local_addr()?);
        assert_eq!(listener.route().address, server_address);
        assert!(listener
            .enable_paired_ipv4(local, None, Default::default())
            .is_err());
        let updates = listener.paired_address_updates()?;
        assert!(listener.paired_address_updates().is_err());
        let mut change = async |ip| -> Result<std::io::Result<std::net::SocketAddr>> {
            let (tx, rx) = tokio::sync::oneshot::channel();
            updates
                .try_send((ip, tx))
                .map_err(|_| anyhow::anyhow!("paired request lost"))?;
            listener
                .link
                .poll_paired(listener.paired_readiness.as_mut().unwrap());
            Ok(rx.await?)
        };
        assert!(change(std::net::Ipv4Addr::UNSPECIFIED).await?.is_err());
        let conflict = UdpSocket::bind((other, paired.port()))?;
        assert!(change(other).await?.is_err());
        assert!(UdpSocket::bind(paired).is_err());
        drop(conflict);
        let replacement = change(other).await??;
        assert_eq!(replacement.port(), paired.port());
        assert_eq!(replacement.ip(), other);
        assert_eq!(change(other).await??, replacement);
        assert!(UdpSocket::bind(paired).is_ok());
        assert_eq!(listener.route().address, server_address);
        if use_ipv4 {
            server_address = replacement;
        } else {
            live_update = Some((updates, paired));
        }
    }
    let socket = UdpSocket::bind(if server_address.is_ipv4() {
        // Exercise the replacement socket locally. Cross-interface delivery
        // depends on host routing and is a separate A/C qualification.
        let source = if interfaces.is_some() { other } else { local };
        std::net::SocketAddr::from((source, 0))
    } else {
        std::net::SocketAddr::from((v6, 0))
    })?;
    let endpoint = NativeEndpoint::connect_clients(
        socket,
        client_key,
        vec![NativePeer {
            key: server_key.public_key().to_vec(),
            address: server_address,
        }],
        NativeHandshakeBudget {
            lifetime: REQUEST_DEADLINE,
            retry: Duration::from_millis(20),
        },
        now_ms()?,
        Instant::now(),
    )?;
    let mut client_link = mailbox_link_with_application(endpoint, false, None, None, Some(&route))?;
    let mut store = MailboxStore::open_contributor(
        directory.path().join("mailbox.db"),
        Default::default(),
        true,
    )?;
    store.set_resources_available(true);
    let grant = store.create((now_ms()? / 1000) as i64, 600)?;
    let service = MailboxServiceV1::new(store, server_key.clone());
    service.set_resources_available(true).await?;
    let client_run = async {
        while client_link.session_id(0).is_none() {
            let _ = client_link.poll(now_ms()?, Instant::now(), 64)?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let session = client_link.session_id(0);
        if let Some((updates, paired)) = live_update {
            let (tx, rx) = tokio::sync::oneshot::channel();
            updates
                .try_send((local, tx))
                .map_err(|_| anyhow::anyhow!("live paired request lost"))?;
            assert_eq!(rx.await??, paired);
        }
        let mut app = NativeApplicationClientV1::attach(&mut client_link, 0, APP, APP_DOMAIN)?;
        app.begin(b"instruction from B", Instant::now())?;
        let mut mailbox =
            NativeMailboxClient::attach(&mut client_link, 0, server_key.public_key().to_vec())?;
        let request = mailbox.begin(
            0,
            vec![MailboxRequestV1::Put {
                mailbox: grant.id,
                write: *grant.write.as_bytes(),
                object: [89; 32],
                ciphertext: vec![90; 4096],
                expires: (now_ms()? / 1000) as i64 + 300,
            }],
            Instant::now(),
        )?;
        let mut app_done = false;
        let mut mailbox_done = false;
        loop {
            let now = Instant::now();
            let _ = client_link.poll(now_ms()?, now, 64)?;
            if !mailbox_done {
                mailbox.try_send(&mut client_link, request, now, || Ok(()))?;
                if let Some(body) = client_link.poll_complete(STREAM, now, 32)? {
                    let (_, reply) = mailbox.receive(&client_link, body, now, || Ok(()))?;
                    ensure!(reply.len() == 1, "mailbox response missing");
                    mailbox_done = true;
                    gate.notify_one();
                }
            }
            if !app_done {
                if let Some(reply) = app.poll(&mut client_link, now)? {
                    ensure!(
                        reply == b"instruction from B",
                        "application response mismatch"
                    );
                    app_done = true;
                }
            }
            if app_done && mailbox_done {
                assert_eq!(client_link.session_id(0), session);
                stop.store(true, Ordering::Release);
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let server_run = serve_link_with_application(
        listener.link,
        Readiness::Udp(listener.readiness, listener.paired_readiness),
        &service,
        &stop,
        Admission::Udp {
            slots: AdaptiveAdmissionV1::new(4, Some(controller.clone()), AdmissionKind::Inbound, 4),
            wire_ceiling: None,
        },
        Some(controller.clone()),
        || Ok(()),
        listener.application,
        None,
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(client_run, server_run)
    })
    .await
    .context(format!(
        "shared owner deadline; application calls={}",
        calls.load(Ordering::SeqCst)
    ))??;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(controller.snapshot().active_work, 0);
    assert_eq!(controller.snapshot().reserved_bytes, 0);
    assert!(controller.snapshot().completed_work >= 2);
    Ok(())
}
