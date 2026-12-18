//! Certified reference to the phone established by first enrollment.
use crate::native_pipeline::{
    business::uca_state_domain::{domain, valid_id},
    state::{
        frontier::{DeclaredAccess, OwnedStateInput},
        tree::{NodeHash, StateChange},
    },
};
use anyhow::{ensure, Result};
use novovm_protocol::{
    native_query::UcaIdentityIdV1,
    uca_application::{ApplicationGrantActionV1, ApplicationGrantIntentV1},
};

pub(crate) fn key(chain: u64, genesis: &NodeHash, identity: &UcaIdentityIdV1) -> Result<Vec<u8>> {
    let identity = identity.as_str();
    valid_id(identity)?;
    let mut key = domain(chain, genesis, b"/uca-phone-recovery/v1/")?;
    key.push(u8::try_from(identity.len())?);
    key.extend_from_slice(identity.as_bytes());
    Ok(key)
}

pub(crate) fn declaration(key: Vec<u8>) -> DeclaredAccess {
    DeclaredAccess {
        key,
        may_put: true,
        may_delete: false,
    }
}

pub(crate) fn decode(value: Option<Vec<u8>>) -> Result<Option<NodeHash>> {
    value
        .map(|value| -> Result<NodeHash> {
            let reference: NodeHash = value.as_slice().try_into()?;
            ensure!(reference != [0; 32], "invalid phone recovery reference");
            Ok(reference)
        })
        .transpose()
}

pub(crate) fn replacement_declaration(intent: &ApplicationGrantIntentV1) -> Result<DeclaredAccess> {
    let selector = &intent.selector;
    Ok(declaration(key(
        selector.chain_id,
        &selector.genesis,
        &selector.identity,
    )?))
}

/// Full-width comparisons and the successor selection belong to the integer
/// program. Preserve original transaction indices for ordered atomic staging.
pub(super) fn execute(
    state: &OwnedStateInput,
    commands: &[super::CheckedApplicationGrantV1],
    runtime: &novovm_exec::AoemExecFacade,
    slot: &mut super::batch::ProgramSlot,
    height: u64,
) -> Result<std::collections::BTreeMap<usize, StateChange>> {
    use novovm_exec::resident::{AoemInteger1024V1 as Word, AoemIntegerOutcomeKindV1};
    let mut keys = Vec::new();
    let mut inputs = Vec::new();
    let mut changes = std::collections::BTreeMap::new();
    for (i, checked) in commands.iter().enumerate() {
        let intent = checked.intent();
        let ApplicationGrantActionV1::ReplacePhoneDevice { new_device, .. } = intent.action else {
            continue;
        };
        let key = replacement_declaration(intent)?.key;
        let reference = decode(state.read(&key)?)?;
        let mut row = Vec::new();
        for data in [
            reference.unwrap_or_default(),
            intent.selector.device,
            new_device,
        ] {
            for part in data.chunks_exact(16) {
                row.push(Word::from_u128(u128::from_le_bytes(part.try_into()?)));
            }
        }
        row.push(Word::from_u128(u128::from(reference.is_some())));
        inputs.push(row);
        keys.push((i, key));
    }
    if inputs.is_empty() {
        return Ok(changes);
    }
    let result = slot.run(
        runtime,
        &inputs,
        height,
        crate::native_pipeline::business::nov_transfer_batch::checked_integer_asset::phone_lineage,
        (7, 3),
    )?;
    for ((i, key), row) in keys.into_iter().zip(result.rows) {
        ensure!(
            row.outcome == AoemIntegerOutcomeKindV1::Value
                && row.component.is_none()
                && row.fault == 0
                && row.failed_instruction.is_none(),
            "phone lineage execution fault"
        );
        let [changed, lo, hi] = row.values.as_slice() else {
            anyhow::bail!("invalid phone lineage result")
        };
        match changed.try_to_u128()? {
            0 => continue,
            1 => {}
            _ => anyhow::bail!("invalid phone lineage flag"),
        }
        let value = [
            lo.try_to_u128()?.to_le_bytes(),
            hi.try_to_u128()?.to_le_bytes(),
        ]
        .concat();
        ensure!(value != [0; 32], "empty recovery successor");
        changes.insert(i, StateChange::Put { key, value });
    }
    Ok(changes)
}
