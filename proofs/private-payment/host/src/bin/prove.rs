use anyhow::{ensure, Context, Result};
use risc0_zkvm::{ExecutorEnv, ExternalProver, Prover, ProverOpts, VerifierContext};
use std::{env, fs, io};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let program = fs::read(args.next().context("missing trusted program")?)?;
    let server = args.next().context("missing local prover binary")?;
    let segment = args
        .next()
        .context("missing segment exponent")?
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid segment"))?
        .parse::<u32>()?;
    let output = args.next().context("missing receipt destination")?;
    ensure!(args.next().is_none(), "unexpected argument");
    let env = ExecutorEnv::builder()
        .segment_limit_po2(segment)
        .stdin(io::stdin())
        .build()?;
    let ctx = VerifierContext::default().with_dev_mode(false);
    let result = ExternalProver::new("local", server).prove_with_ctx(
        env,
        &ctx,
        &program,
        &ProverOpts::succinct(),
    )?;
    result
        .receipt
        .verify_with_context(&ctx, risc0_binfmt::compute_image_id(&program)?)?;
    fs::write(output, bincode::serialize(&result.receipt)?)?;
    eprintln!(
        "cycles={} segments={}",
        result.stats.total_cycles, result.stats.segments
    );
    Ok(())
}
