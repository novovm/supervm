//! Offline Wallet SDK host binding for UCA asset accounts. The host retains account state and keys.
//! No enrollment or QA key generator is linked through this module.
use anyhow::{ensure, Result};
use novovm_aoem_crypto::AoemCrypto;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

fn bytes32(s: &[u8]) -> Result<[u8; 32]> {
    ensure!(s.len() == 64, "expected SHA-256 hex");
    let mut value = [0; 32];
    for (byte, pair) in value.iter_mut().zip(s.chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
    }
    Ok(value)
}

/// Use the immutable application-owned directory from the Wallet SDK AAR.
pub fn open(dir: &Path) -> Result<AoemCrypto> {
    let dir = dir.canonicalize()?;
    let lib = dir.join("libaoem_ffi.so");
    let params = dir.join("params/pasta-ipa-k13.params");
    ensure!(
        lib.canonicalize()? == lib
            && params.canonicalize()? == params
            && fs::metadata(&params)?.len() < 1024 * 1024
            && <[u8; 32]>::from(Sha256::digest(fs::read(params)?))
                == bytes32(b"76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876")?,
        "invalid Wallet SDK runtime directory or parameters"
    );
    AoemCrypto::open(
        &lib,
        bytes32(if novovm_protocol::private_nov_k13::SIX_RESEARCH {
            b"48003781731b7df836a1de53af21a913d7a7760814918f430cfe3817cdb1fbdf"
        } else {
            b"e4e9642e681381da106f2ca12a3e048b1d7264a18ba639258efbf46dbacb6c20"
        })?,
    )
}

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use novovm_protocol::private_nov::{PrivateNovFeePolicyV1, PrivateNovTransactionV1};
    use novovm_sdk_mobile_ffi::jni::objects::JByteArray;
    use novovm_sdk_mobile_ffi::jni::{
        objects::{JClass, JString},
        JNIEnv,
    };
    #[no_mangle]
    pub extern "system" fn Java_org_novovm_wallet_WalletSdk_verifyK13OfflineProof(
        mut env: JNIEnv<'_>,
        _: JClass<'_>,
        directory: JString<'_>,
        bytes: JByteArray<'_>,
        policy: JByteArray<'_>,
    ) -> u8 {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            ensure!(
                (1..=1048576).contains(&env.get_array_length(&bytes)?)
                    && (1..=128).contains(&env.get_array_length(&policy)?),
                "invalid lengths"
            );
            let dir: String = env.get_string(&directory)?.into();
            let bytes = env.convert_byte_array(&bytes)?;
            let policy = env.convert_byte_array(&policy)?;

            std::thread::Builder::new()
                .stack_size(32 * 1024 * 1024)
                .spawn(move || -> Result<()> {
                    let (tx, fee) = decode_check(&bytes, &policy)?;
                    let crypto = open(Path::new(&dir))?;
                    let mut session = crypto.open_nov_payment_verifier()?;
                    session.verify_k13_offline(&tx, &fee)?;
                    Ok(())
                })?
                .join()
                .map_err(|_| anyhow::anyhow!("worker stopped"))?
        }));
        u8::from(matches!(result, Ok(Ok(()))))
    }

    fn decode_check<'a>(
        bytes: &'a [u8],
        policy: &[u8],
    ) -> Result<(PrivateNovTransactionV1<'a>, PrivateNovFeePolicyV1)> {
        let tx = PrivateNovTransactionV1::decode(bytes, 1048576)?;
        ensure!(
            tx.public.outputs.len() == 3 && tx.encode(1048576)? == bytes,
            "noncanonical transaction"
        );
        let fields = postcard::from_bytes(policy)?;
        ensure!(
            postcard::to_allocvec(&fields)? == policy,
            "noncanonical fee"
        );
        let (vault, rate_bps, round_up, minimum, maximum) = fields;
        let fee = PrivateNovFeePolicyV1 {
            vault,
            rate_bps,
            round_up,
            minimum,
            maximum,
        };
        Ok((tx, fee))
    }
}
