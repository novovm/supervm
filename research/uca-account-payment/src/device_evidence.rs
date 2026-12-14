//! Offline signed software-claim envelope. Authorization and freshness are caller inputs.
use fips204::{
    ml_dsa_65,
    traits::{KeyGen, SerDes, Signer, Verifier},
};
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"NOV/research/device-software-claim/v2";

#[derive(Clone, Copy)]
struct Claim {
    chain: [u8; 32],
    parent: [u8; 32],
    credential: [u8; 32],
    audience: [u8; 32],
    challenge: [u8; 32],
    task: [u8; 32],
    manifest: [u8; 32],
    epoch: u64,
    purpose: u32,
    protocol: u32,
}

impl Claim {
    fn digest(self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(DOMAIN);
        for word in [
            self.chain,
            self.parent,
            self.credential,
            self.audience,
            self.challenge,
            self.task,
            self.manifest,
        ] {
            h.update(word);
        }
        h.update(self.epoch.to_be_bytes());
        h.update(self.purpose.to_be_bytes());
        h.update(self.protocol.to_be_bytes());
        h.finalize().into()
    }
}

fn verify_claim(
    expected: Claim,
    authorized: Option<&ml_dsa_65::PublicKey>,
    signature: &[u8; ml_dsa_65::SIG_LEN],
) -> bool {
    authorized.is_some_and(|key| key.verify(&expected.digest(), signature, DOMAIN))
}

#[test]
fn signed_claim_is_bound_to_finalized_context_and_current_device() {
    let (key, secret) = ml_dsa_65::KG::keygen_from_seed(&[7; 32]);
    let (replacement, _) = ml_dsa_65::KG::keygen_from_seed(&[8; 32]);
    let claim = Claim {
        chain: [1; 32],
        parent: [2; 32],
        credential: [3; 32],
        audience: [4; 32],
        challenge: [5; 32],
        task: [7; 32],
        manifest: [6; 32],
        epoch: 1,
        purpose: 2,
        protocol: 3,
    };
    let signature = secret
        .try_sign_with_seed(&[9; 32], &claim.digest(), DOMAIN)
        .unwrap();
    let key = ml_dsa_65::PublicKey::try_from_bytes(key.into_bytes()).unwrap();
    assert!(verify_claim(claim, Some(&key), &signature));
    assert!(!verify_claim(claim, None, &signature));
    assert!(!verify_claim(claim, Some(&replacement), &signature));
    for changed in [
        Claim {
            chain: [0; 32],
            ..claim
        },
        Claim {
            parent: [0; 32],
            ..claim
        },
        Claim {
            credential: [0; 32],
            ..claim
        },
        Claim {
            audience: [0; 32],
            ..claim
        },
        Claim {
            challenge: [0; 32],
            ..claim
        },
        Claim {
            manifest: [0; 32],
            ..claim
        },
        Claim { epoch: 2, ..claim },
        Claim {
            purpose: 3,
            ..claim
        },
        Claim {
            protocol: 4,
            ..claim
        },
    ] {
        assert!(!verify_claim(changed, Some(&key), &signature));
    }
}

// Local, durable verifier state. The caller supplies a trusted time and the
// current authorization and release policy before consuming a challenge.
struct Challenges(rusqlite::Connection);

impl Challenges {
    fn open(path: &std::path::Path) -> rusqlite::Result<Self> {
        let db = rusqlite::Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS device_challenges (
                nonce BLOB PRIMARY KEY, claim BLOB NOT NULL,
                expires INTEGER NOT NULL, consumed INTEGER NOT NULL DEFAULT 0
            )",
        )?;
        Ok(Self(db))
    }

    fn issue(&self, mut claim: Claim, now: i64, expires: i64) -> crate::account::Result<Claim> {
        if expires <= now {
            return Err("invalid challenge deadline".into());
        }
        getrandom::getrandom(&mut claim.challenge).map_err(|_| "challenge RNG unavailable")?;
        self.record_issued(claim, expires)?;
        Ok(claim)
    }

    fn record_issued(&self, claim: Claim, expires: i64) -> rusqlite::Result<()> {
        self.0.execute(
            "INSERT INTO device_challenges(nonce, claim, expires) VALUES (?1, ?2, ?3)",
            rusqlite::params![claim.challenge, claim.digest(), expires],
        )?;
        Ok(())
    }

    fn consume(
        &self,
        claim: Claim,
        now: i64,
        key: Option<&ml_dsa_65::PublicKey>,
        signature: &[u8; ml_dsa_65::SIG_LEN],
    ) -> rusqlite::Result<bool> {
        if !verify_claim(claim, key, signature) {
            return Ok(false);
        }
        Ok(self.0.execute(
            "UPDATE device_challenges SET consumed = 1
             WHERE nonce = ?1 AND claim = ?2 AND expires > ?3 AND consumed = 0",
            rusqlite::params![claim.challenge, claim.digest(), now],
        )? == 1)
    }
}

#[test]
fn challenge_survives_restart_and_accepts_one_concurrent_submission() {
    let mut suffix = [0u8; 16];
    getrandom::getrandom(&mut suffix).unwrap();
    let path = std::env::temp_dir().join(format!(
        "nov-device-{:032x}.sqlite",
        u128::from_be_bytes(suffix)
    ));
    let (key, secret) = ml_dsa_65::KG::keygen_from_seed(&[7; 32]);
    let template = Claim {
        chain: [1; 32],
        parent: [2; 32],
        credential: [3; 32],
        audience: [4; 32],
        challenge: [0; 32],
        manifest: [6; 32],
        task: [7; 32],
        epoch: 1,
        purpose: 2,
        protocol: 3,
    };
    let db = Challenges::open(&path).unwrap();
    let claim = db.issue(template, 10, 20).unwrap();
    let stale = db.issue(template, 10, 11).unwrap();
    let sign = |c: Claim| {
        secret
            .try_sign_with_seed(&[9; 32], &c.digest(), DOMAIN)
            .unwrap()
    };
    let sig = sign(claim);
    let collision = Claim {
        credential: [42; 32],
        ..claim
    };
    assert!(db.record_issued(collision, 99).is_err());
    assert!(
        !db.consume(collision, 11, Some(&key), &sign(collision))
            .unwrap()
    );
    let foreign = Claim {
        chain: [99; 32],
        ..claim
    };
    assert_ne!(consumption_id(foreign), consumption_id(claim));
    assert!(!db.consume(foreign, 11, Some(&key), &sign(foreign)).unwrap());
    let other_task = Claim {
        task: [8; 32],
        ..claim
    };
    assert!(
        !db.consume(other_task, 11, Some(&key), &sign(other_task))
            .unwrap()
    );
    assert!(!db.consume(stale, 11, Some(&key), &sign(stale)).unwrap());
    drop(db);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let submit = || {
            let db = Challenges::open(&path).unwrap();
            barrier.wait();
            db.consume(claim, 12, Some(&key), &sig).unwrap()
        };
        let a = scope.spawn(submit);
        let b = scope.spawn(submit);
        assert_ne!(a.join().unwrap(), b.join().unwrap());
    });
    let db = Challenges::open(&path).unwrap();
    assert!(!db.consume(claim, 13, Some(&key), &sig).unwrap());
    drop(db);
    std::fs::remove_file(path).unwrap();
}

/// Publish only this identifier. A verifier-generated random challenge is
/// required. Task and credential are bound by the signed claim.
fn consumption_id(claim: Claim) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"NOV/research/device-consumption/v2");
    hash.update(claim.chain);
    hash.update(claim.audience);
    hash.update(claim.challenge);
    hash.update(claim.purpose.to_be_bytes());
    hash.update(claim.protocol.to_be_bytes());
    hash.finalize().into()
}

/// Test model for ordered, already authenticated finality input.
struct FinalizedConsumption(rusqlite::Connection);

impl FinalizedConsumption {
    fn open(path: &std::path::Path) -> rusqlite::Result<Self> {
        let db = rusqlite::Connection::open(path)?;
        db.execute_batch(
            "PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS finalized_tip (
                singleton INTEGER PRIMARY KEY CHECK(singleton=0),
                height INTEGER NOT NULL, root BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS finalized_consumption (id BLOB PRIMARY KEY)",
        )?;
        Ok(Self(db))
    }

    fn apply(
        &mut self,
        height: i64,
        parent: [u8; 32],
        root: [u8; 32],
        ids: &[[u8; 32]],
    ) -> rusqlite::Result<bool> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.execute(
            "UPDATE finalized_tip SET height=?1, root=?2
            WHERE singleton=0 AND height=?1-1 AND root=?3",
            rusqlite::params![height, root, parent],
        )? != 1
        {
            return Ok(false);
        }
        for id in ids {
            if tx.execute(
                "INSERT INTO finalized_consumption VALUES (?1)
                ON CONFLICT(id) DO NOTHING",
                [id],
            )? != 1
            {
                return Ok(false);
            }
        }
        tx.commit()?;
        Ok(true)
    }
}

#[test]
fn separate_replicas_reject_finalized_replay_and_conflicting_parent() {
    let mut suffix = [0u8; 16];
    getrandom::getrandom(&mut suffix).unwrap();
    let prefix = format!("nov-finality-{:032x}", u128::from_be_bytes(suffix));
    let paths = ["a", "b"].map(|name| std::env::temp_dir().join(format!("{prefix}-{name}.sqlite")));
    let claim = Claim {
        chain: [1; 32],
        parent: [2; 32],
        credential: [3; 32],
        audience: [4; 32],
        challenge: [5; 32],
        manifest: [6; 32],
        task: [7; 32],
        epoch: 1,
        purpose: 2,
        protocol: 3,
    };
    let id = consumption_id(claim);
    assert_eq!(
        id,
        consumption_id(Claim {
            credential: [42; 32],
            task: [43; 32],
            ..claim
        })
    );
    assert_ne!(
        id,
        consumption_id(Claim {
            audience: [42; 32],
            ..claim
        })
    );
    assert_ne!(
        id,
        consumption_id(Claim {
            protocol: 42,
            ..claim
        })
    );
    let fresh = consumption_id(Claim {
        challenge: [8; 32],
        ..claim
    });
    assert_ne!(id, fresh);
    let mut a = FinalizedConsumption::open(&paths[0]).unwrap();
    let mut b = FinalizedConsumption::open(&paths[1]).unwrap();
    for replica in [&mut a, &mut b] {
        replica
            .0
            .execute("INSERT INTO finalized_tip VALUES (0, 1, ?1)", [[2u8; 32]])
            .unwrap();
        assert!(replica.apply(2, [2; 32], [3; 32], &[id]).unwrap());
    }
    drop(b);
    let mut b = FinalizedConsumption::open(&paths[1]).unwrap();
    for replica in [&mut a, &mut b] {
        assert!(!replica.apply(3, [2; 32], [4; 32], &[fresh]).unwrap());
        assert!(!replica.apply(3, [3; 32], [4; 32], &[fresh, id]).unwrap());
        assert!(replica.apply(3, [3; 32], [5; 32], &[fresh]).unwrap());
    }
    drop((a, b));
    for path in paths {
        std::fs::remove_file(path).unwrap();
    }
}

// Test snapshot resolved independently of the submitted claim.
struct FinalizedDevice<'a> {
    chain: [u8; 32],
    root: [u8; 32],
    height: u64,
    credential: [u8; 32],
    epoch: u64,
    purpose: u32,
    key: Option<&'a ml_dsa_65::PublicKey>,
}

impl FinalizedDevice<'_> {
    fn verify(
        &self,
        claim: Claim,
        issued: Claim,
        expires: u64,
        signature: &[u8; ml_dsa_65::SIG_LEN],
    ) -> bool {
        claim.digest() == issued.digest()
            && claim.chain == self.chain
            && claim.parent == self.root
            && claim.credential == self.credential
            && claim.epoch == self.epoch
            && claim.purpose == self.purpose
            && self.height < expires
            && verify_claim(claim, self.key, signature)
    }
}

#[test]
fn finalized_authorization_model_rejects_revocation_rotation_and_expiry() {
    let (old_key, old_secret) = ml_dsa_65::KG::keygen_from_seed(&[10; 32]);
    let (new_key, new_secret) = ml_dsa_65::KG::keygen_from_seed(&[11; 32]);
    let initial = Claim {
        chain: [1; 32],
        parent: [2; 32],
        credential: [3; 32],
        audience: [4; 32],
        challenge: [5; 32],
        manifest: [6; 32],
        task: [7; 32],
        epoch: 1,
        purpose: 2,
        protocol: 3,
    };
    let mut state = FinalizedDevice {
        chain: initial.chain,
        root: initial.parent,
        height: 10,
        credential: initial.credential,
        epoch: 1,
        purpose: initial.purpose,
        key: Some(&old_key),
    };
    let initial_sig = old_secret
        .try_sign_with_seed(&[9; 32], &initial.digest(), DOMAIN)
        .unwrap();
    assert!(state.verify(initial, initial, 12, &initial_sig));
    let chat = Claim {
        purpose: 3,
        challenge: [55; 32],
        ..initial
    };
    let (chat_key, chat_secret) = ml_dsa_65::KG::keygen_from_seed(&[12; 32]);
    let chat_signature = chat_secret
        .try_sign_with_seed(&[9; 32], &chat.digest(), DOMAIN)
        .unwrap();
    let chat_state = FinalizedDevice {
        purpose: chat.purpose,
        key: Some(&chat_key),
        ..state
    };
    assert!(!state.verify(chat, chat, 12, &chat_signature));
    let mut consumed = std::collections::HashSet::new();
    // One candidate block, two orders. Only the execution overlay is
    // modified here. The durable finality index is a separate test.
    for revoke_first in [false, true] {
        consumed.clear();
        state.key = Some(&old_key);
        if revoke_first {
            state.key = None;
        }
        if state.verify(initial, initial, 12, &initial_sig) {
            assert!(consumed.insert(consumption_id(initial)));
        }
        state.key = None;
        assert_eq!(consumed.contains(&consumption_id(initial)), !revoke_first);
        assert!(!state.verify(initial, initial, 12, &initial_sig));
        assert!(chat_state.verify(chat, chat, 12, &chat_signature));
    }
    state.root = [12; 32];
    state.epoch = 2;
    state.key = Some(&new_key);
    let refreshed = Claim {
        parent: state.root,
        epoch: state.epoch,
        challenge: [13; 32],
        ..initial
    };
    let refreshed_sig = new_secret
        .try_sign_with_seed(&[9; 32], &refreshed.digest(), DOMAIN)
        .unwrap();
    assert!(!state.verify(initial, initial, 12, &initial_sig));
    assert!(!state.verify(refreshed, initial, 12, &refreshed_sig));
    assert!(state.verify(refreshed, refreshed, 12, &refreshed_sig));
    state.height = 12;
    assert!(!state.verify(refreshed, refreshed, 12, &refreshed_sig));
}
