//! Public statement and anonymous authorization commitment for NOV B2.
use crate::{
    private_nov::PrivateNovPublicInputsV1,
    uca_spend::{spend_key_ref_v1, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
#[cfg(feature = "k13-uca32")]
pub mod ten_qualification;

pub const UCA32: bool = cfg!(feature = "k13-uca32");
pub const RECIPIENT_BYTES: usize = if UCA32 { 32 } else { 20 };
pub const SIX_RESEARCH: bool = cfg!(feature = "k13-uca32-six-research");
pub const FRAME: &[u8; 8] = if SIX_RESEARCH {
    b"AONK1306"
} else if UCA32 {
    b"AONK1302"
} else {
    b"AONK1301"
};
#[cfg(feature = "k13-uca32-six-research")]
pub const SPEND_CONTEXT: &[u8] = b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-SIX-V1";
#[cfg(all(feature = "k13-uca32", not(feature = "k13-uca32-six-research")))]
pub const SPEND_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-note-delegated-spend/k13-uca32-offline/v2";
#[cfg(not(feature = "k13-uca32"))]
pub const SPEND_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-note-delegated-spend/k13-offline/v1";
pub const PROOF_BYTES: usize = 28_640;
pub const PUBLIC_BYTES: usize = 368;
pub const MAX_PATH_DEPTH: u16 = if SIX_RESEARCH { 6 } else { 5 };
const ENVELOPE: &[u8; 8] = if UCA32 { b"NVK13A02" } else { b"NVK13A01" };
type Result<T> = std::result::Result<T, NovB2Error>;

#[derive(Debug, thiserror::Error)]
pub enum NovB2Error {
    #[error("invalid NOV B2 authorization envelope")]
    Envelope,
    #[error("unsupported NOV B2 public shape")]
    Shape,
    #[error("invalid NOV B2 payment inputs")]
    Payment,
    #[error("invalid NOV B2 one-time public key")]
    Key,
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

#[cfg(all(test, feature = "k13-uca32"))]
#[test]
fn uca32_is_a_separate_signature_and_wire_suite() {
    assert_eq!(RECIPIENT_BYTES, 32);
    if SIX_RESEARCH {
        assert_eq!(FRAME, b"AONK1306");
        assert_eq!(MAX_PATH_DEPTH, 6);
        assert_eq!(
            SPEND_CONTEXT,
            b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-SIX-V1"
        );
    } else {
        assert_eq!(FRAME, b"AONK1302");
        assert_eq!(MAX_PATH_DEPTH, 5);
        assert_eq!(
            SPEND_CONTEXT,
            b"NOVOVM/asset/NOV-note-delegated-spend/k13-uca32-offline/v2"
        );
    }
    assert_eq!(ENVELOPE, b"NVK13A02");
    assert_ne!(
        SPEND_CONTEXT,
        b"NOVOVM/asset/NOV-note-delegated-spend/k13-offline/v1"
    );
}
