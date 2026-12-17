//! Qualification only. No chain admission, signing or key registration.
use super::*;
use num_bigint::BigUint as B;
const LOG: u32 = 11;
#[cfg(target_os = "android")]
const BUNDLE_SHA256: [u8; 32] = [
    46, 15, 96, 49, 199, 164, 99, 175, 63, 108, 107, 219, 248, 60, 124, 5, 12, 204, 206, 219, 69,
    42, 136, 121, 165, 150, 79, 215, 210, 140, 252, 65,
];
#[cfg(not(target_os = "android"))]
const BUNDLE_SHA256: [u8; 32] = [
    152, 56, 134, 65, 70, 230, 124, 4, 184, 181, 132, 100, 203, 116, 148, 246, 66, 41, 45, 31, 71,
    241, 159, 147, 221, 252, 27, 189, 91, 251, 209, 101,
];
#[derive(Clone)]
struct Pay {
    state: [F; 7],
    path: Path<DEPTH>,
    x: [u128; 2],
    salt: F,
    m: [[F; 3]; 2],
    e: F,
    y: [[F; 4]; 2],
}
impl Pay {
    fn empty() -> Self {
        Self {
            state: [F::ZERO; 7],
            path: Path {
                index: 0,
                peers: [F::ZERO; DEPTH],
            },
            x: [0; 2],
            salt: F::ZERO,
            m: [[F::ZERO; 3]; 2],
            e: F::ZERO,
            y: [[F::ZERO; 4]; 2],
        }
    }
    fn prefix(&self) -> Vec<u8> {
        let [d, s, g, c, u, v, i] = self.state;
        let [a, b] = self.x.map(F::from_u128);
        let [[j, k, l], [p, q, r]] = self.m;
        bytes(&[
            d,
            self.path.compute(210, leaf(self.state)),
            hash([F::from(204), d, s, v]),
            leaf([d, s, g, c, u + a + b, v + F::ONE, i]),
            hash([F::from(301), self.salt, a, b, j, k, l, p, q, r]),
        ])
    }
}
fn product(h: &mut Chip, q: Selector, a: V, b: V) -> V {
    q.enable(h.r, h.n).unwrap();
    h.copy(0, a);
    h.copy(1, b);
    let z = h.put(2, a.0 * b.0);
    h.n += 1;
    z
}
// Keep the exact bit width, including the partially filled high row.
fn bounded(h: &mut Chip, q: Selector, x: V, width: usize) {
    assert!(width % 2 == 0 && width <= 132);
    let mut acc = F::ZERO;
    let raw = x.0.to_repr();
    let rows = width.div_ceil(12);
    for j in (0..rows).rev() {
        q.enable(h.r, h.n).unwrap();
        let z = h.put(0, acc);
        if j == rows - 1 {
            h.r.constrain_constant(z.1, F::ZERO).unwrap()
        }
        for k in 0..6 {
            let bit = 12 * j + 2 * (5 - k);
            let digit = F::from(((raw[bit / 8] >> (bit % 8)) & 3) as u64);
            let d = h.put(1 + k, digit);
            if bit >= width {
                h.r.constrain_constant(d.1, F::ZERO).unwrap()
            }
            acc = acc * F::from(4) + digit;
        }
        h.n += 1;
    }
    h.copy(0, x);
    h.n += 1;
}
impl Circuit<F> for Pay {
    type Config = (Config, Selector, Selector, Selector);
    type FloorPlanner = SimpleFloorPlanner;
    fn without_witnesses(&self) -> Self {
        Self::empty()
    }
    fn configure(m: &mut ConstraintSystem<F>) -> Self::Config {
        let (c, q) = Account::configure(m);
        let t = m.selector();
        m.create_gate("product", |v| {
            let [a, b, z] = [0, 1, 2].map(|i| v.query_advice(c.a[i], Rotation::cur()));
            vec![v.query_selector(t) * (a * b - z)]
        });
        let radix = m.selector();
        m.create_gate("six base-four digits", |v| {
            let mut z = v.query_advice(c.a[0], Rotation::cur());
            let mut constraints = Vec::new();
            for i in 1..=6 {
                let d = v.query_advice(c.a[i], Rotation::cur());
                let valid =
                    (1..4).fold(d.clone(), |p, k| p * (d.clone() - E::Constant(F::from(k))));
                constraints.push(v.query_selector(radix) * valid);
                z = z * F::from(4) + d;
            }
            constraints
                .push(v.query_selector(radix) * (z - v.query_advice(c.a[0], Rotation::next())));
            constraints
        });
        (c, q, t, radix)
    }
    fn synthesize(
        &self,
        (cfg, q, t, radix): Self::Config,
        mut l: impl Layouter<F>,
    ) -> Result<(), Error> {
        let public = l.assign_region(
            || "debit and Paillier openings",
            |mut r| {
                let mut h = Chip {
                    r: &mut r,
                    c: &cfg,
                    n: 0,
                };
                let state = self.state.map(|x| h.load(x));
                let [d, s, g, c, u, v, i] = state;
                h.nonzero(s);
                bounded(&mut h, radix, c, 128);
                bounded(&mut h, radix, u, 128);
                bounded(&mut h, radix, v, 64);
                let zero = h.k(F::ZERO);
                h.r.constrain_equal(i.1, zero.1)?;
                let one = h.k(F::ONE);
                let nv = h.add(v, one);
                bounded(&mut h, radix, nv, 64);
                let old = h.hash(200, &state);
                let parent = self.path.constrain(&mut h, q, 210, old);
                let serial = h.hash(204, &[d, s, v]);
                let scale = h.k(F::from_u128(1 << 64));
                let wide = h.k(scale.0.square());
                let e = h.load(self.e);
                let masks = self.m.map(|m| {
                    m.map(|v| {
                        let a = h.load(v);
                        bounded(&mut h, radix, a, 128);
                        a
                    })
                });
                let mut amounts = vec![];
                let mut ys = vec![];
                for j in 0..2 {
                    let [lo, hi] = [self.x[j] as u64, (self.x[j] >> 64) as u64].map(|a| {
                        let b = h.load(F::from(a));
                        bounded(&mut h, radix, b, 64);
                        b
                    });
                    let top = product(&mut h, t, hi, scale);
                    amounts.push(h.add(lo, top));
                    // m + e*x = y in integers. All intermediate products are below 2^200.
                    let [m0, m1, m2] = masks[j];
                    let low = product(&mut h, t, lo, e);
                    let high = product(&mut h, t, hi, e);
                    let mut carry = zero;
                    for (k, (a, b, base)) in
                        [(low, m0, scale), (high, zero, scale), (m1, zero, wide)]
                            .into_iter()
                            .enumerate()
                    {
                        let z = h.add(a, b);
                        let z = h.add(z, carry);
                        let y = h.load(self.y[j][k]);
                        ys.push(y);
                        carry = h.load((z.0 - y.0) * base.0.invert().unwrap());
                        bounded(&mut h, radix, carry, if k == 2 { 4 } else { 132 });
                        let w = product(&mut h, t, carry, base);
                        let w = h.add(w, y);
                        h.r.constrain_equal(w.1, z.1)?;
                    }
                    ys.push(h.add(m2, carry));
                }
                let a = amounts[0];
                let b = amounts[1];
                h.nonzero(a);
                let rate = h.k(F::from(1000));
                let scaled = product(&mut h, t, b, rate);
                h.r.constrain_equal(a.1, scaled.1)?;
                let cost = h.add(a, b);
                let used = h.add(u, cost);
                bounded(&mut h, radix, used, 128);
                let left = h.load(c.0 - used.0);
                bounded(&mut h, radix, left, 128);
                let sum = h.add(left, used);
                h.r.constrain_equal(sum.1, c.1)?;
                let after = h.hash(200, &[d, s, g, c, used, nv, i]);
                let salt = h.load(self.salt);
                let [[j, k, l], [p, q, r]] = masks;
                let bind = h.hash(301, &[salt, a, b, j, k, l, p, q, r]);
                let mut out = vec![d, parent, serial, after, bind, e];
                out.extend(ys);
                Ok(out)
            },
        )?;
        for (j, a) in public.iter().enumerate() {
            l.constrain_instance(a.1, cfg.i, j)?
        }
        Ok(())
    }
}
fn fill(out: &mut Vec<u8>, x: &B, n: usize) {
    let raw = x.to_bytes_be();
    assert!(raw.len() <= n);
    out.resize(out.len() + n - raw.len(), 0);
    out.extend(raw)
}
fn unit(x: &B, n: &B) -> bool {
    if x == &B::default() || x >= n {
        return false;
    }
    let (mut a, mut b) = (n.clone(), x.clone());
    while b != B::default() {
        (a, b) = (b.clone(), a % b)
    }
    a == B::from(1u8)
}
fn enc(n: &B, x: B) -> (B, B) {
    let r = loop {
        let mut raw = [0; 384];
        OsRng.fill_bytes(&mut raw);
        let r = B::from_bytes_be(&raw);
        if unit(&r, n) {
            break r;
        }
    };
    let nn = n * n;
    let c = (n * x + 1u32) * r.modpow(n, &nn) % nn;
    (c, r)
}
fn challenge(raw: &[u8]) -> u128 {
    u128::from_be_bytes(
        Sha256::new()
            .chain_update(b"NOV/Paillier/Halo2/qualification/1")
            .chain_update(raw)
            .finalize()[..16]
            .try_into()
            .unwrap(),
    )
}
fn as_f(b: &[u8]) -> F {
    let mut a = [0; 32];
    a[32 - b.len()..].copy_from_slice(b);
    a.reverse();
    field(&a)
}
const FIRST: usize = 4000;
const END: usize = 4866;
fn statement(b: &[u8]) -> Vec<F> {
    let mut s = fields::<5>(&b[..160]).to_vec();
    s.push(F::from_u128(challenge(&b[..FIRST])));
    for z in b[FIRST..END].chunks_exact(433) {
        s.extend([
            as_f(&z[41..49]),
            as_f(&z[33..41]),
            as_f(&z[17..33]),
            as_f(&z[..17]),
        ]);
    }
    s
}
fn check(b: &[u8]) -> bool {
    let e = challenge(&b[..FIRST]);
    if e == 0 {
        return false;
    }
    let verify_output = |j: usize| {
        let n = B::from_bytes_be(&b[160 + 384 * j..544 + 384 * j]);
        let nn = &n * &n;
        let p = 928 + j * 1536;
        let c = B::from_bytes_be(&b[p..p + 768]);
        let a = B::from_bytes_be(&b[p + 768..p + 1536]);
        let p = FIRST + j * 433;
        let y = B::from_bytes_be(&b[p..p + 49]);
        let v = B::from_bytes_be(&b[p + 49..p + 433]);
        if n.bits() != 3072
            || !n.bit(0)
            || y.bits() > 385
            || !unit(&v, &n)
            || !unit(&c, &nn)
            || !unit(&a, &nn)
            || (&n * y + 1u32) * v.modpow(&n, &nn) % &nn != a * c.modpow(&B::from(e), &nn) % &nn
        {
            return false;
        }
        true
    };
    std::thread::scope(|scope| {
        let recipient = scope.spawn(|| verify_output(0));
        let treasury = verify_output(1);
        recipient.join().unwrap() && treasury
    })
}
pub(super) fn run(mode: &str, b: &[u8]) -> Vec<u8> {
    let start = Instant::now();
    use group::GroupEncoding;
    const PARAM_BYTES: usize = 4 + (2 * (1 << LOG) + 2) * 32;
    let cached = matches!(mode, "cached" | "warm");
    let pack = if cached {
        let mut f = std::fs::File::open(std::env::args().nth(3).unwrap()).unwrap();
        let mut data = Vec::new();
        std::io::Read::by_ref(&mut f)
            .take((PARAM_BYTES + 4096) as u64)
            .read_to_end(&mut data)
            .unwrap();
        if data.len() <= PARAM_BYTES || Sha256::digest(&data)[..] != BUNDLE_SHA256 {
            eprintln!("invalid pinned public parameters");
            std::process::exit(2)
        }
        data
    } else {
        vec![]
    };
    let params = if cached {
        Params::<EqAffine>::read_exact_bytes(&pack[..PARAM_BYTES]).unwrap()
    } else {
        Params::<EqAffine>::new(LOG)
    };
    let vk_start = Instant::now();
    let mut generated = Vec::new();
    let mut entries: Vec<_> = if cached {
        pack[PARAM_BYTES..].chunks_exact(64).collect()
    } else {
        Vec::new()
    };
    let vk = if cached || mode == "bundle" {
        // Only fixed and permutation columns of the empty circuit enter this callback.
        keygen_vk_with_msm(&params, &Pay::empty(), |scalars, bases| {
            let mut digest = Sha256::new()
                .chain_update(b"NOV/Linked/k11/v1")
                .chain_update((scalars.len() as u64).to_le_bytes());
            for x in scalars {
                digest.update(x.to_repr());
            }
            let key = digest.finalize();
            if cached {
                let i = entries
                    .iter()
                    .position(|row| row[..32] == key[..])
                    .expect("uncached VK column");
                let raw: [u8; 32] = entries.swap_remove(i)[32..].try_into().unwrap();
                Ok(EqAffine::from_bytes(&raw).unwrap().into())
            } else {
                let result = halo2_proofs::arithmetic::best_multiexp(scalars, bases);
                generated.extend_from_slice(&key);
                generated.extend_from_slice(&result.to_affine().to_bytes());
                Ok(result)
            }
        })
        .unwrap()
    } else {
        keygen_vk(&params, &Pay::empty()).unwrap()
    };
    if mode == "bundle" {
        let mut out = Vec::new();
        params.write(&mut out).unwrap();
        assert_eq!(out.len(), PARAM_BYTES);
        out.extend(generated);
        return out;
    }
    if cached {
        assert!(entries.is_empty());
    }
    let pk_start = Instant::now();
    let verify = |vk: &VerifyingKey<EqAffine>, s: &[F], mut data: &[u8]| {
        let mut tx = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut data);
        verify_proof(&params, vk, SingleVerifier::new(&params), &[&[s]], &mut tx).is_ok()
            && data.is_empty()
    };
    if mode == "verify" {
        let (pin, b) = b.split_at(832);
        let now = Instant::now();
        if b.len() <= END
            || pin[..64] != b[..64]
            || pin[64..] != b[160..928]
            || !verify(&vk, &statement(b), &b[END..])
        {
            eprintln!("halo or pin");
            std::process::exit(1)
        }
        let eq = Instant::now();
        if !check(b) {
            eprintln!("equality");
            std::process::exit(1)
        }
        eprintln!(
            "halo_verify_us={} equality_us={} verify_us={}",
            eq.duration_since(now).as_micros(),
            eq.elapsed().as_micros(),
            now.elapsed().as_micros()
        );
        return b"ok".to_vec();
    }
    assert!(mode == "prove" || mode == "mismatch" || cached);
    // Only overlap local work after the public bundle has been authenticated.
    let prepare = || {
        let now = Instant::now();
        assert_eq!(b.len(), 1152);
        let mut a = Pay::empty();
        a.state = fields(&b[..224]);
        a.path.peers = fields(&b[224..352]);
        a.x = from_fn(|j| u128::from_be_bytes(b[352 + j * 16..368 + j * 16].try_into().unwrap()));
        let ns: [B; 2] = from_fn(|j| B::from_bytes_be(&b[384 + 384 * j..768 + 384 * j]));
        assert!(ns[0] != ns[1] && ns.iter().all(|n| n.bits() == 3072 && n.bit(0)));
        a.salt = F::random(OsRng);
        let mut masks = [[0u8; 48]; 2];
        for (j, m) in masks.iter_mut().enumerate() {
            OsRng.fill_bytes(m);
            a.m[j] = from_fn(|k| as_f(&m[32 - 16 * k..48 - 16 * k]));
        }
        let mut out = a.prefix();
        out.extend(&b[384..]);
        let prep = Instant::now();
        let jobs = (0..4)
            .map(|j| {
                let x = if j % 2 == 0 {
                    B::from(a.x[j / 2]) + u32::from(j == 0 && mode == "mismatch")
                } else {
                    B::from_bytes_be(&masks[j / 2])
                };
                (&ns[j / 2], x)
            })
            .collect::<Vec<_>>();
        let results = std::thread::scope(|s| {
            let pending: Vec<_> = jobs
                .into_iter()
                .map(|(n, x)| s.spawn(move || enc(n, x)))
                .collect();
            pending
                .into_iter()
                .map(|p| p.join().unwrap())
                .collect::<Vec<_>>()
        });
        let encrypted = Instant::now();
        for (c, _) in &results {
            fill(&mut out, c, 768)
        }
        assert_eq!(out.len(), FIRST);
        let e = challenge(&out);
        assert_ne!(e, 0);
        for j in 0..2 {
            let y = B::from_bytes_be(&masks[j]) + B::from(e) * a.x[j];
            let v = &results[2 * j + 1].1 * results[2 * j].1.modpow(&B::from(e), &ns[j]) % &ns[j];
            fill(&mut out, &y, 49);
            fill(&mut out, &v, 384);
        }
        let s = statement(&out);
        a.e = s[5];
        a.y = from_fn(|j| from_fn(|k| s[6 + j * 4 + k]));
        let finished = Instant::now();
        eprintln!(
            "encrypt4_us={} response_us={} linked_input_us={}",
            encrypted.duration_since(prep).as_micros(),
            finished.duration_since(encrypted).as_micros(),
            finished.duration_since(now).as_micros()
        );
        (a, s, out)
    };
    let (pk, mut first, pk_time) = std::thread::scope(|scope| {
        let job = scope.spawn(prepare);
        let pk = keygen_pk(&params, vk, &Pay::empty()).unwrap();
        let elapsed = pk_start.elapsed();
        (pk, Some(job.join().unwrap()), elapsed)
    });
    let ready = Instant::now();
    eprintln!(
        "params_us={} vk_us={} pk_us={} parallel_ready_us={}",
        vk_start.duration_since(start).as_micros(),
        pk_start.duration_since(vk_start).as_micros(),
        pk_time.as_micros(),
        ready.duration_since(start).as_micros()
    );
    let mut frames = Vec::new();
    for iteration in 0..if mode == "warm" { 2 } else { 1 } {
        let now = Instant::now();
        let (a, s, mut out) = first.take().unwrap_or_else(prepare);
        let halo = Instant::now();
        let mut tx = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
        create_proof(&params, &pk, &[a], &[&[&s]], OsRng, &mut tx).unwrap();
        out.extend(tx.finalize());
        let done = Instant::now();
        eprintln!(
            "iteration={} halo_us={} through_proof_us={} bytes={}",
            iteration,
            done.duration_since(halo).as_micros(),
            done.duration_since(if iteration == 0 { start } else { now })
                .as_micros(),
            out.len()
        );
        frames.extend(out);
    }
    frames
}
