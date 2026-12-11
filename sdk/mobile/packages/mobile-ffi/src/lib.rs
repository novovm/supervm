//! Shared mobile ABI memory and error handling. Business rules stay in each SDK.
use std::{ptr, slice};
pub const MAX_INPUT_BYTES: usize = 128 * 1024;

#[repr(C)]
pub struct Buffer {
    data: *mut u8,
    len: usize,
}

pub type Handler = fn(&[u8]) -> Option<Vec<u8>>;

/// # Safety
/// Non-null input must describe a readable buffer of the stated length; output
/// must be aligned, writable, currently unowned and disjoint from the input.
pub unsafe fn call(input: *const u8, len: usize, output: *mut Buffer, execute: Handler) -> i32 {
    if output.is_null() {
        return 1;
    }
    unsafe {
        output.write(Buffer {
            data: ptr::null_mut(),
            len: 0,
        })
    };
    if input.is_null() || len == 0 || len > MAX_INPUT_BYTES {
        return 1;
    }
    let result = std::panic::catch_unwind(|| execute(unsafe { slice::from_raw_parts(input, len) }));
    match result {
        Ok(Some(bytes)) => {
            let bytes = bytes.into_boxed_slice();
            let len = bytes.len();
            let data = Box::into_raw(bytes).cast::<u8>();
            unsafe { output.write(Buffer { data, len }) };
            0
        }
        Ok(None) => 1,
        Err(_) => 2,
    }
}

/// # Safety
/// Free exactly once with the same module that returned the original buffer.
pub unsafe fn free(buffer: Buffer) {
    if !buffer.data.is_null() {
        let bytes = ptr::slice_from_raw_parts_mut(buffer.data, buffer.len);
        drop(unsafe { Box::from_raw(bytes) });
    }
}

#[cfg(target_os = "android")]
pub use jni;

#[cfg(target_os = "android")]
pub fn android_call(
    mut env: jni::JNIEnv<'_>,
    input: jni::objects::JByteArray<'_>,
    execute: Handler,
) -> jni::sys::jbyteArray {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let length = env.get_array_length(&input).ok()?;
        if length <= 0 || length as usize > MAX_INPUT_BYTES {
            return None;
        }
        let input = env.convert_byte_array(&input).ok()?;
        let output = execute(&input)?;
        Some(env.byte_array_from_slice(&output).ok()?.into_raw())
    }));
    match result {
        Ok(Some(array)) => array,
        Ok(None) => {
            let _ = env.throw_new(
                "java/lang/IllegalArgumentException",
                "Invalid NOVOVM SDK request",
            );
            ptr::null_mut()
        }
        Err(_) => {
            let _ = env.throw_new(
                "java/lang/IllegalStateException",
                "NOVOVM SDK internal error",
            );
            ptr::null_mut()
        }
    }
}
