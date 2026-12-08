//! Offline signed software-claim envelope. Authorization and freshness are caller inputs.
use fips204::{
    ml_dsa_65,
    traits::{KeyGen, SerDes, Signer, Verifier},
};
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"NOV/research/device-software-claim/v1";

#[derive(Clone, Copy)]
struct Claim {
    chain: [u8; 32],
    parent: [u8; 32],
    credential: [u8; 32],
    audience: [u8; 32],
    challenge: [u8; 32],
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
