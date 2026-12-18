//! Standalone qualification links the same AOEM operator and native state code.
#![allow(dead_code, unused_imports)]
#[path = "../../../crates/novovm-node/src/native_pipeline"]
mod native_pipeline {
    pub mod state {
        pub mod frontier;
        pub mod tree;
    }
    pub mod business {
        pub mod record_pages;
        pub mod nov_privacy {
            pub mod income_checkpoint;
        }
    }
}
use anyhow::{ensure, Result};
use native_pipeline::{
    business::nov_privacy::income_checkpoint::Route,
    state::{frontier::*, tree::*},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};
fn product(n: &[u8], r: &[u8]) -> Result<Vec<u8>> {
    public_product::product(n, r).ok_or_else(|| anyhow::anyhow!("invalid public product"))
}
struct Nodes(BTreeMap<NodeHash, Vec<u8>>);
impl StateNodeReader for Nodes {
    fn read_node(&self, k: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(k).cloned())
    }
}
// Feed only public fields extracted after independent verification. The
// qualification parent below tests staging, not the linked circuit's root.
fn verified_pair(b: &[u8]) -> Result<()> {
    ensure!(b.len() == 64 + 2 * (384 + 768), "wrong pair size");
    let route = |offset: usize| Route {
        domain: b[..32].try_into().unwrap(),
        routing_commitment: Sha256::digest(&b[offset..offset + 384]).into(),
        modulus: b[offset..offset + 384].try_into().unwrap(),
    };
    let recipient = route(64);
    let treasury = route(448);
    let serials = [b[32..64].try_into()?];
    let access = recipient.paired_accesses(&treasury, &serials)?;
    let budget = CaptureBudget {
        keys: access.len(),
        nodes: access.len() * 257,
        bytes: 1024 * 1024,
    };
    let mut db = Nodes(BTreeMap::new());
    let parent = empty_root();
    let input = OwnedStateInput::capture(&db, parent, &access, budget)?;
    let apply = |state: &OwnedStateInput, fees: &[u8]| {
        recipient.paired_changes(
            &treasury,
            state,
            state.parent_root(),
            &serials,
            &b[832..1600],
            fees,
            product,
        )
    };
    assert!(apply(&input, &[0; 768]).is_err());
    let changes = apply(&input, &b[1600..])?;
    let update = input.stage(&changes)?;
    db.0.extend(update.nodes().clone());
    let root = update.root();
    let wire = OwnedStateInput::capture(&db, root, &access, budget)?.encode_witness(budget)?;
    drop(db);
    let restored = OwnedStateInput::from_witness(root, &access, &wire, budget)?;
    assert_eq!(recipient.read(&restored)?, (1, b[832..1600].to_vec()));
    assert_eq!(treasury.read(&restored)?, (1, b[1600..].to_vec()));
    assert!(apply(&restored, &b[1600..])
        .unwrap_err()
        .to_string()
        .contains("already consumed"));
    Ok(())
}

fn main() -> Result<()> {
    let mut b = vec![];
    std::io::stdin().read_to_end(&mut b)?;
    if std::env::args().nth(1).as_deref() == Some("pair") {
        return verified_pair(&b);
    }
    if std::env::args().nth(1).as_deref() == Some("product") {
        ensure!(b.len() >= 384, "missing modulus");
        let t = std::time::Instant::now();
        let out = product(&b[..384], &b[384..])?;
        eprintln!(
            "rows={} product_us={}",
            (b.len() - 384) / 768,
            t.elapsed().as_micros()
        );
        std::io::stdout().write_all(&out)?;
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("load") {
        return staged_load(&b);
    }
    ensure!(
        b.len() == 384 + 768 * 2,
        "expected modulus and two independent ciphertexts"
    );
    let route = Route {
        domain: Sha256::digest(b"qualification").into(),
        routing_commitment: Sha256::digest(&b[..384]).into(),
        modulus: b[..384].try_into()?,
    };
    let serials: [NodeHash; 2] =
        std::array::from_fn(|i| Sha256::digest(&b[384 + i * 768..384 + (i + 1) * 768]).into());
    let budget = CaptureBudget {
        keys: 41,
        nodes: 41 * 257,
        bytes: 1024 * 1024,
    };
    let mut db = Nodes(BTreeMap::new());
    let parent = empty_root();
    let access = route.accesses(&serials)?;
    let input = OwnedStateInput::capture(&db, parent, &access, budget)?;
    let rows = &b[384..];
    assert!(route
        .changes(&input, parent, &[serials[0]; 2], rows, product)
        .is_err());
    assert!(route
        .changes(&input, [0; 32], &serials, rows, product)
        .is_err());
    assert!(route
        .changes(&input, parent, &serials, &vec![0; rows.len()], product)
        .is_err());
    let batch = input.stage(&route.changes(&input, parent, &serials, rows, product)?)?;
    let first =
        input.stage(&route.changes(&input, parent, &serials[..1], &rows[..768], product)?)?;
    db.0.extend(first.nodes().clone());
    let middle = OwnedStateInput::capture(&db, first.root(), &access, budget)?;
    let second = middle.stage(&route.changes(
        &middle,
        first.root(),
        &serials[1..],
        &rows[768..],
        product,
    )?)?;
    assert_eq!(batch.root(), second.root());
    db.0.extend(batch.nodes().clone());
    let root = batch.root();
    let post = OwnedStateInput::capture(&db, root, &access, budget)?;
    assert!(route.changes(&post, root, &serials, rows, product).is_err());
    let changed = Route {
        routing_commitment: Sha256::digest(b"other route").into(),
        ..route
    };
    let alternate = OwnedStateInput::capture(&db, root, &changed.accesses(&serials)?, budget)?;
    assert!(changed
        .changes(&alternate, root, &serials, rows, product)
        .unwrap_err()
        .to_string()
        .contains("already consumed"));
    let both = route.paired_accesses(&changed, &serials)?;
    let empty = OwnedStateInput::capture(&db, parent, &both, budget)?;
    let paired = |state: &OwnedStateInput, root, fees: &[u8]| {
        route.paired_changes(&changed, state, root, &serials, rows, fees, product)
    };
    assert!(route.paired_accesses(&route, &serials).is_err());
    assert!(paired(&empty, parent, &rows[..768]).is_err());
    assert!(paired(&empty, parent, &vec![0; rows.len()]).is_err());
    let fee_rows = [rows[..768].to_vec(), rows[..768].to_vec()].concat();
    let combined = empty.stage(&paired(&empty, parent, &fee_rows)?)?;
    db.0.extend(combined.nodes().clone());
    let accepted = OwnedStateInput::capture(&db, combined.root(), &both, budget)?;
    let witness = accepted.encode_witness(budget)?;
    let reopened = OwnedStateInput::from_witness(combined.root(), &both, &witness, budget)?;
    assert_eq!(route.read(&reopened)?, route.read(&post)?);
    assert_eq!(
        changed.read(&reopened)?,
        (2, product(route.modulus, &fee_rows)?)
    );
    assert!(paired(&reopened, combined.root(), &fee_rows).is_err());
    let read = route.declarations(false)?;
    let wire = OwnedStateInput::capture(&db, root, &read, budget)?.encode_witness(budget)?;
    drop(db);
    let restored = OwnedStateInput::from_witness(root, &read, &wire, budget)?;
    assert!(
        OwnedStateInput::from_witness(root, &changed.declarations(false)?, &wire, budget).is_err()
    );
    let (count, row) = route.read(&restored)?;
    assert_eq!(count, 2);
    assert!(OwnedStateInput::from_witness(first.root(), &read, &wire, budget).is_err());
    let mut bad = wire.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(OwnedStateInput::from_witness(root, &read, &bad, budget).is_err());
    std::io::stdout().write_all(&row)?;
    Ok(())
}

// Arithmetic operands, not signed payment requests. Candidate nodes remain private
// to this invocation. Only the final witness-derived ciphertext is returned.
fn staged_load(b: &[u8]) -> Result<()> {
    ensure!(b.len() > 384 && (b.len() - 384) % 768 == 0, "frame size");
    let route = Route {
        domain: Sha256::digest(b"load").into(),
        routing_commitment: Sha256::digest(&b[..384]).into(),
        modulus: b[..384].try_into()?,
    };
    let rows = &b[384..];
    let now = std::time::Instant::now();
    let count = rows.len() / 768;
    let keys = MAX_BATCH_READ_KEYS;
    let budget = CaptureBudget {
        keys,
        nodes: keys * 257,
        bytes: keys * 257 * 291,
    };
    let mut db = Nodes(BTreeMap::new());
    let mut root = empty_root();
    let mut chunks = 0;
    let mut cursor = 0;
    while cursor < count {
        // Size the next planner call by the native key budget and current tree depth estimate.
        let span = (keys - route.declarations(true)?.len())
            / (1 + cursor.checked_ilog2().unwrap_or(0) as usize);
        let end = count.min(cursor + span);
        let part = &rows[cursor * 768..end * 768];
        let ids: Vec<NodeHash> = part
            .chunks_exact(768)
            .map(|row| Sha256::digest(row).into())
            .collect();
        let access = route.accesses(&ids)?;
        let input = OwnedStateInput::capture(&db, root, &access, budget)?;
        let update = input.stage(&route.changes(&input, root, &ids, part, product)?)?;
        root = update.root();
        db.0.extend(update.nodes().clone());
        chunks += 1;
        cursor = end;
    }
    let read = route.declarations(false)?;
    let wire = OwnedStateInput::capture(&db, root, &read, budget)?.encode_witness(budget)?;
    let restored = OwnedStateInput::from_witness(root, &read, &wire, budget)?;
    let (n, row) = route.read(&restored)?;
    ensure!(n == count as u64, "lost update");
    eprintln!(
        "staged={} chunks={} witness_bytes={} total_ms={}",
        count,
        chunks,
        wire.len(),
        now.elapsed().as_millis()
    );
    std::io::stdout().write_all(&row)?;
    Ok(())
}
