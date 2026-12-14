use crate::{
    founder_enrollment_request, prepare_device_command, prepare_first_enrollment,
    prepare_registration, ApplicationGrantIntentV1, FirstEnrollmentRequest,
    FounderEnrollmentRequest, RegistrationRequest, ABI_VERSION,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{ptr, slice};

// JSON byte arrays use at most four bytes per byte, plus named fields.
pub(crate) const MAX_REQUEST_JSON_BYTES: usize =
    4 * novovm_protocol::native_economics::MAX_ECONOMIC_ENROLLMENT_BYTES + 4096;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    NovochatLocalDeviceScope {
        chain_id: u64,
        genesis: [u8; 32],
        identity: crate::UcaIdentityIdV1,
        device_public_key: Vec<u8>,
    },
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
    PrepareFounderEnrollment {
        request: FounderEnrollmentRequest,
        root_public_key: Vec<u8>,
        device_public_key: Vec<u8>,
    },
    EncodeFounderEnrollment {
        request: FounderEnrollmentRequest,
        root_public_key: Vec<u8>,
        device_public_key: Vec<u8>,
        root_signature: Vec<u8>,
        device_signature: Vec<u8>,
        receiving_signature: Vec<u8>,
    },
    PreparePaidEnrollment {
        request: crate::PaidEnrollmentRequest,
    },
    EncodePaidEnrollment {
        request: crate::PaidEnrollmentRequest,
        root_signature: Vec<u8>,
        device_signature: Vec<u8>,
        receiving_signature: Vec<u8>,
        sponsor: Option<crate::SignedEnrollmentSponsorV1>,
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
    DeviceScope {
        selector: crate::ApplicationGrantSelectorV1,
    },
    Sign {
        request: crate::SigningRequest,
    },
    SignFirstEnrollment {
        root: crate::SigningRequest,
        device: crate::SigningRequest,
    },
    SignPaidEnrollment {
        #[serde(flatten)]
        requests: crate::PaidEnrollmentSigningRequests,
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
        Request::NovochatLocalDeviceScope {
            chain_id,
            genesis,
            identity,
            device_public_key,
        } => Response::DeviceScope {
            selector: crate::novochat_local_device_selector(
                chain_id,
                genesis,
                identity,
                &device_public_key,
            )?,
        },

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
        Request::PrepareFounderEnrollment {
            request,
            root_public_key,
            device_public_key,
        } => {
            let request =
                founder_enrollment_request(request, &root_public_key, &device_public_key)?;
            let (_, requests) = crate::prepare_paid_enrollment(request)?;
            Response::SignPaidEnrollment { requests }
        }
        Request::EncodeFounderEnrollment {
            request,
            root_public_key,
            device_public_key,
            root_signature,
            device_signature,
            receiving_signature,
        } => {
            let request =
                founder_enrollment_request(request, &root_public_key, &device_public_key)?;
            Response::Encoded {
                command: crate::encode_paid_enrollment(
                    request,
                    root_signature,
                    device_signature,
                    receiving_signature,
                    None,
                )?,
            }
        }
        Request::PreparePaidEnrollment { request } => {
            let (_, requests) = crate::prepare_paid_enrollment(request)?;
            Response::SignPaidEnrollment { requests }
        }
        Request::EncodePaidEnrollment {
            request,
            root_signature,
            device_signature,
            receiving_signature,
            sponsor,
        } => Response::Encoded {
            command: crate::encode_paid_enrollment(
                request,
                root_signature,
                device_signature,
                receiving_signature,
                sponsor,
            )?,
        },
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

    #[test]
    fn novochat_local_scope_round_trips_into_the_signed_enrollment() -> Result<()> {
        let registration = RegistrationRequest {
            chain_id: 17,
            genesis: [7; 32],
            valid_from_height: 2,
            valid_until_height: 15,
        };
        let root = vec![1; novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES];
        let device = vec![2; novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES];
        let identity = crate::registration_intent(registration, &root)?.identity;
        let output: serde_json::Value =
            serde_json::from_slice(&execute(&serde_json::to_vec(&serde_json::json!({
                "operation": "novochat_local_device_scope",
                "chain_id": registration.chain_id,
                "genesis": registration.genesis,
                "identity": identity,
                "device_public_key": device,
            }))?)?)?;
        let scope: crate::ApplicationGrantSelectorV1 =
            serde_json::from_value(output["selector"].clone())?;
        let request = FirstEnrollmentRequest {
            registration,
            application: scope.application,
            service: scope.service,
            expires_at_height: crate::APPLICATION_GRANT_NO_EXPIRY,
        };
        let (signed, _) = prepare_first_enrollment(request, &root, &device)?;
        assert_eq!(signed.intent.device_scope, scope);
        let grants = signed.intent.economic_device_grants(&device, false)?;
        assert_eq!(grants.len(), 2);
        assert_eq!(
            grants[1].selector,
            crate::ApplicationGrantSelectorV1::novonet_self_device(
                registration.chain_id,
                registration.genesis,
                identity,
                &device,
            )
        );
        Ok(())
    }

    use crate::SignedUcaFirstEnrollmentV1;
    use novovm_protocol::uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
    use serde_json::{json, Value};

    #[test]
    fn paid_enrollment_abi_binds_receiving_and_voucher_to_one_uca() -> Result<()> {
        use crate::{AccountId, EnrollmentSponsorIntent, SignedEconomicEnrollmentV1};
        let coupon_key = vec![7; MLDSA65_PUBLIC_KEY_BYTES];
        let fee = EnrollmentSponsorIntent::for_voucher(
            17,
            &[7; 32],
            novovm_protocol::uca_spend::spend_key_ref_v1(&coupon_key)?,
        )?;
        let mut request = json!({
            "operation": "prepare_paid_enrollment",
            "request": {
                "first_enrollment": {
                    "registration": {
                        "chain_id": 17, "genesis": vec![7; 32],
                        "valid_from_height": 2, "valid_until_height": 18
                    },
                    "application": vec![8; 32], "service": vec![9; 32],
                    "expires_at_height": 0
                },
                "root_public_key": vec![1; MLDSA65_PUBLIC_KEY_BYTES],
                "device_public_key": vec![2; MLDSA65_PUBLIC_KEY_BYTES],
                "receiving_public_key": vec![3; MLDSA65_PUBLIC_KEY_BYTES],
                "treasury_account": AccountId::Bytes32([8; 32]),
                "sponsor": fee,
            }
        });
        let mut legacy = request.clone();
        legacy["request"]["treasury_account"] = json!(crate::AccountId::Bytes20([8; 20]));
        assert!(execute(&serde_json::to_vec(&legacy)?).is_err());
        let prepared: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&request)?)?)?;
        assert_eq!(prepared["result"], "sign_paid_enrollment");
        assert_eq!(prepared["device"]["message"], prepared["root"]["message"]);
        let mut redirected = request.clone();
        redirected["request"]["receiving_public_key"] = json!(vec![4; MLDSA65_PUBLIC_KEY_BYTES]);
        let changed: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&redirected)?)?)?;
        assert_ne!(changed["root"]["message"], prepared["root"]["message"]);
        assert_ne!(
            changed["sponsor"]["message"],
            prepared["sponsor"]["message"]
        );
        request["operation"] = json!("encode_paid_enrollment");
        request["root_signature"] = json!(vec![255; MLDSA65_SIGNATURE_BYTES]);
        request["device_signature"] = json!(vec![255; MLDSA65_SIGNATURE_BYTES]);
        request["receiving_signature"] = json!(vec![255; MLDSA65_SIGNATURE_BYTES]);
        request["sponsor"] = json!({
            "intent": fee,
            "public_key": coupon_key,
            "signature": vec![255; MLDSA65_SIGNATURE_BYTES],
        });
        let encoded: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&request)?)?)?;
        let wire: Vec<u8> = serde_json::from_value(encoded["command"].clone())?;
        assert_eq!(
            SignedEconomicEnrollmentV1::decode(&wire)?
                .sponsor
                .unwrap()
                .intent,
            fee
        );
        Ok(())
    }

    #[test]
    fn founder_command_abi_uses_h1_and_perpetual_self_device_scope() -> Result<()> {
        use novovm_protocol::uca_application::ApplicationGrantSelectorV1;

        let device_public_key = vec![2; MLDSA65_PUBLIC_KEY_BYTES];
        let mut request = json!({
            "operation": "prepare_founder_enrollment",
            "request": {
                "chain_id": 17, "genesis": vec![7; 32],
                "receiving_account": crate::AccountId::Bytes32([8; 32]),
                "treasury_account": crate::AccountId::Bytes32([9; 32]),
                "receiving_public_key": vec![5; MLDSA65_PUBLIC_KEY_BYTES],
            },
            "root_public_key": vec![1; MLDSA65_PUBLIC_KEY_BYTES],
            "device_public_key": device_public_key
        });
        let mut legacy = request.clone();
        legacy["request"]["receiving_account"] = json!(crate::AccountId::Bytes20([8; 20]));
        assert!(execute(&serde_json::to_vec(&legacy)?).is_err());
        let prepared: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&request)?)?)?;
        assert_eq!(prepared["result"], "sign_paid_enrollment");

        request["operation"] = json!("encode_founder_enrollment");
        request["root_signature"] = json!(vec![3; MLDSA65_SIGNATURE_BYTES]);
        request["device_signature"] = json!(vec![4; MLDSA65_SIGNATURE_BYTES]);
        request["receiving_signature"] = json!(vec![6; MLDSA65_SIGNATURE_BYTES]);
        let encoded: Value = serde_json::from_slice(&execute(&serde_json::to_vec(&request)?)?)?;
        let command: Vec<u8> = serde_json::from_value(encoded["command"].clone())?;
        let economic = crate::SignedEconomicEnrollmentV1::decode(&command)?;
        let (signed, binding) = economic.check_shape()?;
        assert_eq!(
            economic.founder_asset_account,
            Some(crate::AccountId::Bytes32([8; 32]))
        );
        assert!(economic.sponsor.is_none());
        let registration = &signed.intent.registration;
        assert_eq!(registration.valid_from_height, 1);
        assert_eq!(registration.valid_until_height, 2);
        assert_eq!(
            signed.intent.expires_at_height,
            crate::APPLICATION_GRANT_NO_EXPIRY
        );
        assert_eq!(
            signed.intent.device_scope,
            ApplicationGrantSelectorV1::novonet_self_device(
                registration.chain_id,
                registration.genesis,
                registration.identity.clone(),
                &device_public_key,
            ),
        );
        assert_eq!(
            prepared["root"]["message"],
            json!(
                crate::SignedEconomicEnrollmentV1::registration_signing_bytes(
                    &binding,
                    economic.treasury_account
                )?
            )
        );
        assert_eq!(prepared["device"]["message"], prepared["root"]["message"]);
        assert_ne!(prepared["root"]["context"], prepared["device"]["context"]);
        Ok(())
    }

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
