use super::*;
use crate::native_pipeline::consensus::native::tests::separated_material;

/// Exercise the actual directory entry, Finished, domain selection, signed
/// PUT/GET and authenticated CLOSE through the real loopback WSS daemon. A new
/// TLS connection is required for every exchange, including the independent
/// reader. These are isolated transport keys, not production device grants.
#[test]
fn signed_directory_exchanges_on_exclusive_tls_carriers() -> Result<()> {
    use novovm_network::duplex::{
        byte_stream::RelayByteStreamControlV1,
        peer_id_from_mldsa65_public_key_v1,
        product_relay_client::{ProductRelayClientConfigV1, ProductRelayTlsTrustV1},
        product_relay_daemon::{
            run_product_relay_daemon_with_shutdown_v1, ProductRelayDaemonConfigV1,
            ProductRelayDaemonReportV1,
        },
    };
    use novovm_network::tls_transport::TlsScopeV1;

    let (_, keys, domain, _) = separated_material()?;
    let relay = keys[3].clone();
    let expected_relay_peer_id = peer_id_from_mldsa65_public_key_v1(relay.public_key());
    let root = tempfile::tempdir()?;
    let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let certificate_path = root.path().join("ca.pem");
    let key_path = root.path().join("server.pem");
    let report_path = root.path().join("report.json");
    std::fs::write(&certificate_path, certificate.serialize_pem()?)?;
    std::fs::write(&key_path, certificate.serialize_private_key_pem())?;
    let config: ProductRelayDaemonConfigV1 = serde_json::from_value(serde_json::json!({
        "bind_addr": "127.0.0.1:0",
        "tls_cert_path": certificate_path,
        "tls_key_path": key_path,
        "relay_identity_key_path": root.path().join("unused-injected-relay-identity"),
        "report_path": report_path,
        "report_interval_ms": 10,
        // Cover sequential scenarios including intentional RPC expiry.
        "run_for_ms": 120_000,
        "max_connections": 8,
        "max_sessions": 4,
    }))?;
    let stopping = Arc::new(AtomicBool::new(false));
    let worker_stop = stopping.clone();
    let worker = std::thread::spawn(move || {
        run_product_relay_daemon_with_shutdown_v1(config, worker_stop, relay)
    });
    let result = (|| -> Result<()> {
        let ready = Instant::now() + Duration::from_secs(5);
        let address = loop {
            if let Some(report) = std::fs::read(&report_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<ProductRelayDaemonReportV1>(&bytes).ok())
            {
                break report.listen_addr.parse::<SocketAddr>()?;
            }
            ensure!(
                !worker.is_finished() && Instant::now() < ready,
                "loopback Relay failed to bind"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        ensure!(address.ip().is_loopback());
        let route_config = ProductRelayClientConfigV1 {
            endpoint: format!("wss://localhost:{}/novovm", address.port()),
            expected_relay_peer_id,
            tls_trust: ProductRelayTlsTrustV1::ExplicitCa { certificate_path },
            connect_timeout_ms: 4_000,
            read_timeout_ms: 4_000,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let pins = (
                domain.chain_id, domain.genesis,
                crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(),
            );
            let store = Arc::new(Mutex::new(RendezvousStoreV1::with_service_resources(
                [21; 32],
                Instant::now() + Duration::from_secs(120),
                ServiceConcurrencyV1::from_host(),
            )?));
            let server = TlsScopeV1::new_continuous_v4(|| Ok(()))?;

            let now = wall_ms()?;
            let route = IrohServiceEndpointV1 {
                instance: [22; 32],
                address: IrohAddressV1 {
                    endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[23; 32])
                        .verifying_key()
                        .to_bytes(),
                    direct: vec!["127.0.0.1:3333".parse()?],
                    relays: vec![],
                },
            };
            let publisher = &keys[0];
            let directory = &keys[1];
            let reader = &keys[2];
            let signed = sign_relay_record_v1(
                publisher,
                native_locator_id_v1(pins),
                vec![route.endpoint()?],
                now,
                now + 120_000,
                1,
            )?;
            let publish = Exchange::Publisher(LocalLocators {
                ordinary: encode_node_locator_v1(&signed, pins)?,
                provider: None,
                read_service: None,
            });
            // Isolated admission covers just this publisher and UCA. The signed
            // record still crosses the real RPC and domain/sequence verifier.
            let position = ProofPositionV2::identity(novovm_protocol::uca_number::UcaOriginV1 {
                height: 14, index: 2,
            });
            let key = publisher.public_key().to_vec();
            let authority = move |address: ProofPositionV2, device: Vec<u8>|
                -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
                let matches = address == position && device == key;
                Box::pin(async move {
                    ensure!(matches, "unexpected directory publisher");
                    Ok(())
                })
            };
            let uca = sign_relay_record_v1(
                publisher, uca_node_locator_id_v2(pins, position)?,
                vec![route.endpoint()?], now, now + 30_000, 2,
            )?;
            let put = Exchange::UcaPublisher {
                address: position,
                share_udp: false,
                publication: PublicReadPublication {
                    bytes: encode_uca_node_locator_v2(&uca, pins, position)?,
                    sequence: uca.sequence,
                    expires_at_ms: uca.expires_at_ms,
                },
            };
            let recover = Exchange::RecoveryReader(vec![(position, publisher.public_key().to_vec())]);
            let read = || Exchange::Reader {
                source_deadline: Instant::now() + Duration::from_secs(8),
                sample: false,
            };
            for (owner, exchange, directory_pin, expected) in [
                (publisher, publish, directory, "published"),
                (reader, read(), publisher, "wrong pin"),
                (reader, read(), directory, "wrong client"),
                (reader, read(), directory, "read back"),
                (publisher, put, directory, "uca put"),
                (reader, recover, directory, "continue"),
                (reader, read(), directory, "driver"),
                (reader, read(), directory, "peer"),
            ] {
                let client = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
                let deadline = Instant::now() + Duration::from_secs(if expected == "driver" { 20 } else { 8 });
                let dial = async {
                    let args = RelayByteStreamControlV1::new(deadline, || Ok(()))?;
                    if matches!(expected, "peer" | "driver" | "continue") {
                        client.open_resident_relay(owner.clone(), vec![route_config.clone()], directory.public_key().to_vec(), server.endpoint_key(), true, args).await
                    } else {
                        client.open_native_relay(owner.clone(), vec![route_config.clone()], directory.public_key().to_vec(), server.endpoint_key(), true, args).await
                    }
                };
                let accept_relay = async {
                    let args = RelayByteStreamControlV1::new(deadline, || Ok(()))?;
                    if matches!(expected, "peer" | "driver" | "published") {
                        server.open_resident_relay(directory.clone(), vec![route_config.clone()], owner.public_key().to_vec(), client.endpoint_key(), false, args).await
                    } else {
                        server.open_native_relay(directory.clone(), vec![route_config.clone()], owner.public_key().to_vec(), client.endpoint_key(), false, args).await
                    }
                };
                let ((outgoing, outbound_relay, left), (incoming, inbound_relay, right)) =
                    tokio::try_join!(dial, accept_relay)?;
                ensure!(outbound_relay == route_config.expected_relay_peer_id && inbound_relay == outbound_relay);
                // While this exact identity owns a live stream, a directory
                // redial to an alternate URL with the same relay pin must be
                // rejected locally, before it can evict the owner. The signed
                // exchange below then proves the first stream still works.
                let mut alias = route_config.clone();
                alias.endpoint = "wss://alias.invalid:443/directory".to_owned();
                let conflict = native_tls::PinnedRoutes {
                    scope: &client,
                    business: std::slice::from_ref(&route_config),
                    directory: Some(&alias),
                }
                .open(
                    owner.clone(),
                    directory.public_key().to_vec(),
                    server.endpoint_key(),
                    true,
                    RelayByteStreamControlV1::new(deadline, || Ok(()))?,
                )
                .await
                .err()
                .context("directory displaced the active carrier")?;
                ensure!(conflict.to_string().contains("reserved business carrier"));
                if matches!(expected, "continue" | "driver" | "peer") {
                    let (requests, pending) = mpsc::sync_channel(1);
                    let ingress = query_carrier::Ingress {
                        requests, slot: None, peers: None, uca_admission: None, uca_writer: None,
                    };
                    let (_head, finality) = tokio::sync::watch::channel(None);
                    let target = if expected == "peer" {
                        let timestamp = wall_ms()?;
                        let direct = sign_relay_record_v1(directory, uca_node_locator_id_v2(pins, position)?,
                            vec![novovm_network::discovery_control::native_only_query_endpoint("8.8.8.8:51011".parse()?)?],
                            timestamp, timestamp + 30_000, 3)?;
                        let bytes = encode_uca_node_locator_v2(&direct, pins, position)?;
                        let mut state = store.lock().unwrap();
                        ensure!(state.share_own_udp_locator(reader, pins, position, &bytes).is_err());
                        state.share_own_udp_locator(directory, pins, position, &bytes)?;
                        directory
                    } else {
                        publisher
                    };
                    let recovery = RecoveryDirectory::new(vec![(position, target.public_key().to_vec())]);
                    let phase = || TlsPhase {
                        store: store.clone(), recovery: Some(recovery.clone()),
                        seed: (expected != "peer").then(|| directory.public_key().to_vec()), publication: None, share_udp: false,
                    };
                    tokio::time::timeout_at(deadline.into(), async {
                        let mut a = CarrierStreamV1::from(outgoing);
                        let mut b = CarrierStreamV1::from(incoming);
                        let open = async {
                            let channel = authenticate_structured_bound_session_observed(
                                &mut a, reader, directory.public_key().to_vec(), true,
                                &mut HandshakeReplayCacheV1::new(8), &mut |_, _| Ok(()),
                            ).await?;
                            let session = channel.session_id();
                            if expected != "continue" {
                                return Ok::<_, anyhow::Error>(channel);
                            }
                            let (rpc, found) = begin_locator_exchange(
                                &mut a, channel, reader, pins, &exchange,
                                vec![publisher.public_key().to_vec()], None, &|_| {},
                            ).await?;
                            ensure!(found.records == vec![signed.clone(), uca.clone()]);
                            let channel = rpc.close_locator_phase_v1().await?;
                            ensure!(channel.session_id() == session);
                            Ok::<_, anyhow::Error>(channel)
                        };
                        let accept = async {
                            let mut channel = authenticate_structured_bound_session_observed(
                                &mut b, directory, reader.public_key().to_vec(), false,
                                &mut HandshakeReplayCacheV1::new(8), &mut |_, _| Ok(()),
                            ).await?;
                            if expected != "continue" {
                                return Ok((channel.remote_identity_public_key().to_vec(), channel));
                            }
                            let instance = store.lock().unwrap().instance();
                            select(&mut b, &mut channel, pins, Some(instance)).await?;
                            novovm_network::discovery_control::serve_locator_phase_v1(
                                &mut b, channel, store.clone(), pins, directory, Some(&authority),
                            ).await
                        };
                        let (mut ac, (caller, mut bc)) = tokio::try_join!(open, accept)?;
                        ensure!(caller == reader.public_key());
                        ensure!(ac.session_id() == bc.session_id());
                        tokio::try_join!(
                            select_chain_service(&mut a, &mut ac, TLS_CONTINUITY_SELECTOR, pins, true),
                            select_chain_service(&mut b, &mut bc, TLS_CONTINUITY_SELECTOR, pins, false)
                        )?;
                        use novovm_network::bound_session::confirm_object_continuity_v1;
                        tokio::try_join!(
                            confirm_object_continuity_v1(&mut a, &ac, [0;16], [0;16]),
                            confirm_object_continuity_v1(&mut b, &bc, [0;16], [0;16])
                        )?;
                        let session = ac.session_id();
                        let lanes = a.take_locator_lanes()?.zip(b.take_locator_lanes()?);
                        ensure!(lanes.is_some() == (expected != "continue"));
                        let (mut ea, mut pa) = NativeCarrierPump::attach_continuous_v7(
                            &mut a, ac, NativeChannel::carrier_streams(),
                        )?;
                        let (mut eb, mut pb) = NativeCarrierPump::attach_continuous_v7(
                            &mut b, bc, NativeChannel::carrier_streams(),
                        )?;
                        ensure!(ea.session_id(0) == Some(session) && eb.session_id(0) == Some(session));
                        // The original pumps must carry encrypted native data after CLOSED.
                        let lane = NativeChannel::carrier_streams()[0];
                        let frame = Frame::new(Kind::Data, session, lane, 1, 0, 0, vec![37; 512]);
                        let send = async {
                            while !ea.try_send(0, &frame)? {
                                pa.progress().await?;
                            }
                            Ok::<_, anyhow::Error>(())
                        };
                        let receive = async {
                            loop {
                                let poll = eb.poll(wall_ms()?, Instant::now(), 1)?;
                                ensure!(poll.rejected_datagrams == 0 && poll.receive_errors == 0);
                                if let Some(data) = poll.frames.first() {
                                    ensure!(data.peer() == 0 && data.frame() == &frame);
                                    return Ok::<_, anyhow::Error>(());
                                }
                                pb.progress().await?;
                            }
                        };
                        tokio::try_join!(send, receive)?;
                        if let Some(([outbound, _], [_, mut inbound])) = lanes {
                            let (_tx, rx) = tokio::sync::watch::channel(phase());
                            let peer = directory.public_key().to_vec();
                            let caller_key = reader.public_key().to_vec();
                            let request = TlsPhase::run(outbound, rx.clone(), reader, &peer,
                                pins, true, ingress.clone(), finality.clone());
                            let ready = std::cell::Cell::new(false);
                            let resume = tokio::sync::Notify::new();
                            let retired = std::cell::Cell::new(false);
                            let response = async {
                                if expected == "peer" {
                                    return TlsPhase::run(inbound, rx, directory, &caller_key,
                                        pins, false, ingress.clone(), finality.clone()).await;
                                }
                                let channel = authenticate_structured_bound_session_observed(
                                    &mut inbound, directory, caller_key.clone(), false,
                                    &mut HandshakeReplayCacheV1::new(8), &mut |_, _| Ok(()),
                                ).await?;
                                // The client is waiting for the directory selector reply.
                                // Do not allow that reply until native traffic gets through.
                                ready.set(true);
                                resume.notified().await;
                                // Cross both the unchanged 8s RPC deadline and the old
                                // cleanup cutoff. No stale proof job may reach ingress.
                                tokio::time::sleep(Duration::from_secs(8)
                                    + LOCATOR_PUBLICATION_INTERVAL / 2
                                    + Duration::from_millis(300)).await;
                                phase().exchange(&mut inbound, channel, directory, pins, false,
                                    ingress.clone(), finality.clone(), tokio::time::Instant::now() + Duration::from_secs(8), |_| {}).await?;
                                retired.set(true);
                                TlsPhase::run(inbound, rx, directory, &caller_key,
                                    pins, false, ingress.clone(), finality.clone()).await
                            };
                            tokio::pin!(request, response);
                            let mut proof = None;
                            let mut sent = false;
                            let mut during_rpc = expected == "driver";
                            let mut next = Frame::new(Kind::Data, session, lane, 2, 0, 0, vec![38; 512]);
                            loop {
                                if proof.is_none() {
                                    proof = pending.try_recv().ok();
                                }
                                // Hold the actual finality lookup pending while the
                                // same pumps transport a second native frame.
                                if let Some(read) = &proof {
                                    ensure!(read.locator_authority);
                                    ensure!(expected != "driver" || retired.get());
                                }
                                if (during_rpc && ready.get()) || proof.is_some() {
                                    if !sent { sent = ea.try_send(0, &next)?; }
                                    let poll = eb.poll(wall_ms()?, Instant::now(), 1)?;
                                    if let Some(data) = poll.frames.first() {
                                        ensure!(data.frame() == &next);
                                        if !during_rpc { break; }
                                        ensure!(proof.is_none());
                                        resume.notify_one();
                                        during_rpc = false;
                                        sent = false;
                                        next = Frame::new(Kind::Data, session, lane, 3, 0, 0, vec![39; 512]);
                                    }
                                }
                                tokio::select! {
                                    r = &mut request => { r?; anyhow::bail!("locator client stopped"); }
                                    r = &mut response => { r?; anyhow::bail!("locator service stopped"); }
                                    r = pa.progress() => r?,
                                    r = pb.progress() => r?,
                                    _ = tokio::time::sleep(Duration::from_millis(1)) => {}
                                }
                            }
                            ensure!(recovery.authority(finality.clone())(target.public_key(), wall_ms()?).is_none());
                        }
                        Ok::<_, anyhow::Error>(())
                    }).await??;
                    left.cancel();
                    right.cancel();
                    let _ = tokio::join!(left.wait_finished(deadline), right.wait_finished(deadline));
                    ensure!(left.is_finished() && right.is_finished());
                    continue;
                }
                let send = async {
                    exchange_on_carrier(
                        outgoing.into(),
                        owner.clone(),
                        directory_pin.public_key().to_vec(),
                        pins,
                        exchange,
                        if matches!(expected, "published" | "uca put") {
                            vec![]
                        } else {
                            vec![publisher.public_key().to_vec()]
                        },
                        tokio::time::Instant::now() + Duration::from_secs(8),
                        |_| {},
                    )
                    .await
                };
                let receive = async {
                    let mut stream = CarrierStreamV1::from(incoming);
                    ensure!(stream.read_frame().await? == DISCOVERY_ENTRY);
                    let caller = if expected == "wrong client" { publisher } else { owner };
                    serve_directory_stream(
                        stream,
                        directory.clone(),
                        pins,
                        store.clone(),
                        Some(&authority),
                        ServicePeerPolicyV1::Pinned(&[caller.public_key().to_vec()]),
                    )
                    .await
                };
                // A rejected pin can leave the other side waiting for Finished.
                // Cancel its RPC immediately, without relying on a relay EOF.
                let pair = tokio::time::timeout_at(deadline.into(), async {
                    tokio::try_join!(send, receive)
                })
                .await?;
                if matches!(expected, "wrong pin" | "wrong client") {
                    let error = pair.expect_err("TLS trust cannot replace the directory key");
                    // Either endpoint may detect the mismatched transcript first.
                    let reason = if expected == "wrong client" {
                        "service client not permitted"
                    } else {
                        "bound transport context does not match the authenticated carrier and pinned identities"
                    };
                    ensure!(
                        error.chain().any(|cause| cause.to_string().contains(reason)),
                        "{expected} failure: {error:#}"
                    );
                    left.cancel();
                    right.cancel();
                    let _ = tokio::join!(left.wait_finished(deadline), right.wait_finished(deadline));
                    ensure!(left.is_finished() && right.is_finished());
                    continue;
                }
                let (result, ()) = pair?;
                tokio::try_join!(left.wait_finished(deadline), right.wait_finished(deadline))?;
                ensure!(result.path_at_authentication.is_none());
                if expected == "read back" {
                    assert_eq!(result.records, vec![signed.clone()]);
                }
            }
            Ok(())
        })
    })();
    stopping.store(true, Ordering::Release);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("loopback relay panicked"))??;
    result
}

#[test]
fn directory_tls_rejects_active_and_failover_relay_aliases_before_dial() -> Result<()> {
    use novovm_network::duplex::product_relay_client::{
        ProductRelayClientConfigV1, ProductRelayTlsTrustV1,
    };
    let route = |host: &str, pin: &str| ProductRelayClientConfigV1 {
        endpoint: format!("wss://{host}:443/relay"),
        expected_relay_peer_id: pin.into(),
        tls_trust: ProductRelayTlsTrustV1::NativeWebPki,
        connect_timeout_ms: 1000,
        read_timeout_ms: 1000,
    };
    let business = [route("a.example", "primary"), route("b.example", "backup")];
    for reserved in &business {
        let alias = route("alias.example", &reserved.expected_relay_peer_id);
        let mut same_entry = route("unused.example", "different-pin");
        same_entry.endpoint = reserved.endpoint.replace(":443/", "/") + "?directory";
        for candidate in [reserved, &alias, &same_entry] {
            let error = native_tls::validate_relay(candidate, &business).unwrap_err();
            ensure!(error.to_string().contains("reserved business carrier"));
        }
    }
    native_tls::validate_relay(&route("directory.example", "independent"), &business)
}

#[test]
fn unreachable_latest_and_seed_obey_original_deadline_and_release_owner() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let (_, keys, domain, _) = separated_material()?;
            let pins = (domain.chain_id, domain.genesis, domain.protocol);
            let sink = std::net::UdpSocket::bind("127.0.0.1:0")?;
            let owner = IrohEndpointOwnerV1::bind(
                IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                    .with_bind_address("127.0.0.1:0".parse()?)?,
                || Ok(()),
            )
            .await?;
            let failures = Arc::new(NetworkFailures::default());
            failures.carrier.enabled.store(true, Ordering::Relaxed);
            let observed = failures.clone();
            let result = owner
                .with_continuous_service_v4(
                    || Ok(()),
                    move |scope| {
                        Box::pin(async move {
                            for source in ["latest_signed_record", "configured_seed"] {
                                let candidate = DialCandidate {
                                    key: keys[1].public_key().to_vec(),
                                    source,
                                    sequence: 4166,
                                    route: IrohAddressV1 {
                                        endpoint_key: ed25519_dalek::SigningKey::from_bytes(
                                            &[19; 32],
                                        )
                                        .verifying_key()
                                        .to_bytes(),
                                        direct: vec![sink.local_addr()?],
                                        relays: vec![],
                                    },
                                };
                                let result = query(
                                    scope,
                                    keys[0].clone(),
                                    candidate,
                                    pins,
                                    Exchange::Reader {
                                        source_deadline: Instant::now() + Duration::from_secs(8),
                                        sample: false,
                                    },
                                    vec![],
                                    failures.clone(),
                                )
                                .await;
                                let error =
                                    result.expect_err("blackhole cannot complete a discovery RPC");
                                ensure!(error.is::<BootstrapDialUnavailable>());
                                ensure!(format!("{error:#}")
                                    .contains("discovery deadline at carrier connect"));
                            }
                            Ok(())
                        })
                    },
                )
                .await;
            ensure!(owner.snapshot().active_operations == 0);
            owner.close().await?;
            result?;
            let report = observed.carrier.report();
            let events = report["events"].as_array().unwrap();
            ensure!(events.iter().filter(|e| e["outcome"] == "deadline").count() == 2);
            ensure!(!events
                .iter()
                .any(|e| e["capacity_rejected"] == true || e["phase"] == "selected_path"));
            Ok(())
        })
}

#[test]
fn private_only_latest_retains_public_hint_without_sequence_authority_or_revocation_rollback(
) -> Result<()> {
    let (_, keys, domain, _) = separated_material()?;
    let pins = (domain.chain_id, domain.genesis, domain.protocol);
    let now = wall_ms()?;
    let mut endpoint = IrohServiceEndpointV1 {
        instance: [1; 32],
        address: IrohAddressV1 {
            endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[17; 32])
                .verifying_key()
                .to_bytes(),
            direct: vec!["47.103.59.206:42050".parse()?],
            relays: vec!["https://euc1-1.relay.n0.iroh.link/".into()],
        },
    };
    let root = sign_relay_record_v1(
        &keys[0],
        native_locator_id_v1(pins),
        vec![endpoint.endpoint()?],
        now,
        now + 120_000,
        12,
    )?;
    let mut seed = Seed::new(PathBuf::new(), Instant::now(), 0);
    Discovery::update_seed(&mut seed, &root, pins, &keys[1], now)?;
    endpoint.address.direct = vec!["172.16.0.48:42050".parse()?];
    endpoint.address.relays.clear();
    let latest = sign_relay_record_v1(
        &keys[0],
        &root.record_id,
        vec![endpoint.endpoint()?],
        now,
        now + 120_000,
        4166,
    )?;
    Discovery::update_seed(&mut seed, &latest, pins, &keys[1], now)?;
    let candidate = seed.dial_candidate(now)?.unwrap();
    assert_eq!(candidate.source, "latest_signed_record");
    assert_eq!(candidate.route.direct, endpoint.address.direct);
    // Only a typed pre-connection transport failure rotates the bounded hint.
    seed.finish(&Err(anyhow::anyhow!("capacity or unknown local error")));
    assert!(!seed.fallback);
    seed.finish(&Err(anyhow::Error::new(BootstrapDialUnavailable)));
    let hint = seed.dial_candidate(now)?.unwrap();
    assert_eq!(hint.source, "configured_seed");
    assert_eq!(hint.sequence, 4166);
    assert_eq!(hint.key, latest.relay_public_key);
    assert_eq!(
        hint.route.direct,
        vec!["47.103.59.206:42050".parse::<SocketAddr>()?]
    );
    assert_eq!(hint.route.relays.len(), 1);
    assert_eq!(
        seed.book.as_ref().unwrap().self_owned_records()?,
        vec![latest.clone()]
    );
    assert!(Discovery::update_seed(&mut seed, &root, pins, &keys[1], now).is_err());
    seed.finish(&Err(anyhow::Error::new(BootstrapDialUnavailable)));
    assert_eq!(
        seed.dial_candidate(now)?.unwrap().source,
        "latest_signed_record"
    );
    seed.finish(&Err(anyhow::Error::new(BootstrapDialUnavailable)));
    seed.finish(&Ok(LookupResult::default()));
    assert!(!seed.fallback);
    seed.fallback = true;
    seed.finish(&Err(anyhow::Error::new(ServiceSelectionMismatch)));
    assert_eq!(seed.quarantined, Some(4166));
    assert!(seed.dial_candidate(now)?.is_none());
    seed.quarantined = None;
    // A newer carrier key must not be dialled using the old carrier identity.
    endpoint.address.endpoint_key = ed25519_dalek::SigningKey::from_bytes(&[18; 32])
        .verifying_key()
        .to_bytes();
    let rotated = sign_relay_record_v1(
        &keys[0],
        &root.record_id,
        vec![endpoint.endpoint()?],
        now,
        now + 120_000,
        4167,
    )?;
    Discovery::update_seed(&mut seed, &rotated, pins, &keys[1], now)?;
    assert_eq!(
        seed.dial_candidate(now)?.unwrap().source,
        "latest_signed_record"
    );
    seed.book
        .as_mut()
        .unwrap()
        .revoke_self_owned(keys[0].public_key(), now)?;
    assert!(seed.dial_candidate(now)?.is_none());
    assert!(Discovery::update_seed(&mut seed, &root, pins, &keys[1], now).is_err());
    Ok(())
}

fn resident_config(
    path: PathBuf,
    seeds: Vec<PathBuf>,
    uca_number: Option<String>,
) -> Result<Config> {
    Ok(Config {
        probe_control_file: None,
        relays: Vec::new(),
        nameserver: "127.0.0.1".parse()?,
        bind_address: "127.0.0.1:0".parse()?,
        public_record_file: path,
        carrier_identity_file: None,
        peer_records: Vec::new(),
        discovery: true,
        discovery_seeds: seeds,
        observer_probe: None,
        uca_bootstrap_only: uca_number.is_none(),
        uca_number,
        publish_native_query_address: false,
        publish_public_read_provider: false,
        relay_forwarding: false,
        native_tls_relay: None,
        fallback_after_ms: 1_000,
        retry_ms: 500,
        udp_recovery_ms: 2_000,
    })
}

#[test]
fn resident_locator_claim_follows_enrollment_and_stops_on_loss() -> Result<()> {
    let (_, keys, domain, _) = separated_material()?;
    let pins = (
        domain.chain_id,
        domain.genesis,
        crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(),
    );
    let dir = tempfile::tempdir()?;
    let address = ProofPositionV2::identity(novovm_protocol::uca_number::UcaOriginV1 {
        height: 3,
        index: 0,
    });
    let other = ProofPositionV2 {
        transaction_index: 1,
        ..address
    };
    for number in [None, Some(address.to_string())] {
        let config = resident_config(
            dir.path().join("resident.json"),
            vec![dir.path().join("seed.json")],
            number,
        )?;
        let competing = join::lock_native_uca_locator(&config.public_record_file, address)?;
        let mut owner = Discovery::with_owner(
            None,
            ServiceConcurrencyV1::from_host(),
            &config,
            &keys[0],
            &[],
            pins,
            Arc::new(NetworkFailures::default()),
            true,
        )?;
        assert!(owner.active_uca().is_none());
        assert!(owner.bind_enrollment(&config, Some(address)).is_err());
        drop(competing);
        if config.uca_bootstrap_only {
            let mut no_seeds = config.clone();
            no_seeds.discovery_seeds.clear();
            assert!(owner.bind_enrollment(&no_seeds, Some(address)).is_err());
        } else {
            assert!(owner.bind_enrollment(&config, Some(other)).is_err());
        }
        assert_eq!(
            owner.bind_enrollment(&config, Some(address))?,
            Some(address)
        );
        assert_eq!(owner.active_uca(), Some(address));
        owner.uca.as_mut().unwrap().pending = Some(Box::pin(std::future::pending()));
        owner.bind_enrollment(&config, None)?;
        assert!(owner.active_uca().is_none());
        assert!(owner.uca.as_ref().unwrap().pending.is_none());
        assert!(join::lock_native_uca_locator(&config.public_record_file, address).is_err());
        assert_eq!(owner.bind_enrollment(&config, Some(address))?, None);
        assert_eq!(owner.active_uca(), Some(address));
        assert!(owner.bind_enrollment(&config, Some(other)).is_err());
        assert!(owner.active_uca().is_none());
    }
    Ok(())
}

pub(in crate::native_pipeline::service) fn assert_resident_uca_publication(
    nodes: &mut [crate::native_pipeline::service::rpc::RpcLifecycle],
    pins: Pins,
    address: ProofPositionV2,
    current: TransportIdentity,
    revoked: TransportIdentity,
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let seed_path = dir.path().join("directory.json");
    let signed_path = dir.path().join("resident.json");
    let old_path = dir.path().join("revoked.json");
    let config = resident_config;
    let directory_index = nodes
        .iter()
        .position(|resident| {
            resident.node.v14_node_startup
                == Some(crate::native_pipeline::service::node_admission::V14NodeStartup::Bootstrap)
        })
        .context("locator fixture has no resident admitted in bootstrap mode")?;
    let publisher_index = usize::from(directory_index == 0);
    let directory_identity = nodes[directory_index].node.transport_identity();
    let bootstrap = config(seed_path.clone(), Vec::new(), None)?;
    let mut missing_identity = bootstrap.clone();
    missing_identity.uca_bootstrap_only = false;
    assert!(missing_identity.validate_node_identity(pins.2).is_err());
    for historical in [
        super::super::super::config::economic_genesis_protocol_commitment(),
        super::super::super::config::phone_replacement_genesis_protocol_commitment(),
    ] {
        assert!(missing_identity.validate_node_identity(historical).is_ok());
        assert!(bootstrap.validate_node_identity(historical).is_err());
    }
    let mut bootstrap_relay = bootstrap.clone();
    bootstrap_relay.relay_forwarding = true;
    assert!(bootstrap_relay.validate_node_identity(pins.2).is_err());
    assert!(bootstrap.validate_node_identity(pins.2).is_ok());
    let mut directory = Driver::new(bootstrap, &mut nodes[directory_index].node)?;
    let keys = (0..nodes[publisher_index].node.controller.peer_count())
        .map(|peer| {
            nodes[publisher_index]
                .node
                .controller
                .peer_transport_key(peer)
        })
        .collect::<Result<Vec<_>>>()?;
    let resident = |identity: TransportIdentity, path| {
        Driver::with_material(
            config(path, vec![seed_path.clone()], Some(address.to_string()))?,
            identity,
            keys.clone(),
            pins,
            None,
            None,
            true,
            None,
        )
    };
    let drive = |directory: &mut Driver,
                 publisher: &mut Driver,
                 nodes: &mut [crate::native_pipeline::service::rpc::RpcLifecycle]|
     -> Result<()> {
        let now = Instant::now();
        directory.step_product(&mut nodes[directory_index], now)?;
        publisher.step_product(&mut nodes[publisher_index], now)?;
        nodes[directory_index].poll(now)?;
        nodes[publisher_index].poll(now)?;
        std::thread::sleep(Duration::from_millis(2));
        Ok(())
    };

    let mut denied = resident(revoked, old_path)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        drive(&mut directory, &mut denied, nodes)?;
        if denied.failures.observation()["last"]["stage"] == "discovery_local_uca_authority" {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "revoked resident was not rejected by finalized state"
        );
    }
    denied.close()?;

    let mut publisher = resident(current.clone(), signed_path.clone())?;
    let lookup = |publisher: &mut Driver,
                  directory: &mut Driver,
                  nodes: &mut [crate::native_pipeline::service::rpc::RpcLifecycle],
                  after: u64|
     -> Result<PeerSignedRelayRecordV1> {
        let expected = current.public_key().to_vec();
        let candidate_record: PeerSignedRelayRecordV1 = read_document(&seed_path)?;
        let candidate = DialCandidate {
            key: directory_identity.public_key().to_vec(),
            route: IrohServiceEndpointV1::from_record(&candidate_record)?.address,
            source: "configured_seed",
            sequence: candidate_record.sequence,
        };
        let reader_identity = nodes[2].node.transport_identity();
        let deadline = Instant::now() + Duration::from_secs(12);
        std::thread::scope(|scope| -> Result<_> {
            let reader = scope.spawn(move || -> Result<_> {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(async {
                        let transport = IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                            .with_bind_address("127.0.0.1:0".parse()?)?;
                        let owner = IrohEndpointOwnerV1::bind(transport, || Ok(())).await?;
                        let result = owner
                            .with_operation(
                                novovm_network::iroh_transport::IrohControlV1::new(
                                    deadline,
                                    || Ok(()),
                                )?,
                                |scope| {
                                    Box::pin(async move {
                                        let failures = Arc::new(NetworkFailures::default());
                                        loop {
                                            let result = query(
                                                scope,
                                                reader_identity.clone(),
                                                candidate.clone(),
                                                pins,
                                                Exchange::UcaReader {
                                                    address,
                                                    after: [0; 32],
                                                },
                                                Vec::new(),
                                                failures.clone(),
                                            )
                                            .await?;
                                            if let Some(found) =
                                                result.records.into_iter().find(|record| {
                                                    record.relay_public_key == expected
                                                        && record.sequence > after
                                                })
                                            {
                                                return Ok(found);
                                            }
                                            tokio::time::sleep(Duration::from_millis(75)).await;
                                        }
                                    })
                                },
                            )
                            .await;
                        owner.close().await?;
                        result
                    })
            });
            while !reader.is_finished() && Instant::now() < deadline {
                drive(directory, publisher, nodes)?;
            }
            reader
                .join()
                .map_err(|_| anyhow::anyhow!("locator reader panicked"))?
        })
    };

    let first = lookup(&mut publisher, &mut directory, nodes, 0)?;
    publisher.close()?;
    drop(publisher);
    let mut restarted = resident(current.clone(), signed_path)?;
    let updated = lookup(&mut restarted, &mut directory, nodes, first.sequence)?;
    assert_eq!(first.record_id, updated.record_id);
    assert_eq!(first.relay_public_key, updated.relay_public_key);
    assert_ne!(first.endpoints, updated.endpoints);
    restarted.close()?;
    directory.close()?;
    println!("Resident UCA locator reached a real directory on the certified H4 root and recovered after Iroh restart; revoked device refused");
    Ok(())
}
