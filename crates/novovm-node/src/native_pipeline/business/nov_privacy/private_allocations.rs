//! Local transcript review only. A historical approval authorizes its original
//! manifest, never issuance on another chain. No state updates leave this module.
//! Amount/recipient openings and recovery encryption still require independent
//! proof before any admission. The transient account bindings stay local.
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
    native_economics::SignedEconomicEnrollmentV1,
    native_query::AccountId,
    private_nov::private_nov_owner_reference,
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
        pair: [IssueOutput; 2],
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
        check_pair(&pair)?;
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
        pair: Option<[IssueOutput; 2]>,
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
            check_pair(&outputs)?;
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
