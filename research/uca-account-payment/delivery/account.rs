// Account transition qualification only. No note input, note selection or change.
// The small two-leaf directories are local public anchors, not UCA finality.
const N: usize = 12;
type Statement = [F; N];
#[derive(Clone)]
struct Account {
    scope: F,
    secret: F,
    limit: F,
    spent: F,
    version: F,
    amount: F,
    fee: F,
    payer_peer: F,
    payee_peer: F,
    payer_right: bool,
    payee_right: bool,
    keys: [[F; 2]; 2],
    bits: [bool; 253],
}
fn account_hash(scope: F, secret: F, limit: F, spent: F, version: F) -> F {
    hash([F::from(100), scope, secret, limit, spent, version])
}
fn grant(key: [F; 2]) -> F {
    hash([F::from(101), key[0], key[1]])
}
fn root(domain: u64, leaf: F, peer: F, right: bool) -> F {
    let [l, r] = if right { [peer, leaf] } else { [leaf, peer] };
    hash([F::from(domain), l, r])
}
fn pad_account(slot: usize, scope: F, serial: F, r: [F; 2], dh: [F; 2]) -> F {
    hash([
        F::from(110 + slot as u64),
        scope,
        serial,
        r[0],
        r[1],
        dh[0],
        dh[1],
    ])
}
fn mac(slot: usize, key: F, c: F) -> F {
    hash([F::from(120 + slot as u64), key, c])
}
impl Account {
    fn empty() -> Self {
        Self {
            scope: F::ONE,
            secret: F::ONE,
            limit: F::from(2000),
            spent: F::ZERO,
            version: F::ZERO,
            amount: F::from(1000),
            fee: F::ONE,
            payer_peer: F::ONE,
            payee_peer: F::ONE,
            payer_right: false,
            payee_right: false,
            keys: [xy(Point::generator()); 2],
            bits: [false; 253],
        }
    }
    fn statement(&self) -> Statement {
        let scalar = self
            .bits
            .iter()
            .fold(Scalar::ONE, |a, &b| a.double() + Scalar::from(b as u64));
        let r = xy(Point::generator() * scalar);
        let old = account_hash(
            self.scope,
            self.secret,
            self.limit,
            self.spent,
            self.version,
        );
        let next = account_hash(
            self.scope,
            self.secret,
            self.limit,
            self.spent + self.amount + self.fee,
            self.version + F::ONE,
        );
        let serial = hash([F::from(104), self.scope, self.secret, self.version]);
        let mut s = [
            self.scope,
            root(102, old, self.payer_peer, self.payer_right),
            root(103, grant(self.keys[0]), self.payee_peer, self.payee_right),
            grant(self.keys[1]),
            serial,
            next,
            r[0],
            r[1],
            F::ZERO,
            F::ZERO,
            F::ZERO,
            F::ZERO,
        ];
        for (j, [x, y]) in self.keys.iter().copied().enumerate() {
            let k = pad_account(j, self.scope, serial, r, xy(point(x, y) * scalar));
            let c = hash([F::from(130), k]) + [self.amount, self.fee][j];
            s[8 + 2 * j] = c;
            s[9 + 2 * j] = mac(j, k, c);
        }
        s
    }
}
impl Chip<'_, '_> {
    fn member(&mut self, q: Selector, domain: u64, leaf: V, sibling: F, right: bool) -> V {
        q.enable(self.r, self.n).unwrap();
        self.copy(0, leaf);
        self.put(1, sibling);
        let b = F::from(right as u64);
        self.put(2, b);
        let delta = b * (sibling - leaf.0);
        let left = self.put(3, leaf.0 + delta);
        let right = self.put(4, sibling - delta);
        self.n += 1;
        self.hash(domain, &[left, right])
    }
}
impl Circuit<F> for Account {
    type Config = (Config, Selector);
    type FloorPlanner = SimpleFloorPlanner;
    fn without_witnesses(&self) -> Self {
        Self::empty()
    }
    fn configure(m: &mut ConstraintSystem<F>) -> Self::Config {
        let cfg = gates(m);
        let q = m.selector();
        m.create_gate("private directory direction", |m| {
            let [a, b, d, l, r]: [E; 5] = from_fn(|i| m.query_advice(cfg.a[i], Rotation::cur()));
            let t = d.clone() * (b.clone() - a.clone());
            let sel = m.query_selector(q);
            [
                d.clone() * (d - E::Constant(F::ONE)),
                l - a - t.clone(),
                r - b + t,
            ]
            .map(|x| sel.clone() * x)
        });
        (cfg, q)
    }
    fn synthesize(&self, (cfg, q): Self::Config, mut l: impl Layouter<F>) -> Result<(), Error> {
        let public = l.assign_region(
            || "debit counter and two credits",
            |mut reg| {
                let mut h = Chip {
                    r: &mut reg,
                    c: &cfg,
                    n: 0,
                };
                let [scope, sk, cap, used, ver, amount, fee] = [
                    self.scope,
                    self.secret,
                    self.limit,
                    self.spent,
                    self.version,
                    self.amount,
                    self.fee,
                ]
                .map(|v| h.load(v));
                h.nonzero(sk);
                h.nonzero(amount);
                for v in [cap, used, amount, fee] {
                    h.range(v, 128)
                }
                h.range(ver, 64);
                let one = h.k(F::ONE);
                let nv = h.add(ver, one);
                h.range(nv, 64);
                // Exact-divisibility sample only. No approximation or field wrap.
                let mut x = fee;
                for j in (0..9).rev() {
                    x = h.add(x, x);
                    if (1000 >> j) & 1 == 1 {
                        x = h.add(x, fee)
                    }
                }
                h.r.constrain_equal(x.1, amount.1)?;
                let total = h.add(amount, fee);
                let next = h.add(used, total);
                let available = h.load(cap.0 - next.0);
                h.range(available, 128);
                let sum = h.add(next, available);
                h.r.constrain_equal(sum.1, cap.1)?;
                let old = h.hash(100, &[scope, sk, cap, used, ver]);
                let parent = h.member(q, 102, old, self.payer_peer, self.payer_right);
                let after = h.hash(100, &[scope, sk, cap, next, nv]);
                let serial = h.hash(104, &[scope, sk, ver]);
                let g = xy(Point::generator()).map(|x| h.k(x));
                let mut shared = Vec::new();
                let [rx, ry] = h.mul(g, &self.bits, &mut shared);
                let mut credit = |j: usize, value: V| {
                    let v = self.keys[j].map(|x| h.load(x));
                    let grant = h.hash(101, &v);
                    let pin = if j == 0 {
                        h.member(q, 103, grant, self.payee_peer, self.payee_right)
                    } else {
                        grant
                    };
                    let [dx, dy] = h.mul(v, &self.bits, &mut shared);
                    let key = h.hash(110 + j as u64, &[scope, serial, rx, ry, dx, dy]);
                    let mask = h.hash(130, &[key]);
                    let c = h.add(mask, value);
                    let tag = h.hash(120 + j as u64, &[key, c]);
                    [pin, c, tag]
                };
                let [users, c, t] = credit(0, amount);
                let [treasury, f, ft] = credit(1, fee);
                Ok([
                    scope, parent, users, treasury, serial, after, rx, ry, c, t, f, ft,
                ])
            },
        )?;
        for (j, v) in public.iter().enumerate() {
            l.constrain_instance(v.1, cfg.i, j)?
        }
        Ok(())
    }
}
fn decode(b: &[u8]) -> Statement {
    from_fn(|i| field(&b[i * 32..i * 32 + 32]))
}
fn main() {
    #[cfg(target_os = "android")]
    let _peak = Peak;
    let mode = std::env::args().nth(1).unwrap();
    let mut buf = zeroize::Zeroizing::new(Vec::new());
    io::stdin().read_to_end(&mut buf).unwrap();
    let mut out = io::stdout().lock();
    let emit = |o: &mut dyn Write, x: F| o.write_all(&x.to_repr()).unwrap();
    if mode == "view" {
        assert!(buf.len() == 32);
        let v = xy(Point::generator() * scalar(&buf));
        for x in v {
            emit(&mut out, x)
        }
        emit(&mut out, grant(v));
        return;
    }
    if mode == "payer" {
        assert!(buf.len() == 160);
        let w = |i: usize| field(&buf[i * 32..i * 32 + 32]);
        emit(&mut out, account_hash(w(0), w(1), w(2), w(3), w(4)));
        return;
    }
    if mode == "anchors" {
        assert!(buf.len() == 192);
        let w = |i: usize| field(&buf[i * 32..i * 32 + 32]);
        for x in [
            w(0),
            root(102, w(1), w(2), false),
            root(103, w(3), w(4), false),
            w(5),
        ] {
            emit(&mut out, x)
        }
        return;
    }
    // Scan only after confirmation. No notification, spend credential or sender input.
    if mode == "scan" {
        assert!(buf.len() >= 32 && (buf.len() - 32) % (N * 32) == 0);
        let sk = scalar(&buf[..32]);
        let mut balance = 0u128;
        let mut seen = std::collections::HashSet::new();
        for record in buf[32..].chunks_exact(32 * N) {
            let s = decode(record);
            assert!(seen.insert(s[4].to_repr()));
            let r = [s[6], s[7]];
            let dh = xy(point(r[0], r[1]) * sk);
            for j in 0..2 {
                let k = pad_account(j, s[0], s[4], r, dh);
                let c = s[8 + 2 * j];
                if s[9 + 2 * j] == mac(j, k, c) {
                    balance = balance
                        .checked_add(u128::from_be_bytes(be(c - hash([F::from(130), k]))))
                        .unwrap();
                }
            }
        }
        out.write_all(&balance.to_be_bytes()).unwrap();
        return;
    }
    let start = Instant::now();
    let params = Params::<EqAffine>::new(K);
    let vk = keygen_vk(&params, &Account::empty()).unwrap();
    let verify = |vk: &VerifyingKey<EqAffine>, s: &Statement, mut proof: &[u8]| {
        let mut tx = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut proof);
        verify_proof(&params, vk, SingleVerifier::new(&params), &[&[s]], &mut tx).is_ok()
            && proof.is_empty()
    };
    if mode == "verify" {
        let (anchors, frame) = buf.split_at(128);
        if anchors != &frame[..128] {
            std::process::exit(1)
        }
        let s = decode(frame);
        let proof = &frame[32 * N..];
        for _ in 0..2 {
            let now = Instant::now();
            if !verify(&vk, &s, proof) {
                std::process::exit(1)
            }
            eprintln!(
                "verify_us={} elapsed_ms={}",
                now.elapsed().as_micros(),
                start.elapsed().as_millis()
            );
        }
        for i in 0..N {
            let mut bad = s;
            bad[i] += F::ONE;
            assert!(!verify(&vk, &bad, proof))
        }
        writeln!(out, "verified").unwrap();
        return;
    }
    let samples = match mode.as_str() {
        "prove" | "invalid" => 1,
        "series" => 3,
        _ => panic!("mode"),
    };
    let pk = keygen_pk(&params, vk, &Account::empty()).unwrap();
    eprintln!("prepare_ms={}", start.elapsed().as_millis());
    #[cfg(target_os = "android")]
    let swap = || {
        std::fs::read_to_string("/proc/vmstat")
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("pswpin ") || l.starts_with("pswpout "))
            .map(|l| l.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap())
            .sum::<u64>()
    };
    #[cfg(target_os = "android")]
    let initial = swap();
    for sample in 0..samples {
        let now = Instant::now();
        assert!(buf.len() == 13 * 32 + 2);
        let w = |i: usize| field(&buf[i * 32..i * 32 + 32]);
        let mut rand = [0u8; 32];
        OsRng.fill_bytes(&mut rand);
        let a = Account {
            scope: w(0),
            secret: w(1),
            limit: w(2),
            spent: w(3),
            version: w(4),
            amount: w(5),
            fee: w(6),
            payer_peer: w(7),
            payee_peer: w(8),
            keys: [[w(9), w(10)], [w(11), w(12)]],
            payer_right: buf[416] == 1,
            payee_right: buf[417] == 1,
            bits: from_fn(|j| rand[j / 8] >> (j % 8) & 1 == 1),
        };

        let s = a.statement();
        let mut tx = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
        create_proof(&params, &pk, &[a], &[&[&s]], OsRng, &mut tx).unwrap();
        let proof = tx.finalize();
        eprintln!(
            "sample={} prove_us={} proof_bytes={}",
            sample,
            now.elapsed().as_micros(),
            proof.len()
        );
        let valid = verify(pk.get_vk(), &s, &proof);
        if mode == "invalid" {
            assert!(!valid);
            writeln!(out, "rejected").unwrap();
            return;
        }
        assert!(valid);
        for x in s {
            emit(&mut out, x)
        }
        out.write_all(&proof).unwrap();
        #[cfg(target_os = "android")]
        assert!(swap().checked_sub(initial).unwrap() <= 8192);
    }
}
