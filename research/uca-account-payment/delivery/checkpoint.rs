//! Fixed-cohort qualification. Public group, private slot. Never a node admission gate.
use super::*;
type Row = [Point; 5]; // R and four ciphertexts, normalized to one offset
fn bias() -> Point {
    (0..64).fold(Point::generator(), |p, _| p.double())
}
fn unpack(b: &[u8]) -> Point {
    let [x, y] = fields(b);
    point(x, y)
}
fn pack(row: &Row) -> Vec<u8> {
    row.iter().flat_map(|p| bytes(&xy(*p))).collect()
}
fn parse<const N: usize>(b: &[u8]) -> [Point; N] {
    assert_eq!(b.len(), N * 64);
    from_fn(|j| unpack(&b[64 * j..64 * j + 64]))
}
fn encrypt(keys: [Point; 4], r: Scalar, slot: usize, amount: u64, fee: u64) -> Row {
    let g = Point::generator();
    let off = bias();
    from_fn(|i| {
        if i == 0 {
            g * r
        } else {
            let v = if i == 4 {
                fee
            } else if i == slot + 1 {
                amount
            } else {
                0
            };
            keys[i - 1] * r + off + g * Scalar::from(v)
        }
    })
}
fn join(a: Row, b: Row, off: Point) -> Row {
    from_fn(|i| {
        if i == 0 {
            a[i] + b[i]
        } else {
            a[i] + b[i] - off
        }
    })
}
#[derive(Clone)]
struct Pay {
    state: [F; 7],
    path: Path<DEPTH>,
    keys: [Point; 4],
    checkpoint: Row,
    view: [bool; 253],
    fresh: [bool; 253],
    payer: usize,
    to: usize,
    income: u64,
    amount: u64,
    fee: u64,
}
fn flags(i: usize) -> [bool; 2] {
    assert!(i < 3);
    [i == 1, i == 2]
}
type Pair = [V; 2];
fn swap(h: &mut Chip, q: Selector, a: Pair, b: Pair, d: V) -> [Pair; 2] {
    let pairs: [[V; 2]; 2] = from_fn(|j| {
        q.enable(h.r, h.n).unwrap();
        h.copy(0, a[j]);
        h.copy(1, b[j]);
        h.copy(2, d);
        let t = d.0 * (b[j].0 - a[j].0);
        let pair = [h.put(3, a[j].0 + t), h.put(4, b[j].0 - t)];
        h.n += 1;
        pair
    });
    from_fn(|j| [pairs[0][j], pairs[1][j]])
}
fn pick(h: &mut Chip, q: Selector, a: &[Pair], d: [V; 2]) -> Pair {
    let p = swap(h, q, a[0], a[1], d[0])[0];
    swap(h, q, p, a[2], d[1])[0]
}
fn plus(h: &mut Chip, [x, y]: Pair, [u, v]: Pair, one: V) -> Pair {
    h.enable(4);
    h.copy(0, x);
    h.copy(1, y);
    let inv = (u.0 - x.0).invert().unwrap_or(F::ZERO);
    let l = (v.0 - y.0) * inv;
    h.put(2, l);
    h.copy(3, u);
    h.copy(4, v);
    h.copy(5, one);
    h.put(6, inv);
    h.n += 1;
    let z = l.square() - x.0 - u.0;
    let p = [h.put(0, z), h.put(1, l * (x.0 - z) - y.0)];
    h.n += 1;
    p
}
fn encoded(h: &mut Chip, g: Pair, value: u64) -> (Pair, V) {
    let mut cells = vec![];
    let bits: [bool; 64] = from_fn(|j| value >> (63 - j) & 1 == 1);

    let p = h.mul(g, &bits, &mut cells);
    let mut acc = h.k(F::ZERO);
    for bit in cells {
        acc = h.add(acc, acc);
        acc = h.add(acc, bit)
    }
    h.range(acc, 64);
    (p, acc)
}
impl Circuit<F> for Pay {
    type Config = (Config, Selector);
    type FloorPlanner = SimpleFloorPlanner;
    fn configure(m: &mut ConstraintSystem<F>) -> Self::Config {
        Account::configure(m)
    }
    fn without_witnesses(&self) -> Self {
        Self::empty()
    }
    fn synthesize(&self, (cfg, q): Self::Config, mut l: impl Layouter<F>) -> Result<(), Error> {
        let cells = l.assign_region(
            || "one debit against cumulative income",
            |mut r| {
                let mut h = Chip {
                    r: &mut r,
                    c: &cfg,
                    n: 0,
                };
                let state = self.state.map(|v| h.load(v));
                let [d, s, grant_cell, c, u, v, i] = state;
                h.nonzero(s);
                h.range(c, 128);
                h.range(u, 128);
                h.range(v, 64);
                let zero = h.k(F::ZERO);
                h.r.constrain_equal(i.1, zero.1)?;
                let one = h.k(F::ONE);
                let nv = h.add(v, one);
                h.range(nv, 64);
                let old = h.hash(200, &state);
                let parent = self.path.constrain(&mut h, q, 210, old);
                let serial = h.hash(204, &[d, s, v]);
                let g = xy(Point::generator()).map(|x| h.k(x));
                let off = xy(bias()).map(|x| h.k(x));
                let keys = self.keys.map(|p| xy(p).map(|x| h.load(x)));
                let prior = self.checkpoint.map(|p| xy(p).map(|x| h.load(x)));
                let sel = flags(self.payer).map(|b| h.load(F::from(b as u64)));
                let pk = pick(&mut h, q, &keys, sel);
                let ciphertext = pick(&mut h, q, &prior[1..], sel);
                let mut bits = vec![];
                let vk = h.mul(g, &self.view, &mut bits);
                for j in 0..2 {
                    h.r.constrain_equal(vk[j].1, pk[j].1)?
                }
                let binding = h.hash(101, &vk);
                h.r.constrain_equal(binding.1, grant_cell.1)?;
                let shared = h.mul(prior[0], &self.view, &mut bits);
                let (code, income) = encoded(&mut h, g, self.income);
                let expected = plus(&mut h, shared, code, one);
                for j in 0..2 {
                    h.r.constrain_equal(expected[j].1, ciphertext[j].1)?
                }
                let (pay, amount) = encoded(&mut h, g, self.amount);
                let (tax, fee) = encoded(&mut h, g, self.fee);
                h.nonzero(amount);
                let mut ratio = fee;
                for j in (0..9).rev() {
                    ratio = h.add(ratio, ratio);
                    if (1000 >> j) & 1 == 1 {
                        ratio = h.add(ratio, fee)
                    }
                }
                h.r.constrain_equal(ratio.1, amount.1)?;
                let cost = h.add(amount, fee);
                let used = h.add(u, cost);
                h.range(used, 128);
                let cap = h.add(c, income);
                h.range(cap, 128);
                let left = h.load(cap.0 - used.0);
                h.range(left, 128);
                let total = h.add(left, used);
                h.r.constrain_equal(total.1, cap.1)?;
                let after = h.hash(200, &[d, s, grant_cell, c, used, nv, i]);
                let dest = flags(self.to).map(|b| h.load(F::from(b as u64)));
                let [tmp, p2] = swap(&mut h, q, pay, off, dest[1]);
                let [p0, p1] = swap(&mut h, q, tmp, off, dest[0]);
                let mut fresh = vec![];
                let ep = h.mul(g, &self.fresh, &mut fresh);
                let mut out = vec![d, parent, serial, after];
                out.extend(keys.into_iter().flatten());
                out.extend(prior.into_iter().flatten());
                out.extend(ep);
                for (key, value) in keys.into_iter().zip([p0, p1, p2, tax]) {
                    let mask = h.mul(key, &self.fresh, &mut fresh);
                    out.extend(plus(&mut h, mask, value, one))
                }
                Ok(out)
            },
        )?;
        for (j, v) in cells.into_iter().enumerate() {
            l.constrain_instance(v.1, cfg.i, j)?
        }
        Ok(())
    }
}
impl Pay {
    fn empty() -> Self {
        let p = Point::generator();
        Self {
            state: [F::ONE; 7],
            path: Path {
                index: 0,
                peers: [F::ONE; 4],
            },
            keys: [p; 4],
            checkpoint: [p; 5],
            view: [false; 253],
            fresh: [false; 253],
            payer: 0,
            to: 0,
            income: 0,
            amount: 0,
            fee: 0,
        }
    }
    fn read(b: &[u8]) -> Self {
        assert_eq!(b.len(), 987);
        let mut seed = [0; 32];
        OsRng.fill_bytes(&mut seed);
        Self {
            state: fields(&b[..224]),
            path: Path {
                peers: fields(&b[224..352]),
                index: b[984] as usize,
            },
            keys: parse(&b[352..608]),
            checkpoint: parse(&b[608..928]),
            view: view_bits(&b[928..960]),
            income: num(&b[960..968]),
            amount: num(&b[968..976]),
            fee: num(&b[976..984]),
            payer: b[985] as usize,
            to: b[986] as usize,
            fresh: from_fn(|j| seed[j / 8] >> (j % 8) & 1 == 1),
        }
    }
    fn public(&self) -> Vec<F> {
        let [d, s, g, c, u, v, i] = self.state;
        let mut out = vec![
            d,
            self.path.compute(210, leaf(self.state)),
            hash([F::from(204), d, s, v]),
            leaf([
                d,
                s,
                g,
                c,
                u + F::from(self.amount) + F::from(self.fee),
                v + F::ONE,
                i,
            ]),
        ];
        out.extend(
            self.keys
                .into_iter()
                .chain(self.checkpoint)
                .chain(encrypt(
                    self.keys,
                    factor(&self.fresh),
                    self.to,
                    self.amount,
                    self.fee,
                ))
                .flat_map(xy),
        );
        out
    }
}
fn num(b: &[u8]) -> u64 {
    u64::from_le_bytes(b.try_into().unwrap())
}
fn recover(b: &[u8]) -> u64 {
    let g = Point::generator();
    let off = bias();
    let sk = factor(&view_bits(&b[..32]));
    let target = unpack(&b[96..160]) - unpack(&b[32..96]) * sk - off;
    // Restricted fixture denominations only. Unknown totals must fail, never default to zero.
    for v in [
        0u64,
        100000000,
        500000000,
        1000000000,
        100000000000000,
        100000000000,
        1000000,
        1500000,
        1600000,
        2000000,
        100100000,
    ] {
        if target == g * Scalar::from(v) {
            return v;
        }
    }
    std::process::exit(1)
}
pub(super) fn run(mode: &str, b: &[u8]) -> Vec<u8> {
    let off = bias();
    match mode {
        "init" => return pack(&encrypt(parse(b), Scalar::random(OsRng), 0, 0, 0)),
        "add" => return pack(&join(parse(&b[..320]), parse(&b[320..]), off)),
        "recover" => {
            assert_eq!(b.len(), 160);
            return recover(b).to_le_bytes().to_vec();
        }
        "bulk" => {
            let keys = parse(&b[..256]);
            let n = num(&b[256..]) as usize;
            assert!(n > 0);
            let start = Instant::now();
            let mut rows = vec![[Point::identity(); 5]; n];
            halo2_proofs::arithmetic::parallelize(&mut rows, |slice, _| {
                for r in slice {
                    *r = encrypt(keys, Scalar::random(OsRng), 1, 1000000000, 1000000)
                }
            });
            let now = Instant::now();
            let mut size = n;
            while size > 1 {
                let half = size.div_ceil(2);
                let (a, b) = rows[..size].split_at_mut(half);
                halo2_proofs::arithmetic::parallelize(&mut a[..b.len()], |chunk, start| {
                    for (v, x) in chunk.iter_mut().zip(&b[start..]) {
                        *v = join(*v, *x, off)
                    }
                });
                size = half
            }
            eprintln!(
                "encrypted={} gen_ms={} reduction_us={}",
                n,
                now.duration_since(start).as_millis(),
                now.elapsed().as_micros()
            );
            return pack(&rows[0]);
        }
        _ => (),
    }
    let start = Instant::now();
    use group::GroupEncoding;
    const PARAM_BYTES: usize = 4 + (2 * 8192 + 2) * 32;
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
        Params::<EqAffine>::new(13)
    };
    let vk_start = Instant::now();
    let mut generated = Vec::new();
    let mut offset = PARAM_BYTES;
    let vk = if cached || mode == "bundle" {
        // Only fixed and permutation columns of the empty circuit enter this callback.
        keygen_vk_with_msm(&params, &Pay::empty(), |scalars, bases| {
            let mut digest = Sha256::new()
                .chain_update(b"NOV/Pay/k13/v1")
                .chain_update((scalars.len() as u64).to_le_bytes());
            for x in scalars {
                digest.update(x.to_repr());
            }
            let key = digest.finalize();
            if cached {
                assert_eq!(key[..], pack[offset..offset + 32]);
                let raw: [u8; 32] = pack[offset + 32..offset + 64].try_into().unwrap();
                offset += 64;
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
        assert_eq!(offset, pack.len());
    }
    let pk_start = Instant::now();
    let verify = |vk: &VerifyingKey<EqAffine>, s: &[F], mut data: &[u8]| {
        let mut tx = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut data);
        verify_proof(&params, vk, SingleVerifier::new(&params), &[&[s]], &mut tx).is_ok()
            && data.is_empty()
    };
    if mode == "verify" {
        let now = Instant::now();
        let s = fields::<32>(&b[..1024]);
        if !verify(&vk, &s, &b[1024..]) {
            std::process::exit(1)
        }
        eprintln!("verify_us={}", now.elapsed().as_micros());
        return b"ok".to_vec();
    }
    assert!(mode == "prove" || mode == "reject" || cached);
    let pk = keygen_pk(&params, vk, &Pay::empty()).unwrap();
    let ready = Instant::now();
    eprintln!(
        "params_us={} vk_us={} pk_us={} ready_us={}",
        vk_start.duration_since(start).as_micros(),
        pk_start.duration_since(vk_start).as_micros(),
        ready.duration_since(pk_start).as_micros(),
        ready.duration_since(start).as_micros()
    );
    let mut frames = Vec::new();
    for iteration in 0..if mode == "warm" { 2 } else { 1 } {
        let now = Instant::now();
        let mut a = Pay::read(&b[..987]);
        if mode == "prove" || cached {
            // Qualification trust input: pinned by the independent replay, not a finality certificate.
            assert_eq!(b.len(), 1051);
            let root = a.path.compute(210, leaf(a.state));
            let expected = Sha256::new()
                .chain_update(b"NOV/checkpoint/test/1")
                .chain_update(a.state[0].to_repr())
                .chain_update(root.to_repr())
                .chain_update(&b[352..928])
                .chain_update(&b[987..1019])
                .finalize();
            assert_eq!(&expected[..], &b[1019..]);
            assert_eq!(a.income, 0);
            let j = 672 + 64 * a.payer;
            let mut input = zeroize::Zeroizing::new([0u8; 160]);
            input[..32].copy_from_slice(&b[928..960]);
            input[32..96].copy_from_slice(&b[608..672]);
            input[96..].copy_from_slice(&b[j..j + 64]);
            a.income = recover(&input[..]);
            eprintln!("pin_recovery_us={}", now.elapsed().as_micros());
        }
        let s = a.public();
        let mut tx = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
        create_proof(&params, &pk, &[a], &[&[&s]], OsRng, &mut tx).unwrap();
        let proof = tx.finalize();
        eprintln!(
            "prep_ms={} prove_us={} proof_bytes={}",
            if iteration == 0 {
                ready.duration_since(start).as_millis()
            } else {
                0
            },
            now.elapsed().as_micros(),
            proof.len()
        );
        let elapsed = now.elapsed();
        let check = Instant::now();
        let valid = verify(pk.get_vk(), &s, &proof);
        eprintln!(
            "iteration={} self_verify_us={} setup_plus_prove_us={}",
            iteration,
            check.elapsed().as_micros(),
            if iteration == 0 {
                (now.duration_since(start) + elapsed).as_micros()
            } else {
                elapsed.as_micros()
            }
        );
        assert_eq!(valid, mode != "reject");
        if !valid {
            return vec![];
        }
        frames.extend(bytes(&s));
        frames.extend(proof);
    }
    frames
}
const BUNDLE_SHA256: [u8; 32] = [
    128, 176, 44, 69, 187, 105, 108, 156, 54, 51, 229, 77, 41, 245, 146, 168, 247, 34, 109, 25,
    112, 90, 162, 195, 108, 213, 215, 35, 203, 125, 37, 94,
];
