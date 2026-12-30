//! Combine independent client requests inside the existing bounded admission
//! slot. The next ordinary receive turn supplies a neighbour or ends the batch.
//! No timer, second pool, client acknowledgement or authority is introduced.
use super::*;
use crate::native_pipeline::consensus::statement::ParentPoint;
use crate::native_pipeline::persistence::PacketBudget;
use novovm_protocol::private_nov::PrivateNovTransactionV1;
use std::{collections::BTreeSet, sync::Weak, task::Poll};

#[derive(Default)]
pub(super) enum Collection {
    #[default]
    Start,
    Growing(Window),
    Packed,
    Submitted(Weak<Message>),
    Separate,
}

pub(super) struct Window {
    parent: ParentPoint,
    chain: u64,
    genesis: Hash,
    bytes: usize,
    inputs: BTreeSet<Hash>,
    outputs: BTreeSet<Hash>,
}

impl Window {
    pub(super) fn new(parent: ParentPoint, chain: u64, genesis: Hash, bytes: usize) -> Self {
        Self {
            parent,
            chain,
            genesis,
            bytes,
            inputs: BTreeSet::new(),
            outputs: BTreeSet::new(),
        }
    }

    // A cheap shape filter only. The normal plan, AOEM and persisted result
    // still independently recheck every signature, proof and state access.
    pub(super) fn admit(&mut self, row: &[u8]) -> bool {
        let Some(left) = self.bytes.checked_sub(row.len()) else {
            return false;
        };
        if !PrivateNovTransactionV1::has_wire_tag(row) {
            return false;
        }
        let Ok(tx) =
            PrivateNovTransactionV1::decode(row, PacketBudget::default().max_transaction_bytes)
        else {
            return false;
        };
        let p = &tx.public;
        if p.chain_id != self.chain
            || p.genesis != self.genesis
            || p.anchor_height != self.parent.height
            || p.anchor_block_hash != self.parent.block_hash
            || p.anchor_state_root != self.parent.state_root
            || p.nullifiers.len() != 1
            || p.outputs.len() != 3
            || self.inputs.contains(&p.nullifiers[0])
            || p.outputs
                .iter()
                .any(|out| self.outputs.contains(&out.note_commitment))
        {
            return false;
        }
        self.inputs.insert(p.nullifiers[0]);
        self.outputs
            .extend(p.outputs.iter().map(|out| out.note_commitment));
        self.bytes = left;
        true
    }
}

impl RpcLifecycle {
    fn keep_payment(
        &mut self,
        source: Arc<Message>,
        index: usize,
        state: Collection,
        progress: bool,
    ) {
        self.admission.payment = state;
        self.incoming = Some((source, index));
        self.admission.made_progress |= progress;
    }

    pub(super) fn admit_client_payments(
        &mut self,
        mut source: Arc<Message>,
        index: usize,
    ) -> Result<()> {
        let Message::Transactions {
            scope,
            raw_transactions: rows,
        } = source.as_ref()
        else {
            anyhow::bail!("missing native payment source")
        };
        let mut state = std::mem::take(&mut self.admission.payment);
        let parent = self.node.controller.parent();
        let limits = self.node.controller.payment_limits();
        let packet = PacketBudget::default();
        let max_rows = self
            .batch_size
            .min(limits.transactions)
            .min(packet.max_transactions);
        match state {
            Collection::Start
                if rows.len() == 1
                    && max_rows > 1
                    && self.b2_active()
                    && self.node.controller.is_local_leader()? =>
            {
                let mut window = Window::new(
                    parent,
                    scope.chain_id,
                    scope.genesis,
                    limits.body_bytes.min(packet.max_bytes),
                );
                if window.admit(&rows[0]) {
                    self.keep_payment(source, 0, Collection::Growing(window), true);
                    return Ok(());
                }
            }
            Collection::Growing(mut window) => {
                let next = self.node.controller.next_client_payment();
                if window.parent == parent
                    && rows.len() < max_rows
                    && next.is_some_and(|row| window.admit(row))
                {
                    let row = next.expect("checked next payment").to_vec();
                    let Message::Transactions {
                        raw_transactions, ..
                    } = Arc::make_mut(&mut source)
                    else {
                        unreachable!()
                    };
                    raw_transactions.push(row);
                    let full = raw_transactions.len() == max_rows || window.bytes == 0;
                    let _ = self
                        .node
                        .controller
                        .take_client_transactions()
                        .context("lost payment source")?;
                    self.keep_payment(
                        source,
                        0,
                        if full {
                            Collection::Packed
                        } else {
                            Collection::Growing(window)
                        },
                        true,
                    );
                    return Ok(());
                }
                state = Collection::Packed;
            }
            Collection::Submitted(ref offered) => {
                match self.node.controller.payment_preparation(offered) {
                    Poll::Pending => {
                        self.keep_payment(source, 0, state, false);
                        return Ok(());
                    }
                    Poll::Ready(false) => {
                        self.admission.incoming_origin = None;
                        self.admission.made_progress = true;
                        return Ok(());
                    }
                    Poll::Ready(true) => state = Collection::Separate,
                }
            }
            _ => {}
        }
        let grouped = matches!(state, Collection::Packed) && rows.len() > 1;
        let end = if matches!(state, Collection::Separate) {
            index + 1
        } else {
            rows.len()
        };
        let selected = rows.get(index..end).context("invalid payment cursor")?;
        let result = self.payment_candidate(selected).and_then(|(_, candidate)| {
            let queued = self.node.controller.offer(&candidate)?;
            Ok((queued, Arc::downgrade(&candidate)))
        });
        match result {
            Ok((false, _)) => {
                self.admission.backpressured_polls =
                    self.admission.backpressured_polls.saturating_add(1);
                self.keep_payment(source, index, state, false);
                return Ok(());
            }
            Ok((true, offered)) if grouped => {
                self.keep_payment(source, 0, Collection::Submitted(offered), true);
                return Ok(());
            }
            Err(_) if grouped => {
                // Never split an explicitly submitted batch. Only these rows
                // have independent source boundaries, one per client request.
                self.keep_payment(source, 0, Collection::Separate, true);
                return Ok(());
            }
            Err(_) => {
                self.gossip_rejected = self.gossip_rejected.saturating_add(selected.len() as u64)
            }
            Ok(_) => {}
        }
        if end < rows.len() {
            self.keep_payment(source, end, Collection::Separate, true);
        } else {
            self.admission.incoming_origin = None;
            self.admission.made_progress = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b2_coalesce_preserves_conflicts_anchor_and_capacity() -> Result<()> {
        use novovm_protocol::{
            private_nov::{recovery_digest, PrivateNovOutputV1, PrivateNovPublicInputsV1},
            private_nov_b2::{proof_bytes_for_depth, Authorization},
            uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
        };
        let parent = ParentPoint {
            height: 8,
            block_hash: [1; 32],
            state_root: [2; 32],
            receipt_batch_commitment: [3; 32],
            state_version: 4,
            decision_hash: [5; 32],
        };
        // Structural inputs only. This filter cannot confer proof validity.
        let receipt = vec![0; proof_bytes_for_depth(16).unwrap()];
        let auth = Authorization {
            public_key: &[7; MLDSA65_PUBLIC_KEY_BYTES],
            signature: &[0; MLDSA65_SIGNATURE_BYTES],
            receipt: &receipt,
        }
        .encode_controller()
        .map_err(anyhow::Error::msg)?;
        let packet = |id: u8, start: u8, root| {
            PrivateNovTransactionV1 {
                public: PrivateNovPublicInputsV1 {
                    chain_id: 19,
                    genesis: [6; 32],
                    anchor_height: parent.height,
                    anchor_block_hash: parent.block_hash,
                    anchor_state_root: root,
                    effect_contract: [9; 32],
                    nullifiers: vec![[id; 32]],
                    outputs: (start..start + 3)
                        .map(|i| PrivateNovOutputV1 {
                            note_commitment: [i; 32],
                            recovery_ciphertext_digest: recovery_digest(&[1]),
                        })
                        .collect(),
                },
                proof: &auth,
                recovery_ciphertexts: vec![&[1]; 3],
            }
            .encode(PacketBudget::default().max_transaction_bytes)
        };
        let first = packet(1, 10, parent.state_root)?;
        let mut w = Window::new(parent, 19, [6; 32], first.len() * 2);
        assert!(w.admit(&first));
        assert!(!w.admit(&packet(1, 20, parent.state_root)?));
        assert!(!w.admit(&packet(2, 12, parent.state_root)?));
        assert!(!w.admit(&packet(2, 20, [7; 32])?));
        assert!(!w.admit(b"NUAP"));
        assert!(w.admit(&packet(2, 20, parent.state_root)?));
        assert!(!w.admit(&packet(3, 30, parent.state_root)?));
        Ok(())
    }
}
