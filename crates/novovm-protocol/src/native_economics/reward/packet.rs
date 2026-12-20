//! Fixed-width qualification transport. No sender-supplied lengths allocate memory.
//! The NVRWD001 frame already carries the two commitments and ciphertexts.
//! The original signed request is the exact suffix, never a re-encoding.
use super::*;
use crate::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};

// Route through the existing registration carrier. This version does not
// activate a new economic contract or modify NUIR06 signing bytes.
const TAG: &[u8; 6] = b"NUIR\x07\x41";
const RECOVERY_TAG: &[u8; 6] = b"NUIR\x08\x41";
pub const RECOVERY_PROOF_BYTES: usize = 49_120;
const RECOVERY_PAIR: usize = 2 * RECOVERY_PROOF_BYTES;
const PROOF: usize = 27968;
const SLOT: usize = 32 + 16 + 32 + 32 + 137;
const HEADER: usize = 8 + 8 + 32 + 32 + 12 + 8 + 32 + 1 + 16;
const FRAME: usize = HEADER + 2 * SLOT + 32 + 4 + PROOF;
const CLAIM: usize = 8 + 32 + 32 + MLDSA65_SIGNATURE_BYTES;
const PREFIX: usize = FRAME + 2 * CLAIM + MLDSA65_PUBLIC_KEY_BYTES + 32;
const MAX_V7: usize = TAG.len() + PREFIX + super::super::MAX_ECONOMIC_ENROLLMENT_BYTES;
const MAX_V8: usize = MAX_V7 + RECOVERY_PAIR;
const CLASSIC_TAG: &[u8; 6] = b"NUIR\x09\x41";
// Subsequent registrations declare the next slot for bounded capture.
// It is a hint, and must equal the cursor authenticated under the signed parent.
const APPEND_TAG: &[u8; 6] = b"NUIR\x09\x42";
const EVIDENCE: usize = 329 + 31_392;
const OUTER: usize = CLASSIC_TAG.len() + MLDSA65_SIGNATURE_BYTES + EVIDENCE;
const ISOLATED: bool = cfg!(feature = "isolated-classic-reward");
pub const MAX_PACKET: usize = MAX_V8 + if ISOLATED { OUTER + 8 } else { 0 };

impl RewardContext {
    /// One ordinary applicant at ordinal zero per certified isolation height.
    pub fn classic_applicant_position(&self) -> bool {
        self.position.index == 0
            && self.prior_count.checked_add(2) == Some(self.position.height)
            && (ISOLATED || self.prior_count == 0)
    }
}

/// Unverified fixed-width AOEM recipient and applicant consent. The approval
/// signs the exact inner packet. Only the complete outer wire identifies issuance.
pub struct ClassicRecipient<'a> {
    pub output_index: u64,
    pub inner: &'a [u8],
    pub signature: &'a [u8],
    pub evidence: &'a [u8; EVIDENCE],
}

impl ClassicRecipient<'_> {
    pub fn ring_record(&self) -> Vec<u8> {
        [&self.evidence[192..224], &self.evidence[256..288]].concat()
    }
}

#[cfg(feature = "isolated-classic-reward")]
pub fn attach_recipient(inner: &[u8], signature: &[u8], evidence: &[u8]) -> Result<Vec<u8>, Error> {
    attach_recipient_at(inner, signature, evidence, 0)
}

#[cfg(feature = "isolated-classic-reward")]
pub fn attach_recipient_at(
    inner: &[u8],
    signature: &[u8],
    evidence: &[u8],
    output_index: u64,
) -> Result<Vec<u8>, Error> {
    if !inner.starts_with(RECOVERY_TAG)
        || !bounded_wire(inner)
        || signature.len() != MLDSA65_SIGNATURE_BYTES
        || evidence.len() != EVIDENCE
    {
        return Err(Error);
    }
    let wire = if output_index == 0 {
        [CLASSIC_TAG.as_slice(), signature, evidence, inner].concat()
    } else {
        [
            APPEND_TAG.as_slice(),
            signature,
            evidence,
            &output_index.to_be_bytes(),
            inner,
        ]
        .concat()
    };
    decode(&wire)?;
    Ok(wire)
}

/// Existing NVRWD001 frame identifier. This does not activate the suite.
pub fn pair_suite() -> [u8; 32] {
    Sha256::digest(b"NOV-H2-pair-v1/qualification/k13").into()
}

pub fn is_packet(raw: &[u8]) -> bool {
    raw.starts_with(TAG)
        || raw.starts_with(RECOVERY_TAG)
        || (ISOLATED && (raw.starts_with(CLASSIC_TAG) || raw.starts_with(APPEND_TAG)))
}

pub fn is_economic_wire(raw: &[u8]) -> bool {
    super::super::is_economic_enrollment(raw) || is_packet(raw)
}
pub fn bounded_wire(raw: &[u8]) -> bool {
    if ISOLATED && (raw.starts_with(CLASSIC_TAG) || raw.starts_with(APPEND_TAG)) {
        let start = if raw.starts_with(APPEND_TAG) {
            OUTER + 8
        } else {
            OUTER
        };
        return raw
            .get(start..)
            .is_some_and(|inner| inner.starts_with(RECOVERY_TAG) && bounded_wire(inner));
    }
    if raw.starts_with(RECOVERY_TAG) {
        raw.len() > RECOVERY_TAG.len() + PREFIX + RECOVERY_PAIR && raw.len() <= MAX_V8
    } else if raw.starts_with(TAG) {
        raw.len() > TAG.len() + PREFIX && raw.len() <= MAX_V7
    } else {
        super::super::is_economic_enrollment(raw)
            && raw.len() <= super::super::MAX_ECONOMIC_ENROLLMENT_BYTES
    }
}

/// Untrusted data. Parent, position, supply, authority, signatures and both
/// proof relations require independent verification before any state effect.
pub struct Packet<'a> {
    pub recipient: Option<ClassicRecipient<'a>>,
    /// Lookup hint only. Recompute from authenticated H1.
    pub economic_pin: [u8; 32],
    pub request: &'a [u8],
    pub frame: &'a [u8],
    pub claims: [NovViewingKeyClaimV2; 2],
    pub signatures: [&'a [u8]; 2],
    pub controller: &'a [u8],
    pub outputs: [PrivateNovOutputV1; 2],
    pub ciphertexts: [&'a [u8]; 2],
    /// Ordered applicant and treasury proofs. None denotes qualification-only
    /// NUIR07 and must never satisfy a delivery-proof requirement.
    pub recovery_proofs: Option<[&'a [u8]; 2]>,
    pub context: RewardContext,
}

pub fn encode(
    economic_pin: [u8; 32],
    request: &[u8],
    frame: &[u8],
    claims: [&NovViewingKeyClaimV2; 2],
    signatures: [&[u8]; 2],
    controller: &[u8],
) -> Result<Vec<u8>, Error> {
    if frame.len() != FRAME
        || request.len() > super::super::MAX_ECONOMIC_ENROLLMENT_BYTES
        || controller.len() != MLDSA65_PUBLIC_KEY_BYTES
    {
        return Err(Error);
    }
    let mut bytes = TAG.to_vec();
    bytes.extend(frame);
    for (claim, sig) in claims.into_iter().zip(signatures) {
        if sig.len() != MLDSA65_SIGNATURE_BYTES {
            return Err(Error);
        }
        bytes.extend(claim.authorization_epoch.to_be_bytes());
        bytes.extend(claim.viewing_public_key);
        bytes.extend(claim.nullifier_key_commitment);
        bytes.extend(sig);
    }
    bytes.extend(controller);
    bytes.extend(economic_pin);
    bytes.extend(request);
    let decoded = decode(&bytes)?;
    for (a, b) in claims.into_iter().zip(decoded.claims.iter()) {
        if a.signing_bytes().map_err(|_| Error)? != b.signing_bytes().map_err(|_| Error)? {
            return Err(Error);
        }
    }
    Ok(bytes)
}

/// Upgrade an exact NUIR07 envelope without re-signing its request or
/// changing its reward statement. The recipient order is applicant, treasury.
/// Proof content must be verified by the executor against recovery_instances.
pub fn encode_with_recovery(packet: &[u8], proofs: [&[u8]; 2]) -> Result<Vec<u8>, Error> {
    if !packet.starts_with(TAG) || proofs.iter().any(|p| p.len() != RECOVERY_PROOF_BYTES) {
        return Err(Error);
    }
    let decoded = decode(packet)?;
    let mut bytes = Vec::with_capacity(packet.len() + RECOVERY_PAIR);
    bytes.extend_from_slice(RECOVERY_TAG);
    bytes.extend_from_slice(&packet[TAG.len()..TAG.len() + PREFIX]);
    for proof in proofs {
        bytes.extend_from_slice(proof);
    }
    bytes.extend_from_slice(decoded.request);
    Ok(bytes)
}

pub fn decode(raw: &[u8]) -> Result<Packet<'_>, Error> {
    if !is_packet(raw) || !bounded_wire(raw) {
        return Err(Error);
    }
    let (recipient, raw) = if raw.starts_with(CLASSIC_TAG) || raw.starts_with(APPEND_TAG) {
        let (proof, tail) = raw.split_at(OUTER);
        let (output_index, inner) = if raw.starts_with(APPEND_TAG) {
            let (cursor, inner) = tail.split_at(8);
            let index = u64::from_be_bytes(cursor.try_into().map_err(|_| Error)?);
            if index == 0 || index == u64::MAX {
                return Err(Error);
            }
            (index, inner)
        } else {
            (0, tail)
        };
        let (signature, evidence) = proof[CLASSIC_TAG.len()..].split_at(MLDSA65_SIGNATURE_BYTES);
        (
            Some(ClassicRecipient {
                output_index,
                inner,
                signature,
                evidence: evidence.try_into().map_err(|_| Error)?,
            }),
            inner,
        )
    } else {
        (None, raw)
    };
    // The checked version fixes all offsets. Never search for a signed
    // request within malformed proof bytes or retry another version.
    let (prefix, tail) = raw[TAG.len()..].split_at(PREFIX);
    let (recovery_proofs, request) = if raw.starts_with(RECOVERY_TAG) {
        let (proofs, request) = tail.split_at(RECOVERY_PAIR);
        let (user, treasury) = proofs.split_at(RECOVERY_PROOF_BYTES);
        (Some([user, treasury]), request)
    } else {
        (None, tail)
    };
    let command = SignedEconomicEnrollmentV1::decode(request)?;
    let (_, binding) = command.check_shape()?;
    let accounts = [binding.receiving_account()?, command.treasury_account];
    if !accounts.iter().all(|a| matches!(a, AccountId::Bytes32(_))) {
        return Err(Error);
    }
    let context = RewardContext {
        chain: binding.chain_id,
        genesis: binding.genesis,
        parent: prefix[48..80].try_into().map_err(|_| Error)?,
        position: UcaOriginV1::from_bytes(&prefix[80..92]).map_err(|_| Error)?,
        prior_count: u64::from_be_bytes(prefix[92..100].try_into().map_err(|_| Error)?),
        treasury: accounts[1],
    };
    let mut signatures = [&prefix[..0]; 2];
    let mut ciphertexts = [&prefix[..0]; 2];
    let mut slot = |i: usize| -> Result<_, Error> {
        let s = FRAME + i * CLAIM;
        let claim = NovViewingKeyClaimV2 {
            chain_id: context.chain,
            genesis: context.genesis,
            account: accounts[i],
            authorization_epoch: u64::from_be_bytes(
                prefix[s..s + 8].try_into().map_err(|_| Error)?,
            ),
            viewing_public_key: prefix[s + 8..s + 40].try_into().map_err(|_| Error)?,
            nullifier_key_commitment: prefix[s + 40..s + 72].try_into().map_err(|_| Error)?,
        };
        signatures[i] = &prefix[s + 72..s + CLAIM];
        let end = HEADER + (i + 1) * SLOT;
        ciphertexts[i] = &prefix[end - 137..end];
        Ok((
            claim,
            PrivateNovOutputV1 {
                note_commitment: prefix[end - 169..end - 137].try_into().map_err(|_| Error)?,
                recovery_ciphertext_digest: recovery_digest(ciphertexts[i]),
            },
        ))
    };
    let (user, x) = slot(0)?;
    let (treasury, y) = slot(1)?;
    let claims = [user, treasury];
    let outputs = [x, y];
    let statement = context.statement(
        request,
        std::array::from_fn(|i| Delivery {
            claim: &claims[i],
            output: &outputs[i],
            ciphertext: ciphertexts[i],
        }),
    )?;
    let frame = &prefix[..FRAME];
    statement.unverified_proof(frame, pair_suite(), PROOF as u32)?;
    let economic_pin = prefix[PREFIX - 32..].try_into().map_err(|_| Error)?;
    if economic_pin == [0; 32] {
        return Err(Error);
    }
    if recipient.as_ref().is_some_and(|r| {
        !context.classic_applicant_position()
            || r.output_index < context.prior_count
            || (r.output_index == 0) != (context.prior_count == 0)
    }) {
        return Err(Error);
    }
    Ok(Packet {
        recipient,
        economic_pin,
        request,
        frame,
        claims,
        signatures,
        controller: &prefix[FRAME + 2 * CLAIM..PREFIX - 32],
        outputs,
        ciphertexts,
        recovery_proofs,
        context,
    })
}

/// Public instance order for AOEM's single-output recovery circuit. Chunks
/// are unsigned big-endian integers, never reduced modulo the field.
fn recovery_instance(
    chain: u64,
    genesis: [u8; 32],
    epoch: u64,
    amount: u128,
    digests: [[u8; 32]; 4],
) -> [u128; 13] {
    let mut out = [0; 13];
    out[0] = chain.into();
    out[3] = epoch.into();
    out[4] = amount;
    for (index, bytes) in [1, 5, 7, 9, 11]
        .into_iter()
        .zip(std::iter::once(genesis).chain(digests))
    {
        let mut hi = [0; 16];
        let mut lo = [0; 16];
        hi.copy_from_slice(&bytes[..16]);
        lo.copy_from_slice(&bytes[16..]);
        out[index] = u128::from_be_bytes(hi);
        out[index + 1] = u128::from_be_bytes(lo);
    }
    out
}

/// Rebuild the public instance for one delivery, including the claim digest.
/// The caller authenticates the claim and derives the amount from protocol rules.
pub fn delivery_instance(
    claim: &NovViewingKeyClaimV2,
    output: &PrivateNovOutputV1,
    amount: u128,
) -> Result<[u128; 13], Error> {
    if !matches!(claim.account, AccountId::Bytes32(_))
        || amount == 0
        || output.note_commitment == [0; 32]
        || output.recovery_ciphertext_digest == [0; 32]
    {
        return Err(Error);
    }
    Ok(recovery_instance(
        claim.chain_id,
        claim.genesis,
        claim.authorization_epoch,
        amount,
        [
            private_nov_owner_reference(&claim.account),
            Sha256::digest(claim.signing_bytes().map_err(|_| Error)?).into(),
            output.note_commitment,
            output.recovery_ciphertext_digest,
        ],
    ))
}

impl Packet<'_> {
    /// Reconstruct user then treasury from the exact signed enrollment and
    /// reward frame. The caller must authenticate the parent, both credentials
    /// and both proofs. This result confers no authority to write state.
    pub fn recovery_instances(&self, authenticated_count: u64) -> Result<[[u128; 13]; 2], Error> {
        if self.context.prior_count != authenticated_count {
            return Err(Error);
        }
        let statement = self.context.statement(
            self.request,
            std::array::from_fn(|i| Delivery {
                claim: &self.claims[i],
                output: &self.outputs[i],
                ciphertext: self.ciphertexts[i],
            }),
        )?;
        if !self.frame.starts_with(statement.public_inputs()) {
            return Err(Error);
        }
        let amounts = enrollment_amounts(authenticated_count, EnrollmentFeeSource::Reward)
            .map_err(|_| Error)?;
        let mut result = [[0; 13]; 2];
        for (i, amount) in [amounts.recipient_atoms, amounts.treasury_atoms]
            .into_iter()
            .enumerate()
        {
            result[i] = delivery_instance(&self.claims[i], &self.outputs[i], amount)?;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_matches_aoem_wallet_bound_recovery_real_ipa() {
        let seq: [u8; 40] = std::array::from_fn(|i| i as u8);
        let expected: [u128; 13] = [
            0x0001020304050607,
            0x08090a0b0c0d0e0f1011121314151617,
            0x18191a1b1c1d1e1f2021222324252627,
            1,
            49_000_000_000,
            0x34738d9c1df5df26dcca57a2a0854626,
            0xa50fb0b3fc81a7ced4160f757e3276a3,
            0x35a63d9b6463b0734811d8f4536f525b,
            0xca814720a6ec39f0a424df31fbb2a621,
            0x8adb667ac54efe49cdf54e9da348d795,
            0xa57e64638f8478de6dd0e4f4e1dbd497,
            0x4cef0d4464f3c1b4fd6f6367d87fba5f,
            0x5f2cba041c85cc9b5b44bdb72fe9c8ae,
        ];
        let claim = NovViewingKeyClaimV2 {
            chain_id: u64::from_be_bytes(seq[..8].try_into().unwrap()),
            genesis: seq[8..].try_into().unwrap(),
            account: AccountId::Bytes32(std::array::from_fn(|i| i as u8)),
            authorization_epoch: 1,
            viewing_public_key: [
                220, 140, 67, 96, 171, 233, 117, 69, 232, 247, 143, 199, 146, 28, 14, 232, 37, 5,
                167, 157, 50, 195, 241, 27, 109, 187, 163, 10, 192, 200, 158, 124,
            ],
            nullifier_key_commitment: [
                7, 70, 94, 176, 41, 215, 23, 151, 95, 238, 56, 22, 241, 170, 4, 229, 38, 45, 223,
                50, 165, 228, 6, 187, 44, 11, 10, 61, 193, 223, 49, 195,
            ],
        };
        let amounts = enrollment_amounts(0, EnrollmentFeeSource::Reward).unwrap();
        let output = PrivateNovOutputV1 {
            note_commitment: [
                138, 219, 102, 122, 197, 78, 254, 73, 205, 245, 78, 157, 163, 72, 215, 149, 165,
                126, 100, 99, 143, 132, 120, 222, 109, 208, 228, 244, 225, 219, 212, 151,
            ],
            recovery_ciphertext_digest: [
                76, 239, 13, 68, 100, 243, 193, 180, 253, 111, 99, 103, 216, 127, 186, 95, 95, 44,
                186, 4, 28, 133, 204, 155, 91, 68, 189, 183, 47, 233, 200, 174,
            ],
        };
        let actual = delivery_instance(&claim, &output, amounts.recipient_atoms).unwrap();
        assert!(delivery_instance(&claim, &output, 0).is_err());
        assert_eq!(actual, expected);
    }

    #[test]
    fn reward_version_limits_do_not_overlap() {
        for (tag, extra) in [(TAG, 0), (RECOVERY_TAG, RECOVERY_PAIR)] {
            let mut wire = tag.to_vec();
            wire.resize(tag.len() + PREFIX + extra, 0);
            assert!(is_packet(&wire));
            assert!(!bounded_wire(&wire));
            assert!(decode(&wire).is_err());
            wire.push(0);
            assert!(bounded_wire(&wire));
            wire.resize(MAX_V7 + extra, 0);
            assert!(bounded_wire(&wire));
            wire.push(0);
            assert!(!bounded_wire(&wire));
            assert!(decode(&wire).is_err());
        }
        let mut retag = TAG.to_vec();
        retag.resize(MAX_PACKET, 0);
        assert!(!bounded_wire(&retag));
        retag[..TAG.len()].copy_from_slice(RECOVERY_TAG);
        retag.truncate(MAX_V7);
        assert!(!bounded_wire(&retag));
        retag[4] = 9;
        assert_eq!(is_packet(&retag), ISOLATED);
        assert!(decode(&retag).is_err());
        if ISOLATED {
            retag.resize(MAX_V8 + OUTER, 0);
            assert!(!bounded_wire(&retag));
            retag[OUTER..OUTER + 6].copy_from_slice(RECOVERY_TAG);
            assert!(bounded_wire(&retag));
            retag.push(0);
            assert!(!bounded_wire(&retag));
            retag.pop();
            retag[..6].copy_from_slice(APPEND_TAG);
            assert!(!bounded_wire(&retag));
            retag.resize(MAX_PACKET, 0);
            retag[OUTER + 8..OUTER + 14].copy_from_slice(RECOVERY_TAG);
            assert!(bounded_wire(&retag));
            retag.push(0);
            assert!(!bounded_wire(&retag));
            retag[..6].copy_from_slice(CLASSIC_TAG);
            retag.truncate(MAX_V8 + OUTER);
            retag[OUTER..OUTER + 6].copy_from_slice(CLASSIC_TAG);
            assert!(!bounded_wire(&retag));
        }
        assert!(!bounded_wire(&retag));
    }
}
