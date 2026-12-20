//! Original native_execution_tick processes, without any HTTP listener or observation.
//! All reads and signed APFL submissions reuse authenticated native sessions.
#[path = "native_product_aab.rs"]
mod aab;
#[path = "native_product_recovery.rs"]
mod recovery;
#[path = "native_product_uca_recovery.rs"]
mod uca_recovery;
use super::*;
use novovm_protocol::native_query::{AccountId, Answer, Balance, Query, ReceiptState, Status};

pub(super) fn query(client: &mut NativeApplicationClient, selector: Query) -> Result<Answer> {
    query_until(
        client,
        selector,
        Instant::now() + Duration::from_secs(5),
        || Ok(()),
    )
}

#[derive(Debug)]
pub(crate) struct QueryTimeout(Query);

impl std::fmt::Display for QueryTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "native query timeout: {:?}", self.0)
    }
}

impl std::error::Error for QueryTimeout {}

fn query_until(
    client: &mut NativeApplicationClient,
    selector: Query,
    deadline: Instant,
    mut alive: impl FnMut() -> Result<()>,
) -> Result<Answer> {
    let request = client.prepare_query(selector.clone())?;
    let started = Instant::now();
    let mut sent = false;
    let mut poll_max_us = 0u128;
    let mut session_seen = client.has_native_session_for_test();
    let mut link_counts = [0usize; 6];
    // Bounded diagnostic counters only; no delivery outcome changes retries.
    let mut completions = [0u64; 5];
    loop {
        alive()?;
        let now = Instant::now();
        if now >= deadline {
            client.abandon_query(&request)?;
            return Err(anyhow::Error::new(QueryTimeout(selector)).context(format!(
                "query transport: elapsed_ms={} sent={sent} session_seen={session_seen} poll_max_us={poll_max_us} link[session_changes,rejected,backpressured,handshake_send_failures,receive_errors,send_failures]={link_counts:?} completions[sending,delivered,expired,session_replaced,cancelled]={completions:?}",
                started.elapsed().as_millis(),
            )));
        }
        let poll_started = Instant::now();
        let report = client.poll(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
            now,
            64,
        )?;
        poll_max_us = poll_max_us.max(poll_started.elapsed().as_micros());
        session_seen |= client.has_native_session_for_test();
        for (total, current) in link_counts.iter_mut().zip([
            report.session_changes.len(),
            report.rejected,
            report.backpressured,
            report.handshake_send_failures,
            report.receive_errors,
            report.send_failures,
        ]) {
            *total = total.saturating_add(current);
        }
        for completion in report.completed {
            let index = match completion.state {
                ObjectSendState::Sending => 0,
                ObjectSendState::Delivered => 1,
                ObjectSendState::Expired => 2,
                ObjectSendState::SessionReplaced => 3,
                ObjectSendState::Cancelled => 4,
            };
            completions[index] += 1;
        }
        if !sent {
            sent = client.try_send_query(&request, now)?;
        }
        if let Some(reply) = client.poll_query_response(&request, now)? {
            // Service the original DONE queue, not a business acknowledgement.
            let _ = client.poll(
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
                Instant::now(),
                64,
            )?;
            return Ok(reply.answer);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn status(client: &mut NativeApplicationClient) -> Result<Status> {
    checked_status(query(client, Query::Status)?)
}

fn checked_status(answer: Answer) -> Result<Status> {
    let Answer::Status(value) = answer else {
        anyhow::bail!("native status missing");
    };
    ensure!(!value.projection_failed, "native archive projection failed");
    Ok(value)
}

// Only test readiness/recovery tolerates an unanswered request. Ordinary
// receipt/asset queries remain strict. All peers share the caller's deadline.
fn retry_status_until<T>(
    deadline: Instant,
    mut now: impl FnMut() -> Instant,
    mut attempt: impl FnMut(Instant) -> Result<T>,
) -> Result<T> {
    loop {
        let started = now();
        ensure!(
            started < deadline,
            "native status readiness deadline exhausted"
        );
        match attempt(deadline.min(started + Duration::from_secs(5))) {
            Err(error) if error.is::<QueryTimeout>() => {
                if now() >= deadline {
                    return Err(error.context("native status readiness deadline exhausted"));
                }
            }
            result => return result,
        }
    }
}

pub(super) fn recovery_status(
    nodes: &mut ProductNodes,
    client: &mut NativeApplicationClient,
    deadline: Instant,
) -> Result<Status> {
    retry_status_until(deadline, Instant::now, |attempt_deadline| {
        checked_status(query_until(
            client,
            Query::Status,
            attempt_deadline,
            || nodes.alive(),
        )?)
    })
}

#[test]
fn native_status_readiness_retries_only_typed_timeouts_with_shared_deadline() -> Result<()> {
    let start = Instant::now();
    let clock = std::cell::Cell::new(start);
    let deadline = start + Duration::from_secs(7);
    let mut attempts = 0;
    let value = retry_status_until(
        deadline,
        || clock.get(),
        |until| {
            attempts += 1;
            if attempts == 1 {
                assert_eq!(until, start + Duration::from_secs(5));
                clock.set(until);
                Err(anyhow::Error::new(QueryTimeout(Query::Status))
                    .context("first startup request"))
            } else {
                assert_eq!(until, deadline); // Remaining two seconds, not a fresh five.
                Ok(42)
            }
        },
    )?;
    assert_eq!((value, attempts), (42, 2));
    Ok(())
}

#[test]
fn native_status_readiness_deadline_does_not_restart_for_another_peer() {
    let start = Instant::now();
    let clock = std::cell::Cell::new(start);
    let deadline = start + Duration::from_secs(7);
    let mut attempts = 0;
    let result: Result<()> = retry_status_until(
        deadline,
        || clock.get(),
        |until| {
            attempts += 1;
            clock.set(until);
            Err(QueryTimeout(Query::Status).into())
        },
    );
    assert!(result.unwrap_err().is::<QueryTimeout>());
    assert_eq!(attempts, 2);
    let result: Result<()> = retry_status_until(
        deadline,
        || clock.get(),
        |_| panic!("expired shared deadline must not query another peer"),
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("deadline exhausted"));
}

#[test]
fn native_status_readiness_successful_peer_does_not_refresh_remaining_budget() -> Result<()> {
    let start = Instant::now();
    let clock = std::cell::Cell::new(start);
    let deadline = start + Duration::from_secs(90);
    let mut first_attempts = 0;
    retry_status_until(
        deadline,
        || clock.get(),
        |until| {
            first_attempts += 1;
            if first_attempts == 1 {
                assert_eq!(until, start + Duration::from_secs(5));
                clock.set(until);
                Err(QueryTimeout(Query::Status).into())
            } else {
                assert_eq!(until, start + Duration::from_secs(10));
                clock.set(start + Duration::from_secs(6));
                Ok(())
            }
        },
    )?;
    assert_eq!(first_attempts, 2);

    // Another peer has only the original remaining 84 seconds, even though
    // the previous peer eventually became ready. Its last attempt gets four
    // seconds, not a refreshed five-second or ninety-second timeout.
    let mut attempts = Vec::new();
    let result: Result<()> = retry_status_until(
        deadline,
        || clock.get(),
        |until| {
            attempts.push(until);
            clock.set(until);
            Err(QueryTimeout(Query::Status).into())
        },
    );
    assert!(result.unwrap_err().is::<QueryTimeout>());
    assert_eq!(attempts.len(), 17);
    assert_eq!(attempts[0], start + Duration::from_secs(11));
    assert_eq!(attempts[15], start + Duration::from_secs(86));
    assert_eq!(attempts[16], deadline);
    let result: Result<()> = retry_status_until(
        deadline,
        || clock.get(),
        |_| panic!("the next peer cannot renew the exhausted recovery budget"),
    );
    assert!(result.is_err());
    Ok(())
}

#[test]
fn native_status_readiness_rejected_and_wrong_answers_are_not_retried() {
    use novovm_protocol::native_query::QueryError;
    for answer in [
        Answer::Error(QueryError::Busy),
        Answer::Error(QueryError::Unavailable),
        Answer::NovBalance(None),
    ] {
        let mut attempts = 0;
        let result = retry_status_until(
            Instant::now() + Duration::from_secs(90),
            Instant::now,
            |_| {
                attempts += 1;
                checked_status(answer.clone())
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "native status missing");
        assert_eq!(attempts, 1);
    }
}

#[test]
fn native_status_readiness_fatal_errors_are_not_retried() {
    for message in [
        "child exited",
        "malformed response",
        "native archive projection failed",
        "native query timeout: Status",
        "transport failure",
    ] {
        let mut attempts = 0;
        let result: Result<()> = retry_status_until(
            Instant::now() + Duration::from_secs(90),
            Instant::now,
            |_| {
                attempts += 1;
                anyhow::bail!("{message}")
            },
        );
        assert_eq!(result.unwrap_err().to_string(), message);
        assert_eq!(attempts, 1); // Text matching must not make arbitrary errors retryable.
    }
}

fn ready(nodes: &mut ProductNodes, clients: &mut [NativeApplicationClient]) -> Result<Vec<Status>> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        nodes.alive()?;
        let values = clients
            .iter_mut()
            .map(|client| recovery_status(nodes, client, deadline))
            .collect::<Result<Vec<_>>>()?;
        if values
            .iter()
            .all(|s| !s.recovering && s.indexed_height == s.height)
        {
            return Ok(values);
        }
        ensure!(
            Instant::now() < deadline,
            "native recovery timeout: {values:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn receipts(
    nodes: &mut ProductNodes,
    clients: &mut [NativeApplicationClient],
    hashes: &[[u8; 32]],
) -> Result<Vec<ReceiptState>> {
    receipts_until(
        nodes,
        clients,
        hashes,
        Instant::now() + Duration::from_secs(90),
    )
}

// A restarted child's readiness and receipt observation share ONE caller budget.
// Only readiness retries typed timeouts; asset/receipt failures remain strict.
fn receipts_until(
    nodes: &mut ProductNodes,
    clients: &mut [NativeApplicationClient],
    hashes: &[[u8; 32]],
    deadline: Instant,
) -> Result<Vec<ReceiptState>> {
    let batched = hashes.len() > novovm_protocol::native_query::MAX_RECEIPTS;
    loop {
        nodes.alive()?;
        let mut all = Vec::new();
        for (client_index, client) in clients.iter_mut().enumerate() {
            let mut rows = Vec::new();
            if batched {
                // The original typed batch query preserves every selector's
                // position, including unfinished rows. It does not restart
                // the shared observation deadline between chunks or peers.
                for (chunk_index, chunk) in hashes
                    .chunks(novovm_protocol::native_query::MAX_RECEIPTS)
                    .enumerate()
                {
                    let Answer::Receipts { states, .. } = query_until(
                        client,
                        Query::Receipts {
                            hashes: chunk.to_vec().try_into().map_err(anyhow::Error::msg)?,
                        },
                        deadline.min(Instant::now() + Duration::from_secs(5)),
                        || nodes.alive(),
                    )
                    .with_context(|| {
                        format!(
                            "receipt observation: client={client_index} chunk_offset={} chunk_rows={} total_rows={} shared_deadline_remaining_ms={}",
                            chunk_index * novovm_protocol::native_query::MAX_RECEIPTS,
                            chunk.len(),
                            hashes.len(),
                            deadline.saturating_duration_since(Instant::now()).as_millis(),
                        )
                    })?
                    else {
                        anyhow::bail!("native batch receipt missing");
                    };
                    ensure!(states.len() == chunk.len(), "native batch receipt count");
                    rows.extend_from_slice(states.as_slice());
                }
            } else {
                for (row, hash) in hashes.iter().enumerate() {
                    if let Answer::Receipt {
                        state: state @ ReceiptState::Finalized { .. },
                        ..
                    } = query_until(
                        client,
                        Query::Receipt { hash: *hash },
                        deadline.min(Instant::now() + Duration::from_secs(5)),
                        || nodes.alive(),
                    )
                    .with_context(|| {
                        format!(
                            "receipt observation: client={client_index} row={row} total_rows={} shared_deadline_remaining_ms={}",
                            hashes.len(),
                            deadline.saturating_duration_since(Instant::now()).as_millis(),
                        )
                    })? {
                        rows.push(state);
                    }
                }
            }
            all.push(rows);
        }
        if all.iter().all(|rows| {
            rows.len() == hashes.len()
                && rows
                    .iter()
                    .all(|state| matches!(state, ReceiptState::Finalized { .. }))
        }) {
            ensure!(
                all.iter().all(|rows| rows == &all[0]),
                "four native receipts differ: {all:?}"
            );
            if batched {
                // Large recovery checks every row through v2 above; only the
                // first and last selectors are independently compared with v1.
                for (client, rows) in clients.iter_mut().zip(&all) {
                    for index in [0, hashes.len() - 1] {
                        let Answer::Receipt { state, .. } = query_until(
                            client,
                            Query::Receipt {
                                hash: hashes[index],
                            },
                            deadline.min(Instant::now() + Duration::from_secs(5)),
                            || nodes.alive(),
                        )?
                        else {
                            anyhow::bail!("native single receipt missing");
                        };
                        ensure!(state == rows[index], "native v1/v2 receipt sample differs");
                    }
                }
            }
            // Maximum-size v2 response crosses real object fragments. Ordered
            // duplicates and an unknown hash must agree with the full ordered
            // projection, including failed business receipts and cold reopen.
            let selectors: Vec<_> = (0..127)
                .map(|i| hashes[hashes.len() - 1 - i % hashes.len()])
                .chain(std::iter::once([0xa7; 32]))
                .collect();
            let expected: Vec<_> = (0..127)
                .map(|i| all[0][hashes.len() - 1 - i % hashes.len()])
                .chain(std::iter::once(ReceiptState::NotRecent))
                .collect();
            for client in clients.iter_mut() {
                let Answer::Receipts { states, .. } = query_until(
                    client,
                    Query::Receipts {
                        hashes: selectors.clone().try_into().map_err(anyhow::Error::msg)?,
                    },
                    deadline.min(Instant::now() + Duration::from_secs(5)),
                    || nodes.alive(),
                )?
                else {
                    anyhow::bail!("native batch receipt missing");
                };
                ensure!(
                    states.as_slice() == expected.as_slice(),
                    "native batch projection differs from ordered receipts"
                );
            }
            return Ok(all.remove(0));
        }
        ensure!(
            Instant::now() < deadline,
            "native final receipt timeout: {all:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn balances(
    clients: &mut [NativeApplicationClient],
    done: &[ReceiptState],
    moved: [u128; 2],
) -> Result<Vec<Balance>> {
    let fee = |parity: usize| -> Result<u128> {
        done.iter()
            .skip(parity)
            .step_by(2)
            .try_fold(0u128, |sum, r| {
                let ReceiptState::Finalized { charged_fee, .. } = r else {
                    anyhow::bail!("nonfinal fee");
                };
                sum.checked_add(*charged_fee)
                    .context("fixture fee overflow")
            })
    };
    let expected = [
        1_000_000 - moved[0] - fee(0)?,
        moved[0] + moved[1],
        1_000_000 - moved[1] - fee(1)?,
    ];
    let mut snapshots = Vec::new();
    for client in clients {
        let mut values = Vec::new();
        for (seed, amount) in [1, 2, 3].into_iter().zip(expected) {
            let bytes = account(seed).as_bytes().to_vec();
            let account = match bytes.len() {
                20 => AccountId::Bytes20(bytes.try_into().unwrap()),
                32 => AccountId::Bytes32(bytes.try_into().unwrap()),
                _ => anyhow::bail!("fixture account width"),
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            let value = loop {
                if let Answer::NovBalance(Some(value)) =
                    query(client, Query::NovBalance { account })?
                {
                    break value;
                }
                ensure!(Instant::now() < deadline, "native balance timeout");
                std::thread::sleep(Duration::from_millis(2));
            };
            ensure!(
                value.amount == amount,
                "native economics differ: {value:?} expected={amount}"
            );
            values.push(value);
        }
        snapshots.push(values);
    }
    ensure!(
        snapshots.iter().all(|s| s == &snapshots[0]),
        "native balance roots differ"
    );
    Ok(snapshots.remove(0))
}

fn hashes(raw: &[Vec<u8>]) -> Result<Vec<[u8; 32]>> {
    raw.iter()
        .map(|bytes| Ok(authenticate_transfer_v3(bytes, CHAIN, 1024)?.tx_hash()))
        .collect()
}

#[cfg(feature = "consensus-qualification")]
#[test]
#[ignore = "actual delayed original node, real AOEM and NovoRUDP; run alone"]
fn native_only_status_readiness_survives_first_query_timeout() -> Result<()> {
    let binary = PathBuf::from(
        std::env::var_os("NOVOVM_RESIDENT_NODE_BINARY").context("explicit binary required")?,
    )
    .canonicalize()?;
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/native-product-rpc")
        .join(format!(
            "native-readiness-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    fs::create_dir_all(&directory)?;
    let directory = directory.canonicalize()?;
    let (mut nodes, set, keys) = {
        use crate::native_pipeline::service::config::{
            identity_only_protocol, signed_identity_material,
        };
        // Readiness needs an authenticated H0, but no asset issuance.
        let chain_id = 7_875_411_804;
        let keys = prepare_process_identities(chain_id)?;
        let mut domain = GenesisConfig {
            chain_id,
            validator_epoch: 1,
            protocol_commitment: identity_only_protocol(),
            genesis_config_commitment: [0; 32],
            timestamp_unix_ms: 1_900_000_000_000,
            validators: keys
                .signers
                .iter()
                .zip(&keys.transports)
                .map(|(signer, transport)| GenesisValidator {
                    public_key: signer.public_key().to_vec(),
                    transport_public_key: transport.public_key().to_vec(),
                    weight: 1,
                })
                .collect(),
            allocations: vec![],
            policy: policy(),
        };
        let runtime = AoemExecFacade::open(&library()?, AoemExecOpenOptions::default())?;
        let owner = runtime
            .mldsa_runtime_v1(novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65)?
            .generate_keypair()?;
        let (_, material) = signed_identity_material(&runtime, &domain, &owner)?;
        domain.genesis_config_commitment = material.expected_signing_domain;
        let (nodes, set) = setup_processes(&directory, binary, domain, 2, &keys, Some(material))?;
        (nodes, set, keys)
    };
    let mut config: Value = serde_json::from_slice(&fs::read(&nodes.configs[0])?)?;
    config["rpc_addr"] = Value::Null;
    config["profile"] = json!(crate::native_pipeline::service::config::ORIGINAL_PROFILE);
    config["native_client_limit"] = json!(2);
    fs::write(&nodes.configs[0], serde_json::to_vec_pretty(&config)?)?;
    let mut client = connect_fixture(
        &serde_json::from_value(config)?,
        set,
        keys.client_transport.clone(),
        keys.transports[0].public_key(),
        "127.0.0.1:0".parse()?,
    )?;
    let started = Instant::now();
    let mut attempts = 0;
    let observed = retry_status_until(started + Duration::from_secs(90), Instant::now, |until| {
        attempts += 1;
        if attempts == 2 {
            // No server existed for the first real five-second request.
            // Reuse the same client/session and its original cancellation API.
            nodes.start(0, "create")?;
        }
        checked_status(query_until(&mut client, Query::Status, until, || {
            nodes.alive()
        })?)
    })?;
    ensure!(
        attempts >= 2 && started.elapsed() >= Duration::from_secs(5),
        "fixture did not exercise the first unanswered request"
    );
    ensure!(
        observed.height == 0 && !observed.recovering,
        "unexpected initial head"
    );
    nodes.stop_all()?;
    eprintln!(
        "native readiness delayed-start passed: attempts={attempts} elapsed_ms={} artifacts={}",
        started.elapsed().as_millis(),
        directory.display()
    );
    Ok(())
}

#[test]
#[ignore = "two then four actual nodes, real AOEM, no HTTP; run alone"]
fn native_only_minority_and_pending_signature_conflict_recover() -> Result<()> {
    let binary = PathBuf::from(
        std::env::var_os("NOVOVM_RESIDENT_NODE_BINARY").context("explicit binary required")?,
    )
    .canonicalize()?;
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/native-product-rpc")
        .join(format!(
            "native-minority-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    fs::create_dir_all(&directory)?;
    let directory = directory.canonicalize()?;
    eprintln!("native minority artifacts={}", directory.display());
    let (mut nodes, set) = setup_with_genesis(&directory, binary, genesis()?, 2)?;
    for path in &nodes.configs {
        let mut config: Value = serde_json::from_slice(&fs::read(path)?)?;
        config["rpc_addr"] = Value::Null;
        config["profile"] = json!(crate::native_pipeline::service::config::ORIGINAL_PROFILE);
        config["native_client_limit"] = json!(2);
        fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    }
    let proposer = (0..4)
        .find(|i| {
            Validator::new(validator_key(*i).public_key(), 1)
                .unwrap()
                .id()
                == set.leader(1, 0).unwrap()
        })
        .unwrap();
    let ingress = (proposer + 1) % 4;
    let online = [proposer, ingress];
    for i in online {
        nodes.start(i, "create")?;
    }
    let mut clients = online
        .into_iter()
        .map(|i| connect(&nodes, i, set.clone()))
        .collect::<Result<Vec<_>>>()?;
    ready(&mut nodes, &mut clients)?;
    let raw = vec![signed(1, 0, 100)?, signed(3, 0, 50)?];
    let ids = hashes(&raw)?;
    send(&mut clients[1], &raw)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let minority = loop {
        nodes.alive()?;
        let observations = clients.iter_mut().map(status).collect::<Result<Vec<_>>>()?;
        ensure!(
            observations.iter().all(|s| s.height == 0),
            "2/4 published a head"
        );
        if observations.iter().all(|s| s.apfl_rows >= 2) {
            break observations;
        }
        ensure!(
            Instant::now() < deadline,
            "minority execution timeout: {observations:?}"
        );
    };
    ensure!(
        matches!(
            query(&mut clients[1], Query::Receipt { hash: ids[0] })?,
            Answer::Receipt {
                state: ReceiptState::Received,
                ..
            }
        ),
        "transport/execution fabricated final receipt"
    );
    let mut bad = raw[0].clone();
    *bad.last_mut().unwrap() ^= 1;
    let conflict = signed(1, 0, 101)?;
    let conflict_id = hashes(std::slice::from_ref(&conflict))?[0];
    send(&mut clients[1], &[bad, conflict])?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = status(&mut clients[1])?;
        ensure!(
            value.height == 0,
            "minority published while rejecting input"
        );
        if value.rejected_inputs >= 2 {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "signature/nonce conflict not rejected"
        );
    }
    ensure!(
        matches!(
            query(&mut clients[1], Query::Receipt { hash: conflict_id })?,
            Answer::Receipt {
                state: ReceiptState::NotRecent,
                ..
            }
        ),
        "conflict entered pending"
    );
    send(&mut clients[1], &raw)?;
    // Extend the SAME sessions; do not reset signers or fabricate missing votes.
    for i in 0..4 {
        if !online.contains(&i) {
            nodes.start(i, "create")?;
            clients.push(connect(&nodes, i, set.clone())?);
        }
    }
    ready(&mut nodes, &mut clients)?;
    let done = receipts(&mut nodes, &mut clients, &ids)?;
    ensure!(
        done.iter()
            .all(|r| matches!(r, ReceiptState::Finalized { success: true, .. })),
        "recovered minority result differs"
    );
    let balances = balances(&mut clients, &done, [100, 50])?;
    fs::write(
        directory.join("report.json"),
        serde_json::to_vec_pretty(&json!({
            "source":"original_native_execution_tick",
            "transport":"native_novorudp_apfl","http_listeners":0,"minority":minority,
            "pending_signature_rechecked":true,"nonce_conflict_rejected":true,
            "real_processes":4,"real_machines":1,"receipts":done,"balances":balances,
            "throughput_acceptance":false
        }))?,
    )?;
    nodes.stop_all()?;
    Ok(())
}

#[test]
#[ignore = "four actual original nodes, real AOEM; native-only; run alone"]
fn native_only_genesis_transactions_queries_and_cold_recovery() -> Result<()> {
    let binary = PathBuf::from(
        std::env::var_os("NOVOVM_RESIDENT_NODE_BINARY").context("explicit binary required")?,
    )
    .canonicalize()?;
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/native-product-rpc")
        .join(format!(
            "native-only-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
    fs::create_dir_all(&directory)?;
    let directory = directory.canonicalize()?;
    eprintln!("native-only artifacts={}", directory.display());
    let (mut nodes, set) = setup_with_genesis(&directory, binary, genesis()?, 2)?;
    let ingress = (0..4)
        .find(|i| {
            Validator::new(validator_key(*i).public_key(), 1)
                .unwrap()
                .id()
                != set.leader(1, 0).unwrap()
        })
        .unwrap();
    for path in &nodes.configs {
        let mut config: Value = serde_json::from_slice(&fs::read(path)?)?;
        config["rpc_addr"] = Value::Null;
        config["profile"] = json!(crate::native_pipeline::service::config::ORIGINAL_PROFILE);
        config["native_client_limit"] = json!(2);
        fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    }
    for i in 0..4 {
        nodes.start_with_progress(i, "create", (i == 0).then_some(100))?;
    }
    let mut clients = (0..4)
        .map(|i| connect(&nodes, i, set.clone()))
        .collect::<Result<Vec<_>>>()?;
    let old_query = clients[0].prepare_query(Query::Status)?;
    ensure!(
        clients[0].prepare_query(Query::Status).is_err(),
        "query budget bypass"
    );
    ensure!(
        clients[1]
            .try_send_query(&old_query, Instant::now())
            .is_err(),
        "foreign query owner accepted"
    );
    clients[0].abandon_query(&old_query)?;
    ensure!(
        clients[0]
            .try_send_query(&old_query, Instant::now())
            .is_err(),
        "abandoned query accepted"
    );
    let initial = ready(&mut nodes, &mut clients)?;
    ensure!(initial.iter().all(|s| s.height == 0), "not fresh genesis");
    let progress = nodes.directory.join("create-0.progress.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut first_tick = None;
    loop {
        if let Ok(Some(report)) =
            fs::read(&progress).map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        {
            let tick = report["ticks"]
                .as_u64()
                .context("progress ticks must be numeric")?;
            ensure!(
                report["entry"] == "original_native_execution_tick"
                    && report["archive_work"]["reads_started"].is_u64()
                    && report["archive_work"]["verified_material_reused"].is_u64()
                    && report["archive_work"]["scope"].is_string(),
                "progress report JSON contract differs"
            );
            if first_tick.is_some_and(|first| tick > first) {
                break;
            }
            first_tick.get_or_insert(tick);
        }
        nodes.alive()?;
        ensure!(
            Instant::now() < deadline,
            "original progress file did not advance"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    ensure!(
        status(&mut clients[0])?.height == 0,
        "authenticated Status unavailable during reports"
    );
    balances(&mut clients, &[], [0, 0])?;
    ensure!(
        matches!(
            query(&mut clients[0], Query::Receipt { hash: [99; 32] })?,
            Answer::Receipt {
                state: ReceiptState::NotRecent,
                indexed_height: 0
            }
        ),
        "unknown receipt must not imply execution or proven absence"
    );
    // Configuration disables HTTP even if a comparison binary was supplied.
    for endpoint in &nodes.endpoints {
        let address: std::net::SocketAddr = endpoint
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .parse()?;
        ensure!(
            std::net::TcpStream::connect_timeout(&address, Duration::from_millis(50)).is_err(),
            "HTTP listener unexpectedly active"
        );
    }
    let mut bad = signed(1, 0, 100)?;
    *bad.last_mut().unwrap() ^= 1;
    send(&mut clients[ingress], &[bad])?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while status(&mut clients[ingress])?.rejected_inputs == 0 {
        ensure!(Instant::now() < deadline, "bad signature not rejected");
    }
    let mut all_hashes = Vec::new();
    let mut done = Vec::new();
    for raw in [
        vec![signed(1, 0, 100)?, signed(3, 0, 50)?],
        vec![signed(1, 1, 1_000_001)?, signed(3, 1, 25)?],
        vec![signed(1, 2, 50)?, signed(3, 2, 25)?],
    ] {
        send(&mut clients[ingress], &raw)?;
        let batch = hashes(&raw)?;
        done.extend(receipts(&mut nodes, &mut clients, &batch)?);
        all_hashes.extend(batch);
    }
    ensure!(
        done.iter().enumerate().all(
            |(i, r)| matches!(r, ReceiptState::Finalized { success, .. } if *success == (i!=2))
        ),
        "business failure differs"
    );
    let before_balances = balances(&mut clients, &done, [150, 100])?;
    let before = ready(&mut nodes, &mut clients)?;
    ensure!(
        before.iter().all(|s| s.height == before[0].height
            && s.block_hash == before[0].block_hash
            && s.state_root == before[0].state_root
            && s.apfl_rows >= 6),
        "APFL execution/head differs"
    );
    if test_execution_backend()? == "aoem_integer_v7" {
        ensure!(
            before
                .iter()
                .all(|s| s.integer_rows >= 6 && s.integer_plans >= 3),
            "integer plan not used"
        );
    }
    drop(clients);
    nodes.stop_all()?;
    for i in 0..4 {
        nodes.start(i, "existing")?;
    }
    let mut clients = (0..4)
        .map(|i| connect(&nodes, i, set.clone()))
        .collect::<Result<Vec<_>>>()?;
    let recovered = ready(&mut nodes, &mut clients)?;
    ensure!(
        recovered.iter().all(|s| s.height == before[0].height
            && s.block_hash == before[0].block_hash
            && s.state_root == before[0].state_root
            && s.receipt_batch_commitment == before[0].receipt_batch_commitment),
        "cold head differs"
    );
    ensure!(
        receipts(&mut nodes, &mut clients, &all_hashes)? == done,
        "cold receipts differ"
    );
    ensure!(
        balances(&mut clients, &done, [150, 100])? == before_balances,
        "cold economics differ"
    );
    send(&mut clients[ingress], &[signed(1, 0, 100)?])?;
    let next = vec![signed(1, 3, 1)?, signed(3, 3, 1)?];
    send(&mut clients[ingress], &next)?;
    done.extend(receipts(&mut nodes, &mut clients, &hashes(&next)?)?);
    let final_balances = balances(&mut clients, &done, [151, 101])?;
    fs::write(
        directory.join("report.json"),
        serde_json::to_vec_pretty(&json!({
            "source":"original_native_execution_tick",
            "backend":test_execution_backend()?,"transport":"native_novorudp_apfl","http_listeners":0,
            "submission_and_queries_same_session":true,"single_nonvalidator_ingress":ingress,
            "real_processes":4,"real_machines":1,"receipts":done,"before":before,"recovered":recovered,
            "balances":final_balances,"throughput_acceptance":false,"business_proof_verified":false
        }))?,
    )?;
    nodes.stop_all()?;
    Ok(())
}
