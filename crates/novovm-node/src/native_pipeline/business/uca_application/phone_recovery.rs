//! Certified reference to the phone established by first enrollment.
use crate::native_pipeline::{
    business::uca_state_domain::{domain, valid_id},
    state::{frontier::{DeclaredAccess, OwnedStateInput}, tree::{NodeHash, StateChange}},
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
    DeclaredAccess { key, may_put: true, may_delete: false }
}

pub(crate) fn decode(value: Option<Vec<u8>>) -> Result<Option<NodeHash>> {
    value.map(|value| -> Result<NodeHash> {
        let reference: NodeHash = value.as_slice().try_into()?;
        ensure!(reference != [0; 32], "invalid phone recovery reference");
        Ok(reference)
    }).transpose()
}

pub(crate) fn replacement_declaration(intent: &ApplicationGrantIntentV1) -> Result<DeclaredAccess> {
    let selector = &intent.selector;
    Ok(declaration(key(selector.chain_id, &selector.genesis, &selector.identity)?))
}

/// Only a replacement of the currently tracked phone moves this reference.
/// Extra authorized phones remain independent of the recovery lineage.
pub(crate) fn stage_replacement(
    state: &OwnedStateInput, intent: &ApplicationGrantIntentV1,
) -> Result<Option<StateChange>> {
    let ApplicationGrantActionV1::ReplacePhoneDevice { new_device, .. } = intent.action else {
        return Ok(None);
    };
    let key = replacement_declaration(intent)?.key;
    let reference = decode(state.read(&key)?)?;
    Ok((reference == Some(intent.selector.device)).then(|| StateChange::Put {
        key,
        value: new_device.to_vec(),
    }))
}
