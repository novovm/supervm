//! Local H0 custody review only. Neither signature is a proof of issuance.
//! No receipt, database write, verifier bypass or public witness codec.
use super::*;
use novovm_protocol::{
    private_nov::{
        independent::Parent, PrivateNovFeePolicyV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1, PRIVATE_NOV_SPEND_CONTEXT_V1,
    },
    private_nov_k13,
    uca_spend::AssetSpendIntentV3,
};
use zeroize::Zeroizing;

pub struct Request<'a> {
    pub intent: &'a AssetSpendIntentV3,
    pub public: &'a PrivateNovPublicInputsV1,
    pub witness: &'a PrivateNovPaymentWitnessV1<'a>,
    pub claim: &'a NovViewingKeyClaimV2,
    pub viewing_authorization: &'a [u8],
    pub controller: &'a [u8],
    pub authorization: &'a [u8],
    pub ephemeral: &'a [u8],
    pub ephemeral_signature: &'a [u8],
}

/// These pins must come from the independent reviewer, never the request.
pub struct ReviewPins<'a> {
    pub block: NodeHash,
    pub contract: NodeHash,
    pub fee: &'a PrivateNovFeePolicyV1,
    #[cfg(test)]
    pub(crate) experimental_treasury: Option<NodeHash>,
}

impl AllocationReview {
    /// Only for the H1 prefix. A successful local check cannot authorize
    /// publication. Durable nullifier exclusion belongs to consensus.
    pub fn review_initial_spend(
        &mut self,
        verifier: &MldsaRuntime,
        pins: &ReviewPins<'_>,
        r: &Request<'_>,
    ) -> Result<()> {
        ensure!(
            self.last_height == 1 && verifier.parameters() == AoemMldsaParameterSet::MlDsa65,
            "expected verified H1 and ML-DSA-65"
        );
        ensure!(
            pins.fee.vault == self.domain.treasury_binding,
            "wrong vault"
        );
        ensure!(private_nov_k13::UCA32, "native UCA32 suite required");
        let payer: NodeHash = r.intent.payer.as_slice().try_into()?;
        let owner = private_nov_owner_reference(&AccountId::Bytes32(payer));
        let (index, key, epoch) = if owner == self.domain.founder_binding {
            let account = Account::try_from(payer.as_slice()).map_err(anyhow::Error::msg)?;
            let current = read_account_authority_with(
                self.domain.chain,
                &self.domain.signing_domain,
                &account,
                |k| read_state_value(&self.nodes, self.root, k),
            )?;
            ensure!(
                current == self.founder_controller
                    && current.active
                    && current.asset == NATIVE_NOV_ASSET,
                "founder authority mismatch"
            );
            (0, current.management_key_ref, current.current_spend_epoch)
        } else {
            ensure!(
                owner == self.domain.treasury_binding,
                "unrecognized genesis role"
            );
            #[cfg(not(test))]
            anyhow::bail!("treasury spend policy unapproved");
            #[cfg(test)]
            {
                let key = pins
                    .experimental_treasury
                    .ok_or_else(|| anyhow::anyhow!("treasury disabled"))?;
                ensure!(
                    key != self.founder.asset_key_ref
                        && key != spend_key_ref_v1(&self.device)?
                        && key != self.root_spend_ref,
                    "overlapping treasury authority"
                );
                (1, key, 1)
            }
        };
        ensure!(
            r.intent.asset == NATIVE_NOV_ASSET
                && spend_key_ref_v1(r.controller)? == key
                && r.controller != self.device
                && r.controller != r.ephemeral
                && r.witness.consumed.len() == 1
                && r.witness.consumed[0].output == self.initial[index]
                && r.witness.consumed[0].opening.amount == GENESIS_ALLOCATION_ATOMS,
            "wrong H0 input or controller"
        );
        ensure!(
            r.claim.chain_id == self.domain.chain
                && r.claim.genesis == self.domain.signing_domain
                && r.claim.account == AccountId::Bytes32(payer)
                && r.claim.authorization_epoch == epoch
                && r.claim.nullifier_key_commitment
                    == r.witness.consumed[0].opening.nullifier_key_commitment,
            "viewing grant not bound to this H0 note"
        );
        verifier.verify(
            r.controller,
            &r.claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
            r.viewing_authorization,
        )?;
        let parent = Parent {
            chain_id: self.domain.chain,
            genesis: self.domain.signing_domain,
            height: 1,
            block_hash: pins.block,
            root: self.root,
            effect_contract: pins.contract,
            controller_account: payer,
            active_controller: Some((key, epoch)),
            fee: pins.fee,
        };
        let (statement, message) = parent.review_statement::<anyhow::Error, _>(
            r.public,
            r.intent,
            r.witness,
            r.ephemeral,
            Zeroizing::new,
            |root, k| read_state_value(&self.nodes, *root, k),
        )?;
        verifier.verify(
            r.controller,
            &message,
            PRIVATE_NOV_SPEND_CONTEXT_V1,
            r.authorization,
        )?;
        verifier.verify(
            r.ephemeral,
            &statement,
            private_nov_k13::SPEND_CONTEXT,
            r.ephemeral_signature,
        )?;
        ensure!(
            self.reviewed.insert(r.public.nullifiers[0]),
            "already reviewed H0 input"
        );
        Ok(())
    }
}
