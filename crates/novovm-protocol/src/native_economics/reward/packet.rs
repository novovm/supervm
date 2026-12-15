//! Fixed-width qualification transport. No sender-supplied lengths allocate memory.
//! The NVRWD001 frame already carries the two commitments and ciphertexts.
//! The original signed request is the exact suffix, never a re-encoding.
use super::*;
use crate::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};

// Route through the existing registration carrier. This version does not
// activate a new economic contract or modify NUIR06 signing bytes.
const TAG: &[u8; 6] = b"NUIR\x07\x41";
const PROOF: usize = 27968;
const SLOT: usize = 32 + 16 + 32 + 32 + 137;
const HEADER: usize = 8 + 8 + 32 + 32 + 12 + 8 + 32 + 1 + 16;
const FRAME: usize = HEADER + 2 * SLOT + 32 + 4 + PROOF;
const CLAIM: usize = 8 + 32 + 32 + MLDSA65_SIGNATURE_BYTES;
const PREFIX: usize = FRAME + 2 * CLAIM + MLDSA65_PUBLIC_KEY_BYTES + 32;
pub const MAX_PACKET: usize = TAG.len() + PREFIX + super::super::MAX_ECONOMIC_ENROLLMENT_BYTES;

pub fn is_packet(raw: &[u8]) -> bool {
    raw.starts_with(TAG)
}

pub fn is_economic_wire(raw: &[u8]) -> bool {
    super::super::is_economic_enrollment(raw) || is_packet(raw)
}
pub fn bounded_wire(raw: &[u8]) -> bool {
    if is_packet(raw) {
        raw.len() > TAG.len() + PREFIX && raw.len() <= MAX_PACKET
    } else {
        super::super::is_economic_enrollment(raw)
            && raw.len() <= super::super::MAX_ECONOMIC_ENROLLMENT_BYTES
    }
}

/// Untrusted data. Parent, position, supply, authority, signatures and both
/// proof relations require independent verification before any state effect.
pub struct Packet<'a> {
    /// Lookup hint only. Recompute from authenticated H1.
    pub economic_pin: [u8; 32],
    pub request: &'a [u8],
    pub frame: &'a [u8],
    pub claims: [NovViewingKeyClaimV2; 2],
    pub signatures: [&'a [u8]; 2],
    pub controller: &'a [u8],
    pub outputs: [PrivateNovOutputV1; 2],
    pub ciphertexts: [&'a [u8]; 2],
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

pub fn decode(raw: &[u8]) -> Result<Packet<'_>, Error> {
    if !is_packet(raw) || !bounded_wire(raw) {
        return Err(Error);
    }
    let (prefix, request) = raw[TAG.len()..].split_at(PREFIX);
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
    statement.unverified_proof(
        frame,
        Sha256::digest(b"NOV-H2-pair-v1/qualification/k13").into(),
        PROOF as u32,
    )?;
    let economic_pin = prefix[PREFIX - 32..].try_into().map_err(|_| Error)?;
    if economic_pin == [0; 32] {
        return Err(Error);
    }
    Ok(Packet {
        economic_pin,
        request,
        frame,
        claims,
        signatures,
        controller: &prefix[FRAME + 2 * CLAIM..PREFIX - 32],
        outputs,
        ciphertexts,
        context,
    })
}
