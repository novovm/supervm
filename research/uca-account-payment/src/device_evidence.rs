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
        self.0.execute(
            "INSERT INTO device_challenges(nonce, claim, expires) VALUES (?1, ?2, ?3)",
            rusqlite::params![claim.challenge, claim.digest(), expires],
        )?;
        Ok(claim)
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
