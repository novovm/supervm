//! Single-device instrumented AOEM mobile shader qualification.
use super::*;
use halo2_proofs::{
    arithmetic::{best_fft, best_multiexp, CurveExt},
    pasta::{Eq, Fq},
};

#[link(name = "nov_pasta_vk")]
extern "C" {
    fn nv_open();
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
    let (out, ns) = submit(0, n, k, &a, &roots, n);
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
    let (out, ns) = submit(1, p.len(), n as u32, &bases, &index, 3 * n);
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
pub(super) struct Device {
    pub mode: String,
}
impl Device {
    pub fn new(mode: String) -> Self {
        assert!(matches!(mode.as_str(), "gpu" | "mixed" | "cpu" | "bench"));
        let t = Instant::now();
        if mode != "cpu" {
            unsafe { nv_open() }
        }
        eprintln!("backend={} open_us={}", mode, t.elapsed().as_micros());
        Self { mode }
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
        a: Pay,
        s: &[F],
        tx: &mut Blake2bWrite<Vec<u8>, EqAffine, Challenge255<EqAffine>>,
    ) {
        let mut ff = 0;
        let mut mm = 0;
        let mut host = 0;
        let mut fft_ns = 0;
        let mut msm_ns = 0;
        let mut fft_wall = 0;
        let mut msm_wall = 0;
        create_proof_with_arithmetic(
            params,
            pk,
            &[a],
            &[&[s]],
            OsRng,
            tx,
            |x, w, k| {
                let t = Instant::now();
                if self.mode != "cpu" {
                    fft_ns += fft(x, w, k);
                    ff += 1
                } else {
                    best_fft(x, w, k)
                }
                fft_wall += t.elapsed().as_micros();
                Ok(())
            },
            |x, p| {
                let t = Instant::now();
                let r = if self.mode == "gpu" {
                    let (r, ns) = msm(x, p);
                    mm += 1;
                    msm_ns += ns;
                    r
                } else {
                    host += 1;
                    best_multiexp(x, p)
                };
                msm_wall += t.elapsed().as_micros();
                Ok(r)
            },
        )
        .unwrap();
        eprintln!("gpu_fft={ff} gpu_msm={mm} host_msm={host} fft_ns={fft_ns} msm_ns={msm_ns} fft_wall_us={fft_wall} msm_wall_us={msm_wall} fallback=0");
        if self.mode != "cpu" {
            assert!(ff > 0)
        }
        if self.mode == "gpu" {
            assert!(mm > 0)
        }
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        if self.mode != "cpu" {
            unsafe { nv_close() }
        }
    }
}
