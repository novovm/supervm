//! One owner release per rule transition. The changing block parent belongs
//! to consensus, never to the technical director's offline signature.
use crate::nov_network;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseTarget {
    pub manifest_sha256: [u8; 32],
    pub node_sha256: [u8; 32],
    pub aoem_sha256: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkUpgrade {
    pub previous: u32,
    pub next: u32,
    pub rules_sha256: [u8; 32],
    pub windows: ReleaseTarget,
    pub linux: ReleaseTarget,
}

impl NetworkUpgrade {
    /// All fields are fixed width. Platform order is part of the signed format.
    pub fn signing_bytes(&self, director: &[u8; 32]) -> Option<Vec<u8>> {
        if self.previous == 0
            || self.next <= self.previous
            || *director == [0; 32]
            || self.rules_sha256 == [0; 32]
            || self.windows == self.linux
        {
            return None;
        }
        let mut out = b"NOVOVM/technical-director/upgrade/v1\0".to_vec();
        out.extend(nov_network::CHAIN_ID.to_be_bytes());
        out.extend(nov_network::GENESIS);
        out.extend(nov_network::PROTOCOL);
        out.extend(nov_network::TECHNICAL_DIRECTOR_UCA.as_bytes());
        out.push(0);
        out.extend(director);
        out.extend(self.previous.to_be_bytes());
        out.extend(self.next.to_be_bytes());
        out.extend(self.rules_sha256);
        for platform in [&self.windows, &self.linux] {
            for pin in [
                platform.manifest_sha256,
                platform.node_sha256,
                platform.aoem_sha256,
            ] {
                if pin == [0; 32] {
                    return None;
                }
                out.extend(pin);
            }
        }
        Some(out)
    }

    pub fn digest(&self, director: &[u8; 32]) -> Option<[u8; 32]> {
        Some(Sha256::digest(self.signing_bytes(director)?).into())
    }
}

#[test]
fn director_upgrade_binds_both_platforms_and_issuer() {
    let target = |v| ReleaseTarget {
        manifest_sha256: [v; 32],
        node_sha256: [v + 1; 32],
        aoem_sha256: [v + 2; 32],
    };
    let mut plan = NetworkUpgrade {
        previous: 16,
        next: 17,
        rules_sha256: [31; 32],
        windows: target(1),
        linux: target(4),
    };
    let issuer = [11; 32];
    let pin = plan.digest(&issuer).unwrap();
    assert_ne!(plan.digest(&[12; 32]), Some(pin));
    assert!(plan.digest(&[0; 32]).is_none());
    std::mem::swap(&mut plan.windows, &mut plan.linux);
    assert_ne!(plan.digest(&issuer), Some(pin));
    std::mem::swap(&mut plan.windows, &mut plan.linux);
    plan.windows.aoem_sha256[0] ^= 1;
    assert_ne!(plan.digest(&issuer), Some(pin));
    plan.linux.node_sha256 = [0; 32];
    assert!(plan.digest(&issuer).is_none());
    plan.linux = target(4);
    plan.next = plan.previous;
    assert!(plan.digest(&issuer).is_none());
}
