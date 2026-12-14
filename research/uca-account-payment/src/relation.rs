use super::{
    Byte, Circuit, NOTE, Note, RecoveryOpening, ZERO, ONE, fixed, nov_fee, note, note_bits,
    nov_b2_admission, nov_b2_value::{self, Role}, rank_one_proof, recovery_binding,
};
use crate::{account::{BALANCE_DOMAIN, Opening, Payment, Result, State, OUTPUTS}, binary_circuit::push_bits};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

const MODE: rank_one_proof::Mode = rank_one_proof::Mode::PackedCertified;

pub struct Witness<'a> {
    pub old: &'a Opening,
    pub new: &'a Opening,
    pub recipient_amount: u128,
    pub fee_amount: u128,
    pub fee_limit: u128,
    pub outputs: [(Note, Role, RecoveryOpening); OUTPUTS],
}

impl Drop for Witness<'_> {
    fn drop(&mut self) {
        self.recipient_amount.zeroize();
        self.fee_amount.zeroize();
        self.fee_limit.zeroize();
        for (note, _, _) in &mut self.outputs {
            note.amount.zeroize();
            note.blinding.zeroize();
        }
    }
}

pub fn note_commitment(state: &State, note: &Note) -> [u8; 32] {
    Sha256::new().chain_update(NOTE).chain_update(state.chain.to_be_bytes())
        .chain_update(state.genesis).chain_update(note.owner).chain_update(note.amount.to_be_bytes())
        .chain_update(note.blinding).chain_update(note.recovery_digest)
        .chain_update(note.nullifier_key_commitment).finalize().into()
}

fn compile(state: &State, payment: &Payment) -> Result<Circuit> {
    let next_version = state.version.checked_add(1).ok_or("balance version exhausted")?;
    let mut c = Circuit::new();
    let chain = fixed(&state.chain.to_be_bytes()).try_into().unwrap();
    let genesis = fixed(&state.genesis).try_into().unwrap();
    let commitments: [([Byte; 32], [Byte; 32]); OUTPUTS] =
        std::array::from_fn(|_| (c.bytes(), c.bytes()));
    let old = c.bytes();
    let new = c.bytes();
    let ciphers: [_; OUTPUTS] = std::array::from_fn(|_| recovery_binding::CiphertextWires::allocate(&mut c));
    c.finish_public_inputs();

    let old_amount = balance(&mut c, state, state.version, &old);
    let new_amount = balance(&mut c, state, next_version, &new);
    let debit = c.bytes();
    constrain_add(&mut c, old_amount, new_amount, debit);
    let signed_amount = c.bytes();
    let charged_fee = c.bytes();
    let fee_limit = c.bytes();
    let whole = c.bytes();
    let remainder = c.bytes();
    let fee = &state.fee_policy;
    nov_fee::constrain(&mut c, &nov_fee::Inputs {
        rate: fixed(&fee.rate_bps.to_be_bytes()).try_into().unwrap(),
        round: fixed(&[u8::from(fee.round_up)])[0],
        min: fixed(&fee.minimum.to_be_bytes()).try_into().unwrap(),
        max: fixed(&fee.maximum.to_be_bytes()).try_into().unwrap(),
        signed_amount, charged_fee, fee_limit, whole, remainder,
    });
    let mut recipients = [ZERO; OUTPUTS];
    let mut fees = [ZERO; OUTPUTS];
    let mut amounts = [debit, signed_amount, charged_fee, debit, debit, debit];
    let change_owner: [Byte; 32] = fixed(&state.change_owner).try_into().unwrap();
    let vault_owner: [Byte; 32] = fixed(&state.vault_owner).try_into().unwrap();
    for (slot, (commitment, recovery_digest)) in commitments.iter().enumerate() {
        let output = note(&mut c, &chain, &genesis);
        recipients[slot] = c.input();
        fees[slot] = c.input();
        let either = c.or(recipients[slot], fees[slot]);
        let is_change = c.xor(either, ONE);
        for ((actual, expected_change), expected_fee) in output.owner.iter().flatten()
            .zip(change_owner.iter().flatten()).zip(vault_owner.iter().flatten())
        {
            let wrong_change = c.xor(*actual, *expected_change);
            let wrong_fee = c.xor(*actual, *expected_fee);
            let mismatch_change = c.and(is_change, wrong_change);
            let mismatch_fee = c.and(fees[slot], wrong_fee);
            c.assert_equal(mismatch_change, ZERO);
            c.assert_equal(mismatch_fee, ZERO);
        }
        c.assert_bytes(&output.commitment, commitment);
        c.assert_bytes(&output.recovery, recovery_digest);
        amounts[3 + slot] = output.amount;
        recovery_binding::constrain(&mut c, &chain, &genesis, slot as u8, &output, &ciphers[slot], None);
    }
    nov_b2_value::constrain_shared(&mut c, &amounts, recipients, fees);
    debug_assert_eq!(state.alias, payment.alias);
    Ok(c)
}

fn balance(c: &mut Circuit, state: &State, version: u64, expected: &[Byte; 64]) -> [Byte; 16] {
    let amount: [Byte; 16] = c.bytes();
    let salt: [Byte; 32] = c.bytes();
    c.require_nonzero(salt.into_iter().flatten());
    let mut input = fixed(BALANCE_DOMAIN);
    input.extend(fixed(&state.chain.to_be_bytes()));
    input.extend(fixed(&state.genesis));
    input.extend(fixed(&state.account));
    input.extend(fixed(&version.to_be_bytes()));
    input.extend(amount);
    input.extend(salt);
    let actual = crate::binary_keccak::sponge::<72, 0x06, 64>(c, &input);
    c.assert_bytes(&actual, expected);
    amount
}

fn constrain_add(c: &mut Circuit, sum: [Byte; 16], left: [Byte; 16], right: [Byte; 16]) {
    let mut carry = ZERO;
    for index in 0..128 {
        let byte = 15 - index / 8;
        let bit = index % 8;
        let a = left[byte][bit];
        let b = right[byte][bit];
        let either = c.xor(a, b);
        let partial = c.xor(either, carry);
        c.assert_equal(partial, sum[byte][bit]);
        carry = c.select(either, b, carry);
    }
    c.assert_equal(carry, ZERO);
}

fn public_bits(payment: &Payment) -> Vec<u8> {
    let mut bits = Vec::new();
    for output in &payment.outputs {
        push_bits(&mut bits, &output.commitment);
        push_bits(&mut bits, &nov_b2_admission::recovery_digest(&output.envelope));
    }
    push_bits(&mut bits, &payment.old);
    push_bits(&mut bits, &payment.new);
    for output in &payment.outputs {
        let (capsule, encrypted) = output.envelope[8..].split_at(1088);
        push_bits(&mut bits, capsule);
        push_bits(&mut bits, &Sha256::digest(capsule));
        push_bits(&mut bits, encrypted);
    }
    bits
}

fn assignment(state: &State, payment: &Payment, witness: &Witness<'_>) -> Result<Zeroizing<Vec<u8>>> {
    let mut bits = Zeroizing::new(public_bits(payment));
    for opening in [witness.old, witness.new] {
        push_bits(&mut bits, &opening.amount.to_be_bytes());
        push_bits(&mut bits, opening.salt());
    }
    let debit = witness.old.amount.checked_sub(witness.new.amount).ok_or("balance underflow")?;
    let (whole, remainder) = state.fee_policy.quotient_and_remainder(witness.recipient_amount)
        .ok_or("fee quotient overflow")?;
    for amount in [debit, witness.recipient_amount, witness.fee_amount, witness.fee_limit, whole] {
        push_bits(&mut bits, &amount.to_be_bytes());
    }
    push_bits(&mut bits, &remainder.to_be_bytes());
    for (note, role, opening) in &witness.outputs {
        note_bits(&mut bits, note);
        bits.push(u8::from(matches!(role, Role::Recipient)));
        bits.push(u8::from(matches!(role, Role::FeeVault)));
        opening.append_bits(&mut bits).ok_or("invalid recovery opening")?;
    }
    Ok(bits)
}

pub fn prove(state: &State, payment: &Payment, witness: &Witness<'_>) -> Result<(Vec<u8>, usize, usize)> {
    payment.check(state)?;
    let input = assignment(state, payment, witness)?;
    rank_one_proof::prove_assignment_consuming(compile(state, payment)?, input, payment.context(), MODE)
        .map_err(|error| error.to_string().into())
}

pub fn verify(state: &State, payment: &Payment) -> Result<()> {
    payment.check(state)?;
    if !rank_one_proof::verify_consuming(compile(state, payment)?, &public_bits(payment),
        payment.context(), &payment.proof, MODE) {
        return Err("account proof rejected".into());
    }
    Ok(())
}

pub fn check_witness(state: &State, payment: &Payment, witness: &Witness<'_>) -> Result<()> {
    let circuit = compile(state, payment)?;
    let input = assignment(state, payment, witness)?;
    let trace = circuit.assign(&input).ok_or("invalid account trace shape")?;
    if !circuit.check(&public_bits(payment), &trace) {
        return Err("account trace violates constraints".into());
    }
    Ok(())
}

#[test]
fn account_conservation_rejects_128_bit_wrapping() {
    let mut circuit = Circuit::new();
    circuit.finish_public_inputs();
    let sum = circuit.bytes();
    let left = circuit.bytes();
    let right = circuit.bytes();
    constrain_add(&mut circuit, sum, left, right);
    for (sum, left, right, accepted) in [
        (100u128, 0u128, 100u128, true),
        (1, 0, 0, false),
        (0, u128::MAX, 1, false),
        (u128::MAX, u128::MAX, 0, true),
    ] {
        let mut input = Vec::new();
        for amount in [sum, left, right] {
            push_bits(&mut input, &amount.to_be_bytes());
        }
        let trace = circuit.assign(&input).unwrap();
        assert_eq!(circuit.check(&[], &trace), accepted);
    }
}
