//! No signing key or signing procedure used by these tests.
use super::*;

#[test]
fn review_opens_native_effect_and_rejects_substitution() -> Result<()> {
    let packet = b"arithmetic qualification";
    let mut head = [2; rep4::HEADER];
    head[40..44].copy_from_slice(&rep4::PROFILE);
    let state = [[11; 32], [12; 32], [13; 32], [14; 32]];
    let payment = [[21; 32], [22; 32], [23; 32], [24; 32]];
    let pins = rep4::bind(
        &head,
        packet,
        &[3; 96],
        &[4; 32],
        &[[5; 32]; 3],
        &state,
        &payment,
    );
    let mut binding = [0u8; REVIEW_BYTES];
    binding[..32].copy_from_slice(&Sha256::digest(packet));
    binding[32..128].fill(3);
    for (slot, hash) in binding[128..]
        .chunks_exact_mut(32)
        .zip(state.iter().chain(&payment))
    {
        slot.copy_from_slice(hash);
    }
    for (i, pin) in pins.iter().enumerate() {
        let neighbor = &payment[(i + 1) % PARTIES];
        check_review(i, pin, neighbor, &binding)?;
        assert!(check_review(i, pin, &payment[i], &binding).is_err());
        assert!(check_review((i + 1) % PARTIES, pin, neighbor, &binding).is_err());
        for j in [0, 32, 127, 128, REVIEW_BYTES - 1] {
            binding[j] ^= 1;
            assert!(check_review(i, pin, neighbor, &binding).is_err());
            binding[j] ^= 1;
        }
        let mut changed = *pin;
        changed[STATEMENT_SIZE + 32] ^= 1;
        assert!(check_review(i, &changed, neighbor, &binding).is_err());
    }
    Ok(())
}

// Only disposable loopback TLS credentials. Never run this against a node.
fn reject_transport_mutations(node: &Path, session: &Path, statement: &Statement) -> Result<()> {
    let data = node.join("Player-Data");
    let private = data.join("P0.key");
    let alias = data.join("extra.key");
    let cert = data.join("P0.pem");
    let cert1 = data.join("P1.pem");
    check_transport(node, 0, statement)?;
    assert!(check_transport(node, 1, statement).is_err());
    fs::hard_link(&private, &alias)?;
    assert!(private_file(&private, 8192).is_err());
    assert!(check_transport(node, 0, statement).is_err());
    fs::remove_file(&alias)?;
    std::os::unix::fs::symlink(&private, &alias)?;
    assert!(check_transport(node, 0, statement).is_err());
    fs::remove_file(&alias)?;
    let unknown = data.join("additional.pem");
    std::os::unix::fs::symlink(&cert1, &unknown)?;
    assert!(check_transport(node, 0, statement).is_err());
    fs::remove_file(&unknown)?;
    let trust = fs::read_dir(&data)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|path| fs::read_link(path).ok().as_deref() == Some(Path::new("P0.pem")))
        .ok_or("missing TLS trust link")?;
    fs::remove_file(&trust)?;
    std::os::unix::fs::symlink("P1.pem", &trust)?;
    assert!(check_transport(node, 0, statement).is_err());
    fs::remove_file(&trust)?;
    std::os::unix::fs::symlink("P0.pem", &trust)?;
    fs::set_permissions(&private, fs::Permissions::from_mode(0o400))?;
    assert!(check_transport(node, 0, statement).is_err());
    fs::set_permissions(&private, fs::Permissions::from_mode(0o600))?;
    let mut wrong = statement.transport;
    wrong.swap(0, 1);
    let mut altered = Statement {
        transport: wrong,
        ..*statement
    };
    assert!(check_transport(node, 0, &altered).is_err());
    fs::rename(&cert, &alias)?;
    fs::rename(&cert1, &cert)?;
    fs::rename(&alias, &cert1)?;
    assert!(check_transport(node, 0, &altered).is_err());
    fs::rename(&cert1, &alias)?;
    fs::rename(&cert, &cert1)?;
    fs::rename(&alias, &cert)?;
    altered.transport = statement.transport;
    altered.peer_hash[0] ^= 1;
    assert!(check_transport(node, 0, &altered).is_err());
    check_transport(node, 0, statement)?;
    let held = File::open(&data)?;
    held.try_lock()?;
    assert!(run_arithmetic(node, session, 0, statement).is_err());
    drop(held);
    let stale = data.join("Memory-R4R-P0");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stale)?
        .write_all(b"stale")?;
    assert!(run_arithmetic(node, session, 0, statement).is_err());
    assert_eq!(fs::read(&stale)?, b"stale");
    assert!(!session.join("attempted").try_exists()?);
    fs::remove_file(stale)?;
    println!("transport_negative_cases=9 seat_lock_and_stale_memory=2 restored=true");
    Ok(())
}

#[test]
#[ignore = "run only via unsigned_loopback.py in a disposable test directory"]
fn unsigned_launcher() -> Result<()> {
    let root = PathBuf::from(std::env::var("NOV_REP4_UNSIGNED_TEST")?).canonicalize()?;
    assert_eq!(root.parent(), Some(Path::new("/tmp")));
    assert!(
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("nov-unsigned-review-")
    );
    private_dir(&root)?;
    let session_id = "aa".repeat(32);
    let id = decode_id(&session_id)?;
    let scenario = std::env::var("NOV_REP4_SCENARIO")?;
    let replay = scenario == "replay";
    let conflict = !matches!(scenario.as_str(), "valid" | "replay");
    // Test-only failure injection. The arithmetic side never sees the
    // simulated verdict; the actual asset admission code remains closed.
    let proof_verifier_fault = || true;
    println!("assumed_proof_accept=true scenario={scenario}");
    let results = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..PARTIES)
            .map(|party| {
                let node = root.join(format!("rep4-party-{party}"));
                let session = node.join("sessions").join(&session_id);
                scope.spawn(move || -> std::result::Result<Digest64, String> {
                    let launch = || -> Result<Digest64> {
                        private_dir(&node)?;
                        private_dir(&session)?;
                        assert!(!node.join("receipt.seed").exists());
                        verify_package(&node)?;
                        let statement = read_statement(&node, &session, id, party)?;
                        assert!(statement.pinned.is_some());
                        if party == 0 && !conflict && !replay {
                            reject_transport_mutations(&node, &session, &statement)?;
                        }
                        // The arithmetic vector is deliberately ineligible for signing.
                        assert!(check_packet_if_uca32(&node, &session, &statement).is_err());
                        let joint = |dir: &Path, tx: &Statement| -> Result<()> {
                            if !proof_verifier_fault() {
                                return Err("proof rejected".into());
                            }
                            run_arithmetic(&node, dir, party, tx)?;
                            reserve_nullifier(&node, tx)
                        };
                        let result = joint(&session, &statement);
                        for kind in ["R4R", "B"] {
                            assert!(
                                !node
                                    .join(format!("Player-Data/Memory-{kind}-P{party}"))
                                    .try_exists()?
                            );
                        }
                        if conflict {
                            assert_eq!(
                                result.unwrap_err().to_string(),
                                "Rep4 rejected this statement"
                            );
                            assert_eq!(fs::read_dir(node.join("reservations"))?.count(), 0);
                            assert!(!session.join(format!("runtime-P{party}-0")).exists());
                            assert!(!session.join("qualified.sig").exists());
                            return Ok(statement.digest);
                        }
                        result?;
                        if replay {
                            let other = "bb".repeat(32);
                            let dir = node.join("sessions").join(&other);
                            let tx = read_statement(&node, &dir, decode_id(&other)?, party)?;
                            assert_ne!(tx.digest, statement.digest);
                            assert_eq!(tx.nullifier, statement.nullifier);
                            assert_eq!(
                                joint(&dir, &tx).unwrap_err().to_string(),
                                "this public nullifier is already reserved"
                            );
                            assert_eq!(fs::read_dir(node.join("reservations"))?.count(), 1);
                            assert!(!dir.join("qualified.sig").exists());
                            assert!(!dir.join(format!("runtime-P{party}-0")).exists());
                        }
                        let reopened = read_statement(&node, &session, id, party)?;
                        assert_eq!(
                            reserve_nullifier(&node, &reopened).unwrap_err().to_string(),
                            "this public nullifier is already reserved"
                        );
                        let replay = run_arithmetic(&node, &session, party, &reopened).unwrap_err();
                        assert_eq!(
                            replay
                                .downcast_ref::<std::io::Error>()
                                .map(std::io::Error::kind),
                            Some(std::io::ErrorKind::AlreadyExists)
                        );
                        assert!(!session.join(format!("runtime-P{party}-0")).exists());
                        assert!(!session.join("qualified.sig").exists());
                        Ok(statement.digest)
                    };
                    launch().map_err(|e| e.to_string())
                })
            })
            .collect();
        tasks
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    for result in &results {
        assert!(result.is_ok(), "{result:?}");
    }
    assert!(results.windows(2).all(|pair| pair[0] == pair[1]));
    println!(
        "scenario={scenario} parties=4 outcome={} signatures=0",
        if conflict {
            "mpc-rejected"
        } else if replay {
            "second-session-rejected"
        } else {
            "arithmetic-only"
        }
    );
    Ok(())
}

#[test]
fn native_transition_rejects_swapped_tail_and_stale_policy() -> Result<()> {
    use novovm_protocol::private_nov::{PrivateNovOutputV1, PrivateNovPublicInputsV1};
    // Public shape vectors only. No credentials, proof generation or account.
    let tx = PrivateNovPublicInputsV1 {
        chain_id: 42,
        genesis: [1; 32],
        anchor_height: 8,
        anchor_block_hash: [2; 32],
        anchor_state_root: [3; 32],
        effect_contract: [4; 32],
        nullifiers: vec![[5; 32]],
        outputs: (6..=8)
            .map(|n| PrivateNovOutputV1 {
                note_commitment: [n; 32],
                recovery_ciphertext_digest: [n + 3; 32],
            })
            .collect(),
    };
    let mut rules = [9; 72];
    rules[..8].copy_from_slice(&tx.anchor_height.to_be_bytes());
    rules[8..40].copy_from_slice(&tx.effect_contract);
    let mut head = [1; rep4::HEADER];
    head[..8].copy_from_slice(&tx.chain_id.to_be_bytes());
    head[40..44].copy_from_slice(&rep4::PROFILE);
    head[CHAIN_BYTES..CHAIN_BYTES + 32].copy_from_slice(&tx.anchor_block_hash);
    head[CHAIN_BYTES + 32..PARENT_END].copy_from_slice(&tx.anchor_state_root);
    let pins = rep4::bind(
        &head,
        b"rejection-only",
        &[1; 96],
        &tx.nullifiers[0],
        &std::array::from_fn(|i| tx.outputs[i].note_commitment),
        &[[3; 32]; 4],
        &[[5; 32]; 4],
    );
    let mut pin = pins[0];
    check_transition(&pin, &rules, &tx)?;
    for index in [
        0,
        39,
        40,
        CHAIN_BYTES,
        PARENT_END - 1,
        EFFECT_END,
        NULLIFIER_END - 1,
        NULLIFIER_END,
        STATEMENT_SIZE - 1,
    ] {
        pin[index] ^= 1;
        assert!(check_transition(&pin, &rules, &tx).is_err());
        pin[index] ^= 1;
    }
    let mut swapped = tx.clone();
    swapped.outputs.swap(0, 2);
    assert!(check_transition(&pin, &rules, &swapped).is_err());
    rules[0] ^= 1;
    assert!(check_transition(&pin, &rules, &tx).is_err());
    rules[0] ^= 1;
    let mut binding = [0; REVIEW_BYTES];
    for body in [&b""[..], b"NVK13A01", b"NVNPAY01"] {
        binding[..32].copy_from_slice(&Sha256::digest(body));
        assert!(check_packet(&pin, &binding, &rules, body).is_err());
    }

    // Malformed signature vector only. No signer key, witness or account.
    use novovm_protocol::{private_nov::PrivateNovTransactionV1, private_nov_k13 as k13};
    let mut public = tx;
    let mut bodies = [[0u8; 137]; 3];
    for (i, body) in bodies.iter_mut().enumerate() {
        body[..8].copy_from_slice(b"NVNREC01");
        body[8] = i as u8;
        public.outputs[i].recovery_ciphertext_digest = Sha256::new()
            .chain_update(b"NOVOVM/private-recovery/v1\0")
            .chain_update(body)
            .finalize()
            .into();
    }
    let invalid = k13::Authorization {
        public_key: &[9; ml_dsa_65::PK_LEN],
        signature: &[0; ml_dsa_65::SIG_LEN],
        proof: &[0; k13::PROOF_BYTES],
    };
    let proof = invalid.encode();
    let msg = k13::statement(&public, rules[40..].try_into()?, invalid.public_key)?;
    let packet = PrivateNovTransactionV1 {
        public,
        recovery_ciphertexts: bodies.iter().map(|b| b.as_slice()).collect(),
        proof: &proof,
    }
    .encode(1024 * 1024)?;
    binding[..32].copy_from_slice(&Sha256::digest(&packet));
    binding[32..128].copy_from_slice(&msg);
    assert_eq!(
        check_packet(&pin, &binding, &rules, &packet)
            .unwrap_err()
            .to_string(),
        "invalid UCA32 one-time signature"
    );
    rules[71] ^= 1;
    assert_eq!(
        check_packet(&pin, &binding, &rules, &packet)
            .unwrap_err()
            .to_string(),
        "UCA32 reviewed statement mismatch"
    );
    Ok(())
}

#[test]
fn host_uses_only_the_selected_uca32_signature_context() {
    use novovm_protocol::private_nov_k13 as suite;
    assert_eq!(suite::RECIPIENT_BYTES, 32);
    let five = b"NOVOVM/asset/NOV-note-delegated-spend/k13-uca32-offline/v2".as_slice();
    let six = b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-SIX-V1".as_slice();
    if SIX {
        assert_eq!(suite::FRAME, b"AONK1306");
        assert_eq!(suite::MAX_PATH_DEPTH, 6);
        assert_eq!(suite::SPEND_CONTEXT, six);
        assert_ne!(suite::SPEND_CONTEXT, five);
    } else {
        assert_eq!(suite::FRAME, b"AONK1302");
        assert_eq!(suite::MAX_PATH_DEPTH, 5);
        assert_eq!(suite::SPEND_CONTEXT, five);
        assert_ne!(suite::SPEND_CONTEXT, six);
    }
    println!(
        "Rep4 UCA32 frame {} depth {}",
        std::str::from_utf8(suite::FRAME).unwrap(),
        suite::MAX_PATH_DEPTH
    );
}
