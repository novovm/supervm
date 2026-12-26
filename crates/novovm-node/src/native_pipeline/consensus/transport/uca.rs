//! NUAS structural bodies share the original bounded channel and candidate
//! executor. This is neither asset admission nor a new publication authority.
use super::*;
use crate::native_pipeline::business::uca_application::{
    application_effect_contract_v1, application_program_id_v1, application_receipt_codec_v1,
    APPLICATION_SEMANTIC_VERSION_V1,
};
use crate::native_pipeline::{
    business::{direct_nov_fee::DirectNovFeePolicy, nov_transfer_batch::*, uca_registration},
    persistence::StoredCandidate,
    pipeline::BatchRequest,
};
use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};

pub(crate) fn native_v4(context: &BatchContext) -> bool {
    context.business_program == application_program_id_v1()
        && context.receipt_codec == application_receipt_codec_v1()
        && context.semantic_version == APPLICATION_SEMANTIC_VERSION_V1
}

pub(crate) fn native_v4_policy(
    context: &BatchContext,
    policy: &DirectNovFeePolicy,
) -> Result<bool> {
    Ok(native_v4(context) && context.effect_contract == application_effect_contract_v1(policy)?)
}

const VERSION: u16 = 2;

fn batch_limits(limits: DecodeLimits) -> AssetSpendBatchLimitsV3 {
    AssetSpendBatchLimitsV3 {
        transactions: limits.transactions,
        transaction_bytes: limits.transaction_bytes,
        body_bytes: limits.body_bytes,
    }
}

fn uca_profile(context: &BatchContext) -> Result<()> {
    ensure!(
        native_v4(context)
            || uca_registration::is_profile(context)
            || (context.business_program == uca_program_id()
                && context.receipt_codec == uca_receipt_codec()
                && context.semantic_version == SEMANTIC_VERSION),
        "NUAS body requires exact UCA program/receipt/semantic profile"
    );
    Ok(())
}

fn validate(batch: &AssetSpendBatchV3, limits: DecodeLimits) -> Result<()> {
    limits.validate()?;
    ensure!(
        !batch.is_empty()
            && batch.len() <= limits.transactions
            && batch.max_transaction_bytes() <= limits.transaction_bytes
            && batch.canonical_bytes() <= limits.body_bytes,
        "NUAS body exceeds canonical input budget"
    );
    Ok(())
}

pub(super) fn append_body(
    out: &mut Vec<u8>,
    context: &BatchContext,
    batch: &AssetSpendBatchV3,
    limits: DecodeLimits,
) -> Result<()> {
    uca_profile(context)?;
    validate(batch, limits)?;
    let bytes = batch.encode()?;
    ensure!(
        out.len()
            .checked_add(2 + CONTEXT_BYTES)
            .and_then(|n| n.checked_add(bytes.len()))
            .is_some_and(|n| n <= limits.message_bytes),
        "NUAS envelope exceeds message budget"
    );
    out.extend_from_slice(&VERSION.to_be_bytes());
    append_context(out, context);
    out.extend_from_slice(&bytes);
    Ok(())
}

/// The v3 body commits exact signed asset accounts, authority mode and canonical input.
pub fn uca_body_id(
    context: &BatchContext,
    batch: &AssetSpendBatchV3,
    limits: DecodeLimits,
) -> Result<Hash> {
    uca_body_id_and_wire_len(context, batch, limits).map(|(id, _)| id)
}

pub(crate) fn uca_body_reference(
    context: &BatchContext,
    batch: &AssetSpendBatchV3,
    limits: DecodeLimits,
) -> Result<Message> {
    let body_id = uca_body_id(context, batch, limits)?;
    reference_size(batch.len(), limits)?;
    let transactions = (0..batch.len())
        .map(|index| {
            // Exactly the existing pool's intent key. Public keys/signatures
            // remain committed by body_id, never authenticated by this locator.
            Ok(Sha256::digest(batch.view(index)?.signing_bytes()?).into())
        })
        .collect::<Result<Vec<Hash>>>()?;
    Ok(Message::AssetBodyReference {
        context: *context,
        body_id,
        transactions,
    })
}

pub(crate) fn reference_size(count: usize, limits: DecodeLimits) -> Result<usize> {
    limits.validate()?;
    ensure!(
        count > 0 && count <= limits.transactions,
        "NUAS reference transaction count exceeds budget or empty"
    );
    let hashes = count
        .checked_mul(32)
        .context("NUAS reference size overflow")?;
    // Only reference metadata exists here. Reconstructing the complete batch
    // must separately enforce its original expanded and per-row byte budgets.
    ensure!(
        hashes <= limits.body_bytes,
        "NUAS reference exceeds byte budget"
    );
    let size = hashes
        .checked_add(PREFIX_BYTES + 2 + CONTEXT_BYTES + 32 + 4)
        .context("NUAS reference envelope overflow")?;
    ensure!(
        size <= limits.message_bytes,
        "NUAS reference envelope budget"
    );
    Ok(size)
}

fn application_reference_profile(context: &BatchContext) -> Result<()> {
    ensure!(
        native_v4(context) || uca_registration::is_profile(context),
        "wrong application reference profile"
    );
    Ok(())
}

pub(super) fn append_application_reference(
    out: &mut Vec<u8>,
    context: &BatchContext,
    body_id: &Hash,
    transactions: &[Hash],
    limits: DecodeLimits,
) -> Result<()> {
    application_reference_profile(context)?;
    append_reference_fields(out, context, body_id, transactions, limits)
}

pub(super) fn append_reference(
    out: &mut Vec<u8>,
    context: &BatchContext,
    body_id: &Hash,
    transactions: &[Hash],
    limits: DecodeLimits,
) -> Result<()> {
    uca_profile(context)?;
    append_reference_fields(out, context, body_id, transactions, limits)
}

fn append_reference_fields(
    out: &mut Vec<u8>,
    context: &BatchContext,
    body_id: &Hash,
    transactions: &[Hash],
    limits: DecodeLimits,
) -> Result<()> {
    reference_size(transactions.len(), limits)?;
    out.extend_from_slice(&VERSION.to_be_bytes());
    append_context(out, context);
    out.extend_from_slice(body_id);
    out.extend_from_slice(&u32::try_from(transactions.len())?.to_be_bytes());
    for hash in transactions {
        out.extend_from_slice(hash);
    }
    Ok(())
}

pub(super) fn decode_reference(reader: &mut Reader<'_>, limits: DecodeLimits) -> Result<Message> {
    let (context, body_id, transactions) = decode_reference_fields(reader, limits, uca_profile)?;
    Ok(Message::AssetBodyReference {
        context,
        body_id,
        transactions,
    })
}

pub(super) fn decode_application_reference(
    reader: &mut Reader<'_>,
    limits: DecodeLimits,
) -> Result<Message> {
    let (context, body_id, transactions) =
        decode_reference_fields(reader, limits, application_reference_profile)?;
    Ok(Message::ApplicationBodyReference {
        context,
        body_id,
        transactions,
    })
}

fn decode_reference_fields(
    reader: &mut Reader<'_>,
    limits: DecodeLimits,
    profile: fn(&BatchContext) -> Result<()>,
) -> Result<(BatchContext, Hash, Vec<Hash>)> {
    ensure!(
        reader.u16()? == VERSION,
        "NUAS reference payload version mismatch"
    );
    let context = read_context(reader)?;
    profile(&context)?;
    let body_id = reader.hash()?;
    let count = reader.u32()? as usize;
    reference_size(count, limits)?;
    ensure!(
        count.checked_mul(32) == Some(reader.remaining()),
        "NUAS reference row bytes mismatch"
    );
    let transactions = (0..count)
        .map(|_| reader.hash())
        .collect::<Result<Vec<_>>>()?;
    Ok((context, body_id, transactions))
}

fn uca_body_id_and_wire_len(
    context: &BatchContext,
    batch: &AssetSpendBatchV3,
    limits: DecodeLimits,
) -> Result<(Hash, usize)> {
    let mut bytes = Vec::new();
    append_body(&mut bytes, context, batch, limits)?;
    let wire_len = bytes.len().saturating_add(PREFIX_BYTES);
    ensure!(wire_len <= limits.message_bytes, "NUAS envelope budget");
    let mut digest = Sha256::new();
    digest.update(b"novovm-round-bft-transport/v1/nuas-body/2\0");
    digest.update((bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
    Ok((digest.finalize().into(), wire_len))
}

pub(super) fn decode(reader: &mut Reader<'_>, limits: DecodeLimits) -> Result<Message> {
    ensure!(
        reader.u16()? == VERSION,
        "NUAS body payload version mismatch"
    );
    let context = read_context(reader)?;
    uca_profile(&context)?;
    let batch = AssetSpendBatchV3::decode(reader.take(reader.remaining())?, batch_limits(limits))?;
    validate(&batch, limits)?;
    Ok(Message::AssetBody {
        context,
        batch: Arc::new(batch),
    })
}

pub(super) fn append_transactions(
    out: &mut Vec<u8>,
    scope: &TransactionsScope,
    batch: &AssetSpendBatchV3,
    limits: DecodeLimits,
) -> Result<()> {
    scope.validate_shape()?;
    validate(batch, limits)?;
    // Reuse the same explicit version and exact session/sequence scope as the
    // existing native input flow. No additional delivery or account identity.
    transactions::append_scope(out, scope);
    let bytes = batch.encode()?;
    ensure!(
        out.len()
            .checked_add(bytes.len())
            .is_some_and(|n| n <= limits.message_bytes),
        "NUAS input envelope exceeds message budget"
    );
    out.extend_from_slice(&bytes);
    Ok(())
}

pub(super) fn decode_transactions(
    reader: &mut Reader<'_>,
    limits: DecodeLimits,
) -> Result<Message> {
    let scope = transactions::read_scope(reader)?;
    let batch = AssetSpendBatchV3::decode(reader.take(reader.remaining())?, batch_limits(limits))?;
    validate(&batch, limits)?;
    Ok(Message::AssetTransactions {
        scope,
        batch: Arc::new(batch),
    })
}

pub(crate) fn candidate_body_id(message: &Message, limits: DecodeLimits) -> Result<Hash> {
    match message {
        Message::Body {
            context,
            raw_transactions,
        } => body_id(context, raw_transactions, limits),
        Message::ApflBody { context, batch } => apfl_body_id(context, batch, limits),
        Message::AssetBody { context, batch } => uca_body_id(context, batch, limits),
        _ => anyhow::bail!("candidate input must be an exact body"),
    }
}

/// Reuse the full NUAS encoding already needed for its body identity. Other
/// body formats retain their existing ID and later resource-charge path.
pub(crate) fn candidate_body_id_and_wire_len(
    message: &Message,
    limits: DecodeLimits,
) -> Result<(Hash, Option<usize>)> {
    match message {
        Message::AssetBody { context, batch } => uca_body_id_and_wire_len(context, batch, limits)
            .map(|(id, wire_len)| (id, Some(wire_len))),
        _ => candidate_body_id(message, limits).map(|id| (id, None)),
    }
}

/// Shared by live body admission and cold replay. No signature-checked object
/// can be reconstructed from a peer assertion or a persisted result alone.
pub(crate) fn candidate_request(
    message: &Message,
    policy: &DirectNovFeePolicy,
) -> Result<BatchRequest> {
    match message {
        Message::AssetBody { context, batch } => {
            uca_profile(context)?;
            ensure!(
                if uca_registration::is_profile(context) {
                    uca_registration::matches_profile(context, policy)?
                } else if native_v4(context) {
                    native_v4_policy(context, policy)?
                } else {
                    context.effect_contract == uca_effect_contract(policy)?
                },
                "UCA body policy mismatch"
            );
            BatchRequest::from_uca_batch(batch.clone(), *context, policy.clone())
        }
        Message::Body {
            context,
            raw_transactions,
        } => {
            if uca_registration::is_profile(context) {
                ensure!(
                    uca_registration::matches_profile(context, policy)?,
                    "registration body policy mismatch"
                );
                if raw_transactions
                    .first()
                    .is_some_and(|raw| raw.starts_with(b"NUIR"))
                {
                    return BatchRequest::from_registration(
                        raw_transactions.clone(),
                        *context,
                        policy.clone(),
                    );
                }
                return BatchRequest::from_application(
                    raw_transactions.clone(),
                    *context,
                    policy.clone(),
                );
            }
            if native_v4_policy(context, policy)? {
                return BatchRequest::from_application(
                    raw_transactions.clone(),
                    *context,
                    policy.clone(),
                );
            }
            legacy_profile(context, policy)?;
            BatchRequest::new(raw_transactions.clone(), *context, policy.clone())
        }
        Message::ApflBody { context, batch } => {
            legacy_profile(context, policy)?;
            BatchRequest::from_apfl(batch.clone(), *context, policy.clone())
        }
        _ => anyhow::bail!("candidate input must be an exact body"),
    }
}

fn legacy_profile(context: &BatchContext, policy: &DirectNovFeePolicy) -> Result<()> {
    ensure!(
        context.business_program == program_id()
            && context.receipt_codec == receipt_codec()
            && context.semantic_version == SEMANTIC_VERSION
            && context.effect_contract == effect_contract(policy)?,
        "legacy body profile mismatch; NUAS cannot use V3 input"
    );
    Ok(())
}

/// Rebuild only transport input from a content-checked original archive. The
/// receiving pipeline must still verify signatures and read its own parent.
pub(crate) fn stored_body(stored: &StoredCandidate, limits: DecodeLimits) -> Result<Message> {
    let context = *stored.context();
    let composite = native_v4(&context) || uca_registration::is_profile(&context);
    if (composite
        || crate::native_pipeline::business::nov_privacy::note_state::is_payment_profile(&context))
        && stored.spend_outputs().is_none()
    {
        let message = Message::Body {
            context,
            raw_transactions: stored.raw_transactions().to_vec(),
        };
        super::encode(&message, limits)?;
        return Ok(message);
    }
    if context.business_program == uca_program_id() || composite {
        uca_profile(&context)?;
        Ok(Message::AssetBody {
            context,
            batch: Arc::new(AssetSpendBatchV3::from_raw(
                stored.raw_transactions(),
                batch_limits(limits),
            )?),
        })
    } else {
        ensure!(
            context.business_program == program_id()
                && context.receipt_codec == receipt_codec()
                && context.semantic_version == SEMANTIC_VERSION,
            "unknown archived business profile"
        );
        Ok(Message::ApflBody {
            context,
            batch: Arc::new(ApflTransferBatch::from_raw(
                stored.raw_transactions(),
                ApflLimits {
                    transactions: limits.transactions,
                    transaction_bytes: limits.transaction_bytes,
                    body_bytes: limits.body_bytes,
                },
            )?),
        })
    }
}

#[cfg(test)]
#[path = "uca_tests.rs"]
pub(super) mod tests;
