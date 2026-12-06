use crate::{
    prepare_device_command, prepare_first_enrollment, prepare_registration,
    ApplicationGrantIntentV1, FirstEnrollmentRequest, RegistrationRequest, ABI_VERSION,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{ptr, slice};

pub(crate) const MAX_REQUEST_JSON_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    PrepareDeviceChallenge {
        domain: crate::LoginDomain,
        challenge: crate::DeviceChallenge,
    },
    PrepareRegistration {
        request: RegistrationRequest,
        public_key: Vec<u8>,
    },
    EncodeRegistration {
        request: RegistrationRequest,
        public_key: Vec<u8>,
        signature: Vec<u8>,
    },
    PrepareFirstEnrollment {
        request: FirstEnrollmentRequest,
        root_public_key: Vec<u8>,
        device_public_key: Vec<u8>,
    },
    EncodeFirstEnrollment {
        request: FirstEnrollmentRequest,
        root_public_key: Vec<u8>,
        device_public_key: Vec<u8>,
        root_signature: Vec<u8>,
        device_signature: Vec<u8>,
    },
    PrepareDeviceCommand {
        intent: ApplicationGrantIntentV1,
        public_key: Vec<u8>,
    },
    EncodeDeviceCommand {
        intent: ApplicationGrantIntentV1,
        public_key: Vec<u8>,
        signature: Vec<u8>,
    },
}

#[derive(Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum Response {
    Sign {
        request: crate::SigningRequest,
    },
    SignFirstEnrollment {
        root: crate::SigningRequest,
        device: crate::SigningRequest,
    },
    Encoded {
        command: Vec<u8>,
    },
}

pub(crate) fn execute(input: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        input.len() <= MAX_REQUEST_JSON_BYTES,
        "UCA request too large"
    );
    let response = match serde_json::from_slice(input)? {
        Request::PrepareDeviceChallenge { domain, challenge } => Response::Sign {
            request: challenge.signing_request(domain),
        },
        Request::PrepareRegistration {
            request,
            public_key,
        } => Response::Sign {
            request: prepare_registration(request, &public_key)?.1,
        },
        Request::EncodeRegistration {
            request,
            public_key,
            signature,
        } => {
            let (mut pending, _) = prepare_registration(request, &public_key)?;
            pending.signature = signature;
            Response::Encoded {
                command: pending.encode()?,
            }
        }
        Request::PrepareFirstEnrollment {
            request,
            root_public_key,
            device_public_key,
        } => {
            let (_, [root, device]) =
                prepare_first_enrollment(request, &root_public_key, &device_public_key)?;
            Response::SignFirstEnrollment { root, device }
        }
        Request::EncodeFirstEnrollment {
            request,
            root_public_key,
            device_public_key,
            root_signature,
            device_signature,
        } => {
            let (mut pending, _) =
                prepare_first_enrollment(request, &root_public_key, &device_public_key)?;
            pending.root_signature = root_signature;
            pending.device_signature = device_signature;
            Response::Encoded {
                command: pending.encode()?,
            }
        }
        Request::PrepareDeviceCommand { intent, public_key } => Response::Sign {
            request: prepare_device_command(intent, &public_key)?.1,
        },
        Request::EncodeDeviceCommand {
            intent,
            public_key,
            signature,
        } => {
            let (mut pending, _) = prepare_device_command(intent, &public_key)?;
            pending.signature = signature;
            Response::Encoded {
                command: pending.encode()?,
            }
        }
    };
    Ok(serde_json::to_vec(&response)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SignedUcaFirstEnrollmentV1;
    use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
    use serde_json::{json, Value};

    #[test]
    fn shared_command_abi_prepares_and_encodes_one_first_enrollment() -> Result<()> {
        let mut request = json!({
            "operation": "prepare_first_enrollment",
            "request": {
                "registration": {
                    "chain_id": 17, "genesis": vec![7; 32],
                    "valid_from_height": 21, "valid_until_height": 28
                },
                "application": vec![8; 32], "service": vec![9; 32],
                "expires_at_height": crate::APPLICATION_GRANT_NO_EXPIRY
            },
            "root_public_key": vec![1; MLDSA65_PUBLIC_KEY_BYTES],
            "device_public_key": vec![2; MLDSA65_PUBLIC_KEY_BYTES]
        });
        let prepared: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&request)?)?)?;
        assert_eq!(prepared["result"], "sign_first_enrollment");
        assert_eq!(prepared["root"]["message"], prepared["device"]["message"]);
        assert_ne!(prepared["root"]["context"], prepared["device"]["context"]);
        request["operation"] = json!("encode_first_enrollment");
        request["root_signature"] = json!(vec![3; MLDSA65_SIGNATURE_BYTES]);
        assert!(execute(&serde_json::to_vec(&request)?).is_err());
        request["device_signature"] = json!(vec![4; MLDSA65_SIGNATURE_BYTES]);
        let encoded: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&request)?)?)?;
        assert_eq!(encoded["result"], "encoded");
        let command: Vec<u8> = serde_json::from_value(encoded["command"].clone())?;
        let signed = SignedUcaFirstEnrollmentV1::decode(&command)?;
        assert_eq!(
            json!(signed.intent.signing_bytes()?),
            prepared["root"]["message"]
        );
        assert_eq!(signed.encode()?, command);
        Ok(())
    }
}

#[repr(C)]
pub struct UcaBuffer {
    data: *mut u8,
    len: usize,
}

#[no_mangle]
pub extern "C" fn novovm_uca_abi_version() -> u32 {
    ABI_VERSION
}

/// # Safety
/// The input must remain readable for its stated size and `output` writable,
/// aligned, and disjoint from input. A successful output must be freed once.
#[no_mangle]
pub unsafe extern "C" fn novovm_uca_command_v1(
    input: *const u8,
    input_len: usize,
    output: *mut UcaBuffer,
) -> i32 {
    if output.is_null() {
        return 1;
    }
    unsafe {
        output.write(UcaBuffer {
            data: ptr::null_mut(),
            len: 0,
        })
    };
    if input.is_null() || input_len == 0 || input_len > MAX_REQUEST_JSON_BYTES {
        return 1;
    }
    let result =
        std::panic::catch_unwind(|| execute(unsafe { slice::from_raw_parts(input, input_len) }));
    match result {
        Ok(Ok(bytes)) => {
            let bytes = bytes.into_boxed_slice();
            let len = bytes.len();
            let data = Box::into_raw(bytes).cast::<u8>();
            unsafe { output.write(UcaBuffer { data, len }) };
            0
        }
        Ok(Err(_)) => 1,
        Err(_) => 2,
    }
}

/// # Safety
/// The buffer must be a successful result from the command function, with
/// its original pointer and length, and must not have been freed before.
#[no_mangle]
pub unsafe extern "C" fn novovm_uca_buffer_free(buffer: UcaBuffer) {
    if !buffer.data.is_null() {
        let bytes = ptr::slice_from_raw_parts_mut(buffer.data, buffer.len);
        drop(unsafe { Box::from_raw(bytes) });
    }
}
