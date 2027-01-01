//! Real native sessions; grant snapshots below are explicitly component fixtures.
//! These tests do not claim production-chain or official-engine acceptance.
use super::*;
use crate::asas_client::{ClientConfigV1, ClientOwnerV1};
use novovm_network::{
    native_application::{lane, NativeApplicationDispatcherV1, DEADLINE, MAX_WIRE_BYTES},
    novorudp::{
        endpoint::{NativeEndpoint, NativeHandshakeBudget},
        object_link::{NativeObjectLink, NativeSendPolicy},
        NovoRudpPacingProfile, NovoRudpWindowConfig,
    },
};
use novovm_protocol::native_query::IdentityStatusV1;
use std::{net::UdpSocket, sync::Mutex};

#[tokio::test]
async fn observer_yields_to_login_and_reads_the_current_value() -> Result<()> {
    let pipe = Arc::new(tokio::sync::Mutex::new(0));
    let busy = pipe.lock().await;
    let reader = idle_observer_pipe(pipe.clone());
    tokio::pin!(reader);
    tokio::select! {
        biased;
        _ = &mut reader => panic!("observer bypassed busy owner"),
        _ = tokio::time::sleep(Duration::from_millis(5)) => {}
    }
    drop(busy);
    // The observer must not have acquired a place ahead of a login.
    *pipe.try_lock()? = 1;
    assert_eq!(*reader.await?, 1);
    Ok(())
}

#[tokio::test]
async fn observer_contention_is_bounded_and_does_not_grant() {
    let pipe = Arc::new(tokio::sync::Mutex::new(()));
    let busy = pipe.lock().await;
    assert!(idle_observer_pipe(pipe.clone()).await.is_err());
    drop(busy);
    assert!(pipe.try_lock().is_ok());
}

struct FixtureReader {
    syncing: Arc<std::sync::atomic::AtomicBool>,
    selector: ApplicationGrantSelectorV1,
    number: Option<&'static str>,
    view: Arc<Mutex<ApplicationGrantViewV1>>,
    replacement: Option<(ApplicationGrantSelectorV1, ApplicationGrantViewV1)>,
}
impl PublishedGrants for FixtureReader {
    fn domain(&self) -> (u64, [u8; 32]) {
        (self.selector.chain_id, self.selector.genesis)
    }
    fn read<'a>(
        &'a mut self,
        selector: &'a ApplicationGrantSelectorV1,
        number: Option<&'a str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplicationGrantViewV1>> + Send + 'a>,
    > {
        Box::pin(async move {
            ensure!(number == self.number, "fixture number mismatch");
            if self.syncing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(crate::asas_sync::AuthoritySyncing.into());
            }
            if let Some((replacement_selector, replacement_view)) = &self.replacement {
                if selector == replacement_selector {
                    let observed = *self.view.lock().unwrap();
                    ensure!(observed.revoked, "replacement not published");
                    return Ok(ApplicationGrantViewV1 {
                        state_root: observed.state_root,
                        height: observed.height,
                        ..*replacement_view
                    });
                }
            }
            ensure!(selector == &self.selector, "fixture scope mismatch");
            Ok(*self.view.lock().unwrap())
        })
    }
}
struct Capture(Arc<Mutex<Option<AuthenticatedApplicationPeerV1>>>);
impl NativeApplicationHandlerV1 for Capture {
    fn request(&self, peer: AuthenticatedApplicationPeerV1, _: Vec<u8>) -> ApplicationFutureV1 {
        *self.0.lock().unwrap() = Some(peer);
        Box::pin(async { Ok(b"{\"captured\":true}".to_vec()) })
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn peer(
    a: &TransportIdentity,
    b: &TransportIdentity,
) -> Result<(
    ClientOwnerV1<'static>,
    AuthenticatedApplicationPeerV1,
    Server,
)> {
    let capture = Arc::new(Mutex::new(None));
    let route = NativeApplicationRouteV1 {
        stream: STREAM,
        domain: domain(),
        handler: Arc::new(Capture(capture.clone())),
    };
    let (mut client, _, server) = connect_route(a, b, route).await?;
    client.request("capabilities", Value::Null).await?;
    let peer = capture
        .lock()
        .unwrap()
        .clone()
        .context("native peer not captured")?;
    Ok((client, peer, server))
}

async fn connect_route(
    a: &TransportIdentity,
    b: &TransportIdentity,
    route: NativeApplicationRouteV1,
) -> Result<(ClientOwnerV1<'static>, ClientConfigV1, Server)> {
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let address = socket.local_addr()?;
    let endpoint = NativeEndpoint::listen_clients(
        socket,
        a.clone(),
        2,
        vec![STREAM],
        NativeHandshakeBudget {
            lifetime: DEADLINE,
            retry: Duration::from_millis(10),
        },
    )?;
    let mut link = NativeObjectLink::new(
        endpoint,
        vec![lane(STREAM, domain(), MAX_WIRE_BYTES * 2)?],
        NativeSendPolicy {
            window: NovoRudpWindowConfig::default(),
            pacing: NovoRudpPacingProfile::default(),
            ttl: DEADLINE,
        },
    )?;
    let mut dispatcher = NativeApplicationDispatcherV1::new(route);
    let server = Server(tokio::spawn(async move {
        loop {
            let now = Instant::now();
            if link
                .poll(
                    novovm_network::product_rendezvous_daemon::now_ms().unwrap(),
                    now,
                    64,
                )
                .is_err()
                || dispatcher.poll(&mut link, now, None).is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }));
    let config = ClientConfigV1 {
        version: 1,
        identity_path: "/fixture/not-loaded".into(),
        credentials_directory: None,
        chain_id: 1,
        library: "/fixture/not-loaded".into(),
        library_sha256: "a".repeat(64),
        server_key: a.public_key().to_vec(),
        discovery: None,
        carrier_fallback: false,
        carrier_relay_only: false,
        server_address: Some(address),
        bind_address: "127.0.0.1:0".parse()?,
        uca: None,
    };
    let client = ClientOwnerV1::connect_with_identity(&config, b.clone()).await?;
    Ok((client, config, server))
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "explicit built Node worker, real UDP and fixture grants, no chain or inference"]
async fn native_login_returns_full_worker_catalog_on_the_first_ipc_frame() -> Result<()> {
    use crate::transport_identity::component_fixture::component_identity;
    let a = component_identity([71; 32]);
    let b = component_identity([72; 32]);
    let (_cleanup, worker) = crate::asas_route::tests::test_worker().await?;
    let worker_id = peer_id_from_mldsa65_public_key_v1(b.public_key());
    let (mut driver, route) = RouteDriverV1::with_admission(
        worker,
        [(worker_id.clone(), "B".into())].into(),
        true,
        Arc::default(),
    );
    let (mut client, mut config, _server) = connect_route(&a, &b, route).await?;
    let identity = UcaIdentityIdV1::new("uca:owner").map_err(anyhow::Error::msg)?;
    config.uca = Some(crate::asas_client::ClientUcaV1 {
        genesis: [1; 32],
        identity: identity.clone(),
        uca_number: Some("301100".into()),
    });
    driver.login = Some(LoginGate {
        identity: a.clone(),
        authority: Box::new(FixtureReader {
            selector: ApplicationGrantSelectorV1 {
                chain_id: 1,
                genesis: [1; 32],
                identity,
                application: application_id(),
                service: key_ref(a.public_key())?,
                device: key_ref(b.public_key())?,
            },
            number: Some("301100"),
            view: Arc::new(Mutex::new(ApplicationGrantViewV1 {
                state_root: [2; 32],
                height: 3,
                revision: 1,
                issuer_key_ref: [3; 32],
                identity_key_ref: [3; 32],
                identity_status: IdentityStatusV1::Active,
                revoked: false,
                not_before_height: 1,
                expires_at_height: 100,
            })),
            syncing: Default::default(),
            replacement: None,
        }),
        pending: BTreeMap::new(),
        sessions: BTreeMap::new(),
    });
    let result = tokio::select! {
        r = client.test_native_catalog(&config, &b) => r,
        _ = driver.run() => Err(anyhow::anyhow!("worker stopped")),
        _ = tokio::time::sleep(DEADLINE) => Err(anyhow::anyhow!("UDP login deadline")),
    };
    driver.shutdown().await?;
    let reply = result?;
    assert_eq!(reply["id"], 0);
    let caps = &reply["result"];
    assert_eq!(caps["workerNodeId"], worker_id);
    assert_eq!(caps["serverNodeId"], config.server_id());
    assert_eq!(caps["ucaLogin"]["uca_number"], "301100");
    assert_eq!(caps["ucaLogin"]["status"], "authenticated");
    assert_eq!(caps["changeStream"], 1);
    assert!(caps["engines"].is_object());
    assert!(caps.get("nativeIdlePulse").is_none());
    Ok(())
}
async fn begin(
    gate: &mut LoginGate,
    peer: &AuthenticatedApplicationPeerV1,
    b: &TransportIdentity,
    number: Option<&str>,
) -> Result<LoginProofV1> {
    let mut input = json!({"identity":"uca:owner", "public_key":STANDARD.encode(b.public_key())});
    if let Some(number) = number {
        input["uca_number"] = json!(number);
    }
    let response = gate
        .request(peer, "login_begin", &input)
        .await?
        .context("challenge missing")?;
    let challenge: LoginChallengeV1 = serde_json::from_value(response)?;
    let now = novovm_network::product_rendezvous_daemon::now_ms()?;
    let skew = novovm_network::product_overlay::PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1;
    assert!(challenge.expires_at_ms > now);
    assert!(challenge.expires_at_ms <= now + 30_000 - skew);
    let signature = b.sign(
        &challenge.signing_bytes().map_err(anyhow::Error::msg)?,
        CONTEXT,
    )?;
    Ok(LoginProofV1 {
        challenge,
        public_key: b.public_key().to_vec(),
        signature,
    })
}
async fn exercise(
    a: TransportIdentity,
    b: TransportIdentity,
    replacement_device: TransportIdentity,
    number: Option<&'static str>,
) -> Result<()> {
    let (_new_client, new_peer, _new_server) = peer(&a, &replacement_device).await?;
    let (_client, peer, _server) = peer(&a, &b).await?;
    let selector = ApplicationGrantSelectorV1 {
        chain_id: 1,
        genesis: [1; 32],
        identity: UcaIdentityIdV1::new("uca:owner").map_err(anyhow::Error::msg)?,
        application: application_id(),
        service: key_ref(a.public_key())?,
        device: key_ref(b.public_key())?,
    };
    let view = Arc::new(Mutex::new(ApplicationGrantViewV1 {
        state_root: [2; 32],
        height: 3,
        revision: 1,
        issuer_key_ref: [3; 32],
        identity_key_ref: [3; 32],
        identity_status: IdentityStatusV1::Active,
        revoked: false,
        not_before_height: 1,
        expires_at_height: 100,
    }));
    let replacement_selector = ApplicationGrantSelectorV1 {
        device: key_ref(replacement_device.public_key())?,
        ..selector.clone()
    };
    let replacement_view = *view.lock().unwrap();
    let syncing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut gate = LoginGate {
        authority: Box::new(FixtureReader {
            selector,
            number,
            view: view.clone(),
            syncing: syncing.clone(),
            replacement: Some((replacement_selector, replacement_view)),
        }),
        identity: a,
        pending: BTreeMap::new(),
        sessions: BTreeMap::new(),
    };
    assert!(gate.request(&peer, "submit", &Value::Null).await.is_err());
    assert!(begin(&mut gate, &peer, &b, None).await.is_err());
    assert!(begin(&mut gate, &peer, &b, Some("301101")).await.is_err());
    assert!(begin(&mut gate, &peer, &b, Some("101221")).await.is_err());
    assert!(begin(&mut gate, &peer, &b, Some("1010220")).await.is_err());
    let proof = begin(&mut gate, &peer, &b, number).await?;
    // A NIC request cannot replace, consume or authorize a pending login.
    let attach = json!({"identity":"uca:owner", "uca_number":number,
        "public_key":STANDARD.encode(b.public_key())});
    assert!(gate.request(&peer, "network_attach", &attach).await.is_err());
    assert!(gate.sessions.is_empty());
    assert!(gate.pending.contains_key(&(peer.id().to_owned(), peer.session_id())));
    assert!(gate.current_device(&peer).is_none());
    let old = serde_json::to_value(&proof)?;
    let compact = json!({"signature64":STANDARD.encode(&proof.signature)});
    assert!(serde_json::to_vec(&compact)?.len() < serde_json::to_vec(&old)?.len());
    assert!(gate
        .request(&peer, "login_complete", &compact)
        .await?
        .is_some());
    let (verified_number, verified_key) = gate.current_device(&peer).context("missing device")?;
    assert_eq!(Some(verified_number), number);
    assert_eq!(verified_key, b.public_key());
    assert!(gate.current_device(&new_peer).is_none());
    assert!(gate
        .request(&peer, "login_complete", &compact)
        .await
        .is_err());
    assert_eq!(gate.status(&peer)["uca_number"].as_str(), number);
    // The login here was on UDP. Its public bytes cannot stand in for a
    // distinct live carrier subscription, even with an exact device ref.
    let mut by_ref = json!({"identity":"uca:owner","uca_number":number,
        "carrierDevice":key_ref(b.public_key())?});
    assert!(gate.request(&peer, "login_begin", &by_ref).await.is_err());
    assert!(gate
        .request(&new_peer, "login_begin", &by_ref)
        .await
        .is_err());
    by_ref["public_key"] = STANDARD.encode(b.public_key()).into();
    assert!(gate.request(&peer, "login_begin", &by_ref).await.is_err());
    assert!(gate.request(&peer, "events", &Value::Null).await?.is_none());
    assert!(gate.request(&peer, "login_complete", &old).await.is_err());
    // An unavailable grant path retires the old binding. A client needs a
    // fresh proof even when the original grant remains unchanged.
    syncing.store(true, std::sync::atomic::Ordering::SeqCst);
    let wait = gate.request(&peer, "capabilities", &Value::Null).await.unwrap_err();
    assert!(wait.is::<crate::asas_sync::AuthoritySyncing>());
    assert!(gate.sessions.is_empty());
    assert!(begin(&mut gate, &peer, &b, number).await.is_err());
    assert!(gate.pending.is_empty());
    syncing.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(gate.request(&peer, "login_complete", &compact).await.is_err());
    let fresh = begin(&mut gate, &peer, &b, number).await?;
    gate.request(&peer, "login_complete", &serde_json::to_value(fresh)?).await?;
    assert!(gate.request(&peer, "capabilities", &Value::Null).await?.is_none());
    view.lock().unwrap().revision += 1;
    let revoked = gate.request(&peer, "events", &Value::Null).await.unwrap_err();
    assert!(!revoked.is::<crate::asas_sync::AuthoritySyncing>());
    assert!(gate.sessions.is_empty());
    let replacement = begin(&mut gate, &peer, &b, number).await?;
    gate.request(&peer, "login_complete", &serde_json::to_value(replacement)?)
        .await?;
    assert!(begin(&mut gate, &new_peer, &replacement_device, number)
        .await
        .is_err());
    {
        let mut state = view.lock().unwrap();
        state.state_root = [4; 32];
        state.height += 1;
        state.revision += 1;
        state.revoked = true;
    }
    assert!(gate.request(&peer, "events", &Value::Null).await.is_err());
    assert!(gate.sessions.is_empty());
    assert!(begin(&mut gate, &peer, &b, number).await.is_err());
    let proof_on_new_device = begin(&mut gate, &new_peer, &replacement_device, number).await?;
    assert!(gate
        .request(
            &new_peer,
            "login_complete",
            &serde_json::to_value(proof_on_new_device)?
        )
        .await?
        .is_some());
    {
        let mut state = view.lock().unwrap();
        state.revoked = false;
        state.revision += 1;
    }
    assert!(gate.request(&peer, "login_complete", &old).await.is_err());
    let fresh = begin(&mut gate, &peer, &b, number).await?;
    assert_ne!(fresh.challenge.nonce, proof.challenge.nonce);
    assert!(gate
        .request(&peer, "login_complete", &compact)
        .await
        .is_err());
    assert!(gate
        .request(&peer, "login_complete", &serde_json::to_value(fresh)?)
        .await
        .is_err());
    for field in 0..7 {
        let mut changed = begin(&mut gate, &peer, &b, number).await?;
        match field {
            0 => changed.challenge.selector.service[0] ^= 1,
            1 => changed.challenge.selector.device[0] ^= 1,
            2 => changed.challenge.revision += 1,
            3 => changed.challenge.session[0] ^= 1,
            4 => changed.challenge.nonce[0] ^= 1,
            5 => changed.signature[0] ^= 1,
            _ => view.lock().unwrap().revision += 1,
        }
        assert!(gate
            .request(&peer, "login_complete", &serde_json::to_value(changed)?)
            .await
            .is_err());
    }
    let proof = begin(&mut gate, &peer, &b, number).await?;
    for pending in gate.pending.values_mut() {
        pending.until = Instant::now() - Duration::from_millis(1);
    }
    assert!(gate
        .request(&peer, "login_complete", &serde_json::to_value(proof)?)
        .await
        .is_err());
    let proof = begin(&mut gate, &peer, &b, number).await?;
    gate.request(&peer, "login_complete", &serde_json::to_value(proof)?)
        .await?;
    view.lock().unwrap().identity_status = IdentityStatusV1::Suspended;
    assert!(gate.request(&peer, "result", &Value::Null).await.is_err());
    assert!(gate.current_device(&peer).is_none());
    {
        let mut state = view.lock().unwrap();
        state.identity_status = IdentityStatusV1::Active;
        state.height = state.expires_at_height;
    }
    assert!(begin(&mut gate, &peer, &b, number).await.is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn native_session_login_consumes_challenges_and_rechecks_revocation() -> Result<()> {
    exercise(
        crate::transport_identity::component_fixture::component_identity([71; 32]),
        crate::transport_identity::component_fixture::component_identity([72; 32]),
        crate::transport_identity::component_fixture::component_identity([73; 32]),
        Some("301100"),
    )
    .await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "qualified AOEM required; real ML-DSA and UDP, fixture grant observations, no chain or model acceptance"]
async fn actual_mldsa_device_login_and_revocation_gate() -> Result<()> {
    use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade};
    let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
        .context("explicit qualified library required")?;
    let facade = AoemExecFacade::open(Path::new(&path), Default::default())?;
    let runtime = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let mut identities = Vec::new();
    for _ in 0..3 {
        let key = runtime.generate_keypair()?;
        let material = crate::purpose_keys::PurposeKeyMaterialV3::new(
            key.public_key,
            key.expanded_secret_key,
        )?;
        identities.push(crate::transport_identity::from_mldsa(
            runtime.clone(),
            material,
        )?);
    }
    exercise(
        identities.remove(0),
        identities.remove(0),
        identities.remove(0),
        Some("101220"),
    )
    .await
}
