//! Homogeneous ABCD qualification only. No peer is assumed to retain inputs.
//! Announce once while the local candidate executes. A lost or rejected hint
//! never disables the normal signed proposal, RequestBody or archive repair.
use super::*;

impl NativeLifecycle {
    pub(super) fn application_hints_enabled(&self) -> bool {
        cfg!(feature = "consensus-qualification")
            && self.context().chain_id == 7_875_411_804
            && std::env::var("NOVOVM_ABCD_NUAP_REFERENCE").as_deref() == Ok("1")
    }

    pub(crate) fn application_reference_budget(&self) -> usize {
        self.codec.body_bytes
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

    fn hint_key(&self) -> Option<(Hash, Hash)> {
        let (round, incoming) = self.application_hint.as_ref()?;
        let Message::ApplicationBodyReference {
            context, body_id, ..
        } = incoming.message.as_ref()
        else {
            return None;
        };
        (*round == self.round() && context.height == self.context().height)
            .then_some((self.peers[incoming.peer], *body_id))
    }

    // Permit at most one RPC resolution turn per height/round, even with
    // repeated hostile locators. Do not defer any other peer's recovery.
    pub(super) fn defer_application_request(&mut self, source: Hash, id: Hash) -> bool {
        let position = (self.context().height, self.round());
        if self.application_deferred == Some(position) || self.hint_key() != Some((source, id)) {
            return false;
        }
        self.application_deferred = Some(position);
        true
    }

    pub(crate) fn take_application_hint(&mut self) -> Option<Arc<Message>> {
        let Some((source, id)) = self.hint_key() else {
            self.application_hint = None;
            return None;
        };
        if !self
            .progress
            .missing_bodies()
            .any(|key| key == (source, id))
        {
            return None;
        }
        let (_, incoming) = self.application_hint.take()?;
        if self.bodies.response(id, &self.progress).is_some() {
            return None;
        }
        Some(incoming.message)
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
