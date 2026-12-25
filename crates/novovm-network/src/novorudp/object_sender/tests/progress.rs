use super::*;
use crate::novorudp::fragments::UDP_CHUNK_BYTES;

fn initial_sent() -> Result<(
    UdpSocket,
    UdpSocket,
    NativeUdpSession,
    NativeUdpSession,
    NativeObjectSender,
    Instant,
)> {
    initial_prefix(128)
}

fn initial_prefix(
    count: usize,
) -> Result<(
    UdpSocket,
    UdpSocket,
    NativeUdpSession,
    NativeUdpSession,
    NativeObjectSender,
    Instant,
)> {
    let (left, right, mut a, mut b) = link()?;
    let now = Instant::now();
    let body = Arc::new(OutgoingMessage::with_profile(
        [8; 32],
        vec![5; 128 * UDP_CHUNK_BYTES],
        200_000,
        FragmentProfile::NativeUdpV2,
    )?);
    let (config, pacing) = settings();
    let mut sender = NativeObjectSender::new(
        body,
        a.session_id(),
        11,
        config,
        pacing,
        now,
        Duration::from_secs(5),
    )?;
    while sender.initial < count {
        for _ in 0..sender.poll_send(&left, &mut a, now, 8)? {
            receive(&right, &mut b)?;
        }
    }
    Ok((left, right, a, b, sender, now))
}

#[test]
fn zero_missing_probes_back_off_until_done_or_renewed_loss() -> Result<()> {
    for lost in [false, true] {
        let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
        let mut ack = NovoRudpAckFrame {
            header: NovoRudpFrameHeader {
                version: 1,
                kind: NovoRudpFrameKind::Ack,
                session_id: a.session_id(),
                epoch: 1,
                sequence: None,
                window_id: None,
            },
            expected_total: sender.body.frame_count() as u64,
            receiver_done: false,
            missing_count: 0,
            current_window: None,
            current_window_missing_ranges: vec![],
        };
        let first = encode_object_ack(sender.body.id(), 11, &ack)?;
        sender.on_ack(&first, now)?;
        let at = |ms| now + Duration::from_millis(ms);
        assert_eq!(sender.poll_send(&left, &mut a, at(10), 1)?, 1);
        receive(&right, &mut b)?;
        ack.header.epoch = 2;
        sender.on_ack(&encode_object_ack(sender.body.id(), 11, &ack)?, at(11))?;
        assert_eq!(sender.poll_send(&left, &mut a, at(20), 1)?, 0);
        assert_eq!(sender.poll_send(&left, &mut a, at(30), 1)?, 1);
        receive(&right, &mut b)?;
        assert_eq!(sender.status(), ObjectSendState::Sending);
        if lost {
            sender.on_ack(&gap_ack(&sender, 3, 100, 100)?, at(31))?;
            assert_eq!(sender.poll_send(&left, &mut a, at(31), 1)?, 1);
            assert_eq!(receive(&right, &mut b)?.sequence, 100);
        } else {
            ack.header.epoch = 3;
            ack.receiver_done = true;
            sender.on_ack(&encode_object_ack(sender.body.id(), 11, &ack)?, at(31))?;
            assert_eq!(sender.status(), ObjectSendState::Delivered);
        }
    }
    Ok(())
}

fn early_ack(
    sender: &NativeObjectSender,
    epoch: u64,
    tail: u64,
) -> Result<NovoRudpTransportFrameV0> {
    encode_object_ack(
        sender.body.id(),
        sender.stream,
        &NovoRudpAckFrame {
            header: NovoRudpFrameHeader {
                version: 1,
                kind: NovoRudpFrameKind::Ack,
                session_id: sender.session,
                epoch,
                sequence: None,
                window_id: Some(0),
            },
            expected_total: 128,
            receiver_done: false,
            missing_count: 129 - tail,
            current_window: Some(NovoRudpRange::new(1, 64)),
            current_window_missing_ranges: vec![
                NovoRudpRange::new(1, 1),
                NovoRudpRange::new(tail, 64),
            ],
        },
    )
}

#[test]
fn input_offer_tracks_udp_backlog_before_first_feedback() -> Result<()> {
    let (_left, _right, _a, _b, mut sender, now) = initial_prefix(64)?;
    assert_eq!(sender.recovering_offer_bytes(), None);
    sender.pace_initial_udp();
    assert_eq!(
        sender.recovering_offer_bytes(),
        Some(OBJECT_WINDOW as usize * UDP_CHUNK_BYTES)
    );
    sender.on_ack(
        &gap_ack(&sender, 1, 64, 127)?,
        now + Duration::from_millis(293),
    )?;
    assert_eq!(sender.recovering_offer_bytes(), None);
    assert_eq!(sender.status(), ObjectSendState::Sending);
    assert_eq!(sender.initial, 64);
    Ok(())
}

#[test]
fn sent_suffix_limits_next_offer_only_until_data_ack() -> Result<()> {
    let (_left, _right, _a, _b, mut sender, now) = initial_sent()?;
    sender.pace_initial_udp();
    let frame = missing_ack(&sender, 1, 97)?;
    sender.on_ack(&frame, now + Duration::from_millis(16))?;
    let flight = sender.flight.as_ref().unwrap().window_bytes();
    assert_eq!(sender.recovering_offer_bytes(), Some(flight));
    let mut ack = decode_object_ack(
        &frame,
        sender.session,
        sender.stream,
        sender.body.id(),
        sender.body.frame_count() as u64,
    )?;
    ack.header.epoch += 1;
    ack.header.window_id = None;
    ack.current_window = None;
    ack.current_window_missing_ranges.clear();
    ack.missing_count = 0;
    let complete = encode_object_ack(sender.body.id(), sender.stream, &ack)?;
    sender.on_ack(&complete, now + Duration::from_millis(33))?;
    assert_eq!(sender.recovering_offer_bytes(), None);
    assert_eq!(sender.status(), ObjectSendState::Sending);
    Ok(())
}

#[test]
fn input_offer_follows_confirmed_holes_not_the_unsent_tail() {
    let mut flight = InitialFlight::default();
    flight.observe(64, 0, 48, 48);
    assert_eq!(flight.recovering_offer_bytes(48, 48), None);
    flight.observe(96, 48, 77, 56);
    let reduced = flight.recovering_offer_bytes(56, 77).unwrap();
    // C to B at H433: cumulative progress crossed the old flight, yet
    // the authenticated ACK still showed a hole before received data.
    assert_eq!(flight.recovering_offer_bytes(170, 388), Some(reduced));
    assert_eq!(flight.recovering_offer_bytes(388, 388), None);
    flight.observe(512, 388, 512, 512);
    assert!(flight.recovering_offer_bytes(512, 513).unwrap() > reduced);
}

#[test]
fn udp_credit_advances_initial_while_gap_feedback_is_in_flight() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(0)?;
    sender.pace_initial_udp();
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 8);
    for _ in 0..8 {
        receive(&right, &mut b)?;
    }
    let ack_at = now + Duration::from_millis(350);
    sender.on_ack(&early_ack(&sender, 1, 8)?, ack_at)?;
    assert_eq!(
        sender.recovering_offer_bytes(),
        Some(OBJECT_WINDOW as usize * UDP_CHUNK_BYTES)
    );
    assert_eq!(sender.poll_send(&left, &mut a, ack_at, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    let next = ack_at + Duration::from_millis(84);
    sender.on_ack(&early_ack(&sender, 2, 8)?, next)?;
    assert_eq!(sender.poll_send(&left, &mut a, next, 2)?, 2);
    for i in 8..10 {
        assert_eq!(receive(&right, &mut b)?.sequence, i);
    }
    // If the repair really was lost it remains eligible without a new ACK.
    let later = ack_at + Duration::from_millis(351);
    assert_eq!(sender.poll_send(&left, &mut a, later, 2)?, 2);
    assert!([receive(&right, &mut b)?, receive(&right, &mut b)?]
        .iter()
        .any(|f| f.sequence == 1 && f.kind == NovoRudpTransportFrameKindV0::Repair));
    Ok(())
}

#[test]
fn udp_same_gap_does_not_consume_each_poll_before_feedback() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(0)?;
    sender.pace_initial_udp();
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 8);
    for _ in 0..8 {
        receive(&right, &mut b)?;
    }
    let ack_at = now + Duration::from_millis(350);
    sender.on_ack(&early_ack(&sender, 1, 8)?, ack_at)?;
    assert_eq!(sender.poll_send(&left, &mut a, ack_at, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    // Fill the remaining credit just after the first repair. The gap retry
    // clock is now ahead of the initial-data feedback clock.
    let fill = ack_at + Duration::from_millis(1);
    loop {
        let sent = sender.poll_send(&left, &mut a, fill, 8)?;
        if sent == 0 {
            break;
        }
        for _ in 0..sent {
            receive(&right, &mut b)?;
        }
    }
    assert!(sender.initial < sender.body.frame_count());
    let probe = ack_at + Duration::from_millis(10);
    assert_eq!(sender.poll_send(&left, &mut a, probe, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    let again = probe + Duration::from_millis(10);
    sender.on_ack(&early_ack(&sender, 2, 8)?, again)?;
    assert_eq!(sender.poll_send(&left, &mut a, again, 1)?, 1);
    assert_eq!(
        receive(&right, &mut b)?.kind,
        NovoRudpTransportFrameKindV0::Data
    );
    let next = again + Duration::from_millis(1);
    assert_eq!(sender.poll_send(&left, &mut a, next, 1)?, 0);
    let later = ack_at + Duration::from_millis(351);
    let mut repaired = false;
    for _ in 0..sender.poll_send(&left, &mut a, later, 2)? {
        let frame = receive(&right, &mut b)?;
        repaired |= frame.kind == NovoRudpTransportFrameKindV0::Repair && frame.sequence == 1;
    }
    assert!(repaired, "a lost gap must still retry without another ACK");
    Ok(())
}

#[test]
fn lost_early_repair_retries_while_unrelated_initial_progress_continues() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(8)?;
    sender.on_ack(&early_ack(&sender, 1, 8)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1); // This repair is lost.
    let middle = now + Duration::from_millis(5);
    assert_eq!(sender.poll_send(&left, &mut a, middle, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 8);
    sender.on_ack(&early_ack(&sender, 2, 9)?, middle)?;
    assert_eq!(
        sender.poll_send(&left, &mut a, now + Duration::from_millis(11), 2)?,
        2
    );
    let frames = [receive(&right, &mut b)?, receive(&right, &mut b)?];
    assert!(
        frames
            .iter()
            .any(|f| f.kind == NovoRudpTransportFrameKindV0::Repair && f.sequence == 1),
        "unrelated initial/ACK progress must not postpone the original gap retry deadline"
    );
    assert!(frames
        .iter()
        .any(|f| f.kind == NovoRudpTransportFrameKindV0::Data && f.sequence == 9));
    assert!(sender.initial < sender.body.frame_count());
    Ok(())
}

#[test]
fn repair_pass_waits_for_its_last_actual_write_before_reopening() -> Result<()> {
    for start in [0, 120] {
        let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
        sender.on_ack(&window_ack(&sender, 1, start, start + 7, 8)?, now)?;
        let first = now + Duration::from_millis(if start == 120 { 10 } else { 0 });
        assert_eq!(sender.poll_send(&left, &mut a, first, 1)?, 1);
        assert_eq!(receive(&right, &mut b)?.sequence, start);
        assert_eq!(
            sender.poll_send(&left, &mut a, first + Duration::from_millis(16), 8)?,
            7
        );
        for index in start + 1..start + 8 {
            assert_eq!(receive(&right, &mut b)?.sequence, index);
        }
        assert_eq!(
            sender.poll_send(&left, &mut a, first + Duration::from_millis(20), 1)?,
            0
        );
        assert_eq!(
            sender.poll_send(&left, &mut a, first + Duration::from_millis(26), 1)?,
            1
        );
        assert_eq!(receive(&right, &mut b)?.sequence, start);
    }
    Ok(())
}

#[test]
fn early_repair_backoff_keeps_initial_data_moving() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(8)?;
    sender.config.max_window_retries = 1;
    sender.config.no_progress_backoff = true;
    sender.on_ack(&early_ack(&sender, 1, 8)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    // Initial gets the next turn even though a repair retry is now due.
    let later = now + Duration::from_millis(11);
    assert_eq!(sender.poll_send(&left, &mut a, later, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 8);
    assert_eq!(sender.attempts, 0, "initial is not a repair attempt");
    assert!(sender.retry_pending);
    assert_eq!(sender.poll_send(&left, &mut a, later, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    assert_eq!(sender.attempts, 1);
    assert_eq!(
        sender.poll_send(&left, &mut a, now + Duration::from_millis(22), 1)?,
        1
    );
    let next = receive(&right, &mut b)?;
    assert_eq!(next.kind, NovoRudpTransportFrameKindV0::Data);
    assert_eq!(next.sequence, 9);
    assert_eq!(sender.attempts, 1);
    Ok(())
}

#[test]
fn early_blocked_repair_keeps_pending_ownership_across_ack_and_deadline() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(8)?;
    let io = BlockedWriter {
        socket: left,
        blocked: true.into(),
    };
    sender.on_ack(&early_ack(&sender, 1, 8)?, now)?;
    assert_eq!(sender.poll_send_limited(&io, &mut a, now, 1, None)?, 0);
    let held = sender.pending.as_ref().unwrap().frame.clone();
    let generation = sender.repair_generation;
    sender.on_ack(&early_ack(&sender, 2, 9)?, now + Duration::from_millis(5))?;
    let later = now + Duration::from_millis(11);
    assert_eq!(sender.poll_send_limited(&io, &mut a, later, 1, None)?, 0);
    assert_eq!(sender.repair_generation, generation);
    assert!(sender.repair_feedback_deadline.is_none());
    io.blocked
        .store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(sender.poll_send_limited(&io, &mut a, later, 1, None)?, 1);
    assert_eq!(receive(&right, &mut b)?, held);
    assert_eq!(
        sender.repair_feedback_deadline,
        Some(later + Duration::from_millis(10))
    );
    assert_eq!(sender.poll_send_limited(&io, &mut a, later, 1, None)?, 1);
    let next = receive(&right, &mut b)?;
    assert_eq!(next.kind, NovoRudpTransportFrameKindV0::Data);
    assert_eq!(next.sequence, 8);
    Ok(())
}

#[test]
fn ongoing_initial_never_arms_an_unconfirmed_tail_as_early_repair() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(8)?;
    sender.on_ack(&window_ack(&sender, 1, 8, 71, 120)?, now)?;
    assert_eq!(
        sender.poll_send(&left, &mut a, now + Duration::from_millis(100), 8)?,
        8
    );
    for index in 8..16 {
        let frame = receive(&right, &mut b)?;
        assert_eq!(frame.kind, NovoRudpTransportFrameKindV0::Data);
        assert_eq!(frame.sequence, index);
    }
    assert!(sender.retry_tail_end.is_none());
    assert!(sender.repair_feedback_deadline.is_none());
    Ok(())
}

fn window_ack(
    sender: &NativeObjectSender,
    epoch: u64,
    start: u64,
    end: u64,
    missing: u64,
) -> Result<NovoRudpTransportFrameV0> {
    encode_object_ack(
        sender.body.id(),
        sender.stream,
        &NovoRudpAckFrame {
            header: NovoRudpFrameHeader {
                version: 1,
                kind: NovoRudpFrameKind::Ack,
                session_id: sender.session,
                epoch,
                sequence: None,
                window_id: Some(start / OBJECT_WINDOW),
            },
            expected_total: 128,
            receiver_done: false,
            missing_count: missing,
            current_window: Some(NovoRudpRange::new(
                start,
                (start + OBJECT_WINDOW - 1).min(127),
            )),
            current_window_missing_ranges: vec![NovoRudpRange::new(start, end)],
        },
    )
}

#[test]
fn udp_completed_initial_keeps_repair_in_flight_across_identical_acks() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(0)?;
    sender.pace_initial_udp();
    sender.config.max_window_retries = 8;
    let deadline = sender.deadline;
    let feedback = Duration::from_millis(305);
    let at = now + feedback;
    for start in [0, 64] {
        let time = if start == 0 { now } else { at };
        for i in 0..8 {
            assert_eq!(sender.poll_send(&left, &mut a, time, 8)?, 8);
            for j in 0..8 {
                assert_eq!(receive(&right, &mut b)?.sequence, start + 8 * i + j);
            }
        }
        if start == 0 {
            sender.on_ack(&window_ack(&sender, 1, 64, 127, 64)?, at)?;
        }
    }
    assert!(sender.initial_send_complete());
    sender.on_ack(&window_ack(&sender, 2, 121, 123, 3)?, at)?;
    assert_eq!(sender.poll_send(&left, &mut a, at, 8)?, 3);
    for seq in 121..=123 {
        assert_eq!(receive(&right, &mut b)?.sequence, seq);
    }
    // A later epoch can still describe the gap from before these writes.
    let tick = Duration::from_millis(10);
    assert_eq!(sender.poll_send(&left, &mut a, at + tick, 8)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 121);
    sender.on_ack(&window_ack(&sender, 3, 121, 123, 3)?, at + tick * 2)?;
    assert_eq!(sender.poll_send(&left, &mut a, at + tick * 3, 8)?, 0);
    // No further ACK. The probe cannot consume the next full repair pass.
    let due = at + feedback;
    assert_eq!(sender.poll_send(&left, &mut a, due, 8)?, 3);
    for seq in 121..=123 {
        assert_eq!(receive(&right, &mut b)?.sequence, seq);
    }
    assert_eq!(sender.status(), ObjectSendState::Sending);
    assert_eq!(sender.deadline, deadline);
    Ok(())
}

#[test]
fn trailing_progress_does_not_rearm_a_retried_leading_gap() -> Result<()> {
    for prefix in [72, 128] {
        let (left, right, mut a, mut b, mut sender, now) = initial_prefix(prefix)?;
        // 0 and 4..=65 arrived. Later ACKs add 66 and 67 outside the
        // window, without confirming a single write to the gap 1..=3.
        for (epoch, ms, missing, expected) in [
            (1, 0, 65, vec![1, 2, 3]),
            (2, 11, 65, vec![1, 2, 3]),
            (3, 22, 64, vec![1]),
            (4, 33, 63, vec![1, 2, 3]),
        ] {
            let t = now + Duration::from_millis(ms);
            let ack_time = now + Duration::from_millis(ms.saturating_sub(10));
            let ack = window_ack(&sender, epoch, 1, 3, missing)?;
            assert!(b.try_send(&right, &ack)?);
            sender.on_ack(&receive(&left, &mut a)?, ack_time)?;
            let mut repaired = Vec::new();
            for _ in 0..sender.poll_send(&left, &mut a, t, 8)? {
                let frame = receive(&right, &mut b)?;
                if frame.kind == NovoRudpTransportFrameKindV0::Repair {
                    repaired.push(frame.sequence);
                }
            }
            assert_eq!(repaired, expected, "prefix {prefix} epoch {epoch}");
        }
        assert_eq!(sender.acknowledged_best_v1(), 65);
        assert_eq!(sender.status(), ObjectSendState::Sending);
    }
    Ok(())
}

#[test]
fn partial_ack_of_a_retried_range_samples_the_remaining_gap() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(128)?;
    // The first two passes send all three missing frames. Only sequence 1
    // is then acknowledged. Frames 2 and 3 were in the same retry flight.
    for (epoch, start, expected) in [
        (1, 1, vec![1, 2, 3]),
        (2, 1, vec![1, 2, 3]),
        (3, 2, vec![2]),
        (4, 2, vec![2, 3]),
    ] {
        let due = now + Duration::from_millis((epoch - 1) * 11);
        let ack = window_ack(&sender, epoch, start, 3, 4 - start)?;
        assert!(b.try_send(&right, &ack)?);
        let at = if epoch == 1 {
            now
        } else {
            due - Duration::from_millis(10)
        };
        sender.on_ack(&receive(&left, &mut a)?, at)?;
        let mut sent = Vec::new();
        for _ in 0..sender.poll_send(&left, &mut a, due, 8)? {
            sent.push(receive(&right, &mut b)?.sequence);
        }
        assert_eq!(sent, expected, "epoch {epoch}");
    }
    Ok(())
}

#[test]
fn early_retry_does_not_consume_first_ordinary_tail_pass() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(8)?;
    sender.on_ack(&early_ack(&sender, 1, 8)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    // The early repair and its first retry are lost. No later ACK has
    // confirmed the initial tail, so its first pass must not be a probe.
    let retry = now + Duration::from_millis(10);
    while !sender.initial_send_complete() {
        let sent = sender.poll_send(&left, &mut a, retry, 8)?;
        assert!(sent > 0);
        for _ in 0..sent {
            receive(&right, &mut b)?;
        }
    }
    assert_eq!(sender.attempts, 1);
    let due = retry + Duration::from_millis(10);
    assert_eq!(sender.poll_send(&left, &mut a, due, 2)?, 2);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 8);
    Ok(())
}

#[test]
fn progressing_ack_does_not_resend_repairs_still_in_flight() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    sender.on_ack(&window_ack(&sender, 1, 0, 63, 64)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 8);
    for index in 0..8 {
        assert_eq!(receive(&right, &mut b)?.sequence, index);
    }
    // Only repair 0 is reflected in this newer authenticated snapshot. Repairs
    // 1..7 have been written already, but remain in flight at the snapshot time.
    sender.on_ack(&window_ack(&sender, 2, 1, 63, 63)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 8);
    Ok(())
}

#[test]
fn nonfinal_window_unconfirmed_tail_waits_without_delaying_proven_gap() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    // Snapshot taken when only 0..31 had arrived. 32..127 may all still be in
    // flight; the 64-fragment feedback window alone is not evidence of loss.
    sender.on_ack(&window_ack(&sender, 1, 32, 95, 96)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 0);
    // Now fragment 127 has arrived, proving the gap lies behind received data.
    sender.on_ack(&window_ack(&sender, 2, 32, 95, 95)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 32);
    Ok(())
}

#[test]
fn lost_repair_reopens_only_at_original_feedback_deadline() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    sender.on_ack(&window_ack(&sender, 1, 5, 12, 8)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 8);
    for index in 5..13 {
        assert_eq!(receive(&right, &mut b)?.sequence, index);
    }
    sender.on_ack(&window_ack(&sender, 2, 6, 12, 7)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 0);
    let later = now + Duration::from_millis(10);
    assert_eq!(sender.poll_send(&left, &mut a, later, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 6);
    Ok(())
}

#[test]
fn nonfinal_retry_pass_survives_progress_without_reopening_sent_prefix() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    sender.on_ack(&window_ack(&sender, 1, 32, 95, 96)?, now)?;
    let later = now + Duration::from_millis(10);
    assert_eq!(sender.poll_send(&left, &mut a, later, 8)?, 8);
    for index in 32..40 {
        assert_eq!(receive(&right, &mut b)?.sequence, index);
    }
    sender.on_ack(&window_ack(&sender, 2, 40, 103, 88)?, later)?;
    assert_eq!(sender.poll_send(&left, &mut a, later, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 40);
    assert_eq!(
        sender
            .repair
            .as_ref()
            .unwrap()
            .plan
            .window
            .missing_ranges
            .last()
            .unwrap()
            .end_inclusive,
        95
    );
    Ok(())
}

#[test]
fn changed_ack_keeps_partial_copy_progress() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    sender.config.packet_copies = 3;
    sender.on_ack(&window_ack(&sender, 1, 0, 63, 64)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 2)?, 2);
    for _ in 0..2 {
        assert_eq!(receive(&right, &mut b)?.sequence, 0);
    }
    sender.on_ack(&window_ack(&sender, 2, 0, 62, 63)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 2)?, 2);
    assert_eq!(receive(&right, &mut b)?.sequence, 0);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    Ok(())
}

#[test]
fn changed_ack_keeps_completion_of_same_blocked_cursor() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    let io = BlockedWriter {
        socket: left,
        blocked: true.into(),
    };
    sender.on_ack(&window_ack(&sender, 1, 0, 63, 64)?, now)?;
    assert_eq!(sender.poll_send_limited(&io, &mut a, now, 1, None)?, 0);
    let held = sender.pending.as_ref().unwrap().frame.clone();
    sender.on_ack(&window_ack(&sender, 2, 0, 62, 63)?, now)?;
    io.blocked
        .store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(sender.poll_send_limited(&io, &mut a, now, 1, None)?, 1);
    assert_eq!(receive(&right, &mut b)?, held);
    assert_eq!(sender.poll_send_limited(&io, &mut a, now, 1, None)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    Ok(())
}

#[test]
fn reduced_copy_target_cannot_stall_existing_partial_cursor() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_sent()?;
    sender.config.packet_copies = 3;
    sender.on_ack(&window_ack(&sender, 1, 0, 63, 64)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 2)?, 2);
    for _ in 0..2 {
        assert_eq!(receive(&right, &mut b)?.sequence, 0);
    }
    sender.config.packet_copies = 1;
    sender.on_ack(&window_ack(&sender, 2, 0, 62, 63)?, now)?;
    assert_eq!(sender.poll_send(&left, &mut a, now, 1)?, 1);
    assert_eq!(receive(&right, &mut b)?.sequence, 1);
    Ok(())
}

#[test]
fn proven_internal_gaps_progress_before_whole_initial_body_finishes() -> Result<()> {
    use crate::novorudp::fragments::{Reassembler, ReassemblyLimits};
    for quantum in [1, 8] {
        let (left, right, mut a, mut b) = link()?;
        let now = Instant::now();
        let body = Arc::new(OutgoingMessage::with_profile(
            [8; 32],
            vec![5; 128 * UDP_CHUNK_BYTES],
            200_000,
            FragmentProfile::NativeUdpV2,
        )?);
        let (config, pacing) = settings();
        let mut sender = NativeObjectSender::new(
            body.clone(),
            a.session_id(),
            11,
            config.clone(),
            pacing,
            now,
            Duration::from_secs(5),
        )?;
        let peer = b.remote_peer_id().to_owned();
        let mut receiver = Reassembler::with_profile(
            [8; 32],
            vec![peer.clone()],
            ReassemblyLimits {
                max_message_bytes: 200_000,
                messages: 1,
                bytes: 200_000,
                peer_messages: 1,
                peer_bytes: 200_000,
                ttl: Duration::from_secs(5),
            },
            FragmentProfile::NativeUdpV2,
        )?;
        assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 8);
        for _ in 0..8 {
            let frame = receive(&right, &mut b)?;
            if ![1, 3, 5].contains(&frame.sequence) {
                receiver.push(&peer, &frame.payload, now)?;
            }
        }
        let (total, missing, window) = receiver
            .window_snapshot(&peer, body.id(), &config)?
            .unwrap();
        let window = window.unwrap();
        let ack = NovoRudpAckFrame {
            header: NovoRudpFrameHeader {
                version: 1,
                kind: NovoRudpFrameKind::Ack,
                session_id: a.session_id(),
                epoch: 1,
                sequence: None,
                window_id: Some(window.window_id),
            },
            expected_total: total,
            receiver_done: false,
            missing_count: missing,
            current_window: Some(window.range),
            current_window_missing_ranges: window.missing_ranges,
        };
        assert!(b.try_send(&right, &encode_object_ack(body.id(), 11, &ack)?)?);
        sender.on_ack(&receive(&left, &mut a)?, now)?;
        let mut repaired = Vec::new();
        let mut initial = Vec::new();
        for _ in 0..8 / quantum {
            let count = sender.poll_send(&left, &mut a, now, quantum)?;
            assert_eq!(count, quantum);
            for _ in 0..count {
                let frame = receive(&right, &mut b)?;
                if frame.kind == NovoRudpTransportFrameKindV0::Repair {
                    repaired.push(frame.sequence);
                } else {
                    initial.push(frame.sequence);
                }
                receiver.push(&peer, &frame.payload, now)?;
            }
        }
        assert_eq!(
            repaired,
            vec![1, 3, 5],
            "confirmed gaps cannot wait for the other 120 initial frames"
        );
        assert_eq!(
            initial,
            vec![8, 9, 10, 11, 12],
            "repair cannot starve initial data"
        );
    }
    Ok(())
}

#[test]
fn bounded_udp_flight_reopens_on_fresh_ack_and_survives_silence() -> Result<()> {
    let (left, right, mut a, mut b, mut sender, now) = initial_prefix(0)?;
    sender.pace_initial_udp();
    for i in 0..8 {
        assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 8);
        for j in 0..8 {
            assert_eq!(receive(&right, &mut b)?.sequence, i * 8 + j);
        }
    }
    assert_eq!(sender.poll_send(&left, &mut a, now, 8)?, 0);
    let due = now + Duration::from_millis(10);
    assert_eq!(sender.poll_send(&left, &mut a, due, 8)?, 1);
    let probe = receive(&right, &mut b)?;
    assert_eq!(probe.kind, NovoRudpTransportFrameKindV0::Data);
    assert_eq!(probe.sequence, 64);
    let ack = window_ack(&sender, 1, 2, 65, 126)?;
    sender.on_ack(&ack, due)?;
    assert_eq!(sender.poll_send(&left, &mut a, due, 8)?, 3);
    for seq in 65..68 {
        assert_eq!(receive(&right, &mut b)?.sequence, seq);
    }
    sender.on_ack(&ack, due)?;
    assert_eq!(sender.poll_send(&left, &mut a, due, 8)?, 0);
    // 0,2,3,4 are present; the only confirmed gap is 1.
    sender.on_ack(&early_ack(&sender, 2, 5)?, due)?;
    assert_eq!(sender.poll_send(&left, &mut a, due, 8)?, 1);
    let repair = receive(&right, &mut b)?;
    assert_eq!(repair.kind, NovoRudpTransportFrameKindV0::Repair);
    assert_eq!(repair.sequence, 1);
    assert_eq!(sender.initial, 68);
    Ok(())
}
