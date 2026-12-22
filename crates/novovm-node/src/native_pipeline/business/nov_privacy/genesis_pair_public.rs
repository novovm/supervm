//! Reconstruct H0 before verifying the pair and both encrypted deliveries.
use super::*;
use novovm_protocol::{
    native_economics::INITIAL_SUPPLY_ATOMS,
    private_nov::{recovery_digest, PrivateNovOutputV1},
};

/// Domain, founder controller and ordered (claim digest, epoch) pins must come
/// from an independently authenticated approval, never from the untrusted frame.
/// Returns only a reconstructed root. No state handle or approval token escapes.
#[cfg(feature = "genesis-pair-qualification")]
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

#[cfg(feature = "genesis-pair-qualification")]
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
    let update = reconstruct(domain, controller, approval, view, grants, public)?;
    ensure!(verifier.verify(public, proof)?, "H0 binding proof rejected");
    Ok(update)
}

/// Public proof material only. Secret openings stay with the original issuer.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenesisIssuance {
    pub founder_view: view_authority::GenesisView,
    pub treasury_view: view_authority::GenesisView,
    pub public: Vec<u8>,
    pub proof: Vec<u8>,
    pub deliveries: [Vec<u8>; 2],
}

impl GenesisIssuance {
    /// Called only inside the issuing wallet. Never serialize the borrowed openings.
    pub fn prove(
        runtime: &AoemExecFacade,
        manifest: &UcaGenesisManifestV2,
        pin: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
        views: [GenesisView; 2],
        notes: [novovm_protocol::private_nov::PrivateNovNoteWitnessV1<'_>; 2],
        deliveries: [Vec<u8>; 2],
    ) -> Result<Self> {
        let chain = manifest.genesis.chain_id;
        let mut public = Vec::with_capacity(603);
        let mut witness = zeroize::Zeroizing::new([0u8; 256]);
        let mut opened = Vec::with_capacity(2);
        ensure!(
            views[1].controller == manifest.treasury_controller,
            "treasury controller mismatch"
        );
        for (i, note) in notes.iter().enumerate() {
            let item = IssueOutput {
                output: note.output,
                recovery_ciphertext: note.recovery_ciphertext.to_vec(),
            };
            opened.push(LocallyOpenedIssue::check(chain, pin, item, note.opening)?);
            let part = &mut witness[128 * i..128 * (i + 1)];
            part[..32].copy_from_slice(&views[i].account);
            part[32..64].copy_from_slice(&views[i].viewing_public);
            part[64..96].copy_from_slice(&note.opening.nullifier_key_commitment);
            part[96..].copy_from_slice(&note.opening.blinding);
        }
        let (review, preview) = AllocationReview::start(
            manifest,
            4,
            runtime,
            pin,
            approvals,
            opened
                .try_into()
                .map_err(|_| anyhow::anyhow!("missing H0 output"))?,
            &views[1],
            &views[0],
        )?;
        public.extend(chain.to_be_bytes());
        public.extend(pin);
        public.push(NATIVE_NOV_ASSET);
        public.extend(INITIAL_SUPPLY_ATOMS.to_be_bytes());
        public.extend(preview.proposed_root);
        public.extend(preview.statement);
        for (i, view) in views.iter().enumerate() {
            public.extend(
                [
                    review.domain.founder_binding,
                    review.domain.treasury_binding,
                ][i],
            );
            public.extend(Sha256::digest(view.claim(&review.domain).signing_bytes()?));
            public.extend(notes[i].output.note_commitment);
            public.extend_from_slice(notes[i].recovery_ciphertext);
            public.extend(1u64.to_be_bytes());
        }
        let proof = novovm_exec::nov_payment_proof::NovRewardSession::new(runtime)?
            .prove_genesis(public.as_slice().try_into()?, &witness)?;
        let [founder_view, treasury_view] = views;
        let issued = Self {
            founder_view,
            treasury_view,
            public,
            proof,
            deliveries,
        };
        manifest.compile_b2(runtime, pin, approvals, &issued)?;
        Ok(issued)
    }

    pub(crate) fn verify(
        &self,
        runtime: &AoemExecFacade,
        manifest: &UcaGenesisManifestV2,
        pin: NodeHash,
    ) -> Result<(
        NodeHash,
        crate::native_pipeline::state::tree::StagedStateUpdate,
    )> {
        use novovm_protocol::native_economics::reward::packet::delivery_instance;
        ensure!(
            self.treasury_view.controller == manifest.treasury_controller
                && self.deliveries.iter().all(|p| p.len() == 49120),
            "unapproved treasury or malformed H0 delivery"
        );
        let public: &[u8; 603] = self.public.as_slice().try_into()?;
        let proof: &[u8; 27968] = self.proof.as_slice().try_into()?;
        let (domain, controller, founder, _) = AllocationReview::initial_roles(manifest, pin)?;
        let device = manifest
            .founder_transport_public_key()?
            .context("missing H0 device")?;
        let approval = h1::approval(&domain, &founder, device)?;
        let view = self
            .treasury_view
            .verify(&domain, &controller, runtime, &self.founder_view)?;
        let update = reconstruct(
            &domain,
            &controller,
            approval,
            &view,
            [(view.founder_digest, 1), (view.digest, 1)],
            public,
        )?;
        let mut session = novovm_exec::nov_payment_proof::NovRewardSession::new(runtime)?;
        session.verify_genesis(public, proof)?;
        for (i, receiver) in [&self.founder_view, &self.treasury_view]
            .into_iter()
            .enumerate()
        {
            let row = &public[121 + i * 241..121 + (i + 1) * 241];
            let output = PrivateNovOutputV1 {
                note_commitment: row[64..96].try_into()?,
                recovery_ciphertext_digest: recovery_digest(&row[96..233]),
            };
            let instance =
                delivery_instance(&receiver.claim(&domain), &output, GENESIS_ALLOCATION_ATOMS)
                    .map_err(|_| anyhow::anyhow!("invalid H0 delivery"))?;
            session.verify_recovery(&instance, &self.deliveries[i])?;
        }
        Ok((public[89..121].try_into()?, update))
    }
}
fn reconstruct(
    domain: &Domain,
    controller: &AssetAccountAuthorityV2,
    approval: NodeHash,
    view: &VerifiedView,
    grants: [(NodeHash, u64); 2],
    public: &[u8; 603],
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
    Ok(update)
}

/// Detached public material. No opening, signing key or payment capability.
#[cfg(feature = "genesis-pair-qualification")]
pub struct RewardBinding<'a> {
    pub verifier: &'a aoem_bindings::genesis_pair::Qualification,
    pub claims: [&'a NovViewingKeyClaimV2; 2],
    pub signatures: [&'a [u8]; 2],
    pub treasury_controller: &'a [u8],
    pub outputs: [IssueOutput; 2],
    pub frame: &'a [u8],
}

#[cfg(feature = "genesis-pair-qualification")]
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

#[cfg(feature = "genesis-pair-qualification")]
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

#[cfg(feature = "genesis-pair-qualification")]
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
