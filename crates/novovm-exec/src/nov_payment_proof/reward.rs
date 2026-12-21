//! Local NVRWD001 and recovery IPA operations. A proof is never an activation permit.
use crate::{AoemExecFacade, AoemExecSession, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const OPCODE: u8 = 119;
const KEY: &[u8] = b"compute.zk.nov_reward_v1";
const ID: &str = "novovm-nov-reward";

pub struct NovRewardSession {
    runtime: AoemExecSession,
    sequence: u64,
}

impl NovRewardSession {
    pub fn new(owner: &AoemExecFacade) -> Result<Self> {
        let caps = owner.capabilities_json()?;
        ensure!(
            caps["compute_zk_nov_reward_v1"].as_bool() == Some(true)
                && caps["compute_zk_nov_reward_v1_opcode"].as_u64() == Some(OPCODE.into()),
            "AOEM reward proof support not installed"
        );
        Ok(Self {
            runtime: owner.create_session()?,
            sequence: 0,
        })
    }

    fn call(
        &mut self,
        tag: &[u8; 8],
        fields: &[&[u8]],
        proof_len: Option<usize>,
    ) -> Result<Vec<u8>> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("reward sequence exhausted")?;
        let mut payload = Zeroizing::new(Vec::with_capacity(
            16 + fields.iter().map(|x| x.len()).sum::<usize>(),
        ));
        payload.extend_from_slice(tag);
        payload.extend_from_slice(&self.sequence.to_le_bytes());
        for field in fields {
            payload.extend_from_slice(field);
        }
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: OPCODE,
            flags: 0,
            reserved: 0,
            key: KEY,
            value: &payload,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let bytes = Zeroizing::new(wire.finish().bytes);
        let outcome = self.runtime.execute_ops_wire_v1(&bytes)?;
        ensure!(
            outcome.processed == 1
                && outcome.success == 1
                && outcome.failed_index == u32::MAX
                && outcome.total_writes == 0,
            "AOEM reward operation rejected"
        );
        let size = proof_len.unwrap_or(32);
        let result = self
            .runtime
            .handle
            .compute_result_take_v1(ID, self.sequence, size)?;
        if tag == b"AODP0001" {
            ensure!(
                result.len() > 329 && result.len() <= size,
                "missing Classic recipient proof"
            );
        } else {
            ensure!(result.len() == size, "invalid reward result length");
        }
        if proof_len.is_none() {
            ensure!(
                result.as_slice() == &Sha256::digest(&*payload)[..],
                "reward verification acknowledgment differs"
            );
        }
        Ok(result)
    }

    /// Compute only. A proof binds the exact checked signature, not an
    /// account identifier. Caller verifies UCA and the full certified H1.
    fn recipient_operation(
        owner: &AoemExecFacade,
        raw: &[u8],
        approval: &super::DestinationApproval,
        evidence: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        use novovm_protocol::native_economics::reward::packet;
        ensure!(
            owner.capabilities_json()?["compute_zk_first_reward_recipient_v1"] == true,
            "isolated Classic recipient unavailable"
        );
        approval.check_signature(owner, raw)?;
        let packet = packet::decode(raw)?;
        let mut session = Self::new(owner)?;
        let epoch = packet.claims[1].authorization_epoch.to_le_bytes();
        let authorization = Sha256::digest(&approval.signature);
        let bound = super::MAX_ARCHIVE_PROOF_BYTES;
        if let Some(bytes) = evidence {
            ensure!(
                (330..=bound).contains(&bytes.len()),
                "invalid recipient evidence size"
            );
        }
        let fields: [&[u8]; 6] = [
            packet.frame.get(..647).context("missing H2 frame")?,
            &epoch,
            &authorization,
            &approval.destination.public_spend_key,
            &approval.destination.public_view_key,
            evidence.unwrap_or_default(),
        ];
        if evidence.is_some() {
            session.call(b"AODV0001", &fields, None)
        } else {
            let result = session.call(b"AODP0001", &fields, Some(bound))?;
            ensure!(
                result[64..96] == approval.destination.public_view_key
                    && result[128..160] == approval.destination.public_spend_key,
                "returned recipient differs from consent"
            );
            Ok(result)
        }
    }

    /// Isolated Classic issuance authorization. Geometry belongs to the
    /// verifier profile. The proof cannot select a verification key.
    pub fn verify_grant_authorization(
        &mut self,
        depths: [u16; 2],
        statement: &[u8; 2478],
        proof: &[u8],
    ) -> Result<()> {
        ensure!(
            depths.iter().all(|d| (1..=256).contains(d))
                && (1..=super::MAX_TRANSCRIPT).contains(&proof.len()),
            "invalid Classic grant proof profile or length"
        );
        self.call(
            b"AOAV0001",
            &[
                &depths[0].to_be_bytes(),
                &depths[1].to_be_bytes(),
                statement,
                proof,
            ],
            None,
        )?;
        Ok(())
    }

    pub fn prove_first_recipient(
        owner: &AoemExecFacade,
        raw: &[u8],
        approval: &super::DestinationApproval,
    ) -> Result<Vec<u8>> {
        Self::recipient_operation(owner, raw, approval, None)
    }

    pub fn verify_first_recipient(
        owner: &AoemExecFacade,
        raw: &[u8],
        approval: &super::DestinationApproval,
        evidence: &[u8],
    ) -> Result<()> {
        Self::recipient_operation(owner, raw, approval, Some(evidence))?;
        Ok(())
    }

    pub fn prove_pair(
        &mut self,
        public: &[u8; 647],
        epoch: u64,
        witness: &[u8; 256],
    ) -> Result<Vec<u8>> {
        self.call(
            b"AORP0001",
            &[public, &epoch.to_le_bytes(), witness],
            Some(27968),
        )
    }

    pub fn verify_pair(
        &mut self,
        public: &[u8; 647],
        epoch: u64,
        proof: &[u8; 27968],
    ) -> Result<()> {
        self.call(b"AORV0001", &[public, &epoch.to_le_bytes(), proof], None)?;
        Ok(())
    }

    pub fn prove_recovery(&mut self, public: &[u128; 13], witness: &[u8; 241]) -> Result<Vec<u8>> {
        self.call(
            b"AOCP0001",
            &[public.map(u128::to_le_bytes).as_flattened(), witness],
            Some(49120),
        )
    }

    pub fn verify_recovery(&mut self, public: &[u128; 13], proof: &[u8]) -> Result<()> {
        ensure!(proof.len() == 49120, "invalid recovery proof length");
        self.call(
            b"AOCV0001",
            &[public.map(u128::to_le_bytes).as_flattened(), proof],
            None,
        )?;
        Ok(())
    }
}
