//! Single-process executable reference for the independent gate.
//! The proof verdict is injected only in this test build. No node uses this ledger.
use crate::{
    account::{Commitment, Hash, Output, Result, State, digest, random},
    nov_b2_relation::{FeePolicy, Note, account_prototype::note_commitment},
    recovery::Receiver,
};
use fips204::{
    ml_dsa_65,
    traits::{KeyGen, SerDes, Signer, Verifier},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

#[path = "hidden_asset_joint_tests.rs"]
mod joint;

const PAY: &[u8] = b"NOVOVM/research/hidden-continuity/spend/v1";
const AUTHORIZE: &[u8] = b"NOVOVM/research/hidden-continuity/controller-intent/v3";
const ROOT: &[u8] = b"NOVOVM/research/hidden-continuity/root/v3";
const NOV: u128 = 1_000_000_000;
const FEE: u128 = NOV;
const FEE_OWNER: usize = 2;
type Key = [u8; ml_dsa_65::PK_LEN];
type Signature = [u8; ml_dsa_65::SIG_LEN];

struct Party {
    receiver: Receiver,
    controller: Key,
    signing: ml_dsa_65::PrivateKey,
}

struct Fixture {
    domain: State, // Only chain and genesis go into the reused note codec.
    parties: [Party; 4],
}

#[derive(Clone)]
struct SecretRequest {
    old: Hash,
    claimed_old_amount: u128,
    send: u128,
    recipient: usize,
    slots: [usize; 3], // recipient, change, fee
    epoch: u64,
    not_before: u64,
    expires: u64,
    max_fee: u128,
    delegation: Signature,
}

#[derive(Clone)]
struct PublicPayment {
    root: Commitment,
    nullifier: Commitment,
    delegated: Key,
    outputs: [Output; 3],
    signature: Signature,
}

impl PublicPayment {
    fn signed_message(&self, fixture: &Fixture) -> Commitment {
        let mut body = [
            &fixture.domain.chain.to_be_bytes()[..],
            &fixture.domain.genesis,
            &FEE.to_be_bytes(),
            &self.root,
            &self.nullifier,
            &self.delegated,
        ]
        .concat();
        for output in &self.outputs {
            body.extend_from_slice(&output.commitment);
            body.extend_from_slice(&output.envelope);
        }
        digest(PAY, &[&body])
    }
}

fn delegation_message(
    f: &Fixture,
    payment: &PublicPayment,
    request: &SecretRequest,
) -> Result<Commitment> {
    let recipient = f
        .parties
        .get(request.recipient)
        .ok_or("unregistered recipient")?;
    let slots = request
        .slots
        .map(u8::try_from)
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(digest(
        AUTHORIZE,
        &[
            &request.old,
            &request.epoch.to_be_bytes(),
            &request.not_before.to_be_bytes(),
            &request.expires.to_be_bytes(),
            &request.max_fee.to_be_bytes(),
            &request.send.to_be_bytes(),
            &recipient.receiver.owner(),
            &slots,
            &payment.signed_message(f),
        ],
    ))
}

fn authorize(f: &Fixture, payment: &PublicPayment, request: &mut SecretRequest) -> Result<()> {
    // Test wallet controls owner 0. The verifier independently resolves owner.
    request.delegation = sign(
        &f.parties[0].signing,
        &delegation_message(f, payment, request)?,
        AUTHORIZE,
    )?;
    Ok(())
}

fn sign(key: &ml_dsa_65::PrivateKey, message: &Commitment, domain: &[u8]) -> Result<Signature> {
    let seed = Zeroizing::new(random()?);
    Ok(key.try_sign_with_seed(&seed, message, domain)?)
}
fn verify(key: Key, message: &Commitment, signature: &Signature, domain: &[u8]) -> Result<bool> {
    Ok(ml_dsa_65::PublicKey::try_from_bytes(key)?.verify(message, signature, domain))
}

fn open(path: &Path) -> Result<Connection> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    connection.execute_batch("PRAGMA synchronous=FULL;")?;
    Ok(connection)
}

fn initialize(connection: &Connection, f: &Fixture) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE notes (
            commitment BLOB PRIMARY KEY, owner INTEGER NOT NULL, amount BLOB NOT NULL,
            blinding BLOB NOT NULL, recovery BLOB NOT NULL, note_key BLOB NOT NULL,
            spent INTEGER NOT NULL CHECK (spent IN (0, 1))
         ) STRICT;
         CREATE TABLE effects (digest BLOB PRIMARY KEY, nullifier BLOB UNIQUE NOT NULL) STRICT;
         CREATE TABLE share_anchors (note BLOB PRIMARY KEY, digest BLOB NOT NULL) STRICT;
         CREATE TABLE share_origins (note BLOB PRIMARY KEY, effect BLOB, role INTEGER,
            CHECK ((effect IS NULL) = (role IS NULL))) STRICT;
         CREATE TABLE controller_epochs (owner INTEGER PRIMARY KEY, epoch INTEGER NOT NULL,
            active INTEGER NOT NULL CHECK(active IN (0,1))) STRICT;",
    )?;
    for owner in 0..f.parties.len() {
        connection.execute("INSERT INTO controller_epochs VALUES (?1,1,1)", [owner])?;
    }
    Ok(())
}

fn controller_epoch(connection: &Connection, owner: usize) -> Result<(u64, bool)> {
    Ok(connection.query_row(
        "SELECT epoch, active FROM controller_epochs WHERE owner=?1",
        [owner],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

fn parent_height(connection: &Connection) -> Result<u64> {
    // The isolated ledger advances one height per committed payment.
    Ok(connection.query_row("SELECT count(*) FROM effects", [], |row| row.get(0))?)
}

fn add_note(db: &Connection, commitment: Hash, owner: usize, note: &Note) -> Result<()> {
    db.execute(
        "INSERT INTO notes VALUES (?1,?2,?3,?4,?5,?6,0)",
        params![
            &commitment[..],
            owner,
            &note.amount.to_be_bytes()[..],
            &note.blinding[..],
            &note.recovery_digest[..],
            &note.nullifier_key_commitment[..]
        ],
    )?;
    Ok(())
}

type Stored = (usize, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, bool);

fn read_note(db: &Connection, f: &Fixture, commitment: &Hash) -> Result<(usize, Note, bool)> {
    let row: Option<Stored> = db
        .query_row(
            "SELECT owner,amount,blinding,recovery,note_key,spent FROM notes WHERE commitment=?1",
            [&commitment[..]],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    let (owner, amount, blinding, recovery, note_key, spent) =
        row.ok_or("old state absent from gate ledger")?;
    let party = f.parties.get(owner).ok_or("unregistered note owner")?;
    let note = Note {
        owner: party.receiver.owner(),
        amount: u128::from_be_bytes(amount.as_slice().try_into()?),
        blinding: blinding.as_slice().try_into()?,
        recovery_digest: recovery.as_slice().try_into()?,
        nullifier_key_commitment: note_key.as_slice().try_into()?,
    };
    if note_commitment(&f.domain, &note) != *commitment {
        return Err("gate note opening differs from authenticated commitment".into());
    }
    Ok((owner, note, spent))
}

fn root(db: &Connection, f: &Fixture) -> Result<Commitment> {
    use sha3::{Digest, Sha3_512};
    let mut hash = Sha3_512::new();
    hash.update(ROOT);
    hash.update(f.domain.chain.to_be_bytes());
    hash.update(f.domain.genesis);
    hash.update(parent_height(db)?.to_be_bytes());
    for (owner, party) in f.parties.iter().enumerate() {
        let (epoch, active) = controller_epoch(db, owner)?;
        hash.update(party.controller);
        hash.update(party.receiver.owner());
        hash.update(epoch.to_be_bytes());
        hash.update([u8::from(active)]);
    }
    let mut statement = db.prepare(
        "SELECT commitment, spent, share_anchors.digest, share_origins.note,
                share_origins.effect, share_origins.role FROM notes
         LEFT JOIN share_anchors ON notes.commitment=share_anchors.note
         LEFT JOIN share_origins ON notes.commitment=share_origins.note ORDER BY commitment",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let commitment: Vec<u8> = row.get(0)?;
        let spent: bool = row.get(1)?;
        hash.update(commitment);
        hash.update([u8::from(spent)]);
        let shares: Option<Vec<u8>> = row.get(2)?;
        if let Some(shares) = shares {
            hash.update([1]);
            hash.update(<[u8; 64]>::try_from(shares.as_slice())?);
        } else {
            hash.update([0]);
        }
        let origin: Option<Vec<u8>> = row.get(3)?;
        let effect: Option<Vec<u8>> = row.get(4)?;
        hash.update([u8::from(origin.is_some()), u8::from(effect.is_some())]);
        if let Some(effect) = effect {
            hash.update(<[u8; 64]>::try_from(effect.as_slice())?);
            hash.update([row.get::<_, u8>(5)?]);
        }
    }
    Ok(hash.finalize().into())
}

/// The boolean stands in for the proof verifier's output. This function and
/// the caller that can force it to true exist only in the test build.
fn apply(
    db: &mut Connection,
    f: &Fixture,
    proof_accepted: bool,
    independent_check_available: bool,
    payment: &PublicPayment,
    request: &SecretRequest,
) -> Result<()> {
    apply_with(db, f, proof_accepted, payment, request, |context| {
        if !independent_check_available {
            return Err("independent check unavailable".into());
        }
        let old = context.old.amount;
        if request.claimed_old_amount != old {
            return Err("claimed old amount differs from gate ledger".into());
        }
        let change = old
            .checked_sub(request.send)
            .and_then(|left| left.checked_sub(FEE))
            .ok_or("insufficient authenticated balance")?;
        let expected = [request.send, change, FEE];
        if context
            .outputs
            .iter()
            .zip(expected)
            .any(|(output, amount)| output.note.amount != amount)
        {
            return Err("encrypted output amount differs from computed value".into());
        }
        Ok(())
    })
}

struct RecoveredOutput {
    commitment: Hash,
    owner: usize,
    note: Note,
}

struct IndependentInput<'a> {
    db: &'a Connection,
    fixture: &'a Fixture,
    old: &'a Note,
    payment: &'a PublicPayment,
    request: &'a SecretRequest,
    outputs: &'a [RecoveredOutput; 3],
}

fn apply_with(
    db: &mut Connection,
    f: &Fixture,
    proof_accepted: bool,
    payment: &PublicPayment,
    request: &SecretRequest,
    verify_independent: impl FnOnce(IndependentInput<'_>) -> Result<()>,
) -> Result<()> {
    if !proof_accepted {
        return Err("proof rejected".into());
    }

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (expected_nullifier, created) =
        review_independent(&tx, f, payment, request, verify_independent)?;
    tx.execute(
        "INSERT INTO effects VALUES (?1,?2)",
        params![&payment.signed_message(f)[..], &expected_nullifier[..]],
    )?;
    let updated = tx.execute(
        "UPDATE notes SET spent=1 WHERE commitment=?1 AND spent=0",
        [&request.old[..]],
    )?;
    if updated != 1 {
        return Err("old state changed before commit".into());
    }
    for output in created {
        add_note(&tx, output.commitment, output.owner, &output.note)?;
    }
    tx.commit()?;
    Ok(())
}

// The review takes neither a proof nor a verifier result. Its caller owns
// the transaction and decides whether any writes may persist.
fn review_independent(
    db: &Connection,
    f: &Fixture,
    payment: &PublicPayment,
    request: &SecretRequest,
    verify_independent: impl FnOnce(IndependentInput<'_>) -> Result<()>,
) -> Result<(Commitment, [RecoveredOutput; 3])> {
    let (owner, old, spent) = read_note(db, f, &request.old)?;
    if spent {
        return Err("old state spent".into());
    }
    if root(db, f)? != payment.root {
        return Err("wrong parent state".into());
    }
    let party = &f.parties[owner];
    let expected_nullifier = party.receiver.fixture_nullifier(&f.domain, &request.old);
    if payment.nullifier != expected_nullifier {
        return Err("wrong nullifier for old state".into());
    }
    if !verify(
        payment.delegated,
        &payment.signed_message(f),
        &payment.signature,
        PAY,
    )? {
        return Err("invalid payment signature".into());
    }
    let (epoch, active) = controller_epoch(db, owner)?;
    if !active || request.epoch != epoch {
        return Err("private controller authorization revoked or stale".into());
    }
    if !verify(
        party.controller,
        &delegation_message(f, payment, request)?,
        &request.delegation,
        AUTHORIZE,
    )? {
        return Err("unauthorized one-time key or transaction intent".into());
    }
    let height = parent_height(db)?
        .checked_add(1)
        .ok_or("authorization height exhausted")?;
    if request.not_before > height
        || request.expires <= height
        || request.expires > request.not_before.saturating_add(256)
    {
        return Err("authorization outside the canonical spend window".into());
    }
    if FEE > request.max_fee {
        return Err("fee exceeds controller authorization".into());
    }
    let mut permutation = request.slots;
    permutation.sort_unstable();
    if permutation != [0, 1, 2] || request.send == 0 {
        return Err("invalid roles or amount".into());
    }
    let recipient = f
        .parties
        .get(request.recipient)
        .ok_or("unregistered recipient")?;
    let checked = [
        (request.recipient, recipient),
        (owner, party),
        (FEE_OWNER, &f.parties[FEE_OWNER]),
    ];
    let mut created = Vec::new();
    for (role, (owner, party)) in checked.into_iter().enumerate() {
        let slot = request.slots[role];
        let output = &payment.outputs[slot];
        let note = party.receiver.recover(&f.domain, slot as u8, output)?;
        created.push(RecoveredOutput {
            commitment: output.commitment,
            owner,
            note,
        });
    }
    let created: [RecoveredOutput; 3] = created.try_into().map_err(|_| "wrong output count")?;
    verify_independent(IndependentInput {
        db,
        fixture: f,
        old: &old,
        payment,
        request,
        outputs: &created,
    })?;

    Ok((expected_nullifier, created))
}

fn key_pair() -> Result<(Key, ml_dsa_65::PrivateKey)> {
    let seed = Zeroizing::new(random()?);
    let (key, secret) = ml_dsa_65::KG::keygen_from_seed(&seed);
    Ok((key.into_bytes(), secret))
}

fn fixture() -> Result<Fixture> {
    let mut parties = Vec::new();
    for _ in 0..4 {
        let receiver = Receiver::new(1)?;
        let (controller, signing) = key_pair()?;
        parties.push(Party {
            receiver,
            controller,
            signing,
        });
    }
    Ok(Fixture {
        domain: State {
            chain: 0x4e4f564c4142,
            genesis: random()?,
            account: [0; 32],
            alias: [0; 20],
            balance: [0; 64],
            version: 0,
            nonce: 0,
            epoch: 0,
            active: false,
            key: [0; ml_dsa_65::PK_LEN],
            change_owner: [0; 32],
            vault_owner: [0; 32],
            fee_policy: FeePolicy {
                rate_bps: 0,
                round_up: false,
                minimum: FEE,
                maximum: FEE,
            },
        },
        parties: parties.try_into().map_err(|_| "wrong number of parties")?,
    })
}

fn build(
    db: &Connection,
    f: &Fixture,
    old: Hash,
    old_amount: u128,
    send: u128,
    change: u128,
    slots: [usize; 3],
) -> Result<(PublicPayment, SecretRequest, ml_dsa_65::PrivateKey)> {
    let (delegated, signing) = key_pair()?;
    let mut outputs = Vec::new();
    for slot in 0..3 {
        let (owner, amount) = if slot == slots[0] {
            (1, send)
        } else if slot == slots[1] {
            (0, change)
        } else {
            (FEE_OWNER, FEE)
        };
        outputs.push(
            f.parties[owner]
                .receiver
                .card()
                .create(&f.domain, slot as u8, amount)?
                .0,
        );
    }
    let mut payment = PublicPayment {
        root: root(db, f)?,
        nullifier: f.parties[0].receiver.fixture_nullifier(&f.domain, &old),
        delegated,
        outputs: outputs.try_into().map_err(|_| "wrong number of outputs")?,
        signature: [0; ml_dsa_65::SIG_LEN],
    };
    payment.signature = sign(&signing, &payment.signed_message(f), PAY)?;
    let mut request = SecretRequest {
        old,
        claimed_old_amount: old_amount,
        send,
        recipient: 1,
        slots,
        epoch: controller_epoch(db, 0)?.0,
        not_before: parent_height(db)?
            .checked_add(1)
            .ok_or("authorization height exhausted")?,
        expires: parent_height(db)?
            .checked_add(2)
            .ok_or("authorization height exhausted")?,
        max_fee: FEE,
        delegation: [0; ml_dsa_65::SIG_LEN],
    };
    authorize(f, &payment, &mut request)?;
    Ok((payment, request, signing))
}

fn public_counts(db: &Connection, f: &Fixture) -> Result<(Commitment, u64, u64)> {
    Ok((
        root(db, f)?,
        db.query_row("SELECT count(*) FROM notes", [], |r| r.get(0))?,
        db.query_row("SELECT count(*) FROM effects", [], |r| r.get(0))?,
    ))
}

fn expect_reject(
    db: &mut Connection,
    f: &Fixture,
    payment: &PublicPayment,
    secret: &SecretRequest,
    available: bool,
    reason: &str,
) -> Result<()> {
    let before = public_counts(db, f)?;
    let result = apply(db, f, true, available, payment, secret);
    let error = result.expect_err("forced positive proof let bad effects commit");
    assert!(
        error.to_string().contains(reason),
        "expected {reason}, got {error}"
    );
    assert_eq!(public_counts(db, f)?, before);
    println!("injected_proof_accepted=true gate_rejected={reason} no_write=true");
    Ok(())
}

struct TemporaryDb(PathBuf);
impl Drop for TemporaryDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn two_payments_and_proof_verdict_fault_injection() -> Result<()> {
    let path = TemporaryDb(std::env::temp_dir().join(format!(
        "nov-continuity-lab-{}.sqlite",
        u128::from_be_bytes(random()?)
    )));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path.0)?;
    let mut db = open(&path.0)?;
    let f = fixture()?;
    initialize(&db, &f)?;
    let (initial, opening, _) = f.parties[0]
        .receiver
        .card()
        .create(&f.domain, 0, 100 * NOV)?;
    add_note(&db, initial.commitment, 0, &opening)?;

    let (first, first_secret, first_key) = build(
        &db,
        &f,
        initial.commitment,
        100 * NOV,
        60 * NOV,
        39 * NOV,
        [1, 2, 0],
    )?;
    expect_reject(
        &mut db,
        &f,
        &first,
        &first_secret,
        false,
        "independent check unavailable",
    )?;
    let (inflation, inflation_secret, _) = build(
        &db,
        &f,
        initial.commitment,
        1_000 * NOV,
        960 * NOV,
        39 * NOV,
        [1, 2, 0],
    )?;
    assert!(verify(
        inflation.delegated,
        &inflation.signed_message(&f),
        &inflation.signature,
        PAY
    )?);
    expect_reject(
        &mut db,
        &f,
        &inflation,
        &inflation_secret,
        true,
        "claimed old amount differs",
    )?;
    let (absent, absent_secret, _) =
        build(&db, &f, random()?, 100 * NOV, 60 * NOV, 39 * NOV, [1, 2, 0])?;
    expect_reject(
        &mut db,
        &f,
        &absent,
        &absent_secret,
        true,
        "old state absent",
    )?;
    let mut wrong_anchor = first.clone();
    wrong_anchor.root[0] ^= 1;
    wrong_anchor.signature = sign(&first_key, &wrong_anchor.signed_message(&f), PAY)?;
    expect_reject(
        &mut db,
        &f,
        &wrong_anchor,
        &first_secret,
        true,
        "wrong parent state",
    )?;

    let mut unauthorized = first.clone();
    let (wrong_key, wrong_signer) = key_pair()?;
    unauthorized.delegated = wrong_key;
    unauthorized.signature = sign(&wrong_signer, &unauthorized.signed_message(&f), PAY)?;
    expect_reject(
        &mut db,
        &f,
        &unauthorized,
        &first_secret,
        true,
        "unauthorized one-time key",
    )?;

    let (overspend, overspend_secret, _) = build(
        &db,
        &f,
        initial.commitment,
        100 * NOV,
        101 * NOV,
        0,
        [1, 2, 0],
    )?;
    expect_reject(
        &mut db,
        &f,
        &overspend,
        &overspend_secret,
        true,
        "insufficient authenticated balance",
    )?;
    let (excess_output, excess_secret, _) = build(
        &db,
        &f,
        initial.commitment,
        100 * NOV,
        60 * NOV,
        40 * NOV,
        [1, 2, 0],
    )?;
    expect_reject(
        &mut db,
        &f,
        &excess_output,
        &excess_secret,
        true,
        "encrypted output amount differs",
    )?;
    let mut corrupt = first.clone();
    *corrupt.outputs[0].envelope.last_mut().unwrap() ^= 1;
    corrupt.signature = sign(&first_key, &corrupt.signed_message(&f), PAY)?;
    let mut corrupt_private = first_secret.clone();
    authorize(&f, &corrupt, &mut corrupt_private)?;
    expect_reject(
        &mut db,
        &f,
        &corrupt,
        &corrupt_private,
        true,
        "recovery authentication failed",
    )?;
    db.execute_batch(
        "CREATE TEMP TRIGGER fail_output BEFORE INSERT ON notes
         BEGIN SELECT RAISE(ABORT,'forced output write failure'); END;",
    )?;
    expect_reject(
        &mut db,
        &f,
        &first,
        &first_secret,
        true,
        "forced output write failure",
    )?;
    db.execute_batch("DROP TRIGGER fail_output")?;

    let (alternative, alternative_secret, _) = build(
        &db,
        &f,
        initial.commitment,
        100 * NOV,
        60 * NOV,
        39 * NOV,
        [1, 2, 0],
    )?;
    assert_eq!(alternative.nullifier, first.nullifier);
    assert!(alternative.delegated != first.delegated);
    let attempt = |pay, secret| -> std::result::Result<(), String> {
        let mut db = open(&path.0).map_err(|e| e.to_string())?;
        apply(&mut db, &f, true, true, pay, secret).map_err(|e| e.to_string())
    };
    let committed_count = std::thread::scope(|scope| -> Result<usize> {
        let left = scope.spawn(|| attempt(&first, &first_secret));
        let right = scope.spawn(|| attempt(&alternative, &alternative_secret));
        let outcomes = [left.join().unwrap(), right.join().unwrap()];
        assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter_map(|result| result.as_ref().err())
                .filter(|error| error.contains("old state spent"))
                .count(),
            1
        );
        Ok(usize::from(outcomes[0].is_err()))
    })?;
    let winner = [&first, &alternative][committed_count];
    let recovered = f.parties[0]
        .receiver
        .recover(&f.domain, 2, &winner.outputs[2])?;
    assert_eq!(recovered.amount, 39 * NOV);
    let (second, mut second_secret, _) = build(
        &db,
        &f,
        winner.outputs[2].commitment,
        39 * NOV,
        20 * NOV,
        18 * NOV,
        [0, 1, 2],
    )?;
    assert!(second.nullifier != winner.nullifier);
    let true_old = second_secret.old;
    second_secret.old = winner.outputs[1].commitment;
    expect_reject(
        &mut db,
        &f,
        &second,
        &second_secret,
        true,
        "wrong nullifier for old state",
    )?;
    second_secret.old = true_old;
    apply(&mut db, &f, true, true, &second, &second_secret)?;
    assert_eq!(
        f.parties[0]
            .receiver
            .recover(&f.domain, 1, &second.outputs[1])?
            .amount,
        18 * NOV
    );
    drop(db);

    let mut reopened = open(&path.0)?;
    for (payment, secret) in [
        (&first, &first_secret),
        (&alternative, &alternative_secret),
        (&second, &second_secret),
    ] {
        expect_reject(&mut reopened, &f, payment, secret, true, "old state spent")?;
    }
    assert_eq!(public_counts(&reopened, &f)?.1, 7);
    assert_eq!(public_counts(&reopened, &f)?.2, 2);
    let observed: u128 = {
        let mut query = reopened.prepare("SELECT amount FROM notes WHERE spent=0")?;
        let amounts = query.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
        amounts
            .map(|amount| -> Result<u128> {
                Ok(u128::from_be_bytes(amount?.as_slice().try_into()?))
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .sum()
    };
    assert_eq!(observed, 100 * NOV);
    println!(
        "isolated_payments=2/2 change_path=100->39->18 same_nullifier_after_rekey=true concurrent_commits=1/2 reopened_replay=3/3 supply_conserved=true"
    );
    Ok(())
}
