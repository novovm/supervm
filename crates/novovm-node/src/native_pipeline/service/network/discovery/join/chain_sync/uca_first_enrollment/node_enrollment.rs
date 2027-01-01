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

enum Root<'a> {
    Local(&'a Path),
    Isolated(&'a [u8], &'a [u8]),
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
    #[serde(skip)]
    economic_pin: [u8; 32],
    #[serde(skip)]
    prior_count: u64,
    pub aoem_library_sha256: String,
    #[serde(skip)]
    pub signed: Option<Vec<u8>>,
}

impl InstalledUcaAuthority {
    /// Public portion of the two independent, local enrollment keys. Never
    /// regenerate a missing key when resuming an existing approval.
    #[cfg(windows)]
    pub fn enrollment_public_keys(
        &self,
        device: &Path,
        receiving: &Path,
        create: bool,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        use novovm_relay::purpose_keys::{generate_mldsa, load_mldsa, PurposeKeyMaterialV3};
        let (head, _) = self.current_economic_state()?;
        ensure!(
            (head.first_enrollment || head.deferred_capable) && head.point.height > 0,
            "activation pending"
        );
        let signer = self
            .facade
            .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let key = |path: &Path, purpose: PurposeV1| -> Result<Vec<u8>> {
            let check = |public: &[u8], secret: &[u8], challenge: &[u8]| {
                let proof = signer.sign(public, secret, challenge, purpose.pair_context())?;
                signer.verify(public, challenge, purpose.pair_context(), &proof)?;
                Ok(())
            };
            if create && !path.try_exists()? {
                generate_mldsa(
                    path,
                    purpose,
                    self.domain.0,
                    || {
                        let key = signer.generate_keypair()?;
                        PurposeKeyMaterialV3::new(key.public_key, key.expanded_secret_key)
                    },
                    check,
                )?;
            }
            Ok(load_mldsa(path, purpose, self.domain.0, check)?.public_key)
        };
        let pair = (
            key(device, PurposeV1::Transport)?,
            key(receiving, PurposeV1::AssetManagement)?,
        );
        ensure!(pair.0 != pair.1, "device and receiving keys must differ");
        Ok(pair)
    }

    /// Return public sponsor material or sign the original atomic request. This
    /// operates on a synchronized local cache and never submits a transaction.
    pub fn prepare_native_node_enrollment(
        &self,
        custody: NativeNodeEnrollmentCustody<'_>,
        treasury_account: [u8; 32],
        requested_height: Option<u64>,
        mode: NativeNodeEnrollmentMode,
    ) -> Result<NativeNodeEnrollment> {
        self.prepare_bound_enrollment(
            Root::Local(custody.identity),
            custody.device,
            custody.receiving,
            treasury_account,
            requested_height,
            mode,
        )
    }

    /// Reopen a node's original, reward-funded request without signing again.
    /// Check provenance at its signed height, even after registration or expiry.
    /// Fresh admission still requires the current certified state and window.
    pub fn verify_native_node_enrollment(
        &self,
        custody: NativeNodeEnrollmentCustody<'_>,
        treasury: [u8; 32],
        valid_from: u64,
        raw: &[u8],
    ) -> Result<()> {
        let signed = SignedEconomicEnrollmentV1::decode(raw)?;
        let (first, binding) = signed.check_shape()?;
        let (chain, genesis) = self.domain;
        let registration = &first.intent.registration;
        ensure!(
            signed.sponsor.is_none()
                && signed.founder_asset_account.is_none()
                && signed.treasury_account == AccountId::Bytes32(treasury)
                && (binding.chain_id, binding.genesis) == self.domain
                && valid_from > 1
                && registration.valid_from_height == valid_from
                && valid_from.checked_add(UCA_REGISTRATION_MAX_WINDOW)
                    == Some(registration.valid_until_height)
                && first.intent.expires_at_height == APPLICATION_GRANT_NO_EXPIRY
                && first.intent.device_scope
                    == ApplicationGrantSelectorV1::novonet_self_device(
                        chain,
                        genesis,
                        registration.identity.clone(),
                        &first.device_public_key,
                    ),
            "different node enrollment scope"
        );
        let pins = self
            .profile
            .verification
            .as_ref()
            .context("missing validator pins")?;
        ensure!(
            pins.validators
                .iter()
                .any(|v| v.transport_public_key == first.device_public_key)
                && first.root_public_key != first.device_public_key
                && first.root_public_key != signed.receiving_public_key
                && first.device_public_key != signed.receiving_public_key,
            "unexpected validator device or reused node key"
        );
        for (path, purpose, public) in [
            (
                custody.identity,
                PurposeV1::Identity,
                &first.root_public_key,
            ),
            (
                custody.device,
                PurposeV1::Transport,
                &first.device_public_key,
            ),
            (
                custody.receiving,
                PurposeV1::AssetManagement,
                &signed.receiving_public_key,
            ),
        ] {
            ensure!(
                &read_mldsa_material(path, purpose, chain)?.public_key == public,
                "node key differs from signed enrollment"
            );
        }
        paid_enrollment::PaidEnrollment::verify_for_export(&self.facade, raw, binding, valid_from)
    }

    /// Assemble only the reward-funded application approved inside AppContainer.
    pub fn complete_isolated_enrollment(
        &self,
        public: &[u8],
        signature: &[u8],
        device: &Path,
        receiving: &Path,
        treasury: [u8; 32],
        valid_from: u64,
    ) -> Result<NativeNodeEnrollment> {
        self.prepare_bound_enrollment(
            Root::Isolated(public, signature),
            device,
            receiving,
            treasury,
            Some(valid_from),
            NativeNodeEnrollmentMode::Sign(None),
        )
    }

    fn prepare_bound_enrollment(
        &self,
        root: Root<'_>,
        device_path: &Path,
        receiving_path: &Path,
        treasury_account: [u8; 32],
        requested_height: Option<u64>,
        mode: NativeNodeEnrollmentMode,
    ) -> Result<NativeNodeEnrollment> {
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            head.first_enrollment || head.deferred_capable,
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
        let (public, secret, detached) = match root {
            Root::Local(path) => {
                let key = read_mldsa_material(path, PurposeV1::Identity, chain)?;
                (key.public_key, Some(key.expanded_secret_key), None)
            }
            Root::Isolated(key, signature) => {
                ensure!(
                    key.len() == novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES
                        && signature.len() == novovm_protocol::uca_spend::MLDSA65_SIGNATURE_BYTES,
                    "invalid isolated approval"
                );
                (key.to_vec(), None, Some(signature))
            }
        };
        let device = read_mldsa_material(device_path, PurposeV1::Transport, chain)?;
        let receiving = read_mldsa_material(receiving_path, PurposeV1::AssetManagement, chain)?;
        ensure!(
            public != device.public_key
                && public != receiving.public_key
                && device.public_key != receiving.public_key,
            "node identity, device and receiving keys must be independent"
        );
        let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &public);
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
            root_public_key: public,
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
            economic_pin: pin,
            prior_count: ledger.nonfounder_count,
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
        first.root_signature = if let Some(signature) = detached {
            self.facade
                .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
                .verify(
                    &first.root_public_key,
                    &message,
                    FIRST_ENROLLMENT_ROOT_CONTEXT,
                    signature,
                )?;
            signature.to_vec()
        } else {
            signer.sign(
                &first.root_public_key,
                &secret.context("missing root custody")?,
                &message,
                FIRST_ENROLLMENT_ROOT_CONTEXT,
            )?
        };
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

    /// Resolve an issued identity's unspent reward without exporting mobile
    /// keys. The protected wallet still signs the view and verifies the packet.
    pub fn certified_reserved_reward(
        &self,
        reviewed: &[u8],
    ) -> Result<(
        novovm_protocol::native_economics::reward::RewardContext,
        [u8; 32],
    )> {
        let (head, nodes) = self.current_economic_state()?;
        ensure!(head.deferred_capable, "deferred enrollment not active");
        let signed = SignedEconomicEnrollmentV1::decode(reviewed)?;
        let (_, binding) = signed.check_shape()?;
        ensure!(
            (binding.chain_id, binding.genesis) == self.domain,
            "wrong enrollment domain"
        );
        let position = self
            .first_enrollment_origin(reviewed)?
            .context("identity not finalized")?;
        ensure!(position.height <= head.point.height, "future reservation");
        let (pin, prior_count) =
            paid_enrollment::settlement::reserved_rank(reviewed, position, |k| {
                read_state_value(&nodes, head.point.state_root, k)
            })?;
        paid_enrollment::PaidEnrollment::verify_for_export(
            &self.facade,
            reviewed,
            binding,
            position.height,
        )?;
        ensure!(
            self.current_economic_state()?.0.point == head.point,
            "reward parent changed"
        );
        Ok((
            novovm_protocol::native_economics::reward::RewardContext {
                chain: self.domain.0,
                genesis: self.domain.1,
                parent: head.point.state_root,
                position,
                prior_count,
                treasury: signed.treasury_account,
            },
            pin,
        ))
    }

    /// Resolve the reward for the first command of the next block. A wallet
    /// cannot choose an arbitrary parent, ordinal or treasury controller.
    pub fn with_reviewed_enrollment_reward<T>(
        &self,
        device_path: &Path,
        receiving_path: &Path,
        reviewed: &[u8],
        claim: &novovm_protocol::private_nov::NovViewingKeyClaimV2,
        issue: impl FnOnce(
            &novovm_exec::AoemExecFacade,
            &novovm_protocol::native_economics::reward::RewardContext,
            [u8; 32],
            &[u8],
            u64,
            [u8; 32],
        ) -> Result<T>,
    ) -> Result<T> {
        use novovm_protocol::{
            native_economics::reward::RewardContext, private_nov::NOV_VIEWING_KEY_CONTEXT_V2,
            uca_number::UcaOriginV1,
        };
        let signed = SignedEconomicEnrollmentV1::decode(reviewed)?;
        let (first, binding) = signed.check_shape()?;
        let (chain, genesis) = self.domain;
        ensure!(
            signed.sponsor.is_none()
                && signed.founder_asset_account.is_none()
                && binding.chain_id == chain
                && binding.genesis == genesis
                && claim.chain_id == chain
                && claim.genesis == genesis
                && claim.account == binding.receiving_account()?
                && claim.authorization_epoch == 1,
            "reviewed reward enrollment changed"
        );
        let (head, nodes) = self.current_economic_state()?;
        let treasury = signed.treasury_account;
        let origin = self.first_enrollment_origin(reviewed)?;
        check_reward_route(
            head.point.height,
            head.first_enrollment,
            head.deferred_enrollment,
            false,
            origin,
        )?;
        let (position, prior_count, economic_pin) = if let Some(position) = origin {
            let device = read_mldsa_material(device_path, PurposeV1::Transport, chain)?;
            ensure!(
                device.public_key == first.device_public_key
                    && device.public_key != signed.receiving_public_key
                    && first.root_public_key != signed.receiving_public_key
                    && first.root_public_key != device.public_key
                    && position.height <= head.point.height,
                "different certified enrollment device"
            );
            let (pin, rank) =
                paid_enrollment::settlement::reserved_rank(reviewed, position, |k| {
                    read_state_value(&nodes, head.point.state_root, k)
                })?;
            (position, rank, pin)
        } else {
            let quote = self.prepare_bound_enrollment(
                Root::Isolated(&first.root_public_key, &first.root_signature),
                device_path,
                receiving_path,
                treasury.as_bytes().try_into()?,
                Some(first.intent.registration.valid_from_height),
                NativeNodeEnrollmentMode::Review,
            )?;
            ensure!(
                quote.reward_covers_fee
                    && binding == quote.binding
                    && head.point.height == quote.verified_height
                    && head.point.state_root == quote.verified_state_root,
                "certified enrollment parent changed"
            );
            (
                UcaOriginV1 {
                    height: head
                        .point
                        .height
                        .checked_add(1)
                        .context("enrollment height overflow")?,
                    index: 0,
                },
                quote.prior_count,
                quote.economic_pin,
            )
        };
        paid_enrollment::PaidEnrollment::verify_for_export(
            &self.facade,
            reviewed,
            binding,
            position.height,
        )?;
        let account = Account::try_from(treasury.as_bytes()).map_err(anyhow::Error::msg)?;
        let controller = read_account_authority_with(chain, &genesis, &account, |key| {
            read_state_value(&nodes, head.point.state_root, key)
        })?;
        ensure!(controller.active, "inactive treasury controller");
        let receiving = read_mldsa_material(receiving_path, PurposeV1::AssetManagement, chain)?;
        ensure!(
            receiving.public_key == signed.receiving_public_key,
            "receiving key changed"
        );
        let signature = self
            .facade
            .mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)?
            .sign(
                &receiving.public_key,
                &receiving.expanded_secret_key,
                &claim.signing_bytes()?,
                NOV_VIEWING_KEY_CONTEXT_V2,
            )?;
        drop(receiving);
        let context = RewardContext {
            chain,
            genesis,
            parent: head.point.state_root,
            position,
            prior_count,
            treasury,
        };
        issue(
            &self.facade,
            &context,
            economic_pin,
            &signature,
            controller.current_spend_epoch,
            controller.management_key_ref,
        )
    }
}

impl InstalledUcaAuthority {
    /// Check the exact wallet envelope against this installed certified H1.
    /// A successful check does not enable a rule, reserve a position or submit.
    pub fn verify_first_reward_envelope(&self, reviewed_request: &[u8], raw: &[u8]) -> Result<()> {
        self.check_reward_envelope(reviewed_request, raw, true)
    }

    /// Check a consecutive paid registration against the installed certified
    /// parent. Both the position and supply prefix are independently checked.
    pub fn verify_enrollment_reward_envelope(
        &self,
        reviewed_request: &[u8],
        raw: &[u8],
    ) -> Result<()> {
        self.check_reward_envelope(reviewed_request, raw, false)
    }

    fn check_reward_envelope(
        &self,
        reviewed_request: &[u8],
        raw: &[u8],
        first_only: bool,
    ) -> Result<()> {
        let (head, nodes) = self.current_economic_state()?;
        let origin = if first_only {
            None
        } else {
            self.first_enrollment_origin(reviewed_request)?
        };
        check_reward_route(
            head.point.height,
            head.first_enrollment,
            head.deferred_enrollment,
            first_only,
            origin,
        )?;
        let parent = head.point.state_root;
        let read = |key: &[u8]| read_state_value(&nodes, parent, key);
        if first_only {
            paid_enrollment::PaidEnrollment::verify_first_reward_at(
                &self.facade,
                raw,
                reviewed_request,
                self.domain,
                parent,
                read,
            )?;
        } else if let Some(position) = origin {
            ensure!(position.height <= head.point.height, "future reservation");
            paid_enrollment::settlement::verify_reserved(
                &self.facade,
                raw,
                reviewed_request,
                parent,
                position,
                read,
            )?;
        } else {
            paid_enrollment::PaidEnrollment::verify_reward_at(
                &self.facade,
                raw,
                reviewed_request,
                self.domain,
                parent,
                head.point.height,
                read,
            )?;
        }
        ensure!(
            self.current_economic_state()?.0.point == head.point,
            "certified parent changed during verification"
        );
        Ok(())
    }
}

// The last block can be a payment. A finalized identity always requires a
// matching unspent reservation at this root, checked by reserved_rank.
fn check_reward_route(
    height: u64,
    registration: bool,
    deferred: bool,
    first_only: bool,
    origin: Option<UcaOriginV1>,
) -> Result<()> {
    let valid = if first_only {
        height == 1 && registration && !deferred && origin.is_none()
    } else if let Some(position) = origin {
        position.height >= 2 && position.height <= height
    } else {
        height >= 1 && registration && !deferred
    };
    ensure!(
        valid,
        "requires matching certified enrollment state or finalized reservation"
    );
    Ok(())
}

#[test]
fn payment_head_does_not_discard_finalized_reward_origin() {
    let origin = Some(UcaOriginV1 {
        height: 4,
        index: 1,
    });
    assert!(check_reward_route(5, false, false, false, origin).is_ok());
    assert!(check_reward_route(5, false, false, false, None).is_err());
    assert!(check_reward_route(5, true, true, false, None).is_err());
    assert!(check_reward_route(3, true, true, false, origin).is_err());
    assert!(check_reward_route(5, false, false, true, origin).is_err());
    assert!(check_reward_route(1, true, false, true, None).is_ok());
}
