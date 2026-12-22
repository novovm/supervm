//! Exercise the shipped operator entry points with disposable protected keys.
use super::*;
use novovm_aoem_crypto::UcaRecoveryPhraseV1;
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_relay::purpose_keys::PurposeKeyMaterialV3;
use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use zeroize::Zeroizing;

pub(super) struct FounderOperator {
    cli: PathBuf,
    library: PathBuf,
    library_sha256: String,
    recovery_path: PathBuf,
}

fn fresh_words() -> Result<Zeroizing<String>> {
    let phrase = UcaRecoveryPhraseV1::generate()?;
    let mut words = Zeroizing::new(String::with_capacity(24 * 9));
    for word in phrase.words() {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
    }
    Ok(words)
}

impl FounderOperator {
    pub(super) fn from_environment(library: &Path, directory: &Path) -> Result<Option<Self>> {
        let Some(cli) = std::env::var_os("NOVOVM_UCA_FOUNDER_TEST_CTL") else {
            return Ok(None);
        };
        let library = std::env::var_os("NOVOVM_UCA_FOUNDER_TEST_RECOVERY_LIBRARY")
            .map(PathBuf::from)
            .unwrap_or_else(|| library.to_path_buf())
            .canonicalize()?;
        let operator = Self {
            cli: PathBuf::from(cli).canonicalize()?,
            library_sha256: format!("{:x}", Sha256::digest(std::fs::read(&library)?)),
            library,
            recovery_path: directory.join("founder-root.sealed"),
        };
        let mut create = operator.command("founder-create");
        create.arg("--recovery-file").arg(&operator.recovery_path);
        let report = Self::public_report(operator.run(&mut create, None)?)?;
        let expected: Vec<u8> = serde_json::from_value(report["identity_public_key"].clone())?;
        let first_digest = Sha256::digest(std::fs::read(&operator.recovery_path)?);
        ensure!(
            !operator.run(&mut create, None)?.status.success(),
            "founder custody was overwritten"
        );
        assert_eq!(
            first_digest,
            Sha256::digest(std::fs::read(&operator.recovery_path)?)
        );
        assert_eq!(operator.public_key()?, expected);
        println!("The native operator created sealed founder custody, rejected overwrite and restored the same root in a fresh process");
        Ok(Some(operator))
    }

    fn command(&self, operation: &str) -> Command {
        let mut cmd = Command::new(&self.cli);
        cmd.args(["native-genesis", operation, "--library"])
            .arg(&self.library)
            .arg("--library-sha256")
            .arg(&self.library_sha256)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn run(&self, cmd: &mut Command, recovery_words: Option<&str>) -> Result<Output> {
        if let Some(words) = recovery_words {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn()?;
            child
                .stdin
                .take()
                .context("founder CLI stdin")?
                .write_all(words.as_bytes())?;
            return Ok(child.wait_with_output()?);
        }
        Ok(cmd.output()?)
    }

    fn public_report(output: Output) -> Result<serde_json::Value> {
        ensure!(
            output.status.success(),
            "founder CLI failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        ensure!(
            report["data"]["private_material_exported"] == false,
            "founder CLI exported key material"
        );
        Ok(report["data"].clone())
    }

    pub(super) fn public_key(&self) -> Result<Vec<u8>> {
        let mut cmd = self.command("founder-public");
        cmd.arg("--recovery-file").arg(&self.recovery_path);
        let report = Self::public_report(self.run(&mut cmd, None)?)?;
        Ok(serde_json::from_value(
            report["identity_public_key"].clone(),
        )?)
    }

    pub(super) fn approve_and_sign(
        &self,
        directory: &Path,
        runtime: &AoemExecFacade,
        manifest: &UcaGenesisManifestV2,
        keys: &[(Vec<u8>, Zeroizing<Vec<u8>>)],
        device_path: &Path,
    ) -> Result<(Vec<config::uca_genesis::UcaGenesisApprovalV2>, Vec<u8>)> {
        use config::uca_genesis::UcaGenesisApprovalSubjectV2;

        use config::uca_genesis::EconomicGenesisInputsV1;

        let manifest_path = directory.join("reviewed-founder-manifest.json");
        let approvals_path = directory.join("reviewed-founder-approvals.json");
        let receiving_path = directory.join("founder-receiving.sealed");
        let command_path = directory.join("founder-h1.nuir");
        let inputs_path = directory.join("public-economic-genesis-inputs.json");
        let inputs = EconomicGenesisInputsV1 {
            treasury_controller: Vec::new(),
            chain_id: manifest.genesis.chain_id,
            validator_epoch: manifest.genesis.validator_epoch,
            timestamp_unix_ms: manifest.genesis.timestamp_unix_ms,
            validators: manifest.genesis.validators.clone(),
            policy: manifest.genesis.policy.clone(),
            founder_identity_public_key: manifest.identities[0].identity_public_key.clone(),
            founder_transport_public_key: manifest
                .founder_transport_public_key()?
                .context("missing reviewed H1 founder transport")?
                .to_vec(),
            founder_receiving_account_hex: manifest.genesis.allocations[0].account_hex.clone(),
            founder_receiving_public_key: manifest.accounts[0].management_public_key.clone(),
            founder_asset_recovery_public_key: manifest.accounts[0].recovery_public_key.clone(),
            treasury_account_hex: manifest.genesis.allocations[1].account_hex.clone(),
        };
        std::fs::write(&inputs_path, serde_json::to_vec(&inputs)?)?;
        let result = Command::new(&self.cli)
            .args(["native-genesis", "assemble-economic", "--input"])
            .arg(&inputs_path)
            .arg("--output")
            .arg(&manifest_path)
            .output()?;
        let report = Self::public_report(result)?;
        assert_eq!(
            report["total_atoms"],
            novovm_protocol::native_economics::INITIAL_SUPPLY_ATOMS.to_string()
        );
        assert_eq!(report["approval_written"], false);
        let manifest_bytes = std::fs::read(&manifest_path)?;
        assert_eq!(
            report["manifest_sha256"],
            format!("{:x}", Sha256::digest(&manifest_bytes))
        );
        let assembled: UcaGenesisManifestV2 = serde_json::from_slice(&manifest_bytes)?;
        assert_eq!(assembled.canonical_bytes()?, manifest.canonical_bytes()?);
        println!("Native operator assembled the same 200 million NOV economic genesis from reviewed public inputs");
        let signer = runtime.mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)?;
        let receiving_key = &keys[0];
        purpose_keys::generate_mldsa(
            &receiving_path,
            PurposeV1::AssetManagement,
            manifest.genesis.chain_id,
            || PurposeKeyMaterialV3::new(receiving_key.0.clone(), receiving_key.1.clone()),
            |public, secret, challenge| {
                signer.sign(
                    public,
                    secret,
                    challenge,
                    PurposeV1::AssetManagement.pair_context(),
                )?;
                Ok(())
            },
        )?;
        let plan = manifest.prepare_approvals()?;
        let domain = format!("{:x}", Sha256::digest(manifest.canonical_bytes()?));
        let mut approvals = Vec::new();
        for (index, (subject, public)) in plan.subjects().enumerate() {
            // The independent asset recovery author is optional and has its
            // own original approval transcript and signing key.
            if matches!(subject, UcaGenesisApprovalSubjectV2::AssetRecovery(_)) {
                let (_, secret) = keys
                    .iter()
                    .find(|(key, _)| key == public)
                    .context("missing independent asset recovery test key")?;
                approvals.push(config::uca_genesis::UcaGenesisApprovalV2 {
                    subject: subject.clone(),
                    signature: signer.sign(
                        public,
                        secret,
                        &plan.signing_bytes(subject)?,
                        plan.signing_context(),
                    )?,
                });
                continue;
            }
            let output = directory.join(format!("founder-approval-{index}.json"));
            let mut cmd = self.command("approve");
            cmd.arg("--manifest")
                .arg(&manifest_path)
                .arg("--expected-domain")
                .arg(&domain)
                .arg("--approval-index")
                .arg(index.to_string())
                .arg("--output")
                .arg(&output);
            match subject {
                UcaGenesisApprovalSubjectV2::Identity(_) => {
                    cmd.arg("--recovery-file").arg(&self.recovery_path);
                }
                UcaGenesisApprovalSubjectV2::AssetManagement(_) => {
                    cmd.arg("--key-file").arg(&receiving_path);
                }
                _ => anyhow::bail!("unexpected founder approval subject"),
            }
            Self::public_report(self.run(&mut cmd, None)?)?;
            approvals.extend(UcaInitializationConfigV2::read_approvals_file(&output)?);
        }
        std::fs::write(&approvals_path, serde_json::to_vec(&approvals)?)?;
        let build = |device_key_path: &Path, output: &Path| {
            let mut cmd = self.command("founder-enrollment");
            cmd.arg("--manifest")
                .arg(&manifest_path)
                .arg("--approvals")
                .arg(&approvals_path)
                .arg("--expected-domain")
                .arg(&domain)
                .arg("--device-key-file")
                .arg(device_key_path)
                .arg("--receiving-key-file")
                .arg(&receiving_path)
                .arg("--output")
                .arg(output);
            cmd
        };
        if manifest.genesis.protocol_commitment
            == config::phone_recovery_genesis_protocol_commitment()
        {
            let nonvalidator_path = directory.join("nonvalidator-founder-device.sealed");
            let crypto = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
            purpose_keys::generate_mldsa(
                &nonvalidator_path,
                PurposeV1::Transport,
                manifest.genesis.chain_id,
                || {
                    let key = crypto.generate_keypair()?;
                    PurposeKeyMaterialV3::new(key.public_key, key.expanded_secret_key)
                },
                |public, secret, challenge| {
                    signer.sign(
                        public,
                        secret,
                        challenge,
                        PurposeV1::Transport.pair_context(),
                    )?;
                    Ok(())
                },
            )?;
            let rejected_path = directory.join("nonvalidator-founder-h1.nuir");
            let mut rejected = build(&nonvalidator_path, &rejected_path);
            rejected.arg("--recovery-file").arg(&self.recovery_path);
            let result = self.run(&mut rejected, None)?;
            ensure!(
                !result.status.success()
                    && !rejected_path.exists()
                    && String::from_utf8_lossy(&result.stderr)
                        .contains("original validator transport device"),
                "founder command accepted a device that could not start the first formal node"
            );
            println!("Native founder command refused a non-validator device before signing H1");
        }
        let bad_path = directory.join("wrong-founder-h1.nuir");
        let wrong_words = fresh_words()?;
        let wrong = self.run(&mut build(device_path, &bad_path), Some(&wrong_words))?;
        ensure!(
            !wrong.status.success()
                && !bad_path.exists()
                && String::from_utf8_lossy(&wrong.stderr).contains("recovered UCA root differs"),
            "the wrong recovery phrase was not refused: {}",
            String::from_utf8_lossy(&wrong.stderr)
        );
        let mut signing = build(device_path, &command_path);
        signing.arg("--recovery-file").arg(&self.recovery_path);
        let report = Self::public_report(self.run(&mut signing, None)?)?;
        let request = std::fs::read(command_path)?;
        assert_eq!(
            report["enrollment_sha256"],
            format!("{:x}", Sha256::digest(&request))
        );
        assert_eq!(report["required_height"], 1);
        assert_eq!(report["submitted"], false);
        println!("Native operator restored the founder key, approved H0, rejected mismatched recovery words and signed the H1 request");
        Ok((approvals, request))
    }
}
