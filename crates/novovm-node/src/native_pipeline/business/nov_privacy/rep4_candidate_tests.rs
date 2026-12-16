//! Isolated four-process arithmetic only. The local test supplies both the
//! authenticated state and proposal. No committee keys, certificates or RPC.
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    private_nov::{PrivateNovOutputV1, PrivateNovPaymentWitnessV1, PrivateNovPublicInputsV1},
    uca_spend::AssetSpendIntentV3,
};
use sha2::{Digest, Sha512};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

fn words(bytes: &[u8]) -> Vec<u64> {
    bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_be_bytes(chunk.try_into().unwrap()) as u64)
        .collect()
}

fn limbs(amount: u128) -> [u64; 4] {
    std::array::from_fn(|i| (amount >> (32 * i)) as u32 as u64)
}

// Per-player layout is primary followed by the next player's mirror.
fn distribute(rows: &mut [Vec<u64>; 4], input: &[u64]) {
    let mut parts = Zeroizing::new([Vec::new(), Vec::new(), Vec::new(), Vec::new()]);
    for &value in input {
        let mut remaining = value;
        for part in &mut parts[..3] {
            let mask = rand::random::<u64>();
            part.push(mask);
            remaining = remaining.wrapping_sub(mask);
        }
        parts[3].push(remaining);
    }
    for i in 0..4 {
        rows[i].extend_from_slice(&parts[i]);
        rows[i].extend_from_slice(&parts[(i + 1) % 4]);
    }
}

fn run(rows: &[Vec<u64>; 4], h3: bool, seal: Option<String>) -> Result<Option<bool>> {
    let home = std::env::var("NOV_REP4_HOME")?;
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../research/uca-account-payment/mpc/uca_candidate.py");
    let mut cmd = if cfg!(windows) {
        let path = Command::new("wsl.exe")
            .args(["-d", "Ubuntu-24.04", "-e", "wslpath", "-a"])
            .arg(script)
            .output()?;
        ensure!(path.status.success(), "WSL path unavailable");
        let mut c = Command::new("wsl.exe");
        c.args([
            "-d",
            "Ubuntu-24.04",
            "-e",
            "python3",
            "-B",
            String::from_utf8(path.stdout)?.trim(),
        ]);
        c
    } else {
        let mut c = Command::new("python3");
        c.arg("-B").arg(script);
        c
    };
    cmd.arg(home);
    if h3 {
        cmd.arg("h3_fee");
    }
    if let Some(pin) = &seal {
        cmd.args(["seal", pin]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child.stdin.take().context("missing input pipe")?;
    for row in rows {
        ensure!(
            row.len() == if h3 { 458 } else { 448 },
            "unexpected share width"
        );
        for &x in row {
            write!(pipe, "{} ", x as i64)?;
        }
        writeln!(pipe)?;
    }
    drop(pipe);
    let result = child.wait_with_output()?;
    ensure!(result.status.success(), "local Rep4 runner failed");
    let text = String::from_utf8(result.stdout)?;
    if seal.is_some() {
        ensure!(text == "sealed\n", "seat preparation failed");
        return Ok(None);
    }
    let mut decisions = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        ensure!(fields.next() == Some("joint"), "missing joint result");
        let value = fields.next().context("no decision")?;
        ensure!(matches!(value, "0" | "1"), "invalid verdict");
        let echo = fields
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(echo == rows[0][..16], "wrong statement echo");
        decisions.push(value == "1");
    }
    ensure!(
        decisions.len() == 4 && decisions.iter().all(|v| *v == decisions[0]),
        "no unanimity"
    );
    Ok(Some(decisions[0]))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    public: &PrivateNovPublicInputsV1,
    witness: &PrivateNovPaymentWitnessV1<'_>,
    intent: &AssetSpendIntentV3,
    statement: &[u8; 96],
    controller_sig: &[u8],
    ephemeral_sig: &[u8],
    previous: &PrivateNovOutputV1,
    old_amount: u128,
) -> Result<()> {
    exercise(
        public,
        witness,
        intent,
        statement,
        controller_sig,
        ephemeral_sig,
        previous,
        old_amount,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn exercise(
    public: &PrivateNovPublicInputsV1,
    witness: &PrivateNovPaymentWitnessV1<'_>,
    intent: &AssetSpendIntentV3,
    statement: &[u8; 96],
    controller_sig: &[u8],
    ephemeral_sig: &[u8],
    previous: &PrivateNovOutputV1,
    old_amount: u128,
    policy: Option<&novovm_protocol::private_nov::PrivateNovFeePolicyV1>,
    pins: Option<([u8; 32], [u8; 32])>,
) -> Result<()> {
    if let Some(policy) = policy {
        policy.check_private_witness(intent, witness)?;
        ensure!(
            statement[32..64]
                == policy.digest(public.chain_id, &public.genesis, &public.effect_contract)?,
            "wrong fee policy digest"
        );
    }
    ensure!(
        public.outputs.len() == 3
            && witness.produced.len() == 3
            && witness.consumed.len() == 1
            && witness.consumed[0].output == *previous
            && witness.recipient_index == 0
            && witness.fee_outputs.len() == 1
            && witness.fee_outputs[0].index == 2
            && public.nullifiers.len() == 1
            && statement[..32] == public.digest()?,
        "invalid Rep4 binding"
    );
    let scope = match pins {
        Some((payment, delivery)) => {
            ensure!(policy.is_some(), "missing H3 policy");
            Sha512::new()
                .chain_update(b"NOV/H3/qualification/v2")
                .chain_update(public.anchor_block_hash)
                .chain_update(public.anchor_state_root)
                .chain_update(payment)
                .chain_update(delivery)
        }
        None => Sha512::new().chain_update(b"NOV/isolated-payment-review/v1"),
    };
    let effect = scope
        .chain_update(statement)
        .chain_update(controller_sig)
        .chain_update(ephemeral_sig)
        .finalize();
    let mut tail = words(&public.nullifiers[0]);
    for out in &public.outputs {
        tail.extend(words(&out.note_commitment));
    }
    tail.extend(words(&effect));
    let lookup = words(&previous.note_commitment);
    for case in [
        "mirror",
        "inflation",
        "wrong-input",
        "wrong-approval",
        "policy-disagreement",
        "fee-shift",
        "valid",
    ] {
        if policy.is_none() && matches!(case, "policy-disagreement" | "fee-shift") {
            continue;
        }
        let header = Sha512::new()
            .chain_update(rand::random::<[u8; 32]>())
            .chain_update(effect)
            .finalize();
        let mut rows = Zeroizing::new(std::array::from_fn(|_| {
            let mut v = Vec::with_capacity(458);
            v.extend(words(&header));
            v.extend_from_slice(&tail);
            v
        }));
        let mut old = Zeroizing::new(vec![1]);
        old.extend_from_slice(&lookup);
        old.extend(limbs(old_amount));
        distribute(&mut rows, &old);
        for _ in 1..8 {
            distribute(&mut rows, &[0; 13]);
        }
        let mut proposal = Zeroizing::new(lookup.clone());
        for amount in [
            witness.consumed[0].opening.amount,
            intent.amount,
            witness.produced[0].opening.amount,
            witness.produced[1].opening.amount,
            witness.produced[2].opening.amount,
        ] {
            proposal.extend(limbs(amount));
        }
        match case {
            "fee-shift" => {
                let change = witness.produced[1].opening.amount;
                let charge = witness.produced[2].opening.amount;
                proposal[20..24]
                    .copy_from_slice(&limbs(change.checked_sub(1).context("no change")?));
                proposal[24..28]
                    .copy_from_slice(&limbs(charge.checked_add(1).context("fee overflow")?));
            }
            "inflation" => proposal[20] ^= 1,
            "wrong-input" => proposal[0] ^= 1,
            _ => {}
        }
        distribute(&mut rows, &proposal);
        let mut approval = Zeroizing::new(lookup.clone());
        approval.extend(limbs(intent.amount));
        approval.extend_from_slice(&tail);
        if case == "wrong-approval" {
            approval[8] ^= 1;
        }
        distribute(&mut rows, &approval);
        if case == "mirror" {
            // Corrupt just one mirror, leaving the reconstructed sum intact.
            let index = 64 + 8 * 26 + 28 + 16;
            rows[3][index] ^= 1;
        }
        let start = std::time::Instant::now();
        if let Some(p) = policy {
            for row in rows.iter_mut() {
                row.extend([u64::from(p.rate_bps), u64::from(p.round_up)]);
                row.extend(limbs(p.minimum));
                row.extend(limbs(p.maximum));
            }
            if case == "policy-disagreement" {
                rows[2][448] ^= 1;
            }
        }
        let seal = if pins.is_some() && case == "valid" {
            std::env::var("NOV_H3_SEAL_TLS_SHA256").ok()
        } else {
            None
        };
        let Some(accepted) = run(&rows, policy.is_some(), seal)? else {
            eprintln!("H3 fresh four-seat input sealed. No local valid verdict or admission.");
            continue;
        };
        ensure!(accepted == (case == "valid"), "wrong Rep4 decision");
        eprintln!(
            "isolated Rep4 height={} case={} accept={} four matching results, wall_ms={}",
            public.anchor_height,
            case,
            accepted,
            start.elapsed().as_millis()
        );
    }
    Ok(())
}
