//! Uses the application's retained, already authenticated native client.
//! This module never dials a peer or owns a second endpoint.
use crate::AssetSpendIntentV3;
use anyhow::{anyhow, Result};
use novovm_exec::nov_payment_proof::{
    NovPaymentProofSession, NovWalletInputPath, NovWalletProofWitness,
};
use novovm_exec::uca_spend::SignatureCheckedAssetSpendV3;
use novovm_node::native_pipeline::business::nov_privacy::note_state::PrivateNovPaymentRules;
use novovm_protocol::native_query::{AccountId, AssetReadIntentV2, Query};
use novovm_protocol::private_nov::{PrivateNovPaymentWitnessV1, PrivateNovPublicInputsV1};
use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
use std::num::NonZeroUsize;
use std::sync::Arc;
use zeroize::Zeroizing;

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

/// The protected wallet signed the reviewed private payment in its private
/// payment signature context. No signing key is passed to the proof backend.
pub struct PrivateNovPaymentApproval<'a> {
    pub intent: &'a AssetSpendIntentV3,
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
}

/// Generate the wallet proof using only the local verified follower cache.
/// This returns proof bytes with no transport or submission side effect.
pub fn prove_private_payment_from_installed_state(
    resolver: &mut InstalledNovRecipientState,
    prover: &mut NovPaymentProofSession,
    public: &PrivateNovPublicInputsV1,
    rules: &PrivateNovPaymentRules<'_>,
    approval: &PrivateNovPaymentApproval<'_>,
    payment: &PrivateNovPaymentWitnessV1<'_>,
    column_bytes: NonZeroUsize,
) -> Result<Vec<u8>> {
    let (geometry, fee) = rules.wallet_parameters(public)?;
    let signed_message =
        Zeroizing::new(public.checked_private_signing_bytes(approval.intent, payment)?);
    let paths = resolver.read_private_spend_proof_paths(
        public,
        approval.intent,
        payment.consumed,
        geometry,
    )?;
    let inputs: Vec<_> = payment
        .input_nullifier_keys
        .iter()
        .zip(&paths.notes)
        .map(|(&nullifier_seed, state_path)| NovWalletInputPath {
            nullifier_seed,
            state_path,
        })
        .collect();
    prover.prove_wallet(
        geometry,
        public,
        fee,
        &NovWalletProofWitness {
            public_key: approval.public_key,
            signature: approval.signature,
            signed_message: &signed_message,
            payment,
            inputs: &inputs,
            controller_recovery: paths.controller_recovery,
            controller_length_path: &paths.controller_length,
            controller_page_path: &paths.controller_page,
        },
        column_bytes,
    )
}
