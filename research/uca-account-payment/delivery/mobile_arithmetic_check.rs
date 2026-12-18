//! Differential checks against independent direct sums and polynomial evaluations.
use ff::Field;
use group::{Curve, Group};
use halo2_proofs::{
    arithmetic::{best_fft, best_multiexp, small_multiexp},
    pasta::{Eq, EqAffine, Fp},
};
use rand_core::OsRng;

fn main() {
    for n in [0, 1, 4, 8, 9, 31, 32, 63, 128, 511, 1024, 2048, 2049] {
        let points: Vec<EqAffine> = (0..n)
            .map(|i| {
                if i % 13 == 0 {
                    Eq::identity()
                } else {
                    Eq::random(OsRng)
                }
                .to_affine()
            })
            .collect();
        let x: Vec<Fp> = (0..n)
            .map(|i| match i % 6 {
                0 => Fp::ZERO,
                1 => Fp::ONE,
                2 => -Fp::ONE,
                3 => Fp::from(u64::MAX),
                _ => Fp::random(OsRng),
            })
            .collect();
        assert_eq!(best_multiexp(&x, &points), small_multiexp(&x, &points));
    }
    use ff::PrimeField;
    for k in [1, 3, 4, 7, 11, 14] {
        let n = 1usize << k;
        let w = Fp::ROOT_OF_UNITY.pow_vartime([1u64 << (Fp::S - k)]);
        let a: Vec<_> = (0..n).map(|_| Fp::random(OsRng)).collect();
        let mut b = a.clone();
        best_fft(&mut b, w, k);
        for i in [0, 1, n / 2, n - 1] {
            let x = w.pow_vartime([i as u64]);
            assert_eq!(a.iter().rev().fold(Fp::ZERO, |s, c| s * x + c), b[i]);
        }
    }
    println!("13 MSM and 6 FFT sizes verified");
}
