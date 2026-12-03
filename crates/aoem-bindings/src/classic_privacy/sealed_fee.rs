use super::{
    encode_semantic_op_header, AoemDyn, Response, SpendLocations, TrustedRing, VerificationBackend,
    VerificationContext, VerifiedTransaction, MAX_BATCH_TRANSACTIONS, MAX_INPUTS,
    MAX_REQUEST_BYTES, MAX_TRANSACTION_BYTES, PROFILE, SEMANTIC_OP_HEADER_BYTES,
};
use crate::AoemHandle;
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;

// AOEMFEE1 header, two difference points, two disjunction proofs and three
// length-prefixed range proofs, each bounded to the canonical maximum.
pub const MAX_FEE_PROOF_BYTES: usize = 8 + 2 * 32 + 2 * 128 + 6 + 3 * (6 * 32 + 2 * (1 + 10 * 32));
const INSPECT_SEALED: &str = "InspectFeeSealedSpendLocations";
const VERIFY_SEALED: &str = "VerifyFeeSealedTransfers";
const VERIFY_OPCODE: u8 = 117;
const VERIFY_SEMANTIC_KEY: &[u8] = b"compute.crypto.classic_privacy_verify_v1";
const VERIFY_CAPABILITY: &str = "compute_crypto_classic_privacy_verify_v1";
const VERIFY_RESULT_ID: &str = "classic-fee-sealed-verify";
// 32 rows with public outputs and key images, with room for JSON metadata.
const MAX_VERIFY_REPLY_BYTES: usize = 1024 * 1024;

const BASIS_POINTS: u16 = 10_000;

#[derive(Debug, PartialEq, Eq)]
pub enum WalletBackend {
    Cpu,
    Cuda,
    Vulkan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletFeeRounding {
    Floor,
    Ceil,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletFeeSplitRemainder {
    Service,
    Network,
}

/// Fee policy used to verify the transaction against authenticated chain state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalletFeePolicy {
    pub rate_bps: u16,
    pub rounding: WalletFeeRounding,
    pub minimum: u128,
    pub maximum: u128,
    pub service_share_bps: u16,
    pub split_remainder: WalletFeeSplitRemainder,
}

impl WalletFeePolicy {
    pub(super) fn validate(self) -> Result<()> {
        ensure!(
            (1..=BASIS_POINTS).contains(&self.rate_bps)
                && self.service_share_bps <= BASIS_POINTS
                && self.maximum != 0
                && self.minimum <= self.maximum
                && self.minimum <= u128::from(u64::MAX),
            "fee-sealed policy outside the canonical bounds"
        );
        Ok(())
    }
}

/// Public commitments signed by the transaction's attachment seal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FeeSealedStatement {
    pub spend_binding: [u8; 32],
    pub transfer_amount: [u8; 32],
    pub rounded_quote: [u8; 32],
    pub charged_fee: [u8; 32],
    pub authorized_cap: [u8; 32],
    pub service_budget: [u8; 32],
    pub network_budget: [u8; 32],
}

/// Positions matched by commitment in the verified, signed output list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeSealedOutputOrdinals {
    pub transfer: usize,
    pub service_budget: usize,
    pub network_budget: usize,
    /// The only other output when there are four. Ownership is still unproven.
    pub unclassified_output: Option<usize>,
}

pub struct FeeSealedTransaction<'a> {
    pub signed_transaction: &'a [u8],
    pub statement: &'a FeeSealedStatement,
    pub fee_proof: &'a [u8],
}

/// Each ring must be independently resolved from the authenticated parent.
pub struct PublicFeeSealedTransaction<'a> {
    pub transaction: FeeSealedTransaction<'a>,
    pub expected_domain: [u8; 32],
    pub rings: &'a [TrustedRing],
}

impl<'a> PublicFeeSealedTransaction<'a> {
    fn context(&self) -> VerificationContext<'a> {
        VerificationContext {
            expected_domain: self.expected_domain,
            expected_exact_fee: 0,
            rings: self.rings,
        }
    }
}

/// Cryptographic results in input order. The caller authenticates output
/// roles, checks authenticated state for historical spends, and owns ledger writes.
pub struct VerifiedFeeSealedBatch {
    pub transactions: Vec<VerifiedTransaction>,
    pub backend: WalletBackend,
    pub device_name: Option<String>,
}

/// Standalone public verifier context. Retain it to reuse AOEM's prepared backend.
pub struct ClassicFeeSealedVerifier<'a> {
    handle: AoemHandle<'a>,
    sequence: u64,
}

#[derive(Serialize)]
struct InspectRequest<'a> {
    version: u32,
    profile: &'static str,
    operation: &'static str,
    expected_domain: [u8; 32],
    transactions: Vec<Attachment<'a>>,
}

#[derive(Serialize)]
struct Attachment<'a> {
    transaction_hex: String,
    fee_statement: &'a FeeSealedStatement,
    fee_proof_hex: String,
}

impl<'a> Attachment<'a> {
    fn encode(tx: &FeeSealedTransaction<'a>) -> Result<Self> {
        ensure!(
            (1..=MAX_TRANSACTION_BYTES).contains(&tx.signed_transaction.len())
                && (1..=MAX_FEE_PROOF_BYTES).contains(&tx.fee_proof.len()),
            "sealed transaction or fee proof is outside the ABI byte bounds"
        );
        Ok(Self {
            transaction_hex: crate::to_hex_lower(tx.signed_transaction),
            fee_statement: tx.statement,
            fee_proof_hex: crate::to_hex_lower(tx.fee_proof),
        })
    }
}

#[derive(Serialize)]
struct VerifyRequest<'a> {
    version: u32,
    profile: &'static str,
    operation: &'static str,
    backend: &'static str,
    fee_policy: WirePolicy,
    transactions: Vec<VerifyTransaction<'a>>,
}

#[derive(Serialize)]
struct VerifyTransaction<'a> {
    #[serde(flatten)]
    attachment: Attachment<'a>,
    context: VerificationContext<'a>,
}

#[derive(Serialize)]
struct WirePolicy {
    rate_bps: u16,
    rounding: &'static str,
    minimum: String,
    maximum: String,
    service_share_bps: u16,
    split_remainder: &'static str,
}

impl From<WalletFeePolicy> for WirePolicy {
    fn from(policy: WalletFeePolicy) -> Self {
        Self {
            rate_bps: policy.rate_bps,
            rounding: match policy.rounding {
                WalletFeeRounding::Floor => "Floor",
                WalletFeeRounding::Ceil => "Ceil",
            },
            minimum: policy.minimum.to_string(),
            maximum: policy.maximum.to_string(),
            service_share_bps: policy.service_share_bps,
            split_remainder: match policy.split_remainder {
                WalletFeeSplitRemainder::Service => "Service",
                WalletFeeSplitRemainder::Network => "Network",
            },
        }
    }
}

impl AoemDyn {
    pub fn classic_fee_sealed_verifier(&self) -> Result<ClassicFeeSealedVerifier<'_>> {
        ensure!(
            self.supports_execute_ops_wire_v1() && self.supports_compute_result_take_v1(),
            "loaded AOEM package lacks semantic dispatch and result ownership"
        );
        ensure!(
            self.capabilities()?
                .get(VERIFY_CAPABILITY)
                .and_then(serde_json::Value::as_bool)
                == Some(true),
            "loaded AOEM package lacks the fee-sealed classic verifier"
        );
        Ok(ClassicFeeSealedVerifier {
            handle: self.create_handle()?,
            sequence: 0,
        })
    }

    /// Recover the parent lookup coordinates bound by each attachment.
    /// The inspection response carries no authority to spend or settle fees.
    pub fn inspect_fee_sealed_spend_locations(
        &self,
        transactions: &[FeeSealedTransaction<'_>],
        expected_domain: [u8; 32],
    ) -> Result<Vec<SpendLocations>> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len()),
            "sealed spend-location inspection exceeds the ABI batch limit"
        );
        let wire = transactions
            .iter()
            .map(Attachment::encode)
            .collect::<Result<_>>()?;
        let payload = serde_json::to_vec(&InspectRequest {
            version: 2,
            profile: PROFILE,
            operation: INSPECT_SEALED,
            expected_domain,
            transactions: wire,
        })?;
        let locations =
            self.decode_spend_locations(&payload, INSPECT_SEALED, transactions.len())?;
        ensure!(
            locations.iter().all(|item| item.encoded_fee == 0),
            "AOEM sealed spend-location response contains a public fee"
        );
        Ok(locations)
    }
}

impl ClassicFeeSealedVerifier<'_> {
    /// Verify the signed transfers and their sealed fee proofs using AOEM's automatic backend.
    pub fn verify(
        &mut self,
        transactions: &[PublicFeeSealedTransaction<'_>],
        policy: WalletFeePolicy,
    ) -> Result<VerifiedFeeSealedBatch> {
        self.verify_with_backend(transactions, policy, VerificationBackend::Auto)
    }

    /// Require FULL GPU or select the CPU reference explicitly with the same proof contract.
    pub fn verify_with_backend(
        &mut self,
        transactions: &[PublicFeeSealedTransaction<'_>],
        policy: WalletFeePolicy,
        backend: VerificationBackend,
    ) -> Result<VerifiedFeeSealedBatch> {
        let sequence = self
            .sequence
            .checked_add(1)
            .context("fee-sealed verifier sequence exhausted")?;
        let wire = encode_verify_request(sequence, transactions, policy, backend)?;
        self.sequence = sequence;
        let progress = self.handle.execute_ops_wire_v1(&wire)?;
        ensure!(
            progress.processed == 1 && progress.success == 1 && progress.total_writes == 0,
            "AOEM sealed proof operation violated the read-only progress contract"
        );
        let reply = self.handle.dynlib.take_compute_result(
            self.handle.raw,
            VERIFY_RESULT_ID,
            sequence,
            MAX_VERIFY_REPLY_BYTES,
        )?;
        decode_verify_reply(&reply, transactions, backend)
    }
}

fn encode_verify_request(
    sequence: u64,
    transactions: &[PublicFeeSealedTransaction<'_>],
    policy: WalletFeePolicy,
    backend: VerificationBackend,
) -> Result<Vec<u8>> {
    ensure!(
        (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len()),
        "sealed proof verification exceeds the ABI batch limit"
    );
    policy.validate()?;
    let mut items = Vec::with_capacity(transactions.len());
    for tx in transactions {
        ensure!(
            (1..=MAX_INPUTS).contains(&tx.rings.len()),
            "sealed verification input count is outside the ABI bounds"
        );
        items.push(VerifyTransaction {
            attachment: Attachment::encode(&tx.transaction)?,
            context: tx.context(),
        });
    }
    let json = serde_json::to_vec(&VerifyRequest {
        version: 2,
        profile: PROFILE,
        operation: VERIFY_SEALED,
        backend: backend.wire_name(),
        fee_policy: policy.into(),
        transactions: items,
    })?;
    ensure!(
        json.len() <= MAX_REQUEST_BYTES,
        "sealed proof verification exceeds the ABI byte limit"
    );
    let value_len = 8 + 8 + 2 + VERIFY_RESULT_ID.len() + json.len();
    let mut wire =
        Vec::with_capacity(SEMANTIC_OP_HEADER_BYTES + VERIFY_SEMANTIC_KEY.len() + value_len);
    encode_semantic_op_header(&mut wire, VERIFY_OPCODE, VERIFY_SEMANTIC_KEY, value_len);
    wire.extend_from_slice(b"AOPV0001");
    wire.extend_from_slice(&sequence.to_le_bytes());
    wire.extend_from_slice(&(VERIFY_RESULT_ID.len() as u16).to_le_bytes());
    wire.extend_from_slice(VERIFY_RESULT_ID.as_bytes());
    wire.extend_from_slice(&json);
    Ok(wire)
}

fn decode_verify_reply(
    reply: &[u8],
    transactions: &[PublicFeeSealedTransaction<'_>],
    backend: VerificationBackend,
) -> Result<VerifiedFeeSealedBatch> {
    let mut result: Response =
        serde_json::from_slice(reply).context("invalid AOEM sealed proof response")?;
    result.validate_proof_only(backend)?;
    ensure!(
        result.fee_output_roles_authenticated == Some(false) && result.error_reason.is_none(),
        "AOEM sealed proof response differs from the proof-only contract"
    );
    let device_name = result.verification_device.take();
    let backend = match (
        result.route_id.as_deref(),
        result.backend_used.as_str(),
        device_name.as_deref(),
    ) {
        (Some("classic_confidential_cpu_fee_sealed_verify_v1"), "Cpu", None) => WalletBackend::Cpu,
        (Some("classic_confidential_cuda_fee_sealed_verify_v1"), "FullGpu", Some(device))
            if !device.is_empty() =>
        {
            WalletBackend::Cuda
        }
        (Some("classic_confidential_vulkan_fee_sealed_verify_v1"), "FullGpu", Some(device))
            if !device.is_empty() =>
        {
            WalletBackend::Vulkan
        }
        _ => bail!("AOEM sealed proof response has inconsistent route or device"),
    };
    let mut verified =
        result.into_verified_transactions(transactions.iter().map(|tx| tx.context()))?;
    for (transaction, request) in verified.iter_mut().zip(transactions) {
        transaction.fee_sealed_output_ordinals = Some(resolve_output_ordinals(
            transaction.outputs(),
            request.transaction.statement,
        )?);
    }
    Ok(VerifiedFeeSealedBatch {
        transactions: verified,
        backend,
        device_name,
    })
}

fn resolve_output_ordinals(
    outputs: &[super::PublicOutput],
    statement: &FeeSealedStatement,
) -> Result<FeeSealedOutputOrdinals> {
    let ordinal = |commitment| -> Result<usize> {
        let mut matches = outputs
            .iter()
            .enumerate()
            .filter(|(_, output)| output.commitment == commitment);
        let (position, _) = matches
            .next()
            .context("sealed fee commitment is missing from verified outputs")?;
        ensure!(
            matches.next().is_none(),
            "sealed fee commitment matches more than one verified output"
        );
        Ok(position)
    };
    let transfer = ordinal(statement.transfer_amount)?;
    let service_budget = ordinal(statement.service_budget)?;
    let network_budget = ordinal(statement.network_budget)?;
    let roles = [transfer, service_budget, network_budget];
    ensure!(
        transfer != service_budget
            && transfer != network_budget
            && service_budget != network_budget,
        "sealed fee roles refer to the same verified output"
    );
    let unclassified_output = (outputs.len() == 4)
        .then(|| (0..outputs.len()).find(|ordinal| !roles.contains(ordinal)))
        .flatten();
    Ok(FeeSealedOutputOrdinals {
        transfer,
        service_budget,
        network_budget,
        unclassified_output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classic_privacy::{RingMember, RING_SIZE};
    use serde_json::json;

    #[test]
    fn sealed_verification_encodes_the_unified_semantic_request() {
        let statement = FeeSealedStatement {
            spend_binding: [1; 32],
            transfer_amount: [2; 32],
            rounded_quote: [3; 32],
            charged_fee: [4; 32],
            authorized_cap: [5; 32],
            service_budget: [6; 32],
            network_budget: [7; 32],
        };
        let rings = [TrustedRing {
            members: std::array::from_fn(|index| RingMember {
                output_index: index as u64,
                public_key: [8; 32],
                commitment: [9; 32],
            }),
        }];
        let transactions = [PublicFeeSealedTransaction {
            transaction: FeeSealedTransaction {
                signed_transaction: &[0xab],
                statement: &statement,
                fee_proof: &[0xcd],
            },
            expected_domain: [10; 32],
            rings: &rings,
        }];
        let policy = WalletFeePolicy {
            rate_bps: 100,
            rounding: WalletFeeRounding::Floor,
            minimum: 0,
            maximum: u128::MAX,
            service_share_bps: 7000,
            split_remainder: WalletFeeSplitRemainder::Service,
        };
        let wire =
            encode_verify_request(9, &transactions, policy, VerificationBackend::CpuReference)
                .unwrap();
        let value_start = SEMANTIC_OP_HEADER_BYTES + VERIFY_SEMANTIC_KEY.len();
        assert_eq!(wire[13], 117);
        assert_eq!(
            &wire[SEMANTIC_OP_HEADER_BYTES..value_start],
            VERIFY_SEMANTIC_KEY
        );
        let value = &wire[value_start..];
        assert_eq!(&value[..8], b"AOPV0001");
        assert_eq!(&value[8..16], &9u64.to_le_bytes());
        assert_eq!(
            &value[16..18],
            &(VERIFY_RESULT_ID.len() as u16).to_le_bytes()
        );
        let payload: serde_json::Value =
            serde_json::from_slice(&value[18 + VERIFY_RESULT_ID.len()..]).unwrap();
        assert_eq!(payload["operation"], VERIFY_SEALED);
        assert_eq!(payload["backend"], "Cpu");
        assert_eq!(payload["fee_policy"]["maximum"], u128::MAX.to_string());
        assert_eq!(payload["fee_policy"]["split_remainder"], "Service");
        let tx = &payload["transactions"][0];
        assert_eq!(tx["transaction_hex"], "ab");
        assert_eq!(tx["fee_proof_hex"], "cd");
        assert_eq!(tx["fee_statement"]["network_budget"], json!(vec![7u8; 32]));
        assert_eq!(tx["context"]["expected_exact_fee"], 0);
        assert_eq!(
            tx["context"]["rings"][0]["members"]
                .as_array()
                .unwrap()
                .len(),
            RING_SIZE
        );
    }

    #[test]
    fn sealed_verification_demands_proof_only_flags_and_real_backend_route() {
        let mut reply = json!({
            "version": 2,
            "profile": PROFILE,
            "accepted": true,
            "proof_verified": true,
            "status": "Accepted",
            "backend_used": "Cpu",
            "route_id": "classic_confidential_cpu_fee_sealed_verify_v1",
            "state_materialized": false,
            "ledger_committed": false,
            "post_quantum": false,
            "ring_ledger_authorization_verified": false,
            "historical_double_spend_checked": false,
            "fee_output_roles_authenticated": false,
            "tx_results": []
        });
        let decode = |reply: &serde_json::Value, backend| {
            decode_verify_reply(&serde_json::to_vec(reply).unwrap(), &[], backend)
        };
        let cpu = decode(&reply, VerificationBackend::CpuReference).unwrap();
        assert_eq!(cpu.backend, WalletBackend::Cpu);
        assert!(cpu.device_name.is_none());
        assert!(decode(&reply, VerificationBackend::FullGpu).is_err());

        reply["backend_used"] = json!("FullGpu");
        reply["route_id"] = json!("classic_confidential_vulkan_fee_sealed_verify_v1");
        assert!(decode(&reply, VerificationBackend::FullGpu).is_err());
        reply["verification_device"] = json!("discrete GPU");
        let gpu = decode(&reply, VerificationBackend::FullGpu).unwrap();
        assert_eq!(gpu.backend, WalletBackend::Vulkan);

        reply["ledger_committed"] = json!(true);
        assert!(decode(&reply, VerificationBackend::FullGpu).is_err());
        reply["ledger_committed"] = json!(false);
        reply["fee_output_roles_authenticated"] = json!(true);
        assert!(decode(&reply, VerificationBackend::FullGpu).is_err());
        reply
            .as_object_mut()
            .unwrap()
            .remove("fee_output_roles_authenticated");
        assert!(decode(&reply, VerificationBackend::FullGpu).is_err());
    }

    #[test]
    fn sealed_verification_matches_fee_commitments_to_signed_output_ordinals() {
        let statement = FeeSealedStatement {
            spend_binding: [1; 32],
            transfer_amount: [2; 32],
            rounded_quote: [3; 32],
            charged_fee: [4; 32],
            authorized_cap: [5; 32],
            service_budget: [6; 32],
            network_budget: [7; 32],
        };
        let context = PublicFeeSealedTransaction {
            transaction: FeeSealedTransaction {
                signed_transaction: &[1],
                statement: &statement,
                fee_proof: &[2],
            },
            expected_domain: [9; 32],
            rings: &[],
        };
        let output = |commitment: u8| {
            json!({
                "public_key": vec![8u8; 32],
                "commitment": vec![commitment; 32],
                "encrypted_amount": vec![4u8; 8],
                "view_tag": 5
            })
        };
        let mut reply = json!({
            "version": 2,
            "profile": PROFILE,
            "accepted": true,
            "proof_verified": true,
            "status": "Accepted",
            "backend_used": "Cpu",
            "route_id": "classic_confidential_cpu_fee_sealed_verify_v1",
            "state_materialized": false,
            "ledger_committed": false,
            "post_quantum": false,
            "ring_ledger_authorization_verified": false,
            "historical_double_spend_checked": false,
            "fee_output_roles_authenticated": false,
            "tx_results": [{
                "accepted": true,
                "proof_verified": true,
                "verification": {
                    "transaction_hash": vec![10u8; 32],
                    "transaction_public_key": vec![11u8; 32],
                    "domain": vec![9u8; 32],
                    "exact_fee": 0,
                    "key_images": [],
                    "outputs": [output(12), output(7), output(2), output(6)]
                }
            }]
        });
        let decode = |reply: &serde_json::Value| {
            decode_verify_reply(
                &serde_json::to_vec(reply).unwrap(),
                std::slice::from_ref(&context),
                VerificationBackend::CpuReference,
            )
        };
        let batch = decode(&reply).unwrap();
        let tx = &batch.transactions[0];
        assert_eq!(tx.transaction_public_key().unwrap(), [11; 32]);
        assert_eq!(
            tx.fee_sealed_output_ordinals().unwrap(),
            FeeSealedOutputOrdinals {
                transfer: 2,
                service_budget: 3,
                network_budget: 1,
                unclassified_output: Some(0),
            }
        );
        let append_output = |reply: &mut serde_json::Value, row| {
            reply["tx_results"][0]["verification"]["outputs"]
                .as_array_mut()
                .unwrap()
                .push(row);
        };
        append_output(&mut reply, output(13));
        assert!(decode(&reply).unwrap().transactions[0]
            .fee_sealed_output_ordinals()
            .unwrap()
            .unclassified_output
            .is_none());
        append_output(&mut reply, output(7));
        assert!(decode(&reply).is_err());
        reply["tx_results"][0]["verification"]["outputs"] =
            json!([output(12), output(7), output(2), output(13)]);
        assert!(decode(&reply).is_err());
    }
}
