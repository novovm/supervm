use crate::{parse_nov_decimal, AssetAccountLocator};
use novovm_sdk_mobile_ffi::Buffer;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ParseAmount { nov: String },
    ParseAssetAccount { number: String },
}

fn execute(bytes: &[u8]) -> Option<Vec<u8>> {
    let reply = match serde_json::from_slice(bytes).ok()? {
        Request::ParseAmount { nov } => {
            json!({"result":"amount", "base_units":parse_nov_decimal(&nov).ok()?.to_string()})
        }
        Request::ParseAssetAccount { number } => {
            let locator: AssetAccountLocator = number.parse().ok()?;
            json!({
                "result": "asset_account_locator",
                "identity_position": locator.identity_position().to_string(),
                "opening_position": locator.opening_position().to_string()
            })
        }
    };
    serde_json::to_vec(&reply).ok()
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

    #[test]
    fn mobile_dispatch_rejects_retired_transfer_before_payload_decode() {
        let request = br#"{"operation":"prepare_transfer","payment":{},"public_key":[]}"#;
        let Err(error) = serde_json::from_slice::<Request>(request) else {
            panic!("retired operation accepted");
        };
        assert!(error
            .to_string()
            .contains("unknown variant `prepare_transfer`"));
        assert!(execute(request).is_none());
    }
}
