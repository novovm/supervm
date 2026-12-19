//! Local transcript review only. A historical approval authorizes its original
//! manifest, never issuance on another chain. No state updates leave this module.
//! This local check requires the original amount and owner to match the rule.
//! Never forward opening material to a node. A private proof of authorization
//! and verifiable encryption remain mandatory before admission.
use super::private_economy::{founder as h1, Domain, Issue, IssueOutput, Preview};
use crate::native_pipeline::{
    business::{
        quoted_transfer::Account,
        uca_registration::paid_enrollment::PaidEnrollment,
        uca_spend_state::{read_account_authority_with, AssetAccountAuthorityV2},
    },
    service::config::uca_genesis::{
        GenesisFounderAuthorityV1, UcaGenesisApprovalV2, UcaGenesisManifestV2,
    },
    state::tree::{empty_root, read_state_value, NodeHash, StateNodeReader},
};
use anyhow::{ensure, Context, Result};
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, MldsaRuntime},
    AoemExecFacade,
};
use novovm_protocol::{
    native_economics::contribution::{Allocation, Day},
    native_economics::{SignedEconomicEnrollmentV1, GENESIS_ALLOCATION_ATOMS},
    native_query::AccountId,
    private_nov::{
        private_nov_owner_reference, NovViewingKeyClaimV2, PrivateNovNoteOpeningV2,
        NOV_VIEWING_KEY_CONTEXT_V2,
    },
    uca_application::{ApplicationGrantSelectorV1, APPLICATION_GRANT_NO_EXPIRY},
    uca_spend::{spend_key_ref_v1, NATIVE_NOV_ASSET},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

struct Nodes(BTreeMap<NodeHash, Vec<u8>>);
impl StateNodeReader for Nodes {
    fn read_node(&self, h: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(h).cloned())
    }
}

// Only the authenticated enrollment path can construct binding writes.
#[path = "view_authority.rs"]
pub mod view_authority;
use view_authority::{GenesisView, VerifiedView};

pub(super) struct EnrollmentRecords(Vec<crate::native_pipeline::state::tree::StateChange>, bool);
impl EnrollmentRecords {
    fn genesis(pin: NodeHash, d: &Domain, v: &VerifiedView) -> Result<Self> {
        ensure!(pin != [0; 32], "empty founder approval");
        let mut writes = v.changes(d)?;
        writes.push(crate::native_pipeline::state::tree::StateChange::Put {
            key: h1::PIN.to_vec(),
            value: pin.to_vec(),
        });
        Ok(Self(writes, true))
    }
    pub(super) fn into_changes(
        self,
        genesis: bool,
    ) -> Result<Vec<crate::native_pipeline::state::tree::StateChange>> {
        ensure!(self.1 == genesis, "incorrect registration phase");
        Ok(self.0)
    }
}

#[path = "genesis_control.rs"]
pub mod control;

#[cfg(feature = "genesis-pair-qualification")]
#[path = "genesis_pair_public.rs"]
pub mod public_pair;

/// Holder-side inputs only. Never encode the openings into registration RPC.
pub struct OpenedEnrollmentReward<'a> {
    pub outputs: [LocallyOpenedIssue; 2],
    pub claim: &'a NovViewingKeyClaimV2,
    pub signature: &'a [u8],
}

enum RewardEvidence<'a> {
    Opened(OpenedEnrollmentReward<'a>),
    #[cfg(feature = "genesis-pair-qualification")]
    Binding(public_pair::RewardBinding<'a>),
}

pub struct AllocationReview {
    initial: [novovm_protocol::private_nov::PrivateNovOutputV1; 2],
    reviewed: BTreeSet<NodeHash>,
    domain: Domain,
    founder: GenesisFounderAuthorityV1,
    device: Vec<u8>,
    treasury: AccountId,
    nodes: Nodes,
    root: NodeHash,
    last_height: u64,
    identities: BTreeSet<Vec<u8>>,
    asset_keys: BTreeSet<NodeHash>,
    founder_controller: AssetAccountAuthorityV2,
}

/// Process-local witness check only. No transport codec, public fields or
/// debug output. Neither an opening nor its blinding is retained by review.
pub struct LocallyOpenedIssue {
    item: IssueOutput,
    chain: u64,
    signing_domain: NodeHash,
    owner: NodeHash,
    nullifier_key_commitment: NodeHash,
    atoms: u128,
}

impl LocallyOpenedIssue {
    pub fn check(
        chain: u64,
        signing_domain: NodeHash,
        item: IssueOutput,
        opening: &PrivateNovNoteOpeningV2,
    ) -> Result<Self> {
        ensure!(
            matches!(opening.owner,AccountId::Bytes32(bytes) if bytes != [0;32])
                && opening.amount > 0,
            "invalid native issue opening"
        );
        ensure!(
            opening.output(chain, &signing_domain, &item.recovery_ciphertext)? == item.output,
            "issuance opening mismatch"
        );
        Ok(Self {
            item,
            chain,
            signing_domain,
            owner: opening.owner_reference(),
            nullifier_key_commitment: opening.nullifier_key_commitment,
            atoms: opening.amount,
        })
    }
}

/// Local-only inputs. Neither a beneficiary tag nor a valid viewing signature
/// alone assigns work to a recipient. The independently certified day close
/// must also commit to the mapping, in the same order as its allocations.
pub struct ContributionRecipient<'a> {
    pub opened: &'a LocallyOpenedIssue,
    pub claim: &'a NovViewingKeyClaimV2,
    pub controller_public_key: &'a [u8],
    pub signature: &'a [u8],
}

impl ContributionRecipient<'_> {
    fn check_opening(&self, day: &Day, allocation: &Allocation) -> Result<Vec<u8>> {
        let claim = self.claim;
        let opened = self.opened;
        ensure!(
            opened.chain == day.chain
                && opened.signing_domain == day.genesis
                && claim.chain_id == day.chain
                && claim.genesis == day.genesis
                && opened.owner == private_nov_owner_reference(&claim.account)
                && opened.nullifier_key_commitment == claim.nullifier_key_commitment
                && opened.atoms == allocation.atoms
                && opened.item.output == allocation.output,
            "contribution opening or recipient mismatch"
        );
        check_envelope(&opened.item)?;
        Ok(claim.signing_bytes()?)
    }

    fn check_authority(&self, reader: &dyn StateNodeReader, day: &Day) -> Result<NodeHash> {
        self.check_authority_at(reader, day.parent_root, day.chain, day.genesis)
    }

    fn check_authority_at(
        &self,
        reader: &dyn StateNodeReader,
        root: NodeHash,
        chain: u64,
        signing_domain: NodeHash,
    ) -> Result<NodeHash> {
        let claim = self.claim;
        ensure!(
            claim.chain_id == chain && claim.genesis == signing_domain,
            "viewing credential belongs to another domain"
        );
        let address = Account::try_from(claim.account.as_bytes()).map_err(anyhow::Error::msg)?;
        let record = read_account_authority_with(chain, &signing_domain, &address, |key| {
            read_state_value(reader, root, key)
        })?;
        ensure!(
            record.active
                && record.current_spend_epoch == claim.authorization_epoch
                && spend_key_ref_v1(self.controller_public_key)? == record.management_key_ref,
            "inactive or superseded contribution recipient"
        );
        Ok(record.management_key_ref)
    }
}

pub(super) fn check_contribution_recipients<'a>(
    reader: &dyn StateNodeReader,
    verifier: &MldsaRuntime,
    day: &Day,
    outputs: &[Allocation],
    recipients: &[ContributionRecipient<'a>],
) -> Result<(NodeHash, Vec<&'a [u8]>)> {
    ensure!(
        recipients.len() == outputs.len()
            && verifier.parameters() == AoemMldsaParameterSet::MlDsa65,
        "missing contribution recipient or wrong verifier"
    );
    let mut hash = Sha256::new()
        .chain_update(b"NOV/closed-day/recipients/v1\0")
        .chain_update(day.chain.to_be_bytes())
        .chain_update(day.genesis)
        .chain_update(day.day.to_be_bytes())
        .chain_update(day.policy)
        .chain_update((outputs.len() as u64).to_be_bytes());
    let mut bodies = Vec::with_capacity(outputs.len());
    for (row, recipient) in outputs.iter().zip(recipients) {
        let message = recipient.check_opening(day, row)?;
        let management_key_ref = recipient.check_authority(reader, day)?;
        verifier.verify(
            recipient.controller_public_key,
            &message,
            NOV_VIEWING_KEY_CONTEXT_V2,
            recipient.signature,
        )?;
        // Bind the verified claim, not the randomized signature bytes.
        hash.update(row.beneficiary);
        hash.update(management_key_ref);
        hash.update(Sha256::digest(&message));
        hash.update(row.output.note_commitment);
        bodies.push(recipient.opened.item.recovery_ciphertext.as_slice());
    }
    Ok((hash.finalize().into(), bodies))
}

fn check_allocation(
    domain: &Domain,
    pair: [LocallyOpenedIssue; 2],
    recipient: NodeHash,
    amounts: [u128; 2],
) -> Result<[IssueOutput; 2]> {
    for (i, open) in pair.iter().enumerate() {
        ensure!(
            open.chain == domain.chain
                && open.signing_domain == domain.signing_domain
                && open.owner == [recipient, domain.treasury_binding][i]
                && open.atoms == amounts[i],
            "private allocation disagrees with signed roles or economic rule"
        );
    }
    let outputs = pair.map(|opened| opened.item);
    check_pair(&outputs)?;
    Ok(outputs)
}

fn check_pair(pair: &[IssueOutput; 2]) -> Result<()> {
    pair.iter().try_for_each(check_envelope)
}

fn check_envelope(item: &IssueOutput) -> Result<()> {
    // Current wallet NVNREC01 envelope. Shape alone proves no opening.
    ensure!(
        item.recovery_ciphertext.len() == 8 + 32 + 81 + 16
            && item.recovery_ciphertext.starts_with(b"NVNREC01"),
        "unsupported wallet recovery envelope"
    );
    Ok(())
}

impl AllocationReview {
    #[cfg(test)]
    pub(crate) fn candidate_read(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        read_state_value(&self.nodes, self.root, key)
    }

    pub(crate) fn initial_roles(
        manifest: &UcaGenesisManifestV2,
        signing_domain: NodeHash,
    ) -> Result<(
        Domain,
        AssetAccountAuthorityV2,
        GenesisFounderAuthorityV1,
        AccountId,
    )> {
        let (founder, treasury) = manifest.private_allocation_roles()?;
        let treasury = AccountId::Bytes32(treasury);
        let account = AccountId::Bytes32(founder.asset_account.as_slice().try_into()?);
        let domain = Domain {
            chain: manifest.genesis.chain_id,
            signing_domain,
            founder_binding: private_nov_owner_reference(&account),
            treasury_binding: private_nov_owner_reference(&treasury),
        };
        for row in &manifest.genesis.allocations {
            ensure!(
                row.amount.parse::<u128>()? == GENESIS_ALLOCATION_ATOMS,
                "invalid genesis allocation"
            );
        }
        let [asset] = manifest.accounts.as_slice() else {
            anyhow::bail!("missing single founder asset controller")
        };
        let founder_controller = AssetAccountAuthorityV2 {
            account: founder.asset_account.clone(),
            asset: NATIVE_NOV_ASSET,
            active: true,
            current_spend_epoch: 1,
            management_key_ref: founder.asset_key_ref,
            recovery_key_ref: asset
                .recovery_public_key
                .as_ref()
                .map(|key| spend_key_ref_v1(key))
                .transpose()?,
        };
        Ok((domain, founder_controller, founder, treasury))
    }

    pub fn start(
        manifest: &UcaGenesisManifestV2,
        version: u32,
        runtime: &AoemExecFacade,
        pin: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
        pair: [LocallyOpenedIssue; 2],
        treasury_view: &GenesisView,
        founder_view: &GenesisView,
    ) -> Result<(Self, Preview)> {
        let signing_domain =
            manifest.verify_allocation_approvals(version, runtime, pin, approvals)?;
        let (domain, founder_controller, founder, treasury) =
            Self::initial_roles(manifest, signing_domain)?;
        let verified_view =
            treasury_view.verify(&domain, &founder_controller, runtime, founder_view)?;
        ensure!(
            pair[0].nullifier_key_commitment == founder_view.nullifier_commitment,
            "founder note credential mismatch"
        );
        ensure!(
            pair[1].nullifier_key_commitment == treasury_view.nullifier_commitment,
            "treasury note credential mismatch"
        );
        let pair = check_allocation(
            &domain,
            pair,
            domain.founder_binding,
            [GENESIS_ALLOCATION_ATOMS; 2],
        )?;
        let expected = pair.each_ref().map(|item| item.output);
        let mut nodes = Nodes(BTreeMap::new());
        let device = manifest
            .founder_transport_public_key()?
            .context("missing approved founder device")?;
        let approval = h1::approval(&domain, &founder, device)?;
        let (preview, update) = domain.plan_with_binding(
            &nodes,
            empty_root(),
            0,
            Issue::Genesis(pair),
            Some(&founder_controller),
            Some(EnrollmentRecords::genesis(
                approval,
                &domain,
                &verified_view,
            )?),
        )?;
        nodes.0.extend(update.nodes().clone());
        verify_initial_root(
            &domain,
            &founder_controller,
            approval,
            &verified_view,
            &preview,
            &nodes,
            &expected,
        )?;
        Ok((
            Self {
                domain,
                initial: expected,
                reviewed: BTreeSet::new(),
                asset_keys: BTreeSet::from([
                    founder.asset_key_ref,
                    spend_key_ref_v1(&treasury_view.controller)?,
                ]),
                founder_controller,
                founder,
                device: device.to_vec(),
                treasury,
                nodes,
                root: update.root(),
                last_height: 0,
                identities: BTreeSet::new(),
            },
            preview,
        ))
    }

    /// Local preflight against this exact proposal, never a funding proof.
    /// This does not reopen a wallet or authorize spending. A certified head,
    /// authenticated decryption and non-spend check remain wallet requirements.
    pub fn check_proposed_recipient(
        &self,
        root: NodeHash,
        verifier: &MldsaRuntime,
        recipient: &ContributionRecipient<'_>,
    ) -> Result<()> {
        ensure!(
            root == self.root && self.last_height >= 1,
            "expected the current post-binding allocation prefix"
        );
        let local = recipient.opened;
        let claim = recipient.claim;
        ensure!(
            verifier.parameters() == AoemMldsaParameterSet::MlDsa65
                && local.chain == self.domain.chain
                && local.signing_domain == self.domain.signing_domain
                && local.owner == private_nov_owner_reference(&claim.account)
                && local.nullifier_key_commitment == claim.nullifier_key_commitment,
            "allocation recipient differs from local opening"
        );
        recipient.check_authority_at(
            &self.nodes,
            root,
            self.domain.chain,
            self.domain.signing_domain,
        )?;
        verifier.verify(
            recipient.controller_public_key,
            &claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
            recipient.signature,
        )?;
        let stored = super::private_economy::read_issued_recovery_v1(
            &self.nodes,
            root,
            self.domain.chain,
            self.domain.signing_domain,
            local.item.output.note_commitment,
        )?;
        ensure!(
            stored.output == local.item.output
                && stored.recovery_ciphertext == local.item.recovery_ciphertext,
            "allocation recovery does not match the signed recipient opening"
        );
        Ok(())
    }

    /// Replay ordered, signed enrollment evidence. H1 has no output pair.
    /// Sponsorship requires a separate authenticated spend, never an issuance.
    pub fn review_enrollment(
        &mut self,
        runtime: &AoemExecFacade,
        parent: NodeHash,
        height: u64,
        timestamp_unix_ms: u64,
        raw: &[u8],
        pair: Option<[LocallyOpenedIssue; 2]>,
    ) -> Result<Preview> {
        ensure!(
            height == 1 && pair.is_none(),
            "H1 binds without new issuance"
        );
        self.review_enrollment_at(
            runtime,
            parent,
            novovm_protocol::native_economics::FOUNDER_UCA_ORIGIN,
            timestamp_unix_ms,
            raw,
            None,
        )
    }

    pub fn review_enrollment_at(
        &mut self,
        runtime: &AoemExecFacade,
        parent: NodeHash,
        origin: novovm_protocol::uca_number::UcaOriginV1,
        timestamp_unix_ms: u64,
        raw: &[u8],
        pair: Option<OpenedEnrollmentReward<'_>>,
    ) -> Result<Preview> {
        self.review_evidence(
            runtime,
            parent,
            origin,
            timestamp_unix_ms,
            raw,
            pair.map(RewardEvidence::Opened),
        )
    }

    fn review_evidence(
        &mut self,
        runtime: &AoemExecFacade,
        parent: NodeHash,
        origin: novovm_protocol::uca_number::UcaOriginV1,
        timestamp_unix_ms: u64,
        raw: &[u8],
        pair: Option<RewardEvidence<'_>>,
    ) -> Result<Preview> {
        #[cfg(feature = "genesis-pair-qualification")]
        let public_only = matches!(&pair, Some(RewardEvidence::Binding(_)));
        let height = origin.height;
        ensure!(
            parent == self.root && height > 0 && height >= self.last_height,
            "wrong allocation prefix"
        );
        let signed = SignedEconomicEnrollmentV1::decode(raw)?;
        let (_, signed_binding) = signed.check_shape()?;
        ensure!(
            signed.treasury_account == self.treasury && signed.sponsor.is_none(),
            "wrong treasury or non-issuance fee source"
        );
        let first = runtime.verify_paid_first_enrollment(
            &signed,
            self.domain.chain,
            self.domain.signing_domain,
            height,
        )?;
        let initial_view = match &pair {
            None => None,
            Some(RewardEvidence::Opened(r)) => {
                Some(view_authority::initial(&self.domain, r.claim)?)
            }
            #[cfg(feature = "genesis-pair-qualification")]
            Some(RewardEvidence::Binding(r)) => {
                Some(view_authority::initial(&self.domain, r.claims[0])?)
            }
        };
        if let Some(RewardEvidence::Opened(reward)) = &pair {
            let claim = reward.claim;
            ensure!(
                height > 1
                    && claim.chain_id == self.domain.chain
                    && claim.genesis == self.domain.signing_domain
                    && claim.authorization_epoch == 1
                    && claim.account == signed_binding.receiving_account()?
                    && claim.nullifier_key_commitment == reward.outputs[0].nullifier_key_commitment,
                "wrong initial reward viewing credential"
            );
            runtime
                .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
                .verify(
                    &signed.receiving_public_key,
                    &claim.signing_bytes()?,
                    NOV_VIEWING_KEY_CONTEXT_V2,
                    reward.signature,
                )?;
        }
        let paid = PaidEnrollment::verify(runtime, signed, &first, signed_binding)?;
        let intent = first.intent();
        let id = &intent.registration;
        ensure!(
            !self.identities.contains(id.primary_key_ref.as_slice()),
            "duplicate UCA registration"
        );
        let request = first.intent_digest();
        let account = signed_binding.receiving_account()?;
        ensure!(
            matches!(account, AccountId::Bytes32(_)) && account != self.treasury,
            "invalid asset account"
        );
        let binding = private_nov_owner_reference(&account);
        let op = if height == 1 {
            ensure!(
                pair.is_none()
                    && signed_binding.founder_asset_account == Some(account)
                    && binding == self.domain.founder_binding
                    && self.founder.identity == id.identity.as_str()
                    && self.founder.identity_key_ref == id.primary_key_ref
                    && signed_binding.receiving_key_ref == self.founder.asset_key_ref
                    && self.last_height == 0
                    && self.device == first.device_public_key()
                    && intent.device_scope
                        == ApplicationGrantSelectorV1::novonet_self_device(
                            self.domain.chain,
                            self.domain.signing_domain,
                            id.identity.clone(),
                            first.device_public_key()
                        )
                    && intent.expires_at_height == APPLICATION_GRANT_NO_EXPIRY,
                "incorrect founder binding"
            );
            let approval = h1::approval(&self.domain, &self.founder, first.device_public_key())?;
            h1::bind(&self.domain, request, origin, approval, |k| {
                read_state_value(&self.nodes, parent, k)
            })?;
            Issue::Founder { request, binding }
        } else {
            ensure!(
                signed_binding.founder_asset_account.is_none()
                    && !self.asset_keys.contains(&signed_binding.receiving_key_ref),
                "receiving key already registered"
            );
            let outputs = match pair.context("missing reward outputs")? {
                RewardEvidence::Opened(local) => {
                    let amounts = self.domain.next_reward_amounts(&self.nodes, parent)?;
                    check_allocation(&self.domain, local.outputs, binding, amounts)?
                }
                #[cfg(feature = "genesis-pair-qualification")]
                RewardEvidence::Binding(evidence) => evidence.verify(self, runtime, origin, raw)?,
            };
            Issue::Reward {
                request,
                binding,
                outputs,
            }
        };
        let controller = if height == 1 {
            self.founder_controller.clone()
        } else {
            AssetAccountAuthorityV2 {
                account: account.as_bytes().to_vec(),
                asset: NATIVE_NOV_ASSET,
                active: true,
                current_spend_epoch: 1,
                management_key_ref: signed_binding.receiving_key_ref,
                recovery_key_ref: None,
            }
        };
        use crate::native_pipeline::business::{
            uca_number::identity_number_key, uca_registration::origin_batch,
        };
        let old_number = identity_number_key(id.chain_id, &id.genesis, id.identity.as_str())?;
        ensure!(
            read_state_value(&self.nodes, parent, &old_number)?.is_none(),
            "identity already numbered"
        );
        let mut records = origin_batch::private_enrollment_records(
            &first,
            origin,
            Sha256::digest(raw).into(),
            timestamp_unix_ms,
        )?;
        records.extend(initial_view);
        records.extend(paid.credential_changes(origin, Sha256::digest(raw).into())?);
        let (preview, update) = self.domain.plan_with_binding(
            &self.nodes,
            parent,
            height,
            op,
            Some(&controller),
            Some(EnrollmentRecords(records, false)),
        )?;
        // Binding alone cannot establish correct HPKE delivery. Discard the
        // entire staged tree, including registrations and economic counters.
        #[cfg(feature = "genesis-pair-qualification")]
        if public_only {
            return Ok(preview);
        }
        self.asset_keys.insert(controller.management_key_ref);
        self.nodes.0.extend(update.nodes().clone());
        self.root = update.root();
        self.identities.insert(id.primary_key_ref.to_vec());
        self.last_height = height;
        Ok(preview)
    }
}

// Independent local reconstruction from role-checked inputs. No planner call.
fn verify_initial_root(
    d: &Domain,
    controller: &AssetAccountAuthorityV2,
    approval: NodeHash,
    view: &VerifiedView,
    p: &Preview,
    nodes: &Nodes,
    expected: &[novovm_protocol::private_nov::PrivateNovOutputV1; 2],
) -> Result<()> {
    use super::{
        issued_recovery::{IssueRoleV1, IssueSourceV1},
        private_economy::{stage_recovery, SUPPLY},
    };
    use crate::native_pipeline::{
        business::uca_spend_state::account_record_changes,
        state::tree::{stage_state_update, StateChange},
    };
    use novovm_protocol::{
        native_economics::{INITIAL_SUPPLY_ATOMS, NOV_ATOMS_PER_NOV},
        private_nov::private_note_state_key_v1,
    };
    let amount = 100_000_000u128 * NOV_ATOMS_PER_NOV;
    ensure!(
        controller.asset == NATIVE_NOV_ASSET
            && controller.active
            && controller.current_spend_epoch == 1
            && private_nov_owner_reference(&AccountId::Bytes32(
                controller.account.as_slice().try_into()?
            )) == d.founder_binding
            && amount * 2 == INITIAL_SUPPLY_ATOMS
            && p.issued_atoms == amount * 2
            && p.identity_fees_atoms == 0
            && p.recovery_count() == 2,
        "invalid genesis economics"
    );
    let domain = d.economic_domain()?;
    let mut supply = vec![0; 41];
    supply[9..25].copy_from_slice(&(amount * 2).to_be_bytes());
    let mut h = Sha256::new()
        .chain_update(b"NOV/private-economy/statement/v1\0")
        .chain_update(domain)
        .chain_update(empty_root())
        .chain_update([0; 41])
        .chain_update(d.founder_binding)
        .chain_update(&supply)
        .chain_update(b"NOV/private-economy/controller/v1\0")
        .chain_update(Sha256::digest(postcard::to_allocvec(controller)?));
    let mut writes = account_record_changes(d.chain, &d.signing_domain, controller)?;
    writes.extend(view.changes(d)?);
    writes.push(StateChange::Put {
        key: h1::PIN.to_vec(),
        value: approval.to_vec(),
    });
    writes.push(StateChange::Put {
        key: [SUPPLY, &domain[..]].concat(),
        value: supply,
    });
    for o in expected {
        h.update(amount.to_be_bytes());
        h.update(o.note_commitment);
        h.update(o.recovery_ciphertext_digest);
    }
    let statement = h.clone().finalize().into();
    let mut keys = BTreeSet::new();
    for (i, o) in expected.iter().enumerate() {
        let item = p.recovery_at(i, o)?;
        check_envelope(item)?;
        let key = private_note_state_key_v1(d.chain, &d.signing_domain, &o.note_commitment)?;
        ensure!(keys.insert(key.clone()), "duplicate genesis output");
        stage_recovery(
            &key,
            o,
            &item.recovery_ciphertext,
            IssueSourceV1 {
                role: if i == 0 {
                    IssueRoleV1::GenesisFounder
                } else {
                    IssueRoleV1::GenesisTreasury
                },
                parent_root: empty_root(),
                height_or_day: 0,
                index: i.try_into()?,
                statement,
            },
            &mut keys,
            &mut writes,
        )?;
        writes.push(StateChange::Put {
            key,
            value: o.recovery_ciphertext_digest.to_vec(),
        });
    }
    let rebuilt = stage_state_update(&Nodes(BTreeMap::new()), empty_root(), &writes)?;
    ensure!(
        rebuilt.root() == p.proposed_root
            && rebuilt.nodes() == &nodes.0
            && NodeHash::from(h.chain_update(rebuilt.root()).finalize()) == p.statement,
        "genesis reconstruction mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_protocol::private_nov::PrivateNovOutputV1;

    #[test]
    fn contribution_opening_requires_exact_output_and_current_parent_authority() -> Result<()> {
        use novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES;
        check_recipient_vector(&[7; MLDSA65_PUBLIC_KEY_BYTES], None)
    }

    #[test]
    #[ignore = "requires the independently qualified AOEM test runtime"]
    fn aoem_mldsa65_contribution_recipient() -> Result<()> {
        use anyhow::Context;
        use novovm_exec::AoemExecOpenOptions;

        let path =
            std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("missing AOEM test runtime")?;
        let runtime =
            AoemExecFacade::open(std::path::Path::new(&path), AoemExecOpenOptions::default())?;
        let verifier = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        // The ephemeral test key signs a viewing claim only. Never read wallet
        // custody material, close a period, sign an issuance or spend a note.
        let key = verifier.generate_keypair()?;
        check_recipient_vector(&key.public_key, Some((&verifier, &key.expanded_secret_key)))
    }

    fn check_recipient_vector(
        controller: &[u8],
        signing: Option<(&MldsaRuntime, &[u8])>,
    ) -> Result<()> {
        use crate::native_pipeline::{
            business::uca_spend_state::{account_record_changes, AssetAccountAuthorityV2},
            state::tree::stage_state_update,
        };
        // Reuse the structural opening and envelope vector. Neither this
        // authority fixture nor envelope framing proves real decryption.
        let account = AccountId::Bytes32([8; 32]);
        let authority = AssetAccountAuthorityV2 {
            account: account.as_bytes().to_vec(),
            asset: 1,
            active: true,
            current_spend_epoch: 2,
            management_key_ref: spend_key_ref_v1(controller)?,
            recovery_key_ref: None,
        };
        let mut nodes = Nodes(BTreeMap::new());
        let mut day = Day {
            chain: 1,
            genesis: [3; 32],
            parent_root: empty_root(),
            policy: [4; 32],
            day: 1,
            prior_in_year: 0,
            annual_limit: 20,
            cumulative_limit: 10,
            daily_limit: 10,
            actual: 10,
        };
        let claim = NovViewingKeyClaimV2 {
            chain_id: day.chain,
            genesis: day.genesis,
            account,
            authorization_epoch: 2,
            viewing_public_key: [5; 32],
            nullifier_key_commitment: [6; 32],
        };
        let witness = PrivateNovNoteOpeningV2 {
            owner: account,
            amount: 10,
            blinding: [9; 32],
            nullifier_key_commitment: claim.nullifier_key_commitment,
        };
        let recovery_ciphertext = [b"NVNREC01".as_slice(), &[1; 129]].concat();
        let output = witness.output(day.chain, &day.genesis, &recovery_ciphertext)?;
        let opened = LocallyOpenedIssue::check(
            day.chain,
            day.genesis,
            IssueOutput {
                output,
                recovery_ciphertext,
            },
            &witness,
        )?;
        let mut row = Allocation {
            beneficiary: [1; 32],
            atoms: 10,
            output,
        };
        let signature = signing
            .map(|(runtime, secret)| -> Result<Vec<u8>> {
                Ok(runtime.sign(
                    controller,
                    secret,
                    &claim.signing_bytes()?,
                    NOV_VIEWING_KEY_CONTEXT_V2,
                )?)
            })
            .transpose()?
            .unwrap_or_default();
        let recipient = ContributionRecipient {
            opened: &opened,
            claim: &claim,
            controller_public_key: controller,
            signature: &signature,
        };
        recipient.check_opening(&day, &row)?;
        row.atoms += 1;
        assert!(recipient.check_opening(&day, &row).is_err());
        row.atoms -= 1;
        let wrong = NovViewingKeyClaimV2 {
            account: AccountId::Bytes32([2; 32]),
            ..claim
        };
        assert!(ContributionRecipient {
            claim: &wrong,
            ..recipient
        }
        .check_opening(&day, &row)
        .is_err());
        let wrong = NovViewingKeyClaimV2 {
            nullifier_key_commitment: [1; 32],
            ..claim
        };
        assert!(ContributionRecipient {
            claim: &wrong,
            ..recipient
        }
        .check_opening(&day, &row)
        .is_err());
        row.output.note_commitment[0] ^= 1;
        assert!(recipient.check_opening(&day, &row).is_err());
        row.output = output;
        assert!(recipient.check_authority(&nodes, &day).is_err());
        for (active, epoch, key, valid) in [
            (true, 2, authority.management_key_ref, true),
            (false, 2, authority.management_key_ref, false),
            (true, 3, authority.management_key_ref, false),
            (true, 2, [1; 32], false),
        ] {
            let record = AssetAccountAuthorityV2 {
                active,
                current_spend_epoch: epoch,
                management_key_ref: key,
                ..authority.clone()
            };
            let st = stage_state_update(
                &nodes,
                empty_root(),
                &account_record_changes(day.chain, &day.genesis, &record)?,
            )?;
            nodes.0.extend(st.nodes().clone());
            day.parent_root = st.root();
            assert_eq!(recipient.check_authority(&nodes, &day).is_ok(), valid);
            if let Some((runtime, secret)) = signing {
                let verify = |credential: &ContributionRecipient<'_>, row: &Allocation| {
                    check_contribution_recipients(
                        &nodes,
                        runtime,
                        &day,
                        std::slice::from_ref(row),
                        std::slice::from_ref(credential),
                    )
                    .map(|(digest, bodies)| {
                        assert_eq!(bodies, vec![opened.item.recovery_ciphertext.as_slice()]);
                        digest
                    })
                };
                if !valid {
                    assert!(verify(&recipient, &row).is_err());
                    continue;
                }
                let expected = verify(&recipient, &row)?;
                let wrong_context = runtime.sign(
                    controller,
                    secret,
                    &claim.signing_bytes()?,
                    b"NOV/test/other-context",
                )?;
                assert!(verify(
                    &ContributionRecipient {
                        signature: &wrong_context,
                        ..recipient
                    },
                    &row
                )
                .is_err());
                let mut signature_error = signature.clone();
                signature_error[0] ^= 1;
                assert!(verify(
                    &ContributionRecipient {
                        signature: &signature_error,
                        ..recipient
                    },
                    &row
                )
                .is_err());
                let other = NovViewingKeyClaimV2 {
                    viewing_public_key: [10; 32],
                    ..claim
                };
                assert!(verify(
                    &ContributionRecipient {
                        claim: &other,
                        ..recipient
                    },
                    &row
                )
                .is_err());
                let other_signature = runtime.sign(
                    controller,
                    secret,
                    &other.signing_bytes()?,
                    NOV_VIEWING_KEY_CONTEXT_V2,
                )?;
                let alternate = ContributionRecipient {
                    claim: &other,
                    signature: &other_signature,
                    ..recipient
                };
                assert_ne!(verify(&alternate, &row)?, expected);
                let re_signed = runtime.sign(
                    controller,
                    secret,
                    &claim.signing_bytes()?,
                    NOV_VIEWING_KEY_CONTEXT_V2,
                )?;
                assert_eq!(
                    verify(
                        &ContributionRecipient {
                            signature: &re_signed,
                            ..recipient
                        },
                        &row
                    )?,
                    expected
                );
                let redirected = Allocation {
                    beneficiary: [2; 32],
                    ..row
                };
                assert_ne!(verify(&recipient, &redirected)?, expected);
            }
        }
        Ok(())
    }

    #[test]
    fn opening_must_match_native_economic_roles_and_reward_split() -> Result<()> {
        use novovm_protocol::native_economics::{enrollment_amounts, EnrollmentFeeSource};
        // Structural commitment vectors only, no wallet credentials or spend.
        let owner = |id| AccountId::Bytes32([id; 32]);
        let d = Domain {
            chain: 1,
            signing_domain: [9; 32],
            founder_binding: private_nov_owner_reference(&owner(1)),
            treasury_binding: private_nov_owner_reference(&owner(2)),
        };
        let open = |id, amount, damage| -> Result<LocallyOpenedIssue> {
            let witness = PrivateNovNoteOpeningV2 {
                owner: owner(id),
                amount,
                blinding: [id; 32],
                nullifier_key_commitment: [8; 32],
            };
            let mut body = [b"NVNREC01".as_slice(), &[id; 129]].concat();
            let output = witness.output(d.chain, &d.signing_domain, &body)?;
            if damage {
                body[10] ^= 1;
            }
            LocallyOpenedIssue::check(
                d.chain,
                d.signing_domain,
                IssueOutput {
                    output,
                    recovery_ciphertext: body,
                },
                &witness,
            )
        };
        let g = GENESIS_ALLOCATION_ATOMS;
        let genesis = |a, b| check_allocation(&d, [a, b], d.founder_binding, [g; 2]);
        genesis(open(1, g, false)?, open(2, g, false)?)?;
        assert!(genesis(open(2, g, false)?, open(1, g, false)?).is_err());
        assert!(genesis(open(1, g - 1, false)?, open(2, g + 1, false)?).is_err());
        assert!(open(1, g, true).is_err());
        let recipient = private_nov_owner_reference(&owner(3));
        for rank in [0, 100, 500, 5000, 9999] {
            let rule = enrollment_amounts(rank, EnrollmentFeeSource::Reward)?;
            let (a, b) = (rule.recipient_atoms, rule.treasury_atoms);
            let reward = |x, y| check_allocation(&d, [x, y], recipient, [a, b]);
            reward(open(3, a, false)?, open(2, b, false)?)?;
            assert!(reward(open(1, a, false)?, open(2, b, false)?).is_err());
            assert!(reward(open(3, a, false)?, open(1, b, false)?).is_err());
            assert!(reward(open(3, a + 1, false)?, open(2, b - 1, false)?).is_err());
            let mut wrong = open(3, a, false)?;
            wrong.signing_domain[0] ^= 1;
            assert!(reward(wrong, open(2, b, false)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn envelope_shape_is_mandatory_for_both_slots() {
        // Layout only. No authentic ciphertext or authority is asserted.
        let item = || IssueOutput {
            output: PrivateNovOutputV1 {
                note_commitment: [0; 32],
                recovery_ciphertext_digest: [0; 32],
            },
            recovery_ciphertext: [b"NVNREC01".as_slice(), &[0; 129]].concat(),
        };
        for index in 0..2 {
            let mut pair = [item(), item()];
            assert!(check_pair(&pair).is_ok());
            pair[index].recovery_ciphertext[7] = 0;
            assert!(check_pair(&pair).is_err());
            pair[index] = item();
            pair[index].recovery_ciphertext.pop();
            assert!(check_pair(&pair).is_err());
        }
    }
}

#[cfg(test)]
#[path = "genesis3_tests.rs"]
pub(crate) mod genesis3_tests;
