use super::*;
use crate::purpose_keys::PurposeKeyMaterialV3;
use novovm_protocol::{
    native_query::UcaIdentityIdV1,
    uca_application::{ApplicationGrantActionV1, SignedApplicationGrantV1},
    uca_registration::SignedUcaRegistrationV1,
};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn reviewed_json_rejects_unknown_fields_and_implicit_height() {
    let mut value = json!({"version":1,"execution_height":10,"intent":{
        "chain_id":7,"genesis":vec![1;32],"identity":"uca:test","primary_key_ref":vec![2;32],
        "valid_from_height":10,"valid_until_height":12}});
    assert!(review::<UcaRegistrationIntentV1>(
        &serde_json::to_vec(&value).unwrap(),
        SigningKind::Registration
    )
    .is_ok());
    value["intent"]["unexpected"] = true.into();
    assert!(review::<UcaRegistrationIntentV1>(
        &serde_json::to_vec(&value).unwrap(),
        SigningKind::Registration
    )
    .is_err());
    value["intent"]
        .as_object_mut()
        .unwrap()
        .remove("unexpected");
    value["execution_height"] = 0.into();
    assert!(review::<UcaRegistrationIntentV1>(
        &serde_json::to_vec(&value).unwrap(),
        SigningKind::Registration
    )
    .is_err());
}

#[test]
fn signing_output_requires_an_explicit_nontraversing_path() {
    assert!(explicit_path(Path::new("relative.nuir")).is_err());
    assert!(explicit_path(&std::env::temp_dir().join("one/../two.nuir")).is_err());
}

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn digest(path: &Path) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(fs::read(path)?)))
}
fn request(root: &Path, value: &Value) -> Result<(PathBuf, String)> {
    let path = root.join("review.json");
    fs::write(&path, serde_json::to_vec(value)?)?;
    let hash = digest(&path)?;
    Ok((path, hash))
}

#[cfg(any(target_os = "linux", windows))]
#[test]
#[ignore = "explicit qualified AOEM and fresh CLI required; creates/signs test keys only, no network or chain"]
fn protected_test_keys_sign_reviewed_nuir_and_nuap_through_cli() -> Result<()> {
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::PermissionsExt;
    ensure!(
        std::env::var_os("CREDENTIALS_DIRECTORY").is_none(),
        "do not use a real custody credential in this test"
    );
    #[cfg(target_os = "linux")]
    let credentials = crate::linux_custody::prepare_test_credential()?;
    let library = PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("qualified test library required")?,
    );
    let executable = PathBuf::from(
        std::env::var_os("NOVOVM_ASAS_TEST_CLIENT").context("freshly built test CLI required")?,
    );
    let contract: Value = serde_json::from_slice(
        &Command::new(&executable)
            .arg("--client-contract")
            .output()?
            .stdout,
    )?;
    ensure!(
        contract["offlineUcaSigning"] == 1,
        "current offline signing CLI required"
    );
    let library_sha256 = digest(&library)?;
    let (owner, runtime) =
        crate::transport_identity::load_qualified_runtime(&library, &library_sha256)?;
    let root = std::env::temp_dir().join(format!(
        "asas-offline-signing-{:016x}",
        rand::random::<u64>()
    ));
    fs::create_dir(&root)?;
    #[cfg(target_os = "linux")]
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    let _cleanup = Fixture(root.clone());
    let identity_key = root.join("identity.sealed");
    let transport_key = root.join("transport.sealed");
    let create = |path: &Path, purpose: PurposeV1| {
        purpose_keys::generate_mldsa(
            path,
            purpose,
            7,
            || {
                let key = runtime.generate_keypair()?;
                PurposeKeyMaterialV3::new(key.public_key, key.expanded_secret_key)
            },
            |public, secret, challenge| {
                runtime.sign(public, secret, challenge, purpose.pair_context())?;
                Ok(())
            },
        )
    };
    let root_public = create(&identity_key, PurposeV1::Identity)?.public_key;
    let device_public = create(&transport_key, PurposeV1::Transport)?.public_key;
    let reference: [u8; 32] =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root_public)
            .try_into()
            .unwrap();
    let name = format!(
        "uca:{}",
        reference
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let config = ClientConfigV1 {
        version: 1,
        identity_path: transport_key.clone(),
        credentials_directory: None,
        chain_id: 7,
        library,
        library_sha256,
        server_key: runtime.generate_keypair()?.public_key,
        discovery: None,
        carrier_fallback: false,
        carrier_relay_only: false,
        server_address: Some("127.0.0.1:9".parse()?),
        bind_address: "127.0.0.1:0".parse()?,
        uca: Some(super::super::ClientUcaV1 {
            uca_number: Some(
                novovm_protocol::uca_number::ProofPositionV2::identity(
                    novovm_protocol::uca_number::UcaOriginV1 {
                        height: 9,
                        index: 0,
                    },
                )
                .to_string(),
            ),
            identity: UcaIdentityIdV1::new(&name).map_err(anyhow::Error::msg)?,
            genesis: [9; 32],
        }),
    };
    assert_ne!(device_public, root_public);
    let selector = config.uca_selector()?;
    let registration = json!({"version":1,"execution_height":10,"intent":UcaRegistrationIntentV1 {
        chain_id:7,genesis:[9;32],identity:config.uca.as_ref().unwrap().identity.clone(),
        primary_key_ref:reference,valid_from_height:10,valid_until_height:12}});
    let application = json!({"version":1,"execution_height":10,"intent":ApplicationGrantIntentV1 {
        selector:selector.clone(),issuer_key_ref:reference,expected_revision:0,
        valid_from_height:10,valid_until_height:12,
        action:ApplicationGrantActionV1::Authorize {not_before_height:10,expires_at_height:100}}});
    let mut network = application.clone();
    network["operation"] = json!("authorize-novonet-device");
    network["intent"]["selector"] = json!(
        novovm_protocol::uca_application::ApplicationGrantSelectorV1::novonet_self_device(
            config.chain_id,
            [9; 32],
            selector.identity.clone(),
            &device_public
        )
    );
    let mut legacy_config = config.clone();
    let legacy_name = UcaIdentityIdV1::new("uca:legacy-genesis-identity").unwrap();
    legacy_config.uca.as_mut().unwrap().identity = legacy_name.clone();
    let mut number_claim = registration.clone();
    number_claim["intent"]["identity"] = json!(legacy_name);
    number_claim["operation"] = "claim-uca-number".into();
    let origin_claim = json!({"version":1,"execution_height":10,"operation":"claim-uca-origin",
        "intent":{"registration":number_claim["intent"],"claim":{"origin":{"height":0,"index":1},"registration":null}}});
    let before = [digest(&identity_key)?, digest(&transport_key)?];
    for (kind, value, output_name) in [
        (
            SigningKind::Registration,
            &registration,
            "registration.nuir",
        ),
        (SigningKind::Application, &application, "application.nuap"),
        (SigningKind::NovonetDevice, &network, "network.nuap"),
        (SigningKind::NumberClaim, &number_claim, "claim.nuir"),
        (SigningKind::OriginClaim, &origin_claim, "origin.nuir"),
    ] {
        let (input, hash) = request(&root, value)?;
        let output = root.join(output_name);
        let selected = if matches!(kind, SigningKind::NumberClaim | SigningKind::OriginClaim) {
            &legacy_config
        } else {
            &config
        };
        let receipt = sign_to_file(selected, kind, &input, &hash, &identity_key, &output)?;
        assert!(!receipt.submitted);
        assert_eq!(receipt.sha256, digest(&output)?);
        #[cfg(target_os = "linux")]
        assert_eq!(fs::metadata(&output)?.permissions().mode() & 0o077, 0);
        let bytes = fs::read(&output)?;
        match kind {
            SigningKind::Registration => {
                owner.verify_uca_registration_v1(
                    SignedUcaRegistrationV1::decode(&bytes)?,
                    7,
                    [9; 32],
                    10,
                )?;
            }
            SigningKind::NumberClaim => {
                let (signed, command) = SignedUcaRegistrationV1::decode_command(&bytes)?;
                assert_eq!(command, RegistrationCommand::ClaimNumber);
                owner.verify_registration_command(command, signed, 7, [9; 32], 10)?;
            }
            SigningKind::OriginClaim => {
                let (signed, command) = SignedUcaRegistrationV1::decode_command(&bytes)?;
                assert_eq!(command, RegistrationCommand::ClaimOrigin);
                owner.verify_registration_command(command, signed.clone(), 7, [9; 32], 10)?;
                let mut altered = signed;
                altered.origin_claim.as_mut().unwrap().origin.index += 1;
                assert!(owner
                    .verify_registration_command(command, altered, 7, [9; 32], 10)
                    .is_err());
            }
            SigningKind::Application | SigningKind::NovonetDevice => {
                owner
                    .application_grant_verifier_v1()?
                    .verify(SignedApplicationGrantV1::decode(&bytes)?)?;
            }
        }
        assert!(sign_to_file(selected, kind, &input, &hash, &identity_key, &output).is_err());
        assert_eq!(fs::read(&output)?, bytes);
    }
    let reject = |kind, value: &Value| -> Result<()> {
        let (input, hash) = request(&root, value)?;
        let output = root.join("must-not-exist");
        assert!(sign_to_file(&config, kind, &input, &hash, &identity_key, &output).is_err());
        assert!(!output.exists());
        Ok(())
    };
    reject(SigningKind::Registration, &number_claim)?;
    reject(SigningKind::Application, &network)?;
    reject(SigningKind::NovonetDevice, &application)?;
    let mut wrong = network.clone();
    wrong["intent"]["selector"] = application["intent"]["selector"].clone();
    reject(SigningKind::NovonetDevice, &wrong)?;
    let mut wrong = network.clone();
    wrong["intent"]["selector"]["device"] = json!(vec![7; 32]);
    reject(SigningKind::NovonetDevice, &wrong)?;
    reject(SigningKind::NumberClaim, &registration)?;
    reject(SigningKind::OriginClaim, &number_claim)?;
    reject(SigningKind::NumberClaim, &origin_claim)?;
    for field in 0..6 {
        let mut bad = registration.clone();
        match field {
            0 => bad["intent"]["chain_id"] = 8.into(),
            1 => bad["intent"]["genesis"][0] = 8.into(),
            2 => bad["intent"]["identity"] = "uca:wrong".into(),
            3 => bad["intent"]["primary_key_ref"][0] = (reference[0] ^ 1).into(),
            4 => bad["execution_height"] = 12.into(),
            _ => bad["intent"]["valid_until_height"] = 300.into(),
        }
        reject(SigningKind::Registration, &bad)?;
    }
    for field in [
        "chain_id",
        "genesis",
        "identity",
        "application",
        "service",
        "device",
    ] {
        let mut bad = application.clone();
        match field {
            "chain_id" => bad["intent"]["selector"][field] = 8.into(),
            "identity" => bad["intent"]["selector"][field] = "uca:wrong".into(),
            _ => {
                let byte = bad["intent"]["selector"][field][0].as_u64().unwrap();
                bad["intent"]["selector"][field][0] = (byte ^ 1).into();
            }
        }
        reject(SigningKind::Application, &bad)?;
    }
    for field in 0..4 {
        let mut bad = application.clone();
        match field {
            0 => bad["intent"]["issuer_key_ref"][0] = (reference[0] ^ 1).into(),
            1 => bad["intent"]["expected_revision"] = u64::MAX.into(),
            2 => bad["execution_height"] = 12.into(),
            _ => bad["intent"]["action"]["Authorize"]["unexpected"] = true.into(),
        }
        reject(SigningKind::Application, &bad)?;
    }
    let (input, hash) = request(&root, &registration)?;
    assert!(sign_to_file(
        &config,
        SigningKind::Registration,
        &input,
        &"0".repeat(64),
        &identity_key,
        &root.join("bad-digest")
    )
    .is_err());
    assert!(sign_to_file(
        &config,
        SigningKind::Registration,
        &input,
        &hash,
        &transport_key,
        &root.join("wrong-purpose")
    )
    .is_err());
    let mut bad_runtime = config.clone();
    bad_runtime.library_sha256 = "0".repeat(64);
    assert!(sign_to_file(
        &bad_runtime,
        SigningKind::Registration,
        &input,
        &hash,
        &identity_key,
        &root.join("wrong-library")
    )
    .is_err());
    let mut revoke = application.clone();
    revoke["intent"]["action"] = "Revoke".into();
    revoke["intent"]["expected_revision"] = 1.into();
    let (input, hash) = request(&root, &revoke)?;
    let output = root.join("revoke.nuap");
    sign_to_file(
        &config,
        SigningKind::Application,
        &input,
        &hash,
        &identity_key,
        &output,
    )?;
    owner
        .application_grant_verifier_v1()?
        .verify(SignedApplicationGrantV1::decode(&fs::read(output)?)?)?;

    // Exercise the real argument parser and pinned per-process custody, not real F keys.
    #[cfg(target_os = "linux")]
    let child_config = ClientConfigV1 {
        credentials_directory: Some(credentials),
        ..config.clone()
    };
    #[cfg(windows)]
    let child_config = config.clone();
    let child = || {
        let mut command = Command::new(&executable);
        #[cfg(target_os = "linux")]
        command.env_clear();
        #[cfg(windows)]
        command.env_remove("CREDENTIALS_DIRECTORY");
        command
    };
    let profile = root.join("test-profile.json");
    let mut child_legacy = child_config.clone();
    child_legacy.uca.as_mut().unwrap().identity = legacy_name.clone();
    for (flag, value, name) in [
        ("--sign-registration", &registration, "cli.nuir"),
        ("--sign-application", &application, "cli.nuap"),
        ("--sign-novonet-device", &network, "cli-network.nuap"),
        ("--sign-number-claim", &number_claim, "cli-claim.nuir"),
        ("--sign-origin-claim", &origin_claim, "cli-origin.nuir"),
    ] {
        let selected = if matches!(flag, "--sign-number-claim" | "--sign-origin-claim") {
            &child_legacy
        } else {
            &child_config
        };
        fs::write(&profile, serde_json::to_vec(selected)?)?;
        let (input, hash) = request(&root, value)?;
        let output = root.join(name);
        let result = child()
            .args([
                "--profile".as_ref(),
                profile.as_os_str(),
                "--profile-sha256".as_ref(),
                digest(&profile)?.as_ref(),
                flag.as_ref(),
                input.as_os_str(),
                "--request-sha256".as_ref(),
                hash.as_ref(),
                "--identity-key".as_ref(),
                identity_key.as_os_str(),
                "--output".as_ref(),
                output.as_os_str(),
            ])
            .output()?;
        ensure!(result.status.success(), "test CLI signing failed");
        let receipt: Value = serde_json::from_slice(&result.stdout)?;
        assert_eq!(receipt["submitted"], false);
        assert!(receipt.get("public_key").is_none() && receipt.get("signature").is_none());
        let bytes = fs::read(&output)?;
        assert_eq!(receipt["sha256"], digest(&output)?);
        if flag == "--sign-registration" {
            owner.verify_uca_registration_v1(
                SignedUcaRegistrationV1::decode(&bytes)?,
                7,
                [9; 32],
                10,
            )?;
        } else if flag == "--sign-origin-claim" {
            let (signed, command) = SignedUcaRegistrationV1::decode_command(&bytes)?;
            assert_eq!(command, RegistrationCommand::ClaimOrigin);
            assert_eq!(signed.intent.identity, legacy_name);
            owner.verify_registration_command(command, signed, 7, [9; 32], 10)?;
            println!("offline original-position claim verified, wire={}, bytes={}, sha256={}, submitted={}",
                receipt["wire"],receipt["bytes"],receipt["sha256"],receipt["submitted"]);
        } else if flag == "--sign-number-claim" {
            let (signed, command) = SignedUcaRegistrationV1::decode_command(&bytes)?;
            assert_eq!(signed.intent.identity, legacy_name);
            assert_eq!(command, RegistrationCommand::ClaimNumber);
            owner.verify_registration_command(command, signed, 7, [9; 32], 10)?;
            println!(
                "offline number claim verified, wire={}, bytes={}, sha256={}, submitted={}",
                receipt["wire"], receipt["bytes"], receipt["sha256"], receipt["submitted"]
            );
        } else {
            owner
                .application_grant_verifier_v1()?
                .verify(SignedApplicationGrantV1::decode(&bytes)?)?;
        }
        let refused = child()
            .args([
                "--profile".as_ref(),
                profile.as_os_str(),
                "--profile-sha256".as_ref(),
                "0".repeat(64).as_ref(),
                flag.as_ref(),
                input.as_os_str(),
                "--request-sha256".as_ref(),
                hash.as_ref(),
                "--identity-key".as_ref(),
                identity_key.as_os_str(),
                "--output".as_ref(),
                root.join("bad-profile").as_os_str(),
            ])
            .output()?;
        assert!(!refused.status.success());
        assert!(refused.stdout.is_empty());
    }
    assert_eq!([digest(&identity_key)?, digest(&transport_key)?], before);
    Ok(())
}
