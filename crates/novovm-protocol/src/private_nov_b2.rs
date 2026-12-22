//! Shared encoding of B2 note delegation. Grant values must be derived from
//! the authenticated issuer, never supplied by the party requesting the write.
use crate::uca_spend::{AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
use sha2::{Digest, Sha256};
type Hash = [u8; 32];
pub const PROOF_BYTES: usize = 28_736;
pub const SPEND_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-note-delegated-spend/v1";
pub const APPROVAL_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-approve-delegation/v1";
const ENVELOPE: &[u8] = b"NVXAUTH1";

pub fn used_key_slot(chain_id: u64, genesis: &Hash, key_ref: &Hash) -> Vec<u8> {
    [
        b"novovm/asset/private-spend-key-used/v1/".as_slice(),
        &chain_id.to_be_bytes(),
        genesis,
        key_ref,
    ]
    .concat()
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
    Ok([
        b"novovm/asset/private-note-delegation/v1/".as_slice(),
        &commitment,
    ]
    .concat())
}

/// Grant admission derives this value from its authenticated issuer. A
/// different controller cannot insert a usable grant under a copied key.
pub fn grant_value(intent: &AssetSpendIntentV3, key: &[u8]) -> Hash {
    Sha256::new()
        .chain_update(b"NOVOVM/asset/NOV-note-grant-issuer/v1\0")
        .chain_update(intent.chain_id.to_be_bytes())
        .chain_update(intent.genesis)
        .chain_update((intent.payer.len() as u64).to_be_bytes())
        .chain_update(&intent.payer)
        .chain_update(intent.authorization_epoch.to_be_bytes())
        .chain_update(intent.spend_key_ref)
        .chain_update(key)
        .finalize()
        .into()
}

pub struct Authorization<'a> {
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    pub receipt: &'a [u8],
}

impl<'a> Authorization<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, &'static str> {
        let bytes = bytes
            .strip_prefix(ENVELOPE)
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
        if self.public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.signature.len() != MLDSA65_SIGNATURE_BYTES
            || self.receipt.is_empty()
        {
            return Err("invalid authorization envelope");
        }
        Ok([ENVELOPE, self.public_key, self.signature, self.receipt].concat())
    }
}
