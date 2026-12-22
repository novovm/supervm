//! Anonymous, note-scoped authorization for the isolated inside/outside comparison.
//! An authenticated grant set must contain only commitments admitted by an
//! authorized controller. This module does not write or approve grants on chain.
use super::{member, verify_signature, Branch, Hash, Witness, MAX_WITNESS_BYTES};
use novovm_protocol::{
    private_nov::{PrivateNovFeePolicyV1, PrivateNovPublicInputsV1},
    uca_spend::spend_key_ref_v1,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use novovm_protocol::private_nov_b2::{
    grant_key, grant_value, used_key_slot, Authorization, APPROVAL_CONTEXT, SPEND_CONTEXT,
};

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
