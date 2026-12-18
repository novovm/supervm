//! Unsigned private debit + addressed ciphertext qualification.
//! No income consolidation, no consensus admission and no signing ABI.
use super::*;
const D: usize = 63;
const K: u32 = 13;
const PATH: usize = 8 + 32 * D;
type Public = [F; 17];
#[derive(Clone)]
struct Send {
    state: [F; 7],
    old: Path<D>,
    receiver: Path<D>,
    data: [F; 6],
    policy: [F; 4],
    anchor: F,
    bits: [bool; 253],
}
fn ascend(path: Path<D>, mut x: F) -> F {
    for (j, p) in path.peers.into_iter().enumerate() {
        x = if path.index >> j & 1 == 0 {
            pair(x, p)
        } else {
            pair(p, x)
        };
    }
    x
}
fn member(h: &mut Chip, q: Selector, dbl: &PackedRounds, path: Path<D>, mut x: V) -> V {
    for (j, p) in path.peers.into_iter().enumerate() {
        q.enable(h.r, h.n).unwrap();
        h.copy(0, x);
        h.put(1, p);
        let bit = F::from(((path.index >> j) & 1) as u64);
        h.put(2, bit);
        let delta = bit * (p - x.0);
        let l = h.put(3, x.0 + delta);
        let r = h.put(4, p - delta);
        h.n += 1;
        x = dbl.sponge(h, &[l, r]);
    }
    x
}
impl Send {
    fn empty() -> Self {
        let [x, y] = xy(Point::generator());
        let path = Path {
            index: 0,
            peers: [F::ZERO; D],
        };
        Self {
            state: [F::ONE; 7],
            old: path,
            receiver: path,
            data: [F::ONE, F::ONE, x, y, x, y],
            policy: [F::ONE; 4],
            anchor: F::ONE,
            bits: [false; 253],
        }
    }
    fn public(&self) -> Public {
        let [d, s, g, c, u, v, i] = self.state;
        let [a, b, x, y, z, w] = self.data;
        let serial = hash([F::from(204), d, s, v]);
        let sk = factor(&self.bits);
        let r = xy(Point::generator() * sk);
        let credit = |j: usize, k: [F; 2]| {
            let pad = pad_account(j, d, serial, r, xy(point(k[0], k[1]) * sk));
            let enc = self.data[j] + hash([F::from(130), pad]);
            [enc, mac(j, pad, enc)]
        };
        let [m, t] = credit(0, [x, y]);
        let [n, l] = credit(1, [z, w]);
        let [rate, round, min, max] = self.policy;
        [
            d,
            ascend(self.old, leaf(self.state)),
            ascend(self.receiver, grant([x, y])),
            grant([z, w]),
            serial,
            leaf([d, s, g, c, u + a + b, v + F::ONE, i]),
            r[0],
            r[1],
            m,
            t,
            n,
            l,
            rate,
            round,
            min,
            max,
            self.anchor,
        ]
    }
}
impl Circuit<F> for Send {
    type Config = <Pay as Circuit<F>>::Config;
    type FloorPlanner = SimpleFloorPlanner;
    fn without_witnesses(&self) -> Self {
        Self::empty()
    }
    fn configure(m: &mut ConstraintSystem<F>) -> Self::Config {
        Pay::configure(m)
    }
    fn synthesize(
        &self,
        (cfg, q, t, radix, dbl): Self::Config,
        mut l: impl Layouter<F>,
    ) -> Result<(), Error> {
        let public = l.assign_region(
            || "private append",
            |mut r| {
                let mut h = Chip {
                    r: &mut r,
                    c: &cfg,
                    n: 0,
                };
                let state = self.state.map(|x| h.load(x));
                let [d, s, g, c, u, v, i] = state;
                h.nonzero(s);
                let one = h.k(F::ONE);
                let nv = h.add(v, one);
                let [a, b, x, y, z, w] = self.data.map(|x| h.load(x));
                h.nonzero(a);
                for n in [c, u, a, b] {
                    bounded(&mut h, radix, n, 128);
                }
                for n in [v, nv, i] {
                    bounded(&mut h, radix, n, 64);
                }
                let policy = self.policy.map(|x| h.load(x));
                enforce_fee(&mut h, t, radix, a, b, policy)?;
                let cost = h.add(a, b);
                let used = h.add(u, cost);
                bounded(&mut h, radix, used, 128);
                let left = h.load(c.0 - used.0);
                bounded(&mut h, radix, left, 128);
                let total = h.add(used, left);
                h.r.constrain_equal(total.1, c.1)?;
                let old = dbl.hash(&mut h, 200, &state);
                let payer_start = h.n;
                let parent = member(&mut h, q, &dbl, self.old, old);
                let payer_rows = h.n - payer_start;
                let payee = dbl.hash(&mut h, 101, &[x, y]);
                let receiver_start = h.n;
                let directory = member(&mut h, q, &dbl, self.receiver, payee);
                let receiver_rows = h.n - receiver_start;
                let vault = dbl.hash(&mut h, 101, &[z, w]);
                let serial = dbl.hash(&mut h, 204, &[d, s, v]);
                let after = dbl.hash(&mut h, 200, &[d, s, g, c, used, nv, i]);
                let generator = xy(Point::generator()).map(|x| h.k(x));
                let mut shared = vec![];
                let generator_start = h.n;
                let [rx, ry] = h.mul(generator, &self.bits, &mut shared);
                let generator_rows = h.n - generator_start;
                let payee_dh_start = h.n;
                let mut credit = |j: u64, p: [V; 2], value: V| {
                    let [dx, dy] = h.mul(p, &self.bits, &mut shared);
                    let key = dbl.hash(&mut h, 110 + j, &[d, serial, rx, ry, dx, dy]);
                    let pad = dbl.hash(&mut h, 130, &[key]);
                    let enc = h.add(pad, value);
                    [enc, dbl.hash(&mut h, 120 + j, &[key, enc])]
                };
                let [m, tag] = credit(0, [x, y], a);
                let [n, ft] = credit(1, [z, w], b);
                let anchor = h.load(self.anchor);
                h.nonzero(anchor);
                let [rate, round, min, max] = policy;
                if std::env::var_os("AOEM_UCA_LAYOUT_PROFILE").is_some() {
                    eprintln!("append_rows={} payer_path={payer_rows} receiver_path={receiver_rows} generator={generator_rows} both_deliveries={}", h.n, h.n-payee_dh_start);
                }
                Ok([
                    d, parent, directory, vault, serial, after, rx, ry, m, tag, n, ft, rate, round,
                    min, max, anchor,
                ])
            },
        )?;
        for (j, x) in public.iter().enumerate() {
            l.constrain_instance(x.1, cfg.i, j)?
        }
        Ok(())
    }
}

pub(crate) fn run(mode: &str, b: &[u8]) -> Vec<u8> {
    if mode == "local-path" {
        // Wallet-side reconstruction. The index never enters the proof verifier.
        let index = u64::from_be_bytes(b[..8].try_into().unwrap());
        assert_eq!((b.len() - 8) % 32, 0);
        let leaves: Vec<_> = b[8..].chunks_exact(32).map(field).collect();
        let mut tree = projection::AppendProjection::<F, D>::empty(F::ZERO, pair);
        let (root, _) = tree.append(tree.head(), &leaves, pair).unwrap();
        return [bytes(&[root]), bytes(&tree.path(index).unwrap())].concat();
    }
    if mode == "recover" {
        assert_eq!(b.len(), 33 + 17 * 32);
        let sk = factor(&view_bits(&b[..32]));
        let j = usize::from(b[32]);
        assert!(j < 2);
        let s: Public = fields(&b[33..]);
        return bytes(&[read_credit(
            j,
            s[0],
            sk,
            [s[4], s[6], s[7], s[8 + 2 * j], s[9 + 2 * j]],
        )]);
    }
    let start = Instant::now();
    let (mode, update, b) = if let Some(op) = mode.strip_prefix("refresh-") {
        assert!(matches!(op, "pair" | "packed" | "prove"));
        let (update, req) = b.split_at(80 + 32 * (1 + D));
        (op, Some(update), req)
    } else {
        (mode, None, b)
    };
    if mode == "verify" {
        let params = Params::<EqAffine>::new(K);
        let vk = keygen_vk(&params, &Send::empty()).unwrap();
        // Expected domain, both roots, treasury, anchor and policy precede the frame.
        let (expected, frame) = b.split_at(160 + 35);
        let s: Public = fields(&frame[..544]);
        if frame[..128] != expected[..128]
            || frame[512..544] != expected[128..160]
            || s[12..16] != fee(&expected[160..])
        {
            std::process::exit(1)
        }
        let mut proof = &frame[544..];
        let now = Instant::now();
        let mut tx = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut proof);
        if verify_proof(
            &params,
            &vk,
            SingleVerifier::new(&params),
            &[&[&s]],
            &mut tx,
        )
        .is_err()
            || !proof.is_empty()
        {
            std::process::exit(1)
        }
        eprintln!("verify_us={}", now.elapsed().as_micros());
        return b"ok".to_vec();
    }
    let create = || {
        let params = Params::<EqAffine>::new(K);
        let vk = keygen_vk(&params, &Send::empty()).unwrap();
        let pk = keygen_pk(&params, vk, &Send::empty()).unwrap();
        (params, pk)
    };
    #[cfg(mobile_key)]
    if mode == "export" {
        assert!(b.is_empty());
        let (params, pk) = create();
        let mut out = params.mobile_affine_bytes().unwrap();
        out.extend(pk.dense_public_bytes().unwrap());
        return out;
    }
    #[cfg(mobile_key)]
    let (params, pk) = if mode == "packed" {
        const PIN: [u8; 32] = [
            200, 159, 63, 123, 36, 210, 19, 107, 167, 70, 201, 25, 194, 52, 150, 133, 122, 86, 38,
            132, 31, 3, 85, 196, 169, 103, 21, 90, 12, 12, 223, 208,
        ];
        const OFFSET: usize = 132 + 128 * (1 << K);
        const MAX: u64 = 64 << 20;
        let mut data = Vec::new();
        let f = std::fs::File::open(std::env::args().nth(3).unwrap()).unwrap();
        f.take(MAX + 1).read_to_end(&mut data).unwrap();
        if data.len() <= OFFSET || data.len() as u64 > MAX || pack_digest(&data, true) != PIN {
            eprintln!("invalid append asset");
            std::process::exit(2)
        }
        let params = Params::<EqAffine>::read_mobile_affine(K, &data[..OFFSET]).unwrap();
        let pk =
            ProvingKey::from_authenticated_dense(&params, &Send::empty(), &data[OFFSET..]).unwrap();
        (params, pk)
    } else {
        assert!(matches!(mode, "prove" | "pair"));
        create()
    };
    #[cfg(not(mobile_key))]
    let (params, pk) = {
        assert!(matches!(mode, "prove" | "pair"));
        create()
    };
    #[cfg(mobile_vk)]
    let backend = {
        let backend = std::env::var("NOV_APPEND_BACKEND").unwrap_or_else(|_| "fold".into());
        assert!(matches!(backend.as_str(), "fold" | "direct" | "gpu"));
        mobile_vk::Device::new(backend)
    };
    let ready = Instant::now();
    let path = |p: &[u8]| {
        let index = u64::from_be_bytes(p[..8].try_into().unwrap());
        assert!(index < 1u64 << D);
        Path {
            index: index as usize,
            peers: fields(&p[8..]),
        }
    };
    let mut frames = Vec::new();
    for n in 0..if mode != "prove" { 2 } else { 1 } {
        let now = Instant::now();
        let mut random = zeroize::Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(&mut *random);
        let (state, b) = b.split_at(224);
        let (old, b) = b.split_at(PATH);
        let (receiver, b) = b.split_at(PATH);
        assert_eq!(b.len(), 192 + 35 + 32);
        let mut send = Send {
            state: fields(state),
            old: path(old),
            receiver: path(receiver),
            data: fields(&b[..192]),
            policy: fee(&b[192..227]),
            anchor: field(&b[227..]),
            bits: from_fn(|j| random[j / 8] >> (j % 8) & 1 == 1),
        };
        if let Some(data) = update {
            let head = |offset| {
                (
                    field(&data[offset..offset + 32]),
                    u64::from_be_bytes(data[offset + 32..offset + 40].try_into().unwrap()),
                )
            };
            send.receiver.peers = projection::refresh_append_path(
                head(0),
                head(40),
                send.receiver.index as u64,
                grant([send.data[2], send.data[3]]),
                &send.receiver.peers,
                (field(&data[80..112]), &fields(&data[112..])),
                F::ZERO,
                pair,
            )
            .unwrap_or_else(|| std::process::exit(1));
            eprintln!("refresh_us={}", now.elapsed().as_micros());
        }
        let public = send.public();
        let mut tx = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
        #[cfg(mobile_vk)]
        {
            let before = backend.dispatches();
            backend.prove(&params, &pk, send, &public, &mut tx);
            let calls = backend.dispatches() - before;
            assert_eq!(calls == 0, backend.mode == "fold");
            eprintln!("vk_dispatches={calls}");
        }
        #[cfg(not(mobile_vk))]
        create_proof(&params, &pk, &[send], &[&[&public]], OsRng, &mut tx).unwrap();
        let frame = [bytes(&public), tx.finalize()].concat();
        eprintln!(
            "ready_us={} prove_us={} total_us={} frame={}",
            ready.duration_since(start).as_micros(),
            now.elapsed().as_micros(),
            if n == 0 { start } else { now }.elapsed().as_micros(),
            frame.len()
        );
        frames.extend(frame);
    }
    frames
}
