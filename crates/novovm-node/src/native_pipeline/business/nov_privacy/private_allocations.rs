//! Local transcript review only. A historical approval authorizes its original
//! manifest, never issuance on another chain. No state updates leave this module.
//! This local check requires the original amount and owner to match the rule.
//! Never forward opening material to a node. A private proof of authorization
//! and verifiable encryption remain mandatory before admission.
use super::private_economy::{Domain, Issue, IssueOutput, Preview};
use crate::native_pipeline::{
    business::uca_registration::paid_enrollment::PaidEnrollment,
    service::config::uca_genesis::{
        GenesisFounderAuthorityV1, UcaGenesisApprovalV2, UcaGenesisManifestV2,
    },
    state::tree::{empty_root, NodeHash, StateNodeReader},
};
use anyhow::{ensure, Result};
use novovm_exec::AoemExecFacade;
use novovm_protocol::{
    native_economics::{SignedEconomicEnrollmentV1, GENESIS_ALLOCATION_ATOMS},
    native_query::AccountId,
    private_nov::{private_nov_owner_reference, PrivateNovNoteOpeningV2},
    uca_application::{ApplicationGrantSelectorV1, APPLICATION_GRANT_NO_EXPIRY},
};
use std::collections::{BTreeMap, BTreeSet};

struct Nodes(BTreeMap<NodeHash, Vec<u8>>);
impl StateNodeReader for Nodes {
    fn read_node(&self, h: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(h).cloned())
    }
}

pub struct AllocationReview {
    domain: Domain,
    founder: GenesisFounderAuthorityV1,
    device: Option<Vec<u8>>,
    treasury: AccountId,
    nodes: Nodes,
    root: NodeHash,
    last_height: u64,
    identities: BTreeSet<Vec<u8>>,
}

/// Process-local witness check only. No transport codec, public fields or
/// debug output. Neither an opening nor its blinding is retained by review.
pub struct LocallyOpenedIssue {
    item: IssueOutput,
    chain: u64,
    signing_domain: NodeHash,
    owner: NodeHash,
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
            atoms: opening.amount,
        })
    }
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
    for item in pair {
        // Current wallet NVNREC01 envelope. Shape alone proves no opening.
        ensure!(
            item.recovery_ciphertext.len() == 8 + 32 + 81 + 16
                && item.recovery_ciphertext.starts_with(b"NVNREC01"),
            "unsupported wallet recovery envelope"
        );
    }
    Ok(())
}

impl AllocationReview {
    pub fn start(
        manifest: &UcaGenesisManifestV2,
        version: u32,
        runtime: &AoemExecFacade,
        pin: NodeHash,
        approvals: &[UcaGenesisApprovalV2],
        pair: [LocallyOpenedIssue; 2],
    ) -> Result<(Self, Preview)> {
        let signing_domain =
            manifest.verify_allocation_approvals(version, runtime, pin, approvals)?;
        let (founder, treasury) = manifest.private_allocation_roles()?;
        let treasury = AccountId::Bytes32(treasury);
        let account = AccountId::Bytes32(founder.asset_account.as_slice().try_into()?);
        let domain = Domain {
            chain: manifest.genesis.chain_id,
            signing_domain,
            founder_binding: private_nov_owner_reference(&account),
            treasury_binding: private_nov_owner_reference(&treasury),
        };
        let pair = check_allocation(
            &domain,
            pair,
            domain.founder_binding,
            [GENESIS_ALLOCATION_ATOMS; 2],
        )?;
        let mut nodes = Nodes(BTreeMap::new());
        let (preview, update) = domain.plan(&nodes, empty_root(), 0, Issue::Genesis(pair))?;
        nodes.0.extend(update.nodes().clone());
        Ok((
            Self {
                domain,
                founder,
                device: manifest.founder_transport_public_key()?.map(Vec::from),
                treasury,
                nodes,
                root: update.root(),
                last_height: 0,
                identities: BTreeSet::new(),
            },
            preview,
        ))
    }

    /// Replay ordered, signed enrollment evidence. H1 has no output pair.
    /// Sponsorship requires a separate authenticated spend, never an issuance.
    pub fn review_enrollment(
        &mut self,
        runtime: &AoemExecFacade,
        parent: NodeHash,
        height: u64,
        raw: &[u8],
        pair: Option<[LocallyOpenedIssue; 2]>,
    ) -> Result<Preview> {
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
        PaidEnrollment::verify(runtime, signed, &first, signed_binding)?;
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
                    && self
                        .device
                        .as_deref()
                        .map_or(true, |key| key == first.device_public_key())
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
            Issue::Founder { request, binding }
        } else {
            ensure!(
                signed_binding.founder_asset_account.is_none()
                    && signed_binding.receiving_key_ref != self.founder.asset_key_ref,
                "founder cannot receive a reward"
            );
            let outputs = pair.ok_or_else(|| anyhow::anyhow!("missing reward outputs"))?;
            let amounts = self.domain.next_reward_amounts(&self.nodes, parent)?;
            let outputs = check_allocation(&self.domain, outputs, binding, amounts)?;
            Issue::Reward {
                request,
                binding,
                outputs,
            }
        };
        let (preview, update) = self.domain.plan(&self.nodes, parent, height, op)?;
        self.nodes.0.extend(update.nodes().clone());
        self.root = update.root();
        self.identities.insert(id.primary_key_ref.to_vec());
        self.last_height = height;
        Ok(preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_protocol::private_nov::PrivateNovOutputV1;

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
