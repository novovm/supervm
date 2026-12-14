use fips204::{
    ml_dsa_65,
    traits::{KeyGen, SerDes, Signer},
};
use nov_uca_account_payment::{
    account::{Opening, Payment, Result, State, new_payment_alias},
    ledger::{Ledger, control_message},
    nov_b2_relation::{
        FeePolicy,
        account_prototype::{self, Witness},
    },
    nov_b2_value::Role,
    recovery::Receiver,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};
use zeroize::Zeroizing;

const NOV: u128 = 1_000_000_000;

fn main() {
    // The fixed Keccak/ML-KEM circuit construction has large stack frames.
    let result = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| run().map_err(|error| error.to_string()))
        .expect("start account operation")
        .join()
        .expect("account operation panicked");
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [mode, path] if mode == "wallet" => wallet(Path::new(path), false),
        [mode, path] if mode == "qualify" => wallet(Path::new(path), true),
        [mode, database, transaction] if mode == "node-submit" => {
            let start = Instant::now();
            let bytes = fs::read(transaction)?;
            let payment = Payment::decode(&bytes)?;
            let mut ledger = Ledger::open(Path::new(database))?;
            let submission = ledger.submit(&payment)?;
            println!(
                "node_accepted ms={:.3} verify_ms={:.3} commit_ms={:.3} outputs={} {}",
                elapsed(start),
                submission.verification.as_secs_f64() * 1000.0,
                submission.commit.as_secs_f64() * 1000.0,
                ledger.output_count()?,
                memory()
            );
            Ok(())
        }
        _ => {
            Err("usage: wallet NEW_DIR | qualify NEW_DIR | node-submit DATABASE TRANSACTION".into())
        }
    }
}

fn fresh<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes).map_err(|_| "secure randomness unavailable")?;
    Ok(bytes)
}

fn wallet(path: &Path, qualify: bool) -> Result<()> {
    fs::create_dir(path)?;
    let key_material = Zeroizing::new(fresh::<32>()?);
    let (key, secret) = ml_dsa_65::KG::keygen_from_seed(&key_material);
    let recipient = Receiver::new(1)?;
    let change = Receiver::new(1)?;
    let vault = Receiver::new(1)?;
    let old = Opening::new(100 * NOV)?;
    let mut state = State {
        chain: 0x4e4f564c4142,
        genesis: fresh()?,
        account: fresh()?,
        alias: new_payment_alias()?,
        balance: [0; 64],
        version: 18,
        nonce: 19,
        epoch: 1,
        active: true,
        key: key.into_bytes(),
        change_owner: change.owner(),
        vault_owner: vault.owner(),
        fee_policy: FeePolicy {
            rate_bps: 100,
            round_up: true,
            minimum: NOV,
            maximum: NOV,
        },
    };
    state.balance = state.opening_commitment(state.version, &old);
    let database = path.join("ledger.sqlite");
    Ledger::initialize(&database, &state)?;

    let start = Instant::now();
    let next = Opening::new(0)?;
    let mut positions = [
        (60 * NOV, Role::Recipient, &recipient),
        (39 * NOV, Role::Change, &change),
        (NOV, Role::FeeVault, &vault),
    ];
    // Draw each Fisher-Yates step uniformly; placement does not disclose roles.
    for i in (1..positions.len()).rev() {
        let width = i + 1;
        loop {
            let [sample] = fresh::<1>()?;
            if (sample as usize) < 256 - 256 % width {
                positions.swap(i, sample as usize % width);
                break;
            }
        }
    }
    let forged_old = qualify.then(|| Opening::new(1000 * NOV)).transpose()?;
    let (mut payment, mut witness) = prepare(&state, &old, &next, &positions)?;
    let prepare_ms = elapsed(start);
    let signed = Instant::now();
    payment.sign(&secret)?;
    let sign_ms = elapsed(signed);
    let proving = Instant::now();
    let (proof, sites, rank_rows) = account_prototype::prove(&state, &payment, &witness)?;
    let prove_ms = elapsed(proving);
    payment.proof = proof;
    let bytes = payment.encode()?;
    let transaction = path.join("payment.nvacct");
    fs::write(&transaction, &bytes)?;
    println!(
        "wallet_ready_ms={:.3} prepare_ms={prepare_ms:.3} sign_ms={sign_ms:.3} prove_ms={prove_ms:.3} proof_bytes={} tx_bytes={} committed_sites={sites} rank_rows={rank_rows} {}",
        elapsed(start),
        payment.proof.len(),
        bytes.len(),
        memory()
    );
    for (slot, (amount, _, receiver)) in positions.iter().enumerate() {
        let note = receiver.recover(&state, slot as u8, &payment.outputs[slot])?;
        if *amount != note.amount {
            return Err("independent recovery returned the wrong amount".into());
        }
    }
    println!("output_openings_recovered=3/3");
    if let Some(forged_old) = &forged_old {
        witness.old = forged_old;
        assert!(account_prototype::check_witness(&state, &payment, &witness).is_err());
        witness.old = &old;
        witness.recipient_amount = 101 * NOV;
        assert!(account_prototype::check_witness(&state, &payment, &witness).is_err());
        witness.recipient_amount = 60 * NOV;
        witness.outputs[0].2.encapsulation_message[0] ^= 1;
        assert!(account_prototype::check_witness(&state, &payment, &witness).is_err());
        drop(witness);
        let alternative_opening = Opening::new(0)?;
        let (mut alternative, alternative_witness) =
            prepare(&state, &old, &alternative_opening, &positions)?;
        alternative.sign(&secret)?;
        (alternative.proof, _, _) =
            account_prototype::prove(&state, &alternative, &alternative_witness)?;
        assert_ne!(payment.new, alternative.new);
        let competing = path.join("competing.nvacct");
        fs::write(&competing, alternative.encode()?)?;
        security_checks(path, &state, &payment, &alternative, &secret)?;
    }
    Ok(())
}

fn prepare<'a>(
    state: &State,
    old: &'a Opening,
    new: &'a Opening,
    positions: &[(u128, Role, &Receiver); 3],
) -> Result<(Payment, Witness<'a>)> {
    let mut public = Vec::new();
    let mut private = Vec::new();
    for (slot, (amount, role, receiver)) in positions.iter().enumerate() {
        let (output, note, opening) = receiver.card().create(state, slot as u8, *amount)?;
        public.push(output);
        private.push((note, *role, opening));
    }
    let payment = Payment {
        alias: state.alias,
        parent: state.parent(),
        version: state.version,
        nonce: state.nonce,
        epoch: state.epoch,
        old: state.balance,
        new: state.opening_commitment(state.version + 1, new),
        outputs: public.try_into().map_err(|_| "wrong public output count")?,
        signature: [0; ml_dsa_65::SIG_LEN],
        proof: Vec::new(),
    };
    let witness = Witness {
        old,
        new,
        recipient_amount: 60 * NOV,
        fee_amount: NOV,
        fee_limit: NOV,
        outputs: private
            .try_into()
            .map_err(|_| "wrong private output count")?,
    };
    Ok((payment, witness))
}

fn node(database: &Path, transaction: &Path) -> Result<Command> {
    let mut command = Command::new(env::current_exe()?);
    command.arg("node-submit").arg(database).arg(transaction);
    Ok(command)
}

fn security_checks(
    dir: &Path,
    state: &State,
    payment: &Payment,
    alternative: &Payment,
    secret: &ml_dsa_65::PrivateKey,
) -> Result<()> {
    let database = &dir.join("ledger.sqlite");
    let original = &dir.join("payment.nvacct");
    let competing = &dir.join("competing.nvacct");
    let mut bad = payment.clone();
    bad.alias[0] = b'0' + ((bad.alias[0] - b'0' + 1) % 10);
    rejects(dir, database, "unknown-alias", &bad)?;
    bad = payment.clone();
    let (_, wrong_key) = ml_dsa_65::KG::keygen_from_seed(&Zeroizing::new(fresh()?));
    bad.sign(&wrong_key)?;
    rejects(dir, database, "wrong-key", &bad)?;
    bad = payment.clone();
    bad.old[0] ^= 1;
    bad.sign(secret)?;
    rejects(dir, database, "old-balance-replaced", &bad)?;
    bad = payment.clone();
    bad.outputs[0].envelope[1192] ^= 1;
    bad.sign(secret)?;
    rejects(dir, database, "recovery-replaced-and-resigned", &bad)?;
    bad = payment.clone();
    *bad.proof.last_mut().unwrap() ^= 1;
    rejects(dir, database, "proof-tamper", &bad)?;
    let recheck = StateStatus::read(database, state)?;
    assert_eq!(recheck.version, state.version);
    assert_eq!(recheck.nonce, state.nonce);
    assert_eq!(recheck.outputs, 0);

    let revoked = dir.join("revoked.sqlite");
    Ledger::initialize(&revoked, state)?;
    let entropy = Zeroizing::new(fresh()?);
    let signature = secret.try_sign_with_seed(
        &entropy,
        &control_message(state, None),
        b"NOVOVM/research/nov-account/control/v1",
    )?;
    Ledger::open(&revoked)?.update_key(&state.alias, None, &signature)?;
    rejects(dir, &revoked, "revoked-key", payment)?;

    let first = node(database, original)?
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let second = node(database, competing)?.output()?;
    let first = first.wait_with_output()?;
    let (accepted, rejected, expected_balance) = if first.status.success() {
        (&first, &second, payment.new)
    } else {
        (&second, &first, alternative.new)
    };
    assert!(accepted.status.success());
    assert_eq!(rejected.status.code(), Some(1));
    let reason = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        reason.contains("state transition") || reason.contains("stale parent"),
        "{reason}"
    );
    print!("{}", String::from_utf8_lossy(&accepted.stdout));
    let state_after = StateStatus::read(database, state)?;
    assert_eq!(state_after.version, state.version + 1);
    assert_eq!(state_after.nonce, state.nonce + 1);
    assert_eq!(state_after.balance, expected_balance);
    assert_eq!(state_after.outputs, 3);
    for transaction in [original, competing] {
        assert_eq!(
            node(database, transaction)?.output()?.status.code(),
            Some(1)
        );
    }
    println!(
        "wallet_invalid_opening=reject overspend=reject recovery_plaintext_witness=reject distinct_concurrent_commits=1/2 reopened_replay=2/2"
    );
    Ok(())
}

fn rejects(dir: &Path, database: &Path, label: &str, payment: &Payment) -> Result<()> {
    let path: PathBuf = dir.join(format!("{label}.nvacct"));
    fs::write(&path, payment.encode()?)?;
    let result = node(database, &path)?.output()?;
    assert_eq!(
        result.status.code(),
        Some(1),
        "unexpected node result for {label}"
    );
    println!("{label}=rejected");
    Ok(())
}

struct StateStatus {
    version: u64,
    nonce: u64,
    balance: [u8; 64],
    outputs: u64,
}
impl StateStatus {
    fn read(path: &Path, state: &State) -> Result<Self> {
        let ledger = Ledger::open(path)?;
        let current = ledger.state(&state.alias)?;
        Ok(Self {
            version: current.version,
            nonce: current.nonce,
            balance: current.balance,
            outputs: ledger.output_count()?,
        })
    }
}

fn memory() -> String {
    let Ok(text) = fs::read_to_string("/proc/self/status") else {
        return String::new();
    };
    text.lines()
        .filter(|line| line.starts_with("VmHWM:") || line.starts_with("VmSwap:"))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
}
fn elapsed(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}
