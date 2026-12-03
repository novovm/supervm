//! Typed binding for the canonical AOEM classical privacy verifier.

mod ownership;
mod sealed_fee;
mod wallet;
pub use ownership::{
    OwnershipFeeRecipients, OwnershipHistoryContext, OwnershipHistoryInput, OwnershipHistoryOrigin,
    OwnershipHistoryOutput, OwnershipHistoryRecipient, OwnershipHistoryStatement, OwnershipReceiver,
};
pub use sealed_fee::{
    ClassicFeeSealedVerifier, FeeSealedOutputOrdinals, FeeSealedStatement, FeeSealedTransaction,
    PublicFeeSealedTransaction, VerifiedFeeSealedBatch, MAX_FEE_PROOF_BYTES,
};
pub use wallet::{
    ClassicWalletSigner, LocalPayment, LocalSpend, SignedFeeSealedWalletTransfer,
    SignedOwnershipWalletTransfer, SignedWalletTransfer, WalletBackend, WalletFeeOwnership,
    WalletFeePolicy, WalletFeeRounding, WalletFeeSeal, WalletFeeSplitRemainder,
};

use crate::{to_hex_lower, AoemDyn};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::ptr;

pub const PROFILE: &str = "clsag_bpplus_edwards_u64_v1";
pub const RING_SIZE: usize = 16;
pub const MAX_BATCH_TRANSACTIONS: usize = 32;
pub const MAX_INPUTS: usize = 32;
pub const MAX_OUTPUTS: usize = 16;
pub const MAX_TRANSACTION_BYTES: usize = 128 * 1024;
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const INSPECT_SPENDS: &str = "InspectSpendLocations";
const SEMANTIC_OP_HEADER_BYTES: usize = 13 + 36;

pub(crate) type AoemPrivacyExecuteV1 =
    unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize) -> i32;

#[derive(Debug, Clone, Serialize)]
#[repr(C)]
pub struct RingMember {
    pub output_index: u64,
    pub public_key: [u8; 32],
    pub commitment: [u8; 32],
}

#[derive(Debug, Clone, Serialize)]
pub struct TrustedRing {
    pub members: [RingMember; RING_SIZE],
}

/// Resolve each ring from the authenticated parent state in transaction-input order.
/// The chain owner supplies the expected domain and exact fee.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct VerificationContext<'a> {
    pub expected_domain: [u8; 32],
    pub expected_exact_fee: u64,
    pub rings: &'a [TrustedRing],
}

pub struct PublicTransaction<'a> {
    pub bytes: &'a [u8],
    pub context: VerificationContext<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerificationBackend {
    Auto,
    CpuReference,
    FullGpu,
}

impl VerificationBackend {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::CpuReference => "Cpu",
            Self::FullGpu => "FullGpu",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct PublicOutput {
    pub public_key: [u8; 32],
    pub commitment: [u8; 32],
    pub encrypted_amount: [u8; 8],
    pub view_tag: u8,
}

/// Unverified coordinates for reading the authenticated parent.
#[derive(Debug, Deserialize)]
pub struct SpendInputLocation {
    pub output_indices: [u64; RING_SIZE],
    pub key_image: [u8; 32],
}

#[derive(Debug, Deserialize)]
pub struct SpendLocations {
    pub inputs: Vec<SpendInputLocation>,
    pub output_count: usize,
    /// The public fee encoded in the transaction, awaiting policy verification.
    pub encoded_fee: u64,
}

#[derive(Serialize)]
struct InspectRequest {
    version: u32,
    profile: &'static str,
    operation: &'static str,
    expected_domain: [u8; 32],
    transaction_hex: Vec<String>,
}

#[derive(Deserialize)]
struct InspectResponse {
    version: u32,
    profile: String,
    operation: String,
    proof_verified: bool,
    locations: Vec<SpendLocations>,
    error_reason: Option<String>,
}

/// Proof verification against the supplied context. The ledger owner still checks
/// historical spends and commits the authenticated effects.
pub struct VerifiedTransaction {
    verification: Verification,
    fee_sealed_output_ordinals: Option<FeeSealedOutputOrdinals>,
}

impl VerifiedTransaction {
    pub fn transaction_hash(&self) -> [u8; 32] {
        self.verification.transaction_hash
    }

    /// The canonical transaction public key shared by all ordered outputs.
    /// Provenance callers require it. Older verifiers omit it from proof summaries.
    pub fn transaction_public_key(&self) -> Result<[u8; 32]> {
        let key = self
            .verification
            .transaction_public_key
            .context("AOEM proof summary lacks the transaction public key")?;
        ensure!(
            key != [0; 32],
            "AOEM proof summary has a zero transaction public key"
        );
        Ok(key)
    }

    pub fn key_images(&self) -> &[[u8; 32]] {
        &self.verification.key_images
    }

    pub fn outputs(&self) -> &[PublicOutput] {
        &self.verification.outputs
    }

    /// Indices into the verified, signed output order. The recipient and
    /// same-wallet change still require a separate ownership proof.
    pub fn fee_sealed_output_ordinals(&self) -> Option<FeeSealedOutputOrdinals> {
        self.fee_sealed_output_ordinals
    }
}

#[derive(Serialize)]
struct Request<'a> {
    version: u32,
    profile: &'static str,
    backend: &'static str,
    transactions: Vec<WireTransaction<'a>>,
}

#[derive(Serialize)]
struct WireTransaction<'a> {
    transaction_hex: String,
    context: &'a VerificationContext<'a>,
}

#[derive(Deserialize)]
struct Response {
    version: u32,
    profile: String,
    accepted: bool,
    proof_verified: bool,
    status: String,
    error_reason: Option<String>,
    backend_used: String,
    route_id: Option<String>,
    verification_device: Option<String>,
    state_materialized: bool,
    ledger_committed: bool,
    post_quantum: bool,
    ring_ledger_authorization_verified: bool,
    historical_double_spend_checked: bool,
    fee_output_roles_authenticated: Option<bool>,
    tx_results: Vec<TransactionResult>,
}

#[derive(Deserialize)]
struct TransactionResult {
    accepted: bool,
    proof_verified: bool,
    verification: Option<Verification>,
}

#[derive(Deserialize)]
struct Verification {
    transaction_hash: [u8; 32],
    transaction_public_key: Option<[u8; 32]>,
    domain: [u8; 32],
    exact_fee: u64,
    key_images: Vec<[u8; 32]>,
    outputs: Vec<PublicOutput>,
}

impl AoemDyn {
    pub fn inspect_classic_spend_locations(
        &self,
        transactions: &[Vec<u8>],
        expected_domain: [u8; 32],
    ) -> Result<Vec<SpendLocations>> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len())
                && transactions
                    .iter()
                    .all(|bytes| (1..=MAX_TRANSACTION_BYTES).contains(&bytes.len())),
            "classical privacy inspection is outside the ABI bounds"
        );
        let payload = serde_json::to_vec(&InspectRequest {
            version: 2,
            profile: PROFILE,
            operation: INSPECT_SPENDS,
            expected_domain,
            transaction_hex: transactions
                .iter()
                .map(|bytes| to_hex_lower(bytes))
                .collect(),
        })?;
        self.decode_spend_locations(&payload, INSPECT_SPENDS, transactions.len())
    }

    fn decode_spend_locations(
        &self,
        payload: &[u8],
        operation: &str,
        requested: usize,
    ) -> Result<Vec<SpendLocations>> {
        let (rc, reply) = self.execute_classic_privacy_request(payload)?;
        let result: InspectResponse =
            serde_json::from_slice(&reply).context("invalid AOEM spend-location response")?;
        ensure!(
            result.version == 2
                && result.profile == PROFILE
                && result.operation == operation
                && !result.proof_verified,
            "AOEM response differs from the spend-location contract"
        );
        ensure!(
            rc == 0 && result.error_reason.is_none(),
            "AOEM spend-location inspection failed: {}",
            result
                .error_reason
                .as_deref()
                .unwrap_or("inspection unavailable")
        );
        ensure!(
            result.locations.len() == requested
                && result.locations.iter().all(|item| {
                    (1..=MAX_INPUTS).contains(&item.inputs.len())
                        && (2..=MAX_OUTPUTS).contains(&item.output_count)
                }),
            "AOEM spend-location response is outside the requested bounds"
        );
        Ok(result.locations)
    }

    /// Let AOEM prepare the available verifier before processing the public batch.
    pub fn verify_classic_privacy(
        &self,
        transactions: &[PublicTransaction<'_>],
    ) -> Result<Vec<VerifiedTransaction>> {
        self.verify_classic_privacy_with_backend(transactions, VerificationBackend::Auto)
    }

    /// Verify via JSON v2 of `aoem_privacy_execute_v1` on the required backend.
    /// Results are returned in input order when the whole batch is accepted.
    pub fn verify_classic_privacy_with_backend(
        &self,
        transactions: &[PublicTransaction<'_>],
        backend: VerificationBackend,
    ) -> Result<Vec<VerifiedTransaction>> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len()),
            "classical privacy batch count is outside the ABI bounds"
        );
        let mut wire = Vec::with_capacity(transactions.len());
        for tx in transactions {
            ensure!(
                (1..=MAX_TRANSACTION_BYTES).contains(&tx.bytes.len())
                    && (1..=MAX_INPUTS).contains(&tx.context.rings.len()),
                "classical privacy transaction size or input count is outside the ABI bounds"
            );
            wire.push(WireTransaction {
                transaction_hex: to_hex_lower(tx.bytes),
                context: &tx.context,
            });
        }
        let payload = serde_json::to_vec(&Request {
            version: 2,
            profile: PROFILE,
            backend: backend.wire_name(),
            transactions: wire,
        })?;
        let (rc, reply) = self.execute_classic_privacy_request(&payload)?;
        ensure!(rc == 0, "aoem_privacy_execute_v1 failed with status {rc}");
        decode_verified_batch(&reply, transactions, backend)
    }

    fn execute_classic_privacy_request(&self, payload: &[u8]) -> Result<(i32, Vec<u8>)> {
        let execute = self
            .privacy_execute_v1
            .context("aoem_privacy_execute_v1 is unavailable")?;
        ensure!(self.free.is_some(), "aoem_free is unavailable");
        ensure!(
            payload.len() <= MAX_REQUEST_BYTES,
            "classical privacy request exceeds the ABI byte limit"
        );

        let mut output = ptr::null_mut();
        let mut len = 0;
        let rc = unsafe { execute(payload.as_ptr(), payload.len(), &mut output, &mut len) };
        let reply = self.copy_aoem_owned_bytes(output, len, "AOEM classical privacy response")?;
        Ok((rc, reply))
    }
}

fn decode_verified_batch(
    reply: &[u8],
    transactions: &[PublicTransaction<'_>],
    backend: VerificationBackend,
) -> Result<Vec<VerifiedTransaction>> {
    let result: Response =
        serde_json::from_slice(reply).context("invalid AOEM privacy response")?;
    result.validate_proof_only(backend)?;
    result.into_verified_transactions(transactions.iter().map(|tx| tx.context))
}

impl Response {
    fn validate_proof_only(&self, backend: VerificationBackend) -> Result<()> {
        ensure!(
            self.version == 2 && self.profile == PROFILE,
            "AOEM returned a different privacy verification profile"
        );
        ensure!(
            !self.state_materialized
                && !self.ledger_committed
                && !self.post_quantum
                && !self.ring_ledger_authorization_verified
                && !self.historical_double_spend_checked
                && self.fee_output_roles_authenticated != Some(true),
            "AOEM privacy response exceeds the proof-only contract"
        );
        if !self.accepted || !self.proof_verified || self.status != "Accepted" {
            bail!(
                "AOEM rejected the classical privacy batch: {}",
                self.error_reason
                    .as_deref()
                    .unwrap_or("verification failed")
            );
        }
        ensure!(
            match backend {
                VerificationBackend::Auto =>
                    matches!(self.backend_used.as_str(), "FullGpu" | "Cpu"),
                required => self.backend_used == required.wire_name(),
            },
            "AOEM classical privacy proof used {} instead of required {}",
            self.backend_used,
            backend.wire_name()
        );
        Ok(())
    }

    fn into_verified_transactions<'a>(
        self,
        contexts: impl ExactSizeIterator<Item = VerificationContext<'a>>,
    ) -> Result<Vec<VerifiedTransaction>> {
        ensure!(
            self.tx_results.len() == contexts.len(),
            "AOEM privacy result count differs from the request"
        );
        self.tx_results
            .into_iter()
            .zip(contexts)
            .map(|(item, context)| {
                ensure!(
                    item.accepted && item.proof_verified,
                    "AOEM returned an unverified item"
                );
                let verification = item.verification.context("AOEM proof summary is missing")?;
                ensure!(
                    verification.domain == context.expected_domain
                        && verification.exact_fee == context.expected_exact_fee
                        && verification.key_images.len() == context.rings.len()
                        && (1..=MAX_OUTPUTS).contains(&verification.outputs.len()),
                    "AOEM proof summary differs from the requested chain context"
                );
                Ok(VerifiedTransaction {
                    verification,
                    fee_sealed_output_ordinals: None,
                })
            })
            .collect()
    }
}

fn encode_semantic_op_header(wire: &mut Vec<u8>, opcode: u8, key: &[u8], value_len: usize) {
    wire.extend_from_slice(b"AOV2\0");
    wire.extend_from_slice(&1u16.to_le_bytes());
    wire.extend_from_slice(&0u16.to_le_bytes());
    wire.extend_from_slice(&1u32.to_le_bytes());
    wire.extend_from_slice(&[opcode, 0, 0, 0]);
    wire.extend_from_slice(&(key.len() as u32).to_le_bytes());
    wire.extend_from_slice(&(value_len as u32).to_le_bytes());
    wire.extend_from_slice(&0i64.to_le_bytes());
    wire.extend_from_slice(&u64::MAX.to_le_bytes());
    wire.extend_from_slice(&0u64.to_le_bytes());
    wire.extend_from_slice(key);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transaction_public_key_is_required_only_for_provenance() {
        let rings = [TrustedRing {
            members: std::array::from_fn(|index| RingMember {
                output_index: index as u64,
                public_key: [1; 32],
                commitment: [2; 32],
            }),
        }];
        let context = VerificationContext {
            expected_domain: [3; 32],
            expected_exact_fee: 0,
            rings: &rings,
        };
        let output = json!({
            "public_key": vec![4; 32],
            "commitment": vec![5; 32],
            "encrypted_amount": vec![6; 8],
            "view_tag": 7
        });
        // Both wire entry points use the same accepted proof summary decoder.
        let ordinary = json!({
            "version": 2,
            "profile": PROFILE,
            "accepted": true,
            "proof_verified": true,
            "status": "Accepted",
            "backend_used": "FullGpu",
            "state_materialized": false,
            "ledger_committed": false,
            "post_quantum": false,
            "ring_ledger_authorization_verified": false,
            "historical_double_spend_checked": false,
            "tx_results": [{
                "accepted": true,
                "proof_verified": true,
                "verification": {
                    "transaction_hash": vec![8; 32],
                    "domain": context.expected_domain,
                    "exact_fee": 0,
                    "key_images": [vec![9; 32]],
                    "outputs": [output.clone(), output]
                }
            }]
        });
        let decode = |reply: &serde_json::Value| -> Result<VerifiedTransaction> {
            let response: Response = serde_json::from_value(reply.clone())?;
            response.validate_proof_only(VerificationBackend::FullGpu)?;
            Ok(response
                .into_verified_transactions(std::iter::once(context))?
                .remove(0))
        };
        for fee_sealed in [false, true] {
            let mut reply = ordinary.clone();
            if fee_sealed {
                reply["fee_output_roles_authenticated"] = json!(false);
            }
            assert!(decode(&reply).unwrap().transaction_public_key().is_err());

            reply["tx_results"][0]["verification"]["transaction_public_key"] = json!(vec![0; 32]);
            assert!(decode(&reply).unwrap().transaction_public_key().is_err());
            reply["tx_results"][0]["verification"]["transaction_public_key"] = json!(vec![10; 31]);
            assert!(decode(&reply).is_err());
            reply["tx_results"][0]["verification"]["transaction_public_key"] = json!(vec![10; 32]);
            let verified = decode(&reply).unwrap();
            assert_eq!(verified.transaction_public_key().unwrap(), [10; 32]);
            assert_eq!(verified.outputs().len(), 2);

            reply["fee_output_roles_authenticated"] = json!(true);
            assert!(decode(&reply).is_err());
            reply["fee_output_roles_authenticated"] = json!(false);
            reply["tx_results"][0]["proof_verified"] = json!(false);
            assert!(decode(&reply).is_err());
        }
    }

    #[test]
    fn legacy_or_ledger_success_flags_cannot_authorize_a_proof() {
        let legacy = br#"{"version":1,"accepted":true,"state_materialized":true}"#;
        assert!(decode_verified_batch(legacy, &[], VerificationBackend::FullGpu).is_err());

        let settled = json!({
            "version": 2,
            "profile": PROFILE,
            "accepted": true,
            "proof_verified": true,
            "status": "Accepted",
            "backend_used": "FullGpu",
            "state_materialized": false,
            "ledger_committed": true,
            "post_quantum": false,
            "ring_ledger_authorization_verified": false,
            "historical_double_spend_checked": false,
            "tx_results": []
        });
        let result = decode_verified_batch(
            &serde_json::to_vec(&settled).unwrap(),
            &[],
            VerificationBackend::FullGpu,
        );
        assert_eq!(
            result.err().unwrap().to_string(),
            "AOEM privacy response exceeds the proof-only contract"
        );
    }

    #[test]
    fn cpu_reference_receipt_cannot_satisfy_full_gpu() {
        let receipt = json!({
            "version": 2,
            "profile": PROFILE,
            "accepted": true,
            "proof_verified": true,
            "status": "Accepted",
            "backend_used": "Cpu",
            "state_materialized": false,
            "ledger_committed": false,
            "post_quantum": false,
            "ring_ledger_authorization_verified": false,
            "historical_double_spend_checked": false,
            "tx_results": []
        });
        for name in ["Cpu", "FullGpu", "Auto", "None", "unknown"] {
            let mut observed = receipt.clone();
            observed["backend_used"] = json!(name);
            assert_eq!(
                decode_verified_batch(
                    &serde_json::to_vec(&observed).unwrap(),
                    &[],
                    VerificationBackend::Auto
                )
                .is_ok(),
                matches!(name, "Cpu" | "FullGpu"),
            );
        }
        let receipt = serde_json::to_vec(&receipt).unwrap();
        let result = decode_verified_batch(&receipt, &[], VerificationBackend::FullGpu);
        assert_eq!(
            result.err().unwrap().to_string(),
            "AOEM classical privacy proof used Cpu instead of required FullGpu"
        );
    }
}
