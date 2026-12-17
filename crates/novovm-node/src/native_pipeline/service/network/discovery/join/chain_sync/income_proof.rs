//! Portable inclusion of the opaque income record at the current certified head.
//! The policy pin and route are selected independently of the supplied wire.
use super::*;
use crate::native_pipeline::business::nov_privacy::income_checkpoint::Route;
const INCOME_MAGIC: &[u8; 8] = b"NVICPF01";

impl InstalledUcaAuthority {
    pub(crate) fn prove_current_income(
        &self,
        height: NonZeroU64,
        route: &Route<'_>,
    ) -> Result<Vec<u8>> {
        self.require_economic_domain()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let head = self.certified_head(self.domain, height, policy, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let input = OwnedStateInput::capture(
            &nodes,
            head.point.state_root,
            &route.declarations(false)?,
            BUDGET,
        )?;
        route.read(&input)?;
        let wire = encode_proof(
            INCOME_MAGIC,
            UcaOriginV1 {
                height: height.get(),
                index: 0,
            },
            &header,
            &input.encode_witness(BUDGET)?,
        )?;
        self.confirm_fresh_head(head, policy, &header)?;
        Ok(wire)
    }
    pub(crate) fn verify_current_income(
        &self,
        height: NonZeroU64,
        route: &Route<'_>,
        wire: &[u8],
    ) -> Result<([u8; 32], u64, Vec<u8>)> {
        self.require_economic_domain()?;
        let (origin, header, witness) = decode_proof(INCOME_MAGIC, wire)?;
        ensure!(
            origin.height == height.get() && origin.index == 0,
            "unexpected income checkpoint position"
        );
        let policy = EvidencePolicy::Current(None);
        let head = self.certified_head(self.domain, height, policy, header)?;
        let root = head.point.state_root;
        let input =
            OwnedStateInput::from_witness(root, &route.declarations(false)?, witness, BUDGET)?;
        let (count, encrypted) = route.read(&input)?;
        self.confirm_fresh_head(head, policy, header)?;
        Ok((root, count, encrypted))
    }
}
