//! Fixed Rep4 arithmetic qualification binding. No signature or admission rights.
//! Hash commitments are private inputs to a qualification session. Authenticate
//! their origin separately. Never publish these or load them from the proposer.
use sha2::{Digest, Sha256, Sha512};
pub const PROFILE: [u8; 4] = *b"U32Q";
pub const PARTIES: usize = 4;
pub const WORDS: usize = 28;
pub const HEADER: usize = 8 + 32 + 4 + 8 + 64 + 32;
pub const SIZE: usize = HEADER + 64 + 32 + 96;
pub const PIN_BYTES: usize = SIZE + 32 + 32;

pub fn share_hash(party: usize, state: bool, words: &[i64]) -> [u8; 32] {
    let mut h = Sha256::new()
        .chain_update(b"NOV/uca32/rep4/words/v1\0")
        .chain_update([party as u8, state as u8]);
    for w in words {
        h.update(w.to_be_bytes());
    }
    h.finalize().into()
}

/// Independently sourced pin, one per host. Header is the legacy
/// chain+profile+epoch+parent block hash+parent state root+session layout.
pub(super) fn bind(
    header: &[u8; HEADER],
    packet: &[u8],
    statement: &[u8; 96],
    nullifier: &[u8; 32],
    commitments: &[[u8; 32]; 3],
    state: &[[u8; 32]; PARTIES],
    payment: &[[u8; 32]; PARTIES],
) -> [[u8; PIN_BYTES]; PARTIES] {
    let mut frame = [0; SIZE];
    frame[..HEADER].copy_from_slice(header);
    let mut effect = Sha512::new()
        .chain_update(b"NOV/uca32/rep4/effect/v1\0")
        .chain_update(header)
        .chain_update(Sha256::digest(packet))
        .chain_update(statement);
    for hash in state.iter().chain(payment) {
        effect.update(hash)
    }
    frame[HEADER..HEADER + 64].copy_from_slice(&effect.finalize());
    frame[HEADER + 64..HEADER + 96].copy_from_slice(nullifier);
    for (slot, id) in frame[HEADER + 96..].chunks_exact_mut(32).zip(commitments) {
        slot.copy_from_slice(id);
    }
    std::array::from_fn(|i| {
        let mut pin = [0; PIN_BYTES];
        pin[..SIZE].copy_from_slice(&frame);
        pin[SIZE..SIZE + 32].copy_from_slice(&state[i]);
        pin[SIZE + 32..].copy_from_slice(&payment[i]);
        pin
    })
}

pub fn matches(
    pin: &[u8; PIN_BYTES],
    frame: &[u8; SIZE],
    party: usize,
    state: &[i64],
    payment: &[i64],
) -> bool {
    party < PARTIES
        && frame[40..44] == PROFILE
        && pin[..SIZE] == *frame
        && state.len() == 208
        && payment.len() == WORDS
        && pin[SIZE..SIZE + 32] == share_hash(party, true, state)
        && pin[SIZE + 32..] == share_hash(party, false, payment)
}

#[test]
fn rejects_swapped_session_party_and_balanced_share_edits() {
    let mut header = [1; HEADER];
    header[40..44].copy_from_slice(&PROFILE);
    let state = [-2; 208];
    let mut payment = [7; WORDS];
    let states = std::array::from_fn(|i| share_hash(i, true, &state));
    let payments = std::array::from_fn(|i| share_hash(i, false, &payment));
    let pins = bind(
        &header,
        b"packet",
        &[3; 96],
        &[4; 32],
        &[[5; 32]; 3],
        &states,
        &payments,
    );
    let mut frame: [u8; SIZE] = pins[0][..SIZE].try_into().unwrap();
    assert!(matches(&pins[0], &frame, 0, &state, &payment));
    assert!(!matches(&pins[0], &frame, 1, &state, &payment));
    assert!(!matches(&pins[0], &frame, 0, &[0; 208], &payment));
    let changed = bind(
        &header,
        b"other-packet",
        &[3; 96],
        &[4; 32],
        &[[5; 32]; 3],
        &states,
        &payments,
    );
    assert!(!matches(&changed[0], &frame, 0, &state, &payment));
    frame[HEADER - 1] ^= 1;
    assert!(!matches(&pins[0], &frame, 0, &state, &payment));
    frame[HEADER - 1] ^= 1;
    payment[12] += 1;
    payment[16] += 1;
    payment[20] -= 1;
    assert!(!matches(&pins[0], &frame, 0, &state, &payment));
}
