use super::*;

#[test]
fn witness_pacing_only_accelerates_for_new_parts_and_keeps_expiry() -> Result<()> {
    let start = Instant::now();
    let retry = Duration::from_millis(40);
    let deadline = start + 6 * retry;
    let mut pace = WitnessPacing::new(start, retry);
    let mut sender = Sender::new(&vec![0; MIN_TRANSCRIPT_BYTES])?;
    let mut meter = crate::novorudp::wire_budget::NativeWireBudget::new(128 * 1024, start)?;
    assert!(pace.allows(&sender, start, meter.usage(start)));
    assert!(sender.sent());
    assert_eq!(
        pace.accepted(&sender, start, retry, deadline),
        start + retry
    );
    let second = start + retry;
    assert!(sender.sent());
    assert_eq!(
        pace.accepted(&sender, second, retry, deadline),
        start + 3 * retry
    );
    let cookie = sender.commitment.header(CHALLENGE, 1, &[0; 32]);
    assert!(sender.challenge(&cookie)?);
    assert!(!sender.challenge(&cookie)?);
    assert!(pace.allows(&sender, second, meter.usage(second)));
    while !sender.sent() {
        pace.accepted(&sender, second, retry, deadline);
    }
    assert_eq!(
        pace.accepted(&sender, second, retry, deadline),
        start + 3 * retry
    );
    assert!(!pace.allows(&sender, second, meter.usage(second)));
    let third = start + 3 * retry;
    assert!(sender.sent());
    assert_eq!(pace.accepted(&sender, third, retry, deadline), deadline);
    let progress = sender.commitment.header(CHALLENGE, (1 << 56) | 2, &[0; 32]);
    assert!(sender.challenge(&progress)?);
    assert!(!sender.sent());
    pace.accepted(&sender, third, retry, deadline);
    assert_eq!(pace.delay, retry);
    pace.delay = 2 * retry;
    assert!(!sender.sent());
    pace.accepted(&sender, third, retry, deadline);
    assert_eq!(pace.delay, 2 * retry);
    Ok(())
}

#[test]
fn configured_route_interleaves_old_and_fresh_flights_without_admitting_a_third() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let old_bytes = vec![1; MIN_TRANSCRIPT_BYTES];
    let fresh_bytes = vec![2; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::with_routes(now, [source].into_iter());
    let mut old = Sender::new(&old_bytes)?;
    challenge(&mut receiver, source, &mut old, &old_bytes, now)?;
    let old_parts = parts(&mut old, &old_bytes)?;
    receiver.receive(source, &old_parts[0], now)?;
    let old_deadline = receiver.pending[&(source, old.commitment.transfer)].deadline;

    // A queued response from the previous generation can remain incomplete
    // when a same-route restart begins its fresh authenticated handshake.
    let mut fresh = Sender::new(&fresh_bytes)?;
    challenge(&mut receiver, source, &mut fresh, &fresh_bytes, now)?;
    let fresh_parts = parts(&mut fresh, &fresh_bytes)?;
    let mut third = Sender::new(&fresh_bytes)?;
    challenge(&mut receiver, source, &mut third, &fresh_bytes, now)?;
    let third_parts = parts(&mut third, &fresh_bytes)?;
    receiver.receive(source, &fresh_parts[0], now)?;
    assert_eq!(receiver.pending.len(), 2);
    assert!(receiver.receive(source, &third_parts[0], now).is_err());
    let fourth = Sender::new(&fresh_bytes)?;
    assert!(receiver
        .receive(source, &fourth.datagram(&fresh_bytes)?, now)
        .is_err());
    assert_eq!(
        receiver.pending[&(source, old.commitment.transfer)].deadline,
        old_deadline
    );
    assert!(
        receiver
            .pending
            .values()
            .map(|a| a.bytes.len())
            .sum::<usize>()
            <= 2 * MAX_TRANSCRIPT_BYTES
    );

    for part in &fresh_parts[1..fresh_parts.len() - 1] {
        receiver.receive(source, part, now)?;
    }
    assert!(
        matches!(receiver.receive(source, fresh_parts.last().unwrap(), now)?, Received::Complete(bytes) if bytes == fresh_bytes)
    );
    assert_eq!(receiver.pending.len(), 1);
    receiver.receive(source, &third_parts[0], now)?;
    assert_eq!(
        receiver.pending.len(),
        2,
        "completion did not return its slot"
    );
    for part in &old_parts[1..old_parts.len() - 1] {
        receiver.receive(source, part, now)?;
    }
    assert!(
        matches!(receiver.receive(source, old_parts.last().unwrap(), now)?, Received::Complete(bytes) if bytes == old_bytes)
    );
    for part in &third_parts[1..] {
        receiver.receive(source, part, now)?;
    }
    assert!(receiver.pending.is_empty());
    for part in &old_parts {
        assert!(matches!(
            receiver.receive(source, part, now)?,
            Received::Pending
        ));
    }
    assert!(
        receiver.pending.is_empty(),
        "completed tail recreated a flight"
    );
    receiver.expire(now + LIFETIME);
    assert!(receiver.pending.is_empty() && receiver.completed.is_empty());
    Ok(())
}

#[test]
fn overlapping_configured_flights_share_the_existing_completion_budget() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![3; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::with_routes(now, [source].into_iter());
    for _ in 0..MAX_PINNED_COMPLETIONS - 1 {
        let mut sender = Sender::new(&bytes)?;
        challenge(&mut receiver, source, &mut sender, &bytes, now)?;
        for part in parts(&mut sender, &bytes)? {
            receiver.receive(source, &part, now)?;
        }
    }
    let mut last = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut last, &bytes, now)?;
    let last_parts = parts(&mut last, &bytes)?;
    receiver.receive(source, &last_parts[0], now)?;
    let mut excess = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut excess, &bytes, now)?;
    assert!(receiver
        .receive(source, &excess.datagram(&bytes)?, now)
        .is_err());
    assert_eq!(receiver.pending.len(), 1);
    assert_eq!(receiver.completed.len(), MAX_PINNED_COMPLETIONS - 1);
    for part in &last_parts[1..] {
        receiver.receive(source, part, now)?;
    }
    assert_eq!(receiver.completed.len(), MAX_PINNED_COMPLETIONS);
    assert!(receiver.pending.is_empty());
    receiver.expire(now + LIFETIME);
    let mut excess = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut excess, &bytes, now + LIFETIME)?;
    receiver.receive(source, &excess.datagram(&bytes)?, now + LIFETIME)?;
    assert_eq!(receiver.pending.len(), 1);
    Ok(())
}

fn challenge(
    receiver: &mut Receiver,
    source: SocketAddr,
    sender: &mut Sender,
    bytes: &[u8],
    now: Instant,
) -> Result<Vec<u8>> {
    let init = sender.datagram(bytes)?;
    assert_eq!(init.len(), HEADER);
    assert!(sender.sent());
    let Received::Reply(reply) = receiver.receive(source, &init, now)? else {
        panic!("no cookie")
    };
    assert_eq!(reply.len(), init.len());
    sender.challenge(&reply)?;
    Ok(reply)
}

fn parts(sender: &mut Sender, bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut result = Vec::new();
    loop {
        let part = sender.datagram(bytes)?;
        assert!(part.len() <= MAX_DATAGRAM_BYTES);
        result.push(part);
        if sender.sent() {
            break;
        }
    }
    Ok(result)
}

#[test]
fn maximum_sized_transcript_reassembles_out_of_order_with_exact_duplicates() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![7; MAX_TRANSCRIPT_BYTES];
    assert_eq!(bytes.len(), 5593);
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    assert!(receiver.pending.is_empty(), "Init allocated reassembly");
    let mut flight = parts(&mut sender, &bytes)?;
    assert_eq!(flight.len(), 6);
    flight.reverse();
    for part in &flight[..5] {
        assert!(matches!(
            receiver.receive(source, part, now)?,
            Received::Pending
        ));
        assert!(matches!(
            receiver.receive(source, part, now)?,
            Received::Pending
        ));
    }
    let Received::Complete(actual) = receiver.receive(source, &flight[5], now)? else {
        panic!("not complete")
    };
    assert_eq!(actual, bytes);
    assert!(receiver.pending.is_empty());
    Ok(())
}

#[test]
fn cookie_binds_source_owner_transfer_digest_length_and_expiry_before_allocation() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![9; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    let reply = challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let part = sender.datagram(&bytes)?;
    for address in ["127.0.0.1:1001", "127.0.0.2:1000", "[::1]:1000"] {
        assert!(receiver.receive(address.parse()?, &part, now).is_err());
    }
    assert!(Receiver::new(now).receive(source, &part, now).is_err());
    for offset in [9, 25, 58, 59, 67] {
        let mut forged = part.clone();
        forged[offset] ^= 1;
        assert!(receiver.receive(source, &forged, now).is_err());
    }
    let mut other_attempt = Sender::new(&bytes)?;
    assert!(other_attempt.challenge(&reply).is_err());
    assert!(receiver.pending.is_empty());
    assert!(receiver.receive(source, &part, now + LIFETIME).is_err());
    Ok(())
}

#[test]
fn malformed_init_and_parts_never_allocate_or_reflect() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![2; MAX_TRANSCRIPT_BYTES];
    let mut sender = Sender::new(&bytes)?;
    let init = sender.datagram(&bytes)?;
    let mut receiver = Receiver::new(now);
    for length in 0..init.len() {
        assert!(receiver.receive(source, &init[..length], now).is_err());
    }
    let mut extra = init.clone();
    extra.push(0);
    assert!(receiver.receive(source, &extra, now).is_err());
    for length in [
        0u16,
        362,
        426,
        (MIN_TRANSCRIPT_BYTES - 1) as u16,
        (MAX_TRANSCRIPT_BYTES + 1) as u16,
        u16::MAX,
    ] {
        let mut wire = init.clone();
        wire[57..59].copy_from_slice(&length.to_be_bytes());
        assert!(receiver.receive(source, &wire, now).is_err());
    }
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let mut part = sender.datagram(&bytes)?;
    part[HEADER] = 6;
    assert!(receiver.receive(source, &part, now).is_err());
    part[HEADER] = 0;
    part.pop();
    assert!(receiver.receive(source, &part, now).is_err());
    assert!(receiver.pending.is_empty());
    assert!(Sender::new(&vec![0; MAX_TRANSCRIPT_BYTES + 1]).is_err());
    Ok(())
}

#[test]
fn missing_conflicting_and_tampered_parts_do_not_authenticate_or_extend_deadline() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![3; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    let reply = challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let flight = parts(&mut sender, &bytes)?;
    receiver.receive(source, &flight[0], now)?;
    let deadline = receiver.pending[&(source, sender.commitment.transfer)].deadline;
    let mut conflict = flight[0].clone();
    conflict[HEADER + 1] ^= 1;
    assert!(receiver.receive(source, &conflict, now).is_err());
    let later = now + Duration::from_secs(5);
    let retry_reply = challenge(&mut receiver, source, &mut sender, &bytes, later)?;
    let original = Packet::parse(&reply)?;
    let progress = Packet::parse(&retry_reply)?;
    assert_eq!(progress.expiry & TIME_MASK, original.expiry);
    assert_eq!(progress.expiry >> 56, 1);
    assert_ne!(progress.cookie, original.cookie);
    assert!(receiver
        .mac(source, &progress.commitment, progress.expiry)
        .verify_slice(&progress.cookie)
        .is_ok());
    assert_eq!(
        receiver.pending[&(source, sender.commitment.transfer)].deadline,
        deadline
    );
    assert!(matches!(
        receiver.receive(source, &flight[0], later)?,
        Received::Pending
    ));
    // A corrupt new part can be stored, but the completed digest must reject it.
    for (index, part) in flight.iter().enumerate().skip(1) {
        let mut wire = part.clone();
        if index == 1 {
            wire[HEADER + 1] ^= 1;
        }
        let outcome = receiver.receive(source, &wire, later);
        if index == flight.len() - 1 {
            assert!(outcome.is_err());
        } else {
            assert!(matches!(outcome?, Received::Pending));
        }
    }
    assert!(receiver.pending.is_empty());
    receiver.receive(source, &flight[0], later)?;
    receiver.expire(now + LIFETIME);
    assert!(receiver.pending.is_empty());
    Ok(())
}

#[test]
fn per_source_and_global_memory_are_bounded_without_challenging_peer_displacement() -> Result<()> {
    let now = Instant::now();
    let bytes = vec![8; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    for index in 0..=MAX_ASSEMBLIES {
        let source = SocketAddr::from(([127, 0, 0, 1], 1000 + index as u16));
        let mut sender = Sender::new(&bytes)?;
        challenge(&mut receiver, source, &mut sender, &bytes, now)?;
        let result = receiver.receive(source, &sender.datagram(&bytes)?, now);
        if index == MAX_ASSEMBLIES {
            assert!(result.is_err());
        } else {
            result?;
        }
    }
    assert_eq!(receiver.pending.len(), MAX_ASSEMBLIES);
    assert_eq!(
        receiver
            .pending
            .values()
            .map(|v| v.bytes.len())
            .sum::<usize>(),
        178976
    );
    let mut replacement = Sender::new(&bytes)?;
    assert!(receiver
        .receive(
            "127.0.0.1:1000".parse()?,
            &replacement.datagram(&bytes)?,
            now
        )
        .is_err());
    receiver.expire(now + LIFETIME);
    challenge(
        &mut receiver,
        "127.0.0.1:1000".parse()?,
        &mut replacement,
        &bytes,
        now + LIFETIME,
    )?;
    assert!(receiver.pending.is_empty());
    Ok(())
}

#[test]
fn duplicate_challenge_does_not_rewind_flight_or_change_transcript() -> Result<()> {
    let now = Instant::now();
    let bytes = vec![8; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    let reply = challenge(
        &mut receiver,
        "127.0.0.1:1000".parse()?,
        &mut sender,
        &bytes,
        now,
    )?;
    let first = sender.datagram(&bytes)?;
    assert_eq!(
        first,
        sender.datagram(&bytes)?,
        "unaccepted send advanced cursor"
    );
    assert!(!sender.sent());
    let second = sender.datagram(&bytes)?;
    sender.challenge(&reply)?;
    assert_eq!(second, sender.datagram(&bytes)?);
    assert_ne!(first, second);
    assert!(sender.datagram(&bytes[..100]).is_err());
    while !sender.sent() {}
    assert!(
        !sender.challenge(&reply)?,
        "old challenge skipped retry and next Init"
    );
    assert_eq!(sender.datagram(&bytes)?[8], INIT);
    Ok(())
}

#[test]
fn completed_cookie_tail_cannot_block_new_flight_or_repeat_verification() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![5; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    let init = sender.datagram(&bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let flight = parts(&mut sender, &bytes)?;
    for part in &flight {
        receiver.receive(source, part, now)?;
    }
    assert!(receiver.pending.is_empty());
    let later = now + Duration::from_millis(500);
    assert!(matches!(
        receiver.receive(source, &init, later)?,
        Received::Pending
    ));
    assert_eq!(receiver.completed.len(), 1);
    for part in &flight {
        assert!(matches!(
            receiver.receive(source, part, now)?,
            Received::Pending
        ));
        assert!(receiver.pending.is_empty());
    }
    let mut fresh = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut fresh, &bytes, now)?;
    receiver.receive(source, &fresh.datagram(&bytes)?, now)?;
    assert_eq!(receiver.pending.len(), 1);
    receiver.receive(source, &flight[5], now)?;
    assert_eq!(
        receiver.pending[&(source, fresh.commitment.transfer)]
            .commitment
            .transfer,
        fresh.commitment.transfer
    );
    receiver.expire(now + LIFETIME);
    assert!(receiver.pending.is_empty() && receiver.completed.is_empty());
    Ok(())
}

#[test]
fn overlapping_challenges_reassemble_without_renewing_the_flight() -> Result<()> {
    let now = Instant::now();
    let later = now + Duration::from_millis(300);
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![9; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let first = parts(&mut sender, &bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, later)?;
    let second = parts(&mut sender, &bytes)?;
    receiver.receive(source, &first[0], later)?;
    let key = (source, sender.commitment.transfer);
    let until = receiver.pending[&key].deadline;
    let mut completed = 0;
    for part in &second {
        if let Received::Complete(actual) = receiver.receive(source, part, later)? {
            assert_eq!(actual, bytes);
            completed += 1;
        } else if let Some(assembly) = receiver.pending.get(&key) {
            assert_eq!(assembly.deadline, until);
        }
    }
    assert_eq!(completed, 1);
    assert!(matches!(
        receiver.receive(source, &second[0], now + LIFETIME)?,
        Received::Pending
    ));
    assert!(receiver.pending.is_empty());
    assert!(receiver
        .receive(source, &second[0], later + LIFETIME)
        .is_err());
    Ok(())
}

#[test]
fn repair_rotates_lost_slot_and_keeps_retry_deadline() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![8; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    let original = challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let first = parts(&mut sender, &bytes)?;
    for part in &first[1..] {
        receiver.receive(source, part, now)?;
    }
    let retry = Duration::from_millis(120);
    let start = now + retry;
    // Delayed original challenge without feedback: still a full rotating sweep.
    assert_eq!(sender.datagram(&bytes)?.len(), HEADER);
    assert!(sender.sent());
    assert!(sender.challenge(&original)?);
    let mut at = start;
    for n in 0..first.len() {
        let packet = sender.datagram(&bytes)?;
        assert_eq!(packet, first[(n + 1) % first.len()]);
        if n != 0 {
            let result = receiver.receive(source, &packet, at)?;
            if n + 1 == first.len() {
                assert!(matches!(result, Received::Complete(actual) if actual == bytes));
            }
        }
        let next = sender.accepted_at(at, retry);
        assert!(next > at);
        assert!(next.duration_since(at) >= retry / first.len() as u32);
        at = next;
    }
    assert_eq!(at, start + retry);
    Ok(())
}

#[test]
fn selective_repair_preserves_late_parts_deadline_and_completion() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![8; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let first = parts(&mut sender, &bytes)?;
    for part in &first {
        if !matches!(part[HEADER], 2 | 3) {
            receiver.receive(source, part, now)?;
        }
    }
    let later = now + Duration::from_secs(1);
    challenge(&mut receiver, source, &mut sender, &bytes, later)?;
    let retry = parts(&mut sender, &bytes)?;
    assert_eq!(retry.len(), first.len());
    assert!(retry.iter().all(|p| matches!(p[HEADER], 2 | 3)));
    assert_ne!(retry[0][HEADER], retry[1][HEADER]);
    let mut forged = retry[0].clone();
    forged[59] ^= 1;
    assert!(receiver.receive(source, &forged, later).is_err());
    assert!(matches!(
        receiver.receive(source, &retry[0], later)?,
        Received::Pending
    ));
    let delayed = first
        .iter()
        .find(|p| p[HEADER] == retry[1][HEADER])
        .unwrap();
    assert!(
        matches!(receiver.receive(source, delayed, later)?, Received::Complete(data) if data == bytes)
    );
    for part in retry.iter().chain(&first) {
        assert!(matches!(
            receiver.receive(source, part, later)?,
            Received::Pending
        ));
        assert!(receiver.receive(source, part, now + LIFETIME).is_err());
    }
    assert!(receiver.pending.is_empty());
    Ok(())
}

#[test]
fn full_repair_sends_hole_first_without_trusting_mask() -> Result<()> {
    let now = Instant::now();
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![8; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let first = parts(&mut sender, &bytes)?;
    for packet in &first[1..] {
        receiver.receive(source, packet, now)?;
    }
    // Lose the entire selective repair, then exercise the full sweep.
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let _ = parts(&mut sender, &bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let full = parts(&mut sender, &bytes)?;
    assert_eq!(full[0][HEADER], 0);
    let mut indices: Vec<_> = full.iter().map(|p| p[HEADER]).collect();
    indices.sort_unstable();
    assert_eq!(indices, (0..first.len() as u8).collect::<Vec<_>>());
    assert!(
        matches!(receiver.receive(source, &full[0], now)?, Received::Complete(actual) if actual == bytes)
    );
    Ok(())
}

#[test]
fn paced_first_flight_repairs_missing_tail_first() -> Result<()> {
    let now = Instant::now();
    let retry = Duration::from_millis(500);
    let source = "127.0.0.1:1000".parse()?;
    let bytes = vec![9; MAX_TRANSCRIPT_BYTES];
    let mut receiver = Receiver::new(now);
    let mut sender = Sender::new(&bytes)?;
    challenge(&mut receiver, source, &mut sender, &bytes, now)?;
    let mut at = now;
    let count = sender.commitment.parts();
    for _ in 0..count {
        let packet = sender.datagram(&bytes)?;
        if usize::from(packet[HEADER]) != count - 1 {
            assert!(matches!(
                receiver.receive(source, &packet, at)?,
                Received::Pending
            ));
        }
        let next = sender.accepted_at(at, retry);
        assert!(next > at);
        at = next;
    }
    assert_eq!(at, now + retry);
    challenge(&mut receiver, source, &mut sender, &bytes, at)?;
    let repair = sender.datagram(&bytes)?;
    assert_eq!(usize::from(repair[HEADER]), count - 1);
    assert!(
        matches!(receiver.receive(source, &repair, at)?, Received::Complete(actual) if actual == bytes)
    );
    Ok(())
}
