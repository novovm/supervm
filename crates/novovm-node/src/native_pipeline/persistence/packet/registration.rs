//! Verify registration archive content without creating a signature capability.
use super::*;
use crate::native_pipeline::business::uca_registration as business;
use novovm_protocol::uca_registration::SignedUcaRegistrationV1;

pub(super) fn is_profile(context: &BatchContext) -> bool {
    business::is_profile(context)
}

pub(super) fn validate_receipts(plan: &BatchPlan, receipts: &[Vec<u8>]) -> Result<()> {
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
            receipts[0].len() == 45,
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
