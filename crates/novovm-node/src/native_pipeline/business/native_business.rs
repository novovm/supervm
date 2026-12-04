//! Representation dispatch inside the original bounded candidate lifecycle.
//! Each branch keeps its own typed compiler, state checks and output contract.
#![allow(
    clippy::large_enum_variant,
    reason = "Preserve the bounded asset lifecycle's inline layout without per-phase allocations"
)]
use super::{
    direct_nov_fee::DirectNovFeePolicy,
    nov_privacy::note_state::{BoundPrivateNovPaymentRules, PrivateNovBatchStatePlan},
    nov_transfer_batch as asset, uca_application as app, uca_registration as registration,
};
use crate::native_pipeline::{
    execution::plan::{BatchContext, BatchPlan, BoundBatchCapture, OwnedBatchInput, PlanBudget},
    ingress::batch::SignatureCheckedBatch,
    state::{
        frontier::{CaptureBudget, CaptureStep, StateReadSeed},
        tree::NodeHash,
    },
};
use anyhow::Result;
use std::sync::Arc;

pub(crate) enum Body {
    Asset(asset::NovTransferBody),
    Application(app::ApplicationGrantBodyV1),
}
impl Body {
    pub fn prepare(
        batch: SignatureCheckedBatch,
        policy: DirectNovFeePolicy,
        budget: PlanBudget,
    ) -> Result<Self> {
        asset::NovTransferBody::prepare(batch, policy, budget).map(Self::Asset)
    }
    pub fn prepare_asset_spend(
        signed: Vec<novovm_exec::uca_spend::SignatureCheckedAssetSpendV3>,
        policy: DirectNovFeePolicy,
        budget: PlanBudget,
    ) -> Result<Self> {
        asset::NovTransferBody::prepare_asset_spend(signed, policy, budget).map(Self::Asset)
    }
    pub fn prepare_asset_spend_from_uca(
        source: Arc<novovm_protocol::uca_spend_batch::AssetSpendBatchV3>,
        signed: Vec<novovm_exec::uca_spend::SignatureCheckedAssetSpendV3>,
        policy: DirectNovFeePolicy,
        budget: PlanBudget,
    ) -> Result<Self> {
        asset::NovTransferBody::prepare_asset_spend_from_uca(source, signed, policy, budget)
            .map(Self::Asset)
    }
    pub fn bind(self, context: BatchContext) -> Result<Plan> {
        match self {
            Self::Asset(body) => body.bind(context).map(Plan::Asset),
            Self::Application(body) => body.bind(context).map(Plan::Application),
        }
    }
}

pub(crate) struct PrivatePaymentVerification {
    pub rules: BoundPrivateNovPaymentRules,
    pub facade: Arc<novovm_exec::AoemExecFacade>,
    pub library_sha256: String,
}

pub(crate) struct PreparedPrivatePayment {
    pub payments: PrivateNovBatchStatePlan,
    pub verification: PrivatePaymentVerification,
}

pub(crate) enum Plan {
    PrivatePayment(BatchPlan, Box<PreparedPrivatePayment>),
    Asset(asset::NovTransferPlan),
    Application(app::ApplicationGrantPlanV1),
    Registration(registration::RegistrationPlan),
    OriginRegistration(registration::origin_batch::OriginPlan),
}
impl Plan {
    pub fn plan(&self) -> &BatchPlan {
        match self {
            Self::Asset(value) => value.plan(),
            Self::Application(value) => value.plan(),
            Self::Registration(value) => value.plan(),
            Self::OriginRegistration(value) => value.plan(),
            Self::PrivatePayment(plan, _) => plan,
        }
    }
    pub fn known_commitment(&self) -> Option<NodeHash> {
        let plan = self.plan();
        if matches!(self, Self::Registration(_))
            && registration::supports_numbered_registration(plan.context())
        {
            None
        } else {
            Some(plan.commitment())
        }
    }
    #[cfg(test)]
    pub fn commitment(&self) -> NodeHash {
        self.plan().commitment()
    }
    pub fn begin_capture(self, budget: CaptureBudget) -> Result<Capture> {
        match self {
            Self::Asset(value) => value.begin_capture(budget).map(Capture::Asset),
            Self::Application(value) => value.begin_capture(budget).map(Capture::Application),
            Self::Registration(value) => value.begin_capture(budget).map(Capture::Registration),
            Self::OriginRegistration(value) => {
                let (capture, rows) = value.begin_capture(budget)?;
                Ok(Capture::OriginRegistration(capture, rows))
            }
            Self::PrivatePayment(plan, payments) => Ok(Capture::PrivatePayment(
                plan.begin_capture(budget)?,
                payments,
            )),
        }
    }
}

pub(crate) enum Capture {
    PrivatePayment(BoundBatchCapture, Box<PreparedPrivatePayment>),
    Asset(asset::NovTransferCapture),
    Application(app::ApplicationGrantCaptureV1),
    Registration(registration::RegistrationCapture),
    OriginRegistration(BoundBatchCapture, registration::origin_batch::OriginRows),
}
impl Capture {
    pub fn context(&self) -> &BatchContext {
        match self {
            Self::Asset(value) => value.context(),
            Self::Application(value) => value.context(),
            Self::Registration(capture) => capture.context(),
            Self::OriginRegistration(capture, _) | Self::PrivatePayment(capture, _) => {
                capture.context()
            }
        }
    }
    pub fn seed_hits(&self) -> usize {
        match self {
            Self::Asset(value) => value.seed_hits(),
            Self::Application(value) => value.seed_hits(),
            Self::Registration(capture) => capture.seed_hits(),
            Self::OriginRegistration(capture, _) | Self::PrivatePayment(capture, _) => {
                capture.seed_hits()
            }
        }
    }
    pub fn advance_with_seed(
        &mut self,
        steps: usize,
        seed: Option<&StateReadSeed>,
    ) -> Result<CaptureStep> {
        match self {
            Self::Asset(value) => value.advance_with_seed(steps, seed),
            Self::Application(value) => value.advance_with_seed(steps, seed),
            Self::Registration(capture) => capture.advance_with_seed(steps, seed),
            Self::OriginRegistration(capture, _) | Self::PrivatePayment(capture, _) => {
                capture.advance_with_seed(steps, seed)
            }
        }
    }
    pub fn next_request(&mut self) -> Result<Option<Vec<NodeHash>>> {
        match self {
            Self::Asset(value) => value.next_request(),
            Self::Application(value) => value.next_request(),
            Self::Registration(capture) => capture.next_request(),
            Self::OriginRegistration(capture, _) | Self::PrivatePayment(capture, _) => {
                capture.next_request()
            }
        }
    }
    pub fn accept(&mut self, values: Vec<Option<Vec<u8>>>) -> Result<()> {
        match self {
            Self::Asset(value) => value.accept(values),
            Self::Application(value) => value.accept(values),
            Self::Registration(capture) => capture.accept(values),
            Self::OriginRegistration(capture, _) | Self::PrivatePayment(capture, _) => {
                capture.accept(values)
            }
        }
    }
    pub fn finish(self) -> Result<Captured> {
        match self {
            Self::Asset(value) => value.finish().map(Captured::Asset),
            Self::Application(value) => value.finish().map(Captured::Application),
            Self::Registration(capture) => capture.finish().map(Captured::Registration),
            Self::OriginRegistration(capture, rows) => {
                Ok(Captured::OriginRegistration(rows.finish(capture.finish()?)))
            }
            Self::PrivatePayment(capture, payments) => {
                Ok(Captured::PrivatePayment(capture.finish()?, payments))
            }
        }
    }
    #[cfg(test)]
    pub fn advance(&mut self, steps: usize) -> Result<CaptureStep> {
        self.advance_with_seed(steps, None)
    }
}

pub(crate) enum Captured {
    PrivatePayment(OwnedBatchInput, Box<PreparedPrivatePayment>),
    Asset(asset::NovCapturedInput),
    Application(app::ApplicationGrantInputV1),
    Registration(registration::RegistrationInput),
    OriginRegistration(registration::origin_batch::OriginInput),
}
impl Captured {
    pub fn plan(&self) -> &BatchPlan {
        match self {
            Self::Asset(value) => value.plan(),
            Self::Application(value) => value.plan(),
            Self::Registration(value) => value.plan(),
            Self::OriginRegistration(value) => value.plan(),
            Self::PrivatePayment(input, _) => input.plan(),
        }
    }
    pub fn is_asset(&self) -> bool {
        matches!(self, Self::Asset(_))
    }
    pub fn finalize_capture(self) -> Result<asset::NovTransferInput> {
        match self {
            Self::Asset(value) => value.finalize_capture(),
            Self::Application(_)
            | Self::Registration(_)
            | Self::OriginRegistration(_)
            | Self::PrivatePayment(..) => {
                anyhow::bail!("candidate is not an asset execution input")
            }
        }
    }
}
