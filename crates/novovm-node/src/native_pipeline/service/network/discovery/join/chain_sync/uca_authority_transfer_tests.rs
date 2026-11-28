//! Real four-validator proofs carried between independently authenticated UDP peers.
use super::*;
use crate::native_pipeline::consensus::transport::fragment_domain;
use novovm_network::{
    novorudp::{
        endpoint::{NativeEndpoint, NativeHandshakeBudget, NativePeer},
        fragments::ReassemblyLimits,
        object_link::{NativeLaneConfig, NativeObjectLink, NativeSendLimits, NativeSendPolicy},
        object_sender::ObjectSendState,
    },
    product_overlay::TransportIdentity,
};
use novovm_relay::transport_identity::ephemeral_transport_identity;
use std::{
    env,
    net::UdpSocket,
    sync::Arc,
    time::{Duration, Instant},
};

// Opaque application lane used by the network crate's public application consumer test.
const STREAM: u64 = 17;

fn receive(
    supplier: &TransportIdentity,
    recipient: &TransportIdentity,
    domain: [u8; 32],
    bytes: Vec<u8>,
) -> Result<CompletedMessage> {
    let limit = MAX_UCA_AUTHORITY_PROOF_BYTES;
    let body = Arc::new(prepare_uca_authority_transfer(
        bytes,
        domain,
        limit,
        FragmentProfile::NativeUdpV2,
    )?);
    ensure!(
        body.frame_count() > 1,
        "expected a fragmented portable UCA proof"
    );
    let lane = NativeLaneConfig {
        stream: STREAM,
        domain,
        receive: ReassemblyLimits {
            max_message_bytes: limit,
            peer_messages: 1,
            messages: 1,
            peer_bytes: limit,
            bytes: limit,
            ttl: Duration::from_secs(10),
        },
        send: NativeSendLimits {
            peer_messages: 1,
            messages: 1,
            peer_bytes: limit,
            bytes: limit,
        },
    };
    let policy = NativeSendPolicy {
        window: Default::default(),
        pacing: Default::default(),
        ttl: Duration::from_secs(10),
    };
    let budget = || NativeHandshakeBudget {
        lifetime: Duration::from_secs(10),
        retry: Duration::from_millis(20),
    };
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let address = socket.local_addr()?;
    let endpoint =
        NativeEndpoint::listen_clients(socket, supplier.clone(), 1, vec![STREAM], budget())?;
    let mut provider = NativeObjectLink::new(endpoint, vec![lane.clone()], policy.clone())?;
    let endpoint = NativeEndpoint::connect_client(
        UdpSocket::bind("127.0.0.1:0")?,
        recipient.clone(),
        NativePeer {
            key: supplier.public_key().to_vec(),
            address,
        },
        budget(),
        wall_ms()?,
        Instant::now(),
    )?;
    let mut client = NativeObjectLink::new(endpoint, vec![lane], policy)?;
    let mut queued = false;
    let mut delivered = false;
    let mut received = None;
    let mut fragments = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = Instant::now();
        ensure!(now < deadline, "authenticated UCA UDP delivery timed out");
        let wall = wall_ms()?;
        for done in provider.poll(wall, now, 64)?.completed {
            ensure!(
                done.state == ObjectSendState::Delivered && Arc::ptr_eq(&done.body, &body),
                "UCA sender completion"
            );
            delivered = true;
        }
        fragments += client.poll(wall, now, 64)?.accepted_fragments;
        if !queued && provider.session_id(0).is_some() {
            queued = provider.try_send(0, STREAM, &body, now)?;
        }
        if let Some(message) = client.poll_complete(STREAM, now, 64)? {
            ensure!(
                received.is_none()
                    && message.id == body.id()
                    && message.peer == client.peer_id(0)?,
                "UCA received object identity"
            );
            received = Some(message);
        }
        if delivered && received.is_some() {
            ensure!(
                queued
                    && client.session_id(0).is_some()
                    && client.session_id(0) == provider.session_id(0),
                "UCA transport session"
            );
            ensure!(
                fragments >= body.frame_count(),
                "UCA receive fragment count"
            );
            println!("UDP supplier_pubkey_sha256={:x} proof_object_id={} frames={} accepted_fragments={fragments} sender=delivered receiver=complete",
                Sha256::digest(supplier.public_key()), hex(&body.id()), body.frame_count());
            return received.context("missing UCA object");
        }
        std::thread::yield_now();
    }
}

#[test]
#[ignore = "requires a fresh four-validator NOVOVM_UCA_NATIVE_SDK_FIXTURE and independently pinned profile and review"]
fn verified_uca_object_crosses_authenticated_udp_from_distinct_suppliers() -> Result<()> {
    let dir = PathBuf::from(
        env::var_os("NOVOVM_UCA_NATIVE_SDK_FIXTURE").context("public client-only UCA export")?,
    );
    let path = dir.join("profile.json");
    let pin = env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")?;
    let review = read_review(
        &dir.join("review.json"),
        &env::var("NOVOVM_UCA_NATIVE_SDK_REVIEW_SHA256")?,
    )?;
    let profile = read_installed_profile(&path, Some(&pin))?;
    let p = profile.pins();
    let domain = fragment_domain(p.0, p.1, p.2);
    let library = profile_base(&path)?.join(&profile.library);
    let identity =
        || ephemeral_transport_identity(&library, &profile.library_sha256).map(|(id, _)| id);
    let recipient = identity()?;
    let one = identity()?;
    let two = identity()?;
    assert_ne!(one.public_key(), two.public_key());
    let proof = read_cache_file(&dir.join("authority.proof"), MAX_UCA_AUTHORITY_PROOF_BYTES)?;
    let mut changed = proof.clone();
    *changed.last_mut().context("empty UCA proof")? ^= 1;
    // Complete all object deliveries before opening the offline SDK. receive() drops both sockets.
    let first = collect_proof_chunks(receive(&one, &recipient, domain, proof.clone())?)?;
    let damaged = collect_proof_chunks(receive(&two, &recipient, domain, changed)?)?;
    let second = collect_proof_chunks(receive(&two, &recipient, domain, proof.clone())?)?;
    assert_eq!(first, proof);
    assert_eq!(second, proof);
    let mut sdk = InstalledUcaAuthority::open(&path, &pin)?;
    let statement = sdk.verify(&review, &first)?;
    assert_eq!(statement.height, review.height.get());
    assert_eq!(statement.claim, review.claim);
    ensure!(
        sdk.verify(&review, &damaged).is_err(),
        "authenticated carrier supplied an invalid receipt accepted by the SDK"
    );
    assert_eq!(sdk.verify(&review, &second)?, statement);
    println!("offline_UCA height={} state_root={} proof_bytes={} proof_sha256={:x} distinct_suppliers=2 altered_receipt=rejected same_statement=verified",
        statement.height, hex(&statement.state_root), proof.len(), Sha256::digest(&proof));
    Ok(())
}
