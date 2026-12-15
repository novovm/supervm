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
