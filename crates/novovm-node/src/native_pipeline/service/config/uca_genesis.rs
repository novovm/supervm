//! Bounded, explicitly pinned NEW-domain initialization compiler.
//!
//! This does not activate a service, issue live grants, register existing UCA
//! identities or publish state. The independently approved manifest is the
//! initial authority of its new domain. Each identity, account management and
//! configured recovery key approves its subject and whole manifest through AOEM.
//! A supplied manifest/hash or proof
//! of a spending key alone is not authority to alter an existing chain.
use super::{
    decode_hex, is_economic_genesis_protocol, phone_recovery_genesis_protocol_commitment,
    GenesisConfig,
};
#[cfg(test)]
use crate::native_pipeline::business::nov_transfer_batch::balance_key;
use crate::native_pipeline::business::nov_transfer_batch::{
    uca_effect_contract, uca_program_id, uca_receipt_codec,
};
use crate::native_pipeline::business::quoted_transfer::Account;
use crate::native_pipeline::business::uca_application::{
    application_effect_contract_v1, application_program_id_v1, application_receipt_codec_v1,
    APPLICATION_SEMANTIC_VERSION_V1,
};
use crate::native_pipeline::state::tree::{NodeHash, StagedStateUpdate, StateChange};
use anyhow::{ensure, Context, Result};
use novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1;
use novovm_adapter_api::uca_spend_policy::SuppliedAssetSpendGrantV2;
use novovm_adapter_api::unified_account::UcaKeyAlgo;
#[cfg(test)]
use novovm_adapter_api::unified_account::UcaKeyProofType;
use novovm_exec::pq_signature::AoemMldsaParameterSet;
use novovm_exec::uca_registration::registration_identity_from_key_ref;
use novovm_exec::AoemExecFacade;
use novovm_protocol::uca_spend::{
    spend_key_ref_v1, MAX_UCA_ID_BYTES, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES,
    NATIVE_NOV_ASSET,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

// The Rust data structures remain shared with existing callers. The signed
// contract is explicitly v3: a bounded transcript commits the entire manifest.
pub const INITIALIZATION_CONTEXT_V2: &[u8] = b"NOVOVM/identity-and-asset/genesis-init/v3";
pub const INITIALIZATION_CONTEXT_V3: &[u8] = b"NOVOVM/identity-and-asset/genesis-init/v4";
pub const MAX_INITIAL_GRANTS_PER_ACCOUNT: usize = 8;
#[cfg(test)]
mod application_tests;
mod pages;
pub use pages::UcaGenesisManifestPagesV3;

fn legacy_initialization_version() -> u32 {
    2
}

fn validate_initialization_version(version: u32) -> Result<()> {
    ensure!(
        matches!(version, 2..=4),
        "unsupported UCA initialization version"
    );
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaGenesisGrantV2 {
    pub spend_public_key: Vec<u8>,
    pub grant: SuppliedAssetSpendGrantV2,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaGenesisIdentityV2 {
    pub uca_id: String,
    pub identity_public_key: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub founder_transport_public_key: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaGenesisAccountV2 {
    pub uca_id: String,
    pub asset_account: Vec<u8>,
    pub management_public_key: Vec<u8>,
    pub recovery_public_key: Option<Vec<u8>>,
    pub grants: Vec<UcaGenesisGrantV2>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaGenesisManifestV2 {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub treasury_controller: Vec<u8>,
    /// Reuses current chain/validator/economic fields. Its old final commitment
    /// MUST be zero; the v2 initializer derives a distinct domain and final pin.
    pub genesis: GenesisConfig,
    pub identities: Vec<UcaGenesisIdentityV2>,
    pub accounts: Vec<UcaGenesisAccountV2>,
}

/// Public input for the new economic genesis. The compiler continues to check
/// canonical policy, approvals and state separately.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EconomicGenesisInputsV1 {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub treasury_controller: Vec<u8>,
    pub chain_id: u64,
    pub validator_epoch: u64,
    pub timestamp_unix_ms: u64,
    pub validators: Vec<super::GenesisValidator>,
    pub policy: super::DirectNovFeePolicy,
    pub founder_identity_public_key: Vec<u8>,
    pub founder_transport_public_key: Vec<u8>,
    pub founder_receiving_account_hex: String,
    pub founder_receiving_public_key: Vec<u8>,
    pub founder_asset_recovery_public_key: Option<Vec<u8>>,
    pub treasury_account_hex: String,
}

impl EconomicGenesisInputsV1 {
    pub fn assemble(self) -> Result<UcaGenesisManifestV2> {
        use novovm_protocol::native_economics::GENESIS_ALLOCATION_ATOMS;
        let reference = derive_primary_key_ref_from_binding_v1(
            UcaKeyAlgo::Mldsa65,
            &self.founder_identity_public_key,
        );
        let identity = registration_identity_from_key_ref(&reference);
        let receiving = decode_hex(&self.founder_receiving_account_hex)?;
        // These are the only funds written at H0. Founder enrollment and the
        // ordered ordinary airdrops are separate native transitions.
        let allocations = [
            self.founder_receiving_account_hex,
            self.treasury_account_hex,
        ]
        .map(|account_hex| super::GenesisAllocation {
            account_hex,
            amount: GENESIS_ALLOCATION_ATOMS.to_string(),
        })
        .into();
        let manifest = UcaGenesisManifestV2 {
            treasury_controller: self.treasury_controller,
            genesis: GenesisConfig {
                chain_id: self.chain_id,
                validator_epoch: self.validator_epoch,
                protocol_commitment: phone_recovery_genesis_protocol_commitment(),
                genesis_config_commitment: [0; 32],
                timestamp_unix_ms: self.timestamp_unix_ms,
                validators: self.validators,
                allocations,
                policy: self.policy,
            },
            identities: vec![UcaGenesisIdentityV2 {
                uca_id: identity.clone(),
                identity_public_key: self.founder_identity_public_key,
                founder_transport_public_key: Some(self.founder_transport_public_key),
            }],
            accounts: vec![UcaGenesisAccountV2 {
                uca_id: identity,
                asset_account: receiving,
                management_public_key: self.founder_receiving_public_key,
                recovery_public_key: self.founder_asset_recovery_public_key,
                grants: Vec::new(),
            }],
        };
        manifest.canonical_bytes()?;
        Ok(manifest)
    }
}

/// Authority recorded at height zero. The first block must independently
/// verify possession and publish the registry entries and device grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GenesisFounderAuthorityV1 {
    pub identity: String,
    pub identity_key_ref: Vec<u8>,
    pub asset_account: Vec<u8>,
    pub asset_key_ref: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GenesisFounderAuthorityV14 {
    pub founder: GenesisFounderAuthorityV1,
    pub transport_key_sha256: NodeHash,
}

impl GenesisFounderAuthorityV1 {
    pub(crate) const STATE_KEY: &'static [u8] = b"novovm/native-economics/genesis-founder/v1";
    pub(crate) const ASSET_KEY_PREFIX: &'static [u8] =
        b"novovm/native-economics/genesis-founder-asset-key/v1";
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaGenesisApprovalV2 {
    pub subject: UcaGenesisApprovalSubjectV2,
    // Local JSON metadata, not the signed transcript or native wire. Compact
    // text avoids expanding every ML-DSA approval into a numeric byte array.
    #[serde(with = "approval_signature")]
    pub signature: Vec<u8>,
}

mod approval_signature {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use serde::{Deserialize, Deserializer, Serializer};

    const PREFIX: &str = "base64url:";
    const MAX_BYTES: usize = super::MLDSA65_SIGNATURE_BYTES;

    pub fn serialize<S: Serializer>(value: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(value)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Encoded {
            Text(String),
            Bytes(Vec<u8>),
        }
        let bytes = match Encoded::deserialize(deserializer)? {
            Encoded::Text(text) => {
                let encoded = text
                    .strip_prefix(PREFIX)
                    .ok_or_else(|| serde::de::Error::custom("approval signature encoding"))?;
                if encoded.len() > MAX_BYTES.div_ceil(3) * 4 {
                    return Err(serde::de::Error::custom("approval signature byte bound"));
                }
                URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(serde::de::Error::custom)?
            }
            Encoded::Bytes(bytes) => bytes,
        };
        if bytes.len() > MAX_BYTES {
            return Err(serde::de::Error::custom("approval signature byte bound"));
        }
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum UcaGenesisApprovalSubjectV2 {
    Identity(String),
    AssetManagement(Vec<u8>),
    AssetRecovery(Vec<u8>),
}

pub use crate::native_pipeline::business::nov_privacy::note_state::private_allocations::public_pair::GenesisIssuance;
/// Operator-pinned new-domain initialization material. These three independent
/// pins are mandatory; self-supplied management proofs do not authorize changing
/// an existing chain. Approval artifacts remain in this configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcaInitializationConfigV2 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuance: Option<GenesisIssuance>,
    /// Missing versions retain legacy approvals. Only explicit v3 opts into
    /// the composite asset/application profile in a freshly approved domain.
    #[serde(default = "legacy_initialization_version")]
    pub version: u32,
    #[serde(default)]
    pub identities: Vec<UcaGenesisIdentityV2>,
    #[serde(default)]
    pub accounts: Vec<UcaGenesisAccountV2>,
    #[serde(default)]
    pub approvals: Vec<UcaGenesisApprovalV2>,
    /// Bounded local preparation pages, hydrated before validation. These paths
    /// confer no authority: all records remain bound by the three exact pins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<std::path::PathBuf>,
    pub expected_signing_domain: NodeHash,
    // Only isolated node tests may install a candidate. Production still
    // requires independent encryption correctness and treasury authorization.
    #[cfg(all(test, feature = "genesis-pair-qualification"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) qualification_pair: Option<QualificationPair>,
    pub expected_initial_root: NodeHash,
    pub expected_final_commitment: NodeHash,
}

#[cfg(all(test, feature = "genesis-pair-qualification"))]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualificationPair {
    pub founder_view: crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView,
    pub treasury_view: crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView,
    pub grants: [(NodeHash, u64); 2],
    pub public: Vec<u8>,
    pub proof: Vec<u8>,
}

#[cfg(feature = "consensus-qualification")]
pub mod identity_only;

impl UcaInitializationConfigV2 {
    pub fn application_authority_enabled(&self) -> bool {
        matches!(self.version, 3 | 4)
    }

    pub fn validate_manifest(&self, genesis: &GenesisConfig) -> Result<UcaGenesisManifestV2> {
        validate_initialization_version(self.version)?;
        ensure!(
            (self.version == 4) == self.issuance.is_some(),
            "B2 genesis requires exactly one private issuance package"
        );
        ensure!(
            self.expected_signing_domain != [0; 32]
                && self.expected_initial_root != [0; 32]
                && self.expected_final_commitment != [0; 32]
                && genesis.genesis_config_commitment == self.expected_signing_domain,
            "UCA initialization requires explicit domain/root/final pins"
        );
        ensure!(
            self.pages.is_empty()
                && !self.identities.is_empty()
                && self
                    .identities
                    .iter()
                    .all(|identity| identity.uca_id.len() <= MAX_UCA_ID_BYTES
                        && identity.identity_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES)
                && (genesis.identity_only() || !self.accounts.is_empty())
                && genesis.validators.len() <= 64
                && self
                    .accounts
                    .iter()
                    .all(|a| a.uca_id.len() <= MAX_UCA_ID_BYTES
                        && matches!(a.asset_account.len(), 20 | 32)
                        && a.management_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES
                        && a.recovery_public_key
                            .as_ref()
                            .is_none_or(|key| key.len() == MLDSA65_PUBLIC_KEY_BYTES)
                        && a.grants.len() <= MAX_INITIAL_GRANTS_PER_ACCOUNT
                        && a.grants
                            .iter()
                            .all(|g| g.spend_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES))
                && self.approvals.len()
                    == self.identities.len()
                        + usize::from(self.version == 4)
                        + self.accounts.len()
                        + self
                            .accounts
                            .iter()
                            .filter(|account| account.recovery_public_key.is_some())
                            .count()
                && self
                    .approvals
                    .iter()
                    .all(|a| a.signature.len() == MLDSA65_SIGNATURE_BYTES),
            "UCA initialization approval bounds"
        );
        let mut genesis = genesis.clone();
        genesis.genesis_config_commitment = [0; 32];
        let manifest = UcaGenesisManifestV2 {
            treasury_controller: self
                .issuance
                .as_ref()
                .map(|p| p.treasury_view.controller.clone())
                .unwrap_or_default(),
            genesis,
            identities: self.identities.clone(),
            accounts: self.accounts.clone(),
        };
        ensure!(
            manifest.signing_domain_for_version(self.version)? == self.expected_signing_domain,
            "UCA initialization manifest/domain mismatch"
        );
        Ok(manifest)
    }

    /// Runs before opening any database in either fresh or existing startup.
    pub fn verify(
        &self,
        genesis: &GenesisConfig,
        runtime: &AoemExecFacade,
    ) -> Result<VerifiedUcaGenesisV2> {
        let manifest = self.validate_manifest(genesis)?;
        #[cfg(feature = "consensus-qualification")]
        if genesis.identity_only() {
            #[cfg(all(test, feature = "genesis-pair-qualification"))]
            ensure!(self.qualification_pair.is_none(), "unexpected asset proof");
            let verified = manifest.verify_identity_only(
                runtime,
                self.expected_signing_domain,
                &self.approvals,
            )?;
            ensure!(
                verified.state().root() == self.expected_initial_root
                    && verified.final_commitment() == self.expected_final_commitment,
                "identity qualification root or final pin mismatch"
            );
            return Ok(verified);
        }
        if let Some(issue) = self.issuance.as_ref() {
            let verified = manifest.compile_b2(
                runtime,
                self.expected_signing_domain,
                &self.approvals,
                issue,
            )?;
            #[cfg(feature = "consensus-qualification")]
            if novovm_protocol::nov_network::ISOLATED_V4 {
                manifest.v4_commitments(self)?;
            }
            ensure!(
                verified.state().root() == self.expected_initial_root
                    && verified.final_commitment() == self.expected_final_commitment,
                "B2 initial state or issuance pin mismatch"
            );
            return Ok(verified);
        }
        let compile = || {
            manifest.compile_for_version(
                self.version,
                runtime,
                self.expected_signing_domain,
                &self.approvals,
            )
        };
        #[cfg(not(all(test, feature = "genesis-pair-qualification")))]
        let verified = compile()?;
        #[cfg(all(test, feature = "genesis-pair-qualification"))]
        let verified = if let Some(pair) = &self.qualification_pair {
            use crate::native_pipeline::business::nov_privacy::note_state::private_allocations::{
                public_pair, AllocationReview,
            };
            ensure!(self.version == 2, "unexpected qualification profile");
            let signing_domain = manifest.verify_allocation_approvals(
                self.version,
                runtime,
                self.expected_signing_domain,
                &self.approvals,
            )?;
            let (domain, controller, founder, _) =
                AllocationReview::initial_roles(&manifest, signing_domain)?;
            let device = manifest
                .founder_transport_public_key()?
                .context("missing H0 device")?;
            let approval = crate::native_pipeline::business::nov_privacy::note_state::private_economy::founder::approval(
                &domain, &founder, device,
            )?;
            let public: &[u8; 603] = pair.public.as_slice().try_into()?;
            let state = public_pair::verified_update(
                &aoem_bindings::genesis_pair::Qualification::load()?,
                &domain,
                &controller,
                approval,
                &pair
                    .treasury_view
                    .verify(&domain, &controller, runtime, &pair.founder_view)?,
                pair.grants,
                public,
                pair.proof.as_slice().try_into()?,
            )?;
            VerifiedUcaGenesisV2 {
                signing_domain,
                final_commitment: public[89..121].try_into()?,
                state,
            }
        } else {
            compile()?
        };
        ensure!(
            verified.signing_domain() == self.expected_signing_domain
                && verified.state().root() == self.expected_initial_root
                && verified.final_commitment() == self.expected_final_commitment,
            "UCA initialization verified domain/root/final pin mismatch"
        );
        Ok(verified)
    }
}

/// Immutable verified staging output, never deserializable from an App request.
/// Installing it still requires the existing fresh-store/publication owner.
pub struct VerifiedUcaGenesisV2 {
    signing_domain: NodeHash,
    final_commitment: NodeHash,
    state: StagedStateUpdate,
}

#[cfg(feature = "consensus-qualification")]
impl UcaGenesisManifestV2 {
    /// Reuse the signed allocation roles and the node's canonical seat ordering.
    pub fn v4_commitments(&self, init: &UcaInitializationConfigV2) -> Result<[NodeHash; 3]> {
        use crate::native_pipeline::business::nov_privacy::note_state::private_allocations::AllocationReview;
        use novovm_protocol::nov_network as net;
        let (set, _) = self.genesis.validated_allocations()?;
        let transport = self.genesis.transport_bindings(&set)?;
        let signing = self.signing_domain_for_version(4)?;
        ensure!(
            init.version == 4 && init.issuance.is_some() && init.expected_signing_domain == signing,
            "isolated V4 requires signed issuance"
        );
        let (domain, ..) = AllocationReview::initial_roles(self, signing)?;
        let pins = [
            set.hash(),
            transport.canonical_commitment(),
            domain.economic_domain()?,
        ];
        if net::ISOLATED_V4 {
            let [validators, transport, economy] = pins;
            ensure!(
                net::matches_genesis(
                    self.genesis.chain_id,
                    init.expected_signing_domain,
                    self.genesis.protocol_commitment,
                    validators,
                    transport
                ) && init.expected_initial_root == net::INITIAL_ROOT
                    && init.expected_final_commitment == net::FINAL_COMMITMENT
                    && economy == net::ECONOMY,
                "isolated V4 signed initialization does not match the build"
            );
        }
        Ok(pins)
    }
}

impl VerifiedUcaGenesisV2 {
    pub fn signing_domain(&self) -> NodeHash {
        self.signing_domain
    }
    pub fn final_commitment(&self) -> NodeHash {
        self.final_commitment
    }
    pub fn state(&self) -> &StagedStateUpdate {
        &self.state
    }
    pub(crate) fn into_state(self) -> StagedStateUpdate {
        self.state
    }
}

impl UcaGenesisManifestV2 {
    /// The dedicated H1 device is selected and reviewed in the V14 manifest.
    pub fn founder_transport_public_key(&self) -> Result<Option<&[u8]>> {
        if self.genesis.protocol_commitment != phone_recovery_genesis_protocol_commitment() {
            ensure!(
                self.identities
                    .iter()
                    .all(|identity| identity.founder_transport_public_key.is_none()),
                "the H1 founder transport binding is only supported by V14"
            );
            return Ok(None);
        }
        let [founder] = self.identities.as_slice() else {
            anyhow::bail!("V14 requires one approved founder identity");
        };
        let key = founder
            .founder_transport_public_key
            .as_deref()
            .context("V14 requires the approved H1 founder transport public key")?;
        ensure!(
            key.len() == MLDSA65_PUBLIC_KEY_BYTES
                && self.genesis.validators.iter().any(|validator| validator.transport_public_key.as_slice() == key)
                && key != founder.identity_public_key.as_slice()
                && self.accounts.iter().all(|account| account.management_public_key.as_slice() != key),
            "V14 founder enrollment must authorize an original validator transport device selected for H1, distinct from the founder root and receiving keys"
        );
        Ok(Some(key))
    }

    fn economic_founder_authority(&self) -> Result<Option<GenesisFounderAuthorityV1>> {
        if !is_economic_genesis_protocol(self.genesis.protocol_commitment) {
            return Ok(None);
        }
        let ([founder_allocation, _treasury], [identity], [asset]) = (
            self.genesis.allocations.as_slice(),
            self.identities.as_slice(),
            self.accounts.as_slice(),
        ) else {
            anyhow::bail!(
                "economic genesis requires one pending founder and one founder asset authority"
            );
        };
        ensure!(
            asset.uca_id == identity.uca_id
                && asset.asset_account == decode_hex(&founder_allocation.account_hex)?,
            "genesis founder authority must control the declared founder allocation"
        );
        let identity_key_ref = derive_primary_key_ref_from_binding_v1(
            UcaKeyAlgo::Mldsa65,
            &identity.identity_public_key,
        );
        ensure!(
            identity.uca_id == registration_identity_from_key_ref(&identity_key_ref),
            "genesis founder identity must be derived from its approved ML-DSA-65 root"
        );
        Ok(Some(GenesisFounderAuthorityV1 {
            identity: identity.uca_id.clone(),
            identity_key_ref,
            asset_account: asset.asset_account.clone(),
            asset_key_ref: spend_key_ref_v1(&asset.management_public_key)?,
        }))
    }

    /// Compact v3 canonical commitment signed separately by EVERY identity,
    /// account-management and configured account-recovery key. Identity
    /// ownership does not replace either concrete account's approval.
    /// Proofs, the resulting root and the old claimed final pin are absent.
    /// Identities and account approvals are unique and sorted. The economic
    /// genesis separately commits the ordered founder and treasury allocations.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        ensure!(
            self.genesis.genesis_config_commitment == [0; 32]
                && !self.identities.is_empty()
                && (self.genesis.identity_only() || !self.accounts.is_empty()),
            "UCA initialization manifest bounds/old genesis pin"
        );
        // Original validator, allocation, policy and overflow validation. This
        // pure preparation neither reads nor writes an existing database.
        let (validators, allocations) = self.genesis.validated_allocations()?;
        if self.genesis.identity_only() {
            ensure!(
                self.accounts.is_empty() && self.identities.len() == 1,
                "qualification requires exactly one identity without assets"
            );
        }
        self.economic_founder_authority()?;
        let mut identities = BTreeMap::new();
        let mut identity_keys = BTreeSet::new();
        for identity in &self.identities {
            ensure!(
                valid_uca_id(&identity.uca_id)
                    && identity.identity_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES
                    && identities.insert(&identity.uca_id, identity).is_none()
                    && identity_keys.insert(&identity.identity_public_key),
                "duplicate or invalid initial UCA identity/key"
            );
        }
        let mut accounts = BTreeMap::new();
        let mut management_keys = BTreeSet::new();
        let mut recovery_keys = BTreeSet::new();
        let mut spend_keys = BTreeSet::new();
        let validator_keys: BTreeSet<_> = self
            .genesis
            .validators
            .iter()
            .map(|validator| &validator.public_key)
            .collect();
        for account in &self.accounts {
            let id = &account.uca_id;
            ensure!(
                identities.contains_key(id)
                    && account.management_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES
                    && account.grants.len() <= MAX_INITIAL_GRANTS_PER_ACCOUNT,
                "invalid initial UCA identity/key/grant bounds"
            );
            Account::try_from(account.asset_account.as_slice()).map_err(anyhow::Error::msg)?;
            ensure!(
                accounts.insert(&account.asset_account, account).is_none()
                    && management_keys.insert(&account.management_public_key),
                "duplicate initial asset account or management key"
            );
            if let Some(key) = &account.recovery_public_key {
                ensure!(
                    key.len() == MLDSA65_PUBLIC_KEY_BYTES && recovery_keys.insert(key),
                    "duplicate or invalid initial asset recovery key"
                );
            }
            for entry in &account.grants {
                let grant = &entry.grant;
                ensure!(
                    spend_key_ref_v1(&entry.spend_public_key)? == grant.key_ref
                        && grant.account == account.asset_account
                        && grant.asset == NATIVE_NOV_ASSET
                        && grant.authorization_epoch == 1
                        && grant.permits_nov_transfer
                        && !grant.revoked
                        && grant.not_before_height > 0
                        && grant.expires_at_height > grant.not_before_height
                        && grant.max_debit_per_intent > 0
                        && grant.remaining_debit_budget > 0
                        && spend_keys.insert(&entry.spend_public_key),
                    "invalid or duplicate initial UCA spend authorization"
                );
            }
        }
        ensure!(
            management_keys.is_disjoint(&spend_keys)
                && management_keys.is_disjoint(&recovery_keys)
                && recovery_keys.is_disjoint(&spend_keys)
                && identity_keys.is_disjoint(&management_keys)
                && identity_keys.is_disjoint(&recovery_keys)
                && identity_keys.is_disjoint(&spend_keys),
            "identity, asset management, recovery and spending keys must be purpose-separated"
        );
        ensure!(
            validator_keys.is_disjoint(&identity_keys)
                && validator_keys.is_disjoint(&management_keys)
                && validator_keys.is_disjoint(&recovery_keys)
                && validator_keys.is_disjoint(&spend_keys),
            "validator signing keys must not authorize identity or asset operations"
        );
        let mut out = b"NOVOVM/identity-and-asset/initial-manifest/v3\0".to_vec();
        out.extend_from_slice(&self.genesis.chain_id.to_be_bytes());
        out.extend_from_slice(&self.genesis.validator_epoch.to_be_bytes());
        out.extend_from_slice(&self.genesis.timestamp_unix_ms.to_be_bytes());
        out.extend_from_slice(&self.genesis.protocol_commitment);
        out.extend_from_slice(&validators.hash());
        out.extend_from_slice(
            &self
                .genesis
                .transport_bindings(&validators)?
                .canonical_commitment(),
        );
        // Explicit new candidate semantics, not a relabelled old V3 plan.
        out.extend_from_slice(&uca_program_id());
        out.extend_from_slice(&uca_receipt_codec());
        out.extend_from_slice(&uca_effect_contract(&self.genesis.policy)?);
        append(&mut out, &postcard::to_allocvec(&self.genesis.policy)?)?;
        let allocations = allocations
            .into_iter()
            .map(|(account, amount)| (account.as_bytes().to_vec(), amount))
            .collect::<BTreeMap<_, _>>();
        let mut allocation_hash = Sha256::new();
        for (account, amount) in &allocations {
            let mut record = Vec::new();
            append(&mut record, account)?;
            record.extend_from_slice(&amount.to_be_bytes());
            allocation_hash.update(record);
        }
        out.extend_from_slice(&(allocations.len() as u64).to_be_bytes());
        out.extend_from_slice(&allocation_hash.finalize());
        if let Some(StateChange::Put { value, .. }) = self.genesis.economic_genesis_state()? {
            append(&mut out, &value)?;
        }
        out.extend_from_slice(&(identities.len() as u64).to_be_bytes());
        let mut identity_hash = Sha256::new();
        for identity in identities.values() {
            let mut record = Vec::new();
            append(&mut record, identity.uca_id.as_bytes())?;
            append(&mut record, &identity.identity_public_key)?;
            identity_hash.update(record);
        }
        out.extend_from_slice(&identity_hash.finalize());
        out.extend_from_slice(&(accounts.len() as u64).to_be_bytes());
        let mut account_hash = Sha256::new();
        for account in accounts.values() {
            let mut record = Vec::new();
            append(&mut record, account.uca_id.as_bytes())?;
            append(&mut record, &account.asset_account)?;
            append(&mut record, &account.management_public_key)?;
            match &account.recovery_public_key {
                Some(key) => {
                    record.push(1);
                    append(&mut record, key)?;
                }
                None => record.push(0),
            }
            // Initial spend epoch=1 and stable account nonce=0 are explicit.
            record.extend_from_slice(&1u64.to_be_bytes());
            record.extend_from_slice(&0u64.to_be_bytes());
            let grants = account
                .grants
                .iter()
                .map(|g| (g.grant.key_ref, g))
                .collect::<BTreeMap<_, _>>();
            record.extend_from_slice(&(grants.len() as u32).to_be_bytes());
            for entry in grants.values() {
                append(&mut record, &entry.spend_public_key)?;
                append(&mut record, &postcard::to_allocvec(&entry.grant)?)?;
            }
            account_hash.update((record.len() as u64).to_be_bytes());
            account_hash.update(record);
        }
        out.extend_from_slice(&account_hash.finalize());
        if let Some(key) = self.founder_transport_public_key()? {
            append(&mut out, b"NOVOVM/V14/founder-h1-transport/v1")?;
            append(&mut out, key)?;
        }
        Ok(out)
    }

    pub fn signing_domain(&self) -> Result<NodeHash> {
        Ok(Sha256::digest(self.canonical_bytes()?).into())
    }

    /// Config v2 retains the exact historical v3 transcript. Config v3 binds
    /// that asset/identity manifest AND the composite application's V4 pins.
    pub fn canonical_bytes_for_version(&self, version: u32) -> Result<Vec<u8>> {
        validate_initialization_version(version)?;
        ensure!(
            (version == 4) == !self.treasury_controller.is_empty(),
            "treasury authorization requires B2 genesis"
        );
        ensure!(
            !self.genesis.identity_only() || version == 3,
            "qualification requires NUAP v3"
        );
        let legacy = self.canonical_bytes()?;
        if version == 2 {
            return Ok(legacy);
        }
        let mut out = b"NOVOVM/identity-and-asset/initial-manifest/v4\0".to_vec();
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&APPLICATION_SEMANTIC_VERSION_V1.to_be_bytes());
        out.extend_from_slice(&application_program_id_v1());
        out.extend_from_slice(&application_receipt_codec_v1());
        out.extend_from_slice(&application_effect_contract_v1(&self.genesis.policy)?);
        if version == 4 {
            use crate::native_pipeline::consensus::business_activation::{
                private_payment_business_rules, PrivateNovPaymentActivationProfileV1,
            };
            let key = &self.treasury_controller;
            ensure!(
                key.len() == MLDSA65_PUBLIC_KEY_BYTES
                    && self.accounts.iter().all(|a| &a.management_public_key != key
                        && a.recovery_public_key.as_ref() != Some(key)
                        && a.grants.iter().all(|g| &g.spend_public_key != key))
                    && self
                        .identities
                        .iter()
                        .all(|i| &i.identity_public_key != key)
                    && self
                        .genesis
                        .validators
                        .iter()
                        .all(|v| &v.public_key != key && &v.transport_public_key != key),
                "invalid or reused treasury controller"
            );
            self.private_allocation_roles()?;
            append(&mut out, key)?;
            let profile = PrivateNovPaymentActivationProfileV1::genesis_b2(&self.genesis)?;
            let payment = private_payment_business_rules(
                &profile.payment_rules(&self.genesis.policy)?,
                self.genesis.protocol_commitment,
            );
            out.extend_from_slice(&payment.program);
            out.extend_from_slice(&payment.semantic_version.to_be_bytes());
            out.extend_from_slice(&payment.effects);
            out.extend_from_slice(&payment.receipts);
        }
        append(&mut out, &legacy)?;
        Ok(out)
    }

    pub fn signing_domain_for_version(&self, version: u32) -> Result<NodeHash> {
        Ok(Sha256::digest(self.canonical_bytes_for_version(version)?).into())
    }

    /// expected_domain must come from the independently approved/pinned new
    /// domain manifest, NOT from the same untrusted packet as this object.
    /// Approval cannot mutate an existing chain, grant or identity record.
    /// The caller retains raw approval artifacts. State stores their verified
    /// meaning, not randomized signature bytes: signing the SAME manifest again
    /// must not change its initial state root or final commitment.
    pub fn compile(
        &self,
        runtime: &AoemExecFacade,
        expected_domain: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
    ) -> Result<VerifiedUcaGenesisV2> {
        self.compile_for_version(2, runtime, expected_domain, approvals)
    }

    // Shared by historical replay and the private-only allocation review.
    // Verification must not materialize legacy balance changes for review.
    pub fn verify_allocation_approvals(
        &self,
        version: u32,
        runtime: &AoemExecFacade,
        expected_domain: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
    ) -> Result<NodeHash> {
        let plan = self.prepare_approvals_for_version(version)?;
        let domain = plan.domain();
        ensure!(
            domain == expected_domain && domain != [0; 32],
            "UCA initialization pin mismatch"
        );
        let expected = &plan.subjects;
        ensure!(
            approvals.len() == expected.len(),
            "missing/extra identity or asset approval"
        );
        let mut signatures = BTreeMap::new();
        for approval in approvals {
            ensure!(
                expected.contains_key(&approval.subject)
                    && approval.signature.len() == MLDSA65_SIGNATURE_BYTES
                    && signatures
                        .insert(approval.subject.clone(), &approval.signature)
                        .is_none(),
                "duplicate, unknown or malformed identity/asset approval"
            );
        }
        let verifier = runtime.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?;
        for (subject, public_key) in expected {
            verifier.verify(
                public_key,
                &plan.signing_bytes(subject)?,
                plan.signing_context(),
                signatures
                    .get(subject)
                    .context("missing identity/asset purpose approval")?,
            )?;
        }
        Ok(domain)
    }

    pub(crate) fn private_allocation_roles(&self) -> Result<(GenesisFounderAuthorityV1, [u8; 32])> {
        let founder = self
            .economic_founder_authority()?
            .context("economic genesis required")?;
        let [_, treasury] = self.genesis.allocations.as_slice() else {
            anyhow::bail!("expected exactly two economic allocations")
        };
        let treasury = decode_hex(&treasury.account_hex)?;
        ensure!(
            founder.asset_account.len() == 32
                && treasury.len() == 32
                && founder.asset_account != treasury
                && founder.asset_account != [0; 32]
                && treasury != [0; 32],
            "private founder and treasury require distinct 32-byte asset account identifiers"
        );
        Ok((founder, treasury.as_slice().try_into()?))
    }

    pub fn compile_b2(
        &self,
        runtime: &AoemExecFacade,
        expected_domain: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
        issuance: &GenesisIssuance,
    ) -> Result<VerifiedUcaGenesisV2> {
        let signing_domain =
            self.verify_allocation_approvals(4, runtime, expected_domain, approvals)?;
        let (final_commitment, state) = issuance.verify(runtime, self, signing_domain)?;
        Ok(VerifiedUcaGenesisV2 {
            signing_domain,
            final_commitment,
            state,
        })
    }

    pub fn compile_for_version(
        &self,
        version: u32,
        runtime: &AoemExecFacade,
        expected_domain: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
    ) -> Result<VerifiedUcaGenesisV2> {
        self.verify_allocation_approvals(version, runtime, expected_domain, approvals)?;
        anyhow::bail!("direct NOV genesis retired; manifest approval cannot issue notes")
    }

    /// The one canonical approval transcript consumed by node, CLI and clients.
    /// The explicit subject prevents reuse across identities/accounts/purposes.
    pub fn approval_signing_bytes(&self, subject: &UcaGenesisApprovalSubjectV2) -> Result<Vec<u8>> {
        self.prepare_approvals()?.signing_bytes(subject)
    }

    pub fn prepare_approvals(&self) -> Result<UcaGenesisApprovalPlanV3> {
        self.prepare_approvals_for_version(2)
    }

    pub fn prepare_approvals_for_version(&self, version: u32) -> Result<UcaGenesisApprovalPlanV3> {
        Ok(UcaGenesisApprovalPlanV3 {
            version,
            domain: self.signing_domain_for_version(version)?,
            subjects: self.required_approval_subjects().into_iter().collect(),
        })
    }

    /// Deterministically ordered required approvals. The canonical manifest
    /// validates uniqueness/purpose separation before these can authorize state.
    pub fn required_approval_subjects(&self) -> Vec<(UcaGenesisApprovalSubjectV2, Vec<u8>)> {
        let mut keys = BTreeMap::new();
        for identity in &self.identities {
            keys.insert(
                UcaGenesisApprovalSubjectV2::Identity(identity.uca_id.clone()),
                identity.identity_public_key.clone(),
            );
        }
        for account in &self.accounts {
            keys.insert(
                UcaGenesisApprovalSubjectV2::AssetManagement(account.asset_account.clone()),
                account.management_public_key.clone(),
            );
            if let Some(key) = &account.recovery_public_key {
                keys.insert(
                    UcaGenesisApprovalSubjectV2::AssetRecovery(account.asset_account.clone()),
                    key.clone(),
                );
            }
        }
        if !self.treasury_controller.is_empty() {
            if let Ok((_, treasury)) = self.private_allocation_roles() {
                keys.insert(
                    UcaGenesisApprovalSubjectV2::AssetManagement(treasury.to_vec()),
                    self.treasury_controller.clone(),
                );
            }
        }
        keys.into_iter().collect()
    }
}

/// Prepared immutable approval transcript. Computing the full manifest once
/// avoids quadratic canonicalization/signing when initializing many accounts.
pub struct UcaGenesisApprovalPlanV3 {
    version: u32,
    domain: NodeHash,
    subjects: BTreeMap<UcaGenesisApprovalSubjectV2, Vec<u8>>,
}

impl UcaGenesisApprovalPlanV3 {
    pub fn signing_context(&self) -> &'static [u8] {
        if matches!(self.version, 3 | 4) {
            INITIALIZATION_CONTEXT_V3
        } else {
            INITIALIZATION_CONTEXT_V2
        }
    }

    pub fn domain(&self) -> NodeHash {
        self.domain
    }

    pub fn subjects(&self) -> impl Iterator<Item = (&UcaGenesisApprovalSubjectV2, &[u8])> {
        self.subjects
            .iter()
            .map(|(subject, key)| (subject, key.as_slice()))
    }

    pub fn signing_bytes(&self, subject: &UcaGenesisApprovalSubjectV2) -> Result<Vec<u8>> {
        ensure!(
            self.subjects.contains_key(subject),
            "unknown identity/asset approval subject"
        );
        let mut bytes = if matches!(self.version, 3 | 4) {
            b"NOVOVM/identity-and-asset/approval/v4\0".to_vec()
        } else {
            b"NOVOVM/identity-and-asset/approval/v3\0".to_vec()
        };
        bytes.extend_from_slice(&self.domain);
        append(&mut bytes, &postcard::to_allocvec(subject)?)?;
        Ok(bytes)
    }
}

fn valid_uca_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_UCA_ID_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

/// NOT signature verification. Called only after all original ML-DSA approvals
/// pass; the separate proof type prevents treating this digest as SignatureV1.
pub(crate) fn verified_initialization_commitment(manifest: &[u8], identity_key: &[u8]) -> NodeHash {
    let mut h = Sha256::new();
    h.update(b"NOVOVM/identity-and-asset/verified-initialization-commitment/v3\0");
    h.update((manifest.len() as u64).to_be_bytes());
    h.update(manifest);
    h.update((identity_key.len() as u32).to_be_bytes());
    h.update(identity_key);
    h.finalize().into()
}

fn append(out: &mut Vec<u8>, field: &[u8]) -> Result<()> {
    ensure!(
        u32::try_from(field.len()).is_ok()
            && out
                .len()
                .checked_add(field.len())
                .and_then(|n| n.checked_add(4))
                .is_some(),
        "UCA initialization field size overflow"
    );
    out.extend_from_slice(&(field.len() as u32).to_be_bytes());
    out.extend_from_slice(field);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn approval_json_is_compact_exact_and_bounded_without_changing_signed_bytes() {
        let approval = UcaGenesisApprovalV2 {
            subject: UcaGenesisApprovalSubjectV2::AssetManagement(vec![3; 20]),
            signature: (0..MLDSA65_SIGNATURE_BYTES).map(|n| n as u8).collect(),
        };
        let encoded = serde_json::to_vec_pretty(&approval).unwrap();
        assert!(encoded.len() < 5_000);
        let decoded: UcaGenesisApprovalV2 = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.subject, approval.subject);
        assert_eq!(decoded.signature, approval.signature);
        let bytes_document = serde_json::json!({
            "subject": approval.subject, "signature": approval.signature,
        });
        let decoded: UcaGenesisApprovalV2 = serde_json::from_value(bytes_document).unwrap();
        assert_eq!(decoded.signature, approval.signature);
        for text in ["base64url:!", "unversioned-signature"] {
            let mut invalid = serde_json::to_value(&approval).unwrap();
            invalid["signature"] = serde_json::json!(text);
            assert!(serde_json::from_value::<UcaGenesisApprovalV2>(invalid).is_err());
        }
        let oversized = serde_json::json!({
            "subject":approval.subject,"signature":vec![0; MLDSA65_SIGNATURE_BYTES + 1],
        });
        assert!(serde_json::from_value::<UcaGenesisApprovalV2>(oversized).is_err());
    }
    use crate::native_pipeline::service::config::{
        protocol_commitment, GenesisAllocation, GenesisValidator,
    };

    pub(crate) fn private_manifest(identity: &[u8], wallet: &[u8]) -> Result<UcaGenesisManifestV2> {
        let config = super::super::tests::genesis();
        EconomicGenesisInputsV1 {
            treasury_controller: Vec::new(),
            chain_id: config.chain_id,
            validator_epoch: config.validator_epoch,
            timestamp_unix_ms: config.timestamp_unix_ms,
            founder_transport_public_key: config.validators[0].transport_public_key.clone(),
            validators: config.validators,
            policy: config.policy,
            founder_identity_public_key: identity.to_vec(),
            founder_receiving_account_hex: "01".repeat(32),
            founder_receiving_public_key: wallet.to_vec(),
            founder_asset_recovery_public_key: None,
            treasury_account_hex: "02".repeat(32),
        }
        .assemble()
    }

    pub(crate) fn manifest() -> UcaGenesisManifestV2 {
        let accounts = (1u8..=2)
            .map(|i| {
                let spend_public_key = vec![i + 20; MLDSA65_PUBLIC_KEY_BYTES];
                UcaGenesisAccountV2 {
                    uca_id: "uca:owner".into(),
                    asset_account: vec![i; 20],
                    management_public_key: vec![i + 10; MLDSA65_PUBLIC_KEY_BYTES],
                    recovery_public_key: Some(vec![i + 40; MLDSA65_PUBLIC_KEY_BYTES]),
                    grants: vec![UcaGenesisGrantV2 {
                        grant: SuppliedAssetSpendGrantV2 {
                            account: vec![i; 20],
                            asset: NATIVE_NOV_ASSET,
                            key_ref: spend_key_ref_v1(&spend_public_key).unwrap(),
                            authorization_epoch: 1,
                            permits_nov_transfer: true,
                            revoked: false,
                            not_before_height: 1,
                            expires_at_height: 100,
                            max_debit_per_intent: 100,
                            remaining_debit_budget: 1000,
                        },
                        spend_public_key,
                    }],
                }
            })
            .collect();
        UcaGenesisManifestV2 {
            treasury_controller: Vec::new(),
            genesis: GenesisConfig {
                chain_id: 71,
                validator_epoch: 1,
                protocol_commitment: protocol_commitment(),
                genesis_config_commitment: [0; 32],
                timestamp_unix_ms: 123,
                validators: (1..=4)
                    .map(|seed| GenesisValidator {
                        transport_public_key: vec![100 + seed; MLDSA65_PUBLIC_KEY_BYTES],
                        // Canonical-manifest fixture, not a signing backend.
                        public_key: vec![seed; MLDSA65_PUBLIC_KEY_BYTES],
                        weight: 1,
                    })
                    .collect(),
                allocations: vec![GenesisAllocation {
                    account_hex: "01".repeat(20),
                    amount:
                        crate::native_pipeline::business::fixed_supply::NOV_FIXED_SUPPLY_BASE_UNITS
                            .to_string(),
                }],
                policy: serde_json::from_value(serde_json::json!({
                    "quote_ttl_ms": 15000, "policy_version": 1,
                    "policy_source": "test-only", "resolution_source": "runtime_state",
                    "reserve_share_bps": 7000, "fee_share_bps": 2000,
                    "risk_buffer_share_bps": 1000, "min_reserve_bucket_nov": 0,
                    "min_fee_bucket_nov": 0, "min_risk_buffer_nov": 1,
                    "settlement_paused": false, "redeem_paused": false,
                    "clearing_enabled": true, "clearing_daily_nov_hard_limit": 1000000,
                    "clearing_require_healthy_risk_buffer": false,
                    "clearing_constrained_max_slippage_bps": 500,
                    "clearing_constrained_daily_usage_bps": 8000,
                    "clearing_constrained_strategy": "daily_volume_only",
                    "mapped_asset_auto_heal_rollback_enabled": false,
                    "mapped_asset_reorg_response_policy": "report_only"
                }))
                .unwrap(),
            },
            identities: vec![
                UcaGenesisIdentityV2 {
                    uca_id: "uca:owner".into(),
                    identity_public_key: vec![50; MLDSA65_PUBLIC_KEY_BYTES],
                    founder_transport_public_key: None,
                },
                UcaGenesisIdentityV2 {
                    uca_id: "uca:observer".into(),
                    identity_public_key: vec![51; MLDSA65_PUBLIC_KEY_BYTES],
                    founder_transport_public_key: None,
                },
            ],
            accounts,
        }
    }

    #[test]
    fn uca_manifest_canonical_order_and_every_authority_field_are_bound() {
        let base = manifest();
        let domain = base.signing_domain().unwrap();
        let mut reordered = base.clone();
        reordered.identities.reverse();
        reordered.accounts.reverse();
        reordered.genesis.validators.reverse();
        assert_eq!(domain, reordered.signing_domain().unwrap());
        for field in 0..14 {
            let mut changed = base.clone();
            match field {
                0 => changed.genesis.chain_id += 1,
                1 => changed.genesis.timestamp_unix_ms += 1,
                2 => changed.genesis.validators[0].weight += 1,
                3 => {
                    changed.genesis.allocations[0].amount = (crate::native_pipeline::business::fixed_supply::NOV_FIXED_SUPPLY_BASE_UNITS - 1).to_string();
                    changed.genesis.allocations.push(GenesisAllocation {
                        account_hex: "02".repeat(20),
                        amount: "1".into(),
                    });
                }
                4 => changed.accounts[0].grants[0].grant.remaining_debit_budget += 1,
                5 => changed.accounts[0].grants[0].grant.max_debit_per_intent += 1,
                6 => {
                    changed.accounts[0].asset_account[0] = 9;
                    changed.accounts[0].grants[0].grant.account[0] = 9;
                }
                7 => changed.genesis.policy.quote_ttl_ms += 1,
                8 => {
                    let first = changed.genesis.validators[0].transport_public_key.clone();
                    changed.genesis.validators[0].transport_public_key =
                        changed.genesis.validators[1].transport_public_key.clone();
                    changed.genesis.validators[1].transport_public_key = first;
                }
                9 => changed.identities[0].identity_public_key[0] ^= 1,
                10 => changed.accounts[0].management_public_key[0] ^= 1,
                11 => changed.accounts[0].recovery_public_key.as_mut().unwrap()[0] ^= 1,
                12 => changed.accounts[0].uca_id = "uca:observer".into(),
                13 => changed.accounts[0].recovery_public_key = None,
                _ => unreachable!(),
            }
            assert_ne!(domain, changed.signing_domain().unwrap(), "field {field}");
        }
    }

    use crate::native_pipeline::business::nov_privacy::note_state::{
        private_allocations::{AllocationReview, LocallyOpenedIssue},
        private_economy::{IssueOutput, Preview},
    };
    use novovm_exec::pq_signature::{MldsaKeyPair, MldsaRuntime};
    use novovm_wallet::PreparedPrivateNote;

    pub(crate) type TestNotes=([PreparedPrivateNote;2],crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView,crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView);
    pub(crate) fn private_notes(
        signer: &MldsaRuntime,
        chain: u64,
        domain: NodeHash,
        wallet: &MldsaKeyPair,
        treasury: &MldsaKeyPair,
    ) -> Result<TestNotes> {
        Ok(private_notes_with_views(signer, chain, domain, wallet, treasury)?.0)
    }

    pub(crate) fn private_notes_with_views(
        signer: &MldsaRuntime,
        chain: u64,
        domain: NodeHash,
        wallet: &MldsaKeyPair,
        treasury: &MldsaKeyPair,
    ) -> Result<(TestNotes, [novovm_wallet::NovNoteViewingKeyV1; 2])> {
        use novovm_protocol::{
            native_economics::GENESIS_ALLOCATION_ATOMS, native_query::AccountId,
        };
        let views = [
            novovm_wallet::NovNoteViewingKeyV1::generate()?,
            novovm_wallet::NovNoteViewingKeyV1::generate()?,
        ];
        let first = prepare_allocation(
            signer,
            chain,
            domain,
            AccountId::Bytes32([1; 32]),
            wallet,
            &views[0],
            GENESIS_ALLOCATION_ATOMS,
        )?;
        let second = prepare_allocation(
            signer,
            chain,
            domain,
            AccountId::Bytes32([2; 32]),
            treasury,
            &views[1],
            GENESIS_ALLOCATION_ATOMS,
        )?;
        use novovm_protocol::private_nov::{NovViewingKeyClaimV2, NOV_VIEWING_KEY_CONTEXT_V2};
        let account = AccountId::Bytes32([2; 32]);
        let claim = NovViewingKeyClaimV2 {
            chain_id: chain,
            genesis: domain,
            account,
            authorization_epoch: 1,
            viewing_public_key: views[1].public_key(),
            nullifier_key_commitment: views[1]
                .nullifier_key_commitment(chain, &domain, &account)?,
        };
        let grant=crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView {
            account:[2;32],controller:treasury.public_key.clone(),viewing_public:claim.viewing_public_key,
            nullifier_commitment:claim.nullifier_key_commitment,
            signature:signer.sign(&treasury.public_key,&treasury.expanded_secret_key,&claim.signing_bytes()?,NOV_VIEWING_KEY_CONTEXT_V2)?,
        };
        let account = AccountId::Bytes32([1; 32]);
        let claim = NovViewingKeyClaimV2 {
            chain_id: chain,
            genesis: domain,
            account,
            authorization_epoch: 1,
            viewing_public_key: views[0].public_key(),
            nullifier_key_commitment: views[0]
                .nullifier_key_commitment(chain, &domain, &account)?,
        };
        let founder_view = crate::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView {
            account: [1; 32], controller: wallet.public_key.clone(),
            viewing_public: claim.viewing_public_key,
            nullifier_commitment: claim.nullifier_key_commitment,
            signature: signer.sign(&wallet.public_key, &wallet.expanded_secret_key,
                &claim.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?,
        };
        Ok((([first, second], grant, founder_view), views))
    }

    pub(crate) fn prepare_allocation(
        signer: &MldsaRuntime,
        chain: u64,
        domain: NodeHash,
        account: novovm_protocol::native_query::AccountId,
        key: &MldsaKeyPair,
        view: &novovm_wallet::NovNoteViewingKeyV1,
        amount: u128,
    ) -> Result<PreparedPrivateNote> {
        use novovm_protocol::private_nov::{NovViewingKeyClaimV2, NOV_VIEWING_KEY_CONTEXT_V2};
        use novovm_wallet::{
            prepare_private_note, ExpectedNovRecipientAuthority, SignedNovViewingKey,
        };
        let claim = NovViewingKeyClaimV2 {
            chain_id: chain,
            genesis: domain,
            account,
            authorization_epoch: 1,
            viewing_public_key: view.public_key(),
            nullifier_key_commitment: view.nullifier_key_commitment(chain, &domain, &account)?,
        };
        let signature = signer.sign(
            &key.public_key,
            &key.expanded_secret_key,
            &claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?;
        let note = prepare_private_note(
            signer,
            &ExpectedNovRecipientAuthority {
                chain_id: chain,
                genesis: &domain,
                account: &account,
                active: true,
                authorization_epoch: 1,
                management_key_ref: spend_key_ref_v1(&key.public_key)?,
            },
            &SignedNovViewingKey {
                claim: &claim,
                controller_public_key: &key.public_key,
                signature: &signature,
            },
            amount,
        )?;
        Ok(note)
    }

    pub(crate) fn review_notes(
        launch: &UcaGenesisManifestV2,
        version: u32,
        runtime: &AoemExecFacade,
        domain: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
        notes: &TestNotes,
    ) -> Result<(AllocationReview, Preview)> {
        let open = |note: &PreparedPrivateNote| {
            LocallyOpenedIssue::check(
                launch.genesis.chain_id,
                domain,
                IssueOutput {
                    output: note.output,
                    recovery_ciphertext: note.recovery_ciphertext.clone(),
                },
                note.opening(),
            )
        };
        AllocationReview::start(
            launch,
            version,
            runtime,
            domain,
            approvals,
            [open(&notes.0[0])?, open(&notes.0[1])?],
            &notes.1,
            &notes.2,
        )
    }

    #[test]
    #[ignore = "requires trusted NOVOVM_AOEM_TEST_LIBRARY and isolated genesis verification"]
    fn economic_genesis_authenticates_the_only_founder_without_activating_a_uca() -> Result<()> {
        use crate::native_pipeline::{
            business::uca_identity::IdentityAccessV1,
            service::config::test_asset_genesis::approve_manifest,
        };
        use novovm_protocol::native_economics::INITIAL_SUPPLY_ATOMS;

        let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
            .context("explicit trusted AOEM library required")?;
        let runtime = AoemExecFacade::open(
            std::path::Path::new(&library),
            novovm_exec::AoemExecOpenOptions::default(),
        )?;
        let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let identity = signer.generate_keypair()?;
        let wallet = signer.generate_keypair()?;
        let treasury = signer.generate_keypair()?;
        let launch = private_manifest(&identity.public_key, &wallet.public_key)?;
        let approvals = approve_manifest(
            &runtime,
            &launch,
            &[
                (
                    identity.public_key.as_slice(),
                    identity.expanded_secret_key.as_slice(),
                ),
                (
                    wallet.public_key.as_slice(),
                    wallet.expanded_secret_key.as_slice(),
                ),
            ],
        )?;
        let domain = launch.signing_domain()?;
        let chain = launch.genesis.chain_id;
        let notes = private_notes(&signer, chain, domain, &wallet, &treasury)?;
        let (review, preview) = review_notes(&launch, 2, &runtime, domain, &approvals, &notes)?;
        assert_eq!(preview.issued_atoms, INITIAL_SUPPLY_ATOMS);
        assert_eq!(preview.recovery_count(), 2);
        let read = |key: &[u8]| review.candidate_read(key);
        let (founder, treasury_account) = launch.private_allocation_roles()?;
        assert_eq!(founder.asset_key_ref, spend_key_ref_v1(&wallet.public_key)?);
        assert_eq!(treasury_account, [2; 32]);
        assert!(read(GenesisFounderAuthorityV1::STATE_KEY)?.is_none());

        let mut changed_device = launch.clone();
        changed_device.identities[0].founder_transport_public_key =
            Some(launch.genesis.validators[1].transport_public_key.clone());
        let changed_domain = changed_device.signing_domain()?;
        assert_ne!(changed_domain, domain);
        assert!(changed_device
            .verify_allocation_approvals(2, &runtime, changed_domain, &approvals)
            .is_err());
        changed_device.identities[0].founder_transport_public_key = None;
        assert!(changed_device.signing_domain().is_err());
        changed_device.identities[0].founder_transport_public_key = Some(wallet.public_key.clone());
        assert!(changed_device.signing_domain().is_err());
        let identity_access =
            IdentityAccessV1::new(launch.genesis.chain_id, &domain, &founder.identity)?;
        for page in identity_access.declarations() {
            assert!(read(&page.key)?.is_none());
        }
        for allocation in &launch.genesis.allocations {
            let account = Account::try_from(decode_hex(&allocation.account_hex)?)
                .map_err(anyhow::Error::msg)?;
            assert!(read(&balance_key(&account))?.is_none());
        }
        let mut incorrect = launch.clone();
        incorrect.genesis.allocations.swap(0, 1);
        assert!(incorrect.signing_domain().is_err());
        Ok(())
    }

    #[test]
    fn uca_manifest_rejects_alias_owners_wrong_keys_and_grant_shapes() {
        for field in 0..17 {
            let mut bad = manifest();
            match field {
                0 => bad.genesis.genesis_config_commitment = [7; 32],
                1 => bad.accounts[1].asset_account = bad.accounts[0].asset_account.clone(),
                2 => bad.accounts[1].uca_id = "uca:unregistered".into(),
                3 => {
                    let entry = bad.accounts[0].grants[0].clone();
                    bad.accounts[0].grants.push(entry);
                }
                4 => bad.accounts[0].grants[0].grant.authorization_epoch = 2,
                5 => bad.accounts[0].grants[0].grant.permits_nov_transfer = false,
                6 => bad.accounts[0].grants[0].grant.key_ref = [0; 32],
                7 => {
                    bad.accounts[0].management_public_key =
                        bad.accounts[0].grants[0].spend_public_key.clone()
                }
                8 => {
                    bad.accounts[0].management_public_key.truncate(1);
                }
                9 => bad.accounts = vec![bad.accounts[0].clone(); 33],
                10 => bad.identities.push(bad.identities[0].clone()),
                11 => {
                    bad.accounts[0].grants[0].grant.account = bad.accounts[1].asset_account.clone()
                }
                12 => bad.accounts[0].grants[0].grant.asset = 2,
                13 => {
                    bad.accounts[0].recovery_public_key =
                        Some(bad.accounts[0].management_public_key.clone())
                }
                14 => {
                    bad.accounts[0].management_public_key =
                        bad.identities[0].identity_public_key.clone()
                }
                15 => {
                    bad.identities[1].identity_public_key =
                        bad.identities[0].identity_public_key.clone()
                }
                16 => {
                    bad.accounts[1].recovery_public_key =
                        bad.accounts[0].recovery_public_key.clone()
                }
                _ => unreachable!(),
            }
            assert!(bad.canonical_bytes().is_err(), "field {field}");
        }
    }

    #[test]
    fn one_identity_has_independent_asset_accounts_and_subject_bound_approvals() {
        let manifest = manifest();
        assert_eq!(manifest.accounts[0].uca_id, manifest.accounts[1].uca_id);
        assert!(manifest.canonical_bytes().is_ok());
        let approvals = manifest.required_approval_subjects();
        assert_eq!(approvals.len(), 6);
        let mut transcripts = BTreeSet::new();
        for (subject, _) in &approvals {
            assert!(transcripts.insert(manifest.approval_signing_bytes(subject).unwrap()));
        }
        let mut reordered = manifest.clone();
        reordered.accounts.reverse();
        reordered.identities.reverse();
        assert_eq!(approvals, reordered.required_approval_subjects());
        for (subject, _) in approvals {
            assert_eq!(
                manifest.approval_signing_bytes(&subject).unwrap(),
                reordered.approval_signing_bytes(&subject).unwrap()
            );
        }
        assert!(manifest
            .approval_signing_bytes(&UcaGenesisApprovalSubjectV2::AssetManagement(vec![9; 20]))
            .is_err());
        assert!(manifest
            .approval_signing_bytes(&UcaGenesisApprovalSubjectV2::Identity("uca:unknown".into()))
            .is_err());
    }

    #[test]
    fn ordinary_controller_manifest_needs_no_grant_but_retains_subject_approval() -> Result<()> {
        let mut manifest = manifest();
        let delegated_domain = manifest.signing_domain()?;
        manifest.accounts[0].grants.clear();
        let controller_domain = manifest.signing_domain()?;
        assert_ne!(controller_domain, delegated_domain);
        let plan = manifest.prepare_approvals()?;
        let subject = UcaGenesisApprovalSubjectV2::AssetManagement(
            manifest.accounts[0].asset_account.clone(),
        );
        assert!(plan.subjects().any(|(candidate, public)| {
            candidate == &subject && public == manifest.accounts[0].management_public_key.as_slice()
        }));
        let original_controller = manifest.accounts[0].management_public_key.clone();
        manifest.accounts[0].management_public_key =
            manifest.accounts[1].grants[0].spend_public_key.clone();
        assert!(manifest.signing_domain().is_err());
        manifest.accounts[0].management_public_key = original_controller;
        manifest.accounts[0].management_public_key[0] ^= 1;
        assert_ne!(manifest.signing_domain()?, controller_domain);
        Ok(())
    }

    #[test]
    fn obsolete_genesis_approval_shape_is_not_reinterpreted_as_asset_authority() {
        let old = serde_json::json!({"uca_id": "uca:owner", "signature": [0, 1]});
        assert!(serde_json::from_value::<UcaGenesisApprovalV2>(old).is_err());
        let mut old = serde_json::to_value(manifest()).unwrap();
        old.as_object_mut().unwrap().remove("identities");
        assert!(serde_json::from_value::<UcaGenesisManifestV2>(old).is_err());
    }

    #[test]
    fn uca_manifest_new_tags_do_not_relabel_legacy_key_or_proof() {
        assert_eq!(postcard::to_allocvec(&UcaKeyAlgo::Mldsa87).unwrap(), [2]);
        assert_eq!(postcard::to_allocvec(&UcaKeyAlgo::Mldsa65).unwrap(), [3]);
        assert_eq!(
            postcard::to_allocvec(&UcaKeyProofType::SignatureV1).unwrap(),
            [0]
        );
        assert_eq!(
            postcard::to_allocvec(&UcaKeyProofType::GenesisInitializationV1).unwrap(),
            [1]
        );
        assert_ne!(
            derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &[7; 32]),
            derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa87, &[7; 32]),
        );
    }

    #[test]
    fn validator_key_cannot_also_manage_or_spend_genesis_assets() {
        let mut management = manifest();
        management.accounts[0].management_public_key =
            management.genesis.validators[0].public_key.clone();
        assert!(management
            .canonical_bytes()
            .unwrap_err()
            .to_string()
            .contains("validator signing keys"));
        let mut spending = manifest();
        let key = spending.genesis.validators[0].public_key.clone();
        spending.accounts[0].grants[0].grant.key_ref = spend_key_ref_v1(&key).unwrap();
        spending.accounts[0].grants[0].spend_public_key = key;
        assert!(spending
            .canonical_bytes()
            .unwrap_err()
            .to_string()
            .contains("validator signing keys"));
    }

    fn many_accounts(count: usize) -> UcaGenesisManifestV2 {
        let mut manifest = manifest();
        let template = manifest.accounts[0].clone();
        manifest.accounts = (0..count)
            .map(|index| {
                let mut account = template.clone();
                account.asset_account[12..].copy_from_slice(&(index as u64).to_be_bytes());
                account.management_public_key = vec![70; MLDSA65_PUBLIC_KEY_BYTES];
                account.management_public_key[..8].copy_from_slice(&(index as u64).to_be_bytes());
                account.recovery_public_key = None;
                let spend = &mut account.grants[0];
                spend.spend_public_key = vec![90; MLDSA65_PUBLIC_KEY_BYTES];
                spend.spend_public_key[..8].copy_from_slice(&(index as u64).to_be_bytes());
                spend.grant.account = account.asset_account.clone();
                spend.grant.key_ref = spend_key_ref_v1(&spend.spend_public_key).unwrap();
                account
            })
            .collect();
        manifest
    }

    #[test]
    fn initialization_has_no_32_account_ceiling_and_approval_work_is_linear() {
        for count in [33, 1025] {
            let manifest = many_accounts(count);
            let plan = manifest.prepare_approvals().unwrap();
            assert_eq!(plan.subjects().count(), count + manifest.identities.len());
            assert!(manifest.canonical_bytes().unwrap().len() < 4096);
            let subject = UcaGenesisApprovalSubjectV2::AssetManagement(
                manifest.accounts[count - 1].asset_account.clone(),
            );
            let bytes = plan.signing_bytes(&subject).unwrap();
            assert!(bytes.starts_with(b"NOVOVM/identity-and-asset/approval/v3\0"));
            assert!(bytes.len() < 256);
            let mut changed = manifest.clone();
            changed.accounts[0].grants[0].grant.remaining_debit_budget += 1;
            assert_ne!(plan.domain(), changed.signing_domain().unwrap());
            let mut reversed = manifest;
            reversed.accounts.reverse();
            assert_eq!(plan.domain(), reversed.signing_domain().unwrap());
        }
    }

    #[test]
    fn paged_initialization_preserves_pins_and_rejects_mixed_or_tampered_material() -> Result<()> {
        let manifest = many_accounts(65);
        let material = UcaInitializationConfigV2 {
            issuance: None,
            #[cfg(all(test, feature = "genesis-pair-qualification"))]
            qualification_pair: None,
            version: 2,
            pages: vec![],
            identities: manifest.identities.clone(),
            accounts: manifest.accounts.clone(),
            approvals: vec![],
            expected_signing_domain: manifest.signing_domain()?,
            expected_initial_root: [7; 32],
            expected_final_commitment: [8; 32],
        };
        let directory = std::env::temp_dir().join(format!(
            "novovm-genesis-page-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let header = material.write_pages(&directory, 32)?;
        assert_eq!(header.pages.len(), 4);
        assert!(header.accounts.is_empty());
        let mut mixed = header.clone();
        mixed.accounts.push(manifest.accounts[0].clone());
        assert!(mixed
            .hydrate_pages_with_genesis(&directory, &mut manifest.genesis.clone())
            .is_err());
        let mut decoded = header;
        decoded.hydrate_pages_with_genesis(&directory, &mut manifest.genesis.clone())?;
        assert!(decoded.pages.is_empty());
        assert_eq!(decoded.accounts.len(), 65);
        assert_eq!(
            decoded.expected_signing_domain,
            material.expected_signing_domain
        );
        let reconstructed = UcaGenesisManifestV2 {
            treasury_controller: Vec::new(),
            genesis: manifest.genesis,
            identities: decoded.identities,
            accounts: decoded.accounts,
        };
        assert_eq!(
            reconstructed.signing_domain()?,
            material.expected_signing_domain
        );
        let mut altered = reconstructed;
        altered.accounts[0].grants[0].grant.max_debit_per_intent += 1;
        assert_ne!(altered.signing_domain()?, material.expected_signing_domain);
        Ok(())
    }

    #[test]
    fn allocated_accounts_page_out_of_header_and_round_trip_without_changing_domain() -> Result<()>
    {
        let mut manifest = many_accounts(65);
        let supply = crate::native_pipeline::business::fixed_supply::NOV_FIXED_SUPPLY_BASE_UNITS;
        manifest.genesis.allocations = manifest
            .accounts
            .iter()
            .enumerate()
            .map(|(index, account)| super::super::GenesisAllocation {
                account_hex: account
                    .asset_account
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
                amount: if index == 64 {
                    (supply - 64).to_string()
                } else {
                    "1".into()
                },
            })
            .collect();
        let domain = manifest.signing_domain()?;
        let directory = std::env::temp_dir().join(format!(
            "novovm-allocation-page-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let header = manifest.write_pages(&directory.join("manifest"), 32)?;
        assert!(header.genesis.allocations.is_empty());
        let header_file = directory.join("public-manifest.json");
        std::fs::write(&header_file, serde_json::to_vec(&header)?)?;
        let loaded = UcaGenesisManifestV2::read_file(&header_file)?;
        assert_eq!(loaded.genesis.allocations.len(), 65);
        assert_eq!(loaded.signing_domain()?, domain);
        let material = UcaInitializationConfigV2 {
            issuance: None,
            #[cfg(all(test, feature = "genesis-pair-qualification"))]
            qualification_pair: None,
            version: 2,
            identities: loaded.identities.clone(),
            accounts: loaded.accounts.clone(),
            approvals: vec![],
            pages: vec![],
            expected_signing_domain: domain,
            expected_initial_root: [7; 32],
            expected_final_commitment: [8; 32],
        };
        let mut genesis = loaded.genesis.clone();
        let mut material_header =
            material.write_pages_with_genesis(&mut genesis, &directory.join("startup"), 32)?;
        assert!(genesis.allocations.is_empty());
        let mut mixed = material_header.clone();
        assert!(mixed
            .hydrate_pages_with_genesis(&directory, &mut loaded.genesis.clone())
            .is_err());
        material_header.hydrate_pages_with_genesis(&directory, &mut genesis)?;
        assert_eq!(genesis.allocations.len(), 65);
        assert_eq!(material_header.expected_signing_domain, domain);
        let mut changed = UcaGenesisManifestV2 {
            treasury_controller: Vec::new(),
            genesis,
            identities: material_header.identities,
            accounts: material_header.accounts,
        };
        assert_eq!(changed.signing_domain()?, domain);
        changed.genesis.allocations[0].amount = "2".into();
        changed.genesis.allocations[64].amount = (supply - 65).to_string();
        assert_ne!(changed.signing_domain()?, domain);
        Ok(())
    }

    #[test]
    #[ignore = "requires trusted NOVOVM_AOEM_TEST_LIBRARY; genuine independent ML-DSA approvals above 32 accounts, not deployment"]
    fn actual_65_account_initialization_requires_independent_approvals() -> Result<()> {
        let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
            .context("explicit trusted AOEM library required")?;
        let runtime = AoemExecFacade::open(
            std::path::Path::new(&library),
            novovm_exec::AoemExecOpenOptions::default(),
        )?;
        let keygen = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let mut manifest = many_accounts(65);
        let mut keys = Vec::new();
        for identity in &mut manifest.identities {
            let key = keygen.generate_keypair()?;
            identity.identity_public_key = key.public_key.clone();
            keys.push((key.public_key, key.expanded_secret_key));
        }
        for (index, account) in manifest.accounts.iter_mut().enumerate() {
            // Approval and controller-record scaling only. H0 remains a two-note pair.
            account.asset_account.resize(32, 0);
            let management = keygen.generate_keypair()?;
            account.management_public_key = management.public_key.clone();
            keys.push((management.public_key, management.expanded_secret_key));
            if index == 0 {
                account.grants.clear();
            } else {
                account.grants[0].grant.account = account.asset_account.clone();
                let spending = keygen.generate_keypair()?;
                account.grants[0].grant.key_ref = spend_key_ref_v1(&spending.public_key)?;
                account.grants[0].spend_public_key = spending.public_key;
            }
        }
        let references = keys
            .iter()
            .map(|(public, secret)| (public.as_slice(), secret.as_slice()))
            .collect::<Vec<_>>();
        let approvals =
            crate::native_pipeline::service::config::test_asset_genesis::approve_manifest(
                &runtime,
                &manifest,
                &references,
            )?;
        let domain = manifest.signing_domain()?;
        use crate::native_pipeline::{
            business::uca_spend_state::{
                account_record_changes, read_account_authority_with, AssetAccountAuthorityV2,
            },
            state::tree::{empty_root, read_state_value, stage_state_update},
        };
        assert_eq!(
            manifest.verify_allocation_approvals(2, &runtime, domain, &approvals)?,
            domain
        );
        for index in 0..approvals.len() {
            let mut missing = approvals.clone();
            missing.remove(index);
            assert!(manifest
                .verify_allocation_approvals(2, &runtime, domain, &missing)
                .is_err());
        }
        struct InitialNodes<'a>(&'a BTreeMap<NodeHash, Vec<u8>>);
        impl crate::native_pipeline::state::tree::StateNodeReader for InitialNodes<'_> {
            fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
                Ok(self.0.get(hash).cloned())
            }
        }
        let chain = manifest.genesis.chain_id;
        let mut writes = Vec::new();
        for account in &manifest.accounts {
            let authority = AssetAccountAuthorityV2 {
                account: account.asset_account.clone(),
                asset: NATIVE_NOV_ASSET,
                active: true,
                current_spend_epoch: 1,
                management_key_ref: spend_key_ref_v1(&account.management_public_key)?,
                recovery_key_ref: None,
            };
            writes.extend(account_record_changes(chain, &domain, &authority)?);
        }
        let state = stage_state_update(&InitialNodes(&BTreeMap::new()), empty_root(), &writes)?;
        assert_ne!(state.root(), empty_root());
        assert!(state.nodes().len() > 65);
        let reader = InitialNodes(state.nodes());
        let read = |key: &[u8]| read_state_value(&reader, state.root(), key);
        assert!(manifest.accounts[0].grants.is_empty());
        for account in &manifest.accounts {
            let address =
                Account::try_from(account.asset_account.as_slice()).map_err(anyhow::Error::msg)?;
            let captured = read_account_authority_with(chain, &domain, &address, read)?;
            assert!(captured.active);
            assert_eq!(captured.current_spend_epoch, 1);
            assert_eq!(
                captured.management_key_ref,
                spend_key_ref_v1(&account.management_public_key)?
            );
            assert!(read(&balance_key(&address))?.is_none());
        }
        let mut forged = approvals.clone();
        forged[0].signature[0] ^= 1;
        assert!(manifest
            .verify_allocation_approvals(2, &runtime, domain, &forged)
            .is_err());
        let mut changed = manifest;
        changed.accounts[1].grants[0].grant.remaining_debit_budget += 1;
        assert!(changed
            .verify_allocation_approvals(2, &runtime, changed.signing_domain()?, &approvals)
            .is_err());
        Ok(())
    }
}
