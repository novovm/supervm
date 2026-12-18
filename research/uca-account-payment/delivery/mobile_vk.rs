//! Single-device instrumented AOEM mobile shader qualification.
use super::*;

// Proof-local read-ahead only. Never share bytes between frames or threads.
struct ProofEntropy {
    buf: zeroize::Zeroizing<Vec<u8>>,
    cursor: usize,
}
impl ProofEntropy {
    fn new(buffer: bool) -> Self {
        let len = if buffer {
            (1usize << LOG) * std::mem::size_of::<F>()
        } else {
            0
        };
        Self {
            buf: zeroize::Zeroizing::new(vec![0; len]),
            cursor: len,
        }
    }
}
impl rand_core::CryptoRng for ProofEntropy {}
impl RngCore for ProofEntropy {
    fn next_u32(&mut self) -> u32 {
        rand_core::impls::next_u32_via_fill(self)
    }
    fn next_u64(&mut self) -> u64 {
        rand_core::impls::next_u64_via_fill(self)
    }
    fn fill_bytes(&mut self, out: &mut [u8]) {
        self.try_fill_bytes(out).expect("OS entropy")
    }
    fn try_fill_bytes(&mut self, mut out: &mut [u8]) -> Result<(), rand_core::Error> {
        if self.buf.is_empty() {
            return OsRng.try_fill_bytes(out);
        }
        while !out.is_empty() {
            if self.cursor == self.buf.len() {
                OsRng.try_fill_bytes(&mut self.buf)?;
                self.cursor = 0;
            }
            let n = out.len().min(self.buf.len() - self.cursor);
            out[..n].copy_from_slice(&self.buf[self.cursor..self.cursor + n]);
            self.cursor += n;
            out = &mut out[n..];
        }
        Ok(())
    }
}

#[cfg(arm_fast)]
#[path = "arm64_msm.rs"]
mod arm64_msm;
use halo2_proofs::{
    arithmetic::{best_fft, best_multiexp, CurveExt},
    pasta::{Eq, Fq},
};

#[link(name = "nov_pasta_vk")]
extern "C" {
    fn nv_open();
    fn nv_warm();
    fn nv_stage(bytes: usize) -> *mut u8;
    fn nv_profile(out: *mut u64);
    fn nv_dispatch_count() -> u64;
    fn nv_close();
    fn nv_run(
        op: u32,
        n: u32,
        k: u32,
        a: *const u8,
        bytes: usize,
        b: *const u8,
        extra: usize,
        out: *mut u8,
        len: usize,
        id: u32,
    ) -> u64;
}
fn mont<T: Field>(mut x: T) -> T {
    for _ in 0..256 {
        x = x.double()
    }
    x
}
fn submit(
    op: u32,
    n: usize,
    k: u32,
    a: &[[u8; 32]],
    aux: &[u8],
    count: usize,
    id: u32,
) -> (Vec<[u8; 32]>, u64) {
    let mut out = vec![[0u8; 32]; count];
    let ns = unsafe {
        nv_run(
            op,
            n.try_into().unwrap(),
            k,
            a.as_ptr().cast(),
            a.len() * 32,
            aux.as_ptr(),
            aux.len(),
            out.as_mut_ptr().cast(),
            count * 32,
            id,
        )
    };
    (out, ns)
}
fn fft(x: &mut [F], omega: F, k: u32) -> u64 {
    let n = x.len();
    assert_eq!(n, 1usize << k);
    assert!((1..=21).contains(&k));
    let mut r = mont(F::ONE);
    let mut roots = Vec::with_capacity(n * 16);
    for _ in 0..n / 2 {
        roots.extend(r.to_repr());
        r *= omega
    }
    let a: Vec<_> = x.iter().map(|x| x.to_repr()).collect();
    let (out, ns) = submit(0, n, k, &a, &roots, n, 0);
    for (x, v) in x.iter_mut().zip(out) {
        *x = F::from_repr(v).unwrap()
    }
    ns
}
fn msm(x: &[F], p: &[EqAffine]) -> (Eq, u64) {
    assert_eq!(p.len(), x.len());
    let mut buckets = vec![Vec::<u32>::new(); 32 * 255];
    let mut bases = Vec::with_capacity(p.len() * 2);
    let scale = mont(Fq::ONE);
    for (i, (scalar, pt)) in x.iter().zip(p).enumerate() {
        if bool::from(pt.coordinates().is_some()) {
            let c = pt.coordinates().unwrap();
            bases.extend([(*c.x() * scale).to_repr(), (*c.y() * scale).to_repr()]);
        } else {
            bases.extend([[0; 32]; 2])
        }
        for (w, d) in scalar.to_repr().into_iter().enumerate() {
            if d != 0 {
                buckets[w * 255 + d as usize - 1].push(i as u32)
            }
        }
    }
    let n = buckets.len();
    let mut pos = vec![0u32; n + 1];
    for (i, b) in buckets.iter().enumerate() {
        pos[i] = pos.len().try_into().unwrap();
        pos.extend(b)
    }
    pos[n] = pos.len().try_into().unwrap();
    let index: Vec<_> = pos.iter().flat_map(|v| v.to_le_bytes()).collect();
    let (out, ns) = submit(1, p.len(), n as u32, &bases, &index, 3 * n, 0);
    let mut sum = Eq::identity();
    for window in out.chunks_exact(255 * 3).rev() {
        for _ in 0..8 {
            sum = sum.double()
        }
        let mut acc = Eq::identity();
        for row in window.chunks_exact(3).rev() {
            let [x, y, z] = from_fn(|i| Fq::from_repr(row[i]).unwrap());
            if z == Fq::ZERO {
                assert_eq!((x, y), (Fq::ZERO, Fq::ONE))
            } else {
                acc += Eq::new_jacobian(x, y, z).unwrap()
            }
            sum += acc;
        }
    }
    (sum, ns)
}
use halo2_proofs::plonk::{
    create_proof_with_batched_msm, AdviceFftColumns, AdviceFftDomain, Error, ProverFft,
};
// Public roots only. IDs are scoped to this device, never derived from witnesses.
type Tables = std::collections::BTreeMap<(u32, [u8; 32]), (u32, Vec<u8>)>;
#[derive(Default)]
struct Stats {
    pre: u128,
    encode: u128,
    decode: u128,
    cols: usize,
    calls: usize,
    ns: u64,
    wall: u128,
}
struct Batch<'a> {
    tables: &'a mut Tables,
    stats: &'a mut Stats,
    direct: bool,
}
impl Batch<'_> {
    fn run(&mut self, rows: &mut [&mut [F]], omega: F, k: u32) {
        if rows.is_empty() {
            return;
        }
        let t = Instant::now();
        assert!((1..=21).contains(&k));
        let n = 1usize << k;
        let id = u32::try_from(self.tables.len() + 1).unwrap();
        let (id, roots) = self.tables.entry((k, omega.to_repr())).or_insert_with(|| {
            let mut r = mont(F::ONE);
            let mut roots = Vec::with_capacity(n * 16);
            for _ in 0..n / 2 {
                roots.extend(r.to_repr());
                r *= omega;
            }
            (id, roots)
        });
        let count = rows.len() * n;
        let mut scratch = vec![[0u8; 32]; count];
        // Use the mapped buffer only for sequential writes. Copy back in bulk
        // before decoding. No Rust reference survives across the Vulkan call.
        let ptr = if self.direct {
            unsafe { nv_stage(count * 32).cast::<[u8; 32]>() }
        } else {
            scratch.as_mut_ptr()
        };
        self.stats.pre += t.elapsed().as_nanos();
        let enc = Instant::now();
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row.len(), n);
            for (j, v) in row.iter().enumerate() {
                unsafe { ptr.add(i * n + j).write(v.to_repr()) }
            }
        }
        self.stats.encode += enc.elapsed().as_nanos();
        let (out, ns) = if self.direct {
            let ns = unsafe {
                nv_run(
                    0,
                    n as u32,
                    k,
                    std::ptr::null(),
                    count * 32,
                    roots.as_ptr(),
                    roots.len(),
                    scratch.as_mut_ptr().cast(),
                    count * 32,
                    *id,
                )
            };
            (scratch, ns)
        } else {
            submit(0, n, k, &scratch, roots, count, *id)
        };
        let dec = Instant::now();
        for (row, r) in rows.iter_mut().zip(out.chunks_exact(n)) {
            for (x, v) in row.iter_mut().zip(r) {
                *x = F::from_repr(*v).unwrap();
            }
        }
        self.stats.decode += dec.elapsed().as_nanos();
        self.stats.cols += rows.len();
        self.stats.calls += 1;
        self.stats.ns += ns;
        self.stats.wall += t.elapsed().as_micros();
    }
}
impl ProverFft<F> for Batch<'_> {
    fn transform(&mut self, x: &mut [F], w: F, k: u32) -> Result<(), Error> {
        self.run(&mut [x], w, k);
        Ok(())
    }
    fn transform_columns(&mut self, x: &mut [Vec<F>], w: F, k: u32) -> Result<(), Error> {
        self.run(
            &mut x.iter_mut().map(Vec::as_mut_slice).collect::<Vec<_>>(),
            w,
            k,
        );
        Ok(())
    }
    fn advice_columns(
        &mut self,
        rows: &[&[F]],
        d: AdviceFftDomain<F>,
    ) -> Option<Result<AdviceFftColumns<F>, Error>> {
        let mut coeff: Vec<_> = rows.iter().map(|v| v.to_vec()).collect();
        self.transform_columns(&mut coeff, d.roots[0], d.log_sizes[0])
            .unwrap();
        let powers = [F::ONE, d.zeta, d.zeta.square()];
        let mut ext = Vec::new();
        for col in &mut coeff {
            let mut dst = vec![F::ZERO; 1usize << d.log_sizes[1]];
            for (i, v) in col.iter_mut().enumerate() {
                *v *= d.divisor;
                dst[i] = *v * powers[i % 3];
            }
            ext.push(dst);
        }
        self.transform_columns(&mut ext, d.roots[1], d.log_sizes[1])
            .unwrap();
        Some(Ok(coeff.into_iter().zip(ext).collect()))
    }
}
pub(super) struct Device {
    pub mode: String,
    cpu_roots: std::cell::RefCell<std::collections::BTreeMap<(u32, [u8; 32]), Vec<F>>>,
    init: std::cell::RefCell<Option<std::thread::JoinHandle<()>>>,
    tables: std::cell::RefCell<Tables>,
}
impl Device {
    pub fn dispatches(&self) -> u64 {
        unsafe { nv_dispatch_count() }
    }
    pub fn new(mode: String) -> Self {
        assert!(matches!(
            mode.as_str(),
            "gpu"
                | "mixed"
                | "cpu"
                | "bench"
                | "batch"
                | "direct"
                | "arm"
                | "fold"
                | "basis"
                | "prefetch"
        ));
        let t = Instant::now();
        if !cfg!(arm_fast) {
            assert!(!matches!(
                mode.as_str(),
                "arm" | "direct" | "fold" | "basis" | "prefetch"
            ));
        }
        let init = if mode == "direct" {
            Some(std::thread::spawn(|| unsafe {
                nv_open();
                nv_warm()
            }))
        } else {
            None
        };
        if !matches!(
            mode.as_str(),
            "cpu" | "arm" | "fold" | "basis" | "prefetch" | "direct"
        ) {
            unsafe { nv_open() }
        }
        eprintln!("backend={} open_us={}", mode, t.elapsed().as_micros());
        Self {
            mode,
            cpu_roots: Default::default(),
            init: std::cell::RefCell::new(init),
            tables: Default::default(),
        }
    }
    pub fn bench(&self) {
        for k in 9..=13 {
            let n = 1usize << k;
            let base: Vec<_> = (0..n).map(|_| Eq::random(OsRng).to_affine()).collect();
            let a: Vec<_> = (0..n).map(|_| F::random(OsRng)).collect();
            let mut omega = F::ROOT_OF_UNITY;
            for _ in k..F::S {
                omega = omega.square()
            }
            for pass in 0..2 {
                let mut x = a.clone();
                let mut cpu = x.clone();
                let start = Instant::now();
                best_fft(&mut cpu, omega, k);
                let next = Instant::now();
                let ns = fft(&mut x, omega, k);
                let end = Instant::now();
                assert!(x == cpu, "FFT mismatch");
                eprintln!(
                    "fft n={n} pass={pass} cpu_us={} vk_wall_us={} timestamp_ns={ns}",
                    (next - start).as_micros(),
                    (end - next).as_micros()
                );
                let start = Instant::now();
                let exp = best_multiexp(&a, &base);
                let next = Instant::now();
                let (actual, ns) = msm(&a, &base);
                let end = Instant::now();
                assert!(actual == exp, "MSM mismatch");
                eprintln!(
                    "msm n={n} pass={pass} cpu_us={} vk_wall_us={} timestamp_ns={ns}",
                    (next - start).as_micros(),
                    (end - next).as_micros()
                );
            }
        }
    }
    pub fn prove(
        &self,
        params: &Params<EqAffine>,
        pk: &ProvingKey<EqAffine>,
        a: impl Circuit<F> + Clone,
        s: &[F],
        tx: &mut Blake2bWrite<Vec<u8>, EqAffine, Challenge255<EqAffine>>,
    ) {
        if matches!(self.mode.as_str(), "batch" | "direct") {
            let wait = Instant::now();
            if let Some(init) = self.init.borrow_mut().take() {
                init.join().unwrap();
            }
            eprintln!("pipeline_join_us={}", wait.elapsed().as_micros());
            let mut st = Stats::default();
            let mut host = 0;
            let mut wall = 0;
            let mut tables = self.tables.borrow_mut();
            create_proof_with_batched_msm(
                params,
                pk,
                &[a],
                &[&[s]],
                OsRng,
                tx,
                Batch {
                    tables: &mut tables,
                    stats: &mut st,
                    direct: self.mode == "direct",
                },
                |x: &[F], p: &[EqAffine]| {
                    let t = Instant::now();
                    let r = best_multiexp(x, p);
                    host += 1;
                    wall += t.elapsed().as_micros();
                    Ok(r)
                },
                false,
            )
            .unwrap();
            eprintln!("gpu_fft={} submissions={} tables={} gpu_msm=0 host_msm={host} fft_ns={} fft_wall_us={} msm_wall_us={wall} fallback=0",st.cols,st.calls,tables.len(),st.ns,st.wall);
            let mut times = [0u64; 7];
            unsafe { nv_profile(times.as_mut_ptr()) };
            eprintln!("fft_profile_ns pre={} encode={} decode={} pipeline_alloc_copy_record_submit_wait_query={times:?}",st.pre,st.encode,st.decode);
            assert!(st.cols > st.calls && st.ns > 0);
            return;
        }
        let mut ff = 0;
        let mut mm = 0;
        let mut host = 0;
        let mut fft_ns = 0;
        let mut msm_ns = 0;
        let mut fft_wall = 0;
        let mut msm_wall = 0;
        let fold = matches!(self.mode.as_str(), "fold" | "basis" | "prefetch");
        create_proof_with_batched_msm(
            params,
            pk,
            &[a],
            &[&[s]],
            ProofEntropy::new(fold),
            tx,
            |x: &mut [F], w: F, k: u32| {
                let t = Instant::now();
                if !matches!(
                    self.mode.as_str(),
                    "cpu" | "arm" | "fold" | "basis" | "prefetch"
                ) {
                    fft_ns += fft(x, w, k);
                    ff += 1
                } else {
                    if matches!(self.mode.as_str(), "arm" | "fold" | "basis" | "prefetch") {
                        let n = x.len();
                        assert!(k > 0 && n == 1usize << k);
                        let mut cache = self.cpu_roots.borrow_mut();
                        let table = cache.entry((k, w.to_repr())).or_insert_with(|| {
                            let mut r = F::ONE;
                            (0..n / 2)
                                .map(|_| {
                                    let v = r;
                                    r *= w;
                                    v
                                })
                                .collect()
                        });
                        for i in 0..n {
                            let j = i.reverse_bits() >> (usize::BITS - k);
                            if i < j {
                                x.swap(i, j)
                            }
                        }
                        halo2_proofs::arithmetic::recursive_butterfly_arithmetic(x, n, 1, table)
                    } else {
                        best_fft(x, w, k)
                    }
                }
                fft_wall += t.elapsed().as_micros();
                Ok(())
            },
            |x: &[F], p: &[EqAffine]| {
                let t = Instant::now();
                let r = if self.mode == "gpu" {
                    let (r, ns) = msm(x, p);
                    mm += 1;
                    msm_ns += ns;
                    r
                } else {
                    host += 1;
                    #[cfg(arm_fast)]
                    if fold {
                        #[cfg(mobile_key)]
                        {
                            halo2_proofs::arithmetic::best_multiexp(x, p)
                        }
                        #[cfg(not(mobile_key))]
                        {
                            arm64_msm::shared_msm(x, p)
                        }
                    } else {
                        best_multiexp(x, p)
                    }
                    #[cfg(not(arm_fast))]
                    best_multiexp(x, p)
                };
                msm_wall += t.elapsed().as_micros();
                Ok(r)
            },
            self.mode == "basis",
        )
        .unwrap();
        eprintln!("gpu_fft={ff} gpu_msm={mm} host_msm={host} fft_ns={fft_ns} msm_ns={msm_ns} fft_wall_us={fft_wall} msm_wall_us={msm_wall} fallback=0");
        if !matches!(
            self.mode.as_str(),
            "cpu" | "arm" | "fold" | "basis" | "prefetch"
        ) {
            assert!(ff > 0)
        }
        if self.mode == "gpu" {
            assert!(mm > 0)
        }
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        if let Some(init) = self.init.borrow_mut().take() {
            init.join().unwrap();
        }
        if !matches!(
            self.mode.as_str(),
            "cpu" | "arm" | "fold" | "basis" | "prefetch"
        ) {
            unsafe { nv_close() }
        }
    }
}
