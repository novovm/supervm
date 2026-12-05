use anyhow::{anyhow, bail, Context, Result};
use libloading::Library;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::fs;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use zeroize::Zeroize;

pub mod classic_privacy;
mod portable_receipt;
pub mod resident;

pub type AoemAbiVersion = unsafe extern "C" fn() -> u32;
pub type AoemVersionString = unsafe extern "C" fn() -> *const c_char;
pub type AoemGlobalInit = unsafe extern "C" fn() -> i32;
pub type AoemCapabilitiesJson = unsafe extern "C" fn() -> *const c_char;
pub type AoemRecommendParallelism = unsafe extern "C" fn(u64, u32, u64, f64) -> u32;
pub type AoemZkvmSupported = unsafe extern "C" fn() -> u32;
pub type AoemZkvmProveVerifyV1 =
    unsafe extern "C" fn(u32, *const u8, usize, *const u8, usize, *mut u32) -> i32;
pub type AoemZkvmTraceFibProveVerify = unsafe extern "C" fn(u32, u64, u64) -> i32;
pub type AoemMldsaSupported = unsafe extern "C" fn() -> u32;
pub type AoemMldsaPubkeySize = unsafe extern "C" fn(u32) -> u32;
pub type AoemMldsaSignatureSize = unsafe extern "C" fn(u32) -> u32;
pub type AoemMldsaSecretKeySize = unsafe extern "C" fn(u32) -> u32;
pub type AoemMldsaKeygenV1 =
    unsafe extern "C" fn(u32, *mut *mut u8, *mut usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemMldsaSignV1 =
    unsafe extern "C" fn(u32, *const u8, usize, *const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemMldsaVerify = unsafe extern "C" fn(
    u32,
    *const u8,
    usize,
    *const u8,
    usize,
    *const u8,
    usize,
    *mut u32,
) -> i32;
pub type AoemMldsaVerifyAuto =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *const u8, usize, *mut u32) -> i32;
pub type AoemSha256V1 = unsafe extern "C" fn(*const u8, usize, *mut u8) -> i32;
pub type AoemKeccak256V1 = unsafe extern "C" fn(*const u8, usize, *mut u8) -> i32;
pub type AoemBlake3256V1 = unsafe extern "C" fn(*const u8, usize, *mut u8) -> i32;
pub type AoemRingSignatureSupported = unsafe extern "C" fn() -> u32;
pub type AoemRingSignatureKeygenV1 =
    unsafe extern "C" fn(*mut *mut u8, *mut usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemRingSignatureSignWeb30V1 = unsafe extern "C" fn(
    *const u8,
    usize,
    u32,
    *const u8,
    usize,
    *const u8,
    usize,
    *const u8,
    usize,
    u64,
    u64,
    *mut *mut u8,
    *mut usize,
) -> i32;
pub type AoemRingSignatureVerifyWeb30V1 =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, u64, u64, *mut u32) -> i32;
pub type AoemRingSignatureVerifyBatchWeb30V1 =
    unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize, *mut u32) -> i32;
pub type AoemBulletproofProveBatchV1 =
    unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemBulletproofVerifyBatchV1 =
    unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize, *mut u32) -> i32;
pub type AoemGroth16ProveV1 = unsafe extern "C" fn(
    *const u8,
    usize,
    *mut *mut u8,
    *mut usize,
    *mut *mut u8,
    *mut usize,
    *mut *mut u8,
    *mut usize,
) -> i32;
pub type AoemGroth16ProveBatchV1 = unsafe extern "C" fn(
    *const u8,
    usize,
    *mut *mut u8,
    *mut usize,
    *mut *mut u8,
    *mut usize,
    *mut *mut u8,
    *mut usize,
) -> i32;
pub type AoemRingctProveBatchV1 =
    unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemRingctVerifyBatchV1 =
    unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize, *mut u32) -> i32;
pub type AoemGroth16VerifyV1 =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *const u8, usize, *mut u32) -> i32;
pub type AoemGroth16VerifyBatchV1 = unsafe extern "C" fn(
    *const u8,
    usize,
    *const u8,
    usize,
    *const u8,
    usize,
    *mut *mut u8,
    *mut usize,
    *mut u32,
) -> i32;
pub type AoemBulletproofProveV1 =
    unsafe extern "C" fn(u64, u64, u32, *mut *mut u8, *mut usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemBulletproofVerifyV1 =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, u32, *mut u32) -> i32;
pub type AoemRingctProveV1 =
    unsafe extern "C" fn(*const u8, usize, u64, u64, u32, *mut *mut u8, *mut usize) -> i32;
pub type AoemRingctVerifyV1 = unsafe extern "C" fn(*const u8, usize, u32, *mut u32) -> i32;
pub type AoemKmsSignV1 =
    unsafe extern "C" fn(u32, *const u8, usize, *const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemHsmSignV1 =
    unsafe extern "C" fn(u32, *const u8, usize, *const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemExecute =
    unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemExecuteBatch =
    unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemEd25519VerifyV1 =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *const u8, usize, *mut u32) -> i32;
pub type AoemSecp256k1VerifyV1 =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *const u8, usize, *mut u32) -> i32;
pub type AoemSecp256k1RecoverPubkeyV1 =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut *mut u8, *mut usize) -> i32;
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemEd25519VerifyItemV1 {
    pub pubkey_ptr: *const u8,
    pub pubkey_len: usize,
    pub message_ptr: *const u8,
    pub message_len: usize,
    pub signature_ptr: *const u8,
    pub signature_len: usize,
}
pub type AoemEd25519VerifyBatchV1 = unsafe extern "C" fn(
    *const AoemEd25519VerifyItemV1,
    usize,
    *mut *mut u8,
    *mut usize,
    *mut u32,
) -> i32;
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemMldsaVerifyItemV1 {
    pub level: u32,
    pub pubkey_ptr: *const u8,
    pub pubkey_len: usize,
    pub message_ptr: *const u8,
    pub message_len: usize,
    pub signature_ptr: *const u8,
    pub signature_len: usize,
}
pub type AoemMldsaVerifyBatchV1 = unsafe extern "C" fn(
    *const AoemMldsaVerifyItemV1,
    usize,
    *mut *mut u8,
    *mut usize,
    *mut u32,
) -> i32;
#[repr(C)]
pub struct AoemCreateOptionsV1 {
    pub abi_version: u32,
    pub struct_size: u32,
    pub ingress_workers: u32,
    pub flags: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AoemOpV2 {
    pub opcode: u8, // 1=read,2=write,3=add_i64,4=inc_i64
    pub flags: u8,
    pub reserved: u16,
    pub key_ptr: *const u8,
    pub key_len: u32,
    pub value_ptr: *const u8,
    pub value_len: u32,
    pub delta: i64,
    pub expect_version: u64, // u64::MAX means None
    pub plan_id: u64,        // 0 => auto
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AoemExecV2Result {
    pub processed: u32,
    pub success: u32,
    pub failed_index: u32, // u32::MAX means none
    pub total_writes: u64,
}

pub const AOEM_SEMANTIC_GRAPH_ABI_V2: u16 = 2;
pub const AOEM_SEMANTIC_GRAPH_ABI_V3: u16 = 3;
pub const AOEM_ATOMIC_WRITE_ABI_V1: u16 = 1;
pub const AOEM_STATUS_OK: i32 = 0;
pub const AOEM_STATUS_WOULD_BLOCK: i32 = 1;
pub const AOEM_ERROR_INVALID_ARGUMENT: i32 = -1;
pub const AOEM_ERROR_ABI_MISMATCH: i32 = -2;
pub const AOEM_ERROR_DESCRIPTOR_TOO_LARGE: i32 = -3;
pub const AOEM_ERROR_EVENT_TOO_LARGE: i32 = -4;
pub const AOEM_ERROR_ADMISSION_REJECTED: i32 = -5;
pub const AOEM_ERROR_UNKNOWN_CONTEXT_HANDLE: i32 = -6;
pub const AOEM_ERROR_STALE_GENERATION_HANDLE: i32 = -7;
pub const AOEM_ERROR_GRAPH_CANCELLED: i32 = -8;
pub const AOEM_ERROR_GRAPH_FAULTED: i32 = -9;
pub const AOEM_ERROR_STATE_WRITE_FAILED: i32 = -10;
pub const AOEM_ERROR_CALLBACK_PANICKED: i32 = -11;
pub const AOEM_ATOMIC_WRITE_PUT_V1: u8 = 1;
pub const AOEM_ATOMIC_WRITE_DELETE_V1: u8 = 2;
pub const AOEM_STEP_HAS_CONTINUATION: u32 = 1 << 0;
pub const AOEM_STEP_HAS_EMITTED_TASK: u32 = 1 << 1;
pub const AOEM_STEP_HAS_EVENT: u32 = 1 << 2;
pub const AOEM_STEP_HAS_ATOMIC_WRITE_SET: u32 = 1 << 3;
pub const AOEM_GRAPH_HAS_ADMISSION_WRITE_SET_V3: u16 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemTaskDescriptorV2 {
    pub abi_version: u16,
    pub task_kind: u16,
    pub payload_len: u16,
    pub priority: u8,
    pub flags: u8,
    pub graph_id: u64,
    pub task_id: u64,
    pub context_handle: u64,
    pub sequence: u64,
    pub payload: [u8; 88],
}

impl Default for AoemTaskDescriptorV2 {
    fn default() -> Self {
        Self {
            abi_version: AOEM_SEMANTIC_GRAPH_ABI_V2,
            task_kind: 0,
            payload_len: 0,
            priority: 0,
            flags: 0,
            graph_id: 0,
            task_id: 0,
            context_handle: 0,
            sequence: 0,
            payload: [0; 88],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemStateEventV2 {
    pub abi_version: u16,
    pub event_kind: u16,
    pub payload_len: u16,
    pub flags: u16,
    pub graph_id: u64,
    pub task_id: u64,
    pub context_handle: u64,
    pub sequence: u64,
    pub payload: [u8; 216],
}

impl Default for AoemStateEventV2 {
    fn default() -> Self {
        Self {
            abi_version: AOEM_SEMANTIC_GRAPH_ABI_V2,
            event_kind: 0,
            payload_len: 0,
            flags: 0,
            graph_id: 0,
            task_id: 0,
            context_handle: 0,
            sequence: 0,
            payload: [0; 216],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemAtomicWriteRecordV1 {
    pub kind: u8,
    pub reserved: [u8; 3],
    pub key_len: u16,
    pub value_len: u16,
    pub key: [u8; 96],
    pub value: [u8; 512],
}

impl Default for AoemAtomicWriteRecordV1 {
    fn default() -> Self {
        Self {
            kind: 0,
            reserved: [0; 3],
            key_len: 0,
            value_len: 0,
            key: [0; 96],
            value: [0; 512],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemAtomicWriteSetV1 {
    pub abi_version: u16,
    pub write_count: u16,
    pub reserved: u32,
    pub stream_id: u64,
    pub sequence: u64,
    pub writes: [AoemAtomicWriteRecordV1; 4],
}

impl Default for AoemAtomicWriteSetV1 {
    fn default() -> Self {
        Self {
            abi_version: AOEM_ATOMIC_WRITE_ABI_V1,
            write_count: 0,
            reserved: 0,
            stream_id: 0,
            sequence: 0,
            writes: [AoemAtomicWriteRecordV1::default(); 4],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AoemTaskStepOutputV2 {
    pub flags: u32,
    pub reserved: u32,
    pub continuation: AoemTaskDescriptorV2,
    pub emitted_task: AoemTaskDescriptorV2,
    pub event: AoemStateEventV2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemGraphSubmitOptionsV2 {
    pub abi_version: u16,
    pub flags: u16,
    pub max_queued_tasks: u32,
    pub event_capacity: u32,
    pub initial_event_sequence: u64,
}

impl Default for AoemGraphSubmitOptionsV2 {
    fn default() -> Self {
        Self {
            abi_version: AOEM_SEMANTIC_GRAPH_ABI_V2,
            flags: 0,
            max_queued_tasks: 0,
            event_capacity: 0,
            initial_event_sequence: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AoemTaskStepOutputV3 {
    pub flags: u32,
    pub reserved: u32,
    pub continuation: AoemTaskDescriptorV2,
    pub emitted_task: AoemTaskDescriptorV2,
    pub event: AoemStateEventV2,
    pub atomic_write_set: AoemAtomicWriteSetV1,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemGraphSubmitOptionsV3 {
    pub abi_version: u16,
    pub flags: u16,
    pub max_queued_tasks: u32,
    pub event_capacity: u32,
    pub initial_event_sequence: u64,
    pub admission_write_set: AoemAtomicWriteSetV1,
}

impl Default for AoemGraphSubmitOptionsV3 {
    fn default() -> Self {
        Self {
            abi_version: AOEM_SEMANTIC_GRAPH_ABI_V3,
            flags: 0,
            max_queued_tasks: 0,
            event_capacity: 0,
            initial_event_sequence: 0,
            admission_write_set: AoemAtomicWriteSetV1::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AoemGraphCompletionV2 {
    pub abi_version: u16,
    pub reserved: u16,
    pub status: i32,
    pub graph_id: u64,
    pub processed: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub would_block_retries: u64,
    pub peak_queued_tasks: u64,
}

pub type AoemTaskExecuteCallbackV2 = unsafe extern "C-unwind" fn(
    *const AoemTaskDescriptorV2,
    *mut AoemTaskStepOutputV2,
    *mut c_void,
) -> i32;
pub type AoemTaskExecuteCallbackV3 = unsafe extern "C-unwind" fn(
    *const AoemTaskDescriptorV2,
    *mut AoemTaskStepOutputV3,
    *mut c_void,
) -> i32;
pub type AoemContextRetainCallbackV2 = unsafe extern "C-unwind" fn(u64, *mut c_void) -> i32;
pub type AoemContextReleaseCallbackV2 = unsafe extern "C-unwind" fn(u64, *mut c_void) -> i32;
pub type AoemStateEventCallbackV2 =
    unsafe extern "C-unwind" fn(*const AoemStateEventV2, *mut c_void) -> i32;
pub type AoemGraphCompletionWriteCallbackV3 = unsafe extern "C-unwind" fn(
    *const AoemGraphCompletionV2,
    *mut AoemAtomicWriteSetV1,
    *mut c_void,
) -> i32;
pub type AoemGraphCompletionCallbackV2 =
    unsafe extern "C-unwind" fn(*const AoemGraphCompletionV2, *mut c_void);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemGraphCallbacksV2 {
    pub execute: Option<AoemTaskExecuteCallbackV2>,
    pub retain_context: Option<AoemContextRetainCallbackV2>,
    pub release_context: Option<AoemContextReleaseCallbackV2>,
    pub state_event: Option<AoemStateEventCallbackV2>,
    pub completion: Option<AoemGraphCompletionCallbackV2>,
    pub user_data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AoemGraphCallbacksV3 {
    pub execute: Option<AoemTaskExecuteCallbackV3>,
    pub retain_context: Option<AoemContextRetainCallbackV2>,
    pub release_context: Option<AoemContextReleaseCallbackV2>,
    pub state_event: Option<AoemStateEventCallbackV2>,
    pub completion_write: Option<AoemGraphCompletionWriteCallbackV3>,
    pub completion: Option<AoemGraphCompletionCallbackV2>,
    pub user_data: *mut c_void,
}

pub type AoemBindSemanticAtomicWriterV1 = unsafe extern "C" fn(*mut c_void, u64, u32, u32) -> i32;
pub type AoemSubmitSemanticGraphV2 = unsafe extern "C" fn(
    *mut c_void,
    *const AoemTaskDescriptorV2,
    u32,
    *const AoemGraphSubmitOptionsV2,
    *const AoemGraphCallbacksV2,
) -> i32;
pub type AoemSubmitSemanticGraphV3 = unsafe extern "C" fn(
    *mut c_void,
    *const AoemTaskDescriptorV2,
    u32,
    *const AoemGraphSubmitOptionsV3,
    *const AoemGraphCallbacksV3,
) -> i32;
pub type AoemCancelSemanticGraphV2 = unsafe extern "C" fn(*mut c_void, u64) -> i32;
pub type AoemSemanticGraphV2ActiveCount = unsafe extern "C" fn(*mut c_void) -> u64;
pub type AoemStorageProviderWireV1 =
    unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut *mut u8, *mut usize) -> i32;

pub type AoemCreate = unsafe extern "C" fn() -> *mut c_void;
pub type AoemCreateWithOptions = unsafe extern "C" fn(*const AoemCreateOptionsV1) -> *mut c_void;
pub type AoemDestroy = unsafe extern "C" fn(*mut c_void);
pub type AoemFree = unsafe extern "C" fn(*mut u8, usize);
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AoemPrimitiveResultV1 {
    pub primitive: u32,
    pub backend_kind: u32,
    pub stage_count: u32,
    pub values_len: u32,
    pub indices_len: u32,
    pub output_hash: u64,
}
pub type AoemExecutePrimitiveV1 = unsafe extern "C" fn(
    *mut c_void,
    u32,
    u32,
    u32,
    *const u32,
    u32,
    *const u32,
    u32,
    *mut AoemPrimitiveResultV1,
    *mut *mut u8,
    *mut usize,
) -> i32;
pub type AoemExecuteOpsV2 =
    unsafe extern "C" fn(*mut c_void, *const AoemOpV2, u32, *mut AoemExecV2Result) -> i32;
pub type AoemExecuteOpsWireV1 =
    unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut AoemExecV2Result) -> i32;
pub type AoemStateJsonV1 = unsafe extern "C" fn(*const u8, usize, *mut *mut u8, *mut usize) -> i32;
pub type AoemStateWriteV1 = AoemStateJsonV1;
pub type AoemStateReadV1 = AoemStateJsonV1;
pub type AoemStateSnapshotV1 = AoemStateJsonV1;
pub type AoemIntegerResultTakeV1 =
    unsafe extern "C" fn(*mut c_void, u64, u64, *mut *mut u8, *mut usize) -> i32;
pub type AoemComputeResultTakeV1 =
    unsafe extern "C" fn(*mut c_void, *const u8, usize, u64, *mut *mut u8, *mut usize) -> i32;
pub type AoemLastError = unsafe extern "C" fn(*mut c_void) -> *const c_char;

pub struct AoemDyn {
    _lib: ManuallyDrop<Library>,
    unload_on_drop: bool,
    library_path: PathBuf,
    abi_version: AoemAbiVersion,
    version_string: AoemVersionString,
    global_init: Option<AoemGlobalInit>,
    capabilities_json: AoemCapabilitiesJson,
    recommend_parallelism: Option<AoemRecommendParallelism>,
    zkvm_supported: Option<AoemZkvmSupported>,
    zkvm_prove_verify_v1: Option<AoemZkvmProveVerifyV1>,
    risc0_prove_v1: Option<portable_receipt::ProveFn>,
    risc0_verify_v1: Option<portable_receipt::VerifyFn>,
    zkvm_trace_fib_prove_verify: Option<AoemZkvmTraceFibProveVerify>,
    mldsa_supported: Option<AoemMldsaSupported>,
    mldsa_pubkey_size: Option<AoemMldsaPubkeySize>,
    mldsa_signature_size: Option<AoemMldsaSignatureSize>,
    mldsa_secret_key_size: Option<AoemMldsaSecretKeySize>,
    mldsa_keygen_v1: Option<AoemMldsaKeygenV1>,
    mldsa_sign_v1: Option<AoemMldsaSignV1>,
    mldsa_verify: Option<AoemMldsaVerify>,
    mldsa_verify_auto: Option<AoemMldsaVerifyAuto>,
    mldsa_verify_batch_v1: Option<AoemMldsaVerifyBatchV1>,
    sha256_v1: Option<AoemSha256V1>,
    keccak256_v1: Option<AoemKeccak256V1>,
    blake3_256_v1: Option<AoemBlake3256V1>,
    ring_signature_supported: Option<AoemRingSignatureSupported>,
    ring_signature_keygen_v1: Option<AoemRingSignatureKeygenV1>,
    ring_signature_sign_web30_v1: Option<AoemRingSignatureSignWeb30V1>,
    ring_signature_verify_web30_v1: Option<AoemRingSignatureVerifyWeb30V1>,
    ring_signature_verify_batch_web30_v1: Option<AoemRingSignatureVerifyBatchWeb30V1>,
    groth16_prove_v1: Option<AoemGroth16ProveV1>,
    groth16_prove_batch_v1: Option<AoemGroth16ProveBatchV1>,
    groth16_verify_v1: Option<AoemGroth16VerifyV1>,
    groth16_verify_batch_v1: Option<AoemGroth16VerifyBatchV1>,
    bulletproof_prove_v1: Option<AoemBulletproofProveV1>,
    bulletproof_verify_v1: Option<AoemBulletproofVerifyV1>,
    bulletproof_prove_batch_v1: Option<AoemBulletproofProveBatchV1>,
    bulletproof_verify_batch_v1: Option<AoemBulletproofVerifyBatchV1>,
    ringct_prove_v1: Option<AoemRingctProveV1>,
    ringct_verify_v1: Option<AoemRingctVerifyV1>,
    ringct_prove_batch_v1: Option<AoemRingctProveBatchV1>,
    ringct_verify_batch_v1: Option<AoemRingctVerifyBatchV1>,
    privacy_execute_v1: Option<classic_privacy::AoemPrivacyExecuteV1>,
    kms_sign_v1: Option<AoemKmsSignV1>,
    hsm_sign_v1: Option<AoemHsmSignV1>,
    ed25519_verify_v1: Option<AoemEd25519VerifyV1>,
    ed25519_verify_batch_v1: Option<AoemEd25519VerifyBatchV1>,
    secp256k1_verify_v1: Option<AoemSecp256k1VerifyV1>,
    secp256k1_recover_pubkey_v1: Option<AoemSecp256k1RecoverPubkeyV1>,
    execute: Option<AoemExecute>,
    execute_batch: Option<AoemExecuteBatch>,
    execute_primitive_v1: Option<AoemExecutePrimitiveV1>,
    create: AoemCreate,
    create_with_options: Option<AoemCreateWithOptions>,
    destroy: AoemDestroy,
    free: Option<AoemFree>,
    execute_ops_v2: Option<AoemExecuteOpsV2>,
    execute_ops_wire_v1: Option<AoemExecuteOpsWireV1>,
    bind_semantic_atomic_writer_v1: Option<AoemBindSemanticAtomicWriterV1>,
    submit_semantic_graph_v2: Option<AoemSubmitSemanticGraphV2>,
    submit_semantic_graph_v3: Option<AoemSubmitSemanticGraphV3>,
    cancel_semantic_graph_v2: Option<AoemCancelSemanticGraphV2>,
    semantic_graph_v2_active_count: Option<AoemSemanticGraphV2ActiveCount>,
    storage_provider_wire_v1: Option<AoemStorageProviderWireV1>,
    state_write_v1: Option<AoemStateWriteV1>,
    state_read_v1: Option<AoemStateReadV1>,
    integer_result_take_v1: Option<AoemIntegerResultTakeV1>,
    compute_result_take_v1: Option<AoemComputeResultTakeV1>,
    state_snapshot_v1: Option<AoemStateSnapshotV1>,
    last_error: AoemLastError,
}

pub struct AoemHandle<'a> {
    dynlib: &'a AoemDyn,
    raw: *mut c_void,
}

pub struct AoemSharedHandle {
    dynlib: Arc<AoemDyn>,
    raw: *mut c_void,
}

pub struct AoemHostHint {
    pub txs: u64,
    pub batch: u32,
    pub key_space: u64,
    pub rw: f64,
}

pub struct AoemHostAdaptiveDecision {
    pub hw_threads: usize,
    pub budget_threads: usize,
    pub recommended_threads: usize,
    pub reason: &'static str,
}

#[derive(Clone, Copy)]
pub struct AoemEd25519VerifyItemRef<'a> {
    pub pubkey: &'a [u8],
    pub message: &'a [u8],
    pub signature: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct AoemMldsaVerifyItemRef<'a> {
    pub level: u32,
    pub pubkey: &'a [u8],
    pub message: &'a [u8],
    pub signature: &'a [u8],
}

/// Keep the original AOEM allocator as the sole owner of its result buffer,
/// including malformed/error responses. No Rust container crosses the ABI.
struct OwnedMldsaBatchResults {
    ptr: *mut u8,
    len: usize,
    free: AoemFree,
}

impl Drop for OwnedMldsaBatchResults {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.free)(self.ptr, self.len) };
        }
    }
}

fn validate_mldsa_batch_count(count: usize) -> Result<()> {
    if count > MAX_AOEM_OWNED_BUFFER_BYTES || u32::try_from(count).is_err() {
        bail!("mldsa batch results exceed the bounded ABI contract");
    }
    Ok(())
}

fn call_mldsa_verify_batch_owned(
    batch_fn: AoemMldsaVerifyBatchV1,
    free: AoemFree,
    items: &[AoemMldsaVerifyItemV1],
) -> Result<Vec<bool>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    validate_mldsa_batch_count(items.len())?;
    let mut output = OwnedMldsaBatchResults {
        ptr: ptr::null_mut(),
        len: 0,
        free,
    };
    let mut valid_count = 0u32;
    let rc = unsafe {
        batch_fn(
            items.as_ptr(),
            items.len(),
            &mut output.ptr,
            &mut output.len,
            &mut valid_count,
        )
    };
    if rc != 0 {
        bail!("aoem_mldsa_verify_batch_v1 failed: rc={rc}");
    }
    // Check the exact caller-known extent before making a slice or allocating.
    if output.len != items.len() || output.ptr.is_null() {
        bail!("mldsa batch results extent mismatch");
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.ptr, output.len) };
    if bytes.iter().any(|byte| *byte > 1) {
        bail!("mldsa batch results contain a non-boolean status");
    }
    if bytes.iter().filter(|byte| **byte == 1).count() != valid_count as usize {
        bail!("mldsa batch valid count mismatch");
    }
    Ok(bytes.iter().map(|byte| *byte == 1).collect())
}

struct GlobalLaneScheduler {
    budget: AtomicUsize,
    inflight: AtomicUsize,
    lock: Mutex<()>,
    cv: Condvar,
}

pub struct GlobalLaneGuard<'a> {
    scheduler: &'a GlobalLaneScheduler,
}

static GLOBAL_LANE_SCHEDULER: OnceLock<GlobalLaneScheduler> = OnceLock::new();
type RecommendCacheKey = (u64, u32, u64, u32);
type RecommendCache = HashMap<RecommendCacheKey, usize>;
static AOEM_RECOMMEND_CACHE: OnceLock<Mutex<RecommendCache>> = OnceLock::new();
static AOEM_INSTALL_PROFILE_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<Value>>>> =
    OnceLock::new();
static AOEM_MANIFEST_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<Value>>>> = OnceLock::new();
thread_local! {
    static AOEM_HOST_DYNLIB: RefCell<Option<Result<AoemDyn, String>>> = const { RefCell::new(None) };
}

const MAX_AOEM_OWNED_BUFFER_BYTES: usize = 64 * 1024 * 1024;

// The keygen ABI returns mutable, uniquely owned allocations via uint8_t**.
// AOEM's move_vec_to_ffi_out transfers a boxed slice; only the original library's
// aoem_free may release it. Keep both outputs guarded before inspecting either,
// including when keygen reports a partial failure. This is not a defense against
// an untrusted DLL returning invalid pointers/allocation metadata.
struct OwnedKeygenBuffer {
    ptr: *mut u8,
    len: usize,
    expected_len: usize,
    secret: bool,
    free: AoemFree,
}

impl OwnedKeygenBuffer {
    fn copy_exact(&self, label: &str) -> Result<Vec<u8>> {
        if self.ptr.is_null() || self.len != self.expected_len {
            bail!(
                "{label} returned invalid buffer width: {} != {}",
                self.len,
                self.expected_len
            );
        }
        // expected_len was checked before invoking the trusted keygen ABI.
        Ok(unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec())
    }
}

impl Drop for OwnedKeygenBuffer {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        // Never manufacture a writable range from anomalous output metadata.
        // Release such outputs through AOEM with the unchanged ABI ptr/len.
        if self.secret && self.len == self.expected_len && self.len <= MAX_AOEM_OWNED_BUFFER_BYTES {
            unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }.zeroize();
        }
        unsafe { (self.free)(self.ptr, self.len) };
    }
}

fn call_mldsa_keygen_owned(
    keygen: AoemMldsaKeygenV1,
    free: AoemFree,
    level: u32,
    public_len: usize,
    secret_len: usize,
) -> Result<(Vec<u8>, Vec<u8>)> {
    if public_len == 0
        || secret_len == 0
        || public_len > MAX_AOEM_OWNED_BUFFER_BYTES
        || secret_len > MAX_AOEM_OWNED_BUFFER_BYTES
    {
        bail!("mldsa keygen size contract is invalid");
    }
    let mut public = OwnedKeygenBuffer {
        ptr: ptr::null_mut(),
        len: 0,
        expected_len: public_len,
        secret: false,
        free,
    };
    let mut secret = OwnedKeygenBuffer {
        ptr: ptr::null_mut(),
        len: 0,
        expected_len: secret_len,
        secret: true,
        free,
    };
    let rc = unsafe {
        keygen(
            level,
            &mut public.ptr,
            &mut public.len,
            &mut secret.ptr,
            &mut secret.len,
        )
    };
    if rc != 0 {
        bail!("aoem_mldsa_keygen_v1 failed: rc={rc}");
    }
    let public_key = public.copy_exact("mldsa keygen pubkey")?;
    let secret_key = secret.copy_exact("mldsa keygen secret key")?;
    Ok((public_key, secret_key))
}

impl<'a> Drop for AoemHandle<'a> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                (self.dynlib.destroy)(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

impl Drop for AoemSharedHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                (self.dynlib.destroy)(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

impl AoemDyn {
    /// # Safety
    /// Caller must ensure the dynamic library path points to a trusted AOEM FFI build.
    pub unsafe fn load(path: impl AsRef<Path>) -> Result<Self> {
        let library_path = path.as_ref().to_path_buf();
        let lib = Library::new(path.as_ref())?;
        let abi_version: AoemAbiVersion = *lib.get::<AoemAbiVersion>(b"aoem_abi_version")?;
        let version_string: AoemVersionString =
            *lib.get::<AoemVersionString>(b"aoem_version_string")?;
        let global_init: Option<AoemGlobalInit> = lib
            .get::<AoemGlobalInit>(b"aoem_global_init")
            .ok()
            .map(|f| *f);
        let capabilities_json: AoemCapabilitiesJson =
            *lib.get::<AoemCapabilitiesJson>(b"aoem_capabilities_json")?;
        let recommend_parallelism: Option<AoemRecommendParallelism> = lib
            .get::<AoemRecommendParallelism>(b"aoem_recommend_parallelism")
            .ok()
            .map(|f| *f);
        let zkvm_supported: Option<AoemZkvmSupported> = lib
            .get::<AoemZkvmSupported>(b"aoem_zkvm_supported")
            .ok()
            .map(|f| *f);
        let zkvm_prove_verify_v1: Option<AoemZkvmProveVerifyV1> = lib
            .get::<AoemZkvmProveVerifyV1>(b"aoem_zkvm_prove_verify_v1")
            .ok()
            .map(|f| *f);
        let zkvm_trace_fib_prove_verify: Option<AoemZkvmTraceFibProveVerify> = lib
            .get::<AoemZkvmTraceFibProveVerify>(b"aoem_zkvm_trace_fib_prove_verify")
            .ok()
            .map(|f| *f);
        let risc0_prove_v1 = lib
            .get::<portable_receipt::ProveFn>(b"aoem_risc0_prove_v1")
            .ok()
            .map(|f| *f);
        let risc0_verify_v1 = lib
            .get::<portable_receipt::VerifyFn>(b"aoem_risc0_verify_v1")
            .ok()
            .map(|f| *f);
        let mldsa_supported: Option<AoemMldsaSupported> = lib
            .get::<AoemMldsaSupported>(b"aoem_mldsa_supported")
            .ok()
            .map(|f| *f);
        let mldsa_pubkey_size: Option<AoemMldsaPubkeySize> = lib
            .get::<AoemMldsaPubkeySize>(b"aoem_mldsa_pubkey_size")
            .ok()
            .map(|f| *f);
        let mldsa_signature_size: Option<AoemMldsaSignatureSize> = lib
            .get::<AoemMldsaSignatureSize>(b"aoem_mldsa_signature_size")
            .ok()
            .map(|f| *f);
        let mldsa_secret_key_size: Option<AoemMldsaSecretKeySize> = lib
            .get::<AoemMldsaSecretKeySize>(b"aoem_mldsa_secret_key_size")
            .ok()
            .map(|f| *f);
        let mldsa_keygen_v1: Option<AoemMldsaKeygenV1> = lib
            .get::<AoemMldsaKeygenV1>(b"aoem_mldsa_keygen_v1")
            .ok()
            .map(|f| *f);
        let mldsa_sign_v1: Option<AoemMldsaSignV1> = lib
            .get::<AoemMldsaSignV1>(b"aoem_mldsa_sign_v1")
            .ok()
            .map(|f| *f);
        let mldsa_verify: Option<AoemMldsaVerify> = lib
            .get::<AoemMldsaVerify>(b"aoem_mldsa_verify")
            .ok()
            .map(|f| *f);
        let mldsa_verify_auto: Option<AoemMldsaVerifyAuto> = lib
            .get::<AoemMldsaVerifyAuto>(b"aoem_mldsa_verify_auto")
            .ok()
            .map(|f| *f);
        let mldsa_verify_batch_v1: Option<AoemMldsaVerifyBatchV1> = lib
            .get::<AoemMldsaVerifyBatchV1>(b"aoem_mldsa_verify_batch_v1")
            .ok()
            .map(|f| *f);
        let sha256_v1: Option<AoemSha256V1> =
            lib.get::<AoemSha256V1>(b"aoem_sha256_v1").ok().map(|f| *f);
        let keccak256_v1: Option<AoemKeccak256V1> = lib
            .get::<AoemKeccak256V1>(b"aoem_keccak256_v1")
            .ok()
            .map(|f| *f);
        let blake3_256_v1: Option<AoemBlake3256V1> = lib
            .get::<AoemBlake3256V1>(b"aoem_blake3_256_v1")
            .ok()
            .map(|f| *f);
        let ring_signature_supported: Option<AoemRingSignatureSupported> = lib
            .get::<AoemRingSignatureSupported>(b"aoem_ring_signature_supported")
            .ok()
            .map(|f| *f);
        let ring_signature_keygen_v1: Option<AoemRingSignatureKeygenV1> = lib
            .get::<AoemRingSignatureKeygenV1>(b"aoem_ring_signature_keygen_v1")
            .ok()
            .map(|f| *f);
        let ring_signature_sign_web30_v1: Option<AoemRingSignatureSignWeb30V1> = lib
            .get::<AoemRingSignatureSignWeb30V1>(b"aoem_ring_signature_sign_web30_v1")
            .ok()
            .map(|f| *f);
        let ring_signature_verify_web30_v1: Option<AoemRingSignatureVerifyWeb30V1> = lib
            .get::<AoemRingSignatureVerifyWeb30V1>(b"aoem_ring_signature_verify_web30_v1")
            .ok()
            .map(|f| *f);
        let ring_signature_verify_batch_web30_v1: Option<AoemRingSignatureVerifyBatchWeb30V1> = lib
            .get::<AoemRingSignatureVerifyBatchWeb30V1>(
                b"aoem_ring_signature_verify_batch_web30_v1",
            )
            .ok()
            .map(|f| *f);
        let groth16_prove_v1: Option<AoemGroth16ProveV1> = lib
            .get::<AoemGroth16ProveV1>(b"aoem_groth16_prove_v1")
            .ok()
            .map(|f| *f);
        let groth16_prove_batch_v1: Option<AoemGroth16ProveBatchV1> = lib
            .get::<AoemGroth16ProveBatchV1>(b"aoem_groth16_prove_batch_v1")
            .ok()
            .map(|f| *f);
        let groth16_verify_v1: Option<AoemGroth16VerifyV1> = lib
            .get::<AoemGroth16VerifyV1>(b"aoem_groth16_verify_v1")
            .ok()
            .map(|f| *f);
        let groth16_verify_batch_v1: Option<AoemGroth16VerifyBatchV1> = lib
            .get::<AoemGroth16VerifyBatchV1>(b"aoem_groth16_verify_batch_v1")
            .ok()
            .map(|f| *f);
        let bulletproof_prove_v1: Option<AoemBulletproofProveV1> = lib
            .get::<AoemBulletproofProveV1>(b"aoem_bulletproof_prove_v1")
            .ok()
            .map(|f| *f);
        let bulletproof_verify_v1: Option<AoemBulletproofVerifyV1> = lib
            .get::<AoemBulletproofVerifyV1>(b"aoem_bulletproof_verify_v1")
            .ok()
            .map(|f| *f);
        let bulletproof_prove_batch_v1: Option<AoemBulletproofProveBatchV1> = lib
            .get::<AoemBulletproofProveBatchV1>(b"aoem_bulletproof_prove_batch_v1")
            .ok()
            .map(|f| *f);
        let bulletproof_verify_batch_v1: Option<AoemBulletproofVerifyBatchV1> = lib
            .get::<AoemBulletproofVerifyBatchV1>(b"aoem_bulletproof_verify_batch_v1")
            .ok()
            .map(|f| *f);
        let ringct_prove_v1: Option<AoemRingctProveV1> = lib
            .get::<AoemRingctProveV1>(b"aoem_ringct_prove_v1")
            .ok()
            .map(|f| *f);
        let ringct_verify_v1: Option<AoemRingctVerifyV1> = lib
            .get::<AoemRingctVerifyV1>(b"aoem_ringct_verify_v1")
            .ok()
            .map(|f| *f);
        let ringct_prove_batch_v1: Option<AoemRingctProveBatchV1> = lib
            .get::<AoemRingctProveBatchV1>(b"aoem_ringct_prove_batch_v1")
            .ok()
            .map(|f| *f);
        let ringct_verify_batch_v1: Option<AoemRingctVerifyBatchV1> = lib
            .get::<AoemRingctVerifyBatchV1>(b"aoem_ringct_verify_batch_v1")
            .ok()
            .map(|f| *f);
        let privacy_execute_v1 = lib
            .get::<classic_privacy::AoemPrivacyExecuteV1>(b"aoem_privacy_execute_v1")
            .ok()
            .map(|f| *f);
        let kms_sign_v1: Option<AoemKmsSignV1> = lib
            .get::<AoemKmsSignV1>(b"aoem_kms_sign_v1")
            .ok()
            .map(|f| *f);
        let hsm_sign_v1: Option<AoemHsmSignV1> = lib
            .get::<AoemHsmSignV1>(b"aoem_hsm_sign_v1")
            .ok()
            .map(|f| *f);
        let ed25519_verify_v1: Option<AoemEd25519VerifyV1> = lib
            .get::<AoemEd25519VerifyV1>(b"aoem_ed25519_verify_v1")
            .ok()
            .map(|f| *f);
        let ed25519_verify_batch_v1: Option<AoemEd25519VerifyBatchV1> = lib
            .get::<AoemEd25519VerifyBatchV1>(b"aoem_ed25519_verify_batch_v1")
            .ok()
            .map(|f| *f);
        let secp256k1_verify_v1: Option<AoemSecp256k1VerifyV1> = lib
            .get::<AoemSecp256k1VerifyV1>(b"aoem_secp256k1_verify_v1")
            .ok()
            .map(|f| *f);
        let secp256k1_recover_pubkey_v1: Option<AoemSecp256k1RecoverPubkeyV1> = lib
            .get::<AoemSecp256k1RecoverPubkeyV1>(b"aoem_secp256k1_recover_pubkey_v1")
            .ok()
            .map(|f| *f);
        let execute: Option<AoemExecute> = lib.get::<AoemExecute>(b"aoem_execute").ok().map(|f| *f);
        let execute_batch: Option<AoemExecuteBatch> = lib
            .get::<AoemExecuteBatch>(b"aoem_execute_batch")
            .ok()
            .map(|f| *f);
        let execute_primitive_v1: Option<AoemExecutePrimitiveV1> = lib
            .get::<AoemExecutePrimitiveV1>(b"aoem_execute_primitive_v1")
            .ok()
            .map(|f| *f);
        let create: AoemCreate = *lib.get::<AoemCreate>(b"aoem_create")?;
        let create_with_options: Option<AoemCreateWithOptions> = lib
            .get::<AoemCreateWithOptions>(b"aoem_create_with_options")
            .ok()
            .map(|f| *f);
        let destroy: AoemDestroy = *lib.get::<AoemDestroy>(b"aoem_destroy")?;
        let free: Option<AoemFree> = lib.get::<AoemFree>(b"aoem_free").ok().map(|f| *f);
        let execute_ops_v2: Option<AoemExecuteOpsV2> = lib
            .get::<AoemExecuteOpsV2>(b"aoem_execute_ops_v2")
            .ok()
            .map(|f| *f);
        let execute_ops_wire_v1: Option<AoemExecuteOpsWireV1> = lib
            .get::<AoemExecuteOpsWireV1>(b"aoem_execute_ops_wire_v1")
            .ok()
            .map(|f| *f);
        let bind_semantic_atomic_writer_v1: Option<AoemBindSemanticAtomicWriterV1> = lib
            .get::<AoemBindSemanticAtomicWriterV1>(b"aoem_bind_semantic_atomic_writer_v1")
            .ok()
            .map(|f| *f);
        let submit_semantic_graph_v2: Option<AoemSubmitSemanticGraphV2> = lib
            .get::<AoemSubmitSemanticGraphV2>(b"aoem_submit_semantic_graph_v2")
            .ok()
            .map(|f| *f);
        let submit_semantic_graph_v3: Option<AoemSubmitSemanticGraphV3> = lib
            .get::<AoemSubmitSemanticGraphV3>(b"aoem_submit_semantic_graph_v3")
            .ok()
            .map(|f| *f);
        let cancel_semantic_graph_v2: Option<AoemCancelSemanticGraphV2> = lib
            .get::<AoemCancelSemanticGraphV2>(b"aoem_cancel_semantic_graph_v2")
            .ok()
            .map(|f| *f);
        let semantic_graph_v2_active_count: Option<AoemSemanticGraphV2ActiveCount> = lib
            .get::<AoemSemanticGraphV2ActiveCount>(b"aoem_semantic_graph_v2_active_count")
            .ok()
            .map(|f| *f);
        let storage_provider_wire_v1: Option<AoemStorageProviderWireV1> = lib
            .get::<AoemStorageProviderWireV1>(b"aoem_storage_provider_wire_v1")
            .ok()
            .map(|f| *f);
        let state_write_v1: Option<AoemStateWriteV1> = lib
            .get::<AoemStateWriteV1>(b"aoem_state_write_v1")
            .ok()
            .map(|f| *f);
        let state_read_v1: Option<AoemStateReadV1> = lib
            .get::<AoemStateReadV1>(b"aoem_state_read_v1")
            .ok()
            .map(|f| *f);
        let state_snapshot_v1: Option<AoemStateSnapshotV1> = lib
            .get::<AoemStateSnapshotV1>(b"aoem_state_snapshot_v1")
            .ok()
            .map(|f| *f);
        let integer_result_take_v1 = lib
            .get::<AoemIntegerResultTakeV1>(b"aoem_integer_result_take_v1")
            .ok()
            .map(|f| *f);
        let compute_result_take_v1 = lib
            .get::<AoemComputeResultTakeV1>(b"aoem_compute_result_take_v1")
            .ok()
            .map(|f| *f);
        let last_error: AoemLastError = *lib.get::<AoemLastError>(b"aoem_last_error")?;

        let dynlib = Self {
            _lib: ManuallyDrop::new(lib),
            unload_on_drop: should_unload_dll_on_drop(),
            library_path,
            abi_version,
            version_string,
            global_init,
            capabilities_json,
            recommend_parallelism,
            zkvm_supported,
            zkvm_prove_verify_v1,
            risc0_prove_v1,
            risc0_verify_v1,
            zkvm_trace_fib_prove_verify,
            mldsa_supported,
            mldsa_pubkey_size,
            mldsa_signature_size,
            mldsa_secret_key_size,
            mldsa_keygen_v1,
            mldsa_sign_v1,
            mldsa_verify,
            mldsa_verify_auto,
            mldsa_verify_batch_v1,
            sha256_v1,
            keccak256_v1,
            blake3_256_v1,
            ring_signature_supported,
            ring_signature_keygen_v1,
            ring_signature_sign_web30_v1,
            ring_signature_verify_web30_v1,
            ring_signature_verify_batch_web30_v1,
            groth16_prove_v1,
            groth16_prove_batch_v1,
            groth16_verify_v1,
            groth16_verify_batch_v1,
            bulletproof_prove_v1,
            bulletproof_verify_v1,
            bulletproof_prove_batch_v1,
            bulletproof_verify_batch_v1,
            ringct_prove_v1,
            ringct_verify_v1,
            ringct_prove_batch_v1,
            ringct_verify_batch_v1,
            privacy_execute_v1,
            kms_sign_v1,
            hsm_sign_v1,
            ed25519_verify_v1,
            ed25519_verify_batch_v1,
            secp256k1_verify_v1,
            secp256k1_recover_pubkey_v1,
            execute,
            execute_batch,
            execute_primitive_v1,
            create,
            create_with_options,
            destroy,
            free,
            execute_ops_v2,
            execute_ops_wire_v1,
            bind_semantic_atomic_writer_v1,
            submit_semantic_graph_v2,
            submit_semantic_graph_v3,
            cancel_semantic_graph_v2,
            semantic_graph_v2_active_count,
            storage_provider_wire_v1,
            state_write_v1,
            state_read_v1,
            integer_result_take_v1,
            compute_result_take_v1,
            state_snapshot_v1,
            last_error,
        };

        dynlib.run_global_init()?;
        // Startup hard gate: reject non-V1 ABI or non-V2-capable DLL immediately.
        dynlib.verify_startup_contract()?;
        Ok(dynlib)
    }

    fn run_global_init(&self) -> Result<()> {
        if let Some(f) = self.global_init {
            let rc = unsafe { f() };
            if rc != 0 {
                bail!("AOEM global init failed: rc={rc}");
            }
        }
        Ok(())
    }

    fn verify_startup_contract(&self) -> Result<()> {
        self.verify_manifest_hash()?;
        let abi = self.abi();
        if abi != 1 {
            bail!("AOEM ABI mismatch at load: expected 1, got {}", abi);
        }
        let caps = self
            .capabilities()
            .context("load-time capabilities json parse failed")?;
        let execute_ops_v2 = caps
            .get("execute_ops_v2")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !execute_ops_v2 {
            bail!("AOEM startup gate failed: execute_ops_v2=false");
        }
        Ok(())
    }

    fn verify_manifest_hash(&self) -> Result<()> {
        let manifest_path = default_manifest_path_for_dll(self.library_path());
        let required = parse_bool_env("AOEM_DLL_MANIFEST_REQUIRED").unwrap_or(false);

        if !manifest_path.exists() {
            if required {
                bail!(
                    "AOEM manifest required but not found: {}",
                    manifest_path.display()
                );
            }
            return Ok(());
        }

        let manifest = load_manifest_json(&manifest_path)
            .with_context(|| format!("failed to parse manifest: {}", manifest_path.display()))?;
        let Some(entries) = manifest.get("entries").and_then(|v| v.as_array()) else {
            bail!("invalid manifest format: missing entries array");
        };

        let variant = infer_variant_from_dll_path(self.library_path());
        let variant_entries: Vec<&Value> = entries
            .iter()
            .filter(|item| {
                item.get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case(variant))
                    .unwrap_or(false)
            })
            .collect();
        let lib_path_norm =
            normalize_path_for_match(self.library_path().to_string_lossy().as_ref());
        let entry = variant_entries
            .iter()
            .copied()
            .find(|item| {
                item.get("dll")
                    .and_then(|v| v.as_str())
                    .map(|dll| {
                        let rel = normalize_path_for_match(dll);
                        !rel.is_empty()
                            && (lib_path_norm.ends_with(&rel)
                                || lib_path_norm.ends_with(&format!("/{rel}")))
                    })
                    .unwrap_or(false)
            })
            .or_else(|| variant_entries.first().copied());
        let Some(entry) = entry else {
            if required {
                bail!("manifest entry not found for variant={variant}");
            }
            return Ok(());
        };

        let Some(expected_hash) = entry.get("sha256").and_then(|v| v.as_str()) else {
            bail!("invalid manifest entry: missing sha256 for variant={variant}");
        };
        let actual_hash = file_sha256(self.library_path())
            .with_context(|| format!("failed to hash DLL: {}", self.library_path().display()))?;
        if !expected_hash.eq_ignore_ascii_case(&actual_hash) {
            bail!(
                "AOEM DLL hash mismatch for variant={variant}: expected={}, actual={}",
                expected_hash,
                actual_hash
            );
        }

        if let Some(abi_expected) = entry.get("abi_expected").and_then(|v| v.as_u64()) {
            let abi_actual = self.abi() as u64;
            if abi_expected != abi_actual {
                bail!(
                    "AOEM manifest ABI mismatch for variant={variant}: expected={}, actual={}",
                    abi_expected,
                    abi_actual
                );
            }
        }

        if let Some(req_caps) = entry.get("capabilities_required") {
            let caps = self.capabilities()?;
            if !json_is_subset(req_caps, &caps) {
                bail!("AOEM manifest capabilities_required check failed for variant={variant}");
            }
        }

        Ok(())
    }

    pub fn abi(&self) -> u32 {
        unsafe { (self.abi_version)() }
    }

    pub fn version(&self) -> String {
        unsafe { cstr_to_string((self.version_string)()) }
            .unwrap_or_else(|| "<invalid>".to_string())
    }

    pub fn capabilities(&self) -> Result<Value> {
        let text = unsafe { cstr_to_string((self.capabilities_json)()) }
            .ok_or_else(|| anyhow!("aoem_capabilities_json returned null"))?;
        let parsed: Value = serde_json::from_str(&text)
            .with_context(|| format!("invalid capabilities json: {text}"))?;
        Ok(parsed)
    }

    pub fn create_handle(&self) -> Result<AoemHandle<'_>> {
        self.create_handle_with_ingress_workers(None)
    }

    pub fn create_handle_with_ingress_workers(
        &self,
        ingress_workers: Option<u32>,
    ) -> Result<AoemHandle<'_>> {
        let raw = if let (Some(create_with_options), Some(workers)) =
            (self.create_with_options, ingress_workers)
        {
            let opts = AoemCreateOptionsV1 {
                abi_version: 1,
                struct_size: std::mem::size_of::<AoemCreateOptionsV1>() as u32,
                ingress_workers: workers.max(1),
                flags: 0,
            };
            unsafe { create_with_options(&opts as *const AoemCreateOptionsV1) }
        } else {
            unsafe { (self.create)() }
        };
        if raw.is_null() {
            bail!("aoem_create returned null");
        }
        Ok(AoemHandle { dynlib: self, raw })
    }

    pub fn create_shared_handle_with_ingress_workers(
        dynlib: Arc<Self>,
        ingress_workers: Option<u32>,
    ) -> Result<AoemSharedHandle> {
        let raw = if let (Some(create_with_options), Some(workers)) =
            (dynlib.create_with_options, ingress_workers)
        {
            let opts = AoemCreateOptionsV1 {
                abi_version: 1,
                struct_size: std::mem::size_of::<AoemCreateOptionsV1>() as u32,
                ingress_workers: workers.max(1),
                flags: 0,
            };
            unsafe { create_with_options(&opts as *const AoemCreateOptionsV1) }
        } else {
            unsafe { (dynlib.create)() }
        };
        if raw.is_null() {
            let err = unsafe { cstr_to_string((dynlib.last_error)(ptr::null_mut())) }
                .unwrap_or_else(|| "aoem_create returned null".to_string());
            bail!("AOEM handle create failed: {err}");
        }
        Ok(AoemSharedHandle { dynlib, raw })
    }

    pub fn library_path(&self) -> &Path {
        &self.library_path
    }

    pub fn runtime_profile_path(&self) -> PathBuf {
        default_runtime_profile_path_for_dll(self.library_path())
    }

    pub fn supports_execute_ops_v2(&self) -> bool {
        self.execute_ops_v2.is_some()
    }

    pub fn supports_execute_ops_wire_v1(&self) -> bool {
        self.execute_ops_wire_v1.is_some()
    }

    pub fn supports_semantic_graph_v2(&self) -> bool {
        self.submit_semantic_graph_v2.is_some()
            && self.cancel_semantic_graph_v2.is_some()
            && self.semantic_graph_v2_active_count.is_some()
    }

    pub fn supports_semantic_graph_v3(&self) -> bool {
        self.bind_semantic_atomic_writer_v1.is_some()
            && self.submit_semantic_graph_v3.is_some()
            && self.cancel_semantic_graph_v2.is_some()
            && self.semantic_graph_v2_active_count.is_some()
            && self.storage_provider_wire_v1.is_some()
    }

    pub fn supports_state_read_v1(&self) -> bool {
        self.state_read_v1.is_some() && self.free.is_some()
    }

    pub fn supports_state_write_v1(&self) -> bool {
        self.state_write_v1.is_some() && self.free.is_some()
    }

    pub fn supports_state_snapshot_v1(&self) -> bool {
        self.state_snapshot_v1.is_some() && self.free.is_some()
    }

    pub fn supports_state_surface_v1(&self) -> bool {
        self.supports_state_write_v1()
            && self.supports_state_read_v1()
            && self.supports_state_snapshot_v1()
    }

    pub fn supports_rocksdb_persistence_capability(&self) -> Result<bool> {
        let caps = self.capabilities()?;
        Ok(
            json_bool_path(&caps, "rocksdb_persistence").unwrap_or(false)
                || json_bool_path(&caps, "persistence.rocksdb").unwrap_or(false)
                || json_bool_path(&caps, "persist.rocksdb").unwrap_or(false)
                || json_bool_path(&caps, "persist_delegate_runtime").unwrap_or(false),
        )
    }

    pub fn supports_proof_engine_v1(&self) -> bool {
        self.supports_execute_ops_wire_v1() && self.supports_state_read_v1()
    }

    fn state_json_call_v1(
        &self,
        call: Option<AoemStateJsonV1>,
        request: &[u8],
        label: &str,
    ) -> Result<Vec<u8>> {
        let Some(call) = call else {
            bail!("{label} not found in loaded DLL");
        };
        if request.is_empty() {
            bail!("{label} request must not be empty");
        }
        let mut output_ptr: *mut u8 = ptr::null_mut();
        let mut output_len = 0usize;
        let rc = unsafe {
            call(
                request.as_ptr(),
                request.len(),
                &mut output_ptr as *mut *mut u8,
                &mut output_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("{label} failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(output_ptr, output_len, label)
    }

    pub fn state_write_v1(&self, request: &[u8]) -> Result<Vec<u8>> {
        self.state_json_call_v1(self.state_write_v1, request, "aoem_state_write_v1 output")
    }

    pub fn state_read_v1(&self, request: &[u8]) -> Result<Vec<u8>> {
        self.state_json_call_v1(self.state_read_v1, request, "aoem_state_read_v1 output")
    }

    pub fn supports_integer_result_take_v1(&self) -> bool {
        self.integer_result_take_v1.is_some() && self.free.is_some()
    }

    pub fn supports_compute_result_take_v1(&self) -> bool {
        self.compute_result_take_v1.is_some() && self.free.is_some()
    }

    pub fn state_snapshot_v1(&self, request: &[u8]) -> Result<Vec<u8>> {
        self.state_json_call_v1(
            self.state_snapshot_v1,
            request,
            "aoem_state_snapshot_v1 output",
        )
    }

    pub fn state_write_json_v1(&self, key: &str, value: Value) -> Result<Value> {
        if key.is_empty() {
            bail!("aoem_state_write_v1 key must not be empty");
        }
        let request = serde_json::json!({ "key": key, "value": value }).to_string();
        let response = self.state_write_v1(request.as_bytes())?;
        let text =
            String::from_utf8(response).context("aoem_state_write_v1 returned non-utf8 json")?;
        serde_json::from_str(&text).with_context(|| format!("invalid state_write_v1 json: {text}"))
    }

    pub fn state_read_json_v1(&self, key: &str) -> Result<Value> {
        if key.is_empty() {
            bail!("aoem_state_read_v1 key must not be empty");
        }
        let request = serde_json::json!({ "key": key }).to_string();
        let response = self.state_read_v1(request.as_bytes())?;
        let text =
            String::from_utf8(response).context("aoem_state_read_v1 returned non-utf8 json")?;
        serde_json::from_str(&text).with_context(|| format!("invalid state_read_v1 json: {text}"))
    }

    pub fn state_snapshot_json_v1(&self, path: Option<&Path>) -> Result<Value> {
        let request = match path {
            Some(path) => serde_json::json!({ "path": path.to_string_lossy() }),
            None => serde_json::json!({}),
        }
        .to_string();
        let response = self.state_snapshot_v1(request.as_bytes())?;
        let text =
            String::from_utf8(response).context("aoem_state_snapshot_v1 returned non-utf8 json")?;
        serde_json::from_str(&text)
            .with_context(|| format!("invalid state_snapshot_v1 json: {text}"))
    }

    /// True when AOEM FFI exports both zkVM probe symbols.
    pub fn supports_zkvm_probe(&self) -> bool {
        self.zkvm_supported.is_some() && self.zkvm_trace_fib_prove_verify.is_some()
    }

    pub fn supports_zkvm_prove_verify_v1(&self) -> bool {
        self.zkvm_prove_verify_v1.is_some()
    }

    pub fn supports_mldsa_size_v1(&self) -> bool {
        self.mldsa_supported.is_some()
            && self.mldsa_pubkey_size.is_some()
            && self.mldsa_signature_size.is_some()
            && self.mldsa_secret_key_size.is_some()
    }

    pub fn supports_mldsa_keygen_v1(&self) -> bool {
        self.mldsa_keygen_v1.is_some() && self.free.is_some()
    }

    pub fn supports_mldsa_sign_v1(&self) -> bool {
        self.mldsa_sign_v1.is_some() && self.free.is_some()
    }

    pub fn supports_mldsa_verify_v1(&self) -> bool {
        self.mldsa_verify.is_some()
    }

    pub fn supports_mldsa_verify_auto_v1(&self) -> bool {
        self.mldsa_verify_auto.is_some()
    }

    pub fn supports_mldsa_verify_batch_v1(&self) -> bool {
        self.mldsa_verify_batch_v1.is_some() && self.free.is_some()
    }

    pub fn supports_hash_v1(&self) -> bool {
        self.sha256_v1.is_some() && self.keccak256_v1.is_some() && self.blake3_256_v1.is_some()
    }

    /// True when AOEM FFI exports both ring-signature probe and verify symbols.
    pub fn supports_ring_signature_verify(&self) -> bool {
        self.ring_signature_supported.is_some() && self.ring_signature_verify_web30_v1.is_some()
    }

    pub fn supports_ring_signature_keygen_v1(&self) -> bool {
        self.ring_signature_keygen_v1.is_some() && self.free.is_some()
    }

    /// True when AOEM FFI exports Web30-compatible ring-signature sign symbols.
    pub fn supports_ring_signature_sign_web30_v1(&self) -> bool {
        self.ring_signature_sign_web30_v1.is_some() && self.free.is_some()
    }

    pub fn supports_ring_signature_verify_batch_web30_v1(&self) -> bool {
        self.ring_signature_verify_batch_web30_v1.is_some()
    }

    pub fn supports_groth16_prove_v1(&self) -> bool {
        self.groth16_prove_v1.is_some()
    }

    pub fn supports_groth16_prove_batch_v1(&self) -> bool {
        self.groth16_prove_batch_v1.is_some()
    }

    pub fn supports_groth16_verify_v1(&self) -> bool {
        self.groth16_verify_v1.is_some()
    }

    pub fn supports_groth16_verify_batch_v1(&self) -> bool {
        self.groth16_verify_batch_v1.is_some() && self.free.is_some()
    }

    pub fn supports_groth16_prove_auto_path(&self) -> bool {
        self.groth16_prove_batch_v1.is_some() || self.groth16_prove_v1.is_some()
    }

    pub fn supports_bulletproof_v1(&self) -> bool {
        self.bulletproof_prove_v1.is_some() && self.bulletproof_verify_v1.is_some()
    }

    pub fn supports_bulletproof_batch_v1(&self) -> bool {
        self.bulletproof_prove_batch_v1.is_some() && self.bulletproof_verify_batch_v1.is_some()
    }

    pub fn supports_ringct_v1(&self) -> bool {
        self.ringct_prove_v1.is_some() && self.ringct_verify_v1.is_some()
    }

    pub fn supports_ringct_batch_v1(&self) -> bool {
        self.ringct_prove_batch_v1.is_some() && self.ringct_verify_batch_v1.is_some()
    }

    pub fn supports_kms_sign_v1(&self) -> bool {
        self.kms_sign_v1.is_some() && self.free.is_some()
    }

    pub fn supports_hsm_sign_v1(&self) -> bool {
        self.hsm_sign_v1.is_some() && self.free.is_some()
    }

    pub fn supports_ed25519_verify_v1(&self) -> bool {
        self.ed25519_verify_v1.is_some()
    }

    pub fn supports_ed25519_verify_batch_v1(&self) -> bool {
        self.ed25519_verify_batch_v1.is_some() && self.free.is_some()
    }

    pub fn supports_secp256k1_verify_v1(&self) -> bool {
        self.secp256k1_verify_v1.is_some()
    }

    pub fn supports_secp256k1_recover_pubkey_v1(&self) -> bool {
        self.secp256k1_recover_pubkey_v1.is_some() && self.free.is_some()
    }

    pub fn supports_privacy_batch_v1(&self) -> bool {
        self.supports_ring_signature_verify_batch_web30_v1()
            && self.supports_bulletproof_batch_v1()
            && self.supports_ringct_batch_v1()
    }

    pub fn supports_execute_legacy(&self) -> bool {
        self.execute.is_some() && self.free.is_some()
    }

    pub fn supports_execute_batch_legacy(&self) -> bool {
        self.execute_batch.is_some() && self.free.is_some()
    }

    pub fn supports_execute_primitive_v1(&self) -> bool {
        self.execute_primitive_v1.is_some() && self.free.is_some()
    }

    /// Returns AOEM-provided zkVM capability bit from exported symbol.
    /// `None` means the loaded AOEM library does not export this symbol.
    pub fn zkvm_supported_flag(&self) -> Option<bool> {
        self.zkvm_supported.map(|f| unsafe { f() != 0 })
    }

    /// Executes AOEM built-in Trace/Fibonacci prove+verify probe and returns raw rc.
    /// `None` means the loaded AOEM library does not export this symbol.
    pub fn zkvm_trace_fib_probe_rc(
        &self,
        rounds: u32,
        witness_a: u64,
        witness_b: u64,
    ) -> Option<i32> {
        self.zkvm_trace_fib_prove_verify
            .map(|f| unsafe { f(rounds, witness_a, witness_b) })
    }

    pub fn zkvm_prove_verify_v1(
        &self,
        backend: u32,
        program: &[u8],
        witness: &[u8],
    ) -> Result<bool> {
        let Some(verify_fn) = self.zkvm_prove_verify_v1 else {
            bail!("aoem_zkvm_prove_verify_v1 not found in loaded DLL");
        };
        let mut out_verified = 0u32;
        let rc = unsafe {
            verify_fn(
                backend,
                program.as_ptr(),
                program.len(),
                witness.as_ptr(),
                witness.len(),
                &mut out_verified as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_zkvm_prove_verify_v1 failed: rc={rc}");
        }
        Ok(out_verified != 0)
    }

    pub fn mldsa_supported_flag(&self) -> Option<bool> {
        self.mldsa_supported.map(|f| unsafe { f() != 0 })
    }

    pub fn mldsa_pubkey_size_v1(&self, level: u32) -> Result<usize> {
        let Some(size_fn) = self.mldsa_pubkey_size else {
            bail!("aoem_mldsa_pubkey_size not found in loaded DLL");
        };
        let size = unsafe { size_fn(level) } as usize;
        if size == 0 {
            bail!("aoem_mldsa_pubkey_size returned 0 for level={level}");
        }
        Ok(size)
    }

    pub fn mldsa_signature_size_v1(&self, level: u32) -> Result<usize> {
        let Some(size_fn) = self.mldsa_signature_size else {
            bail!("aoem_mldsa_signature_size not found in loaded DLL");
        };
        let size = unsafe { size_fn(level) } as usize;
        if size == 0 {
            bail!("aoem_mldsa_signature_size returned 0 for level={level}");
        }
        Ok(size)
    }

    pub fn mldsa_secret_key_size_v1(&self, level: u32) -> Result<usize> {
        let Some(size_fn) = self.mldsa_secret_key_size else {
            bail!("aoem_mldsa_secret_key_size not found in loaded DLL");
        };
        let size = unsafe { size_fn(level) } as usize;
        if size == 0 {
            bail!("aoem_mldsa_secret_key_size returned 0 for level={level}");
        }
        Ok(size)
    }

    pub fn mldsa_keygen_v1(&self, level: u32) -> Result<(Vec<u8>, Vec<u8>)> {
        let Some(keygen_fn) = self.mldsa_keygen_v1 else {
            bail!("aoem_mldsa_keygen_v1 not found in loaded DLL");
        };
        let free = self
            .free
            .ok_or_else(|| anyhow!("aoem_free not found in loaded DLL"))?;
        let public_len = self.mldsa_pubkey_size_v1(level)?;
        let secret_len = self.mldsa_secret_key_size_v1(level)?;
        call_mldsa_keygen_owned(keygen_fn, free, level, public_len, secret_len)
    }

    pub fn mldsa_sign_v1(&self, level: u32, secret_key: &[u8], message: &[u8]) -> Result<Vec<u8>> {
        let Some(sign_fn) = self.mldsa_sign_v1 else {
            bail!("aoem_mldsa_sign_v1 not found in loaded DLL");
        };
        if secret_key.is_empty() {
            bail!("mldsa secret_key must not be empty");
        }
        let mut signature_ptr: *mut u8 = ptr::null_mut();
        let mut signature_len = 0usize;
        let rc = unsafe {
            sign_fn(
                level,
                secret_key.as_ptr(),
                secret_key.len(),
                message.as_ptr(),
                message.len(),
                &mut signature_ptr as *mut *mut u8,
                &mut signature_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_mldsa_sign_v1 failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(signature_ptr, signature_len, "mldsa signature")
    }

    pub fn mldsa_verify_v1(
        &self,
        level: u32,
        pubkey: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<bool> {
        let Some(verify_fn) = self.mldsa_verify else {
            bail!("aoem_mldsa_verify not found in loaded DLL");
        };
        if pubkey.is_empty() {
            bail!("mldsa pubkey must not be empty");
        }
        if signature.is_empty() {
            bail!("mldsa signature must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                level,
                pubkey.as_ptr(),
                pubkey.len(),
                message.as_ptr(),
                message.len(),
                signature.as_ptr(),
                signature.len(),
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_mldsa_verify failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn mldsa_verify_auto_v1(
        &self,
        pubkey: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<bool> {
        let Some(verify_fn) = self.mldsa_verify_auto else {
            bail!("aoem_mldsa_verify_auto not found in loaded DLL");
        };
        if pubkey.is_empty() {
            bail!("mldsa pubkey must not be empty");
        }
        if signature.is_empty() {
            bail!("mldsa signature must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                pubkey.as_ptr(),
                pubkey.len(),
                message.as_ptr(),
                message.len(),
                signature.as_ptr(),
                signature.len(),
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_mldsa_verify_auto failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn mldsa_verify_batch_v1(&self, items: &[AoemMldsaVerifyItemRef<'_>]) -> Result<Vec<bool>> {
        let Some(batch_fn) = self.mldsa_verify_batch_v1 else {
            bail!("aoem_mldsa_verify_batch_v1 not found in loaded DLL");
        };
        if items.is_empty() {
            return Ok(Vec::new());
        }
        // Reject the known row count before allocating the ABI descriptor list.
        validate_mldsa_batch_count(items.len())?;
        let free = self
            .free
            .ok_or_else(|| anyhow!("aoem_free not found in loaded DLL"))?;
        let mut raw_items = Vec::with_capacity(items.len());
        for item in items {
            if item.pubkey.is_empty() {
                bail!("mldsa batch pubkey must not be empty");
            }
            if item.signature.is_empty() {
                bail!("mldsa batch signature must not be empty");
            }
            raw_items.push(AoemMldsaVerifyItemV1 {
                level: item.level,
                pubkey_ptr: item.pubkey.as_ptr(),
                pubkey_len: item.pubkey.len(),
                message_ptr: item.message.as_ptr(),
                message_len: item.message.len(),
                signature_ptr: item.signature.as_ptr(),
                signature_len: item.signature.len(),
            });
        }
        call_mldsa_verify_batch_owned(batch_fn, free, &raw_items)
    }

    pub fn sha256_v1(&self, data: &[u8]) -> Result<[u8; 32]> {
        let Some(hash_fn) = self.sha256_v1 else {
            bail!("aoem_sha256_v1 not found in loaded DLL");
        };
        self.run_hash32_v1(data, hash_fn, "aoem_sha256_v1")
    }

    pub fn keccak256_v1(&self, data: &[u8]) -> Result<[u8; 32]> {
        let Some(hash_fn) = self.keccak256_v1 else {
            bail!("aoem_keccak256_v1 not found in loaded DLL");
        };
        self.run_hash32_v1(data, hash_fn, "aoem_keccak256_v1")
    }

    pub fn blake3_256_v1(&self, data: &[u8]) -> Result<[u8; 32]> {
        let Some(hash_fn) = self.blake3_256_v1 else {
            bail!("aoem_blake3_256_v1 not found in loaded DLL");
        };
        self.run_hash32_v1(data, hash_fn, "aoem_blake3_256_v1")
    }

    fn run_hash32_v1(
        &self,
        data: &[u8],
        hash_fn: unsafe extern "C" fn(*const u8, usize, *mut u8) -> i32,
        label: &str,
    ) -> Result<[u8; 32]> {
        let mut out = [0u8; 32];
        let rc = unsafe { hash_fn(data.as_ptr(), data.len(), out.as_mut_ptr()) };
        if rc != 0 {
            bail!("{label} failed: rc={rc}");
        }
        Ok(out)
    }

    /// Returns AOEM-provided ring signature capability bit from exported symbol.
    /// `None` means the loaded AOEM library does not export this symbol.
    pub fn ring_signature_supported_flag(&self) -> Option<bool> {
        self.ring_signature_supported.map(|f| unsafe { f() != 0 })
    }

    fn copy_aoem_owned_bytes(&self, ptr: *mut u8, len: usize, ctx: &str) -> Result<Vec<u8>> {
        let free_fn = self
            .free
            .ok_or_else(|| anyhow!("aoem_free not found in loaded DLL"))?;
        if ptr.is_null() {
            if len == 0 {
                return Ok(Vec::new());
            }
            bail!("{ctx} returned null buffer");
        }
        if len > MAX_AOEM_OWNED_BUFFER_BYTES {
            unsafe { free_fn(ptr, len) };
            bail!(
                "{ctx} returned oversized AOEM buffer: len={} > max={}",
                len,
                MAX_AOEM_OWNED_BUFFER_BYTES
            );
        }
        if len == 0 {
            unsafe { free_fn(ptr, len) };
            return Ok(Vec::new());
        }
        let out = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) }.to_vec();
        unsafe { free_fn(ptr, len) };
        Ok(out)
    }

    fn decode_len_prefixed_blob_list_wire_v1<'b>(
        &self,
        input: &'b [u8],
        label: &str,
    ) -> Result<Vec<&'b [u8]>> {
        if input.len() < 4 {
            bail!("{label} wire too short");
        }
        let mut cursor = 0usize;
        let count = u32::from_le_bytes([input[0], input[1], input[2], input[3]]) as usize;
        cursor += 4;
        if count == 0 {
            bail!("{label} wire has zero items");
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            if cursor + 4 > input.len() {
                bail!("{label} wire truncated on length prefix");
            }
            let len = u32::from_le_bytes([
                input[cursor],
                input[cursor + 1],
                input[cursor + 2],
                input[cursor + 3],
            ]) as usize;
            cursor += 4;
            if len == 0 {
                bail!("{label} wire contains empty item");
            }
            if cursor + len > input.len() {
                bail!("{label} wire truncated on payload");
            }
            out.push(&input[cursor..cursor + len]);
            cursor += len;
        }
        if cursor != input.len() {
            bail!("{label} wire has trailing bytes");
        }
        Ok(out)
    }

    fn encode_len_prefixed_blob_list_wire_v1(
        &self,
        items: &[Vec<u8>],
        label: &str,
    ) -> Result<Vec<u8>> {
        if items.is_empty() {
            bail!("{label} wire requires at least one item");
        }
        let mut out =
            Vec::with_capacity(4 + items.iter().map(|item| 4 + item.len()).sum::<usize>());
        out.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for item in items {
            if item.is_empty() {
                bail!("{label} wire does not allow empty item");
            }
            out.extend_from_slice(&(item.len() as u32).to_le_bytes());
            out.extend_from_slice(item);
        }
        Ok(out)
    }

    /// Generates a ring-signature public/secret keypair via AOEM FFI.
    pub fn ring_signature_keygen_v1(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        let Some(keygen_fn) = self.ring_signature_keygen_v1 else {
            bail!("aoem_ring_signature_keygen_v1 not found in loaded DLL");
        };
        let mut public_key_ptr: *mut u8 = ptr::null_mut();
        let mut public_key_len = 0usize;
        let mut secret_key_ptr: *mut u8 = ptr::null_mut();
        let mut secret_key_len = 0usize;
        let rc = unsafe {
            keygen_fn(
                &mut public_key_ptr as *mut *mut u8,
                &mut public_key_len as *mut usize,
                &mut secret_key_ptr as *mut *mut u8,
                &mut secret_key_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_ring_signature_keygen_v1 failed: rc={rc}");
        }
        let public_key =
            self.copy_aoem_owned_bytes(public_key_ptr, public_key_len, "ring keygen public key")?;
        let secret_key =
            self.copy_aoem_owned_bytes(secret_key_ptr, secret_key_len, "ring keygen secret key")?;
        Ok((public_key, secret_key))
    }

    /// Signs a Web30 ring-signature payload via AOEM FFI and returns JSON bytes.
    pub fn ring_signature_sign_web30_v1(
        &self,
        ring_json: &[u8],
        secret_index: u32,
        secret_key: &[u8],
        public_key: &[u8],
        message: &[u8],
        amount: u128,
    ) -> Result<Vec<u8>> {
        let Some(sign_fn) = self.ring_signature_sign_web30_v1 else {
            bail!("aoem_ring_signature_sign_web30_v1 not found in loaded DLL");
        };
        if ring_json.is_empty() {
            bail!("ring-signature ring_json must not be empty");
        }
        if secret_key.is_empty() {
            bail!("ring-signature secret_key must not be empty");
        }
        if public_key.is_empty() {
            bail!("ring-signature public_key must not be empty");
        }
        let mut signature_ptr: *mut u8 = ptr::null_mut();
        let mut signature_len = 0usize;
        let amount_lo = amount as u64;
        let amount_hi = (amount >> 64) as u64;
        let rc = unsafe {
            sign_fn(
                ring_json.as_ptr(),
                ring_json.len(),
                secret_index,
                secret_key.as_ptr(),
                secret_key.len(),
                public_key.as_ptr(),
                public_key.len(),
                message.as_ptr(),
                message.len(),
                amount_lo,
                amount_hi,
                &mut signature_ptr as *mut *mut u8,
                &mut signature_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_ring_signature_sign_web30_v1 failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(signature_ptr, signature_len, "ring sign signature")
    }

    /// Verifies a web30 ring-signature payload via AOEM FFI.
    /// Signature payload must be JSON bytes following AOEM web30 schema.
    pub fn ring_signature_verify_web30_v1(
        &self,
        signature_json: &[u8],
        message: &[u8],
        amount: u128,
    ) -> Result<bool> {
        let Some(verify_fn) = self.ring_signature_verify_web30_v1 else {
            bail!(
                "aoem_ring_signature_verify_web30_v1 not found in loaded DLL (requires AOEM ring-signature ABI build)"
            );
        };
        if signature_json.is_empty() {
            bail!("ring-signature payload must not be empty");
        }
        let mut out_valid = 0u32;
        let amount_lo = amount as u64;
        let amount_hi = (amount >> 64) as u64;
        let rc = unsafe {
            verify_fn(
                signature_json.as_ptr(),
                signature_json.len(),
                message.as_ptr(),
                message.len(),
                amount_lo,
                amount_hi,
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_ring_signature_verify_web30_v1 failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn ed25519_verify_v1(
        &self,
        pubkey: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<bool> {
        let Some(verify_fn) = self.ed25519_verify_v1 else {
            bail!("aoem_ed25519_verify_v1 not found in loaded DLL");
        };
        if pubkey.is_empty() {
            bail!("ed25519 pubkey must not be empty");
        }
        if signature.is_empty() {
            bail!("ed25519 signature must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                pubkey.as_ptr(),
                pubkey.len(),
                message.as_ptr(),
                message.len(),
                signature.as_ptr(),
                signature.len(),
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_ed25519_verify_v1 failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn ed25519_verify_batch_v1(
        &self,
        items: &[AoemEd25519VerifyItemRef<'_>],
    ) -> Result<Vec<bool>> {
        let Some(batch_fn) = self.ed25519_verify_batch_v1 else {
            bail!("aoem_ed25519_verify_batch_v1 not found in loaded DLL");
        };
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let mut raw_items = Vec::with_capacity(items.len());
        for item in items {
            if item.pubkey.is_empty() {
                bail!("ed25519 batch pubkey must not be empty");
            }
            if item.signature.is_empty() {
                bail!("ed25519 batch signature must not be empty");
            }
            raw_items.push(AoemEd25519VerifyItemV1 {
                pubkey_ptr: item.pubkey.as_ptr(),
                pubkey_len: item.pubkey.len(),
                message_ptr: item.message.as_ptr(),
                message_len: item.message.len(),
                signature_ptr: item.signature.as_ptr(),
                signature_len: item.signature.len(),
            });
        }
        let mut out_results_ptr: *mut u8 = ptr::null_mut();
        let mut out_results_len = 0usize;
        let mut out_valid_count = 0u32;
        let rc = unsafe {
            batch_fn(
                raw_items.as_ptr(),
                raw_items.len(),
                &mut out_results_ptr as *mut *mut u8,
                &mut out_results_len as *mut usize,
                &mut out_valid_count as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_ed25519_verify_batch_v1 failed: rc={rc}");
        }
        let out_results =
            self.copy_aoem_owned_bytes(out_results_ptr, out_results_len, "ed25519 batch results")?;
        if out_results.len() != items.len() {
            bail!(
                "ed25519 batch results length mismatch: expected {}, got {}",
                items.len(),
                out_results.len()
            );
        }
        Ok(out_results.into_iter().map(|v| v != 0).collect())
    }

    pub fn secp256k1_verify_v1(
        &self,
        message32: &[u8],
        signature65: &[u8],
        pubkey: &[u8],
    ) -> Result<bool> {
        let Some(verify_fn) = self.secp256k1_verify_v1 else {
            bail!("aoem_secp256k1_verify_v1 not found in loaded DLL");
        };
        if message32.len() != 32 {
            bail!(
                "secp256k1 message32 must be 32 bytes, got {}",
                message32.len()
            );
        }
        if signature65.len() != 65 {
            bail!(
                "secp256k1 signature65 must be 65 bytes, got {}",
                signature65.len()
            );
        }
        if pubkey.is_empty() {
            bail!("secp256k1 pubkey must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                message32.as_ptr(),
                message32.len(),
                signature65.as_ptr(),
                signature65.len(),
                pubkey.as_ptr(),
                pubkey.len(),
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_secp256k1_verify_v1 failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn secp256k1_recover_pubkey_v1(
        &self,
        message32: &[u8],
        signature65: &[u8],
    ) -> Result<Vec<u8>> {
        let Some(recover_fn) = self.secp256k1_recover_pubkey_v1 else {
            bail!("aoem_secp256k1_recover_pubkey_v1 not found in loaded DLL");
        };
        if message32.len() != 32 {
            bail!(
                "secp256k1 message32 must be 32 bytes, got {}",
                message32.len()
            );
        }
        if signature65.len() != 65 {
            bail!(
                "secp256k1 signature65 must be 65 bytes, got {}",
                signature65.len()
            );
        }
        let mut out_pubkey_ptr: *mut u8 = ptr::null_mut();
        let mut out_pubkey_len = 0usize;
        let rc = unsafe {
            recover_fn(
                message32.as_ptr(),
                message32.len(),
                signature65.as_ptr(),
                signature65.len(),
                &mut out_pubkey_ptr as *mut *mut u8,
                &mut out_pubkey_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_secp256k1_recover_pubkey_v1 failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(out_pubkey_ptr, out_pubkey_len, "secp256k1 recovered pubkey")
    }

    /// Groth16 batch prove entry for host-side high-throughput usage.
    /// Input wire format:
    /// - [count:u32_le][len:u32_le][witness_bytes]...
    /// - witness bytes are same as single prove: 24 bytes [a:u64][b:u64][c:u64].
    ///
    /// Return:
    /// - vk bytes (shared)
    /// - proofs wire: [count:u32_le][len:u32_le][proof]...
    /// - public inputs wire: [count:u32_le][len:u32_le][FR_VEC_WIRE_V1]...
    ///
    /// Auto-path behavior:
    /// - Prefer `aoem_groth16_prove_batch_v1` when exported by DLL.
    /// - Fallback to `aoem_groth16_prove_v1` loop when batch symbol is missing.
    pub fn groth16_prove_batch_v1(
        &self,
        witnesses_wire: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        if witnesses_wire.is_empty() {
            bail!("groth16 witnesses wire must not be empty");
        }

        if let Some(batch_fn) = self.groth16_prove_batch_v1 {
            let mut vk_ptr: *mut u8 = ptr::null_mut();
            let mut vk_len = 0usize;
            let mut proofs_wire_ptr: *mut u8 = ptr::null_mut();
            let mut proofs_wire_len = 0usize;
            let mut inputs_wire_ptr: *mut u8 = ptr::null_mut();
            let mut inputs_wire_len = 0usize;
            let rc = unsafe {
                batch_fn(
                    witnesses_wire.as_ptr(),
                    witnesses_wire.len(),
                    &mut vk_ptr as *mut *mut u8,
                    &mut vk_len as *mut usize,
                    &mut proofs_wire_ptr as *mut *mut u8,
                    &mut proofs_wire_len as *mut usize,
                    &mut inputs_wire_ptr as *mut *mut u8,
                    &mut inputs_wire_len as *mut usize,
                )
            };
            if rc != 0 {
                bail!("aoem_groth16_prove_batch_v1 failed: rc={rc}");
            }
            let vk = self.copy_aoem_owned_bytes(vk_ptr, vk_len, "groth16 batch vk")?;
            let proofs_wire = self.copy_aoem_owned_bytes(
                proofs_wire_ptr,
                proofs_wire_len,
                "groth16 batch proofs wire",
            )?;
            let public_inputs_wire = self.copy_aoem_owned_bytes(
                inputs_wire_ptr,
                inputs_wire_len,
                "groth16 batch public inputs wire",
            )?;
            return Ok((vk, proofs_wire, public_inputs_wire));
        }

        let Some(single_fn) = self.groth16_prove_v1 else {
            bail!("aoem_groth16_prove_batch_v1/aoem_groth16_prove_v1 not found in loaded DLL");
        };

        let witness_items =
            self.decode_len_prefixed_blob_list_wire_v1(witnesses_wire, "groth16 witness batch")?;
        let mut shared_vk: Option<Vec<u8>> = None;
        let mut proofs = Vec::with_capacity(witness_items.len());
        let mut inputs = Vec::with_capacity(witness_items.len());
        for witness in witness_items {
            let mut vk_ptr: *mut u8 = ptr::null_mut();
            let mut vk_len = 0usize;
            let mut proof_ptr: *mut u8 = ptr::null_mut();
            let mut proof_len = 0usize;
            let mut input_ptr: *mut u8 = ptr::null_mut();
            let mut input_len = 0usize;
            let rc = unsafe {
                single_fn(
                    witness.as_ptr(),
                    witness.len(),
                    &mut vk_ptr as *mut *mut u8,
                    &mut vk_len as *mut usize,
                    &mut proof_ptr as *mut *mut u8,
                    &mut proof_len as *mut usize,
                    &mut input_ptr as *mut *mut u8,
                    &mut input_len as *mut usize,
                )
            };
            if rc != 0 {
                bail!("aoem_groth16_prove_v1 fallback failed: rc={rc}");
            }
            let vk = self.copy_aoem_owned_bytes(vk_ptr, vk_len, "groth16 fallback vk")?;
            if shared_vk.is_none() {
                shared_vk = Some(vk);
            }
            proofs.push(self.copy_aoem_owned_bytes(
                proof_ptr,
                proof_len,
                "groth16 fallback proof",
            )?);
            inputs.push(self.copy_aoem_owned_bytes(
                input_ptr,
                input_len,
                "groth16 fallback inputs",
            )?);
        }
        let vk = shared_vk.ok_or_else(|| anyhow!("groth16 witness batch is empty"))?;
        let proofs_wire =
            self.encode_len_prefixed_blob_list_wire_v1(&proofs, "groth16 proofs batch")?;
        let public_inputs_wire =
            self.encode_len_prefixed_blob_list_wire_v1(&inputs, "groth16 public inputs batch")?;
        Ok((vk, proofs_wire, public_inputs_wire))
    }

    pub fn groth16_verify_v1(&self, vk: &[u8], proof: &[u8], public_inputs: &[u8]) -> Result<bool> {
        let Some(verify_fn) = self.groth16_verify_v1 else {
            bail!("aoem_groth16_verify_v1 not found in loaded DLL");
        };
        if vk.is_empty() {
            bail!("groth16 vk must not be empty");
        }
        if proof.is_empty() {
            bail!("groth16 proof must not be empty");
        }
        if public_inputs.is_empty() {
            bail!("groth16 public_inputs must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                vk.as_ptr(),
                vk.len(),
                proof.as_ptr(),
                proof.len(),
                public_inputs.as_ptr(),
                public_inputs.len(),
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_groth16_verify_v1 failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn groth16_verify_batch_v1(
        &self,
        vk: &[u8],
        proofs_wire: &[u8],
        public_inputs_wire: &[u8],
    ) -> Result<Vec<bool>> {
        let Some(batch_fn) = self.groth16_verify_batch_v1 else {
            bail!("aoem_groth16_verify_batch_v1 not found in loaded DLL");
        };
        if vk.is_empty() {
            bail!("groth16 batch vk must not be empty");
        }
        if proofs_wire.is_empty() {
            bail!("groth16 batch proofs_wire must not be empty");
        }
        if public_inputs_wire.is_empty() {
            bail!("groth16 batch public_inputs_wire must not be empty");
        }
        let mut out_results_ptr: *mut u8 = ptr::null_mut();
        let mut out_results_len = 0usize;
        let mut out_valid_count = 0u32;
        let rc = unsafe {
            batch_fn(
                vk.as_ptr(),
                vk.len(),
                proofs_wire.as_ptr(),
                proofs_wire.len(),
                public_inputs_wire.as_ptr(),
                public_inputs_wire.len(),
                &mut out_results_ptr as *mut *mut u8,
                &mut out_results_len as *mut usize,
                &mut out_valid_count as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_groth16_verify_batch_v1 failed: rc={rc}");
        }
        let out_results = self.copy_aoem_owned_bytes(
            out_results_ptr,
            out_results_len,
            "groth16 batch verify results",
        )?;
        Ok(out_results.into_iter().map(|v| v != 0).collect())
    }

    pub fn bulletproof_prove_v1(&self, amount: u128, bits: u32) -> Result<(Vec<u8>, Vec<u8>)> {
        let Some(prove_fn) = self.bulletproof_prove_v1 else {
            bail!("aoem_bulletproof_prove_v1 not found in loaded DLL");
        };
        let amount_lo = amount as u64;
        let amount_hi = (amount >> 64) as u64;
        let mut commitment_ptr: *mut u8 = ptr::null_mut();
        let mut commitment_len = 0usize;
        let mut proof_ptr: *mut u8 = ptr::null_mut();
        let mut proof_len = 0usize;
        let rc = unsafe {
            prove_fn(
                amount_lo,
                amount_hi,
                bits,
                &mut commitment_ptr as *mut *mut u8,
                &mut commitment_len as *mut usize,
                &mut proof_ptr as *mut *mut u8,
                &mut proof_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_bulletproof_prove_v1 failed: rc={rc}");
        }
        let commitment =
            self.copy_aoem_owned_bytes(commitment_ptr, commitment_len, "bulletproof commitment")?;
        let proof = self.copy_aoem_owned_bytes(proof_ptr, proof_len, "bulletproof proof")?;
        Ok((commitment, proof))
    }

    pub fn bulletproof_verify_v1(
        &self,
        commitment: &[u8],
        proof: &[u8],
        bits: u32,
    ) -> Result<bool> {
        let Some(verify_fn) = self.bulletproof_verify_v1 else {
            bail!("aoem_bulletproof_verify_v1 not found in loaded DLL");
        };
        if commitment.is_empty() {
            bail!("bulletproof commitment must not be empty");
        }
        if proof.is_empty() {
            bail!("bulletproof proof must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                commitment.as_ptr(),
                commitment.len(),
                proof.as_ptr(),
                proof.len(),
                bits,
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_bulletproof_verify_v1 failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn ringct_prove_v1(&self, message: &[u8], amount: u128, ring_size: u32) -> Result<Vec<u8>> {
        let Some(prove_fn) = self.ringct_prove_v1 else {
            bail!("aoem_ringct_prove_v1 not found in loaded DLL");
        };
        if ring_size < 2 {
            bail!("ringct ring_size must be >= 2");
        }
        let amount_lo = amount as u64;
        let amount_hi = (amount >> 64) as u64;
        let mut payload_ptr: *mut u8 = ptr::null_mut();
        let mut payload_len = 0usize;
        let rc = unsafe {
            prove_fn(
                message.as_ptr(),
                message.len(),
                amount_lo,
                amount_hi,
                ring_size,
                &mut payload_ptr as *mut *mut u8,
                &mut payload_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_ringct_prove_v1 failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(payload_ptr, payload_len, "ringct tx payload")
    }

    pub fn ringct_verify_v1(&self, tx_payload: &[u8], tx_encoding: u32) -> Result<bool> {
        let Some(verify_fn) = self.ringct_verify_v1 else {
            bail!("aoem_ringct_verify_v1 not found in loaded DLL");
        };
        if tx_payload.is_empty() {
            bail!("ringct tx_payload must not be empty");
        }
        let mut out_valid = 0u32;
        let rc = unsafe {
            verify_fn(
                tx_payload.as_ptr(),
                tx_payload.len(),
                tx_encoding,
                &mut out_valid as *mut u32,
            )
        };
        if rc != 0 {
            bail!("aoem_ringct_verify_v1 failed: rc={rc}");
        }
        Ok(out_valid != 0)
    }

    pub fn kms_sign_v1(&self, level: u32, key_material: &[u8], message: &[u8]) -> Result<Vec<u8>> {
        let Some(sign_fn) = self.kms_sign_v1 else {
            bail!("aoem_kms_sign_v1 not found in loaded DLL");
        };
        if key_material.is_empty() {
            bail!("kms key_material must not be empty");
        }
        let mut signature_ptr: *mut u8 = ptr::null_mut();
        let mut signature_len = 0usize;
        let rc = unsafe {
            sign_fn(
                level,
                key_material.as_ptr(),
                key_material.len(),
                message.as_ptr(),
                message.len(),
                &mut signature_ptr as *mut *mut u8,
                &mut signature_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_kms_sign_v1 failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(signature_ptr, signature_len, "kms signature")
    }

    pub fn hsm_sign_v1(&self, level: u32, key_material: &[u8], message: &[u8]) -> Result<Vec<u8>> {
        let Some(sign_fn) = self.hsm_sign_v1 else {
            bail!("aoem_hsm_sign_v1 not found in loaded DLL");
        };
        if key_material.is_empty() {
            bail!("hsm key_material must not be empty");
        }
        let mut signature_ptr: *mut u8 = ptr::null_mut();
        let mut signature_len = 0usize;
        let rc = unsafe {
            sign_fn(
                level,
                key_material.as_ptr(),
                key_material.len(),
                message.as_ptr(),
                message.len(),
                &mut signature_ptr as *mut *mut u8,
                &mut signature_len as *mut usize,
            )
        };
        if rc != 0 {
            bail!("aoem_hsm_sign_v1 failed: rc={rc}");
        }
        self.copy_aoem_owned_bytes(signature_ptr, signature_len, "hsm signature")
    }

    pub fn recommend_parallelism(
        &self,
        txs: u64,
        batch: u32,
        key_space: u64,
        rw: f64,
    ) -> Option<usize> {
        let f = self.recommend_parallelism?;
        let rec = unsafe { f(txs, batch, key_space, rw) } as usize;
        Some(rec.max(1))
    }

    pub fn smoke(&self) -> Result<Value> {
        if self.abi() != 1 {
            bail!("AOEM ABI mismatch: expected 1, got {}", self.abi());
        }

        let handle = self.create_handle()?;
        let mut key = 107u64.to_le_bytes();
        let mut value = 1u64.to_le_bytes();
        let op = AoemOpV2 {
            opcode: 2,
            flags: 0,
            reserved: 0,
            key_ptr: key.as_mut_ptr(),
            key_len: key.len() as u32,
            value_ptr: value.as_mut_ptr(),
            value_len: value.len() as u32,
            delta: 0,
            expect_version: u64::MAX,
            plan_id: 1,
        };
        let res = handle.execute_ops_v2(&[op])?;
        Ok(serde_json::json!({
            "processed": res.processed,
            "success": res.success,
            "failed_index": res.failed_index,
            "total_writes": res.total_writes
        }))
    }
}

impl Drop for AoemDyn {
    fn drop(&mut self) {
        if self.unload_on_drop {
            unsafe {
                ManuallyDrop::drop(&mut self._lib);
            }
        }
    }
}

pub fn default_runtime_profile_path_for_dll(dll_path: &Path) -> PathBuf {
    if let Ok(override_path) = std::env::var("AOEM_RUNTIME_PROFILE") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    let parent = dll_path.parent().unwrap_or_else(|| Path::new("."));
    let parent_name = parent
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if parent_name == "bin" {
        let level1 = parent.parent().unwrap_or(parent);
        let level1_name = level1
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if level1_name == "persist" || level1_name == "wasm" {
            let level2 = level1.parent().unwrap_or(level1); // variants
            let level2_name = level2
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if level2_name == "variants" {
                let root = level2.parent().unwrap_or(level2);
                return root.join("config").join("aoem-runtime-profile.json");
            }
        }
        if level1_name == "core" {
            let platform_root = level1.parent().unwrap_or(level1);
            let repo_root = platform_root.parent().unwrap_or(platform_root);
            let common = repo_root.join("config").join("aoem-runtime-profile.json");
            if common.exists() {
                return common;
            }
            return platform_root
                .join("config")
                .join("aoem-runtime-profile.json");
        }
        return level1.join("config").join("aoem-runtime-profile.json");
    }
    parent.join("aoem-runtime-profile.json")
}

pub fn default_manifest_path_for_dll(dll_path: &Path) -> PathBuf {
    if let Ok(override_path) = std::env::var("AOEM_DLL_MANIFEST") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    let parent = dll_path.parent().unwrap_or_else(|| Path::new("."));
    let parent_name = parent
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if parent_name == "bin" {
        let level1 = parent.parent().unwrap_or(parent);
        let level1_name = level1
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if level1_name == "persist" || level1_name == "wasm" {
            let level2 = level1.parent().unwrap_or(level1); // variants
            let level2_name = level2
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if level2_name == "variants" {
                let root = level2.parent().unwrap_or(level2);
                return root.join("manifest").join("aoem-manifest.json");
            }
        }
        if level1_name == "core" {
            let platform_root = level1.parent().unwrap_or(level1);
            let repo_root = platform_root.parent().unwrap_or(platform_root);
            let common = repo_root.join("manifest").join("aoem-manifest.json");
            if common.exists() {
                return common;
            }
            return platform_root.join("manifest").join("aoem-manifest.json");
        }
        return level1.join("manifest").join("aoem-manifest.json");
    }
    parent.join("manifest").join("aoem-manifest.json")
}

fn default_host_dll_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "aoem_ffi.dll"
    } else if cfg!(target_os = "macos") {
        "libaoem_ffi.dylib"
    } else {
        "libaoem_ffi.so"
    }
}

fn current_platform_dir_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

pub fn default_host_dll_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("NOVOVM_AOEM_DLL").or_else(|_| std::env::var("AOEM_DLL")) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for base in [
        manifest_dir.join("..").join(".."),
        manifest_dir.join("..").join("..").join(".."),
    ] {
        let aoem_root = base.join("aoem");
        for candidate in [
            aoem_root
                .join(current_platform_dir_name())
                .join("core")
                .join("bin")
                .join(default_host_dll_name()),
            aoem_root.join("bin").join(default_host_dll_name()),
        ] {
            if candidate.exists() {
                return candidate;
            }
        }
    }
    manifest_dir
        .join("..")
        .join("..")
        .join("aoem")
        .join(current_platform_dir_name())
        .join("core")
        .join("bin")
        .join(default_host_dll_name())
}

fn with_default_host_dynlib<T>(f: impl FnOnce(&AoemDyn) -> Result<T>) -> Result<Option<T>> {
    AOEM_HOST_DYNLIB.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let loaded: std::result::Result<AoemDyn, String> = {
                let dll_path = default_host_dll_path();
                unsafe { AoemDyn::load(&dll_path) }
            }
            .map_err(|err| err.to_string());
            *slot = Some(loaded);
        }
        match slot.as_ref().expect("aoem host dynlib slot initialized") {
            Ok(dynlib) => f(dynlib).map(Some),
            Err(_) => Ok(None),
        }
    })
}

pub fn ed25519_verify_v1_auto(
    pubkey: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_ed25519_verify_v1() {
            bail!("aoem_ed25519_verify_v1 not supported by loaded DLL");
        }
        dynlib.ed25519_verify_v1(pubkey, message, signature)
    })
    .or_else(|_| Ok(None))
}

pub fn zkvm_prove_verify_v1_auto(
    backend: u32,
    program: &[u8],
    witness: &[u8],
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_zkvm_prove_verify_v1() {
            bail!("aoem_zkvm_prove_verify_v1 not supported by loaded DLL");
        }
        dynlib.zkvm_prove_verify_v1(backend, program, witness)
    })
    .or_else(|_| Ok(None))
}

pub fn mldsa_keygen_v1_auto(level: u32) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_mldsa_keygen_v1() {
            bail!("aoem_mldsa_keygen_v1 not supported by loaded DLL");
        }
        dynlib.mldsa_keygen_v1(level)
    })
    .or_else(|_| Ok(None))
}

pub fn mldsa_sign_v1_auto(
    level: u32,
    secret_key: &[u8],
    message: &[u8],
) -> Result<Option<Vec<u8>>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_mldsa_sign_v1() {
            bail!("aoem_mldsa_sign_v1 not supported by loaded DLL");
        }
        dynlib.mldsa_sign_v1(level, secret_key, message)
    })
    .or_else(|_| Ok(None))
}

pub fn mldsa_verify_v1_auto(
    level: u32,
    pubkey: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_mldsa_verify_v1() {
            bail!("aoem_mldsa_verify not supported by loaded DLL");
        }
        dynlib.mldsa_verify_v1(level, pubkey, message, signature)
    })
    .or_else(|_| Ok(None))
}

pub fn mldsa_verify_auto_v1_auto(
    pubkey: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_mldsa_verify_auto_v1() {
            bail!("aoem_mldsa_verify_auto not supported by loaded DLL");
        }
        dynlib.mldsa_verify_auto_v1(pubkey, message, signature)
    })
    .or_else(|_| Ok(None))
}

pub fn mldsa_verify_batch_v1_auto(
    items: &[AoemMldsaVerifyItemRef<'_>],
) -> Result<Option<Vec<bool>>> {
    if items.is_empty() {
        return Ok(Some(Vec::new()));
    }
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_mldsa_verify_batch_v1() {
            bail!("aoem_mldsa_verify_batch_v1 not supported by loaded DLL");
        }
        dynlib.mldsa_verify_batch_v1(items)
    })
    .or_else(|_| Ok(None))
}

pub fn sha256_v1_auto(data: &[u8]) -> Result<Option<[u8; 32]>> {
    with_default_host_dynlib(|dynlib| {
        if dynlib.sha256_v1.is_none() {
            bail!("aoem_sha256_v1 not supported by loaded DLL");
        }
        dynlib.sha256_v1(data)
    })
    .or_else(|_| Ok(None))
}

pub fn keccak256_v1_auto(data: &[u8]) -> Result<Option<[u8; 32]>> {
    with_default_host_dynlib(|dynlib| {
        if dynlib.keccak256_v1.is_none() {
            bail!("aoem_keccak256_v1 not supported by loaded DLL");
        }
        dynlib.keccak256_v1(data)
    })
    .or_else(|_| Ok(None))
}

pub fn blake3_256_v1_auto(data: &[u8]) -> Result<Option<[u8; 32]>> {
    with_default_host_dynlib(|dynlib| {
        if dynlib.blake3_256_v1.is_none() {
            bail!("aoem_blake3_256_v1 not supported by loaded DLL");
        }
        dynlib.blake3_256_v1(data)
    })
    .or_else(|_| Ok(None))
}

pub fn ed25519_verify_batch_v1_auto(
    items: &[AoemEd25519VerifyItemRef<'_>],
) -> Result<Option<Vec<bool>>> {
    if items.is_empty() {
        return Ok(Some(Vec::new()));
    }
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_ed25519_verify_batch_v1() {
            bail!("aoem_ed25519_verify_batch_v1 not supported by loaded DLL");
        }
        dynlib.ed25519_verify_batch_v1(items)
    })
    .or_else(|_| Ok(None))
}

pub fn secp256k1_verify_v1_auto(
    message32: &[u8],
    signature65: &[u8],
    pubkey: &[u8],
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_secp256k1_verify_v1() {
            bail!("aoem_secp256k1_verify_v1 not supported by loaded DLL");
        }
        dynlib.secp256k1_verify_v1(message32, signature65, pubkey)
    })
    .or_else(|_| Ok(None))
}

pub fn secp256k1_recover_pubkey_v1_auto(
    message32: &[u8],
    signature65: &[u8],
) -> Result<Option<Vec<u8>>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_secp256k1_recover_pubkey_v1() {
            bail!("aoem_secp256k1_recover_pubkey_v1 not supported by loaded DLL");
        }
        dynlib.secp256k1_recover_pubkey_v1(message32, signature65)
    })
    .or_else(|_| Ok(None))
}

pub fn bulletproof_prove_v1_auto(amount: u128, bits: u32) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_bulletproof_v1() {
            bail!("aoem_bulletproof_prove_v1 not supported by loaded DLL");
        }
        dynlib.bulletproof_prove_v1(amount, bits)
    })
    .or_else(|_| Ok(None))
}

pub fn bulletproof_verify_v1_auto(
    commitment: &[u8],
    proof: &[u8],
    bits: u32,
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_bulletproof_v1() {
            bail!("aoem_bulletproof_verify_v1 not supported by loaded DLL");
        }
        dynlib.bulletproof_verify_v1(commitment, proof, bits)
    })
    .or_else(|_| Ok(None))
}

pub fn ringct_prove_v1_auto(
    message: &[u8],
    amount: u128,
    ring_size: u32,
) -> Result<Option<Vec<u8>>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_ringct_v1() {
            bail!("aoem_ringct_prove_v1 not supported by loaded DLL");
        }
        dynlib.ringct_prove_v1(message, amount, ring_size)
    })
    .or_else(|_| Ok(None))
}

pub fn ringct_verify_v1_auto(tx_payload: &[u8], tx_encoding: u32) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_ringct_v1() {
            bail!("aoem_ringct_verify_v1 not supported by loaded DLL");
        }
        dynlib.ringct_verify_v1(tx_payload, tx_encoding)
    })
    .or_else(|_| Ok(None))
}

fn encode_single_blob_wire_v1(blob: &[u8], label: &str) -> Result<Vec<u8>> {
    if blob.is_empty() {
        bail!("{label} blob must not be empty");
    }
    let len_u32 =
        u32::try_from(blob.len()).map_err(|_| anyhow!("{label} blob too large: {}", blob.len()))?;
    let mut out = Vec::with_capacity(8usize.saturating_add(blob.len()));
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&len_u32.to_le_bytes());
    out.extend_from_slice(blob);
    Ok(out)
}

fn decode_single_blob_wire_v1(wire: &[u8], label: &str) -> Result<Vec<u8>> {
    if wire.len() < 8 {
        bail!("{label} wire too short");
    }
    let count = u32::from_le_bytes([wire[0], wire[1], wire[2], wire[3]]);
    if count != 1 {
        bail!("{label} wire expected count=1, got {}", count);
    }
    let len = u32::from_le_bytes([wire[4], wire[5], wire[6], wire[7]]) as usize;
    let end = 8usize.saturating_add(len);
    if len == 0 {
        bail!("{label} wire item must not be empty");
    }
    if wire.len() != end {
        bail!(
            "{label} wire size mismatch: expected {}, got {}",
            end,
            wire.len()
        );
    }
    Ok(wire[8..end].to_vec())
}

pub type Groth16ProveV1AutoOutput = (Vec<u8>, Vec<u8>, Vec<u8>);

pub fn groth16_prove_v1_auto(witness: &[u8]) -> Result<Option<Groth16ProveV1AutoOutput>> {
    with_default_host_dynlib(|dynlib| {
        if !dynlib.supports_groth16_prove_auto_path() {
            bail!("aoem_groth16_prove_auto path not supported by loaded DLL");
        }
        let witness_wire = encode_single_blob_wire_v1(witness, "groth16 witness")?;
        let (vk, proofs_wire, public_inputs_wire) = dynlib.groth16_prove_batch_v1(&witness_wire)?;
        let proof = decode_single_blob_wire_v1(&proofs_wire, "groth16 proofs batch")?;
        let public_inputs =
            decode_single_blob_wire_v1(&public_inputs_wire, "groth16 public inputs batch")?;
        Ok((vk, proof, public_inputs))
    })
    .or_else(|_| Ok(None))
}

pub fn groth16_verify_v1_auto(
    vk: &[u8],
    proof: &[u8],
    public_inputs: &[u8],
) -> Result<Option<bool>> {
    with_default_host_dynlib(|dynlib| {
        if dynlib.supports_groth16_verify_v1() {
            return dynlib.groth16_verify_v1(vk, proof, public_inputs);
        }
        if dynlib.supports_groth16_verify_batch_v1() {
            let proofs_wire = encode_single_blob_wire_v1(proof, "groth16 proof")?;
            let public_inputs_wire =
                encode_single_blob_wire_v1(public_inputs, "groth16 public inputs")?;
            let out = dynlib.groth16_verify_batch_v1(vk, &proofs_wire, &public_inputs_wire)?;
            return Ok(*out.first().unwrap_or(&false));
        }
        bail!("aoem_groth16_verify_v1/verify_batch_v1 not supported by loaded DLL");
    })
    .or_else(|_| Ok(None))
}

fn infer_variant_from_dll_path(dll_path: &Path) -> &'static str {
    let p = normalize_path_for_match(dll_path.to_string_lossy().as_ref());
    if p.contains("/variants/persist/") {
        "persist"
    } else if p.contains("/variants/wasm/") {
        "wasm"
    } else {
        "core"
    }
}

fn normalize_path_for_match(path: &str) -> String {
    path.to_ascii_lowercase().replace('\\', "/")
}

fn load_manifest_json(path: &Path) -> Result<Value> {
    let cache = AOEM_MANIFEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.entry(path.to_path_buf()).or_insert_with(|| {
        let text = fs::read_to_string(path).ok()?;
        serde_json::from_str::<Value>(&text).ok()
    });
    entry
        .clone()
        .ok_or_else(|| anyhow!("manifest parse failed: {}", path.display()))
}

fn parse_bool_env(name: &str) -> Option<bool> {
    std::env::var(name).ok().and_then(|v| {
        let s = v.trim();
        if s == "1" || s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("on") {
            Some(true)
        } else if s == "0" || s.eq_ignore_ascii_case("false") || s.eq_ignore_ascii_case("off") {
            Some(false)
        } else {
            None
        }
    })
}

fn should_unload_dll_on_drop() -> bool {
    unload_policy(
        cfg!(target_os = "android"),
        cfg!(windows),
        parse_bool_env("AOEM_FFI_UNLOAD_DLL"),
    )
}

fn unload_policy(android: bool, windows: bool, requested: Option<bool>) -> bool {
    // Bionic can call DSO-owned pthread/TLS destructors after the last Rust
    // owner has dropped. dlclose here can unmap those callbacks before thread
    // exit. Retain the code mapping for process lifetime, not secret material
    // or AOEM contexts; their existing Drop/free paths still execute normally.
    // An environment override cannot make this unsafe on Android again.
    !android && requested.unwrap_or(!windows)
}

fn file_sha256(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    Ok(to_hex_lower(&digest))
}

fn to_hex_lower(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn json_is_subset(required: &Value, actual: &Value) -> bool {
    match (required, actual) {
        (Value::Object(r), Value::Object(a)) => r
            .iter()
            .all(|(k, rv)| a.get(k).map(|av| json_is_subset(rv, av)).unwrap_or(false)),
        (Value::Array(r), Value::Array(a)) => r.iter().all(|rv| a.iter().any(|av| av == rv)),
        _ => required == actual,
    }
}

fn json_bool_path(root: &Value, path: &str) -> Option<bool> {
    let mut cur = root;
    for part in path.split('.') {
        cur = cur.get(part)?;
    }
    cur.as_bool()
}

fn hardware_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
}

fn parse_usize_env(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
}

fn default_budget_threads() -> usize {
    let hw = hardware_threads();
    let reserve = if hw >= 8 { 2 } else { 1 };
    hw.saturating_sub(reserve).max(1)
}

fn profile_condition_u64(item: &Value, key: &str) -> Option<u64> {
    item.get(key).and_then(|v| v.as_u64())
}

fn profile_condition_f64(item: &Value, key: &str) -> Option<f64> {
    item.get(key).and_then(|v| v.as_f64())
}

fn profile_matches(item: &Value, hint: &AoemHostHint) -> bool {
    if let Some(v) = profile_condition_u64(item, "min_txs") {
        if hint.txs < v {
            return false;
        }
    }
    if let Some(v) = profile_condition_u64(item, "max_txs") {
        if hint.txs > v {
            return false;
        }
    }
    if let Some(v) = profile_condition_u64(item, "min_batch") {
        if (hint.batch as u64) < v {
            return false;
        }
    }
    if let Some(v) = profile_condition_u64(item, "max_batch") {
        if hint.batch as u64 > v {
            return false;
        }
    }
    if let Some(v) = profile_condition_u64(item, "min_key_space") {
        if hint.key_space < v {
            return false;
        }
    }
    if let Some(v) = profile_condition_u64(item, "max_key_space") {
        if hint.key_space > v {
            return false;
        }
    }
    if let Some(v) = profile_condition_f64(item, "min_rw") {
        if hint.rw < v {
            return false;
        }
    }
    if let Some(v) = profile_condition_f64(item, "max_rw") {
        if hint.rw > v {
            return false;
        }
    }
    true
}

fn profile_recommended_threads(profile: &Value, hint: &AoemHostHint) -> Option<usize> {
    if let Some(items) = profile.get("profiles").and_then(|v| v.as_array()) {
        for item in items {
            if !profile_matches(item, hint) {
                continue;
            }
            if let Some(threads) = item.get("threads").and_then(|v| v.as_u64()) {
                return Some(threads as usize);
            }
        }
    }

    if let Some(threads) = profile
        .get("threads")
        .and_then(|v| v.get("default"))
        .and_then(|v| v.as_u64())
    {
        return Some(threads as usize);
    }

    profile
        .get("recommended_threads")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
}

fn select_profile_for_variant<'a>(profile: &'a Value, variant: &str) -> &'a Value {
    if let Some(variants) = profile.get("variants").and_then(|v| v.as_object()) {
        if let Some(selected) = variants.get(variant) {
            return selected;
        }
        if let Some(default_selected) = variants.get("default") {
            return default_selected;
        }
    }
    profile
}

fn recommend_threads_from_install_profile(
    dynlib: &AoemDyn,
    hint: &AoemHostHint,
    budget: usize,
) -> Option<usize> {
    let path = dynlib.runtime_profile_path();
    let cache = AOEM_INSTALL_PROFILE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.entry(path.clone()).or_insert_with(|| {
        let text = fs::read_to_string(&path).ok()?;
        serde_json::from_str::<Value>(&text).ok()
    });
    let parsed = entry.as_ref()?;
    let variant = infer_variant_from_dll_path(dynlib.library_path());
    let variant_profile = select_profile_for_variant(parsed, variant);
    let rec = profile_recommended_threads(variant_profile, hint)?;
    Some(rec.min(budget).max(1))
}

fn init_global_lane_scheduler() -> &'static GlobalLaneScheduler {
    GLOBAL_LANE_SCHEDULER.get_or_init(|| {
        let budget = parse_usize_env("AOEM_FFI_GLOBAL_BUDGET")
            .unwrap_or_else(default_budget_threads)
            .max(1);
        GlobalLaneScheduler {
            budget: AtomicUsize::new(budget),
            inflight: AtomicUsize::new(0),
            lock: Mutex::new(()),
            cv: Condvar::new(),
        }
    })
}

pub fn set_global_parallel_budget(budget: usize) {
    let scheduler = init_global_lane_scheduler();
    scheduler.budget.store(budget.max(1), Ordering::Relaxed);
    scheduler.cv.notify_all();
}

pub fn global_parallel_budget() -> usize {
    init_global_lane_scheduler().budget.load(Ordering::Relaxed)
}

pub fn acquire_global_lane() -> GlobalLaneGuard<'static> {
    let scheduler = init_global_lane_scheduler();
    let mut guard = scheduler.lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let inflight = scheduler.inflight.load(Ordering::Relaxed);
        let budget = scheduler.budget.load(Ordering::Relaxed).max(1);
        if inflight < budget {
            scheduler.inflight.store(inflight + 1, Ordering::Relaxed);
            break;
        }
        guard = scheduler.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
    }
    drop(guard);
    GlobalLaneGuard { scheduler }
}

impl Drop for GlobalLaneGuard<'_> {
    fn drop(&mut self) {
        let prev = self.scheduler.inflight.fetch_sub(1, Ordering::Relaxed);
        if prev > 0 {
            self.scheduler.cv.notify_one();
        }
    }
}

pub fn recommend_threads_auto(hint: &AoemHostHint) -> AoemHostAdaptiveDecision {
    let hw = hardware_threads();
    let budget = global_parallel_budget().min(hw).max(1);
    let mut rec = budget;
    let mut reason = "throughput_default";

    if hint.txs <= 100_000 {
        rec = rec.min(4);
        reason = "small_txs";
    } else if hint.batch <= 256 {
        rec = rec.min((budget / 2).max(1));
        reason = "small_batch";
    } else if hint.key_space <= 256 && hint.rw >= 0.5 {
        rec = rec.min((budget * 3 / 4).max(1));
        reason = "high_contention_keyspace";
    }

    AoemHostAdaptiveDecision {
        hw_threads: hw,
        budget_threads: budget,
        recommended_threads: rec.max(1),
        reason,
    }
}

pub fn recommend_threads_from_aoem(
    dynlib: &AoemDyn,
    hint: &AoemHostHint,
) -> AoemHostAdaptiveDecision {
    let hw = hardware_threads();
    let budget = global_parallel_budget().min(hw).max(1);
    if let Some(rec) = recommend_threads_from_install_profile(dynlib, hint, budget) {
        return AoemHostAdaptiveDecision {
            hw_threads: hw,
            budget_threads: budget,
            recommended_threads: rec,
            reason: "aoem_install_profile",
        };
    }

    let rw_key = (hint.rw.clamp(0.0, 1.0) * 1000.0).round() as u32;
    let key = (hint.txs, hint.batch, hint.key_space, rw_key);
    let cache = AOEM_RECOMMEND_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&rec) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return AoemHostAdaptiveDecision {
            hw_threads: hw,
            budget_threads: budget,
            recommended_threads: rec.min(budget).max(1),
            reason: "aoem_ffi_cache",
        };
    }

    if let Some(rec) = dynlib.recommend_parallelism(hint.txs, hint.batch, hint.key_space, hint.rw) {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, rec);
        return AoemHostAdaptiveDecision {
            hw_threads: hw,
            budget_threads: budget,
            recommended_threads: rec.min(budget).max(1),
            reason: "aoem_ffi",
        };
    }

    let mut fallback = budget;
    if hint.txs <= 100_000 {
        fallback = fallback.min(4);
    }
    AoemHostAdaptiveDecision {
        hw_threads: hw,
        budget_threads: budget,
        recommended_threads: fallback.max(1),
        reason: "ffi_missing_fallback",
    }
}

impl<'a> AoemHandle<'a> {
    pub fn execute(&self, input: &[u8]) -> Result<Vec<u8>> {
        let Some(exec) = self.dynlib.execute else {
            bail!("aoem_execute not found in loaded DLL");
        };
        let mut output_ptr: *mut u8 = ptr::null_mut();
        let mut output_len = 0usize;
        let rc = unsafe {
            exec(
                self.raw,
                input.as_ptr(),
                input.len(),
                &mut output_ptr as *mut *mut u8,
                &mut output_len as *mut usize,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }
                .unwrap_or_else(|| format!("aoem_execute failed rc={rc} and no last_error"));
            bail!("aoem_execute failed: rc={rc}, err={err}");
        }
        self.dynlib
            .copy_aoem_owned_bytes(output_ptr, output_len, "aoem_execute output")
    }

    pub fn execute_batch(&self, input: &[u8]) -> Result<Vec<u8>> {
        let Some(exec) = self.dynlib.execute_batch else {
            bail!("aoem_execute_batch not found in loaded DLL");
        };
        let mut output_ptr: *mut u8 = ptr::null_mut();
        let mut output_len = 0usize;
        let rc = unsafe {
            exec(
                self.raw,
                input.as_ptr(),
                input.len(),
                &mut output_ptr as *mut *mut u8,
                &mut output_len as *mut usize,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }
                .unwrap_or_else(|| format!("aoem_execute_batch failed rc={rc} and no last_error"));
            bail!("aoem_execute_batch failed: rc={rc}, err={err}");
        }
        self.dynlib
            .copy_aoem_owned_bytes(output_ptr, output_len, "aoem_execute_batch output")
    }

    pub fn execute_primitive_v1(
        &self,
        primitive_kind: u32,
        backend_request: u32,
        vendor_id: u32,
        values: &[u32],
        indices: &[u32],
    ) -> Result<(AoemPrimitiveResultV1, Vec<u8>)> {
        let Some(exec) = self.dynlib.execute_primitive_v1 else {
            bail!("aoem_execute_primitive_v1 not found in loaded DLL");
        };
        if values.len() > u32::MAX as usize {
            bail!(
                "aoem_execute_primitive_v1 values too large: {}",
                values.len()
            );
        }
        if indices.len() > u32::MAX as usize {
            bail!(
                "aoem_execute_primitive_v1 indices too large: {}",
                indices.len()
            );
        }
        let values_ptr = if values.is_empty() {
            ptr::null()
        } else {
            values.as_ptr()
        };
        let indices_ptr = if indices.is_empty() {
            ptr::null()
        } else {
            indices.as_ptr()
        };
        let mut result = AoemPrimitiveResultV1::default();
        let mut output_ptr: *mut u8 = ptr::null_mut();
        let mut output_len = 0usize;
        let rc = unsafe {
            exec(
                self.raw,
                primitive_kind,
                backend_request,
                vendor_id,
                values_ptr,
                values.len() as u32,
                indices_ptr,
                indices.len() as u32,
                &mut result as *mut AoemPrimitiveResultV1,
                &mut output_ptr as *mut *mut u8,
                &mut output_len as *mut usize,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_execute_primitive_v1 failed rc={rc} and no last_error"),
            );
            bail!("aoem_execute_primitive_v1 failed: rc={rc}, err={err}");
        }
        let output = self.dynlib.copy_aoem_owned_bytes(
            output_ptr,
            output_len,
            "aoem_execute_primitive output",
        )?;
        Ok((result, output))
    }

    pub fn execute_ops_v2(&self, ops: &[AoemOpV2]) -> Result<AoemExecV2Result> {
        let Some(exec_v2) = self.dynlib.execute_ops_v2 else {
            bail!("aoem_execute_ops_v2 not found in loaded DLL (requires AOEM FFI V2 build)");
        };
        if ops.len() > u32::MAX as usize {
            bail!("aoem_execute_ops_v2 input too large: {} ops", ops.len());
        }
        let mut result = AoemExecV2Result {
            failed_index: u32::MAX,
            ..AoemExecV2Result::default()
        };
        let rc = unsafe {
            exec_v2(
                self.raw,
                ops.as_ptr(),
                ops.len() as u32,
                &mut result as *mut AoemExecV2Result,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }
                .unwrap_or_else(|| format!("aoem_execute_ops_v2 failed rc={rc} and no last_error"));
            bail!("aoem_execute_ops_v2 failed: rc={rc}, err={err}");
        }
        Ok(result)
    }

    pub fn execute_ops_wire_v1(&self, input: &[u8]) -> Result<AoemExecV2Result> {
        let Some(exec_wire_v1) = self.dynlib.execute_ops_wire_v1 else {
            bail!(
                "aoem_execute_ops_wire_v1 not found in loaded DLL (requires AOEM FFI wire ABI build)"
            );
        };
        if input.is_empty() {
            bail!("aoem_execute_ops_wire_v1 input must not be empty");
        }
        let mut result = AoemExecV2Result {
            failed_index: u32::MAX,
            ..AoemExecV2Result::default()
        };
        let rc = unsafe {
            exec_wire_v1(
                self.raw,
                input.as_ptr(),
                input.len(),
                &mut result as *mut AoemExecV2Result,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_execute_ops_wire_v1 failed rc={rc} and no last_error"),
            );
            return Err(AoemWireExecutionError {
                code: rc,
                detail: err,
            }
            .into());
        }
        Ok(result)
    }
}

#[derive(Debug)]
pub struct AoemWireExecutionError {
    pub code: std::ffi::c_int,
    pub detail: String,
}

impl std::fmt::Display for AoemWireExecutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "aoem_execute_ops_wire_v1 failed: rc={}, err={}",
            self.code, self.detail
        )
    }
}

impl std::error::Error for AoemWireExecutionError {}

impl AoemSharedHandle {
    /// Consume a context/identity/sequence-bound compute result exactly once.
    /// This lifecycle call is not an alternative computation entrypoint.
    pub fn compute_result_take_v1(
        &self,
        request_id: &str,
        sequence: u64,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        self.dynlib
            .take_compute_result(self.raw, request_id, sequence, max_bytes)
    }
}

impl AoemDyn {
    fn take_compute_result(
        &self,
        handle: *mut c_void,
        request_id: &str,
        sequence: u64,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        let call = self
            .compute_result_take_v1
            .context("AOEM compute result unsupported")?;
        let free = self
            .free
            .context("AOEM compute result/free contract missing")?;
        if request_id.is_empty()
            || request_id.len() > 128
            || sequence == 0
            || !request_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || max_bytes == 0
            || max_bytes > 32 * 1024 * 1024
        {
            bail!("AOEM compute result identity or bound differs");
        }
        let mut output = ptr::null_mut();
        let mut len = 0;
        let rc = unsafe {
            call(
                handle,
                request_id.as_ptr(),
                request_id.len(),
                sequence,
                &mut output,
                &mut len,
            )
        };
        if rc != 0 {
            bail!("AOEM compute result take failed: rc={rc}");
        }
        if len > max_bytes {
            if !output.is_null() {
                unsafe { free(output, len) };
            }
            bail!("AOEM compute result exceeds caller bound");
        }
        self.copy_aoem_owned_bytes(output, len, "AOEM compute result")
    }
}

impl AoemSharedHandle {
    /// Consume a completed context-owned result; never a compute bypass.
    pub fn integer_result_take_v1(&self, resource: u64, sequence: u64) -> Result<Vec<u8>> {
        let call = self
            .dynlib
            .integer_result_take_v1
            .context("AOEM binary integer result unsupported")?;
        if !self.dynlib.supports_integer_result_take_v1() {
            bail!("AOEM binary result/free contract missing");
        }
        let mut output = ptr::null_mut();
        let mut len = 0;
        let rc = unsafe { call(self.raw, resource, sequence, &mut output, &mut len) };
        if rc != 0 {
            bail!("AOEM binary result take failed: rc={rc}");
        }
        // Native producer is bounded; reject an incompatible library before copying.
        if len > 40 + 4096 * (16 + 16 * 128) {
            if !output.is_null() {
                unsafe {
                    (self.dynlib.free.unwrap())(output, len);
                }
            }
            bail!("AOEM binary integer result exceeds bound");
        }
        self.dynlib
            .copy_aoem_owned_bytes(output, len, "AOEM binary integer result")
    }
    pub fn execute_ops_v2(&self, ops: &[AoemOpV2]) -> Result<AoemExecV2Result> {
        let Some(exec_v2) = self.dynlib.execute_ops_v2 else {
            bail!("aoem_execute_ops_v2 not found in loaded DLL (requires AOEM FFI V2 build)");
        };
        if ops.len() > u32::MAX as usize {
            bail!("aoem_execute_ops_v2 input too large: {} ops", ops.len());
        }
        let mut result = AoemExecV2Result {
            failed_index: u32::MAX,
            ..AoemExecV2Result::default()
        };
        let rc = unsafe {
            exec_v2(
                self.raw,
                ops.as_ptr(),
                ops.len() as u32,
                &mut result as *mut AoemExecV2Result,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }
                .unwrap_or_else(|| format!("aoem_execute_ops_v2 failed rc={rc} and no last_error"));
            bail!("aoem_execute_ops_v2 failed: rc={rc}, err={err}");
        }
        Ok(result)
    }

    pub fn execute_ops_wire_v1(&self, input: &[u8]) -> Result<AoemExecV2Result> {
        let Some(exec_wire_v1) = self.dynlib.execute_ops_wire_v1 else {
            bail!(
                "aoem_execute_ops_wire_v1 not found in loaded DLL (requires AOEM FFI wire ABI build)"
            );
        };
        if input.is_empty() {
            bail!("aoem_execute_ops_wire_v1 input must not be empty");
        }
        let mut result = AoemExecV2Result {
            failed_index: u32::MAX,
            ..AoemExecV2Result::default()
        };
        let rc = unsafe {
            exec_wire_v1(
                self.raw,
                input.as_ptr(),
                input.len(),
                &mut result as *mut AoemExecV2Result,
            )
        };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_execute_ops_wire_v1 failed rc={rc} and no last_error"),
            );
            return Err(AoemWireExecutionError {
                code: rc,
                detail: err,
            }
            .into());
        }
        Ok(result)
    }

    pub fn supports_semantic_graph_v3(&self) -> bool {
        self.dynlib.supports_semantic_graph_v3()
    }

    pub fn supports_semantic_graph_v2(&self) -> bool {
        self.dynlib.supports_semantic_graph_v2()
    }

    /// Submit a domain-neutral V2 computation graph without binding a writer.
    ///
    /// # Safety
    /// All callbacks must contain panics, be thread-safe, and retain their
    /// user data and DLL owner until completion and graph draining have finished.
    pub unsafe fn submit_semantic_graph_v2(
        &self,
        seeds: &[AoemTaskDescriptorV2],
        options: &AoemGraphSubmitOptionsV2,
        callbacks: &AoemGraphCallbacksV2,
    ) -> Result<i32> {
        let Some(submit) = self.dynlib.submit_semantic_graph_v2 else {
            bail!("aoem_submit_semantic_graph_v2 not found in loaded DLL");
        };
        if seeds.is_empty() || seeds.len() > u32::MAX as usize {
            bail!("semantic graph v2 seed count is invalid");
        }
        if options.abi_version != AOEM_SEMANTIC_GRAPH_ABI_V2 {
            bail!("semantic graph v2 options ABI mismatch");
        }
        let rc = unsafe {
            submit(
                self.raw,
                seeds.as_ptr(),
                seeds.len() as u32,
                options,
                callbacks,
            )
        };
        if rc < 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }
                .unwrap_or_else(|| "no last_error".into());
            bail!("aoem_submit_semantic_graph_v2 failed: rc={rc}, err={err}");
        }
        Ok(rc)
    }

    pub fn storage_provider_wire_v1(&self, request: &[u8]) -> Result<Vec<u8>> {
        let Some(call) = self.dynlib.storage_provider_wire_v1 else {
            bail!("aoem_storage_provider_wire_v1 not found in loaded DLL");
        };
        if request.is_empty() {
            bail!("AOEM storage provider request must not be empty");
        }
        let mut output_ptr: *mut u8 = ptr::null_mut();
        let mut output_len = 0usize;
        let rc = unsafe {
            call(
                self.raw,
                request.as_ptr(),
                request.len(),
                &mut output_ptr,
                &mut output_len,
            )
        };
        let response = self.dynlib.copy_aoem_owned_bytes(
            output_ptr,
            output_len,
            "aoem_storage_provider_wire_v1 output",
        )?;
        if rc != 0 && response.is_empty() {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_storage_provider_wire_v1 failed rc={rc} and no response"),
            );
            bail!("aoem_storage_provider_wire_v1 failed: rc={rc}, err={err}");
        }
        Ok(response)
    }

    pub fn bind_semantic_atomic_writer_v1(
        &self,
        database_id: u64,
        queue_capacity: u32,
        max_batch_sets: u32,
    ) -> Result<()> {
        let Some(bind) = self.dynlib.bind_semantic_atomic_writer_v1 else {
            bail!("aoem_bind_semantic_atomic_writer_v1 not found in loaded DLL");
        };
        if database_id == 0 || queue_capacity == 0 || max_batch_sets == 0 {
            bail!("semantic atomic writer binding arguments must be non-zero");
        }
        let rc = unsafe { bind(self.raw, database_id, queue_capacity, max_batch_sets) };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_bind_semantic_atomic_writer_v1 failed rc={rc} and no last_error"),
            );
            bail!("aoem_bind_semantic_atomic_writer_v1 failed: rc={rc}, err={err}");
        }
        Ok(())
    }

    /// Submits callbacks that AOEM may retain and invoke asynchronously.
    ///
    /// # Safety
    ///
    /// Every callback and `user_data` reachable through `callbacks` must remain
    /// valid and thread-safe until the graph completion callback has returned.
    pub unsafe fn submit_semantic_graph_v3(
        &self,
        seeds: &[AoemTaskDescriptorV2],
        options: &AoemGraphSubmitOptionsV3,
        callbacks: &AoemGraphCallbacksV3,
    ) -> Result<i32> {
        let Some(submit) = self.dynlib.submit_semantic_graph_v3 else {
            bail!("aoem_submit_semantic_graph_v3 not found in loaded DLL");
        };
        if seeds.is_empty() || seeds.len() > u32::MAX as usize {
            bail!("semantic graph v3 seed count is invalid");
        }
        if options.abi_version != AOEM_SEMANTIC_GRAPH_ABI_V3 {
            bail!("semantic graph v3 options ABI mismatch");
        }
        let rc = unsafe {
            submit(
                self.raw,
                seeds.as_ptr(),
                seeds.len() as u32,
                options,
                callbacks,
            )
        };
        if rc < 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_submit_semantic_graph_v3 failed rc={rc} and no last_error"),
            );
            bail!("aoem_submit_semantic_graph_v3 failed: rc={rc}, err={err}");
        }
        Ok(rc)
    }

    pub fn cancel_semantic_graph_v2(&self, graph_id: u64) -> Result<()> {
        let Some(cancel) = self.dynlib.cancel_semantic_graph_v2 else {
            bail!("aoem_cancel_semantic_graph_v2 not found in loaded DLL");
        };
        if graph_id == 0 {
            bail!("semantic graph id must be non-zero");
        }
        let rc = unsafe { cancel(self.raw, graph_id) };
        if rc != 0 {
            let err = unsafe { cstr_to_string((self.dynlib.last_error)(self.raw)) }.unwrap_or_else(
                || format!("aoem_cancel_semantic_graph_v2 failed rc={rc} and no last_error"),
            );
            bail!("aoem_cancel_semantic_graph_v2 failed: rc={rc}, err={err}");
        }
        Ok(())
    }

    pub fn semantic_graph_v2_active_count(&self) -> Result<u64> {
        let Some(active_count) = self.dynlib.semantic_graph_v2_active_count else {
            bail!("aoem_semantic_graph_v2_active_count not found in loaded DLL");
        };
        Ok(unsafe { active_count(self.raw) })
    }

    pub fn state_read_json_v1(&self, key: &str) -> Result<Value> {
        self.dynlib.state_read_json_v1(key)
    }

    pub fn state_write_json_v1(&self, key: &str, value: Value) -> Result<Value> {
        self.dynlib.state_write_json_v1(key, value)
    }

    pub fn state_snapshot_json_v1(&self, path: Option<&Path>) -> Result<Value> {
        self.dynlib.state_snapshot_json_v1(path)
    }
}

unsafe fn cstr_to_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr).to_str().ok().map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_keeps_dso_code_until_process_exit_even_with_unload_override() {
        for requested in [None, Some(false), Some(true)] {
            assert!(!unload_policy(true, false, requested));
        }
        assert!(!unload_policy(false, true, None));
        assert!(unload_policy(false, true, Some(true)));
        assert!(unload_policy(false, false, None));
        assert!(!unload_policy(false, false, Some(false)));
    }

    thread_local! {
        static MLDSA_BATCH_MODE: RefCell<u8> = const { RefCell::new(0) };
        static MLDSA_BATCH_RELEASES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn recorded_mldsa_batch_free(ptr: *mut u8, len: usize) {
        assert!(!ptr.is_null());
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
        MLDSA_BATCH_RELEASES.with(|releases| releases.borrow_mut().push(len));
    }

    unsafe extern "C" fn fixture_mldsa_batch_output(
        _items: *const AoemMldsaVerifyItemV1,
        count: usize,
        output: *mut *mut u8,
        output_len: *mut usize,
        valid_count: *mut u32,
    ) -> i32 {
        assert_eq!(count, 3);
        let mode = MLDSA_BATCH_MODE.with(|value| *value.borrow());
        if mode == 5 {
            unsafe {
                *output = ptr::null_mut();
                *output_len = 3;
                *valid_count = 2;
            }
            return 0;
        }
        let bytes: Box<[u8]> = match mode {
            1 => vec![1, 0],
            2 => vec![1, 2, 0],
            6 => vec![1, 0, 1, 0],
            // An empty Box<[u8]> has a non-null aligned pointer; return and free
            // it with its actual zero-length layout, never a forged extent.
            7 => vec![],
            _ => vec![1, 0, 1],
        }
        .into_boxed_slice();
        unsafe {
            *output_len = bytes.len();
            *output = Box::into_raw(bytes) as *mut u8;
            *valid_count = if mode == 3 { 3 } else { 2 };
        }
        if mode == 4 {
            -4
        } else {
            0
        }
    }

    #[test]
    fn mldsa_batch_owned_results_require_exact_boolean_count_and_release_on_error() {
        let item = AoemMldsaVerifyItemV1 {
            level: 65,
            pubkey_ptr: ptr::null(),
            pubkey_len: 0,
            message_ptr: ptr::null(),
            message_len: 0,
            signature_ptr: ptr::null(),
            signature_len: 0,
        };
        // The fake export never reads inputs; this tests only the ABI result
        // contract, not cryptography or the public input validation wrapper.
        let items = [item; 3];
        for mode in 0..=7 {
            MLDSA_BATCH_MODE.with(|value| *value.borrow_mut() = mode);
            MLDSA_BATCH_RELEASES.with(|releases| releases.borrow_mut().clear());
            let result = call_mldsa_verify_batch_owned(
                fixture_mldsa_batch_output,
                recorded_mldsa_batch_free,
                &items,
            );
            if mode == 0 {
                assert_eq!(result.unwrap(), [true, false, true]);
            } else {
                assert!(result.is_err(), "malformed batch mode {mode}");
            }
            assert_eq!(
                MLDSA_BATCH_RELEASES.with(|releases| releases.borrow().clone()),
                match mode {
                    1 => vec![2],
                    5 => vec![],
                    6 => vec![4],
                    7 => vec![0],
                    _ => vec![3],
                }
            );
        }
    }

    #[test]
    fn mldsa_batch_count_guard_rejects_oversized_work_before_allocation() {
        for count in [0, 1, 1024, MAX_AOEM_OWNED_BUFFER_BYTES] {
            assert!(validate_mldsa_batch_count(count).is_ok());
        }
        for count in [MAX_AOEM_OWNED_BUFFER_BYTES + 1, usize::MAX] {
            assert!(validate_mldsa_batch_count(count).is_err());
        }
    }

    thread_local! {
        static KEYGEN_RELEASES: RefCell<Vec<(usize, bool)>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn recorded_keygen_free(ptr: *mut u8, len: usize) {
        if !ptr.is_null() {
            let bytes = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) };
            KEYGEN_RELEASES.with(|items| {
                items
                    .borrow_mut()
                    .push((len, bytes.iter().all(|b| *b == 0)))
            });
        }
    }

    unsafe extern "C" fn fixture_keygen_outputs(
        mode: u32,
        public: *mut *mut u8,
        public_len: *mut usize,
        secret: *mut *mut u8,
        secret_len: *mut usize,
    ) -> i32 {
        let public_bytes = vec![5u8; if mode == 2 { 3 } else { 4 }].into_boxed_slice();
        unsafe {
            *public_len = public_bytes.len();
            *public = Box::into_raw(public_bytes) as *mut u8;
        }
        if mode == 4 {
            unsafe {
                *secret = ptr::null_mut();
                *secret_len = 8;
            }
        } else {
            let secret_bytes = vec![7u8; if mode == 3 { 7 } else { 8 }].into_boxed_slice();
            unsafe {
                *secret_len = secret_bytes.len();
                *secret = Box::into_raw(secret_bytes) as *mut u8;
            }
        }
        if mode == 1 {
            -4
        } else {
            0
        }
    }

    #[test]
    fn keygen_owned_outputs_zero_secret_before_release_and_clean_failure_paths() {
        for mode in 0..=4 {
            KEYGEN_RELEASES.with(|items| items.borrow_mut().clear());
            let result =
                call_mldsa_keygen_owned(fixture_keygen_outputs, recorded_keygen_free, mode, 4, 8);
            if mode == 0 {
                assert_eq!(result.unwrap(), (vec![5; 4], vec![7; 8]));
            } else {
                assert!(result.is_err());
            }
            let releases = KEYGEN_RELEASES.with(|items| items.borrow().clone());
            let expected_public_len = if mode == 2 { 3 } else { 4 };
            if mode == 4 {
                assert_eq!(releases, vec![(expected_public_len, false)]);
            } else if mode == 3 {
                // Bad-width output is returned to the allocator unchanged, not
                // sliced/written using the expected secret-key size.
                assert_eq!(releases, vec![(7, false), (expected_public_len, false)]);
            } else {
                assert_eq!(releases, vec![(8, true), (expected_public_len, false)]);
            }
        }
        KEYGEN_RELEASES.with(|items| items.borrow_mut().clear());
        assert!(
            call_mldsa_keygen_owned(fixture_keygen_outputs, recorded_keygen_free, 0, 0, 8).is_err()
        );
        assert!(call_mldsa_keygen_owned(
            fixture_keygen_outputs,
            recorded_keygen_free,
            0,
            4,
            MAX_AOEM_OWNED_BUFFER_BYTES + 1
        )
        .is_err());
        assert!(KEYGEN_RELEASES.with(|items| items.borrow().is_empty()));
    }

    fn temp_path(name: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock should be after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("aoem-bindings-{name}-{nonce}"))
    }

    #[test]
    fn semantic_graph_v3_ffi_layout_matches_aoem_header() {
        assert_eq!(std::mem::size_of::<AoemTaskStepOutputV2>(), 520);
        assert_eq!(std::mem::size_of::<AoemGraphSubmitOptionsV2>(), 24);
        assert_eq!(std::mem::size_of::<AoemGraphCallbacksV2>(), 48);
        assert_eq!(std::mem::size_of::<AoemTaskDescriptorV2>(), 128);
        assert_eq!(std::mem::align_of::<AoemTaskDescriptorV2>(), 8);
        assert_eq!(std::mem::size_of::<AoemStateEventV2>(), 256);
        assert_eq!(std::mem::align_of::<AoemStateEventV2>(), 8);
        assert_eq!(std::mem::size_of::<AoemAtomicWriteRecordV1>(), 616);
        assert_eq!(std::mem::size_of::<AoemAtomicWriteSetV1>(), 2488);
        assert_eq!(std::mem::size_of::<AoemTaskStepOutputV3>(), 3008);
        assert_eq!(std::mem::size_of::<AoemGraphSubmitOptionsV3>(), 2512);
        assert_eq!(
            AoemGraphSubmitOptionsV3::default().abi_version,
            AOEM_SEMANTIC_GRAPH_ABI_V3
        );
        assert_eq!(
            AoemAtomicWriteSetV1::default().abi_version,
            AOEM_ATOMIC_WRITE_ABI_V1
        );
    }

    #[test]
    fn aoem_state_surface_symbol_types_match_json_abi() {
        assert_eq!(
            std::mem::size_of::<AoemStateWriteV1>(),
            std::mem::size_of::<AoemStateReadV1>()
        );
        assert_eq!(
            std::mem::size_of::<AoemStateSnapshotV1>(),
            std::mem::size_of::<AoemStateReadV1>()
        );
    }

    #[test]
    fn aoem_persistence_capability_paths_are_detectable() {
        let flat = serde_json::json!({ "rocksdb_persistence": true });
        assert_eq!(json_bool_path(&flat, "rocksdb_persistence"), Some(true));

        let nested = serde_json::json!({
            "persistence": { "rocksdb": true },
            "persist": { "rocksdb": false }
        });
        assert_eq!(json_bool_path(&nested, "persistence.rocksdb"), Some(true));
        assert_eq!(json_bool_path(&nested, "persist.rocksdb"), Some(false));
        assert_eq!(json_bool_path(&nested, "missing.rocksdb"), None);
    }

    #[test]
    fn aoem_state_roundtrip_smoke_is_opt_in() {
        let Ok(dll) = std::env::var("SUPERVM_AOEM_STATE_ROUNDTRIP_DLL") else {
            eprintln!("skip: set SUPERVM_AOEM_STATE_ROUNDTRIP_DLL to run AOEM state roundtrip");
            return;
        };
        let persistence_root = temp_path("persistence");
        std::fs::create_dir_all(&persistence_root).expect("create persistence root");
        std::env::set_var("AOEM_PERSISTENCE_PATH", &persistence_root);
        std::env::set_var("AOEM_FFI_PERSIST_BACKEND", "rocksdb");

        let dynlib = unsafe { AoemDyn::load(dll) }.expect("load AOEM dll");
        assert!(dynlib.supports_state_surface_v1());

        let key = "novovm.phase1.state_roundtrip";
        let write = dynlib
            .state_write_json_v1(key, serde_json::json!({ "owner": "aoem", "phase": 1 }))
            .expect("state write");
        assert_eq!(write["status"].as_str(), Some("ok"));

        let read = dynlib.state_read_json_v1(key).expect("state read");
        assert_eq!(read["status"].as_str(), Some("ok"));
        assert_eq!(read["value"]["found"].as_bool(), Some(true));
        assert_eq!(read["value"]["value"]["owner"].as_str(), Some("aoem"));

        let snapshot_path = temp_path("snapshot.json");
        let snapshot = dynlib
            .state_snapshot_json_v1(Some(snapshot_path.as_path()))
            .expect("state snapshot");
        assert_eq!(snapshot["status"].as_str(), Some("ok"));
        assert!(snapshot_path.exists());
    }
}
