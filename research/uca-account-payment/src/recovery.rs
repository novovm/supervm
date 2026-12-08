use crate::{
    account::{Hash, Output, Result, State, random},
    nov_b2_admission,
    nov_b2_relation::{Note, OWNER, RecoveryOpening, account_prototype::note_commitment},
};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use ml_kem::{
    Decapsulate, KeyExport,
    ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub(crate) const HEADER: &[u8; 8] = b"NVNPQK02";
const INFO: &[u8] = b"NOVOVM/note-recovery/ML-KEM-768/ChaCha20Poly1305/v1\0";
const KEY_COMMIT: &[u8] = b"NOVOVM/private-nullifier-key/v1\0";
pub type Envelope = [u8; 1193];

pub struct Receiver {
    address: Hash,
    epoch: u64,
    seed: Zeroizing<[u8; 64]>,
    note_seed: Zeroizing<Hash>,
}

pub struct ReceivingCard {
    address: Hash,
    epoch: u64,
    key: [u8; 1184],
    note_key: Hash,
}

impl Receiver {
    pub fn new(epoch: u64) -> Result<Self> {
        if epoch == 0 {
            return Err("invalid viewing epoch".into());
        }
        Ok(Self {
            address: random()?,
            epoch,
            seed: Zeroizing::new(random()?),
            note_seed: Zeroizing::new(random()?),
        })
    }

    pub fn owner(&self) -> Hash {
        hash(OWNER, &[&[32], &self.address])
    }

    #[cfg(test)]
    pub(crate) fn fixture_nullifier(
        &self,
        state: &State,
        note: &Hash,
    ) -> crate::account::Commitment {
        crate::account::digest(
            b"NOVOVM/research/hidden-continuity/nullifier/v1",
            &[
                &state.chain.to_be_bytes(),
                &state.genesis,
                note,
                &*self.note_seed,
            ],
        )
    }

    fn note_key(&self) -> Hash {
        hash(KEY_COMMIT, &[&*self.note_seed])
    }

    pub fn card(&self) -> ReceivingCard {
        let secret = DecapsulationKey::from_seed((*self.seed).into());
        ReceivingCard {
            address: self.address,
            epoch: self.epoch,
            key: secret
                .encapsulation_key()
                .to_bytes()
                .as_slice()
                .try_into()
                .unwrap(),
            note_key: self.note_key(),
        }
    }

    pub fn recover(&self, state: &State, slot: u8, output: &Output) -> Result<Note> {
        if !output.envelope.starts_with(HEADER) {
            return Err("invalid recovery header".into());
        }
        let secret = DecapsulationKey::from_seed((*self.seed).into());
        let capsule = &output.envelope[8..1096];
        let shared = Zeroizing::new(secret.decapsulate(&Ciphertext::try_from(capsule)?).to_vec());
        let (cipher, material) = cipher(capsule, &shared)?;
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(
                    Nonce::from_slice(&material[32..]),
                    Payload {
                        msg: &output.envelope[1096..],
                        aad: &self.card().aad(state, slot),
                    },
                )
                .map_err(|_| "recovery authentication failed")?,
        );
        if plaintext.len() != 81 || plaintext[0] != 32 || plaintext[1..33] != self.address {
            return Err("invalid recovery plaintext".into());
        }
        let note = Note {
            owner: self.owner(),
            amount: u128::from_be_bytes(plaintext[33..49].try_into()?),
            blinding: plaintext[49..].try_into()?,
            recovery_digest: nov_b2_admission::recovery_digest(&output.envelope),
            nullifier_key_commitment: self.note_key(),
        };
        if note_commitment(state, &note) != output.commitment {
            return Err("recovery opening differs from output commitment".into());
        }
        Ok(note)
    }
}

impl ReceivingCard {
    pub fn create(
        &self,
        state: &State,
        slot: u8,
        amount: u128,
    ) -> Result<(Output, Note, RecoveryOpening)> {
        let coins = Zeroizing::new(random::<32>()?);
        let receiver = EncapsulationKey::new(&self.key.into())?;
        let (capsule, shared) = receiver.encapsulate_deterministic(&(*coins).into());
        let shared = Zeroizing::new(shared.to_vec());
        let blinding = random()?;
        let mut plaintext = Zeroizing::new([0; 81]);
        plaintext[0] = 32;
        plaintext[1..33].copy_from_slice(&self.address);
        plaintext[33..49].copy_from_slice(&amount.to_be_bytes());
        plaintext[49..].copy_from_slice(&blinding);
        let (cipher, material) = cipher(capsule.as_slice(), &shared)?;
        let encrypted = cipher
            .encrypt(
                Nonce::from_slice(&material[32..]),
                Payload {
                    msg: plaintext.as_ref(),
                    aad: &self.aad(state, slot),
                },
            )
            .map_err(|_| "recovery encryption failed")?;
        let envelope: Envelope = [HEADER.as_slice(), capsule.as_slice(), &encrypted]
            .concat()
            .try_into()
            .map_err(|_| "invalid recovery envelope extent")?;
        let note = Note {
            owner: hash(OWNER, &[&[32], &self.address]),
            amount,
            blinding,
            recovery_digest: nov_b2_admission::recovery_digest(&envelope),
            nullifier_key_commitment: self.note_key,
        };
        let commitment = note_commitment(state, &note);
        Ok((
            Output {
                commitment,
                envelope,
            },
            note,
            RecoveryOpening {
                account: self.address,
                account_len: 32,
                view_epoch: self.epoch,
                key: self.key,
                encapsulation_message: *coins,
            },
        ))
    }

    fn aad(&self, state: &State, slot: u8) -> Vec<u8> {
        [
            b"NVVK\x03".as_slice(),
            &state.chain.to_be_bytes(),
            &state.genesis,
            &[32],
            &self.address,
            &self.epoch.to_be_bytes(),
            &hash(crate::nov_b2_viewing::VIEW_KEY, &[&self.key]),
            &self.note_key,
            HEADER,
            &[slot],
        ]
        .concat()
    }
}

fn hash(domain: &[u8], parts: &[&[u8]]) -> Hash {
    let mut hash = Sha256::new();
    hash.update(domain);
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

fn cipher(capsule: &[u8], shared: &[u8]) -> Result<(ChaCha20Poly1305, Zeroizing<[u8; 44]>)> {
    let mut material = Zeroizing::new([0; 44]);
    Hkdf::<Sha256>::new(Some(&Sha256::digest(capsule)), shared)
        .expand(INFO, &mut *material)
        .map_err(|_| "recovery key derivation failed")?;
    let cipher = ChaCha20Poly1305::new_from_slice(&material[..32])
        .map_err(|_| "invalid recovery key extent")?;
    Ok((cipher, material))
}
