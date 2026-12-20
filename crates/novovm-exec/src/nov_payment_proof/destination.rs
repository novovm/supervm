//! Local projection only. A destination cannot authorize issuance or a spend.
use crate::{AoemExecFacade, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Result};
use zeroize::Zeroizing;

#[derive(PartialEq, Eq)]
pub struct ClassicDestination {
    pub public_spend_key: [u8; 32],
    pub public_view_key: [u8; 32],
}

impl AoemExecFacade {
    /// Invoke inside native custody after account, grant and epoch checks.
    /// Never forward a secret through the application or the network.
    /// The caller retains responsibility for sealing and reopening both keys.
    pub fn classic_destination(
        &self,
        spend: &Zeroizing<[u8; 32]>,
        view: &Zeroizing<[u8; 32]>,
    ) -> Result<ClassicDestination> {
        let caps = self.capabilities_json()?;
        ensure!(
            caps["compute_crypto_classic_wallet_destination_v1"] == true
                && caps["compute_crypto_classic_wallet_build_transfer_v1"] == true
                && caps["compute_crypto_classic_wallet_build_transfer_v1_opcode"] == 116,
            "AOEM Classic destination support unavailable"
        );
        // A private session owns precisely one result. Build the final allocation
        // with placeholders so no reallocations or Debug-able ops contain keys.
        let session = self.create_session()?;
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: 116,
            flags: 0,
            reserved: 0,
            key: b"compute.crypto.classic_wallet_build_transfer_v1",
            value: &[0; 80],
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let mut bytes = Zeroizing::new(wire.finish().bytes);
        let start = bytes.len() - 80;
        let payload = &mut bytes[start..];
        payload[..8].copy_from_slice(b"AOWD0001");
        payload[8..16].copy_from_slice(&1u64.to_le_bytes());
        payload[16..48].copy_from_slice(spend.as_slice());
        payload[48..].copy_from_slice(view.as_slice());
        let result = session.execute_ops_wire_v1(&bytes)?;
        drop(bytes);
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "Classic destination rejected"
        );
        let out = session
            .handle
            .compute_result_take_v1("classic-destination", 1, 72)?;
        ensure!(
            out.len() == 72 && &out[..8] == b"AOWP0001",
            "invalid destination frame"
        );
        let public_spend_key = out[8..40].try_into()?;
        let public_view_key = out[40..].try_into()?;
        ensure!(
            public_spend_key != [0; 32]
                && public_view_key != [0; 32]
                && public_spend_key != public_view_key,
            "invalid destination keys"
        );
        Ok(ClassicDestination {
            public_spend_key,
            public_view_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a pinned isolated AOEM Classic runtime"]
    fn isolated_destination_reopens_with_same_keys() -> Result<()> {
        use anyhow::Context;
        use sha2::{Digest, Sha256};
        let path = std::env::var_os("NOV_CLASSIC_TEST_LIBRARY").context("missing library")?;
        let digest = std::env::var("NOV_CLASSIC_TEST_SHA256")?;
        let open = || -> Result<AoemExecFacade> {
            ensure!(
                format!("{:x}", Sha256::digest(std::fs::read(&path)?)) == digest,
                "wrong isolated runtime"
            );
            AoemExecFacade::open(&path, Default::default())
        };
        let key = || -> Result<_> {
            let mut bytes = Zeroizing::new([0u8; 32]);
            loop {
                getrandom::getrandom(bytes.as_mut())
                    .map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
                if bytes[31] < 16 && *bytes != [0; 32] {
                    return Ok(bytes);
                }
            }
        };
        let (spend, view) = (key()?, key()?);
        let first = open()?.classic_destination(&spend, &view)?;
        let host = open()?;
        assert!(host.classic_destination(&spend, &view)? == first);
        assert!(host.classic_destination(&spend, &spend).is_err());
        assert!(host
            .classic_destination(&spend, &Zeroizing::new([0; 32]))
            .is_err());
        let changed = host.classic_destination(&spend, &key()?)?;
        assert!(first.public_spend_key == changed.public_spend_key);
        assert!(first.public_view_key != changed.public_view_key);
        Ok(())
    }
}
