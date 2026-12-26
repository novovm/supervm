//! Homogeneous qualification only. No peer is assumed to retain inputs.
//! Announce once while the local candidate executes. A lost or rejected hint
//! never disables the normal signed proposal, RequestBody or archive repair.
use super::*;

use novovm_protocol::nov_network as net;

fn pinned_reference_domain(chain: u64, genesis: Hash, protocol: Hash, validators: Hash) -> bool {
    net::ISOLATED_V4
        && chain == net::CHAIN_ID
        && genesis == net::GENESIS
        && protocol == net::PROTOCOL
        && validators == net::VALIDATOR_SET
}

impl NativeLifecycle {
    pub(super) fn application_hints_enabled(&self) -> bool {
        let c = self.context();
        self.legacy_application_hints_enabled()
            || (cfg!(feature = "consensus-qualification")
                && pinned_reference_domain(
                    c.chain_id,
                    c.genesis_config_commitment,
                    c.protocol_commitment,
                    c.validator_set_hash,
                ))
    }

    // Keep the separate archive continuation experiment confined to its original domain.
    pub(super) fn legacy_application_hints_enabled(&self) -> bool {
        cfg!(feature = "consensus-qualification")
            && self.context().chain_id == 7_875_411_804
            && std::env::var("NOVOVM_ABCD_NUAP_REFERENCE").as_deref() == Ok("1")
    }

    pub(crate) fn application_reference_budget(&self) -> usize {
        self.codec.body_bytes
    }

    pub(crate) fn promoted_application_ready(&mut self, body: &Arc<Message>) -> bool {
        self.bodies.promoted_application_ready(body)
    }

    pub(crate) fn announce_application(&mut self, body: &Arc<Message>, ids: &[Hash]) {
        if !self.application_hints_enabled() {
            return;
        }
        let Message::Body {
            context,
            raw_transactions,
        } = body.as_ref()
        else {
            return;
        };
        let Some(body_id) = self.bodies.retained_id(body) else {
            return;
        };
        if raw_transactions.len() != ids.len() {
            return;
        }
        let hint = Message::ApplicationBodyReference {
            context: *context,
            body_id,
            transactions: ids.to_vec(),
        };
        let Ok(prepared) = self.channel.prepare(&hint) else {
            return;
        };
        for peer in 0..self.peers.len() {
            if self.enqueue(peer, prepared.clone()) {
                self.application_references_sent += 1;
            }
        }
    }

    // Only untrusted ID lists are kept here. The existing offers/future_offers
    // own every verified proposal and its promotion. Never infer a round from
    // packet arrival. One locator per authenticated peer and height, all ID
    // lists together share the decoder's single body budget.
    pub(in crate::native_pipeline::consensus) fn retain_application_hint(
        &mut self,
        source: Hash,
        message: Arc<Message>,
    ) {
        let Message::ApplicationBodyReference {
            context,
            body_id,
            transactions,
        } = message.as_ref()
        else {
            return;
        };
        let height = self.context().height;
        if !matches!(context.height.checked_sub(height), Some(0 | 1)) {
            return;
        }
        self.retire_application_hints(height);
        let mut used = transactions.len();
        let mut replace = None;
        for (i, (peer, held)) in self.application_hints.iter().enumerate() {
            let Message::ApplicationBodyReference {
                context: old,
                body_id: id,
                transactions: rows,
            } = held.as_ref()
            else {
                unreachable!()
            };
            if *peer == source && old.height == context.height {
                if old.height == height && self.progress.wants_application_body(source, *id) {
                    return;
                }
                replace = Some(i);
            } else {
                used = used.saturating_add(rows.len());
            }
        }
        if used > self.codec.body_bytes / std::mem::size_of::<Hash>() {
            return;
        }
        crate::native_pipeline::profile::delivery_event(
            if context.height > height {
                "nuap_next_hint"
            } else {
                "nuap_current_hint"
            },
            context.height,
            source,
            *body_id,
            0,
        );
        self.application_references_received += 1;
        if let Some(i) = replace {
            self.application_hints[i] = (source, message);
        } else {
            self.application_hints.push((source, message));
        }
    }

    fn retire_application_hints(&mut self, height: u64) {
        self.application_hints.retain(|(_, hint)| {
            matches!(hint.as_ref(),
            Message::ApplicationBodyReference { context, .. } if context.height >= height)
        });
    }

    fn ready_hint(&self, source: Hash, hint: &Message) -> Option<Hash> {
        let Message::ApplicationBodyReference {
            context, body_id, ..
        } = hint
        else {
            return None;
        };
        (context.height == self.context().height
            && self.progress.wants_application_body(source, *body_id))
        .then_some(*body_id)
    }

    // Permit at most one RPC resolution turn per height/round, even with
    // repeated hostile locators. Do not defer any other peer's recovery.
    pub(super) fn defer_application_request(&mut self, source: Hash, id: Hash) -> bool {
        let position = (self.context().height, self.round());
        if self.application_deferred == Some(position)
            || !self
                .application_hints
                .iter()
                .any(|(peer, hint)| *peer == source && self.ready_hint(source, hint) == Some(id))
        {
            return false;
        }
        self.application_deferred = Some(position);
        true
    }

    pub(crate) fn take_application_hint(&mut self) -> Option<Arc<Message>> {
        if self.application_hints.is_empty() {
            return None;
        }
        let height = self.context().height;
        self.retire_application_hints(height);
        let (index, id) = self
            .application_hints
            .iter()
            .enumerate()
            .find_map(|(i, (peer, hint))| self.ready_hint(*peer, hint).map(|id| (i, id)))?;
        let (source, hint) = self.application_hints.swap_remove(index);
        if self.bodies.response(id, &self.progress).is_some() {
            return None;
        }
        crate::native_pipeline::profile::delivery_event(
            "nuap_hint_selected",
            height,
            source,
            id,
            0,
        );
        Some(hint)
    }

    pub(crate) fn resolve_application_hint(
        &mut self,
        body: &Arc<Message>,
        id: Hash,
        pipeline: &CandidatePipeline,
        facts: &[&crate::native_pipeline::pipeline::AdmittedTransfer],
    ) {
        match self
            .bodies
            .offer_application_reference(body, id, &self.progress, pipeline, facts)
        {
            Ok(true) => self.application_references_reused += 1,
            Ok(false) => {}
            Err(_) => self
                .rejections
                .record(&mut self.rejected_messages, |r| &mut r.reference_body),
        }
    }
}

#[test]
fn reference_domain_requires_the_entire_isolated_context() {
    let valid = pinned_reference_domain;
    assert_eq!(
        valid(
            net::CHAIN_ID,
            net::GENESIS,
            net::PROTOCOL,
            net::VALIDATOR_SET
        ),
        net::ISOLATED_V4
    );
    assert!(!valid(
        net::CHAIN_ID ^ 1,
        net::GENESIS,
        net::PROTOCOL,
        net::VALIDATOR_SET
    ));
    for index in 0..3 {
        let mut ctx = [net::GENESIS, net::PROTOCOL, net::VALIDATOR_SET];
        ctx[index][0] ^= 1;
        assert!(!valid(net::CHAIN_ID, ctx[0], ctx[1], ctx[2]));
    }
}
