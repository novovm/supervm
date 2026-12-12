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
                        run_arithmetic(&node, &session, party, &statement)?;
                        reserve_nullifier(&node, &statement)?;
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
    Ok(())
}
