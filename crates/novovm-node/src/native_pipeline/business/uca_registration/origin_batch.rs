//! One captured parent and ordered receipts for a batch of registration origins.
use super::*;
use crate::native_pipeline::business::{
    uca_identity::IdentityAccessV1,
    uca_number::{identity_number_key, identity_origin_key, origin_identity_key},
    uca_registration_origin::{verify_origin_claim, RegistrationOriginTrust, VerifiedOriginClaim},
};
use anyhow::Context;
use novovm_protocol::uca_registration::{is_origin_claim, MAX_ORIGIN_CLAIM_BYTES};
use novovm_protocol::{native_query::IdentityStatusV1, uca_number::UcaOriginV1};
use std::collections::BTreeSet;

/// 33 original identity pages, one old-number guard and two origin keys.
pub(crate) const ORIGIN_REGISTRATION_ROW_KEYS: usize = 36;

pub(crate) struct OriginPlan {
    plan: BatchPlan,
    rows: OriginRows,
}
pub(crate) struct OriginRows(Vec<AuthorizedRow>);
struct AuthorizedRow {
    proof: VerifiedUcaRegistrationV1,
    origin: UcaOriginV1,
    claim: Option<VerifiedOriginClaim>,
}
pub(crate) struct OriginInput {
    input: OwnedBatchInput,
    rows: OriginRows,
}

impl OriginPlan {
    pub(crate) fn prepare(
        raws: Vec<Vec<u8>>,
        context: BatchContext,
        policy: &super::super::direct_nov_fee::DirectNovFeePolicy,
        budget: PlanBudget,
        owner: &AoemExecFacade,
        trust: Option<&RegistrationOriginTrust>,
    ) -> Result<Self> {
        ensure!(
            supports_origin_registration(&context) && matches_profile(&context, policy)?,
            "origin registration business contract mismatch"
        );
        ensure!(
            !raws.is_empty()
                && raws.len() <= budget.transactions
                && raws.len() <= budget.access_keys / ORIGIN_REGISTRATION_ROW_KEYS,
            "registration row count exceeds plan resources"
        );
        let mut size = 0usize;
        let mut approved_max_bytes = budget.transaction_bytes;
        for raw in &raws {
            size = size
                .checked_add(raw.len())
                .context("registration body overflow")?;
            ensure!(
                (raw.len() <= budget.transaction_bytes
                    || (is_origin_claim(raw) && raw.len() <= MAX_ORIGIN_CLAIM_BYTES))
                    && size <= budget.body_bytes,
                "registration body exceeds budget"
            );
            approved_max_bytes = approved_max_bytes.max(raw.len());
        }
        let mut rows = Vec::with_capacity(raws.len());
        let mut access = Vec::with_capacity(raws.len() * ORIGIN_REGISTRATION_ROW_KEYS);
        let mut unique = UniqueOrigins::default();
        let commands = raws
            .iter()
            .map(|raw| {
                let (signed, command) = SignedUcaRegistrationV1::decode_command(raw)?;
                ensure!(
                    command != RegistrationCommand::ClaimNumber,
                    "sequential number claims are not active under V8"
                );
                Ok((signed, command))
            })
            .collect::<Result<Vec<_>>>()?;
        let authorized = owner.verify_registration_batch(
            commands,
            context.chain_id,
            context.genesis_config_commitment,
            context.height,
        )?;
        for (index, proof) in authorized.into_iter().enumerate() {
            let command = proof.command();
            let claim = match command {
                RegistrationCommand::Register => None,
                RegistrationCommand::ClaimOrigin => {
                    let verified = verify_origin_claim(&proof, &context, trust)?;
                    ensure!(
                        verified.origin.height <= context.parent_height,
                        "origin must precede claim block"
                    );
                    Some(verified)
                }
                RegistrationCommand::ClaimNumber => unreachable!(),
            };
            let origin = match &claim {
                Some(claim) => claim.origin,
                None => UcaOriginV1 {
                    height: context.height,
                    index: u32::try_from(index)?,
                },
            };
            unique.insert(proof.intent(), origin)?;
            access.extend(row_declarations(proof.intent(), command, origin)?);
            rows.push(AuthorizedRow {
                proof,
                origin,
                claim,
            });
        }
        let plan = BatchPlan::new(
            context,
            raws,
            access,
            PlanBudget {
                transaction_bytes: approved_max_bytes,
                ..budget
            },
        )?;
        Ok(Self {
            plan,
            rows: OriginRows(rows),
        })
    }
    pub(crate) fn plan(&self) -> &BatchPlan {
        &self.plan
    }
    pub(crate) fn begin_capture(
        self,
        budget: CaptureBudget,
    ) -> Result<(BoundBatchCapture, OriginRows)> {
        Ok((self.plan.begin_capture(budget)?, self.rows))
    }
}

impl OriginRows {
    pub(crate) fn finish(self, input: OwnedBatchInput) -> OriginInput {
        OriginInput { input, rows: self }
    }
}

#[derive(Default)]
pub(crate) struct UniqueOrigins {
    identities: BTreeSet<String>,
    positions: BTreeSet<[u8; 12]>,
}
impl UniqueOrigins {
    pub(crate) fn insert(
        &mut self,
        intent: &UcaRegistrationIntentV1,
        origin: UcaOriginV1,
    ) -> Result<()> {
        ensure!(
            self.identities.insert(intent.identity.as_str().to_owned())
                && self.positions.insert(origin.to_bytes()),
            "registration batch repeats an identity or an origin"
        );
        Ok(())
    }
}

pub(crate) fn row_declarations(
    intent: &UcaRegistrationIntentV1,
    command: RegistrationCommand,
    origin: UcaOriginV1,
) -> Result<Vec<DeclaredAccess>> {
    ensure!(
        command != RegistrationCommand::ClaimNumber,
        "sequential number claim in origin batch"
    );
    let id = intent.identity.as_str();
    let mut access = record_pages::declarations(
        &identity_prefix(intent.chain_id, &intent.genesis, id)?,
        8192,
        command == RegistrationCommand::Register,
    )?;
    access.push(DeclaredAccess {
        key: identity_number_key(intent.chain_id, &intent.genesis, id)?,
        may_put: false,
        may_delete: false,
    });
    access.push(DeclaredAccess {
        key: identity_origin_key(intent.chain_id, &intent.genesis, id)?,
        may_put: true,
        may_delete: false,
    });
    access.push(DeclaredAccess {
        key: origin_identity_key(intent.chain_id, &intent.genesis, origin)?,
        may_put: true,
        may_delete: false,
    });
    Ok(access)
}

pub(crate) fn receipt(digest: NodeHash, origin: UcaOriginV1) -> Vec<u8> {
    let mut receipt = Vec::with_capacity(49);
    receipt.extend_from_slice(b"NUIE\x03");
    receipt.extend_from_slice(&digest);
    receipt.extend_from_slice(&origin.to_bytes());
    receipt
}

impl OriginInput {
    pub(crate) fn plan(&self) -> &BatchPlan {
        self.input.plan()
    }
    pub(crate) fn execute(self) -> Result<ExecutedRegistration> {
        let context = self.input.plan().context();
        ensure!(
            context.parent_state_root == self.input.state_input().parent_root()
                && supports_origin_registration(context),
            "origin capture domain mismatch"
        );
        let mut changes = Vec::new();
        let mut receipts = Vec::with_capacity(self.rows.0.len());
        for row in self.rows.0 {
            let intent = row.proof.intent();
            let id = intent.identity.as_str();
            let forward = identity_origin_key(intent.chain_id, &intent.genesis, id)?;
            let reverse = origin_identity_key(intent.chain_id, &intent.genesis, row.origin)?;
            if let Some(claim) = &row.claim {
                verify_original_binding(&self.input, &row.proof, claim)?;
            }
            if self
                .input
                .read(&identity_number_key(intent.chain_id, &intent.genesis, id)?)?
                .is_some()
                || self.input.read(&forward)?.is_some()
            {
                return Err(IdentityAlreadyRegistered.into());
            }
            ensure!(
                self.input.read(&reverse)?.is_none(),
                "UCA origin already assigned to an identity"
            );
            if row.claim.is_none() {
                changes.extend(register_identity(
                    &row.proof,
                    self.input.state_input(),
                    context,
                )?);
            }
            changes.push(StateChange::Put {
                key: forward,
                value: row.origin.to_bytes().to_vec(),
            });
            changes.push(StateChange::Put {
                key: reverse,
                value: id.as_bytes().to_vec(),
            });
            receipts.push(receipt(row.proof.proof_id(), row.origin));
        }
        Ok(ExecutedRegistration {
            effects: self.input.stage(&changes)?,
            receipts,
        })
    }
}

fn verify_original_binding(
    input: &OwnedBatchInput,
    proof: &VerifiedUcaRegistrationV1,
    claim: &VerifiedOriginClaim,
) -> Result<()> {
    let intent = proof.intent();
    let context = input.plan().context();
    let access = IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
    let identity = access
        .read(
            input.state_input(),
            context.parent_state_root,
            context.parent_height,
        )?
        .context("origin claim requires an existing identity")?;
    let binding = access.original_binding(input.state_input(), true)?;
    ensure!(
        identity.status == IdentityStatusV1::Active
            && identity.primary_key_ref == intent.primary_key_ref
            && binding.public_key == proof.public_key(),
        "origin claim does not match active original identity owner"
    );
    match claim.registration_digest {
        Some(digest) => ensure!(
            binding.proof_type == UcaKeyProofType::NativeRegistrationV1
                && binding.proof_payload.as_slice() == digest,
            "origin evidence differs from original registration"
        ),
        None => ensure!(
            binding.proof_type == UcaKeyProofType::GenesisInitializationV1
                && claim.origin.height == 0
                && binding.proof_payload.as_slice() == crate::native_pipeline::service::config::uca_genesis::verified_initialization_commitment(&intent.genesis, proof.public_key()),
            "origin evidence differs from original genesis binding"
        ),
    }
    Ok(())
}
