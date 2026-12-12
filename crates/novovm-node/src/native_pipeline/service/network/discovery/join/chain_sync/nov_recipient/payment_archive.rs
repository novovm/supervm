//! Read-only wallet recovery source. A private note leaf contains only the
//! recovery digest. The full ordered ciphertexts live in NVNPAY archive rows.
//! No signed issuance archive exists in the private economic preview.
use super::{
    is_payment_profile, state_tip_readiness, wall_ms, BusinessActivationConfig,
    DetachedCandidateArchive, InstalledNovRecipientState, PacketBudget, PrivateNovPaymentRules,
    StorageDomain,
};
use crate::native_pipeline::business::nov_privacy::note_state::verify_private_nov_persisted_writes;
use anyhow::{ensure, Context, Result};
use std::path::Path;

fn check_height(anchor: u64, boundary: u64, height: u64, tip: u64) -> Result<()> {
    ensure!(
        height > anchor && height >= boundary && height <= tip,
        "private payment outside installed certified payment range"
    );
    Ok(())
}

impl InstalledNovRecipientState {
    /// Obtain the canonical packet for local recover_holding / recover_k13_inputs.
    /// Read only the caller-selected detached archive. No discovery, identity
    /// lookup, vote, pipeline submission, header update on disk or key access.
    /// Inclusion only. No proof or asset admission verdict. The wallet must
    /// derive the output's own nullifier locally and check unspent status.
    /// Full execution replay remains a separate mandatory verification path.
    pub fn read_included_private_payment_packet(
        &mut self,
        archive_path: &Path,
        height: u64,
        index: usize,
        rules: &PrivateNovPaymentRules<'_>,
        activation: &BusinessActivationConfig,
        packet_budget: PacketBudget,
    ) -> Result<Vec<u8>> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        check_height(
            self.anchor.height,
            activation.activation.context.height,
            height,
            self.tip.height,
        )?;
        self.verify_private_payment_activation(rules, activation)?;

        // Re-verify the path through the resident tip. A detached fork must not
        // replace our observed certified parent, even if heights coincide.
        let mut parent = self.anchor;
        let mut selected = None;
        while parent.height < self.tip.height {
            let next = parent.height.checked_add(1).context("height overflow")?;
            let header = self.cached_execution_header(next, &parent)?;
            parent = header.point();
            ensure!(
                parent.height == next,
                "non-contiguous private payment header"
            );
            if next == height {
                selected = Some(header);
            }
        }
        ensure!(
            parent == self.tip,
            "private payment cache differs from installed tip"
        );
        let header = selected.context("private payment header unavailable")?;
        ensure!(
            is_payment_profile(header.execution_context())
                && header.execution_context().effect_contract == rules.effect_contract(),
            "certified block uses a different payment profile"
        );
        ensure!(
            u64::try_from(index)? < header.transaction_count(),
            "payment index outside block"
        );
        let domain = StorageDomain {
            chain_id: self.chain_id,
            genesis_config_commitment: self.genesis,
            protocol_commitment: self.protocol_commitment,
        };
        let store = DetachedCandidateArchive::open(archive_path, domain)?;
        // load_records reconstructs the ordered raw transaction plan and
        // validates its commitment, document digest, receipt batch and codec.
        let candidate = store
            .read_private_payment(header.candidate_id(), packet_budget)?
            .context("missing private payment archive body")?;
        candidate.bind_certified_header(&header)?;
        let payment = candidate
            .payment(index, packet_budget.max_transaction_bytes)?
            .context("private payment body unavailable")?;
        ensure!(
            candidate.receipt(index) == Some(payment.public.digest()?),
            "payment receipt mismatch"
        );
        let context = header.execution_context();
        let public = &payment.public;
        ensure!(
            public.chain_id == self.chain_id
                && public.genesis == self.genesis
                && public.anchor_height == context.parent_height
                && public.anchor_block_hash == context.parent_block_hash
                && public.anchor_state_root == context.parent_state_root
                && public.effect_contract == context.effect_contract,
            "archived payment differs from certified parent"
        );
        // Input spent markers and destination recovery digests are insert-only.
        // Both roots must still supply them. Never infer a spendable balance.
        verify_private_nov_persisted_writes(&store, header.point().state_root, public)?;
        verify_private_nov_persisted_writes(&self.nodes, self.tip.state_root, public)?;
        Ok(payment.encode(packet_budget.max_transaction_bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::check_height;

    #[test]
    fn payment_archive_requires_certified_active_successor() {
        assert!(check_height(10, 12, 10, 15).is_err());
        assert!(check_height(10, 12, 11, 15).is_err());
        assert!(check_height(10, 12, 12, 15).is_ok());
        assert!(check_height(10, 12, 15, 15).is_ok());
        assert!(check_height(10, 12, 16, 15).is_err());
        assert!(check_height(10, 16, 15, 15).is_err());
        assert!(check_height(u64::MAX, 1, u64::MAX, u64::MAX).is_err());
    }
}
