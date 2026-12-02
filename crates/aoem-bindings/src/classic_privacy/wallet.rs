//! Local wallet construction, signing and proving through AOEM semantic dispatch.
//! Only signed bytes belong in an outgoing node request.

use super::{TrustedRing, MAX_INPUTS, MAX_OUTPUTS, MAX_TRANSACTION_BYTES, RING_SIZE};
use crate::{AoemDyn, AoemHandle};
use anyhow::{ensure, Context, Result};
use zeroize::Zeroizing;

const SEMANTIC_KEY: &[u8] = b"compute.crypto.classic_wallet_build_transfer_v1";
const OPCODE: u8 = 116;
const RESULT_ID: &str = "classic-wallet";
const MAX_RECORD_BYTES: usize = 4096;
const REQUEST_HEADER_BYTES: usize = 8 + 8 + 2 + 1 + 1 + 3 * 32 + 8;
const RESULT_HEADER_BYTES: usize = 8 + 4 + 2 + 4;
const MAX_DEVICE_NAME_BYTES: usize = 255;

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

/// Wallet-local AOEM context. Reuse it for further payments in the same wallet session.
/// A single mutable owner keeps the context's request sequence in dispatch order.
pub struct ClassicWalletSigner<'a> {
    handle: AoemHandle<'a>,
    sequence: u64,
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
        let sequence = self
            .sequence
            .checked_add(1)
            .context("wallet sequence exhausted")?;
        let wire = encode_request(
            sequence, domain, spend_key, view_key, inputs, payments, exact_fee,
        )?;
        self.sequence = sequence;
        let progress = self.handle.execute_ops_wire_v1(&wire);
        drop(wire);
        let progress = progress?;
        ensure!(
            progress.processed == 1 && progress.success == 1,
            "wallet signing did not complete"
        );
        let result = self.handle.dynlib.take_compute_result(
            self.handle.raw,
            RESULT_ID,
            sequence,
            RESULT_HEADER_BYTES + MAX_DEVICE_NAME_BYTES + MAX_TRANSACTION_BYTES,
        )?;
        decode_result(&result)
    }
}

fn encode_request(
    sequence: u64,
    domain: [u8; 32],
    spend_key: &[u8; 32],
    view_key: &[u8; 32],
    inputs: &[LocalSpend<'_>],
    payments: &[LocalPayment],
    exact_fee: u64,
) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(
        (1..=MAX_INPUTS).contains(&inputs.len()) && (1..MAX_OUTPUTS).contains(&payments.len()),
        "wallet input or payment count outside the canonical bounds"
    );
    let mut value_len = REQUEST_HEADER_BYTES + RESULT_ID.len() + payments.len() * 72;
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
    let mut wire = Zeroizing::new(Vec::with_capacity(13 + 36 + SEMANTIC_KEY.len() + value_len));
    wire.extend_from_slice(b"AOV2\0");
    wire.extend_from_slice(&1u16.to_le_bytes());
    wire.extend_from_slice(&0u16.to_le_bytes());
    wire.extend_from_slice(&1u32.to_le_bytes());
    wire.extend_from_slice(&[OPCODE, 0, 0, 0]);
    wire.extend_from_slice(&(SEMANTIC_KEY.len() as u32).to_le_bytes());
    wire.extend_from_slice(&(value_len as u32).to_le_bytes());
    wire.extend_from_slice(&0i64.to_le_bytes());
    wire.extend_from_slice(&u64::MAX.to_le_bytes());
    wire.extend_from_slice(&0u64.to_le_bytes());
    wire.extend_from_slice(SEMANTIC_KEY);
    wire.extend_from_slice(b"AOWV0001");
    wire.extend_from_slice(&sequence.to_le_bytes());
    wire.extend_from_slice(&(RESULT_ID.len() as u16).to_le_bytes());
    wire.extend_from_slice(&[inputs.len() as u8, payments.len() as u8]);
    wire.extend_from_slice(&domain);
    wire.extend_from_slice(spend_key);
    wire.extend_from_slice(view_key);
    wire.extend_from_slice(&exact_fee.to_le_bytes());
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
    let backend = match u32::from_le_bytes(result[8..12].try_into().unwrap()) {
        1 => WalletBackend::Cpu,
        2 => WalletBackend::Cuda,
        3 => WalletBackend::Vulkan,
        n => anyhow::bail!("unknown AOEM wallet backend {n}"),
    };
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
