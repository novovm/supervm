//! Local-custody operator commands for finalized NOVONET device grants.
use crate::error::CtlError;
use clap::{Args, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct UcaArgs {
    #[command(subcommand)]
    command: UcaCommand,
}

#[derive(Debug, Subcommand)]
enum UcaCommand {
    /// Manage a device using its current UCA owner's chain authority.
    Device(DeviceArgs),
}

#[derive(Debug, Args)]
struct DeviceArgs {
    #[command(subcommand)]
    command: DeviceCommand,
}

#[derive(Debug, Subcommand)]
enum DeviceCommand {
    /// Revoke a NOVONET device and independently verify its finalized state.
    Revoke(RevokeArgs),
}

#[derive(Debug, Args)]
struct RevokeArgs {
    /// Permanent numeric UCA that owns the target device.
    number: String,
    /// Installed discovery profile with original validator and read-service pins.
    #[arg(long)]
    profile: PathBuf,
    /// SHA-256 of the independently approved discovery profile.
    #[arg(long)]
    profile_sha256: String,
    /// File containing exactly the target device's raw ML-DSA-65 public key.
    #[arg(long)]
    device_public_key: PathBuf,
    /// Local protected identity custody. Only opened when signing a new request.
    #[arg(long)]
    identity_key_file: PathBuf,
    /// Public signed request file. If it exists, resume observation of the same request.
    #[arg(long)]
    signed_request: PathBuf,
    /// Explicitly retry submitting a previously saved request without signing a new one.
    #[arg(long)]
    retry_submission: bool,
    /// Local observation budget. An elapsed wait leaves the same request available for resume.
    #[arg(long, default_value_t = 45)]
    wait_seconds: u64,
}

pub fn run(args: UcaArgs) -> Result<(), CtlError> {
    let UcaCommand::Device(DeviceArgs {
        command: DeviceCommand::Revoke(args),
    }) = args.command;
    let result = revoke(args);
    if let Err(error) = &result {
        crate::output::print_error_json("uca device revoke", error);
    }
    result
}

#[cfg(not(feature = "iroh-transport"))]
fn revoke(_: RevokeArgs) -> Result<(), CtlError> {
    Err(CtlError::IntegrationFailed(
        "UCA device revocation requires the NOVONET carrier feature".into(),
    ))
}

#[cfg(feature = "iroh-transport")]
fn revoke(args: RevokeArgs) -> Result<(), CtlError> {
    use novovm_node::native_pipeline::service::network::{
        run_installed_uca_application, InstalledUcaAuthority,
    };
    use novovm_protocol::{
        native_query::ApplicationCommandStatusV1,
        uca_application::{ApplicationGrantActionV1, SignedApplicationGrantV1},
        uca_spend::MLDSA65_PUBLIC_KEY_BYTES,
    };
    use serde_json::json;
    use std::io::Write;
    use std::time::{Duration, Instant};

    let failure = |message: &str| CtlError::IntegrationFailed(message.into());
    let key = read_bounded(&args.device_public_key, MLDSA65_PUBLIC_KEY_BYTES)?;
    if key.len() != MLDSA65_PUBLIC_KEY_BYTES || args.wait_seconds == 0 {
        return Err(CtlError::InvalidArgument(
            "raw device key and positive wait required".into(),
        ));
    }
    let open = || {
        InstalledUcaAuthority::open(&args.profile, &args.profile_sha256)
            .map_err(|error| failure(&format!("verify installed chain profile: {error:#}")))
    };
    let sync = || {
        InstalledUcaAuthority::sync_novonet_device_state(&args.profile, &args.profile_sha256)
            .map_err(|error| failure(&format!("synchronize certified device state: {error:#}")))
    };
    sync()?;
    let authority = open()?;
    let (selector, grant) = authority
        .certified_novonet_device(&args.number, &key)
        .map_err(|error| failure(&format!("certify requested device grant: {error:#}")))?;

    let (request, submit) = if args
        .signed_request
        .try_exists()
        .map_err(|error| CtlError::FileReadFailed(format!("signed device request: {error}")))?
    {
        let raw = read_bounded(&args.signed_request, 8 * 1024)?;
        let request = SignedApplicationGrantV1::decode(&raw)
            .map_err(|error| failure(&format!("decode saved device request: {error}")))?;
        (request, args.retry_submission)
    } else {
        if grant.revoked {
            return crate::output::print_success_json(
                "uca device revoke",
                &json!({"status":"already_revoked","grant":grant}),
            );
        }
        let request = authority
            .sign_novonet_device_revocation(&args.number, &key, &args.identity_key_file)
            .map_err(|error| failure(&format!("sign with local UCA owner: {error:#}")))?;
        let raw = request
            .encode()
            .map_err(|error| failure(&format!("encode signed device request: {error}")))?;
        let parent = args
            .signed_request
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let write_error = |error: std::io::Error| {
            CtlError::FileWriteFailed(format!("save signed device request: {error}"))
        };
        let mut output = tempfile::NamedTempFile::new_in(parent).map_err(write_error)?;
        output.write_all(&raw).map_err(write_error)?;
        output.as_file().sync_all().map_err(write_error)?;
        output
            .persist_noclobber(&args.signed_request)
            .map_err(|error| write_error(error.error))?;
        (request, true)
    };
    if request.intent.selector != selector
        || request.intent.action != ApplicationGrantActionV1::Revoke
    {
        return Err(CtlError::InvalidArgument(
            "saved request does not revoke this UCA device".into(),
        ));
    }
    let command_id = request
        .intent
        .command_id()
        .map_err(|error| failure(&error.to_string()))?;
    let grant_id = selector
        .grant_id()
        .map_err(|error| failure(&error.to_string()))?;
    let revision = request
        .intent
        .expected_revision
        .checked_add(1)
        .ok_or_else(|| failure("device revision exhausted"))?;

    let began = Instant::now();
    let budget = Duration::from_secs(args.wait_seconds);
    let mut submit_once = submit;
    let mut last = String::from("no certified completion yet");
    while began.elapsed() < budget {
        let response = run_installed_uca_application(
            &args.profile,
            &args.profile_sha256,
            &args.signed_request,
            submit_once,
        );
        submit_once = false;
        match response {
            Ok(response) if response["result"]["kind"] == "transport_delivery_only" => {
                last = "transport delivered; waiting for finalized command status".into();
            }
            Ok(response) => {
                let status: ApplicationCommandStatusV1 = serde_json::from_value(
                    response["result"]["answer"]["UcaApplicationCommand"].clone(),
                )
                .map_err(|error| {
                    failure(&format!("decode authenticated command status: {error}"))
                })?;
                match status {
                    ApplicationCommandStatusV1::Finalized {
                        receipt,
                        height,
                        block_hash,
                        state_root,
                    } => {
                        if receipt.command_id != command_id
                            || receipt.grant_id != grant_id
                            || receipt.issuer_key_ref != request.intent.issuer_key_ref
                            || receipt.previous_revision != request.intent.expected_revision
                            || receipt.revision != revision
                            || !receipt.revoked
                        {
                            return Err(failure(
                                "device receipt does not match the signed revocation",
                            ));
                        }
                        sync()?;
                        let grant = open()?
                            .verify_novonet_device_revocation(
                                &args.number,
                                &key,
                                height,
                                block_hash,
                                state_root,
                                revision,
                            )
                            .map_err(|error| {
                                failure(&format!("independently verify revocation: {error:#}"))
                            })?;
                        return crate::output::print_success_json(
                            "uca device revoke",
                            &json!({
                                "status":"finalized",
                                "command_id":command_id,
                                "finalized_height":height,
                                "block_hash":block_hash,
                                "state_root":state_root,
                                "verified_current_grant":grant,
                                "observation_ms":began.elapsed().as_millis(),
                                "within_wait_budget":began.elapsed() <= budget
                            }),
                        );
                    }
                    ApplicationCommandStatusV1::Rejected => {
                        return Err(failure(
                            "signed device revocation rejected by the authenticated node",
                        ));
                    }
                    status => last = format!("{status:?}"),
                }
            }
            Err(error) => last = format!("{error:#}"),
        }
        std::thread::sleep(
            budget
                .saturating_sub(began.elapsed())
                .min(Duration::from_millis(250)),
        );
    }
    Err(failure(&format!(
        "device revocation wait elapsed ({last}); resume with the same signed request at {}",
        args.signed_request.display()
    )))
}

#[cfg(feature = "iroh-transport")]
fn read_bounded(path: &std::path::Path, limit: usize) -> Result<Vec<u8>, CtlError> {
    use std::io::Read;
    let error =
        |error: std::io::Error| CtlError::FileReadFailed(format!("{}: {error}", path.display()));
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(error)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() > limit {
        return Err(CtlError::InvalidArgument(format!(
            "input exceeds {limit} bytes"
        )));
    }
    Ok(bytes)
}
