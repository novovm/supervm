// Continuous payment qualification, not a consensus suite.
// Debit and credit reconciliation use the SAME account serial namespace.
use super::*;
#[path = "checkpoint.rs"]
mod checkpoint;
#[path = "linked.rs"]
mod linked;
const DEPTH: usize = 4;
const DIRECTORY: usize = 2;
type Statement = [F; 12];

#[derive(Clone, Copy)]
struct Path<const D: usize> {
    index: usize,
    peers: [F; D],
}
impl<const D: usize> Path<D> {
    fn compute(self, base: u64, mut x: F) -> F {
        for (i, p) in self.peers.into_iter().enumerate() {
            x = root(base + i as u64, x, p, (self.index >> i) & 1 == 1);
        }
        x
    }
    fn constrain(self, h: &mut Chip, q: Selector, base: u64, mut x: V) -> V {
        for (i, p) in self.peers.into_iter().enumerate() {
            x = h.member(q, base + i as u64, x, p, (self.index >> i) & 1 == 1)
        }
        x
    }
}
#[derive(Clone)]
struct Step<const FOLD: bool> {
    // scope, spend secret, receiving grant, funded capacity, spent, version, next income index
    state: [F; 7],
    path: Path<DEPTH>,
    directory: Path<DIRECTORY>,
    // debit: amount, fee, payee x/y, vault x/y; fold: serial, R x/y, ciphertext, tag, unused
    data: [F; 6],
    bits: [bool; 253],
}
fn leaf([d, s, g, c, u, v, i]: [F; 7]) -> F {
    hash([F::from(200), d, s, g, c, u, v, i])
}
fn view_bits(seed: &[u8]) -> [bool; 253] {
    let b = Sha256::new()
        .chain_update(b"NOV/account/cycle/view/test")
        .chain_update(seed)
        .finalize();
    from_fn(|i| b[i / 8] >> (i % 8) & 1 == 1)
}
fn factor(bits: &[bool]) -> Scalar {
    bits.iter()
        .fold(Scalar::ONE, |n, &b| n.double() + Scalar::from(b as u64))
}
fn read_credit(slot: usize, d: F, sk: Scalar, [serial, x, y, c, t]: [F; 5]) -> F {
    let key = pad_account(slot, d, serial, [x, y], xy(point(x, y) * sk));
    if mac(slot, key, c) == t {
        c - hash([F::from(130), key])
    } else {
        F::ZERO
    }
}
impl<const FOLD: bool> Step<FOLD> {
    fn empty() -> Self {
        let [x, y] = xy(Point::generator());
        Self {
            state: [F::ONE; 7],
            path: Path {
                index: 0,
                peers: [F::ZERO; DEPTH],
            },
            directory: Path {
                index: 0,
                peers: [F::ZERO; DIRECTORY],
            },
            data: [F::ONE, x, y, x, y, y],
            bits: [false; 253],
        }
    }
    fn public(&self) -> Statement {
        let [d, s, g, c, u, v, i] = self.state;
        let mut a = [F::ZERO; 12];
        a[0] = d;
        a[1] = self.path.compute(210, leaf(self.state));
        a[4] = hash([F::from(204), d, s, v]);
        let sk = factor(&self.bits);
        if FOLD {
            let event: [F; 5] = self.data[..5].try_into().unwrap();
            a[2] = i;
            a[3] = event[0];
            a[6..10].copy_from_slice(&event[1..]);
            let inc = read_credit(0, d, sk, event);
            a[5] = leaf([d, s, g, c + inc, u, v + F::ONE, i + F::ONE]);
        } else {
            let [amount, fee, x, y, z, w] = self.data;
            a[2] = self.directory.compute(220, grant([x, y]));
            a[3] = grant([z, w]);
            a[5] = leaf([d, s, g, c, u + amount + fee, v + F::ONE, i]);
            let r = xy(Point::generator() * sk);
            a[6..8].copy_from_slice(&r);
            for (j, [px, py]) in [[x, y], [z, w]].into_iter().enumerate() {
                let k = pad_account(j, d, a[4], r, xy(point(px, py) * sk));
                let enc = hash([F::from(130), k]) + self.data[j];
                a[8 + 2 * j] = enc;
                a[9 + 2 * j] = mac(j, k, enc);
            }
        }
        a
    }
}
impl<const FOLD: bool> Circuit<F> for Step<FOLD> {
    type Config = (Config, Selector, Selector);
    type FloorPlanner = SimpleFloorPlanner;
    fn without_witnesses(&self) -> Self {
        Self::empty()
    }
    fn configure(m: &mut ConstraintSystem<F>) -> Self::Config {
        let (cfg, q) = Account::configure(m);
        let match_q = m.selector();
        m.create_gate("exact authenticated credit or zero", |m| {
            let [tag, expected, inv, yes, enc, mask, credit]: [E; 7] =
                from_fn(|j| m.query_advice(cfg.a[j], Rotation::cur()));
            let diff = tag - expected;
            let sel = m.query_selector(match_q);
            [
                diff.clone() * yes.clone(),
                diff * inv + yes.clone() - E::Constant(F::ONE),
                credit - yes * (enc - mask),
            ]
            .map(|x| sel.clone() * x)
        });
        (cfg, q, match_q)
    }
    fn synthesize(
        &self,
        (cfg, q, match_q): Self::Config,
        mut l: impl Layouter<F>,
    ) -> Result<(), Error> {
        let cells = l.assign_region(
            || "private account transition",
            |mut r| {
                let mut h = Chip {
                    r: &mut r,
                    c: &cfg,
                    n: 0,
                };
                let state = self.state.map(|x| h.load(x));
                let [d, s, g, c, u, v, i] = state;
                h.nonzero(s);
                h.range(c, 128);
                h.range(u, 128);
                h.range(v, 64);
                h.range(i, 64);
                let one = h.k(F::ONE);
                let nv = h.add(v, one);
                h.range(nv, 64);
                let old = h.hash(200, &state);
                let parent = self.path.constrain(&mut h, q, 210, old);
                let serial = h.hash(204, &[d, s, v]);
                let generator = xy(Point::generator()).map(|x| h.k(x));
                let mut shared = vec![];
                let base = h.mul(generator, &self.bits, &mut shared);
                if FOLD {
                    let derived = h.hash(101, &base);
                    h.r.constrain_equal(derived.1, g.1)?;
                    let [origin, x, y, enc, tag, _] = self.data.map(|x| h.load(x));
                    let [dx, dy] = h.mul([x, y], &self.bits, &mut shared);
                    let k = h.hash(110, &[d, origin, x, y, dx, dy]);
                    let expected = h.hash(120, &[k, enc]);
                    let mask = h.hash(130, &[k]);
                    let diff = tag.0 - expected.0;
                    let yes = F::from(u64::from(bool::from(diff.is_zero())));
                    match_q.enable(h.r, h.n)?;
                    h.copy(0, tag);
                    h.copy(1, expected);
                    h.put(2, diff.invert().unwrap_or(F::ZERO));
                    h.put(3, yes);
                    h.copy(4, enc);
                    h.copy(5, mask);
                    let inc = h.put(6, yes * (enc.0 - mask.0));
                    h.n += 1;
                    h.range(inc, 128);
                    let cap = h.add(c, inc);
                    h.range(cap, 128);
                    let ni = h.add(i, one);
                    h.range(ni, 64);
                    let after = h.hash(200, &[d, s, g, cap, u, nv, ni]);
                    let zero = h.k(F::ZERO);
                    Ok([
                        d, parent, i, origin, serial, after, x, y, enc, tag, zero, zero,
                    ])
                } else {
                    let [amount, fee, x, y, z, w] = self.data.map(|x| h.load(x));
                    h.range(amount, 128);
                    h.range(fee, 128);
                    h.nonzero(amount);
                    let mut ratio = fee;
                    for j in (0..9).rev() {
                        ratio = h.add(ratio, ratio);
                        if (1000 >> j) & 1 == 1 {
                            ratio = h.add(ratio, fee)
                        }
                    }
                    h.r.constrain_equal(ratio.1, amount.1)?;
                    let total = h.add(amount, fee);
                    let used = h.add(u, total);
                    let left = h.load(c.0 - used.0);
                    h.range(left, 128);
                    let sum = h.add(left, used);
                    h.r.constrain_equal(sum.1, c.1)?;
                    let after = h.hash(200, &[d, s, g, c, used, nv, i]);
                    let payee = h.hash(101, &[x, y]);
                    let directory = self.directory.constrain(&mut h, q, 220, payee);
                    let treasury = h.hash(101, &[z, w]);
                    let [rx, ry] = base;
                    let mut credit = |j: u64, p: [V; 2], amount: V| {
                        let [dx, dy] = h.mul(p, &self.bits, &mut shared);
                        let k = h.hash(110 + j, &[d, serial, rx, ry, dx, dy]);
                        let mask = h.hash(130, &[k]);
                        let enc = h.add(mask, amount);
                        let tag = h.hash(120 + j, &[k, enc]);
                        [enc, tag]
                    };
                    let [a, b] = credit(0, [x, y], amount);
                    let [f, t] = credit(1, [z, w], fee);
                    Ok([
                        d, parent, directory, treasury, serial, after, rx, ry, a, b, f, t,
                    ])
                }
            },
        )?;
        for (j, v) in cells.into_iter().enumerate() {
            l.constrain_instance(v.1, cfg.i, j)?
        }
        Ok(())
    }
}
fn bytes(v: &[F]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_repr()).collect()
}
fn fields<const L: usize>(b: &[u8]) -> [F; L] {
    assert_eq!(b.len(), L * 32);
    from_fn(|i| field(&b[i * 32..i * 32 + 32]))
}
fn proof<const FOLD: bool>(mode: &str, b: &[u8]) -> Vec<u8> {
    let start = Instant::now();
    let params = Params::<EqAffine>::new(if FOLD { 12 } else { 13 });
    let vk = keygen_vk(&params, &Step::<FOLD>::empty()).unwrap();
    let verify = |vk: &VerifyingKey<EqAffine>, s: &Statement, mut data: &[u8]| {
        let mut tx = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut data);
        verify_proof(&params, vk, SingleVerifier::new(&params), &[&[s]], &mut tx).is_ok()
            && data.is_empty()
    };
    if mode == "verify" {
        let now = Instant::now();
        let s = fields(&b[..384]);
        if !verify(&vk, &s, &b[384..]) {
            std::process::exit(1)
        }
        eprintln!("verify_us={}", now.elapsed().as_micros());
        return b"ok".to_vec();
    }
    assert!(mode == "prove" || mode == "reject");
    let pk = keygen_pk(&params, vk, &Step::<FOLD>::empty()).unwrap();
    let now = Instant::now();
    assert!(b.len() == 642);
    let mut random = [0u8; 32];
    OsRng.fill_bytes(&mut random);
    let a = Step::<FOLD> {
        state: fields(&b[..224]),
        path: Path {
            index: b[640] as usize,
            peers: fields(&b[224..352]),
        },
        directory: Path {
            index: b[641] as usize,
            peers: fields(&b[352..416]),
        },
        data: fields(&b[416..608]),
        bits: if FOLD {
            view_bits(&b[608..640])
        } else {
            from_fn(|j| random[j / 8] >> (j % 8) & 1 == 1)
        },
    };
    let s = a.public();
    let mut tx = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
    create_proof(&params, &pk, &[a], &[&[&s]], OsRng, &mut tx).unwrap();
    let proof = tx.finalize();
    eprintln!(
        "fold={FOLD} prep_ms={} prove_us={} proof_bytes={}",
        now.duration_since(start).as_millis(),
        now.elapsed().as_micros(),
        proof.len()
    );
    let valid = verify(pk.get_vk(), &s, &proof);
    if mode == "reject" {
        assert!(!valid);
        return b"rejected".to_vec();
    }
    assert!(valid);
    [bytes(&s), proof].concat()
}
pub(super) fn run() {
    #[cfg(target_os = "android")]
    let _peak = Peak;
    let args = std::env::args().collect::<Vec<_>>();
    let mut b = zeroize::Zeroizing::new(Vec::new());
    io::stdin().read_to_end(&mut b).unwrap();
    let out = match args[1].as_str() {
        #[cfg(hidden_debit)]
        "refresh" => linked::refresh(&b),
        #[cfg(private_append)]
        "append" => linked::append::run(&args[2], &b),
        "directory" => linked::directory(&b),
        "leaf" => bytes(&[leaf(fields(&b))]),
        "view" => {
            assert!(b.len() == 32);
            let v = xy(Point::generator() * factor(&view_bits(&b)));
            bytes(&[v[0], v[1], grant(v)])
        }
        "tree" => {
            let mut layer: Vec<F> = b.chunks(32).map(field).collect();
            let base = match layer.len() {
                16 => 210,
                4 => 220,
                _ => panic!("shape"),
            };
            let mut result = Vec::new();
            let mut level = 0;
            while layer.len() > 1 {
                result.extend(bytes(&layer));
                layer = layer
                    .chunks_exact(2)
                    .map(|p| root(base + level, p[0], p[1], false))
                    .collect();
                level += 1
            }
            result.extend(bytes(&layer));
            result
        }
        "scan" => {
            let sk = factor(&view_bits(&b[..32]));
            let mut totals = [0u128; 2];
            let mut seen = std::collections::HashSet::new();
            let mut scope = None;
            for record in b[32..].chunks(384) {
                let s: Statement = fields(record);
                assert!(seen.insert(s[4].to_repr()));
                assert!(*scope.get_or_insert(s[0]) == s[0]);
                for j in 0..2 {
                    let credit =
                        read_credit(j, s[0], sk, [s[4], s[6], s[7], s[8 + 2 * j], s[9 + 2 * j]]);
                    totals[j] = totals[j]
                        .checked_add(u128::from_be_bytes(be(credit)))
                        .unwrap()
                }
            }
            totals.map(u128::to_be_bytes).concat()
        }
        "linked" => linked::run(&args[2], &b),
        "checkpoint" => checkpoint::run(&args[2], &b),
        "pay" => proof::<false>(&args[2], &b),
        "merge" => proof::<true>(&args[2], &b),
        _ => panic!("mode"),
    };
    io::stdout().write_all(&out).unwrap()
}
