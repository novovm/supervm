//! Local wallet construction, signing and proving using the loaded FULLMAX library.
//! Only signed bytes and public evidence belong in a node request.

use super::{RingMember, TrustedRing, MAX_INPUTS, MAX_OUTPUTS, MAX_TRANSACTION_BYTES};
use crate::AoemDyn;
use anyhow::{ensure, Context, Result};
use std::ptr;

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

#[repr(C)]
struct Spend {
    record: *const u8,
    len: usize,
    members: *const RingMember,
    count: usize,
    signer_index: u32,
}

#[repr(C)]
struct Request {
    domain: [u8; 32],
    spend_key: *const [u8; 32],
    view_key: *const [u8; 32],
    inputs: *const Spend,
    input_count: usize,
    payments: *const LocalPayment,
    payment_count: usize,
    exact_fee: u64,
}

#[repr(C)]
struct Route {
    backend: u32,
    device_name: [u8; 256],
}

type Build = unsafe extern "C" fn(*const Request, *mut *mut u8, *mut usize, *mut Route) -> i32;

impl AoemDyn {
    /// Sign locally with existing wallet openings. The caller owns key custody and
    /// independently authenticates the domain, rings and fee before passing them in.
    pub fn build_classic_wallet_transfer(
        &self,
        domain: [u8; 32],
        spend_key: &[u8; 32],
        view_key: &[u8; 32],
        inputs: &[LocalSpend<'_>],
        payments: &[LocalPayment],
        exact_fee: u64,
    ) -> Result<SignedWalletTransfer> {
        ensure!(
            (1..=MAX_INPUTS).contains(&inputs.len()) && (1..MAX_OUTPUTS).contains(&payments.len()),
            "wallet input or payment count outside the canonical bounds"
        );
        self.free
            .context("AOEM wallet output release function unavailable")?;
        // Older runtimes still support public verification. Resolve this optional
        // wallet-only export when the caller actually wants to sign.
        let build = unsafe {
            self._lib
                .get::<Build>(b"aoem_classic_wallet_build_transfer_v1")
        }
        .context("loaded AOEM package lacks the classic wallet signer")?;
        let mut spends = Vec::with_capacity(inputs.len());
        for i in inputs {
            ensure!(
                !i.private_record.is_empty() && i.signer_index < i.authenticated_ring.members.len(),
                "invalid wallet record or signer position"
            );
            spends.push(Spend {
                record: i.private_record.as_ptr(),
                len: i.private_record.len(),
                members: i.authenticated_ring.members.as_ptr(),
                count: i.authenticated_ring.members.len(),
                signer_index: i.signer_index as u32,
            });
        }
        let req = Request {
            domain,
            spend_key,
            view_key,
            inputs: spends.as_ptr(),
            input_count: spends.len(),
            payments: payments.as_ptr(),
            payment_count: payments.len(),
            exact_fee,
        };
        let mut out = ptr::null_mut();
        let mut len = 0;
        let mut route = Route {
            backend: 0,
            device_name: [0; 256],
        };
        // All borrowed record/key arrays outlive this synchronous call. Only
        // public signed bytes cross the owned-output boundary.
        let code = unsafe { build(&req, &mut out, &mut len, &mut route) };
        let bytes = self.copy_aoem_owned_bytes(out, len, "classic wallet")?;
        ensure!(
            code == 0,
            "AOEM classic wallet signing failed (status {code})"
        );
        ensure!(
            (1..=MAX_TRANSACTION_BYTES).contains(&bytes.len()),
            "invalid wallet transaction size"
        );
        let backend = match route.backend {
            1 => WalletBackend::Cpu,
            2 => WalletBackend::Cuda,
            3 => WalletBackend::Vulkan,
            n => anyhow::bail!("unknown AOEM wallet backend {n}"),
        };
        let device = std::ffi::CStr::from_bytes_until_nul(&route.device_name)
            .context("unterminated AOEM wallet device name")?;
        Ok(SignedWalletTransfer {
            bytes,
            backend,
            device_name: device.to_str()?.to_owned(),
        })
    }
}
