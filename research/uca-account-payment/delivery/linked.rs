//! Qualification only. No chain admission or key registration.
use super::*;
#[cfg(mobile_vk)]
#[path = "mobile_vk.rs"]
mod mobile_vk;
use num_bigint::BigUint as B;
// v5 is a different statement and key. Never load a v4 proving asset.
const HIDDEN_DEBIT: bool = cfg!(hidden_debit);
const LOG: u32 = if HIDDEN_DEBIT { 12 } else { 11 };
#[path = "projection.rs"]
mod projection;
const LEVELS: usize = 32;
const INDEX: usize = 224 + 32 * LEVELS;
const ANCHOR: usize = INDEX + 4;
const PAY: usize = ANCHOR + 32;
const MODULI: usize = PAY + 32;
const POLICY: usize = MODULI + 1152;
const INCOME: usize = POLICY + 35;
const VIEW: usize = INCOME + 768;
const WITNESS: usize = VIEW + 384;

fn pair(a: F, b: F) -> F {
    hash([a, b])
}

fn checkpoint(modulus: &[u8], ciphertext: &[u8]) -> F {
    let digest = Sha256::new()
        .chain_update(b"NOV/income/Paillier/v3\0")
        .chain_update(modulus)
        .chain_update(ciphertext)
        .finalize();
    as_f(&digest[..31])
}

// Local qualification input only. Never send update positions or paths to RPC.
#[cfg(hidden_debit)]
pub(super) fn refresh(b: &[u8]) -> Vec<u8> {
    const ROW: usize = 1188;
    const SIZE: usize = ROW * 2 + LEVELS * 32;
    let (parent, rows) = b.split_at(32);
    assert_eq!(rows.len() % SIZE, 0);
    let mut changes = Vec::new();
    for row in rows.chunks_exact(SIZE) {
        let (old, tail) = row.split_at(ROW);
        let (new, path) = tail.split_at(ROW);
        assert_eq!(old[..4], new[..4]);
        let index = u32::from_be_bytes(old[..4].try_into().unwrap()) as u64;
        let value = |r: &[u8]| {
            let debit = field(&r[4..36]);
            assert_ne!(debit, F::ZERO);
            pair(debit, checkpoint(&r[36..420], &r[420..]))
        };
        changes.push((index, value(old), value(new), fields::<LEVELS>(path)));
    }
    let Some((root, paths)) = projection::transition_with_paths(field(parent), &changes, pair)
    else {
        eprintln!("invalid refresh");
        std::process::exit(1);
    };
    let mut out = bytes(&[root]);
    for path in paths {
        out.extend(bytes(&path));
    }
    out
}

// Qualification driver only. No path, account index or controller record
// belongs in the public frame. Nodes must authenticate the projection root.
pub(super) fn directory(b: &[u8]) -> Vec<u8> {
    let index = u32::from_be_bytes(b[..4].try_into().unwrap()) as u64;
    let mut dir = projection::Projection::<F, LEVELS>::empty(F::ZERO, pair);
    let before = dir.root();
    let mut changes = vec![];
    assert_eq!((b.len() - 4) % 1188, 0);
    for rec in b[4..].chunks_exact(1188) {
        let slot = u32::from_be_bytes(rec[..4].try_into().unwrap()) as u64;
        let commitment = field(&rec[4..36]);
        assert_ne!(commitment, F::ZERO);
        changes.push((
            slot,
            F::ZERO,
            pair(commitment, checkpoint(&rec[36..420], &rec[420..])),
        ));
    }
    assert!(dir.update(before, &changes, pair));
    let root = dir.root();
    assert!(!dir.update(before, &changes, pair));
    assert_eq!(root, dir.root());
    let mut out = bytes(&[root]);
    out.extend(bytes(&dir.path(index).unwrap()));
    out
}
#[cfg(target_os = "android")]
const BUNDLE_SHA256: [u8; 32] = [
    56, 241, 242, 14, 69, 45, 137, 209, 188, 53, 153, 38, 134, 88, 186, 161, 21, 199, 116, 128,
    254, 40, 206, 98, 188, 134, 39, 220, 174, 98, 136, 39,
];
#[cfg(not(target_os = "android"))]
const BUNDLE_SHA256: [u8; 32] = [
    116, 158, 206, 108, 54, 112, 18, 253, 22, 18, 205, 140, 55, 247, 53, 43, 142, 40, 27, 171, 199,
    0, 19, 96, 139, 67, 208, 17, 157, 78, 150, 107,
];
#[derive(Clone)]
struct Pay {
    state: [F; 7],
    path: Path<LEVELS>,
    checkpoint: F,
    policy: [F; 4],
    x: [u128; 3],
    salt: F,
    m: [[F; 3]; 3],
    e: F,
    y: [[F; 4]; 3],
}
impl Pay {
    fn empty() -> Self {
        Self {
            state: [F::ZERO; 7],
            path: Path {
                index: 0,
                peers: [F::ZERO; LEVELS],
            },
            checkpoint: F::ZERO,
            policy: [F::ZERO; 4],
            x: [0; 3],
            salt: F::ZERO,
            m: [[F::ZERO; 3]; 3],
            e: F::ZERO,
            y: [[F::ZERO; 4]; 3],
        }
    }
    fn projected_root(&self, debit: F) -> F {
        self.path
            .peers
            .iter()
            .enumerate()
            .fold(pair(debit, self.checkpoint), |x, (j, &p)| {
                if self.path.index >> j & 1 == 0 {
                    pair(x, p)
                } else {
                    pair(p, x)
                }
            })
    }
    fn prefix(&self) -> Vec<u8> {
        let [d, s, g, c, u, v, i] = self.state;
        let [a, b, income] = self.x.map(F::from_u128);
        let [[j, k, l], [p, q, r], [w, y, z]] = self.m;
        bytes(&[
            d,
            self.projected_root(leaf(self.state)),
            hash([F::from(204), d, s, v]),
            {
                let next = leaf([d, s, g, c, u + a + b, v + F::ONE, i]);
                if HIDDEN_DEBIT {
                    self.projected_root(next)
                } else {
                    next
                }
            },
            hash([
                F::from(302),
                self.salt,
                a,
                b,
                income,
                j,
                k,
                l,
                p,
                q,
                r,
                w,
                y,
                z,
            ]),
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
    assert!(width % 2 == 0 && width <= 144);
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
#[path = "poseidon_rows.rs"]
mod poseidon_rows;
#[derive(Clone)]
struct PackedRounds {
    q: Selector,
    rc: [Column<Fixed>; 6],
}
impl PackedRounds {
    fn configure(m: &mut ConstraintSystem<F>, c: &Config) -> Self {
        let extra: [_; 3] = from_fn(|_| m.fixed_column());
        let rc = from_fn(|i| if i < 3 { c.rc[i] } else { extra[i - 3] });
        let (_, mds, _) = <P as Spec<F, 3, 2>>::constants();
        let q = poseidon_rows::configure(m, c.a, rc, mds);
        Self { q, rc }
    }
    fn hash(&self, h: &mut Chip, domain: u64, words: &[V]) -> V {
        let d = h.k(F::from(domain));
        self.sponge(h, &[&[d][..], words].concat())
    }
    fn sponge(&self, h: &mut Chip, words: &[V]) -> V {
        let zero = h.k(F::ZERO);
        let mut state = [zero, zero, h.k(F::from_u128((words.len() as u128) << 64))];
        let (rc, mds, _) = <P as Spec<F, 3, 2>>::constants();
        for pair in words.chunks(2) {
            for (i, &x) in pair.iter().enumerate() {
                state[i] = h.add(state[i], x)
            }
            let mut w = state.map(|x| x.0);
            for (j, cs) in rc.iter().enumerate() {
                let full = !(4..60).contains(&j);
                if full || j % 4 == 0 {
                    for i in 0..3 {
                        if j == 0 {
                            h.copy(i, state[i]);
                        } else {
                            h.put(i, w[i]);
                        }
                    }
                    if full {
                        h.enable(6);
                        for i in 0..3 {
                            h.r.assign_fixed(|| "rc", h.c.rc[i], h.n, || Value::known(cs[i]))
                                .unwrap();
                        }
                    } else {
                        self.q.enable(h.r, h.n).unwrap();
                        for (col, value) in self
                            .rc
                            .into_iter()
                            .zip(poseidon_rows::offsets(&mds, &rc[j..j + 4]))
                        {
                            h.r.assign_fixed(|| "folded rc", col, h.n, || Value::known(value))
                                .unwrap();
                        }
                    }
                }
                for i in 0..3 {
                    w[i] += cs[i];
                    if full || i == 0 {
                        w[i] *= w[i].square().square();
                    }
                }
                if !full {
                    h.put(3 + j % 4, w[0]);
                }
                w = from_fn(|i| (0..3).map(|k| w[k] * mds[i][k]).sum());
                if full || j % 4 == 3 {
                    h.n += 1;
                }
            }
            state = from_fn(|i| h.put(i, w[i]));
            h.n += 1;
        }
        state[0]
    }
}
impl Circuit<F> for Pay {
    type Config = (Config, Selector, Selector, Selector, PackedRounds);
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
        (c.clone(), q, t, radix, PackedRounds::configure(m, &c))
    }
    fn synthesize(
        &self,
        (cfg, q, t, radix, dbl): Self::Config,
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
                let old = dbl.hash(&mut h, 200, &state);
                let checkpoint = h.load(self.checkpoint);
                let mut parent = dbl.sponge(&mut h, &[old, checkpoint]);
                let mut directions = Vec::with_capacity(LEVELS);
                for (j, &peer) in self.path.peers.iter().enumerate() {
                    q.enable(h.r, h.n)?;
                    h.copy(0, parent);
                    let sibling = h.put(1, peer);
                    let bit = F::from(((self.path.index >> j) & 1) as u64);
                    directions.push((h.put(2, bit), sibling));
                    let delta = bit * (peer - parent.0);
                    let l = h.put(3, parent.0 + delta);
                    let r = h.put(4, peer - delta);
                    h.n += 1;
                    parent = dbl.sponge(&mut h, &[l, r]);
                }
                let serial = dbl.hash(&mut h, 204, &[d, s, v]);
                let target = if HIDDEN_DEBIT {
                    dbl.hash(&mut h, 304, &[g, serial])
                } else {
                    let mut bits = directions.iter().rev().map(|&(bit, _)| bit);
                    let mut slot = bits.next().unwrap();
                    for bit in bits {
                        slot = h.add(slot, slot);
                        slot = h.add(slot, bit);
                    }
                    dbl.hash(&mut h, 303, &[old, g, slot, serial])
                };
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
                for j in 0..3 {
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
                // PrivateNovFeePolicyV1 parameters parsed and pinned by the verifier.
                let [rate, round, min, max] = self.policy.map(|f| h.load(f));
                let income = amounts[2];
                let numerator = product(&mut h, t, a, rate);
                let dividend = h.add(numerator, round);
                let base = h.k(F::from(10_000));
                let multiple = product(&mut h, t, b, base);
                let minus = h.k(-F::ONE);
                let diff = |h: &mut Chip, x: V, y: V| {
                    let neg = product(h, t, y, minus);
                    h.add(x, neg)
                };
                let lower = diff(&mut h, b, min);
                let upper = diff(&mut h, max, b);
                let l = diff(&mut h, dividend, multiple);
                let next = h.add(multiple, base);
                let last = h.add(next, minus);
                let r = diff(&mut h, last, dividend);
                for (gap, slack) in [(lower, l), (upper, r)] {
                    bounded(&mut h, radix, gap, 128);
                    // if gap != 0 then active must equal one.
                    let active = h.load(F::from((gap.0 != F::ZERO) as u64));
                    let test = product(&mut h, t, active, gap);
                    h.r.constrain_equal(test.1, gap.1)?;
                    let check = product(&mut h, t, active, slack);
                    bounded(&mut h, radix, check, 144);
                }
                let capacity = h.add(c, income);
                let cost = h.add(a, b);
                let used = h.add(u, cost);
                bounded(&mut h, radix, used, 128);
                let left = h.load(capacity.0 - used.0);
                bounded(&mut h, radix, left, 128);
                let sum = h.add(left, used);
                h.r.constrain_equal(sum.1, capacity.1)?;
                let after = dbl.hash(&mut h, 200, &[d, s, g, c, used, nv, i]);
                // Recompute the debit-only post-root with the very same
                // constrained path and checkpoint. No second witness path.
                let after = if HIDDEN_DEBIT {
                    let mut next = dbl.sponge(&mut h, &[after, checkpoint]);
                    for (bit, sibling) in directions {
                        q.enable(h.r, h.n)?;
                        h.copy(0, next);
                        h.copy(1, sibling);
                        h.copy(2, bit);
                        let delta = bit.0 * (sibling.0 - next.0);
                        let left = h.put(3, next.0 + delta);
                        let right = h.put(4, sibling.0 - delta);
                        h.n += 1;
                        next = dbl.sponge(&mut h, &[left, right]);
                    }
                    next
                } else {
                    after
                };
                let salt = h.load(self.salt);
                let [[j, k, l], [p, q, r], [w, y, z]] = masks;
                let bind = dbl.hash(
                    &mut h,
                    302,
                    &[salt, a, b, income, j, k, l, p, q, r, w, y, z],
                );
                let mut out = vec![d, parent, serial, after, bind, e];
                out.extend(ys);
                out.extend([rate, round, min, max, checkpoint, target]);
                if std::env::var_os("AOEM_UCA_LAYOUT_PROFILE").is_some() {
                    eprintln!("pay_rows={}", h.n);
                }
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
fn pack_digest(data: &[u8], fast: bool) -> [u8; 32] {
    #[cfg(arm_fast)]
    if fast {
        extern "C" {
            fn nv_digest(data: *const u8, n: usize, out: *mut u8);
        }
        let mut out = [0; 32];
        unsafe { nv_digest(data.as_ptr(), data.len(), out.as_mut_ptr()) };
        return out;
    }
    assert!(!fast);
    Sha256::digest(data).into()
}
fn power(x: &B, e: &B, m: &B, fast: bool, public_challenge: bool) -> B {
    assert!(!public_challenge || e.bits() <= 128);
    #[cfg(arm_fast)]
    if fast {
        use zeroize::Zeroizing;
        extern "C" {
            fn nv_pow(
                a: *const u8,
                e: *const u8,
                m: *const u8,
                out: *mut u8,
                n: usize,
                exp_bytes: usize,
            );
        }
        let n = if m.bits() <= 3072 { 384 } else { 768 };
        assert!(x < m && e.bits() <= 3072 && m.bits() <= 6144 && m.bit(0));
        let mut buf = Zeroizing::new(Vec::with_capacity(3 * n + 384));
        fill(&mut buf, x, n);
        fill(&mut buf, e, 384);
        fill(&mut buf, m, n);
        buf.resize(3 * n + 384, 0);
        let ptr = buf.as_mut_ptr();
        unsafe {
            nv_pow(
                ptr,
                ptr.add(n),
                ptr.add(n + 384),
                ptr.add(2 * n + 384),
                n,
                if public_challenge { 16 } else { 384 },
            )
        };
        return B::from_bytes_be(&buf[2 * n + 384..]);
    }
    assert!(!fast);
    x.modpow(e, m)
}
fn enc(n: &B, x: B, fast: bool) -> (B, B) {
    let r = loop {
        let mut raw = [0; 384];
        OsRng.fill_bytes(&mut raw);
        let r = B::from_bytes_be(&raw);
        if unit(&r, n) {
            break r;
        }
    };
    let nn = n * n;
    let c = (n * x + 1u32) * power(&r, n, &nn, fast, false) % nn;
    (c, r)
}
fn challenge(anchor: &[u8], raw: &[u8]) -> u128 {
    u128::from_be_bytes(
        Sha256::new()
            .chain_update(if HIDDEN_DEBIT {
                b"NOV/Paillier/Halo2/qualification/5"
            } else {
                b"NOV/Paillier/Halo2/qualification/4"
            })
            .chain_update(anchor)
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
const CREDITS: usize = 1347;
const FIRST: usize = CREDITS + 3 * 1536;
fn fee(b: &[u8]) -> [F; 4] {
    let rate = u16::from_be_bytes(b[..2].try_into().unwrap());
    let min = word(&b[3..19]);
    let max = word(&b[19..35]);
    assert!((1..=10000).contains(&rate) && b[2] <= 1 && min <= max && max != F::ZERO);
    [F::from(rate as u64), F::from(b[2] as u64 * 9999), min, max]
}
const END: usize = FIRST + 3 * 433;
fn statement(anchor: &[u8], b: &[u8], grant: F, legacy: Option<(F, u32)>) -> Vec<F> {
    let mut s = fields::<5>(&b[..160]).to_vec();
    s.push(F::from_u128(challenge(anchor, &b[..FIRST])));
    for z in b[FIRST..END].chunks_exact(433) {
        s.extend([
            as_f(&z[41..49]),
            as_f(&z[33..41]),
            as_f(&z[17..33]),
            as_f(&z[..17]),
        ]);
    }
    s.extend(fee(&b[1312..CREDITS]));
    s.push(checkpoint(
        &b[928..1312],
        &b[CREDITS + 3072..CREDITS + 3840],
    ));
    s.push(if HIDDEN_DEBIT {
        hash([F::from(304), grant, s[2]])
    } else {
        let (old, slot) = legacy.expect("v4 verifier requires debit target");
        hash([F::from(303), old, grant, F::from(slot as u64), s[2]])
    });
    s
}
#[cfg(windows)]
fn cycles() -> u64 {
    extern "system" {
        fn GetCurrentThread() -> *mut std::ffi::c_void;
        fn QueryThreadCycleTime(handle: *mut std::ffi::c_void, out: *mut u64) -> i32;
    }
    let mut n = 0;
    unsafe {
        assert_ne!(QueryThreadCycleTime(GetCurrentThread(), &mut n), 0);
    }
    n
}
fn check(anchor: &[u8], b: &[u8]) -> bool {
    let e = challenge(anchor, &b[..FIRST]);
    if e == 0 {
        return false;
    }
    let verify_output = |j: usize| {
        #[cfg(windows)]
        let timing =
            std::env::var_os("NOV_LINKED_VERIFY_PROFILE").map(|_| (Instant::now(), cycles()));
        let n = B::from_bytes_be(&b[160 + 384 * j..544 + 384 * j]);
        let nn = &n * &n;
        let p = CREDITS + j * 1536;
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
        #[cfg(windows)]
        if let Some((start, before)) = timing {
            let elapsed = start.elapsed().as_micros();
            let count = cycles() - before;
            eprintln!("eq_lane={j} elapsed_us={elapsed} cycles={count}");
        }
        true
    };
    std::thread::scope(|scope| {
        let recipient = scope.spawn(|| verify_output(0));
        let treasury = scope.spawn(|| verify_output(1));
        let income = verify_output(2);
        recipient.join().unwrap() && treasury.join().unwrap() && income
    })
}
#[cfg(wallet_jni)]
#[path = "linked_jni.rs"]
mod linked_jni;
pub(super) fn run(mode: &str, b: &[u8]) -> Vec<u8> {
    prove_inner(mode, b, None)
}
fn prove_inner(mode: &str, b: &[u8], asset: Option<Vec<u8>>) -> Vec<u8> {
    let sdk = asset.is_some();
    if HIDDEN_DEBIT && (sdk || !matches!(mode, "prove" | "verify" | "exportpk" | "dense")) {
        return Vec::new();
    }
    let start = Instant::now();
    #[cfg(mobile_vk)]
    let backend = mobile_vk::Device::new(if sdk {
        "fold".into()
    } else {
        std::env::args().nth(4).unwrap_or_else(|| "cpu".into())
    });
    #[cfg(mobile_vk)]
    if mode == "bench" {
        backend.bench();
        return vec![];
    }
    use group::GroupEncoding;
    const PARAM_BYTES: usize = 4 + (2 * (1 << LOG) + 2) * 32;
    const AFFINE_BYTES: usize = 4 + (2 * (1 << LOG) + 2) * 64;
    const LIMIT: usize = 32 << 20;
    #[cfg(mobile_key)]
    if mode == "exportpk" {
        assert!(b.is_empty());
        let params = Params::<EqAffine>::new(LOG);
        let vk = keygen_vk(&params, &Pay::empty()).unwrap();
        let pk = keygen_pk(&params, vk, &Pay::empty()).unwrap();
        let mut out = params.mobile_affine_bytes().unwrap();
        let decoded = Params::<EqAffine>::read_mobile_affine(LOG, &out).unwrap();
        assert_eq!(decoded.mobile_affine_bytes().unwrap(), out);
        assert_eq!(out.len(), AFFINE_BYTES);
        out.extend(pk.dense_public_bytes().unwrap());
        assert!(out.len() <= LIMIT);
        let restored =
            ProvingKey::from_authenticated_dense(&params, &Pay::empty(), &out[AFFINE_BYTES..])
                .unwrap();
        assert_eq!(restored.dense_public_bytes().unwrap(), &out[AFFINE_BYTES..]);
        return out;
    }
    let dense = cfg!(mobile_key) && mode == "dense";
    let cached = dense || matches!(mode, "cached" | "warm");
    let pin = if HIDDEN_DEBIT {
        [
            187, 133, 39, 7, 224, 201, 27, 140, 246, 112, 81, 209, 96, 232, 115, 18, 190, 100, 38,
            108, 47, 109, 155, 242, 91, 74, 192, 155, 215, 245, 228, 215,
        ]
    } else if dense {
        [
            104, 244, 179, 76, 22, 173, 90, 239, 145, 104, 27, 150, 54, 33, 213, 80, 43, 160, 32,
            89, 5, 161, 52, 92, 189, 218, 61, 201, 178, 63, 188, 153,
        ]
    } else {
        BUNDLE_SHA256
    };
    #[cfg(arm_fast)]
    let fast = matches!(
        backend.mode.as_str(),
        "arm" | "direct" | "fold" | "basis" | "prefetch"
    );
    #[cfg(arm_fast)]
    let optimized = matches!(backend.mode.as_str(), "fold" | "basis" | "prefetch");
    #[cfg(not(arm_fast))]
    let fast = false;
    let prepare = || {
        let now = Instant::now();
        let b = &b[..WITNESS];
        let mut a = Pay::empty();
        a.state = fields(&b[..224]);
        a.path.peers = fields(&b[224..INDEX]);
        a.path.index = u32::from_be_bytes(b[INDEX..ANCHOR].try_into().unwrap()) as usize;
        let anchor = &b[ANCHOR..PAY];
        assert_ne!(anchor, [0; 32]);
        a.checkpoint = checkpoint(&b[MODULI + 768..POLICY], &b[INCOME..VIEW]);
        a.policy = fee(&b[POLICY..INCOME]);
        a.x = from_fn(|j| {
            if j == 2 {
                0
            } else {
                u128::from_be_bytes(b[PAY + j * 16..PAY + 16 + j * 16].try_into().unwrap())
            }
        });
        let ns: [B; 3] =
            from_fn(|j| B::from_bytes_be(&b[MODULI + 384 * j..MODULI + 384 + 384 * j]));
        assert!(ns[0] != ns[1] && ns.iter().all(|n| n.bits() == 3072 && n.bit(0)));
        a.salt = F::random(OsRng);
        let mut masks = [[0u8; 48]; 3];
        for (j, m) in masks.iter_mut().enumerate() {
            OsRng.fill_bytes(m);
            a.m[j] = from_fn(|k| as_f(&m[32 - 16 * k..48 - 16 * k]));
        }

        let prep = Instant::now();
        let jobs = (0..6)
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
                .enumerate()
                .map(|(idx, (n, x))| {
                    s.spawn(move || {
                        if idx == 4 {
                            let c = B::from_bytes_be(&b[INCOME..VIEW]);
                            let nn = n * n;
                            assert!(unit(&c, &nn));
                            // Qualification view key for g=1+n: d=n^-1 modulo lambda(n).
                            let d = B::from_bytes_be(&b[VIEW..WITNESS]);
                            let r = power(&(&c % n), &d, n, fast, false);
                            let residue = power(&r, n, &nn, fast, false);
                            // (C - r^n)/n multiplied by the inverse of C modulo n.
                            let delta = (&c + &nn - residue) / n;
                            let inv = (&c % n).modinv(n).unwrap();
                            let value = delta * inv % n;
                            let digits = value.to_u64_digits();
                            assert!(digits.len() <= 2);
                            let amount = digits
                                .into_iter()
                                .rev()
                                .fold(0u128, |v, l| (v << 64) + l as u128);
                            (c, r, amount)
                        } else {
                            let (c, r) = enc(n, x, fast);
                            (c, r, 0)
                        }
                    })
                })
                .collect();
            pending
                .into_iter()
                .map(|p| p.join().unwrap())
                .collect::<Vec<_>>()
        });
        let encrypted = Instant::now();
        a.x[2] = results[4].2;
        let mut out = a.prefix();
        out.extend(&b[MODULI..INCOME]);
        for (c, _, _) in &results {
            fill(&mut out, c, 768)
        }
        assert_eq!(out.len(), FIRST);
        let e = challenge(anchor, &out);
        assert_ne!(e, 0);
        let response = |j: usize| {
            let y = B::from_bytes_be(&masks[j]) + B::from(e) * a.x[j];
            let v = &results[2 * j + 1].1
                * power(&results[2 * j].1, &B::from(e), &ns[j], fast, true)
                % &ns[j];
            (y, v)
        };
        #[cfg(arm_fast)]
        let responses: Vec<_> = if optimized {
            use rayon::prelude::*;
            (0..3usize).into_par_iter().map(response).collect()
        } else {
            (0..3).map(response).collect()
        };
        #[cfg(not(arm_fast))]
        let responses = (0..3).map(response);
        for (y, v) in responses {
            fill(&mut out, &y, 49);
            fill(&mut out, &v, 384);
        }
        let s = statement(
            anchor,
            &out,
            a.state[2],
            if HIDDEN_DEBIT {
                None
            } else {
                Some((leaf(a.state), a.path.index as u32))
            },
        );
        a.e = s[5];
        a.y = from_fn(|j| from_fn(|k| s[6 + j * 4 + k]));
        let finished = Instant::now();
        eprintln!(
            "credits_and_recovery_us={} response_us={} linked_input_us={}",
            encrypted.duration_since(prep).as_micros(),
            finished.duration_since(encrypted).as_micros(),
            finished.duration_since(now).as_micros()
        );
        (a, s, out)
    };
    // No unverified asset bytes enter the transaction job. Only the pinned
    // public circuit data can reach key assembly, proving and signing.
    std::thread::scope(|scope| {
        let job = (cached && !sdk && b.len() >= WITNESS).then(|| scope.spawn(prepare));
        let pack = if cached {
            let data = asset.unwrap_or_else(|| {
                let mut f = std::fs::File::open(std::env::args().nth(3).unwrap()).unwrap();
                let mut data = Vec::new();
                std::io::Read::by_ref(&mut f)
                    .take((LIMIT + 1) as u64)
                    .read_to_end(&mut data)
                    .unwrap();
                data
            });
            if data.len() > LIMIT
                || data.len() <= PARAM_BYTES + 4
                || pack_digest(&data, fast) != pin
            {
                if sdk {
                    return Vec::new();
                }
                eprintln!("invalid pinned public parameters");
                std::process::exit(2)
            }
            data
        } else {
            vec![]
        };
        let job = if sdk { Some(scope.spawn(prepare)) } else { job };
        let pk_offset = if cached && !dense {
            PARAM_BYTES
                + 4
                + u32::from_le_bytes(pack[PARAM_BYTES..PARAM_BYTES + 4].try_into().unwrap())
                    as usize
        } else {
            0
        };
        let load_params = || {
            #[cfg(mobile_key)]
            if dense {
                return Params::<EqAffine>::read_mobile_affine(LOG, &pack[..AFFINE_BYTES]).unwrap();
            }
            if cached {
                Params::<EqAffine>::read_exact_bytes(&pack[..PARAM_BYTES]).unwrap()
            } else {
                Params::<EqAffine>::new(LOG)
            }
        };
        #[cfg(arm_fast)]
        let prefetch = cached && backend.mode == "prefetch";
        #[cfg(arm_fast)]
        let (params, columns) = if prefetch {
            // BUNDLE_SHA256 already authenticated the entire byte stream. The
            // interleaved SHA words need not be canonical fields. Require every
            // actual element to be canonical when consuming the ordered slices.
            use rayon::prelude::*;
            assert_eq!((pack.len() - pk_offset) % 32, 0);
            rayon::join(
                || Params::<EqAffine>::read_exact_bytes(&pack[..PARAM_BYTES]).unwrap(),
                || {
                    let t = Instant::now();
                    let cols = pack[pk_offset..]
                        .par_chunks_exact(32)
                        .map(|x| Option::<F>::from(F::from_repr(x.try_into().unwrap())))
                        .collect::<Vec<_>>();
                    eprintln!(
                        "pk_predecode_us={} scratch_bytes={}",
                        t.elapsed().as_micros(),
                        std::mem::size_of_val(cols.as_slice())
                    );
                    Some(cols)
                },
            )
        } else {
            (load_params(), None)
        };
        #[cfg(not(arm_fast))]
        let params = load_params();
        let vk_start = Instant::now();
        let mut generated = Vec::new();
        let mut entries: Vec<_> = if cached && !dense {
            pack[PARAM_BYTES + 4..pk_offset].chunks_exact(64).collect()
        } else {
            Vec::new()
        };
        #[cfg(mobile_key)]
        let loaded = if dense {
            let now = Instant::now();
            let key =
                ProvingKey::from_authenticated_dense(&params, &Pay::empty(), &pack[AFFINE_BYTES..])
                    .unwrap();
            eprintln!("dense_load_us={}", now.elapsed().as_micros());
            Some(key)
        } else {
            None
        };
        #[cfg(not(mobile_key))]
        let loaded: Option<ProvingKey<EqAffine>> = None;
        let vk = if let Some(key) = &loaded {
            key.get_vk().clone()
        } else if cached || mode == "bundle" {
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
        // Public fixed/permutation FFTs only. Each row is bound to its input, root and domain.
        let make_pk = |vk, store: &mut Vec<u8>| {
            let mut pos = pk_offset;
            let pk = keygen_pk_with_fft(&params, vk, &Pay::empty(), |values, omega, k| {
                #[cfg(arm_fast)]
                if optimized && cached {
                    use rayon::prelude::*;
                    let (expected, rest) = pack[pos..].split_at(32);
                    let raw = &rest[..values.len() * 32];
                    // Keep the ordered per-column binding in addition to the pinned pack.
                    let hash_input = || {
                        let mut buf = Vec::with_capacity(values.len() * 32 + 64);
                        buf.extend(b"NOV/Linked/PK/v2");
                        buf.extend(k.to_le_bytes());
                        buf.extend(omega.to_repr());
                        let start = buf.len();
                        buf.resize(start + values.len() * 32, 0);
                        buf[start..]
                            .par_chunks_exact_mut(32)
                            .zip(values.par_iter())
                            .for_each(|(dst, v)| dst.copy_from_slice(&v.to_repr()));
                        pack_digest(&buf, true)
                    };
                    if let Some(cols) = &columns {
                        assert_eq!(expected, hash_input());
                        let first = (pos - pk_offset) / 32 + 1;
                        let slice = &cols[first..first + values.len()];
                        for (v, x) in values.iter_mut().zip(slice) {
                            *v = x.expect("invalid cached field");
                        }
                    } else {
                        let (actual, decoded) = rayon::join(hash_input, || {
                            raw.par_chunks_exact(32).map(field).collect::<Vec<_>>()
                        });
                        assert_eq!(expected, actual);
                        values.copy_from_slice(&decoded);
                    }
                    pos += 32 + raw.len();
                    return Ok(());
                }
                let mut digest = Sha256::new()
                    .chain_update(b"NOV/Linked/PK/v2")
                    .chain_update(k.to_le_bytes())
                    .chain_update(omega.to_repr());
                for x in values.iter() {
                    digest.update(x.to_repr());
                }
                let key = digest.finalize();
                if cached {
                    assert_eq!(pack[pos..pos + 32], key[..]);
                    pos += 32;
                    for x in values.iter_mut() {
                        *x = field(&pack[pos..pos + 32]);
                        pos += 32;
                    }
                } else {
                    store.extend(key);
                    halo2_proofs::arithmetic::best_fft(values, omega, k);
                    for x in values.iter() {
                        store.extend(x.to_repr());
                    }
                }
                Ok(())
            })
            .unwrap();
            if cached {
                assert_eq!(pos, pack.len());
            }
            pk
        };
        if mode == "bundle" {
            let mut out = Vec::new();
            params.write(&mut out).unwrap();
            assert_eq!(out.len(), PARAM_BYTES);
            out.extend((generated.len() as u32).to_le_bytes());
            out.extend(generated);
            drop(make_pk(vk, &mut out));
            assert!(out.len() <= LIMIT);
            return out;
        }
        // Android can elide a fixed MSM. Every requested entry must match the pinned input.
        let pk_start = Instant::now();
        let verify = |vk: &VerifyingKey<EqAffine>, s: &[F], mut data: &[u8]| {
            let mut tx = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut data);
            verify_proof(&params, vk, SingleVerifier::new(&params), &[&[s]], &mut tx).is_ok()
                && data.is_empty()
        };
        if mode == "verify" {
            // Locally authenticated execution inputs, never payment-supplied.
            let prefix = if HIDDEN_DEBIT { 32 } else { 68 };
            let frame_bytes = if HIDDEN_DEBIT { 10134 } else { 10070 };
            if b.len() != prefix + 32 + 2019 + frame_bytes {
                std::process::exit(1);
            }
            let (target, b) = b.split_at(prefix);
            let (grant, legacy) = if HIDDEN_DEBIT {
                (field(target), None)
            } else {
                let slot = u32::from_be_bytes(target[..4].try_into().unwrap());
                (field(&target[36..]), Some((field(&target[4..36]), slot)))
            };
            let (anchor, b) = b.split_at(32);
            if anchor == [0; 32] {
                std::process::exit(1);
            }
            let (pin, b) = b.split_at(2019);
            #[cfg(windows)]
            let repeats = std::env::var("NOV_LINKED_VERIFY_PROFILE")
                .map(|s| s.parse::<std::num::NonZeroUsize>().unwrap().get())
                .unwrap_or(1);
            #[cfg(not(windows))]
            let repeats = 1;
            for _ in 0..repeats {
                let now = Instant::now();
                if b.len() <= END
                    || pin[..64] != b[..64]
                    || pin[64..1251] != b[160..CREDITS]
                    || pin[1251..] != b[CREDITS + 3072..CREDITS + 3840]
                    || !verify(&vk, &statement(anchor, b, grant, legacy), &b[END..])
                {
                    eprintln!("halo or pin");
                    std::process::exit(1)
                }
                let eq = Instant::now();
                if !check(anchor, b) {
                    eprintln!("equality");
                    std::process::exit(1)
                }
                eprintln!(
                    "halo_verify_us={} equality_us={} verify_us={}",
                    eq.duration_since(now).as_micros(),
                    eq.elapsed().as_micros(),
                    now.elapsed().as_micros()
                );
            }
            return b"ok".to_vec();
        }
        assert!(mode == "prove" || mode == "mismatch" || cached);
        #[cfg(target_os = "android")]
        #[cfg(not(wallet_jni))]
        let sk = &b[WITNESS..];
        if HIDDEN_DEBIT && b.len() != WITNESS {
            return Vec::new();
        }
        let job = job.unwrap_or_else(|| scope.spawn(prepare));
        let pk = if let Some(key) = loaded {
            key
        } else if cached {
            make_pk(vk, &mut vec![])
        } else {
            keygen_pk(&params, vk, &Pay::empty()).unwrap()
        };
        let pk_time = pk_start.elapsed();
        let mut first = Some(job.join().unwrap());
        let ready = Instant::now();
        eprintln!(
            "params_us={} vk_us={} pk_us={} parallel_ready_us={}",
            vk_start.duration_since(start).as_micros(),
            pk_start.duration_since(vk_start).as_micros(),
            pk_time.as_micros(),
            ready.duration_since(start).as_micros()
        );
        let mut frames = Vec::new();
        for iteration in 0..if !sdk && (dense || mode == "warm") {
            2
        } else {
            1
        } {
            let now = Instant::now();
            let (a, s, mut out) = first.take().unwrap_or_else(prepare);
            let halo = Instant::now();
            let mut tx = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
            #[cfg(mobile_vk)]
            backend.prove(&params, &pk, a, &s, &mut tx);
            #[cfg(not(mobile_vk))]
            create_proof(&params, &pk, &[a], &[&[&s]], OsRng, &mut tx).unwrap();
            out.extend(tx.finalize());
            let signed = Instant::now();
            #[cfg(target_os = "android")]
            #[cfg(not(wallet_jni))]
            if !HIDDEN_DEBIT {
                sign(sk, &mut out);
            }
            let done = Instant::now();
            if !HIDDEN_DEBIT {
                eprintln!("sign_us={}", done.duration_since(signed).as_micros());
            }
            eprintln!(
                "iteration={} halo_us={} through_proof_us={} bytes={}",
                iteration,
                signed.duration_since(halo).as_micros(),
                done.duration_since(if iteration == 0 { start } else { now })
                    .as_micros(),
                out.len()
            );
            frames.extend(out);
        }
        frames
    })
}
#[cfg(target_os = "android")]
#[cfg(not(wallet_jni))]
fn sign(sk: &[u8], out: &mut Vec<u8>) {
    // Ephemeral qualification key only. Never load an enrolled device key here.
    #[link(name = "aoem_ffi")]
    extern "C" {
        fn aoem_mldsa_sign_v1(
            level: u32,
            sk: *const u8,
            sz: usize,
            msg: *const u8,
            len: usize,
            sig: *mut *mut u8,
            n: *mut usize,
        ) -> i32;
        fn aoem_free(ptr: *mut u8, n: usize);
    }
    let context = b"NOVOVM/asset/NOV-private-spend/v1";
    let mut msg = vec![0, context.len() as u8];
    msg.extend(context);
    msg.extend(b"NOV/linked/qualification/4\0");
    msg.extend(&*out);
    let mut ptr = std::ptr::null_mut();
    let mut n = 0;
    unsafe {
        assert_eq!(
            aoem_mldsa_sign_v1(
                65,
                sk.as_ptr(),
                sk.len(),
                msg.as_ptr(),
                msg.len(),
                &mut ptr,
                &mut n
            ),
            0
        );
        assert!(!ptr.is_null() && n == 3309);
        out.extend_from_slice(std::slice::from_raw_parts(ptr, n));
        aoem_free(ptr, n);
    }
}
