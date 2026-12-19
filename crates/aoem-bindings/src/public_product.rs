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
            && rows.len().is_multiple_of(2 * n.len()),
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
        // Cache only the immutable ABI of this loaded library. Every
        // dispatch still checks the current privacy entitlement in AOEM.
        if self.dynlib.public_product_abi.get().is_none() {
            ensure!(
                self.dynlib.supports_compute_result_take_v1(),
                "AOEM public product result lifecycle unavailable"
            );
            check_product_capability(&self.dynlib.capabilities()?)?;
            let _ = self.dynlib.public_product_abi.set(());
        }
        Ok(())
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

/// Use the shipped dynamic library and only public ciphertexts. A valid
/// reduction must succeed first so missing opcodes cannot pass negatives.
#[test]
#[ignore = "requires NOVOVM_AOEM_TEST_LIBRARY and NOVOVM_PRODUCT_VECTOR"]
fn real_encrypted_income_product() -> Result<()> {
    use std::{env, fs, sync::Arc};
    let library = fs::canonicalize(env::var("NOVOVM_AOEM_TEST_LIBRARY")?)?;
    let data = fs::read(env::var("NOVOVM_PRODUCT_VECTOR")?)?;
    ensure!(data.len() == 384 + 4 * 768, "wrong product vector length");
    let (n, payload) = data.split_at(384);
    let (rows, expected) = payload.split_at(3 * 768);
    let dll = Arc::new(unsafe { super::AoemDyn::load(library)? });
    let ctx = super::AoemDyn::create_shared_handle_with_ingress_workers(dll, None)?;
    let product = ctx.public_product_n2(1, n, rows)?;
    assert_eq!(product, expected);
    assert!(ctx
        .compute_result_take_v1("public-product-n2-v1", 1, 768)
        .is_err());
    let mut bad = rows.to_vec();
    bad[768..1536].fill(0);
    assert!(ctx.public_product_n2(2, n, &bad).is_err());
    assert!(ctx
        .compute_result_take_v1("public-product-n2-v1", 2, 768)
        .is_err());
    bad[1152..1536].copy_from_slice(n);
    assert!(ctx.public_product_n2(3, n, &bad).is_err());
    assert!(ctx
        .compute_result_take_v1("public-product-n2-v1", 3, 768)
        .is_err());
    let first = ctx.public_product_n2(4, n, &rows[..1536])?;
    let tail = [first.as_slice(), &rows[1536..]].concat();
    assert_eq!(ctx.public_product_n2(5, n, &tail)?, expected);
    Ok(())
}

/// Qualification bridge for the linked proof driver. Ciphertexts only.
/// Never overwrite a prior result or report success on an empty batch.
#[test]
#[ignore = "requires installed AOEM and verified public income inputs"]
fn linked_credit_products() -> Result<()> {
    use std::{env, fs, io::Write, sync::Arc};
    let library = fs::canonicalize(env::var("NOVOVM_AOEM_TEST_LIBRARY")?)?;
    let dir = fs::canonicalize(env::var("NOVOVM_PRODUCT_DIRECTORY")?)?;
    let data = fs::read(dir.join("credits.bin"))?;
    const ROW: usize = 384 + 2 * 768;
    ensure!(
        !data.is_empty() && data.len() % ROW == 0,
        "invalid credit inputs"
    );
    let dll = Arc::new(unsafe { super::AoemDyn::load(library)? });
    let ctx = super::AoemDyn::create_shared_handle_with_ingress_workers(dll, None)?;
    let mut products = Vec::new();
    for (seq, row) in data.as_chunks::<ROW>().0.iter().enumerate() {
        let (n, ciphertexts) = row.split_at(384);
        products.extend(ctx.public_product_n2(u64::try_from(seq)? + 1, n, ciphertexts)?);
    }
    fs::File::create_new(dir.join("products.bin"))?.write_all(&products)?;
    Ok(())
}
