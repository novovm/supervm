#[cfg(not(windows))]
fn main() {
    std::process::exit(1);
}

#[cfg(windows)]
#[path = "../../../../sdk/mobile/packages/crypto/src/recovery_core.rs"]
mod recovery_core;
#[cfg(windows)]
#[path = "uca_ui/mod.rs"]
mod uca_ui;

#[cfg(windows)]
mod signer {
    use anyhow::{anyhow, ensure, Context, Result};
    use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
    use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade, AoemExecOpenOptions};
    use novovm_protocol::{
        uca_application::{
            ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
            SignedApplicationGrantV1, APPLICATION_CONTEXT_V1,
        },
        uca_registration::UcaRegistrationIntentV1,
    };
    use serde::Deserialize;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::{
        fs::{self, OpenOptions},
        io::{Read, Write},
        path::{Path, PathBuf},
    };
    use zeroize::Zeroizing;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        chain_id: u64,
        genesis: [u8; 32],
        runtime_sha256: String,
        probe_ports: [u16; 2],
        #[serde(default)]
        confirm_backup: bool,
        recovery_identity: Option<String>,
        review: Option<Review>,
        device_review: Option<DeviceReview>,
        enrollment_review: Option<EnrollmentReview>,
        upgrade_review: Option<novovm_protocol::network_upgrade::NetworkUpgrade>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EnrollmentReview {
        intent: UcaRegistrationIntentV1,
        device_hex: String,
        receiving_hex: String,
        treasury: [u8; 32],
    }

    fn enrollment_key(value: &str) -> Result<Vec<u8>> {
        ensure!(
            value.len() == PUBLIC_BYTES * 2 && value.is_ascii(),
            "invalid enrollment key"
        );
        let bytes = (0..value.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&value[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            hex(&bytes) == value && bytes.iter().any(|v| *v != 0),
            "invalid enrollment key"
        );
        Ok(bytes)
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Review {
        version: u8,
        execution_height: u64,
        intent: UcaRegistrationIntentV1,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DeviceReview {
        intent: ApplicationGrantIntentV1,
        device_public_key: Vec<u8>,
        asas_service_hex: Option<String>,
    }

    const DOMAIN: &[u8] = b"NOVOVM/Acode/UCA/backup/v1\0";
    const PUBLIC_BYTES: usize = 1952;
    const SECRET_BYTES: usize = 4032;
    const STORAGE_LIMIT: u64 = 16 * 1024;

    fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            !bytes.is_empty() && bytes.len() as u64 <= limit,
            "invalid input size"
        );
        Ok(bytes)
    }

    fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }

    fn digest(path: &Path) -> Result<String> {
        let mut hash = Sha256::new();
        std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()))
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn run() -> Result<()> {
        // Verify the effective Windows token and the actual loopback firewall before opening a key.

        let mut args = std::env::args_os().skip(1);
        let directory = PathBuf::from(args.next().context("request directory required")?);
        ensure!(
            directory.is_absolute() && args.next().is_none(),
            "invalid request directory"
        );
        let result = process(&directory);
        let receipt = match result {
            Ok(data) => json!({"ok":true,"data":data}),
            Err(error) => json!({"ok":false,"error":format!("{error:#}")}),
        };
        write_new(
            &directory.join("response.json"),
            &serde_json::to_vec(&receipt)?,
        )
    }

    fn process(directory: &Path) -> Result<Value> {
        let request: Request =
            serde_json::from_slice(&read(&directory.join("request.json"), STORAGE_LIMIT)?)?;
        super::windows::require_isolation(request.probe_ports)?;
        ensure!(
            request.chain_id != 0 && request.genesis != [0; 32],
            "missing chain scope"
        );
        ensure!(
            request.review.is_none() || request.device_review.is_none(),
            "only one signing review is permitted"
        );
        let library = directory.join("aoem_ffi.dll");
        ensure!(
            digest(&library)? == request.runtime_sha256,
            "untrusted AOEM runtime"
        );
        let facade = AoemExecFacade::open(&library, AoemExecOpenOptions::default())?;
        let runtime = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        ensure!(
            digest(&library)? == request.runtime_sha256,
            "AOEM runtime changed"
        );
        let vault = directory.parent().context("missing vault directory")?;
        let key_path = vault.join("identity.protected");
        let backup_path = vault.join("identity.backup");
        let scope = [DOMAIN, &request.chain_id.to_be_bytes(), &request.genesis].concat();

        // Keep the recovered key in zeroizing memory. No secret leaves the worker.
        let recovering = request.recovery_identity.as_deref();
        if request.upgrade_review.is_some() {
            ensure!(
                request.chain_id == novovm_protocol::nov_network::CHAIN_ID
                    && request.genesis == novovm_protocol::nov_network::GENESIS
                    && !request.confirm_backup
                    && recovering.is_none()
                    && request.review.is_none()
                    && request.device_review.is_none()
                    && request.enrollment_review.is_none()
                    && key_path.try_exists()?
                    && backup_path.try_exists()?,
                "isolated upgrade requires the existing technical director identity"
            );
        }
        if request.enrollment_review.is_some() {
            ensure!(
                !request.confirm_backup
                    && recovering.is_none()
                    && request.review.is_none()
                    && request.device_review.is_none()
                    && key_path.try_exists()?,
                "enrollment requires an existing isolated identity"
            );
        }
        ensure!(
            recovering.is_none() || (request.review.is_none() && request.device_review.is_none()),
            "recovery cannot request a signature"
        );
        let unseal = |path: &Path| -> Result<Zeroizing<Vec<u8>>> {
            let key = novovm_exec::windows_custody::unprotect(&read(path, STORAGE_LIMIT)?)?;
            ensure!(
                key.starts_with(&scope)
                    && (key.len() == scope.len() + PUBLIC_BYTES + SECRET_BYTES
                        || (key.len() == scope.len() + PUBLIC_BYTES + 33
                            && matches!(key.last(), Some(0 | 1)))),
                "invalid vault binding"
            );
            Ok(key)
        };
        if request.review.is_none() && request.device_review.is_none() && !key_path.try_exists()? {
            if backup_path.try_exists()? {
                let backup = unseal(&backup_path).context("recovering encrypted backup")?;
                if let Some(expected) = recovering {
                    let (public, secret) = backup[scope.len()..].split_at(PUBLIC_BYTES);
                    let fingerprint =
                        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, public);
                    ensure!(
                        secret.len() == 33
                            && secret[32] == 1
                            && expected == format!("uca:{}", hex(&fingerprint)),
                        "another identity already exists"
                    );
                }
                write_new(&key_path, &read(&backup_path, STORAGE_LIMIT)?)?;
            } else {
                use super::recovery_core::UcaRecoveryPhraseV1;
                let phrase = if recovering.is_some() {
                    let input = super::uca_ui::read_phrase()?;
                    UcaRecoveryPhraseV1::parse(input.trim())?
                } else {
                    ensure!(
                        request.confirm_backup,
                        "explicit backup confirmation required"
                    );
                    loop {
                        let candidate = UcaRecoveryPhraseV1::generate()?;
                        if super::uca_ui::confirm_backup(&candidate.words().collect::<Vec<_>>())? {
                            break candidate;
                        }
                        // Discard the unconfirmed mnemonic before generating another.
                    }
                };
                let seed = phrase.derive_mldsa65_seed()?;
                let mut session = facade.mldsa65_recovery_session()?;
                let public = session.public_key(&seed)?;
                ensure!(public.len() == PUBLIC_BYTES, "invalid derived public key");
                if let Some(expected) = recovering {
                    let fingerprint =
                        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &public);
                    ensure!(
                        expected == format!("uca:{}", hex(&fingerprint)),
                        "recovered identity differs"
                    );
                }
                let mut material = Zeroizing::new(scope.clone());
                material.extend_from_slice(&public);
                material.extend_from_slice(seed.as_ref());
                // Protected origin tag. Imported identities must never register again.
                material.push(u8::from(recovering.is_some()));
                write_new(
                    &backup_path,
                    &novovm_exec::windows_custody::protect(&material)?,
                )?;
                write_new(
                    &key_path,
                    &novovm_exec::windows_custody::protect(&material)?,
                )?;
            }
        }
        let key = unseal(&key_path).context("opening protected identity")?;
        let restored = unseal(&backup_path).context("recovering encrypted backup")?;
        let (public, secret) = key[scope.len()..].split_at(PUBLIC_BYTES);
        let (restored_public, restored_secret) = restored[scope.len()..].split_at(PUBLIC_BYTES);
        ensure!(restored_public == public, "recovered public key differs");
        let challenge = digest(&directory.join("request.json"))?;
        let context = b"NOVOVM/Acode/UCA/backup-check/v1";
        let imported = secret.len() == 33 && secret[32] == 1;
        ensure!(restored_secret == secret, "backup mismatch");
        let sign = |material: &[u8], message: &[u8], context: &[u8]| -> Result<Vec<u8>> {
            if material.len() == SECRET_BYTES {
                return runtime
                    .sign(public, material, message, context)
                    .map_err(|e| anyhow!("{e}"));
            }
            let seed: &[u8; 32] = material[..32].try_into()?;
            facade
                .mldsa65_recovery_session()?
                .sign(seed, public, message, context)
        };
        let signature = sign(restored_secret, challenge.as_bytes(), context)?;
        runtime
            .verify(public, challenge.as_bytes(), context, &signature)
            .map_err(|e| anyhow!("{e}"))?;
        let fingerprint = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, public);
        let identity = format!("uca:{}", hex(&fingerprint));
        if let Some(expected) = recovering {
            ensure!(
                imported && expected == identity,
                "another identity already exists"
            );
        }
        ensure!(
            !imported
                || recovering.is_some()
                || request.device_review.is_some()
                || request.upgrade_review.is_some(),
            "restored identity cannot register"
        );
        if let Some(upgrade) = request.upgrade_review {
            let director = novovm_protocol::nov_network::TECHNICAL_DIRECTOR_KEY_REF;
            ensure!(
                fingerprint.as_slice() == director,
                "not the technical director UCA"
            );
            let message = upgrade
                .signing_bytes(&director)
                .context("incomplete upgrade")?;
            let caption = format!(
                "NOVOVM network {}\nTechnical director UCA {}\n{}\nV{} -> V{}\nRules {}\nWindows manifest {}\nNode {}\nAOEM {}\nLinux manifest {}\nNode {}\nAOEM {}\n\nRelease SHA-256 {}\n\nIssue this network upgrade?",
                request.chain_id, novovm_protocol::nov_network::TECHNICAL_DIRECTOR_UCA, identity, upgrade.previous, upgrade.next,
                hex(&upgrade.rules_sha256), hex(&upgrade.windows.manifest_sha256),
                hex(&upgrade.windows.node_sha256), hex(&upgrade.windows.aoem_sha256),
                hex(&upgrade.linux.manifest_sha256), hex(&upgrade.linux.node_sha256),
                hex(&upgrade.linux.aoem_sha256), hex(&Sha256::digest(&message)));
            ensure!(
                super::uca_ui::confirm_upgrade(&caption),
                "upgrade cancelled"
            );
            // The same pure-context AOEM verifier used by the validator set.
            // NetworkUpgrade alone constructs the domain-separated public body.
            let context = b"NOVOVM/consensus/ML-DSA-65/v2";
            let signature = sign(secret, &message, context)?;
            runtime.verify(public, &message, context, &signature)?;
            return Ok(json!({"upgrade":upgrade, "public_key":public,"signature":signature}));
        }
        if let Some(review) = request.enrollment_review {
            use novovm_protocol::{
                native_economics::SignedEconomicEnrollmentV1,
                native_query::AccountId,
                uca_application::APPLICATION_GRANT_NO_EXPIRY,
                uca_enrollment::{
                    SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1,
                    FIRST_ENROLLMENT_ROOT_CONTEXT,
                },
                uca_registration::UCA_REGISTRATION_MAX_WINDOW,
            };
            let intent = review.intent;
            let device = enrollment_key(&review.device_hex)?;
            let receiving = enrollment_key(&review.receiving_hex)?;
            ensure!(
                intent.chain_id == request.chain_id
                    && intent.genesis == request.genesis
                    && intent.identity.as_str() == identity
                    && intent.primary_key_ref.as_slice() == fingerprint.as_slice()
                    && intent.valid_from_height > 1
                    && intent
                        .valid_from_height
                        .checked_add(UCA_REGISTRATION_MAX_WINDOW)
                        == Some(intent.valid_until_height)
                    && device != public
                    && receiving != public
                    && receiving != device
                    && review.treasury != [0; 32],
                "enrollment differs from isolated identity or device scope"
            );
            let device_scope = ApplicationGrantSelectorV1::novonet_self_device(
                request.chain_id,
                request.genesis,
                intent.identity.clone(),
                &device,
            );
            let first = SignedUcaFirstEnrollmentV1 {
                intent: UcaFirstEnrollmentIntentV1 {
                    registration: intent,
                    device_scope,
                    expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
                },
                root_public_key: public.to_vec(),
                device_public_key: device,
                root_signature: Vec::new(),
                device_signature: Vec::new(),
            };
            let binding = SignedEconomicEnrollmentV1::binding(&first, &receiving, None)?;
            let treasury = AccountId::Bytes32(review.treasury);
            binding.check_asset_roles(treasury, None)?;
            let message =
                SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, treasury)?;
            let signature = sign(secret, &message, FIRST_ENROLLMENT_ROOT_CONTEXT)?;
            runtime
                .verify(public, &message, FIRST_ENROLLMENT_ROOT_CONTEXT, &signature)
                .map_err(|error| anyhow!("{error}"))?;
            return Ok(
                json!({"identity":identity,"public_key_hex":hex(public),"backup_verified":true,"restored":false,
                "appcontainer":true,"network_blocked":true,"enrollment_signature_hex":hex(&signature)}),
            );
        }
        if let Some(review) = request.review {
            ensure!(
                review.version == 1 && review.intent.identity.as_str() == identity,
                "wrong identity in signing request"
            );
            use novovm_protocol::uca_registration::{RegistrationCommand, SignedUcaRegistrationV1};
            let command = RegistrationCommand::Register;
            let mut signed = SignedUcaRegistrationV1 {
                intent: review.intent,
                public_key: public.to_vec(),
                signature: Vec::new(),
                origin_claim: None,
            };
            let message = novovm_exec::uca_registration::registration_command_transcript(
                command,
                &signed,
                request.chain_id,
                request.genesis,
                review.execution_height,
            )?;
            signed.signature = sign(secret, &message, command.signature_context())?;
            facade.verify_registration_command(
                command,
                signed.clone(),
                request.chain_id,
                request.genesis,
                review.execution_height,
            )?;
            write_new(&directory.join("signed.nuir"), &signed.encode()?)?;
        }
        if let Some(review) = request.device_review {
            let intent = review.intent;
            ensure!(
                review.device_public_key.len() == PUBLIC_BYTES
                    && review.device_public_key != public,
                "a separate ML-DSA-65 device key is required"
            );
            let mut expected = ApplicationGrantSelectorV1::novonet_self_device(
                request.chain_id,
                request.genesis,
                intent.selector.identity.clone(),
                &review.device_public_key,
            );
            if let Some(service_hex) = review.asas_service_hex {
                let service = enrollment_key(&service_hex)?;
                ensure!(
                    service.len() == PUBLIC_BYTES
                        && service != public
                        && service != review.device_public_key
                        && service.iter().any(|&b| b != 0)
                        && review.device_public_key.iter().any(|&b| b != 0)
                        && intent.expected_revision == 0
                        && matches!(intent.action, ApplicationGrantActionV1::Authorize {
                            expires_at_height: 0, not_before_height
                        } if not_before_height == intent.valid_from_height),
                    "invalid initial ASAS binding"
                );
                let key_ref = |key: &[u8]| -> Result<[u8; 32]> {
                    derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, key)
                        .try_into()
                        .map_err(|_| anyhow!("bad ASAS key reference"))
                };
                expected.application = novovm_protocol::asas_login::application_id();
                expected.service = key_ref(&service)?;
                expected.device = key_ref(&review.device_public_key)?;
            }
            ensure!(
                intent.selector.identity.as_str() == identity
                    && fingerprint == intent.issuer_key_ref
                    && matches!(intent.action, ApplicationGrantActionV1::Authorize { .. })
                    && intent.selector == expected,
                "wrong owner, action, or NOVONET device scope"
            );
            let message = intent.signing_bytes()?;
            let signature = sign(secret, &message, APPLICATION_CONTEXT_V1)?;
            runtime
                .verify(public, &message, APPLICATION_CONTEXT_V1, &signature)
                .map_err(|error| anyhow!("{error}"))?;
            let signed = SignedApplicationGrantV1 {
                intent,
                public_key: public.to_vec(),
                signature,
            };
            write_new(&directory.join("signed.nuap"), &signed.encode()?)?;
        }
        Ok(
            json!({"identity":identity,"restored":imported,"public_key_hex":hex(public),"backup_verified":true,
            "appcontainer":true,"network_blocked":true}),
        )
    }
}

#[cfg(windows)]
#[path = "uca_signer/windows.rs"]
mod windows;

#[cfg(windows)]
fn main() {
    if let Err(error) = signer::run() {
        eprintln!("Isolated UCA signer: {error:#}");
        std::process::exit(1);
    }
}
