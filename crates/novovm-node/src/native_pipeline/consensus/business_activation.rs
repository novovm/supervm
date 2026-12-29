//! The original journal supplies the canonical parent for the approved boundary.
use super::{
    statement::ParentPoint,
    wire::{
        activation::{
            ActivationApproval, BusinessActivation, BusinessRules, VerifiedBusinessActivation,
        },
        Context, ValidatorSet,
    },
};
use crate::native_pipeline::{
    business::{
        direct_nov_fee::DirectNovFeePolicy,
        nov_privacy::note_state::{
            payment_program_id, payment_receipt_codec, PrivateNovPaymentRules,
        },
        uca_registration,
    },
    execution::plan::BatchContext,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessActivationConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub director_release: Option<DirectorRelease>,
    pub activation: BusinessActivation,
    pub approvals: Vec<ActivationApproval>,
    /// Previously approved upgrades, newest first. A legacy single-boundary
    /// file has no predecessor and still verifies against the genesis rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<Box<BusinessActivationConfig>>,
    /// Reproduce the payment effect contract approved by this certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_payment_profile: Option<PrivateNovPaymentActivationProfileV1>,
}

mod director;
pub use director::DirectorRelease;

pub const MAX_ACTIVATION_HEADER_BYTES: usize = super::statement::finalized_header::MAX_BYTES;
pub const PRIVATE_NOV_PAYMENT_SEMANTIC_VERSION: u32 =
    uca_registration::PERSISTENT_DEVICE_GRANT_SEMANTIC_VERSION + 1;

/// Economic chains start directly at V14. Do not reinterpret a historical
/// V10 certificate or infer a version by incrementing arbitrary caller input.
const ECONOMIC_PAYMENT_VERSION: u32 = uca_registration::PHONE_RECOVERY_SEMANTIC_VERSION + 1;

pub const B2_CAPACITY_VERSION: u32 = uca_registration::DEFERRED_ENROLLMENT_VERSION + 1;

pub fn private_payment_version(protocol: [u8; 32]) -> u32 {
    if protocol
        == crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment()
    {
        ECONOMIC_PAYMENT_VERSION
    } else {
        PRIVATE_NOV_PAYMENT_SEMANTIC_VERSION
    }
}

fn check_payment_parent(parent: &BatchContext, policy: &DirectNovFeePolicy) -> Result<()> {
    if private_payment_version(parent.protocol_commitment) == ECONOMIC_PAYMENT_VERSION {
        ensure!(
            uca_registration::supports_phone_recovery(parent)
                && parent.effect_contract
                    == uca_registration::phone_recovery_effect_contract(policy)?,
            "economic payment requires the certified V14 enrollment rules"
        );
    }
    Ok(())
}

/// Fee custody and the circuit dimensions must be explicitly reviewed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateNovPaymentActivationProfileV1 {
    #[serde(default)]
    pub delegated_b2: bool,
    pub fee_vault: novovm_protocol::native_query::AccountId,
    pub payer_bytes: u8,
    pub recipient_bytes: u8,
    pub input_path_depths: Vec<u16>,
    pub outputs: u8,
    pub controller_depths: [u16; 2],
}

/// The local manifest is not itself authority. Its canonical domain must
/// equal the installed, independently verified chain before using these rules.
pub struct GenesisB2 {
    pub(crate) chain: u64,
    pub(crate) domain: [u8; 32],
    pub(crate) protocol: [u8; 32],
    pub(crate) profile: PrivateNovPaymentActivationProfileV1,
    policy: DirectNovFeePolicy,
}
impl GenesisB2 {
    pub fn from_manifest(
        manifest: &crate::native_pipeline::service::config::uca_genesis::UcaGenesisManifestV2,
    ) -> Result<Self> {
        let g = &manifest.genesis;
        let profile = PrivateNovPaymentActivationProfileV1::genesis_b2(g)?;
        Ok(Self {
            chain: g.chain_id,
            domain: manifest.signing_domain_for_version(4)?,
            protocol: g.protocol_commitment,
            profile,
            policy: g.policy.clone(),
        })
    }
    pub(crate) fn validate_payment_upgrade<'a>(
        &self,
        cert: &'a BusinessActivationConfig,
        adaptive: bool,
    ) -> Result<PrivateNovPaymentRules<'a>> {
        let profile = cert
            .private_payment_profile
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing V17 payment profile"))?;
        profile.require_profile(&self.profile, adaptive)?;
        let rules = profile.payment_rules(&self.policy)?;
        let a = cert.activation;
        ensure!(
            a.context.chain_id == self.chain
                && a.context.genesis_config_commitment == self.domain
                && a.context.protocol_commitment == self.protocol
                && a.previous == deferred_rules(&self.policy)?
                && a.next == private_payment_business_rules(&rules, self.protocol),
            "wrong V17 payment authority"
        );
        Ok(rules)
    }

    pub fn payment_rules(&self) -> Result<PrivateNovPaymentRules<'_>> {
        self.profile.payment_rules(&self.policy)
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::GenesisB2 {}
    impl Sealed for super::BusinessActivationConfig {}
}

pub trait PaymentAuthority: sealed::Sealed + Send + Sync {
    fn genesis_b2(&self) -> Option<&GenesisB2> {
        None
    }
    fn certificate(&self) -> Option<&BusinessActivationConfig> {
        None
    }
}
impl PaymentAuthority for GenesisB2 {
    fn genesis_b2(&self) -> Option<&GenesisB2> {
        Some(self)
    }
}
impl PaymentAuthority for BusinessActivationConfig {
    fn certificate(&self) -> Option<&BusinessActivationConfig> {
        Some(self)
    }
}

impl PrivateNovPaymentActivationProfileV1 {
    /// Both the manifest signer and every execution host derive this exact profile.
    pub(crate) fn genesis_b2(
        g: &crate::native_pipeline::service::config::GenesisConfig,
    ) -> Result<Self> {
        use novovm_protocol::native_query::AccountId;
        ensure!(g.protocol_commitment==crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(),"B2 genesis requires economic V14");
        let Some(fee_vault @ AccountId::Bytes32(_)) = g.economic_treasury_account()? else {
            anyhow::bail!("B2 genesis requires UCA32 treasury")
        };
        Ok(Self {
            delegated_b2: true,
            fee_vault,
            payer_bytes: 32,
            recipient_bytes: 32,
            input_path_depths: vec![5],
            outputs: 3,
            controller_depths: [5, 5],
        })
    }

    fn require_profile(&self, genesis: &Self, adaptive: bool) -> Result<()> {
        let mut expected = genesis.clone();
        let depth = if adaptive {
            novovm_protocol::private_nov_b2::ADAPTIVE_MAX_DEPTH
        } else {
            novovm_protocol::private_nov_b2::MAX_PATH_DEPTH
        };
        expected.input_path_depths = vec![depth];
        expected.controller_depths = [depth; 2];
        ensure!(
            self == &expected,
            "B2 upgrade must bind the exact approved capacity profile"
        );
        Ok(())
    }

    pub fn payment_rules(&self, policy: &DirectNovFeePolicy) -> Result<PrivateNovPaymentRules<'_>> {
        ensure!(
            self.fee_vault.as_bytes().iter().any(|byte| *byte != 0),
            "private NOV fee vault must identify an explicit account"
        );
        let rules = PrivateNovPaymentRules::new(
            policy,
            &self.fee_vault,
            novovm_exec::nov_payment_proof::NovPaymentVerificationGeometry {
                payer_bytes: self.payer_bytes,
                recipient_bytes: self.recipient_bytes,
                input_path_depths: &self.input_path_depths,
                outputs: self.outputs,
                controller_depths: self.controller_depths,
            },
        )?;
        if self.delegated_b2 {
            rules.with_delegated_b2()
        } else {
            Ok(rules)
        }
    }
}

pub struct ReviewedBusinessActivation {
    director_release: Option<DirectorRelease>,
    subject: BusinessActivation,
    validators: ValidatorSet,
    signing_key_file: std::path::PathBuf,
    predecessor: Option<Box<BusinessActivationConfig>>,
    private_payment_profile: Option<PrivateNovPaymentActivationProfileV1>,
}

impl ReviewedBusinessActivation {
    pub fn subject(&self) -> &BusinessActivation {
        &self.subject
    }

    pub fn with_release(mut self, release: DirectorRelease) -> Self {
        self.director_release = Some(release);
        self
    }

    pub fn approve(&self, runtime: &novovm_exec::AoemExecFacade) -> Result<ActivationApproval> {
        use novovm_consensus::round_bft::crypto::ConsensusSigner;
        use novovm_relay::purpose_keys::load_validator;
        let commitment = director::verify(
            &self.subject,
            self.director_release.as_ref(),
            &self.validators,
        )?;
        let transcript = self.subject.vote_bytes(commitment)?;
        let crypto = super::crypto::AoemConsensusCrypto::new(runtime)?;
        let key = load_validator(
            &self.signing_key_file,
            self.subject.context.chain_id,
            |public, secret, challenge| crypto.check_key_pair(public, secret, challenge),
        )?;
        let signer = self
            .validators
            .members()
            .iter()
            .find(|member| member.public_key() == key.public_key.as_slice())
            .ok_or_else(|| anyhow::anyhow!("local key is not in the original validator set"))?
            .id();
        let signature = crypto.signer(key)?.sign_mldsa65(&transcript)?;
        Ok(ActivationApproval { signer, signature })
    }

    pub fn assemble(
        &self,
        mut approvals: Vec<ActivationApproval>,
    ) -> Result<BusinessActivationConfig> {
        approvals.sort_by_key(|approval| approval.signer);
        let certificate = BusinessActivationConfig {
            director_release: self.director_release.clone(),
            activation: self.subject,
            approvals,
            predecessor: self.predecessor.clone(),
            private_payment_profile: self.private_payment_profile.clone(),
        };
        certificate.verify(&self.validators)?;
        Ok(certificate)
    }
}

/// Rebuild the subject from a certified parent and independently reviewed
/// checkpoint under the resident node's original native genesis and fee policy.
pub fn review_activation(
    config: &crate::native_pipeline::service::config::ResidentConfig,
    runtime: &novovm_exec::AoemExecFacade,
    preceding: &ParentPoint,
    header: &[u8],
) -> Result<ReviewedBusinessActivation> {
    review_activation_for(
        config,
        runtime,
        preceding,
        header,
        uca_registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION,
    )
}

pub fn review_activation_for(
    config: &crate::native_pipeline::service::config::ResidentConfig,
    runtime: &novovm_exec::AoemExecFacade,
    preceding: &ParentPoint,
    header: &[u8],
    target_version: u32,
) -> Result<ReviewedBusinessActivation> {
    let policy = &config.genesis.policy;
    let next = match target_version {
        uca_registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION => replacement_rules(policy)?,
        uca_registration::NUMBERED_REGISTRATION_SEMANTIC_VERSION => numbered_rules(policy)?,
        uca_registration::ORIGIN_REGISTRATION_SEMANTIC_VERSION => origin_rules(policy)?,
        uca_registration::PERSISTENT_DEVICE_GRANT_SEMANTIC_VERSION => {
            persistent_device_grant_rules(policy)?
        }
        uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION => first_enrollment_rules(policy)?,
        uca_registration::DEFERRED_ENROLLMENT_VERSION => {
            ensure!(
                config
                    .uca_initialization
                    .as_ref()
                    .is_some_and(|init| init.version == 4)
                    && config.business_activation.is_none()
                    && preceding.height >= 1,
                "V16 requires the original B2 enrollment schedule"
            );
            deferred_rules(policy)?
        }
        _ => anyhow::bail!("unsupported target business version"),
    };
    review_activation_subject(config, runtime, preceding, header, next, None)
}

/// Review a private payment activation against the original finalized prefix.
/// The same reviewed subject is used for preparation, approval and assembly.
pub fn review_private_payment_activation(
    config: &crate::native_pipeline::service::config::ResidentConfig,
    runtime: &novovm_exec::AoemExecFacade,
    preceding: &ParentPoint,
    header: &[u8],
    profile: PrivateNovPaymentActivationProfileV1,
) -> Result<ReviewedBusinessActivation> {
    let payment = profile.payment_rules(&config.genesis.policy)?;
    let next = private_payment_business_rules(&payment, config.genesis.protocol_commitment);
    if payment.adaptive_b2() {
        novovm_exec::nov_payment_proof::NovPaymentProofSession::require_adaptive_runtime(runtime)?;
    }
    ensure!(
        !payment.uses_path8(),
        "fixed path8 is not the adaptive V17 family"
    );
    review_activation_subject(config, runtime, preceding, header, next, Some(profile))
}

pub fn private_payment_business_rules(
    payment: &PrivateNovPaymentRules<'_>,
    protocol: [u8; 32],
) -> BusinessRules {
    BusinessRules {
        program: payment_program_id(),
        semantic_version: if payment.uses_path8() || payment.adaptive_b2() {
            B2_CAPACITY_VERSION
        } else {
            private_payment_version(protocol)
        },
        effects: payment.effect_contract(),
        receipts: payment_receipt_codec(),
    }
}

fn review_activation_subject(
    config: &crate::native_pipeline::service::config::ResidentConfig,
    runtime: &novovm_exec::AoemExecFacade,
    preceding: &ParentPoint,
    header: &[u8],
    next: BusinessRules,
    private_payment_profile: Option<PrivateNovPaymentActivationProfileV1>,
) -> Result<ReviewedBusinessActivation> {
    use super::{crypto::AoemConsensusCrypto, statement::finalized_header, wire::Validator};
    use std::sync::Arc;
    config
        .uca_initialization
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("activation requires the original UCA initialization"))?;
    let genesis = &config.genesis;
    let validators = ValidatorSet::new_with_verifier(
        genesis.chain_id,
        genesis.validator_epoch,
        1,
        genesis
            .validators
            .iter()
            .map(|row| Validator::new(&row.public_key, row.weight))
            .collect::<Result<Vec<_>>>()?,
        Arc::new(AoemConsensusCrypto::new(runtime)?),
    )?;
    let context = Context {
        chain_id: genesis.chain_id,
        genesis_config_commitment: genesis.genesis_config_commitment,
        protocol_commitment: genesis.protocol_commitment,
        epoch: validators.epoch(),
        validator_set_hash: validators.hash(),
        height: preceding
            .height
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("checkpoint height exhausted"))?,
        parent_block_hash: preceding.block_hash,
        parent_decision_hash: preceding.decision_hash,
    };
    let anchor = finalized_header::verify(header, &validators, context, preceding)?;
    let point = anchor.point();
    // Use the resident's economic domain selection too. Only the four business
    // fields are projected here. The actual parent root comes from the verified header.
    let genesis_rules = rules(&crate::native_pipeline::service::native_business_template(
        config,
        point.state_root,
    )?);
    if next.semantic_version == B2_CAPACITY_VERSION {
        ensure!(
            is_b2_domain(anchor.execution_context())
                && rules(anchor.execution_context()) == deferred_rules(&genesis.policy)?,
            "adaptive B2 requires a finalized V16 registration parent"
        );
        private_payment_profile
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing adaptive B2 profile"))?
            .require_profile(
                &PrivateNovPaymentActivationProfileV1::genesis_b2(genesis)?,
                true,
            )?;
        ensure!(
            config.business_activation.is_some(),
            "missing certified V16 history"
        );
    } else if private_payment_profile.is_some() {
        check_payment_parent(anchor.execution_context(), &genesis.policy)?;
    }
    let previous = rules(anchor.execution_context());
    if next.semantic_version == uca_registration::DEFERRED_ENROLLMENT_VERSION {
        ensure!(
            is_original_b2(anchor.execution_context()) && previous == genesis_rules,
            "deferred enrollment requires a certified V14 parent on the approved B2 domain"
        );
    }
    ensure!(
        next.semantic_version != uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION
            || previous == persistent_device_grant_rules(&genesis.policy)?,
        "first enrollment requires the approved V9 predecessor"
    );
    ensure!(
        next.semantic_version > previous.semantic_version,
        "activation must advance business rules"
    );
    let activation = BusinessActivation {
        context: Context {
            height: point
                .height
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("activation height exhausted"))?,
            parent_block_hash: point.block_hash,
            parent_decision_hash: point.decision_hash,
            ..context
        },
        parent_state_root: point.state_root,
        parent_receipt_root: point.receipt_batch_commitment,
        parent_state_version: point.state_version,
        previous,
        next,
    };
    let predecessor = if let Some(history) = &config.business_activation {
        let mut original_domain = *anchor.execution_context();
        original_domain.timestamp_unix_ms = genesis.timestamp_unix_ms;
        let private_rules = (private_payment_profile.is_some()
            && history.activation == activation
            && history.private_payment_profile == private_payment_profile)
            .then_some(next);
        let schedule = if next.semantic_version == B2_CAPACITY_VERSION {
            ensure!(
                history.private_payment_profile.is_none(),
                "payment boundary already installed"
            );
            let template = crate::native_pipeline::service::native_business_template(
                config,
                point.state_root,
            )?;
            BusinessSchedule::genesis_b2(config, &template, &validators)?.0
        } else {
            BusinessSchedule::verify_history(
                history,
                &original_domain,
                genesis_rules,
                &genesis.policy,
                &validators,
                private_rules,
            )?
        };
        ensure!(
            schedule.matches(anchor.execution_context(), context, *preceding),
            "certified parent does not follow the installed activation history"
        );
        if history.activation == activation {
            history.predecessor.clone()
        } else {
            ensure!(
                point.height >= history.activation.context.height,
                "configured future activation has a different subject"
            );
            Some(Box::new(history.clone()))
        }
    } else {
        ensure!(
            previous == genesis_rules,
            "certified anchor requires its original activation history"
        );
        None
    };
    activation.signing_bytes()?;
    Ok(ReviewedBusinessActivation {
        director_release: None,
        subject: activation,
        validators,
        signing_key_file: config.signing_key_file.clone(),
        predecessor,
        private_payment_profile,
    })
}

// Fold only contiguous quorum-verified headers. A payment cannot establish activation.
#[cfg(any(feature = "iroh-transport", test))]
pub(crate) fn certified_deferred_capability(previous: bool, ctx: &BatchContext) -> bool {
    uca_registration::supports_deferred_enrollment(ctx)
        || (previous
            && is_b2_domain(ctx)
            && ctx.height > 3
            && matches!(
                ctx.semantic_version,
                ECONOMIC_PAYMENT_VERSION | B2_CAPACITY_VERSION
            )
            && ctx.business_program == payment_program_id()
            && ctx.receipt_codec == payment_receipt_codec())
}

fn is_b2_domain(ctx: &BatchContext) -> bool {
    use novovm_protocol::nov_network;
    ctx.chain_id == nov_network::CHAIN_ID
        && ctx.genesis_config_commitment == nov_network::GENESIS
        && ctx.protocol_commitment == nov_network::PROTOCOL
}
fn is_original_b2(ctx: &BatchContext) -> bool {
    is_b2_domain(ctx)
        && ctx.semantic_version == uca_registration::PHONE_RECOVERY_SEMANTIC_VERSION
        && uca_registration::supports_phone_recovery(ctx)
}

fn deferred_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::phone_recovery_program_id(),
        semantic_version: uca_registration::DEFERRED_ENROLLMENT_VERSION,
        effects: uca_registration::deferred_effect_contract(policy)?,
        receipts: uca_registration::founder_enrollment_receipt_codec(),
    })
}

fn registration_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::program_id(),
        semantic_version: uca_registration::REGISTRATION_SEMANTIC_VERSION,
        effects: uca_registration::effect_contract(policy)?,
        receipts: uca_registration::receipt_codec(),
    })
}

fn replacement_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::replacement_program_id(),
        semantic_version: uca_registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION,
        effects: uca_registration::replacement_effect_contract(policy)?,
        receipts: uca_registration::receipt_codec(),
    })
}

fn numbered_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::numbered_program_id(),
        semantic_version: uca_registration::NUMBERED_REGISTRATION_SEMANTIC_VERSION,
        effects: uca_registration::numbered_effect_contract(policy)?,
        receipts: uca_registration::numbered_receipt_codec(),
    })
}

fn origin_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::origin_program_id(),
        semantic_version: uca_registration::ORIGIN_REGISTRATION_SEMANTIC_VERSION,
        effects: uca_registration::origin_effect_contract(policy)?,
        receipts: uca_registration::origin_receipt_codec(),
    })
}

fn persistent_device_grant_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::persistent_device_grant_program_id(),
        semantic_version: uca_registration::PERSISTENT_DEVICE_GRANT_SEMANTIC_VERSION,
        effects: uca_registration::persistent_device_grant_effect_contract(policy)?,
        receipts: uca_registration::origin_receipt_codec(),
    })
}

fn first_enrollment_rules(policy: &DirectNovFeePolicy) -> Result<BusinessRules> {
    Ok(BusinessRules {
        program: uca_registration::first_enrollment_program_id(),
        semantic_version: uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION,
        effects: uca_registration::first_enrollment_effect_contract(policy)?,
        receipts: uca_registration::first_enrollment_receipt_codec(),
    })
}

#[cfg(feature = "iroh-transport")]
struct ResidentB2 {
    genesis: PrivateNovPaymentActivationProfileV1,
    profile: PrivateNovPaymentActivationProfileV1,
    facade: std::sync::Arc<novovm_exec::AoemExecFacade>,
    library_sha256: String,
}

pub(crate) struct BusinessSchedule {
    #[cfg(feature = "iroh-transport")]
    b2: Option<ResidentB2>,
    pub(in crate::native_pipeline) genesis_timestamp_ms: u64,
    genesis_rules: BusinessRules,
    genesis_payment: Option<BusinessRules>,
    boundaries: Vec<VerifiedBusinessActivation>,
}

pub(crate) fn rules(context: &BatchContext) -> BusinessRules {
    BusinessRules {
        program: context.business_program,
        semantic_version: context.semantic_version,
        effects: context.effect_contract,
        receipts: context.receipt_codec,
    }
}

impl BusinessSchedule {
    // Offline approval review also verifies the full B2 predecessor schedule.
    pub(crate) fn genesis_b2(
        config: &crate::native_pipeline::service::config::ResidentConfig,
        genesis: &BatchContext,
        validators: &ValidatorSet,
    ) -> Result<(Self, PrivateNovPaymentActivationProfileV1)> {
        let init = config
            .uca_initialization
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing B2 initialization"))?;
        ensure!(
            init.version == 4
                && genesis.genesis_config_commitment == init.expected_signing_domain
                && genesis.protocol_commitment == config.genesis.protocol_commitment,
            "wrong B2 genesis domain"
        );
        init.validate_manifest(&config.genesis)?;
        check_payment_parent(genesis, &config.genesis.policy)?;
        let mut boundaries = Vec::new();
        let mut profile = PrivateNovPaymentActivationProfileV1::genesis_b2(&config.genesis)?;
        let next = private_payment_business_rules(
            &profile.payment_rules(&config.genesis.policy)?,
            genesis.protocol_commitment,
        );
        if let Some(latest) = &config.business_activation {
            let upgrade = latest.private_payment_profile.as_ref();
            let cert = if upgrade.is_some() {
                latest
                    .predecessor
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("missing V16 certificate"))?
            } else {
                latest
            };
            let a = cert.activation;
            ensure!(
                is_original_b2(genesis)
                    && cert.predecessor.is_none()
                    && cert.private_payment_profile.is_none()
                    && a.context.chain_id == genesis.chain_id
                    && a.context.genesis_config_commitment == genesis.genesis_config_commitment
                    && a.context.protocol_commitment == genesis.protocol_commitment
                    && a.context.height > 2
                    && a.previous == rules(genesis)
                    && a.next == deferred_rules(&config.genesis.policy)?,
                "invalid B2 enrollment activation"
            );
            boundaries.push(cert.verify(validators)?);
            if let Some(candidate) = upgrade {
                candidate.require_profile(&profile, true)?;
                let b = latest.activation;
                ensure!(
                    b.context.height > a.context.height
                        && b.context.chain_id == a.context.chain_id
                        && b.context.genesis_config_commitment
                            == a.context.genesis_config_commitment
                        && b.context.protocol_commitment == a.context.protocol_commitment
                        && b.previous == a.next
                        && b.next
                            == private_payment_business_rules(
                                &candidate.payment_rules(&config.genesis.policy)?,
                                genesis.protocol_commitment
                            ),
                    "invalid V16 to adaptive B2 boundary"
                );
                boundaries.push(latest.verify(validators)?);
                profile = candidate.clone();
            }
        }
        Ok((
            Self {
                #[cfg(feature = "iroh-transport")]
                b2: None,
                genesis_timestamp_ms: genesis.timestamp_unix_ms,
                genesis_rules: rules(genesis),
                genesis_payment: Some(next),
                boundaries,
            },
            profile,
        ))
    }

    pub(crate) fn genesis_payment_at(&self, height: u64) -> Option<BusinessRules> {
        // H1 remains founder enrollment and H2 the first ordinary enrollment.
        if let Some(b) = self
            .active_boundary(height)
            .filter(|b| b.next.semantic_version == B2_CAPACITY_VERSION)
        {
            return Some(b.next);
        }
        self.genesis_payment.filter(|_| height > 2)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn resident_b2(
        config: &crate::native_pipeline::service::config::ResidentConfig,
        genesis: &BatchContext,
        validators: &ValidatorSet,
    ) -> Result<Self> {
        let (mut schedule, profile) = Self::genesis_b2(config, genesis, validators)?;
        let library = &config.library;
        // The pin comes from the operator, never the peer or the library itself.
        let library_sha256 = std::env::var("NOVOVM_B2_AOEM_SHA256")
            .map_err(|_| anyhow::anyhow!("missing resident B2 AOEM pin"))?
            .to_ascii_lowercase();
        if let Some(release) = config
            .business_activation
            .as_ref()
            .and_then(|c| c.director_release.as_ref())
        {
            let expected: sha2::digest::Output<sha2::Sha256> = release.target()?.aoem_sha256.into();
            ensure!(
                library_sha256 == format!("{expected:x}"),
                "AOEM pin differs from signed upgrade"
            );
        }
        let (facade, _) = novovm_relay::transport_identity::load_qualified_facade_and_verifier(
            library,
            &library_sha256,
        )?;
        if profile.payment_rules(&config.genesis.policy)?.adaptive_b2() {
            novovm_exec::nov_payment_proof::NovPaymentProofSession::require_adaptive_runtime(
                &facade,
            )?;
        }
        schedule.b2 = Some(ResidentB2 {
            genesis: PrivateNovPaymentActivationProfileV1::genesis_b2(&config.genesis)?,
            profile,
            facade: std::sync::Arc::new(facade),
            library_sha256,
        });
        Ok(schedule)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn adaptive_verifier(
        &self,
        position: Context,
        parent: ParentPoint,
        template: &BatchContext,
    ) -> Option<(&std::sync::Arc<novovm_exec::AoemExecFacade>, &str)> {
        let resident = self.b2.as_ref()?;
        if self.genesis_payment_at(position.height)?.semantic_version != B2_CAPACITY_VERSION
            || !self.matches(template, position, parent)
        {
            return None;
        }
        Some((&resident.facade, &resident.library_sha256))
    }

    #[cfg(feature = "iroh-transport")]
    pub(super) fn b2_request(
        &self,
        ctx: &BatchContext,
        rows: &[Vec<u8>],
        policy: &DirectNovFeePolicy,
    ) -> Result<crate::native_pipeline::pipeline::BatchRequest> {
        let b2 = self
            .b2
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("private body without resident B2 runtime"))?;
        // A peer may fill an older gap after this host has loaded the upgrade.
        // Only the certified schedule decides which geometry is admissible.
        let expected = self
            .genesis_payment_at(ctx.height)
            .ok_or_else(|| anyhow::anyhow!("no B2 rule at this height"))?;
        let profile = if expected.semantic_version == B2_CAPACITY_VERSION {
            &b2.profile
        } else {
            &b2.genesis
        };
        let payment = profile.payment_rules(policy)?;
        let next = private_payment_business_rules(&payment, ctx.protocol_commitment);
        ensure!(
            expected == next && rules(ctx) == next,
            "B2 activation mismatch"
        );
        let verification =
            crate::native_pipeline::business::native_business::PrivatePaymentVerification {
                rules: payment.bind_execution(*ctx)?,
                facade: b2.facade.clone(),
                library_sha256: b2.library_sha256.clone(),
            };
        crate::native_pipeline::pipeline::BatchRequest::from_private_payment(
            rows.to_vec(),
            *ctx,
            policy.clone(),
            verification,
        )
    }

    fn active_boundary(&self, height: u64) -> Option<&BusinessActivation> {
        self.boundaries
            .iter()
            .rev()
            .map(|b| b.subject())
            .find(|b| b.context.height <= height)
    }

    pub(crate) fn is_active_at(&self, height: u64) -> bool {
        self.active_boundary(height).is_some()
    }

    pub(crate) fn supports_device_replacement_at(&self, height: u64) -> bool {
        self.active_boundary(height).is_some_and(|b| {
            b.next.semantic_version >= uca_registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION
        })
    }

    pub(crate) fn supports_persistent_device_grants_at(&self, height: u64) -> bool {
        self.active_boundary(height).is_some_and(|boundary| {
            matches!(
                boundary.next.semantic_version,
                uca_registration::PERSISTENT_DEVICE_GRANT_SEMANTIC_VERSION
                    | uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION
                    | uca_registration::DEFERRED_ENROLLMENT_VERSION
                    | B2_CAPACITY_VERSION
            )
        })
    }

    pub(crate) fn apply(&self, template: &mut BatchContext, height: u64) {
        if let Some(boundary) = self.active_boundary(height) {
            let next = if boundary.next.semantic_version == B2_CAPACITY_VERSION
                && height > boundary.context.height
            {
                boundary.previous
            } else {
                boundary.next
            };
            template.business_program = next.program;
            template.semantic_version = next.semantic_version;
            template.effect_contract = next.effects;
            template.receipt_codec = next.receipts;
        }
    }

    pub(crate) fn verify(
        config: &BusinessActivationConfig,
        genesis: &BatchContext,
        policy: &DirectNovFeePolicy,
        validators: &ValidatorSet,
    ) -> Result<Self> {
        Self::verify_history(config, genesis, rules(genesis), policy, validators, None)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn verify_for_execution_follower(
        config: &BusinessActivationConfig,
        genesis: &BatchContext,
        policy: &DirectNovFeePolicy,
        validators: &ValidatorSet,
    ) -> Result<Self> {
        let private_rules = config
            .private_payment_profile
            .as_ref()
            .map(|profile| -> Result<_> {
                check_payment_parent(genesis, policy)?;
                Ok(private_payment_business_rules(
                    &profile.payment_rules(policy)?,
                    genesis.protocol_commitment,
                ))
            })
            .transpose()?;
        Self::verify_history(
            config,
            genesis,
            rules(genesis),
            policy,
            validators,
            private_rules,
        )
    }

    fn verify_history(
        config: &BusinessActivationConfig,
        domain: &BatchContext,
        genesis_rules: BusinessRules,
        policy: &DirectNovFeePolicy,
        validators: &ValidatorSet,
        private_rules: Option<BusinessRules>,
    ) -> Result<Self> {
        let supported = [
            registration_rules(policy)?,
            replacement_rules(policy)?,
            numbered_rules(policy)?,
            origin_rules(policy)?,
            persistent_device_grant_rules(policy)?,
            first_enrollment_rules(policy)?,
        ];
        let mut history = Vec::new();
        let mut cursor = Some(config);
        while let Some(entry) = cursor {
            ensure!(
                history.len() < supported.len() + usize::from(private_rules.is_some()),
                "too many business activation boundaries"
            );
            ensure!(
                entry.private_payment_profile.is_none()
                    || (history.is_empty() && private_rules.is_some()),
                "private payment profile must describe the latest approved replay boundary"
            );
            history.push(entry);
            cursor = entry.predecessor.as_deref();
        }
        let mut previous = genesis_rules;
        let mut last_height = 0;
        let mut boundaries = Vec::with_capacity(history.len());
        for entry in history.into_iter().rev() {
            let activation = entry.activation;
            let supported_next = if entry.private_payment_profile.is_some() {
                private_rules == Some(activation.next)
            } else {
                supported.contains(&activation.next)
            };
            ensure!(
                activation.context.chain_id == domain.chain_id
                    && activation.context.genesis_config_commitment
                        == domain.genesis_config_commitment
                    && activation.context.protocol_commitment == domain.protocol_commitment
                    && activation.context.height > last_height
                    && activation.previous == previous
                    && activation.next.semantic_version > previous.semantic_version
                    && (activation.next.semantic_version
                        != uca_registration::FIRST_ENROLLMENT_SEMANTIC_VERSION
                        || previous == persistent_device_grant_rules(policy)?)
                    && supported_next,
                "business activation does not extend the approved rules and height"
            );
            boundaries.push(entry.verify(validators)?);
            last_height = activation.context.height;
            previous = activation.next;
        }
        Ok(Self {
            #[cfg(feature = "iroh-transport")]
            b2: None,
            genesis_timestamp_ms: domain.timestamp_unix_ms,
            genesis_rules,
            genesis_payment: None,
            boundaries,
        })
    }

    pub(crate) fn matches(
        &self,
        candidate: &BatchContext,
        context: Context,
        parent: ParentPoint,
    ) -> bool {
        let height = context.height;
        let Some(activation) = self.active_boundary(height) else {
            return candidate.height == height
                && (rules(candidate) == self.genesis_rules
                    || (parent.height.checked_add(1) == Some(height)
                        && self.genesis_payment_at(height) == Some(rules(candidate))));
        };
        let boundary = activation.context.height;
        if height == boundary
            && (context != activation.context
                || parent.height.checked_add(1) != Some(boundary)
                || parent.block_hash != activation.context.parent_block_hash
                || parent.decision_hash != activation.context.parent_decision_hash
                || parent.state_root != activation.parent_state_root
                || parent.receipt_batch_commitment != activation.parent_receipt_root
                || parent.state_version != activation.parent_state_version)
        {
            return false;
        }
        if activation.next.semantic_version == B2_CAPACITY_VERSION {
            return candidate.height == height
                && parent.height.checked_add(1) == Some(height)
                && (rules(candidate) == activation.next
                    || (height > boundary && rules(candidate) == activation.previous));
        }
        candidate.height == height
            && (rules(candidate) == activation.next
                || (activation.next.semantic_version
                    == uca_registration::DEFERRED_ENROLLMENT_VERSION
                    && height > boundary
                    && parent.height.checked_add(1) == Some(height)
                    && self.genesis_payment_at(height) == Some(rules(candidate))))
    }
}

pub(crate) fn matches_configured(
    schedule: Option<&BusinessSchedule>,
    candidate: &BatchContext,
    context: Context,
    parent: ParentPoint,
) -> bool {
    schedule.map_or_else(
        || {
            if uca_registration::supports_deferred_enrollment(candidate) {
                return false;
            }
            if uca_registration::is_economic_enrollment_profile(candidate) {
                return candidate.height == context.height
                    && parent.height.checked_add(1) == Some(candidate.height);
            }
            !uca_registration::is_profile(candidate)
                && !crate::native_pipeline::business::nov_privacy::note_state::is_payment_profile(
                    candidate,
                )
        },
        |schedule| schedule.matches(candidate, context, parent),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::{business::nov_transfer_batch, pipeline::test_fee_policy};
    use novovm_consensus::round_bft::{
        crypto::ConsensusSigner, test_vectors::FixtureSigningKey, wire::Validator,
    };

    #[test]
    fn adaptive_b2_approval_preserves_genesis_roles_and_excludes_old_path8() -> Result<()> {
        use novovm_protocol::{native_query::AccountId, private_nov_b2 as b2};
        let genesis = PrivateNovPaymentActivationProfileV1 {
            delegated_b2: true,
            fee_vault: AccountId::Bytes32([5; 32]),
            payer_bytes: 32,
            recipient_bytes: 32,
            input_path_depths: vec![5],
            controller_depths: [5; 2],
            outputs: 3,
        };
        let mut profile = genesis.clone();
        profile.input_path_depths = vec![b2::MAX_PATH_DEPTH];
        profile.controller_depths = [b2::MAX_PATH_DEPTH; 2];
        profile.require_profile(&genesis, false)?;
        assert!(profile.require_profile(&genesis, true).is_err());
        profile.input_path_depths = vec![b2::ADAPTIVE_MAX_DEPTH];
        assert!(profile.require_profile(&genesis, true).is_err());
        profile.controller_depths = [b2::ADAPTIVE_MAX_DEPTH; 2];
        profile.require_profile(&genesis, true)?;
        assert!(profile.require_profile(&genesis, false).is_err());
        profile.fee_vault = AccountId::Bytes32([6; 32]);
        assert!(profile.require_profile(&genesis, true).is_err());
        Ok(())
    }

    #[test]
    fn deferred_boundary_preserves_parent_and_payment_rules() -> Result<()> {
        use novovm_protocol::nov_network;
        let policy = test_fee_policy();
        let key = FixtureSigningKey::from_bytes(&[8; 32]);
        let validator = Validator::new(key.public_key(), 1)?;
        let set = ValidatorSet::new_for_test(nov_network::CHAIN_ID, 1, 1, vec![validator.clone()])?;
        let parent = ParentPoint {
            height: 4,
            block_hash: [1; 32],
            decision_hash: [2; 32],
            state_root: [3; 32],
            receipt_batch_commitment: [4; 32],
            state_version: 4,
        };
        let boundary = Context {
            chain_id: nov_network::CHAIN_ID,
            genesis_config_commitment: nov_network::GENESIS,
            protocol_commitment: nov_network::PROTOCOL,
            epoch: 1,
            validator_set_hash: set.hash(),
            height: 5,
            parent_block_hash: parent.block_hash,
            parent_decision_hash: parent.decision_hash,
        };
        let original = BatchContext {
            chain_id: boundary.chain_id,
            genesis_config_commitment: boundary.genesis_config_commitment,
            protocol_commitment: boundary.protocol_commitment,
            business_program: uca_registration::phone_recovery_program_id(),
            semantic_version: uca_registration::PHONE_RECOVERY_SEMANTIC_VERSION,
            effect_contract: uca_registration::phone_recovery_effect_contract(&policy)?,
            receipt_codec: uca_registration::founder_enrollment_receipt_codec(),
            height: 5,
            parent_height: 4,
            parent_block_hash: parent.block_hash,
            parent_state_root: parent.state_root,
            parent_receipt_root: parent.receipt_batch_commitment,
            parent_state_version: parent.state_version,
            slot: 0,
            timestamp_unix_ms: 5,
        };
        assert!(is_original_b2(&original));
        assert!(!uca_registration::supports_deferred_enrollment(&original));
        let a = BusinessActivation {
            context: boundary,
            previous: rules(&original),
            next: deferred_rules(&policy)?,
            parent_state_root: parent.state_root,
            parent_receipt_root: parent.receipt_batch_commitment,
            parent_state_version: parent.state_version,
        };
        assert!(VerifiedBusinessActivation::verify(a, &[], &set).is_err());
        let approval = ActivationApproval {
            signer: validator.id(),
            signature: key.sign(&a.signing_bytes()?).to_bytes(),
        };
        let verified = VerifiedBusinessActivation::verify(a, &[approval], &set)?;
        let payment = BusinessRules {
            semantic_version: ECONOMIC_PAYMENT_VERSION,
            ..rules(&original)
        };
        let schedule = BusinessSchedule {
            #[cfg(feature = "iroh-transport")]
            b2: None,
            genesis_timestamp_ms: 0,
            genesis_rules: rules(&original),
            genesis_payment: Some(payment),
            boundaries: vec![verified],
        };
        let mut next = original;
        schedule.apply(&mut next, 5);
        assert!(uca_registration::supports_deferred_enrollment(&next));
        assert!(uca_registration::matches_profile(&next, &policy)?);
        assert!(!uca_registration::supports_deferred_enrollment(
            &BatchContext {
                chain_id: 7,
                ..next
            }
        ));
        assert!(!matches_configured(None, &next, boundary, parent));
        assert!(schedule.matches(&next, boundary, parent));
        assert!(!schedule.matches(
            &next,
            boundary,
            ParentPoint {
                state_root: [9; 32],
                ..parent
            }
        ));
        assert!(!schedule.matches(&original, boundary, parent));
        let active = certified_deferred_capability(false, &next);
        assert!(active);
        assert!(!certified_deferred_capability(active, &original));
        let payment_head = BatchContext {
            height: 6,
            semantic_version: ECONOMIC_PAYMENT_VERSION,
            business_program: payment_program_id(),
            receipt_codec: payment_receipt_codec(),
            ..original
        };
        assert!(!certified_deferred_capability(false, &payment_head));
        assert!(certified_deferred_capability(active, &payment_head));
        assert!(!certified_deferred_capability(
            active,
            &BatchContext {
                chain_id: 7,
                ..payment_head
            }
        ));
        assert!(!certified_deferred_capability(
            active,
            &BatchContext {
                receipt_codec: original.receipt_codec,
                ..payment_head
            }
        ));
        let pay = BatchContext {
            semantic_version: ECONOMIC_PAYMENT_VERSION,
            ..original
        };
        assert!(!schedule.matches(&pay, boundary, parent));
        assert!(schedule.matches(
            &BatchContext { height: 6, ..pay },
            Context {
                height: 6,
                ..boundary
            },
            ParentPoint {
                height: 5,
                ..parent
            }
        ));
        let mut schedule = schedule;
        let ctx = Context {
            height: 8,
            ..boundary
        };
        let tip = ParentPoint {
            height: 7,
            ..parent
        };
        let upgraded = BatchContext {
            height: 8,
            semantic_version: B2_CAPACITY_VERSION,
            ..payment_head
        };
        let upgrade = BusinessActivation {
            context: ctx,
            previous: a.next,
            next: rules(&upgraded),
            ..a
        };
        assert!(!schedule.matches(&upgraded, ctx, tip));
        let vote = ActivationApproval {
            signer: validator.id(),
            signature: key.sign(&upgrade.signing_bytes()?).to_bytes(),
        };
        // Even an otherwise sufficient set of validator votes cannot issue a release.
        let unissued = BusinessActivationConfig {
            activation: upgrade,
            approvals: vec![vote.clone()],
            predecessor: None,
            private_payment_profile: None,
            director_release: None,
        };
        assert_eq!(
            unissued
                .verify(&set)
                .err()
                .expect("accepted unissued upgrade")
                .to_string(),
            "missing technical director UCA signature"
        );
        // The remaining assertions exercise the scheduler in isolation.
        schedule
            .boundaries
            .push(VerifiedBusinessActivation::verify(upgrade, &[vote], &set)?);
        assert!(schedule.matches(&upgraded, ctx, tip));
        assert!(!schedule.matches(
            &upgraded,
            ctx,
            ParentPoint {
                state_root: [9; 32],
                ..tip
            }
        ));
        assert!(!schedule.matches(&BatchContext { height: 8, ..next }, ctx, tip));
        assert_eq!(schedule.genesis_payment_at(7), Some(payment));
        assert_eq!(schedule.genesis_payment_at(8), Some(upgrade.next));
        assert!(certified_deferred_capability(active, &upgraded));
        let mut registration = BatchContext {
            height: 9,
            ..upgraded
        };
        schedule.apply(&mut registration, 9);
        let after = Context { height: 9, ..ctx };
        let newer = ParentPoint { height: 8, ..tip };
        assert_eq!(rules(&registration), a.next);
        assert!(schedule.matches(&registration, after, newer));
        assert!(schedule.matches(
            &BatchContext {
                height: 9,
                ..upgraded
            },
            after,
            newer
        ));
        assert!(!schedule.matches(&BatchContext { height: 9, ..pay }, after, newer));
        Ok(())
    }

    #[test]
    fn only_the_certified_parent_switches_business_rules() -> Result<()> {
        let key = FixtureSigningKey::from_bytes(&[5; 32]);
        let validator = Validator::new(key.public_key(), 1)?;
        let set = ValidatorSet::new_for_test(7, 1, 1, vec![validator.clone()])?;
        let policy = test_fee_policy();
        let parent = ParentPoint {
            height: 7,
            block_hash: [3; 32],
            decision_hash: [4; 32],
            state_root: [5; 32],
            receipt_batch_commitment: [6; 32],
            state_version: 12,
        };
        let boundary = Context {
            chain_id: 7,
            genesis_config_commitment: [1; 32],
            protocol_commitment: [2; 32],
            epoch: 1,
            validator_set_hash: set.hash(),
            height: 8,
            parent_block_hash: parent.block_hash,
            parent_decision_hash: parent.decision_hash,
        };
        let original = BatchContext {
            chain_id: boundary.chain_id,
            genesis_config_commitment: boundary.genesis_config_commitment,
            protocol_commitment: boundary.protocol_commitment,
            business_program: nov_transfer_batch::uca_program_id(),
            semantic_version: nov_transfer_batch::SEMANTIC_VERSION,
            effect_contract: nov_transfer_batch::uca_effect_contract(&policy)?,
            parent_block_hash: parent.block_hash,
            parent_height: parent.height,
            parent_state_root: parent.state_root,
            parent_receipt_root: parent.receipt_batch_commitment,
            parent_state_version: parent.state_version,
            receipt_codec: nov_transfer_batch::uca_receipt_codec(),
            height: boundary.height,
            slot: 0,
            timestamp_unix_ms: 8,
        };
        let upgraded = BatchContext {
            business_program: uca_registration::program_id(),
            semantic_version: uca_registration::REGISTRATION_SEMANTIC_VERSION,
            effect_contract: uca_registration::effect_contract(&policy)?,
            receipt_codec: uca_registration::receipt_codec(),
            ..original
        };
        let activation = BusinessActivation {
            context: boundary,
            parent_state_root: parent.state_root,
            parent_receipt_root: parent.receipt_batch_commitment,
            parent_state_version: parent.state_version,
            previous: rules(&original),
            next: rules(&upgraded),
        };
        let mut config = BusinessActivationConfig {
            director_release: None,
            activation,
            approvals: vec![],
            predecessor: None,
            private_payment_profile: None,
        };
        assert!(BusinessSchedule::verify(&config, &original, &policy, &set).is_err());
        config.approvals.push(ActivationApproval {
            signer: validator.id(),
            signature: key.sign(&activation.signing_bytes()?).to_bytes(),
        });
        let schedule = BusinessSchedule::verify(&config, &original, &policy, &set)?;
        let before = Context {
            height: 7,
            ..boundary
        };
        assert!(schedule.matches(
            &BatchContext {
                height: 7,
                ..original
            },
            before,
            parent
        ));
        assert!(!schedule.matches(
            &BatchContext {
                height: 7,
                ..upgraded
            },
            before,
            parent
        ));
        assert!(schedule.matches(&upgraded, boundary, parent));
        assert!(!schedule.matches(&original, boundary, parent));
        assert!(!schedule.matches(
            &upgraded,
            boundary,
            ParentPoint {
                state_root: [11; 32],
                ..parent
            }
        ));
        assert!(!schedule.matches(
            &upgraded,
            boundary,
            ParentPoint {
                decision_hash: [12; 32],
                ..parent
            }
        ));
        assert!(!matches_configured(None, &upgraded, boundary, parent));
        let private = BatchContext {
            business_program: payment_program_id(),
            semantic_version: PRIVATE_NOV_PAYMENT_SEMANTIC_VERSION,
            receipt_codec: payment_receipt_codec(),
            ..original
        };
        assert!(!matches_configured(None, &private, boundary, parent));
        assert!(!matches_configured(
            Some(&schedule),
            &private,
            boundary,
            parent
        ));
        let next = replacement_rules(&policy)?;
        let replacement = BatchContext {
            business_program: next.program,
            semantic_version: next.semantic_version,
            effect_contract: next.effects,
            receipt_codec: next.receipts,
            ..upgraded
        };
        assert!(!schedule.supports_device_replacement_at(boundary.height));
        assert!(!schedule.matches(&replacement, boundary, parent));
        config.activation.next = next;
        assert!(BusinessSchedule::verify(&config, &original, &policy, &set).is_err());
        config.approvals[0].signature = key.sign(&config.activation.signing_bytes()?).to_bytes();
        let replacement_schedule = BusinessSchedule::verify(&config, &original, &policy, &set)?;
        assert!(!replacement_schedule.supports_device_replacement_at(parent.height));
        assert!(replacement_schedule.supports_device_replacement_at(boundary.height));
        assert!(replacement_schedule.matches(&replacement, boundary, parent));
        assert!(!replacement_schedule.matches(&upgraded, boundary, parent));
        assert!(!replacement_schedule.supports_persistent_device_grants_at(boundary.height));
        let mut persistent = config.clone();
        let persistent_rules = persistent_device_grant_rules(&policy)?;
        persistent.activation.next = persistent_rules;
        assert!(BusinessSchedule::verify(&persistent, &original, &policy, &set).is_err());
        persistent.approvals[0].signature =
            key.sign(&persistent.activation.signing_bytes()?).to_bytes();
        let persistent_schedule = BusinessSchedule::verify(&persistent, &original, &policy, &set)?;
        assert!(!persistent_schedule.supports_persistent_device_grants_at(parent.height));
        assert!(persistent_schedule.supports_persistent_device_grants_at(boundary.height));
        let mut resolved = original;
        persistent_schedule.apply(&mut resolved, boundary.height);
        assert_eq!(rules(&resolved), persistent_rules);
        let mut numbered = config.clone();
        numbered.activation = BusinessActivation {
            context: Context {
                height: boundary.height + 3,
                ..boundary
            },
            previous: next,
            next: numbered_rules(&policy)?,
            ..activation
        };
        numbered.approvals[0].signature =
            key.sign(&numbered.activation.signing_bytes()?).to_bytes();
        assert!(BusinessSchedule::verify(&numbered, &original, &policy, &set).is_err());
        numbered.predecessor = Some(Box::new(config));
        let installed = BusinessSchedule::verify(&numbered, &original, &policy, &set)?;
        assert!(installed.matches(&replacement, boundary, parent));
        let mut after = replacement;
        installed.apply(&mut after, numbered.activation.context.height);
        assert_eq!(rules(&after), numbered.activation.next);
        numbered.predecessor.as_mut().unwrap().approvals.clear();
        assert!(BusinessSchedule::verify(&numbered, &original, &policy, &set).is_err());
        Ok(())
    }
}
