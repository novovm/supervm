#[cfg(all(feature = "consensus-qualification", feature = "iroh-transport"))]
fn main() -> anyhow::Result<()> {
    use novovm_node::native_pipeline::service::{abcd_witness, config::ResidentConfig};
    use std::path::Path;
    fn pin(s: &str) -> anyhow::Result<[u8; 32]> {
        anyhow::ensure!(s.len() == 64 && s.is_ascii(), "expected sha256");
        let mut p = [0; 32];
        for (i, b) in p.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)?;
        }
        Ok(p)
    }
    let args = std::env::args().collect::<Vec<_>>();
    let [_, config, hash, copy, lib, head, height, request] = args.as_slice() else {
        anyhow::bail!("config config_sha256 detached_copy library_sha256 head_json height signed_request_sha256")
    };
    let result = abcd_witness::verify(
        ResidentConfig::load_pinned(Path::new(config), pin(hash)?)?,
        Path::new(copy),
        pin(lib)?,
        serde_json::from_str(head)?,
        height.parse()?,
        pin(request)?,
    )?;
    println!("{result}");
    Ok(())
}
#[cfg(not(all(feature = "consensus-qualification", feature = "iroh-transport")))]
fn main() {
    panic!("requires consensus-qualification and iroh-transport")
}
