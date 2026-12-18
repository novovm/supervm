//! Application grant transitions over the original immutable native state tree.
//! The native admission/journal owner must establish the parent and commit these
//! effects atomically. This component is not an ingress, login or asset grant.
use super::record_pages;
use crate::native_pipeline::state::{
    frontier::{DeclaredAccess, OwnedStateInput},
    tree::{NodeHash, StateChange},
};
use anyhow::{ensure, Context, Result};
use novovm_exec::uca_application::CheckedApplicationGrantV1;
#[cfg(test)]
use novovm_protocol::native_query::{ApplicationGrantStateV1, IdentityStatusV1};
use novovm_protocol::uca_application::{
    application_grant_allows_height, ApplicationGrantActionV1, ApplicationGrantIntentV1,
};

mod batch;
pub(crate) mod phone_recovery;
pub(crate) use batch::{application_command_id, GrantResources};
pub use batch::{
    application_effect_contract_v1, application_program_id_v1, application_receipt_codec_v1,
    ApplicationGrantBodyV1, ApplicationGrantCaptureV1, ApplicationGrantInputV1,
    ApplicationGrantPlanV1, ExecutedApplicationGrantBatchV1, APPLICATION_SEMANTIC_VERSION_V1,
};

pub(crate) mod state;
pub use state::{ApplicationGrantAccessV1, ApplicationGrantObservationV1};
use state::{GrantRecordV1, GRANT_BYTES};

impl ApplicationGrantAccessV1 {
    pub(super) fn first_enrollment_declarations(&self) -> &[DeclaredAccess] {
        self.grant_declarations()
    }

    pub(super) fn stage_first_enrollment_grant(
        &self,
        input: &OwnedStateInput,
        intent: &ApplicationGrantIntentV1,
    ) -> Result<Vec<StateChange>> {
        let keys = self
            .grant_declarations()
            .iter()
            .map(|entry| entry.key.clone())
            .collect::<Vec<_>>();
        ensure!(
            input.read_many(&keys)?.iter().all(Option::is_none),
            "first enrollment grant pages already exist"
        );
        self.initial_grant_changes(intent)
    }

    pub(super) fn initial_grant_changes(
        &self,
        intent: &ApplicationGrantIntentV1,
    ) -> Result<Vec<StateChange>> {
        let record = self.first_enrollment_record(intent)?;
        record_pages::record_changes(&self.prefix, &postcard::to_allocvec(&record)?, GRANT_BYTES)
    }

    pub(crate) fn verify_first_enrollment_grant(
        &self,
        input: &OwnedStateInput,
        intent: &ApplicationGrantIntentV1,
        height: u64,
    ) -> Result<()> {
        let observed = self.read_under_rules(input, input.parent_root(), height, true)?;
        observed.check_at_root(input.parent_root(), height, 1)?;
        ensure!(
            observed.record == Some(self.first_enrollment_record(intent)?),
            "certified first device grant does not bind the signed enrollment"
        );
        Ok(())
    }

    fn first_enrollment_record(&self, intent: &ApplicationGrantIntentV1) -> Result<GrantRecordV1> {
        ensure!(
            intent.selector == self.selector,
            "first enrollment grant selector mismatch"
        );
        let ApplicationGrantActionV1::Authorize {
            not_before_height,
            expires_at_height,
        } = intent.action
        else {
            anyhow::bail!("first enrollment requires initial authorization");
        };
        Ok(GrantRecordV1 {
            grant_id: self.selector.grant_id()?,
            issuer_key_ref: intent.issuer_key_ref,
            revision: 1,
            revoked: false,
            not_before_height,
            expires_at_height,
        })
    }

    /// Compiles effects only. Never publish without the original admission,
    /// immutable-parent and atomic-commit owners, or reuse after the parent changes.
    #[cfg(test)]
    pub fn transition(
        &self,
        state: &ApplicationGrantObservationV1,
        checked: &CheckedApplicationGrantV1,
        parent_root: NodeHash,
        execution_height: u64,
    ) -> Result<Vec<StateChange>> {
        let record =
            self.transition_record(state, checked.intent(), parent_root, execution_height)?;
        record_pages::record_changes(&self.prefix, &postcard::to_allocvec(&record)?, GRANT_BYTES)
    }

    pub(crate) fn preflight(
        &self,
        state: &OwnedStateInput,
        checked: &CheckedApplicationGrantV1,
        parent_root: NodeHash,
        parent_height: u64,
        native_registration: bool,
    ) -> Result<()> {
        let height = parent_height
            .checked_add(1)
            .context("application height exhausted")?;
        for row in self.execution_rows(
            state,
            checked,
            (parent_root, parent_height),
            height,
            native_registration,
            state::GrantIdSource::Declaration,
        )? {
            row.check_admission()?;
        }
        Ok(())
    }

    fn execution_rows(
        &self,
        state: &OwnedStateInput,
        checked: &CheckedApplicationGrantV1,
        (parent_root, parent_height): (NodeHash, u64),
        execution_height: u64,
        native_registration: bool,
        source: state::GrantIdSource<'_>,
    ) -> Result<Vec<GrantRow>> {
        let intent = checked.intent();
        ensure!(
            self.selector == intent.selector,
            "application grant selector mismatch"
        );
        let replacing = intent.action.is_device_replacement();
        intent
            .state_effects()
            .map(|effect| {
                let access = Self::project(effect.selector.clone(), source)?;
                let previous = access.read_under_rules(
                    state,
                    parent_root,
                    parent_height,
                    native_registration,
                )?;
                if intent.action.is_phone_replacement()
                    && matches!(effect.action, ApplicationGrantActionV1::Revoke)
                {
                    previous.check_at_root(parent_root, parent_height, effect.expected_revision)?;
                }
                let mut row =
                    access.execution_row(&previous, &effect, parent_root, execution_height)?;
                if replacing && !row.record.revoked {
                    row.action = 2;
                }
                Ok(row)
            })
            .collect()
    }

    #[cfg(test)]
    fn transition_record(
        &self,
        state: &ApplicationGrantObservationV1,
        intent: &ApplicationGrantIntentV1,
        parent_root: NodeHash,
        execution_height: u64,
    ) -> Result<GrantRecordV1> {
        let mut row = Self::new(self.selector.clone())?.execution_row(
            state,
            intent,
            parent_root,
            execution_height,
        )?;
        row.check_admission()?;
        if row.record.revoked {
            row.record.not_before_height = row.previous.0;
            row.record.expires_at_height = row.previous.1;
        }
        row.record.revision = row.input[1]
            .checked_add(1)
            .context("application revision overflow")?;
        Ok(row.record)
    }

    fn execution_row(
        self,
        state: &ApplicationGrantObservationV1,
        intent: &ApplicationGrantIntentV1,
        parent_root: NodeHash,
        execution_height: u64,
    ) -> Result<GrantRow> {
        ensure!(
            intent.selector == self.selector && state.selector == self.selector,
            "application grant selector mismatch"
        );
        let identity = state.current_identity(parent_root)?;
        ensure!(
            identity.primary_key_ref == intent.issuer_key_ref,
            "application issuer is not current UCA owner"
        );
        ensure!(
            intent.issuer_key_ref != self.selector.device,
            "UCA root must not be an application device key"
        );
        let (not_before_height, expires_at_height, revoked) = match intent.action {
            ApplicationGrantActionV1::Authorize {
                not_before_height,
                expires_at_height,
            } => (not_before_height, expires_at_height, false),
            ApplicationGrantActionV1::Revoke => {
                ensure!(
                    state.record.is_some(),
                    "cannot revoke missing application grant"
                );
                (0, 0, true)
            }
            ApplicationGrantActionV1::ReplaceDevice { .. }
            | ApplicationGrantActionV1::ReplacePhoneDevice { .. } => {
                anyhow::bail!("device replacement requires atomic application batch execution")
            }
        };
        Ok(GrantRow {
            action: u64::from(revoked),
            previous: state
                .record
                .as_ref()
                .map(|r| (r.not_before_height, r.expires_at_height, r.revoked))
                .unwrap_or_default(),
            input: [
                intent.expected_revision,
                state.revision(),
                intent.valid_from_height,
                execution_height,
                intent.valid_until_height,
                if revoked { 0 } else { expires_at_height },
            ],
            record: GrantRecordV1 {
                grant_id: self.grant_id,
                issuer_key_ref: intent.issuer_key_ref,
                revision: 0,
                revoked,
                not_before_height,
                expires_at_height,
            },
            access: self,
        })
    }
}

// A protocol projection, never a publishable record. Only AOEM fills revision.
struct GrantRow {
    action: u64,
    previous: (u64, u64, bool),
    input: [u64; 6],
    record: GrantRecordV1,
    access: ApplicationGrantAccessV1,
}

impl GrantRow {
    // Early pool rejection only. Execution independently checks all predicates.
    fn check_admission(&self) -> Result<()> {
        let [expected, previous, start, height, end, expiry] = self.input;
        ensure!(
            self.action != 2 || self.record.not_before_height <= height,
            "replacement device must be active at execution height"
        );
        ensure!(
            self.action != 1 || !self.previous.2,
            "application grant already revoked"
        );
        ensure!(
            start <= height && height < end,
            "application command expired or not yet valid"
        );
        ensure!(expected == previous, "application grant revision mismatch");
        ensure!(
            application_grant_allows_height(expiry, height),
            "application grant already expired"
        );
        ensure!(previous != u64::MAX, "application revision overflow");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
