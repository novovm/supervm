#[cfg(all(feature = "iroh-transport", feature = "consensus-qualification"))]
fn main() -> anyhow::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let [path, pin, files @ ..] = args.as_slice() else {
        anyhow::bail!("trust.json trust_sha256 ordered.nuap ...")
    };
    let requests = files
        .iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let report = novovm_node::native_pipeline::service::client::operator::online_nuap::verify(
        std::path::Path::new(path),
        pin,
        &requests,
    )?;
    println!("{report}");
    Ok(())
}

#[cfg(not(all(feature = "iroh-transport", feature = "consensus-qualification")))]
fn main() {
    panic!("requires iroh-transport and consensus-qualification")
}
