//! Local recovery over the same pinned AOEM runtime as ordinary UCA signing.
use super::{frame_pure_message, AoemMldsaParameterSet, MldsaRuntime};
use crate::{AoemExecFacade, AoemExecSession, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Context, Result};
use zeroize::Zeroizing;

const SCHEMA: &str = "compute.crypto.mldsa65_recovery_v1";
const REQUEST_ID: &str = "mldsa65-local-recovery";
const OPCODE: u8 = 118;
const LEVEL: AoemMldsaParameterSet = AoemMldsaParameterSet::MlDsa65;

pub struct Mldsa65RecoverySession {
    runtime: AoemExecSession,
    verifier: MldsaRuntime,
    sequence: u64,
}

impl AoemExecFacade {
    pub fn mldsa65_recovery_session(&self) -> Result<Mldsa65RecoverySession> {
        let capabilities = self.capabilities_json()?;
        ensure!(
            self.supports_ops_wire_v1()
                && capabilities["compute_crypto_mldsa65_recovery_v1"].as_bool() == Some(true)
                && capabilities["compute_crypto_mldsa65_recovery_v1_opcode"].as_u64()
                    == Some(u64::from(OPCODE)),
            "The pinned AOEM runtime does not support ML-DSA-65 recovery"
        );
        Ok(Mldsa65RecoverySession {
            runtime: self.create_session()?,
            verifier: self.mldsa_runtime_v1(LEVEL)?,
            sequence: 0,
        })
    }
}

impl Mldsa65RecoverySession {
    pub fn public_key(&mut self, seed: &[u8; 32]) -> Result<Vec<u8>> {
        self.run(seed, 0, &[], LEVEL.public_key_bytes())
    }

    /// Sign a native protocol transcript and verify it with the enrolled key.
    pub fn sign(
        &mut self,
        seed: &[u8; 32],
        enrolled_public_key: &[u8],
        message: &[u8],
        context: &[u8],
    ) -> Result<Vec<u8>> {
        let framed = frame_pure_message(message, context)?;
        ensure!(
            framed.len() <= 64 * 1024,
            "ML-DSA-65 recovery signing message exceeds its wire bound"
        );
        let signature = self.run(seed, 1, &framed, LEVEL.signature_bytes())?;
        self.verifier
            .verify(enrolled_public_key, message, context, &signature)?;
        Ok(signature)
    }

    fn run(
        &mut self,
        seed: &[u8; 32],
        operation: u8,
        framed: &[u8],
        size: usize,
    ) -> Result<Vec<u8>> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("ML-DSA-65 recovery sequence exhausted")?;
        let sequence = self.sequence;
        let mut payload = Zeroizing::new(Vec::with_capacity(49 + framed.len()));
        payload.extend_from_slice(b"AOMS0001");
        payload.extend_from_slice(&sequence.to_le_bytes());
        payload.push(operation);
        payload.extend_from_slice(seed);
        payload.extend_from_slice(framed);
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: OPCODE,
            flags: 0,
            reserved: 0,
            key: SCHEMA.as_bytes(),
            value: &payload,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let wire = Zeroizing::new(wire.finish().bytes);
        drop(payload);
        let completed = self.runtime.execute_ops_wire_v1(&wire)?;
        drop(wire);
        ensure!(
            completed.processed == 1
                && completed.success == 1
                && completed.failed_index == u32::MAX
                && completed.total_writes == 0,
            "AOEM rejected the ML-DSA-65 recovery command"
        );
        let result = self
            .runtime
            .handle
            .compute_result_take_v1(REQUEST_ID, sequence, size)?;
        ensure!(
            result.len() == size,
            "AOEM ML-DSA-65 recovery result length differs"
        );
        Ok(result)
    }
}
