#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use fips204::ml_dsa_65;
    use fips204::traits::{KeyGen, SerDes};
    use std::fmt::Write as _;
    use std::fs::{self, DirBuilder, File, OpenOptions};
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::PathBuf;
    use zeroize::Zeroizing;

    let mut args = std::env::args_os().skip(1);
    let party = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some(party @ ("0" | "1" | "2" | "3")) => party.to_owned(),
        _ => return Err("usage: enroll_rep4_party <0|1|2|3> <private-lab-root>".into()),
    };
    let root = PathBuf::from(args.next().ok_or("missing private lab directory")?);
    if args.next().is_some() {
        return Err("unexpected extra arguments".into());
    }
    let metadata = fs::symlink_metadata(&root)?;
    if !metadata.is_dir() || (metadata.permissions().mode() & 0o777) != 0o700 {
        return Err(
            "the lab directory must be an existing private directory with mode 0700".into(),
        );
    }

    let directory = root.join(format!("rep4-party-{party}"));
    DirBuilder::new().mode(0o700).create(&directory)?;
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut seed[..]).map_err(|_| "host random source unavailable")?;
    let (key, secret) = ml_dsa_65::KG::keygen_from_seed(&seed);
    drop(secret);

    let mut options = OpenOptions::new();
    use std::os::unix::fs::OpenOptionsExt;
    options.write(true).create_new(true).mode(0o600);
    let mut seed_file = options.open(directory.join("receipt.seed"))?;
    seed_file.write_all(&seed[..])?;
    seed_file.sync_all()?;
    drop(seed);

    let public = key.into_bytes();
    let mut public_file = options.open(directory.join("receipt.pub"))?;
    public_file.write_all(&public)?;
    public_file.sync_all()?;
    File::open(&directory)?.sync_all()?;
    File::open(&root)?.sync_all()?;

    let mut public_hex = String::with_capacity(public.len() * 2);
    for byte in public {
        write!(public_hex, "{byte:02x}")?;
    }
    println!("party={party} ml_dsa_65_public_key={public_hex}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Use a private Linux lab directory on the participant host.");
    std::process::exit(1);
}
