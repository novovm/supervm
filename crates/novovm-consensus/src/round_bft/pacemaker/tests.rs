use super::*;

fn policy() -> TimeoutPolicy {
    TimeoutPolicy::production()
}
fn context() -> Context {
    Context {
        chain_id: 1,
        genesis_config_commitment: [1; 32],
        protocol_commitment: [2; 32],
        epoch: 1,
        validator_set_hash: [3; 32],
        height: 1,
        parent_block_hash: [0; 32],
        parent_decision_hash: [0; 32],
    }
}

#[test]
fn no_phase_timeout_without_distinct_weight_threshold() {
    let now = Instant::now();
    let mut timers = Timers::new(context(), 0, BusinessFailures(0), now, policy()).unwrap();
    timers
        .observe(now, TimeoutStep::Prevote, false, false, policy())
        .unwrap();
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(100), TimeoutStep::Prevote),
        None
    );
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(100), TimeoutStep::Precommit),
        None
    );
    assert_eq!(
        timers.elapsed(now + Duration::from_millis(4_999), TimeoutStep::Propose),
        None
    );
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(5), TimeoutStep::Propose),
        Some(TimeoutStep::Propose)
    );
}

#[test]
fn qualification_starts_once_and_repeated_votes_do_not_extend_deadline() {
    let now = Instant::now();
    let mut timers = Timers::new(context(), 0, BusinessFailures(0), now, policy()).unwrap();
    timers
        .observe(now, TimeoutStep::Propose, true, false, policy())
        .unwrap();
    assert!(timers.prevote.is_none());
    timers
        .observe(now, TimeoutStep::Prevote, true, false, policy())
        .unwrap();
    timers
        .observe(
            now + Duration::from_millis(4_999),
            TimeoutStep::Prevote,
            true,
            false,
            policy(),
        )
        .unwrap();
    assert_eq!(
        timers.elapsed(now + Duration::from_millis(4_999), TimeoutStep::Prevote),
        None
    );
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(5), TimeoutStep::Prevote),
        Some(TimeoutStep::Prevote)
    );
    // Obsolete prevote timer does not fire after a durable precommit.
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(100), TimeoutStep::Precommit),
        None
    );
    let mut pacemaker = Pacemaker::new(policy()).unwrap();
    pacemaker.timers = Some(timers);
    assert_eq!(
        pacemaker.deadline_at(context(), 0, TimeoutStep::Prevote),
        Some(now + Duration::from_secs(5))
    );
    assert_eq!(
        pacemaker.deadline_at(context(), 1, TimeoutStep::Prevote),
        None
    );
}

#[test]
fn precommit_wait_can_expire_before_local_body_or_prevote_arrives() {
    let now = Instant::now();
    let mut timers = Timers::new(context(), 0, BusinessFailures(0), now, policy()).unwrap();
    timers
        .observe(now, TimeoutStep::Propose, false, true, policy())
        .unwrap();
    assert_eq!(
        timers.elapsed(now + Duration::from_millis(4_999), TimeoutStep::Propose),
        None
    );
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(5), TimeoutStep::Propose),
        Some(TimeoutStep::Precommit)
    );
    assert_eq!(
        timers.elapsed(now + Duration::from_secs(5), TimeoutStep::Prevote),
        Some(TimeoutStep::Precommit)
    );
}

#[test]
fn first_failure_budget_is_independent_of_round_and_new_height() {
    let now = Instant::now();
    for round in [0, 77, 88, 444, 100_000, u64::MAX] {
        let timers = Timers::new(context(), round, BusinessFailures(0), now, policy()).unwrap();
        let mut pacemaker = Pacemaker::new(policy()).unwrap();
        pacemaker.timers = Some(timers);
        assert_eq!(
            pacemaker.deadline_at(context(), round, TimeoutStep::Propose),
            Some(now + Duration::from_secs(5))
        );
        assert_eq!(
            pacemaker.deadline_at(context(), round ^ 1, TimeoutStep::Propose),
            None
        );
        let mut next = context();
        next.height += 1;
        assert_eq!(
            pacemaker.deadline_at(next, round, TimeoutStep::Propose),
            None
        );
        let fresh = Timers::new(next, 0, BusinessFailures(0), now, policy()).unwrap();
        assert_eq!(fresh.propose.duration_since(now), Duration::from_secs(5));
        assert!(fresh.prevote.is_none() && fresh.precommit.is_none());
    }
}

#[test]
fn only_business_failures_grow_qualified_phase_waits() {
    let now = Instant::now();
    for (count, propose, vote) in [
        (0, 5, 5),
        (1, 10, 6),
        (2, 15, 7),
        (3, 20, 8),
        (100, 505, 105),
    ] {
        let mut timers =
            Timers::new(context(), 444, BusinessFailures(count), now, policy()).unwrap();
        let prevote = now + Duration::from_secs(1);
        let precommit = now + Duration::from_secs(2);
        timers
            .observe(prevote, TimeoutStep::Prevote, true, false, policy())
            .unwrap();
        timers
            .observe(precommit, TimeoutStep::Prevote, true, true, policy())
            .unwrap();
        timers
            .observe(
                precommit + Duration::from_secs(1),
                TimeoutStep::Prevote,
                true,
                true,
                policy(),
            )
            .unwrap();
        assert_eq!(timers.propose, now + Duration::from_secs(propose));
        assert_eq!(timers.prevote, Some(prevote + Duration::from_secs(vote)));
        assert_eq!(
            timers.precommit,
            Some(precommit + Duration::from_secs(vote))
        );
    }
}

#[test]
fn zero_and_unrepresentable_timeout_are_rejected_without_wrapping() {
    for invalid in [
        TimeoutPolicy {
            propose_increment: Duration::ZERO,
            ..policy()
        },
        TimeoutPolicy {
            vote_increment: Duration::ZERO,
            ..policy()
        },
        TimeoutPolicy {
            prevote: Duration::ZERO,
            ..policy()
        },
    ] {
        assert!(Pacemaker::new(invalid).is_err());
    }
    let huge = TimeoutPolicy {
        propose_increment: Duration::MAX,
        vote_increment: Duration::MAX,
        ..policy()
    };
    for phase in [
        TimeoutStep::Propose,
        TimeoutStep::Prevote,
        TimeoutStep::Precommit,
    ] {
        assert!(huge.duration(phase, BusinessFailures(2)).is_err());
        assert!(policy()
            .duration(phase, BusinessFailures(u64::MAX))
            .is_err());
    }
}
