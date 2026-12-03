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
pub use novovm_node::native_pipeline::service::network::{
    verify_installed_receipt_proof, InstalledNovRecipientState,
};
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

/// Prepare encrypted recovery data using the controller record authenticated by
/// the existing installed chain follower. This lookup stays local.
pub fn prepare_private_note_from_installed_state(
    resolver: &mut InstalledNovRecipientState,
    verifier: &novovm_exec::pq_signature::MldsaRuntime,
    selected_account: &AccountId,
    recipient: &crate::SignedNovViewingKey<'_>,
    amount: u128,
) -> Result<crate::PreparedPrivateNote> {
    anyhow::ensure!(
        &recipient.claim.account == selected_account,
        "NOV viewing claim is for a different receiving account"
    );
    let authority = resolver.read_account(selected_account)?;
    let expected = crate::ExpectedNovRecipientAuthority {
        chain_id: authority.chain_id,
        genesis: &authority.genesis,
        account: &authority.account,
        active: authority.active,
        authorization_epoch: authority.authorization_epoch,
        management_key_ref: authority.management_key_ref,
    };
    crate::prepare_private_note(verifier, &expected, recipient, amount)
}
