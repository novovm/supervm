//! Read-only wallet recovery source. A private note leaf contains only the
//! recovery digest. The full ordered ciphertexts live in NVNPAY archive rows.
//! No signed issuance archive exists in the private economic preview.
use super::{
    is_payment_profile, state_tip_readiness, wall_ms, CaptureBudget, DetachedCandidateArchive,
    InstalledNovRecipientState, NovPaymentProofSession, PacketBudget, ParentPoint,
    PaymentAuthority, PrivateNovPaymentRules, StorageDomain,
};
use crate::native_pipeline::{
    business::nov_privacy::note_state::{verify_persisted_payment, PrivateNovBatchStatePlan},
    persistence::PreparedCandidate,
};
use anyhow::{ensure, Context, Result};
use std::{path::Path, sync::Arc};

fn check_height(anchor: u64, boundary: u64, height: u64, tip: u64) -> Result<()> {
    ensure!(
        height > anchor && height >= boundary && height <= tip,
        "private payment outside installed certified payment range"
    );
    Ok(())
}

fn check_review(
    parent: &ParentPoint,
    packet_hash: [u8; 32],
    reviewed: &ParentPoint,
    expected_hash: [u8; 32],
) -> Result<()> {
    ensure!(
        parent == reviewed,
        "private payment differs from reviewed parent"
    );
    ensure!(
        expected_hash != [0; 32] && packet_hash == expected_hash,
        "private payment differs from reviewed transaction"
    );
    Ok(())
}

/// A wallet can select a single slot or review the entire ordered proposal.
/// A partial list must never certify a whole block.
fn selection(
    index: Option<usize>,
    count: u64,
    hashes: Option<&[[u8; 32]]>,
) -> Result<std::ops::Range<usize>> {
    let count = usize::try_from(count)?;
    match index {
        Some(i) => {
            ensure!(
                i < count && hashes.is_none_or(|h| h.len() == 1),
                "invalid payment slot"
            );
            Ok(i..i + 1)
        }
        None => {
            ensure!(
                count > 0 && hashes.is_some_and(|h| h.len() == count),
                "incomplete payment block review"
            );
            Ok(0..count)
        }
    }
}

fn ordered_slot(certified: u64, count: usize, index: usize, budget: PacketBudget) -> Result<()> {
    ensure!(
        count > 0
            && count <= budget.max_transactions
            && u64::try_from(count)? == certified
            && index < count,
        "incomplete or out-of-range retained payment block"
    );
    Ok(())
}

impl InstalledNovRecipientState {
    /// Recover inclusion of the exact locally approved NVNPAY01 transaction.
    /// Supply the SHA-256 of the full signed packet and the exact parent from
    /// protected local review. A public input digest alone omits proof bytes.
    /// Errors leave the payment unresolved and never authorize resubmission.
    pub fn recover_reviewed_private_payment(
        &mut self,
        archive_path: &Path,
        reviewed: &ParentPoint,
        expected_hash: [u8; 32],
        index: usize,
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        packet_budget: PacketBudget,
    ) -> Result<ParentPoint> {
        self.read_reviewed_private_payment_packet(
            archive_path,
            reviewed,
            (index, expected_hash),
            profile,
            packet_budget,
            None,
        )
        .map(|(point, _)| point)
    }

    /// Return the exact packet checked against the review, without reopening
    /// the archive between receipt verification and local output recovery.
    pub fn read_reviewed_private_payment_packet(
        &mut self,
        archive_path: &Path,
        reviewed: &ParentPoint,
        (index, expected_hash): (usize, [u8; 32]),
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        packet_budget: PacketBudget,
        verifier: Option<&mut NovPaymentProofSession>,
    ) -> Result<(ParentPoint, Vec<u8>)> {
        ensure!(expected_hash != [0; 32], "missing private payment hash");
        let height = reviewed
            .height
            .checked_add(1)
            .context("payment height exhausted")?;
        self.replay_archive(
            archive_path,
            (height, Some(index)),
            profile,
            packet_budget,
            Some((reviewed, &[expected_hash])),
            verifier,
        )
    }

    /// Verify one complete payment block in the approved order. Every hash
    /// covers the full signed wire packet. No receipt is released on failure.
    pub fn recover_reviewed_private_payments(
        &mut self,
        archive_path: &Path,
        reviewed: &ParentPoint,
        expected: &[[u8; 32]],
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        packet_budget: PacketBudget,
    ) -> Result<ParentPoint> {
        ensure!(
            !expected.is_empty() && !expected.contains(&[0; 32]),
            "missing private payment hashes"
        );
        let height = reviewed
            .height
            .checked_add(1)
            .context("payment height exhausted")?;
        let (point, _) = self.replay_archive(
            archive_path,
            (height, None),
            profile,
            packet_budget,
            Some((reviewed, expected)),
            None,
        )?;
        Ok(point)
    }

    /// Obtain the canonical packet for local recover_holding / recover_k13_inputs.
    /// Read only the caller-selected detached archive. No discovery, identity
    /// lookup, vote, pipeline submission, header update on disk or key access.
    /// Replay the certified batch before returning any packet. The wallet must
    /// still derive the output's nullifier and check current unspent status.
    pub fn read_included_private_payment_packet(
        &mut self,
        archive_path: &Path,
        height: u64,
        index: usize,
        rules: &PrivateNovPaymentRules<'_>,
        activation: &dyn PaymentAuthority,
        packet_budget: PacketBudget,
    ) -> Result<Vec<u8>> {
        let (_, packet) = self.replay_archive(
            archive_path,
            (height, Some(index)),
            (rules, activation),
            packet_budget,
            None,
            None,
        )?;
        Ok(packet)
    }

    /// Read only the local follower archive, never query a peer by recipient.
    /// This returns public evidence, not authority to spend or a current view key.
    pub fn read_included_enrollment_packet(
        &mut self,
        at: &super::CertifiedNovRecipientAuthority,
        position: novovm_protocol::uca_number::ProofPositionV2,
    ) -> Result<Vec<u8>> {
        use novovm_protocol::uca_number::ProofPositionV2;
        self.check_issuance_head(at)?;
        let height = position.block_height;
        ensure!(
            position.proof_index == ProofPositionV2::RECEIVING
                && position.transaction_index == 0
                && height >= 2
                && height > self.anchor.height
                && height <= at.height,
            "invalid paid receiving position"
        );
        let header = self.archive_header(height)?.header;
        ensure!(
            header.transaction_count() == 1,
            "expected a single enrollment"
        );
        let domain = StorageDomain {
            chain_id: self.chain_id,
            genesis_config_commitment: self.genesis,
            protocol_commitment: self.protocol_commitment,
        };
        let archive =
            DetachedCandidateArchive::open(&self.headers.join("executed-candidates"), domain)?;
        let stored = archive
            .read_finalized_body(header.candidate_id(), header.execution_context())?
            .context("certified enrollment body unavailable")?;
        header.check_recovered_candidate(&stored)?;
        let raw = stored
            .raw_transactions()
            .first()
            .context("missing applicant envelope")?;
        let (_, prefix) = self.read_local_enrollment_reward(at, raw)?;
        ensure!(
            prefix.checked_add(2) == Some(height),
            "wrong receiving height"
        );
        Ok(raw.clone())
    }

    pub(super) fn archive_header(&self, height: u64) -> Result<super::CertifiedStep> {
        // Use the actual authenticated header, never a same-height replacement
        // from the archive. Body replay and persisted-write checks still apply.
        for step in [&self.latest, &self.first_adaptive].into_iter().flatten() {
            if step.header.point().height == height {
                return Ok(step.clone());
            }
        }
        // Re-verify the path through the resident tip. A detached fork must not
        // replace our observed certified parent, even if heights coincide.
        let mut parent = self.anchor;
        let mut selected = None;
        let mut rules = None;
        while parent.height < self.tip.height {
            let next = parent.height.checked_add(1).context("height overflow")?;
            let header = self.cached_execution_header(next, &parent)?;
            let previous = parent;
            parent = header.point();
            ensure!(parent.height == next, "non-contiguous archive header");
            if next == height {
                selected = Some(super::CertifiedStep {
                    parent: previous,
                    previous: rules,
                    header: Arc::new(header),
                });
            } else if next < height {
                rules = Some(super::committed_business_rules(header.execution_context()));
            }
        }
        ensure!(
            parent == self.tip,
            "archive cache differs from installed tip"
        );
        selected.context("archive header unavailable")
    }

    fn payment_header(
        &mut self,
        height: u64,
        (rules, activation): (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    ) -> Result<(ParentPoint, Arc<super::finalized_header::VerifiedHeader>)> {
        self.refresh()?;
        state_tip_readiness(self.minimum, self.tip.height, wall_ms()?)?;
        check_height(
            self.anchor.height,
            activation
                .certificate()
                .map_or(3, |cert| cert.activation.context.height),
            height,
            self.tip.height,
        )?;
        self.verify_private_payment_activation(rules, activation)?;

        let super::CertifiedStep { parent, header, .. } = self.archive_header(height)?;
        ensure!(
            is_payment_profile(header.execution_context())
                && super::committed_business_rules(header.execution_context())
                    == super::private_payment_business_rules(rules, self.protocol_commitment),
            "certified block uses a different payment profile"
        );
        Ok((parent, header))
    }

    /// A retained signed payment can supply the complete body of a one-row
    /// block. Rebuild that candidate from the certified parent, without a
    /// voting store, an archive service, or a new transaction submission.
    pub fn verify_retained_private_payment(
        &mut self,
        raw: &[u8],
        reviewed: &ParentPoint,
        (index, expected_hash): (usize, [u8; 32]),
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        budget: PacketBudget,
        verifier: Option<&mut NovPaymentProofSession>,
    ) -> Result<ParentPoint> {
        ensure!(
            index == 0 && raw.len() <= budget.max_transaction_bytes,
            "expected a single retained B2 payment"
        );
        self.verify_retained_private_batch(
            &[raw],
            reviewed,
            (index, expected_hash),
            profile,
            budget,
            verifier,
        )
    }

    /// Ordered signed NVNPAY01 packets from the receiver's authorized source.
    /// Nothing supplied by the distributor establishes order or finality. Bind
    /// the *entire* plan to the locally verified header before using AOEM.
    pub fn verify_retained_private_batch(
        &mut self,
        rows: &[&[u8]],
        reviewed: &ParentPoint,
        (index, expected_hash): (usize, [u8; 32]),
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        budget: PacketBudget,
        verifier: Option<&mut NovPaymentProofSession>,
    ) -> Result<ParentPoint> {
        use novovm_protocol::private_nov::PrivateNovTransactionV1;
        let (rules, _) = profile;
        ensure!(
            rules.uses_b2(),
            "retained replay requires certified B2 rules"
        );
        let height = reviewed
            .height
            .checked_add(1)
            .context("payment height exhausted")?;
        let (parent, header) = self.payment_header(height, profile)?;
        ordered_slot(header.transaction_count(), rows.len(), index, budget)?;
        let mut remaining = budget.max_bytes;
        for row in rows {
            ensure!(
                !row.is_empty() && row.len() <= budget.max_transaction_bytes,
                "retained payment exceeds row limit"
            );
            remaining = remaining
                .checked_sub(row.len())
                .context("retained payment block exceeds budget")?;
        }
        let raw = rows[index];
        let rules = self.payment_rules_at(rules, parent.state_root, budget)?;
        check_review(
            &parent,
            self.runtime.sha256_v1(raw)?,
            reviewed,
            expected_hash,
        )?;
        let mut ordered = Vec::with_capacity(rows.len());
        for &row in rows {
            let tx = PrivateNovTransactionV1::decode(row, budget.max_transaction_bytes)?;
            let canonical = tx.encode(budget.max_transaction_bytes)?;
            ensure!(canonical == row, "noncanonical retained payment");
            ordered.push(canonical);
        }
        let payment = PrivateNovTransactionV1::decode(raw, budget.max_transaction_bytes)?;
        let context = *header.execution_context();
        let (payments, plan) = PrivateNovBatchStatePlan::new(context, ordered, budget.plan())?;
        header.bind_execution_plan(&plan)?;
        let input = plan.capture(&self.nodes, payment_capture_budget(budget))?;
        let executed =
            NovPaymentProofSession::with_replay_verifier(&self.runtime, verifier, |session| {
                payments.verify_and_stage_bound(
                    input,
                    session,
                    &rules.bind_execution(context)?,
                    &self.runtime,
                )
            })?;
        let candidate = PreparedCandidate::from_private_payment_executed(&executed, budget)?;
        header.check_replayed_candidate(&candidate)?;
        let at = header.point();
        verify_persisted_payment(&self.nodes, at.state_root, &payment)?;
        if self.tip.state_root != at.state_root {
            verify_persisted_payment(&self.nodes, self.tip.state_root, &payment)?;
        }
        Ok(at)
    }

    fn replay_archive(
        &mut self,
        archive_path: &Path,
        (height, index): (u64, Option<usize>),
        (rules, activation): (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        packet_budget: PacketBudget,
        review: Option<(&ParentPoint, &[[u8; 32]])>,
        verifier: Option<&mut NovPaymentProofSession>,
    ) -> Result<(ParentPoint, Vec<u8>)> {
        let (previous, header) = self.payment_header(height, (rules, activation))?;
        let rules = self.payment_rules_at(rules, previous.state_root, packet_budget)?;
        let indices = selection(
            index,
            header.transaction_count(),
            review.map(|(_, hashes)| hashes),
        )?;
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
        let mut selected = Vec::new();
        let single = index.is_some();
        for (offset, index) in indices.enumerate() {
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
            let packet = payment.encode(packet_budget.max_transaction_bytes)?;
            if let Some((reviewed, expected)) = review {
                check_review(
                    &previous,
                    self.runtime.sha256_v1(&packet)?,
                    reviewed,
                    expected[offset],
                )?;
            }
            if single {
                selected = packet;
            }
            // Check each selected insert-only write at the same installed tip.
            verify_persisted_payment(&self.nodes, self.tip.state_root, &payment)?;
        }
        // Replay this same bound candidate against the wallet's authenticated
        // parent, never a second archive lookup or a process-global cache.
        NovPaymentProofSession::with_replay_verifier(&self.runtime, verifier, |session| {
            candidate.verify_replay(
                &self.nodes,
                session,
                &rules,
                packet_budget,
                payment_capture_budget(packet_budget),
            )
        })?;
        candidate.verify_persisted_writes(&store, packet_budget)?;
        Ok((header.point(), selected))
    }
}

fn payment_capture_budget(packet: PacketBudget) -> CaptureBudget {
    CaptureBudget {
        keys: packet.max_access_keys,
        nodes: packet.max_nodes,
        bytes: packet.max_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::{check_height, check_review, ParentPoint};

    #[test]
    fn b2_retained_replay_requires_whole_block_and_exact_slot() {
        let mut budget = super::PacketBudget::default();
        assert!(super::ordered_slot(2, 2, 1, budget).is_ok());
        assert!(super::ordered_slot(2, 1, 0, budget).is_err());
        assert!(super::ordered_slot(1, 2, 0, budget).is_err());
        assert!(super::ordered_slot(2, 2, 2, budget).is_err());
        assert!(super::ordered_slot(0, 0, 0, budget).is_err());
        budget.max_transactions = 1;
        assert!(super::ordered_slot(2, 2, 1, budget).is_err());
    }

    #[test]
    fn payment_archive_batch_requires_exact_coverage() {
        let hashes = [[1; 32], [2; 32]];
        assert_eq!(super::selection(None, 1, Some(&hashes[..1])).unwrap(), 0..1);
        assert!(super::selection(None, 2, Some(&hashes[..1])).is_err());
        assert_eq!(super::selection(None, 2, Some(&hashes)).unwrap(), 0..2);
        assert!(super::selection(None, 3, Some(&hashes)).is_err());
        assert!(super::selection(None, 1, Some(&hashes)).is_err());
        assert!(super::selection(None, 0, Some(&[])).is_err());
        assert!(super::selection(None, 2, None).is_err());
        assert!(super::selection(Some(2), 2, None).is_err());
        assert_eq!(
            super::selection(Some(1), 2, Some(&hashes[..1])).unwrap(),
            1..2
        );
    }

    #[test]
    fn archived_payment_requires_the_exact_review_and_parent() {
        let parent = ParentPoint {
            height: 2,
            block_hash: [1; 32],
            state_root: [2; 32],
            receipt_batch_commitment: [3; 32],
            state_version: 4,
            decision_hash: [5; 32],
        };
        let packet = [6; 32];
        assert!(check_review(&parent, packet, &parent, packet).is_ok());
        assert!(check_review(&parent, packet, &parent, [7; 32]).is_err());
        assert!(check_review(&parent, [0; 32], &parent, [0; 32]).is_err());
        for changed in [
            ParentPoint {
                height: 3,
                ..parent
            },
            ParentPoint {
                block_hash: [0; 32],
                ..parent
            },
            ParentPoint {
                state_root: [0; 32],
                ..parent
            },
            ParentPoint {
                receipt_batch_commitment: [0; 32],
                ..parent
            },
            ParentPoint {
                state_version: 5,
                ..parent
            },
            ParentPoint {
                decision_hash: [0; 32],
                ..parent
            },
        ] {
            assert!(check_review(&changed, packet, &parent, packet).is_err());
        }
    }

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
