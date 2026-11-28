//! Resolve the sequential allocator from the same authenticated parent as the business effect.
use super::*;
use crate::native_pipeline::{
    business::{uca_identity::IdentityAccessV1, uca_number::*},
    state::frontier::{CaptureStep, StateReadSeed},
};
use anyhow::Context;
use novovm_protocol::native_query::IdentityStatusV1;

fn access(key: Vec<u8>, may_put: bool) -> DeclaredAccess {
    DeclaredAccess {
        key,
        may_put,
        may_delete: false,
    }
}

fn allocator_declarations(intent: &UcaRegistrationIntentV1) -> Result<Vec<DeclaredAccess>> {
    Ok(vec![
        access(next_key(intent.chain_id, &intent.genesis)?, true),
        access(
            identity_number_key(intent.chain_id, &intent.genesis, intent.identity.as_str())?,
            true,
        ),
    ])
}

pub(super) fn selection_declarations(
    intent: &UcaRegistrationIntentV1,
    command: RegistrationCommand,
) -> Result<Vec<DeclaredAccess>> {
    let mut declarations = allocator_declarations(intent)?;
    if command == RegistrationCommand::ClaimNumber {
        declarations.extend_from_slice(
            IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?
                .declarations(),
        );
    }
    Ok(declarations)
}

fn legacy_names(number: u64) -> [String; 2] {
    [number.to_string(), format!("uca:{number}")]
}

fn legacy_header(intent: &UcaRegistrationIntentV1, name: &str) -> Result<Vec<u8>> {
    let mut key = identity_prefix(intent.chain_id, &intent.genesis, name)?;
    key.extend_from_slice(b"/len");
    Ok(key)
}

fn legacy_number(identity: &str) -> Result<Option<u64>> {
    let digits = identity.strip_prefix("uca:").unwrap_or(identity);
    if digits.len() != 12 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let number = digits.parse::<u64>()?;
    ensure!(
        (ORDINARY_UCA_NUMBER_MIN..=ORDINARY_UCA_NUMBER_MAX).contains(&number),
        "legacy number is outside the ordinary allocation class"
    );
    Ok(Some(number))
}

pub(crate) fn numbered_declarations(
    intent: &UcaRegistrationIntentV1,
    command: RegistrationCommand,
    number: u64,
) -> Result<Vec<DeclaredAccess>> {
    let prefix = identity_prefix(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
    let mut declarations =
        record_pages::declarations(&prefix, 8192, command == RegistrationCommand::Register)?;
    declarations.extend(allocator_declarations(intent)?);
    declarations.push(access(
        number_identity_key(intent.chain_id, &intent.genesis, number)?,
        true,
    ));
    for name in legacy_names(number) {
        if name != intent.identity.as_str() {
            declarations.push(access(legacy_header(intent, &name)?, false));
        }
    }
    Ok(declarations)
}

fn next_number(intent: &UcaRegistrationIntentV1, input: &OwnedBatchInput) -> Result<u64> {
    let Some(value) = input.read(&next_key(intent.chain_id, &intent.genesis)?)? else {
        return Ok(ORDINARY_UCA_NUMBER_MIN);
    };
    let number = u64::from_be_bytes(
        value
            .as_slice()
            .try_into()
            .context("noncanonical UCA allocator counter")?,
    );
    ensure!(
        (ORDINARY_UCA_NUMBER_MIN..=ORDINARY_UCA_NUMBER_MAX + 1).contains(&number),
        "invalid UCA allocator counter"
    );
    Ok(number)
}

fn available(
    intent: &UcaRegistrationIntentV1,
    input: &OwnedBatchInput,
    number: u64,
) -> Result<bool> {
    if input
        .read(&number_identity_key(
            intent.chain_id,
            &intent.genesis,
            number,
        )?)?
        .is_some()
    {
        return Ok(false);
    }
    for name in legacy_names(number) {
        if name != intent.identity.as_str() && input.read(&legacy_header(intent, &name)?)?.is_some()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn verify_claim_binding(proof: &VerifiedUcaRegistrationV1, input: &OwnedBatchInput) -> Result<()> {
    let intent = proof.intent();
    let context = input.plan().context();
    let owner = IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
    let account = owner
        .read(
            input.state_input(),
            context.parent_state_root,
            context.parent_height,
        )?
        .context("claim requires an existing UCA identity")?;
    ensure!(
        account.status == IdentityStatusV1::Active
            && account.primary_key_ref == intent.primary_key_ref
            && owner
                .original_binding(input.state_input(), true)?
                .public_key
                == proof.public_key(),
        "UCA number claim does not match the active original binding"
    );
    Ok(())
}

pub(super) fn numbered_changes(
    proof: &VerifiedUcaRegistrationV1,
    input: &OwnedBatchInput,
    number: u64,
) -> Result<Vec<StateChange>> {
    let context = input.plan().context();
    let intent = proof.intent();
    ensure!(
        supports_numbered_registration(context)
            && context.parent_state_root == input.state_input().parent_root()
            && context.chain_id == intent.chain_id
            && context.genesis_config_commitment == intent.genesis
            && context.height == proof.height(),
        "number capture outside authorization domain"
    );
    let mut changes = match proof.command() {
        RegistrationCommand::Register => {
            let access =
                IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
            if input.read(&access.declarations()[0].key)?.is_some()
                && access
                    .read(
                        input.state_input(),
                        context.parent_state_root,
                        context.parent_height,
                    )?
                    .is_some()
            {
                return Err(IdentityAlreadyRegistered.into());
            }
            register_identity(proof, input.state_input(), context)?
        }
        RegistrationCommand::ClaimNumber => {
            verify_claim_binding(proof, input)?;
            Vec::new()
        }
    };
    let forward = identity_number_key(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
    ensure!(
        input.read(&forward)?.is_none() && available(intent, input, number)?,
        "UCA number or identity already assigned"
    );
    let next = next_number(intent, input)?;
    let fixed = legacy_number(intent.identity.as_str())?;
    if let Some(old_number) = fixed {
        ensure!(
            old_number == number,
            "existing numeric UCA must retain its number"
        );
    } else {
        ensure!(number >= next, "UCA allocator cannot reuse numbers");
    }
    if fixed.is_none() || number == next {
        changes.push(StateChange::Put {
            key: next_key(intent.chain_id, &intent.genesis)?,
            value: (number + 1).to_be_bytes().to_vec(),
        });
    }
    changes.push(StateChange::Put {
        key: forward,
        value: number.to_be_bytes().to_vec(),
    });
    changes.push(StateChange::Put {
        key: number_identity_key(intent.chain_id, &intent.genesis, number)?,
        value: intent.identity.as_str().as_bytes().to_vec(),
    });
    Ok(changes)
}

enum Phase {
    Historical,
    Allocator,
    Candidate(u64),
}

/// Discovery and execution captures always use the identical pinned parent. A
/// candidate name chosen by a submitting client or a data-serving peer is never accepted.
pub(crate) struct RegistrationCapture {
    proof: VerifiedUcaRegistrationV1,
    context: BatchContext,
    capture: Option<BoundBatchCapture>,
    completed: Option<(OwnedBatchInput, Option<u64>)>,
    phase: Phase,
    plan_budget: PlanBudget,
    capture_budget: CaptureBudget,
    seed_hits: usize,
}

impl RegistrationCapture {
    pub(super) fn new(plan: RegistrationPlan, budget: CaptureBudget) -> Result<Self> {
        let context = *plan.plan.context();
        let phase = if supports_numbered_registration(&context) {
            Phase::Allocator
        } else {
            Phase::Historical
        };
        Ok(Self {
            proof: plan.proof,
            context,
            capture: Some(plan.plan.begin_capture(budget)?),
            completed: None,
            phase,
            plan_budget: plan.budget,
            capture_budget: budget,
            seed_hits: 0,
        })
    }

    pub(crate) fn context(&self) -> &BatchContext {
        &self.context
    }
    pub(crate) fn seed_hits(&self) -> usize {
        self.seed_hits
            + self
                .capture
                .as_ref()
                .map_or(0, BoundBatchCapture::seed_hits)
    }
    fn active(&mut self) -> Result<&mut BoundBatchCapture> {
        self.capture
            .as_mut()
            .context("registration capture already complete")
    }
    pub(crate) fn next_request(&mut self) -> Result<Option<Vec<NodeHash>>> {
        self.active()?.next_request()
    }
    pub(crate) fn accept(&mut self, values: Vec<Option<Vec<u8>>>) -> Result<()> {
        self.active()?.accept(values)
    }
    pub(crate) fn advance_with_seed(
        &mut self,
        steps: usize,
        seed: Option<&StateReadSeed>,
    ) -> Result<CaptureStep> {
        if self.completed.is_some() {
            return Ok(CaptureStep::Complete);
        }
        let step = self.active()?.advance_with_seed(steps, seed)?;
        if !matches!(step, CaptureStep::Complete) {
            return Ok(step);
        }
        let capture = self
            .capture
            .take()
            .context("registration capture missing")?;
        self.seed_hits += capture.seed_hits();
        let input = capture.finish()?;
        let intent = self.proof.intent();
        let next = match self.phase {
            Phase::Historical => {
                self.completed = Some((input, None));
                return Ok(CaptureStep::Complete);
            }
            Phase::Allocator => {
                if self.proof.command() == RegistrationCommand::ClaimNumber {
                    verify_claim_binding(&self.proof, &input)?;
                }
                if input
                    .read(&identity_number_key(
                        intent.chain_id,
                        &intent.genesis,
                        intent.identity.as_str(),
                    )?)?
                    .is_some()
                {
                    return Err(IdentityAlreadyRegistered.into());
                }
                legacy_number(intent.identity.as_str())?.unwrap_or(next_number(intent, &input)?)
            }
            Phase::Candidate(number) => {
                if available(intent, &input, number)? {
                    self.completed = Some((input, Some(number)));
                    return Ok(CaptureStep::Complete);
                }
                ensure!(
                    legacy_number(intent.identity.as_str())?.is_none(),
                    "legacy UCA number has a conflicting owner"
                );
                number + 1
            }
        };
        let declarations = numbered_declarations(intent, self.proof.command(), next)?;
        let raw = input.plan().canonical_transaction(0)?.into_owned();
        self.capture = Some(
            BatchPlan::new(self.context, vec![raw], declarations, self.plan_budget)?
                .begin_capture(self.capture_budget)?,
        );
        self.phase = Phase::Candidate(next);
        Ok(CaptureStep::More)
    }

    pub(crate) fn finish(self) -> Result<RegistrationInput> {
        let (input, number) = self
            .completed
            .context("registration capture is not complete")?;
        Ok(RegistrationInput {
            input,
            proof: self.proof,
            number,
        })
    }
}

#[cfg(test)]
mod tests;
