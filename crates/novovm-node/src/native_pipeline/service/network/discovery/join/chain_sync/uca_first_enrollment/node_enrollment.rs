//! Prepare ordinary node enrollment using the certified local NOVONET state.
use super::*;
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::{
    pq_signature::AoemMldsaParameterSet, uca_registration::registration_identity_from_key_ref,
};
use novovm_protocol::{
    native_economics::{
        enrollment_amounts, EconomicError, EnrollmentAccountIntent, EnrollmentFeeSource,
        EnrollmentSponsorKind, SignedEnrollmentSponsorV1, ENROLLMENT_RECEIVING_CONTEXT,
    },
    uca_application::APPLICATION_GRANT_NO_EXPIRY,
    uca_enrollment::{
        UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT, FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_registration::{UcaRegistrationIntentV1, UCA_REGISTRATION_MAX_WINDOW},
};
use novovm_relay::purpose_keys::{read_mldsa_material, PurposeV1};

pub struct NativeNodeEnrollmentCustody<'a> {
    pub identity: &'a Path,
    pub device: &'a Path,
    pub receiving: &'a Path,
}

pub enum NativeNodeEnrollmentMode {
    Review,
    Sign(Option<SignedEnrollmentSponsorV1>),
}

#[derive(Serialize)]
pub struct NativeNodeEnrollment {
    pub identity: UcaIdentityIdV1,
    pub binding: EnrollmentAccountIntent,
    pub treasury_account: AccountId,
    pub valid_from_height: u64,
    pub valid_until_height: u64,
    pub verified_height: u64,
    pub verified_state_root: [u8; 32],
    pub reward_covers_fee: bool,
    pub aoem_library_sha256: String,
    #[serde(skip)]
    pub signed: Option<Vec<u8>>,
}

impl InstalledUcaAuthority {
    /// Return public sponsor material or sign the original atomic request. This
    /// operates on a synchronized local cache and never submits a transaction.
    pub fn prepare_native_node_enrollment(
        &self,
        custody: NativeNodeEnrollmentCustody<'_>,
        treasury_account: [u8; 32],
        requested_height: Option<u64>,
        mode: NativeNodeEnrollmentMode,
    ) -> Result<NativeNodeEnrollment> {
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            head.first_enrollment,
            "ordinary enrollment is awaiting certified activation"
        );
        let next = head
            .point
            .height
            .checked_add(1)
            .context("node enrollment height overflow")?;
        let valid_from = requested_height.unwrap_or(next);
        let valid_until = valid_from
            .checked_add(UCA_REGISTRATION_MAX_WINDOW)
            .context("node enrollment window overflow")?;
        ensure!(
            valid_from > 1 && valid_from <= next && next <= valid_until,
            "node enrollment height is outside its authorized window"
        );

        use novovm_protocol::private_nov::private_nov_owner_reference;
        let treasury = AccountId::Bytes32(treasury_account);
        let founder = self.read_receiving_position(&head, &nodes, FOUNDER_RECEIVING_POSITION)?;
        ensure!(
            treasury_account != [0; 32] && founder.account != treasury,
            "invalid treasury"
        );
        let pin = private_economy::Domain {
            chain: self.domain.0,
            signing_domain: self.domain.1,
            founder_binding: private_nov_owner_reference(&founder.account),
            treasury_binding: private_nov_owner_reference(&treasury),
        }
        .economic_domain()?;
        let state = OwnedStateInput::capture(
            &nodes,
            head.point.state_root,
            &private_economy::economic_declarations(pin)?,
            BUDGET,
        )?;
        let ledger = verified_native_economics(head, pin, &state)?;
        let covered = match enrollment_amounts(ledger.nonfounder_count, EnrollmentFeeSource::Reward)
        {
            Ok(_) => true,
            Err(EconomicError::InvalidFeeSource) => false,
            Err(error) => return Err(error.into()),
        };

        let (chain, genesis) = self.domain;
        let root = read_mldsa_material(custody.identity, PurposeV1::Identity, chain)?;
        let device = read_mldsa_material(custody.device, PurposeV1::Transport, chain)?;
        let receiving = read_mldsa_material(custody.receiving, PurposeV1::AssetManagement, chain)?;
        ensure!(
            root.public_key != device.public_key
                && root.public_key != receiving.public_key
                && device.public_key != receiving.public_key,
            "node identity, device and receiving keys must be independent"
        );
        let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &root.public_key);
        let identity = UcaIdentityIdV1::new(&registration_identity_from_key_ref(&key_ref))
            .map_err(anyhow::Error::msg)?;
        let identity_key = identity_origin_key(chain, &genesis, identity.as_str())?;
        ensure!(
            read_state_value(&nodes, head.point.state_root, &identity_key)?.is_none(),
            "node identity is already registered"
        );
        let device_scope = ApplicationGrantSelectorV1::novonet_self_device(
            chain,
            genesis,
            identity.clone(),
            &device.public_key,
        );
        let mut first = SignedUcaFirstEnrollmentV1 {
            intent: UcaFirstEnrollmentIntentV1 {
                registration: UcaRegistrationIntentV1 {
                    chain_id: chain,
                    genesis,
                    identity: identity.clone(),
                    primary_key_ref: key_ref.as_slice().try_into()?,
                    valid_from_height: valid_from,
                    valid_until_height: valid_until,
                },
                device_scope,
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
            },
            root_public_key: root.public_key,
            device_public_key: device.public_key,
            root_signature: Vec::new(),
            device_signature: Vec::new(),
        };
        let binding = SignedEconomicEnrollmentV1::binding(&first, &receiving.public_key, None)?;
        let mut result = NativeNodeEnrollment {
            identity,
            binding,
            treasury_account: treasury,
            valid_from_height: valid_from,
            valid_until_height: valid_until,
            verified_height: head.point.height,
            verified_state_root: head.point.state_root,
            reward_covers_fee: covered,
            aoem_library_sha256: self.profile.library_sha256.clone(),
            signed: None,
        };
        let NativeNodeEnrollmentMode::Sign(sponsor) = mode else {
            return Ok(result);
        };
        if covered {
            ensure!(
                sponsor.is_none(),
                "the enrollment reward covers the identity fee"
            );
        } else {
            ensure!(
                sponsor.is_some(),
                "a signed identity fee authorization is required"
            );
        }
        if let Some(sponsor) = &sponsor {
            if sponsor.intent.kind == EnrollmentSponsorKind::Voucher {
                let voucher = self.verify_enrollment_voucher(&sponsor.public_key)?;
                ensure!(
                    voucher.certified_height == head.point.height
                        && voucher.state_root == head.point.state_root,
                    "voucher evidence differs from the certified enrollment quote"
                );
            }
        }

        let message = SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, treasury)?;
        let signer = self
            .facade
            .mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)?;
        first.root_signature = signer.sign(
            &first.root_public_key,
            &root.expanded_secret_key,
            &message,
            FIRST_ENROLLMENT_ROOT_CONTEXT,
        )?;
        first.device_signature = signer.sign(
            &first.device_public_key,
            &device.expanded_secret_key,
            &message,
            FIRST_ENROLLMENT_DEVICE_CONTEXT,
        )?;
        let receiving_signature = signer.sign(
            &receiving.public_key,
            &receiving.expanded_secret_key,
            &binding.signing_bytes()?,
            ENROLLMENT_RECEIVING_CONTEXT,
        )?;
        let signed = SignedEconomicEnrollmentV1 {
            first_enrollment: first.encode()?,
            treasury_account: treasury,
            founder_asset_account: None,
            receiving_public_key: receiving.public_key,
            receiving_signature,
            sponsor,
        };
        let raw = signed.encode()?;
        paid_enrollment::PaidEnrollment::verify_for_export(
            &self.facade,
            &raw,
            result.binding,
            next,
        )?;
        ensure!(
            self.current_economic_state()?.0.point == head.point,
            "certified enrollment quote changed while signing"
        );
        result.signed = Some(raw);
        Ok(result)
    }
}

impl InstalledUcaAuthority {
    /// Check the exact wallet envelope against this installed certified H1.
    /// A successful check does not enable a rule, reserve a position or submit.
    pub fn verify_first_reward_envelope(&self, reviewed_request: &[u8], raw: &[u8]) -> Result<()> {
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            head.first_enrollment && head.point.height == 1,
            "requires certified H1 enrollment state"
        );
        let parent = head.point.state_root;
        paid_enrollment::PaidEnrollment::verify_first_reward_at(
            &self.facade,
            raw,
            reviewed_request,
            self.domain,
            parent,
            |key| read_state_value(&nodes, parent, key),
        )?;
        ensure!(
            self.current_economic_state()?.0.point == head.point,
            "certified parent changed during verification"
        );
        Ok(())
    }
}

#[cfg(feature = "genesis-pair-qualification")]
impl InstalledUcaAuthority {
    fn check_applicant_envelope(&self, reviewed_request: &[u8], raw: &[u8]) -> Result<()> {
        #[cfg(not(all(test, feature = "isolated-classic-reward")))]
        {
            self.verify_first_reward_envelope(reviewed_request, raw)
        }
        #[cfg(all(test, feature = "isolated-classic-reward"))]
        {
            let (head, nodes) = self.current_economic_state()?;
            ensure!(head.first_enrollment, "not an enrollment domain");
            let parent = head.point.state_root;
            paid_enrollment::PaidEnrollment::verify_applicant_at(
                &self.facade,
                raw,
                reviewed_request,
                self.domain,
                (head.point.height, parent),
                |key| read_state_value(&nodes, parent, key),
            )?;
            ensure!(
                self.current_economic_state()?.0.point == head.point,
                "certified applicant parent changed"
            );
            Ok(())
        }
    }

    #[cfg(all(test, feature = "isolated-classic-reward"))]
    pub(crate) fn applicant_output_index(
        &self,
        ctx: &novovm_protocol::native_economics::reward::RewardContext,
    ) -> Result<u64> {
        use crate::native_pipeline::business::nov_privacy::note_state::private_economy;
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            head.first_enrollment
                && (ctx.chain, ctx.genesis) == self.domain
                && head.point.state_root == ctx.parent
                && ctx.prior_count.checked_add(1) == Some(head.point.height)
                && ctx.classic_applicant_position(),
            "wrong Classic issuance parent"
        );
        let cursor =
            read_state_value(&nodes, ctx.parent, &private_economy::reward_cursor_key(ctx))?;
        match (ctx.prior_count, cursor) {
            (0, None) => Ok(0),
            (0, Some(_)) | (_, None) => anyhow::bail!("unexpected Classic cursor state"),
            (prefix, Some(bytes)) => {
                let index = u64::from_be_bytes(bytes.as_slice().try_into()?);
                ensure!(
                    index >= prefix && index < u64::MAX,
                    "invalid Classic cursor"
                );
                Ok(index)
            }
        }
    }

    /// Read-only isolated check. No registration, issuance or spend is enabled.
    pub fn verify_first_reward_destination(
        &self,
        reviewed_request: &[u8],
        raw: &[u8],
        approval: &novovm_exec::nov_payment_proof::DestinationApproval,
    ) -> Result<()> {
        // Reject substituted destinations before the expensive proof checks.
        // The applicant is not an existing account in H1. Its receiving key
        // is authenticated by the root, device and receiving proofs below.
        approval.check_signature(&self.facade, raw)?;
        self.check_applicant_envelope(reviewed_request, raw)
    }

    /// Isolated verification only. The producer cannot choose the parent,
    /// trust a caller-supplied authorization digest or install a ring member.
    pub fn verify_first_reward_recipient(
        &self,
        reviewed_request: &[u8],
        raw: &[u8],
        approval: &novovm_exec::nov_payment_proof::DestinationApproval,
        evidence: &[u8],
    ) -> Result<()> {
        let head = self.current_economic_state()?.0.point;
        self.check_applicant_envelope(reviewed_request, raw)?;
        novovm_exec::nov_payment_proof::NovRewardSession::verify_first_recipient(
            &self.facade,
            raw,
            approval,
            evidence,
        )?;
        ensure!(
            self.current_economic_state()?.0.point == head,
            "certified parent changed during recipient verification"
        );
        Ok(())
    }
}
