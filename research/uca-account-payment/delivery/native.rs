//! Qualification only. Separate suite, no node acceptance or stable wire format.
#[cfg(bridge)]
mod bridge;
#[cfg(bridge)]
mod mldsa65_signature;
#[cfg(bridge)]
mod private_value;
#[cfg(bridge)]
mod sha256;
use ff::{Field, FromUniformBytes, PrimeField};
use group::{Curve, Group};
use halo2_poseidon::{ConstantLength, Hash, P128Pow5T3 as P, Spec};
use halo2_proofs::{
    arithmetic::CurveAffine,
    circuit::{Cell, Layouter, Region, SimpleFloorPlanner, Value},
    pasta::{
        pallas::{Affine, Point, Scalar},
        EqAffine, Fp as F,
    },
    plonk::*,
    poly::{commitment::Params, Rotation},
    transcript::{Blake2bRead, Blake2bWrite, Challenge255},
};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256, Sha512};
use std::{
    array::from_fn,
    io::{self, Read, Write},
    time::Instant,
};

const K: u32 = 12;
const WIDTH: usize = if cfg!(bridge) { 19 } else { 15 };
type Row = [F; WIDTH];
type E = Expression<F>;
fn sq(a: E) -> E {
    a.clone() * a
}
fn fifth(a: E) -> E {
    sq(sq(a.clone())) * a
}
#[derive(Clone)]
struct Config {
    #[cfg(bridge)]
    sha: sha256::Sha256Config,
    a: [Column<Advice>; 7],
    rc: [Column<Fixed>; 3],
    i: Column<Instance>,
    q: [Selector; 8],
}
fn gates(m: &mut ConstraintSystem<F>, #[cfg(bridge)] sha: sha256::Sha256Config) -> Config {
    let a = from_fn(|_| m.advice_column());
    let rc = from_fn(|_| m.fixed_column());
    let i = m.instance_column();
    let fixed = m.fixed_column();
    m.enable_constant(fixed);
    m.enable_equality(i);
    for col in a {
        m.enable_equality(col)
    }
    let q = from_fn(|_| m.selector());
    let one = E::Constant(F::ONE);
    for j in 0..6 {
        m.create_gate("delivery", |m| {
            let [x, y, l, u, v, b, z]: [E; 7] = from_fn(|i| m.query_advice(a[i], Rotation::cur()));
            let next_x = m.query_advice(a[0], Rotation::next());
            let next_y = m.query_advice(a[1], Rotation::next());
            let boolean = |b: E| b.clone() * (b - one.clone());
            let rules = match j {
                0 => vec![x + y - l],
                1 => vec![x * y - one.clone()],
                2 => vec![sq(y) - sq(x.clone()) * x - E::Constant(F::from(5))],
                3 => vec![
                    y.clone() * l.clone() * F::from(2) - sq(x.clone()) * F::from(3),
                    next_x.clone() + x.clone() * F::from(2) - sq(l.clone()),
                    next_y + y - l * (x - next_x),
                ],
                4 => vec![
                    boolean(b.clone()),
                    (u.clone() - x.clone()) * z - one.clone(),
                    l.clone() * (u.clone() - x.clone()) - v + y.clone(),
                    next_x.clone()
                        - x.clone()
                        - b.clone() * (sq(l.clone()) - u - x.clone() * F::from(2)),
                    next_y - y.clone() - b * (l * (x - next_x) - y * F::from(2)),
                ],
                _ => vec![
                    boolean(y.clone()),
                    boolean(l.clone()),
                    boolean(u.clone()),
                    boolean(v.clone()),
                    next_x - x * F::from(16) - y * F::from(8) - l * F::from(4) - u * F::from(2) - v,
                ],
            };
            let sel = m.query_selector(q[j]);
            rules.into_iter().map(move |r| sel.clone() * r)
        });
    }
    let (_, mds, _) = <P as Spec<F, 3, 2>>::constants();
    for j in 6..8 {
        m.create_gate("Poseidon", |m| {
            let w: [E; 3] = from_fn(|k| {
                let x = m.query_advice(a[k], Rotation::cur()) + m.query_fixed(rc[k]);
                if k == 0 || j == 6 {
                    fifth(x)
                } else {
                    x
                }
            });
            let s = m.query_selector(q[j]);
            (0..3)
                .map(|k| {
                    s.clone()
                        * (m.query_advice(a[k], Rotation::next())
                            - (0..3)
                                .map(|h| w[h].clone() * mds[k][h])
                                .reduce(|a, b| a + b)
                                .unwrap())
                })
                .collect::<Vec<_>>()
        });
    }
    Config {
        a,
        rc,
        i,
        q,
        #[cfg(bridge)]
        sha,
    }
}

#[derive(Clone, Copy)]
struct V(F, Cell);
struct Chip<'a, 'b> {
    r: &'a mut Region<'b, F>,
    c: &'a Config,
    n: usize,
}
impl Chip<'_, '_> {
    fn put(&mut self, j: usize, x: F) -> V {
        V(
            x,
            self.r
                .assign_advice(|| "cell", self.c.a[j], self.n, || Value::known(x))
                .unwrap()
                .cell(),
        )
    }
    fn copy(&mut self, j: usize, x: V) -> V {
        let t = self.put(j, x.0);
        self.r.constrain_equal(x.1, t.1).unwrap();
        t
    }
    fn load(&mut self, x: F) -> V {
        let t = self.put(0, x);
        self.n += 1;
        t
    }
    fn k(&mut self, x: F) -> V {
        let t = self.load(x);
        self.r.constrain_constant(t.1, x).unwrap();
        t
    }
    fn enable(&mut self, j: usize) {
        self.c.q[j].enable(self.r, self.n).unwrap()
    }
    fn add(&mut self, x: V, y: V) -> V {
        self.enable(0);
        self.copy(0, x);
        self.copy(1, y);
        let z = self.put(2, x.0 + y.0);
        self.n += 1;
        z
    }
    fn nonzero(&mut self, x: V) {
        self.enable(1);
        self.copy(0, x);
        self.put(1, x.0.invert().unwrap_or(F::ZERO));
        self.n += 1
    }
    fn range(&mut self, x: V, len: usize) {
        let mut t = F::ZERO;
        let bytes = x.0.to_repr();
        for j in (0..len / 4).rev() {
            self.enable(5);
            let c = self.put(0, t);
            if j == len / 4 - 1 {
                self.r.constrain_constant(c.1, F::ZERO).unwrap()
            }
            for k in 0..4 {
                let pos = j * 4 + 3 - k;
                let bit = F::from(((bytes[pos / 8] >> (pos % 8)) & 1) as u64);
                self.put(k + 1, bit);
                t = t.double() + bit
            }
            self.n += 1
        }
        self.copy(0, x);
        self.n += 1
    }
    fn mul(&mut self, base: [V; 2], bits: &[bool], shared: &mut Vec<V>) -> [V; 2] {
        let [u, v] = base;
        self.enable(2);
        self.copy(0, u);
        self.copy(1, v);
        self.n += 1;
        let (mut x, mut y) = (u.0, v.0);
        // The implicit leading one keeps every prefix nonzero and below the group order.
        for (i, &bit) in bits.iter().enumerate() {
            self.enable(3);
            if i == 0 {
                self.copy(0, u);
                self.copy(1, v);
            } else {
                self.put(0, x);
                self.put(1, y);
            }
            let l = x.square() * F::from(3) * y.double().invert().unwrap_or(F::ZERO);
            self.put(2, l);
            self.n += 1;
            let d = l.square() - x.double();
            y = l * (x - d) - y;
            x = d;
            self.enable(4);
            self.put(0, x);
            self.put(1, y);
            let inv = (u.0 - x).invert().unwrap_or(F::ZERO);
            let l = (v.0 - y) * inv;
            self.put(2, l);
            self.copy(3, u);
            self.copy(4, v);
            if i == shared.len() {
                shared.push(self.put(5, F::from(bit as u64)))
            } else {
                self.copy(5, shared[i]);
            }
            self.put(6, inv);
            self.n += 1;
            let b = F::from(bit as u64);
            let next = x + b * (l.square() - u.0 - x.double());
            y += b * (l * (x - next) - y.double());
            x = next;
        }
        let end = [self.put(0, x), self.put(1, y)];
        self.n += 1;
        end
    }
    fn hash(&mut self, domain: u64, words: &[V]) -> V {
        let d = self.k(F::from(domain));
        let zero = self.k(F::ZERO);
        let mut state = [
            zero,
            zero,
            self.k(F::from_u128(((words.len() + 1) as u128) << 64)),
        ];
        let (rc, mds, _) = <P as Spec<F, 3, 2>>::constants();
        for pair in [&[d][..], words].concat().chunks(2) {
            for (i, &x) in pair.iter().enumerate() {
                state[i] = self.add(state[i], x)
            }
            let mut w = state.map(|x| x.0);
            for (j, cs) in rc.iter().enumerate() {
                let full = !(4..60).contains(&j);
                self.enable(if full { 6 } else { 7 });
                for i in 0..3 {
                    if j == 0 {
                        self.copy(i, state[i]);
                    } else {
                        self.put(i, w[i]);
                    }
                    self.r
                        .assign_fixed(|| "rc", self.c.rc[i], self.n, || Value::known(cs[i]))
                        .unwrap();
                    w[i] += cs[i];
                    if full || i == 0 {
                        w[i] *= w[i].square().square()
                    }
                }
                w = from_fn(|i| (0..3).map(|k| w[k] * mds[i][k]).sum());
                self.n += 1;
            }
            state = from_fn(|i| self.put(i, w[i]));
            self.n += 1;
        }
        state[0]
    }
}
fn xy(p: Point) -> [F; 2] {
    let a = p.to_affine();
    let c = a.coordinates().unwrap();
    [*c.x(), *c.y()]
}
fn point(x: F, y: F) -> Point {
    let a = Affine::from_xy(x, y).unwrap();
    Point::from(a)
}
#[derive(Clone)]
struct Ticket {
    scope: [F; 4],
    view: [F; 2],
    epoch: F,
    nk: [F; 2],
    plain: [F; 5],
    bits: [bool; 253],
}
#[cfg(not(bridge))]
impl Circuit<F> for Ticket {
    type Config = Config;
    type FloorPlanner = SimpleFloorPlanner;
    fn configure(m: &mut ConstraintSystem<F>) -> Config {
        gates(m)
    }
    fn without_witnesses(&self) -> Self {
        Self::dummy()
    }
    fn synthesize(&self, c: Config, mut l: impl Layouter<F>) -> Result<(), Error> {
        self.assign(c, l)
    }
}
#[cfg(bridge)]
#[derive(Clone)]
struct Triple([Ticket; 3]);
#[cfg(bridge)]
impl Circuit<F> for Triple {
    type Config = [Config; 3];
    type FloorPlanner = SimpleFloorPlanner;
    fn without_witnesses(&self) -> Self {
        Self(from_fn(|_| Ticket::dummy()))
    }
    fn configure(m: &mut ConstraintSystem<F>) -> Self::Config {
        let sha = sha256::Sha256Config::configure_layout(m, sha256::Layout::Word);
        from_fn(|_| gates(m, sha.clone()))
    }
    fn synthesize(&self, cs: Self::Config, mut l: impl Layouter<F>) -> Result<(), Error> {
        for (t, c) in self.0.iter().zip(cs) {
            t.assign(c, l.namespace(|| "output"))?
        }
        Ok(())
    }
}
impl Ticket {
    fn assign(&self, c: Config, mut l: impl Layouter<F>) -> Result<(), Error> {
        let (public, _opening) = l.assign_region(
            || "one delivery",
            |mut r| {
                let mut h = Chip {
                    r: &mut r,
                    c: &c,
                    n: 0,
                };
                let s = self.scope.map(|x| h.load(x));
                let v = self.view.map(|x| h.load(x));
                let e = h.load(self.epoch);
                h.range(e, 64);
                h.nonzero(e);
                let n = self.nk.map(|x| h.load(x));
                let p = self.plain.map(|x| h.load(x));
                for x in n.into_iter().chain(p) {
                    h.range(x, 128)
                }
                for [x, y] in [n, [p[0], p[1]], [p[3], p[4]]] {
                    let t = h.add(x, y);
                    h.nonzero(t)
                }
                h.nonzero(p[2]);
                let g = xy(Point::generator()).map(|x| h.k(x));
                let mut bits = vec![];
                let [x, y] = h.mul(g, &self.bits, &mut bits);
                let [dx, dy] = h.mul(v, &self.bits, &mut bits);
                let key = h.hash(1, &[s[0], s[1], s[2], s[3], x, y, v[0], v[1], dx, dy]);
                let [a, b, t, d, f] = from_fn(|i| {
                    let pad = h.hash(2 + i as u64, &[key]);
                    h.add(p[i], pad)
                });
                let tag = h.hash(7, &[key, a, b, t, d, f]);
                let rec = h.hash(8, &[x, y, a, b, t, d, f, tag]);
                let grant = h.hash(
                    9,
                    &[
                        s[0], s[1], s[2], v[0], v[1], e, n[0], n[1], p[0], p[1], p[2], p[3], p[4],
                    ],
                );
                let note = h.hash(
                    10,
                    &[
                        s[0], s[1], s[2], p[0], p[1], p[2], p[3], p[4], n[0], n[1], rec,
                    ],
                );
                Ok((
                    [
                        s[0], s[1], s[2], s[3], x, y, a, b, t, d, f, tag, grant, note, rec,
                    ],
                    [s[0], s[1], s[2], p[0], p[1], p[2], p[3], p[4], n[0], n[1]],
                ))
            },
        )?;
        #[cfg(bridge)]
        {
            let mut row = [F::ZERO; WIDTH];
            row[..15].copy_from_slice(&public.map(|v| v.0));
            bridge::constrain(
                l.namespace(|| "SHA"),
                &c.sha,
                c.i,
                _opening,
                &bridge::recovery(&row),
            )?;
        }
        for (i, x) in public.iter().enumerate() {
            l.constrain_instance(x.1, c.i, i)?
        }
        Ok(())
    }
}
fn hash<const N: usize>(x: [F; N]) -> F {
    Hash::<F, P, ConstantLength<N>, 3, 2>::init().hash(x)
}
fn key(s: [F; 4], r: [F; 2], v: [F; 2], d: [F; 2]) -> F {
    hash([
        F::from(1),
        s[0],
        s[1],
        s[2],
        s[3],
        r[0],
        r[1],
        v[0],
        v[1],
        d[0],
        d[1],
    ])
}
fn pad(k: F, i: usize) -> F {
    hash([F::from(2 + i as u64), k])
}
fn auth(k: F, c: [F; 5]) -> F {
    hash([F::from(7), k, c[0], c[1], c[2], c[3], c[4]])
}
impl Ticket {
    fn dummy() -> Self {
        Self {
            scope: [F::ONE; 4],
            view: xy(Point::generator()),
            nk: [F::ONE; 2],
            plain: [F::ONE; 5],
            epoch: F::ONE,
            bits: [false; 253],
        }
    }
    fn row(&self) -> Row {
        let s = self.scope;
        let v = self.view;
        let n = self.nk;
        let p = self.plain;
        let scalar = self
            .bits
            .iter()
            .fold(Scalar::ONE, |acc, &b| acc.double() + Scalar::from(b as u64));
        let r = xy(Point::generator() * scalar);
        let k = key(s, r, v, xy(point(v[0], v[1]) * scalar));
        let c = from_fn(|i| p[i] + pad(k, i));
        let tag = auth(k, c);
        let [a, b, t, d, f] = c;
        let rec = hash([F::from(8), r[0], r[1], a, b, t, d, f, tag]);
        let grant = hash([
            F::from(9),
            s[0],
            s[1],
            s[2],
            v[0],
            v[1],
            self.epoch,
            n[0],
            n[1],
            p[0],
            p[1],
            p[2],
            p[3],
            p[4],
        ]);
        let note = hash([
            F::from(10),
            s[0],
            s[1],
            s[2],
            p[0],
            p[1],
            p[2],
            p[3],
            p[4],
            n[0],
            n[1],
            rec,
        ]);
        let mut row = [F::ZERO; WIDTH];
        row[..15].copy_from_slice(&[
            s[0], s[1], s[2], s[3], r[0], r[1], a, b, t, d, f, tag, grant, note, rec,
        ]);
        #[cfg(bridge)]
        bridge::append(&mut row, p, n);
        row
    }
}
fn scalar(seed: &[u8]) -> Scalar {
    Scalar::from_uniform_bytes(
        &Sha512::new()
            .chain_update(b"NOV/test/Pallas/view/1")
            .chain_update(seed)
            .finalize()
            .into(),
    )
}
fn word(x: &[u8]) -> F {
    F::from_u128(u128::from_be_bytes(x.try_into().unwrap()))
}
fn field(x: &[u8]) -> F {
    F::from_repr(x.try_into().unwrap()).unwrap()
}
fn be(x: F) -> [u8; 16] {
    let bytes = x.to_repr();
    assert!(bytes[16..].iter().all(|&i| i == 0));
    from_fn(|i| bytes[15 - i])
}
fn recover(seed: &[u8], epoch: F, row: Row) -> Vec<u8> {
    let sk = scalar(seed);
    let v = xy(Point::generator() * sk);
    let [x, y] = [row[4], row[5]];
    let s: [F; 4] = row[..4].try_into().unwrap();
    let k = key(s, [x, y], v, xy(point(x, y) * sk));
    let c: [F; 5] = row[6..11].try_into().unwrap();
    assert!(auth(k, c) == row[11]);
    let p: [F; 5] = from_fn(|i| c[i] - pad(k, i));
    let msg = p.map(be).concat();
    let scope = [&be(s[0])[8..], &be(s[1]), &be(s[2])].concat();
    let nk = Sha256::new()
        .chain_update(b"NOVOVM/private-nullifier-seed/v1\0")
        .chain_update(scope)
        .chain_update([32])
        .chain_update(&msg[..32])
        .chain_update(seed)
        .finalize();
    let nk = Sha256::new()
        .chain_update(b"NOVOVM/private-nullifier-key/v1\0")
        .chain_update(nk)
        .finalize();
    let n = [word(&nk[..16]), word(&nk[16..])];
    let rec = hash([F::from(8), x, y, c[0], c[1], c[2], c[3], c[4], row[11]]);
    assert!(
        row[14] == rec
            && row[13]
                == hash([
                    F::from(10),
                    s[0],
                    s[1],
                    s[2],
                    p[0],
                    p[1],
                    p[2],
                    p[3],
                    p[4],
                    n[0],
                    n[1],
                    rec
                ])
    );
    assert!(
        row[12]
            == hash([
                F::from(9),
                s[0],
                s[1],
                s[2],
                v[0],
                v[1],
                epoch,
                n[0],
                n[1],
                p[0],
                p[1],
                p[2],
                p[3],
                p[4]
            ])
    );
    #[cfg(bridge)]
    {
        let mut expected = row;
        bridge::append(&mut expected, p, n);
        assert!(row == expected);
    }
    msg
}
fn verify(
    params: &Params<EqAffine>,
    vk: &VerifyingKey<EqAffine>,
    rows: &[Row; 3],
    mut proof: &[u8],
) -> bool {
    for (i, r) in rows.iter().enumerate() {
        #[cfg(bridge)]
        if !bridge::wire_matches(r) {
            return false;
        }
        if r[..3] != rows[0][..3]
            || r[3] != F::from(i as u64)
            || rows[..i].iter().any(|x| x[4] == r[4] || x[13] == r[13])
        {
            return false;
        }
    }
    #[cfg(bridge)]
    let cols = rows.each_ref().map(|r| r.as_slice());
    #[cfg(bridge)]
    let instances = [cols.as_slice()];
    #[cfg(not(bridge))]
    let cols = rows.each_ref().map(|r| [r.as_slice()]);
    #[cfg(not(bridge))]
    let instances = cols.each_ref().map(|c| c.as_slice());
    let mut t = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut proof);
    verify_proof(params, vk, SingleVerifier::new(params), &instances, &mut t).is_ok()
        && proof.is_empty()
}
#[cfg(target_os = "android")]
struct Peak;
#[cfg(target_os = "android")]
impl Drop for Peak {
    fn drop(&mut self) {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        eprintln!(
            "{}",
            status.lines().find(|s| s.starts_with("VmHWM:")).unwrap()
        );
    }
}
fn main() {
    #[cfg(target_os = "android")]
    let _peak = Peak;
    let mode = std::env::args().nth(1).unwrap();
    let mut buf = zeroize::Zeroizing::new(Vec::new());
    io::stdin().read_to_end(&mut buf).unwrap();
    let mut out = io::stdout().lock();
    if mode == "pub" {
        assert!(buf.len() == 32);
        for x in xy(Point::generator() * scalar(&buf)) {
            out.write_all(&x.to_repr()).unwrap()
        }
        return;
    }
    if mode == "recover" {
        assert!(buf.len() == 48 + WIDTH * 32);
        let row = from_fn(|i| field(&buf[48 + i * 32..80 + i * 32]));
        out.write_all(&recover(&buf[..32], word(&buf[32..48]), row))
            .unwrap();
        return;
    }
    // Local wallet computes the expected blinded intents BEFORE encryption.
    // The verifier gets only these digests, never the opening or a viewing scalar.
    if mode == "intent" {
        assert!(buf.len() == 40 + 3 * 192);
        for data in buf[40..].chunks_exact(192) {
            let w = |offset: usize| word(&data[offset..offset + 16]);
            let intent = hash([
                F::from(9),
                F::from(u64::from_be_bytes(buf[..8].try_into().unwrap())),
                word(&buf[8..24]),
                word(&buf[24..40]),
                field(&data[..32]),
                field(&data[32..64]),
                w(64),
                w(80),
                w(96),
                w(112),
                w(128),
                w(144),
                w(160),
                w(176),
            ]);
            out.write_all(&intent.to_repr()).unwrap()
        }
        return;
    }
    let start = Instant::now();
    let params = Params::<EqAffine>::new(K);
    #[cfg(bridge)]
    let empty = Triple(from_fn(|_| Ticket::dummy()));
    #[cfg(not(bridge))]
    let empty = Ticket::dummy();
    let vk = keygen_vk(&params, &empty).unwrap();
    if mode == "verify" {
        let (expected, buf) = buf.split_at(96);
        let rows: [Row; 3] = from_fn(|j| {
            from_fn(|i| {
                let n = (WIDTH * j + i) * 32;
                field(&buf[n..n + 32])
            })
        });
        for (row, intent) in rows.iter().zip(expected.chunks_exact(32)) {
            if row[12].to_repr() != intent {
                std::process::exit(1)
            }
        }
        let proof = &buf[3 * WIDTH * 32..];
        for _ in 0..3 {
            let t = Instant::now();
            assert!(verify(&params, &vk, &rows, proof));
            eprintln!(
                "verify_us={} elapsed_ms={}",
                t.elapsed().as_micros(),
                start.elapsed().as_millis()
            )
        }
        for i in 0..3 {
            for j in 4..WIDTH {
                let mut bad = rows;
                bad[i][j] += F::ONE;
                assert!(!verify(&params, &vk, &bad, proof))
            }
        }
        let mut bad = rows;
        bad.swap(0, 1);
        assert!(!verify(&params, &vk, &bad, proof));
        let mut bad = rows;
        for r in &mut bad {
            r[0] += F::ONE
        }
        assert!(!verify(&params, &vk, &bad, proof));
        assert!(!verify(&params, &vk, &rows, &proof[1..]));
        writeln!(out, "verified").unwrap();
        return;
    }
    assert!(mode == "prove" || mode == "misdeliver");
    assert!(buf.len() == 40 + 3 * 192);
    let pk = keygen_pk(&params, vk, &empty).unwrap();
    let mut tickets: [Ticket; 3] = from_fn(|i| {
        let data = &buf[40 + 192 * i..];
        let mut random = [0u8; 32];
        OsRng.fill_bytes(&mut random);
        Ticket {
            scope: [
                F::from(u64::from_be_bytes(buf[..8].try_into().unwrap())),
                word(&buf[8..24]),
                word(&buf[24..40]),
                F::from(i as u64),
            ],
            view: [field(&data[..32]), field(&data[32..64])],
            epoch: word(&data[64..80]),
            nk: [word(&data[80..96]), word(&data[96..112])],
            plain: from_fn(|j| word(&data[112 + 16 * j..128 + 16 * j])),
            bits: from_fn(|j| random[j / 8] >> (j % 8) & 1 == 1),
        }
    });
    let mut rows = tickets.each_ref().map(Ticket::row);
    if mode == "misdeliver" {
        // Attacker re-encrypts under a different point, recomputes tag, recovery and note,
        // but must keep the original recipient grant.
        let expected = rows[0][12];
        tickets[0].view = tickets[1].view;
        rows[0] = tickets[0].row();
        rows[0][12] = expected;
    }
    #[cfg(bridge)]
    let cols = rows.each_ref().map(|r| r.as_slice());
    #[cfg(bridge)]
    let instances = [cols.as_slice()];
    #[cfg(not(bridge))]
    let cols = rows.each_ref().map(|r| [r.as_slice()]);
    #[cfg(not(bridge))]
    let instances = cols.each_ref().map(|c| c.as_slice());
    let mut t = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
    #[cfg(bridge)]
    let tickets = [Triple(tickets)];
    let now = Instant::now();
    create_proof(&params, &pk, &tickets, &instances, OsRng, &mut t).unwrap();
    let proof = t.finalize();
    eprintln!(
        "prepare_ms={} prove_ms={} proof_bytes={}",
        now.duration_since(start).as_millis(),
        now.elapsed().as_millis(),
        proof.len()
    );
    let valid = verify(&params, pk.get_vk(), &rows, &proof);
    eprintln!("checked_us={}", now.elapsed().as_micros());
    if mode == "misdeliver" {
        assert!(!valid);
        writeln!(out, "rejected").unwrap();
        return;
    }
    assert!(valid);
    for r in rows {
        for x in r {
            out.write_all(&x.to_repr()).unwrap()
        }
    }
    out.write_all(&proof).unwrap()
}
