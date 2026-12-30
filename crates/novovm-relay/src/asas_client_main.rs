use anyhow::{ensure, Context, Result};
use novovm_relay::asas_client::offline::{sign_to_file, SigningKind};
use novovm_relay::asas_client::{
    public_failure_stage, serve_client, ClientConfigV1, ClientFailureStage,
};

fn installed_contacts(config: &mut ClientConfigV1, digest: &str) -> Result<usize> {
    use std::io::Read;
    if config.carrier_relay_only || config.server_address.is_some() || !config.carrier_fallback {
        return Ok(0);
    }
    let Some(discovery) = config.discovery.as_mut() else {
        return Ok(0);
    };
    let exe = std::env::current_exe()?;
    let path = exe
        .parent()
        .context("missing bundle root")?
        .join("uca/installed-discovery.json");
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    let had_https = !discovery.https_nameservers.is_empty();
    let added = discovery.fill_installed_seed_routes(&bytes, digest)?;
    if !had_https
        && !discovery.https_nameservers.is_empty()
        && std::env::var_os("ACODE_ASAS_ROUTE_LOG").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        eprintln!("ASAS installed HTTPS resolver enabled");
    }
    Ok(added)
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--client-contract" {
        println!("{{\"version\":1,\"role\":\"asas-b-client\",\"transport\":\"novorudp\",\"startsAgent\":false,\"ucaLogin\":1,\"ucaOriginLogin\":1,\"credentialDirectory\":1,\"ucaRootMatch\":1,\"offlineUcaSigning\":1,\"automaticDiscovery\":1,\"nativeDiscovery\":1,\"discoveryPark\":1,\"installedSeedRoutes\":1}}");
        return Ok(());
    }
    if args.len() == 5 && args[0] == "--prepare-transport" {
        let key = std::path::Path::new(&args[1]);
        let library = std::path::Path::new(&args[3]);
        ensure!(
            key.is_absolute() && library.is_absolute(),
            "absolute custody and library required"
        );
        let chain = args[2].to_str().context("invalid chain")?.parse()?;
        let pin = args[4].to_str().context("profile library digest")?;
        let device = novovm_relay::transport_identity::provision_transport_identity(
            key, chain, library, pin,
        )?;
        println!(
            "{}",
            serde_json::json!({"device_public_key":device.public_key()})
        );
        return Ok(());
    }
    ensure!(
        (args.len() == 4
            || args.len() == 5 && (args[4] == "--uca-scope" || args[4] == "--public-asas-device")
            || args.len() == 6 && args[4] == "--installed-directory-sha256"
            || args.len() == 6
                && (args[4] == "--uca-root-match" || args[4] == "--lookup-uca-candidates")
            || args.len() == 12
                && (args[4] == "--sign-registration"
                    || args[4] == "--sign-novonet-device"
                    || args[4] == "--sign-number-claim"
                    || args[4] == "--sign-origin-claim"
                    || args[4] == "--sign-application")
                && args[6] == "--request-sha256"
                && args[8] == "--identity-key"
                && args[10] == "--output")
            && args[0] == "--profile"
            && args[2] == "--profile-sha256",
        "explicit B profile/digest required"
    );
    let digest = args[3]
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("profile digest required"))?;
    let mut config = ClientConfigV1::load(std::path::Path::new(&args[1]), digest)
        .context(ClientFailureStage::Profile)?;
    let installed = args.len() == 6 && args[4] == "--installed-directory-sha256";
    if installed {
        // A missing or changed installation cannot override a saved profile.
        // Keep the original relay, pairing and cached native routes available.
        let count = installed_contacts(&mut config, args[5].to_str().unwrap_or_default());
        if std::env::var_os("ACODE_ASAS_ROUTE_LOG").is_some() {
            match count {
                Ok(n) => eprintln!("ASAS installed seed routes added={n}"),
                Err(_) => eprintln!("ASAS installed seed routes unavailable"),
            }
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(directory) = &config.credentials_directory {
        // Main is still single-threaded: bind the original custody before AOEM/Tokio starts.
        std::env::set_var("CREDENTIALS_DIRECTORY", directory);
    }
    if args.len() == 6 && args[4] == "--lookup-uca-candidates" {
        let number = args[5].to_str().context("invalid number")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let candidates = runtime.block_on(config.directory_candidates(number))?;
        println!("{}", serde_json::to_string(&candidates)?);
        return Ok(());
    }
    if args.len() == 5 && args[4] == "--public-asas-device" {
        println!("{}", serde_json::to_string(&config.public_asas_device()?)?);
        return Ok(());
    }
    if args.len() == 5 {
        println!("{}", serde_json::to_string_pretty(&config.uca_selector()?)?);
        return Ok(());
    }
    if args.len() == 6 && !installed {
        println!(
            "{}",
            serde_json::json!({"matches":config.uca_root_matches(std::path::Path::new(&args[5]))?})
        );
        return Ok(());
    }
    if args.len() == 12 {
        let kind = if args[4] == "--sign-registration" {
            SigningKind::Registration
        } else if args[4] == "--sign-novonet-device" {
            SigningKind::NovonetDevice
        } else if args[4] == "--sign-origin-claim" {
            SigningKind::OriginClaim
        } else if args[4] == "--sign-number-claim" {
            SigningKind::NumberClaim
        } else {
            SigningKind::Application
        };
        let request_sha = args[7]
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("request digest required"))?;
        let receipt = sign_to_file(
            &config,
            kind,
            std::path::Path::new(&args[5]),
            request_sha,
            std::path::Path::new(&args[9]),
            std::path::Path::new(&args[11]),
        )?;
        println!("{}", serde_json::to_string(&receipt)?);
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // The desktop waits for the preflight response before writing any IPC.
    // Never retry a stream once application frames may have been consumed.
    let park =
        std::env::var_os("ASAS_DISCOVERY_PARK_V1").as_deref() == Some(std::ffi::OsStr::new("1"));
    if park {
        let delays =
            novovm_network::native_application::recovery::TransportBackoff::desktop_schedule_ms();
        eprintln!("NOVONET recovery v1 {}", serde_json::to_string(&delays)?);
    }
    let result = loop {
        let attempt = runtime.block_on(serve_client(&config));
        if !park || !matches!(&attempt, Err(e) if public_failure_stage(e) == "discovery") {
            break attempt;
        }
        eprintln!("ASAS discovery idle v1");
        let mut next = [0u8];
        if std::io::Read::read_exact(&mut std::io::stdin(), &mut next).is_err() {
            break Ok(());
        }
        ensure!(next == [b'R'], "unexpected discovery control");
    };
    // A remote close can leave Tokio's blocking stdin reader waiting for
    // Acode, which itself waits for this process to exit before reconnecting.
    // The connection owner has finished and closed the endpoint at this point.
    runtime.shutdown_background();
    result
}
fn main() {
    let result = run();
    if let Err(error) = result {
        eprintln!(
            "ASAS B client failed; stage={}; inspect selected profile and original task; no automatic replay",
            public_failure_stage(&error)
        );
        std::process::exit(1);
    }
}
