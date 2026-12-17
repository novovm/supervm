//! Public ciphertext reduction through the existing semantic entry and result store.
use super::AoemSharedHandle;
use anyhow::{ensure, Result};
const NAME: &[u8] = b"compute.public_product_n2_v1";
const OP: u8 = 103;
fn wire(sequence: u64, n: &[u8], rows: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        sequence != 0
            && (256..=512).contains(&n.len())
            && !rows.is_empty()
            && rows.len() % (2 * n.len()) == 0,
        "invalid public product shape"
    );
    let size = u32::try_from(18 + n.len() + rows.len())?;
    let mut out = Vec::new();
    out.extend_from_slice(b"AOV2\0");
    out.extend(1u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend([OP, 0, 0, 0]);
    out.extend((NAME.len() as u32).to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(0i64.to_le_bytes());
    out.extend(u64::MAX.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(NAME);
    out.extend(b"AON2P001");
    out.extend(sequence.to_le_bytes());
    out.extend((n.len() as u16).to_le_bytes());
    out.extend(n);
    out.extend(rows);
    Ok(out)
}
impl AoemSharedHandle {
    /// The handle owner allocates sequences in the same order as all other compute requests.
    pub fn public_product_n2(&self, sequence: u64, n: &[u8], rows: &[u8]) -> Result<Vec<u8>> {
        let rc = self.execute_ops_wire_v1(&wire(sequence, n, rows)?)?;
        ensure!(
            rc.processed == 1
                && rc.success == 1
                && rc.failed_index == u32::MAX
                && rc.total_writes == 0,
            "AOEM product result mismatch"
        );
        let out = self.compute_result_take_v1("public-product-n2-v1", sequence, 2 * n.len())?;
        ensure!(out.len() == 2 * n.len(), "truncated public product");
        Ok(out)
    }
}
