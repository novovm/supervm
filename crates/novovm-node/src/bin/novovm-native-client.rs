//! Operator consumer of the existing native SDK, never a node or executor.
use anyhow::{ensure, Context, Result};
use novovm_node::native_pipeline::service::client::operator;
use std::{env, path::Path};

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    // Installed non-voting client. The release builder pins the platform
    // profile (including its AOEM artifact), never a runtime environment value.
    // Do not fall back to a working-directory profile or another chain.
    #[cfg(feature = "iroh-transport")]
    if args.is_empty() {
        let pin = option_env!("NOVOVM_INSTALLED_DISCOVERY_SHA256")
            .context("missing build-time NOV discovery profile digest")?;
        ensure!(
            pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid build-time NOV discovery profile digest"
        );
        let executable = env::current_exe()?;
        let profile = executable
            .parent()
            .context("installed client directory missing")?
            .join("config/discovery/installed-discovery.json");
        return novovm_node::native_pipeline::service::network::follow_installed_state(
            &profile,
            Some(pin),
        );
    }
    const USAGE: &str = "usage: novovm-native-client <client-config.json> status | origin-material <identity> <height|auto> | query <request.nvquery> | submit <signed-batch.nuapfl> | submit-registration <signed.nuir> | registration-status <signed.nuir> | submit-application <signed.nuap> | application-status <signed.nuap> | consensus-proposal <height> <round> <tx-hash> [--legacy] | activation-anchor <height> <output> | verified-receipt <trusted-parent.json> <tx-hash>\n       novovm-native-client <installed-discovery-profile.json> discover [profile-sha256] | discover-verified-receipt <tx-hash> [profile-sha256 [--existing-identity]] [--height N | --lookup-height] [--export-proof FILE] | verify-receipt-proof <profile-sha256> <tx-hash> <height> <proof> | check-installed-profile <profile-sha256> | submit-installed-registration <profile-sha256> <signed.nuir> | installed-registration-status <profile-sha256> <signed.nuir> | sync-chain | sync-state | follow-registration <profile-sha256> [height signed-request | --origin identity | --first-device] | follow-state [profile-sha256] | follow-state <profile-sha256> --public-read-max-state-nodes <limit> [absolute-stop-file] | activation-parent <height> <profile-sha256> <output> | verify-uca-execution <profile-sha256> <archive.bin> | prove-uca-authority <profile-sha256> <review.json> <review-sha256> <output> | verify-uca-authority <profile-sha256> <review.json> <review-sha256> <proof> | prove-uca-number or verify-uca-number <profile-sha256> <review.json> <review-sha256> <expected-decimal-number> <proof-file> | prove-uca-number-mapping or verify-uca-number-mapping <profile-sha256> <mapping-review.json> <review-sha256> <proof-file> | export-uca-origin-claim <profile-sha256> <owner-input.json> <input-sha256> <material.json> <output.json> [--genesis-manifest <version> <manifest.json>] | prove-uca-origin or verify-uca-origin <profile-sha256> <review.json> <review-sha256> <position-number> <proof-file> | uca-proof-peer-identity <profile-sha256> | uca-network-device-selector <profile-sha256> <uca-identity> | run-uca-proof-worker or dispatch-uca-proofs or probe-uca-proof-workers <profile-sha256> <work-config.json> <config-sha256> | publish-uca-origin-proof <profile-sha256> <review.json> <review-sha256> <position-number> <proof-file> | fetch-uca-origin-proof <profile-sha256> <review.json> <review-sha256> <position-number> <proof-sha256> <output> | prove-uca-origin-mapping or verify-uca-origin-mapping <profile-sha256> <mapping-review.json> <review-sha256> <proof-file> | serve-read-snapshot or serve-public-read-snapshot <profile-sha256> <height> <max-state-nodes> <serve-seconds> [verify-seconds=300] | run-public-read-snapshot <profile-sha256> <height> <max-state-nodes> [absolute-stop-file]\n       novovm-native-client <bootstrap-config.json> run-discovery-bootstrap <config-sha256>";
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        #[cfg(feature = "iroh-transport")]
        println!("       novovm-native-client (follow the installed NOV network)");
        #[cfg(feature = "iroh-transport")]
        println!("       novovm-native-client <installed-profile> checkpoint-state <profile-sha256> <height> <data-root> <max-state-nodes> <budget-ms> [export-parent]");
        #[cfg(feature = "iroh-transport")]
        println!("       novovm-native-client <installed-profile> audit-archive <profile-sha256> <height> <data-root> <max-state-nodes> <budget-ms> <detached-db>");
        println!("{USAGE}\n       novovm-native-client <installed-discovery-profile.json> verify-installed-registration <profile-sha256> <height> <signed.nuir>");
        println!("       novovm-native-client <installed-discovery-profile.json> submit-installed-application | installed-application-status <profile-sha256> <signed.nuap>");
        #[cfg(feature = "iroh-transport")]
        println!("       novovm-native-client <installed-discovery-profile.json> acode-pair <profile-sha256> (one JSON line on stdin)");
        println!("       novovm-native-client <installed-discovery-profile.json> persistent-uca-device-grants <profile-sha256>");
        println!("       novovm-native-client <installed-discovery-profile.json> check-uca-network-device <profile-sha256> <uca-identity> <raw-transport-public-key>");
        println!("       novovm-native-client <installed-discovery-profile.json> resolve-uca-peer <profile-sha256> <uca-number> <transport-custody-file>");
        println!("       novovm-native-client <installed-discovery-profile.json> check-uca-peer <profile-sha256> <uca-number> <raw-transport-public-key>");
        println!("       novovm-native-client <installed-discovery-profile.json> prove-native-economics or verify-native-economics <profile-sha256> <height> <proof-file> <approved-economic-domain-hex>");
        println!("       novovm-native-client <installed-discovery-profile.json> verify-enrollment-voucher <profile-sha256> <raw-voucher-public-key>");
        println!("       novovm-native-client <installed-discovery-profile.json> verify-node-enrollment <profile-sha256> <uca-number> <raw-device-public-key> <receiving-number>");
        println!("       novovm-native-client <installed-discovery-profile.json> run-native-uca-locator-publisher <profile-sha256> <signed-node-locator.json> <transport-custody-file> <uca-number>");
        return Ok(());
    }
    ensure!(args.len() >= 2, "{USAGE}");
    let action = args[1].to_str().context("non-UTF8 action")?;
    if action == "--asas-authority" {
        ensure!(args.len() == 3, "authority profile and digest required");
        return operator::serve_authority(
            Path::new(&args[0]),
            args[2]
                .to_str()
                .context("authority profile digest required")?,
        );
    }
    let config = Path::new(&args[0]);
    #[cfg(feature = "iroh-transport")]
    if action == "acode-pair" {
        ensure!(
            args.len() == 3,
            "expected the installed profile digest only"
        );
        return novovm_node::native_pipeline::service::network::run_installed_acode_pairing(
            config,
            args[2].to_str().context("profile SHA-256")?,
        );
    }
    if action == "persistent-uca-device-grants" {
        ensure!(args.len() == 3, "installed profile SHA-256 required");
        #[cfg(feature = "iroh-transport")]
        {
            let authority =
                novovm_node::native_pipeline::service::network::InstalledUcaAuthority::open(
                    config,
                    args[2].to_str().context("profile SHA-256")?,
                )?;
            let enabled = authority.supports_persistent_device_grants_at_latest_finalized()?;
            println!("{}", serde_json::json!({"enabled": enabled}));
            return Ok(());
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("persistent UCA device grants require NOVONET signed discovery");
    }
    if matches!(
        action,
        "submit-installed-application" | "installed-application-status"
    ) {
        ensure!(
            args.len() == 4,
            "installed application requires profile SHA-256 and signed NUAP"
        );
        #[cfg(feature = "iroh-transport")]
        {
            let result =
                novovm_node::native_pipeline::service::network::run_installed_uca_application(
                    config,
                    args[2].to_str().context("profile SHA-256")?,
                    Path::new(&args[3]),
                    action == "submit-installed-application",
                )?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("installed application requires NOVONET signed discovery");
    }
    if action == "verify-installed-registration" {
        ensure!(
            args.len() == 5,
            "registration verification requires profile SHA-256, height and signed NUIR"
        );
        #[cfg(feature = "iroh-transport")]
        {
            let evidence = novovm_node::native_pipeline::service::network::verify_installed_registration_evidence(
                config,
                args[2].to_str().context("profile SHA-256")?,
                args[3].to_str().context("registration height")?.parse()?,
                Path::new(&args[4]),
            )?;
            println!("{}", serde_json::to_string_pretty(&evidence)?);
            return Ok(());
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("installed registration verification requires NOVONET signed discovery");
    }
    if matches!(
        action,
        "submit-installed-registration" | "installed-registration-status"
    ) {
        ensure!(
            args.len() == 4,
            "installed registration requires profile SHA-256 and signed NUIR"
        );
        #[cfg(feature = "iroh-transport")]
        {
            let result =
                novovm_node::native_pipeline::service::network::run_installed_uca_registration(
                    config,
                    args[2].to_str().context("profile SHA-256")?,
                    Path::new(&args[3]),
                    action == "submit-installed-registration",
                )?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("installed registration requires NOVONET signed discovery");
    }
    if action == "run-native-locator-publisher" {
        ensure!(
            args.len() == 5,
            "usage: novovm-native-client <installed-discovery-profile.json> run-native-locator-publisher <profile-sha256> <signed-node-locator.json> <transport-custody-file>"
        );
        #[cfg(feature = "iroh-transport")]
        return novovm_node::native_pipeline::service::network::run_installed_native_locator_publisher(
            config,
            args[2].to_str().context("profile SHA-256")?,
            Path::new(&args[3]),
            Path::new(&args[4]),
        );
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("native locator publication requires the NOVONET carrier feature");
    }
    if action == "run-native-uca-locator-publisher" {
        ensure!(
            args.len() == 6,
            "usage: novovm-native-client <installed-discovery-profile.json> run-native-uca-locator-publisher <profile-sha256> <signed-node-locator.json> <transport-custody-file> <uca-number>"
        );
        #[cfg(feature = "iroh-transport")]
        return novovm_node::native_pipeline::service::network::run_installed_native_uca_locator_publisher(
            config,
            args[2].to_str().context("profile SHA-256")?,
            Path::new(&args[3]),
            Path::new(&args[4]),
            args[5].to_str().context("UCA number")?,
        );
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("native UCA locator publication requires the NOVONET carrier feature");
    }
    if action == "run-discovery-bootstrap" {
        ensure!(args.len() == 3, "bootstrap config and SHA-256 required");
        #[cfg(all(any(windows, target_os = "linux"), feature = "iroh-transport"))]
        return novovm_node::native_pipeline::service::network::run_discovery_bootstrap(
            config,
            args[2]
                .to_str()
                .context("bootstrap configuration SHA-256")?,
        );
        #[cfg(not(all(any(windows, target_os = "linux"), feature = "iroh-transport")))]
        anyhow::bail!("discovery bootstrap requires protected Windows or Linux custody and the NOVONET carrier");
    }
    if action == "run-public-read-archive" {
        ensure!(
            (6..=7).contains(&args.len()),
            "usage: novovm-native-client <installed-discovery-profile.json> run-public-read-archive <profile-sha256> <height> <max-state-nodes> <detached-archive-db> [absolute-stop-file]"
        );
        #[cfg(feature = "iroh-transport")]
        return novovm_node::native_pipeline::service::network::run_installed_public_read_archive(
            config,
            args[2].to_str().context("profile SHA-256")?,
            args[3].to_str().context("snapshot height")?.parse()?,
            args[4].to_str().context("snapshot node budget")?.parse()?,
            Path::new(&args[5]),
            args.get(6).map(Path::new),
        );
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("block archive serving requires the NOVONET carrier feature");
    }
    if action == "run-public-read-snapshot" {
        ensure!((5..=6).contains(&args.len()), "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        return novovm_node::native_pipeline::service::network::run_installed_public_read_snapshot(
            config,
            args[2].to_str().context("profile SHA-256")?,
            args[3].to_str().context("snapshot height")?.parse()?,
            args[4].to_str().context("snapshot node budget")?.parse()?,
            args.get(5).map(Path::new),
        );
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("read snapshot serving requires the NOVONET carrier feature");
    }
    if matches!(action, "serve-read-snapshot" | "serve-public-read-snapshot") {
        ensure!((6..=7).contains(&args.len()), "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            let pin = args[2].to_str().context("profile SHA-256")?;
            let height = args[3].to_str().context("snapshot height")?.parse()?;
            let max_nodes = args[4].to_str().context("snapshot node budget")?.parse()?;
            let seconds = args[5]
                .to_str()
                .context("snapshot serving duration")?
                .parse()?;
            let verify_seconds = args
                .get(6)
                .map(|arg| {
                    arg.to_str()
                        .context("snapshot verification duration")?
                        .parse::<u64>()
                        .context("snapshot verification duration")
                })
                .transpose()?
                .unwrap_or(300);
            use novovm_node::native_pipeline::service::network::{
                serve_installed_public_read_snapshot, serve_installed_read_snapshot,
            };
            let serve = if action == "serve-public-read-snapshot" {
                serve_installed_public_read_snapshot
            } else {
                serve_installed_read_snapshot
            };
            return serve(config, pin, height, max_nodes, seconds, verify_seconds);
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("read snapshot serving requires the NOVONET carrier feature");
    }
    if action == "follow-execution" {
        ensure!(
            matches!(args.len(), 5 | 6),
            "usage: novovm-native-client <installed-discovery-profile.json> follow-execution <profile-sha256> <original-node-config.json> <max-state-nodes> [absolute-stop-file]"
        );
        #[cfg(feature = "iroh-transport")]
        return novovm_node::native_pipeline::service::network::follow_installed_execution(
            config,
            args[2].to_str().context("profile SHA-256")?,
            Path::new(&args[3]),
            args[4].to_str().context("snapshot node budget")?.parse()?,
            args.get(5).map(Path::new),
        );
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("finalized block execution requires the NOVONET carrier feature");
    }
    #[cfg(feature = "iroh-transport")]
    if action == "follow-registration" {
        if args.len() == 4 && args[3] == "--first-device" {
            use std::io::Read;
            let (identity, device, minimum) =
                serde_json::from_reader(std::io::stdin().lock().take(16384))?;
            return novovm_node::native_pipeline::service::network::follow_installed_first_enrollment(
                config,
                args[2].to_str().context("profile pin")?,
                identity,
                device,
                minimum,
            );
        }
        ensure!(matches!(args.len(), 3 | 5), "{USAGE}");
        let origin = if args.len() == 5 && args[3] == "--origin" {
            Some(args[4].to_str().context("origin identity")?)
        } else {
            None
        };
        let target = if args.len() == 5 && origin.is_none() {
            Some((
                args[3].to_str().context("height")?.parse()?,
                Path::new(&args[4]),
            ))
        } else {
            None
        };
        return novovm_node::native_pipeline::service::network::follow_installed_registration(
            config,
            args[2].to_str().context("profile pin")?,
            target,
            origin,
        );
    }
    if action == "follow-state" {
        if matches!(args.len(), 5 | 6) && args[3] == "--public-read-max-state-nodes" {
            #[cfg(feature = "iroh-transport")]
            return novovm_node::native_pipeline::service::network::follow_and_serve_installed_state(
                config,
                args[2].to_str().context("profile SHA-256")?,
                args[4].to_str().context("snapshot node budget")?.parse()?,
                args.get(5).map(Path::new),
            );
            #[cfg(not(feature = "iroh-transport"))]
            anyhow::bail!("public read serving requires the NOVONET carrier feature");
        }
        ensure!(args.len() <= 3, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        return novovm_node::native_pipeline::service::network::follow_installed_state(
            config,
            args.get(2)
                .map(|arg| arg.to_str().context("non-UTF8 profile pin"))
                .transpose()?,
        );
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("installed discovery requires the NOVONET carrier feature");
    }
    let report = if action == "discover" {
        ensure!(args.len() <= 3, "{USAGE}");
        discover(
            config,
            args.get(2)
                .map(|arg| arg.to_str().context("non-UTF8 profile pin"))
                .transpose()?,
        )?
    } else if action == "check-installed-profile" {
        ensure!(args.len() == 3, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            novovm_node::native_pipeline::service::network::check_installed_profile(
                config,
                args[2].to_str().context("non-UTF8 profile pin")?,
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("installed discovery requires the NOVONET carrier feature");
    } else if action == "origin-material" {
        ensure!(args.len() == 4, "{USAGE}");
        let identity = args[2].to_str().context("UCA identity")?;
        let height = args[3].to_str().context("origin height or auto")?;
        if height == "auto" {
            operator::origin_material_auto(config, identity)?
        } else {
            operator::origin_material(config, identity, height.parse()?)?
        }
    } else if action == "export-uca-origin-claim" {
        ensure!(matches!(args.len(), 7 | 10), "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            let manifest = if args.len() == 10 {
                ensure!(args[7] == "--genesis-manifest", "{USAGE}");
                Some((
                    args[8]
                        .to_str()
                        .context("genesis initialization version")?
                        .parse()?,
                    Path::new(&args[9]),
                ))
            } else {
                None
            };
            novovm_node::native_pipeline::service::network::uca_number_proof::owner_review::export(
                config,
                args[2].to_str().context("profile SHA-256")?,
                Path::new(&args[3]),
                args[4].to_str().context("owner input SHA-256")?,
                Path::new(&args[5]),
                Path::new(&args[6]),
                manifest,
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("origin claim review requires installed chain verification");
    } else if action == "sync-state" && args.len() == 5 && args[3] == "--from-validator" {
        #[cfg(feature = "iroh-transport")]
        {
            novovm_node::native_pipeline::service::network::sync_installed_state_from_validator(
                config,
                args[2].to_str().context("profile SHA-256")?,
                args[4]
                    .to_str()
                    .context("validator transport fingerprint")?,
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("installed discovery requires the NOVONET carrier feature");
    } else if matches!(action, "sync-chain" | "sync-state") {
        ensure!(args.len() == 2, "{USAGE}");
        sync_chain(config, action == "sync-state")?
    } else if action == "verify-node-enrollment" {
        ensure!(args.len() == 6, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;

            let authority =
                InstalledUcaAuthority::open(config, args[2].to_str().context("profile SHA-256")?)?;
            let receiving = authority.verify_node_enrollment(
                args[3].to_str().context("UCA number")?,
                &read_mldsa_public_key(Path::new(&args[4]))?,
                args[5].to_str().context("receiving number")?,
            )?;
            serde_json::to_value(receiving)?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("node enrollment checks require installed chain verification");
    } else if matches!(
        action,
        "prove-native-economics"
            | "verify-native-economics"
            | "prove-native-treasury"
            | "verify-native-treasury"
    ) {
        ensure!(
            matches!(action, "prove-native-economics" | "verify-native-economics"),
            "public treasury balances retired; recover authorized private notes"
        );
        ensure!(args.len() == 6, "economic proof requires profile SHA-256, height, proof file and approved economic domain");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::{network::InstalledUcaAuthority, rpc::hex};

            let authority =
                InstalledUcaAuthority::open(config, args[2].to_str().context("profile SHA-256")?)?;
            let height = args[3].to_str().context("finalized height")?.parse()?;
            let file = Path::new(&args[4]);
            let hex_pin = args[5].to_str().context("economic domain")?;
            ensure!(
                hex_pin.len() == 64 && hex_pin.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid economic domain"
            );
            let mut pin = [0u8; 32];
            for (i, byte) in pin.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex_pin[2 * i..2 * i + 2], 16)?;
            }
            let verified = if action == "prove-native-economics" {
                authority.export_native_economics_proof(height, pin, file)?
            } else {
                authority.verify_native_economics_file(height, pin, file)?
            };
            serde_json::json!({
                "height": verified.height,
                "block_hash": hex(&verified.block_hash),
                "state_root": hex(&verified.state_root),
                "economic_domain": hex(&verified.economic_domain),
                "nonfounder_count": verified.nonfounder_count,
                "issued_atoms": verified.issued_atoms.to_string(),
                "identity_fees_atoms": verified.identity_fees_atoms.to_string(),
                "contribution_atoms": verified.contribution_atoms.to_string(),
            })
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("native economics proofs require installed chain verification");
    } else if action == "verify-enrollment-voucher" {
        ensure!(args.len() == 4, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
            let key = read_mldsa_public_key(Path::new(&args[3]))?;
            let authority =
                InstalledUcaAuthority::open(config, args[2].to_str().context("profile SHA-256")?)?;
            let verified = authority.verify_enrollment_voucher(&key)?;
            serde_json::to_value(verified)?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("voucher funding checks require installed chain verification");
    } else if action == "check-asas-scope" {
        ensure!(
            args.len() == 4,
            "expected profile digest and ASAS scope file"
        );
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
            use novovm_protocol::uca_application::ApplicationGrantSelectorV1;
            let file = Path::new(&args[3]);
            ensure!(
                file.is_file() && file.metadata()?.len() <= 16384,
                "invalid ASAS scope"
            );
            let selector: ApplicationGrantSelectorV1 =
                serde_json::from_slice(&std::fs::read(file)?)?;
            ensure!(
                selector.application == novovm_protocol::asas_login::application_id(),
                "expected ASAS grant"
            );
            let mut authority =
                InstalledUcaAuthority::open(config, args[2].to_str().context("profile SHA-256")?)?;
            let grant = authority.read_current_device_grant(selector.clone())?;
            serde_json::json!({
                "scope": "asas", "height": grant.height, "revision": grant.revision,
                "authorized": grant.permits_device_at_observed_height(&selector, grant.revision),
            })
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("ASAS scope checks require installed chain verification");
    } else if action == "check-uca-peer" || action == "resolve-uca-peer" {
        ensure!(
            args.len() == 5,
            "expected profile digest, UCA number and transport file"
        );
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
            use sha2::{Digest, Sha256};

            let number = args[3].to_str().context("UCA number")?;
            let pin = args[2].to_str().context("profile SHA-256")?;
            let (key, address, grant) = if action == "resolve-uca-peer" {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(Box::pin(InstalledUcaAuthority::resolve_uca_peer_for_dial(
                        config,
                        pin,
                        number,
                        Path::new(&args[4]),
                        std::env::var_os("ACODE_RETAIN_DIAL_ROUTE").as_deref()
                            == Some(std::ffi::OsStr::new("1")),
                    )))?
            } else {
                let key = read_mldsa_public_key(Path::new(&args[4]))?;
                ensure!(key.iter().any(|b| *b != 0), "invalid device public key");
                let mut authority = InstalledUcaAuthority::open(config, pin)?;
                let (address, grant) = authority
                    .authorized_uca_peer(number, &key)?
                    .context("UCA peer device not authorized")?;
                (key, address, grant)
            };
            let mut result = serde_json::json!({
                "uca_number": number,
                "authorized": true,
                "device_sha256": format!("{:x}", Sha256::digest(&key)),
                "identity": address.identity.as_str(),
                "height": address.certified_height,
                "state_root": novovm_node::native_pipeline::service::rpc::hex(&address.state_root),
                "issuer_key_ref": novovm_node::native_pipeline::service::rpc::hex(&grant.issuer_key_ref),
            });
            if action == "resolve-uca-peer" {
                result["server_key"] = serde_json::json!(key);
            }
            result
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("UCA peer checks require installed chain verification");
    } else if action == "check-uca-network-device" {
        ensure!(args.len() == 5,
            "usage: novovm-native-client <installed-profile.json> check-uca-network-device <profile-sha256> <uca-identity> <raw-transport-public-key>");
        #[cfg(feature = "iroh-transport")]
        {
            novovm_node::native_pipeline::service::network::uca_number_proof::check_uca_network_device(
                config,
                args[2].to_str().context("profile SHA-256")?,
                args[3].to_str().context("UCA identity")?,
                Path::new(&args[4]),
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("NOVONET device grant checks require installed chain verification");
    } else if action == "uca-network-device-selector" {
        ensure!(args.len() == 4, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::uca_number_proof;
            uca_number_proof::uca_network_device_selector(
                config,
                args[2].to_str().context("profile SHA-256")?,
                args[3].to_str().context("UCA identity")?,
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("NOVONET device scope requires installed chain verification");
    } else if matches!(
        action,
        "uca-proof-peer-identity"
            | "run-uca-proof-worker"
            | "dispatch-uca-proofs"
            | "probe-uca-proof-workers"
    ) {
        let identify = action == "uca-proof-peer-identity";
        ensure!(args.len() == if identify { 3 } else { 5 }, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::uca_number_proof;
            let pin = args[2].to_str().context("profile SHA-256")?;
            if identify {
                uca_number_proof::uca_proof_peer_identity(config, pin)?
            } else {
                let settings = Path::new(&args[3]);
                let settings_pin = args[4].to_str().context("work configuration SHA-256")?;
                if action == "run-uca-proof-worker" {
                    uca_number_proof::run_uca_proof_worker(config, pin, settings, settings_pin)?;
                    serde_json::json!({"status": "stopped"})
                } else if action == "probe-uca-proof-workers" {
                    uca_number_proof::probe_uca_proof_workers(config, pin, settings, settings_pin)?
                } else {
                    let report =
                        uca_number_proof::dispatch_uca_proofs(config, pin, settings, settings_pin)?;
                    if report["requested"] != report["finished"] {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                        anyhow::bail!("UCA proof dispatch ended with unresolved jobs");
                    }
                    report
                }
            }
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("UCA remote proof work requires installed chain verification");
    } else if matches!(
        action,
        "publish-uca-origin-proof" | "fetch-uca-origin-proof"
    ) {
        let fetch = action == "fetch-uca-origin-proof";
        ensure!(args.len() == if fetch { 8 } else { 7 }, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::uca_number_proof;
            let profile_pin = args[2].to_str().context("profile SHA-256")?;
            let review = Path::new(&args[3]);
            let review_pin = args[4].to_str().context("UCA review SHA-256")?;
            let origin = args[5].to_str().context("UCA position number")?.parse()?;
            if fetch {
                let hash = args[6].to_str().context("proof SHA-256")?;
                ensure!(
                    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
                    "invalid proof SHA-256"
                );
                let mut digest = [0; 32];
                for (offset, byte) in digest.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&hash[2 * offset..2 * offset + 2], 16)?;
                }
                uca_number_proof::fetch_origin_proof_installed(
                    config,
                    profile_pin,
                    review,
                    review_pin,
                    origin,
                    digest,
                    Path::new(&args[7]),
                )?
            } else {
                uca_number_proof::publish_origin_proof_installed(
                    config,
                    profile_pin,
                    review,
                    review_pin,
                    origin,
                    Path::new(&args[6]),
                )?
            }
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("published UCA authority requires installed chain verification");
    } else if matches!(
        action,
        "prove-uca-authority"
            | "verify-uca-authority"
            | "prove-uca-number"
            | "verify-uca-number"
            | "prove-uca-number-mapping"
            | "verify-uca-number-mapping"
            | "prove-uca-origin"
            | "verify-uca-origin"
            | "prove-uca-origin-mapping"
            | "verify-uca-origin-mapping"
    ) {
        let numbered = matches!(
            action,
            "prove-uca-number" | "verify-uca-number" | "prove-uca-origin" | "verify-uca-origin"
        );
        ensure!(args.len() == if numbered { 7 } else { 6 }, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::{
                prove_installed_uca_authority, verify_installed_uca_authority,
            };
            let profile_pin = args[2].to_str().context("profile SHA-256")?;
            let review = Path::new(&args[3]);
            let review_pin = args[4].to_str().context("UCA review SHA-256")?;
            let input = Path::new(&args[if numbered { 6 } else { 5 }]);
            use novovm_node::native_pipeline::service::network::uca_number_proof;
            if action.ends_with("-mapping") {
                let operation = match action {
                    "prove-uca-origin-mapping" => uca_number_proof::prove_origin_mapping_installed,
                    "verify-uca-origin-mapping" => {
                        uca_number_proof::verify_origin_mapping_installed
                    }
                    "prove-uca-number-mapping" => uca_number_proof::prove_mapping_installed,
                    _ => uca_number_proof::verify_mapping_installed,
                };
                operation(config, profile_pin, review, review_pin, input)?
            } else if matches!(action, "prove-uca-origin" | "verify-uca-origin") {
                let origin = args[5].to_str().context("UCA position number")?.parse()?;
                let operation = if action == "prove-uca-origin" {
                    uca_number_proof::prove_origin_installed
                } else {
                    uca_number_proof::verify_origin_installed
                };
                operation(config, profile_pin, review, review_pin, origin, input)?
            } else if numbered {
                let decimal = args[5].to_str().context("UCA decimal number")?;
                let number: u64 = decimal.parse().context("UCA decimal number")?;
                ensure!(number.to_string() == decimal, "noncanonical UCA number");
                if action == "prove-uca-number" {
                    uca_number_proof::prove_installed(
                        config,
                        profile_pin,
                        review,
                        review_pin,
                        number,
                        input,
                    )?
                } else {
                    uca_number_proof::verify_installed(
                        config,
                        profile_pin,
                        review,
                        review_pin,
                        number,
                        input,
                    )?
                }
            } else if action == "prove-uca-authority" {
                prove_installed_uca_authority(config, profile_pin, review, review_pin, input)?
            } else {
                verify_installed_uca_authority(config, profile_pin, review, review_pin, input)?
            }
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("portable UCA authority requires installed chain verification");
    } else if action == "verify-uca-execution" {
        ensure!(args.len() == 4, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            novovm_node::native_pipeline::service::network::verify_installed_uca_execution(
                config,
                args[2].to_str().context("non-UTF8 profile pin")?,
                Path::new(&args[3]),
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("UCA execution replay requires installed chain verification");
    } else if action == "discover-verified-receipt" {
        ensure!((3..=9).contains(&args.len()), "{USAGE}");
        discovered_receipt(
            config,
            args[2].to_str().context("non-UTF8 transaction hash")?,
            &args[3..],
        )?
    } else if action == "verify-receipt-proof" {
        ensure!(args.len() == 6, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            novovm_node::native_pipeline::service::network::verify_installed_receipt_proof(
                config,
                args[2].to_str().context("non-UTF8 profile pin")?,
                args[3].to_str().context("non-UTF8 transaction hash")?,
                args[4]
                    .to_str()
                    .context("non-UTF8 receipt height")?
                    .parse()?,
                Path::new(&args[5]),
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("offline receipt proof requires installed chain verification");
    } else if matches!(action, "checkpoint-state" | "audit-archive") {
        ensure!(
            args.len() == 8 || (action == "checkpoint-state" && args.len() == 7),
            "{USAGE}"
        );
        #[cfg(feature = "iroh-transport")]
        {
            use novovm_node::native_pipeline::service::network::ReadSnapshot;
            let data = Path::new(&args[4]);
            let pin = args[2].to_str().context("profile SHA-256")?;
            let height = args[3].to_str().context("checkpoint height")?.parse()?;
            let limit = args[5].to_str().context("state node budget")?.parse()?;
            let budget = args[6].to_str().context("checkpoint budget")?.parse()?;
            let deadline = std::time::Instant::now()
                .checked_add(std::time::Duration::from_millis(budget))
                .context("invalid checkpoint deadline")?;
            if action == "audit-archive" {
                ReadSnapshot::audit_archive(
                    data,
                    config,
                    pin,
                    height,
                    limit,
                    deadline,
                    Path::new(&args[7]),
                )?
            } else {
                ReadSnapshot::checkpoint_state(
                    data,
                    config,
                    pin,
                    height,
                    limit,
                    deadline,
                    args.get(7).map(Path::new),
                )?
            }
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("state and archive verification require installed chain verification");
    } else if action == "activation-parent" {
        ensure!(args.len() == 5, "{USAGE}");
        #[cfg(feature = "iroh-transport")]
        {
            novovm_node::native_pipeline::service::network::export_activation_parent(
                config,
                args[3].to_str().context("non-UTF8 profile pin")?,
                args[2]
                    .to_str()
                    .context("non-UTF8 parent height")?
                    .parse()?,
                Path::new(&args[4]),
            )?
        }
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("activation parent export requires installed chain verification");
    } else if action == "activation-anchor" {
        ensure!(args.len() == 4, "{USAGE}");
        let height = args[2]
            .to_str()
            .context("non-UTF8 anchor height")?
            .parse()?;
        operator::activation_anchor(config, height, Path::new(&args[3]))?
    } else if action == "verified-receipt" {
        ensure!(args.len() == 4, "{USAGE}");
        operator::verified_receipt(
            config,
            Path::new(&args[2]),
            args[3].to_str().context("non-UTF8 transaction hash")?,
        )?
    } else if action == "consensus-proposal" {
        ensure!(
            args.len() == 5 || args.len() == 6 && args[5] == "--legacy",
            "{USAGE}"
        );
        let height = args[2].to_str().context("non-UTF8 height")?.parse()?;
        let round = args[3].to_str().context("non-UTF8 round")?.parse()?;
        let hash = args[4].to_str().context("non-UTF8 transaction hash")?;
        if args.len() == 6 {
            operator::consensus_proposal_legacy(config, height, round, hash)?
        } else {
            operator::consensus_proposal(config, height, round, hash)?
        }
    } else {
        ensure!((2..=3).contains(&args.len()), "{USAGE}");
        operator::run(config, action, args.get(2).map(Path::new))?
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(feature = "iroh-transport")]
fn discover(config: &Path, pin: Option<&str>) -> Result<serde_json::Value> {
    novovm_node::native_pipeline::service::network::discover_installed_from_profile(config, pin)
}

#[cfg(not(feature = "iroh-transport"))]
fn discover(_config: &Path, _pin: Option<&str>) -> Result<serde_json::Value> {
    anyhow::bail!("installed discovery requires the NOVONET carrier feature")
}

#[cfg(feature = "iroh-transport")]
fn discovered_receipt(
    config: &Path,
    hash: &str,
    options: &[std::ffi::OsString],
) -> Result<serde_json::Value> {
    use novovm_node::native_pipeline::service::network::{
        discover_existing_verified_receipt_at, discover_verified_receipt_at,
        export_discovered_receipt_proof, ReceiptLocation,
    };
    let (options, output) = match options {
        [selection @ .., flag, output] if flag == "--export-proof" => {
            (selection, Some(Path::new(output)))
        }
        _ => (options, None),
    };
    let options = options
        .iter()
        .map(|arg| arg.to_str().context("non-UTF8 receipt option"))
        .collect::<Result<Vec<_>>>()?;
    let (pin, selection) = match options.as_slice() {
        [pin, remaining @ ..] if !pin.starts_with('-') => (Some(*pin), remaining),
        remaining => (None, remaining),
    };
    let existing = selection.strip_prefix(&["--existing-identity"]);
    let location = match existing.unwrap_or(selection) {
        [] => ReceiptLocation::AnchorSuccessor,
        ["--lookup-height"] => ReceiptLocation::QueryByHash,
        ["--height", value] => {
            let height = value
                .parse::<std::num::NonZeroU64>()
                .context("receipt height must be a positive integer")?;
            ReceiptLocation::Height(height.get())
        }
        _ => anyhow::bail!(
            "expected [profile-sha256 [--existing-identity]] [--height N | --lookup-height]"
        ),
    };
    if let Some(output) = output {
        export_discovered_receipt_proof(
            config,
            hash,
            pin.context("proof export requires a pinned profile")?,
            location,
            existing.is_some(),
            output,
        )
    } else if existing.is_some() {
        discover_existing_verified_receipt_at(
            config,
            hash,
            pin.context("existing identity requires a pinned profile")?,
            location,
        )
    } else {
        discover_verified_receipt_at(config, hash, pin, location)
    }
}

#[cfg(not(feature = "iroh-transport"))]
fn discovered_receipt(
    _config: &Path,
    _hash: &str,
    _options: &[std::ffi::OsString],
) -> Result<serde_json::Value> {
    anyhow::bail!("installed discovery requires the NOVONET carrier feature")
}

#[cfg(feature = "iroh-transport")]
fn sync_chain(config: &Path, with_state: bool) -> Result<serde_json::Value> {
    use novovm_node::native_pipeline::service::network::{
        sync_installed_chain, sync_installed_state,
    };
    if with_state {
        sync_installed_state(config)
    } else {
        sync_installed_chain(config)
    }
}

#[cfg(not(feature = "iroh-transport"))]
fn sync_chain(_config: &Path, _with_state: bool) -> Result<serde_json::Value> {
    anyhow::bail!("installed discovery requires the NOVONET carrier feature")
}

#[cfg(feature = "iroh-transport")]
fn read_mldsa_public_key(path: &Path) -> Result<Vec<u8>> {
    use novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES;
    use std::{fs::File, io::Read};

    let mut key = Vec::with_capacity(MLDSA65_PUBLIC_KEY_BYTES);
    File::open(path)?
        .take((MLDSA65_PUBLIC_KEY_BYTES + 1) as u64)
        .read_to_end(&mut key)?;
    ensure!(
        key.len() == MLDSA65_PUBLIC_KEY_BYTES,
        "expected a raw ML-DSA-65 public key"
    );
    Ok(key)
}
