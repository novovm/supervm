//! Read the original identity namespace at one captured published root.
//! This observes registered identity state, not app grants or spending rights.
use super::{
    record_pages,
    uca_state_domain::{domain, valid_id},
};
use crate::native_pipeline::state::{
    frontier::{DeclaredAccess, OwnedStateInput},
    tree::NodeHash,
};
use anyhow::{ensure, Context, Result};
use novovm_adapter_api::{
    uca_key_binding::derive_primary_key_ref_from_binding_v1,
    unified_account::{UcaAccount, UcaKeyAlgo, UcaKeyProofType, UcaStatus},
};
use novovm_protocol::native_query::{IdentityStatusV1, UcaIdentityViewV1};

pub(super) fn identity_prefix(chain: u64, genesis: &NodeHash, identity: &str) -> Result<Vec<u8>> {
    valid_id(identity)?;
    let mut prefix = domain(chain, genesis, b"/identity/")?;
    prefix.push(identity.len() as u8);
    prefix.extend_from_slice(identity.as_bytes());
    Ok(prefix)
}

pub(crate) struct IdentityAccessV1 {
    identity: String,
    prefix: Vec<u8>,
    declarations: Vec<DeclaredAccess>,
}

impl IdentityAccessV1 {
    /// Application authority currently has no published monotonic identity
    /// generation. Reject rotated bindings until that owner exists; timestamps
    /// and a repeated public key must not stand in for a generation counter.
    pub(super) fn read_original(
        &self,
        input: &OwnedStateInput,
        root: NodeHash,
        height: u64,
        native_registration: bool,
    ) -> Result<Option<UcaIdentityViewV1>> {
        self.read_checked(input, root, height, Some(native_registration))
    }

    pub(crate) fn registration_intent_digest(&self, input: &OwnedStateInput) -> Result<NodeHash> {
        let binding = self.original_binding(input, true)?;
        ensure!(
            binding.proof_type == UcaKeyProofType::NativeRegistrationV1,
            "UCA was not created by native registration"
        );
        Ok(binding.proof_payload.as_slice().try_into()?)
    }

    pub(crate) fn verify_registration_binding(
        &self,
        input: &OwnedStateInput,
        public_key: &[u8],
        intent_digest: NodeHash,
    ) -> Result<()> {
        let binding = self.original_binding(input, true)?;
        ensure!(
            binding.proof_type == UcaKeyProofType::NativeRegistrationV1
                && binding.public_key == public_key
                && binding.proof_payload.as_slice() == intent_digest,
            "certified identity does not match the signed registration intent"
        );
        Ok(())
    }

    pub(crate) fn verify_first_enrollment_binding(
        &self,
        input: &OwnedStateInput,
        public_key: &[u8],
        request_hash: NodeHash,
    ) -> Result<()> {
        let binding = self.original_binding(input, true)?;
        ensure!(
            binding.proof_type == UcaKeyProofType::NativeFirstEnrollmentV1
                && binding.public_key == public_key
                && binding.proof_payload.as_slice() == request_hash,
            "certified identity does not bind the exact first enrollment request"
        );
        Ok(())
    }

    pub(super) fn original_binding(
        &self,
        input: &OwnedStateInput,
        native_registration: bool,
    ) -> Result<novovm_adapter_api::unified_account::UcaPrimaryKeyBinding> {
        let bytes = record_pages::read_with(|key| input.read(key), &self.prefix, 8192)?;
        let record: UcaAccount = postcard::from_bytes(&bytes)?;
        Self::validate_original(record, native_registration)
    }

    fn validate_original(
        record: UcaAccount,
        native_registration: bool,
    ) -> Result<novovm_adapter_api::unified_account::UcaPrimaryKeyBinding> {
        let binding = record
            .primary_key_binding
            .context("identity binding missing")?;
        let original = match binding.proof_type {
            UcaKeyProofType::GenesisInitializationV1 => true,
            UcaKeyProofType::NativeRegistrationV1 | UcaKeyProofType::NativeFirstEnrollmentV1
                if native_registration =>
            {
                use std::fmt::Write;
                let mut name = String::from("uca:");
                for byte in &record.primary_key_ref {
                    write!(&mut name, "{byte:02x}")?;
                }
                record.uca_id == name
                    && binding.verified_at == record.created_at
                    && binding.proof_payload.iter().any(|byte| *byte != 0)
            }
            _ => false,
        };
        ensure!(
            original && binding.proof_payload.len() == 32,
            "UCA authority requires an original binding under the active rules"
        );
        Ok(binding)
    }
    pub(crate) fn new(chain: u64, genesis: &NodeHash, identity: &str) -> Result<Self> {
        let prefix = identity_prefix(chain, genesis, identity)?;
        let declarations = record_pages::declarations(&prefix, 8192, false)?;
        Ok(Self {
            identity: identity.into(),
            prefix,
            declarations,
        })
    }

    pub(crate) fn declarations(&self) -> &[DeclaredAccess] {
        &self.declarations
    }

    pub(super) fn prefix(&self) -> &[u8] {
        &self.prefix
    }

    pub(crate) fn read(
        &self,
        input: &OwnedStateInput,
        root: NodeHash,
        height: u64,
    ) -> Result<Option<UcaIdentityViewV1>> {
        self.read_checked(input, root, height, None)
    }

    fn read_checked(
        &self,
        input: &OwnedStateInput,
        root: NodeHash,
        height: u64,
        original_policy: Option<bool>,
    ) -> Result<Option<UcaIdentityViewV1>> {
        ensure!(
            root != [0; 32] && input.parent_root() == root,
            "identity parent mismatch"
        );
        let keys: Vec<_> = self.declarations.iter().map(|d| d.key.clone()).collect();
        let values = input.read_many(&keys)?;
        // Absence requires the entire declared range; an orphan page is corruption.
        if values[0].is_none() {
            ensure!(
                values.iter().all(Option::is_none),
                "orphan identity record page"
            );
            return Ok(None);
        }
        let bytes = record_pages::decode_pages(&keys, values, &self.prefix, 8192)?;
        let (record, tail): (UcaAccount, _) = postcard::take_from_bytes(&bytes)?;
        ensure!(
            tail.is_empty() && postcard::to_allocvec(&record)? == bytes,
            "noncanonical identity record"
        );
        let binding = record
            .primary_key_binding
            .as_ref()
            .context("identity binding missing")?;
        ensure!(
            record.uca_id == self.identity
                && record.updated_at >= record.created_at
                && binding.key_algo == UcaKeyAlgo::Mldsa65
                && binding.public_key.len() == novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES,
            "identity binding or algorithm mismatch"
        );
        let reference =
            derive_primary_key_ref_from_binding_v1(binding.key_algo, &binding.public_key);
        ensure!(
            record.primary_key_ref == reference,
            "identity key reference mismatch"
        );
        let view = UcaIdentityViewV1 {
            state_root: root,
            height,
            primary_key_ref: reference.as_slice().try_into()?,
            status: match record.status {
                UcaStatus::Active => IdentityStatusV1::Active,
                UcaStatus::Suspended => IdentityStatusV1::Suspended,
                UcaStatus::Recovering => IdentityStatusV1::Recovering,
                UcaStatus::Revoked => IdentityStatusV1::Revoked,
            },
            created_at_ms: record.created_at,
            updated_at_ms: record.updated_at,
        };
        if let Some(native) = original_policy {
            Self::validate_original(record, native)?;
        }
        Ok(Some(view))
    }
}

#[cfg(test)]
mod tests;
