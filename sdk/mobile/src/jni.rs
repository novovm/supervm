use ::jni::{
    objects::{JByteArray, JClass},
    sys::{jbyteArray, jint},
    JNIEnv,
};
use std::ptr;

#[no_mangle]
pub extern "system" fn Java_org_novovm_uca_UcaSdk_nativeAbiVersion(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    crate::ABI_VERSION as jint
}

#[no_mangle]
pub extern "system" fn Java_org_novovm_uca_UcaSdk_nativeCommandV1(
    mut env: JNIEnv,
    _class: JClass,
    input: JByteArray,
) -> jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let length = env.get_array_length(&input)?;
        anyhow::ensure!(length > 0 && length as usize <= crate::ffi::MAX_REQUEST_JSON_BYTES);
        let bytes = env.convert_byte_array(&input)?;
        let reply = crate::ffi::execute(&bytes)?;
        Ok::<_, anyhow::Error>(env.byte_array_from_slice(&reply)?.into_raw())
    }));
    match result {
        Ok(Ok(array)) => array,
        Ok(Err(_)) => {
            let _ = env.throw_new(
                "java/lang/IllegalArgumentException",
                "Invalid NOVOVM UCA request",
            );
            ptr::null_mut()
        }
        Err(_) => {
            let _ = env.throw_new(
                "java/lang/IllegalStateException",
                "NOVOVM UCA internal error",
            );
            ptr::null_mut()
        }
    }
}
