//! Export an isolated, verifier-selected checkpoint/profile for the real native client.
use super::*;
use std::{ffi::OsString, fs, io::Write, path::Path, process::Command, time::SystemTime};

fn put(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

pub(super) enum Payload<'a> {
    Authority {
        state: &'a StateNodes,
        rejected: &'a UcaAuthorityClaimV1,
    },
    Origin(novovm_protocol::native_query::UcaOriginMaterialV1),
}
pub(super) struct Evidence<'a> {
    pub statement: &'a UcaAuthorityStatementV1,
    pub payload: Payload<'a>,
    pub header: &'a [u8],
    pub parent: ParentPoint,
    pub config: &'a ResidentConfig,
    pub set_hash: NodeHash,
    pub label: &'a str,
}

impl Evidence<'_> {
    pub fn check_client(&self, library: &Path) -> Result<()> {
        let output = std::path::PathBuf::from(
            std::env::var_os("NOVOVM_UCA_PROOF_TEST_OUTPUT")
                .context("provide existing isolated proof output directory")?,
        );
        ensure!(
            output.is_absolute() && output.is_dir(),
            "isolated UCA proof output"
        );
        let dir = output.join(format!("{}-installed", self.label));
        fs::create_dir(&dir)?;
        let library = library.canonicalize()?;
        let library_pin = std::env::var("NOVOVM_UCA_NATIVE_TEST_LIBRARY_SHA256")
            .context("provide reviewed native proof DLL SHA-256")?;
        ensure!(
            library_pin == format!("{:x}", sha2::Sha256::digest(fs::read(&library)?)),
            "UCA test DLL pin"
        );
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
        )?;
        const MAX_AGE_MS: u64 = 3_600_000;
        let g = &self.config.genesis;
        let s = self.statement;
        // These are the actual test services' transport public keys. The offline
        // commands never resolve the discovery-only locator filenames or open a carrier.
        let seeds: Vec<_> = g
            .validators
            .iter()
            .take(2)
            .enumerate()
            .map(|(i, validator)| {
                serde_json::json!({
                    "locator": format!("offline-validator-{i}.locator"),
                    "transport_key": validator.transport_public_key
                })
            })
            .collect();
        let profile = serde_json::to_vec(&serde_json::json!({
            "chain_id": g.chain_id,
            "genesis": g.genesis_config_commitment,
            "protocol": s.protocol,
            "library": library,
            "library_sha256": library_pin,
            "nameserver": "127.0.0.1",
            "relays": [],
            "seeds": seeds,
            "lookup_transport_keys": [&g.validators[0].transport_public_key],
            "verification": {
                "validator_epoch": g.validator_epoch,
                "validator_set_hash": self.set_hash,
                "validators": g.validators,
                "trusted_parent": self.parent,
                "minimum_finalized_checkpoint": {
                    "height": s.height,
                    "block_hash": s.block_hash,
                    "valid_until_unix_ms": now.checked_add(MAX_AGE_MS).context("checkpoint expiry")?
                }
            }
        }))?;
        let hex = crate::native_pipeline::service::rpc::hex;
        let pin = |bytes: &[u8]| format!("{:x}", sha2::Sha256::digest(bytes));
        let profile_path = dir.join("profile.json");
        put(&profile_path, &profile)?;
        let prover_home = dir.join("prover-state");
        let cache = prover_home
            .join("NOVOVM/native-discovery")
            .join(format!(
                "{}-{}-{}",
                g.chain_id,
                hex(&g.genesis_config_commitment),
                hex(&s.protocol)
            ))
            .join(format!(
                "headers-{}-{}",
                self.parent.height,
                pin(&serde_json::to_vec(&self.parent)?)
            ));
        fs::create_dir_all(&cache)?;
        put(&cache.join(format!("{:020}.proof", s.height)), self.header)?;
        let (nodes, rejected) = match &self.payload {
            Payload::Origin(material) => {
                put(&dir.join("material.json"), &serde_json::to_vec(material)?)?;
                println!("historical UCA registration metadata and certified parent/header exported from H{}", s.height);
                return Ok(());
            }
            Payload::Authority { state, rejected } => (state, rejected),
        };
        let review = |claim: &UcaAuthorityClaimV1| {
            serde_json::to_vec(&serde_json::json!({
                "height":s.height,"max_age_ms":MAX_AGE_MS,"claim":claim
            }))
        };
        let expected = review(&s.claim)?;
        let rejected = review(rejected)?;
        let review_path = dir.join("review.json");
        let rejected_path = dir.join("rejected.json");
        put(&review_path, &expected)?;
        put(&rejected_path, &rejected)?;
        let verifier_home = dir.join("verifier-state");
        fs::create_dir(&verifier_home)?;
        let state = cache.join("state-nodes");
        fs::create_dir(&state)?;
        for (hash, value) in &nodes.0 {
            put(&state.join(format!("{}.node", hex(hash))), value)?;
        }
        let proof_path = dir.join("authority.proof");
        if let Some(client) = std::env::var_os("NOVOVM_UCA_NATIVE_TEST_CLIENT") {
            let run = |action: &str, home: &Path, path: &Path, data: &[u8]| -> Result<_> {
                let result = Command::new(&client)
                    .current_dir(&dir)
                    .env("LOCALAPPDATA", home)
                    .env("XDG_STATE_HOME", home)
                    .args([
                        profile_path.as_os_str().into(),
                        OsString::from(action),
                        pin(&profile).into(),
                        path.as_os_str().into(),
                        pin(data).into(),
                        proof_path.as_os_str().into(),
                    ])
                    .output()?;
                Ok(result)
            };
            let proved = run("prove-uca-authority", &prover_home, &review_path, &expected)?;
            ensure!(
                proved.status.success(),
                "UCA proof client: {}",
                String::from_utf8_lossy(&proved.stderr)
            );
            let verified = run(
                "verify-uca-authority",
                &verifier_home,
                &review_path,
                &expected,
            )?;
            ensure!(
                verified.status.success(),
                "offline UCA client: {}",
                String::from_utf8_lossy(&verified.stderr)
            );
            let report: serde_json::Value = serde_json::from_slice(&verified.stdout)?;
            ensure!(
                report["height"] == s.height && report["state_root"] == hex(&s.state_root),
                "independent UCA client head differs"
            );
            ensure!(
                !run(
                    "verify-uca-authority",
                    &verifier_home,
                    &rejected_path,
                    &rejected
                )?
                .status
                .success(),
                "offline UCA client accepted wrong claim"
            );
            put(&dir.join("verified.json"), &verified.stdout)?;
        }
        println!(
            "UCA {} offline inputs: height={} profile_sha256={} review_sha256={} output={}",
            self.label,
            s.height,
            pin(&profile),
            pin(&expected),
            dir.display()
        );
        Ok(())
    }
}

/// Run in a separate offline process with a verifier-only state directory and the
/// reviewed proof bytes exported by the native client above.
#[cfg(feature = "iroh-transport")]
#[test]
#[ignore = "requires a fresh four-validator NOVOVM_UCA_NATIVE_SDK_FIXTURE export"]
fn offline_sdk_reuses_the_verified_head() -> Result<()> {
    use crate::native_pipeline::service::network::{InstalledUcaAuthority, UcaAuthorityReviewV1};
    let dir = std::path::PathBuf::from(
        std::env::var_os("NOVOVM_UCA_NATIVE_SDK_FIXTURE")
            .context("isolated profile/review/authority.proof directory required")?,
    );
    let profile = dir.join("profile.json");
    let pin = std::env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")
        .context("independent test profile SHA-256 required")?;
    let bytes = fs::read(dir.join("authority.proof"))?;
    let review: UcaAuthorityReviewV1 = serde_json::from_slice(&fs::read(dir.join("review.json"))?)?;
    let mut sdk = InstalledUcaAuthority::open(&profile, &pin)?;
    let cold = std::time::Instant::now();
    let current = sdk.verify(&review, &bytes)?;
    let cold_ms = cold.elapsed().as_millis();
    let hot = std::time::Instant::now();
    assert_eq!(sdk.verify(&review, &bytes)?, current);
    let hot_ms = hot.elapsed().as_millis();
    let mut stale = review.clone();
    stale.height =
        std::num::NonZeroU64::new(review.height.get().checked_sub(1).context("test height")?)
            .context("positive prior height")?;
    ensure!(
        sdk.verify(&stale, &bytes).is_err(),
        "SDK accepted a lower requested height"
    );
    assert_eq!(sdk.verify(&review, &bytes)?, current);
    println!(
        "Offline UCA SDK: height={}, cold_ms={cold_ms}, warm_ms={hot_ms}, earlier height rejected",
        current.height
    );
    Ok(())
}
