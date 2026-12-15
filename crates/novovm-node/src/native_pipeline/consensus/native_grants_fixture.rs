//! Signed UCA application commands for the native lifecycle fixtures.
use super::*;
pub(in crate::native_pipeline::consensus::tests) fn config(path: &Path) -> Result<PipelineConfig> {
    let mut c = pipeline_config(path)?;
    c.authentication.transaction_bytes = 8192;
    c.plan.transaction_bytes = 8192;
    c.authentication.body_bytes = 65536;
    c.plan.body_bytes = 65536;
    Ok(c)
}

pub(super) struct Grants {
    pub fixture: Fixture,
    pub limits: transport::DecodeLimits,
    pub context: BatchContext,
    pub batches: Vec<Vec<Vec<u8>>>,
}

pub(in crate::native_pipeline::consensus::tests) struct Inputs {
    initial: crate::native_pipeline::state::tree::StagedStateUpdate,
    pub(super) limits: transport::DecodeLimits,
    pub context: BatchContext,
    pub batches: Vec<Vec<Vec<u8>>>,
}

impl Inputs {
    pub fn install(&self, path: &Path) -> Result<Hash> {
        fs::create_dir_all(path)?;
        let store = CandidateStore::open(store_config(path)?, OpenMode::CreateNew)?;
        store.install_unpublished_state(&self.initial)?;
        Ok(self.initial.root())
    }
}
pub(in crate::native_pipeline::consensus::tests) fn inputs(
    heights: u64,
    width: u8,
) -> Result<Inputs> {
    use crate::native_pipeline::business::{
        uca_application::*, uca_spend_state::identity_record_changes,
    };
    use novovm_adapter_api::{
        uca_key_binding::derive_primary_key_ref_from_binding_v1,
        unified_account::{
            UcaAccount, UcaKeyAlgo, UcaKeyProofType, UcaPrimaryKeyBinding, UcaStatus,
        },
    };
    use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade, AoemExecOpenOptions};
    use novovm_protocol::{
        native_query::UcaIdentityIdV1,
        uca_application::{
            ApplicationGrantActionV1, ApplicationGrantIntentV1, ApplicationGrantSelectorV1,
        },
    };
    let limits = transport::DecodeLimits {
        transaction_bytes: 8192,
        body_bytes: 65536,
        message_bytes: 128 * 1024,
        ..codec()
    };
    let facade = AoemExecFacade::open(&library()?, AoemExecOpenOptions::default())?;
    let key = facade
        .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
        .generate_keypair()?;

    let identity = UcaAccount {
        uca_id: "uca:alice".into(),
        primary_key_ref: derive_primary_key_ref_from_binding_v1(
            UcaKeyAlgo::Mldsa65,
            &key.public_key,
        ),
        primary_key_binding: Some(UcaPrimaryKeyBinding {
            key_algo: UcaKeyAlgo::Mldsa65,
            public_key: key.public_key.clone(),
            proof_type: UcaKeyProofType::GenesisInitializationV1,
            proof_payload: vec![5; 32],
            verified_at: 0,
        }),
        status: UcaStatus::Active,
        created_at: 0,
        updated_at: 0,
    };
    let initial = stage_state_update(
        &Memory::default(),
        empty_root(),
        &identity_record_changes(CHAIN, &GENESIS, &identity)?,
    )?;

    let mut batches = Vec::new();
    for revision in 0..heights {
        let mut batch = Vec::new();
        for device in 0..width {
            let signed = facade.application_grant_signer_v1()?.sign(
                ApplicationGrantIntentV1 {
                    selector: ApplicationGrantSelectorV1 {
                        chain_id: CHAIN,
                        genesis: GENESIS,
                        identity: UcaIdentityIdV1::new("uca:alice").map_err(anyhow::Error::msg)?,
                        application: [2; 32],
                        service: [3; 32],
                        device: [4 + device; 32],
                    },
                    issuer_key_ref: identity.primary_key_ref.as_slice().try_into()?,
                    expected_revision: revision,
                    valid_from_height: 1,
                    valid_until_height: 20,
                    action: ApplicationGrantActionV1::Authorize {
                        not_before_height: 1,
                        expires_at_height: 100,
                    },
                },
                &key.public_key,
                &key.expanded_secret_key,
            )?;
            batch.push(signed.encode()?);
        }
        batches.push(batch);
    }
    let mut context = batch_context(initial.root());
    context.business_program = application_program_id_v1();
    context.semantic_version = APPLICATION_SEMANTIC_VERSION_V1;
    context.effect_contract = application_effect_contract_v1(&policy())?;
    context.receipt_codec = application_receipt_codec_v1();
    Ok(Inputs {
        initial,
        limits,
        context,
        batches,
    })
}
pub(super) fn grants(backend: ExecutionBackend, heights: u64, width: u8) -> Result<Grants> {
    let input = inputs(heights, width)?;
    let fixture = fixture_with(backend, input.limits, |path| input.install(path), config)?;
    Ok(Grants {
        fixture,
        limits: input.limits,
        context: input.context,
        batches: input.batches,
    })
}
