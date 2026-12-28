//! V7 proposer timestamps and validator admission. Historical verification uses
//! the committed time and its certified parent, never the reader's current clock.
use super::wire::{Context, Hash, Phase, VerifiedQuorum};
use crate::native_pipeline::{
    business::{nov_privacy::note_state::is_payment_profile, uca_registration},
    execution::plan::BatchContext,
};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_FUTURE_MS: u64 = 5_000;
const MAX_PAST_MS: u64 = 60_000;

pub(crate) fn bind_rules(hash: &mut Sha256) {
    hash.update(b"novovm-uca-v7-proposer-utc-ms-v1\0");
    hash.update(MAX_FUTURE_MS.to_be_bytes());
    hash.update(MAX_PAST_MS.to_be_bytes());
}

pub(crate) fn enabled(body: &BatchContext) -> bool {
    (body.semantic_version == uca_registration::NUMBERED_REGISTRATION_SEMANTIC_VERSION
        && uca_registration::supports_numbered_registration(body))
        || uca_registration::supports_origin_registration(body)
        || (is_payment_profile(body)
            && (body.semantic_version == super::business_activation::B2_CAPACITY_VERSION
                || body.semantic_version
                    == super::business_activation::private_payment_version(
                        body.protocol_commitment,
                    )))
}

fn local_utc_ms() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

fn within_window(timestamp_ms: u64, now_ms: u64) -> bool {
    (now_ms.saturating_sub(MAX_PAST_MS)..=now_ms.saturating_add(MAX_FUTURE_MS))
        .contains(&timestamp_ms)
}

fn choose(parent_ms: u64, now_ms: u64) -> Option<u64> {
    let timestamp_ms = now_ms.max(parent_ms.checked_add(1)?);
    within_window(timestamp_ms, now_ms).then_some(timestamp_ms)
}

pub(crate) fn proposer_timestamp(parent_ms: u64) -> Option<u64> {
    choose(parent_ms, local_utc_ms()?)
}

pub(crate) fn follows_parent(body: &BatchContext, certified_parent_ms: Option<u64>) -> bool {
    !enabled(body)
        || (body.slot == body.height
            && certified_parent_ms.is_some_and(|time| body.timestamp_unix_ms > time))
}

// The caller has bound any prior-round prevote certificate to this exact proposal
// and validator set. Those votes already qualified the immutable execution time.
pub(super) fn timely_for_vote(
    body: &BatchContext,
    context: &Context,
    round: u64,
    value: Hash,
    previously_certified: Option<&VerifiedQuorum>,
) -> bool {
    match previously_certified {
        Some(qc) => {
            qc.context() == context
                && qc.round() < round
                && qc.phase() == Phase::Prevote
                && qc.value() == Some(value)
        }
        None => timely_for_proposal(body),
    }
}

pub(super) fn timely_for_proposal(body: &BatchContext) -> bool {
    timely_for_new_vote(body, local_utc_ms)
}

fn timely_for_new_vote(body: &BatchContext, utc: impl FnOnce() -> Option<u64>) -> bool {
    !enabled(body) || utc().is_some_and(|now| within_window(body.timestamp_unix_ms, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> BatchContext {
        BatchContext {
            chain_id: 1,
            genesis_config_commitment: [1; 32],
            protocol_commitment: [2; 32],
            business_program: uca_registration::numbered_program_id(),
            semantic_version: uca_registration::NUMBERED_REGISTRATION_SEMANTIC_VERSION,
            effect_contract: [3; 32],
            parent_block_hash: [4; 32],
            parent_height: 1,
            parent_state_root: [5; 32],
            parent_receipt_root: [6; 32],
            parent_state_version: 1,
            receipt_codec: uca_registration::numbered_receipt_codec(),
            height: 2,
            slot: 2,
            timestamp_unix_ms: 100_000,
        }
    }

    #[test]
    fn same_frozen_proposal_uses_each_voters_clock_and_replay_uses_its_certified_parent() {
        let block = body();
        assert!(timely_for_new_vote(&block, || Some(95_000)));
        assert!(!timely_for_new_vote(&block, || Some(94_999)));
        assert!(timely_for_new_vote(&block, || Some(160_000)));
        assert!(!timely_for_new_vote(&block, || Some(160_001)));
        assert!(!timely_for_new_vote(&block, || None));
        assert!(follows_parent(&block, Some(99_999)));
        assert!(!follows_parent(&block, None));
        assert!(!follows_parent(&block, Some(100_000)));
        assert!(!follows_parent(&block, Some(100_001)));
        assert!(!follows_parent(
            &BatchContext { slot: 3, ..block },
            Some(99_999)
        ));
        // The new two-part rule starts at V7. An original V6 statement keeps its time.
        let original = BatchContext {
            business_program: uca_registration::replacement_program_id(),
            semantic_version: uca_registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION,
            receipt_codec: uca_registration::receipt_codec(),
            slot: 0,
            ..block
        };
        assert!(follows_parent(&original, None));
        assert!(timely_for_new_vote(&original, || panic!(
            "legacy path read a clock"
        )));

        use crate::native_pipeline::business::nov_privacy::note_state::{
            payment_program_id, payment_receipt_codec,
        };
        let private = BatchContext {
            business_program: payment_program_id(),
            semantic_version:
                super::super::business_activation::PRIVATE_NOV_PAYMENT_SEMANTIC_VERSION,
            receipt_codec: payment_receipt_codec(),
            ..block
        };
        let economic = BatchContext {
            protocol_commitment:
                crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(
                ),
            semantic_version: 15,
            ..private
        };
        assert!(enabled(&economic));
        assert!(!enabled(&BatchContext {
            semantic_version: 10,
            ..economic
        }));
        assert!(!enabled(&BatchContext {
            semantic_version: 15,
            ..private
        }));
        assert!(!timely_for_new_vote(&economic, || Some(94_999)));
        assert!(!follows_parent(&private, Some(private.timestamp_unix_ms)));
        assert!(follows_parent(
            &private,
            Some(private.timestamp_unix_ms - 1)
        ));
        assert!(!timely_for_new_vote(&private, || Some(94_999)));
        assert!(timely_for_new_vote(&private, || Some(95_000)));
        assert!(!enabled(&BatchContext {
            semantic_version: 1,
            ..private
        }));
    }

    #[test]
    fn verified_prevote_keeps_original_time_eligible_after_an_outage() -> anyhow::Result<()> {
        use novovm_consensus::round_bft::{
            test_vectors::{sign_vote, FixtureSigningKey},
            wire::{Context, Phase, Quorum, Validator, ValidatorSet},
        };
        let key = FixtureSigningKey::from_bytes(&[1; 32]);
        let set = ValidatorSet::new_for_test(
            1,
            1,
            1,
            vec![Validator::new(key.verifying_key().to_bytes(), 1)?],
        )?;
        let body = body();
        let context = Context {
            chain_id: body.chain_id,
            genesis_config_commitment: body.genesis_config_commitment,
            protocol_commitment: body.protocol_commitment,
            epoch: 1,
            validator_set_hash: set.hash(),
            height: body.height,
            parent_block_hash: body.parent_block_hash,
            parent_decision_hash: [7; 32],
        };
        let vote = sign_vote(context, 0, Phase::Prevote, Some([8; 32]), &set, &key)?;
        let quorum = Quorum::from_votes(&set, vec![vote])?.verify(&set)?;
        assert!(!timely_for_vote(&body, &context, 1, [8; 32], None));
        assert!(timely_for_vote(&body, &context, 1, [8; 32], Some(&quorum)));
        assert!(!timely_for_vote(&body, &context, 1, [9; 32], Some(&quorum)));
        assert!(!timely_for_vote(&body, &context, 0, [8; 32], Some(&quorum)));
        assert!(!timely_for_vote(
            &body,
            &Context {
                height: 3,
                ..context
            },
            1,
            [8; 32],
            Some(&quorum)
        ));
        assert!(!follows_parent(&body, Some(body.timestamp_unix_ms)));
        Ok(())
    }

    #[test]
    fn proposal_extends_parent_and_each_validator_checks_its_own_time() {
        let now = 1_800_000_000_000;
        assert_eq!(choose(now - 1_000_000, now), Some(now));
        assert_eq!(choose(now, now), Some(now + 1));
        assert_eq!(choose(now + MAX_FUTURE_MS, now), None);
        assert_eq!(choose(u64::MAX, now), None);
        assert!(within_window(now + MAX_FUTURE_MS, now));
        assert!(!within_window(now + MAX_FUTURE_MS + 1, now));
        assert!(within_window(now - MAX_PAST_MS, now));
        assert!(!within_window(now - MAX_PAST_MS - 1, now));
    }

    #[test]
    fn v8_successor_uses_current_utc_after_an_old_v6_parent() {
        // Original V6 stored genesis time plus height, in milliseconds.
        // A long-lived V6 parent must remain replayable when V8 starts.
        let genesis_ms = 1_793_947_890_028;
        let parent_ms = genesis_ms + 4;
        let now = parent_ms + 24 * 86_400_000;
        let legacy = BatchContext {
            business_program: uca_registration::replacement_program_id(),
            semantic_version: uca_registration::DEVICE_REPLACEMENT_SEMANTIC_VERSION,
            receipt_codec: uca_registration::receipt_codec(),
            height: 4,
            slot: 4,
            timestamp_unix_ms: parent_ms,
            ..body()
        };
        assert!(!enabled(&legacy));
        assert!(timely_for_new_vote(&legacy, || panic!(
            "legacy replay used wall time"
        )));

        let successor = BatchContext {
            business_program: uca_registration::origin_program_id(),
            semantic_version: uca_registration::ORIGIN_REGISTRATION_SEMANTIC_VERSION,
            receipt_codec: uca_registration::origin_receipt_codec(),
            parent_height: 4,
            height: 5,
            slot: 5,
            timestamp_unix_ms: choose(parent_ms, now).unwrap(),
            ..legacy
        };
        assert!(enabled(&successor));
        assert_eq!(successor.timestamp_unix_ms, now);
        assert!(follows_parent(&successor, Some(parent_ms)));
        assert!(timely_for_new_vote(&successor, || Some(now)));
        assert!(!timely_for_new_vote(
            &BatchContext {
                timestamp_unix_ms: genesis_ms + 5,
                ..successor
            },
            || Some(now),
        ));
    }
}
