use crate::{parse_nov_decimal, AssetSpendAuthorityV3, TransferRequest};
use novovm_protocol::uca_receiving_number::{UcaAssetAccountNumberV1, UcaReceivingNumberV2};
use novovm_sdk_mobile_ffi::Buffer;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestTransfer {
    chain_id: String,
    genesis: [u8; 32],
    authority: AssetSpendAuthorityV3,
    payer: Vec<u8>,
    recipient: Vec<u8>,
    authorization_epoch: String,
    amount_base_units: String,
    max_fee_base_units: String,
    nonce: String,
    not_before_height: String,
    expires_at_height: String,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ParseAmount {
        nov: String,
    },
    ParseAssetAccount {
        number: String,
    },
    PrepareTransfer {
        payment: RequestTransfer,
        public_key: Vec<u8>,
    },
}

fn execute(bytes: &[u8]) -> Option<Vec<u8>> {
    let reply = match serde_json::from_slice(bytes).ok()? {
        Request::ParseAmount { nov } => {
            json!({"result":"amount", "base_units":parse_nov_decimal(&nov).ok()?.to_string()})
        }
        Request::ParseAssetAccount { number } => {
            let (identity, opening) = if let Ok(account) = number.parse::<UcaAssetAccountNumberV1>()
            {
                (account.identity(), account.opening())
            } else {
                let account = number.parse::<UcaReceivingNumberV2>().ok()?;
                (account.identity(), account.receiving())
            };
            json!({
                "result": "asset_account_locator",
                "identity_position": identity.to_string(),
                "opening_position": opening.to_string()
            })
        }
        Request::PrepareTransfer {
            payment,
            public_key,
        } => {
            let intent = TransferRequest {
                chain_id: payment.chain_id.parse().ok()?,
                genesis: payment.genesis,
                authority: payment.authority,
                payer: payment.payer,
                recipient: payment.recipient,
                authorization_epoch: payment.authorization_epoch.parse().ok()?,
                amount_base_units: payment.amount_base_units.parse().ok()?,
                max_fee_base_units: payment.max_fee_base_units.parse().ok()?,
                nonce: payment.nonce.parse().ok()?,
                not_before_height: payment.not_before_height.parse().ok()?,
                expires_at_height: payment.expires_at_height.parse().ok()?,
            }
            .into_intent(&public_key)
            .ok()?;
            json!({"result":"prepared", "transcript":intent.signing_bytes().ok()?})
        }
    };
    serde_json::to_vec(&reply).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_and_additional_asset_account_locators() {
        for (number, position) in [("301100301101", "301101"), ("406301100301121", "301121")] {
            let request = json!({"operation": "parse_asset_account", "number": number});
            let reply = execute(&serde_json::to_vec(&request).unwrap()).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&reply).unwrap(),
                json!({
                    "result": "asset_account_locator",
                    "identity_position": "301100",
                    "opening_position": position
                })
            );
        }
        assert!(
            execute(br#"{"operation":"parse_asset_account","number":"301100301121"}"#).is_none()
        );
    }
}

#[no_mangle]
pub extern "C" fn novovm_wallet_abi_version() -> u32 {
    1
}

/// # Safety
/// See the release header for the input and output lifetime contract.
#[no_mangle]
pub unsafe extern "C" fn novovm_wallet_call_v1(
    input: *const u8,
    len: usize,
    output: *mut Buffer,
) -> i32 {
    unsafe { novovm_sdk_mobile_ffi::call(input, len, output, execute) }
}

/// # Safety
/// Pass exactly the original buffer returned by this library, once.
#[no_mangle]
pub unsafe extern "C" fn novovm_wallet_buffer_free(buffer: Buffer) {
    unsafe { novovm_sdk_mobile_ffi::free(buffer) }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_novovm_wallet_WalletSdk_nativeCall(
    env: novovm_sdk_mobile_ffi::jni::JNIEnv<'_>,
    _class: novovm_sdk_mobile_ffi::jni::objects::JClass<'_>,
    input: novovm_sdk_mobile_ffi::jni::objects::JByteArray<'_>,
) -> novovm_sdk_mobile_ffi::jni::sys::jbyteArray {
    novovm_sdk_mobile_ffi::android_call(env, input, execute)
}
