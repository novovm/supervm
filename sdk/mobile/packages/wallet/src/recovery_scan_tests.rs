//! Receiver-side feasibility only. No network decoder, public proof or spending authority.
use super::*;

const TAG: &[u8; 8] = b"TESTSCAN";
const PROFILE: &[u8] = b"NOV/test/scan/exporter/v1";
const LABEL: &[u8] = b"NOV/test/scan/note-blind/v1";

fn send(claim: &NovViewingKeyClaimV2, amount: u128) -> Result<(PrivateNovOutputV1, Vec<u8>)> {
    let scope = recovery_scope(claim.chain_id, &claim.genesis)?;
    let public = <KemSuite as Kem>::PublicKey::from_bytes(&claim.viewing_public_key)?;
    let mut seed = Zeroizing::new([0; 32]);
    OsRng.try_fill_bytes(seed.as_mut())?;
    let (enc, mut sender) = hpke::setup_sender_with_rng::<ChaCha20Poly1305, HkdfSha256, KemSuite>(
        &hpke::OpModeS::Base,
        &public,
        PROFILE,
        &mut StdRng::from_seed(*seed),
    )?;
    let mut blind = Zeroizing::new([0; 32]);
    sender.export(&[LABEL, &scope].concat(), blind.as_mut())?;
    let mut body = Zeroizing::new([0u8; 48]);
    ensure!(matches!(claim.account, AccountId::Bytes32(_)));
    body[..32].copy_from_slice(claim.account.as_bytes());
    body[32..].copy_from_slice(&amount.to_be_bytes());
    let mut wire = TAG.to_vec();
    wire.extend_from_slice(&enc.to_bytes());
    wire.extend(sender.seal(body.as_ref(), &scope)?);
    let mut opening = PrivateNovNoteOpeningV2 {
        owner: claim.account,
        amount,
        blinding: *blind,
        nullifier_key_commitment: claim.nullifier_key_commitment,
    };
    let output = opening.output(claim.chain_id, &claim.genesis, &wire);
    opening.blinding.zeroize();
    Ok((output?, wire))
}

// The caller supplies only the restored view credential and public data.
// No owner, payer, viewing claim, amount, or note opening is passed in.
fn scan(
    view: &NovNoteViewingKeyV1,
    chain: u64,
    genesis: &[u8; 32],
    output: &PrivateNovOutputV1,
    wire: &[u8],
) -> Result<(AccountId, u128)> {
    ensure!(wire.len() == 104 && wire.starts_with(TAG));
    let scope = recovery_scope(chain, genesis)?;
    let enc = <KemSuite as Kem>::EncappedKey::from_bytes(&wire[8..40])?;
    let (sk, _) = KemSuite::derive_keypair(view.key_material().as_ref());
    let mut receiver = hpke::setup_receiver::<ChaCha20Poly1305, HkdfSha256, KemSuite>(
        &hpke::OpModeR::Base,
        &sk,
        &enc,
        PROFILE,
    )?;
    let body = Zeroizing::new(receiver.open(&wire[40..], &scope)?);
    ensure!(body.len() == 48);
    let owner = AccountId::Bytes32(body[..32].try_into()?);
    let mut blind = Zeroizing::new([0; 32]);
    receiver.export(&[LABEL, &scope].concat(), blind.as_mut())?;
    let mut opening = PrivateNovNoteOpeningV2 {
        owner,
        amount: u128::from_be_bytes(body[32..].try_into()?),
        blinding: *blind,
        nullifier_key_commitment: view.nullifier_key_commitment(chain, genesis, &owner)?,
    };
    let result = check_recovered_note(chain, genesis, &owner, output, wire, &opening);
    opening.blinding.zeroize();
    Ok((owner, result?))
}

#[test]
fn restored_view_scans_three_outputs_without_owner_hint() -> Result<()> {
    let genesis = [42; 32];
    let mut records = Vec::new();
    let mut backups = Vec::new();
    for (i, amount) in [1_000_000_000, 47_999_000_000, 1_000_000u128]
        .into_iter()
        .enumerate()
    {
        let account = AccountId::Bytes32([i as u8 + 1; 32]);
        let view = NovNoteViewingKeyV1::generate()?;
        let claim = NovViewingKeyClaimV2 {
            chain_id: 7,
            genesis,
            account,
            authorization_epoch: 1,
            viewing_public_key: view.public_key(),
            nullifier_key_commitment: view.nullifier_key_commitment(7, &genesis, &account)?,
        };
        backups.push((view.protected_seed(), account, amount));
        drop(view);
        let record = send(&claim, amount)?;
        ensure!(record.1.len() == 104 && RECOVERY_BYTES == 137);
        ensure!(record.0 != send(&claim, amount)?.0);
        records.push(record);
    }
    for (i, (seed, expected, amount)) in backups.into_iter().enumerate() {
        let restored = NovNoteViewingKeyV1::restore(seed)?;
        let found: Vec<_> = records
            .iter()
            .filter_map(|(o, b)| scan(&restored, 7, &genesis, o, b).ok())
            .collect();
        ensure!(found == [(expected, amount)]);
        let (out, wire) = &records[i];
        ensure!(restored
            .open_note(wire, &recovery_scope(7, &genesis)?)
            .is_err());
        ensure!(scan(&restored, 8, &genesis, out, wire).is_err());
        ensure!(scan(&restored, 7, &[43; 32], out, wire).is_err());
        ensure!(scan(&restored, 7, &genesis, &records[(i + 1) % 3].0, wire).is_err());
        let mut changed = *out;
        changed.note_commitment[0] ^= 1;
        ensure!(scan(&restored, 7, &genesis, &changed, wire).is_err());
        for offset in [0, 8, 40, 72, 103] {
            let mut corrupted = wire.clone();
            corrupted[offset] ^= 1;
            ensure!(scan(&restored, 7, &genesis, out, &corrupted).is_err());
        }
        let replacement = NovNoteViewingKeyV1::generate()?;
        ensure!(scan(&replacement, 7, &genesis, out, wire).is_err());
    }
    Ok(())
}

#[test]
fn current_wire_discovery_preserves_account_checks() -> Result<()> {
    let genesis = [11; 32];
    let account = AccountId::Bytes32([13; 32]);
    let other = AccountId::Bytes32([14; 32]);
    let view = NovNoteViewingKeyV1::generate()?;
    let claim = NovViewingKeyClaimV2 {
        chain_id: 7,
        genesis,
        account,
        authorization_epoch: 1,
        viewing_public_key: view.public_key(),
        nullifier_key_commitment: view.nullifier_key_commitment(7, &genesis, &account)?,
    };
    let seed = view.protected_seed();
    drop(view);
    let mut rng = rand10::make_rng::<StdRng>();
    let note = prepare_for_claim(&claim, 49_000_000_000, |plaintext, aad| {
        seal_note(claim.viewing_public_key, plaintext, aad, &mut rng)
    })?;
    let output = note.output;
    let wire = note.recovery_ciphertext.clone();
    drop(note);
    let restored = NovNoteViewingKeyV1::restore(seed)?;
    let found = restored.discover_note_account(7, &genesis, &output, &wire)?;
    ensure!(found == account);
    let mut opened = recover_private_note(7, &genesis, &found, &restored, &output, &wire)?;
    ensure!(opened.amount == 49_000_000_000);
    opened.blinding.zeroize();
    opened.amount.zeroize();
    ensure!(recover_private_note(7, &genesis, &other, &restored, &output, &wire).is_err());
    let replacement = NovNoteViewingKeyV1::generate()?;
    ensure!(replacement
        .discover_note_account(7, &genesis, &output, &wire)
        .is_err());
    ensure!(restored
        .discover_note_account(8, &genesis, &output, &wire)
        .is_err());
    let mut tampered = output;
    tampered.recovery_ciphertext_digest[0] ^= 1;
    ensure!(restored
        .discover_note_account(7, &genesis, &tampered, &wire)
        .is_err());
    Ok(())
}
