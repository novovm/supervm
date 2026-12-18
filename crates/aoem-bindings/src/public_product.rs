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
fn check_product_capability(caps: &serde_json::Value) -> Result<()> {
    ensure!(
        caps.get("compute_public_product_n2_v1_opcode")
            .and_then(serde_json::Value::as_u64)
            == Some(u64::from(OP)),
        "AOEM runtime does not advertise compute.public_product_n2_v1 opcode 103"
    );
    Ok(())
}

impl AoemSharedHandle {
    /// Check both ends before submitting a sequence-consuming operation.
    pub fn require_public_product_n2(&self) -> Result<()> {
        ensure!(
            self.dynlib.compute_result_take_v1.is_some() && self.dynlib.free.is_some(),
            "AOEM public product result lifecycle unavailable"
        );
        check_product_capability(&self.dynlib.capabilities()?)
    }

    /// The handle owner allocates sequences in the same order as all other compute requests.
    pub fn public_product_n2(&self, sequence: u64, n: &[u8], rows: &[u8]) -> Result<Vec<u8>> {
        self.require_public_product_n2()?;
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

#[test]
fn product_requires_exact_runtime_contract() {
    use serde_json::json;
    assert!(check_product_capability(&json!({})).is_err());
    for value in [json!(true), json!("103"), json!(102), json!(359)] {
        assert!(
            check_product_capability(&json!({"compute_public_product_n2_v1_opcode": value}))
                .is_err()
        );
    }
    assert!(check_product_capability(&json!({"compute_public_product_n2_v1_opcode": 103})).is_ok());
}
