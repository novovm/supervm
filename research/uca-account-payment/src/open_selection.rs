//! Offline sampler for the four-seat Rep4 research comparison.
use sha2::{Digest, Sha256};

type Id = [u8; 32];
const SEATS: usize = 4;

#[derive(Clone, Copy)]
struct Contribution {
    participant: Id,
    weight: u64,
}

#[derive(Clone, Copy)]
struct Context {
    chain: Id,
    parent: Id,
    effect: [u8; 64],
    epoch: u64,
    session: Id,
    beacon: Id,
}

#[derive(Debug, PartialEq, Eq)]
enum DrawError {
    InvalidSnapshot,
    DuplicateSeat,
    EntropyExhausted,
}

/// Validity and finality of the snapshot and beacon belong to the caller.
/// Duplicate seats abort the whole draw; this function provides no retry rule.
fn draw(
    context: Context,
    expected_snapshot: Id,
    contributions: &[Contribution],
) -> Result<[Id; SEATS], DrawError> {
    let mut cumulative = Vec::with_capacity(contributions.len());
    let mut total = 0u64;
    let mut snapshot = Sha256::new();
    snapshot.update(b"NOV/research/open-selection/snapshot/v1");
    let mut previous = None;
    for entry in contributions {
        if entry.weight == 0 || previous.is_some_and(|id| id >= entry.participant) {
            return Err(DrawError::InvalidSnapshot);
        }
        previous = Some(entry.participant);
        total = total
            .checked_add(entry.weight)
            .ok_or(DrawError::InvalidSnapshot)?;
        cumulative.push(total);
        snapshot.update(entry.participant);
        snapshot.update(entry.weight.to_be_bytes());
    }
    if contributions.len() < SEATS || Id::from(snapshot.finalize()) != expected_snapshot {
        return Err(DrawError::InvalidSnapshot);
    }

    let mut seed = Sha256::new();
    seed.update(b"NOV/research/open-selection/draw/v1");
    seed.update(context.chain);
    seed.update(context.parent);
    seed.update(context.effect);
    seed.update(context.epoch.to_be_bytes());
    seed.update(context.session);
    seed.update(expected_snapshot);
    seed.update(context.beacon);

    // Accept a multiple of the total number of tickets across the u64 range.
    let reject_below = total.wrapping_neg() % total;
    let mut group = [[0; 32]; SEATS];
    for seat in 0..SEATS {
        let candidate = (0..128u32)
            .find_map(|attempt| {
                let mut hash = seed.clone();
                hash.update([seat as u8]);
                hash.update(attempt.to_be_bytes());
                let bytes = hash.finalize();
                let sample = u64::from_be_bytes(bytes[..8].try_into().unwrap());
                (sample >= reject_below).then_some(sample % total)
            })
            .ok_or(DrawError::EntropyExhausted)?;
        let index = cumulative.partition_point(|&end| end <= candidate);
        let participant = contributions[index].participant;
        if group[..seat].contains(&participant) {
            return Err(DrawError::DuplicateSeat);
        }
        group[seat] = participant;
    }
    Ok(group)
}

// With four independent draws, this bounds a single attempt producing a
// group outside the Rep4 one-corruption model, including rejected draws.
fn corruption_probability(adversarial_weight: f64) -> f64 {
    let p = adversarial_weight;
    p * p * (6.0 - 8.0 * p + 3.0 * p * p)
}

#[test]
fn draw_is_reproducible_and_binds_the_snapshot() {
    let entries: Vec<_> = (1..=32)
        .map(|i| Contribution {
            participant: [i; 32],
            weight: u64::from(i),
        })
        .collect();
    let mut hash = Sha256::new();
    hash.update(b"NOV/research/open-selection/snapshot/v1");
    for e in &entries {
        hash.update(e.participant);
        hash.update(e.weight.to_be_bytes());
    }
    let snapshot = hash.finalize().into();
    let context = Context {
        chain: [1; 32],
        parent: [2; 32],
        effect: [3; 64],
        epoch: 4,
        session: [5; 32],
        beacon: [6; 32],
    };
    // Find a deterministic fixture with four distinct seats. This search
    // exists only in the test and is not available to a protocol caller.
    let (context, group) = (0..64)
        .find_map(|seed| {
            let fixture = Context {
                beacon: [seed; 32],
                ..context
            };
            draw(fixture, snapshot, &entries)
                .ok()
                .map(|group| (fixture, group))
        })
        .unwrap();
    assert_eq!(draw(context, snapshot, &entries), Ok(group));
    let mut changed = entries.clone();
    changed[0].weight += 1;
    assert_eq!(
        draw(context, snapshot, &changed),
        Err(DrawError::InvalidSnapshot)
    );
    changed[0].weight = 0;
    assert_eq!(
        draw(context, snapshot, &changed),
        Err(DrawError::InvalidSnapshot)
    );
    changed = entries.clone();
    changed.swap(0, 1);
    assert_eq!(
        draw(context, snapshot, &changed),
        Err(DrawError::InvalidSnapshot)
    );
    changed = entries.clone();
    changed[1].participant = changed[0].participant;
    assert_eq!(
        draw(context, snapshot, &changed),
        Err(DrawError::InvalidSnapshot)
    );
    changed = entries.clone();
    changed[0].weight = u64::MAX;
    assert_eq!(
        draw(context, snapshot, &changed),
        Err(DrawError::InvalidSnapshot)
    );
    for (name, modified) in [
        (
            "chain",
            Context {
                chain: [9; 32],
                ..context
            },
        ),
        (
            "parent",
            Context {
                parent: [9; 32],
                ..context
            },
        ),
        (
            "effect",
            Context {
                effect: [9; 64],
                ..context
            },
        ),
        (
            "epoch",
            Context {
                epoch: 9,
                ..context
            },
        ),
        (
            "session",
            Context {
                session: [9; 32],
                ..context
            },
        ),
        (
            "beacon",
            Context {
                beacon: [9; 32],
                ..context
            },
        ),
    ] {
        assert_ne!(draw(modified, snapshot, &entries), Ok(group), "{name}");
    }
    assert!((0..64).any(|seed| {
        draw(
            Context {
                beacon: [seed; 32],
                ..context
            },
            snapshot,
            &entries,
        ) == Err(DrawError::DuplicateSeat)
    }));
}

#[test]
fn quantifies_four_seat_corruption_risk() {
    for (share, expected) in [(0.01, 0.00059203), (0.10, 0.0523), (0.25, 0.26171875)] {
        let p = corruption_probability(share);
        assert!((p - expected).abs() < 1e-12);
        println!("adversarial_weight={share:.2} per_draw_outside_model={p:.8}");
    }
}
