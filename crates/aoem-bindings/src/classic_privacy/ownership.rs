//! Ownership verification of a statement constructed by the authenticated node.
use super::{
    encode_semantic_op_header, sealed_fee::VERIFY_OPCODE, sealed_fee::VERIFY_SEMANTIC_KEY,
    ClassicFeeSealedVerifier, WalletFeePolicy, WalletFeeRounding, WalletFeeSplitRemainder,
    MAX_INPUTS, MAX_REQUEST_BYTES, RING_SIZE, SEMANTIC_OP_HEADER_BYTES,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const PROFILE: &str = "nov.native.fee_ownership.v1";
const RESULT_ID: &str = "nov-fee-ownership";
const MAX_REPLY_BYTES: usize = 4096;
const MAX_PROOF_BYTES: usize = 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipHistoryContext {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub protocol: [u8; 32],
    pub business_program: [u8; 32],
    pub semantic_version: u32,
    pub effect_contract: [u8; 32],
    pub receipt_codec: [u8; 32],
    pub parent_height: u64,
    pub parent_block: [u8; 32],
    pub parent_state_root: [u8; 32],
    pub parent_receipt_root: [u8; 32],
    pub parent_state_version: u64,
    pub recipient_policy_commitment: [u8; 32],
    pub signed_transaction_sha256: [u8; 32],
    pub origin_statement_commitment: [u8; 32],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipHistoryOutput {
    pub ordinal: u8,
    pub one_time_key: [u8; 32],
    pub commitment: [u8; 32],
    pub encrypted_amount: [u8; 8],
    pub view_tag: u8,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipHistoryOrigin {
    pub output_index: u64,
    pub transaction_hash: [u8; 32],
    pub transaction_key: [u8; 32],
    pub output: OwnershipHistoryOutput,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipHistoryInput {
    pub signed_key_image: [u8; 32],
    pub ring: Box<[OwnershipHistoryOrigin; RING_SIZE]>,
}

#[derive(Clone, Copy)]
pub struct OwnershipReceiver {
    pub view: [u8; 32],
    pub spend: [u8; 32],
}

/// The public receiver keys selected by the authenticated fee policy.
#[derive(Clone, Copy)]
pub struct OwnershipFeeRecipients {
    pub network: OwnershipReceiver,
    pub service: OwnershipReceiver,
}

impl OwnershipFeeRecipients {
    pub fn commitment(self, fee_policy: WalletFeePolicy) -> Result<[u8; 32]> {
        fee_policy.validate()?;
        let mut digest = Sha256::new();
        digest.update(b"novovm/native-nov/ownership-recipient-policy/v1\0");
        digest.update(fee_policy.rate_bps.to_be_bytes());
        digest.update([match fee_policy.rounding {
            WalletFeeRounding::Floor => 0,
            WalletFeeRounding::Ceil => 1,
        }]);
        digest.update(fee_policy.minimum.to_be_bytes());
        digest.update(fee_policy.maximum.to_be_bytes());
        digest.update(fee_policy.service_share_bps.to_be_bytes());
        digest.update([match fee_policy.split_remainder {
            WalletFeeSplitRemainder::Service => 0,
            WalletFeeSplitRemainder::Network => 1,
        }]);
        for receiver in [self.network, self.service] {
            digest.update(receiver.view);
            digest.update(receiver.spend);
        }
        Ok(digest.finalize().into())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipHistoryRecipient {
    pub view: [u8; 32],
    pub spend: [u8; 32],
    pub output: OwnershipHistoryOutput,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipHistoryStatement {
    pub context: OwnershipHistoryContext,
    pub transaction_key: [u8; 32],
    pub network: OwnershipHistoryRecipient,
    pub service: OwnershipHistoryRecipient,
    pub change: Option<OwnershipHistoryOutput>,
    pub inputs: Vec<OwnershipHistoryInput>,
}

#[derive(Serialize)]
#[serde(tag = "operation")]
enum Operation<'a> {
    PrepareFeeOwnershipVerifier {
        input_count: usize,
        has_change: bool,
        k: u32,
    },
    VerifyFeeOwnershipHistory {
        statement: &'a OwnershipHistoryStatement,
        proof_hex: String,
    },
}

#[derive(Serialize)]
struct Request<'a> {
    version: u32,
    profile: &'static str,
    #[serde(flatten)]
    action: Operation<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    version: u32,
    profile: String,
    status: String,
    ownership_proof_verified: bool,
    statement_sha256: Option<[u8; 32]>,
}

impl ClassicFeeSealedVerifier<'_> {
    /// Provision the retained verifier for the geometry selected by node policy.
    pub fn prepare_ownership(
        &mut self,
        input_count: usize,
        has_change: bool,
        k: u32,
    ) -> Result<()> {
        ensure!(
            (1..=MAX_INPUTS).contains(&input_count),
            "invalid NOV ownership input count"
        );
        ensure!(
            self.handle
                .dynlib
                .capabilities()?
                .get("compute_crypto_nov_fee_ownership_history_v1")
                .and_then(serde_json::Value::as_bool)
                == Some(true),
            "loaded AOEM package lacks ownership verification from public history"
        );
        let response = self.ownership_request(Operation::PrepareFeeOwnershipVerifier {
            input_count,
            has_change,
            k,
        })?;
        ensure!(
            response.status == "Prepared"
                && !response.ownership_proof_verified
                && response.statement_sha256.is_none(),
            "AOEM returned an invalid NOV ownership preparation receipt"
        );
        Ok(())
    }

    pub fn verify_ownership_history(
        &mut self,
        statement: &OwnershipHistoryStatement,
        proof: &[u8],
    ) -> Result<[u8; 32]> {
        ensure!(
            (1..=MAX_INPUTS).contains(&statement.inputs.len()),
            "invalid NOV ownership input count"
        );
        ensure!(
            (1..=MAX_PROOF_BYTES).contains(&proof.len()),
            "invalid NOV ownership proof length"
        );
        let response = self.ownership_request(Operation::VerifyFeeOwnershipHistory {
            statement,
            proof_hex: crate::to_hex_lower(proof),
        })?;
        ensure!(
            response.status == "Accepted" && response.ownership_proof_verified,
            "AOEM did not verify NOV ownership: {}",
            response.status
        );
        let digest = response
            .statement_sha256
            .context("AOEM omitted the NOV ownership statement digest")?;
        ensure!(
            digest != [0; 32],
            "AOEM returned an invalid NOV ownership statement digest"
        );
        Ok(digest)
    }

    fn ownership_request(&mut self, action: Operation<'_>) -> Result<Response> {
        let request = Request {
            version: 1,
            profile: PROFILE,
            action,
        };
        let response = self.execute_readonly(RESULT_ID, MAX_REPLY_BYTES, |sequence| {
            let json = serde_json::to_vec(&request)?;
            ensure!(
                json.len() <= MAX_REQUEST_BYTES,
                "NOV ownership request exceeds the ABI byte limit"
            );
            let value_len = 18 + RESULT_ID.len() + json.len();
            let mut wire = Vec::with_capacity(
                SEMANTIC_OP_HEADER_BYTES + VERIFY_SEMANTIC_KEY.len() + value_len,
            );
            encode_semantic_op_header(&mut wire, VERIFY_OPCODE, VERIFY_SEMANTIC_KEY, value_len);
            wire.extend_from_slice(b"AOPV0002");
            wire.extend_from_slice(&sequence.to_le_bytes());
            wire.extend_from_slice(&(RESULT_ID.len() as u16).to_le_bytes());
            wire.extend_from_slice(RESULT_ID.as_bytes());
            wire.extend_from_slice(&json);
            Ok(wire)
        })?;
        let response: Response = serde_json::from_slice(&response)?;
        ensure!(
            response.version == 1 && response.profile == PROFILE,
            "AOEM NOV ownership receipt contract differs"
        );
        Ok(response)
    }
}
