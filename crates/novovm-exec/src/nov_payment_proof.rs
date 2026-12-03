//! NOV payment verification through AOEM's existing computation wire.
use crate::{AoemExecFacade, AoemExecSession, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Context, Result};

mod wallet;
pub use wallet::{NovWalletInputPath, NovWalletPathBranch, NovWalletProofWitness};

const SEMANTIC: &[u8] = b"compute.zk.nov_payment_verify_v1";
const REQUEST_ID: &str = "novovm-nov-payment";
const MAX_TRANSCRIPT: usize = 1024 * 1024;

/// Circuit geometry from the authenticated execution profile.
pub struct NovPaymentVerificationGeometry<'a> {
    pub payer_bytes: u8,
    pub recipient_bytes: u8,
    pub input_path_depths: &'a [u16],
    pub outputs: u8,
    pub controller_depths: [u16; 2],
}

/// Evidence that the configured AOEM verifier accepted both public
/// digests. The fields are intentionally private and have no wire decoder.
pub struct VerifiedNovPayment {
    payment: [u8; 32],
    policy: [u8; 32],
}

impl VerifiedNovPayment {
    pub fn matches(&self, payment: &[u8; 32], policy: &[u8; 32]) -> bool {
        &self.payment == payment && &self.policy == policy
    }
}

pub struct NovPaymentProofSession {
    runtime: AoemExecSession,
    sequence: u64,
}

impl NovPaymentProofSession {
    pub fn new(facade: &AoemExecFacade) -> Result<Self> {
        Ok(Self {
            runtime: facade.create_session()?,
            sequence: 0,
        })
    }

    pub fn verify(
        &mut self,
        geometry: &NovPaymentVerificationGeometry<'_>,
        payment: [u8; 32],
        policy: [u8; 32],
        proof: &[u8],
    ) -> Result<VerifiedNovPayment> {
        ensure!(
            (1..=MAX_TRANSCRIPT).contains(&proof.len()),
            "NOV proof size"
        );
        let input_count = u8::try_from(geometry.input_path_depths.len())?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV proof sequence exhausted")?;
        let mut payload = Vec::with_capacity(88 + usize::from(input_count) * 2 + proof.len());
        payload.extend_from_slice(b"AONV0001");
        payload.extend_from_slice(&self.sequence.to_le_bytes());
        payload.extend_from_slice(&[
            geometry.payer_bytes,
            geometry.recipient_bytes,
            input_count,
            geometry.outputs,
        ]);
        for depth in geometry.controller_depths {
            payload.extend_from_slice(&depth.to_le_bytes());
        }
        payload.extend_from_slice(&payment);
        payload.extend_from_slice(&policy);
        for depth in geometry.input_path_depths {
            payload.extend_from_slice(&depth.to_le_bytes());
        }
        payload.extend_from_slice(proof);
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: 101,
            flags: 0,
            reserved: 0,
            key: SEMANTIC,
            value: &payload,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let result = self.runtime.execute_ops_wire_v1(&wire.finish().bytes)?;
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "AOEM rejected NOV payment verification"
        );
        let acknowledgement =
            self.runtime
                .handle
                .compute_result_take_v1(REQUEST_ID, self.sequence, 64)?;
        ensure!(
            acknowledgement == payload[24..88],
            "AOEM NOV proof digest binding differs"
        );
        Ok(VerifiedNovPayment { payment, policy })
    }
}
