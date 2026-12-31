//! Offline review and signatures for the original consensus activation transcript.
use super::native_genesis::{file_digest, parse_digest};
use crate::{error::CtlError, output};
use clap::{Args as ClapArgs, Subcommand};
use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};
use novovm_node::native_pipeline::{
    consensus::{
        business_activation::{
            private_payment_business_rules, review_activation_for,
            review_private_payment_activation, BusinessActivationConfig, DirectorRelease,
            PrivateNovPaymentActivationProfileV1, MAX_ACTIVATION_HEADER_BYTES,
            PRIVATE_NOV_PAYMENT_SEMANTIC_VERSION,
        },
        statement::ParentPoint,
        wire::activation::ActivationApproval,
    },
    service::{config::ResidentConfig, inspect_existing_progress, review_existing_activation},
};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const COMMAND: &str = "native-business-activation";

// Detached recovery verifies the original H0 issuance before opening the copy.
// Use the same stack as native_genesis, including on Windows' 1 MiB main thread.
fn recover_on_verification_stack(
    verify: impl FnOnce() -> Result<Value, CtlError> + Send,
) -> Result<Value, CtlError> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("activation-recovery".into())
            .stack_size(32 * 1024 * 1024)
            .spawn_scoped(scope, verify)
            .map_err(|e| CtlError::IntegrationFailed(format!("activation recovery worker: {e}")))?
            .join()
            .map_err(|_| {
                CtlError::IntegrationFailed("activation recovery worker panicked".into())
            })?
    })
}

#[derive(Debug, ClapArgs)]
/// Report recovered progress on a disposable database copy without keys or networking.
pub struct InspectExistingArgs {
    #[arg(long)]
    node_config: PathBuf,
    #[arg(long)]
    node_config_sha256: String,
    #[arg(long)]
    library_sha256: String,
    #[arg(long)]
    database_copy: PathBuf,
    #[arg(long)]
    validator_id: String,
    /// Original ParentPoint JSON independently authenticated by the operator.
    #[arg(long)]
    expected_parent: PathBuf,
    #[arg(long)]
    expected_parent_sha256: String,
}

pub fn inspect_existing(args: InspectExistingArgs) -> Result<(), CtlError> {
    const COMMAND: &str = "native-inspect-existing";
    let result = (|| {
        let config =
            ResidentConfig::load_pinned(&args.node_config, parse_digest(&args.node_config_sha256)?)
                .map_err(invalid)?;
        check_library(&config.library, parse_digest(&args.library_sha256)?)?;
        let parent = bounded(&args.expected_parent, 4096)?;
        if <[u8; 32]>::from(Sha256::digest(&parent)) != parse_digest(&args.expected_parent_sha256)?
        {
            return Err(invalid("expected parent SHA-256 mismatch"));
        }
        let expected_parent = serde_json::from_slice(&parent).map_err(invalid)?;
        let validator = parse_digest(&args.validator_id)?;
        let recovered = recover_on_verification_stack(|| {
            inspect_existing_progress(config, &args.database_copy, validator, expected_parent)
                .map_err(invalid)
        })?;
        output::print_success_json(COMMAND, &recovered)
    })();
    if let Err(error) = &result {
        output::print_error_json(COMMAND, error);
    }
    result
}

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The operator's original resident node configuration.
    #[arg(long)]
    node_config: PathBuf,
    #[arg(long)]
    library_sha256: String,
    /// Previously verified parent of the certified anchor, in original ParentPoint JSON.
    #[arg(long)]
    preceding_parent: PathBuf,
    #[arg(long)]
    preceding_parent_sha256: String,
    /// Original binary finalized header for the last block before the upgrade.
    #[arg(long)]
    finalized_anchor: PathBuf,
    /// V6 enables device replacement, V7 sequential numbers and certified time,
    /// V8 first-authorization position numbers, V9 device grants without expiry,
    /// and V11 atomic UCA first enrollment after the approved V9 rules.
    /// UCA commands default to V6. The private payment review uses its own version.
    #[arg(long)]
    target_semantic_version: Option<u32>,
    /// Director-signed network release. Required to acknowledge or assemble V17.
    #[arg(long)]
    director_release: Option<PathBuf>,
    /// Local staged node and platform manifest. Both must match the signed release.
    #[arg(long, requires = "director_release")]
    node_binary: Option<PathBuf>,
    #[arg(long, requires = "director_release")]
    release_manifest: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, ClapArgs)]
struct PrivatePaymentProfileArgs {
    /// Reviewed private payment profile that identifies the fee vault and circuit geometry.
    #[arg(long)]
    profile: PathBuf,
    #[arg(long)]
    profile_sha256: String,
}

impl PrivatePaymentProfileArgs {
    fn read(&self) -> Result<PrivateNovPaymentActivationProfileV1, CtlError> {
        let bytes = bounded(&self.profile, 4096)?;
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != parse_digest(&self.profile_sha256)? {
            return Err(invalid("private NOV payment profile SHA-256 mismatch"));
        }
        serde_json::from_slice(&bytes).map_err(invalid)
    }
}

#[derive(Debug, ClapArgs)]
struct ApprovalArgs {
    /// Optional only when this node verifies a director-signed upgrade.
    #[arg(long)]
    subject_sha256: Option<String>,
    #[arg(long)]
    output: PathBuf,
}

#[derive(Debug, ClapArgs)]
struct AssemblyArgs {
    /// Optional only when this node verifies a director-signed upgrade.
    #[arg(long)]
    subject_sha256: Option<String>,
    #[arg(long = "approval", required = true, num_args = 1)]
    approvals: Vec<PathBuf>,
    #[arg(long)]
    output: PathBuf,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Verify finality and render the exact subject for operator review.
    Prepare,
    /// Render the unsigned private NOV activation subject and policy commitments.
    PreparePrivatePayment(PrivatePaymentProfileArgs),
    /// Approve the reviewed subject with this node's existing validator key.
    Approve(ApprovalArgs),
    /// Approve the reviewed private payment rules with this node's existing validator key.
    ApprovePrivatePayment {
        #[command(flatten)]
        profile: PrivatePaymentProfileArgs,
        #[command(flatten)]
        approval: ApprovalArgs,
    },
    /// Verify distinct signatures and the original weighted quorum.
    Assemble(AssemblyArgs),
    /// Verify the original weighted quorum and embed its reviewed private payment profile.
    AssemblePrivatePayment {
        #[command(flatten)]
        profile: PrivatePaymentProfileArgs,
        #[command(flatten)]
        assembly: AssemblyArgs,
    },
    /// Recover a detached existing database and journal without keys or networking.
    ReviewExisting {
        #[arg(long)]
        subject_sha256: String,
        #[arg(long)]
        certificate: PathBuf,
        #[arg(long)]
        database_copy: PathBuf,
        #[arg(long)]
        validator_id: String,
    },
}

pub fn run(args: Args) -> Result<(), CtlError> {
    let result = execute(args).and_then(|value| output::print_success_json(COMMAND, &value));
    if let Err(error) = &result {
        output::print_error_json(COMMAND, error);
    }
    result
}

fn execute(args: Args) -> Result<Value, CtlError> {
    let preceding = bounded(&args.preceding_parent, 4096)?;
    let expected = parse_digest(&args.preceding_parent_sha256)?;
    if <[u8; 32]>::from(Sha256::digest(&preceding)) != expected {
        return Err(CtlError::InvalidArgument(
            "preceding checkpoint SHA-256 mismatch".into(),
        ));
    }
    let preceding: ParentPoint = serde_json::from_slice(&preceding).map_err(invalid)?;
    let anchor = bounded(&args.finalized_anchor, MAX_ACTIVATION_HEADER_BYTES)?;
    let mut config = ResidentConfig::load(&args.node_config).map_err(invalid)?;
    let library_sha256 = parse_digest(&args.library_sha256)?;
    check_library(&config.library, library_sha256)?;
    let issued = if let Some(path) = args.director_release.as_ref() {
        if !matches!(
            args.command,
            Command::ApprovePrivatePayment { .. } | Command::AssemblePrivatePayment { .. }
        ) {
            return Err(invalid("unexpected signed upgrade input"));
        }
        let release: DirectorRelease =
            serde_json::from_slice(&bounded(path, 32 * 1024)?).map_err(invalid)?;
        let target = release.target().map_err(invalid)?;
        if target.aoem_sha256 != library_sha256
            || file_digest(
                args.node_binary
                    .as_deref()
                    .ok_or_else(|| invalid("missing staged node"))?,
            )? != target.node_sha256
            || file_digest(
                args.release_manifest
                    .as_deref()
                    .ok_or_else(|| invalid("missing platform manifest"))?,
            )? != target.manifest_sha256
        {
            return Err(invalid("staged files differ from director release"));
        }
        Some(release)
    } else {
        None
    };
    let runtime =
        AoemExecFacade::open(&config.library, AoemExecOpenOptions::default()).map_err(invalid)?;
    let private_profile_args = match &args.command {
        Command::PreparePrivatePayment(profile)
        | Command::ApprovePrivatePayment { profile, .. }
        | Command::AssemblePrivatePayment { profile, .. } => Some(profile),
        _ => None,
    };
    // Review and recover the same immutable certificate, including its payment profile.
    let existing: Option<BusinessActivationConfig> = match &args.command {
        Command::ReviewExisting { certificate, .. } => {
            Some(serde_json::from_slice(&bounded(certificate, 1024 * 1024)?).map_err(invalid)?)
        }
        _ => None,
    };
    let private_profile = private_profile_args
        .map(PrivatePaymentProfileArgs::read)
        .transpose()?
        .or_else(|| existing.as_ref()?.private_payment_profile.clone())
        .map(|parsed| {
            let rules = parsed
                .payment_rules(&config.genesis.policy)
                .map_err(invalid)?;
            let version =
                private_payment_business_rules(&rules, config.genesis.protocol_commitment)
                    .semantic_version;
            if args
                .target_semantic_version
                .unwrap_or(PRIVATE_NOV_PAYMENT_SEMANTIC_VERSION)
                != version
            {
                return Err(invalid(format!(
                    "private NOV payment requires --target-semantic-version {version}"
                )));
            }
            Ok(parsed)
        })
        .transpose()?;
    let reviewed = match &private_profile {
        Some(profile) => review_private_payment_activation(
            &config,
            &runtime,
            &preceding,
            &anchor,
            profile.clone(),
        ),
        None => review_activation_for(
            &config,
            &runtime,
            &preceding,
            &anchor,
            args.target_semantic_version.unwrap_or(6),
        ),
    }
    .map_err(invalid)?;
    // A release is authenticated by approve / assemble on this exact reviewed
    // object. Only that route derives the changing parent without manual input.
    let issued_release = issued.is_some();
    let reviewed = match issued {
        Some(release) => reviewed.with_release(release),
        None => reviewed,
    };
    let subject = reviewed.subject();
    let transcript = subject.signing_bytes().map_err(invalid)?;
    let hash = Sha256::digest(transcript);
    let subject_sha256 = format!("{hash:x}");
    let digest: [u8; 32] = hash.into();
    let report = match args.command {
        Command::Prepare => {
            json!({"action":"prepare", "subject_sha256":subject_sha256, "activation":subject})
        }
        Command::PreparePrivatePayment(profile) => {
            check_library(&config.library, library_sha256)?;
            json!({
                "action":"prepare-private-payment",
                "subject_sha256":subject_sha256,
                "rules_sha256":subject.upgrade_rules_digest().map_err(invalid)?,
                "profile_sha256":profile.profile_sha256.to_ascii_lowercase(),
                "activation":subject,
                "profile":private_profile,
                "proportional_fee":config.genesis.policy.amount_fee_v3,
            })
        }
        Command::Approve(approval) | Command::ApprovePrivatePayment { approval, .. } => {
            let ApprovalArgs {
                subject_sha256: expected,
                output,
            } = approval;
            check_bound_subject(expected.as_deref(), digest, issued_release)?;
            let approval = reviewed.approve(&runtime).map_err(invalid)?;
            check_library(&config.library, library_sha256)?;
            write_new(&output, &approval)?;
            let action = if private_profile.is_some() {
                "approve-private-payment"
            } else {
                "approve"
            };
            json!({"action":action, "subject_sha256":subject_sha256, "signer":approval.signer})
        }
        Command::Assemble(assembly) | Command::AssemblePrivatePayment { assembly, .. } => {
            let AssemblyArgs {
                subject_sha256: expected,
                approvals,
                output,
            } = assembly;
            check_bound_subject(expected.as_deref(), digest, issued_release)?;
            if approvals.len() > config.genesis.validators.len() {
                return Err(CtlError::InvalidArgument(
                    "approval count exceeds the original validator set".into(),
                ));
            }
            let approvals = approvals
                .iter()
                .map(|path| {
                    serde_json::from_slice::<ActivationApproval>(&bounded(path, 32 * 1024)?)
                        .map_err(invalid)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let bundle = reviewed.assemble(approvals).map_err(invalid)?;
            check_library(&config.library, library_sha256)?;
            write_new(&output, &bundle)?;
            let action = if private_profile.is_some() {
                "assemble-private-payment"
            } else {
                "assemble"
            };
            json!({"action":action, "subject_sha256":subject_sha256, "approval_count":bundle.approvals.len()})
        }
        Command::ReviewExisting {
            subject_sha256: expected,
            certificate: _,
            database_copy,
            validator_id,
        } => {
            check_subject(&expected, digest)?;
            let bundle = existing.ok_or_else(|| invalid("missing activation certificate"))?;
            if bundle.activation != *subject {
                return Err(invalid(
                    "certificate does not match the reviewed activation subject",
                ));
            }
            config.business_activation = Some(bundle);
            let validator = parse_digest(&validator_id)?;
            let recovered = recover_on_verification_stack(|| {
                review_existing_activation(config, &database_copy, validator).map_err(invalid)
            })?;
            json!({"action":"review-existing", "subject_sha256":subject_sha256, "recovered":recovered})
        }
    };
    Ok(report)
}

fn check_bound_subject(
    expected: Option<&str>,
    digest: [u8; 32],
    issued: bool,
) -> Result<(), CtlError> {
    match expected {
        Some(pin) => check_subject(pin, digest),
        None if issued => Ok(()),
        None => Err(invalid("missing reviewed subject SHA-256")),
    }
}

fn check_subject(expected: &str, digest: [u8; 32]) -> Result<(), CtlError> {
    if parse_digest(expected)? != digest {
        return Err(CtlError::InvalidArgument(
            "approved subject SHA-256 mismatch".into(),
        ));
    }
    Ok(())
}

fn check_library(path: &Path, digest: [u8; 32]) -> Result<(), CtlError> {
    if file_digest(path)? != digest {
        return Err(CtlError::InvalidArgument(
            "resident AOEM library SHA-256 mismatch".into(),
        ));
    }
    Ok(())
}

fn bounded(path: &Path, limit: usize) -> Result<Vec<u8>, CtlError> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take((limit + 1) as u64).read_to_end(&mut bytes))
        .map_err(|error| CtlError::FileReadFailed(error.to_string()))?;
    if bytes.len() > limit {
        return Err(CtlError::InvalidArgument(
            "activation input exceeds byte limit".into(),
        ));
    }
    Ok(bytes)
}

fn write_new(path: &Path, value: &impl Serialize) -> Result<(), CtlError> {
    let bytes = serde_json::to_vec(value).map_err(invalid)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| CtlError::FileWriteFailed(error.to_string()))?;
    output
        .write_all(&bytes)
        .and_then(|()| output.sync_all())
        .map_err(|error| CtlError::FileWriteFailed(error.to_string()))
}

fn invalid(error: impl std::fmt::Display) -> CtlError {
    CtlError::InvalidArgument(error.to_string())
}
