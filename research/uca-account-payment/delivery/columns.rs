//! Untrusted qualification inputs only. No signing, RPC or state writes.
mod encrypted_columns;
#[allow(dead_code)]
mod projection;
use encrypted_columns::{Columns, WIDTH};
use halo2_proofs::pasta::{
    group::{ff::PrimeField, Group, GroupEncoding},
    pallas::{Point, Scalar},
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    time::Instant,
};

fn secret(s: &[u8]) -> Scalar {
    Option::<Scalar>::from(Scalar::from_repr(s.try_into().unwrap())).unwrap()
}
fn run(mode: &str, b: &[u8]) -> Option<Vec<u8>> {
    match mode {
        "key" => Some((Point::generator() * secret(b)).to_bytes().to_vec()),
        "alphabet" => encrypted_columns::count_alphabet(u32::from_le_bytes(b.try_into().ok()?)),
        "recover" => {
            let t = Instant::now();
            let alphabet = std::fs::read(std::env::args().nth(2)?).ok()?;
            let digest: [u8; 32] = Sha256::digest(&alphabet).into();
            if digest
                != [
                    33, 128, 25, 97, 123, 10, 134, 124, 31, 104, 88, 205, 64, 251, 251, 93, 109,
                    76, 154, 97, 127, 210, 117, 36, 88, 33, 16, 157, 9, 228, 54, 213,
                ]
                || b.len() != 104 + WIDTH + encrypted_columns::PATH_BYTES
            {
                return None;
            }
            let loaded = Instant::now();
            let key = b[32..64].try_into().ok()?;
            let count = u32::from_le_bytes(b[64..68].try_into().ok()?);
            let mut output = vec![];
            for _ in 0..2 {
                let now = Instant::now();
                let value = encrypted_columns::recover(
                    secret(&b[..32]),
                    b[68..100].try_into().ok()?,
                    encrypted_columns::Opening {
                        key,
                        rows: count,
                        index: u32::from_le_bytes(b[100..104].try_into().ok()?),
                        column: &b[104..104 + WIDTH],
                        path: &b[104 + WIDTH..],
                    },
                    &alphabet,
                )?;
                output.extend(value.to_le_bytes());
                eprintln!(
                    "alphabet_us={} recovery_us={} elapsed_us={}",
                    loaded.duration_since(t).as_micros(),
                    now.elapsed().as_micros(),
                    t.elapsed().as_micros()
                );
            }
            Some(output)
        }
        "sparse" | "sparse-split" => {
            use encrypted_columns::sparse::{Aggregate, Input};
            use std::collections::BTreeMap;
            let requested = u32::from_le_bytes(b[..4].try_into().ok()?);
            let n = u32::from_le_bytes(b[4..8].try_into().ok()?) as usize;
            let size = n.checked_mul(4 + WIDTH + 32)?.checked_add(32)?;
            if n == 0 || (b.len() - 8) % size != 0 {
                return None;
            }
            let mut keys = BTreeMap::new();
            let mut records = vec![];
            for row in b[8..].chunks_exact(size) {
                let mut updates = vec![];
                for record in row[32..].chunks_exact(4 + WIDTH + 32) {
                    let i = u32::from_le_bytes(record[..4].try_into().ok()?);
                    let k: [u8; 32] = record[4..36].try_into().ok()?;
                    if keys.insert(i, k).is_some_and(|old| old != k) {
                        return None;
                    }
                    updates.push((i, &record[36..]));
                }
                records.push((row[..32].try_into().ok()?, updates));
            }
            let inputs: Vec<_> = records
                .iter()
                .map(|(serial, cols)| Input {
                    serial: *serial,
                    columns: cols.as_slice(),
                })
                .collect();
            if inputs.is_empty() {
                return None;
            }
            let mut tree = Aggregate::default();
            let now = Instant::now();
            let lookup = |i| keys.get(&i).copied();
            let mut spent = std::collections::BTreeSet::new();
            for chunk in inputs.chunks(if mode == "sparse" { inputs.len() } else { 1 }) {
                tree.apply(tree.root(), chunk, lookup, |s| spent.contains(s), 100000)?;
                spent.extend(chunk.iter().map(|x| x.serial));
            }
            eprintln!(
                "sparse_rows={} touched={} reduce_and_project_us={}",
                inputs.len(),
                keys.len(),
                now.elapsed().as_micros()
            );
            let (count, data, path) = tree.opening(requested)?;
            Some(
                [
                    count.to_le_bytes().as_slice(),
                    &tree.root(),
                    &requested.to_le_bytes(),
                    data,
                    &path.concat(),
                ]
                .concat(),
            )
        }
        "seal" | "reduce" | "split" | "rollback" => {
            let len = u32::from_le_bytes(b[..4].try_into().ok()?) as usize;
            let (public, input) = b[4..].split_at(len * 32);
            let keys: Vec<[u8; 32]> = public
                .chunks_exact(32)
                .map(|k| k.try_into().unwrap())
                .collect();
            let mut cols = Columns::new(&keys)?;
            let now = Instant::now();
            if mode == "seal" {
                if input.len() != len * 16 {
                    return None;
                }
                let a: Vec<u128> = input
                    .chunks_exact(16)
                    .map(|x| u128::from_le_bytes(x.try_into().unwrap()))
                    .collect();
                let row = cols.seal(&a)?;
                eprintln!("seal_us={}", now.elapsed().as_micros());
                return Some(row);
            }
            if mode == "reduce" {
                cols.reduce(input)?;
            } else {
                let (head, tail) = input.split_at(len * WIDTH);
                cols.reduce(head)?;
                if mode == "rollback" {
                    let old = cols.checkpoint()?;
                    if cols.reduce(tail).is_some() || cols.checkpoint()? != old {
                        return None;
                    }
                    return Some(b"unchanged".to_vec());
                }
                cols.reduce(tail)?;
            }
            let (count, out) = cols.checkpoint()?;
            eprintln!(
                "columns={len} rows={count} reduction_us={}",
                now.elapsed().as_micros()
            );
            let tree = encrypted_columns::projection(&keys, count, &out)?;
            let mut response = [count.to_le_bytes().as_slice(), &tree.root(), &out].concat();
            for i in 0..keys.len() {
                response.extend(tree.path(i as u64)?.concat())
            }
            Some(response)
        }
        _ => None,
    }
}
fn main() {
    let mut input = zeroize::Zeroizing::new(Vec::new());
    io::stdin().read_to_end(&mut input).unwrap();
    let Some(out) = run(&std::env::args().nth(1).unwrap(), &input) else {
        std::process::exit(1)
    };
    io::stdout().write_all(&out).unwrap()
}
