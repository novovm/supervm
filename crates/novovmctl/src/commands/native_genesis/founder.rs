//! Offline founder custody using the shared UCA recovery format and AOEM signer.
use super::{
    check_new_output, file_digest, hex, parse_digest, read_manifest, write_new_output, Review,
};
use crate::{
    cli::native_genesis::{
        FounderCreateArgs, FounderEnrollmentArgs, FounderPublicArgs, FounderRuntimeArgs,
    },
    error::CtlError,
};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_aoem_crypto::UcaRecoveryPhraseV1;
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, Mldsa65RecoverySession},
    uca_registration::registration_identity_from_key_ref,
    AoemExecFacade, AoemExecOpenOptions,
};
use novovm_node::native_pipeline::service::config::{
    is_economic_genesis_protocol, phone_recovery_genesis_protocol_commitment,
    uca_genesis::{UcaGenesisManifestV2, UcaInitializationConfigV2},
};
use novovm_protocol::{
    native_economics::{SignedEconomicEnrollmentV1, ENROLLMENT_RECEIVING_CONTEXT},
    native_query::{AccountId, UcaIdentityIdV1},
    uca_application::{ApplicationGrantSelectorV1, APPLICATION_GRANT_NO_EXPIRY},
    uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_registration::UcaRegistrationIntentV1,
};
use novovm_relay::purpose_keys::{self, PurposeV1};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

use CtlError::{IntegrationFailed, InvalidArgument};

pub(super) fn is_economic_genesis(manifest: &UcaGenesisManifestV2) -> bool {
    is_economic_genesis_protocol(manifest.genesis.protocol_commitment)
}

fn read_recovery_seed(path: Option<&Path>) -> Result<Zeroizing<[u8; 32]>, CtlError> {
    let bytes = match path {
        Some(path) => purpose_keys::read_founder_recovery(path)
            .map_err(|error| IntegrationFailed(format!("founder recovery custody: {error:#}")))?,
        None => read_recovery_stdin()?,
    };
    let words = std::str::from_utf8(&bytes)
        .map_err(|_| InvalidArgument("malformed local recovery input".into()))?;
    UcaRecoveryPhraseV1::parse(words.trim_ascii())
        .and_then(|phrase| phrase.derive_mldsa65_seed())
        .map_err(|_| InvalidArgument("invalid local UCA recovery phrase".into()))
}

fn read_recovery_stdin() -> Result<Zeroizing<Vec<u8>>, CtlError> {
    const MAX_LOCAL_INPUT: usize = 1024;
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(InvalidArgument(
            "provide the local recovery phrase through protected non-interactive stdin".into(),
        ));
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_LOCAL_INPUT + 1));
    stdin
        .lock()
        .take((MAX_LOCAL_INPUT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| CtlError::FileReadFailed("reading local recovery input failed".into()))?;
    if bytes.len() > MAX_LOCAL_INPUT {
        return Err(InvalidArgument("malformed local recovery input".into()));
    }
    Ok(bytes)
}

fn recovery_session(runtime: &AoemExecFacade) -> Result<Mldsa65RecoverySession, CtlError> {
    runtime
        .mldsa65_recovery_session()
        .map_err(|error| IntegrationFailed(format!("AOEM UCA recovery: {error:#}")))
}

fn sign_root(
    recovery: &mut Mldsa65RecoverySession,
    seed: &[u8; 32],
    expected_key: &[u8],
    message: &[u8],
    context: &[u8],
) -> Result<Vec<u8>, CtlError> {
    let actual = recovery
        .public_key(seed)
        .map_err(|error| IntegrationFailed(format!("AOEM UCA recovery public key: {error:#}")))?;
    if actual != expected_key {
        return Err(InvalidArgument(
            "recovered UCA root differs from the approved genesis".into(),
        ));
    }
    recovery
        .sign(seed, expected_key, message, context)
        .map_err(|error| IntegrationFailed(format!("original recovered UCA signature: {error:#}")))
}

pub(super) fn sign_recovered_identity(
    library: &Path,
    recovery_file: Option<&Path>,
    expected_key: &[u8],
    message: &[u8],
    context: &[u8],
) -> Result<Vec<u8>, CtlError> {
    let runtime = AoemExecFacade::open(library, AoemExecOpenOptions::default())
        .map_err(|error| IntegrationFailed(format!("original AOEM loader: {error:#}")))?;
    let mut recovery = recovery_session(&runtime)?;
    let seed = read_recovery_seed(recovery_file)?;
    sign_root(&mut recovery, &seed, expected_key, message, context)
}

fn open_runtime(
    args: &FounderRuntimeArgs,
) -> Result<(PathBuf, [u8; 32], AoemExecFacade), CtlError> {
    let digest = parse_digest(&args.library_sha256)?;
    let library = args
        .library
        .canonicalize()
        .map_err(|error| CtlError::FileReadFailed(format!("explicit AOEM library: {error}")))?;
    if file_digest(&library)? != digest {
        return Err(InvalidArgument(
            "AOEM library SHA-256 mismatch before load".into(),
        ));
    }
    let runtime = AoemExecFacade::open(&library, AoemExecOpenOptions::default())
        .map_err(|error| IntegrationFailed(format!("original AOEM loader: {error:#}")))?;
    Ok((library, digest, runtime))
}

fn derive_public_key(
    library: &Path,
    digest: [u8; 32],
    runtime: &AoemExecFacade,
    seed: &[u8; 32],
) -> Result<Vec<u8>, CtlError> {
    let key = recovery_session(runtime)?
        .public_key(seed)
        .map_err(|error| IntegrationFailed(format!("AOEM UCA recovery public key: {error:#}")))?;
    if file_digest(library)? != digest {
        return Err(IntegrationFailed(
            "AOEM library changed while recovering the public key".into(),
        ));
    }
    Ok(key)
}

fn public_report(action: &str, digest: [u8; 32], key: Vec<u8>) -> Review {
    let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key);
    Review {
        metadata: json!({
            "action": action, "identity_public_key": key,
            "genesis_identity": registration_identity_from_key_ref(&reference),
            "aoem_library_sha256": hex(&digest), "private_material_exported": false
        }),
        review_only_startup_fragment: None,
    }
}

pub(super) fn create(args: &FounderCreateArgs) -> Result<Review, CtlError> {
    let (library, digest, runtime) = open_runtime(&args.runtime)?;
    let phrase = UcaRecoveryPhraseV1::generate()
        .map_err(|_| IntegrationFailed("UCA recovery phrase generation failed".into()))?;
    let seed = phrase
        .derive_mldsa65_seed()
        .map_err(|_| IntegrationFailed("UCA recovery seed derivation failed".into()))?;
    let key = derive_public_key(&library, digest, &runtime, &seed)?;
    let mut words = Zeroizing::new(String::with_capacity(24 * 9));
    for word in phrase.words() {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
    }
    purpose_keys::create_founder_recovery(&args.recovery_file, words.as_bytes())
        .map_err(|error| IntegrationFailed(format!("founder recovery custody: {error:#}")))?;
    Ok(public_report("founder-create", digest, key))
}

pub(super) fn public(args: &FounderPublicArgs) -> Result<Review, CtlError> {
    let (library, digest, runtime) = open_runtime(&args.runtime)?;
    let seed = read_recovery_seed(args.recovery_file.as_deref())?;
    let key = derive_public_key(&library, digest, &runtime, &seed)?;
    Ok(public_report("founder-public", digest, key))
}

pub(super) fn sign_enrollment(args: &FounderEnrollmentArgs) -> Result<Review, CtlError> {
    let manifest = read_manifest(&args.manifest)?;
    let domain = manifest
        .signing_domain_for_version(super::approval_version(&manifest))
        .map_err(|error| {
            InvalidArgument(format!(
                "original economic genesis signing domain: {error:#}"
            ))
        })?;
    if !is_economic_genesis(&manifest) || parse_digest(&args.expected_domain)? != domain {
        return Err(InvalidArgument(
            "founder enrollment requires the reviewed economic genesis domain".into(),
        ));
    }
    check_new_output(&args.output, "founder enrollment")?;
    let (library, digest, runtime) = open_runtime(&args.founder.runtime)?;
    let approvals = UcaInitializationConfigV2::read_approvals_file(&args.approvals)
        .map_err(|error| InvalidArgument(format!("founder genesis approvals: {error:#}")))?;
    let issuance = super::read_issuance(&args.private_issuance)?;
    let approved = manifest
        .compile_b2(&runtime, domain, &approvals, &issuance)
        .map_err(|error| {
            IntegrationFailed(format!("original economic genesis approvals: {error:#}"))
        })?;
    if approved.state().root() != parse_digest(&args.expected_initial_root)? {
        return Err(InvalidArgument(
            "H0 root differs from the reviewed issuance".into(),
        ));
    }
    let [root] = manifest.identities.as_slice() else {
        return Err(InvalidArgument(
            "expected one approved founder identity".into(),
        ));
    };
    let [asset] = manifest.accounts.as_slice() else {
        return Err(InvalidArgument(
            "expected one approved founder receiving account".into(),
        ));
    };
    let asset_bytes = asset.asset_account.as_slice();
    let receiving_account = if let Ok(account) = asset_bytes.try_into() {
        AccountId::Bytes20(account)
    } else {
        AccountId::Bytes32(
            asset_bytes
                .try_into()
                .map_err(|_| InvalidArgument("invalid founder receiving account".into()))?,
        )
    };
    let treasury = manifest
        .genesis
        .economic_treasury_account()
        .map_err(|error| InvalidArgument(format!("economic genesis treasury: {error:#}")))?
        .ok_or_else(|| InvalidArgument("missing economic genesis treasury".into()))?;
    let chain = manifest.genesis.chain_id;
    let device = manifest
        .founder_transport_public_key()
        .map_err(|e| InvalidArgument(format!("approved founder transport: {e:#}")))?
        .ok_or_else(|| InvalidArgument("missing approved transport".into()))?;
    if manifest.genesis.protocol_commitment != phone_recovery_genesis_protocol_commitment()
        || device == asset.management_public_key
        || device == root.identity_public_key
        || asset.management_public_key == root.identity_public_key
    {
        return Err(InvalidArgument(
            "expected distinct approved V14 founder roles".into(),
        ));
    }
    let reference =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root.identity_public_key);
    let identity = UcaIdentityIdV1::new(&root.uca_id)
        .map_err(|error| InvalidArgument(format!("approved founder identity: {error}")))?;
    let scope =
        ApplicationGrantSelectorV1::novonet_self_device(chain, domain, identity.clone(), device);
    let mut first = SignedUcaFirstEnrollmentV1 {
        intent: UcaFirstEnrollmentIntentV1 {
            registration: UcaRegistrationIntentV1 {
                chain_id: chain,
                genesis: domain,
                identity,
                primary_key_ref: reference
                    .as_slice()
                    .try_into()
                    .map_err(|_| InvalidArgument("invalid founder root key reference".into()))?,
                valid_from_height: 1,
                valid_until_height: 2,
            },
            device_scope: scope,
            expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
        },
        root_public_key: root.identity_public_key.clone(),
        device_public_key: device.to_vec(),
        root_signature: Vec::new(),
        device_signature: Vec::new(),
    };
    let enrollment_error =
        |error| IntegrationFailed(format!("original founder enrollment: {error}"));
    let binding = SignedEconomicEnrollmentV1::binding(
        &first,
        &asset.management_public_key,
        Some(receiving_account),
    )
    .map_err(enrollment_error)?;
    let message = SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, treasury)
        .map_err(enrollment_error)?;
    let signer = runtime
        .mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)
        .map_err(|error| IntegrationFailed(format!("founder signer: {error:#}")))?;
    // Both owners independently reconstruct the same protocol transcript from
    // approved H0. Neither accepts arbitrary signing bytes from the other.
    first.device_signature = match (&args.device_key_file, &args.device_signature) {
        (Some(path), None) => {
            let key = purpose_keys::read_mldsa_material(path, PurposeV1::Transport, chain)
                .map_err(|e| IntegrationFailed(format!("founder device custody: {e:#}")))?;
            if key.public_key != device {
                return Err(InvalidArgument("transport differs from approved H0".into()));
            }
            signer
                .sign(
                    device,
                    &key.expanded_secret_key,
                    &message,
                    FIRST_ENROLLMENT_DEVICE_CONTEXT,
                )
                .map_err(|e| IntegrationFailed(format!("founder device signature: {e:#}")))?
        }
        (None, Some(path)) if !args.device_only => {
            super::read_bounded_document_v1(path, 3309, "H1 device signature")?
        }
        _ => {
            return Err(InvalidArgument(
                "expected exactly one H1 device signature source".into(),
            ))
        }
    };
    runtime
        .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)
        .map_err(|e| IntegrationFailed(format!("H1 device verifier: {e:#}")))?
        .verify(
            device,
            &message,
            FIRST_ENROLLMENT_DEVICE_CONTEXT,
            &first.device_signature,
        )
        .map_err(|e| IntegrationFailed(format!("invalid H1 device signature: {e:#}")))?;
    if args.device_only {
        if file_digest(&library)? != digest {
            return Err(IntegrationFailed(
                "AOEM library changed during device signing".into(),
            ));
        }
        write_new_output(&args.output, &first.device_signature, "H1 device signature")?;
        return Ok(Review {
            metadata: json!({"action":"founder-device-signature","chain_id":chain,
                "genesis_config_commitment":hex(&domain),"initial_state_root":hex(&approved.state().root()),
                "device_signature_sha256":hex(&Sha256::digest(&first.device_signature)),
                "published":false,"submitted":false,"private_material_exported":false}),
            review_only_startup_fragment: None,
        });
    }
    let receiving = purpose_keys::read_mldsa_material(
        args.receiving_key_file
            .as_deref()
            .ok_or_else(|| InvalidArgument("missing founder receiving key".into()))?,
        PurposeV1::AssetManagement,
        chain,
    )
    .map_err(|e| IntegrationFailed(format!("founder receiving custody: {e:#}")))?;
    if receiving.public_key != asset.management_public_key {
        return Err(InvalidArgument("wrong founder receiving key".into()));
    }
    let mut recovery = recovery_session(&runtime)?;
    let seed = read_recovery_seed(args.founder.recovery_file.as_deref())?;
    first.root_signature = sign_root(
        &mut recovery,
        &seed,
        &root.identity_public_key,
        &message,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    )?;
    drop(seed);
    let receiving_signature = signer
        .sign(
            &receiving.public_key,
            &receiving.expanded_secret_key,
            &binding.signing_bytes().map_err(enrollment_error)?,
            ENROLLMENT_RECEIVING_CONTEXT,
        )
        .map_err(|error| IntegrationFailed(format!("founder receiving signature: {error:#}")))?;
    let enrollment = SignedEconomicEnrollmentV1 {
        first_enrollment: first.encode().map_err(|error| {
            IntegrationFailed(format!("original founder first enrollment: {error}"))
        })?,
        treasury_account: treasury,
        founder_asset_account: Some(receiving_account),
        receiving_public_key: receiving.public_key,
        receiving_signature,
        sponsor: None,
    };
    runtime
        .verify_paid_first_enrollment(&enrollment, chain, domain, 1)
        .map_err(|error| {
            IntegrationFailed(format!(
                "original founder enrollment verification: {error:#}"
            ))
        })?;
    let bytes = enrollment.encode().map_err(enrollment_error)?;
    if file_digest(&library)? != digest {
        return Err(IntegrationFailed(
            "AOEM library changed during founder signing".into(),
        ));
    }
    write_new_output(&args.output, &bytes, "founder enrollment")?;
    Ok(Review {
        metadata: json!({
            "action": "founder-enrollment", "chain_id": chain,
            "genesis_config_commitment": hex(&domain),
            "initial_state_root": hex(&approved.state().root()),
            "required_height": 1, "enrollment_sha256": hex(&Sha256::digest(&bytes)),
            "aoem_library_sha256": hex(&digest), "output": args.output,
            "submitted": false, "network_opened": false, "private_material_exported": false
        }),
        review_only_startup_fragment: None,
    })
}
