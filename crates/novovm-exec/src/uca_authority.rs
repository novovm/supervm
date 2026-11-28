//! UCA proof requests and single-use results on AOEM's unified execution interface.
use crate::{AoemExecFacade, AoemExecSession, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Context, Result};
use serde_json::Value;

const REQUEST_ID: &str = "novovm-uca-authority";
pub const RECEIPT_MAGIC: &[u8; 8] = b"AUCAZK01";
pub const MAX_RECEIPT_BYTES: usize = 4 * 1024 * 1024;

pub struct UcaProofSession {
    runtime: AoemExecSession,
    sequence: u64,
}

impl UcaProofSession {
    pub fn new(facade: &AoemExecFacade) -> Result<Self> {
        Ok(Self {
            runtime: facade.create_session()?,
            sequence: 0,
        })
    }

    pub fn prove(&mut self, review: &Value, input: &Value) -> Result<Vec<u8>> {
        let receipt = self.submit(1, review, &serde_json::to_vec(input)?, MAX_RECEIPT_BYTES)?;
        ensure!(
            receipt.starts_with(RECEIPT_MAGIC),
            "invalid AOEM UCA receipt format"
        );
        Ok(receipt)
    }

    pub fn verify(&mut self, review: &Value, receipt: &[u8]) -> Result<()> {
        ensure!(
            receipt.len() <= MAX_RECEIPT_BYTES && receipt.starts_with(RECEIPT_MAGIC),
            "invalid AOEM UCA receipt format"
        );
        ensure!(
            self.submit(2, review, receipt, 1)? == [1],
            "invalid AOEM UCA verification result"
        );
        Ok(())
    }

    fn submit(
        &mut self,
        command: u32,
        review: &Value,
        body: &[u8],
        result_limit: usize,
    ) -> Result<Vec<u8>> {
        let review = serde_json::to_vec(review)?;
        ensure!(
            review.len() <= 64 * 1024 && (1..=8 * 1024 * 1024).contains(&body.len()),
            "AOEM UCA input byte limit"
        );
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("AOEM UCA sequence exhausted")?;
        let mut value = Vec::with_capacity(32 + REQUEST_ID.len() + review.len() + body.len());
        value.extend_from_slice(b"AOUC0001");
        value.extend_from_slice(&self.sequence.to_le_bytes());
        value.extend_from_slice(&command.to_le_bytes());
        for size in [REQUEST_ID.len(), review.len(), body.len()] {
            value.extend_from_slice(&u32::try_from(size)?.to_le_bytes());
        }
        value.extend_from_slice(REQUEST_ID.as_bytes());
        value.extend_from_slice(&review);
        value.extend_from_slice(body);
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: 100,
            flags: 0,
            reserved: 0,
            key: b"compute.zk.uca_authority_v1",
            value: &value,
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
            "AOEM rejected the UCA proof operation"
        );
        self.runtime
            .handle
            .compute_result_take_v1(REQUEST_ID, self.sequence, result_limit)
    }
}
