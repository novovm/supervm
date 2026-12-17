//! Private equality bridge to NOV's existing SHA-256 note commitment.
use super::*;
use private_value::{assign_bytes, owner_reference};
use sha256::{Sha256Config, Sha256Region};

pub(super) fn recovery(row: &Row) -> [u8; 32] {
    let mut h = Sha256::new()
        .chain_update(b"NOVOVM/private-recovery/v1\0")
        .chain_update(b"NVPALL01");
    for x in &row[..12] {
        h.update(x.to_repr())
    }
    h.finalize().into()
}
pub(super) fn append(row: &mut Row, p: [F; 5], n: [F; 2]) {
    let digest = recovery(row);
    let owner = Sha256::new()
        .chain_update(b"NOVOVM/private-note-owner/v1\0")
        .chain_update([32])
        .chain_update(be(p[0]))
        .chain_update(be(p[1]))
        .finalize();
    let note = Sha256::new()
        .chain_update(b"NOVOVM/private-note/v2\0")
        .chain_update(&be(row[0])[8..])
        .chain_update(be(row[1]))
        .chain_update(be(row[2]))
        .chain_update(owner)
        .chain_update(be(p[2]))
        .chain_update(be(p[3]))
        .chain_update(be(p[4]))
        .chain_update(digest)
        .chain_update(be(n[0]))
        .chain_update(be(n[1]))
        .finalize();
    row[15..].copy_from_slice(&[
        word(&note[..16]),
        word(&note[16..]),
        word(&digest[..16]),
        word(&digest[16..]),
    ]);
}
pub(super) fn wire_matches(row: &Row) -> bool {
    let d = recovery(row);
    row[17] == word(&d[..16]) && row[18] == word(&d[16..])
}
pub(super) fn constrain(
    mut l: impl Layouter<F>,
    cfg: &Sha256Config,
    i: Column<Instance>,
    vars: [V; 10],
    rec: &[u8; 32],
) -> Result<(), Error> {
    let cells = l.assign_region(
        || "bind NOV note",
        |mut region| {
            let mut sha = Sha256Region::new(cfg, &mut region)?;
            let mut bytes = Vec::new();
            // Scope, opening and nullifier commitment are copies, never independent hints.
            let mut equal = vec![];
            for (j, v) in vars.iter().enumerate() {
                let limb = be(v.0);
                let all = assign_bytes(&mut sha, Value::known(limb))?;
                let chunk = if j == 0 { &all[8..] } else { &all[..] };
                equal.push((
                    sha.pack_into_field(&chunk.iter().flatten().cloned().collect::<Vec<_>>())?
                        .cell(),
                    v.1,
                ));
                bytes.extend_from_slice(chunk);
            }
            let owner = owner_reference(&mut sha, &bytes[40..72])?;
            let digest = assign_bytes(&mut sha, Value::known(*rec))?;
            let mut msg: Vec<_> = b"NOVOVM/private-note/v2\0"
                .iter()
                .map(|&b| sha.fixed_byte(b))
                .collect();
            msg.extend_from_slice(&bytes[..40]);
            msg.extend(owner);
            msg.extend_from_slice(&bytes[72..120]);
            msg.extend_from_slice(&digest);
            msg.extend_from_slice(&bytes[120..]);
            let note = sha.digest(&msg)?;
            let mut cells = vec![];
            for data in [note, digest] {
                for part in data.chunks_exact(16) {
                    cells.push(
                        sha.pack_into_field(&part.iter().flatten().cloned().collect::<Vec<_>>())?
                            .cell(),
                    );
                }
            }
            for (a, b) in equal {
                region.constrain_equal(a, b)?
            }
            Ok(cells)
        },
    )?;
    for (j, c) in cells.into_iter().enumerate() {
        l.constrain_instance(c, i, 15 + j)?
    }
    Ok(())
}
