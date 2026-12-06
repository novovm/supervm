//! Verify registration archive content without creating a signature capability.
use super::*;
use crate::native_pipeline::business::uca_registration as business;
use novovm_protocol::{
    uca_enrollment::{is_first_enrollment, SignedUcaFirstEnrollmentV1},
    uca_number::UcaOriginV1,
    uca_registration::{RegistrationCommand, SignedUcaRegistrationV1},
};

pub(super) fn is_profile(context: &BatchContext) -> bool {
    business::is_profile(context)
}

pub(super) fn validate_receipts(plan: &BatchPlan, receipts: &[Vec<u8>]) -> Result<()> {
    if business::supports_origin_registration(plan.context()) {
        return validate_origin_receipts(plan, receipts);
    }
    ensure!(
        plan.transaction_count() == 1 && receipts.len() == 1,
        "registration archive must contain one command and receipt"
    );
    let (signed, command) =
        SignedUcaRegistrationV1::decode_command(plan.canonical_transaction(0)?.as_ref())?;
    let context = plan.context();
    let message = novovm_exec::uca_registration::registration_command_transcript(
        command,
        &signed,
        context.chain_id,
        context.genesis_config_commitment,
        context.height,
    )?;
    let digest = Sha256::digest(message).into();
    let mut expected = if business::supports_numbered_registration(context) {
        ensure!(
            command != RegistrationCommand::ClaimOrigin && receipts[0].len() == 45,
            "noncanonical numbered registration receipt"
        );
        let number = u64::from_be_bytes(receipts[0][37..45].try_into()?);
        ensure!(
            receipts[0] == business::numbered_receipt(digest, number),
            "numbered registration receipt does not match signed command"
        );
        business::numbered_declarations(&signed.intent, command, number)?
    } else {
        ensure!(
            command == novovm_protocol::uca_registration::RegistrationCommand::Register
                && receipts[0] == business::receipt(digest),
            "registration receipt does not match the command"
        );
        business::registration_declarations(&signed.intent)?
    };
    validate_access(plan, &mut expected)
}

fn validate_origin_receipts(plan: &BatchPlan, receipts: &[Vec<u8>]) -> Result<()> {
    ensure!(
        !receipts.is_empty() && plan.transaction_count() == receipts.len(),
        "origin archive command/receipt count mismatch"
    );
    let context = plan.context();
    let mut unique = business::origin_batch::UniqueOrigins::default();
    let mut expected = Vec::new();
    for (index, actual) in receipts.iter().enumerate() {
        let raw = plan.canonical_transaction(index)?;
        if is_first_enrollment(&raw) {
            ensure!(
                business::supports_first_enrollment(context),
                "first enrollment rules are not active"
            );
            let signed = SignedUcaFirstEnrollmentV1::decode(&raw)?;
            let origin = UcaOriginV1 {
                height: context.height,
                index: u32::try_from(index)?,
            };
            let transcript = novovm_exec::uca_enrollment::first_enrollment_transcript(
                &signed,
                context.chain_id,
                context.genesis_config_commitment,
                context.height,
            )?;
            unique.insert(&signed.intent.registration, origin)?;
            ensure!(
                *actual
                    == business::origin_batch::first_enrollment_receipt(
                        Sha256::digest(&raw).into(),
                        Sha256::digest(transcript).into(),
                        signed.intent.device_scope.grant_id()?,
                        origin
                    ),
                "receipt does not bind the exact first enrollment command and its scope"
            );
            expected.extend(business::origin_batch::first_enrollment_declarations(
                &signed.intent,
                origin,
            )?);
            continue;
        }
        let (signed, command) = SignedUcaRegistrationV1::decode_command(&raw)?;
        let origin = match command {
            RegistrationCommand::Register => {
                ensure!(
                    !business::supports_first_enrollment(context),
                    "standalone registration is disabled under first enrollment rules"
                );
                UcaOriginV1 {
                    height: context.height,
                    index: u32::try_from(index)?,
                }
            }
            RegistrationCommand::ClaimOrigin => {
                let origin = signed
                    .origin_claim
                    .as_ref()
                    .context("origin claim evidence missing")?
                    .origin();
                ensure!(
                    origin.height <= context.parent_height,
                    "claim cannot use a new registration position"
                );
                origin
            }
            RegistrationCommand::ClaimNumber => {
                anyhow::bail!("V8 cannot issue sequential UCA numbers")
            }
        };
        unique.insert(&signed.intent, origin)?;
        let transcript = novovm_exec::uca_registration::registration_command_transcript(
            command,
            &signed,
            context.chain_id,
            context.genesis_config_commitment,
            context.height,
        )?;
        ensure!(
            *actual == business::origin_batch::receipt(Sha256::digest(transcript).into(), origin),
            "receipt does not bind the original authorization position and command"
        );
        expected.extend(business::origin_batch::row_declarations(
            &signed.intent,
            command,
            origin,
        )?);
    }
    validate_access(plan, &mut expected)
}

fn validate_access(
    plan: &BatchPlan,
    expected: &mut [crate::native_pipeline::state::frontier::DeclaredAccess],
) -> Result<()> {
    expected.sort_by(|a, b| a.key.cmp(&b.key));
    ensure!(
        expected.len() == plan.declared_access().len()
            && expected
                .iter()
                .zip(plan.declared_access())
                .all(|(a, b)| a.key == b.key
                    && a.may_put == b.may_put
                    && a.may_delete == b.may_delete),
        "registration archive access declarations differ from compiler"
    );
    Ok(())
}
