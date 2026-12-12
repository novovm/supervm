use super::*;
use std::{cell::RefCell, sync::mpsc, time::Instant};

type Export = (Vec<u8>, Vec<u8>);
type Job = (
    std::path::PathBuf,
    u128,
    mpsc::Sender<Result<(Export, String)>>,
);
thread_local! {
    static WORKER: RefCell<Option<mpsc::Sender<Job>>> = const { RefCell::new(None) };
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
    static VALUES: RefCell<serde_json::Value> = RefCell::new(serde_json::json!({}));
}
pub(crate) fn record(key: &str, start: Instant) {
    VALUES
        .with_borrow_mut(|v| v[key] = serde_json::Value::from(start.elapsed().as_micros() as u64));
}
fn measure(
    dir: &Path,
    amount: u128,
    session: &mut Option<(std::path::PathBuf, NovPaymentProofSession)>,
) -> Result<(Export, String)> {
    VALUES.with_borrow_mut(|v| *v = serde_json::json!({}));
    let start = Instant::now();
    let dir = dir.canonicalize()?;
    let crypto = runtime(&dir)?;
    record("runtime_open_us", start);
    // runtime() already checked the exact packaged library and canonical parameter digest.
    let library = unsafe { libloading::Library::new(dir.join("libaoem_ffi.so"))? };
    let read =
        unsafe { library.get::<unsafe extern "C" fn(u32) -> u64>(b"aoem_k13_profile_v1\0")? };
    let init = Instant::now();
    if session.is_none() {
        *session = Some((dir.clone(), crypto.open_offline_k13_wallet_proof()?));
    }
    let (bound, prover) = session.as_mut().context("no prover")?;
    ensure!(bound == &dir, "changed runtime directory");
    record("prover_session_us", init);
    let out = export(&dir, amount, &crypto, prover)?;
    let keys = [
        "params_us",
        "vk_us",
        "pk_us",
        "quotient_cache_us",
        "layout_us",
        "pure_prove_us",
        "synthesize_us",
        "advice_msm_us",
        "permutation_us",
        "quotient_prepare_us",
        "quotient_us",
        "ipa_us",
        "evaluations_us",
        "advice_us",
        "threads",
        "wide_permutation",
        "mixed_share",
        "fft_columns",
        "quotient_fft_us",
        "fixed_columns",
        "permutation_columns",
        "prover_reused",
        "neon_target",
        "debug_assertions",
    ];
    let mut metrics = VALUES.with_borrow(|v| v.clone());
    for (index, key) in keys.iter().enumerate() {
        metrics[*key] = serde_json::Value::from(unsafe { read(index as u32) });
    }
    ensure!(
        metrics["pure_prove_us"].as_u64().unwrap_or_default() > 0,
        "missing AOEM counters"
    );
    metrics["native_export_us"] = serde_json::Value::from(start.elapsed().as_micros() as u64);
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for (label, key) in [("VmHWM:", "peak_rss_kib"), ("VmSwap:", "swap_kib")] {
            if let Some(n) = status.lines().find_map(|l| {
                l.strip_prefix(label)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            }) {
                metrics[key] = n.into();
            }
        }
    }
    Ok((out, metrics.to_string()))
}

// Each Java caller thread owns its worker. Only the prover session survives
// requests, no wallet keys, payment openings, signature or transaction buffers.
pub(super) fn submit(dir: String, amount: i64) -> Result<Export> {
    LAST.with_borrow_mut(String::clear);
    WORKER.with_borrow_mut(|slot| -> Result<Export> {
        if slot.is_none() {
            let (send, rx) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .stack_size(32 * 1024 * 1024)
                .spawn(move || {
                    let mut session = None;
                    for (dir, amount, reply) in rx {
                        let result = measure(&dir, amount, &mut session);
                        if result.is_err() {
                            session = None
                        }
                        if reply.send(result).is_err() {
                            break;
                        }
                    }
                })?;
            *slot = Some(send);
        }
        let (send, recv) = mpsc::channel();
        slot.as_ref()
            .context("worker")?
            .send((dir.into(), amount.try_into()?, send))
            .map_err(|_| anyhow::anyhow!("worker failed"))?;
        let (out, data) = recv.recv()??;
        LAST.with_borrow_mut(|v| *v = data);
        Ok(out)
    })
}

#[no_mangle]
pub extern "system" fn Java_org_novovm_wallet_WalletSdk_lastK13Profile(
    env: JNIEnv<'_>,
    _: JClass<'_>,
) -> novovm_sdk_mobile_ffi::jni::sys::jstring {
    LAST.with_borrow(|data| {
        env.new_string(data)
            .map(|v| v.into_raw())
            .unwrap_or(std::ptr::null_mut())
    })
}
