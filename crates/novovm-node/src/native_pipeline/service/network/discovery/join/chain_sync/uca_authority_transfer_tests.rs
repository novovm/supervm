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
    let body = prepare_uca_authority_transfer(bytes, domain, limit, FragmentProfile::NativeUdpV2)?;
    receive_prepared(supplier, recipient, domain, limit, body)
}

fn receive_prepared(
    supplier: &TransportIdentity,
    recipient: &TransportIdentity,
    domain: [u8; 32],
    limit: usize,
    body: OutgoingMessage,
) -> Result<CompletedMessage> {
    let body = Arc::new(body);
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

#[test]
#[ignore = "requires a fresh four-validator number proof with independently pinned installed profile, review and expected number"]
fn verified_uca_number_crosses_authenticated_udp() -> Result<()> {
    use uca_number_proof::{
        prepare_transfer, UcaNumberMappingReviewV1, MAX_UCA_NUMBER_MAPPING_BYTES,
        MAX_UCA_NUMBER_PROOF_BYTES,
    };
    let dir = PathBuf::from(
        env::var_os("NOVOVM_UCA_NATIVE_SDK_FIXTURE").context("public client-only UCA export")?,
    );
    let profile_path = dir.join("profile.json");
    let pin = env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")?;
    let review_path = PathBuf::from(
        env::var_os("NOVOVM_UCA_NUMBER_REVIEW").context("independent number review path")?,
    );
    let review_pin = env::var("NOVOVM_UCA_NATIVE_SDK_REVIEW_SHA256")?;
    let decimal = env::var("NOVOVM_UCA_EXPECTED_NUMBER")?;
    let proof_path = PathBuf::from(
        env::var_os("NOVOVM_UCA_NUMBER_PROOF").context("four-validator number proof")?,
    );
    let proof = read_cache_file(&proof_path, MAX_UCA_NUMBER_PROOF_BYTES)?;
    let mapping = proof.starts_with(b"NVUCAM01") || proof.starts_with(b"NVUCAM02");
    let limit = if mapping {
        MAX_UCA_NUMBER_MAPPING_BYTES
    } else {
        MAX_UCA_NUMBER_PROOF_BYTES
    };
    let installed = read_installed_profile(&profile_path, Some(&pin))?;
    let p = installed.pins();
    let domain = fragment_domain(p.0, p.1, p.2);
    let library = profile_base(&profile_path)?.join(&installed.library);
    let identity =
        || ephemeral_transport_identity(&library, &installed.library_sha256).map(|(id, _)| id);
    let recipient = identity()?;
    let one = identity()?;
    let two = identity()?;
    assert_ne!(one.public_key(), two.public_key());
    let deliver = |supplier| {
        receive_prepared(
            supplier,
            &recipient,
            domain,
            limit,
            prepare_transfer(proof.clone(), domain, limit, FragmentProfile::NativeUdpV2)?,
        )
    };
    let first = deliver(&one)?;
    let second = deliver(&two)?;
    let mut sdk = InstalledUcaAuthority::open(&profile_path, &pin)?;
    // The application's expected decimal number selects the namespace independently of the object.
    if let Ok(expected) = decimal.parse::<novovm_protocol::uca_number::UcaOriginV1>() {
        let mut wrong = expected;
        wrong.index ^= 1;
        let (height, root, rejected) = if mapping {
            let mut review: uca_number_proof::UcaOriginMappingReviewV1 =
                read_review(&review_path, &review_pin)?;
            ensure!(
                review.origin.is_none_or(|origin| origin == expected),
                "unexpected independently pinned origin"
            );
            let result = sdk.verify_transferred_origin_mapping(&review, first)?;
            assert_eq!(result.number, expected);
            assert_eq!(result.height, review.height.get());
            assert_eq!(result.identity, review.identity);
            review.origin = Some(wrong);
            let rejected = sdk
                .verify_transferred_origin_mapping(&review, second)
                .unwrap_err();
            (result.height, result.state_root, rejected)
        } else {
            let review: UcaAuthorityReviewV1 = read_review(&review_path, &review_pin)?;
            let result = sdk.verify_transferred_origin(&review, expected, first)?;
            assert_eq!(result.number, expected);
            assert_eq!(result.authority.height, review.height.get());
            assert_eq!(result.authority.claim, review.claim);
            let rejected = sdk
                .verify_transferred_origin(&review, wrong, second)
                .unwrap_err();
            (
                result.authority.height,
                result.authority.state_root,
                rejected,
            )
        };
        println!("offline_origin_udp height={height} number={expected} origin_height={} origin_index={} wrong_number={wrong} rejected={rejected:#} root={} bytes={} sha256={:x} magic={}", expected.height, expected.index, hex(&root), proof.len(), Sha256::digest(&proof), std::str::from_utf8(&proof[..8])?);
        return Ok(());
    }
    let expected: u64 = decimal.parse()?;
    ensure!(
        expected.to_string() == decimal,
        "noncanonical expected legacy number"
    );
    let wrong = expected.checked_add(1).context("invalid expected number")?;
    let (height, state_root, rejected) = if mapping {
        let mut review: UcaNumberMappingReviewV1 = read_review(&review_path, &review_pin)?;
        ensure!(
            review.number.is_none_or(|number| number == expected),
            "fixture review number mismatch"
        );
        review.number = Some(expected);
        let result = sdk.verify_transferred_number_mapping(&review, first)?;
        assert_eq!(result.number, expected);
        assert_eq!(result.height, review.height.get());
        assert_eq!(result.identity, review.identity);
        review.number = Some(wrong);
        let rejected = sdk
            .verify_transferred_number_mapping(&review, second)
            .unwrap_err();
        (result.height, result.state_root, rejected)
    } else {
        let review: UcaAuthorityReviewV1 = read_review(&review_path, &review_pin)?;
        let result = sdk.verify_transferred_number(&review, expected, first)?;
        assert_eq!(result.number, expected);
        assert_eq!(result.authority.height, review.height.get());
        assert_eq!(result.authority.claim, review.claim);
        let rejected = sdk
            .verify_transferred_number(&review, wrong, second)
            .unwrap_err();
        (
            result.authority.height,
            result.authority.state_root,
            rejected,
        )
    };
    println!("offline_number_udp height={height} number={expected} wrong_number={wrong} rejected={rejected:#} root={} bytes={} sha256={:x} magic={}", hex(&state_root), proof.len(), Sha256::digest(&proof), std::str::from_utf8(&proof[..8])?);
    Ok(())
}

#[test]
#[ignore = "requires a real exported NVUCAN02 device grant and separate verifier home"]
fn uca_login_proof_reuse_profile() -> Result<()> {
    use super::uca_number_proof::MAX_UCA_NUMBER_PROOF_BYTES;
    use std::{env, fs, num::NonZeroU64};
    let root = PathBuf::from(
        env::var_os("NOVOVM_UCA_NATIVE_SDK_FIXTURE").context("public client fixture")?,
    );
    let profile = root.join("profile.json");
    let pin = env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")?;
    let review_path =
        PathBuf::from(env::var_os("NOVOVM_UCA_NUMBER_REVIEW").context("device grant review")?);
    let review: UcaAuthorityReviewV1 = read_review(
        &review_path,
        &env::var("NOVOVM_UCA_NATIVE_SDK_REVIEW_SHA256")?,
    )?;
    let decimal = env::var("NOVOVM_UCA_EXPECTED_NUMBER")?;
    let expected = decimal.parse()?;
    ensure!(
        matches!(review.claim, UcaAuthorityClaimV1::DeviceGrant { .. }),
        "actual device grant required"
    );
    let proof_path =
        PathBuf::from(env::var_os("NOVOVM_UCA_NUMBER_PROOF").context("portable device grant")?);
    let proof = read_cache_file(&proof_path, MAX_UCA_NUMBER_PROOF_BYTES)?;
    ensure!(
        fs::metadata(&profile)?.is_file(),
        "missing installed profile"
    );
    let open = std::time::Instant::now();
    let mut sdk = InstalledUcaAuthority::open(&profile, &pin)?;
    let open_ms = open.elapsed().as_secs_f64() * 1000.0;
    let start = std::time::Instant::now();
    let cold = sdk.verify_origin(&review, expected, &proof)?;
    let cold_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut warm_ms = Vec::new();
    for _ in 0..8 {
        let start = std::time::Instant::now();
        let reused = sdk.verify_origin(&review, expected, &proof)?;
        assert_eq!(reused.number, cold.number);
        assert_eq!(reused.authority, cold.authority);
        warm_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let mut changed = proof.clone();
    let authority_size = u32::from_be_bytes(proof[8..12].try_into()?) as usize;
    // Mutate within the authority proof so the test exercises exact proof-byte
    // binding, even with the same claim, number, header and mapping.
    let authority_end = 12 + authority_size;
    changed[authority_end - 1] ^= 1;
    ensure!(
        sdk.verify_origin(&review, expected, &changed).is_err(),
        "accepted changed proof"
    );
    let mut wrong = expected;
    wrong.index ^= 1;
    ensure!(
        sdk.verify_origin(&review, wrong, &proof).is_err(),
        "accepted changed number"
    );
    let mut stale = review.clone();
    stale.max_age_ms = Some(NonZeroU64::MIN);
    ensure!(
        sdk.verify_origin(&stale, expected, &proof).is_err(),
        "reuse bypassed freshness"
    );
    println!("uca_login_verification number={decimal} sdk_open_ms={open_ms:.3} cold_verify_ms={cold_ms:.3} warm_verify_ms={warm_ms:?} changed_proof_wrong_number_stale_rejected=true");
    Ok(())
}

/// Profile the exact archived H14 request through the installed product SDK.
#[test]
#[ignore = "requires the isolated H14 prover cache, review and pinned AOEM DLL"]
fn uca_h14_installed_dll_proof_profile() -> Result<()> {
    use std::fs;
    let dir = PathBuf::from(
        env::var_os("NOVOVM_UCA_H14_PROFILE_DIR").context("isolated benchmark profile")?,
    );
    let profile = dir.join("profile.json");
    let profile_pin = env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")?;
    let review = read_review::<UcaAuthorityReviewV1>(
        &dir.join("review.json"),
        &env::var("NOVOVM_UCA_NATIVE_SDK_REVIEW_SHA256")?,
    )?;
    let number: novovm_protocol::uca_number::UcaOriginV1 = "101131".parse()?;
    assert_eq!(review.height.get(), 14);
    ensure!(
        matches!(review.claim, UcaAuthorityClaimV1::Registration(_)),
        "original H14 registration"
    );
    let started = Instant::now();
    let mut producer = InstalledUcaAuthority::open(&profile, &profile_pin)?;
    println!(
        "uca_h14_open producer_ms={:.3}",
        started.elapsed().as_secs_f64() * 1000.
    );
    let mut outputs = Vec::new();
    for sample in ["cold", "warm"] {
        let started = Instant::now();
        let proof = producer.prove_origin(&review, number)?;
        println!(
            "uca_h14_prove sample={sample} ms={:.3} bytes={} sha256={:x}",
            started.elapsed().as_secs_f64() * 1000.,
            proof.len(),
            Sha256::digest(&proof)
        );
        fs::write(dir.join(format!("authority-{sample}.proof")), &proof)?;
        outputs.push(proof);
    }
    assert_ne!(outputs[0], outputs[1]);
    // The verifier opens an independent AOEM context. A second proof for the
    // same statement exercises warm keys without the identical-receipt cache.
    let mut verifier = InstalledUcaAuthority::open(&profile, &profile_pin)?;
    for (sample, proof) in ["cold", "warm_new_proof", "warm_reused_proof"]
        .into_iter()
        .zip([&outputs[0], &outputs[1], &outputs[1]])
    {
        let started = Instant::now();
        let checked = verifier.verify_origin(&review, number, proof)?;
        println!(
            "uca_h14_verify sample={sample} ms={:.3} root={} block={} number={}",
            started.elapsed().as_secs_f64() * 1000.,
            hex(&checked.authority.state_root),
            hex(&checked.authority.block_hash),
            checked.number
        );
    }
    Ok(())
}

/// Load test on the archived H14 statement through independent installed sessions.
#[test]
#[ignore = "requires the isolated H14 prover cache, review and pinned AOEM DLL"]
fn uca_h14_installed_dll_concurrent_profile() -> Result<()> {
    use std::{
        collections::HashSet,
        sync::{Barrier, OnceLock},
        thread,
    };

    let workers: usize = env::var("NOVOVM_UCA_H14_WORKERS")?.parse()?;
    let requests: usize = env::var("NOVOVM_UCA_H14_REQUESTS_PER_WORKER")?.parse()?;
    ensure!(
        workers > 0 && requests >= 2,
        "H14 load needs a worker and cold/warm requests"
    );
    let total = workers
        .checked_mul(requests)
        .context("H14 request count overflow")?;
    let dir = PathBuf::from(env::var("NOVOVM_UCA_H14_PROFILE_DIR")?);
    let profile = dir.join("profile.json");
    let profile_pin = env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")?;
    let review = read_review::<UcaAuthorityReviewV1>(
        &dir.join("review.json"),
        &env::var("NOVOVM_UCA_NATIVE_SDK_REVIEW_SHA256")?,
    )?;
    let number: novovm_protocol::uca_number::UcaOriginV1 = "101131".parse()?;
    ensure!(
        review.height.get() == 14 && matches!(review.claim, UcaAuthorityClaimV1::Registration(_)),
        "expected the archived H14 registration"
    );

    let wave = Barrier::new(workers);
    let start = OnceLock::<bool>::new();
    let epoch = Instant::now();
    let output = thread::scope(|scope| -> Result<_> {
        let mut output = Vec::new();
        output.try_reserve_exact(total)?;
        let mut sessions = Vec::new();
        sessions.try_reserve_exact(workers)?;
        for worker in 0..workers {
            let (profile, pin, review, wave, start) =
                (&profile, &profile_pin, &review, &wave, &start);
            let mut results = Vec::new();
            let launch = results
                .try_reserve_exact(requests)
                .map_err(anyhow::Error::from)
                .and_then(|()| {
                    thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            if !*start.wait() {
                                return results;
                            }
                            let mut producer = InstalledUcaAuthority::open(profile, pin);
                            for request in 0..requests {
                                if request <= 1 {
                                    // Start cold and the first warm request together.
                                    // Later warm requests run continuously per session.
                                    wave.wait();
                                }
                                let start = epoch.elapsed();
                                let proof = match producer.as_mut() {
                                    Ok(owner) => owner.prove_origin(review, number),
                                    Err(error) => Err(anyhow::anyhow!("{error:#}")),
                                };
                                results.push((worker, request, start, epoch.elapsed(), proof));
                            }
                            results
                        })
                        .map_err(anyhow::Error::from)
                });
            match launch {
                Ok(handle) => sessions.push(handle),
                Err(error) => {
                    start.set(false).expect("no workers were released");
                    return Err(error)
                        .with_context(|| format!("start H14 worker {worker} of {workers}"));
                }
            }
        }
        start.set(true).expect("H14 workers released only once");
        for handle in sessions {
            output.extend(
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("H14 prover worker panicked"))?,
            );
        }
        Ok(output)
    })?;

    let mut hashes = HashSet::new();
    hashes.try_reserve(output.len())?;
    let mut verifier = InstalledUcaAuthority::open(&profile, &profile_pin)?;
    let mut failures = 0;
    for (worker, request, start, end, proof) in output {
        let start_ms = start.as_secs_f64() * 1000.;
        let end_ms = end.as_secs_f64() * 1000.;
        let ms = (end - start).as_secs_f64() * 1000.;
        let result = proof.and_then(|proof| {
            let digest = format!("{:x}", Sha256::digest(&proof));
            ensure!(hashes.insert(digest.clone()), "proof bytes were reused");
            let verify_start = Instant::now();
            let checked = verifier.verify_origin(&review, number, &proof)?;
            let verify_ms = verify_start.elapsed().as_secs_f64() * 1000.;
            println!(
                "uca_h14_concurrent worker={worker} request={request} start_ms={start_ms:.3} end_ms={end_ms:.3} ms={ms:.3} verify_ms={verify_ms:.3} root={} block={} number={} sha256={digest}",
                hex(&checked.authority.state_root),
                hex(&checked.authority.block_hash),
                checked.number,
            );
            Ok(())
        });
        if let Err(error) = result {
            failures += 1;
            eprintln!(
                "uca_h14_concurrent_failed worker={worker} request={request} start_ms={start_ms:.3} end_ms={end_ms:.3} ms={ms:.3} {error:#}"
            );
        }
    }
    ensure!(failures == 0, "{failures} H14 requests failed");
    Ok(())
}
