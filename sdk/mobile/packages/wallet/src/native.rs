//! Uses the application's retained, already authenticated native client.
//! This module never dials a peer or owns a second endpoint.
use crate::AssetSpendIntentV3;
use anyhow::{anyhow, Result};
use novovm_exec::uca_spend::SignatureCheckedAssetSpendV3;
use novovm_protocol::native_query::{AccountId, AssetReadIntentV2, Query};
use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
use std::sync::Arc;

pub use novovm_node::native_pipeline::service::client::{
    NativeApplicationClient, PreparedApplicationInput, PreparedQuery,
};
pub use novovm_node::native_pipeline::service::network::verify_installed_receipt_proof;
pub use novovm_protocol::native_query::{Answer, AssetState, Balance, ReceiptState, Response};

pub fn prepare_balance(
    client: &mut NativeApplicationClient,
    account: AccountId,
) -> Result<PreparedQuery> {
    client.prepare_query(Query::NovBalance { account })
}

pub fn prepare_spend_state(
    client: &mut NativeApplicationClient,
    intent: &AssetSpendIntentV3,
) -> Result<PreparedQuery> {
    let intent = AssetReadIntentV2::new(intent).map_err(|err| anyhow!(err))?;
    client.prepare_query(Query::AssetSpendState { intent })
}

pub fn prepare_receipt_observation(
    client: &mut NativeApplicationClient,
    transaction: [u8; 32],
) -> Result<PreparedQuery> {
    client.prepare_query(Query::Receipt { hash: transaction })
}

/// Prepare immutable input. Calling try_send on the retained client transfers
/// transport custody only. A retry must use this same prepared object.
pub fn prepare_submission(
    client: &mut NativeApplicationClient,
    verified: &SignatureCheckedAssetSpendV3,
    limits: AssetSpendBatchLimitsV3,
) -> Result<PreparedApplicationInput> {
    let batch = AssetSpendBatchV3::from_raw(&[verified.signed().encode()?], limits)?;
    client.prepare_asset_spend(Arc::new(batch))
}
