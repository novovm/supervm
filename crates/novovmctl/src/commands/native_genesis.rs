//! Thin offline adapter to the original node compiler and protected signer.
//! Explicit initialize creates initial content only; no journal, service or network.
use super::native_nonce_migration::read_bounded_document_v1;
use crate::cli::native_genesis::{
    ApproveArgs, AssembleEconomicArgs, InitializeArgs, NativeGenesisArgs, NativeGenesisCommand,
    VerifyArgs,
};
use crate::{error::CtlError, output};
use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade, AoemExecOpenOptions};
use novovm_node::native_pipeline::service::config::uca_genesis::{
    EconomicGenesisInputsV1, UcaGenesisApprovalSubjectV2, UcaGenesisApprovalV2,
    UcaGenesisManifestV2, UcaInitializationConfigV2,
};
use novovm_node::native_pipeline::service::config::MAX_STARTUP_DOCUMENT_BYTES;
use novovm_relay::purpose_keys::{self, PurposeV1};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
mod founder;
#[cfg(feature = "iroh-transport")]
mod node_enrollment;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
};

const COMMAND: &str = "native-genesis";
const MAX_DOCUMENT_BYTES: usize = MAX_STARTUP_DOCUMENT_BYTES;

#[derive(Serialize)]
struct Review {
    #[serde(flatten)]
    metadata: Value,
    // Monetary values remain typed u128 all the way to serialization.
    review_only_startup_fragment: Option<StartupFragment>,
}

#[derive(Serialize)]
struct StartupFragment {
    genesis: novovm_node::native_pipeline::service::config::GenesisConfig,
    uca_initialization: UcaInitializationConfigV2,
}

pub fn run(args: NativeGenesisArgs) -> Result<(), CtlError> {
    let result =
        inspect(&args.command).and_then(|report| output::print_success_json(COMMAND, &report));
    if let Err(error) = &result {
        output::print_error_json(COMMAND, error);
    }
    result
}

fn approval_version(manifest: &UcaGenesisManifestV2) -> u32 {
    if manifest.genesis.protocol_commitment
        == novovm_node::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(
        )
    {
        return 4;
    }
    if cfg!(feature = "consensus-qualification")
        && manifest.genesis.protocol_commitment
            == novovm_node::native_pipeline::service::config::identity_only_protocol()
    {
        3
    } else {
        2
    }
}

fn inspect(command: &NativeGenesisCommand) -> Result<Review, CtlError> {
    // These paths reconstruct the full private issuance on the native verifier.
    if matches!(
        command,
        NativeGenesisCommand::VerifyApprovals(_)
            | NativeGenesisCommand::Initialize(_)
            | NativeGenesisCommand::FounderEnrollment(_)
    ) {
        return std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("h0-verification".into())
                .stack_size(32 * 1024 * 1024)
                .spawn_scoped(scope, || inspect_inner(command))
                .map_err(|e| CtlError::IntegrationFailed(format!("H0 verification worker: {e}")))?
                .join()
                .map_err(|_| {
                    CtlError::IntegrationFailed("H0 verification worker panicked".into())
                })?
        });
    }
    inspect_inner(command)
}

fn inspect_inner(command: &NativeGenesisCommand) -> Result<Review, CtlError> {
    let input = match command {
        NativeGenesisCommand::ProtocolCommitment => {
            return Ok(Review {
                metadata: json!({
                    "action": "protocol-commitment",
                    "source": "novovm-node/native_pipeline/service/config::protocol_commitment",
                    "protocol_commitment": hex(&novovm_node::native_pipeline::service::config::protocol_commitment()),
                    "economic_protocol_commitment": hex(&novovm_node::native_pipeline::service::config::economic_genesis_protocol_commitment()),
                    "phone_replacement_economic_protocol_commitment": hex(&novovm_node::native_pipeline::service::config::phone_replacement_genesis_protocol_commitment()),
                    "phone_recovery_economic_protocol_commitment": hex(&novovm_node::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment()),
                    "observed_only": true, "database_created": false,
                "state_published": false, "node_started": false, "network_opened": false,
                "consensus_vote_signed": false
                }),
                review_only_startup_fragment: None,
            })
        }
        NativeGenesisCommand::AssembleEconomic(args) => return assemble_economic(args),
        NativeGenesisCommand::Prepare(args) => args,
        NativeGenesisCommand::Approve(args) => return approve(args),
        NativeGenesisCommand::FounderCreate(args) => return founder::create(args),
        NativeGenesisCommand::FounderPublic(args) => return founder::public(args),
        NativeGenesisCommand::FounderEnrollment(args) => return founder::sign_enrollment(args),
        #[cfg(feature = "iroh-transport")]
        NativeGenesisCommand::NodeEnrollment(args) => return node_enrollment::run(args),
        #[cfg(all(windows, feature = "iroh-transport"))]
        NativeGenesisCommand::VerifyFirstReward(args) => {
            return node_enrollment::verify_reward(args)
        }
        #[cfg(not(feature = "iroh-transport"))]
        NativeGenesisCommand::NodeEnrollment(_) => {
            return Err(CtlError::InvalidArgument(
                "node enrollment requires the NOVONET carrier feature".into(),
            ))
        }
        NativeGenesisCommand::VerifyApprovals(args) => &args.input,
        NativeGenesisCommand::Initialize(args) => return initialize(args),
    };
    if !(1..=128).contains(&input.approval_limit) {
        return Err(CtlError::InvalidArgument(
            "approval listing limit must be 1..=128".into(),
        ));
    }
    let manifest = read_manifest(&input.manifest)?;
    let canonical = manifest
        .canonical_bytes_for_version(approval_version(&manifest))
        .map_err(|error| {
            CtlError::InvalidArgument(format!("original manifest validation: {error:#}"))
        })?;
    let plan = manifest
        .prepare_approvals_for_version(approval_version(&manifest))
        .map_err(|error| {
            CtlError::InvalidArgument(format!("original signing domain: {error:#}"))
        })?;
    let domain = plan.domain();
    let required = plan.subjects().collect::<Vec<_>>();
    let total = required.len();
    if input.approval_offset > total {
        return Err(CtlError::InvalidArgument(
            "approval listing offset exceeds total subjects".into(),
        ));
    }
    let end = input
        .approval_offset
        .saturating_add(input.approval_limit)
        .min(total);
    let selected = match input.approval_index {
        Some(index) => {
            let (subject, public_key) = required.get(index).ok_or_else(|| {
                CtlError::InvalidArgument(
                    "approval index is outside this manifest's ordered subjects".into(),
                )
            })?;
            let message = plan.signing_bytes(subject).map_err(|error| {
                CtlError::InvalidArgument(format!("original approval transcript: {error:#}"))
            })?;
            Some(
                json!({"index": index, "subject": subject, "public_key_hex": hex(public_key),
                "signing_domain": hex(&domain), "signing_context_hex": hex(plan.signing_context()),
                "signing_message_hex": hex(&message), "signing_message_bytes": message.len()}),
            )
        }
        None => None,
    };
    let required_approvals = required[input.approval_offset..end].iter().enumerate().map(|(index, (subject, public_key))|
        json!({"index": input.approval_offset + index, "subject": subject, "public_key_hex": hex(public_key)})
    ).collect::<Vec<_>>();
    let mut report = Review {
        metadata: json!({
            "schema_version": 3,
            "action": "prepare",
            "source": "novovm-node/UcaGenesisManifestV2",
            "signing_algorithm": "ML-DSA-65",
            "signing_api": "AoemExecFacade::mldsa_signer_v1(MlDsa65).sign(public_key, expanded_secret_key, message, context)",
            "message_is_unframed": true,
            "signing_context_hex": hex(plan.signing_context()),
            "canonical_manifest_hex": hex(&canonical),
            "canonical_manifest_bytes": canonical.len(),
            "canonical_manifest_format": match approval_version(&manifest) {4=>"v4-uca-halo2-b2",3=>"v4-identity-only-qualification",_=>"v3-ordered-record-commitments"},
            "observed_signing_domain": hex(&domain),
            "required_approvals": required_approvals,
            "required_approvals_total": total,
            "approval_offset": input.approval_offset,
            "approval_limit": input.approval_limit,
            "approval_next_offset": (end < total).then_some(end),
            "signing_task_selected": selected.is_some(),
            "selected_approval": selected,
            "identity_and_asset_approvals_verified": false,
            "expected_domain_verified": false,
            "operator_launch_authorized": false,
            "existing_uca_authority_verified": false,
            "database_created": false,
            "activation_ready": false,
            "state_published": false,
            "consensus_signature_algorithm": "ML-DSA-65",
            "transport_signature_algorithm": "ML-DSA-65",
            "whole_node_post_quantum_qualified": false
        }),
        review_only_startup_fragment: None,
    };
    if let NativeGenesisCommand::VerifyApprovals(args) = command {
        verify(args, &manifest, domain, &mut report)?;
    }
    Ok(report)
}

fn assemble_economic(args: &AssembleEconomicArgs) -> Result<Review, CtlError> {
    use novovm_protocol::native_economics::{GENESIS_ALLOCATION_ATOMS, INITIAL_SUPPLY_ATOMS};
    check_new_output(&args.output, "economic genesis manifest")?;
    let input =
        read_bounded_document_v1(&args.input, MAX_DOCUMENT_BYTES, "economic genesis inputs")?;
    let settings: EconomicGenesisInputsV1 = serde_json::from_slice(&input)
        .map_err(|error| CtlError::InvalidArgument(format!("economic genesis inputs: {error}")))?;
    let manifest = settings.assemble().map_err(|error| {
        CtlError::InvalidArgument(format!("economic genesis inputs: {error:#}"))
    })?;
    let plan = manifest
        .prepare_approvals_for_version(approval_version(&manifest))
        .map_err(|error| {
            CtlError::InvalidArgument(format!("original signing domain: {error:#}"))
        })?;
    let bytes = serde_json::to_vec(&manifest).map_err(|error| {
        CtlError::FileWriteFailed(format!("economic genesis manifest: {error}"))
    })?;
    write_new_output(&args.output, &bytes, "economic genesis manifest")?;
    Ok(Review {
        metadata: json!({
            "action": "assemble-economic",
            "initialization_version": approval_version(&manifest),
            "output": args.output,
            "public_input_sha256": hex(&Sha256::digest(&input)),
            "manifest_sha256": hex(&Sha256::digest(&bytes)),
            "chain_id": manifest.genesis.chain_id,
            "validator_epoch": manifest.genesis.validator_epoch,
            "validator_count": manifest.genesis.validators.len(),
            "protocol_commitment": hex(&manifest.genesis.protocol_commitment),
            "observed_signing_domain": hex(&plan.domain()),
            "founder_atoms": GENESIS_ALLOCATION_ATOMS.to_string(),
            "treasury_atoms": GENESIS_ALLOCATION_ATOMS.to_string(),
            "total_atoms": INITIAL_SUPPLY_ATOMS.to_string(),
            "required_approvals_total": plan.subjects().count(),
            "approval_written": false,
            "database_created": false,
            "node_started": false,
            "network_opened": false,
            "private_material_exported": false
        }),
        review_only_startup_fragment: None,
    })
}

fn initialize(args: &InitializeArgs) -> Result<Review, CtlError> {
    use novovm_node::native_pipeline::service::{initialize_persistent_state, ResidentConfig};
    let config = ResidentConfig::load(&args.config).map_err(|error| {
        CtlError::InvalidArgument(format!(
            "original offline initialization configuration: {error:#}"
        ))
    })?;
    let expected_library = parse_digest(&args.library_sha256)?;
    if file_digest(&config.library)? != expected_library {
        return Err(CtlError::InvalidArgument(
            "AOEM library SHA-256 mismatch before load".into(),
        ));
    }
    let initialized = initialize_persistent_state(config.clone()).map_err(|error| {
        CtlError::IntegrationFailed(format!("original offline initialization: {error:#}"))
    })?;
    if file_digest(&config.library)? != expected_library {
        return Err(CtlError::IntegrationFailed("AOEM library changed during offline initialization; preserve the created state for diagnosis".into()));
    }
    Ok(Review {
        metadata: json!({
            "schema_version": 3, "action": "initialize", "database": config.database,
            "chain_id": config.genesis.chain_id,
            "genesis_config_commitment": hex(&config.genesis.genesis_config_commitment),
            "protocol_commitment": hex(&config.genesis.protocol_commitment),
            "initial_state_root": hex(&initialized.initial_state_root),
            "aoem_library": config.library, "aoem_library_sha256": hex(&expected_library),
            "database_created": true, "initial_state_persisted": true,
            "original_owners_drained": true, "private_material_exported": false,
            "node_started": false, "service_started": false, "network_opened": false,
            "consensus_vote_signed": false, "state_published": false,
            "finality_verified": false
        }),
        review_only_startup_fragment: None,
    })
}

fn read_manifest(path: &Path) -> Result<UcaGenesisManifestV2, CtlError> {
    let bytes = read_bounded_document_v1(path, MAX_DOCUMENT_BYTES, "UCA genesis manifest")?;
    let manifest = UcaGenesisManifestV2::read_file(path)
        .map_err(|e| CtlError::InvalidArgument(format!("UCA genesis manifest: {e:#}")))?;
    let fields: BTreeMap<String, serde::de::IgnoredAny> = serde_json::from_slice(&bytes)
        .map_err(|e| CtlError::InvalidArgument(format!("UCA genesis manifest: {e}")))?;
    if !fields.contains_key("pages") {
        reject_ignored_grant_fields(&bytes, &manifest)?;
    }
    Ok(manifest)
}

fn approve(args: &ApproveArgs) -> Result<Review, CtlError> {
    let manifest = read_manifest(&args.manifest)?;
    let plan = manifest
        .prepare_approvals_for_version(approval_version(&manifest))
        .map_err(|error| {
            CtlError::InvalidArgument(format!("original signing domain: {error:#}"))
        })?;
    let domain = plan.domain();
    if parse_digest(&args.expected_domain)? != domain {
        return Err(CtlError::InvalidArgument(
            "manifest differs from independently reviewed signing domain; no auto-repin".into(),
        ));
    }
    let (subject, public_key) = plan.subjects().nth(args.approval_index).ok_or_else(|| {
        CtlError::InvalidArgument(
            "approval index is outside this manifest's ordered subjects".into(),
        )
    })?;
    let purpose = match subject {
        UcaGenesisApprovalSubjectV2::Identity(_) => PurposeV1::Identity,
        UcaGenesisApprovalSubjectV2::AssetManagement(_) => PurposeV1::AssetManagement,
        UcaGenesisApprovalSubjectV2::AssetRecovery(_) => {
            return Err(CtlError::InvalidArgument(
                "protected asset-recovery purpose is not supported; never substitute a management key".into(),
            ));
        }
    };
    if (args.recovery_stdin || args.recovery_file.is_some())
        && (purpose != PurposeV1::Identity || !founder::is_economic_genesis(&manifest))
    {
        return Err(CtlError::InvalidArgument(
            "recovery input is available only for the economic founder identity approval".into(),
        ));
    }
    // Fail before custody/signing if the caller selected an existing artifact.
    check_new_output(&args.output, "approval")?;
    let expected_library = parse_digest(&args.library_sha256)?;
    let library = args
        .library
        .canonicalize()
        .map_err(|error| CtlError::FileReadFailed(format!("explicit AOEM library: {error}")))?;
    if file_digest(&library)? != expected_library {
        return Err(CtlError::InvalidArgument(
            "AOEM library SHA-256 mismatch before load".into(),
        ));
    }
    let message = plan.signing_bytes(subject).map_err(|error| {
        CtlError::InvalidArgument(format!("original approval transcript: {error:#}"))
    })?;
    let signature = if let Some(path) = &args.key_file {
        let key = purpose_keys::read_mldsa_material(path, purpose, manifest.genesis.chain_id)
            .map_err(|error| {
                CtlError::IntegrationFailed(format!("protected approval purpose key: {error:#}"))
            })?;
        if key.public_key != public_key {
            return Err(CtlError::InvalidArgument(
                "protected key does not match the selected manifest approval subject".into(),
            ));
        }
        let runtime =
            AoemExecFacade::open(&library, AoemExecOpenOptions::default()).map_err(|error| {
                CtlError::IntegrationFailed(format!("original AOEM loader: {error:#}"))
            })?;
        runtime
            .mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)
            .and_then(|signer| {
                signer.sign(
                    &key.public_key,
                    &key.expanded_secret_key,
                    &message,
                    plan.signing_context(),
                )
            })
            .map_err(|error| {
                CtlError::IntegrationFailed(format!("original approval signing: {error}"))
            })?
    } else {
        founder::sign_recovered_identity(
            &library,
            args.recovery_file.as_deref(),
            public_key,
            &message,
            plan.signing_context(),
        )?
    };
    if file_digest(&library)? != expected_library {
        return Err(CtlError::IntegrationFailed(
            "AOEM library changed during approval signing".into(),
        ));
    }
    let approvals = [UcaGenesisApprovalV2 {
        subject: subject.clone(),
        signature,
    }];
    let bytes = serde_json::to_vec(&approvals)
        .map_err(|error| CtlError::FileWriteFailed(format!("public approval encoding: {error}")))?;
    write_new_output(&args.output, &bytes, "approval")?;
    Ok(Review {
        metadata: json!({
            "schema_version": 3, "action": "approve",
            "source": "novovm-node/UcaGenesisManifestV2",
            "signing_algorithm": "ML-DSA-65", "approval_index": args.approval_index,
            "subject": subject, "observed_signing_domain": hex(&domain),
            "expected_domain_verified": true, "approval_written": true,
            "output": args.output, "aoem_library": library,
            "aoem_library_sha256": hex(&expected_library),
            "custody_accessed": true, "private_material_exported": false,
            "identity_and_asset_approvals_verified": false,
            "operator_launch_authorized": false, "existing_uca_authority_verified": false,
            "database_created": false, "activation_ready": false, "state_published": false,
            "whole_node_post_quantum_qualified": false
        }),
        review_only_startup_fragment: None,
    })
}

fn check_new_output(path: &Path, kind: &str) -> Result<(), CtlError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(CtlError::InvalidArgument(format!(
            "{kind} output already exists; refusing overwrite"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CtlError::FileReadFailed(format!(
            "public {kind} output: {error}"
        ))),
    }
}

fn write_new_output(path: &Path, bytes: &[u8], kind: &str) -> Result<(), CtlError> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let failure = |error| CtlError::FileWriteFailed(format!("public {kind} output: {error}"));
    let mut output = tempfile::NamedTempFile::new_in(directory).map_err(failure)?;
    output
        .write_all(bytes)
        .and_then(|()| output.as_file().sync_all())
        .map_err(failure)?;
    output
        .persist_noclobber(path)
        .map_err(|error| failure(error.error))?;
    Ok(())
}

fn read_issuance(
    file: &Path,
) -> Result<novovm_node::native_pipeline::service::config::uca_genesis::GenesisIssuance, CtlError> {
    let bytes = read_bounded_document_v1(file, MAX_DOCUMENT_BYTES, "B2 genesis issuance")?;
    serde_json::from_slice(&bytes)
        .map_err(|e| CtlError::InvalidArgument(format!("invalid B2 issuance: {e}")))
}

fn verify(
    args: &VerifyArgs,
    manifest: &UcaGenesisManifestV2,
    domain: [u8; 32],
    report: &mut Review,
) -> Result<(), CtlError> {
    if parse_digest(&args.expected_domain)? != domain {
        return Err(CtlError::InvalidArgument(
            "manifest differs from independently reviewed signing domain; no auto-repin".into(),
        ));
    }
    #[cfg(not(feature = "iroh-transport"))]
    if args.discovery_input.is_some() || args.discovery_output.is_some() {
        return Err(CtlError::InvalidArgument(
            "discovery profile output requires the NOVONET carrier feature".into(),
        ));
    }
    let expected_library = parse_digest(&args.library_sha256)?;
    let approvals =
        UcaInitializationConfigV2::read_approvals_file(&args.approvals).map_err(|error| {
            CtlError::InvalidArgument(format!("identity and asset approvals: {error:#}"))
        })?;
    let library = args
        .library
        .canonicalize()
        .map_err(|error| CtlError::FileReadFailed(format!("explicit AOEM library: {error}")))?;
    if file_digest(&library)? != expected_library {
        return Err(CtlError::InvalidArgument(
            "AOEM library SHA-256 mismatch before load".into(),
        ));
    }
    let runtime = AoemExecFacade::open(&library, AoemExecOpenOptions::default())
        .map_err(|error| CtlError::IntegrationFailed(format!("original AOEM loader: {error:#}")))?;
    // Original compiler verifies independent identity/asset purpose signatures,
    // policy, initial effects and root. No second encoding/tree implementation.
    let issuance = args
        .private_issuance
        .as_deref()
        .map(read_issuance)
        .transpose()?;
    if (approval_version(manifest) == 4) != issuance.is_some() {
        return Err(CtlError::InvalidArgument(
            "B2 genesis requires --private-issuance exclusively".into(),
        ));
    }
    let compile = || match issuance.as_ref() {
        Some(issue) => manifest.compile_b2(&runtime, domain, &approvals, issue),
        None => {
            manifest.compile_for_version(approval_version(manifest), &runtime, domain, &approvals)
        }
    };
    #[cfg(feature = "consensus-qualification")]
    let result = if approval_version(&manifest) == 3 {
        manifest.verify_identity_only(&runtime, domain, &approvals)
    } else {
        compile()
    };
    #[cfg(not(feature = "consensus-qualification"))]
    let result = compile();
    let verified = result.map_err(|error| {
        CtlError::IntegrationFailed(format!("original genesis compiler: {error:#}"))
    })?;
    if file_digest(&library)? != expected_library {
        return Err(CtlError::IntegrationFailed(
            "AOEM library changed during review".into(),
        ));
    }
    let material = UcaInitializationConfigV2 {
        issuance,
        version: approval_version(&manifest),
        pages: vec![],
        identities: manifest.identities.clone(),
        accounts: manifest.accounts.clone(),
        approvals,
        expected_signing_domain: verified.signing_domain(),
        expected_initial_root: verified.state().root(),
        expected_final_commitment: verified.final_commitment(),
    };
    let mut genesis = manifest.genesis.clone();
    genesis.genesis_config_commitment = domain;
    material.validate_manifest(&genesis).map_err(|error| {
        CtlError::IntegrationFailed(format!("original startup fragment validation: {error:#}"))
    })?;
    report.metadata["action"] = json!("verify-approvals");
    if approval_version(&manifest) == 3 {
        report.metadata["identity_only_qualification_verified"] = json!(true);
    } else {
        report.metadata["identity_and_asset_approvals_verified"] = json!(true);
    }
    report.metadata["expected_domain_verified"] = json!(true);
    report.metadata["aoem_library"] = json!(library);
    report.metadata["aoem_library_sha256"] = json!(hex(&expected_library));
    report.metadata["observed_initial_root"] = json!(hex(&verified.state().root()));
    report.metadata["observed_final_commitment"] = json!(hex(&verified.final_commitment()));
    #[cfg(feature = "consensus-qualification")]
    if material.version == 4
        && (genesis.chain_id != novovm_protocol::nov_network::CHAIN_ID
            || novovm_protocol::nov_network::ISOLATED_V4)
    {
        let [validators, transport, economy] = manifest
            .v4_commitments(&material)
            .map_err(|error| CtlError::IntegrationFailed(format!("V4 commitments: {error:#}")))?;
        report.metadata["isolated_v4_build"] = json!({
            "NOVOVM_ISOLATED_V4_CHAIN": genesis.chain_id.to_string(),
            "NOVOVM_ISOLATED_V4_GENESIS": hex(&domain),
            "NOVOVM_ISOLATED_V4_INITIAL_ROOT": hex(&verified.state().root()),
            "NOVOVM_ISOLATED_V4_FINAL_COMMITMENT": hex(&verified.final_commitment()),
            "NOVOVM_ISOLATED_V4_VALIDATOR_SET": hex(&validators),
            "NOVOVM_ISOLATED_V4_TRANSPORT_BINDINGS": hex(&transport),
            "NOVOVM_ISOLATED_V4_ECONOMY": hex(&economy),
        });
    }
    // Derived output still requires independent operator review. It is not a
    // complete service configuration or authority to install a chain.
    let material = if let Some(directory) = &args.initialization_pages_dir {
        material
            .write_pages_with_genesis(&mut genesis, directory, 64)
            .map_err(|error| {
                CtlError::FileWriteFailed(format!("public initialization pages: {error:#}"))
            })?
    } else {
        material
    };
    #[cfg(feature = "iroh-transport")]
    if let (Some(input), Some(output)) = (&args.discovery_input, &args.discovery_output) {
        use novovm_node::native_pipeline::service::network::write_economic_genesis_discovery_profile;
        let sha256 =
            write_economic_genesis_discovery_profile(manifest, &verified, &runtime, input, output)
                .map_err(|error| {
                    CtlError::IntegrationFailed(format!("installed discovery: {error:#}"))
                })?;
        report.metadata["installed_discovery"] = json!({
            "path": output,
            "sha256": hex(&sha256),
            "trusted_height": 0
        });
    }
    report.review_only_startup_fragment = Some(StartupFragment {
        genesis,
        uca_initialization: material,
    });
    Ok(())
}

fn reject_ignored_grant_fields(
    bytes: &[u8],
    manifest: &UcaGenesisManifestV2,
) -> Result<(), CtlError> {
    // Other original manifest records deny unknown fields. The shared grant
    // serves compatibility callers too, so tighten only this operator input.
    // Discover names from its Serialize implementation, not a second schema.
    // IgnoredAny skips numbers; money never passes through Value / f64.
    type Fields = BTreeMap<String, serde::de::IgnoredAny>;
    #[derive(Deserialize)]
    struct Entry {
        grant: Fields,
    }
    #[derive(Deserialize)]
    struct Account {
        grants: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Shape {
        accounts: Vec<Account>,
    }
    let invalid = |e| CtlError::InvalidArgument(format!("manifest grant fields: {e}"));
    let shape: Shape = serde_json::from_slice(bytes).map_err(invalid)?;
    for (input, account) in shape.accounts.iter().zip(&manifest.accounts) {
        for (entry, original) in input.grants.iter().zip(&account.grants) {
            let canonical = serde_json::to_vec(&original.grant).map_err(invalid)?;
            let expected: Fields = serde_json::from_slice(&canonical).map_err(invalid)?;
            if entry.grant.keys().ne(expected.keys()) {
                return Err(CtlError::InvalidArgument(
                    "unknown UCA grant field is not signed by the original contract".into(),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn parse_digest(value: &str) -> Result<[u8; 32], CtlError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(CtlError::InvalidArgument(
            "digest must be 64 lowercase hex characters".into(),
        ));
    }
    let mut result = [0; 32];
    for (i, byte) in result.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16)
            .map_err(|error| CtlError::InvalidArgument(error.to_string()))?;
    }
    Ok(result)
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[usize::from(byte >> 4)] as char);
        result.push(DIGITS[usize::from(byte & 15)] as char);
    }
    result
}

pub(super) fn file_digest(path: &Path) -> Result<[u8; 32], CtlError> {
    let failed = |error| CtlError::FileReadFailed(format!("AOEM hash {}: {error}", path.display()));
    let mut file = File::open(path).map_err(failed)?;
    if !file.metadata().map_err(failed)?.is_file() {
        return Err(CtlError::InvalidArgument(
            "AOEM library must be a regular file".into(),
        ));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).map_err(failed)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().into())
}
