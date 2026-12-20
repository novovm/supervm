//! Local wallet custody only. Never publish the controller or its signature.
//! These signatures do not establish hidden ring ownership or admit a spend.
use super::{NodeHash, VerifiedFeeSealedOriginBatch};
use crate::native_pipeline::service::network::InstalledNovRecipientState;
use anyhow::{ensure, Context, Result};
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, MldsaRuntime},
    resident::classic_privacy::{WalletFeePolicy, WalletFeeRounding, WalletFeeSplitRemainder},
};
use novovm_protocol::native_query::AccountId;
use novovm_protocol::uca_spend::{
    spend_key_ref_v1, MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

type Key = [u8; MLDSA65_PUBLIC_KEY_BYTES];
type Signature = Zeroizing<[u8; MLDSA65_SIGNATURE_BYTES]>;
const CONTROL: &[u8] = b"NOV/Classic/UCA/controller/v1";
const ONCE: &[u8] = b"NOV/Classic/UCA/once/v1";

pub struct LocalSpendReview<'a> {
    pub payer: &'a NodeHash,
    pub epoch: u64,
    pub controller: &'a Key,
    pub one_time: &'a Key,
    /// Expected digest of the locally built and reviewed CLSAG transaction.
    pub transaction: NodeHash,
    pub origin: NodeHash,
    pub policy: WalletFeePolicy,
}

impl LocalSpendReview<'_> {
    fn request(&self) -> Result<NodeHash> {
        ensure!(
            self.controller != self.one_time && self.epoch > 0,
            "invalid custody roles"
        );
        let mut h = Sha256::new();
        h.update(CONTROL);
        h.update(self.origin);
        h.update(self.transaction);
        h.update(self.payer);
        h.update(self.epoch.to_be_bytes());
        h.update(spend_key_ref_v1(self.controller)?);
        h.update(spend_key_ref_v1(self.one_time)?);
        let p = self.policy;
        h.update(p.rate_bps.to_be_bytes());
        h.update([u8::from(p.rounding == WalletFeeRounding::Ceil)]);
        h.update(p.minimum.to_be_bytes());
        h.update(p.maximum.to_be_bytes());
        h.update(p.service_share_bps.to_be_bytes());
        h.update([u8::from(
            p.split_remainder == WalletFeeSplitRemainder::Network,
        )]);
        Ok(h.finalize().into())
    }

    fn sign(
        self,
        runtime: &MldsaRuntime,
        mut check_current: impl FnMut() -> Result<()>,
        approve: impl FnOnce(&Key, &'static [u8], &NodeHash) -> Result<Signature>,
        sign_once: impl FnOnce(&Key, &'static [u8], &NodeHash) -> Result<Signature>,
    ) -> Result<(Signature, Signature)> {
        ensure!(
            runtime.parameters() == AoemMldsaParameterSet::MlDsa65,
            "requires ML-DSA-65"
        );
        let request = self.request()?;
        check_current()?;
        let first = approve(self.controller, CONTROL, &request)?;
        runtime.verify(self.controller, &request, CONTROL, &first[..])?;
        let second_request: NodeHash = Sha256::new()
            .chain_update(ONCE)
            .chain_update(request)
            .chain_update(&first[..])
            .finalize()
            .into();
        check_current()?;
        let second = sign_once(self.one_time, ONCE, &second_request)?;
        runtime.verify(self.one_time, &second_request, ONCE, &second[..])?;
        check_current()?;
        Ok((first, second))
    }
}

impl VerifiedFeeSealedOriginBatch<'_> {
    /// Wallet-local only. Recheck the installed certified head and live user
    /// consent before each protected callback and before accepting its result.
    pub fn sign_local_review(
        &self,
        resolver: &mut InstalledNovRecipientState,
        runtime: &MldsaRuntime,
        review: LocalSpendReview<'_>,
        mut check_consent: impl FnMut() -> Result<()>,
        approve: impl FnOnce(&Key, &'static [u8], &NodeHash) -> Result<Signature>,
        sign_once: impl FnOnce(&Key, &'static [u8], &NodeHash) -> Result<Signature>,
    ) -> Result<(Signature, Signature)> {
        let spend = self
            .spends()
            .iter()
            .find(|s| s.signed_transaction_sha256() == review.transaction)
            .context("reviewed transaction not in verified batch")?;
        ensure!(
            review.origin == spend.resolved().origin_statement().commitment()
                && review.policy == self.fee_policy(),
            "reviewed origins or fee policy changed"
        );
        let parent = self.parent();
        let account = AccountId::Bytes32(*review.payer);
        let key = spend_key_ref_v1(review.controller)?;
        let epoch = review.epoch;
        review.sign(
            runtime,
            || {
                let at = resolver.read_account(&account)?;
                ensure!(
                    at.chain_id == parent.chain_id
                        && at.genesis == parent.genesis_config_commitment
                        && at.height == parent.parent_height
                        && at.block_hash == parent.parent_block_hash
                        && at.state_root == parent.parent_state_root
                        && at.account == account
                        && at.active
                        && at.authorization_epoch == epoch
                        && at.management_key_ref == key,
                    "Classic review no longer matches the certified UCA controller"
                );
                check_consent()
            },
            approve,
            sign_once,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};

    #[test]
    #[ignore = "requires a pinned AOEM signing runtime, transcript coverage only"]
    fn actual_classic_dual_custody() -> Result<()> {
        let path =
            std::fs::canonicalize(std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM")?)?;
        ensure!(
            format!("{:X}", Sha256::digest(std::fs::read(&path)?))
                .eq_ignore_ascii_case(&std::env::var("NOVOVM_AOEM_TEST_SHA256")?),
            "unexpected runtime"
        );
        let owner = AoemExecFacade::open(path, AoemExecOpenOptions::default())?;
        let rt = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let a = rt.generate_keypair()?;
        let b = rt.generate_keypair()?;
        let controller: &Key = a.public_key.as_slice().try_into()?;
        let one_time: &Key = b.public_key.as_slice().try_into()?;
        let review = || LocalSpendReview {
            payer: &[1; 32],
            epoch: 1,
            controller,
            one_time,
            transaction: [2; 32],
            origin: [3; 32],
            policy: WalletFeePolicy {
                rate_bps: 10,
                rounding: WalletFeeRounding::Ceil,
                minimum: 0,
                maximum: u128::MAX,
                service_share_bps: 6234,
                split_remainder: WalletFeeSplitRemainder::Service,
            },
        };
        let sign = |key: &Key, ctx: &'static [u8], msg: &NodeHash| -> Result<Signature> {
            let secret = if key == controller {
                &a.expanded_secret_key
            } else {
                &b.expanded_secret_key
            };
            let raw = Zeroizing::new(rt.sign(key, secret, msg, ctx)?);
            Ok(Zeroizing::new(raw.as_slice().try_into()?))
        };
        let (first, second) = review().sign(&rt, || Ok(()), sign, sign)?;
        for i in 0..5 {
            let mut changed = review();
            match i {
                0 => changed.origin[0] ^= 1,
                1 => changed.transaction[0] ^= 1,
                2 => changed.epoch += 1,
                3 => changed.policy.rate_bps += 1,
                _ => changed.payer = &[4; 32],
            }
            assert!(changed
                .sign(
                    &rt,
                    || Ok(()),
                    |_, _, _| Ok(first.clone()),
                    |_, _, _| panic!("second callback")
                )
                .is_err());
        }
        assert!(review()
            .sign(&rt, || Ok(()), sign, |_, _, _| Ok(first.clone()))
            .is_err());
        assert!(review()
            .sign(
                &rt,
                || Ok(()),
                |_, _, _| Ok(second),
                |_, _, _| panic!("wrong role")
            )
            .is_err());
        let mut same = review();
        same.one_time = controller;
        assert!(same.request().is_err());
        for stop in 1..=3 {
            let mut checks = 0;
            assert!(review()
                .sign(
                    &rt,
                    || {
                        checks += 1;
                        ensure!(checks != stop, "cancelled");
                        Ok(())
                    },
                    |k, c, m| {
                        assert!(stop > 1);
                        sign(k, c, m)
                    },
                    |k, c, m| {
                        assert!(stop > 2);
                        sign(k, c, m)
                    }
                )
                .is_err());
            assert_eq!(checks, stop);
        }
        Ok(())
    }
}
