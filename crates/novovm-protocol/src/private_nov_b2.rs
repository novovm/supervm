//! Public statement and anonymous authorization commitment for NOV B2.
use crate::{
    private_nov::PrivateNovPublicInputsV1,
    uca_spend::{
        spend_key_ref_v1, AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES,
    },
};
use sha2::{Digest, Sha256};

mod grant;
pub use grant::{GrantIntent, SignedGrant, GRANT_CONTEXT};

pub const SPEND_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-note-delegated-spend/v1";
pub const PROOF_BYTES: usize = 28_736;
pub const PUBLIC_BYTES: usize = 368;
pub const MAX_PATH_DEPTH: u16 = 5;
const ENVELOPE: &[u8; 8] = b"NVXAUTH1";
type Result<T> = std::result::Result<T, NovB2Error>;

#[derive(Debug, thiserror::Error)]
pub enum NovB2Error {
    #[error("invalid NOV B2 authorization envelope")]
    Envelope,
    #[error("unsupported NOV B2 public shape")]
    Shape,
    #[error("invalid NOV B2 anonymous authorization")]
    Grant,
    #[error("invalid NOV B2 payment inputs")]
    Payment,
    #[error("invalid NOV B2 one-time public key")]
    Key,
}

pub enum PrivateNovRow<'a> {
    Payment(crate::private_nov::PrivateNovTransactionV1<'a>),
    Grant(SignedGrant<'a>),
}

impl<'a> PrivateNovRow<'a> {
    pub fn has_wire_tag(bytes: &[u8]) -> bool {
        crate::private_nov::PrivateNovTransactionV1::has_wire_tag(bytes)
            || SignedGrant::has_wire_tag(bytes)
    }

    pub fn decode(bytes: &'a [u8], max_bytes: usize) -> Result<Self> {
        if SignedGrant::has_wire_tag(bytes) {
            SignedGrant::decode(bytes, max_bytes).map(Self::Grant)
        } else {
            crate::private_nov::PrivateNovTransactionV1::decode(bytes, max_bytes)
                .map(Self::Payment)
                .map_err(|_| NovB2Error::Payment)
        }
    }

    pub fn domain(&self) -> (u64, [u8; 32]) {
        match self {
            Self::Payment(row) => (row.public.chain_id, row.public.genesis),
            Self::Grant(row) => (row.intent.chain_id, row.intent.genesis),
        }
    }

    pub fn receipt_digest(&self) -> Result<[u8; 32]> {
        match self {
            Self::Payment(row) => row.public.digest().map_err(|_| NovB2Error::Payment),
            Self::Grant(row) => Ok(Sha256::digest(row.intent.signing_bytes()?).into()),
        }
    }
}

pub fn statement(
    public: &PrivateNovPublicInputsV1,
    fee_digest: &[u8; 32],
    key: &[u8],
) -> Result<[u8; 96]> {
    let mut result = [0; 96];
    result[..32].copy_from_slice(&public.digest().map_err(|_| NovB2Error::Payment)?);
    result[32..64].copy_from_slice(fee_digest);
    result[64..].copy_from_slice(&spend_key_ref_v1(key).map_err(|_| NovB2Error::Key)?);
    Ok(result)
}

pub fn public_bytes(public: &PrivateNovPublicInputsV1) -> Result<[u8; PUBLIC_BYTES]> {
    if public.nullifiers.len() != 1 || public.outputs.len() != 3 {
        return Err(NovB2Error::Shape);
    }
    let mut bytes = Vec::with_capacity(PUBLIC_BYTES);
    bytes.extend(public.chain_id.to_be_bytes());
    bytes.extend(public.genesis);
    bytes.extend(public.anchor_height.to_be_bytes());
    bytes.extend(public.anchor_block_hash);
    bytes.extend(public.anchor_state_root);
    bytes.extend(public.effect_contract);
    bytes.extend(public.nullifiers[0]);
    for output in &public.outputs {
        bytes.extend(output.note_commitment);
        bytes.extend(output.recovery_ciphertext_digest);
    }
    Ok(bytes.try_into().expect("fixed NOV B2 public width"))
}

pub struct Authorization<'a> {
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
    pub proof: &'a [u8; PROOF_BYTES],
}

impl<'a> Authorization<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self> {
        let bytes = bytes.strip_prefix(ENVELOPE).ok_or(NovB2Error::Envelope)?;
        let (key, bytes) = bytes
            .split_at_checked(MLDSA65_PUBLIC_KEY_BYTES)
            .ok_or(NovB2Error::Envelope)?;
        let (signature, proof) = bytes
            .split_at_checked(MLDSA65_SIGNATURE_BYTES)
            .ok_or(NovB2Error::Envelope)?;
        Ok(Self {
            public_key: key.try_into().expect("fixed public key width"),
            signature: signature.try_into().expect("fixed signature width"),
            proof: proof.try_into().map_err(|_| NovB2Error::Envelope)?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        [
            ENVELOPE.as_slice(),
            self.public_key,
            self.signature,
            self.proof,
        ]
        .concat()
    }
}

/// The commitment is blind to an observer who does not know the secret salt.
/// The grant writer must authenticate the current controller before insertion.
pub fn grant_entry(
    intent: &AssetSpendIntentV3,
    note: &[u8; 32],
    one_time: &[u8; 32],
    salt: &[u8; 32],
) -> Result<(Vec<u8>, [u8; 32])> {
    let commitment = grant_commitment(intent, note, one_time, salt)?;
    Ok(grant::state_entry(
        intent.chain_id,
        &intent.genesis,
        &intent.payer,
        intent.authorization_epoch,
        &intent.spend_key_ref,
        &commitment,
    ))
}

fn grant_commitment(
    intent: &AssetSpendIntentV3,
    note: &[u8; 32],
    one_time: &[u8; 32],
    salt: &[u8; 32],
) -> Result<[u8; 32]> {
    if *salt == [0; 32] || *one_time == [0; 32] || one_time == &intent.spend_key_ref {
        return Err(NovB2Error::Grant);
    }
    Ok(Sha256::new()
        .chain_update(b"NOVOVM/asset/NOV-note-delegation/v1\0")
        .chain_update(intent.chain_id.to_be_bytes())
        .chain_update(intent.genesis)
        .chain_update([u8::try_from(intent.payer.len()).map_err(|_| NovB2Error::Grant)?])
        .chain_update(&intent.payer)
        .chain_update(intent.authorization_epoch.to_be_bytes())
        .chain_update(intent.spend_key_ref)
        .chain_update(note)
        .chain_update(one_time)
        .chain_update(salt)
        .finalize()
        .into())
}

pub fn used_key_slot(public: &PrivateNovPublicInputsV1, public_key: &[u8]) -> Result<Vec<u8>> {
    let key = spend_key_ref_v1(public_key).map_err(|_| NovB2Error::Key)?;
    Ok([
        b"novovm/asset/private-spend-key-used/v1/".as_slice(),
        &public.chain_id.to_be_bytes(),
        &public.genesis,
        &key,
    ]
    .concat())
}
