//! Uses the application's retained, already authenticated native client.
//! This module never dials a peer or owns a second endpoint.
use crate::{
    prove_local_private_payment, AssetSpendIntentV3, LocalPrivateNovWitness, PrivateNovProofPaths,
};
use anyhow::{anyhow, Result};
use novovm_exec::nov_payment_proof::NovPaymentProofSession;
use novovm_exec::uca_spend::SignatureCheckedAssetSpendV3;
use novovm_node::native_pipeline::{
    business::nov_privacy::note_state::PrivateNovPaymentRules,
    consensus::business_activation::BusinessActivationConfig, persistence::PacketBudget,
};
use novovm_protocol::native_query::{AccountId, AssetReadIntentV2, Query};
use novovm_protocol::private_nov::{PrivateNovPublicInputsV1, PrivateNovTransactionV1};
use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
use std::num::NonZeroUsize;
use std::sync::Arc;

pub use crate::PrivateNovPaymentApproval;

pub use novovm_node::native_pipeline::service::client::{
    NativeApplicationClient, PreparedApplicationInput, PreparedQuery,
};
pub use novovm_node::native_pipeline::service::network::{
    verify_installed_private_payment_archive, verify_installed_receipt_proof,
    InstalledNovRecipientState,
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

/// An immutable submission plus its public receipt identity. A transport
/// acknowledgement does not establish admission or finality.
pub struct PreparedPrivatePayment {
    pub input: PreparedApplicationInput,
    pub payment_digest: [u8; 32],
}

pub fn prepare_private_payment_submission(
    client: &mut NativeApplicationClient,
    resolver: &mut InstalledNovRecipientState,
    raw: Vec<u8>,
    profile: (&PrivateNovPaymentRules<'_>, &BusinessActivationConfig),
) -> Result<PreparedPrivatePayment> {
    let payment =
        PrivateNovTransactionV1::decode(&raw, PacketBudget::default().max_transaction_bytes)?;
    let (rules, activation) = profile;
    resolver.verify_private_spend_profile(&payment.public, rules, activation)?;
    let payment_digest = payment.public.digest()?;
    let input = client.prepare_private_payment(raw)?;
    Ok(PreparedPrivatePayment {
        input,
        payment_digest,
    })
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

/// Generate the wallet proof using only the local verified follower cache.
/// This returns proof bytes with no transport or submission side effect.
pub fn prove_private_payment_from_installed_state(
    resolver: &mut InstalledNovRecipientState,
    prover: &mut NovPaymentProofSession,
    public: &PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &BusinessActivationConfig),
    approval: &PrivateNovPaymentApproval<'_>,
    witness: &LocalPrivateNovWitness<'_>,
    column_bytes: NonZeroUsize,
) -> Result<Vec<u8>> {
    let (rules, activation) = profile;
    let paths = resolver.read_private_spend_proof_paths(
        public,
        approval.intent,
        witness.payment.consumed,
        rules,
        activation,
    )?;
    let (geometry, fee) = rules.wallet_parameters(public)?;
    prove_local_private_payment(
        prover,
        public,
        (geometry, fee),
        approval,
        witness,
        &PrivateNovProofPaths {
            notes: &paths.notes,
            controller_recovery: paths.controller_recovery,
            controller_length: &paths.controller_length,
            controller_page: &paths.controller_page,
        },
        column_bytes,
    )
}
