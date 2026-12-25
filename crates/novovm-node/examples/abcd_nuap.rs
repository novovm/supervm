//! Offline NUAP qualification input only. No RPC, validator DB or consensus signing.
//! V4 takes the pinned public verify-approvals report in place of the node
//! configuration and reads an independently synchronized H2 identity proof.
#[cfg(not(feature = "consensus-qualification"))]
fn main() {
    panic!("requires consensus-qualification");
}

#[cfg(feature = "consensus-qualification")]
fn main() -> anyhow::Result<()> {
    if novovm_protocol::nov_network::ISOLATED_V4 {
        // Reverify the H0 issuance on the same stack size as native-genesis.
        return std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(run)?
            .join()
            .map_err(|_| anyhow::anyhow!("NUAP qualification worker panicked"))?;
    }
    run()
}

#[cfg(feature = "consensus-qualification")]
fn run() -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    use novovm_adapter_api::{
        uca_key_binding::derive_primary_key_ref_from_binding_v1, unified_account::UcaKeyAlgo,
    };
    use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};
    use novovm_node::native_pipeline::service::config::{identity_only_protocol, ResidentConfig};
    use novovm_protocol::{native_query::UcaIdentityIdV1, nov_network, uca_application::*};
    use novovm_relay::purpose_keys::{read_mldsa_material, PurposeV1};
    use sha2::{Digest, Sha256};
    use std::{fs, io::Write, path::Path};

    fn pin(s: &str) -> anyhow::Result<[u8; 32]> {
        ensure!(s.len() == 64 && s.is_ascii(), "expected SHA-256");
        let mut bytes = [0; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16)?;
        }
        Ok(bytes)
    }
    let args = std::env::args().collect::<Vec<_>>();
    let [_, config, config_sha, library_sha, identity_key, count, output, purpose, first_height, extra @ ..] =
        args.as_slice()
    else {
        anyhow::bail!(
            "config_or_h0_report sha256 library_sha256 protected_identity_key count new_directory smoke|load first_valid_height [--h2 library profile profile_sha256 state_dir original_enrollment]"
        )
    };
    let count = count.parse::<u64>()?;
    ensure!(count > 0, "empty workload");
    ensure!(
        matches!(purpose.as_str(), "smoke" | "load"),
        "invalid workload purpose"
    );
    let start = first_height.parse::<u64>()?;
    ensure!(start > 0, "height zero is not a business height");
    let end = start
        .checked_add(MAX_COMMAND_WINDOW)
        .context("height overflow")?;
    let expiry = end.checked_add(1).context("grant expiry overflow")?;
    let (genesis, init, library) = if nov_network::ISOLATED_V4 {
        let [flag, library, _, _, _, _] = extra else {
            anyhow::bail!("isolated V4 requires --h2 library profile profile_sha256 state_dir original_enrollment")
        };
        ensure!(flag == "--h2" && start > 2, "expected a post-H2 workload");
        let (genesis, init) = isolated_genesis(config, pin(config_sha)?)?;
        (genesis, init, Path::new(library).canonicalize()?)
    } else {
        ensure!(extra.is_empty(), "H2 requires an isolated V4 build");
        let config = ResidentConfig::load_pinned(Path::new(config), pin(config_sha)?)?;
        ensure!(
            config.genesis.protocol_commitment == identity_only_protocol()
                && config.genesis.allocations.is_empty(),
            "qualification only"
        );
        (
            config.genesis,
            config.uca_initialization.context("missing identity")?,
            config.library,
        )
    };
    let library_pin = pin(library_sha)?;
    ensure!(
        Sha256::digest(fs::read(&library)?)[..] == library_pin,
        "runtime pin mismatch"
    );
    let runtime = AoemExecFacade::open(&library, AoemExecOpenOptions::default())?;
    init.verify(&genesis, &runtime)?;
    let [founder] = init.identities.as_slice() else {
        anyhow::bail!("expected one genesis identity")
    };
    let (identity, public_key) = if nov_network::ISOLATED_V4 {
        #[cfg(not(feature = "iroh-transport"))]
        anyhow::bail!("isolated H2 verification requires iroh-transport");
        #[cfg(feature = "iroh-transport")]
        {
            let (identity, public) = h2_issuer(&extra[2..])?;
            ensure!(
                public != founder.identity_public_key && identity.as_str() != founder.uca_id,
                "founder cannot issue H2 workload"
            );
            (identity, public)
        }
    } else {
        (
            UcaIdentityIdV1::new(&founder.uca_id).map_err(anyhow::Error::msg)?,
            founder.identity_public_key.clone(),
        )
    };
    let key = read_mldsa_material(
        Path::new(identity_key),
        PurposeV1::Identity,
        genesis.chain_id,
    )?;
    ensure!(key.public_key == public_key, "wrong issuer");
    let issuer_key_ref =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key)
            .as_slice()
            .try_into()?;
    let signer = runtime.application_grant_signer_v1()?;
    let verifier = runtime.application_grant_verifier_v1()?;
    let output = Path::new(output);
    fs::create_dir(output)?;
    let mut index = std::io::BufWriter::new(fs::File::create_new(output.join("index.jsonl"))?);
    for sequence in 0..count {
        let label = |kind: &[u8]| -> [u8; 32] {
            Sha256::new()
                .chain_update(b"NOVOVM/qualification/NUAP/v2")
                .chain_update(purpose.as_bytes())
                .chain_update(start.to_be_bytes())
                .chain_update(genesis.genesis_config_commitment)
                .chain_update(kind)
                .chain_update(sequence.to_be_bytes())
                .finalize()
                .into()
        };
        let signed = signer.sign(
            ApplicationGrantIntentV1 {
                selector: ApplicationGrantSelectorV1 {
                    chain_id: genesis.chain_id,
                    genesis: genesis.genesis_config_commitment,
                    identity: identity.clone(),
                    application: label(b"application"),
                    service: label(b"service"),
                    device: label(b"device"),
                },
                issuer_key_ref,
                expected_revision: 0,
                valid_from_height: start,
                valid_until_height: end,
                action: ApplicationGrantActionV1::Authorize {
                    not_before_height: start,
                    expires_at_height: expiry,
                },
            },
            &key.public_key,
            &key.expanded_secret_key,
        )?;
        let command = signed.intent.command_id()?;
        let bytes = signed.encode()?;
        verifier.verify(SignedApplicationGrantV1::decode(&bytes)?)?;
        let file = format!("{sequence}.nuap");
        fs::File::create_new(output.join(&file))?.write_all(&bytes)?;
        writeln!(
            index,
            "{}",
            serde_json::json!({"file":file,"sha256":format!("{:x}",Sha256::digest(&bytes)),"command":command})
        )?;
    }
    index.flush()?;
    ensure!(
        Sha256::digest(fs::read(&library)?)[..] == library_pin,
        "runtime changed"
    );
    println!("verified {count} NUAP signatures offline; no submissions");
    Ok(())
}

#[cfg(feature = "consensus-qualification")]
fn bounded_input(path: impl AsRef<std::path::Path>, limit: usize) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= limit, "oversized qualification input");
    Ok(bytes)
}

#[cfg(feature = "consensus-qualification")]
fn isolated_genesis(
    path: &str,
    pin: [u8; 32],
) -> anyhow::Result<(
    novovm_node::native_pipeline::service::config::GenesisConfig,
    novovm_node::native_pipeline::service::config::uca_genesis::UcaInitializationConfigV2,
)> {
    use novovm_node::native_pipeline::service::config::{
        uca_genesis::UcaInitializationConfigV2, GenesisConfig, MAX_STARTUP_DOCUMENT_BYTES,
    };
    use novovm_protocol::nov_network as net;
    use sha2::{Digest, Sha256};
    #[derive(serde::Deserialize)]
    struct Report {
        data: Review,
    }
    #[derive(serde::Deserialize)]
    struct Review {
        review_only_startup_fragment: Fragment,
    }
    #[derive(serde::Deserialize)]
    struct Fragment {
        genesis: GenesisConfig,
        uca_initialization: UcaInitializationConfigV2,
    }

    let bytes = bounded_input(path, MAX_STARTUP_DOCUMENT_BYTES)?;
    anyhow::ensure!(Sha256::digest(&bytes)[..] == pin, "H0 report pin mismatch");
    let fragment = serde_json::from_slice::<Report>(&bytes)?
        .data
        .review_only_startup_fragment;
    let g = fragment.genesis;
    let init = fragment.uca_initialization;
    // The signed manifest commits every validator and transport. The installed
    // verifier also recomputes both sets against this build's pins.
    anyhow::ensure!(
        net::ISOLATED_V4
            && g.chain_id == net::CHAIN_ID
            && g.genesis_config_commitment == net::GENESIS
            && g.protocol_commitment == net::PROTOCOL
            && init.version == 4
            && init.expected_signing_domain == net::GENESIS
            && init.expected_initial_root == net::INITIAL_ROOT
            && init.expected_final_commitment == net::FINAL_COMMITMENT,
        "wrong isolated H0"
    );
    Ok((g, init))
}

#[cfg(all(feature = "consensus-qualification", feature = "iroh-transport"))]
fn h2_issuer(
    args: &[String],
) -> anyhow::Result<(novovm_protocol::native_query::UcaIdentityIdV1, Vec<u8>)> {
    use anyhow::{ensure, Context};
    use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
    use novovm_protocol::{
        native_economics::{reward::packet, SignedEconomicEnrollmentV1},
        nov_network as net,
    };
    use std::path::Path;
    let [profile, pin, state, enrollment] = args else {
        anyhow::bail!("missing H2 enrollment evidence")
    };
    let verify = |raw: &[u8]| -> anyhow::Result<_> {
        ensure!(
            packet::bounded_wire(raw) && packet::is_packet(raw),
            "expected the full V14 H2 envelope"
        );
        let envelope = packet::decode(raw)?;
        ensure!(
            envelope.recovery_proofs.is_some(),
            "missing H2 delivery proofs"
        );
        let signed = SignedEconomicEnrollmentV1::decode(envelope.request)?;
        let (first, binding) = signed.check_shape()?;
        ensure!(
            signed.founder_asset_account.is_none()
                && (binding.chain_id, binding.genesis) == (net::CHAIN_ID, net::GENESIS),
            "wrong H2 enrollment domain or role"
        );
        // Verify the exact stored bytes, never substitute the inner digest for a
        // reward envelope or treat a locally signed request as a finalized one.
        let mut authority =
            InstalledUcaAuthority::open_with_state_dir(Path::new(profile), pin, Path::new(state))?;
        let (certified, _) = authority
            .finalized_enrollment_identity(raw)?
            .context("enrollment absent from the certified state")?;
        ensure!(
            certified.origin.height == 2
                && certified.origin.index == 0
                && certified.device_scope == first.intent.device_scope
                && authority.permits_uca_peer(&certified.number, &first.device_public_key)?,
            "wrong enrollment height or identity"
        );
        Ok((certified.device_scope.identity, first.root_public_key))
    };
    // Keep the installed wallet's protected H2 envelope in its owner process.
    #[cfg(all(windows, feature = "wallet-inventory-test"))]
    if Path::new(enrollment).is_dir() {
        use novovm_wallet::enrollment_reward::{
            installed::{enrollment_view, retain_reviewed},
            reopen_windows_enrollment,
        };
        use sha2::{Digest, Sha256};
        let directory = Path::new(enrollment);
        let reviewed = retain_reviewed(directory, None)?;
        let view = enrollment_view(directory, false)?;
        let protected =
            reopen_windows_enrollment(&directory.join("enrollment.sealed"), &reviewed, &view)?;
        ensure!(
            bounded_input(directory.join("enrollment.delivery"), 32)?
                == Sha256::digest(&*protected)[..],
            "wrong H2 delivery digest"
        );
        return verify(&protected);
    }
    verify(&bounded_input(enrollment, packet::MAX_PACKET)?)
}
