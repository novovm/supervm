//! Local experimental join. The one-host adapter sees the private lookup and
//! recovery openings. The Rep4 calculation runs in four real processes.
use super::*;
use std::{
    io::Write,
    process::{Command, Stdio},
    time::Instant,
};

const COUNT: usize = 4;
const SHARE: &[u8] = b"NOVOVM/research/hidden-continuity/rep4-share/v1";
const BUNDLE: &[u8] = b"NOVOVM/research/hidden-continuity/rep4-share-bundle/v1";
const EXCHANGE: &[u8] = b"NOVOVM/research/hidden-continuity/rep4-session/v3";
const RECEIPT: &[u8] = b"NOVOVM/research/hidden-continuity/rep4-admission/v1";
const EPOCH: u64 = 1;
type Words = [u64; 4];

struct Committee {
    keys: [(Key, ml_dsa_65::PrivateKey); COUNT],
    home: String,
    script: String,
}

#[derive(Clone)]
struct Receipt {
    effect: Commitment,
    anchor: Commitment,
    session: Hash,
    input_binding: Commitment,
    new_bundles: [Commitment; 3],
    transcript: Commitment,
    signatures: [Signature; COUNT],
}

struct ShareSet {
    parts: Zeroizing<[Words; COUNT]>,
    signatures: [Signature; COUNT],
}

impl ShareSet {
    fn anchor(&self) -> Commitment {
        digest(BUNDLE, &[self.signatures.as_flattened()])
    }
}

#[derive(Clone, Copy)]
enum Fault {
    None,
    DifferentStatement,
    DropLast,
}

fn split(amount: u128) -> Result<[Words; COUNT]> {
    let mut shares = [[0; 4]; COUNT];
    for limb in 0..4 {
        let mut remaining = ((amount >> (32 * limb)) & u128::from(u32::MAX)) as u64;
        for share in &mut shares[..COUNT - 1] {
            let value = u64::from_be_bytes(random()?);
            share[limb] = value;
            remaining = remaining.wrapping_sub(value);
        }
        shares[COUNT - 1][limb] = remaining;
    }
    Ok(shares)
}

fn to_bytes(words: &Words) -> [u8; 32] {
    let mut output = [0; 32];
    for (bytes, word) in output.chunks_exact_mut(8).zip(words) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    output
}

fn share_message(f: &Fixture, note: &Hash, party: u8, words: &[u8; 32]) -> Commitment {
    digest(
        SHARE,
        &[
            &f.domain.chain.to_be_bytes(),
            &f.domain.genesis,
            &EPOCH.to_be_bytes(),
            note,
            &[party],
            words,
        ],
    )
}

impl Committee {
    fn new() -> Result<Self> {
        let home = std::env::var("NOV_REP4_HOME")?;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("mpc/run_joint_local.py");
        let script = if cfg!(target_os = "windows") {
            let output = Command::new("wsl.exe")
                .args(["-d", "Ubuntu-24.04", "-e", "wslpath", "-a"])
                .arg(path)
                .output()?;
            if !output.status.success() {
                return Err("cannot resolve the WSL lab script path".into());
            }
            String::from_utf8(output.stdout)?.trim().to_owned()
        } else {
            path.to_str().ok_or("invalid lab script path")?.to_owned()
        };
        let keys: Vec<_> = (0..COUNT).map(|_| key_pair()).collect::<Result<_>>()?;
        Ok(Self {
            keys: keys.try_into().map_err(|_| "invalid committee extent")?,
            home,
            script,
        })
    }

    fn initialize(&self, db: &Connection) -> Result<()> {
        db.execute_batch(
            "CREATE TABLE authenticated_shares (note BLOB NOT NULL, party INTEGER NOT NULL,
                 content BLOB NOT NULL, signature BLOB NOT NULL, PRIMARY KEY(note,party)) STRICT;
             CREATE TABLE joint_receipts (effect BLOB PRIMARY KEY, session BLOB UNIQUE NOT NULL,
                 anchor BLOB NOT NULL, input_binding BLOB NOT NULL, new_bundles BLOB NOT NULL,
                 statement BLOB NOT NULL, signatures BLOB NOT NULL) STRICT;",
        )?;
        Ok(())
    }

    fn prepare_shares(&self, f: &Fixture, note: Hash, value: u128) -> Result<ShareSet> {
        let parts = Zeroizing::new(split(value)?);
        let mut signatures = [[0; ml_dsa_65::SIG_LEN]; COUNT];
        for (index, ((words, (_, key)), signature)) in parts
            .iter()
            .zip(&self.keys)
            .zip(&mut signatures)
            .enumerate()
        {
            let bytes = Zeroizing::new(to_bytes(words));
            *signature = sign(key, &share_message(f, &note, index as u8, &bytes), SHARE)?;
        }
        Ok(ShareSet { parts, signatures })
    }

    fn store_shares(
        db: &Connection,
        note: Hash,
        shares: &ShareSet,
        origin: Option<(&Commitment, usize)>,
    ) -> Result<()> {
        for (index, (words, signature)) in shares.parts.iter().zip(&shares.signatures).enumerate() {
            let bytes = Zeroizing::new(to_bytes(words));
            db.execute(
                "INSERT INTO authenticated_shares VALUES (?1, ?2, ?3, ?4)",
                params![&note[..], index, &bytes[..], &signature[..]],
            )?;
        }
        db.execute(
            "INSERT INTO share_anchors VALUES (?1, ?2)",
            params![&note[..], &shares.anchor()[..]],
        )?;
        db.execute(
            "INSERT INTO share_origins VALUES (?1, ?2, ?3)",
            params![
                &note[..],
                origin.map(|(effect, _)| effect.as_slice()),
                origin.map(|(_, role)| role)
            ],
        )?;
        Ok(())
    }

    fn authenticated(
        &self,
        db: &Connection,
        f: &Fixture,
        note: &Hash,
    ) -> Result<(Zeroizing<[Words; COUNT]>, Commitment)> {
        let mut shares = Zeroizing::new([[0; 4]; COUNT]);
        let mut signatures = Vec::with_capacity(COUNT * ml_dsa_65::SIG_LEN);
        let mut query = db.prepare(
            "SELECT party, content, signature FROM authenticated_shares WHERE note=?1 ORDER BY party"
        )?;
        let mut rows = query.query([&note[..]])?;
        for (index, words) in shares.iter_mut().enumerate() {
            let row = rows.next()?.ok_or("authenticated share missing")?;
            let party: usize = row.get(0)?;
            let content = Zeroizing::new(row.get::<_, Vec<u8>>(1)?);
            let signature: Vec<u8> = row.get(2)?;
            let bytes: &[u8; 32] = content.as_slice().try_into()?;
            if party != index
                || !verify(
                    self.keys[index].0,
                    &share_message(f, note, index as u8, bytes),
                    signature.as_slice().try_into()?,
                    SHARE,
                )?
            {
                return Err("unauthenticated old-state share".into());
            }
            for (word, chunk) in words.iter_mut().zip(bytes.chunks_exact(8)) {
                *word = u64::from_be_bytes(chunk.try_into()?);
            }
            signatures.extend_from_slice(&signature);
        }
        if rows.next()?.is_some() {
            return Err("unexpected share participant".into());
        }
        let anchor: Vec<u8> = db.query_row(
            "SELECT digest FROM share_anchors WHERE note=?1",
            [&note[..]],
            |row| row.get(0),
        )?;
        let expected = digest(BUNDLE, &[&signatures]);
        if anchor.as_slice() != expected {
            return Err("old-state share bundle differs from its root entry".into());
        }
        self.check_origin(db, note, &expected)?;
        Ok((shares, expected))
    }

    fn check_origin(&self, db: &Connection, note: &Hash, bundle: &Commitment) -> Result<()> {
        let (effect, role): (Option<Vec<u8>>, Option<usize>) = db.query_row(
            "SELECT effect, role FROM share_origins WHERE note=?1",
            [&note[..]],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let (Some(effect), Some(role)) = (effect, role) else {
            // Only the explicit initial-state provisioning path stores NULL.
            return Ok(());
        };
        let receipt = db.query_row(
            "SELECT session, anchor, input_binding, new_bundles, statement, signatures
             FROM joint_receipts WHERE effect=?1",
            [&effect],
            |row| {
                let mut fields = Vec::with_capacity(6);
                for i in 0..6 {
                    fields.push(row.get::<_, Vec<u8>>(i)?);
                }
                Ok(fields)
            },
        )?;
        let new_bundles = receipt[3].as_chunks::<64>();
        let signatures = receipt[5].as_chunks::<{ ml_dsa_65::SIG_LEN }>();
        if !new_bundles.1.is_empty() || !signatures.1.is_empty() {
            return Err("invalid stored MPC receipt extent".into());
        }
        let receipt = Receipt {
            effect: effect.as_slice().try_into()?,
            session: receipt[0].as_slice().try_into()?,
            anchor: receipt[1].as_slice().try_into()?,
            input_binding: receipt[2].as_slice().try_into()?,
            new_bundles: new_bundles.0.try_into()?,
            transcript: receipt[4].as_slice().try_into()?,
            signatures: signatures.0.try_into()?,
        };
        self.verify_attestations(&receipt)?;
        if receipt.new_bundles.get(role) != Some(bundle) {
            return Err("source MPC receipt did not validate these shares".into());
        }
        Ok(())
    }

    fn transcript(&self, receipt: &Receipt) -> Commitment {
        let roster: Vec<u8> = self.keys.iter().flat_map(|(key, _)| *key).collect();
        digest(
            EXCHANGE,
            &[
                &EPOCH.to_be_bytes(),
                &roster,
                include_bytes!("../mpc/hidden_joint.sha256"),
                &receipt.effect,
                &receipt.anchor,
                &receipt.session,
                &receipt.input_binding,
                receipt.new_bundles.as_flattened(),
            ],
        )
    }

    fn verify_receipt(
        &self,
        f: &Fixture,
        payment: &PublicPayment,
        receipt: &Receipt,
    ) -> Result<()> {
        if receipt.effect != payment.signed_message(f) || receipt.anchor != payment.root {
            return Err("MPC receipt belongs to a different effect or parent".into());
        }
        self.verify_attestations(receipt)
    }

    fn verify_attestations(&self, receipt: &Receipt) -> Result<()> {
        if receipt.transcript != self.transcript(receipt) {
            return Err("MPC receipt transcript differs".into());
        }
        for (index, ((key, _), signature)) in self.keys.iter().zip(&receipt.signatures).enumerate()
        {
            if self.keys[..index].iter().any(|(earlier, _)| earlier == key) {
                return Err("MPC receipt roster repeats a participant key".into());
            }
            if !verify(*key, &receipt.transcript, signature, RECEIPT)? {
                return Err("MPC receipt has a missing or invalid participant signature".into());
            }
        }
        Ok(())
    }

    fn approve(&self, input: IndependentInput<'_>, fault: Fault) -> Result<Receipt> {
        let (old, bundle) = self.authenticated(input.db, input.fixture, &input.request.old)?;
        let new_shares = input
            .outputs
            .iter()
            .map(|output| self.prepare_shares(input.fixture, output.commitment, output.note.amount))
            .collect::<Result<Vec<_>>>()?;
        let salt = Zeroizing::new(random::<32>()?);
        let mut receipt = Receipt {
            effect: input.payment.signed_message(input.fixture),
            anchor: input.payment.root,
            session: random()?,
            input_binding: digest(
                EXCHANGE,
                &[
                    &salt[..],
                    &input.request.old,
                    &bundle,
                    &input.request.epoch.to_be_bytes(),
                    &delegation_message(input.fixture, input.payment, input.request)?,
                ],
            ),
            new_bundles: std::array::from_fn(|role| new_shares[role].anchor()),
            transcript: [0; 64],
            signatures: [[0; ml_dsa_65::SIG_LEN]; COUNT],
        };
        receipt.transcript = self.transcript(&receipt);
        let values = Zeroizing::new([
            split(input.request.claimed_old_amount)?,
            split(input.request.send)?,
            *new_shares[0].parts,
            *new_shares[1].parts,
            *new_shares[2].parts,
        ]);
        let begin = Instant::now();
        self.run_mpc(&receipt.transcript, &old, &values[..], fault)?;
        println!(
            "rep4_authenticated_input_gate_ms={:.3}",
            begin.elapsed().as_secs_f64() * 1000.0
        );
        // This lab coordinator holds each signer's key. It issues signatures
        // only after receiving four successful matching runtime outputs.
        for ((_, key), signature) in self.keys.iter().zip(&mut receipt.signatures) {
            *signature = sign(key, &receipt.transcript, RECEIPT)?;
        }
        self.verify_receipt(input.fixture, input.payment, &receipt)?;
        input.db.execute(
            "INSERT INTO joint_receipts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                &receipt.effect[..],
                &receipt.session[..],
                &receipt.anchor[..],
                &receipt.input_binding[..],
                receipt.new_bundles.as_flattened(),
                &receipt.transcript[..],
                receipt.signatures.as_flattened()
            ],
        )?;
        for (role, (output, shares)) in input.outputs.iter().zip(&new_shares).enumerate() {
            Self::store_shares(
                input.db,
                output.commitment,
                shares,
                Some((&receipt.effect, role)),
            )?;
        }
        Ok(receipt)
    }

    fn run_mpc(
        &self,
        transcript: &Commitment,
        old: &[Words; COUNT],
        outputs: &[[Words; COUNT]],
        fault: Fault,
    ) -> Result<()> {
        let mut runner = if cfg!(target_os = "windows") {
            let mut command = Command::new("wsl.exe");
            command.args(["-d", "Ubuntu-24.04", "-e", "python3"]);
            command
        } else {
            Command::new("python3")
        };
        runner.args([&self.script, &self.home]);
        if matches!(fault, Fault::DropLast) {
            runner.arg("--drop-last");
        }
        let mut runner = runner
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut pipe = runner.stdin.take().ok_or("missing Rep4 input pipe")?;
        let header: Vec<_> = transcript
            .chunks_exact(4)
            .map(|bytes| u32::from_be_bytes(bytes.try_into().unwrap()))
            .collect();
        for (party, words) in old.iter().enumerate() {
            for (index, word) in header.iter().enumerate() {
                let word = if index == 0 && party == 3 && matches!(fault, Fault::DifferentStatement)
                {
                    word ^ 1
                } else {
                    *word
                };
                write!(pipe, "{word} ")?;
            }
            for word in words
                .iter()
                .chain(outputs.iter().flat_map(|parts| &parts[party]))
            {
                write!(pipe, "{} ", *word as i64)?;
            }
            writeln!(pipe)?;
        }
        drop(pipe);
        let output = runner.wait_with_output()?;
        if !output.status.success() {
            return Err(format!(
                "Rep4 unavailable (exit {:?}): {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        let mut seen = [false; COUNT];
        for line in String::from_utf8(output.stdout)?.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() != 20 || fields[0] != "party" || fields[2] != "joint" {
                return Err("invalid Rep4 output format".into());
            }
            let index = fields[1].parse::<usize>()?;
            let returned = fields[4..]
                .iter()
                .map(|field| field.parse::<u32>())
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if index >= COUNT || seen[index] || returned != header {
                return Err("Rep4 party result not bound to this transcript".into());
            }
            if fields[3] != "1" {
                return Err("Rep4 rejected this transition or statement alignment".into());
            }
            seen[index] = true;
        }
        if !seen.into_iter().all(|result| result) {
            return Err("Rep4 approval incomplete".into());
        }
        Ok(())
    }
}

fn snapshot(db: &Connection, f: &Fixture) -> Result<((Commitment, u64, u64), u64, u64)> {
    Ok((
        public_counts(db, f)?,
        db.query_row("SELECT count(*) FROM authenticated_shares", [], |row| {
            row.get(0)
        })?,
        db.query_row("SELECT count(*) FROM joint_receipts", [], |row| row.get(0))?,
    ))
}

fn reject_joint(
    db: &mut Connection,
    f: &Fixture,
    payment: &PublicPayment,
    request: &SecretRequest,
    reason: &str,
    callback: impl FnOnce(IndependentInput<'_>) -> Result<()>,
) -> Result<()> {
    let before = snapshot(db, f)?;
    let error = apply_with(db, f, true, payment, request, callback)
        .expect_err("invalid joint transition committed");
    assert!(error.to_string().contains(reason), "{error}");
    assert_eq!(snapshot(db, f)?, before);
    println!("joint_rejected={reason} no_write=true");
    Ok(())
}

#[test]
#[ignore = "requires provisioned MP-SPDZ Rep4 v0.4.4 and NOV_REP4_HOME"]
fn authenticated_two_payments_with_real_rep4() -> Result<()> {
    let path = TemporaryDb(std::env::temp_dir().join(format!(
        "nov-rep4-joint-{}.sqlite",
        u128::from_be_bytes(random()?)
    )));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path.0)?;
    let mut db = open(&path.0)?;
    let f = fixture()?;
    let committee = Committee::new()?;
    initialize(&db, &f)?;
    committee.initialize(&db)?;

    let (initial, opening, _) = f.parties[0]
        .receiver
        .card()
        .create(&f.domain, 0, 100 * NOV)?;
    {
        let tx = db.transaction()?;
        add_note(&tx, initial.commitment, 0, &opening)?;
        let shares = committee.prepare_shares(&f, initial.commitment, opening.amount)?;
        Committee::store_shares(&tx, initial.commitment, &shares, None)?;
        tx.commit()?;
    }
    let (first, first_private, signer) = build(
        &db,
        &f,
        initial.commitment,
        100 * NOV,
        60 * NOV,
        39 * NOV,
        [1, 2, 0],
    )?;
    let (inflated, inflated_private, _) = build(
        &db,
        &f,
        initial.commitment,
        1_000 * NOV,
        960 * NOV,
        39 * NOV,
        [1, 2, 0],
    )?;
    // Proofless shadow review must neither consume the input nor publish
    // the generated receipt and authenticated output shares. A subsequent
    // real commit uses the regular joint gate.
    let before_shadow = snapshot(&db, &f)?;
    let without_proof = apply_with(&mut db, &f, false, &first, &first_private, |_| {
        panic!("proof-gated submission reached independent review")
    });
    assert_eq!(
        without_proof
            .expect_err("proof-gated submission accepted")
            .to_string(),
        "proof rejected"
    );
    assert_eq!(snapshot(&db, &f)?, before_shadow);
    for (payment, request, expected) in [
        (&first, &first_private, Ok(())),
        (&inflated, &inflated_private, Err("Rep4 rejected")),
    ] {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        let result = review_independent(&tx, &f, payment, request, |input| {
            committee.approve(input, Fault::None).map(drop)
        });
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        match expected {
            Ok(()) => {
                let (nullifier, outputs) = result?;
                assert_eq!(nullifier, payment.nullifier);
                for (role, output) in outputs.iter().enumerate() {
                    assert_eq!(
                        output.commitment,
                        payment.outputs[request.slots[role]].commitment
                    );
                }
                let staged = snapshot(&tx, &f)?;
                assert_eq!(staged.0, before_shadow.0);
                assert_eq!(staged.1, before_shadow.1 + 3 * COUNT as u64);
                assert_eq!(staged.2, before_shadow.2 + 1);
            }
            Err(reason) => {
                let error = result.err().ok_or("proofless shadow accepted inflation")?;
                assert!(error.to_string().contains(reason), "{error}");
                assert_eq!(snapshot(&tx, &f)?, before_shadow);
            }
        }
        tx.rollback()?;
        assert_eq!(snapshot(&db, &f)?, before_shadow);
        println!(
            "proofless_shadow_accepted={} review_ms={elapsed_ms:.3} committed=false",
            expected.is_ok()
        );
    }

    reject_joint(
        &mut db,
        &f,
        &inflated,
        &inflated_private,
        "Rep4 rejected",
        |input| committee.approve(input, Fault::None).map(drop),
    )?;
    for (fault, reason) in [
        (Fault::DifferentStatement, "Rep4 rejected"),
        (Fault::DropLast, "Rep4 unavailable"),
    ] {
        reject_joint(&mut db, &f, &first, &first_private, reason, |input| {
            committee.approve(input, fault).map(drop)
        })?;
    }

    for (not_before, expires) in [(2, 3), (0, 1), (0, 257)] {
        let mut outside_window = first_private.clone();
        outside_window.not_before = not_before;
        outside_window.expires = expires;
        authorize(&f, &first, &mut outside_window)?;
        reject_joint(
            &mut db,
            &f,
            &first,
            &outside_window,
            "authorization outside the canonical spend window",
            |_| panic!("out-of-window authorization reached Rep4"),
        )?;
    }
    let mut over_fee = first_private.clone();
    over_fee.max_fee = FEE - 1;
    authorize(&f, &first, &mut over_fee)?;
    reject_joint(
        &mut db,
        &f,
        &first,
        &over_fee,
        "fee exceeds controller authorization",
        |_| panic!("fee above controller authorization reached Rep4"),
    )?;

    let mut rewritten = first.clone();
    rewritten.outputs[0].envelope[1192] ^= 1;
    rewritten.signature = sign(&signer, &rewritten.signed_message(&f), PAY)?;
    let mut rewritten_private = first_private.clone();
    authorize(&f, &rewritten, &mut rewritten_private)?;
    reject_joint(
        &mut db,
        &f,
        &rewritten,
        &rewritten_private,
        "recovery authentication failed",
        |_| panic!("invalid recovery reached Rep4"),
    )?;

    let mut diverted = first.clone();
    let mut diverted_private = first_private.clone();
    let recipient_slot = first_private.slots[0];
    diverted_private.recipient = 3;
    diverted.outputs[recipient_slot] = f.parties[3]
        .receiver
        .card()
        .create(&f.domain, recipient_slot as u8, first_private.send)?
        .0;
    diverted.signature = sign(&signer, &diverted.signed_message(&f), PAY)?;
    assert!(verify(
        diverted.delegated,
        &diverted.signed_message(&f),
        &diverted.signature,
        PAY
    )?);
    reject_joint(
        &mut db,
        &f,
        &diverted,
        &diverted_private,
        "transaction intent",
        |_| panic!("unapproved recipient reached Rep4"),
    )?;

    let mut wrong_nullifier = first.clone();
    wrong_nullifier.nullifier[0] ^= 1;
    wrong_nullifier.signature = sign(&signer, &wrong_nullifier.signed_message(&f), PAY)?;
    let mut wrong_nullifier_private = first_private.clone();
    authorize(&f, &wrong_nullifier, &mut wrong_nullifier_private)?;
    reject_joint(
        &mut db,
        &f,
        &wrong_nullifier,
        &wrong_nullifier_private,
        "wrong nullifier for old state",
        |_| panic!("incorrect nullifier reached Rep4"),
    )?;

    assert_eq!(
        db.execute(
            "UPDATE controller_epochs SET epoch=2, active=0 WHERE owner=0",
            []
        )?,
        1
    );
    reject_joint(
        &mut db,
        &f,
        &first,
        &first_private,
        "wrong parent state",
        |_| panic!("stale parent reached Rep4"),
    )?;
    let mut revoked = first.clone();
    revoked.root = root(&db, &f)?;
    revoked.signature = sign(&signer, &revoked.signed_message(&f), PAY)?;
    let mut revoked_private = first_private.clone();
    revoked_private.epoch = 2;
    authorize(&f, &revoked, &mut revoked_private)?;
    reject_joint(
        &mut db,
        &f,
        &revoked,
        &revoked_private,
        "authorization revoked or stale",
        |_| panic!("revoked controller reached Rep4"),
    )?;
    assert_eq!(
        db.execute(
            "UPDATE controller_epochs SET epoch=2, active=1 WHERE owner=0",
            []
        )?,
        1
    );
    let mut stale_authorization = first.clone();
    stale_authorization.root = root(&db, &f)?;
    stale_authorization.signature = sign(&signer, &stale_authorization.signed_message(&f), PAY)?;
    let mut stale_private = first_private.clone();
    authorize(&f, &stale_authorization, &mut stale_private)?;
    reject_joint(
        &mut db,
        &f,
        &stale_authorization,
        &stale_private,
        "authorization revoked or stale",
        |_| panic!("superseded authorization reached Rep4"),
    )?;
    assert_eq!(
        db.execute(
            "UPDATE controller_epochs SET epoch=1, active=1 WHERE owner=0",
            []
        )?,
        1
    );

    let mut unowned = first.clone();
    let (key, other_signer) = key_pair()?;
    unowned.delegated = key;
    unowned.signature = sign(&other_signer, &unowned.signed_message(&f), PAY)?;
    reject_joint(
        &mut db,
        &f,
        &unowned,
        &first_private,
        "unauthorized one-time key",
        |input| committee.approve(input, Fault::None).map(drop),
    )?;

    let share: Vec<u8> = db.query_row(
        "SELECT content FROM authenticated_shares WHERE note=?1 AND party=0",
        [&initial.commitment[..]],
        |row| row.get(0),
    )?;
    let mut substituted = share.clone();
    substituted[0] ^= 1;
    db.execute(
        "UPDATE authenticated_shares SET content=?2 WHERE note=?1 AND party=0",
        params![&initial.commitment[..], substituted],
    )?;
    reject_joint(
        &mut db,
        &f,
        &first,
        &first_private,
        "unauthenticated old-state share",
        |input| committee.approve(input, Fault::None).map(drop),
    )?;
    db.execute(
        "UPDATE authenticated_shares SET content=?2 WHERE note=?1 AND party=0",
        params![&initial.commitment[..], share],
    )?;

    db.execute_batch(
        "CREATE TEMP TRIGGER fail_joint_output BEFORE INSERT ON notes
        BEGIN SELECT RAISE(ABORT, 'forced joint output write failure'); END;",
    )?;
    reject_joint(
        &mut db,
        &f,
        &first,
        &first_private,
        "forced joint output write failure",
        |input| committee.approve(input, Fault::None).map(drop),
    )?;
    db.execute_batch("DROP TRIGGER fail_joint_output")?;

    let mut first_receipt = None;
    apply_with(&mut db, &f, true, &first, &first_private, |input| {
        first_receipt = Some(committee.approve(input, Fault::None)?);
        Ok(())
    })?;
    let first_receipt = first_receipt.ok_or("first receipt was not issued")?;
    let old = first.outputs[first_private.slots[1]].commitment;
    assert_eq!(
        f.parties[0]
            .receiver
            .recover(&f.domain, 2, &first.outputs[2])?
            .amount,
        39 * NOV
    );
    let (second, second_private, _) = build(&db, &f, old, 39 * NOV, 20 * NOV, 18 * NOV, [0, 1, 2])?;
    let (alternative, alternative_private, _) =
        build(&db, &f, old, 39 * NOV, 20 * NOV, 18 * NOV, [0, 1, 2])?;
    assert!(second.nullifier == alternative.nullifier && second.delegated != alternative.delegated);
    reject_joint(
        &mut db,
        &f,
        &second,
        &second_private,
        "receipt belongs to a different effect",
        |input| committee.verify_receipt(input.fixture, input.payment, &first_receipt),
    )?;
    let mut equivocating_receipt = first_receipt.clone();
    equivocating_receipt.effect = second.signed_message(&f);
    equivocating_receipt.anchor = second.root;
    equivocating_receipt.session = random()?;
    equivocating_receipt.transcript = committee.transcript(&equivocating_receipt);
    let (public_key, private_key) = &committee.keys[0];
    equivocating_receipt.signatures[0] =
        sign(private_key, &equivocating_receipt.transcript, RECEIPT)?;
    assert!(verify(
        *public_key,
        &equivocating_receipt.transcript,
        &equivocating_receipt.signatures[0],
        RECEIPT,
    )?);
    reject_joint(
        &mut db,
        &f,
        &second,
        &second_private,
        "missing or invalid participant signature",
        |input| committee.verify_receipt(input.fixture, input.payment, &equivocating_receipt),
    )?;

    let archived: Vec<u8> = db.query_row(
        "SELECT signatures FROM joint_receipts WHERE effect=?1",
        [&first_receipt.effect[..]],
        |row| row.get(0),
    )?;
    let mut damaged = archived.clone();
    damaged[0] ^= 1;
    db.execute(
        "UPDATE joint_receipts SET signatures=?2 WHERE effect=?1",
        params![&first_receipt.effect[..], damaged],
    )?;
    reject_joint(
        &mut db,
        &f,
        &second,
        &second_private,
        "missing or invalid participant signature",
        |input| committee.approve(input, Fault::None).map(drop),
    )?;
    db.execute(
        "UPDATE joint_receipts SET signatures=?2 WHERE effect=?1",
        params![&first_receipt.effect[..], archived],
    )?;

    let attempt = |pay, request| -> std::result::Result<(), String> {
        let mut db = open(&path.0).map_err(|e| e.to_string())?;
        apply_with(&mut db, &f, true, pay, request, |input| {
            committee.approve(input, Fault::None).map(drop)
        })
        .map_err(|e| e.to_string())
    };
    let winner = std::thread::scope(|scope| {
        let a = scope.spawn(|| attempt(&second, &second_private));
        let b = scope.spawn(|| attempt(&alternative, &alternative_private));
        let a = a.join().unwrap();
        let b = b.join().unwrap();
        assert_ne!(a.is_ok(), b.is_ok());
        let (winner, error) = if a.is_ok() {
            (&second, b.unwrap_err())
        } else {
            (&alternative, a.unwrap_err())
        };
        assert!(error.contains("old state spent"), "{error}");
        winner
    });
    assert_eq!(
        f.parties[0]
            .receiver
            .recover(&f.domain, 1, &winner.outputs[1])?
            .amount,
        18 * NOV
    );
    drop(db);
    let mut db = open(&path.0)?;
    for (payment, private) in [
        (&first, &first_private),
        (&second, &second_private),
        (&alternative, &alternative_private),
    ] {
        reject_joint(&mut db, &f, payment, private, "old state spent", |input| {
            committee.approve(input, Fault::None).map(drop)
        })?;
    }
    let (state, shares, receipts) = snapshot(&db, &f)?;
    assert_eq!((state.1, state.2, shares, receipts), (7, 2, 28, 2));
    let sum: u128 = db
        .prepare("SELECT amount FROM notes WHERE spent=0")?
        .query_map([], |row| row.get::<_, Vec<u8>>(0))?
        .map(|bytes| -> Result<u128> { Ok(u128::from_be_bytes(bytes?.as_slice().try_into()?)) })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .sum();
    assert_eq!(sum, 100 * NOV);
    println!(
        "joint_payments=2/2 path=100->39->18 persisted_receipts=2 distinct_concurrent_commits=1/2 reopened_replay=3/3 supply_conserved=true"
    );
    Ok(())
}
