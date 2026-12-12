use super::*;
use std::{cell::RefCell, sync::mpsc, time::Instant};

type Export = (Vec<u8>, Vec<u8>);
type ProveJob = (
    std::path::PathBuf,
    u128,
    mpsc::Sender<Result<(Export, String)>>,
);
type VerifyReply = (Result<()>, String);
enum Job {
    Prove(ProveJob),
    Verify(String, Vec<u8>, Vec<u8>, mpsc::Sender<Result<VerifyReply>>),
}
thread_local! {
    static WORKER: RefCell<Option<mpsc::Sender<Job>>> = const { RefCell::new(None) };
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
    static VALUES: RefCell<serde_json::Value> = RefCell::new(serde_json::json!({}));
}
pub(crate) fn record(key: &str, start: Instant) {
    VALUES
        .with_borrow_mut(|v| v[key] = serde_json::Value::from(start.elapsed().as_micros() as u64));
}
// Keep loaded handles only for this worker. Re-hash both files on every
// dispatch, including verification and negative tests. Never cache decisions.
struct Runtime {
    dir: std::path::PathBuf,
    crypto: AoemCrypto,
    library: libloading::Library,
}

fn acquire<'a>(slot: &'a mut Option<Runtime>, dir: &Path) -> Result<&'a Runtime> {
    let (library, checksum) = runtime_pins(dir)?;
    ensure!(
        library.canonicalize()? == library,
        "unexpected AOEM library location"
    );
    if let Some(current) = slot.as_ref() {
        ensure!(current.dir == dir, "changed runtime directory");
        AoemCrypto::verify_library(&library, checksum)?;
    } else {
        let crypto = AoemCrypto::open(&library, checksum)?;
        // The profile counters live in the same authenticated application library.
        let library = unsafe { libloading::Library::new(library)? };
        *slot = Some(Runtime {
            dir: dir.to_owned(),
            crypto,
            library,
        });
    }
    slot.as_ref().context("no authenticated runtime")
}

fn measure(
    runtime: &mut Option<Runtime>,
    dir: &Path,
    amount: u128,
    session: &mut Option<(std::path::PathBuf, NovPaymentProofSession)>,
) -> Result<(Export, String)> {
    VALUES.with_borrow_mut(|v| *v = serde_json::json!({}));
    let start = Instant::now();
    let dir = dir.canonicalize()?;
    let Runtime {
        crypto, library, ..
    } = acquire(runtime, &dir)?;
    record("runtime_open_us", start);
    let read =
        unsafe { library.get::<unsafe extern "C" fn(u32) -> u64>(b"aoem_k13_profile_v1\0")? };
    let init = Instant::now();
    if session.is_none() {
        *session = Some((dir.clone(), crypto.open_offline_k13_wallet_proof()?));
    }
    let (bound, prover) = session.as_mut().context("no prover")?;
    ensure!(bound == &dir, "changed runtime directory");
    record("prover_session_us", init);
    let out = export(&dir, amount, crypto, prover)?;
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
    metrics["prefetch"] = unsafe { read(26) }.into();
    metrics["parts"] = unsafe { read(27) }.into();
    metrics["rows_per_part"] = unsafe { read(28) }.into();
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

type Session = Option<(std::path::PathBuf, NovPaymentProofSession)>;

fn verify_measured(
    runtime: &mut Option<Runtime>,
    dir: &Path,
    bytes: &[u8],
    policy: &[u8],
    session: &mut Session,
) -> Result<VerifyReply> {
    let start = Instant::now();
    let (tx, fee) = decode_check(bytes, policy)?;
    let decoded = start.elapsed().as_micros() as u64;
    let dir = dir.canonicalize()?;
    let open = Instant::now();
    let Runtime {
        crypto, library, ..
    } = acquire(runtime, &dir)?;
    let read =
        unsafe { library.get::<unsafe extern "C" fn(u32) -> u64>(b"aoem_k13_profile_v1\0")? };
    let reset = unsafe { library.get::<unsafe extern "C" fn()>(b"aoem_k13_profile_reset_v1\0")? };
    let opened = open.elapsed().as_micros() as u64;
    let init = Instant::now();
    if session.is_none() {
        *session = Some((dir.clone(), crypto.open_nov_payment_verifier()?));
    }
    let (bound, verifier) = session.as_mut().context("no verifier")?;
    ensure!(bound == &dir, "changed runtime directory");
    let initialized = init.elapsed().as_micros() as u64;
    unsafe { reset() };
    let result = verifier.verify_k13_offline(&tx, &fee);
    let data = serde_json::json!({
        "decode_us":decoded,"runtime_open_us":opened,"session_us":initialized,
        "params_us":unsafe {read(0)}, "vk_us":unsafe {read(1)},
        "pure_verify_us":unsafe {read(24)}, "verifier_reused":unsafe {read(25)},
        "native_verify_us":start.elapsed().as_micros() as u64,
    });
    Ok((result, data.to_string()))
}

// Each caller owns one worker with independent prover and verifier sessions.
// Neither payment inputs nor verification decisions are cached.
fn dispatch(job: Job) -> Result<()> {
    WORKER.with_borrow_mut(|slot| -> Result<()> {
        if slot.is_none() {
            let (send, rx) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .stack_size(32 * 1024 * 1024)
                .spawn(move || {
                    let mut runtime = None;
                    let mut session = None;
                    let mut verifier = None;
                    for job in rx {
                        match job {
                            Job::Prove((dir, amount, reply)) => {
                                let result = measure(&mut runtime, &dir, amount, &mut session);
                                if result.is_err() {
                                    session = None;
                                }
                                if reply.send(result).is_err() {
                                    break;
                                }
                            }
                            Job::Verify(dir, bytes, policy, reply) => {
                                let result = verify_measured(
                                    &mut runtime,
                                    Path::new(&dir),
                                    &bytes,
                                    &policy,
                                    &mut verifier,
                                );
                                if result.is_err() {
                                    verifier = None;
                                }
                                if reply.send(result).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                })?;
            *slot = Some(send);
        }
        slot.as_ref()
            .context("worker")?
            .send(job)
            .map_err(|_| anyhow::anyhow!("worker failed"))
    })
}
pub(super) fn verify(dir: String, bytes: Vec<u8>, policy: Vec<u8>) -> Result<()> {
    LAST.with_borrow_mut(String::clear);
    let (send, recv) = mpsc::channel();
    dispatch(Job::Verify(dir, bytes, policy, send))?;
    let (result, data) = recv.recv()??;
    LAST.with_borrow_mut(|v| *v = data);
    result
}
#[no_mangle]
pub extern "system" fn Java_org_novovm_wallet_WalletSdk_releaseK13Profile(
    _: JNIEnv<'_>,
    _: JClass<'_>,
) {
    WORKER.with_borrow_mut(|slot| *slot = None);
    LAST.with_borrow_mut(String::clear);
}
pub(super) fn submit(dir: String, amount: i64) -> Result<Export> {
    LAST.with_borrow_mut(String::clear);
    let (send, recv) = mpsc::channel();
    dispatch(Job::Prove((dir.into(), amount.try_into()?, send)))?;
    let (out, data) = recv.recv()??;
    LAST.with_borrow_mut(|v| *v = data);
    Ok(out)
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
