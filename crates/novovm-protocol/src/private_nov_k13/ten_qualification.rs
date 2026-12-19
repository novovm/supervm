//! Isolated H2 spend qualification. Parsing does not grant chain admission.
//! The standard K13 decoder deliberately rejects these envelopes.
use super::{NovB2Error, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};

pub const CONTEXT: &[u8] = b"NOVOVM/NOV/B2/HALO2-K13/WALLET-UCA32-RESEARCH-TEN-V1";
pub const FRAME: &[u8; 8] = b"AONK1310";
pub const MAX_PATH_DEPTH: usize = 10;
pub const PROOF_BYTES: usize = 29_408;
const TAG: &[u8; 8] = b"NVK13A10";

pub struct Authorization<'a> {
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
    pub proof: &'a [u8; PROOF_BYTES],
}

impl<'a> Authorization<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, NovB2Error> {
        let payload = bytes.strip_prefix(TAG).ok_or(NovB2Error::Envelope)?;
        let (public_key, rest) = payload.split_first_chunk().ok_or(NovB2Error::Envelope)?;
        let (signature, proof) = rest.split_first_chunk().ok_or(NovB2Error::Envelope)?;
        Ok(Self {
            public_key,
            signature,
            proof: proof.try_into().map_err(|_| NovB2Error::Envelope)?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        [TAG.as_slice(), self.public_key, self.signature, self.proof].concat()
    }
}

#[test]
fn qualification_never_aliases_an_admitted_envelope() {
    let auth = Authorization {
        public_key: &[1; MLDSA65_PUBLIC_KEY_BYTES],
        signature: &[2; MLDSA65_SIGNATURE_BYTES],
        proof: &[3; PROOF_BYTES],
    };
    let mut wire = auth.encode();
    let decoded = Authorization::decode(&wire).unwrap();
    assert_eq!(decoded.encode(), wire);
    assert_ne!(CONTEXT, super::SPEND_CONTEXT);
    assert_ne!(FRAME, super::FRAME);
    assert!(super::Authorization::decode(&wire).is_err());
    assert!(Authorization::decode(&wire[..wire.len() - 1]).is_err());
    wire.push(0);
    assert!(Authorization::decode(&wire).is_err());
    wire.pop();
    wire[..8].copy_from_slice(super::ENVELOPE);
    assert!(Authorization::decode(&wire).is_err());
    assert!(super::Authorization::decode(&wire).is_err());
}
