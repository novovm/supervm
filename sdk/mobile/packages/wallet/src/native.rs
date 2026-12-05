//! Uses the application's retained, already authenticated native client.
//! This module never dials a peer or owns a second endpoint.
use crate::{
    prove_local_private_payment, AssetSpendIntentV3, LocalPrivateNovWitness, PrivateNovProofPaths,
};
use anyhow::{anyhow, Context, Result};
use novovm_exec::nov_payment_proof::{
    NovB2WalletApproval, NovPaymentProofSession, NovWalletInputPath,
};
use novovm_exec::uca_spend::SignatureCheckedAssetSpendV3;
use novovm_node::native_pipeline::{
    business::nov_privacy::note_state::PrivateNovPaymentRules,
    consensus::business_activation::BusinessActivationConfig, persistence::PacketBudget,
};
use novovm_protocol::native_query::{AccountId, AssetReadIntentV2, Query};
use novovm_protocol::private_nov::{PrivateNovPublicInputsV1, PrivateNovTransactionV1};
use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
use novovm_protocol::uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3};
use std::num::NonZeroUsize;
use std::sync::Arc;
use zeroize::Zeroizing;

pub use crate::PrivateNovPaymentApproval;
pub use novovm_wallet_cold::ApprovedPayment;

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

/// Prepare an offline, owner-signed authorization for the same hidden note
/// and one-time key that will be used in B2 proving after finalization.
#[allow(clippy::too_many_arguments)]
pub fn prepare_approved_private_b2_grant(
    resolver: &mut InstalledNovRecipientState,
    verifier: &mut NovPaymentProofSession,
    public: &PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &BusinessActivationConfig),
    approved: &ApprovedPayment,
    payment: &novovm_protocol::private_nov::PrivateNovPaymentWitnessV1<'_>,
    one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    grant_salt: &[u8; 32],
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<Vec<u8>> {
    use novovm_protocol::private_nov_b2::{GrantIntent, SignedGrant, GRANT_CONTEXT};

    verifier.require_b2()?;
    let (rules, activation) = profile;
    anyhow::ensure!(
        rules.uses_halo2_b2(),
        "verified payment rules do not select NOV B2"
    );
    let (controller, public_key) = approved.spend_identity();
    let public_key = <&[u8; MLDSA65_PUBLIC_KEY_BYTES]>::try_from(public_key)
        .context("NOV B2 controller does not use an ML-DSA-65 public key")?;
    let [note] = payment.consumed else {
        anyhow::bail!("NOV B2 grant requires one consumed note");
    };
    resolver.read_private_spend_proof_paths(
        public,
        controller,
        payment.consumed,
        rules,
        activation,
    )?;
    let intent = GrantIntent::for_payment(
        public,
        controller,
        &note.output.note_commitment,
        one_time_key,
        grant_salt,
    )?;
    let message = intent.signing_bytes()?;
    let signature = Zeroizing::new(sign(public_key, GRANT_CONTEXT, &message)?);
    let grant = SignedGrant {
        intent,
        public_key,
        signature: &signature,
    };
    verifier.verify_b2_grant(&grant)?;
    Ok(grant.encode()?)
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
    fee.check_allocations(intent.amount, witness.payment.fee_outputs)?;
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

/// Complete a B2 payment using a one-time key and a grant already present at
/// the authenticated parent. As with the legacy entry, the signer keeps custody.
#[allow(clippy::too_many_arguments)]
pub fn finish_approved_private_payment_b2(
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    public: PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &BusinessActivationConfig),
    approved: ApprovedPayment,
    witness: &LocalPrivateNovWitness<'_>,
    one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    grant_salt: &[u8; 32],
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<VerifiedWalletPrivatePayment> {
    use novovm_protocol::private_nov_b2;
    let (rules, activation) = profile;
    sessions.prover.require_b2()?;
    sessions.verifier.require_b2()?;
    let (intent, _) = approved.spend_identity();
    let payment = witness.payment;
    let (paths, grant_path) = resolver.read_private_b2_spend_paths(
        &public,
        intent,
        payment.consumed,
        one_time_key,
        grant_salt,
        rules,
        activation,
    )?;
    let (_, fee) = rules.wallet_parameters(&public)?;
    fee.check_allocations(intent.amount, payment.fee_outputs)?;
    // Check local openings and the approved spend before asking for a signature.
    let _checked = Zeroizing::new(public.checked_private_signing_bytes(intent, payment)?);
    let note = payment
        .consumed
        .first()
        .context("verified B2 input missing")?;
    let nullifier_key =
        witness
            .viewing_key
            .nullifier_key(public.chain_id, &public.genesis, &note.opening.owner)?;
    anyhow::ensure!(
        payment.input_nullifier_keys.first().copied() == Some(&*nullifier_key),
        "NOV B2 viewing key differs from the approved input"
    );
    let seed = witness.viewing_key.protected_seed();
    let fee_digest = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
    let statement = private_nov_b2::statement(&public, &fee_digest, one_time_key)?;
    let signature = Zeroizing::new(sign(
        one_time_key,
        private_nov_b2::SPEND_CONTEXT,
        &statement,
    )?);
    let proof = sessions.prover.prove_b2(
        &public,
        fee,
        &NovB2WalletApproval {
            intent,
            public_key: one_time_key,
            signature: &signature,
            grant_salt,
            grant_path: &grant_path,
        },
        payment,
        &NovWalletInputPath {
            nullifier_seed: &seed,
            state_path: paths
                .notes
                .first()
                .context("verified B2 note path missing")?,
        },
        paths.controller_recovery,
        &paths.controller_length,
        &paths.controller_page,
    )?;
    let maximum = PacketBudget::default().max_transaction_bytes;
    let transaction = approved.assemble_private_payment(public, payment, &proof, maximum)?;
    let encoded = PrivateNovTransactionV1::decode(&transaction, maximum)?;
    sessions.verifier.verify_b2(&encoded, fee_digest)?;
    let payment_digest = encoded.public.digest()?;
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
