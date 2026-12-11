use super::*;
use crate::{
    carrier_stream::CarrierStreamV1,
    iroh_transport::{IrohAddressV1, IrohConfigV1, IrohEndpointOwnerV1},
    novorudp::wire_budget::NativeWireBudget,
    relay::hop::{wall, HopBudget},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

use crate::{
    bound_session::peer_time::authenticate_mailbox_native_v8,
    duplex::HandshakeReplayCacheV1,
    endpoint_delivery::EndpointDeliveryResultV1,
    mailbox_rpc::{MailboxReplyV1, MailboxRequestV1, MailboxServiceV1},
    mailbox_store::MailboxStore,
    mailbox_structured::{native_requests::NativeMailboxDriver, STREAM},
    native_application::{
        ApplicationFutureV1, AuthenticatedApplicationPeerV1, NativeApplicationClientV1,
        NativeApplicationHandlerV1, NativeApplicationRouteV1,
    },
    novorudp::carrier_io::NativeCarrierPump,
    product_directory::{sign_relay_record_v1, validate_relay_record_v1},
    product_rendezvous_owned::{
        mailbox_link_with_application, mailbox_link_with_resources,
        serve_private_apfl_with_application_v8,
    },
    product_service_lease::{IrohServiceEndpointV1, NativeCarrierMailboxEndpointV8},
    service_concurrency::ServiceConcurrencyV1,
};
use futures_util::FutureExt;
use sha2::Digest;

const SCOPE: [u8; 32] = [9; 32];
const APP_STREAM: u64 = u64::from_be_bytes(*b"NVTEST01");
const APP_DOMAIN: [u8; 32] = [104; 32];

struct TerminalApplication(Vec<u8>);

impl NativeApplicationHandlerV1 for TerminalApplication {
    fn request(&self, peer: AuthenticatedApplicationPeerV1, input: Vec<u8>) -> ApplicationFutureV1 {
        let mut reply = self.0.clone();
        Box::pin(async move {
            anyhow::ensure!(input == b"terminal service key");
            reply.extend_from_slice(&peer.channel_binding()?);
            Ok(reply)
        })
    }
}

fn terminal_application(key: Vec<u8>) -> NativeApplicationRouteV1 {
    NativeApplicationRouteV1 {
        stream: APP_STREAM,
        domain: APP_DOMAIN,
        handler: Arc::new(TerminalApplication(key)),
    }
}

struct Circuit {
    identity: [TransportIdentity; 4],
    keys: [PrivateHopKey; 3],
    route: PrivateRoute,
}

impl Circuit {
    fn new(now: u64) -> Result<Self> {
        let identity = [1, 2, 3, 4].map(|byte| TransportIdentity::from_bytes(&[byte; 32]));
        let keys = [
            PrivateHopKey::issue(&identity[1], SCOPE, PrivateHopRole::Forwarder, now)?,
            PrivateHopKey::issue(&identity[2], SCOPE, PrivateHopRole::Forwarder, now)?,
            PrivateHopKey::issue(&identity[3], SCOPE, PrivateHopRole::Terminal, now)?,
        ];
        let verify = |i: usize| {
            PrivateHopDeclaration::verify_wire(
                &keys[i].declaration().encode()?,
                identity[i + 1].public_key(),
                SCOPE,
                now,
                &identity[0],
            )
        };
        let hops = [verify(0)?, verify(1)?, verify(2)?];
        let route = PrivateRoute::new(
            identity[0].public_key(),
            [&hops[0], &hops[1], &hops[2]],
            now,
        )?;
        Ok(Self {
            identity,
            keys,
            route,
        })
    }
}

fn predecessor(circuit: &Circuit, index: usize) -> &[u8] {
    circuit.identity[index].public_key()
}

#[test]
fn declarations_layers_replays_and_terminal_records_are_scoped() -> Result<()> {
    let now = wall()?;
    let mut circuit = Circuit::new(now)?;
    let mut wire = circuit.keys[0].declaration().encode()?;
    wire[KEY_WIRE.len() + 33] ^= 1;
    assert!(PrivateHopDeclaration::verify_wire(
        &wire,
        circuit.identity[1].public_key(),
        SCOPE,
        now,
        &circuit.identity[0],
    )
    .is_err());
    let mut wrong_declaration = circuit.keys[0].declaration().clone();
    wrong_declaration.role = PrivateHopRole::Terminal;
    assert!(wrong_declaration
        .verify(
            circuit.identity[1].public_key(),
            SCOPE,
            now,
            &circuit.identity[0]
        )
        .is_err());
    assert!(circuit.keys[0]
        .declaration()
        .verify(
            circuit.identity[2].public_key(),
            SCOPE,
            now,
            &circuit.identity[0]
        )
        .is_err());
    assert!(circuit.keys[0]
        .declaration()
        .verify(
            circuit.identity[1].public_key(),
            [1; 32],
            now,
            &circuit.identity[0]
        )
        .is_err());
    let ephemeral =
        PrivateHopKey::issue(&circuit.identity[1], SCOPE, PrivateHopRole::Forwarder, now)?;
    assert!(ephemeral
        .open(predecessor(&circuit, 0), &circuit.route.first_layer, now)
        .is_err());
    assert!(circuit.keys[1]
        .open(predecessor(&circuit, 0), &circuit.route.first_layer, now)
        .is_err());
    assert!(circuit.keys[0]
        .open(predecessor(&circuit, 1), &circuit.route.first_layer, now)
        .is_err());
    assert!(circuit.keys[0]
        .open(
            predecessor(&circuit, 0),
            &circuit.route.first_layer,
            now + SETUP_MS
        )
        .is_err());
    let OpenedPrivateHop::Forward {
        next,
        sealed: second,
    } = circuit.keys[0].open(predecessor(&circuit, 0), &circuit.route.first_layer, now)?
    else {
        anyhow::bail!("first key opened as terminal");
    };
    assert_eq!(next, circuit.identity[2].public_key());
    let first_view = circuit.keys[0].secret.open_bounded(
        &circuit.route.first_layer,
        &SCOPE,
        LAYER,
        LAYER_INFO,
        MAX_LAYER,
    )?;
    let second_view = circuit.keys[1]
        .secret
        .open_bounded(&second, &SCOPE, LAYER, LAYER_INFO, MAX_LAYER)?;
    for (view, hidden) in [
        (&first_view, &circuit.identity[3]),
        (&second_view, &circuit.identity[0]),
    ] {
        assert!(!view
            .windows(MLDSA65_PUBLIC_KEY_BYTES)
            .any(|window| window == hidden.public_key()));
    }
    assert_ne!(&first_view[..24], &second_view[..24]);
    assert!(circuit.keys[0]
        .open(predecessor(&circuit, 0), &circuit.route.first_layer, now)
        .is_err());
    assert!(circuit.keys[0]
        .secret
        .open_bounded(&second, &SCOPE, LAYER, LAYER_INFO, MAX_LAYER)
        .is_err());
    let OpenedPrivateHop::Forward { next, sealed: last } =
        circuit.keys[1].open(predecessor(&circuit, 1), &second, now)?
    else {
        anyhow::bail!("second key opened as terminal");
    };
    assert_eq!(next, circuit.identity[3].public_key());
    assert!(circuit.keys[1]
        .secret
        .open_bounded(&last, &SCOPE, LAYER, LAYER_INFO, MAX_LAYER)
        .is_err());
    let OpenedPrivateHop::Terminal(mut terminal) =
        circuit.keys[2].open(predecessor(&circuit, 2), &last, now)?
    else {
        anyhow::bail!("terminal opened as forwarder");
    };
    assert!(circuit.route.endpoint.send(b"before confirmation").is_err());
    let proof = terminal.terminal_ready()?;
    let mut altered = proof.clone();
    altered[0] ^= 1;
    assert!(circuit.route.endpoint.confirm_terminal(&altered).is_err());
    circuit.route.endpoint.confirm_terminal(&proof)?;
    assert!(circuit.route.endpoint.confirm_terminal(&proof).is_err());
    let kind = b"native handshake bytes containing a private identity";
    let ciphertext = circuit.route.endpoint.send(kind)?;
    assert!(ciphertext.windows(kind.len()).all(|window| window != kind));
    assert_eq!(terminal.receive(&ciphertext)?, kind);
    assert!(terminal.receive(&ciphertext).is_err());
    Ok(())
}

fn config() -> Result<IrohConfigV1> {
    IrohConfigV1::new(&[], "127.0.0.1".parse()?)?.with_bind_address("127.0.0.1:0".parse()?)
}

fn budget() -> Result<HopBudget> {
    // One forwarder meters both links and both directions of the retained
    // object round trip, including handshakes, framing and control traffic.
    Ok(Arc::new(Mutex::new(NativeWireBudget::new(
        512 * 1024,
        Instant::now(),
    )?)))
}

async fn forwarder(
    key: PrivateHopKey,
    identity: TransportIdentity,
    previous: Vec<u8>,
    successor: Vec<u8>,
    address: oneshot::Sender<IrohAddressV1>,
    next_address: oneshot::Receiver<IrohAddressV1>,
    stop: oneshot::Receiver<()>,
) -> Result<()> {
    let owner = IrohEndpointOwnerV1::bind(config()?, || Ok(())).await?;
    let result = owner
        .with_continuous_service_v4(
            || Ok(()),
            move |scope| {
                Box::pin(async move {
                    address
                        .send(scope.address()?)
                        .map_err(|_| anyhow::anyhow!("forwarder address cancelled"))?;
                    let budget = budget()?;
                    let mut stream: CarrierStreamV1<'_> = scope.accept_inbound().await?.into();
                    assert_eq!(stream.read_frame().await?, *PRIVATE_HOP_ENTRY);
                    let (mut upstream, opened) = PrivateHopLink::accept(
                        stream,
                        &identity,
                        &key,
                        &[previous],
                        budget.clone(),
                    )
                    .await?;
                    let OpenedPrivateHop::Forward { next, sealed } = opened else {
                        anyhow::bail!("forwarder learned terminal material");
                    };
                    assert_eq!(next, successor);
                    let mut downstream = PrivateHopLink::connect(
                        scope.connect(&next_address.await?).await?.into(),
                        &identity,
                        &next,
                        &sealed,
                        Some(budget),
                    )
                    .await?;
                    tokio::select! {
                        biased;
                        stopped = stop => { stopped?; Ok(()) },
                        result = upstream.forward(&mut downstream) => result.context("private fixture forwarder"),
                    }
                })
            },
        )
        .await;
    let cleanup = owner.close().await;
    result.and(cleanup)
}

#[tokio::test]
async fn isolated_records_cross_two_authenticated_forwarders_on_real_carriers() -> Result<()> {
    roundtrip(false, false).await
}

#[tokio::test]
async fn private_apfl_v8_registers_stores_fetches_and_consumes_original_object() -> Result<()> {
    roundtrip(true, false).await
}

#[tokio::test]
async fn private_apfl_terminal_grants_unlisted_proved_device_but_keeps_capabilities() -> Result<()>
{
    roundtrip(true, true).await
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
#[tokio::test]
async fn original_apfl_owner_publishes_and_dispatches_each_private_role() -> Result<()> {
    original_owner_with_renewal(OwnerRun::ExistingBulk).await
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
#[tokio::test]
async fn private_apfl_repeats_metadata_renewal_without_external_updates() -> Result<()> {
    original_owner_with_renewal(OwnerRun::RepeatRenewal).await
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
#[tokio::test]
async fn private_apfl_renewal_then_small_object_custody_and_receipt() -> Result<()> {
    original_owner_with_renewal(OwnerRun::RenewSmall).await
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
#[tokio::test]
async fn private_apfl_renewal_and_bulk_obey_the_same_owner_budget() -> Result<()> {
    original_owner_with_renewal(OwnerRun::RenewBulk).await
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
#[tokio::test]
async fn private_apfl_unknown_device_renews_and_delivers_via_original_owners() -> Result<()> {
    original_owner_with_renewal(OwnerRun::Autonomous).await
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
#[derive(Clone, Copy)]
enum OwnerRun {
    ExistingBulk,
    RenewSmall,
    RenewBulk,
    RepeatRenewal,
    Autonomous,
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
async fn original_owner_with_renewal(run: OwnerRun) -> Result<()> {
    use crate::product_rendezvous_owned::{PrivateApflAnnouncement, PrivateApflSuccessor};
    use tokio::sync::watch;

    let _permit = crate::SERVICE_TEST_SERIAL.acquire().await?;
    let [client, first, second, terminal] =
        [11, 12, 13, 14].map(|byte| TransportIdentity::from_bytes(&[byte; 32]));
    let (first_publish, mut first_ready) = watch::channel(None);
    let (second_publish, mut second_ready) = watch::channel(None);
    let (terminal_publish, mut terminal_ready) = watch::channel(None);
    let seed_available = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let first_next = second_ready.clone();
    let second_next = terminal_ready.clone();
    let next = |identity: &TransportIdentity,
                watch: watch::Receiver<Option<PrivateApflAnnouncement>>| {
        let available = seed_available.clone();
        let local = Arc::new(std::sync::Mutex::new(None::<PrivateApflAnnouncement>));
        let read = local.clone();
        PrivateApflSuccessor {
            identity: identity.public_key().to_vec(),
            declaration: Box::new(move || {
                let mut current = read.lock().unwrap();
                if let Some(record) = current.as_ref() {
                    return Ok(record.clone());
                }
                ensure!(
                    available.load(std::sync::atomic::Ordering::Relaxed),
                    "initial seed removed"
                );
                let seed = watch
                    .borrow()
                    .clone()
                    .context("fixture successor missing")?;
                *current = Some(seed.clone());
                Ok(seed)
            }),
            persist: Box::new(move |record| {
                *local.lock().unwrap() = Some(record.clone());
                Ok(())
            }),
        }
    };
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let budgets = Arc::new(std::sync::Mutex::new(Vec::new()));
    let autonomous = matches!(run, OwnerRun::Autonomous);
    let allowed_client = if autonomous {
        second.public_key()
    } else {
        client.public_key()
    };
    let first_run = Box::pin(real_private_owner(
        first.clone(),
        allowed_client.to_vec(),
        client.public_key().to_vec(),
        Some(next(&second, first_next)),
        first_publish,
        stop.clone(),
        budgets.clone(),
        autonomous,
    ));
    let second_run = Box::pin(real_private_owner(
        second.clone(),
        client.public_key().to_vec(),
        first.public_key().to_vec(),
        Some(next(&terminal, second_next)),
        second_publish,
        stop.clone(),
        budgets.clone(),
        false,
    ));
    let terminal_run = Box::pin(real_private_owner(
        terminal.clone(),
        allowed_client.to_vec(),
        second.public_key().to_vec(),
        None,
        terminal_publish,
        stop.clone(),
        budgets.clone(),
        autonomous,
    ));
    let client_run = async {
        first_ready.changed().await?;
        second_ready.changed().await?;
        terminal_ready.changed().await?;
        let now = wall()?;
        let verify = |published: &watch::Receiver<Option<PrivateApflAnnouncement>>,
                      key: &TransportIdentity| {
            published
                .borrow()
                .as_ref()
                .context("fixture publication missing")?
                .verify(key.public_key(), SCOPE, now, &client)
        };
        let (address, _) = verify(&first_ready, &first)?;
        let original = first_ready
            .borrow()
            .clone()
            .context("missing signed locator")?;
        let newer_epoch = PrivateHopKey::issue(&first, SCOPE, PrivateHopRole::Forwarder, now + 1)?;
        let sign_next = |sequence, declaration| -> Result<PrivateApflAnnouncement> {
            Ok(PrivateApflAnnouncement {
                record: sign_relay_record_v1(
                    &first,
                    &original.record.record_id,
                    original.record.endpoints.clone(),
                    now,
                    original.record.expires_at_ms,
                    sequence,
                )?,
                declaration,
            })
        };
        let rotated = sign_next(
            original.record.sequence + 1,
            newer_epoch.declaration().encode()?,
        )?;
        original.check_renewal(&rotated)?;
        let reused = sign_next(original.record.sequence + 2, rotated.declaration.clone())?;
        rotated.check_renewal(&reused)?;
        let rolled = sign_next(original.record.sequence + 3, original.declaration.clone())?;
        // Both signatures and time windows still verify separately.
        rolled.verify(first.public_key(), SCOPE, now + 1, &client)?;
        assert!(reused.check_renewal(&rolled).is_err());
        let conflict = PrivateHopKey::issue(&first, SCOPE, PrivateHopRole::Forwarder, now + 1)?;
        let changed = sign_next(
            original.record.sequence + 4,
            conflict.declaration().encode()?,
        )?;
        changed.verify(first.public_key(), SCOPE, now + 1, &client)?;
        assert!(rotated.check_renewal(&changed).is_err());
        let pins = [
            first.public_key().to_vec(),
            second.public_key().to_vec(),
            terminal.public_key().to_vec(),
        ];
        assert!(verify(&first_ready, &second).is_err());
        let owner = IrohEndpointOwnerV1::bind(config()?, || Ok(())).await?;
        owner
            .with_continuous_service_v4(
                || Ok(()),
                |scope| {
                    Box::pin(async move {
                        use crate::product_rendezvous_owned::renew_private_apfl_path;
                        let renew =
                            || renew_private_apfl_path(scope, &address, &client, &pins, SCOPE);
                        let declarations = if matches!(run, OwnerRun::ExistingBulk) {
                            [first_ready, second_ready, terminal_ready].map(|r| r.borrow().clone().expect("observed owner publication"))
                        } else {
                            let declarations = renew().await.context("initial metadata renewal")?;
                            seed_available.store(false, std::sync::atomic::Ordering::Relaxed);
                            declarations
                        };
                        if matches!(run, OwnerRun::RepeatRenewal) {
                            assert!(renew_private_apfl_path(
                                scope, &address, &client, &pins, [37; 32]
                            )
                            .await
                            .is_err());
                            let repeated = renew()
                                .await
                                .context("metadata renewal from retained seeds")?;
                            for (previous, next) in declarations.iter().zip(&repeated) {
                                previous.check_renewal(next)?;
                            }
                            return Ok(());
                        }
                        let now = wall()?;
                        let mut hops = Vec::new();
                        for (i, signed) in declarations.iter().enumerate() {
                            hops.push(signed.verify(&pins[i], SCOPE, now, &client)?.1);
                        }
                        let route = PrivateRoute::new(
                            client.public_key(),
                            [&hops[0], &hops[1], &hops[2]],
                            now,
                        )?;
                        let circuit = PrivateCircuit::connect(
                            scope.connect(&address).await?.into(),
                            &client,
                            route,
                            None,
                        )
                        .await
                        .context("normal circuit establishment after renewal")?;
                        let bytes = if matches!(run, OwnerRun::RenewSmall | OwnerRun::Autonomous) { 1024 } else { 40 * 1024 };
                        let delivery = apfl_roundtrip(circuit, &client, terminal.public_key().to_vec(), bytes, autonomous, autonomous).await;
                        if matches!(run, OwnerRun::RenewBulk) && delivery.is_err() {
                            // A remote transport close alone is not evidence of a rate limit.
                            let usage: Vec<_> = budgets.lock().unwrap().iter().map(|b: &HopBudget|
                                b.lock().unwrap().usage(Instant::now())).collect();
                            ensure!(usage.iter().any(|u| u.receive_dropped > 0 || u.send_deferred > 0),
                                    "large delivery failed without owner budget exhaustion: {delivery:?}");
                            ensure!(usage.iter().all(|u| u.limit == 512 * 1024 && u.used <= u.limit));
                            return Ok(());
                        }
                        delivery.context("existing V8 object and receipt")
                    })
                },
            )
            .await?;
        owner.close().await?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            outcome = client_run => outcome,
            outcome = async { tokio::try_join!(first_run, second_run, terminal_run) } => {
                outcome?;
                anyhow::bail!("private APFL owner group ended before the client")
            }
        }
    })
    .await??;
    Ok(())
}

#[cfg(all(feature = "tls-transport", feature = "private-apfl-listener"))]
async fn real_private_owner(
    identity: TransportIdentity,
    client: Vec<u8>,
    previous: Vec<u8>,
    successor: Option<crate::product_rendezvous_owned::PrivateApflSuccessor>,
    publish: tokio::sync::watch::Sender<
        Option<crate::product_rendezvous_owned::PrivateApflAnnouncement>,
    >,
    stop: Arc<std::sync::atomic::AtomicBool>,
    budgets: Arc<std::sync::Mutex<Vec<HopBudget>>>,
    autonomous: bool,
) -> Result<()> {
    use crate::product_rendezvous_owned::{
        run_self_owned_mailbox_on_endpoint_with_private_apfl_v8,
        run_self_owned_node_with_native_tls_v8, NativeMailboxListenerV7, PrivateApflIngress,
        PrivateMailboxAdmission, PrivateMailboxAdmissionConfig,
    };
    use crate::product_service_lease::{
        SelfOwnedTrustV1, ServiceLeaseBookV1, ServiceLeaseFileV1, ServiceLeaseHostV1,
    };
    let origin = autonomous && successor.is_some();
    let ingress = PrivateApflIngress::new(
        SCOPE,
        if origin {
            Default::default()
        } else {
            [previous].into()
        },
        successor,
        512 * 1024,
        move |record| {
            publish.send_replace(Some(record.clone()));
            Ok(())
        },
    )?;
    let dir = tempfile::tempdir()?;
    let database = dir.path().join("mailbox.sqlite");
    let mailbox_store = MailboxStore::open(&database, Default::default())?;
    let ingress = if autonomous {
        let admission = PrivateMailboxAdmission::new(PrivateMailboxAdmissionConfig {
            session_seconds: 30,
            requests_per_minute: 64,
            tracked_devices: 4,
            max_device_sessions: 1,
            denied_clients: Default::default(),
        })?
        .with_storage(&database, || Ok(Default::default()))?;
        if origin {
            ingress.with_autonomous_origin(admission, 128 * 1024)?
        } else {
            ingress.with_autonomous_mailbox(admission)?
        }
    } else {
        ingress
    };
    budgets.lock().unwrap().push(ingress.observed_wire_budget());
    let resources = ServiceConcurrencyV1::from_host();
    let listen = "127.0.0.1:0".parse()?;
    let native = if autonomous && !origin {
        NativeMailboxListenerV7::bind_adaptive_observed_with_application_v2(
            listen,
            identity.clone(),
            stop.clone(),
            2 * 1024 * 1024,
            resources.clone(),
            Arc::new(Vec::new),
            terminal_application(identity.public_key().to_vec()),
        )?
    } else {
        NativeMailboxListenerV7::bind_adaptive(
            listen,
            listen,
            identity.clone(),
            stop.clone(),
            2 * 1024 * 1024,
            resources.clone(),
        )?
    };
    let store = Arc::new(MailboxServiceV1::new(mailbox_store, identity.clone()));
    let _device = store.register_endpoint_delivery_v1(
        [71; 32],
        [72; 32],
        Arc::new(|request| {
            Box::pin(async move {
                Ok(EndpointDeliveryResultV1::Delivered {
                    receipt_object: [76; 32],
                    receipt_expires: request.expires,
                    receipt: b"opaque fixture device reply".to_vec(),
                })
            })
        }),
    )?;
    let signer = identity.clone();
    let id = format!("private-owner-{}", identity.public_key()[0]);
    let journal = dir.path().join("authority.bin");
    let carrier = config()?
        .with_owned_service_identity(Zeroizing::new(Sha256::digest(identity.public_key()).into()))?
        .with_service_concurrency(resources);
    let activate = move |endpoint: &IrohServiceEndpointV1, expiry| {
        let now = wall()?;
        let record =
            sign_relay_record_v1(&signer, &id, vec![endpoint.endpoint()?], now, expiry, 1)?;
        let trust = SelfOwnedTrustV1 {
            version: 2,
            node_pins: [signer.public_key().to_vec()].into(),
        };
        let mut book =
            ServiceLeaseBookV1::new_self_owned(trust, vec![record], now, signer.clone())?;
        let checkpoint = book.checkpoint()?;
        let file = ServiceLeaseFileV1::create(&journal, Zeroizing::new([91; 32]), &checkpoint)?;
        book.attach_persistence(file, &checkpoint)?;
        let host = Arc::new(ServiceLeaseHostV1::new(signer, book)?);
        host.rotate_native_carrier_mailbox_bulk_v1(true, now, expiry)?;
        Ok(host)
    };
    if autonomous && !origin {
        let endpoint = IrohEndpointOwnerV1::bind(carrier, || Ok(())).await?;
        let result = Box::pin(run_self_owned_mailbox_on_endpoint_with_private_apfl_v8(
            &endpoint,
            identity,
            stop,
            store,
            native,
            ingress.with_terminal_clients([client].into())?,
            activate,
            |_| Ok(()),
        ))
        .await;
        let closed = endpoint.close().await;
        result.and(closed)
    } else {
        Box::pin(run_self_owned_node_with_native_tls_v8(
            carrier,
            identity,
            [client].into(),
            stop,
            store,
            native,
            None,
            Some(ingress),
            activate,
            |_| Ok(()),
        ))
        .await
    }
}

async fn roundtrip(apfl: bool, autonomous_terminal: bool) -> Result<()> {
    let _permit = crate::SERVICE_TEST_SERIAL.acquire().await?;
    let Circuit {
        identity: [client, first, second, terminal],
        keys: [first_key, second_key, terminal_key],
        route,
    } = Circuit::new(wall()?)?;
    let (address_first, first_in) = oneshot::channel();
    let (address_second, second_in) = oneshot::channel();
    let (address_terminal, terminal_in) = oneshot::channel();
    let (stop_first, first_stop) = oneshot::channel();
    let (stop_second, second_stop) = oneshot::channel();
    let (received, terminal_done) = oneshot::channel();
    let (stop_terminal, terminal_stop) = oneshot::channel();
    let first_run = forwarder(
        first_key,
        first.clone(),
        client.public_key().to_vec(),
        second.public_key().to_vec(),
        address_first,
        second_in,
        first_stop,
    );
    let second_run = forwarder(
        second_key,
        second.clone(),
        first.public_key().to_vec(),
        terminal.public_key().to_vec(),
        address_second,
        terminal_in,
        second_stop,
    );
    let terminal_dir = tempfile::tempdir()?;
    let terminal_owner = IrohEndpointOwnerV1::bind(config()?, || Ok(())).await?;
    let client_owner = IrohEndpointOwnerV1::bind(config()?, || Ok(())).await?;
    let terminal_client = client.public_key().to_vec();
    let node = terminal.public_key().to_vec();
    let terminal_run = terminal_owner.with_continuous_service_v4(
        || Ok(()),
        move |scope| {
            Box::pin(async move {
                address_terminal
                    .send(scope.address()?)
                    .map_err(|_| anyhow::anyhow!("terminal address cancelled"))?;
                let mut stream: CarrierStreamV1<'_> = scope.accept_inbound().await?.into();
                assert_eq!(stream.read_frame().await?, *PRIVATE_HOP_ENTRY);
                let (link, role) = PrivateHopLink::accept(
                    stream,
                    &terminal,
                    &terminal_key,
                    &[second.public_key().to_vec()],
                    budget()?,
                )
                .await?;
                let mut circuit = PrivateCircuit::accept(link, role).await?;
                if apfl {
                    let service = MailboxServiceV1::new(
                        MailboxStore::open(
                            terminal_dir.path().join("private.db"),
                            Default::default(),
                        )?,
                        terminal.clone(),
                    );
                    let endpoint = NativeCarrierMailboxEndpointV8 {
                        iroh: IrohServiceEndpointV1 {
                            instance: [39; 32],
                            address: scope.address()?,
                        },
                    };
                    let now = wall()?;
                    service.update_native_record_v8(sign_relay_record_v1(
                        &terminal,
                        "private-apfl-fixture",
                        vec![endpoint.endpoint()?],
                        now,
                        now + 90_000,
                        1,
                    )?)?;
                    let _device = service.register_endpoint_delivery_v1(
                        [71; 32],
                        [72; 32],
                        Arc::new(|request| {
                            Box::pin(async move {
                                assert_eq!(request.object, [75; 32]);
                                assert_eq!(request.ciphertext, b"device ciphertext");
                                Ok(EndpointDeliveryResultV1::Delivered {
                                    receipt_object: [76; 32],
                                    receipt_expires: request.expires,
                                    receipt: b"opaque fixture device reply".to_vec(),
                                })
                            })
                        }),
                    )?;
                    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let permit =
                        Arc::new(Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned()?);
                    use crate::product_rendezvous_owned::{
                        PrivateMailboxAdmission, PrivateMailboxAdmissionConfig,
                    };
                    let admission = autonomous_terminal
                        .then(|| {
                            PrivateMailboxAdmission::new(PrivateMailboxAdmissionConfig {
                                session_seconds: 30,
                                requests_per_minute: 64,
                                tracked_devices: 1,
                                max_device_sessions: 1,
                                denied_clients: Default::default(),
                            })
                        })
                        .transpose()?;
                    let clients = [if autonomous_terminal {
                        second.public_key().to_vec()
                    } else {
                        terminal_client
                    }];
                    let result = serve_private_apfl_with_application_v8(
                        circuit,
                        &terminal,
                        &clients,
                        admission.as_ref(),
                        &service,
                        stop,
                        permit,
                        ServiceConcurrencyV1::from_host(),
                        || anyhow::bail!("V8 mailbox fixture is not a discovery request"),
                        || Ok(()),
                        autonomous_terminal
                            .then(|| terminal_application(terminal.public_key().to_vec())),
                    );
                    return tokio::select! {
                        biased;
                        stopped = terminal_stop => { stopped?; Ok(()) },
                        outcome = result => outcome,
                    };
                }
                assert_eq!(circuit.read_frame().await?, b"original request");
                circuit.write_frame(b"original response").await?;
                assert_eq!(circuit.read_frame().await?, b"end");
                received
                    .send(())
                    .map_err(|_| anyhow::anyhow!("terminal observer cancelled"))?;
                terminal_stop.await?;
                Ok(())
            })
        },
    );
    let client_run = client_owner.with_continuous_service_v4(
        || Ok(()),
        move |scope| {
            Box::pin(async move {
                let mut circuit = PrivateCircuit::connect(
                    scope.connect(&first_in.await?).await?.into(),
                    &client,
                    route,
                    None,
                )
                .await?;
                if apfl {
                    apfl_roundtrip(
                        circuit,
                        &client,
                        node,
                        40 * 1024,
                        autonomous_terminal,
                        autonomous_terminal,
                    )
                    .await?;
                } else {
                    circuit.write_frame(b"original request").await?;
                    assert_eq!(circuit.read_frame().await?, b"original response");
                    circuit.write_frame(b"end").await?;
                    terminal_done.await?;
                }
                stop_first.send(()).unwrap();
                stop_second.send(()).unwrap();
                stop_terminal.send(()).unwrap();
                Ok(())
            })
        },
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(first_run, second_run, terminal_run, client_run)
    })
    .await??;
    terminal_owner.close().await?;
    client_owner.close().await?;
    Ok(())
}

async fn apfl_roundtrip(
    circuit: PrivateCircuit<'_>,
    client: &TransportIdentity,
    node: Vec<u8>,
    object_bytes: usize,
    check_wrong_capability: bool,
    application: bool,
) -> Result<()> {
    let mut stream = CarrierStreamV1::from(circuit);
    let (channel, _) = authenticate_mailbox_native_v8(
        &mut stream,
        client,
        node.clone(),
        Instant::now() + Duration::from_secs(20),
        &mut HandshakeReplayCacheV1::new(8),
        &mut |_, _| Ok(()),
    )
    .await?;
    let mut streams = vec![STREAM];
    streams.extend(application.then_some(APP_STREAM));
    let (endpoint, mut pump) =
        NativeCarrierPump::attach_continuous_v7(&mut stream, channel, streams)?;
    let resources = ServiceConcurrencyV1::from_host();
    let permit = resources
        .try_reserve_transport()
        .context("fixture transport admission")?;
    let application = application.then(|| terminal_application(Vec::new()));
    let mut link = if let Some(route) = &application {
        mailbox_link_with_application(endpoint, true, Some(&resources), Some(&permit), Some(route))?
    } else {
        mailbox_link_with_resources(endpoint, true, Some(&resources), Some(&permit))?
    };
    let (mut driver, mailbox) =
        NativeMailboxDriver::attach_adaptive(&mut link, 0, node.clone(), resources)?;
    let mut app = if application.is_some() {
        let mut app = NativeApplicationClientV1::attach(&mut link, 0, APP_STREAM, APP_DOMAIN)?;
        app.begin(b"terminal service key", Instant::now())?;
        Some(app)
    } else {
        None
    };
    let expires = i64::try_from(wall()? / 1000)? + 300;
    let (box_id, write, read, object) = ([71; 32], [72; 32], [73; 32], [74; 32]);
    let bytes: Vec<u8> = (0..object_bytes).map(|index| (index % 251) as u8).collect();
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    let work = async {
        let run = |request| {
            mailbox.request(
                0,
                vec![request],
                Instant::now() + Duration::from_secs(5),
                Arc::new(|| Ok(())),
            )
        };
        let discovery = run(MailboxRequestV1::ServiceRecordV7).await?;
        let [MailboxReplyV1::ServiceRecordV7 { record }] = discovery.as_slice() else {
            anyhow::bail!("private APFL signed locator missing");
        };
        assert_eq!(record.relay_public_key, node);
        validate_relay_record_v1(record, wall()?, client)?;
        assert!(NativeCarrierMailboxEndpointV8::from_record(record)?.is_some());
        assert!(matches!(
            run(MailboxRequestV1::Register {
                mailbox: box_id,
                write,
                read,
                expires
            })
            .await?
            .as_slice(),
            [MailboxReplyV1::Registered]
        ));
        let stored = run(MailboxRequestV1::Put {
            mailbox: box_id,
            write,
            object,
            ciphertext: bytes.clone(),
            expires,
        })
        .await?;
        let [MailboxReplyV1::Stored(receipt)] = stored.as_slice() else {
            anyhow::bail!("private APFL custody missing");
        };
        receipt.verify(&node, box_id, object, &bytes, expires, client)?;
        if check_wrong_capability {
            assert!(matches!(
                run(MailboxRequestV1::Fetch {
                    mailbox: box_id,
                    read: [99; 32]
                })
                .await?
                .as_slice(),
                [MailboxReplyV1::Rejected(_)]
            ));
        }
        let got = run(MailboxRequestV1::Fetch {
            mailbox: box_id,
            read,
        })
        .await?;
        let [MailboxReplyV1::Object {
            object: from_node,
            ciphertext,
            digest: observed,
            expires: until,
        }] = got.as_slice()
        else {
            anyhow::bail!("private APFL retained object missing");
        };
        assert_eq!(
            (from_node, ciphertext, observed, until),
            (&object, &bytes, &digest, &expires)
        );
        assert!(matches!(
            run(MailboxRequestV1::Consume {
                mailbox: box_id,
                read,
                object,
                digest
            })
            .await?
            .as_slice(),
            [MailboxReplyV1::Consumed]
        ));
        assert!(matches!(
            run(MailboxRequestV1::Fetch {
                mailbox: box_id,
                read
            })
            .await?
            .as_slice(),
            [MailboxReplyV1::Empty]
        ));
        let delivery = run(MailboxRequestV1::EndpointDeliverV1 {
            mailbox: box_id,
            write,
            object: [75; 32],
            ciphertext: b"device ciphertext".to_vec(),
            expires,
        })
        .await?;
        let [MailboxReplyV1::EndpointDeliveredV1 {
            object,
            receipt_object,
            receipt_expires,
            receipt,
        }] = delivery.as_slice()
        else {
            anyhow::bail!("private APFL device reply missing");
        };
        assert_eq!(
            (
                *object,
                *receipt_object,
                *receipt_expires,
                receipt.as_slice()
            ),
            (
                [75; 32],
                [76; 32],
                expires,
                b"opaque fixture device reply".as_slice()
            )
        );
        Ok(())
    };
    tokio::pin!(work);
    let mut mailbox_done = false;
    loop {
        if let Some(progress) = pump.progress().now_or_never() {
            progress?;
        }
        driver.progress(&mut link, Instant::now())?;
        let progress = link.poll(wall()?, Instant::now(), 64)?;
        for done in progress.completed {
            driver.transport_complete(&done);
        }
        while let Some(body) = link.poll_complete(STREAM, Instant::now(), 64)? {
            driver.receive(&link, body, Instant::now())?;
        }
        if let Some(client) = &mut app {
            if let Some(reply) = client.poll(&mut link, Instant::now())? {
                let (key, binding) = reply.split_at(node.len());
                let peer = client.authenticated_peer()?;
                assert_eq!(key, node);
                assert!(peer.authenticates_mldsa65_key(key));
                assert_eq!(binding, peer.channel_binding()?);
                app = None;
            }
        }
        if mailbox_done && app.is_none() {
            return Ok(());
        }
        tokio::select! {
            biased;
            result = &mut work, if !mailbox_done => {
                result?;
                mailbox_done = true;
            }
            progress = pump.progress() => progress?,
            _ = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
    }
}
