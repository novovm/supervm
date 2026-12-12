use super::*;
use crate::native_pipeline::consensus::native::tests::separated_material;

/// Exercise the actual directory entry, Finished, domain selection, signed
/// PUT/GET and authenticated CLOSE with no QUIC socket or Iroh scope. A new
/// TLS connection is required for every exchange, including the independent
/// reader. These are isolated transport keys, not production device grants.
#[test]
fn signed_directory_exchanges_on_exclusive_tls_carriers() -> Result<()> {
    use novovm_network::tls_transport::TlsScopeV1;
    use tokio::net::{TcpListener, TcpStream};

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let (_, keys, domain, _) = separated_material()?;
            let pins = (domain.chain_id, domain.genesis, domain.protocol);
            let store = Arc::new(Mutex::new(RendezvousStoreV1::new(
                [21; 32],
                Instant::now() + Duration::from_secs(120),
            )?));
            let server = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
            let listener = TcpListener::bind("127.0.0.1:0").await?;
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
            let read = || Exchange::Reader { sample_until: None };
            for (owner, exchange, directory_pin, expected) in [
                (publisher, publish, directory, "published"),
                (reader, read(), publisher, "wrong pin"),
                (reader, read(), directory, "read back"),
            ] {
                let client = TlsScopeV1::new_continuous_v4(|| Ok(()))?;
                let send = async {
                    let socket = TcpStream::connect(listener.local_addr()?).await?;
                    let stream = client.connect(socket, server.endpoint_key()).await?;
                    exchange_on_carrier(
                        stream.into(),
                        owner.clone(),
                        directory_pin.public_key().to_vec(),
                        pins,
                        exchange,
                        if expected == "published" {
                            vec![]
                        } else {
                            vec![publisher.public_key().to_vec()]
                        },
                        |_| {},
                    )
                    .await
                };
                let receive = async {
                    let (socket, _) = listener.accept().await?;
                    let mut stream = CarrierStreamV1::from(
                        server.accept(socket, Some(client.endpoint_key())).await?,
                    );
                    ensure!(stream.read_frame().await? == DISCOVERY_ENTRY);
                    serve(stream, directory.clone(), pins, store.clone()).await
                };
                let (sent, received) = tokio::time::timeout(Duration::from_secs(8), async {
                    tokio::join!(send, receive)
                })
                .await?;
                if expected == "wrong pin" {
                    let error = sent.expect_err("TLS trust cannot replace the directory key");
                    ensure!(format!("{error:#}").contains("discovery bound authentication"));
                    ensure!(received.is_err());
                    continue;
                }
                let result = sent?;
                received?;
                ensure!(result.path_at_authentication.is_none());
                if expected == "read back" {
                    assert_eq!(result.records, vec![signed.clone()]);
                }
            }
            Ok(())
        })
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
                                    Exchange::Reader { sample_until: None },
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
    let mut seed = Seed {
        path: PathBuf::new(),
        book: None,
        key: None,
        bootstrap: None,
        fallback: false,
        job: None,
        uca_job: None,
        uca_sequence: None,
        next: Instant::now(),
        quarantined: None,
    };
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
    let config = |path, seeds, uca_number: Option<String>| -> Result<Config> {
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
    };
    let directory_index = nodes.iter().position(|resident| {
        resident.node.v14_node_startup
            == Some(crate::native_pipeline::service::node_admission::V14NodeStartup::Bootstrap)
    }).context("locator fixture has no resident admitted in bootstrap mode")?;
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
        .map(|peer| nodes[publisher_index].node.controller.peer_transport_key(peer))
        .collect::<Result<Vec<_>>>()?;
    let resident = |identity: TransportIdentity, path| {
        Driver::with_material(
            config(path, vec![seed_path.clone()], Some(address.to_string()))?,
            identity, keys.clone(), pins, None, None, true, None,
        )
    };
    let drive = |directory: &mut Driver,
                 publisher: &mut Driver,
                 nodes: &mut [crate::native_pipeline::service::rpc::RpcLifecycle]| -> Result<()> {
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
        ensure!(Instant::now() < deadline, "revoked resident was not rejected by finalized state");
    }
    denied.close()?;

    let mut publisher = resident(current.clone(), signed_path.clone())?;
    let lookup = |publisher: &mut Driver,
                  directory: &mut Driver,
                  nodes: &mut [crate::native_pipeline::service::rpc::RpcLifecycle],
                  after: u64| -> Result<PeerSignedRelayRecordV1> {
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
                tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
                    let transport = IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                        .with_bind_address("127.0.0.1:0".parse()?)?;
                    let owner = IrohEndpointOwnerV1::bind(transport, || Ok(())).await?;
                    let result = owner.with_operation(
                        novovm_network::iroh_transport::IrohControlV1::new(deadline, || Ok(()))?,
                        |scope| Box::pin(async move {
                            let failures = Arc::new(NetworkFailures::default());
                            loop {
                                let result = query(
                                    scope, reader_identity.clone(), candidate.clone(), pins,
                                    Exchange::UcaReader { address, after: [0; 32] },
                                    Vec::new(), failures.clone(),
                                ).await?;
                                if let Some(found) = result.records.into_iter().find(|record| {
                                    record.relay_public_key == expected && record.sequence > after
                                }) {
                                    return Ok(found);
                                }
                                tokio::time::sleep(Duration::from_millis(75)).await;
                            }
                        })
                    ).await;
                    owner.close().await?;
                    result
                })
            });
            while !reader.is_finished() && Instant::now() < deadline {
                drive(directory, publisher, nodes)?;
            }
            reader.join().map_err(|_| anyhow::anyhow!("locator reader panicked"))?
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
