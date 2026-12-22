//! Canonical candidate bytes for a proof-bearing private payment.
use super::{
    recovery_digest, PrivateNovInputError, PrivateNovOutputV1, PrivateNovPublicInputsV1,
    MAX_INPUTS, MAX_OUTPUTS,
};

const MAGIC: &[u8; 8] = b"NVNPAY01";

/// Only public data crosses the wire. The proof and encrypted note bodies
/// are ordered and held by the same canonical transaction.
pub struct PrivateNovTransactionV1<'a> {
    pub public: PrivateNovPublicInputsV1,
    pub recovery_ciphertexts: Vec<&'a [u8]>,
    pub proof: &'a [u8],
}

impl<'a> PrivateNovTransactionV1<'a> {
    /// A wire family discriminator. This alone does not validate a payment.
    pub fn has_wire_tag(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    pub fn has_private_input_tag(bytes: &[u8]) -> bool {
        Self::has_wire_tag(bytes) || crate::private_nov_b2::NoteGrant::tagged(bytes)
    }

    pub fn encode(&self, max_bytes: usize) -> Result<Vec<u8>, PrivateNovInputError> {
        self.public.digest()?;
        if self.recovery_ciphertexts.len() != self.public.outputs.len() || self.proof.is_empty() {
            return Err(PrivateNovInputError::Wire);
        }
        let fixed = MAGIC.len() + 8 + 32 + 8 + 3 * 32 + 2 + 4;
        let mut size = fixed + self.public.nullifiers.len() * 32;
        for (output, ciphertext) in self.public.outputs.iter().zip(&self.recovery_ciphertexts) {
            check_recovery(output, ciphertext)?;
            size = size
                .checked_add(64 + 2 + ciphertext.len())
                .ok_or(PrivateNovInputError::Wire)?;
        }
        let proof_len = u32::try_from(self.proof.len()).map_err(|_| PrivateNovInputError::Wire)?;
        size = size
            .checked_add(self.proof.len())
            .filter(|size| *size <= max_bytes)
            .ok_or(PrivateNovInputError::Wire)?;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.public.chain_id.to_be_bytes());
        out.extend_from_slice(&self.public.genesis);
        out.extend_from_slice(&self.public.anchor_height.to_be_bytes());
        out.extend_from_slice(&self.public.anchor_block_hash);
        out.extend_from_slice(&self.public.anchor_state_root);
        out.extend_from_slice(&self.public.effect_contract);
        out.push(self.public.nullifiers.len() as u8);
        for nullifier in &self.public.nullifiers {
            out.extend_from_slice(nullifier);
        }
        out.push(self.public.outputs.len() as u8);
        for (output, ciphertext) in self.public.outputs.iter().zip(&self.recovery_ciphertexts) {
            out.extend_from_slice(&output.note_commitment);
            out.extend_from_slice(&output.recovery_ciphertext_digest);
            out.extend_from_slice(&(ciphertext.len() as u16).to_be_bytes());
            out.extend_from_slice(ciphertext);
        }
        out.extend_from_slice(&proof_len.to_be_bytes());
        out.extend_from_slice(self.proof);
        Ok(out)
    }

    pub fn decode(bytes: &'a [u8], max_bytes: usize) -> Result<Self, PrivateNovInputError> {
        if bytes.len() > max_bytes {
            return Err(PrivateNovInputError::Wire);
        }
        let mut src = bytes
            .strip_prefix(MAGIC)
            .ok_or(PrivateNovInputError::Wire)?;
        let chain_id = u64::from_be_bytes(take_array(&mut src)?);
        let genesis = take_array(&mut src)?;
        let anchor_height = u64::from_be_bytes(take_array(&mut src)?);
        let anchor_block_hash = take_array(&mut src)?;
        let anchor_state_root = take_array(&mut src)?;
        let effect_contract = take_array(&mut src)?;
        let [input_count] = take_array(&mut src)?;
        if !(1..=MAX_INPUTS).contains(&usize::from(input_count)) {
            return Err(PrivateNovInputError::Shape);
        }
        let mut nullifiers = Vec::with_capacity(usize::from(input_count));
        for _ in 0..input_count {
            nullifiers.push(take_array(&mut src)?);
        }
        let [output_count] = take_array(&mut src)?;
        if !(1..=MAX_OUTPUTS).contains(&usize::from(output_count)) {
            return Err(PrivateNovInputError::Shape);
        }
        let mut outputs = Vec::with_capacity(usize::from(output_count));
        let mut recovery_ciphertexts = Vec::with_capacity(usize::from(output_count));
        for _ in 0..output_count {
            let output = PrivateNovOutputV1 {
                note_commitment: take_array(&mut src)?,
                recovery_ciphertext_digest: take_array(&mut src)?,
            };
            let len = usize::from(u16::from_be_bytes(take_array(&mut src)?));
            let (ciphertext, rest) = src
                .split_at_checked(len)
                .ok_or(PrivateNovInputError::Wire)?;
            src = rest;
            check_recovery(&output, ciphertext)?;
            outputs.push(output);
            recovery_ciphertexts.push(ciphertext);
        }
        let proof_len = u32::from_be_bytes(take_array(&mut src)?) as usize;
        if proof_len == 0 || src.len() != proof_len {
            return Err(PrivateNovInputError::Wire);
        }
        let public = PrivateNovPublicInputsV1 {
            chain_id,
            genesis,
            anchor_height,
            anchor_block_hash,
            anchor_state_root,
            effect_contract,
            nullifiers,
            outputs,
        };
        public.digest()?;
        Ok(Self {
            public,
            recovery_ciphertexts,
            proof: src,
        })
    }
}

fn take_array<const N: usize>(src: &mut &[u8]) -> Result<[u8; N], PrivateNovInputError> {
    let (head, rest) = src.split_first_chunk().ok_or(PrivateNovInputError::Wire)?;
    *src = rest;
    Ok(*head)
}

/// Verify the exact bounded recovery bytes for one output, including issuance
/// outside a payment frame. This does not establish decryptability or ownership.
pub fn check_recovery(
    output: &PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<(), PrivateNovInputError> {
    if ciphertext.is_empty()
        || ciphertext.len() > usize::from(u16::MAX)
        || recovery_digest(ciphertext) != output.recovery_ciphertext_digest
    {
        return Err(PrivateNovInputError::Wire);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_recovery_requires_exact_bounded_bytes() {
        let check = crate::private_nov::check_private_nov_recovery_v1;
        let output = |body: &[u8]| PrivateNovOutputV1 {
            note_commitment: [8; 32],
            recovery_ciphertext_digest: recovery_digest(body),
        };
        let limit = usize::from(u16::MAX);
        let body = vec![1; limit + 1];
        assert!(check(&output(&[]), &[]).is_err());
        assert!(check(&output(&body), &body).is_err());
        let out = output(&body[..limit]);
        assert!(check(&out, &body[..limit]).is_ok());
        assert!(check(&out, &body[..limit - 1]).is_err());
        assert!(check(&out, &vec![2; limit]).is_err());
    }

    #[test]
    fn frame_binds_ordered_ciphertexts_and_has_no_ignored_tail() {
        let ciphertext = b"codec-only recovery bytes";
        let tx = PrivateNovTransactionV1 {
            public: PrivateNovPublicInputsV1 {
                chain_id: 1,
                genesis: [2; 32],
                anchor_height: 3,
                anchor_block_hash: [4; 32],
                anchor_state_root: [5; 32],
                effect_contract: [6; 32],
                nullifiers: vec![[7; 32]],
                outputs: vec![PrivateNovOutputV1 {
                    note_commitment: [8; 32],
                    recovery_ciphertext_digest: recovery_digest(ciphertext),
                }],
            },
            recovery_ciphertexts: vec![ciphertext],
            proof: b"codec-only proof bytes",
        };
        let bytes = tx.encode(1024).unwrap();
        let parsed = PrivateNovTransactionV1::decode(&bytes, bytes.len()).unwrap();
        assert_eq!(parsed.public.digest(), tx.public.digest());
        assert_eq!(parsed.recovery_ciphertexts, tx.recovery_ciphertexts);
        assert_eq!(parsed.proof, tx.proof);
        assert_eq!(parsed.encode(bytes.len()).unwrap(), bytes);
        assert!(PrivateNovTransactionV1::decode(&bytes, bytes.len() - 1).is_err());
        assert!(PrivateNovTransactionV1::decode(&bytes[..bytes.len() - 1], bytes.len()).is_err());
        let mut altered = bytes.clone();
        altered.push(0);
        assert!(PrivateNovTransactionV1::decode(&altered, altered.len()).is_err());
        let mut altered = bytes;
        let ciphertext_start = altered.len() - tx.proof.len() - 4 - ciphertext.len();
        altered[ciphertext_start] ^= 1;
        assert!(PrivateNovTransactionV1::decode(&altered, altered.len()).is_err());
    }
}
