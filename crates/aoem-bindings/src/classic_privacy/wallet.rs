//! Local wallet construction, signing and proving through AOEM semantic dispatch.
//! Only signed bytes belong in an outgoing node request.

use super::{
    encode_semantic_op_header, FeeSealedStatement, FeeSealedTransaction, OwnershipHistoryContext,
    OwnershipHistoryOrigin, TrustedRing,
    MAX_FEE_PROOF_BYTES, MAX_INPUTS, MAX_OUTPUTS, MAX_TRANSACTION_BYTES, RING_SIZE,
    SEMANTIC_OP_HEADER_BYTES,
};
use crate::{AoemDyn, AoemHandle};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::num::NonZeroUsize;
use zeroize::Zeroizing;

const SEMANTIC_KEY: &[u8] = b"compute.crypto.classic_wallet_build_transfer_v1";
const FEE_SEALED_CAPABILITY: &str = "compute_crypto_classic_wallet_fee_sealed_transfer_v1";
const OPCODE: u8 = 116;
const RESULT_ID: &str = "classic-wallet";
const MAX_RECORD_BYTES: usize = 4096;
const REQUEST_HEADER_BYTES: usize = 8 + 8 + 2 + 1 + 1 + 3 * 32;
const FEE_SEALED_POLICY_BYTES: usize = 2 + 1 + 16 + 16 + 2 + 1 + 8 + 3;
const RESULT_HEADER_BYTES: usize = 8 + 4 + 2 + 4;
const FEE_SEALED_RESULT_HEADER_BYTES: usize = RESULT_HEADER_BYTES + 2 + 7 * 32;
const OWNERSHIP_CAPABILITY: &str = "classic_wallet_nov_ownership_frame_v1";
const OWNERSHIP_HEADER_BYTES: usize = FEE_SEALED_RESULT_HEADER_BYTES + 4 + 32;
const MAX_OWNERSHIP_PROOF_BYTES: usize = 1024 * 1024;
const MAX_OWNERSHIP_CONTEXT_BYTES: usize = 1024 * 1024;
const MAX_DEVICE_NAME_BYTES: usize = 255;
const BASIS_POINTS: u16 = 10_000;

pub struct LocalSpend<'a> {
    pub private_record: &'a [u8],
    pub authenticated_ring: &'a TrustedRing,
    pub signer_index: usize,
}

#[repr(C)]
pub struct LocalPayment {
    pub public_spend_key: [u8; 32],
    pub public_view_key: [u8; 32],
    pub amount: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WalletBackend {
    Cpu,
    Cuda,
    Vulkan,
}

pub struct SignedWalletTransfer {
    pub bytes: Vec<u8>,
    pub backend: WalletBackend,
    pub device_name: String,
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

/// Fee policy from the wallet's authenticated chain state.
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

/// Holder's private cap and the roles of the three caller-supplied payments.
/// AOEM derives the budget values from the authenticated policy and transfer.
pub struct WalletFeeSeal {
    pub policy: WalletFeePolicy,
    pub authorized_cap: u64,
    pub transfer_ordinal: u8,
    pub service_ordinal: u8,
    pub network_ordinal: u8,
}

pub struct SignedFeeSealedWalletTransfer {
    pub bytes: Vec<u8>,
    pub statement: FeeSealedStatement,
    pub fee_proof: Vec<u8>,
    pub backend: WalletBackend,
    pub device_name: String,
}

impl SignedFeeSealedWalletTransfer {
    pub fn as_sealed_transaction(&self) -> FeeSealedTransaction<'_> {
        FeeSealedTransaction {
            signed_transaction: &self.bytes,
            statement: &self.statement,
            fee_proof: &self.fee_proof,
        }
    }
}

/// Public data recovered from the authenticated parent for local NOV proving.
/// Supply origins once in ascending global output-index order. Keep the two
/// signed commitments in `context` zero until AOEM computes them from the spend.
#[derive(Serialize)]
pub struct WalletFeeOwnership<'a> {
    pub context: &'a OwnershipHistoryContext,
    pub k: u32,
    pub evaluation_cache_bytes: Option<NonZeroUsize>,
    pub origins: &'a [OwnershipHistoryOrigin],
}

/// Signed spend and its detached public ownership proof. The proof binds the
/// fee-sealed body and authenticated parent, so the sealed body stays intact.
pub struct SignedOwnershipWalletTransfer {
    pub transfer: SignedFeeSealedWalletTransfer,
    pub statement_sha256: [u8; 32],
    pub ownership_proof: Vec<u8>,
}

/// Wallet-local AOEM context. Reuse it for further payments in the same wallet session.
/// A single mutable owner keeps the context's request sequence in dispatch order.
pub struct ClassicWalletSigner<'a> {
    handle: AoemHandle<'a>,
    sequence: u64,
    fee_sealed: bool,
    ownership: bool,
}

impl AoemDyn {
    pub fn classic_wallet_signer(&self) -> Result<ClassicWalletSigner<'_>> {
        ensure!(
            self.supports_execute_ops_wire_v1() && self.supports_compute_result_take_v1(),
            "loaded AOEM package lacks semantic dispatch and result ownership"
        );
        let capabilities = self.capabilities()?;
        ensure!(
            capabilities
                .get("compute_crypto_classic_wallet_build_transfer_v1")
                .and_then(serde_json::Value::as_bool)
                == Some(true),
            "loaded AOEM package lacks the semantic classic wallet signer"
        );
        Ok(ClassicWalletSigner {
            handle: self.create_handle()?,
            sequence: 0,
            fee_sealed: capabilities
                .get(FEE_SEALED_CAPABILITY)
                .and_then(serde_json::Value::as_bool)
                == Some(true),
            ownership: capabilities
                .get(OWNERSHIP_CAPABILITY)
                .and_then(serde_json::Value::as_bool)
                == Some(true),
        })
    }

    /// Sign a single transfer. A retained signer can also sign subsequent payments.
    pub fn build_classic_wallet_transfer(
        &self,
        domain: [u8; 32],
        spend_key: &[u8; 32],
        view_key: &[u8; 32],
        inputs: &[LocalSpend<'_>],
        payments: &[LocalPayment],
        exact_fee: u64,
    ) -> Result<SignedWalletTransfer> {
        self.classic_wallet_signer()?
            .build_transfer(domain, spend_key, view_key, inputs, payments, exact_fee)
    }
}

impl ClassicWalletSigner<'_> {
    /// Sign locally with owned outputs. The wallet independently authenticates
    /// the ring data, chain domain and fee policy before signing.
    pub fn build_transfer(
        &mut self,
        domain: [u8; 32],
        spend_key: &[u8; 32],
        view_key: &[u8; 32],
        inputs: &[LocalSpend<'_>],
        payments: &[LocalPayment],
        exact_fee: u64,
    ) -> Result<SignedWalletTransfer> {
        let result = self.dispatch_transfer(
            domain,
            spend_key,
            view_key,
            inputs,
            payments,
            WalletFee::Exact(exact_fee),
        )?;
        decode_result(&result)
    }

    /// Construct and sign a transfer with a private fee-proof attachment.
    /// The wallet authenticates the ring, domain, fee policy and budget
    /// destinations before calling this method. AOEM generates the change.
    pub fn build_fee_sealed_transfer(
        &mut self,
        domain: [u8; 32],
        spend_key: &[u8; 32],
        view_key: &[u8; 32],
        inputs: &[LocalSpend<'_>],
        payments: &[LocalPayment],
        fee: &WalletFeeSeal,
    ) -> Result<SignedFeeSealedWalletTransfer> {
        ensure!(
            self.fee_sealed,
            "loaded AOEM package lacks the fee-sealed classic wallet signer"
        );
        let result = self.dispatch_transfer(
            domain,
            spend_key,
            view_key,
            inputs,
            payments,
            WalletFee::Sealed(fee),
        )?;
        decode_fee_sealed_result(&result)
    }

    /// Sign once and produce an ownership proof for the same fee-sealed body.
    /// The wallet owns authentication of parent history and provisioned geometry.
    pub fn build_fee_sealed_with_ownership(
        &mut self,
        domain: [u8; 32],
        spend_key: &[u8; 32],
        view_key: &[u8; 32],
        inputs: &[LocalSpend<'_>],
        payments: &[LocalPayment],
        fee: &WalletFeeSeal,
        ownership: &WalletFeeOwnership<'_>,
    ) -> Result<SignedOwnershipWalletTransfer> {
        ensure!(
            self.fee_sealed && self.ownership,
            "loaded AOEM package lacks local NOV ownership proof generation"
        );
        let result = self.dispatch_transfer(
            domain,
            spend_key,
            view_key,
            inputs,
            payments,
            WalletFee::Ownership(fee, ownership),
        )?;
        decode_ownership_result(&result)
    }

    fn dispatch_transfer(
        &mut self,
        domain: [u8; 32],
        spend_key: &[u8; 32],
        view_key: &[u8; 32],
        inputs: &[LocalSpend<'_>],
        payments: &[LocalPayment],
        fee: WalletFee<'_>,
    ) -> Result<Vec<u8>> {
        let sequence = self
            .sequence
            .checked_add(1)
            .context("wallet sequence exhausted")?;
        let wire = encode_request(sequence, domain, spend_key, view_key, inputs, payments, fee)?;
        self.sequence = sequence;
        let progress = self.handle.execute_ops_wire_v1(&wire);
        drop(wire);
        let progress = progress?;
        ensure!(
            progress.processed == 1 && progress.success == 1,
            "wallet signing did not complete"
        );
        let max_result = MAX_DEVICE_NAME_BYTES
            + MAX_TRANSACTION_BYTES
            + match fee {
                WalletFee::Exact(_) => RESULT_HEADER_BYTES,
                WalletFee::Sealed(_) => FEE_SEALED_RESULT_HEADER_BYTES + MAX_FEE_PROOF_BYTES,
                WalletFee::Ownership(..) => OWNERSHIP_HEADER_BYTES + MAX_FEE_PROOF_BYTES + MAX_OWNERSHIP_PROOF_BYTES,
            };
        self.handle
            .dynlib
            .take_compute_result(self.handle.raw, RESULT_ID, sequence, max_result)
    }
}

#[derive(Clone, Copy)]
enum WalletFee<'a> {
    Exact(u64),
    Sealed(&'a WalletFeeSeal),
    Ownership(&'a WalletFeeSeal, &'a WalletFeeOwnership<'a>),
}

fn validate_fee_seal(fee: &WalletFeeSeal, payments: usize) -> Result<()> {
    fee.policy.validate()?;
    let mut ordinals = [
        fee.transfer_ordinal,
        fee.service_ordinal,
        fee.network_ordinal,
    ];
    ordinals.sort_unstable();
    ensure!(
        payments == ordinals.len() && ordinals == [0, 1, 2],
        "fee-sealed wallet needs one transfer and two distinct budget outputs"
    );
    Ok(())
}

fn encode_request(
    sequence: u64,
    domain: [u8; 32],
    spend_key: &[u8; 32],
    view_key: &[u8; 32],
    inputs: &[LocalSpend<'_>],
    payments: &[LocalPayment],
    fee: WalletFee<'_>,
) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(
        (1..=MAX_INPUTS).contains(&inputs.len()) && (1..MAX_OUTPUTS).contains(&payments.len()),
        "wallet input or payment count outside the canonical bounds"
    );
    let history = match fee {
        WalletFee::Ownership(_, history) => {
            ensure!(
                (19..=25).contains(&history.k)
                    && !history.origins.is_empty()
                    && history.origins.len() <= inputs.len() * RING_SIZE
                    && history.origins.windows(2).all(|rows| rows[0].output_index < rows[1].output_index)
                    && history.context.signed_transaction_sha256 == [0; 32]
                    && history.context.origin_statement_commitment == [0; 32],
                "NOV ownership history is outside canonical bounds"
            );
            let bytes = serde_json::to_vec(history)?;
            ensure!(bytes.len() <= MAX_OWNERSHIP_CONTEXT_BYTES, "NOV ownership history is too large");
            bytes
        }
        _ => Vec::new(),
    };
    let (magic, fee_bytes) = match fee {
        WalletFee::Exact(_) => (b"AOWV0001", 8),
        WalletFee::Sealed(fee) => {
            validate_fee_seal(fee, payments.len())?;
            (b"AOWV0002", FEE_SEALED_POLICY_BYTES)
        }
        WalletFee::Ownership(fee, _) => {
            validate_fee_seal(fee, payments.len())?;
            (b"AOWV0003", FEE_SEALED_POLICY_BYTES + 4 + history.len())
        }
    };
    let mut value_len = REQUEST_HEADER_BYTES + fee_bytes + RESULT_ID.len() + payments.len() * 72;
    for input in inputs {
        ensure!(
            (1..=MAX_RECORD_BYTES).contains(&input.private_record.len())
                && input.signer_index < RING_SIZE,
            "invalid wallet record or signer position"
        );
        value_len += 3 + input.private_record.len() + RING_SIZE * 72;
    }
    // Reserve the whole buffer before copying private values. Growth could
    // otherwise free an unwiped allocation.
    let mut wire = Zeroizing::new(Vec::with_capacity(
        SEMANTIC_OP_HEADER_BYTES + SEMANTIC_KEY.len() + value_len,
    ));
    encode_semantic_op_header(&mut wire, OPCODE, SEMANTIC_KEY, value_len);
    wire.extend_from_slice(magic);
    wire.extend_from_slice(&sequence.to_le_bytes());
    wire.extend_from_slice(&(RESULT_ID.len() as u16).to_le_bytes());
    wire.extend_from_slice(&[inputs.len() as u8, payments.len() as u8]);
    wire.extend_from_slice(&domain);
    wire.extend_from_slice(spend_key);
    wire.extend_from_slice(view_key);
    match fee {
        WalletFee::Exact(exact_fee) => wire.extend_from_slice(&exact_fee.to_le_bytes()),
        WalletFee::Sealed(fee) | WalletFee::Ownership(fee, _) => {
            let policy = fee.policy;
            wire.extend_from_slice(&policy.rate_bps.to_le_bytes());
            wire.push(match policy.rounding {
                WalletFeeRounding::Floor => 0,
                WalletFeeRounding::Ceil => 1,
            });
            wire.extend_from_slice(&policy.minimum.to_le_bytes());
            wire.extend_from_slice(&policy.maximum.to_le_bytes());
            wire.extend_from_slice(&policy.service_share_bps.to_le_bytes());
            wire.push(match policy.split_remainder {
                WalletFeeSplitRemainder::Service => 0,
                WalletFeeSplitRemainder::Network => 1,
            });
            wire.extend_from_slice(&fee.authorized_cap.to_le_bytes());
            wire.extend_from_slice(&[
                fee.transfer_ordinal,
                fee.service_ordinal,
                fee.network_ordinal,
            ]);
        }
    }
    if !history.is_empty() {
        wire.extend_from_slice(&(history.len() as u32).to_le_bytes());
        wire.extend_from_slice(&history);
    }
    wire.extend_from_slice(RESULT_ID.as_bytes());
    for input in inputs {
        wire.push(input.signer_index as u8);
        wire.extend_from_slice(&(input.private_record.len() as u16).to_le_bytes());
        wire.extend_from_slice(input.private_record);
        for member in &input.authenticated_ring.members {
            wire.extend_from_slice(&member.output_index.to_le_bytes());
            wire.extend_from_slice(&member.public_key);
            wire.extend_from_slice(&member.commitment);
        }
    }
    for payment in payments {
        wire.extend_from_slice(&payment.public_spend_key);
        wire.extend_from_slice(&payment.public_view_key);
        wire.extend_from_slice(&payment.amount.to_le_bytes());
    }
    Ok(wire)
}

fn decode_result(result: &[u8]) -> Result<SignedWalletTransfer> {
    ensure!(
        result.len() >= RESULT_HEADER_BYTES && &result[..8] == b"AOWR0001",
        "invalid AOEM wallet result header"
    );
    let backend = decode_backend(&result[8..12])?;
    let name_len = usize::from(u16::from_le_bytes(result[12..14].try_into().unwrap()));
    let tx_len = u32::from_le_bytes(result[14..18].try_into().unwrap()) as usize;
    ensure!(
        name_len <= MAX_DEVICE_NAME_BYTES
            && (1..=MAX_TRANSACTION_BYTES).contains(&tx_len)
            && result.len() == RESULT_HEADER_BYTES + name_len + tx_len
            && (name_len == 0) == (backend == WalletBackend::Cpu),
        "invalid AOEM wallet result extent or device name"
    );
    let (device, bytes) = result[RESULT_HEADER_BYTES..].split_at(name_len);
    Ok(SignedWalletTransfer {
        bytes: bytes.to_vec(),
        backend,
        device_name: std::str::from_utf8(device)?.to_owned(),
    })
}

fn decode_backend(bytes: &[u8]) -> Result<WalletBackend> {
    Ok(match u32::from_le_bytes(bytes.try_into().unwrap()) {
        1 => WalletBackend::Cpu,
        2 => WalletBackend::Cuda,
        3 => WalletBackend::Vulkan,
        n => anyhow::bail!("unknown AOEM wallet backend {n}"),
    })
}

fn decode_fee_sealed_result(result: &[u8]) -> Result<SignedFeeSealedWalletTransfer> {
    ensure!(
        result.len() >= FEE_SEALED_RESULT_HEADER_BYTES && &result[..8] == b"AOWR0002",
        "invalid AOEM fee-sealed wallet result header"
    );
    decode_fee_sealed_fields(result, 20)
}

fn decode_ownership_result(result: &[u8]) -> Result<SignedOwnershipWalletTransfer> {
    ensure!(
        result.len() >= OWNERSHIP_HEADER_BYTES && &result[..8] == b"AOWR0003",
        "invalid AOEM ownership wallet result header"
    );
    let proof_bytes = u32::from_le_bytes(result[20..24].try_into().unwrap()) as usize;
    ensure!(
        (1..=MAX_OWNERSHIP_PROOF_BYTES).contains(&proof_bytes)
            && proof_bytes <= result.len() - OWNERSHIP_HEADER_BYTES,
        "AOEM ownership proof is outside the wire bounds"
    );
    let (sealed, ownership) = result.split_at(result.len() - proof_bytes);
    let transfer = decode_fee_sealed_fields(sealed, 56)?;
    Ok(SignedOwnershipWalletTransfer {
        transfer,
        statement_sha256: result[24..56].try_into().unwrap(),
        ownership_proof: ownership.to_vec(),
    })
}

fn decode_fee_sealed_fields(
    result: &[u8],
    commitments_start: usize,
) -> Result<SignedFeeSealedWalletTransfer> {
    let header_bytes = commitments_start + 7 * 32;
    let backend = decode_backend(&result[8..12])?;
    let name_len = usize::from(u16::from_le_bytes(result[12..14].try_into().unwrap()));
    let tx_len = u32::from_le_bytes(result[14..18].try_into().unwrap()) as usize;
    let proof_len = usize::from(u16::from_le_bytes(result[18..20].try_into().unwrap()));
    ensure!(
        name_len <= MAX_DEVICE_NAME_BYTES
            && (name_len == 0) == (backend == WalletBackend::Cpu)
            && (1..=MAX_TRANSACTION_BYTES).contains(&tx_len)
            && (1..=MAX_FEE_PROOF_BYTES).contains(&proof_len)
            && result.len() == header_bytes + name_len + tx_len + proof_len,
        "invalid AOEM fee-sealed wallet result extent or device name"
    );
    let commitment = |index: usize| {
        result[commitments_start + index * 32..commitments_start + (index + 1) * 32]
            .try_into()
            .unwrap()
    };
    let statement = FeeSealedStatement {
        spend_binding: commitment(0),
        transfer_amount: commitment(1),
        rounded_quote: commitment(2),
        charged_fee: commitment(3),
        authorized_cap: commitment(4),
        service_budget: commitment(5),
        network_budget: commitment(6),
    };
    let (device, payload) = result[header_bytes..].split_at(name_len);
    let (bytes, fee_proof) = payload.split_at(tx_len);
    Ok(SignedFeeSealedWalletTransfer {
        bytes: bytes.to_vec(),
        statement,
        fee_proof: fee_proof.to_vec(),
        backend,
        device_name: std::str::from_utf8(device)?.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classic_privacy::RingMember;

    #[test]
    fn ownership_receipt_requires_complete_detached_proof() {
        let digest = [18; 32];
        let mut frame = b"AOWR0003".to_vec();
        frame.extend_from_slice(&1u32.to_le_bytes()); // CPU
        frame.extend_from_slice(&0u16.to_le_bytes()); // no device name
        frame.extend_from_slice(&2u32.to_le_bytes());
        frame.extend_from_slice(&1u16.to_le_bytes());
        frame.extend_from_slice(&3u32.to_le_bytes());
        frame.extend_from_slice(&digest);
        frame.extend_from_slice(&[72; 7 * 32]);
        frame.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        let decoded = decode_ownership_result(&frame).unwrap();
        assert_eq!(decoded.statement_sha256, digest);
        assert_eq!(decoded.transfer.bytes, [1, 2]);
        assert_eq!(decoded.transfer.fee_proof, [3]);
        assert_eq!(decoded.ownership_proof, [4, 5, 6]);
        frame.pop();
        assert!(decode_ownership_result(&frame).is_err());
        frame.extend_from_slice(&[6, 7]);
        assert!(decode_ownership_result(&frame).is_err());
    }

    #[test]
    fn wallet_fee_sealed_request_preserves_legacy_payload_and_requires_all_roles() {
        let ring = TrustedRing {
            members: std::array::from_fn(|i| RingMember {
                output_index: i as u64,
                public_key: [11; 32],
                commitment: [12; 32],
            }),
        };
        let inputs = [LocalSpend {
            private_record: &[13, 14],
            authenticated_ring: &ring,
            signer_index: 1,
        }];
        let payments: [_; 3] = std::array::from_fn(|i| LocalPayment {
            public_spend_key: [15; 32],
            public_view_key: [16; 32],
            amount: i as u64,
        });
        let mut fee = WalletFeeSeal {
            policy: WalletFeePolicy {
                rate_bps: 30,
                rounding: WalletFeeRounding::Ceil,
                minimum: 250,
                maximum: 400,
                service_share_bps: 1234,
                split_remainder: WalletFeeSplitRemainder::Network,
            },
            authorized_cap: 300,
            transfer_ordinal: 2,
            service_ordinal: 0,
            network_ordinal: 1,
        };
        let encode =
            |fee| encode_request(9, [17; 32], &[18; 32], &[19; 32], &inputs, &payments, fee);
        let sealed = encode(WalletFee::Sealed(&fee)).unwrap();
        let exact = encode(WalletFee::Exact(3)).unwrap();
        let value_start = 13 + 36 + SEMANTIC_KEY.len();
        let policy_start = value_start + REQUEST_HEADER_BYTES;
        assert_eq!(&sealed[value_start..value_start + 8], b"AOWV0002");
        assert_eq!(&exact[value_start..value_start + 8], b"AOWV0001");
        assert_eq!(
            &sealed[value_start + 8..policy_start],
            &exact[value_start + 8..policy_start]
        );
        let wire_policy = &sealed[policy_start..policy_start + FEE_SEALED_POLICY_BYTES];
        assert_eq!(&wire_policy[..3], &[30, 0, 1]);
        assert_eq!(&wire_policy[3..19], &250u128.to_le_bytes());
        assert_eq!(&wire_policy[19..35], &400u128.to_le_bytes());
        assert_eq!(&wire_policy[35..38], &[210, 4, 1]);
        assert_eq!(&wire_policy[38..46], &300u64.to_le_bytes());
        assert_eq!(&wire_policy[46..], &[2, 0, 1]);
        assert_eq!(
            &sealed[policy_start + FEE_SEALED_POLICY_BYTES..],
            &exact[policy_start + 8..]
        );
        assert!(validate_fee_seal(&fee, 4).is_err());
        fee.network_ordinal = 2;
        assert!(validate_fee_seal(&fee, 3).is_err());
    }

    #[test]
    fn wallet_fee_sealed_result_parses_commitments_and_rejects_bad_extent() {
        let mut result = Vec::new();
        result.extend_from_slice(b"AOWR0002");
        result.extend_from_slice(&2u32.to_le_bytes());
        result.extend_from_slice(&3u16.to_le_bytes());
        result.extend_from_slice(&2u32.to_le_bytes());
        result.extend_from_slice(&1u16.to_le_bytes());
        for tag in 0..7 {
            result.extend_from_slice(&[tag; 32]);
        }
        result.extend_from_slice(b"GPU");
        result.extend_from_slice(&[13, 14, 15]);
        let decoded = decode_fee_sealed_result(&result).unwrap();
        assert_eq!(decoded.device_name, "GPU");
        assert_eq!(decoded.backend, WalletBackend::Cuda);
        assert_eq!(decoded.statement.spend_binding, [0; 32]);
        assert_eq!(decoded.statement.transfer_amount, [1; 32]);
        assert_eq!(decoded.statement.rounded_quote, [2; 32]);
        assert_eq!(decoded.statement.charged_fee, [3; 32]);
        assert_eq!(decoded.statement.authorized_cap, [4; 32]);
        assert_eq!(decoded.statement.service_budget, [5; 32]);
        assert_eq!(decoded.statement.network_budget, [6; 32]);
        assert_eq!(
            decoded.as_sealed_transaction().signed_transaction,
            &[13, 14]
        );
        assert_eq!(decoded.as_sealed_transaction().fee_proof, &[15]);
        assert!(decode_result(&result).is_err());
        assert!(decode_fee_sealed_result(&result[..result.len() - 1]).is_err());
        let mut cpu = result.clone();
        cpu[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(decode_fee_sealed_result(&cpu).is_err());
        cpu[12..14].copy_from_slice(&0u16.to_le_bytes());
        cpu.drain(FEE_SEALED_RESULT_HEADER_BYTES..FEE_SEALED_RESULT_HEADER_BYTES + 3);
        let decoded_cpu = decode_fee_sealed_result(&cpu).unwrap();
        assert_eq!(decoded_cpu.backend, WalletBackend::Cpu);
        assert!(decoded_cpu.device_name.is_empty());
        result.push(0);
        assert!(decode_fee_sealed_result(&result).is_err());
    }
}
