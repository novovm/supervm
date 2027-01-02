//! Bounded, local scheduling of already authenticated and externally filtered
//! candidates. This module performs no discovery, IO, peer coordination, or
//! persistence. Its scores cannot grant transport or privacy capabilities.
//!
//! Candidate IDs are temporary local handles, stable only within one network
//! generation and local peer-session scope. Never use an IP, SSID, contact
//! identifier, or wallet identity as an ID. A caller must advance RouteGate
//! before a network change, and must coordinate the selected candidate with the
//! peer before executing it. The executor must keep each ID bound to the same
//! authenticated candidate configuration for the lifetime of that generation.
use crate::policy::{Path, RouteError, RouteGate};
use std::time::{Duration, Instant};
use thiserror::Error;

pub const MAX_CANDIDATES: usize = 32;
pub const MAX_ATTEMPTS: u8 = 4;
pub const MAX_TOTAL_BUDGET: Duration = Duration::from_secs(60);
const BASE_COOLDOWN: Duration = Duration::from_millis(500);
const MAX_COOLDOWN: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    UdpDirect,
    SingleRelay,
    /// May use direct QUIC or a single relay; neither is an anonymous route.
    IrohAdaptive,
}

impl Strategy {
    fn path(self) -> Path {
        match self {
            Self::UdpDirect => Path::Direct,
            Self::SingleRelay => Path::SingleRelay,
            Self::IrohAdaptive => Path::Direct,
        }
    }
    fn index(self) -> usize {
        match self {
            Self::UdpDirect => 0,
            Self::SingleRelay => 1,
            Self::IrohAdaptive => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkKind {
    Wifi,
    Cellular,
    Other,
    Unknown,
    Ethernet,
    Tunnel,
}

impl NetworkKind {
    /// The retained mobile observer supplies Wi-Fi, cellular, Ethernet,
    /// VPN and other in bits 0..4. A VPN can advertise its underlay too.
    /// This affects path history only, never authorization or OS routing.
    pub fn from_transport_mask(mask: u32) -> Self {
        match mask {
            0 => Self::Unknown,
            m if m & !31 != 0 => Self::Unknown,
            m if m & 8 != 0 => Self::Tunnel,
            1 => Self::Wifi,
            2 => Self::Cellular,
            4 => Self::Ethernet,
            _ => Self::Other,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Wifi => 0,
            Self::Cellular => 1,
            Self::Other => 2,
            Self::Unknown => 3,
            Self::Ethernet => 4,
            Self::Tunnel => 5,
        }
    }
}

/// Random, process-local namespace for one authenticated peer/device/purpose.
/// Generate locally once, then retain across retry rounds. Never accept a scope
/// from the remote peer or derive it from a contact or wallet identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeId([u8; 16]);

impl ScopeId {
    pub fn new() -> Result<Self, PlannerError> {
        Ok(Self(random_id()?))
    }
}

fn random_id() -> Result<[u8; 16], PlannerError> {
    let mut bytes = [0; 16];
    rand::RngCore::try_fill_bytes(&mut rand::rngs::OsRng, &mut bytes)
        .map_err(|_| PlannerError::RandomUnavailable)?;
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkContext {
    pub scope: ScopeId,
    pub generation: u64,
    pub kind: NetworkKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: u32,
    pub strategy: Strategy,
}

/// Only a locally verified peer session is positive feedback. A socket connect,
/// STUN observation, punch acknowledgement, or remote "success" claim is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feedback {
    VerifiedPeerSession,
    TransportFailure,
    AuthenticationRejected,
    Cancelled,
    PolicyRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub verified_sessions: u32,
    pub transport_failures: u32,
    pub success_permille: u16,
    pub successful_latency_ms: Option<u64>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            verified_sessions: 0,
            transport_failures: 0,
            success_permille: 500,
            successful_latency_ms: None,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Quality {
    generation: Option<u64>,
    stats: Stats,
}

impl Quality {
    fn for_generation(self, generation: u64) -> Stats {
        let mut stats = self.stats;
        if self.generation.is_some_and(|old| old != generation) {
            // Old networks influence ordering less, never authorization. Do
            // not carry an old network's latency estimate into a new path.
            stats.verified_sessions /= 2;
            stats.transport_failures /= 2;
            stats.success_permille = (stats.success_permille + 500) / 2;
            stats.successful_latency_ms = None;
        }
        stats
    }
}

struct CandidateState {
    candidate: Candidate,
    failures: u8,
    cooldown_until: Option<Instant>,
    authentication_rejected: bool,
}

/// At most twelve coarse quality cells and 32 current-generation candidates in
/// one peer-session scope. The first reservation binds this history to that
/// scope; callers must not share it between peers. This is intentionally
/// process-local; no durable learning is claimed.
#[derive(Default)]
pub struct History {
    context: Option<NetworkContext>,
    quality: [[Quality; 3]; 6],
    candidates: Vec<CandidateState>,
}

impl History {
    pub fn stats(&self, context: NetworkContext, strategy: Strategy) -> Stats {
        if self.context.is_some_and(|old| old.scope != context.scope) {
            return Stats::default();
        }
        self.quality[context.kind.index()][strategy.index()].for_generation(context.generation)
    }

    fn reserve(
        &mut self,
        context: NetworkContext,
        candidates: &[Candidate],
    ) -> Result<(), PlannerError> {
        if let Some(old) = self.context {
            if context.scope != old.scope {
                return Err(PlannerError::ScopeMismatch);
            }
            if context.generation < old.generation {
                return Err(PlannerError::StaleHistory);
            }
            if context.generation == old.generation && context.kind != old.kind {
                return Err(PlannerError::NetworkChangedWithoutGeneration);
            }
            if context.generation != old.generation {
                self.candidates.clear();
            }
        }
        self.context = Some(context);
        let mut additions = 0;
        for candidate in candidates {
            if let Some(old) = self
                .candidates
                .iter()
                .find(|old| old.candidate.id == candidate.id)
            {
                if old.candidate != *candidate {
                    return Err(PlannerError::CandidateChanged);
                }
            } else {
                additions += 1;
            }
        }
        if self.candidates.len() + additions > MAX_CANDIDATES {
            return Err(PlannerError::CandidateLimit);
        }
        for candidate in candidates {
            if !self
                .candidates
                .iter()
                .any(|old| old.candidate.id == candidate.id)
            {
                self.candidates.push(CandidateState {
                    candidate: *candidate,
                    failures: 0,
                    cooldown_until: None,
                    authentication_rejected: false,
                });
            }
        }
        Ok(())
    }

    fn state(&self, candidate: Candidate) -> Option<&CandidateState> {
        self.candidates
            .iter()
            .find(|state| state.candidate == candidate)
    }

    fn check_feedback(
        &self,
        context: NetworkContext,
        candidate: Candidate,
    ) -> Result<(), PlannerError> {
        if self.context != Some(context) {
            return Err(PlannerError::StaleHistory);
        }
        self.state(candidate)
            .ok_or(PlannerError::CandidateChanged)?;
        Ok(())
    }

    fn record(
        &mut self,
        context: NetworkContext,
        candidate: Candidate,
        feedback: Feedback,
        elapsed: Duration,
        now: Instant,
    ) -> Result<(), PlannerError> {
        self.check_feedback(context, candidate)?;
        let state = self
            .candidates
            .iter_mut()
            .find(|state| state.candidate == candidate)
            .ok_or(PlannerError::CandidateChanged)?;
        match feedback {
            Feedback::AuthenticationRejected => {
                // Candidate-local quarantine persists across rounds in this
                // generation; it cannot be cured by a high success score.
                state.authentication_rejected = true;
                return Ok(());
            }
            Feedback::Cancelled | Feedback::PolicyRejected => return Ok(()),
            Feedback::TransportFailure => {
                state.failures = state.failures.saturating_add(1);
                let factor = 1_u32 << u32::from(state.failures.saturating_sub(1).min(4));
                state.cooldown_until = Some(now + (BASE_COOLDOWN * factor).min(MAX_COOLDOWN));
            }
            Feedback::VerifiedPeerSession => {
                state.failures = 0;
                state.cooldown_until = None;
            }
        }
        let quality = &mut self.quality[context.kind.index()][candidate.strategy.index()];
        let mut stats = quality.for_generation(context.generation);
        let observed = if feedback == Feedback::VerifiedPeerSession {
            stats.verified_sessions = stats.verified_sessions.saturating_add(1);
            let latency = elapsed.as_millis().min(MAX_TOTAL_BUDGET.as_millis()) as u64;
            stats.successful_latency_ms = Some(match stats.successful_latency_ms {
                Some(old) => (old * 3 + latency) / 4,
                None => latency,
            });
            1000
        } else {
            stats.transport_failures = stats.transport_failures.saturating_add(1);
            0
        };
        stats.success_permille = (stats.success_permille * 3 + observed) / 4;
        quality.generation = Some(context.generation);
        quality.stats = stats;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttemptToken {
    planner_nonce: [u8; 16],
    ordinal: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub token: AttemptToken,
    pub candidate: Candidate,
    /// Absolute deadline to pass to transport executors; never restart the
    /// budget from `remaining` after asynchronous scheduling delays.
    pub deadline: Instant,
    /// Remaining total budget, not permission to exceed transport limits.
    pub remaining: Duration,
    pub ordinal: u8,
}

/// Why this round cannot start another attempt under its current inputs.
/// None of these reasons proves that every network path is unreachable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExhaustionReason {
    NoCandidates,
    PolicyRejected,
    /// All unvisited, policy-allowed candidates are quarantined.
    Quarantined,
    /// The deadline has been reached, or no cooldown expires before it.
    Budget,
    AttemptLimit,
    /// Every policy-allowed candidate has already been attempted this round.
    AllAttempted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextDecision {
    Attempt(Attempt),
    /// Absolute wakeup for an unvisited, non-quarantined candidate. Callers
    /// wait interruptibly and recheck generation, policy and cancellation;
    /// this value never grants permission to perform IO after waking.
    WaitUntil(Instant),
    Exhausted(ExhaustionReason),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PlannerError {
    #[error(transparent)]
    Route(#[from] RouteError),
    #[error("candidate limit exceeded")]
    CandidateLimit,
    #[error("candidate IDs must be unique and stable within a generation")]
    CandidateChanged,
    #[error("total budget must be positive and at most 60 seconds")]
    InvalidBudget,
    #[error("an attempt is already running")]
    AttemptRunning,
    #[error("there is no running attempt")]
    NoAttempt,
    #[error("feedback does not belong to the running attempt")]
    AttemptMismatch,
    #[error("history belongs to a different peer-session scope")]
    ScopeMismatch,
    #[error("local random identifier generation failed")]
    RandomUnavailable,
    #[error("monotonic time moved backwards")]
    ClockMovedBackwards,
    #[error("attempt finished outside the total budget")]
    BudgetExpired,
    #[error("history has already advanced to another network generation")]
    StaleHistory,
    #[error("network kind changed without advancing RouteGate")]
    NetworkChangedWithoutGeneration,
}

pub struct Planner {
    context: NetworkContext,
    candidates: Vec<Candidate>,
    deadline: Instant,
    last_time: Instant,
    attempted: u8,
    visited: Vec<Candidate>,
    nonce: [u8; 16],
    pending: Option<(Candidate, Instant, AttemptToken)>,
}

impl Planner {
    pub fn new(
        context: NetworkContext,
        candidates: &[Candidate],
        total_budget: Duration,
        start: Instant,
    ) -> Result<Self, PlannerError> {
        if candidates.len() > MAX_CANDIDATES {
            return Err(PlannerError::CandidateLimit);
        }
        for (index, candidate) in candidates.iter().enumerate() {
            if candidates[..index].iter().any(|old| old.id == candidate.id) {
                return Err(PlannerError::CandidateChanged);
            }
        }
        if total_budget.is_zero() || total_budget > MAX_TOTAL_BUDGET {
            return Err(PlannerError::InvalidBudget);
        }
        Ok(Self {
            context,
            candidates: candidates.to_vec(),
            deadline: start + total_budget,
            last_time: start,
            attempted: 0,
            visited: Vec::new(),
            nonce: random_id()?,
            pending: None,
        })
    }

    fn observe_time(&mut self, now: Instant) -> Result<(), PlannerError> {
        if now < self.last_time {
            return Err(PlannerError::ClockMovedBackwards);
        }
        self.last_time = now;
        Ok(())
    }

    pub fn attempts_started(&self) -> u8 {
        self.attempted
    }

    /// Each candidate is attempted at most once in this round; a later round
    /// retains this scope's cooldown and authentication quarantine in History.
    /// None means no eligible attempt now: budget/attempt limit, policy,
    /// quarantine, or cooldown. It does not prove the network is unreachable.
    /// The executor must recheck the gate immediately before every IO operation.
    pub fn next(
        &mut self,
        history: &mut History,
        gate: &RouteGate,
        now: Instant,
    ) -> Result<Option<Attempt>, PlannerError> {
        Ok(match self.next_decision(history, gate, now)? {
            NextDecision::Attempt(attempt) => Some(attempt),
            NextDecision::WaitUntil(_) | NextDecision::Exhausted(_) => None,
        })
    }

    /// Select immediately, report an absolute cooldown wakeup, or explain why
    /// this round is exhausted. Waiting does not spend an attempt or train
    /// history. The caller owns the wait and must not poll this in a busy loop.
    pub fn next_decision(
        &mut self,
        history: &mut History,
        gate: &RouteGate,
        now: Instant,
    ) -> Result<NextDecision, PlannerError> {
        self.observe_time(now)?;
        if gate.generation() != self.context.generation {
            return Err(RouteError::Stale.into());
        }
        if self.pending.is_some() {
            return Err(PlannerError::AttemptRunning);
        }
        if now >= self.deadline {
            return Ok(NextDecision::Exhausted(ExhaustionReason::Budget));
        }
        if self.attempted >= MAX_ATTEMPTS {
            return Ok(NextDecision::Exhausted(ExhaustionReason::AttemptLimit));
        }
        if self.candidates.is_empty() {
            return Ok(NextDecision::Exhausted(ExhaustionReason::NoCandidates));
        }
        // Externally filtered candidates are checked again here. None of
        // these strategies can manufacture a QualifiedPrivate capability.
        let allowed: Vec<_> = self
            .candidates
            .iter()
            .copied()
            .filter(|candidate| {
                gate.check(self.context.generation, candidate.strategy.path())
                    .is_ok()
            })
            .collect();
        if allowed.is_empty() {
            return Ok(NextDecision::Exhausted(ExhaustionReason::PolicyRejected));
        }
        history.reserve(self.context, &allowed)?;
        if allowed
            .iter()
            .all(|candidate| self.visited.contains(candidate))
        {
            return Ok(NextDecision::Exhausted(ExhaustionReason::AllAttempted));
        }
        let eligible: Vec<_> = allowed
            .into_iter()
            .filter(|candidate| {
                !self.visited.contains(candidate)
                    && history
                        .state(*candidate)
                        .is_some_and(|state| !state.authentication_rejected)
            })
            .collect();
        if eligible.is_empty() {
            return Ok(NextDecision::Exhausted(ExhaustionReason::Quarantined));
        }
        let selected = eligible
            .iter()
            .copied()
            .filter(|candidate| {
                history
                    .state(*candidate)
                    .is_some_and(|state| state.cooldown_until.is_none_or(|until| now >= until))
            })
            .max_by_key(|candidate| {
                let stats = history.stats(self.context, candidate.strategy);
                let latency = stats.successful_latency_ms.unwrap_or(1000).min(10_000);
                let score = i64::from(stats.success_permille) * 1000 - latency as i64 * 10;
                (score, std::cmp::Reverse(candidate.id))
            });
        let Some(candidate) = selected else {
            let wakeup = eligible
                .iter()
                .filter_map(|candidate| history.state(*candidate)?.cooldown_until)
                .filter(|until| *until > now && *until < self.deadline)
                .min();
            return Ok(match wakeup {
                Some(until) => NextDecision::WaitUntil(until),
                None => NextDecision::Exhausted(ExhaustionReason::Budget),
            });
        };
        self.attempted += 1;
        self.visited.push(candidate);
        let token = AttemptToken {
            planner_nonce: self.nonce,
            ordinal: self.attempted,
        };
        self.pending = Some((candidate, now, token));
        Ok(NextDecision::Attempt(Attempt {
            token,
            candidate,
            deadline: self.deadline,
            remaining: self.deadline.duration_since(now),
            ordinal: self.attempted,
        }))
    }

    /// Signed peer completion must precede this round's original deadline.
    /// Later outer cleanup cannot create or refresh this evidence.
    pub fn check_pending_completion(
        &self,
        token: AttemptToken,
        now: Instant,
    ) -> Result<(), PlannerError> {
        let (_, _, expected) = self.pending.ok_or(PlannerError::NoAttempt)?;
        if token != expected {
            return Err(PlannerError::AttemptMismatch);
        }
        if now < self.last_time {
            return Err(PlannerError::ClockMovedBackwards);
        }
        if now >= self.deadline {
            return Err(PlannerError::BudgetExpired);
        }
        Ok(())
    }

    /// Exactly one terminal event per attempt. Stale or late success cannot
    /// train the current context. Authentication rejection quarantines only
    /// the attempted candidate and never enables another TLS mode.
    pub fn finish(
        &mut self,
        history: &mut History,
        gate: &RouteGate,
        token: AttemptToken,
        feedback: Feedback,
        now: Instant,
    ) -> Result<(), PlannerError> {
        let (candidate, start, expected) = self.pending.ok_or(PlannerError::NoAttempt)?;
        if token != expected {
            return Err(PlannerError::AttemptMismatch);
        }
        self.observe_time(now)?;
        self.pending = None;
        gate.check(self.context.generation, candidate.strategy.path())?;
        // Validate ownership even when a quality sample has expired. A late
        // sample must not mask a mismatched or replaced history.
        history.check_feedback(self.context, candidate)?;
        if now >= self.deadline {
            return Err(PlannerError::BudgetExpired);
        }
        history.record(
            self.context,
            candidate,
            feedback,
            now.duration_since(start),
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    const UDP: Candidate = Candidate {
        id: 1,
        strategy: Strategy::UdpDirect,
    };
    const RELAY: Candidate = Candidate {
        id: 2,
        strategy: Strategy::SingleRelay,
    };
    const IROH: Candidate = Candidate {
        id: 3,
        strategy: Strategy::IrohAdaptive,
    };

    fn consent() -> (RouteGate, NetworkContext) {
        let mut gate = RouteGate::default();
        let generation = gate.reconfigure(Policy::DirectAllowed).unwrap();
        (
            gate,
            NetworkContext {
                scope: ScopeId::new().unwrap(),
                generation,
                kind: NetworkKind::Wifi,
            },
        )
    }
    fn planner(context: NetworkContext, candidates: &[Candidate], now: Instant) -> Planner {
        Planner::new(context, candidates, Duration::from_secs(20), now).unwrap()
    }

    #[test]
    fn verified_feedback_changes_order_without_granting_capabilities() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[UDP, RELAY], now);
        let udp = first.next(&mut history, &gate, now).unwrap().unwrap();
        assert_eq!(udp.candidate, UDP);
        first
            .finish(
                &mut history,
                &gate,
                udp.token,
                Feedback::TransportFailure,
                now + Duration::from_millis(100),
            )
            .unwrap();
        let relay = first
            .next(&mut history, &gate, now + Duration::from_millis(100))
            .unwrap()
            .unwrap();
        assert_eq!(relay.candidate, RELAY);
        first
            .finish(
                &mut history,
                &gate,
                relay.token,
                Feedback::VerifiedPeerSession,
                now + Duration::from_millis(200),
            )
            .unwrap();
        let mut another = planner(context, &[UDP, RELAY], now + Duration::from_secs(1));
        assert_eq!(
            another
                .next(&mut history, &gate, now + Duration::from_secs(1))
                .unwrap()
                .unwrap()
                .candidate,
            RELAY
        );
        assert_eq!(
            history
                .stats(context, Strategy::SingleRelay)
                .successful_latency_ms,
            Some(100)
        );
        assert_eq!(
            history
                .stats(context, Strategy::UdpDirect)
                .transport_failures,
            1
        );
    }

    #[test]
    fn default_privacy_starts_zero_attempts() {
        let gate = RouteGate::default();
        let now = Instant::now();
        let context = NetworkContext {
            scope: ScopeId::new().unwrap(),
            generation: 0,
            kind: NetworkKind::Cellular,
        };
        let mut history = History::default();
        let mut planner = planner(context, &[UDP, RELAY, IROH], now);
        assert_eq!(planner.next(&mut history, &gate, now).unwrap(), None);
        assert_eq!(
            planner.next_decision(&mut history, &gate, now).unwrap(),
            NextDecision::Exhausted(ExhaustionReason::PolicyRejected)
        );
        assert_eq!(planner.attempts_started(), 0);
        assert!(history.candidates.is_empty());
        assert!(matches!(Strategy::IrohAdaptive.path(), Path::Direct));
    }

    #[test]
    fn network_generation_rejects_pending_feedback() {
        let (mut gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut planner = planner(context, &[UDP], now);
        let attempt = planner.next(&mut history, &gate, now).unwrap().unwrap();
        gate.reconfigure(Policy::DirectAllowed).unwrap();
        assert_eq!(
            planner.finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::VerifiedPeerSession,
                now
            ),
            Err(PlannerError::Route(RouteError::Stale))
        );
        assert_eq!(
            history.stats(context, Strategy::UdpDirect),
            Stats::default()
        );
        assert_eq!(
            planner.next(&mut history, &gate, now),
            Err(PlannerError::Route(RouteError::Stale))
        );
    }

    #[test]
    fn cooldown_is_shared_across_rounds_and_budget_is_bounded() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[UDP], now);
        let attempt = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::TransportFailure,
                now,
            )
            .unwrap();
        let mut second = planner(context, &[UDP], now);
        assert_eq!(
            second
                .next(&mut history, &gate, now + Duration::from_millis(499))
                .unwrap(),
            None
        );
        assert!(second
            .next(&mut history, &gate, now + Duration::from_millis(500))
            .unwrap()
            .is_some());
        let mut expired = Planner::new(context, &[UDP], Duration::from_millis(5), now).unwrap();
        assert_eq!(
            expired
                .next(&mut history, &gate, now + Duration::from_millis(5))
                .unwrap(),
            None
        );
        assert!(matches!(
            Planner::new(context, &[UDP], Duration::ZERO, now),
            Err(PlannerError::InvalidBudget)
        ));
        assert!(matches!(
            Planner::new(
                context,
                &[UDP],
                MAX_TOTAL_BUDGET + Duration::from_millis(1),
                now
            ),
            Err(PlannerError::InvalidBudget)
        ));
    }

    #[test]
    fn feedback_at_exact_deadline_never_trains_or_quarantines() {
        let (gate, context) = consent();
        let now = Instant::now();
        let budget = Duration::from_secs(1);
        for feedback in [
            Feedback::VerifiedPeerSession,
            Feedback::TransportFailure,
            Feedback::AuthenticationRejected,
            Feedback::Cancelled,
            Feedback::PolicyRejected,
        ] {
            let mut history = History::default();
            let mut round = Planner::new(context, &[IROH], budget, now).unwrap();
            let attempt = round.next(&mut history, &gate, now).unwrap().unwrap();
            assert_eq!(
                round.finish(
                    &mut history,
                    &gate,
                    attempt.token,
                    feedback,
                    attempt.deadline
                ),
                Err(PlannerError::BudgetExpired)
            );
            assert_eq!(history.stats(context, IROH.strategy), Stats::default());
            let state = history.state(IROH).unwrap();
            assert_eq!(state.failures, 0);
            assert_eq!(state.cooldown_until, None);
            assert!(!state.authentication_rejected);
            assert!(round.pending.is_none());
            assert_eq!(
                round
                    .next_decision(&mut history, &gate, attempt.deadline)
                    .unwrap(),
                NextDecision::Exhausted(ExhaustionReason::Budget)
            );
        }
        let mut history = History::default();
        let mut round = Planner::new(context, &[IROH], budget, now).unwrap();
        let attempt = round.next(&mut history, &gate, now).unwrap().unwrap();
        round
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::VerifiedPeerSession,
                attempt.deadline - Duration::from_millis(1),
            )
            .unwrap();
        let stats = history.stats(context, IROH.strategy);
        assert_eq!(stats.verified_sessions, 1);
        assert_eq!(stats.successful_latency_ms, Some(999));
    }

    #[test]
    fn expired_cooldowns_cannot_starve_untried_candidates() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let candidates: Vec<_> = (1..=5)
            .map(|id| Candidate {
                id,
                strategy: Strategy::UdpDirect,
            })
            .collect();
        let mut planner = planner(context, &candidates, now);
        // Every second failure finishes after earlier candidates' cooldowns
        // have elapsed. Previously this selected 1, 2, 1, 2 instead of 1..4.
        for ordinal in 1..=MAX_ATTEMPTS {
            let at = now + Duration::from_secs(u64::from(ordinal - 1));
            let attempt = planner.next(&mut history, &gate, at).unwrap().unwrap();
            assert_eq!(attempt.candidate.id, u32::from(ordinal));
            planner
                .finish(
                    &mut history,
                    &gate,
                    attempt.token,
                    Feedback::TransportFailure,
                    at + Duration::from_secs(1),
                )
                .unwrap();
        }
        assert_eq!(
            planner
                .next(&mut history, &gate, now + Duration::from_secs(4))
                .unwrap(),
            None
        );
        assert_eq!(planner.attempts_started(), MAX_ATTEMPTS);
        assert_eq!(
            planner
                .next_decision(&mut history, &gate, now + Duration::from_secs(4))
                .unwrap(),
            NextDecision::Exhausted(ExhaustionReason::AttemptLimit)
        );
    }

    #[test]
    fn decision_waits_for_earliest_unvisited_cooldown_without_training() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[UDP, RELAY], now);
        for elapsed in [Duration::ZERO, Duration::from_millis(100)] {
            let attempt = first
                .next(&mut history, &gate, now + elapsed)
                .unwrap()
                .unwrap();
            first
                .finish(
                    &mut history,
                    &gate,
                    attempt.token,
                    Feedback::TransportFailure,
                    now + elapsed,
                )
                .unwrap();
        }
        // This round has consumed both candidates; their cooldowns are not a
        // reason to retry them or wait indefinitely within the same round.
        assert_eq!(
            first
                .next_decision(&mut history, &gate, now + Duration::from_millis(100))
                .unwrap(),
            NextDecision::Exhausted(ExhaustionReason::AllAttempted)
        );
        let before = [
            history.stats(context, UDP.strategy),
            history.stats(context, RELAY.strategy),
        ];
        let mut retry = planner(context, &[UDP, RELAY], now + Duration::from_millis(100));
        for elapsed in [100, 200, 499] {
            assert_eq!(
                retry
                    .next_decision(&mut history, &gate, now + Duration::from_millis(elapsed))
                    .unwrap(),
                NextDecision::WaitUntil(now + BASE_COOLDOWN)
            );
            assert_eq!(retry.attempts_started(), 0);
            assert!(retry.visited.is_empty());
            assert!(retry.pending.is_none());
            assert_eq!(
                before,
                [
                    history.stats(context, UDP.strategy),
                    history.stats(context, RELAY.strategy)
                ]
            );
        }
        let NextDecision::Attempt(attempt) = retry
            .next_decision(&mut history, &gate, now + BASE_COOLDOWN)
            .unwrap()
        else {
            panic!("expired cooldown must become eligible");
        };
        assert_eq!(attempt.candidate, UDP);
        assert_eq!(attempt.ordinal, 1);
        assert_eq!(attempt.deadline, now + Duration::from_millis(20_100));
    }

    #[test]
    fn decision_distinguishes_empty_quarantined_and_budget_limited_rounds() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        assert_eq!(
            planner(context, &[], now)
                .next_decision(&mut history, &gate, now)
                .unwrap(),
            NextDecision::Exhausted(ExhaustionReason::NoCandidates)
        );
        let mut first = planner(context, &[UDP, IROH], now);
        let udp = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                udp.token,
                Feedback::TransportFailure,
                now,
            )
            .unwrap();
        let iroh = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                iroh.token,
                Feedback::AuthenticationRejected,
                now,
            )
            .unwrap();
        assert_eq!(
            planner(context, &[IROH], now)
                .next_decision(&mut history, &gate, now)
                .unwrap(),
            NextDecision::Exhausted(ExhaustionReason::Quarantined)
        );
        for budget in [Duration::from_millis(499), BASE_COOLDOWN] {
            let mut short = Planner::new(context, &[UDP, IROH], budget, now).unwrap();
            assert_eq!(
                short.next_decision(&mut history, &gate, now).unwrap(),
                NextDecision::Exhausted(ExhaustionReason::Budget)
            );
            assert_eq!(short.attempts_started(), 0);
        }
        assert_eq!(
            planner(context, &[UDP, IROH], now)
                .next_decision(&mut history, &gate, now)
                .unwrap(),
            NextDecision::WaitUntil(now + BASE_COOLDOWN)
        );
        let NextDecision::Attempt(attempt) = planner(context, &[UDP, IROH, RELAY], now)
            .next_decision(&mut history, &gate, now)
            .unwrap()
        else {
            panic!("an immediately available candidate must take priority over waiting");
        };
        assert_eq!(attempt.candidate, RELAY);
        assert_eq!(
            history.stats(context, Strategy::IrohAdaptive),
            Stats::default()
        );
    }

    #[test]
    fn waiting_rechecks_generation_scope_and_clock_before_selection() {
        let (mut gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[IROH], now);
        let attempt = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::TransportFailure,
                now,
            )
            .unwrap();
        let mut waiting = planner(context, &[IROH], now);
        assert_eq!(
            waiting.next_decision(&mut history, &gate, now).unwrap(),
            NextDecision::WaitUntil(now + BASE_COOLDOWN)
        );
        let other = NetworkContext {
            scope: ScopeId::new().unwrap(),
            ..context
        };
        assert_eq!(
            planner(other, &[IROH], now).next_decision(&mut history, &gate, now),
            Err(PlannerError::ScopeMismatch)
        );
        waiting
            .next_decision(&mut history, &gate, now + Duration::from_millis(1))
            .unwrap();
        assert_eq!(
            waiting.next_decision(&mut history, &gate, now),
            Err(PlannerError::ClockMovedBackwards)
        );
        gate.reconfigure(Policy::DirectAllowed).unwrap();
        assert_eq!(
            waiting.next_decision(&mut history, &gate, now + BASE_COOLDOWN),
            Err(PlannerError::Route(RouteError::Stale))
        );
        assert_eq!(waiting.attempts_started(), 0);
        assert_eq!(
            history
                .stats(context, Strategy::IrohAdaptive)
                .transport_failures,
            1
        );
    }

    #[test]
    fn iroh_quality_has_its_own_cell_and_preserves_latency_and_decay_semantics() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        for (start_ms, finish_ms) in [(0, 100), (100, 400)] {
            let mut round = planner(context, &[IROH], now + Duration::from_millis(start_ms));
            let attempt = round
                .next(&mut history, &gate, now + Duration::from_millis(start_ms))
                .unwrap()
                .unwrap();
            round
                .finish(
                    &mut history,
                    &gate,
                    attempt.token,
                    Feedback::VerifiedPeerSession,
                    now + Duration::from_millis(finish_ms),
                )
                .unwrap();
        }
        let stats = history.stats(context, Strategy::IrohAdaptive);
        assert_eq!(stats.verified_sessions, 2);
        assert_eq!(stats.transport_failures, 0);
        assert_eq!(stats.success_permille, 718);
        assert_eq!(stats.successful_latency_ms, Some(150));
        for strategy in [Strategy::UdpDirect, Strategy::SingleRelay] {
            assert_eq!(history.stats(context, strategy), Stats::default());
        }
        let changed = NetworkContext {
            generation: context.generation + 1,
            ..context
        };
        let decayed = history.stats(changed, Strategy::IrohAdaptive);
        assert_eq!(decayed.success_permille, 609);
        assert_eq!(decayed.verified_sessions, 1);
        assert_eq!(decayed.successful_latency_ms, None);
        let NextDecision::Attempt(attempt) = planner(
            context,
            &[UDP, RELAY, IROH],
            now + Duration::from_millis(400),
        )
        .next_decision(&mut history, &gate, now + Duration::from_millis(400))
        .unwrap() else {
            panic!("a verified session must affect strategy ordering");
        };
        assert_eq!(attempt.candidate, IROH);
    }

    #[test]
    fn cancellation_policy_and_authentication_do_not_train_network_quality() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        for feedback in [
            Feedback::Cancelled,
            Feedback::PolicyRejected,
            Feedback::AuthenticationRejected,
        ] {
            let mut planner = planner(context, &[UDP], now);
            let attempt = planner.next(&mut history, &gate, now).unwrap().unwrap();
            planner
                .finish(&mut history, &gate, attempt.token, feedback, now)
                .unwrap();
            assert_eq!(
                history.stats(context, Strategy::UdpDirect),
                Stats::default()
            );
        }
        let mut same_generation = planner(context, &[UDP], now);
        assert_eq!(
            same_generation.next(&mut history, &gate, now).unwrap(),
            None
        );
    }

    #[test]
    fn bounded_history_does_not_evict_quarantined_candidates() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let candidates: Vec<_> = (0..MAX_CANDIDATES as u32)
            .map(|id| Candidate {
                id,
                strategy: Strategy::UdpDirect,
            })
            .collect();
        let mut first = planner(context, &candidates, now);
        let attempt = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::AuthenticationRejected,
                now,
            )
            .unwrap();
        let mut extra = planner(
            context,
            &[Candidate {
                id: 100,
                strategy: Strategy::UdpDirect,
            }],
            now,
        );
        assert_eq!(
            extra.next(&mut history, &gate, now),
            Err(PlannerError::CandidateLimit)
        );
        assert!(history.candidates[0].authentication_rejected);
    }

    #[test]
    fn successful_latency_ewma_and_new_network_decay_are_local() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[RELAY], now);
        let attempt = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::VerifiedPeerSession,
                now + Duration::from_millis(100),
            )
            .unwrap();
        let mut second = planner(context, &[RELAY], now + Duration::from_millis(100));
        let attempt = second
            .next(&mut history, &gate, now + Duration::from_millis(100))
            .unwrap()
            .unwrap();
        second
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::VerifiedPeerSession,
                now + Duration::from_millis(400),
            )
            .unwrap();
        let previous = history.stats(context, Strategy::SingleRelay);
        assert_eq!(previous.successful_latency_ms, Some(150));
        let changed = history.stats(
            NetworkContext {
                generation: context.generation + 1,
                ..context
            },
            Strategy::SingleRelay,
        );
        assert!(changed.success_permille < previous.success_permille);
        assert_eq!(changed.successful_latency_ms, None);
        assert_eq!(
            history.stats(
                NetworkContext {
                    kind: NetworkKind::Cellular,
                    ..context
                },
                Strategy::SingleRelay
            ),
            Stats::default()
        );
    }

    #[test]
    fn duplicate_feedback_cannot_complete_the_next_attempt() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut planner = planner(context, &[UDP, RELAY], now);
        let first = planner.next(&mut history, &gate, now).unwrap().unwrap();
        planner
            .finish(
                &mut history,
                &gate,
                first.token,
                Feedback::TransportFailure,
                now,
            )
            .unwrap();
        let second = planner.next(&mut history, &gate, now).unwrap().unwrap();
        assert_eq!(second.candidate, RELAY);
        // An unrelated future timestamp must not alter the planner clock.
        assert_eq!(
            planner.finish(
                &mut history,
                &gate,
                first.token,
                Feedback::AuthenticationRejected,
                now + Duration::from_secs(60)
            ),
            Err(PlannerError::AttemptMismatch)
        );
        assert_eq!(
            history.stats(context, Strategy::SingleRelay),
            Stats::default()
        );
        assert_eq!(
            planner.next(&mut history, &gate, now),
            Err(PlannerError::AttemptRunning)
        );
        planner
            .finish(
                &mut history,
                &gate,
                second.token,
                Feedback::VerifiedPeerSession,
                now,
            )
            .unwrap();
        assert_eq!(
            history
                .stats(context, Strategy::SingleRelay)
                .verified_sessions,
            1
        );
        assert!(!history.state(RELAY).unwrap().authentication_rejected);
    }

    #[test]
    fn same_ordinal_from_another_planner_is_not_a_valid_token() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[UDP], now);
        let mut second = planner(context, &[UDP], now);
        let first_attempt = first.next(&mut history, &gate, now).unwrap().unwrap();
        let second_attempt = second.next(&mut history, &gate, now).unwrap().unwrap();
        assert_eq!(first_attempt.ordinal, second_attempt.ordinal);
        assert_ne!(first_attempt.token, second_attempt.token);
        assert_eq!(
            second.finish(
                &mut history,
                &gate,
                first_attempt.token,
                Feedback::VerifiedPeerSession,
                now
            ),
            Err(PlannerError::AttemptMismatch)
        );
        second
            .finish(
                &mut history,
                &gate,
                second_attempt.token,
                Feedback::Cancelled,
                now,
            )
            .unwrap();
        first
            .finish(
                &mut history,
                &gate,
                first_attempt.token,
                Feedback::Cancelled,
                now,
            )
            .unwrap();
        assert_eq!(
            history.stats(context, Strategy::UdpDirect),
            Stats::default()
        );
    }

    #[test]
    fn peer_scopes_cannot_reuse_candidate_authentication_history() {
        let (gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut first = planner(context, &[UDP], now);
        let attempt = first.next(&mut history, &gate, now).unwrap().unwrap();
        first
            .finish(
                &mut history,
                &gate,
                attempt.token,
                Feedback::AuthenticationRejected,
                now,
            )
            .unwrap();
        let other = NetworkContext {
            scope: ScopeId::new().unwrap(),
            ..context
        };
        let mut wrong_history = planner(other, &[UDP], now);
        assert_eq!(
            wrong_history.next(&mut history, &gate, now),
            Err(PlannerError::ScopeMismatch)
        );
        assert_eq!(wrong_history.attempts_started(), 0);
        assert_eq!(history.stats(other, Strategy::UdpDirect), Stats::default());
        assert!(history.state(UDP).unwrap().authentication_rejected);
        // A separate local history does not inherit the other peer's ban.
        let mut own_history = History::default();
        assert!(wrong_history
            .next(&mut own_history, &gate, now)
            .unwrap()
            .is_some());
    }

    #[test]
    fn late_feedback_cannot_mutate_new_network_history() {
        let (mut gate, context) = consent();
        let now = Instant::now();
        let mut history = History::default();
        let mut old = planner(context, &[UDP], now);
        let old_attempt = old.next(&mut history, &gate, now).unwrap().unwrap();
        let changed = NetworkContext {
            generation: gate.reconfigure(Policy::DirectAllowed).unwrap(),
            ..context
        };
        let mut current = planner(changed, &[UDP], now);
        let current_attempt = current.next(&mut history, &gate, now).unwrap().unwrap();
        assert_eq!(
            old.finish(
                &mut history,
                &gate,
                old_attempt.token,
                Feedback::AuthenticationRejected,
                now
            ),
            Err(PlannerError::Route(RouteError::Stale))
        );
        assert!(!history.state(UDP).unwrap().authentication_rejected);
        current
            .finish(
                &mut history,
                &gate,
                current_attempt.token,
                Feedback::VerifiedPeerSession,
                now,
            )
            .unwrap();
        assert_eq!(
            history
                .stats(changed, Strategy::UdpDirect)
                .verified_sessions,
            1
        );
    }
}
