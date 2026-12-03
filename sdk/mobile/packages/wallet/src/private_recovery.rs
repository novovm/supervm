//! Recipient-only recovery of a private NOV note. The network sees ciphertext
//! and the committed output, never these plaintext fields.
use crate::{check_recovered_note, PrivateNovNoteOpeningV1, PrivateNovOutputV1};
use anyhow::{bail, ensure, Result};
use hpke::{
    aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256, Deserializable, Kem,
    Serializable,
};
use novovm_protocol::native_query::AccountId;
use rand::{
    rngs::{OsRng, StdRng},
    SeedableRng, TryRngCore,
};
use zeroize::{Zeroize, Zeroizing};

type KemSuite = X25519HkdfSha256;
const HEADER: &[u8; 8] = b"NVNREC01";
const INFO: &[u8] = b"novovm.nov.private-note-recovery.v1\0";
const VIEW_KEY_DOMAIN: &[u8] = b"novovm.nov.private-view-key.v1\0";
const NOTE_BYTES: usize = 1 + 32 + 16 + 32;
const ENCAPSULATION_END: usize = HEADER.len() + 32;
const RECOVERY_BYTES: usize = ENCAPSULATION_END + NOTE_BYTES + 16;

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
) -> Result<Vec<u8>> {
    let public = <KemSuite as Kem>::PublicKey::from_bytes(&viewing_key)?;
    let mut rng = StdRng::try_from_os_rng()?;
    let (enc, ciphertext) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, KemSuite, _>(
        &hpke::OpModeS::Base,
        &public,
        INFO,
        plaintext,
        aad,
        &mut rng,
    )?;
    let mut sealed = Vec::with_capacity(RECOVERY_BYTES);
    sealed.extend_from_slice(HEADER);
    sealed.extend_from_slice(&enc.to_bytes());
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
}

pub struct PreparedPrivateNote {
    pub output: PrivateNovOutputV1,
    pub recovery_ciphertext: Vec<u8>,
    opening: PrivateNovNoteOpeningV1,
}

impl PreparedPrivateNote {
    /// For the local prover only. The network submits the output and ciphertext.
    pub fn opening(&self) -> &PrivateNovNoteOpeningV1 {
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

/// The caller must resolve the viewing key from the authenticated recipient.
/// The wallet generates a new secret blinding value for each output.
pub fn prepare_private_note(
    chain_id: u64,
    genesis: &[u8; 32],
    recipient: AccountId,
    authenticated_viewing_key: [u8; 32],
    amount: u128,
) -> Result<PreparedPrivateNote> {
    let aad = recovery_scope(chain_id, genesis)?;
    let mut blind = Zeroizing::new([0; 32]);
    OsRng.try_fill_bytes(blind.as_mut())?;
    let mut plaintext = Zeroizing::new([0; NOTE_BYTES]);
    let account = recipient.as_bytes();
    plaintext[0] = account.len() as u8;
    plaintext[1..1 + account.len()].copy_from_slice(account);
    plaintext[33..49].copy_from_slice(&amount.to_be_bytes());
    plaintext[49..].copy_from_slice(blind.as_ref());

    let recovery_ciphertext = seal_note(authenticated_viewing_key, &plaintext, &aad)?;
    let opening = PrivateNovNoteOpeningV1 {
        owner: recipient,
        amount,
        blinding: *blind,
    };
    let output = opening.output(chain_id, genesis, &recovery_ciphertext)?;
    Ok(PreparedPrivateNote {
        output,
        recovery_ciphertext,
        opening,
    })
}

/// Decrypt and bind an authenticated chain output to the selected account.
/// The returned opening remains private for later wallet-local proof creation.
pub fn recover_private_note(
    chain_id: u64,
    genesis: &[u8; 32],
    account: &AccountId,
    viewing_key: &NovNoteViewingKeyV1,
    output: &PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<PrivateNovNoteOpeningV1> {
    let aad = recovery_scope(chain_id, genesis)?;
    let plaintext = viewing_key.open_note(ciphertext, &aad)?;
    let &[size, ref bytes @ ..] = plaintext.as_slice() else {
        bail!("missing NOV recovery opening");
    };
    let bytes: &[u8; 80] = bytes.try_into()?;
    let owner = match size {
        20 if bytes[20..32] == [0; 12] => AccountId::Bytes20(bytes[..20].try_into()?),
        32 => AccountId::Bytes32(bytes[..32].try_into()?),
        _ => bail!("invalid NOV recovery account"),
    };
    let mut opening = PrivateNovNoteOpeningV1 {
        owner,
        amount: u128::from_be_bytes(bytes[32..48].try_into()?),
        blinding: bytes[48..].try_into()?,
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
