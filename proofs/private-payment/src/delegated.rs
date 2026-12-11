//! Anonymous, note-scoped authorization for the isolated inside/outside comparison.
//! An authenticated grant set must contain only commitments admitted by an
//! authorized controller. This module does not write or approve grants on chain.
use super::{member, verify_signature, Branch, Hash, Witness, MAX_WITNESS_BYTES};
use novovm_protocol::{
    private_nov::{PrivateNovFeePolicyV1, PrivateNovPublicInputsV1},
    uca_spend::{
        spend_key_ref_v1, AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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

#[derive(Serialize, Deserialize)]
pub struct GrantOpening {
    pub salt: Hash,
    pub path: Vec<Branch>,
}

#[derive(Serialize, Deserialize)]
pub struct DelegatedWitness {
    pub payment: Witness,
    pub key_ref: Hash,
    pub grants: Vec<GrantOpening>,
    pub signature_digest: Hash,
}

#[derive(Serialize, Deserialize)]
pub struct InsideWitness {
    pub delegated: DelegatedWitness,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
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

pub fn statement(digests: &[u8; 64], key_ref: &Hash) -> [u8; 96] {
    let mut message = [0; 96];
    message[..64].copy_from_slice(digests);
    message[64..].copy_from_slice(key_ref);
    message
}

impl DelegatedWitness {
    pub fn verify_relation(&self) -> Result<[u8; 96], &'static str> {
        if !self.payment.key.is_empty() || !self.payment.signature.is_empty() {
            return Err("unexpected controller signature material");
        }
        let (_, public, fee) = self.payment.relation(|intent, notes| {
            if self.grants.len() != notes.len() {
                return Err("grant count");
            }
            for (note, grant) in notes.iter().zip(&self.grants) {
                let key = grant_key(
                    intent,
                    &note.output.note_commitment,
                    &self.key_ref,
                    &grant.salt,
                )?;
                if !member(
                    self.payment.root,
                    &key,
                    &grant_value(intent, &key),
                    &grant.path,
                ) {
                    return Err("anonymous authorization missing at parent");
                }
            }
            Ok(())
        })?;
        Ok(statement(&super::journal(&public, &fee)?, &self.key_ref))
    }
}

#[repr(u8)]
pub enum SignaturePlacement {
    Inside = 1,
    Outside = 2,
}

pub fn receipt_journal(
    message: &[u8; 96],
    signature_digest: &Hash,
    placement: SignaturePlacement,
) -> [u8; 129] {
    let mut journal = [0; 129];
    journal[0] = placement as u8;
    journal[1..97].copy_from_slice(message);
    journal[97..].copy_from_slice(signature_digest);
    journal
}

pub fn signature_digest(signature: &[u8]) -> Hash {
    Sha256::digest(signature).into()
}

pub fn check_outside(bytes: &[u8]) -> Result<[u8; 129], &'static str> {
    let witness = decode::<DelegatedWitness>(bytes)?;
    Ok(receipt_journal(
        &witness.verify_relation()?,
        &witness.signature_digest,
        SignaturePlacement::Outside,
    ))
}

pub fn check_inside(bytes: &[u8]) -> Result<[u8; 129], &'static str> {
    let witness = decode::<InsideWitness>(bytes)?;
    let message = witness.delegated.verify_relation()?;
    let signature_digest = signature_digest(&witness.signature);
    if signature_digest != witness.delegated.signature_digest {
        return Err("signature digest mismatch");
    }
    verify_payment_signature(&message, &witness.public_key, &witness.signature)?;
    Ok(receipt_journal(
        &message,
        &signature_digest,
        SignaturePlacement::Inside,
    ))
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, &'static str> {
    if bytes.len() > MAX_WITNESS_BYTES {
        return Err("frame size");
    }
    let (witness, rest) = postcard::take_from_bytes(bytes).map_err(|_| "frame")?;
    if !rest.is_empty() {
        return Err("trailing data");
    }
    Ok(witness)
}

pub fn verify_payment_signature(
    message: &[u8; 96],
    public_key: &[u8],
    signature: &[u8],
) -> Result<(), &'static str> {
    let key = spend_key_ref_v1(public_key).map_err(|_| "invalid one-time key width")?;
    if key != message[64..] {
        return Err("one-time key reference mismatch");
    }
    verify_signature(public_key, signature, message, SPEND_CONTEXT)
}

pub fn public_statement(
    public: &PrivateNovPublicInputsV1,
    fee: &PrivateNovFeePolicyV1,
    public_key: &[u8],
) -> Result<[u8; 96], &'static str> {
    let key = spend_key_ref_v1(public_key).map_err(|_| "invalid one-time key width")?;
    Ok(statement(&super::journal(public, fee)?, &key))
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
