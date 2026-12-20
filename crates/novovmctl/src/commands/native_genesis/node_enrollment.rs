use super::{check_new_output, hex, read_bounded_document_v1, write_new_output, Review};
use crate::{cli::native_genesis::NodeEnrollmentArgs, error::CtlError};
use novovm_node::native_pipeline::service::network::{
    InstalledUcaAuthority, NativeNodeEnrollmentCustody, NativeNodeEnrollmentMode,
};
use novovm_protocol::native_economics::{SignedEnrollmentSponsorV1, MAX_ECONOMIC_ENROLLMENT_BYTES};
use serde_json::json;
use sha2::{Digest, Sha256};

pub(super) fn run(args: &NodeEnrollmentArgs) -> Result<Review, CtlError> {
    let mode = if let Some(path) = &args.output {
        check_new_output(path, "node enrollment")?;
        let sponsor = args
            .signed_sponsor
            .as_ref()
            .map(|path| {
                let bytes = read_bounded_document_v1(
                    path,
                    5 * MAX_ECONOMIC_ENROLLMENT_BYTES,
                    "signed enrollment sponsor",
                )?;
                serde_json::from_slice::<SignedEnrollmentSponsorV1>(&bytes).map_err(|e| {
                    CtlError::InvalidArgument(format!("signed enrollment sponsor: {e}"))
                })
            })
            .transpose()?;
        NativeNodeEnrollmentMode::Sign(sponsor)
    } else {
        NativeNodeEnrollmentMode::Review
    };
    let authority = match &args.state_dir {
        Some(state) => {
            InstalledUcaAuthority::open_with_state_dir(&args.profile, &args.profile_sha256, state)
        }
        None => InstalledUcaAuthority::open(&args.profile, &args.profile_sha256),
    }
    .map_err(|error| CtlError::IntegrationFailed(format!("installed UCA authority: {error:#}")))?;
    let mut result = authority
        .prepare_native_node_enrollment(
            NativeNodeEnrollmentCustody {
                identity: &args.identity_key_file,
                device: &args.device_key_file,
                receiving: &args.receiving_key_file,
            },
            super::parse_digest(&args.treasury_account)?,
            args.valid_from_height,
            mode,
        )
        .map_err(|error| CtlError::IntegrationFailed(format!("node enrollment: {error:#}")))?;
    let signed_hash = if let (Some(output), Some(bytes)) = (&args.output, result.signed.take()) {
        write_new_output(output, &bytes, "node enrollment")?;
        Some(hex(&Sha256::digest(bytes)))
    } else {
        None
    };
    Ok(Review {
        metadata: json!({
            "action": "node-enrollment", "enrollment": result,
            "signed_enrollment_sha256": signed_hash,
            "output": args.output, "submitted": false, "private_material_exported": false,
        }),
        review_only_startup_fragment: None,
    })
}

#[cfg(windows)]
pub(super) fn verify_reward(
    args: &crate::cli::native_genesis::VerifyFirstRewardArgs,
) -> Result<Review, CtlError> {
    // The native verifier uses large proof frames. Windows' main-thread
    // stack does not use RUST_MIN_STACK. Match the node RPC worker instead.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("nov-reward-verify".into())
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, || verify_reward_inner(args))
            .map_err(|e| CtlError::IntegrationFailed(format!("reward verifier startup: {e}")))?
            .join()
            .map_err(|_| {
                CtlError::IntegrationFailed("reward verifier exited unexpectedly".into())
            })?
    })
}

#[cfg(windows)]
fn verify_reward_inner(
    args: &crate::cli::native_genesis::VerifyFirstRewardArgs,
) -> Result<Review, CtlError> {
    use novovm_exec::windows_custody::{unprotect, MAX_PROTECTED_BYTES};
    use novovm_protocol::native_economics::reward::packet;
    use novovm_relay::windows_owner_files::read_bounded;

    let request_pin = super::parse_digest(&args.request_sha256)?;
    let packet_pin = super::parse_digest(&args.packet_sha256)?;
    let request = read_bounded(&args.reviewed_request, MAX_ECONOMIC_ENROLLMENT_BYTES)
        .map_err(|_| CtlError::FileReadFailed("reviewed enrollment unavailable".into()))?;
    let sealed = read_bounded(&args.sealed_reward, MAX_PROTECTED_BYTES)
        .map_err(|_| CtlError::FileReadFailed("sealed enrollment unavailable".into()))?;
    let raw = unprotect(&sealed)
        .map_err(|_| CtlError::IntegrationFailed("cannot reopen protected reward".into()))?;
    if raw.len() > packet::MAX_PACKET
        || <[u8; 32]>::from(Sha256::digest(&request)) != request_pin
        || <[u8; 32]>::from(Sha256::digest(&*raw)) != packet_pin
    {
        return Err(CtlError::InvalidArgument(
            "reviewed enrollment or reward digest differs".into(),
        ));
    }
    let authority = InstalledUcaAuthority::open_with_state_dir(
        &args.profile,
        &args.profile_sha256,
        &args.state_dir,
    )
    .map_err(|e| CtlError::IntegrationFailed(format!("installed UCA authority: {e:#}")))?;
    authority
        .verify_first_reward_envelope(&request, &raw)
        .map_err(|e| CtlError::IntegrationFailed(format!("first reward verification: {e:#}")))?;
    let verified = packet::decode(&raw)
        .map_err(|_| CtlError::IntegrationFailed("invalid reward packet".into()))?;
    Ok(Review {
        metadata: json!({
            "action": "verify-first-reward",
            "parent_state_root": format!("0x{}", hex(&verified.context.parent)),
            "request_sha256": hex(&request_pin),
            "packet_sha256": hex(&packet_pin),
            "submitted": false, "issued": false, "private_material_exported": false,
        }),
        review_only_startup_fragment: None,
    })
}
