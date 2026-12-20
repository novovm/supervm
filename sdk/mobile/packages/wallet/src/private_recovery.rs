//! Recipient-only recovery of a private NOV note. The network sees ciphertext
//! and the committed output, never these plaintext fields.
use crate::{check_recovered_note, PrivateNovNoteOpeningV2, PrivateNovOutputV1};
use anyhow::{bail, ensure, Result};
use hpke::{
    aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256, Deserializable, Kem,
    Serializable,
};
use novovm_exec::pq_signature::{AoemMldsaParameterSet, MldsaRuntime};
pub use novovm_protocol::private_nov::{NovViewingKeyClaimV2, NOV_VIEWING_KEY_CONTEXT_V2};
use novovm_protocol::{
    native_query::AccountId,
    private_nov::{
        private_nov_nullifier_key_commitment_v1, private_nov_nullifier_key_v1,
        PrivateNovNoteWitnessV1,
    },
    uca_spend::spend_key_ref_v1,
};
use rand::{rngs::OsRng, TryRngCore};
use rand10::{rngs::StdRng, SeedableRng};
use zeroize::{Zeroize, Zeroizing};

type KemSuite = X25519HkdfSha256;
const HEADER: &[u8; 8] = b"NVNREC01";
const INFO: &[u8] = b"novovm.nov.private-note-recovery.v1\0";
const VIEW_KEY_DOMAIN: &[u8] = b"novovm.nov.private-view-key.v1\0";
const NOTE_BYTES: usize = 1 + 32 + 16 + 32;
const ENCAPSULATION_END: usize = HEADER.len() + 32;
pub(crate) const RECOVERY_BYTES: usize = ENCAPSULATION_END + NOTE_BYTES + 16;

/// NOV wallet viewing seed. It decrypts recovery bodies and cannot authorize
/// NOV spending. Persist it only through the user's protected wallet storage.
pub struct NovNoteViewingKeyV1(Zeroizing<[u8; 32]>);

impl NovNoteViewingKeyV1 {
    pub fn generate() -> Result<Self> {
        let mut seed = Zeroizing::new([0; 32]);
        OsRng.try_fill_bytes(seed.as_mut())?;
        Self::restore(seed)
    }

    pub fn restore(seed: Zeroizing<[u8; 32]>) -> Result<Self> {
        ensure!(*seed != [0; 32], "empty NOV viewing seed");
        Ok(Self(seed))
    }

    pub fn protected_seed(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    fn key_material(&self) -> Zeroizing<[u8; VIEW_KEY_DOMAIN.len() + 32]> {
        let mut ikm = Zeroizing::new([0; VIEW_KEY_DOMAIN.len() + 32]);
        ikm[..VIEW_KEY_DOMAIN.len()].copy_from_slice(VIEW_KEY_DOMAIN);
        ikm[VIEW_KEY_DOMAIN.len()..].copy_from_slice(self.0.as_ref());
        ikm
    }

    pub fn public_key(&self) -> [u8; 32] {
        KemSuite::derive_keypair(self.key_material().as_ref())
            .1
            .to_bytes()
            .into()
    }

    /// Keep the derived spend identifier secret in protected wallet memory.
    /// It cannot sign a payment and remains stable across controller changes.
    pub fn nullifier_key(
        &self,
        chain_id: u64,
        genesis: &[u8; 32],
        account: &AccountId,
    ) -> Result<Zeroizing<[u8; 32]>> {
        Ok(Zeroizing::new(private_nov_nullifier_key_v1(
            chain_id, genesis, account, &self.0,
        )?))
    }

    pub fn nullifier_key_commitment(
        &self,
        chain_id: u64,
        genesis: &[u8; 32],
        account: &AccountId,
    ) -> Result<[u8; 32]> {
        let key = self.nullifier_key(chain_id, genesis, account)?;
        Ok(private_nov_nullifier_key_commitment_v1(&key))
    }

    fn open_note(&self, sealed: &[u8], aad: &[u8; 40]) -> Result<Zeroizing<Vec<u8>>> {
        ensure!(
            sealed.len() == RECOVERY_BYTES && sealed.starts_with(HEADER),
            "invalid NOV recovery envelope"
        );
        let (secret, _) = KemSuite::derive_keypair(self.key_material().as_ref());
        let enc =
            <KemSuite as Kem>::EncappedKey::from_bytes(&sealed[HEADER.len()..ENCAPSULATION_END])?;
        Ok(Zeroizing::new(hpke::single_shot_open::<
            ChaCha20Poly1305,
            HkdfSha256,
            KemSuite,
        >(
            &hpke::OpModeR::Base,
            &secret,
            &enc,
            INFO,
            &sealed[ENCAPSULATION_END..],
            aad,
        )?))
    }
}

fn seal_note(
    viewing_key: [u8; 32],
    plaintext: &[u8; NOTE_BYTES],
    aad: &[u8; 40],
    rng: &mut StdRng,
) -> Result<Vec<u8>> {
    let public = <KemSuite as Kem>::PublicKey::from_bytes(&viewing_key)?;
    let (enc, ciphertext) = hpke::single_shot_seal_with_rng::<
        ChaCha20Poly1305,
        HkdfSha256,
        KemSuite,
    >(&hpke::OpModeS::Base, &public, INFO, plaintext, aad, rng)?;
    let mut sealed = Vec::with_capacity(RECOVERY_BYTES);
    sealed.extend_from_slice(HEADER);
    sealed.extend_from_slice(&enc.to_bytes());
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
}

pub struct PreparedPrivateNote {
    pub output: PrivateNovOutputV1,
    pub recovery_ciphertext: Vec<u8>,
    pub(crate) opening: PrivateNovNoteOpeningV2,
}

impl PreparedPrivateNote {
    /// Local payment witness. Only the public output and ciphertext may leave
    /// the protected wallet.
    pub fn witness(&self) -> PrivateNovNoteWitnessV1<'_> {
        PrivateNovNoteWitnessV1 {
            opening: &self.opening,
            output: self.output,
            recovery_ciphertext: &self.recovery_ciphertext,
        }
    }

    /// For the local prover only. The network submits the output and ciphertext.
    pub fn opening(&self) -> &PrivateNovNoteOpeningV2 {
        &self.opening
    }
}

impl Drop for PreparedPrivateNote {
    fn drop(&mut self) {
        self.opening.blinding.zeroize();
        self.opening.amount.zeroize();
    }
}

fn recovery_scope(chain_id: u64, genesis: &[u8; 32]) -> Result<[u8; 40]> {
    ensure!(
        chain_id != 0 && *genesis != [0; 32],
        "invalid NOV recovery chain"
    );
    let mut aad = [0; 40];
    aad[..8].copy_from_slice(&chain_id.to_be_bytes());
    aad[8..].copy_from_slice(genesis);
    Ok(aad)
}

/// Read by the caller from its current, independently authenticated account
/// state. An unauthenticated RPC response or the viewing-key claim itself
/// cannot supply this authority.
pub struct ExpectedNovRecipientAuthority<'a> {
    pub chain_id: u64,
    pub genesis: &'a [u8; 32],
    pub account: &'a AccountId,
    pub active: bool,
    pub authorization_epoch: u64,
    pub management_key_ref: [u8; 32],
}

/// A detached representation of the account controller's viewing-key signature.
pub struct SignedNovViewingKey<'a> {
    pub claim: &'a NovViewingKeyClaimV2,
    pub controller_public_key: &'a [u8],
    pub signature: &'a [u8],
}

/// Verify a recipient's viewing key under the current certified controller.
/// This check can be used independently of amount selection and note creation.
pub fn verify_receiving_viewing_key(
    verifier: &MldsaRuntime,
    expected: &ExpectedNovRecipientAuthority<'_>,
    recipient: &SignedNovViewingKey<'_>,
) -> Result<[u8; 32]> {
    let claim = recipient.claim;
    ensure!(
        verifier.parameters() == AoemMldsaParameterSet::MlDsa65
            && matches!(expected.account, AccountId::Bytes32(id) if *id != [0; 32])
            && expected.active
            && claim.chain_id == expected.chain_id
            && &claim.genesis == expected.genesis
            && &claim.account == expected.account
            && claim.authorization_epoch == expected.authorization_epoch
            && spend_key_ref_v1(recipient.controller_public_key)? == expected.management_key_ref,
        "NOV viewing claim does not match current recipient authority"
    );
    verifier.verify(
        recipient.controller_public_key,
        &claim.signing_bytes()?,
        NOV_VIEWING_KEY_CONTEXT_V2,
        recipient.signature,
    )?;
    Ok(claim.viewing_public_key)
}

/// Authenticate the receiving account's viewing key before encrypting. The
/// wallet generates a fresh secret blinding value for every output.
pub fn prepare_private_note(
    verifier: &MldsaRuntime,
    expected: &ExpectedNovRecipientAuthority<'_>,
    recipient: &SignedNovViewingKey<'_>,
    amount: u128,
) -> Result<PreparedPrivateNote> {
    let viewing_key = verify_receiving_viewing_key(verifier, expected, recipient)?;
    let mut rng = StdRng::try_from_rng(&mut rand10::rngs::SysRng)?;
    prepare_for_claim(recipient.claim, amount, |plaintext, aad| {
        seal_note(viewing_key, plaintext, aad, &mut rng)
    })
}

/// Protected local issuance or payment qualification only. Recompute the envelope from the actual opening and
/// authenticated public inputs before discarding the ephemeral seed. This is
/// a local sender consistency check, never evidence for public admission.
#[cfg(feature = "payment-delivery-qualification")]
pub fn prepare_reward_note(
    verifier: &MldsaRuntime,
    expected: &ExpectedNovRecipientAuthority<'_>,
    recipient: &SignedNovViewingKey<'_>,
    amount: u128,
    prove: impl FnOnce(&[u128; 13], &[u8; 241]) -> Result<()>,
) -> Result<PreparedPrivateNote> {
    verify_receiving_viewing_key(verifier, expected, recipient)?;
    prepare_verified_note(recipient.claim, amount, prove)
}

// Authenticate both grants before spending any work on the first proof.
// Only immutable claims from this call reach the private sealing helper.
pub(crate) fn prepare_reward_pair(
    verifier: &MldsaRuntime,
    recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
    local_view: Option<&NovNoteViewingKeyV1>,
    amounts: [u128; 2],
    mut prove: impl FnMut(&[u128; 13], &[u8; 241]) -> Result<()>,
) -> Result<[PreparedPrivateNote; 2]> {
    let [(user, applicant), (treasury, vault)] = recipients;
    if let Some(view) = local_view {
        check_local_view(verifier, user, applicant, view)?;
    } else {
        verify_receiving_viewing_key(verifier, user, applicant)?;
    }
    verify_receiving_viewing_key(verifier, treasury, vault)?;
    Ok([
        prepare_verified_note(applicant.claim, amounts[0], &mut prove)?,
        prepare_verified_note(vault.claim, amounts[1], &mut prove)?,
    ])
}

fn prepare_verified_note(
    claim: &NovViewingKeyClaimV2,
    amount: u128,
    prove: impl FnOnce(&[u128; 13], &[u8; 241]) -> Result<()>,
) -> Result<PreparedPrivateNote> {
    let viewing_key = claim.viewing_public_key;
    let mut seed = Zeroizing::new([0u8; 32]);
    OsRng.try_fill_bytes(seed.as_mut())?;
    let note = prepare_for_claim(claim, amount, |plaintext, aad| {
        seal_note(viewing_key, plaintext, aad, &mut StdRng::from_seed(*seed))
    })?;
    check_sender_seal(&note, claim, amount, &seed)?;
    with_sender_witness(&note, claim, &seed, prove)?;
    Ok(note)
}

// Replay the KEM key generation, not just the raw RNG seed. The
// encapsulation check fails closed if the HPKE implementation ever changes
// its randomness consumption. No scalar is retained by PreparedPrivateNote.
fn with_sender_witness(
    note: &PreparedPrivateNote,
    claim: &NovViewingKeyClaimV2,
    seed: &[u8; 32],
    prove: impl FnOnce(&[u128; 13], &[u8; 241]) -> Result<()>,
) -> Result<()> {
    use novovm_protocol::native_economics::reward::packet::delivery_instance;
    let (sk, enc) = KemSuite::gen_keypair_with_rng(&mut StdRng::from_seed(*seed));
    ensure!(
        note.recovery_ciphertext
            .get(HEADER.len()..ENCAPSULATION_END)
            == Some(enc.to_bytes().as_slice()),
        "HPKE encapsulation mismatch"
    );
    let mut witness = Zeroizing::new([0u8; 241]);
    let mut scalar = sk.to_bytes();
    witness[209..].copy_from_slice(&scalar);
    scalar.as_mut_slice().zeroize();
    let dh = Zeroizing::new(x25519_dalek::x25519(
        witness[209..].try_into()?,
        claim.viewing_public_key,
    ));
    ensure!(*dh != [0; 32], "invalid DH");
    let opening = note.opening();
    witness[..81].copy_from_slice(&*encode_plaintext(
        &opening.owner,
        opening.amount,
        &opening.blinding,
    ));
    witness[81..113].copy_from_slice(dh.as_ref());
    witness[113..145].copy_from_slice(&enc.to_bytes());
    witness[145..177].copy_from_slice(&claim.viewing_public_key);
    witness[177..209].copy_from_slice(&claim.nullifier_key_commitment);
    let public = delivery_instance(claim, &note.output, opening.amount)?;
    prove(&public, &witness)
}

fn check_sender_seal(
    note: &PreparedPrivateNote,
    claim: &NovViewingKeyClaimV2,
    amount: u128,
    seed: &[u8; 32],
) -> Result<()> {
    let opening = note.opening();
    ensure!(
        opening.owner == claim.account
            && opening.amount == amount
            && opening.nullifier_key_commitment == claim.nullifier_key_commitment,
        "reward opening differs from recipient or amount"
    );
    let aad = recovery_scope(claim.chain_id, &claim.genesis)?;
    let plaintext = encode_plaintext(&opening.owner, opening.amount, &opening.blinding);
    let replay = seal_note(
        claim.viewing_public_key,
        &plaintext,
        &aad,
        &mut StdRng::from_seed(*seed),
    )?;
    ensure!(
        note.recovery_ciphertext == replay,
        "reward HPKE envelope mismatch"
    );
    Ok(())
}

fn encode_plaintext(
    owner: &AccountId,
    amount: u128,
    blind: &[u8; 32],
) -> Zeroizing<[u8; NOTE_BYTES]> {
    let mut plaintext = Zeroizing::new([0; NOTE_BYTES]);
    let account = owner.as_bytes();
    plaintext[0] = account.len() as u8;
    plaintext[1..1 + account.len()].copy_from_slice(account);
    plaintext[33..49].copy_from_slice(&amount.to_be_bytes());
    plaintext[49..].copy_from_slice(blind);
    plaintext
}

fn prepare_for_claim(
    claim: &NovViewingKeyClaimV2,
    amount: u128,
    seal: impl FnOnce(&[u8; NOTE_BYTES], &[u8; 40]) -> Result<Vec<u8>>,
) -> Result<PreparedPrivateNote> {
    let aad = recovery_scope(claim.chain_id, &claim.genesis)?;
    let mut blind = Zeroizing::new([0; 32]);
    OsRng.try_fill_bytes(blind.as_mut())?;
    let plaintext = encode_plaintext(&claim.account, amount, &blind);
    let recovery_ciphertext = seal(&plaintext, &aad)?;
    let opening = PrivateNovNoteOpeningV2 {
        owner: claim.account,
        amount,
        blinding: *blind,
        nullifier_key_commitment: claim.nullifier_key_commitment,
    };
    let output = opening.output(claim.chain_id, &claim.genesis, &recovery_ciphertext)?;
    Ok(PreparedPrivateNote {
        output,
        recovery_ciphertext,
        opening,
    })
}

/// Check delivery against an independently authenticated UCA asset controller.
/// This is recipient-side evidence only. It grants no authority to spend.
pub fn recover_authorized_private_note(
    verifier: &MldsaRuntime,
    expected: &ExpectedNovRecipientAuthority<'_>,
    recipient: &SignedNovViewingKey<'_>,
    viewing_key: &NovNoteViewingKeyV1,
    output: &PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<PrivateNovNoteOpeningV2> {
    check_local_view(verifier, expected, recipient, viewing_key)?;
    recover_private_note(
        expected.chain_id,
        expected.genesis,
        expected.account,
        viewing_key,
        output,
        ciphertext,
    )
}

pub(crate) fn check_local_view(
    verifier: &MldsaRuntime,
    expected: &ExpectedNovRecipientAuthority<'_>,
    recipient: &SignedNovViewingKey<'_>,
    viewing_key: &NovNoteViewingKeyV1,
) -> Result<()> {
    let key = verify_receiving_viewing_key(verifier, expected, recipient)?;
    ensure!(
        key == viewing_key.public_key()
            && recipient.claim.nullifier_key_commitment
                == viewing_key.nullifier_key_commitment(
                    expected.chain_id,
                    expected.genesis,
                    expected.account,
                )?,
        "NOV recovery key does not match the authenticated UCA viewing grant"
    );
    Ok(())
}

#[cfg(feature = "native-client")]
impl crate::LocalPrivateNovWitness<'_> {
    /// Local custody check only. The caller authenticates membership and the
    /// current controller separately, before asking a protected key to sign.
    pub(crate) fn verify_input_custody(&self, chain: u64, genesis: &[u8; 32]) -> Result<()> {
        let payment = self.payment;
        ensure!(
            !payment.consumed.is_empty()
                && payment.consumed.len() == payment.input_nullifier_keys.len(),
            "missing private NOV input or nullifier key"
        );
        for (note, &key) in payment.consumed.iter().zip(payment.input_nullifier_keys) {
            let expected = note.opening;
            let derived = self
                .viewing_key
                .nullifier_key(chain, genesis, &expected.owner)?;
            ensure!(&*derived == key, "wrong NOV input viewing key");
            let mut recovered = recover_private_note(
                chain,
                genesis,
                &expected.owner,
                self.viewing_key,
                &note.output,
                note.recovery_ciphertext,
            )?;
            let matches = recovered.owner == expected.owner
                && recovered.amount == expected.amount
                && recovered.blinding == expected.blinding
                && recovered.nullifier_key_commitment == expected.nullifier_key_commitment;
            recovered.amount.zeroize();
            recovered.blinding.zeroize();
            recovered.nullifier_key_commitment.zeroize();
            ensure!(matches, "recovered NOV input differs from approved opening");
        }
        Ok(())
    }
}

/// The returned opening remains private for later wallet-local proof creation.
pub fn recover_private_note(
    chain_id: u64,
    genesis: &[u8; 32],
    account: &AccountId,
    viewing_key: &NovNoteViewingKeyV1,
    output: &PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<PrivateNovNoteOpeningV2> {
    decode_note(
        chain_id,
        genesis,
        Some(account),
        viewing_key,
        output,
        ciphertext,
    )
}

impl NovNoteViewingKeyV1 {
    /// Discover a private account hint locally from a native 32-byte account note.
    /// Authenticate the output against finalized state before scanning. This
    /// checks the opening, not freshness, current authority or spendability.
    /// Never publish the returned account or treat scan errors as zero balance.
    pub fn discover_note_account(
        &self,
        chain_id: u64,
        genesis: &[u8; 32],
        output: &PrivateNovOutputV1,
        ciphertext: &[u8],
    ) -> Result<AccountId> {
        let mut note = decode_note(chain_id, genesis, None, self, output, ciphertext)?;
        note.blinding.zeroize();
        note.amount.zeroize();
        Ok(note.owner)
    }
}

fn decode_note(
    chain_id: u64,
    genesis: &[u8; 32],
    expected: Option<&AccountId>,
    viewing_key: &NovNoteViewingKeyV1,
    output: &PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<PrivateNovNoteOpeningV2> {
    let aad = recovery_scope(chain_id, genesis)?;
    let plaintext = viewing_key.open_note(ciphertext, &aad)?;
    let &[size, ref bytes @ ..] = plaintext.as_slice() else {
        bail!("missing NOV recovery opening");
    };
    let bytes: &[u8; 80] = bytes.try_into()?;
    let owner = match size {
        20 if expected.is_some() && bytes[20..32] == [0; 12] => {
            AccountId::Bytes20(bytes[..20].try_into()?)
        }
        32 => AccountId::Bytes32(bytes[..32].try_into()?),
        _ => bail!("invalid NOV recovery account"),
    };
    let account = expected.unwrap_or(&owner);
    let mut opening = PrivateNovNoteOpeningV2 {
        owner,
        amount: u128::from_be_bytes(bytes[32..48].try_into()?),
        blinding: bytes[48..].try_into()?,
        nullifier_key_commitment: viewing_key
            .nullifier_key_commitment(chain_id, genesis, account)?,
    };
    if let Err(error) =
        check_recovered_note(chain_id, genesis, account, output, ciphertext, &opening)
    {
        opening.blinding.zeroize();
        opening.amount.zeroize();
        return Err(error);
    }
    Ok(opening)
}

#[test]
fn reward_sender_replays_exact_hpke_envelope_without_recipient_secret() -> Result<()> {
    let view = NovNoteViewingKeyV1::generate()?;
    let account = AccountId::Bytes32([3; 32]);
    let mut claim = NovViewingKeyClaimV2 {
        chain_id: 7,
        genesis: [1; 32],
        account,
        authorization_epoch: 1,
        viewing_public_key: view.public_key(),
        nullifier_key_commitment: view.nullifier_key_commitment(7, &[1; 32], &account)?,
    };
    let mut seed = Zeroizing::new([0u8; 32]);
    OsRng.try_fill_bytes(seed.as_mut())?;
    let mut note = prepare_for_claim(&claim, 49, |plaintext, aad| {
        seal_note(
            claim.viewing_public_key,
            plaintext,
            aad,
            &mut StdRng::from_seed(*seed),
        )
    })?;
    #[cfg(feature = "native-client")]
    {
        let key = view.nullifier_key(7, &claim.genesis, &account)?;
        let other = NovNoteViewingKeyV1::generate()?;
        let wrong = other.nullifier_key(7, &claim.genesis, &account)?;
        let check = |viewing_key: &NovNoteViewingKeyV1,
                     k: &[u8; 32],
                     input: PrivateNovNoteWitnessV1<'_>| {
            crate::LocalPrivateNovWitness {
                viewing_key,
                payment: &novovm_protocol::private_nov::PrivateNovPaymentWitnessV1 {
                    consumed: &[input],
                    input_nullifier_keys: &[k],
                    produced: &[],
                    recipient_index: 0,
                    fee_outputs: &[],
                },
            }
            .verify_input_custody(7, &claim.genesis)
        };
        check(&view, &key, note.witness())?;
        assert!(check(&other, &key, note.witness()).is_err());
        assert!(check(&other, &wrong, note.witness()).is_err());
        let mut substituted = note.witness();
        let mut opening = recover_private_note(
            7,
            &claim.genesis,
            &account,
            &view,
            &note.output,
            &note.recovery_ciphertext,
        )?;
        opening.owner = AccountId::Bytes32([4; 32]);
        substituted.opening = &opening;
        let swapped = view.nullifier_key(7, &claim.genesis, &opening.owner)?;
        assert!(check(&view, &swapped, substituted).is_err());
    }
    drop(view);
    assert_eq!(note.recovery_ciphertext.len(), RECOVERY_BYTES);
    check_sender_seal(&note, &claim, 49, &seed)?;
    with_sender_witness(&note, &claim, &seed, |instance, secret| {
        ensure!(instance[4] == 49);
        let scalar: [u8; 32] = secret[209..].try_into()?;
        ensure!(
            x25519_dalek::x25519(scalar, x25519_dalek::X25519_BASEPOINT_BYTES) == secret[113..145]
        );
        ensure!(x25519_dalek::x25519(scalar, claim.viewing_public_key) == secret[81..113]);
        Ok(())
    })?;
    let mut wrong_seed = seed.clone();
    wrong_seed[1] ^= 1;
    assert!(
        with_sender_witness(&note, &claim, &wrong_seed, |_, _| panic!(
            "unexpected prover call"
        ))
        .is_err()
    );
    assert!(check_sender_seal(&note, &claim, 50, &seed).is_err());
    for offset in [0, HEADER.len(), ENCAPSULATION_END, RECOVERY_BYTES - 1] {
        note.recovery_ciphertext[offset] ^= 1;
        assert!(check_sender_seal(&note, &claim, 49, &seed).is_err());
        note.recovery_ciphertext[offset] ^= 1;
    }
    claim.genesis[0] ^= 1;
    assert!(check_sender_seal(&note, &claim, 49, &seed).is_err());
    claim.genesis[0] ^= 1;
    note.opening.blinding[0] ^= 1;
    assert!(check_sender_seal(&note, &claim, 49, &seed).is_err());
    note.opening.blinding[0] ^= 1;
    let public = claim.viewing_public_key;
    claim.viewing_public_key = NovNoteViewingKeyV1::generate()?.public_key();
    assert!(check_sender_seal(&note, &claim, 49, &seed).is_err());
    claim.viewing_public_key = public;
    seed[0] ^= 1;
    assert!(check_sender_seal(&note, &claim, 49, &seed).is_err());
    Ok(())
}

#[cfg(test)]
#[path = "recovery_scan_tests.rs"]
mod recovery_scan_tests;
