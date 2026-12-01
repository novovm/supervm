use crate::{ReviewScope, ReviewedPayment};
use novovm_sdk_mobile_ffi::Buffer;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    chain_id: String,
    genesis: [u8; 32],
    payer: Vec<u8>,
    public_key: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    recipient: Vec<u8>,
    amount_base_units: String,
    max_fee_base_units: String,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Review {
        scope: Scope,
        transcript: Vec<u8>,
    },
    PrepareSignature {
        scope: Scope,
        transcript: Vec<u8>,
        approval: Approval,
    },
    Assemble {
        scope: Scope,
        transcript: Vec<u8>,
        approval: Approval,
        signature: Vec<u8>,
    },
}

impl Scope {
    fn review(&self, transcript: &[u8]) -> Option<ReviewedPayment> {
        ReviewedPayment::import(
            transcript,
            ReviewScope {
                chain_id: self.chain_id.parse().ok()?,
                genesis: self.genesis,
                payer: &self.payer,
                public_key: &self.public_key,
            },
        )
        .ok()
    }
}

impl Approval {
    fn approve(self, reviewed: ReviewedPayment) -> Option<crate::ApprovedPayment> {
        reviewed
            .approve(
                &self.recipient,
                self.amount_base_units.parse().ok()?,
                self.max_fee_base_units.parse().ok()?,
            )
            .ok()
    }
}

fn execute(bytes: &[u8]) -> Option<Vec<u8>> {
    let reply = match serde_json::from_slice(bytes).ok()? {
        Request::Review { scope, transcript } => {
            json!({"result":"review","payment":scope.review(&transcript)?.details()})
        }
        Request::PrepareSignature {
            scope,
            transcript,
            approval,
        } => {
            let approved = approval.approve(scope.review(&transcript)?)?;
            let (context, message) = approved.signing_request();
            json!({"result":"sign", "context": context, "message": message})
        }
        Request::Assemble {
            scope,
            transcript,
            approval,
            signature,
        } => {
            let assembled = approval
                .approve(scope.review(&transcript)?)?
                .assemble(signature)
                .ok()?;
            json!({"result":"assembled", "command": assembled})
        }
    };
    serde_json::to_vec(&reply).ok()
}

#[no_mangle]
pub extern "C" fn novovm_cold_wallet_abi_version() -> u32 {
    1
}

/// # Safety
/// See the release header for the input and output lifetime contract.
#[no_mangle]
pub unsafe extern "C" fn novovm_cold_wallet_call_v1(
    input: *const u8,
    len: usize,
    output: *mut Buffer,
) -> i32 {
    unsafe { novovm_sdk_mobile_ffi::call(input, len, output, execute) }
}

/// # Safety
/// Pass exactly the original buffer returned by this library, once.
#[no_mangle]
pub unsafe extern "C" fn novovm_cold_wallet_buffer_free(buffer: Buffer) {
    unsafe { novovm_sdk_mobile_ffi::free(buffer) }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_novovm_wallet_cold_ColdWalletSdk_nativeCall(
    env: novovm_sdk_mobile_ffi::jni::JNIEnv<'_>,
    _class: novovm_sdk_mobile_ffi::jni::objects::JClass<'_>,
    input: novovm_sdk_mobile_ffi::jni::objects::JByteArray<'_>,
) -> novovm_sdk_mobile_ffi::jni::sys::jbyteArray {
    novovm_sdk_mobile_ffi::android_call(env, input, execute)
}
