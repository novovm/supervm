//! Verify registration archive content without creating a signature capability.
use super::*;
use crate::native_pipeline::business::uca_registration as business;
use novovm_protocol::{
    native_economics::{
        reward::packet::{self as reward_packet, is_economic_wire as is_economic_enrollment},
        SignedEconomicEnrollmentV1,
    },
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
    if business::supports_deferred_enrollment(context) {
        let raws = plan
            .raw_transactions_if_materialized()
            .ok_or_else(|| anyhow::anyhow!("missing V16 origin transactions"))?;
        if raws.iter().any(|r| reward_packet::is_packet(r)) {
            let mut keys =
                business::paid_enrollment::settlement::settlement_archive(context, raws, receipts)?;
            keys.push(crate::native_pipeline::state::frontier::DeclaredAccess {
                key: novovm_protocol::native_economics::NativeEconomicStateV1::STATE_KEY.to_vec(),
                may_put: false,
                may_delete: false,
            });
            return validate_access(plan, &mut keys);
        }
    }
    let founder = business::supports_founder_enrollment(context);
    let paid = business::supports_paid_enrollment(context);
    if founder {
        ensure!(
            context.height == 1 && receipts.len() == 1,
            "founder archive requires one command at height one"
        );
    }
    let mut unique = business::origin_batch::UniqueOrigins::default();
    let mut expected = Vec::new();
    for (index, actual) in receipts.iter().enumerate() {
        let raw = plan.canonical_transaction(index)?;
        if is_first_enrollment(&raw) || is_economic_enrollment(&raw) {
            ensure!(
                business::supports_first_enrollment(context),
                "first enrollment rules are not active"
            );
            ensure!(
                (paid || founder) == is_economic_enrollment(&raw),
                "incorrect enrollment wire for certified rules"
            );
            let (signed, payment) = if paid || founder {
                let packet = reward_packet::is_packet(&raw)
                    .then(|| reward_packet::decode(&raw))
                    .transpose()?;
                if business::supports_deferred_enrollment(context) {
                    ensure!(
                        packet.is_none(),
                        "unexpected inline reward after activation"
                    );
                }
                if let Some(evidence) = &packet {
                    ensure!(paid && !founder, "reward outside paid enrollment");
                    business::paid_enrollment::check_reward_context(context, index, evidence)?;
                }
                let economic = SignedEconomicEnrollmentV1::decode(
                    packet.as_ref().map_or(raw.as_ref(), |v| v.request),
                )?;
                ensure!(
                    economic.founder_asset_account.is_some() == founder,
                    "archive founder payment mode differs"
                );
                let (first, binding) = economic.check_shape()?;
                (first, Some((economic, binding)))
            } else {
                (SignedUcaFirstEnrollmentV1::decode(&raw)?, None)
            };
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
                    == business::origin_batch::enrollment_receipt(
                        context,
                        Sha256::digest(&raw).into(),
                        Sha256::digest(&transcript).into(),
                        signed.intent.device_scope.grant_id()?,
                        origin
                    ),
                "receipt does not bind the exact first enrollment command and its scope"
            );
            expected.extend(business::origin_batch::first_enrollment_declarations(
                &signed.intent,
                &signed.device_public_key,
                origin,
                paid || founder,
                founder,
                business::supports_phone_recovery(context),
            )?);
            if founder {
                let (signed, binding) = payment.as_ref().context("missing founder enrollment")?;
                expected.extend(business::origin_batch::founder_declarations(
                    context,
                    binding,
                    signed.treasury_account,
                    Sha256::digest(&transcript).into(),
                )?);
            }
            if let Some((payment, binding)) = payment.filter(|_| paid) {
                if reward_packet::is_packet(&raw) {
                    ensure!(
                        business::supports_phone_recovery(context)
                            && plan.transaction_count() == 1
                            && payment.sponsor.is_none(),
                        "invalid reward archive profile"
                    );
                    let packet = reward_packet::decode(&raw)?;
                    ensure!(
                        packet.recovery_proofs.is_some(),
                        "missing archived reward proofs"
                    );
                    expected.extend(business::paid_enrollment::reward_access(&packet)?);
                    expected.extend(business::paid_enrollment::reward_writes(
                        &packet,
                        &binding,
                        Sha256::digest(&transcript).into(),
                    )?);
                    expected.push(crate::native_pipeline::state::frontier::DeclaredAccess {
                        key: novovm_protocol::native_economics::NativeEconomicStateV1::STATE_KEY
                            .to_vec(),
                        may_put: false,
                        may_delete: false,
                    });
                } else if business::supports_deferred_enrollment(context) {
                    expected.extend(business::paid_enrollment::deferred_access(
                        context, &payment, &binding, origin,
                    )?);
                    expected.push(crate::native_pipeline::state::frontier::DeclaredAccess {
                        key: novovm_protocol::native_economics::NativeEconomicStateV1::STATE_KEY
                            .to_vec(),
                        may_put: false,
                        may_delete: false,
                    });
                } else {
                    expected.extend(business::paid_enrollment::declarations(
                        context, &payment, &binding, origin,
                    )?);
                }
            }
            continue;
        }
        ensure!(
            !founder && !paid,
            "economic archive requires its signed enrollment wire"
        );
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
            *actual == business::origin_batch::receipt(Sha256::digest(&transcript).into(), origin),
            "receipt does not bind the original authorization position and command"
        );
        expected.extend(business::origin_batch::row_declarations(
            &signed.intent,
            command,
            origin,
        )?);
    }
    if paid {
        business::paid_enrollment::merge_access(&mut expected);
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
