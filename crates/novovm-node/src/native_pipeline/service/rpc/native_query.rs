//! Native binary reads of the existing verified projection and AOEM state owner.
//! No JSON conversion, new authoritative store, or transport-finality inference.
use super::*;
use novovm_protocol::native_query::{
    Answer, ConsensusProposalStatus, ProposalObservation, Query, QueryError, Response, Status,
};
mod identity;
pub(in crate::native_pipeline::service) use identity::{AuthorityAccessV1, AuthorityReadV1};
mod receipt_proofs;
mod state_nodes;
mod uca;
pub(super) use receipt_proofs::ArchiveQueries;
use receipt_proofs::ProofKind;
pub(super) use state_nodes::StateNodeQueries;
pub(super) use uca::{UcaBatchStateRead, UcaCaptureStats, UcaQueries, UcaReadResult};

impl RpcLifecycle {
    fn recent_receipt(&self, hash: Hash) -> ReceiptState {
        self.receipts.get(&hash).copied().unwrap_or_else(|| {
            if self.pending.contains_key(&hash) {
                ReceiptState::Received
            } else {
                ReceiptState::NotRecent
            }
        })
    }

    pub(super) fn receipt_status_json(&self, hash: Hash) -> Value {
        if let Some(receipt) = self.application_receipts.get(&hash) {
            return application::receipt_json(hash, receipt);
        }
        match self.recent_receipt(hash) {
            ReceiptState::Received => self.pending_status(hash),
            ReceiptState::NotRecent => json!({"tx_hash":hex(&hash),"state":"not_in_recent_index",
                "finalized":false,"lookup_complete":false,"indexed_height":self.indexed_height}),
            ReceiptState::RejectedNonce => json!({"tx_hash":hex(&hash),"state":"rejected_nonce",
                "finalized":false,"executed":false}),
            ReceiptState::Finalized {
                success,
                nonce_after,
                charged_fee,
                height,
                block_hash,
            } => {
                json!({"tx_hash":hex(&hash),"state":if success {"finalized_success"} else {"finalized_business_failure"},
                    "executed":true,"success":success,"nonce_after":nonce_after,
                    "charged_fee":charged_fee.to_string(),"block_height":height,"block_hash":hex(&block_hash),
                    "finalized":true,"finality_kind":"BFT_durable","proof_verified":false})
            }
        }
    }

    fn native_status(&self) -> Status {
        let core = &self.node.controller;
        let parent = core.parent();
        Status {
            height: parent.height,
            block_hash: parent.block_hash,
            state_root: parent.state_root,
            receipt_batch_commitment: parent.receipt_batch_commitment,
            state_version: parent.state_version,
            indexed_height: self.indexed_height,
            current_height: core.context().height,
            round: core.round(),
            recovering: core.is_recovering(),
            projection_failed: self.projection_error.is_some(),
            pending: self.pending.len() as u64,
            apfl_rows: core.apfl_execution_rows(),
            integer_rows: core.integer_execution().0,
            integer_plans: core.integer_execution().1,
            rejected_inputs: self.gossip_rejected,
        }
    }

    pub(super) fn consensus_proposal_status(
        &self,
        height: u64,
        round: u64,
        hash: Hash,
        include_progress: bool,
    ) -> Result<Answer> {
        let core = &self.node.controller;
        let current_height = core.context().height;
        let current_round = core.round();
        let matches = |position: Position| {
            position.height == height
                && position.round == round
                && position.parent == core.parent()
                && position.source.is_none()
        };
        let observation = if (height, round) == (current_height, current_round) {
            Some(ProposalObservation {
                in_pending_pool: self.pending.contains_key(&hash),
                selection_gate: self
                    .selection_diagnostic
                    .filter(|s| matches(s.position))
                    .map(|s| s.reason.to_owned()),
                in_local_offer: self
                    .offer
                    .as_ref()
                    .filter(|offer| matches(offer.position))
                    .map(|offer| offer.hashes.contains(&hash)),
                candidate: core.current_local_proposal(hash)?,
            })
        } else {
            None
        };
        let status = ConsensusProposalStatus {
            current_height,
            current_round,
            observation,
        };
        Ok(if include_progress {
            Answer::ConsensusProposalProgress {
                progress: status
                    .observation
                    .as_ref()
                    .map(|_| core.proposal_progress()),
                status,
            }
        } else {
            Answer::ConsensusProposal(status)
        })
    }

    /// At most one request/turn; bounded replies share the original socket.
    /// During recovery only status is observable, never an unverified head's
    /// receipt projection. Public balance and direct spend state queries are retired.
    pub(super) fn poll_native_query(&mut self, now: Instant) -> Result<()> {
        let _span = crate::native_pipeline::profile::span(
            crate::native_pipeline::profile::Phase::NativeQuery,
        );
        self.uca_queries.poll(&self.node.pipeline, now);
        self.archive_queries.poll(&self.node, now);
        self.state_node_queries.poll(&self.node, now);
        let Some((peer, request)) = self.node.controller.take_client_query(now) else {
            return Ok(());
        };
        let identity = if matches!(
            &request.query,
            Query::FinalizedBody(_) | Query::FinalizedApplicationReference(_)
        ) {
            self.node
                .controller
                .client_query_peer_id(peer)
                .map(str::to_owned)
        } else {
            None
        };
        let answer = self.answer_authenticated_query(&request.query, identity.as_deref(), now)?;
        self.node
            .controller
            .reply_client_query(peer, Response { request, answer }, now)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn answer_carrier_query(
        &mut self,
        query: &Query,
        peer_id: Option<&str>,
        now: Instant,
    ) -> Result<Answer> {
        match query {
            Query::Status
            | Query::ReceiptProof(_)
            | Query::FinalizedHeader(_)
            | Query::FinalizedBody(_)
            | Query::FinalizedApplicationReference(_)
            | Query::UcaOriginMaterial { .. }
            | Query::UcaOriginMaterialAuto { .. }
            | Query::StatePaths { .. }
            | Query::StateNode(_) => self.answer_authenticated_query(query, peer_id, now),
            Query::Receipt { .. } => {
                // Expose the location of a durable receipt, never the admission or mempool state.
                match self.answer_native_query(query, now)? {
                    answer @ Answer::Receipt {
                        state: ReceiptState::Finalized { .. },
                        ..
                    } => Ok(answer),
                    _ => Ok(Answer::Error(QueryError::Unavailable)),
                }
            }
            _ => Ok(Answer::Error(QueryError::Unavailable)),
        }
    }

    pub(crate) fn answer_locator_authority_query(
        &mut self,
        query: &Query,
        now: Instant,
    ) -> Result<Answer> {
        match query {
            Query::UcaOrigin { .. }
            | Query::UcaIdentity { .. }
            | Query::UcaApplicationGrant { .. } => self.answer_native_query(query, now),
            _ => Ok(Answer::Error(QueryError::Unavailable)),
        }
    }

    fn answer_authenticated_query(
        &mut self,
        query: &Query,
        peer_id: Option<&str>,
        now: Instant,
    ) -> Result<Answer> {
        if self.node.bootstrap_limited() {
            if !super::super::node_admission::bootstrap_read(query) {
                return Ok(Answer::Error(QueryError::Unavailable));
            }
            if matches!(query, Query::Receipt { .. }) {
                return match self.answer_native_query(query, now)? {
                    finalized @ Answer::Receipt {
                        state: ReceiptState::Finalized { .. },
                        ..
                    } => Ok(finalized),
                    _ => Ok(Answer::Error(QueryError::Unavailable)),
                };
            }
        }
        if let Query::FinalizedBody(selector) | Query::FinalizedApplicationReference(selector) =
            query
        {
            let order = matches!(query, Query::FinalizedApplicationReference(_));
            if order
                && !(cfg!(feature = "consensus-qualification")
                    && novovm_protocol::nov_network::ISOLATED_V4)
            {
                return Ok(Answer::Error(QueryError::Unavailable));
            }
            if let Some(grant) = &self.node.qualification_body_read {
                // Bootstrap permits some finalized reads, but does not
                // authorize disclosure to a qualification reader.
                let reader = peer_id.filter(|_| {
                    self.node.v14_node_startup.is_none()
                        || (cfg!(feature = "consensus-qualification")
                            && novovm_protocol::nov_network::ISOLATED_V4)
                });
                let authorized = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
                    .is_some_and(|ms| grant.permits(reader, selector.height, ms));
                if authorized && self.node.bootstrap_limited() {
                    return Ok(Answer::Error(if self.refreshing_device_authority() {
                        QueryError::Busy
                    } else {
                        QueryError::Unavailable
                    }));
                }
                if authorized
                    && !self.node.controller.is_recovering()
                    && self.projection_error.is_none()
                    && selector.height <= self.node.controller.parent().height
                {
                    return Ok(self.archive_queries.answer(
                        &self.node,
                        *selector,
                        if order {
                            ProofKind::QualificationNuapOrder
                        } else {
                            ProofKind::QualificationNuap
                        },
                    ));
                }
            }
            // No public, bootstrap or scoped-body fallback for ordered IDs.
            if order {
                return Ok(Answer::Error(QueryError::Unavailable));
            }
            let peer_id = peer_id.filter(|_| self.node.v14_node_startup.is_none());
            let access = self.node.scoped_finalized_body_reads.get(&selector.height);
            if let Some(access) = access.filter(|access| {
                !self.node.public_finalized_bodies
                    && !self.node.controller.is_recovering()
                    && self.projection_error.is_none()
                    && peer_id.is_some_and(|peer| access.readers.contains(peer))
            }) {
                return Ok(self.archive_queries.answer(
                    &self.node,
                    *selector,
                    ProofKind::ScopedFinalizedBody(access.block_hash),
                ));
            }
        }
        self.answer_native_query(query, now)
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn handle_uca_carrier_command(
        &mut self,
        request: crate::native_pipeline::service::network::UcaCarrierCommand,
        now: Instant,
    ) -> Result<()> {
        use crate::native_pipeline::service::network::{uca_carrier_may_submit, UcaCarrierOutcome};
        if request.reply.is_closed() {
            return Ok(());
        }
        let outcome = if self.node.bootstrap_limited()
            || self.node.controller.is_recovering()
            || self.projection_error.is_some()
        {
            UcaCarrierOutcome::Unavailable
        } else {
            let status = self.answer_native_query(&request.query, now)?;
            if request.submit && uca_carrier_may_submit(&status) {
                if self
                    .node
                    .controller
                    .try_queue_uca_carrier_input(request.signed)?
                {
                    UcaCarrierOutcome::DeliveryOnly
                } else {
                    UcaCarrierOutcome::Busy
                }
            } else {
                UcaCarrierOutcome::Status(Box::new(status))
            }
        };
        let _ = request.reply.send(outcome);
        Ok(())
    }

    fn answer_native_query(&mut self, query: &Query, now: Instant) -> Result<Answer> {
        Ok(if *query == Query::Status {
            Answer::Status(self.native_status())
        } else if self.node.controller.is_recovering() || self.projection_error.is_some() {
            Answer::Error(QueryError::Unavailable)
        } else {
            match query {
                Query::UcaOriginProof(_) | Query::UcaProofWork(_) => {
                    Answer::Error(QueryError::Unavailable)
                }
                Query::Status => unreachable!(),
                Query::UcaRegistration { request_hash } => {
                    Answer::UcaRegistration(self.registrations.status(request_hash))
                }
                Query::UcaApplicationCommand { command_id } => {
                    let status = self
                        .application_receipts
                        .get(command_id)
                        .cloned()
                        .unwrap_or_else(|| {
                            if self.application_journal.received(command_id)
                                && self.pending.get(command_id).is_some_and(|entry| {
                                    matches!(entry.position, PendingPosition::Application(_))
                                })
                            {
                                ApplicationCommandStatusV1::Received
                            } else {
                                ApplicationCommandStatusV1::NotRecent
                            }
                        });
                    Answer::UcaApplicationCommand(status)
                }
                Query::ConsensusProposal {
                    height,
                    round,
                    hash,
                }
                | Query::ConsensusProposalProgress {
                    height,
                    round,
                    hash,
                } => self
                    .consensus_proposal_status(
                        *height,
                        *round,
                        *hash,
                        matches!(query, Query::ConsensusProposalProgress { .. }),
                    )
                    .unwrap_or(Answer::Error(QueryError::Unavailable)),
                Query::Receipt { hash } if self.application_receipts.contains_key(hash) => {
                    // Binary receipt v1 has asset nonce/fee fields, not NUAR.
                    Answer::Error(QueryError::Unavailable)
                }
                Query::Receipts { hashes }
                    if hashes
                        .iter()
                        .any(|hash| self.application_receipts.contains_key(hash)) =>
                {
                    Answer::Error(QueryError::Unavailable)
                }
                Query::Receipt { hash } => Answer::Receipt {
                    state: self.recent_receipt(*hash),
                    indexed_height: self.indexed_height,
                },
                Query::Receipts { hashes } => Answer::Receipts {
                    states: hashes
                        .iter()
                        .map(|hash| self.recent_receipt(*hash))
                        .collect::<Vec<_>>()
                        .try_into()
                        .map_err(anyhow::Error::msg)?,
                    indexed_height: self.indexed_height,
                },
                Query::UcaOriginMaterialAuto {
                    chain_id,
                    genesis,
                    identity,
                } => {
                    let domain = self.node.controller.context();
                    if *chain_id != domain.chain_id || *genesis != domain.genesis_config_commitment
                    {
                        Answer::Error(QueryError::Unavailable)
                    } else {
                        self.archive_queries.origin_auto(&self.node, identity, now)
                    }
                }
                Query::UcaOriginMaterial {
                    chain_id,
                    genesis,
                    identity,
                    height,
                } => {
                    let domain = self.node.controller.context();
                    if *chain_id != domain.chain_id || *genesis != domain.genesis_config_commitment
                    {
                        Answer::Error(QueryError::Unavailable)
                    } else {
                        self.archive_queries.origin(&self.node, identity, *height)
                    }
                }
                Query::ReceiptProof(selector) => {
                    self.archive_queries
                        .answer(&self.node, *selector, ProofKind::AssetReceipt)
                }
                Query::FinalizedHeader(selector) => {
                    self.archive_queries
                        .answer(&self.node, *selector, ProofKind::FinalizedHeader)
                }
                Query::FinalizedApplicationReference(_) => Answer::Error(QueryError::Unavailable),
                Query::FinalizedBody(selector) => {
                    self.archive_queries
                        .answer(&self.node, *selector, ProofKind::FinalizedBody)
                }
                Query::StatePaths { .. } => self.state_node_queries.paths(&self.node, query, now),
                Query::StateNode(selector) => {
                    self.state_node_queries.answer(&self.node, selector, now)
                }
                Query::NovBalance { .. } | Query::AssetSpendState { .. } => {
                    Answer::Error(QueryError::Unavailable)
                }
                Query::UcaIdentity {
                    chain_id, genesis, ..
                }
                | Query::UcaNumber {
                    chain_id, genesis, ..
                }
                | Query::UcaOrigin {
                    chain_id, genesis, ..
                } => {
                    if *chain_id != self.node.template.chain_id
                        || *genesis != self.node.template.genesis_config_commitment
                        || !self.is_uca()
                    {
                        Answer::Error(QueryError::Unavailable)
                    } else {
                        let parent = self.node.controller.parent();
                        self.uca_queries.read_identity(
                            query.clone(),
                            parent.state_root,
                            parent.height,
                            now,
                            self.node.pipeline.capture_budget(),
                        )
                    }
                }
                Query::UcaApplicationGrant { selector } => {
                    if selector.chain_id != self.node.template.chain_id
                        || selector.genesis != self.node.template.genesis_config_commitment
                        || !self.is_uca()
                    {
                        Answer::Error(QueryError::Unavailable)
                    } else {
                        let parent = self.node.controller.parent();
                        let context = self.node.business_context(parent.height);
                        let native_registration =
                            crate::native_pipeline::business::uca_registration::is_economic_enrollment_profile(&context)
                                || self.node.pipeline.business_schedule.as_ref().is_some_and(|schedule| {
                                    schedule.is_active_at(parent.height)
                                });
                        self.uca_queries.read_application(
                            query.clone(),
                            parent.state_root,
                            parent.height,
                            now,
                            self.node.pipeline.capture_budget(),
                            native_registration,
                        )
                    }
                }
            }
        })
    }
}
