//! Offline NUAP qualification input only. No RPC, store access or consensus signing.
#[cfg(not(feature = "consensus-qualification"))]
fn main() {
    panic!("requires consensus-qualification");
}

#[cfg(feature = "consensus-qualification")]
fn main() -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    use novovm_adapter_api::{
        uca_key_binding::derive_primary_key_ref_from_binding_v1, unified_account::UcaKeyAlgo,
    };
    use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};
    use novovm_node::native_pipeline::service::config::{identity_only_protocol, ResidentConfig};
    use novovm_protocol::{native_query::UcaIdentityIdV1, uca_application::*};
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
    let [_, config, config_sha, library_sha, identity_key, count, output, purpose, first_height] =
        args.as_slice()
    else {
        anyhow::bail!(
            "config config_sha256 library_sha256 protected_identity_key count new_directory smoke|load first_valid_height"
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
    let config = ResidentConfig::load_pinned(Path::new(config), pin(config_sha)?)?;
    let genesis = &config.genesis;
    ensure!(
        genesis.protocol_commitment == identity_only_protocol() && genesis.allocations.is_empty(),
        "qualification only"
    );
    let init = config
        .uca_initialization
        .as_ref()
        .context("missing identity")?;
    let [identity] = init.identities.as_slice() else {
        anyhow::bail!("expected one identity")
    };
    let library_pin = pin(library_sha)?;
    ensure!(
        Sha256::digest(fs::read(&config.library)?)[..] == library_pin,
        "runtime pin mismatch"
    );
    let runtime = AoemExecFacade::open(&config.library, AoemExecOpenOptions::default())?;
    init.verify(genesis, &runtime)?;
    let key = read_mldsa_material(
        Path::new(identity_key),
        PurposeV1::Identity,
        genesis.chain_id,
    )?;
    ensure!(
        key.public_key == identity.identity_public_key,
        "wrong issuer"
    );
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
                    identity: UcaIdentityIdV1::new(&identity.uca_id).map_err(anyhow::Error::msg)?,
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
        Sha256::digest(fs::read(&config.library)?)[..] == library_pin,
        "runtime changed"
    );
    println!("verified {count} NUAP signatures offline; no submissions");
    Ok(())
}
