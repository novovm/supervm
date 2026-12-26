#[cfg(all(feature = "iroh-transport", feature = "consensus-qualification"))]
fn main() -> anyhow::Result<()> {
    if novovm_protocol::nov_network::ISOLATED_V4 {
        return std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(run)?
            .join()
            .map_err(|_| anyhow::anyhow!("online verification worker panicked"))?;
    }
    run()
}

#[cfg(all(feature = "iroh-transport", feature = "consensus-qualification"))]
fn run() -> anyhow::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    use novovm_node::native_pipeline::service::client::operator::online_nuap;
    if args.first().is_some_and(|mode| mode == "--header") {
        let [_, path, pin] = args.as_slice() else {
            anyhow::bail!("--header trust.json trust_sha256")
        };
        println!("{}", online_nuap::header(std::path::Path::new(path), pin)?);
        return Ok(());
    }
    let (mode, args) = match args.as_slice() {
        [mode, tail @ ..]
            if matches!(
                mode.as_str(),
                "--reader-id" | "--submit" | "--series" | "--unordered"
            ) =>
        {
            (mode.as_str(), tail)
        }
        other => ("", other),
    };
    // The reader preflight parses the same option before the one-shot submit.
    // A legacy binary must fail there, not after the attempt marker is durable.
    let (until, args) = match args {
        [flag, budget, rest @ ..] if flag == "--follow-ms" => {
            let ms: u64 = budget.parse()?;
            anyhow::ensure!(
                matches!(mode, "--reader-id" | "--unordered") && (1..=45_000).contains(&ms),
                "invalid live verification deadline"
            );
            (
                Some(std::time::Instant::now() + std::time::Duration::from_millis(ms)),
                rest,
            )
        }
        _ => (None, args),
    };
    let [path, pin, files @ ..] = args else {
        anyhow::bail!("trust.json trust_sha256 ordered.nuap ...")
    };
    let from_pipe;
    let files = if matches!(files,[one] if one=="-") && !mode.is_empty() {
        from_pipe = std::io::stdin()
            .lines()
            .collect::<std::io::Result<Vec<_>>>()?;
        from_pipe.as_slice()
    } else {
        files
    };
    let requests = files
        .iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let call = match mode {
        "--reader-id" => {
            println!(
                "{}",
                online_nuap::reader_id(std::path::Path::new(path), pin, &requests)?
            );
            return Ok(());
        }
        "--submit" => online_nuap::submit,
        "--series" => online_nuap::series,
        "--unordered" => online_nuap::unordered,
        _ => online_nuap::verify,
    };
    let path = std::path::Path::new(path);
    let report = match until {
        Some(deadline) => online_nuap::follow_unordered(path, pin, &requests, deadline)?,
        None => call(path, pin, &requests)?,
    };
    println!("{report}");
    Ok(())
}

#[cfg(not(all(feature = "iroh-transport", feature = "consensus-qualification")))]
fn main() {
    panic!("requires iroh-transport and consensus-qualification")
}
