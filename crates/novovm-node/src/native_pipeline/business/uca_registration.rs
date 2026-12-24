//! Prepare the initial identity effect from the original captured state.
mod allocation;
pub(crate) mod origin_batch;
pub(crate) mod paid_enrollment;
use super::{
    record_pages, uca_identity::identity_prefix, uca_spend_state::identity_record_changes,
};
use crate::native_pipeline::{
    execution::plan::{
        BatchContext, BatchPlan, BoundBatchCapture, OwnedBatchInput, PlanBudget,
        UnpublishedBatchEffects,
    },
    state::{
        frontier::{CaptureBudget, DeclaredAccess, OwnedStateInput},
        tree::{NodeHash, StateChange},
    },
};
pub(crate) use allocation::numbered_declarations;
pub(super) use allocation::RegistrationCapture;
use anyhow::{ensure, Result};
use novovm_adapter_api::unified_account::{
    UcaAccount, UcaKeyAlgo, UcaKeyProofType, UcaPrimaryKeyBinding, UcaStatus,
};
use novovm_exec::{uca_registration::VerifiedUcaRegistrationV1, AoemExecFacade};
use novovm_protocol::uca_registration::{
    RegistrationCommand, SignedUcaRegistrationV1, UcaRegistrationIntentV1,
};
pub(crate) use origin_batch::ORIGIN_REGISTRATION_ROW_KEYS;
use sha2::{Digest, Sha256};

/// A permanent conflict established by authenticated parent state.
#[derive(Debug)]
pub(crate) struct IdentityAlreadyRegistered;
impl std::fmt::Display for IdentityAlreadyRegistered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UCA identity already registered")
    }
}
impl std::error::Error for IdentityAlreadyRegistered {}

pub const REGISTRATION_SEMANTIC_VERSION: u32 = 5;
pub const DEVICE_REPLACEMENT_SEMANTIC_VERSION: u32 = 6;

pub const NUMBERED_REGISTRATION_SEMANTIC_VERSION: u32 = 7;
pub const ORIGIN_REGISTRATION_SEMANTIC_VERSION: u32 = 8;
pub const PERSISTENT_DEVICE_GRANT_SEMANTIC_VERSION: u32 = 9;

pub fn program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-identity-and-application/v5").into()
}

pub fn receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-identity-and-application/receipt/v5").into()
}

pub fn effect_contract(policy: &super::direct_nov_fee::DirectNovFeePolicy) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/native-identity-and-application/effects/v5\0");
    hash.update(super::uca_application::application_effect_contract_v1(
        policy,
    )?);
    hash.update(program_id());
    hash.update(receipt_codec());
    hash.update(b"NUIR1-NUIE1;MLDSA65-self-derived-root;one-registration;all-identity-pages-absent;no-spend-authority;application-original-binding\0");
    Ok(hash.finalize().into())
}

pub fn replacement_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-identity-and-device-replacement/v6").into()
}

pub fn replacement_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/native-identity-and-device-replacement/effects/v6\0");
    hash.update(effect_contract(policy)?);
    hash.update(replacement_program_id());
    hash.update(receipt_codec());
    hash.update(b"NUAP1-ReplaceDevice;primary-revoke-and-successor-authorize;two-revision-cas;same-parent;distinct-touched-selectors;atomic-all-or-reject;active-successor-at-execution;primary-receipt\0");
    Ok(hash.finalize().into())
}

pub fn numbered_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-numbered-registration/v7").into()
}

pub fn numbered_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-numbered-registration/receipt/v7").into()
}

pub fn numbered_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/native-numbered-registration/effects/v7\0");
    hash.update(replacement_effect_contract(policy)?);
    hash.update(numbered_program_id());
    hash.update(numbered_receipt_codec());
    hash.update(b"NUIR1-auto-NUIR2-original-active-binding-claim;NUIE2;number-v1:next-u64be,identity-u8len-ascii=>u64be,number-u64be=>ascii;skip-occupied-legacy-decimal-and-uca-decimal;no-grant-mutation\0");
    hash.update(super::uca_number::ORDINARY_UCA_NUMBER_MIN.to_be_bytes());
    hash.update(super::uca_number::ORDINARY_UCA_NUMBER_MAX.to_be_bytes());
    crate::native_pipeline::consensus::proposal_time::bind_rules(&mut hash);
    Ok(hash.finalize().into())
}

pub fn origin_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-origin-registration/v8").into()
}

pub fn origin_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-origin-registration/receipt/v8").into()
}

pub fn origin_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/native-origin-registration/effects/v8\0");
    hash.update(numbered_effect_contract(policy)?);
    hash.update(origin_program_id());
    hash.update(origin_receipt_codec());
    hash.update(novovm_protocol::uca_number::ORIGIN_DISPLAY_FORMAT_DOMAIN);
    hash.update(b"NUIR1-current-height-raw-tx-index;NUIR3-certified-original-height-index;NUIE3-intent-sha256-origin-u64be-u32be;uca-number/v2/identity,origin;active-original-binding;reject-v1-assigned;atomic-unique-per-batch\0");
    Ok(hash.finalize().into())
}

pub fn persistent_device_grant_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/native-persistent-device-grant/v9").into()
}

pub const FIRST_ENROLLMENT_SEMANTIC_VERSION: u32 = 11;
pub const FOUNDER_ENROLLMENT_SEMANTIC_VERSION: u32 = 12;
pub const PHONE_REPLACEMENT_SEMANTIC_VERSION: u32 = 13;
pub const PHONE_RECOVERY_SEMANTIC_VERSION: u32 = 14;

pub fn founder_enrollment_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/first-enrollment/founder/v12").into()
}

pub fn founder_enrollment_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/uca/first-enrollment/economic-two-proof-receipt/v2").into()
}

pub fn founder_enrollment_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/first-enrollment/founder/effects/v12\0");
    hash.update(first_enrollment_effect_contract(policy)?);
    hash.update(founder_enrollment_program_id());
    hash.update(founder_enrollment_receipt_codec());
    hash.update(b"height1:genesis-founder,novonet-and-local-novochat-device,signed-founder-wallet,same-transaction-identity-proof-index-0,receiving-proof-index-1,no-fee,no-mint,no-airdrop-index;later:NUIR06,owner-network-device,local-novochat-device-when-selected,asset-key,sponsor-current-nonce,one-treasury-fee,ordered-mint,unique-receiving-origin\0");
    hash.update(
        (novovm_protocol::native_economics::MAX_ECONOMIC_ENROLLMENT_BYTES as u64).to_be_bytes(),
    );
    Ok(hash.finalize().into())
}

pub(crate) fn phone_replacement_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/economic-phone-replacement/v13").into()
}

pub(crate) fn phone_replacement_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/economic-phone-replacement/effects/v13\0");
    hash.update(founder_enrollment_effect_contract(policy)?);
    hash.update(phone_replacement_program_id());
    hash.update(b"NUAP1-ReplacePhoneDevice;novonet-self-and-novochat-self;one-root-signature;four-revision-cas;same-parent;atomic-revoke-both-and-authorize-both;primary-receipt\0");
    Ok(hash.finalize().into())
}

pub(crate) fn phone_recovery_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/economic-phone-recovery/v14").into()
}

pub(crate) fn phone_recovery_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/economic-phone-recovery/effects/v14\0");
    hash.update(phone_replacement_effect_contract(policy)?);
    hash.update(phone_recovery_program_id());
    hash.update(b"h1-device-matches-approved-genesis-founder-transport;dual-scope-enrollment-records-phone-key-ref;atomic-replacement-updates-matching-ref;same-parent;node-only-no-ref\0");
    Ok(hash.finalize().into())
}

pub const DEFERRED_ENROLLMENT_VERSION: u32 = 16;

pub(crate) fn deferred_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    Ok(deferred_effect_from_parent(phone_recovery_effect_contract(
        policy,
    )?))
}

pub(crate) fn deferred_effect_from_parent(previous: NodeHash) -> NodeHash {
    Sha256::new()
        .chain_update(b"novovm/uca/v16/ordered-identity-and-deferred-reward/v1")
        .chain_update(previous)
        .finalize()
        .into()
}

pub(crate) fn supports_deferred_enrollment(context: &BatchContext) -> bool {
    use novovm_protocol::nov_network;
    context.chain_id == nov_network::CHAIN_ID
        && context.genesis_config_commitment == nov_network::GENESIS
        && context.protocol_commitment == nov_network::PROTOCOL
        && context.business_program == phone_recovery_program_id()
        && context.semantic_version == DEFERRED_ENROLLMENT_VERSION
        && context.receipt_codec == founder_enrollment_receipt_codec()
        && context.height > 1
}

pub(crate) fn supports_phone_recovery(context: &BatchContext) -> bool {
    supports_deferred_enrollment(context)
        || context.protocol_commitment
            == crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment()
            && context.business_program == phone_recovery_program_id()
            && context.semantic_version == PHONE_RECOVERY_SEMANTIC_VERSION
            && context.receipt_codec == founder_enrollment_receipt_codec()
}

pub(crate) fn supports_phone_replacement(context: &BatchContext) -> bool {
    supports_phone_recovery(context)
        || (context.protocol_commitment
        == crate::native_pipeline::service::config::phone_replacement_genesis_protocol_commitment()
        && context.business_program == phone_replacement_program_id()
        && context.semantic_version == PHONE_REPLACEMENT_SEMANTIC_VERSION
        && context.receipt_codec == founder_enrollment_receipt_codec())
}

pub(crate) fn supports_founder_enrollment(context: &BatchContext) -> bool {
    context.height == 1 && is_economic_enrollment_profile(context)
}

pub(crate) fn supports_paid_enrollment(context: &BatchContext) -> bool {
    context.height > 1 && is_economic_enrollment_profile(context)
}

pub(crate) fn is_economic_enrollment_profile(context: &BatchContext) -> bool {
    supports_phone_replacement(context)
        || (context.protocol_commitment
            == crate::native_pipeline::service::config::economic_genesis_protocol_commitment()
            && context.business_program == founder_enrollment_program_id()
            && context.semantic_version == FOUNDER_ENROLLMENT_SEMANTIC_VERSION
            && context.receipt_codec == founder_enrollment_receipt_codec())
}

pub fn first_enrollment_program_id() -> NodeHash {
    Sha256::digest(b"novovm/uca/first-enrollment/v11").into()
}

pub fn first_enrollment_receipt_codec() -> NodeHash {
    Sha256::digest(b"novovm/uca/first-enrollment/receipt/v11").into()
}

pub fn first_enrollment_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/first-enrollment/effects/v11\0");
    hash.update(persistent_device_grant_effect_contract(policy)?);
    hash.update(first_enrollment_program_id());
    hash.update(first_enrollment_receipt_codec());
    hash.update(b"NUIR4:NUIE4:raw-sha256,intent-sha256,grant-id,origin;original-identity-and-origin-mappings;empty-grant-pages:authorize-revision-1;single-commit\0");
    hash.update((novovm_protocol::uca_enrollment::MAX_FIRST_ENROLLMENT_BYTES as u64).to_be_bytes());
    Ok(hash.finalize().into())
}

pub(crate) fn supports_first_enrollment(context: &BatchContext) -> bool {
    is_economic_enrollment_profile(context)
        || (context.business_program == first_enrollment_program_id()
            && context.semantic_version == FIRST_ENROLLMENT_SEMANTIC_VERSION
            && context.receipt_codec == first_enrollment_receipt_codec())
}

pub(crate) fn permits_expanded_registration_row(context: &BatchContext, row: &[u8]) -> bool {
    (is_economic_enrollment_profile(context)
        && novovm_protocol::native_economics::reward::packet::bounded_wire(row))
        || (supports_origin_registration(context)
            && novovm_protocol::uca_registration::is_origin_claim(row)
            && row.len() <= novovm_protocol::uca_registration::MAX_ORIGIN_CLAIM_BYTES)
        || (supports_first_enrollment(context)
            && novovm_protocol::uca_enrollment::is_first_enrollment(row)
            && row.len() <= novovm_protocol::uca_enrollment::MAX_FIRST_ENROLLMENT_BYTES)
}

pub fn persistent_device_grant_effect_contract(
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<NodeHash> {
    let mut hash = Sha256::new();
    hash.update(b"novovm/uca/native-persistent-device-grant/effects/v9\0");
    hash.update(origin_effect_contract(policy)?);
    hash.update(persistent_device_grant_program_id());
    hash.update(b"NUAP1-Authorize-and-ReplaceDevice-zero-expiry-means-no-cutoff;existing-window-and-revision-rules\0");
    Ok(hash.finalize().into())
}

pub(crate) fn supports_persistent_device_grants(context: &BatchContext) -> bool {
    supports_first_enrollment(context)
        || (context.business_program == persistent_device_grant_program_id()
            && context.semantic_version == PERSISTENT_DEVICE_GRANT_SEMANTIC_VERSION
            && context.receipt_codec == origin_receipt_codec())
}

pub(crate) fn supports_origin_registration(context: &BatchContext) -> bool {
    supports_persistent_device_grants(context)
        || context.business_program == origin_program_id()
            && context.semantic_version == ORIGIN_REGISTRATION_SEMANTIC_VERSION
            && context.receipt_codec == origin_receipt_codec()
}
pub(crate) fn supports_numbered_registration(context: &BatchContext) -> bool {
    context.business_program == numbered_program_id()
        && context.semantic_version == NUMBERED_REGISTRATION_SEMANTIC_VERSION
        && context.receipt_codec == numbered_receipt_codec()
}

pub(crate) fn supports_device_replacement(context: &BatchContext) -> bool {
    supports_origin_registration(context)
        || supports_numbered_registration(context)
        || context.business_program == replacement_program_id()
            && context.semantic_version == DEVICE_REPLACEMENT_SEMANTIC_VERSION
            && context.receipt_codec == receipt_codec()
}

pub(crate) fn is_profile(context: &BatchContext) -> bool {
    (context.business_program == program_id()
        && context.semantic_version == REGISTRATION_SEMANTIC_VERSION
        && context.receipt_codec == receipt_codec())
        || supports_device_replacement(context)
}

pub(crate) fn matches_profile(
    context: &BatchContext,
    policy: &super::direct_nov_fee::DirectNovFeePolicy,
) -> Result<bool> {
    Ok(is_profile(context)
        && context.effect_contract
            == if supports_deferred_enrollment(context) {
                deferred_effect_contract(policy)?
            } else if supports_phone_recovery(context) {
                phone_recovery_effect_contract(policy)?
            } else if supports_phone_replacement(context) {
                phone_replacement_effect_contract(policy)?
            } else if is_economic_enrollment_profile(context) {
                founder_enrollment_effect_contract(policy)?
            } else if supports_first_enrollment(context) {
                first_enrollment_effect_contract(policy)?
            } else if supports_persistent_device_grants(context) {
                persistent_device_grant_effect_contract(policy)?
            } else if supports_origin_registration(context) {
                origin_effect_contract(policy)?
            } else if supports_numbered_registration(context) {
                numbered_effect_contract(policy)?
            } else if supports_device_replacement(context) {
                replacement_effect_contract(policy)?
            } else {
                effect_contract(policy)?
            })
}

pub(crate) fn receipt(proof_id: NodeHash) -> Vec<u8> {
    let mut encoded = b"NUIE\x01".to_vec();
    encoded.extend_from_slice(&proof_id);
    encoded
}

pub(crate) fn numbered_receipt(proof_id: NodeHash, number: u64) -> Vec<u8> {
    let mut encoded = b"NUIE\x02".to_vec();
    encoded.extend_from_slice(&proof_id);
    encoded.extend_from_slice(&number.to_be_bytes());
    encoded
}

/// A signature-checked registration plan bound to the resolved business profile.
pub struct RegistrationPlan {
    plan: BatchPlan,
    proof: VerifiedUcaRegistrationV1,
    budget: PlanBudget,
}

impl RegistrationPlan {
    pub(crate) fn prepare_batch(
        raws: Vec<Vec<u8>>,
        context: BatchContext,
        policy: &super::direct_nov_fee::DirectNovFeePolicy,
        budget: PlanBudget,
        owner: &AoemExecFacade,
        trust: Option<&super::uca_registration_origin::RegistrationOriginTrust>,
    ) -> Result<super::native_business::Plan> {
        if supports_origin_registration(&context) {
            return origin_batch::OriginPlan::prepare(raws, context, policy, budget, owner, trust)
                .map(super::native_business::Plan::OriginRegistration);
        }
        let [raw] = raws.try_into().map_err(|_: Vec<Vec<u8>>| {
            anyhow::anyhow!("historical registration requires one command")
        })?;
        Self::prepare(raw, context, policy, budget, owner)
            .map(super::native_business::Plan::Registration)
    }

    pub fn prepare(
        raw: Vec<u8>,
        context: BatchContext,
        policy: &super::direct_nov_fee::DirectNovFeePolicy,
        budget: PlanBudget,
        owner: &AoemExecFacade,
    ) -> Result<Self> {
        ensure!(
            !supports_origin_registration(&context) && matches_profile(&context, policy)?,
            "historical registration business contract mismatch"
        );
        ensure!(
            raw.len() <= budget.transaction_bytes && raw.len() <= budget.body_bytes,
            "registration body exceeds budget"
        );
        let (signed, command) = SignedUcaRegistrationV1::decode_command(&raw)?;
        let numbered = supports_numbered_registration(&context);
        ensure!(
            command == RegistrationCommand::Register
                || (command == RegistrationCommand::ClaimNumber && numbered),
            "UCA number claims are not active"
        );
        let proof = owner.verify_registration_command(
            command,
            signed,
            context.chain_id,
            context.genesis_config_commitment,
            context.height,
        )?;
        let declarations = if numbered {
            allocation::selection_declarations(proof.intent(), command)?
        } else {
            registration_declarations(proof.intent())?
        };
        let plan = BatchPlan::new(context, vec![raw], declarations, budget)?;
        Ok(Self {
            plan,
            proof,
            budget,
        })
    }

    pub fn plan(&self) -> &BatchPlan {
        &self.plan
    }

    pub(crate) fn begin_capture(self, budget: CaptureBudget) -> Result<RegistrationCapture> {
        RegistrationCapture::new(self, budget)
    }
}

/// Only the completed registration capture can construct this input. In V7 the
/// number is the first available slot discovered against the authenticated parent.
pub(crate) struct RegistrationInput {
    input: OwnedBatchInput,
    proof: VerifiedUcaRegistrationV1,
    number: Option<u64>,
}

impl RegistrationInput {
    pub(crate) fn plan(&self) -> &BatchPlan {
        self.input.plan()
    }
    pub(crate) fn execute(self) -> Result<ExecutedRegistration> {
        execute_captured(self.proof, self.input, self.number)
    }
}

fn execute_captured(
    proof: VerifiedUcaRegistrationV1,
    input: OwnedBatchInput,
    number: Option<u64>,
) -> Result<ExecutedRegistration> {
    let (changes, receipt) = if let Some(number) = number {
        let changes = allocation::numbered_changes(&proof, &input, number)?;
        (changes, numbered_receipt(proof.proof_id(), number))
    } else {
        ensure!(
            !supports_numbered_registration(input.plan().context()),
            "numbered registration missing allocation"
        );
        (
            register_identity(&proof, input.state_input(), input.plan().context())?,
            receipt(proof.proof_id()),
        )
    };
    Ok(ExecutedRegistration {
        effects: input.stage(&changes)?,
        receipts: vec![receipt],
    })
}

/// The archive may only accept a complete, signature-checked registration effect.
pub struct ExecutedRegistration {
    effects: UnpublishedBatchEffects,
    receipts: Vec<Vec<u8>>,
}

impl ExecutedRegistration {
    pub(crate) fn parts(self) -> (UnpublishedBatchEffects, Vec<Vec<u8>>) {
        (self.effects, self.receipts)
    }
}

pub fn registration_declarations(intent: &UcaRegistrationIntentV1) -> Result<Vec<DeclaredAccess>> {
    let prefix = identity_prefix(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
    record_pages::declarations(&prefix, 8192, true)
}

/// The admitted proof and capture both belong to the block's existing domain.
/// The consensus owner still decides when registration execution is available.
pub fn register_identity(
    proof: &VerifiedUcaRegistrationV1,
    input: &OwnedStateInput,
    context: &crate::native_pipeline::execution::plan::BatchContext,
) -> Result<Vec<StateChange>> {
    ensure!(
        proof.command() == RegistrationCommand::Register,
        "a number claim cannot create an identity"
    );
    stage_new_identity(
        proof.intent(),
        proof.height(),
        proof.public_key(),
        proof.proof_id(),
        UcaKeyProofType::NativeRegistrationV1,
        input,
        context,
    )
}

fn stage_new_identity(
    intent: &UcaRegistrationIntentV1,
    height: u64,
    public_key: &[u8],
    proof_digest: NodeHash,
    proof_type: UcaKeyProofType,
    input: &OwnedStateInput,
    context: &BatchContext,
) -> Result<Vec<StateChange>> {
    ensure!(
        context.parent_state_root != [0; 32]
            && context.parent_state_root == input.parent_root()
            && context.parent_height.checked_add(1) == Some(context.height)
            && intent.chain_id == context.chain_id
            && intent.genesis == context.genesis_config_commitment
            && height == context.height,
        "registration capture or consensus domain mismatch"
    );
    if supports_numbered_registration(context) || supports_origin_registration(context) {
        let access = super::uca_identity::IdentityAccessV1::new(
            intent.chain_id,
            &intent.genesis,
            intent.identity.as_str(),
        )?;
        if access
            .read(input, context.parent_state_root, context.parent_height)?
            .is_some()
        {
            return Err(IdentityAlreadyRegistered.into());
        }
    } else {
        let declarations = registration_declarations(intent)?;
        let keys: Vec<_> = declarations.into_iter().map(|entry| entry.key).collect();
        ensure!(
            input.read_many(&keys)?.iter().all(Option::is_none),
            "identity or orphan identity page already exists"
        );
    }
    initial_identity_changes(
        intent,
        public_key,
        proof_digest,
        proof_type,
        context.timestamp_unix_ms,
    )
}

// Caller validates the signed enrollment and checks every page for absence
// against the same parent before staging the combined write set.
pub(super) fn initial_identity_changes(
    intent: &UcaRegistrationIntentV1,
    public_key: &[u8],
    proof_digest: NodeHash,
    proof_type: UcaKeyProofType,
    timestamp: u64,
) -> Result<Vec<StateChange>> {
    let record = UcaAccount {
        uca_id: intent.identity.as_str().into(),
        primary_key_ref: intent.primary_key_ref.to_vec(),
        primary_key_binding: Some(UcaPrimaryKeyBinding {
            key_algo: UcaKeyAlgo::Mldsa65,
            public_key: public_key.to_vec(),
            proof_type,
            proof_payload: proof_digest.to_vec(),
            verified_at: timestamp,
        }),
        status: UcaStatus::Active,
        created_at: timestamp,
        updated_at: timestamp,
    };
    identity_record_changes(intent.chain_id, &intent.genesis, &record)
}
