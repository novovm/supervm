//! B2 controller payments. Legacy note grants are confined to fixed profiles.
use crate::uca_spend::{AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
use sha2::{Digest, Sha256};
type Hash = [u8; 32];
pub const MAX_PATH_DEPTH: u16 = 8;
pub const PROOF_BYTES: usize = 28_736;
/// K16 adds one IPA round with two compressed points.
pub const PATH8_PROOF_BYTES: usize = PROOF_BYTES + 2 * 32;

/// All three B2 paths share one public capacity. Each bit position can occur
/// at most once on a path through the 256-bit Patricia tree.
pub const ADAPTIVE_DEPTHS: [u16; 5] = [16, 32, 64, 128, 256];
pub const ADAPTIVE_MAX_DEPTH: u16 = 256;
pub const ADAPTIVE_FRAME: &[u8; 8] = b"AONB0004";
pub const ADAPTIVE_FAMILY: &[u8] =
    b"NOV/Halo2-B2/UCA32/Patricia-distinct-bits/IPA-Pasta/ML-DSA-65/external-controller/v1";

/// Count distinct branch positions reachable under the certified parent.
/// Neither a private path nor a receipt may select this tier.
pub fn capacity_for_branch_count(count: usize) -> Option<u16> {
    ADAPTIVE_DEPTHS
        .into_iter()
        .find(|&d| count <= usize::from(d))
}

pub fn is_adaptive_depth(depth: u16) -> bool {
    ADAPTIVE_DEPTHS.contains(&depth)
}

/// Each tier has a different VK, even when two tiers use the same IPA domain.
pub fn controller_domain_k(depth: u16) -> Option<u8> {
    match depth {
        16 => Some(16),
        32 => Some(17),
        64 => Some(18),
        128 | 256 => Some(19),
        _ => None,
    }
}

pub fn proof_bytes_for_depth(depth: u16) -> Option<usize> {
    match depth {
        5 => Some(PROOF_BYTES),
        MAX_PATH_DEPTH => Some(PATH8_PROOF_BYTES),
        _ => controller_domain_k(depth).map(|k| PROOF_BYTES + usize::from(k - 15) * 64),
    }
}

/// Structural check only. Verification requires the exact certified tier.
pub fn valid_receipt_width(bytes: usize) -> bool {
    matches!(bytes, PROOF_BYTES | PATH8_PROOF_BYTES)
        || ADAPTIVE_DEPTHS
            .iter()
            .any(|&d| proof_bytes_for_depth(d) == Some(bytes))
}

#[test]
fn b2_public_capacity_covers_every_branch_count_and_binds_width() {
    for n in 0..=256 {
        let d = capacity_for_branch_count(n).unwrap();
        assert_eq!(usize::from(d), n.next_power_of_two().max(16));
        assert!(is_adaptive_depth(d));
    }
    assert_eq!(capacity_for_branch_count(257), None);
    assert_eq!(capacity_for_branch_count(usize::MAX), None);
    for d in [5, 8, 9, 15, 17, 255, 257] {
        assert!(!is_adaptive_depth(d));
    }
    for (d, bytes) in ADAPTIVE_DEPTHS
        .into_iter()
        .zip([28_800, 28_864, 28_928, 28_992, 28_992])
    {
        assert_eq!(proof_bytes_for_depth(d), Some(bytes));
        assert!(valid_receipt_width(bytes));
        assert!(!valid_receipt_width(bytes + 1));
    }
    assert_eq!(proof_bytes_for_depth(9), None);
    assert_eq!(proof_bytes_for_depth(8), proof_bytes_for_depth(16));
    assert_ne!(envelope_for_depth(8), envelope_for_depth(16));
    assert!(!valid_receipt_width(60_928));
}
/// The active asset controller signs the payment, policy and its own key reference.
pub const PAYMENT_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-controller-payment/v1";
pub const SPEND_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-note-delegated-spend/v1";
pub const APPROVAL_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-approve-delegation/v1";
pub const ENVELOPE: &[u8] = b"NVXAUTH1";
pub const CONTROLLER_ENVELOPE: &[u8] = b"NVXAUTH2";

/// K16 is shared by two different circuits. Length alone never identifies authority.
pub fn envelope_for_depth(depth: u16) -> Option<&'static [u8]> {
    match depth {
        5 | MAX_PATH_DEPTH => Some(ENVELOPE),
        d if is_adaptive_depth(d) => Some(CONTROLLER_ENVELOPE),
        _ => None,
    }
}

pub const GRANT_PREFIX: &[u8] = b"novovm/asset/private-note-delegation/v1/";
pub const USED_PREFIX: &[u8] = b"novovm/asset/private-spend-key-used/v1/";

pub fn used_key_slot(chain_id: u64, genesis: &Hash, key_ref: &Hash) -> Vec<u8> {
    [USED_PREFIX, &chain_id.to_be_bytes(), genesis, key_ref].concat()
}

/// Salt prevents a public scan from linking a revealed one-time key or guessed
/// note to a previously published grant. It must be fresh secret randomness.
pub fn grant_key(
    intent: &AssetSpendIntentV3,
    note: &Hash,
    one_time: &Hash,
    salt: &Hash,
) -> Result<Vec<u8>, &'static str> {
    if *salt == [0; 32] || *one_time == [0; 32] || *one_time == intent.spend_key_ref {
        return Err("invalid anonymous authorization");
    }
    let commitment: Hash = Sha256::new()
        .chain_update(b"NOVOVM/asset/NOV-note-delegation/v1\0")
        .chain_update(intent.chain_id.to_be_bytes())
        .chain_update(intent.genesis)
        .chain_update([intent.payer.len().try_into().map_err(|_| "payer width")?])
        .chain_update(&intent.payer)
        .chain_update(intent.authorization_epoch.to_be_bytes())
        .chain_update(intent.spend_key_ref)
        .chain_update(note)
        .chain_update(one_time)
        .chain_update(salt)
        .finalize()
        .into();
    Ok([GRANT_PREFIX, &commitment].concat())
}

/// Grant admission derives this value from its authenticated issuer. A
/// different controller cannot insert a usable grant under a copied key.
pub fn grant_value(intent: &AssetSpendIntentV3, key: &[u8]) -> Hash {
    issuer_value(
        intent.chain_id,
        &intent.genesis,
        &intent.payer,
        intent.authorization_epoch,
        &intent.spend_key_ref,
        key,
    )
}

fn issuer_value(
    chain: u64,
    genesis: &Hash,
    payer: &[u8],
    epoch: u64,
    controller: &Hash,
    key: &[u8],
) -> Hash {
    Sha256::new()
        .chain_update(b"NOVOVM/asset/NOV-note-grant-issuer/v1\0")
        .chain_update(chain.to_be_bytes())
        .chain_update(genesis)
        .chain_update((payer.len() as u64).to_be_bytes())
        .chain_update(payer)
        .chain_update(epoch.to_be_bytes())
        .chain_update(controller)
        .chain_update(key)
        .finalize()
        .into()
}

/// A note delegation, not approval of an amount or a payment. Neither the
/// note identifier, opening salt nor the delegated key is sent to the issuer registry.
pub struct NoteGrant {
    pub payer: Hash,
    pub epoch: u64,
    pub commitment: Hash,
    pub controller: [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: [u8; MLDSA65_SIGNATURE_BYTES],
}

impl NoteGrant {
    const TAG: &'static [u8; 8] = b"NVNGRN01";
    pub const WIRE_BYTES: usize =
        8 + 8 + 32 + 32 + 8 + 32 + MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES;

    pub fn tagged(raw: &[u8]) -> bool {
        raw.starts_with(Self::TAG)
    }

    pub fn encode(&self, chain: u64, genesis: &Hash) -> Result<Vec<u8>, &'static str> {
        self.issuer_message(chain, genesis)?;
        Ok([
            Self::TAG.as_slice(),
            &chain.to_be_bytes(),
            genesis,
            &self.payer,
            &self.epoch.to_be_bytes(),
            &self.commitment,
            &self.controller,
            &self.signature,
        ]
        .concat())
    }

    pub fn decode(raw: &[u8], chain: u64, genesis: &Hash) -> Result<Self, &'static str> {
        if raw.len() != Self::WIRE_BYTES
            || !Self::tagged(raw)
            || raw[8..16] != chain.to_be_bytes()
            || raw[16..48] != *genesis
        {
            return Err("B2 grant length, tag or domain");
        }
        let grant = Self {
            payer: raw[48..80].try_into().unwrap(),
            epoch: u64::from_be_bytes(raw[80..88].try_into().unwrap()),
            commitment: raw[88..120].try_into().unwrap(),
            controller: raw[120..120 + MLDSA65_PUBLIC_KEY_BYTES].try_into().unwrap(),
            signature: raw[120 + MLDSA65_PUBLIC_KEY_BYTES..].try_into().unwrap(),
        };
        grant.issuer_message(chain, genesis)?;
        Ok(grant)
    }

    pub fn key(&self) -> Vec<u8> {
        [GRANT_PREFIX, &self.commitment].concat()
    }
    pub fn issuer_message(&self, chain: u64, genesis: &Hash) -> Result<Hash, &'static str> {
        if self.payer == [0; 32]
            || self.epoch == 0
            || self.commitment == [0; 32]
            || chain == 0
            || *genesis == [0; 32]
        {
            return Err("invalid B2 issuer");
        }
        let controller = crate::uca_spend::spend_key_ref_v1(&self.controller)
            .map_err(|_| "invalid controller")?;
        Ok(issuer_value(
            chain,
            genesis,
            &self.payer,
            self.epoch,
            &controller,
            &self.key(),
        ))
    }
}

pub struct Authorization<'a> {
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    pub receipt: &'a [u8],
}

impl<'a> Authorization<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, &'static str> {
        let bytes = bytes
            .strip_prefix(CONTROLLER_ENVELOPE)
            .or_else(|| bytes.strip_prefix(ENVELOPE))
            .ok_or("authorization envelope")?;
        let (public_key, rest) = bytes
            .split_at_checked(MLDSA65_PUBLIC_KEY_BYTES)
            .ok_or("public key")?;
        let (signature, receipt) = rest
            .split_at_checked(MLDSA65_SIGNATURE_BYTES)
            .ok_or("signature")?;
        if receipt.is_empty() {
            return Err("missing proof");
        }
        Ok(Self {
            public_key,
            signature,
            receipt,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        self.encode_with(ENVELOPE)
    }

    pub fn encode_controller(&self) -> Result<Vec<u8>, &'static str> {
        self.encode_with(CONTROLLER_ENVELOPE)
    }

    fn encode_with(&self, tag: &[u8]) -> Result<Vec<u8>, &'static str> {
        if self.public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.signature.len() != MLDSA65_SIGNATURE_BYTES
            || self.receipt.is_empty()
        {
            return Err("invalid authorization envelope");
        }
        Ok([tag, self.public_key, self.signature, self.receipt].concat())
    }
}

#[test]
fn b2_grant_matches_private_opening_and_separates_issuers() {
    use crate::uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, NATIVE_NOV_ASSET};
    let controller = [3; MLDSA65_PUBLIC_KEY_BYTES];
    let intent = AssetSpendIntentV3 {
        authority: AssetSpendAuthorityV3::Controller,
        chain_id: 97,
        genesis: [1; 32],
        payer: vec![2; 32],
        authorization_epoch: 1,
        spend_key_ref: spend_key_ref_v1(&controller).unwrap(),
        recipient: vec![4; 32],
        asset: NATIVE_NOV_ASSET,
        amount: 1,
        max_fee: 1,
        nonce: 0,
        not_before_height: 1,
        expires_at_height: 2,
        authority_update: None,
        recipient_creation: None,
    };
    let key = grant_key(&intent, &[5; 32], &[6; 32], &[7; 32]).unwrap();
    let value = grant_value(&intent, &key);
    let mut grant = NoteGrant {
        payer: [2; 32],
        epoch: 1,
        commitment: key[GRANT_PREFIX.len()..].try_into().unwrap(),
        controller,
        signature: [0; MLDSA65_SIGNATURE_BYTES],
    };
    assert_eq!(grant.key(), key);
    assert_eq!(grant.issuer_message(97, &intent.genesis), Ok(value));
    assert_ne!(grant.issuer_message(98, &intent.genesis), Ok(value));
    assert_ne!(grant.issuer_message(97, &[8; 32]), Ok(value));
    let raw = grant.encode(97, &intent.genesis).unwrap();
    let decoded = NoteGrant::decode(&raw, 97, &intent.genesis).unwrap();
    assert_eq!(decoded.encode(97, &intent.genesis).unwrap(), raw);
    assert!(NoteGrant::decode(&raw, 98, &intent.genesis).is_err());
    assert!(NoteGrant::decode(&raw, 97, &[9; 32]).is_err());
    assert!(NoteGrant::decode(&raw[1..], 97, &intent.genesis).is_err());
    assert!(NoteGrant::decode(&[raw, vec![0]].concat(), 97, &intent.genesis).is_err());
    grant.epoch += 1;
    assert_ne!(grant.issuer_message(97, &intent.genesis), Ok(value));
    grant.epoch = 1;
    grant.controller[0] ^= 1;
    assert_ne!(grant.issuer_message(97, &intent.genesis), Ok(value));
    assert!(crate::private_nov::is_private_nov_state_key(&key));
    assert!(crate::private_nov::is_private_nov_state_key(
        &used_key_slot(97, &intent.genesis, &[6; 32])
    ));
}
