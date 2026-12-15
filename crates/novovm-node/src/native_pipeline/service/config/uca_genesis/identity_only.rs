use super::*;
use crate::native_pipeline::business::uca_spend_state::identity_record_changes;
use crate::native_pipeline::state::tree::{empty_root, stage_state_update, StateNodeReader};
use novovm_adapter_api::unified_account::{
    UcaAccount, UcaKeyProofType, UcaPrimaryKeyBinding, UcaStatus,
};

struct Empty;
impl StateNodeReader for Empty {
    fn read_node(&self, _: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

impl UcaGenesisManifestV2 {
    /// Material for the isolated, non-economic profile only. No issuance,
    /// founder privileges, device grants, or validator signing authority.
    pub fn verify_identity_only(
        &self,
        runtime: &AoemExecFacade,
        expected_domain: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
    ) -> Result<VerifiedUcaGenesisV2> {
        ensure!(
            self.genesis.identity_only(),
            "incorrect qualification protocol"
        );
        let signing_domain =
            self.verify_allocation_approvals(3, runtime, expected_domain, approvals)?;
        let [id] = self.identities.as_slice() else {
            anyhow::bail!("single identity required")
        };
        let key = &id.identity_public_key;
        let reference = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, key);
        ensure!(
            id.uca_id == registration_identity_from_key_ref(&reference)
                && self
                    .genesis
                    .validators
                    .iter()
                    .all(|v| v.transport_public_key != *key),
            "identity must be independently derived and purpose-separated"
        );
        let proof = verified_initialization_commitment(&self.canonical_bytes_for_version(3)?, key);
        let identity = UcaAccount {
            uca_id: id.uca_id.clone(),
            primary_key_ref: reference,
            primary_key_binding: Some(UcaPrimaryKeyBinding {
                key_algo: UcaKeyAlgo::Mldsa65,
                public_key: key.clone(),
                proof_type: UcaKeyProofType::GenesisInitializationV1,
                proof_payload: proof.to_vec(),
                verified_at: 0,
            }),
            status: UcaStatus::Active,
            created_at: 0,
            updated_at: 0,
        };
        let writes = identity_record_changes(self.genesis.chain_id, &signing_domain, &identity)?;
        let state = stage_state_update(&Empty, empty_root(), &writes)?;
        let mut hash = Sha256::new();
        hash.update(b"NOVOVM/qualification/identity-root/v1\0");
        hash.update(signing_domain);
        hash.update(state.root());
        Ok(VerifiedUcaGenesisV2 {
            signing_domain,
            final_commitment: hash.finalize().into(),
            state,
        })
    }
}
