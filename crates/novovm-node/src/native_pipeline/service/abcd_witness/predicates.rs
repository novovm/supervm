//! Compare just the numerical fragment against certified authorization receipts.
//! A receipt witnesses the old revision. It cannot replace a parent-state proof.
use super::*;
use crate::native_pipeline::{
    business::nov_transfer_batch::checked_integer_asset::grant_predicates,
    execution::plan::{ordered_receipt_commitment, BatchContext},
};
use novovm_exec::resident::{AoemInteger1024V1, AoemIntegerOutcomeKindV1};

pub(super) fn compare(
    runtime: &novovm_exec::AoemExecFacade,
    ctx: &BatchContext,
    rows: &[Vec<u8>],
    archived: &[Vec<u8>],
    commitment: [u8; 32],
) -> Result<serde_json::Value> {
    ensure!(
        !rows.is_empty() && rows.len() == archived.len(),
        "invalid grant count"
    );
    let signed = rows
        .iter()
        .map(|row| SignedApplicationGrantV1::decode(row).map_err(anyhow::Error::from))
        .collect::<Result<Vec<_>>>()?;
    let start = Instant::now();
    let checked = runtime
        .application_grant_verifier_v1()?
        .verify_batch(signed)?
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let signature_us = start.elapsed().as_micros();
    ensure!(checked.len() == rows.len(), "signature count mismatch");
    let mut order = Sha256::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut inputs = Vec::with_capacity(rows.len());
    let mut projected = Vec::with_capacity(rows.len());
    for (i, grant) in checked.iter().enumerate() {
        ensure!(
            grant.canonical_bytes()? == rows[i],
            "canonical input mismatch at {i}"
        );
        order.update(Sha256::digest(&rows[i]));
        let intent = grant.intent();
        let ApplicationGrantActionV1::Authorize {
            not_before_height,
            expires_at_height,
        } = intent.action
        else {
            anyhow::bail!("only authorization supported at {i}")
        };
        let command_id = intent.command_id()?;
        ensure!(
            intent.selector.chain_id == ctx.chain_id
                && intent.selector.genesis == ctx.genesis_config_commitment
                && ids.insert(command_id),
            "wrong domain or duplicate at {i}"
        );
        let previous_revision = ApplicationGrantReceiptV1::decode(&archived[i])?.previous_revision;
        inputs.push(
            [
                intent.expected_revision,
                previous_revision,
                intent.valid_from_height,
                ctx.height,
                intent.valid_until_height,
                expires_at_height,
            ]
            .into_iter()
            .map(|n| AoemInteger1024V1::from_u128(n.into()))
            .collect::<Vec<_>>(),
        );
        projected.push(ApplicationGrantReceiptV1 {
            command_id,
            grant_id: intent.selector.grant_id()?,
            issuer_key_ref: intent.issuer_key_ref,
            previous_revision,
            revision: 0,
            revoked: false,
            not_before_height,
            expires_at_height,
        });
    }
    let program = grant_predicates();
    let mut session = runtime.create_integer_resource_session_v7("novovm/nuap-witness")?;
    let handle = session.open(&program, 6, 6, rows.len())?;
    let start = Instant::now();
    let batch = session.run(&handle, &inputs)?;
    let run_us = start.elapsed().as_micros();
    session.close(&handle)?;
    // Separate boundary vectors, never signed, stored or counted as transactions.
    let cases = [
        ([0, 1, 1, 1, 2, 0], 0),
        ([u64::MAX, u64::MAX, 1, 1, 2, 0], 2),
        ([0, 0, 2, 1, 3, 0], 3),
        ([0, 0, 1, 2, 2, 0], 4),
        ([0, 0, 1, 2, 3, 2], 5),
    ];
    let bounds = cases
        .iter()
        .map(|(input, _)| {
            input
                .iter()
                .map(|&n| AoemInteger1024V1::from_u128(n.into()))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let controls = session.open(&program, 6, 6, bounds.len())?;
    let results = session.run(&controls, &bounds)?;
    session.close(&controls)?;
    ensure!(results.rows.len() == cases.len(), "missing boundary result");
    for (row, (_, failed)) in results.rows.iter().zip(cases) {
        ensure!(
            row.outcome == AoemIntegerOutcomeKindV1::Value
                && row.fault == 0
                && row.component.is_none()
                && row.failed_instruction.is_none()
                && row.values.len() == 6,
            "boundary probe fault"
        );
        for index in [0usize, 2, 3, 4, 5] {
            ensure!(
                row.values[index].try_to_u128()? == u128::from(index != failed),
                "wrong predicate for boundary {failed}"
            );
        }
    }
    ensure!(batch.rows.len() == rows.len(), "V7 row count mismatch");
    let mut encoded = Vec::with_capacity(rows.len());
    for (i, row) in batch.rows.iter().enumerate() {
        ensure!(
            row.outcome == AoemIntegerOutcomeKindV1::Value
                && row.fault == 0
                && row.component.is_none()
                && row.failed_instruction.is_none(),
            "V7 fault at {i}"
        );
        let values = row
            .values
            .iter()
            .map(|v| v.try_to_u128())
            .collect::<Result<Vec<_>>>()?;
        let [1, next, 1, 1, 1, 1] = values.as_slice() else {
            anyhow::bail!("grant predicates rejected at {i}")
        };
        projected[i].revision = u64::try_from(*next)?;
        let bytes = projected[i].encode()?;
        ensure!(bytes == archived[i], "receipt mismatch at {i}");
        encoded.push(bytes);
    }
    ensure!(
        ordered_receipt_commitment(ctx.receipt_codec, &encoded) == commitment,
        "receipt commitment mismatch"
    );
    Ok(
        serde_json::json!({"rows":rows.len(),"ordered_sha256":format!("{:x}",order.finalize()),
        "program_sha256":format!("{:x}",Sha256::digest(program)),"signature_batch_us":signature_us,
        "v7_run_us":run_us,"previous_revision_source":"certified_receipt","state_root_recomputed":false}),
    )
}
