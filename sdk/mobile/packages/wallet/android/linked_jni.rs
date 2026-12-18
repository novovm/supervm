// No signing ABI. Only a linked v2 qualification frame can leave this boundary.
use std::ffi::c_void;
type Handle = *mut c_void;
extern "C" {
    fn nv_wallet_read(env: Handle, src: Handle, out: *mut u8, len: i32) -> i32;
    fn nv_wallet_copy(env: Handle, src: Handle, out: *mut u8, len: i32) -> i32;
    fn nv_wallet_result(env: Handle, frame: *const u8, len: i32) -> Handle;
}
#[no_mangle]
pub unsafe extern "system" fn Java_org_novovm_wallet_LinkedProver_nativeProve(
    env: Handle,
    _class: Handle,
    request: Handle,
    asset: Handle,
) -> Handle {
    std::panic::catch_unwind(|| {
        let mut pack = vec![0u8; 14_877_962];
        let mut data = zeroize::Zeroizing::new([0u8; 2723]);
        if nv_wallet_read(env, asset, pack.as_mut_ptr(), pack.len() as i32) == 0
            || nv_wallet_copy(env, request, data.as_mut_ptr(), data.len() as i32) == 0
        {
            return std::ptr::null_mut();
        }
        let frame = super::prove_inner("dense", &data[..], Some(pack));
        if frame.len() != 10_070 {
            return std::ptr::null_mut();
        }
        nv_wallet_result(env, frame.as_ptr(), frame.len() as i32)
    })
    .unwrap_or(std::ptr::null_mut())
}
