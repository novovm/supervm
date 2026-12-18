//! Local execution qualification. Inputs are supplied after independent
//! signature, proof and policy verification. No network admission surface.
use super::*;
use ff::PrimeField;
use halo2_poseidon::{ConstantLength, Hash, P128Pow5T3};
use pasta_curves::Fp;
fn merge(a: Fp, b: Fp) -> Fp {
    Hash::<Fp, P128Pow5T3, ConstantLength<2>, 3, 2>::init().hash([a, b])
}
fn field(bytes: &[u8]) -> Result<Fp> {
    Option::from(Fp::from_repr(bytes.try_into()?))
        .ok_or_else(|| anyhow::anyhow!("invalid projection element"))
}
fn leaf(debit: &[u8], n: &[u8], cp: &[u8]) -> Result<Fp> {
    let hash = Sha256::new()
        .chain_update(b"NOV/income/Paillier/v3\0")
        .chain_update(n)
        .chain_update(cp)
        .finalize();
    let mut bytes = [0; 32];
    bytes[..31].copy_from_slice(&hash[..31]);
    bytes[..31].reverse();
    Ok(merge(field(debit)?, field(&bytes)?))
}
pub(super) fn save(db: &Nodes, root: NodeHash) -> Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(&root)?;
    for (hash, body) in &db.0 {
        out.write_all(hash)?;
        out.write_all(&u32::try_from(body.len())?.to_be_bytes())?;
        out.write_all(body)?;
    }
    Ok(())
}
fn reopen(mut raw: &[u8]) -> Result<Nodes> {
    let mut db = Nodes(BTreeMap::new());
    while !raw.is_empty() {
        ensure!(raw.len() >= 36, "short record");
        let hash = raw[..32].try_into()?;
        let len = u32::from_be_bytes(raw[32..36].try_into()?) as usize;
        ensure!(raw.len() >= 36 + len, "truncated node");
        let body = &raw[36..36 + len];
        native_pipeline::state::check(&hash, body)?;
        ensure!(db.0.insert(hash, body.to_vec()).is_none(), "duplicate node");
        raw = &raw[36 + len..];
    }
    Ok(db)
}
pub(super) fn execute(b: &[u8]) -> Result<()> {
    // Header, three private local paths, fee and receipt, native snapshot.
    const ROW: usize = 4 + 32 + 384 + 1024;
    const END: usize = 192 + ROW * 3 + 1536;
    ensure!(b.len() > END, "short transition");
    let parent = b[..32].try_into()?;
    let domain = b[32..64].try_into()?;
    let projection = b[64..96].try_into()?;
    let serial = b[96..128].try_into()?;
    let after = &b[128..160];
    let record = ProjectionRecord(domain);
    let rows = &b[192..192 + ROW * 3];
    let route = |i: usize| -> Result<Route<'_>> {
        let n = &rows[i * ROW + 36..i * ROW + 420];
        Ok(Route {
            domain,
            routing_commitment: Sha256::digest(n).into(),
            modulus: n.try_into()?,
        })
    };
    let routes = [route(0)?, route(1)?, route(2)?];
    let [payer, to, fee] = &routes;
    let mut db = reopen(&b[END..])?;
    let mut access = to.paired_accesses(fee, &[serial])?;
    access.extend(payer.declarations(false)?);
    access.push(record.access(true)?);
    let budget = CaptureBudget {
        keys: access.len(),
        nodes: access.len() * 257,
        bytes: 1024 * 1024,
    };
    let input = OwnedStateInput::capture(&db, parent, &access, budget)?;
    let old = record.read(&input)?;
    let anchor = record.anchor(7, [0x51; 32], 2, [0x19; 32], parent, old)?;
    if std::env::args().nth(2).as_deref() == Some("replay") {
        ensure!(
            to.changes(
                &input,
                parent,
                &[serial],
                &b[END - 1536..END - 768],
                product
            )
            .unwrap_err()
            .to_string()
            .contains("already consumed"),
            "wrong replay reason"
        );
        return Ok(());
    }
    ensure!(
        old == projection && anchor == b[160..192],
        "different snapshot"
    );
    let mut incomes = vec![];
    for route in &routes {
        let pages = route.declarations(false)?;
        if input.read(&pages[0].key)?.is_none() {
            for page in &pages {
                ensure!(input.read(&page.key)?.is_none(), "orphan page");
            }
            incomes.push(vec![0; 768])
        } else {
            incomes.push(route.read(&input)?.1);
        }
    }
    if std::env::args().nth(2).as_deref() == Some("head") {
        std::io::stdout().write_all(&incomes.concat())?;
        return Ok(());
    }
    let mut expected = None;
    let changes = payer.projected_payment(
        to,
        fee,
        &input,
        parent,
        projection,
        &incomes[0],
        serial,
        &b[END - 1536..END - 768],
        &b[END - 768..END],
        product,
        |root, credit, tax| {
            let mut updates = vec![];
            for (i, row) in rows.chunks_exact(ROW).enumerate() {
                let slot = u32::from_be_bytes(row[..4].try_into()?) as u64;
                let commitment = &row[4..36];
                let n = &row[36..420];
                let mut path = [Fp::from(0); 32];
                for (dst, src) in path.iter_mut().zip(row[420..].chunks_exact(32)) {
                    *dst = field(src)?;
                }
                let before = leaf(commitment, n, &incomes[i])?;
                let next = leaf(
                    if i == 0 { after } else { commitment },
                    n,
                    [incomes[0].as_slice(), credit, tax][i],
                )?;
                updates.push((slot, before, next, path));
            }
            let next = projection::transition(field(&root)?, &updates, merge)
                .ok_or_else(|| anyhow::anyhow!("bad prior paths"))?
                .to_repr();
            expected = Some((next, credit.to_vec(), tax.to_vec()));
            Ok(next)
        },
    )?;
    let update = input.stage(&changes)?;
    db.0.extend(update.nodes().clone());
    let new = update.root();
    let post = OwnedStateInput::capture(&db, new, &access, budget)?;
    let (next, c, t) = expected.unwrap();
    ensure!(
        record.read(&post)? == next && to.read(&post)?.1 == c && fee.read(&post)?.1 == t,
        "wrong projection"
    );
    let mut out = std::io::stdout();
    out.write_all(&record.anchor(7, [0x51; 32], 2, [0x19; 32], new, next)?)?;
    out.write_all(&next)?;
    out.write_all(&c)?;
    out.write_all(&t)?;
    save(&db, new)
}
