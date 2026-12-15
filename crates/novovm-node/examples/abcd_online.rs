#[cfg(all(feature = "iroh-transport", feature = "consensus-qualification"))]
fn main() -> anyhow::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let (mode, args) = match args.as_slice() {
        [mode, tail @ ..] if matches!(mode.as_str(), "--submit" | "--series" | "--unordered") => {
            (mode.as_str(), tail)
        }
        other => ("", other),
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
    use novovm_node::native_pipeline::service::client::operator::online_nuap;
    let call = match mode {
        "--submit" => online_nuap::submit,
        "--series" => online_nuap::series,
        "--unordered" => online_nuap::unordered,
        _ => online_nuap::verify,
    };
    let report = call(std::path::Path::new(path), pin, &requests)?;
    println!("{report}");
    Ok(())
}

#[cfg(not(all(feature = "iroh-transport", feature = "consensus-qualification")))]
fn main() {
    panic!("requires iroh-transport and consensus-qualification")
}
