//! Uses the application's retained, already authenticated native client.
//! This module never dials a peer or owns a second endpoint.
use crate::{
    prove_local_private_payment, AssetSpendIntentV3, LocalPrivateNovWitness, PrivateNovProofPaths,
};
use anyhow::{Context, Result};
use novovm_exec::nov_payment_proof::NovPaymentProofSession;
use novovm_node::native_pipeline::{
    business::nov_privacy::note_state::PrivateNovPaymentRules,
    consensus::business_activation::BusinessActivationConfig, persistence::PacketBudget,
};
use novovm_protocol::native_query::{AccountId, Query};
use novovm_protocol::private_nov::{PrivateNovPublicInputsV1, PrivateNovTransactionV1};
use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
use std::num::NonZeroUsize;
use zeroize::Zeroizing;

pub use crate::PrivateNovPaymentApproval;
/// Local custody only. These types never authorize broadcast or ledger writes.
pub use novovm_node::native_pipeline::business::nov_privacy::{
    LocalSpendReview, VerifiedFeeSealedOriginBatch,
};
pub use novovm_wallet_cold::ApprovedPayment;

pub use novovm_node::native_pipeline::consensus::statement::{
    ParentPoint as ReviewedParent, VerifiedReceiptFinality,
};
pub use novovm_node::native_pipeline::service::client::{
    NativeApplicationClient, PreparedApplicationInput, PreparedQuery,
};
pub use novovm_node::native_pipeline::service::network::{
    verify_installed_private_payment_archive, verify_installed_receipt_proof,
    InstalledNovRecipientState,
};
pub use novovm_protocol::native_query::{Answer, AssetState, Balance, ReceiptState, Response};

/// Either outcome is final for this exact transaction. Neither proves the
/// completeness of an account's encrypted income or grants spend authority.
#[must_use]
pub enum FinalizedExecution {
    Succeeded(VerifiedReceiptFinality),
    Failed(VerifiedReceiptFinality),
}

/// Recheck an archived proof after restart without resubmitting, asking for a
/// key, or trusting a peer's JSON result. Use only for a supported receipt
/// codec with an exact-parent intent. Load the profile pin, transaction hash
/// (never the transport object ID) and parent from protected local review.
/// An error leaves the outcome unknown and must not trigger a new signature.
pub fn recover_reviewed_execution(
    profile: &std::path::Path,
    profile_sha256: &str,
    transaction: [u8; 32],
    reviewed: &ReviewedParent,
    proof: &[u8],
) -> Result<FinalizedExecution> {
    let verified =
        novovm_node::native_pipeline::service::network::verify_installed_receipt_at_parent(
            profile,
            profile_sha256,
            transaction,
            reviewed,
            proof,
        )?;
    Ok(execution_outcome(verified))
}

/// Use the same app-private state base as InstalledUcaAuthority. The native
/// owner supplies all pins and paths. Missing headers never trigger a HOME lookup.
pub fn recover_reviewed_execution_in(
    profile: &std::path::Path,
    profile_sha256: &str,
    state_dir: &std::path::Path,
    transaction: [u8; 32],
    reviewed: &ReviewedParent,
    proof: &[u8],
) -> Result<FinalizedExecution> {
    let verified =
        novovm_node::native_pipeline::service::network::verify_installed_receipt_at_parent_in(
            profile,
            profile_sha256,
            state_dir,
            transaction,
            reviewed,
            proof,
        )?;
    Ok(execution_outcome(verified))
}

fn execution_outcome(verified: VerifiedReceiptFinality) -> FinalizedExecution {
    if verified.receipt().success {
        FinalizedExecution::Succeeded(verified)
    } else {
        FinalizedExecution::Failed(verified)
    }
}

// The Wallet SDK must not expose direct balance reads or a cleartext
// submission fallback. Keep the historical 20-byte account ABI separate.
#[cfg(not(feature = "k13-uca32"))]
use {
    anyhow::anyhow,
    novovm_exec::uca_spend::SignatureCheckedAssetSpendV3,
    novovm_protocol::native_query::AssetReadIntentV2,
    novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3},
    std::sync::Arc,
};

#[cfg(not(feature = "k13-uca32"))]
pub fn prepare_balance(
    client: &mut NativeApplicationClient,
    account: AccountId,
) -> Result<PreparedQuery> {
    client.prepare_query(Query::NovBalance { account })
}

#[cfg(not(feature = "k13-uca32"))]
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
#[cfg(not(feature = "k13-uca32"))]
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

/// Authenticate a receiving credential at the pinned economic snapshot.
/// Returns the view epoch and public claim digest, never a signing handle.
/// Use for new receipts, not for decrypting historical notes after rotation.
pub fn verify_current_view_at(
    resolver: &mut InstalledNovRecipientState,
    verifier: &novovm_exec::pq_signature::MldsaRuntime,
    economic_pin: [u8; 32],
    expected_root: [u8; 32],
    selected_account: &AccountId,
    recipient: &crate::SignedNovViewingKey<'_>,
) -> Result<(u64, [u8; 32])> {
    anyhow::ensure!(
        recipient.claim.account == *selected_account,
        "wrong view recipient"
    );
    let (at, epoch, digest) =
        resolver.current_view_at(economic_pin, expected_root, recipient.claim)?;
    crate::verify_receiving_viewing_key(
        verifier,
        &crate::ExpectedNovRecipientAuthority {
            chain_id: at.chain_id,
            genesis: &at.genesis,
            account: selected_account,
            active: at.active,
            authorization_epoch: at.authorization_epoch,
            management_key_ref: at.management_key_ref,
        },
        recipient,
    )?;
    Ok((epoch, digest))
}

/// Prepare encrypted recovery data using the controller record authenticated by
/// the existing installed chain follower. This lookup stays local.
pub fn prepare_private_note_from_installed_state(
    resolver: &mut InstalledNovRecipientState,
    verifier: &novovm_exec::pq_signature::MldsaRuntime,
    economic_pin: [u8; 32],
    expected_root: [u8; 32],
    selected_account: &AccountId,
    recipient: &crate::SignedNovViewingKey<'_>,
    amount: u128,
) -> Result<crate::PreparedPrivateNote> {
    anyhow::ensure!(
        &recipient.claim.account == selected_account,
        "NOV viewing claim is for a different receiving account"
    );
    let (authority, _, _) =
        resolver.current_view_at(economic_pin, expected_root, recipient.claim)?;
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

/// Keep separate proving and verifying sessions on the wallet's qualified runtime.
pub struct PrivatePaymentProofSessions<'a> {
    pub prover: &'a mut NovPaymentProofSession,
    pub verifier: &'a mut NovPaymentProofSession,
    pub column_bytes: NonZeroUsize,
}

/// Only the canonical encrypted wire transaction and its receipt identity.
pub struct VerifiedWalletPrivatePayment {
    transaction: Vec<u8>,
    payment_digest: [u8; 32],
}

impl VerifiedWalletPrivatePayment {
    pub fn into_parts(self) -> (Vec<u8>, [u8; 32]) {
        (self.transaction, self.payment_digest)
    }
}

/// Resolve the approved spend against the local verified chain, call the
/// wallet's protected signer, prove, and verify the resulting public wire in a
/// separate AOEM session. The signer retains custody of its key.
pub fn finish_approved_private_payment(
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    public: PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &BusinessActivationConfig),
    approved: ApprovedPayment,
    witness: &LocalPrivateNovWitness<'_>,
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<VerifiedWalletPrivatePayment> {
    let (rules, activation) = profile;
    sessions.prover.require_wallet_prover()?;
    let (intent, public_key) = approved.spend_identity();
    let public_key = <&[u8; MLDSA65_PUBLIC_KEY_BYTES]>::try_from(public_key)
        .context("approved NOV spend does not use an ML-DSA-65 public key")?;
    let paths = resolver.read_private_spend_proof_paths(
        &public,
        intent,
        witness.payment.consumed,
        rules,
        activation,
    )?;
    let (geometry, fee) = rules.wallet_parameters(&public)?;
    fee.check_private_witness(intent, witness.payment)?;
    witness.verify_input_custody(public.chain_id, &public.genesis)?;
    let (context, transcript) = approved.private_signing_request(&public, witness.payment)?;
    let transcript = Zeroizing::new(transcript);
    let signature = Zeroizing::new(sign(public_key, context, &transcript)?);
    drop(transcript);
    let proof = prove_local_private_payment(
        sessions.prover,
        &public,
        (geometry, fee),
        &PrivateNovPaymentApproval {
            intent,
            public_key,
            signature: &signature,
        },
        witness,
        &PrivateNovProofPaths {
            notes: &paths.notes,
            controller_recovery: paths.controller_recovery,
            controller_length: &paths.controller_length,
            controller_page: &paths.controller_page,
        },
        sessions.column_bytes,
    )?;
    drop(signature);

    let maximum = PacketBudget::default().max_transaction_bytes;
    let transaction =
        approved.assemble_private_payment(public, witness.payment, &proof, maximum)?;
    let encoded = PrivateNovTransactionV1::decode(&transaction, maximum)?;
    let payment_digest = encoded.public.digest()?;
    let policy_digest = fee.digest(
        encoded.public.chain_id,
        &encoded.public.genesis,
        &encoded.public.effect_contract,
    )?;
    sessions
        .verifier
        .verify(geometry, payment_digest, policy_digest, encoded.proof)?;
    Ok(VerifiedWalletPrivatePayment {
        transaction,
        payment_digest,
    })
}

/// Check the signed note transition on this wallet's installed finalized state.
/// Returns no broadcastable artifact. The openings and the payer stay local.
pub fn verify_local_private_spend_from_installed_state(
    resolver: &mut InstalledNovRecipientState,
    verifier: &novovm_exec::pq_signature::MldsaRuntime,
    public: &PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &BusinessActivationConfig),
    approval: &PrivateNovPaymentApproval<'_>,
    witness: &novovm_protocol::private_nov::PrivateNovPaymentWitnessV1<'_>,
) -> Result<()> {
    let (rules, activation) = profile;
    resolver.read_private_spend_proof_paths(
        public,
        approval.intent,
        witness.consumed,
        rules,
        activation,
    )?;
    let (_, fee) = rules.wallet_parameters(public)?;
    approval.verify_local(verifier, public, fee, witness)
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

/// Opaque encrypted record authenticated at the current UCA head.
/// No debit or signing capability. Routing policy must be independently pinned.
pub struct HeadIncome {
    height: u64,
    block_hash: [u8; 32],
    state_root: [u8; 32],
    count: u64,
    ciphertext: [u8; 768],
}

impl HeadIncome {
    pub fn position(&self) -> (u64, [u8; 32], [u8; 32], u64) {
        (self.height, self.block_hash, self.state_root, self.count)
    }

    pub fn ciphertext(&self) -> &[u8; 768] {
        &self.ciphertext
    }
}

pub fn verify_head_income(
    directory: &novovm_node::native_pipeline::service::network::InstalledUcaAuthority,
    route_domain: [u8; 32],
    routing_commitment: [u8; 32],
    modulus: &[u8; 384],
    proof: &[u8],
) -> Result<HeadIncome> {
    let (height, block_hash, state_root, count, ciphertext) =
        directory.verify_head_income(route_domain, routing_commitment, modulus, proof)?;
    Ok(HeadIncome {
        height,
        block_hash,
        state_root,
        count,
        ciphertext,
    })
}

pub mod certified_k13;
pub mod classic;
pub mod funding;
pub mod income_directory;
pub mod linked_transport;
