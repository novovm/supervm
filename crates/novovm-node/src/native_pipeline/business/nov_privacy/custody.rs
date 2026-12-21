//! Local wallet custody and independent one-time signature verification. Never publish the controller or its signature.
//! These signatures do not establish hidden ring ownership or admit a spend.
use super::{NodeHash, VerifiedFeeSealedOriginBatch};
use crate::native_pipeline::service::network::InstalledNovRecipientState;
use anyhow::{ensure, Context, Result};
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, MldsaRuntime, MldsaVerifyInput, OwnedMldsaVerifier},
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
const ONCE: &[u8] = b"NOV/Classic/UCA/once/v2";

#[derive(Clone, Copy)]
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

/// Signature evidence alone cannot authorize the key. The approval digest is
/// opaque to the node until an independent ownership check authenticates it.
pub struct ClassicOneTimeSignature<'a> {
    pub public_key: &'a Key,
    pub approval_digest: NodeHash,
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
}

fn policy_bytes(p: WalletFeePolicy) -> [u8; 38] {
    let mut bytes = [0; 38];
    bytes[..2].copy_from_slice(&p.rate_bps.to_be_bytes());
    bytes[2] = u8::from(p.rounding == WalletFeeRounding::Ceil);
    bytes[3..19].copy_from_slice(&p.minimum.to_be_bytes());
    bytes[19..35].copy_from_slice(&p.maximum.to_be_bytes());
    bytes[35..37].copy_from_slice(&p.service_share_bps.to_be_bytes());
    bytes[37] = u8::from(p.split_remainder == WalletFeeSplitRemainder::Network);
    bytes
}

fn one_time_request(
    origin: NodeHash,
    transaction: NodeHash,
    policy: WalletFeePolicy,
    key: &Key,
    approval: &NodeHash,
) -> Result<NodeHash> {
    let mut h = Sha256::new();
    h.update(ONCE);
    h.update(origin);
    h.update(transaction);
    h.update(policy_bytes(policy));
    h.update(spend_key_ref_v1(key)?);
    h.update(approval);
    Ok(h.finalize().into())
}

fn verify_rows(
    verifier: &OwnedMldsaVerifier,
    subjects: impl ExactSizeIterator<Item = (NodeHash, NodeHash)>,
    policy: WalletFeePolicy,
    signatures: &[ClassicOneTimeSignature<'_>],
) -> Result<()> {
    ensure!(
        !signatures.is_empty()
            && signatures.len() == subjects.len()
            && signatures.len() <= super::MAX_BATCH_TRANSACTIONS,
        "invalid Classic signature count"
    );
    let mut seen = std::collections::BTreeSet::new();
    let mut transactions = std::collections::BTreeSet::new();
    let messages = subjects
        .zip(signatures)
        .map(|((origin, tx), row)| {
            ensure!(
                seen.insert(row.public_key),
                "duplicate one-time key in Classic batch"
            );
            ensure!(
                transactions.insert(tx),
                "duplicate transaction in Classic signature batch"
            );
            one_time_request(origin, tx, policy, row.public_key, &row.approval_digest)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows = signatures
        .iter()
        .zip(&messages)
        .map(|(row, message)| MldsaVerifyInput {
            public_key: row.public_key,
            signature: row.signature,
            context: ONCE,
            message,
        })
        .collect::<Vec<_>>();
    verifier.verify_all(&rows)?;
    Ok(())
}

impl VerifiedFeeSealedOriginBatch<'_> {
    #[cfg(feature = "iroh-transport")]
    fn grant_frame(
        &self,
        spend: &super::sealed_fee::VerifiedFeeSealedSpendWithOrigins<'_>,
        key: &Key,
        digest: NodeHash,
    ) -> Result<[u8; 2478]> {
        let parent = self.parent();
        let [ring] = spend.resolved().ring_origins() else {
            anyhow::bail!("expected one certified grant input")
        };
        let [image] = spend.verified().key_images() else {
            anyhow::bail!("expected one signed key image")
        };
        let mut frame = Vec::with_capacity(2478);
        frame.extend(parent.chain_id.to_be_bytes());
        frame.extend(parent.genesis_config_commitment);
        frame.extend(parent.parent_state_root);
        frame.extend(spend.resolved().origin_statement().commitment());
        frame.extend(spend.signed_transaction_sha256());
        frame.extend(spend_key_ref_v1(key)?);
        frame.extend(policy_bytes(self.fee_policy()));
        frame.extend_from_slice(image);
        for source in ring {
            let owner = source
                .issuance_account
                .context("missing authenticated grant owner")?;
            ensure!(source.output_ordinal == 0, "wrong grant ordinal");
            frame.extend(source.transaction_public_key);
            frame.push(source.output_ordinal);
            frame.extend(source.public_key);
            frame.extend(source.commitment);
            frame.extend(source.encrypted_amount);
            frame.push(source.view_tag);
            frame.extend(owner);
        }
        frame.extend(digest);

        Ok(frame.as_slice().try_into()?)
    }

    #[cfg(feature = "iroh-transport")]
    pub fn prove_local_grant(
        &self,
        runtime: &mut novovm_exec::nov_payment_proof::NovRewardSession,
        review: &LocalSpendReview<'_>,
        first: &[u8; MLDSA65_SIGNATURE_BYTES],
        opening: &novovm_exec::nov_payment_proof::ClassicGrantOpening<'_>,
    ) -> Result<Vec<u8>> {
        let spend = self
            .spends()
            .iter()
            .find(|s| s.signed_transaction_sha256() == review.transaction)
            .context("missing reviewed grant transaction")?;
        ensure!(
            review.origin == spend.resolved().origin_statement().commitment()
                && review.policy == self.fee_policy(),
            "grant review changed"
        );
        let frame = self.grant_frame(
            spend,
            review.one_time,
            LocalSpendReview::controller_commitment(first),
        )?;
        let source = spend.resolved().ring_origins()[0]
            .get(usize::from(opening.position))
            .context("invalid grant position")?;
        ensure!(
            source.issuance_account.as_ref() == Some(review.payer),
            "grant owner mismatch"
        );
        let parent = self.parent();
        runtime.prove_grant_authorization(
            &frame,
            opening,
            review.payer,
            review.epoch,
            review.controller,
            first,
            &super::spend_domain(parent.chain_id, parent.genesis_config_commitment),
            &source.transaction_hash,
            source.output_index,
        )
    }

    /// Rebuild from the verified transaction and certified sources, never a wallet selector.
    #[cfg(feature = "iroh-transport")]
    pub(super) fn verify_grant_authorizations(
        &self,
        runtime: &mut novovm_exec::nov_payment_proof::NovRewardSession,
        depths: [u16; 2],
        signatures: &[ClassicOneTimeSignature<'_>],
        proofs: &[&[u8]],
    ) -> Result<()> {
        ensure!(
            !proofs.is_empty()
                && proofs.len() == self.spends().len()
                && signatures.len() == proofs.len(),
            "Classic grant authorization count mismatch"
        );
        for ((spend, sig), proof) in self.spends().iter().zip(signatures).zip(proofs) {
            let frame = self.grant_frame(spend, sig.public_key, sig.approval_digest)?;
            runtime.verify_grant_authorization(depths, &frame, proof)?;
        }
        Ok(())
    }

    /// Reconstruct each second signing request from independently replayed
    /// history and verified transaction bytes. No controller or openings cross
    /// the wire. Success is signature validity only, never a voting permit.
    pub fn verify_one_time_signatures(
        &self,
        verifier: &OwnedMldsaVerifier,
        signatures: &[ClassicOneTimeSignature<'_>],
    ) -> Result<()> {
        verify_rows(
            verifier,
            self.spends().iter().map(|spend| {
                (
                    spend.resolved().origin_statement().commitment(),
                    spend.signed_transaction_sha256(),
                )
            }),
            self.fee_policy(),
            signatures,
        )
    }
}

impl LocalSpendReview<'_> {
    pub fn controller_commitment(signature: &[u8; MLDSA65_SIGNATURE_BYTES]) -> NodeHash {
        Sha256::new()
            .chain_update(CONTROL)
            .chain_update(signature)
            .finalize()
            .into()
    }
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
        h.update(policy_bytes(self.policy));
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
        let second_request = one_time_request(
            self.origin,
            self.transaction,
            self.policy,
            self.one_time,
            &Self::controller_commitment(&first),
        )?;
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
        // Reject an impossible grant payer before either protected key is
        // touched. Membership is necessary, never proof of the hidden input.
        // Payment outputs have no public account and cannot be treated as grants.
        for ring in spend.resolved().ring_origins() {
            if ring.iter().all(|source| source.issuance_account.is_some()) {
                ensure!(
                    ring.iter()
                        .any(|source| source.issuance_account.as_ref() == Some(review.payer)),
                    "reviewed payer absent from certified issuance ring"
                );
            }
        }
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
        let verifier = rt.verification_owner_v1()?;
        let r = review();
        let digest = LocalSpendReview::controller_commitment(&first);
        let row = || ClassicOneTimeSignature {
            public_key: one_time,
            signature: &second,
            approval_digest: digest,
        };
        let pair = (r.origin, r.transaction);
        verify_rows(&verifier, [pair].into_iter(), r.policy, &[row()])?;
        // Distinct valid keys cannot turn one transaction into two spends.
        let other = rt.generate_keypair()?;
        let key: &Key = other.public_key.as_slice().try_into()?;
        for same_tx in [false, true] {
            let mut next = review();
            next.one_time = key;
            if !same_tx {
                next.origin[0] ^= 1;
                next.transaction[0] ^= 1;
            }
            let next_pair = (next.origin, next.transaction);
            let (approval, signature) = next.sign(
                &rt,
                || Ok(()),
                sign,
                |pk, ctx, msg| {
                    let bytes =
                        Zeroizing::new(rt.sign(pk, &other.expanded_secret_key, msg, ctx)?);
                    Ok(Zeroizing::new(bytes.as_slice().try_into()?))
                },
            )?;
            let other_row = || ClassicOneTimeSignature {
                public_key: key,
                approval_digest: LocalSpendReview::controller_commitment(&approval),
                signature: &signature,
            };
            verify_rows(&verifier, [next_pair].into_iter(), r.policy, &[other_row()])?;
            let batch = |rows: &[ClassicOneTimeSignature<'_>]| {
                verify_rows(&verifier, [pair, next_pair].into_iter(), r.policy, rows)
            };
            if same_tx {
                assert!(batch(&[row(), other_row()])
                    .unwrap_err()
                    .to_string()
                    .contains("duplicate transaction"));
            } else {
                batch(&[row(), other_row()])?;
                assert!(batch(&[other_row(), row()]).is_err());
                assert!(batch(&[row()]).is_err());
            }
        }
        for changed in [([7; 32], r.transaction), (r.origin, [8; 32])] {
            assert!(verify_rows(&verifier, [changed].into_iter(), r.policy, &[row()]).is_err());
        }
        let mut fee = r.policy;
        fee.rate_bps += 1;
        assert!(verify_rows(&verifier, [pair].into_iter(), fee, &[row()]).is_err());
        let mut swapped = row();
        swapped.public_key = controller;
        assert!(verify_rows(&verifier, [pair].into_iter(), r.policy, &[swapped]).is_err());
        let mut altered = row();
        altered.approval_digest[0] ^= 1;
        assert!(verify_rows(&verifier, [pair].into_iter(), r.policy, &[altered]).is_err());
        assert!(verify_rows(
            &verifier,
            [pair, pair].into_iter(),
            r.policy,
            &[row(), row()]
        )
        .is_err());
        assert!(verify_rows(&verifier, [pair].into_iter(), r.policy, &[]).is_err());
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
