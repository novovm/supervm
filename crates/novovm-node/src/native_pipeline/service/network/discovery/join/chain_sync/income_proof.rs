//! Portable inclusion of the opaque income record at the current certified head.
//! The policy pin and route are selected independently of the supplied wire.
use super::*;
use crate::native_pipeline::business::nov_privacy::income_checkpoint::Route;
const INCOME_MAGIC: &[u8; 8] = b"NVICPF01";

impl InstalledUcaAuthority {
    /// The transaction cannot select the root. Read the authenticated
    /// projection locally at the same certified block as the income proof.
    pub fn head_payment_projection(
        &self,
        economic_pin: [u8; 32],
        expected: (u64, [u8; 32], [u8; 32]),
    ) -> Result<([u8; 32], [u8; 32])> {
        use crate::native_pipeline::business::nov_privacy::income_checkpoint::ProjectionRecord;
        self.require_economic_domain()?;
        let accepted = self
            .last_accepted
            .context("missing authenticated UCA head")?;
        let height = self.latest_cached_height()?;
        ensure!(
            expected
                == (
                    accepted.point.height,
                    accepted.point.block_hash,
                    accepted.point.state_root
                )
                && height.get() == expected.0,
            "refresh payment head"
        );
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let head = self.certified_head(self.domain, height, policy, &header)?;
        ensure!(
            head.point.state_root == expected.2 && head.point.block_hash == expected.1,
            "payment directory and income heads differ"
        );
        let directory = ProjectionRecord(economic_pin);
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let input =
            OwnedStateInput::capture(&nodes, expected.2, &[directory.access(false)?], BUDGET)?;
        let root = directory.read(&input)?;
        let (chain, genesis) = self.domain;
        let anchor = directory.anchor(chain, genesis, expected.0, expected.1, expected.2, root)?;
        self.confirm_fresh_head(head, policy, &header)?;
        Ok((root, anchor))
    }

    /// Export the encrypted record at the installed UCA head. Never
    /// select the route from a payment or accept an unverified remote head.
    pub fn export_head_income(
        &self,
        route_domain: [u8; 32],
        routing_commitment: [u8; 32],
        modulus: &[u8; 384],
    ) -> Result<Vec<u8>> {
        let accepted = self
            .last_accepted
            .context("missing authenticated UCA head")?;
        let height = self.latest_cached_height()?;
        ensure!(accepted.point.height == height.get(), "refresh UCA head");
        let route = Route {
            domain: route_domain,
            routing_commitment,
            modulus,
        };
        let wire = self.prove_current_income(height, &route)?;
        self.verify_head_income(route_domain, routing_commitment, modulus, &wire)?;
        Ok(wire)
    }

    /// Verify inclusion against the same chain, height, block and root as the
    /// last accepted UCA head. Inclusion does not prove ownership of a routing key.
    pub fn verify_head_income(
        &self,
        route_domain: [u8; 32],
        routing_commitment: [u8; 32],
        modulus: &[u8; 384],
        wire: &[u8],
    ) -> Result<(u64, [u8; 32], [u8; 32], u64, [u8; 768])> {
        let accepted = self
            .last_accepted
            .context("missing authenticated UCA head")?;
        let height = self.latest_cached_height()?;
        ensure!(accepted.point.height == height.get(), "refresh UCA head");
        let route = Route {
            domain: route_domain,
            routing_commitment,
            modulus,
        };
        let (root, block, count, encrypted) = self.verify_current_income(height, &route, wire)?;
        ensure!(
            root == accepted.point.state_root && block == accepted.point.block_hash,
            "income and UCA finality mismatch"
        );
        let ciphertext = encrypted
            .try_into()
            .map_err(|_| anyhow::anyhow!("income ciphertext width"))?;
        Ok((height.get(), block, root, count, ciphertext))
    }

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
    ) -> Result<([u8; 32], [u8; 32], u64, Vec<u8>)> {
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
        Ok((root, head.point.block_hash, count, encrypted))
    }
}
