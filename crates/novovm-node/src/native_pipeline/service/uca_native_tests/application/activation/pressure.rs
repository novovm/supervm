//! Real signed requests on the application UDP lane against isolated stores.
use super::*;
use crate::native_pipeline::service::client::PreparedApplicationInput;
use std::collections::{HashMap, HashSet, VecDeque};

const TARGET_PER_SEC: usize = 10_000;
const OFFER_TIME: Duration = Duration::from_secs(1);
const DELIVERY_DEADLINE: Duration = Duration::from_secs(6);
const RUN_TIME: Duration = Duration::from_secs(24);

struct Payload {
    first: usize,
    rows: usize,
    input: PreparedApplicationInput,
}

pub(super) fn run(
    runtime: &AoemExecFacade,
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
) -> Result<()> {
    let chunk = std::env::var("NOVOVM_UCA_LOAD_CHUNK_ROWS")
        .unwrap_or_else(|_| "16".into())
        .parse::<usize>()?;
    ensure!((1..=32).contains(&chunk), "load chunk limit");
    let keygen = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let paused_after_primer = std::env::var_os("NOVOVM_UCA_LOAD_PAUSE_AFTER_PRIMER").is_some();
    if paused_after_primer && chunk > 1 {
        reject_bad_batch_members(runtime, nodes, clients)?;
    }
    let valid_from = nodes[0].node.controller.context().height;
    let before = Instant::now();
    let mut hashes = HashSet::with_capacity(TARGET_PER_SEC);
    let mut pending = (0..clients.len())
        .map(|_| VecDeque::new())
        .collect::<Vec<_>>();
    let mut in_flight = (0..clients.len())
        .map(|_| HashMap::new())
        .collect::<Vec<_>>();
    for (ordinal, first) in (0..TARGET_PER_SEC).step_by(chunk).enumerate() {
        let device = ordinal % clients.len();
        let rows = chunk.min(TARGET_PER_SEC - first);
        let raws = (0..rows)
            .map(|_| {
                let opening = concurrent::Opening::new(
                    runtime,
                    &nodes[device],
                    &keygen.generate_keypair()?,
                    valid_from,
                    valid_from + 256,
                )?;
                let hash: [u8; 32] = Sha256::digest(&opening.raw).into();
                assert!(hashes.insert(hash));
                Ok(opening.raw)
            })
            .collect::<Result<Vec<_>>>()?;
        let input = clients[device].prepare_uca_registrations(raws)?;
        pending[device].push_back(Payload { first, rows, input });
        if !paused_after_primer && first % 64 == 0 {
            tick(nodes)?;
        }
    }
    println!("uca_load_inputs signed={} preparation_ms={} target_per_second={} rows_per_udp_object={chunk}", hashes.len(),before.elapsed().as_millis(),TARGET_PER_SEC);

    // Resolve the four authenticated sessions before measuring admission.
    for client in clients.iter_mut() {
        ensure!(
            matches!(query(nodes, client, Query::Status)?, Answer::Status(_)),
            "load client unavailable"
        );
    }
    // Drive both transport shapes into the same fresh height after preparing
    // inputs. Key generation during an open round can expire its proposal timer.
    if !paused_after_primer {
        reject_bad_batch_members(runtime, nodes, clients)?;
    }
    let intake_before = nodes
        .iter()
        .map(rpc::RpcLifecycle::registration_load_counts)
        .collect::<Vec<_>>();
    let birth = nodes[0].node.controller.context().height;

    let started = Instant::now();
    let started_wall_ms = wall_ms()?;
    let start_rounds = nodes
        .iter()
        .map(|n| n.node.controller.round())
        .collect::<Vec<_>>();
    for node in nodes.iter_mut() {
        node.start_registration_load_trace(started);
    }
    let mut first_delivered = None;
    let mut sent = 0;
    let mut sent_in_window = 0;
    let mut delivered = 0;
    let mut delivered_in_window = 0;
    let mut expired = 0;
    let mut published = Vec::new();
    let mut previous = birth - 1;
    while started.elapsed() < RUN_TIME {
        tick(nodes)?;
        let now = Instant::now();
        let elapsed = now.duration_since(started);
        let latest = nodes
            .iter()
            .map(|n| n.node.controller.parent().height)
            .min()
            .context("no validators")?;
        if latest > previous {
            published.push((latest, elapsed));
            previous = latest;
        }
        for (i, c) in clients.iter_mut().enumerate() {
            for completion in c.poll(wall_ms()?, now, 64)?.completed {
                if let Some(rows) = in_flight[i].remove(&completion.body.id()) {
                    if completion.state == ObjectSendState::Delivered {
                        delivered += rows;
                        first_delivered.get_or_insert(elapsed.as_micros());
                        if elapsed < OFFER_TIME {
                            delivered_in_window += rows;
                        }
                    } else {
                        expired += rows;
                    }
                }
            }
            if elapsed >= DELIVERY_DEADLINE {
                continue;
            }
            while let Some(next) = pending[i].front() {
                if (elapsed.as_nanos() * TARGET_PER_SEC as u128 / 1_000_000_000)
                    < next.first as u128
                {
                    break;
                }
                if !c.try_send(&next.input, now)? {
                    break;
                }
                in_flight[i].insert(next.input.id(), next.rows);
                sent += next.rows;
                if elapsed < OFFER_TIME {
                    sent_in_window += next.rows;
                }
                pending[i].pop_front();
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let trace = nodes
        .iter()
        .map(rpc::RpcLifecycle::registration_load_milestones)
        .collect::<Vec<_>>();
    println!("uca_load_first_trace start_height={birth} start_wall_ms={started_wall_ms} paused_after_primer={paused_after_primer} entry_rounds={start_rounds:?} first_transport_us={first_delivered:?} milestones_accept_precheck_submit_precheck_ready_proposal_us_height_round={trace:?}");
    if let Some(target) = std::env::var_os("NOVOVM_UCA_LOAD_CRITICAL_OUTPUT") {
        let report = serde_json::to_vec(&crate::native_pipeline::profile::report_snapshot())?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)?;
        std::io::Write::write_all(&mut file, &report)?;
    }
    let final_head = nodes
        .iter()
        .map(|n| n.node.controller.parent().height)
        .min()
        .context("no validators")?;
    assert_eq!(final_head, previous);
    let positions = origin::archived_positions(nodes, birth, final_head)?;
    assert!(positions.keys().all(|h| hashes.contains(h)));
    let counts = nodes
        .iter()
        .zip(intake_before)
        .map(|(node, old)| {
            let current = node.registration_load_counts();
            [current[0] - old[0], current[1] - old[1]]
        })
        .collect::<Vec<_>>();
    let max_group_rows: Vec<_> = nodes
        .iter()
        .map(rpc::RpcLifecycle::registration_load_max_group_rows)
        .collect();
    let first = published.first().map(|(_, elapsed)| elapsed.as_millis());
    let last = published.last().map(|(_, elapsed)| elapsed.as_millis());
    let first_window_end = published
        .iter()
        .filter(|(_, time)| *time < OFFER_TIME)
        .map(|(height, _)| *height)
        .max()
        .unwrap_or(birth - 1);
    let first_window_finalized = positions
        .values()
        .filter(|p| p.height <= first_window_end)
        .count();
    println!("uca_load_result offered={} offered_ms={} send_enqueued_first_second={sent_in_window} delivered_first_second={delivered_in_window} finalized_first_second={first_window_finalized} send_enqueued={sent} delivered={delivered} expired={expired} still_in_flight={} finalized={} first_finalized_ms={first:?} last_finalized_ms={last:?} elapsed_s={:.3} finalized_per_elapsed_s={:.3} height_range={birth}..{final_head} intake_and_queue_full_by_node={counts:?}",
        TARGET_PER_SEC, OFFER_TIME.as_millis(), in_flight.iter().map(|m|m.values().sum::<usize>()).sum::<usize>(), positions.len(),
        started.elapsed().as_secs_f64(), positions.len() as f64 / started.elapsed().as_secs_f64());
    println!("uca_load_max_verification_group_rows_by_node={max_group_rows:?}");
    ensure!(
        !positions.is_empty(),
        "no finalized registrations under offered load"
    );
    Ok(())
}

fn reject_bad_batch_members(
    runtime: &AoemExecFacade,
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
) -> Result<()> {
    let height = nodes[0].node.controller.context().height;
    let keys = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let row = || -> Result<Vec<u8>> {
        Ok(concurrent::Opening::new(
            runtime,
            &nodes[0],
            &keys.generate_keypair()?,
            height,
            height + 16,
        )?
        .raw)
    };
    let mut invalid = row()?;
    *invalid.last_mut().context("empty signed registration")? ^= 1;
    let valid = row()?;
    let hashes: [[u8; 32]; 2] = [&invalid, &valid].map(|raw| Sha256::digest(raw).into());
    let packet = clients[0].prepare_uca_registrations(vec![invalid, valid])?;
    send_input(nodes, &mut clients[0], &packet)?;
    let deadline = Instant::now() + TIMEOUT;
    let [mut bad, mut good] = [false; 2];
    use novovm_protocol::native_query::RegistrationStatusV1 as Status;
    while !bad || !good {
        ensure!(
            Instant::now() < deadline,
            "registration batch fallback deadline"
        );
        for (i, request_hash) in hashes.into_iter().enumerate() {
            match query(
                nodes,
                &mut clients[0],
                Query::UcaRegistration { request_hash },
            )? {
                Answer::UcaRegistration(Status::RetryVerification) if i == 0 => bad = true,
                Answer::UcaRegistration(Status::Finalized {
                    height: observed, ..
                }) if i == 1 => {
                    assert_eq!(observed, height);
                    good = true;
                }
                Answer::UcaRegistration(
                    Status::Received | Status::Verified | Status::NotRecent,
                ) => (),
                other => anyhow::bail!("invalid fallback result for row {i}: {other:?}"),
            }
        }
    }
    println!(
        "uca_load_batch_fallback invalid_signature=RetryVerification honest_neighbor=Finalized"
    );
    Ok(())
}
