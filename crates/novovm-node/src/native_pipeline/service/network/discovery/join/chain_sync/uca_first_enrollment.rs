//! One portable finality and state witness for the original bound UCA enrollment.
use super::*;
use crate::native_pipeline::{
    business::{
        nov_privacy::note_state::private_economy,
        quoted_transfer::Account,
        record_pages,
        uca_application::{
            phone_recovery, ApplicationGrantAccessV1, ApplicationGrantObservationV1,
        },
        uca_identity::IdentityAccessV1,
        uca_number::{identity_origin_key, origin_identity_key},
        uca_registration::{origin_batch::initial_device_grants, paid_enrollment},
        uca_spend_state::read_account_authority_with,
    },
    service::config::uca_genesis::GenesisFounderAuthorityV1,
    state::{
        frontier::{CaptureBudget, DeclaredAccess, OwnedStateInput},
        tree::{read_state_value, StateNodeReader},
    },
};
use novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1;
use novovm_protocol::{
    native_economics::{
        reward::packet as reward_packet, EnrollmentSponsorIntent, FounderReceivingRecordV1,
        SignedEconomicEnrollmentV1, FOUNDER_RECEIVING_POSITION, FOUNDER_UCA_ORIGIN,
    },
    native_query::{
        AccountId, ApplicationGrantStateV1, ApplicationGrantViewV1, IdentityStatusV1,
        UcaIdentityIdV1,
    },
    uca_application::{
        ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
        APPLICATION_GRANT_NO_EXPIRY,
    },
    uca_enrollment::SignedUcaFirstEnrollmentV1,
    uca_number::{ProofPositionV2, UcaOriginV1},
    uca_receiving_number::UcaReceivingNumberV2,
    uca_spend::{spend_key_ref_v1, MLDSA65_PUBLIC_KEY_BYTES},
};

#[path = "income_proof.rs"]
mod income_proof;
const MAGIC: &[u8; 8] = b"NVUCAE01";
const IDENTITY_V2_MAGIC: &[u8; 8] = b"NVUCAE02";
const RECEIVING_MAGIC: &[u8; 8] = b"NVUCAR03";
const PAID_RECEIVING_MAGIC: &[u8; 8] = b"NVUCAR04";
const ECONOMICS_MAGIC: &[u8; 8] = b"NVECON03";
const BUDGET: CaptureBudget = CaptureBudget {
    keys: 41,
    nodes: 41 * 257,
    bytes: 1024 * 1024,
};
const MAX_WITNESS_WIRE_BYTES: usize = BUDGET.bytes + BUDGET.nodes * 34 + BUDGET.keys * 259 + 48;
const MAX_ECONOMICS_PROOF_BYTES: usize =
    ECONOMICS_MAGIC.len() + 4 + 12 + finalized_header::MAX_BYTES + MAX_WITNESS_WIRE_BYTES;
/// An independently verified historical enrollment, with its permanent number.
/// The initial device grant is verified at this root; current authority still
/// follows the finalized revocation and replacement rules.
#[derive(Debug, Clone, Serialize)]
pub struct VerifiedFirstEnrollment {
    pub request_hash: [u8; 32],
    pub enrollment_id: [u8; 32],
    pub position: Option<ProofPositionV2>,
    pub origin: UcaOriginV1,
    pub number: String,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub device_scope: ApplicationGrantSelectorV1,
    pub initial_device_scopes: Vec<ApplicationGrantSelectorV1>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifiedFounderReceiving {
    pub enrollment_id: [u8; 32],
    pub position: ProofPositionV2,
    pub owner_number: String,
    pub receiving_number: String,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub record: FounderReceivingRecordV1,
    pub asset_public_key: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifiedPaidReceiving {
    pub enrollment_id: [u8; 32],
    pub position: ProofPositionV2,
    pub owner_number: String,
    pub receiving_number: String,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub account: novovm_protocol::native_query::AccountId,
    pub asset_public_key: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedUcaAddressV2 {
    pub position: ProofPositionV2,
    pub identity: UcaIdentityIdV1,
    pub certified_height: u64,
    pub state_root: [u8; 32],
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedReceivingV2 {
    pub position: ProofPositionV2,
    pub number: String,
    pub account: AccountId,
    pub public_key: Vec<u8>,
    pub certified_height: u64,
    pub state_root: [u8; 32],
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifiedEnrollmentVoucher {
    pub account: AccountId,
    pub certified_height: u64,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifiedNativeEconomics {
    pub height: u64,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub economic_domain: [u8; 32],
    pub nonfounder_count: u64,
    pub issued_atoms: u128,
    pub identity_fees_atoms: u128,
    pub contribution_atoms: u128,
}

#[path = "uca_first_enrollment/device_revocation.rs"]
mod device_revocation;
#[path = "uca_first_enrollment/node_enrollment.rs"]
mod node_enrollment;
pub use node_enrollment::{
    NativeNodeEnrollment, NativeNodeEnrollmentCustody, NativeNodeEnrollmentMode,
};

impl InstalledUcaAuthority {
    pub fn resolve_uca_address(&self, number: &str) -> Result<ResolvedUcaAddressV2> {
        let position: ProofPositionV2 = number.parse()?;
        ensure!(
            position.proof_index == ProofPositionV2::IDENTITY,
            "expected a UCA identity number"
        );
        let (head, nodes) = self.current_economic_state()?;
        self.read_uca_position(&head, &nodes, position)
    }

    /// Resolve the UCA and read all four revisions from one independently
    /// certified root before asking the owner to sign a replacement.
    pub fn prepare_phone_replacement(
        &self,
        number: &str,
        previous_device_public_key: &[u8],
        new_device_public_key: &[u8],
        valid_until_height: u64,
    ) -> Result<ApplicationGrantIntentV1> {
        ensure!(
            previous_device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "invalid previous ML-DSA-65 device key"
        );
        self.prepare_phone_replacement_inner(
            number,
            Some(Sha256::digest(previous_device_public_key).into()),
            new_device_public_key,
            valid_until_height,
        )
    }

    /// Recover the currently tracked phone from certified state without
    /// relying on the old phone, a locator, or a copy of the enrollment row.
    pub fn prepare_recovered_phone_replacement(
        &self,
        number: &str,
        new_device_public_key: &[u8],
        valid_until_height: u64,
    ) -> Result<ApplicationGrantIntentV1> {
        self.prepare_phone_replacement_inner(
            number,
            None,
            new_device_public_key,
            valid_until_height,
        )
    }

    fn prepare_phone_replacement_inner(
        &self,
        number: &str,
        previous_device: Option<[u8; 32]>,
        new_device_public_key: &[u8],
        valid_until_height: u64,
    ) -> Result<ApplicationGrantIntentV1> {
        let position: ProofPositionV2 = number.parse()?;
        ensure!(
            position.proof_index == ProofPositionV2::IDENTITY,
            "expected a UCA identity number"
        );
        ensure!(
            new_device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "invalid new ML-DSA-65 device key"
        );
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            head.phone_replacement,
            "the certified chain has no atomic phone replacement rules"
        );
        let address = self.read_uca_position(&head, &nodes, position)?;
        let (chain, genesis) = self.domain;
        let previous_device = match previous_device {
            Some(reference) => reference,
            None => {
                ensure!(
                    head.phone_recovery,
                    "the certified chain has no phone recovery record rules"
                );
                let key = phone_recovery::key(chain, &genesis, &address.identity)?;
                phone_recovery::decode(read_state_value(&nodes, address.state_root, &key)?)?
                    .context("this UCA has no phone registered for recovery")?
            }
        };
        let network_new = ApplicationGrantSelectorV1::novonet_self_device(
            chain,
            genesis,
            address.identity.clone(),
            new_device_public_key,
        );
        let chat_new = ApplicationGrantSelectorV1::novochat_self_device(
            chain,
            genesis,
            address.identity,
            new_device_public_key,
        );
        ensure!(
            network_new.device != previous_device,
            "phone replacement requires distinct devices"
        );
        let network_old = ApplicationGrantSelectorV1 {
            device: previous_device,
            ..network_new.clone()
        };
        let chat_old = ApplicationGrantSelectorV1 {
            device: previous_device,
            ..chat_new.clone()
        };
        let height = head.point.height;
        let root = head.point.state_root;
        let old = phone_grant_observation(&nodes, &head, network_old.clone())?;
        old.check_at_root(root, height, old.revision())?;
        let ApplicationGrantStateV1::Present(owner) = old.query_state(height)? else {
            anyhow::bail!("current network device grant is missing");
        };
        let old_chat = phone_grant_observation(&nodes, &head, chat_old)?;
        old_chat.check_at_root(root, height, old_chat.revision())?;
        let next_network = phone_grant_observation(&nodes, &head, network_new.clone())?.revision();
        let next_chat = phone_grant_observation(&nodes, &head, chat_new)?.revision();
        let execution_height = height
            .checked_add(1)
            .context("application height exhausted")?;
        let intent = ApplicationGrantIntentV1 {
            selector: network_old,
            issuer_key_ref: owner.issuer_key_ref,
            expected_revision: old.revision(),
            valid_from_height: execution_height,
            valid_until_height,
            action: ApplicationGrantActionV1::Authorize {
                not_before_height: execution_height,
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
            },
        }
        .into_phone_replacement(
            network_new.device,
            next_network,
            old_chat.revision(),
            next_chat,
        )?;
        let header = self.local_header(height.try_into()?)?;
        self.confirm_fresh_head(head, EvidencePolicy::Current(None), &header)?;
        Ok(intent)
    }

    /// Verify the four expected postconditions at the current certified root.
    /// The result describes the current state, independent of transport acknowledgements.
    pub fn verify_phone_replacement_state(
        &self,
        number: &str,
        intent: &ApplicationGrantIntentV1,
    ) -> Result<ResolvedUcaAddressV2> {
        intent.validate()?;
        ensure!(
            intent.action.is_phone_replacement(),
            "expected one phone replacement command"
        );
        let position: ProofPositionV2 = number.parse()?;
        ensure!(
            position.proof_index == ProofPositionV2::IDENTITY,
            "expected a UCA identity number"
        );
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            head.phone_replacement,
            "the certified chain has no atomic phone replacement rules"
        );
        let address = self.read_uca_position(&head, &nodes, position)?;
        ensure!(
            (intent.selector.chain_id, intent.selector.genesis) == self.domain
                && intent.selector.identity == address.identity
                && address.certified_height >= intent.valid_from_height,
            "phone replacement differs from the certified UCA"
        );
        for effect in intent.state_effects() {
            let observation = phone_grant_observation(&nodes, &head, effect.selector.clone())?;
            let ApplicationGrantStateV1::Present(view) =
                observation.query_state(address.certified_height)?
            else {
                anyhow::bail!("replacement device grant is missing");
            };
            let revision = effect
                .expected_revision
                .checked_add(1)
                .context("device grant revision exhausted")?;
            let revoked = matches!(effect.action, ApplicationGrantActionV1::Revoke);
            ensure!(
                view.revision == revision
                    && view.revoked == revoked
                    && view.identity_status == IdentityStatusV1::Active
                    && view.issuer_key_ref == intent.issuer_key_ref
                    && view.identity_key_ref == intent.issuer_key_ref,
                "certified phone grant differs from the signed replacement"
            );
            if let ApplicationGrantActionV1::Authorize {
                not_before_height,
                expires_at_height,
            } = effect.action
            {
                ensure!(
                    view.not_before_height == not_before_height
                        && view.expires_at_height == expires_at_height,
                    "certified phone grant differs from the permitted authorization window"
                );
                observation.check_at_root(
                    address.state_root,
                    address.certified_height,
                    revision,
                )?;
            }
        }
        let header = self.local_header(address.certified_height.try_into()?)?;
        self.confirm_fresh_head(head, EvidencePolicy::Current(None), &header)?;
        Ok(address)
    }

    // Original UCA origins and economic identity positions share the same
    // authenticated bidirectional mapping. Only directory device checks may
    // interpret an original origin in the identity slot of a locator.
    pub(crate) fn supports_directory_protocol(protocol: [u8; 32]) -> bool {
        use crate::native_pipeline::service::config;
        protocol == config::protocol_commitment() || config::is_economic_genesis_protocol(protocol)
    }

    fn check_directory_position(position: ProofPositionV2, height: u64) -> Result<()> {
        ensure!(
            position.proof_index == ProofPositionV2::IDENTITY
                && (1..=height).contains(&position.block_height),
            "expected a finalized directory identity position"
        );
        Ok(())
    }

    /// Resolve only identity positions and authenticate the supplied transport
    /// key with the installed profile's certified directory domain.
    pub fn permits_uca_peer(&mut self, number: &str, device_public_key: &[u8]) -> Result<bool> {
        Ok(self
            .authorized_uca_peer(number, device_public_key)?
            .is_some())
    }

    /// Return the verified mapping and grant only when this key has active authority
    /// at the same certified root. Possession still requires a signed session.
    pub fn authorized_uca_peer(
        &mut self,
        number: &str,
        device_public_key: &[u8],
    ) -> Result<Option<(ResolvedUcaAddressV2, ApplicationGrantViewV1)>> {
        self.authorized_uca_directory_device(
            (self.domain.0, self.domain.1, self.protocol),
            if self.uses_uca_proof_positions() {
                number.parse()?
            } else {
                ProofPositionV2::identity(number.parse::<UcaOriginV1>()?)
            },
            device_public_key,
        )
    }

    /// Check a directory device at the locally verified finalized root before
    /// using its key to authenticate a new carrier session.
    pub fn permits_uca_directory_device(
        &mut self,
        pins: (u64, [u8; 32], [u8; 32]),
        position: ProofPositionV2,
        device_public_key: &[u8],
    ) -> Result<bool> {
        Ok(self
            .authorized_uca_directory_device(pins, position, device_public_key)?
            .is_some())
    }

    fn authorized_uca_directory_device(
        &mut self,
        pins: (u64, [u8; 32], [u8; 32]),
        position: ProofPositionV2,
        device_public_key: &[u8],
    ) -> Result<Option<(ResolvedUcaAddressV2, ApplicationGrantViewV1)>> {
        let (chain, genesis) = self.domain;
        ensure!(
            pins == (chain, genesis, self.protocol),
            "UCA directory and certified state domains differ"
        );
        ensure!(
            device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "invalid locator device key"
        );
        ensure!(
            Self::supports_directory_protocol(self.protocol),
            "unsupported UCA directory protocol"
        );
        let (head, nodes) = self.current_certified_locator_state()?;
        Self::check_directory_position(position, head.point.height)?;
        let address = self.read_uca_position(&head, &nodes, position)?;
        let selector = ApplicationGrantSelectorV1::novonet_self_device(
            chain,
            genesis,
            address.identity.clone(),
            device_public_key,
        );
        let Ok(grant) = self.read_current_device_grant(selector.clone()) else {
            return Ok(None);
        };
        Ok((grant.height == address.certified_height
            && grant.state_root == address.state_root
            && grant.permits_device_at_observed_height(&selector, grant.revision))
        .then_some((address, grant)))
    }

    pub(crate) fn resolve_uca_identity(
        &self,
        identity: &UcaIdentityIdV1,
    ) -> Result<ResolvedUcaAddressV2> {
        let (head, nodes) = self.current_economic_state()?;
        let (chain, genesis) = self.domain;
        let forward = identity_origin_key(chain, &genesis, identity.as_str())?;
        let bytes = read_state_value(&nodes, head.point.state_root, &forward)?
            .context("device identity has no certified UCA address")?;
        let position = ProofPositionV2::identity(UcaOriginV1::from_bytes(&bytes)?);
        let result = self.read_uca_position(&head, &nodes, position)?;
        ensure!(
            &result.identity == identity,
            "UCA address belongs to another identity"
        );
        Ok(result)
    }

    fn read_uca_position(
        &self,
        head: &AcceptedHead,
        nodes: &SnapshotNodes,
        position: ProofPositionV2,
    ) -> Result<ResolvedUcaAddressV2> {
        let (chain, genesis) = self.domain;
        let origin = position.transaction();
        let reverse = origin_identity_key(chain, &genesis, origin)?;
        let bytes = read_state_value(nodes, head.point.state_root, &reverse)?
            .context("UCA number is not in certified state")?;
        let identity =
            UcaIdentityIdV1::new(std::str::from_utf8(&bytes)?).map_err(anyhow::Error::msg)?;
        let forward = identity_origin_key(chain, &genesis, identity.as_str())?;
        ensure!(
            read_state_value(nodes, head.point.state_root, &forward)?.as_deref()
                == Some(&origin.to_bytes()),
            "certified UCA number does not map back to its identity"
        );
        Ok(ResolvedUcaAddressV2 {
            position,
            identity,
            certified_height: head.point.height,
            state_root: head.point.state_root,
        })
    }

    /// Authenticate a discovered route for the intended UCA, using the existing
    /// peer challenge and current, owner-issued device authorization.
    pub fn verify_addressed_novonet_peer(
        &mut self,
        number: &str,
        peer: &novovm_network::native_application::AuthenticatedApplicationPeerV1,
        device_public_key: &[u8],
        review: &UcaAuthorityReviewV1,
        proof: &[u8],
    ) -> Result<ResolvedUcaAddressV2> {
        let address = self.resolve_uca_address(number)?;
        let crate::native_pipeline::proof::uca_authority::UcaAuthorityClaimV1::DeviceGrant {
            selector,
            ..
        } = &review.claim
        else {
            anyhow::bail!("addressed peer requires a device grant");
        };
        ensure!(
            selector.identity == address.identity
                && review.height.get() == address.certified_height,
            "authenticated device grant does not belong to the addressed UCA at the current head"
        );
        let verified =
            self.verify_novonet_application_peer(peer, device_public_key, review, proof)?;
        ensure!(
            verified.state_root == address.state_root,
            "UCA address and device use different certified roots"
        );
        Ok(address)
    }

    /// Check a node's current device grant and its initial receiving account in
    /// one independently certified snapshot. Transport still verifies possession
    /// of the device key for each new peer session.
    pub fn verify_node_enrollment(
        &self,
        uca_number: &str,
        device_public_key: &[u8],
        receiving_number: &str,
    ) -> Result<ResolvedReceivingV2> {
        let position: ProofPositionV2 = uca_number.parse()?;
        let receiving: UcaReceivingNumberV2 = receiving_number.parse()?;
        ensure!(
            position == receiving.identity(),
            "receiving number refers to another UCA enrollment"
        );
        ensure!(
            device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "invalid NOVONET device public key"
        );

        let (head, nodes) = self.current_economic_state()?;
        let address = self.read_uca_position(&head, &nodes, position)?;
        let (chain, genesis) = self.domain;
        let selector = ApplicationGrantSelectorV1::novonet_self_device(
            chain,
            genesis,
            address.identity,
            device_public_key,
        );
        let grant = crate::native_pipeline::proof::uca_authority::current_device_grant(
            &nodes,
            head.point.state_root,
            head.point.height,
            selector.clone(),
        )?;
        ensure!(
            grant.permits_device_at_observed_height(&selector, grant.revision),
            "NOVONET device grant is inactive at the certified head"
        );
        self.read_receiving_position(&head, &nodes, receiving.receiving())
    }

    /// Local lookup pinned to a wallet's independently authenticated spend parent.
    pub fn resolve_receiving_at_parent(
        &self,
        number: &str,
        parent: &novovm_protocol::private_nov::PrivateNovPublicInputsV1,
    ) -> Result<ResolvedReceivingV2> {
        let parsed: UcaReceivingNumberV2 = number.parse()?;
        let (head, nodes) = self.current_economic_state()?;
        ensure!(
            self.domain == (parent.chain_id, parent.genesis)
                && head.point.height == parent.anchor_height
                && head.point.block_hash == parent.anchor_block_hash
                && head.point.state_root == parent.anchor_state_root,
            "UCA directory and NOV payment parent differ"
        );
        let record = self.read_receiving_position(&head, &nodes, parsed.receiving())?;
        ensure!(record.number == number, "noncanonical NOV receiving number");
        Ok(record)
    }

    pub fn resolve_receiving_number(&self, number: &str) -> Result<ResolvedReceivingV2> {
        let number: UcaReceivingNumberV2 = number.parse()?;
        let (head, nodes) = self.current_economic_state()?;
        self.read_receiving_position(&head, &nodes, number.receiving())
    }

    pub fn resolve_receiving_public_key(&self, public_key: &[u8]) -> Result<ResolvedReceivingV2> {
        let key_ref = spend_key_ref_v1(public_key)?;
        let (head, nodes) = self.current_economic_state()?;
        let (chain, genesis) = self.domain;
        let root = head.point.state_root;
        let key = paid_enrollment::receiving_key_index(chain, &genesis, &key_ref);
        let position = ProofPositionV2::from_bytes(
            &read_state_value(&nodes, root, &key)?.context("no active receiving key index")?,
        )?;
        let record = self.read_receiving_position(&head, &nodes, position)?;
        ensure!(
            record.public_key == public_key,
            "public key has no certified receiving account"
        );
        Ok(record)
    }

    fn current_economic_state(&self) -> Result<(AcceptedHead, SnapshotNodes)> {
        self.require_economic_domain()?;
        self.current_certified_locator_state()
    }

    fn current_certified_locator_state(&self) -> Result<(AcceptedHead, SnapshotNodes)> {
        let height = self.latest_cached_height()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let head = self.certified_head(self.domain, height, policy, &header)?;
        self.confirm_fresh_head(head, policy, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        Ok((head, nodes))
    }

    fn read_receiving_position(
        &self,
        head: &AcceptedHead,
        nodes: &SnapshotNodes,
        position: ProofPositionV2,
    ) -> Result<ResolvedReceivingV2> {
        ensure!(
            position.proof_index == ProofPositionV2::RECEIVING,
            "expected a receiving proof position"
        );
        let (chain, genesis) = self.domain;
        let root = head.point.state_root;
        let read = |key: &[u8]| read_state_value(nodes, root, key);
        let (record, public_key) =
            paid_enrollment::read_current_credential(chain, &genesis, position, read)?;
        let account = record.account;
        Ok(ResolvedReceivingV2 {
            position,
            number: UcaReceivingNumberV2::for_enrollment(position.transaction()).to_string(),
            account,
            public_key,
            certified_height: head.point.height,
            state_root: root,
        })
    }

    /// The public key alone cannot establish a private note's value or
    /// unspent status. Keep the existing API fail-closed for older clients.
    pub fn verify_enrollment_voucher(
        &self,
        voucher_public_key: &[u8],
    ) -> Result<VerifiedEnrollmentVoucher> {
        self.check_voucher_controller(voucher_public_key)?;
        anyhow::bail!("private NOV funding and spend evidence required for enrollment voucher")
    }

    /// Check the controller at an authenticated head. This grants no spending
    /// authority and must never be used to mark a voucher ready for release.
    pub fn check_voucher_controller(&self, voucher_public_key: &[u8]) -> Result<()> {
        let (chain, genesis) = self.domain;
        let voucher = EnrollmentSponsorIntent::for_voucher(
            chain,
            &genesis,
            spend_key_ref_v1(voucher_public_key)?,
        )?;
        let (head, nodes) = self.current_economic_state()?;
        let account = Account::try_from(voucher.payer.as_bytes()).map_err(anyhow::Error::msg)?;
        let authority = read_account_authority_with(chain, &genesis, &account, |key| {
            read_state_value(&nodes, head.point.state_root, key)
        })?;
        ensure!(
            authority.active
                && authority.current_spend_epoch == voucher.authorization_epoch
                && authority.management_key_ref == voucher.payer_key_ref
                && authority.recovery_key_ref.is_none(),
            "voucher original controller is no longer active"
        );
        Ok(())
    }

    pub fn prove_native_economics(&self, height: NonZeroU64, pin: [u8; 32]) -> Result<Vec<u8>> {
        self.require_economic_domain()?;
        let header = self.local_header(height)?;
        let head = self.certified_head(self.domain, height, EvidencePolicy::Historical, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let state = OwnedStateInput::capture(
            &nodes,
            head.point.state_root,
            &private_economy::economic_declarations(pin)?,
            BUDGET,
        )?;
        verified_native_economics(head, pin, &state)?;
        encode_proof(
            ECONOMICS_MAGIC,
            UcaOriginV1 {
                height: height.get(),
                index: 0,
            },
            &header,
            &state.encode_witness(BUDGET)?,
        )
    }

    /// Export an authenticated aggregate supply without replacing an existing proof file.
    pub fn export_native_economics_proof(
        &self,
        height: NonZeroU64,
        pin: [u8; 32],
        output: &Path,
    ) -> Result<VerifiedNativeEconomics> {
        let wire = self.prove_native_economics(height, pin)?;
        let verified = self.verify_native_economics(&wire, pin)?;
        staged_proof_file(output, &wire)?.persist_noclobber(output)?;
        Ok(verified)
    }

    /// Verify a bounded portable proof at the independently selected finalized height.
    pub fn verify_native_economics_file(
        &self,
        height: NonZeroU64,
        pin: [u8; 32],
        proof: &Path,
    ) -> Result<VerifiedNativeEconomics> {
        let wire = read_cache_file(proof, MAX_ECONOMICS_PROOF_BYTES)?;
        let verified = self.verify_native_economics(&wire, pin)?;
        ensure!(
            verified.height == height.get(),
            "economic proof height mismatch"
        );
        Ok(verified)
    }

    pub fn verify_native_economics(
        &self,
        wire: &[u8],
        pin: [u8; 32],
    ) -> Result<VerifiedNativeEconomics> {
        self.require_economic_domain()?;
        let (point, header, witness) = decode_proof(ECONOMICS_MAGIC, wire)?;
        ensure!(point.index == 0, "invalid economics proof selector");
        let height = NonZeroU64::new(point.height).context("missing economic finality height")?;
        let head = self.certified_head(self.domain, height, EvidencePolicy::Historical, header)?;
        let state = OwnedStateInput::from_witness(
            head.point.state_root,
            &private_economy::economic_declarations(pin)?,
            witness,
            BUDGET,
        )?;
        let summary = verified_native_economics(head, pin, &state)?;
        self.confirm_fresh_head(head, EvidencePolicy::Historical, header)?;
        Ok(summary)
    }

    pub fn uses_uca_proof_positions(&self) -> bool {
        crate::native_pipeline::service::config::is_economic_genesis_protocol(self.protocol)
    }

    fn require_economic_domain(&self) -> Result<()> {
        ensure!(
            crate::native_pipeline::service::config::is_economic_genesis_protocol(self.protocol),
            "this chain has no native economic ledger"
        );
        Ok(())
    }

    pub fn supports_first_enrollment_at_latest_finalized(&self) -> Result<bool> {
        let height = self.latest_cached_height()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let accepted = self.certified_head(self.domain, height, policy, &header)?;
        self.confirm_fresh_head(accepted, policy, &header)?;
        Ok(accepted.first_enrollment)
    }

    /// Certified chain capability only. This does not attest that an individual
    /// ingress is online, or that any request has been received.
    /// A V14 parent needs the approved transition for the very next height.
    /// A later payment head can use the same certificate and its finalized boundary.
    pub fn supports_deferred_enrollment_at_latest_finalized(
        &self,
        activation: Option<
            &crate::native_pipeline::consensus::business_activation::BusinessActivationConfig,
        >,
    ) -> Result<bool> {
        use crate::native_pipeline::business::uca_registration as reg;
        use novovm_protocol::nov_network;
        let height = self.latest_cached_height()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let latest = self.certified_head(self.domain, height, policy, &header)?;
        let supported = if let Some(cert) = activation {
            let a = cert.activation;
            ensure!(
                self.domain == (nov_network::CHAIN_ID, nov_network::GENESIS)
                    && self.protocol == nov_network::PROTOCOL
                    && cert.predecessor.is_none()
                    && cert.private_payment_profile.is_none()
                    && a.context.height > 2
                    && a.previous.semantic_version == reg::PHONE_RECOVERY_SEMANTIC_VERSION
                    && a.previous.program == reg::phone_recovery_program_id()
                    && a.previous.receipts == reg::founder_enrollment_receipt_codec()
                    && a.next.semantic_version == reg::DEFERRED_ENROLLMENT_VERSION
                    && a.next.program == a.previous.program
                    && a.next.receipts == a.previous.receipts
                    && a.next.effects == reg::deferred_effect_from_parent(a.previous.effects),
                "unexpected deferred enrollment activation"
            );
            let before =
                NonZeroU64::new(a.context.height - 1).context("missing activation parent")?;
            ensure!(before <= height, "activation parent is not yet certified");
            let parent = if before == height {
                latest
            } else {
                self.certified_head(
                    self.domain,
                    before,
                    EvidencePolicy::Historical,
                    &self.local_header(before)?,
                )?
            };
            self.verifier.verify_business_activation(
                cert,
                &parent.point,
                parent.enrollment_rules,
            )?;
            if before < height {
                let at = NonZeroU64::new(a.context.height).context("missing boundary")?;
                let boundary = self
                    .verifier
                    .verify_header(&self.local_header(at)?, &parent.point)?;
                ensure!(
                    crate::native_pipeline::consensus::business_activation::rules(
                        boundary.execution_context()
                    ) == a.next,
                    "finalized boundary did not activate deferred enrollment"
                );
            }
            true
        } else {
            latest.deferred_enrollment
        };
        self.confirm_fresh_head(latest, policy, &header)?;
        Ok(supported)
    }

    /// Resolve a previously submitted request using the independently verified
    /// state cache. The caller owns synchronization via the existing connection.
    pub fn first_enrollment_origin(&self, raw: &[u8]) -> Result<Option<UcaOriginV1>> {
        let signed = decode_first_enrollment(raw)?;
        let intent = &signed.intent.registration;
        let history = cached_header_paths(&self.cache)?;
        let (&height, path) = history
            .last_key_value()
            .context("no synchronized finalized header")?;
        let height = NonZeroU64::new(height).context("invalid synchronized height")?;
        let header = read_cache_file(path, finalized_header::MAX_BYTES)?;
        let latest = self.certified_head(
            (intent.chain_id, intent.genesis),
            height,
            EvidencePolicy::Current(None),
            &header,
        )?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let identity =
            IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
        let input = OwnedStateInput::capture(
            &nodes,
            latest.point.state_root,
            identity.declarations(),
            BUDGET,
        )?;
        if identity
            .read(&input, latest.point.state_root, height.get())?
            .is_none()
        {
            return Ok(None);
        }
        identity.verify_first_enrollment_binding(
            &input,
            &signed.root_public_key,
            Sha256::digest(raw).into(),
        )?;
        let origin = read_origin(&nodes, latest.point.state_root, &signed.intent.device_scope)?;
        ensure!(
            origin.height <= height.get(),
            "first enrollment origin follows its certified state"
        );
        Ok(Some(origin))
    }

    /// Resolve the exact committed request against the certified snapshot.
    /// None means absent at this snapshot, never rejection or permission to resend.
    /// The returned proof can be checked independently with verify_first_enrollment.
    pub fn finalized_enrollment_identity(
        &self,
        raw: &[u8],
    ) -> Result<Option<(VerifiedFirstEnrollment, Vec<u8>)>> {
        let Some(origin) = self.first_enrollment_origin(raw)? else {
            return Ok(None);
        };
        let proof = self.prove_first_enrollment(raw, origin)?;
        let identity = self.verify_first_enrollment(raw, &proof)?;
        ensure!(
            identity.origin == origin
                && identity.request_hash == <[u8; 32]>::from(Sha256::digest(raw)),
            "certified enrollment identity differs from the original request"
        );
        Ok(Some((identity, proof)))
    }

    /// Export both original proof formats from independently synchronized
    /// state. The signed request selects its actual finalized transaction.
    /// A pending enrollment has no proof bytes yet.
    pub fn prove_economic_enrollment(&self, raw: &[u8]) -> Result<Option<[Vec<u8>; 2]>> {
        self.require_economic_domain()?;
        let (signed, _) = economic_request(raw)?;
        let Some(origin) = self.first_enrollment_origin(raw)? else {
            return Ok(None);
        };
        let identity = self.prove_first_enrollment(raw, origin)?;
        let receiving = if signed.founder_asset_account.is_some() {
            ensure!(
                origin == FOUNDER_UCA_ORIGIN,
                "invalid founder enrollment position"
            );
            self.prove_founder_receiving(raw)?
        } else {
            self.prove_paid_receiving(raw, origin)?
        };
        Ok(Some([identity, receiving]))
    }

    pub fn prove_first_enrollment(&self, raw: &[u8], origin: UcaOriginV1) -> Result<Vec<u8>> {
        let height = NonZeroU64::new(origin.height)
            .context("first enrollment cannot be a genesis record")?;
        let header = self.local_header(height)?;
        let (accepted, signed) = self.checked_first_enrollment(raw, origin, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let grants = initial_device_grants(
            signed.intent(),
            signed.device_public_key(),
            self.uses_uca_proof_positions(),
            origin == FOUNDER_UCA_ORIGIN,
        )?;
        let keys = declarations(&grants, origin)?;
        let input = OwnedStateInput::capture(&nodes, accepted.point.state_root, &keys, BUDGET)?;
        check_binding(&input, &grants, &signed, origin, Sha256::digest(raw).into())?;
        let witness = input.encode_witness(BUDGET)?;
        if self.uses_uca_proof_positions() {
            encode_position_proof(
                IDENTITY_V2_MAGIC,
                ProofPositionV2::identity(origin),
                &header,
                &witness,
            )
        } else {
            encode_proof(MAGIC, origin, &header, &witness)
        }
    }

    pub fn verify_first_enrollment(
        &self,
        raw: &[u8],
        wire: &[u8],
    ) -> Result<VerifiedFirstEnrollment> {
        let (origin, position, header, witness) = if self.uses_uca_proof_positions() {
            let (position, header, witness) = decode_position_proof(IDENTITY_V2_MAGIC, wire)?;
            ensure!(
                position.proof_index == ProofPositionV2::IDENTITY,
                "expected identity proof index 0"
            );
            (position.transaction(), Some(position), header, witness)
        } else {
            let (origin, header, witness) = decode_proof(MAGIC, wire)?;
            (origin, None, header, witness)
        };
        let (accepted, signed) = self.checked_first_enrollment(raw, origin, header)?;
        let grants = initial_device_grants(
            signed.intent(),
            signed.device_public_key(),
            self.uses_uca_proof_positions(),
            origin == FOUNDER_UCA_ORIGIN,
        )?;
        let keys = declarations(&grants, origin)?;
        let input =
            OwnedStateInput::from_witness(accepted.point.state_root, &keys, witness, BUDGET)?;
        let request_hash = Sha256::digest(raw).into();
        check_binding(&input, &grants, &signed, origin, request_hash)?;
        self.confirm_fresh_head(accepted, EvidencePolicy::Historical, header)?;
        Ok(VerifiedFirstEnrollment {
            request_hash,
            enrollment_id: request_hash,
            position,
            origin,
            number: position.map_or_else(|| origin.to_string(), |value| value.to_string()),
            block_hash: accepted.point.block_hash,
            state_root: accepted.point.state_root,
            device_scope: signed.intent().device_scope.clone(),
            initial_device_scopes: grants.into_iter().map(|grant| grant.selector).collect(),
        })
    }

    pub fn prove_founder_receiving(&self, raw: &[u8]) -> Result<Vec<u8>> {
        let header = self.local_header(NonZeroU64::MIN)?;
        let (accepted, signed) = self.checked_founder_enrollment(raw, &header)?;
        let (key, declarations) = founder_receiving_declarations(signed.intent(), raw)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let state =
            OwnedStateInput::capture(&nodes, accepted.point.state_root, &declarations, BUDGET)?;
        check_founder_receiving(&state, &key, raw)?;
        encode_position_proof(
            RECEIVING_MAGIC,
            FOUNDER_RECEIVING_POSITION,
            &header,
            &state.encode_witness(BUDGET)?,
        )
    }

    pub fn verify_founder_receiving(
        &self,
        raw: &[u8],
        wire: &[u8],
    ) -> Result<VerifiedFounderReceiving> {
        let (issuance, header, witness) = decode_position_proof(RECEIVING_MAGIC, wire)?;
        ensure!(
            issuance == FOUNDER_RECEIVING_POSITION,
            "incorrect founder receiving position"
        );
        let (accepted, signed) = self.checked_founder_enrollment(raw, header)?;
        let (key, declarations) = founder_receiving_declarations(signed.intent(), raw)?;
        let state = OwnedStateInput::from_witness(
            accepted.point.state_root,
            &declarations,
            witness,
            BUDGET,
        )?;
        let (record, asset_public_key) = check_founder_receiving(&state, &key, raw)?;
        self.confirm_fresh_head(accepted, EvidencePolicy::Historical, header)?;
        Ok(VerifiedFounderReceiving {
            enrollment_id: record.enrollment_request_hash,
            position: issuance,
            owner_number: ProofPositionV2::identity(FOUNDER_UCA_ORIGIN).to_string(),
            receiving_number: UcaReceivingNumberV2::for_enrollment(FOUNDER_UCA_ORIGIN).to_string(),
            block_hash: accepted.point.block_hash,
            state_root: accepted.point.state_root,
            record,
            asset_public_key,
        })
    }

    pub fn prove_paid_receiving(&self, raw: &[u8], origin: UcaOriginV1) -> Result<Vec<u8>> {
        let height =
            NonZeroU64::new(origin.height).context("missing finalized enrollment height")?;
        let header = self.local_header(height)?;
        let (accepted, prefix, declarations) = self.checked_paid_receiving(raw, origin, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let state =
            OwnedStateInput::capture(&nodes, accepted.point.state_root, &declarations, BUDGET)?;
        check_paid_receiving(&state, &prefix, raw)?;
        encode_position_proof(
            PAID_RECEIVING_MAGIC,
            ProofPositionV2::receiving(origin),
            &header,
            &state.encode_witness(BUDGET)?,
        )
    }

    pub fn verify_paid_receiving(&self, raw: &[u8], wire: &[u8]) -> Result<VerifiedPaidReceiving> {
        let (position, header, witness) = decode_position_proof(PAID_RECEIVING_MAGIC, wire)?;
        ensure!(
            position.proof_index == ProofPositionV2::RECEIVING,
            "expected receiving proof index 1"
        );
        let origin = position.transaction();
        let (accepted, prefix, declarations) = self.checked_paid_receiving(raw, origin, header)?;
        let state = OwnedStateInput::from_witness(
            accepted.point.state_root,
            &declarations,
            witness,
            BUDGET,
        )?;
        let (account, asset_public_key) = check_paid_receiving(&state, &prefix, raw)?;
        self.confirm_fresh_head(accepted, EvidencePolicy::Historical, header)?;
        Ok(VerifiedPaidReceiving {
            enrollment_id: Sha256::digest(raw).into(),
            position,
            owner_number: ProofPositionV2::identity(origin).to_string(),
            receiving_number: UcaReceivingNumberV2::for_enrollment(origin).to_string(),
            block_hash: accepted.point.block_hash,
            state_root: accepted.point.state_root,
            account,
            asset_public_key,
        })
    }

    fn checked_paid_receiving(
        &self,
        raw: &[u8],
        origin: UcaOriginV1,
        header: &[u8],
    ) -> Result<(AcceptedHead, Vec<u8>, Vec<DeclaredAccess>)> {
        ensure!(
            origin.height > 1
                && crate::native_pipeline::service::config::is_economic_genesis_protocol(
                    self.protocol
                ),
            "paid receiving proof requires the economic enrollment domain"
        );
        ensure!(
            reward_packet::is_economic_wire(raw),
            "missing signed economic enrollment"
        );
        let (head, signed) = self.checked_first_enrollment(raw, origin, header)?;
        let registration = &signed.intent().registration;
        let prefix =
            paid_enrollment::receiving_prefix(registration.chain_id, &registration.genesis, origin);
        let mut declarations = record_pages::declarations(
            &paid_enrollment::public_key_prefix(&prefix),
            MLDSA65_PUBLIC_KEY_BYTES,
            false,
        )?;
        declarations.push(DeclaredAccess {
            key: prefix.clone(),
            may_put: false,
            may_delete: false,
        });
        Ok((head, prefix, declarations))
    }

    fn checked_founder_enrollment(
        &self,
        raw: &[u8],
        header: &[u8],
    ) -> Result<(AcceptedHead, VerifiedUcaFirstEnrollmentV1)> {
        ensure!(
            crate::native_pipeline::service::config::is_economic_genesis_protocol(self.protocol),
            "founder receiving proof requires the approved economic genesis domain"
        );
        self.checked_first_enrollment(raw, FOUNDER_UCA_ORIGIN, header)
    }

    fn checked_first_enrollment(
        &self,
        raw: &[u8],
        origin: UcaOriginV1,
        header: &[u8],
    ) -> Result<(AcceptedHead, VerifiedUcaFirstEnrollmentV1)> {
        let signed = decode_first_enrollment(raw)?;
        let chain = signed.intent.registration.chain_id;
        let genesis = signed.intent.registration.genesis;
        let height = NonZeroU64::new(origin.height)
            .context("first enrollment requires a post-genesis block")?;
        let accepted =
            self.certified_head((chain, genesis), height, EvidencePolicy::Historical, header)?;
        ensure!(
            accepted.first_enrollment && u64::from(origin.index) < accepted.transaction_count,
            "certified block does not admit the first enrollment position"
        );
        let signed = if reward_packet::is_economic_wire(raw) {
            self.require_economic_domain()?;
            let (payment, packet) = economic_request(raw)?;
            if let Some(packet) = packet {
                ensure!(
                    packet.context.position == origin
                        && packet.context.parent == accepted.parent.state_root
                        && packet.context.chain == chain
                        && packet.context.genesis == genesis,
                    "reward packet differs from the certified position or parent"
                );
                let verifier = self
                    .facade
                    .mldsa_runtime_v1(novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65)?;
                for (i, key) in [payment.receiving_public_key.as_slice(), packet.controller]
                    .into_iter()
                    .enumerate()
                {
                    verifier.verify(
                        key,
                        &packet.claims[i].signing_bytes()?,
                        novovm_protocol::private_nov::NOV_VIEWING_KEY_CONTEXT_V2,
                        packet.signatures[i],
                    )?;
                }
            }
            ensure!(
                payment.founder_asset_account.is_some() == (height.get() == 1),
                "founder proof differs from economic enrollment mode"
            );
            let proof =
                self.facade
                    .verify_paid_first_enrollment(&payment, chain, genesis, height.get())?;
            paid_enrollment::verify_archived_signatures(&self.facade, &payment, &proof)?;
            proof
        } else {
            self.facade
                .verify_first_enrollment(signed, chain, genesis, height.get())?
        };
        Ok((accepted, signed))
    }
}

fn verified_native_economics(
    head: AcceptedHead,
    pin: [u8; 32],
    state: &OwnedStateInput,
) -> Result<VerifiedNativeEconomics> {
    let (nonfounder_count, issued_atoms, identity_fees_atoms, contribution_atoms) =
        private_economy::verified_supply(pin, |key| Ok(state.read(key)?.map(Vec::from)))?;
    ensure!(
        head.point.height != 1 || (nonfounder_count == 0 && contribution_atoms == 0),
        "H1 must not issue additional NOV"
    );
    Ok(VerifiedNativeEconomics {
        height: head.point.height,
        block_hash: head.point.block_hash,
        state_root: head.point.state_root,
        economic_domain: pin,
        nonfounder_count,
        issued_atoms,
        identity_fees_atoms,
        contribution_atoms,
    })
}

/// The controller signs the embedded enrollment. The finalized identity and
/// receiving records bind SHA256 of the entire wire, including both delivery
/// proofs. This parser only supports historical lookup, never asset admission.
fn economic_request(
    raw: &[u8],
) -> Result<(
    SignedEconomicEnrollmentV1,
    Option<reward_packet::Packet<'_>>,
)> {
    if reward_packet::is_packet(raw) {
        let packet = reward_packet::decode(raw)?;
        ensure!(
            packet.recovery_proofs.is_some(),
            "missing reward delivery proofs"
        );
        Ok((
            SignedEconomicEnrollmentV1::decode(packet.request)?,
            Some(packet),
        ))
    } else {
        Ok((SignedEconomicEnrollmentV1::decode(raw)?, None))
    }
}

fn decode_first_enrollment(raw: &[u8]) -> Result<SignedUcaFirstEnrollmentV1> {
    if reward_packet::is_economic_wire(raw) {
        let (first, _) = economic_request(raw)?.0.check_shape()?;
        Ok(first)
    } else {
        Ok(SignedUcaFirstEnrollmentV1::decode(raw)?)
    }
}

fn check_paid_receiving(
    state: &OwnedStateInput,
    prefix: &[u8],
    raw: &[u8],
) -> Result<(novovm_protocol::native_query::AccountId, Vec<u8>)> {
    let value = state
        .read(prefix)?
        .context("certified receiving account is missing")?;
    let record: paid_enrollment::ReceivingRecord = postcard::from_bytes(&value)?;
    let (signed, _) = economic_request(raw)?;
    let (_, binding) = signed.check_shape()?;
    let public_key = record_pages::read_with(
        |key| state.read(key),
        &paid_enrollment::public_key_prefix(prefix),
        MLDSA65_PUBLIC_KEY_BYTES,
    )?;
    let request_hash: [u8; 32] = Sha256::digest(raw).into();
    ensure!(
        record.enrollment_hash == request_hash
            && record.account == binding.receiving_account()?
            && record.key_ref == binding.receiving_key_ref
            && public_key == signed.receiving_public_key
            && spend_key_ref_v1(&public_key)? == record.key_ref,
        "certified receiving credential does not match the enrollment"
    );
    Ok((record.account, public_key))
}

fn founder_receiving_declarations(
    intent: &novovm_protocol::uca_enrollment::UcaFirstEnrollmentIntentV1,
    raw: &[u8],
) -> Result<(Vec<u8>, Vec<DeclaredAccess>)> {
    let command = SignedEconomicEnrollmentV1::decode(raw)?;
    let (_, binding) = command.check_shape()?;
    if let Some(account @ AccountId::Bytes32(_)) = binding.founder_asset_account {
        let mut access = paid_enrollment::credential_access(&binding, FOUNDER_UCA_ORIGIN, false)?;
        let address = Account::try_from(account.as_bytes()).map_err(anyhow::Error::msg)?;
        access.extend(
            crate::native_pipeline::business::uca_spend_state::account_read_declarations(
                binding.chain_id,
                &binding.genesis,
                &address,
            )?,
        );
        return Ok((
            paid_enrollment::receiving_prefix(
                binding.chain_id,
                &binding.genesis,
                FOUNDER_UCA_ORIGIN,
            ),
            access,
        ));
    }
    // The signed historical format selects its own witness. Never retry
    // missing or invalid private records against a legacy proof.
    ensure!(
        matches!(binding.founder_asset_account, Some(AccountId::Bytes20(_))),
        "missing signed founder account"
    );
    let key = FounderReceivingRecordV1::state_key(
        intent.registration.chain_id,
        &intent.registration.genesis,
    );
    let mut declarations = record_pages::declarations(
        GenesisFounderAuthorityV1::ASSET_KEY_PREFIX,
        MLDSA65_PUBLIC_KEY_BYTES,
        false,
    )?;
    declarations.push(DeclaredAccess {
        key: key.clone(),
        may_put: false,
        may_delete: false,
    });
    Ok((key, declarations))
}

fn check_founder_receiving(
    state: &OwnedStateInput,
    key: &[u8],
    raw: &[u8],
) -> Result<(FounderReceivingRecordV1, Vec<u8>)> {
    let signed = SignedEconomicEnrollmentV1::decode(raw)?;
    let (_, binding) = signed.check_shape()?;
    if let Some(account @ AccountId::Bytes32(_)) = binding.founder_asset_account {
        let (record, public) = paid_enrollment::read_current_credential(
            binding.chain_id,
            &binding.genesis,
            FOUNDER_RECEIVING_POSITION,
            |k| Ok(state.read(k)?.map(|v| v.to_vec())),
        )?;
        ensure!(
            record.account == account
                && record.key_ref == binding.receiving_key_ref
                && public == signed.receiving_public_key
                && record.enrollment_hash == <[u8; 32]>::from(Sha256::digest(raw)),
            "founder credential differs from signed enrollment"
        );
        return Ok((
            FounderReceivingRecordV1 {
                account,
                asset_key_ref: record.key_ref,
                enrollment_request_hash: record.enrollment_hash,
            },
            public,
        ));
    }
    let value = state
        .read(key)?
        .context("certified founder receiving credential is missing")?;
    let record = FounderReceivingRecordV1::from_state(&value)?;
    let request_hash: [u8; 32] = Sha256::digest(raw).into();
    ensure!(
        record.enrollment_request_hash == request_hash,
        "founder receiving credential differs from the signed UCA enrollment"
    );
    let asset_public_key = record_pages::read_with(
        |page| {
            state
                .read(page)
                .map(|value| value.map(|bytes| bytes.to_vec()))
        },
        GenesisFounderAuthorityV1::ASSET_KEY_PREFIX,
        MLDSA65_PUBLIC_KEY_BYTES,
    )?;
    ensure!(
        spend_key_ref_v1(&asset_public_key)? == record.asset_key_ref,
        "certified founder receiving public key differs from its record"
    );
    Ok((record, asset_public_key))
}

fn encode_proof(
    magic: &[u8; 8],
    origin: UcaOriginV1,
    header: &[u8],
    witness: &[u8],
) -> Result<Vec<u8>> {
    encode_proof_bytes(magic, &origin.to_bytes(), header, witness)
}

fn encode_position_proof(
    magic: &[u8; 8],
    position: ProofPositionV2,
    header: &[u8],
    witness: &[u8],
) -> Result<Vec<u8>> {
    encode_proof_bytes(magic, &position.to_bytes(), header, witness)
}

fn encode_proof_bytes(
    magic: &[u8; 8],
    position: &[u8],
    header: &[u8],
    witness: &[u8],
) -> Result<Vec<u8>> {
    let mut wire =
        Vec::with_capacity(magic.len() + 4 + position.len() + header.len() + witness.len());
    wire.extend_from_slice(magic);
    wire.extend_from_slice(&u32::try_from(header.len())?.to_be_bytes());
    wire.extend_from_slice(position);
    wire.extend_from_slice(header);
    wire.extend_from_slice(witness);
    Ok(wire)
}

fn decode_proof<'a>(magic: &[u8; 8], wire: &'a [u8]) -> Result<(UcaOriginV1, &'a [u8], &'a [u8])> {
    let (position, header, witness) = decode_proof_bytes(magic, wire, 12)?;
    Ok((UcaOriginV1::from_bytes(position)?, header, witness))
}

fn decode_position_proof<'a>(
    magic: &[u8; 8],
    wire: &'a [u8],
) -> Result<(ProofPositionV2, &'a [u8], &'a [u8])> {
    let (position, header, witness) = decode_proof_bytes(magic, wire, 13)?;
    Ok((ProofPositionV2::from_bytes(position)?, header, witness))
}

fn decode_proof_bytes<'a>(
    magic: &[u8; 8],
    wire: &'a [u8],
    position_bytes: usize,
) -> Result<(&'a [u8], &'a [u8], &'a [u8])> {
    let prefix = magic.len() + 4 + position_bytes;
    ensure!(
        (prefix..=prefix + finalized_header::MAX_BYTES + MAX_WITNESS_WIRE_BYTES)
            .contains(&wire.len())
            && wire.starts_with(magic),
        "invalid finalized enrollment proof envelope"
    );
    let length = u32::from_be_bytes(wire[8..12].try_into()?) as usize;
    ensure!(
        (1..=finalized_header::MAX_BYTES).contains(&length) && length < wire.len() - prefix,
        "invalid enrollment proof header length"
    );
    let (header, witness) = wire[prefix..].split_at(length);
    Ok((&wire[12..prefix], header, witness))
}

fn read_origin(
    nodes: &dyn StateNodeReader,
    root: [u8; 32],
    scope: &ApplicationGrantSelectorV1,
) -> Result<UcaOriginV1> {
    let key = identity_origin_key(scope.chain_id, &scope.genesis, scope.identity.as_str())?;
    let value = read_state_value(nodes, root, &key)?.context("certified UCA origin is missing")?;
    Ok(UcaOriginV1::from_bytes(&value)?)
}

fn declarations(
    grants: &[ApplicationGrantIntentV1],
    origin: UcaOriginV1,
) -> Result<Vec<DeclaredAccess>> {
    let scope = &grants
        .first()
        .context("missing signed enrollment scope")?
        .selector;
    let mut keys = Vec::new();
    for intent in grants {
        keys.extend_from_slice(
            ApplicationGrantAccessV1::new(intent.selector.clone())?.declarations(),
        );
    }
    keys.sort_by(|a, b| a.key.cmp(&b.key));
    keys.dedup_by(|a, b| a.key == b.key);
    for key in [
        identity_origin_key(scope.chain_id, &scope.genesis, scope.identity.as_str())?,
        origin_identity_key(scope.chain_id, &scope.genesis, origin)?,
    ] {
        keys.push(DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        });
    }
    Ok(keys)
}

fn check_binding(
    input: &OwnedStateInput,
    grants: &[ApplicationGrantIntentV1],
    signed: &VerifiedUcaFirstEnrollmentV1,
    origin: UcaOriginV1,
    request_hash: [u8; 32],
) -> Result<()> {
    let intent = &signed.intent().registration;
    let id = intent.identity.as_str();
    let identity = IdentityAccessV1::new(intent.chain_id, &intent.genesis, id)?;
    identity.verify_first_enrollment_binding(input, signed.root_public_key(), request_hash)?;
    for intent in grants {
        ApplicationGrantAccessV1::new(intent.selector.clone())?.verify_first_enrollment_grant(
            input,
            intent,
            signed.height(),
        )?;
    }
    ensure!(
        input
            .read(&identity_origin_key(intent.chain_id, &intent.genesis, id)?)?
            .as_deref()
            == Some(origin.to_bytes().as_slice())
            && input
                .read(&origin_identity_key(
                    intent.chain_id,
                    &intent.genesis,
                    origin
                )?)?
                .as_deref()
                == Some(id.as_bytes()),
        "certified permanent UCA number differs from the enrolled identity"
    );
    Ok(())
}

fn phone_grant_observation(
    nodes: &SnapshotNodes,
    head: &AcceptedHead,
    selector: ApplicationGrantSelectorV1,
) -> Result<ApplicationGrantObservationV1> {
    let access = ApplicationGrantAccessV1::new(selector)?;
    let root = head.point.state_root;
    let input = OwnedStateInput::capture(nodes, root, access.declarations(), BUDGET)?;
    access.read_under_rules(&input, root, head.point.height, true)
}

#[cfg(test)]
mod directory_domain_tests {
    use super::{InstalledUcaAuthority, ProofPositionV2, UcaOriginV1};
    use crate::native_pipeline::service::config;

    #[test]
    fn original_directory_support_does_not_reclassify_economic_domains() {
        let original = config::protocol_commitment();
        assert!(!config::is_economic_genesis_protocol(original));
        for protocol in [
            original,
            config::economic_genesis_protocol_commitment(),
            config::phone_replacement_genesis_protocol_commitment(),
            config::phone_recovery_genesis_protocol_commitment(),
        ] {
            assert!(InstalledUcaAuthority::supports_directory_protocol(protocol));
        }
        let mut other = original;
        other[0] ^= 1;
        assert!(!InstalledUcaAuthority::supports_directory_protocol(other));
    }

    #[test]
    fn locator_identity_requires_a_nonzero_finalized_origin() {
        let origin = UcaOriginV1 {
            height: 5,
            index: 0,
        };
        let check = InstalledUcaAuthority::check_directory_position;
        assert!(check(ProofPositionV2::identity(origin), 5).is_ok());
        assert!(check(ProofPositionV2::identity(origin), 4).is_err());
        assert!(check(ProofPositionV2::receiving(origin), 5).is_err());
        assert!(check(
            ProofPositionV2::identity(UcaOriginV1 {
                height: 0,
                index: 0
            }),
            5
        )
        .is_err());
    }
}
