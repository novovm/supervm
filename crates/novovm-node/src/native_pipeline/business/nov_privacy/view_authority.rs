//! Receive-only policy on the existing UCA authority. No spending capability.
use super::*;
use crate::native_pipeline::{
    business::uca_spend_state::account_record_changes, state::tree::StateChange,
};

/// Detached H0 qualification input. The expected state root must be pinned
/// independently. Possession alone cannot appoint a treasury controller.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenesisView {
    pub account: NodeHash,
    pub controller: Vec<u8>,
    pub viewing_public: NodeHash,
    pub nullifier_commitment: NodeHash,
    pub signature: Vec<u8>,
}

pub struct VerifiedView {
    founder_account: AccountId,
    pub(super) founder_digest: NodeHash,
    controller: AssetAccountAuthorityV2,
    pub(super) digest: NodeHash,
}

fn key(d: &Domain, account: &AccountId) -> Result<Vec<u8>> {
    Ok(view_key(d.economic_domain()?, account))
}

pub(crate) fn view_key(pin: NodeHash, account: &AccountId) -> Vec<u8> {
    [
        b"NOV/uca/view/v1/".as_slice(),
        &pin,
        &private_nov_owner_reference(account),
    ]
    .concat()
}

fn record(spend: u64, view: u64, digest: NodeHash) -> Vec<u8> {
    [spend.to_be_bytes().as_slice(), &view.to_be_bytes(), &digest].concat()
}

impl GenesisView {
    pub(crate) fn verify(
        &self,
        d: &Domain,
        founder: &AssetAccountAuthorityV2,
        runtime: &AoemExecFacade,
        receiver: &GenesisView,
    ) -> Result<VerifiedView> {
        let account = AccountId::Bytes32(self.account);
        let management_key_ref = spend_key_ref_v1(&self.controller)?;
        ensure!(
            self.account != [0; 32]
                && private_nov_owner_reference(&account) == d.treasury_binding
                && management_key_ref != founder.management_key_ref
                && Some(management_key_ref) != founder.recovery_key_ref,
            "invalid treasury receiver"
        );
        let founder_account = AccountId::Bytes32(receiver.account);
        ensure!(
            founder.active
                && founder.asset == NATIVE_NOV_ASSET
                && founder.current_spend_epoch == 1
                && founder.account.as_slice() == receiver.account
                && private_nov_owner_reference(&founder_account) == d.founder_binding
                && spend_key_ref_v1(&receiver.controller)? == founder.management_key_ref
                && receiver.viewing_public != self.viewing_public,
            "invalid founder receiver"
        );
        Ok(VerifiedView {
            founder_account,
            founder_digest: receiver.verify_claim(d, runtime)?,
            digest: self.verify_claim(d, runtime)?,
            controller: AssetAccountAuthorityV2 {
                account: self.account.to_vec(),
                asset: NATIVE_NOV_ASSET,
                active: true,
                current_spend_epoch: 1,
                management_key_ref,
                recovery_key_ref: None,
            },
        })
    }
    pub(super) fn claim(&self, d: &Domain) -> NovViewingKeyClaimV2 {
        NovViewingKeyClaimV2 {
            chain_id: d.chain,
            genesis: d.signing_domain,
            account: AccountId::Bytes32(self.account),
            authorization_epoch: 1,
            viewing_public_key: self.viewing_public,
            nullifier_key_commitment: self.nullifier_commitment,
        }
    }
    fn verify_claim(&self, d: &Domain, runtime: &AoemExecFacade) -> Result<NodeHash> {
        let msg = self.claim(d).signing_bytes()?;
        runtime
            .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
            .verify(
                &self.controller,
                &msg,
                NOV_VIEWING_KEY_CONTEXT_V2,
                &self.signature,
            )?;
        Ok(Sha256::digest(msg).into())
    }
}
impl VerifiedView {
    pub(super) fn changes(&self, d: &Domain) -> Result<Vec<StateChange>> {
        let account = AccountId::Bytes32(self.controller.account.as_slice().try_into()?);
        ensure!(
            private_nov_owner_reference(&account) == d.treasury_binding,
            "wrong treasury"
        );
        let mut writes = account_record_changes(d.chain, &d.signing_domain, &self.controller)?;
        writes.push(StateChange::Put {
            key: key(d, &account)?,
            value: record(1, 1, self.digest),
        });
        ensure!(
            private_nov_owner_reference(&self.founder_account) == d.founder_binding,
            "wrong founder"
        );
        writes.push(StateChange::Put {
            key: key(d, &self.founder_account)?,
            value: record(1, 1, self.founder_digest),
        });
        Ok(writes)
    }
}

fn read(
    d: &Domain,
    nodes: &dyn StateNodeReader,
    root: NodeHash,
    account: &AccountId,
) -> Result<(u64, u64, NodeHash)> {
    let data = read_state_value(nodes, root, &key(d, account)?)?
        .context("no current viewing authority")?;
    decode_record(&data)
}

pub(crate) fn decode_record(data: &[u8]) -> Result<(u64, u64, NodeHash)> {
    ensure!(data.len() == 48, "invalid viewing record");
    let spend = u64::from_be_bytes(data[..8].try_into()?);
    let view = u64::from_be_bytes(data[8..16].try_into()?);
    let digest = data[16..].try_into()?;
    ensure!(
        spend != 0 && view != 0 && digest != [0; 32],
        "invalid viewing record fields"
    );
    Ok((spend, view, digest))
}

/// Check a signed-claim payload against the current private supply tree.
/// The caller must also authenticate the root, controller and signature.
pub(crate) fn current_view_at(
    tree: &dyn StateNodeReader,
    root: NodeHash,
    economic_pin: NodeHash,
    claim: &NovViewingKeyClaimV2,
) -> Result<(u64, NodeHash)> {
    let read = |k: &[u8]| read_state_value(tree, root, k);
    super::super::private_economy::verified_supply(economic_pin, read)?;
    let bytes = read(&view_key(economic_pin, &claim.account))?
        .context("missing current NOV viewing record")?;
    let (spend, view, digest) = decode_record(&bytes)?;
    ensure!(
        spend == claim.authorization_epoch
            && digest == NodeHash::from(Sha256::digest(claim.signing_bytes()?)),
        "superseded NOV viewing credential"
    );
    Ok((view, digest))
}

pub(super) fn initial(d: &Domain, claim: &NovViewingKeyClaimV2) -> Result<StateChange> {
    ensure!(
        claim.authorization_epoch == 1
            && claim.chain_id == d.chain
            && claim.genesis == d.signing_domain,
        "wrong initial viewing authority"
    );
    initial_for_pin(d.economic_domain()?, claim)
}

pub(crate) fn initial_for_pin(pin: NodeHash, claim: &NovViewingKeyClaimV2) -> Result<StateChange> {
    ensure!(claim.authorization_epoch == 1, "wrong initial view epoch");
    Ok(StateChange::Put {
        key: view_key(pin, &claim.account),
        value: record(1, 1, Sha256::digest(claim.signing_bytes()?).into()),
    })
}

pub(super) fn require_current(
    review: &AllocationReview,
    claim: &NovViewingKeyClaimV2,
) -> Result<()> {
    let (spend, _, digest) = read(&review.domain, &review.nodes, review.root, &claim.account)?;
    ensure!(
        spend == claim.authorization_epoch
            && digest == NodeHash::from(Sha256::digest(claim.signing_bytes()?)),
        "superseded viewing credential"
    );
    Ok(())
}

pub const ROTATE: &[u8] = b"NOV/uca/rotate-view/v1";
pub fn rotation_intent(
    root: NodeHash,
    prior: NodeHash,
    next: u64,
    claim: &NovViewingKeyClaimV2,
) -> Result<Vec<u8>> {
    ensure!(
        next > 1 && root != [0; 32] && prior != [0; 32],
        "invalid viewing transition"
    );
    Ok([
        ROTATE,
        &root,
        &prior,
        &next.to_be_bytes(),
        &claim.signing_bytes()?,
    ]
    .concat())
}

impl AllocationReview {
    /// Candidate-only state transition. Authenticate the current UCA controller
    /// and the new detached credential separately from its one-shot rotation.
    pub fn rotate_view(
        &mut self,
        runtime: &AoemExecFacade,
        parent: NodeHash,
        claim: &NovViewingKeyClaimV2,
        controller: &[u8],
        credential_signature: &[u8],
        rotation_signature: &[u8],
    ) -> Result<NodeHash> {
        let d = &self.domain;
        ensure!(
            parent == self.root
                && claim.chain_id == d.chain
                && claim.genesis == d.signing_domain
                && matches!(claim.account, AccountId::Bytes32(_)),
            "wrong viewing rotation domain"
        );
        let account = Account::try_from(claim.account.as_bytes()).map_err(anyhow::Error::msg)?;
        let at = read_account_authority_with(d.chain, &d.signing_domain, &account, |k| {
            read_state_value(&self.nodes, parent, k)
        })?;
        let (spend, epoch, prior) = read(d, &self.nodes, parent, &claim.account)?;
        ensure!(
            at.active
                && at.current_spend_epoch == spend
                && claim.authorization_epoch == spend
                && at.management_key_ref == spend_key_ref_v1(controller)?,
            "unauthorized viewing rotation"
        );
        let next = epoch.checked_add(1).context("view epoch exhausted")?;
        let msg = claim.signing_bytes()?;
        let digest = Sha256::digest(&msg).into();
        ensure!(prior != digest, "unchanged viewing credential");
        let verifier = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        verifier.verify(
            controller,
            &msg,
            NOV_VIEWING_KEY_CONTEXT_V2,
            credential_signature,
        )?;
        verifier.verify(
            controller,
            &rotation_intent(parent, prior, next, claim)?,
            ROTATE,
            rotation_signature,
        )?;
        let update = crate::native_pipeline::state::tree::stage_state_update(
            &self.nodes,
            parent,
            &[StateChange::Put {
                key: key(d, &claim.account)?,
                value: record(spend, next, digest),
            }],
        )?;
        self.nodes.0.extend(update.nodes().clone());
        self.root = update.root();
        Ok(self.root)
    }
}
