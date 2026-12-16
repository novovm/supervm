//! Public, non-issuing verification of the isolated H0 pair. No wallet dependency.
//! A successful result does not establish HPKE correctness or authorize a state write.
use super::*;
use novovm_protocol::{
    native_economics::INITIAL_SUPPLY_ATOMS,
    private_nov::{recovery_digest, PrivateNovOutputV1},
};

/// Domain, founder controller and ordered (claim digest, epoch) pins must come
/// from an independently authenticated approval, never from the untrusted frame.
/// Returns only a reconstructed root. No state handle or approval token escapes.
pub fn verify_binding(
    verifier: &aoem_bindings::genesis_pair::Qualification,
    domain: &Domain,
    controller: &AssetAccountAuthorityV2,
    approval: NodeHash,
    view: &VerifiedView,
    grants: [(NodeHash, u64); 2],
    public: &[u8; 603],
    proof: &[u8; 27968],
) -> Result<NodeHash> {
    Ok(verified_update(
        verifier, domain, controller, approval, view, grants, public, proof,
    )?
    .root())
}

pub(crate) fn verified_update(
    verifier: &aoem_bindings::genesis_pair::Qualification,
    domain: &Domain,
    controller: &AssetAccountAuthorityV2,
    approval: NodeHash,
    view: &VerifiedView,
    grants: [(NodeHash, u64); 2],
    public: &[u8; 603],
    proof: &[u8; 27968],
) -> Result<crate::native_pipeline::state::tree::StagedStateUpdate> {
    ensure!(
        public[..8] == domain.chain.to_be_bytes()
            && public[8..40] == domain.signing_domain
            && public[40] == NATIVE_NOV_ASSET
            && public[41..57] == INITIAL_SUPPLY_ATOMS.to_be_bytes()
            && grants[1] == (view.digest, 1)
            && grants[0].0 != grants[1].0
            && grants[0] == (view.founder_digest, controller.current_spend_epoch),
        "H0 header or approval mismatch"
    );
    let slot = |index: usize, owner: NodeHash| -> Result<IssueOutput> {
        let base = 121 + index * 241;
        let row = &public[base..base + 241];
        let (digest, epoch) = grants[index];
        ensure!(
            digest != [0; 32]
                && epoch > 0
                && row[..32] == owner
                && row[32..64] == digest
                && row[233..] == epoch.to_be_bytes(),
            "unapproved H0 receiver"
        );
        let ciphertext = &row[96..233];
        Ok(IssueOutput {
            output: PrivateNovOutputV1 {
                note_commitment: row[64..96].try_into()?,
                recovery_ciphertext_digest: recovery_digest(ciphertext),
            },
            recovery_ciphertext: ciphertext.to_vec(),
        })
    };
    let pair = [
        slot(0, domain.founder_binding)?,
        slot(1, domain.treasury_binding)?,
    ];
    check_pair(&pair)?;
    let outputs = pair.each_ref().map(|item| item.output);
    let mut nodes = Nodes(BTreeMap::new());
    let (preview, update) = domain.plan_with_binding(
        &nodes,
        empty_root(),
        0,
        Issue::Genesis(pair),
        Some(controller),
        Some(EnrollmentRecords::genesis(approval, domain, view)?),
    )?;
    ensure!(
        public[57..89] == preview.proposed_root && public[89..121] == preview.statement,
        "H0 root or statement mismatch"
    );
    nodes.0.extend(update.nodes().clone());
    verify_initial_root(
        domain, controller, approval, view, &preview, &nodes, &outputs,
    )?;
    ensure!(verifier.verify(public, proof)?, "H0 binding proof rejected");
    Ok(update)
}

/// Detached public material. No opening, signing key or payment capability.
pub struct RewardBinding<'a> {
    pub verifier: &'a aoem_bindings::genesis_pair::Qualification,
    pub claims: [&'a NovViewingKeyClaimV2; 2],
    pub signatures: [&'a [u8]; 2],
    pub treasury_controller: &'a [u8],
    pub outputs: [IssueOutput; 2],
    pub frame: &'a [u8],
}

impl AllocationReview {
    /// Compute the prospective atomic root, without installing it or returning
    /// any state changes. Public HPKE correctness is still required for admission.
    pub fn preview_reward_binding(
        &mut self,
        runtime: &AoemExecFacade,
        parent: NodeHash,
        position: novovm_protocol::uca_number::UcaOriginV1,
        timestamp_unix_ms: u64,
        raw: &[u8],
        evidence: RewardBinding<'_>,
    ) -> Result<Preview> {
        self.review_evidence(
            runtime,
            parent,
            position,
            timestamp_unix_ms,
            raw,
            Some(RewardEvidence::Binding(evidence)),
        )
    }
}

impl RewardBinding<'_> {
    pub(super) fn verify(
        self,
        review: &AllocationReview,
        runtime: &AoemExecFacade,
        position: novovm_protocol::uca_number::UcaOriginV1,
        raw: &[u8],
    ) -> Result<[IssueOutput; 2]> {
        use novovm_protocol::native_economics::reward::{Delivery, RewardContext};
        let domain = &review.domain;
        let read = |key: &[u8]| read_state_value(&review.nodes, review.root, key);
        let (prior_count, ..) =
            super::super::private_economy::verified_supply(domain.economic_domain()?, read)?;
        let account = Account::try_from(review.treasury.as_bytes()).map_err(anyhow::Error::msg)?;
        let current =
            read_account_authority_with(domain.chain, &domain.signing_domain, &account, read)?;
        ensure!(
            current.active
                && current.asset == NATIVE_NOV_ASSET
                && current.current_spend_epoch == self.claims[1].authorization_epoch
                && current.management_key_ref == spend_key_ref_v1(self.treasury_controller)?
                && private_nov_owner_reference(&review.treasury) == domain.treasury_binding,
            "inactive or stale treasury viewing authority"
        );
        view_authority::require_current(review, self.claims[1])?;
        // The enclosing planner has already verified the signed registration,
        // device and receiving controller under this same raw request.
        let enrollment = SignedEconomicEnrollmentV1::decode(raw)?;
        let keys = [
            enrollment.receiving_public_key.as_slice(),
            self.treasury_controller,
        ];
        let signatures = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        for (i, key) in keys.into_iter().enumerate() {
            signatures.verify(
                key,
                &self.claims[i].signing_bytes()?,
                NOV_VIEWING_KEY_CONTEXT_V2,
                self.signatures[i],
            )?;
        }
        let context = RewardContext {
            chain: domain.chain,
            genesis: domain.signing_domain,
            parent: review.root,
            position,
            prior_count,
            treasury: review.treasury,
        };
        let statement = context.statement(
            raw,
            std::array::from_fn(|i| Delivery {
                claim: self.claims[i],
                output: &self.outputs[i].output,
                ciphertext: &self.outputs[i].recovery_ciphertext,
            }),
        )?;
        let suite = Sha256::digest(b"NOV-H2-pair-v1/qualification/k13").into();
        let proof = statement.unverified_proof(self.frame, suite, 27968)?;
        ensure!(
            self.verifier.verify_reward(
                statement.public_inputs().try_into()?,
                current.current_spend_epoch,
                proof.try_into()?
            )?,
            "H2 binding proof rejected"
        );
        Ok(self.outputs)
    }
}

impl AllocationReview {
    pub fn preview_reward_packet(
        &mut self,
        runtime: &AoemExecFacade,
        verifier: &aoem_bindings::genesis_pair::Qualification,
        parent: NodeHash,
        position: novovm_protocol::uca_number::UcaOriginV1,
        timestamp: u64,
        raw: &[u8],
    ) -> Result<Preview> {
        let pkt = novovm_protocol::native_economics::reward::packet::decode(raw)?;
        ensure!(
            pkt.economic_pin == self.domain.economic_domain()?,
            "wrong supply domain"
        );
        self.preview_reward_binding(
            runtime,
            parent,
            position,
            timestamp,
            pkt.request,
            RewardBinding {
                verifier,
                claims: [&pkt.claims[0], &pkt.claims[1]],
                signatures: pkt.signatures,
                treasury_controller: pkt.controller,
                outputs: std::array::from_fn(|i| IssueOutput {
                    output: pkt.outputs[i],
                    recovery_ciphertext: pkt.ciphertexts[i].to_vec(),
                }),
                frame: pkt.frame,
            },
        )
    }
}
