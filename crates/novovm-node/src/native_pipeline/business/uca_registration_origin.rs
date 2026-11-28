//! Verify a holder's claimed birth position against original chain evidence.
use super::{direct_nov_fee::DirectNovFeePolicy, uca_registration as registration};
use crate::native_pipeline::{
    consensus::{
        statement::{finalized_header, ParentPoint},
        wire::{Context as VoteContext, ValidatorSet},
    },
    execution::plan::{ordered_receipt_commitment, BatchContext},
};
use anyhow::{ensure, Context, Result};
use novovm_exec::uca_registration::VerifiedUcaRegistrationV1;
use novovm_protocol::{
    uca_number::UcaOriginV1,
    uca_registration::{RegistrationCommand, UcaOriginClaimV1, UcaRegistrationIntentV1},
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(crate) fn origin_parent(
    parent: ParentPoint,
) -> novovm_protocol::uca_registration::UcaOriginParentV1 {
    novovm_protocol::uca_registration::UcaOriginParentV1 {
        height: parent.height,
        block_hash: parent.block_hash,
        state_root: parent.state_root,
        receipt_batch_commitment: parent.receipt_batch_commitment,
        state_version: parent.state_version,
        decision_hash: parent.decision_hash,
    }
}

pub(crate) struct RegistrationOriginTrust {
    pub(crate) domain: VoteContext,
    pub(crate) genesis_parent: ParentPoint,
    pub(crate) validators: Arc<ValidatorSet>,
    pub(crate) policy: DirectNovFeePolicy,
    /// Sorted by the original manifest's bytewise identity order.
    pub(crate) genesis_identities: Vec<(String, [u8; 32])>,
}

pub(crate) struct VerifiedOriginClaim {
    pub(crate) origin: UcaOriginV1,
    /// None only for a founder from the verified genesis manifest.
    pub(crate) registration_digest: Option<[u8; 32]>,
}

pub(crate) fn verify_origin_claim(
    proof: &VerifiedUcaRegistrationV1,
    context: &BatchContext,
    trust: Option<&RegistrationOriginTrust>,
) -> Result<VerifiedOriginClaim> {
    let trust = trust.context("missing original chain trust for UCA origin")?;
    let current = proof.intent();
    ensure!(
        proof.command() == RegistrationCommand::ClaimOrigin
            && current.chain_id == trust.domain.chain_id
            && current.genesis == trust.domain.genesis_config_commitment
            && context.chain_id == current.chain_id
            && context.genesis_config_commitment == current.genesis
            && context.protocol_commitment == trust.domain.protocol_commitment
            && context.height == proof.height(),
        "UCA origin claim outside its original domain"
    );
    let claim = proof
        .origin_claim()
        .context("missing signed UCA origin evidence")?;
    verify_evidence(current, proof.public_key(), context, trust, claim)
}

fn verify_evidence(
    current: &UcaRegistrationIntentV1,
    signing_key: &[u8],
    context: &BatchContext,
    trust: &RegistrationOriginTrust,
    claim: &UcaOriginClaimV1,
) -> Result<VerifiedOriginClaim> {
    let origin = claim.origin;
    ensure!(
        origin.height < context.height,
        "origin claim does not precede its execution"
    );
    let registration_digest = if let Some(old) = &claim.registration {
        let intent = &old.intent;
        ensure!(
            origin.height != 0
                && origin.index == 0
                && intent.chain_id == current.chain_id
                && intent.genesis == current.genesis
                && intent.identity == current.identity
                && intent.primary_key_ref == current.primary_key_ref
                && (intent.valid_from_height..intent.valid_until_height).contains(&origin.height),
            "historical registration subject or validity mismatch"
        );
        let p = &old.parent;
        let parent = ParentPoint {
            height: p.height,
            block_hash: p.block_hash,
            state_root: p.state_root,
            receipt_batch_commitment: p.receipt_batch_commitment,
            state_version: p.state_version,
            decision_hash: p.decision_hash,
        };
        ensure!(
            parent.height != 0 || parent == trust.genesis_parent,
            "historical registration has a foreign genesis parent"
        );
        // The current resident's original fixed validator set authenticates every
        // historical header. Its signed block statement binds every parent field.
        let domain = VoteContext {
            height: origin.height,
            parent_block_hash: parent.block_hash,
            parent_decision_hash: parent.decision_hash,
            ..trust.domain
        };
        let certified =
            finalized_header::verify(&old.finalized_header, &trust.validators, domain, &parent)?;
        ensure!(
            registration::matches_profile(certified.execution_context(), &trust.policy)?,
            "original registration effect contract differs from the approved business profile"
        );
        Some(verify_origin_receipt(
            intent,
            old.original_number,
            &certified,
        )?)
    } else {
        let row = trust
            .genesis_identities
            .get(usize::try_from(origin.index)?)
            .context("genesis UCA rank outside manifest")?;
        let key_digest: [u8; 32] = Sha256::digest(signing_key).into();
        ensure!(
            origin.height == 0 && row.0 == current.identity.as_str() && row.1 == key_digest,
            "genesis UCA rank, identity or original key mismatch"
        );
        None
    };
    Ok(VerifiedOriginClaim {
        origin,
        registration_digest,
    })
}

/// Reconstruct the only original registration receipt for this verified V5–V7 block.
pub(crate) fn verify_origin_receipt(
    intent: &UcaRegistrationIntentV1,
    original_number: Option<u64>,
    header: &finalized_header::VerifiedHeader,
) -> Result<[u8; 32]> {
    let execution = header.execution_context();
    ensure!(
        registration::is_profile(execution)
            && header.transaction_count() == 1
            && intent.chain_id == execution.chain_id
            && intent.genesis == execution.genesis_config_commitment
            && (intent.valid_from_height..intent.valid_until_height).contains(&execution.height),
        "certified header is not an original registration for this domain and height"
    );
    let digest: [u8; 32] = Sha256::digest(intent.signing_bytes()?).into();
    let receipt = match (execution.semantic_version, original_number) {
        (
            registration::REGISTRATION_SEMANTIC_VERSION
            | registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION,
            None,
        ) => registration::receipt(digest),
        (registration::NUMBERED_REGISTRATION_SEMANTIC_VERSION, Some(number)) => {
            registration::numbered_receipt(digest, number)
        }
        _ => anyhow::bail!("invalid receipt version for original registration"),
    };
    ensure!(
        ordered_receipt_commitment(execution.receipt_codec, &[receipt])
            == header.point().receipt_batch_commitment,
        "certified receipt does not contain the original registration intent"
    );
    Ok(digest)
}
