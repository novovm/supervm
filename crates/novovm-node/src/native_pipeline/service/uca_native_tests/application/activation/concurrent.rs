use super::*;
use novovm_protocol::native_query::RegistrationStatusV1 as Registration;

pub(super) struct Opening {
    pub(super) raw: Vec<u8>,
    selector: Query,
}

impl Opening {
    pub(super) fn new(
        runtime: &AoemExecFacade,
        node: &rpc::RpcLifecycle,
        key: &novovm_exec::pq_signature::MldsaKeyPair,
        from: u64,
        until: u64,
    ) -> Result<Self> {
        use novovm_adapter_api::{
            uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo,
        };
        let vote = node.node.controller.context();
        let reference =
            derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &key.public_key);
        let name = format!("uca:{}", &rpc::hex(&reference)[2..]);
        let intent = UcaRegistrationIntentV1 {
            chain_id: vote.chain_id,
            genesis: vote.genesis_config_commitment,
            identity: UcaIdentityIdV1::new(&name).map_err(anyhow::Error::msg)?,
            primary_key_ref: reference.as_slice().try_into()?,
            valid_from_height: from,
            valid_until_height: until,
        };
        let raw = runtime
            .sign_uca_registration_v1(
                intent,
                &key.public_key,
                &key.expanded_secret_key,
                vote.chain_id,
                vote.genesis_config_commitment,
                from,
            )?
            .encode()?;
        let selector = Query::UcaRegistration {
            request_hash: Sha256::digest(&raw).into(),
        };
        Ok(Self { raw, selector })
    }

    fn status(
        &self,
        nodes: &mut [rpc::RpcLifecycle],
        client: &mut client::NativeApplicationClient,
    ) -> Result<Registration> {
        match query(nodes, client, self.selector.clone())? {
            Answer::UcaRegistration(status) => Ok(status),
            answer => anyhow::bail!("unexpected registration answer: {answer:?}"),
        }
    }
}

pub(super) fn run(
    runtime: &AoemExecFacade,
    configs: &[ResidentConfig],
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    flow: FixtureFlow,
) -> Result<(Query, Registration, u64, UcaRegistrationIntentV1)> {
    let initial_leader = (0..nodes.len())
        .find(|&i| nodes[i].node.controller.is_local_leader().unwrap())
        .context("initial proposer missing")?;
    let ingress = (initial_leader + 1) % nodes.len();
    let start_height = nodes[ingress].node.controller.context().height;
    let start_round = nodes[ingress].node.controller.round();
    let keygen = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let crypto = AoemConsensusCrypto::new(runtime)?;
    let config = &configs[ingress];
    let directory = config
        .transport_key_file
        .parent()
        .context("test key directory")?;
    let validators = nodes[ingress].node.validators.clone();
    let mut devices = (0..4)
        .map(|index| {
            let (identity, _) = config::test_custody::generate_transport_key(
                directory,
                config.genesis.chain_id,
                &format!("concurrent-opening-{index}"),
                &crypto,
            )?;
            connect(config, validators.clone(), identity)
        })
        .collect::<Result<Vec<_>>>()?;
    let opening = || {
        Opening::new(
            runtime,
            &nodes[ingress],
            &keygen.generate_keypair()?,
            start_height,
            start_height + 64,
        )
    };
    let first = opening()?;
    let budget = nodes[ingress].registration_intake_bytes();
    let capacity = budget / first.raw.len();
    let row_bytes = first.raw.len();
    ensure!(
        capacity > 1,
        "registration capacity cannot verify multiple devices"
    );
    let mut openings = vec![first];
    for _ in 0..capacity {
        let next = opening()?;
        assert_eq!(next.raw.len(), row_bytes);
        openings.push(next);
    }
    let mut prepared = openings
        .iter()
        .enumerate()
        .map(|(index, opening)| {
            let device = index % devices.len();
            let input = devices[device].prepare_uca_registration(opening.raw.clone())?;
            Ok((device, input, false, false))
        })
        .collect::<Result<Vec<_>>>()?;

    // Keep the other validators unpolled until authenticated intake has filled.
    // A single validator cannot publish an opening during this phase.
    let started = Instant::now();
    let deadline = started + TIMEOUT;
    while prepared.iter().any(|(_, _, _, delivered)| !delivered) {
        ensure!(
            Instant::now() < deadline,
            "concurrent registration transport deadline"
        );
        tick(std::slice::from_mut(&mut nodes[ingress]))?;
        let now = Instant::now();
        for (device, client) in devices.iter_mut().enumerate() {
            for completion in client.poll(wall_ms()?, now, 64)?.completed {
                for (_, input, _, delivered) in prepared.iter_mut().filter(|row| row.0 == device) {
                    if completion.body.id() == input.id() {
                        assert_eq!(completion.state, ObjectSendState::Delivered);
                        *delivered = true;
                    }
                }
            }
        }
        for (device, input, submitted, _) in &mut prepared {
            if !*submitted {
                *submitted = devices[*device].try_send(input, now)?;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut full = None;
    let mut admitted = Vec::new();
    let solo = std::slice::from_mut(&mut nodes[ingress]);
    for (index, opening) in openings.iter().enumerate() {
        loop {
            ensure!(
                Instant::now() < deadline,
                "registration intake observation deadline"
            );
            match opening.status(solo, &mut clients[ingress])? {
                Registration::NotRecent => continue,
                Registration::Received | Registration::Verified => admitted.push(index),
                Registration::RetryQueueFull => assert!(full.replace(index).is_none()),
                other => anyhow::bail!("unexpected opening intake status: {other:?}"),
            }
            break;
        }
    }
    assert_eq!(admitted.len(), capacity);
    let full = full.context("expected one retryable registration")?;
    let duplicate = &openings[admitted[0]];
    if matches!(flow, FixtureFlow::Numbered | FixtureFlow::Origin) {
        // This device's business deadline expires while the other three validators are offline.
        let waiting = Instant::now();
        let deadline = waiting + Duration::from_millis(250);
        loop {
            let status = duplicate.status(solo, &mut clients[ingress])?;
            assert!(matches!(
                status,
                Registration::Received | Registration::Verified
            ));
            if Instant::now() >= deadline {
                println!("UCA client confirmation timeout after {} ms, request {:?}, last status {status:?}; retrying identical signed bytes", waiting.elapsed().as_millis(), duplicate.selector);
                break;
            }
        }
    }
    let repeat = devices[0].prepare_uca_registration(duplicate.raw.clone())?;
    send_input(solo, &mut devices[0], &repeat)?;
    assert!(matches!(
        duplicate.status(solo, &mut clients[ingress])?,
        Registration::Received | Registration::Verified
    ));

    // Keep the original proposer paused while the other three form the next
    // round and publish without a second submission of any admitted proof.
    let deadline = Instant::now() + TIMEOUT;
    let mut switched = None;
    while nodes[ingress].node.controller.parent().height < start_height {
        ensure!(
            Instant::now() < deadline,
            "registration proposer rotation deadline"
        );
        for (index, node) in nodes.iter_mut().enumerate() {
            if index != initial_leader {
                tick(std::slice::from_mut(node))?;
                let controller = &node.node.controller;
                if controller.context().height == start_height
                    && controller.round() > start_round
                    && controller.is_local_leader()?
                {
                    switched = Some((index, controller.round()));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let (next_leader, next_round) = switched.context("new proposer round not observed")?;
    assert_eq!(
        nodes[initial_leader].node.controller.parent().height + 1,
        start_height
    );

    let retry = devices[0].prepare_uca_registration(openings[full].raw.clone())?;
    send_input(nodes, &mut devices[0], &retry)?;
    let mut finalized = vec![None; openings.len()];
    let finish_deadline = Instant::now() + TIMEOUT * 5;
    while finalized.iter().any(Option::is_none) {
        ensure!(
            Instant::now() < finish_deadline,
            "registration publication deadline: {finalized:?}"
        );
        for (index, opening) in openings
            .iter()
            .enumerate()
            .filter(|(i, _)| finalized[*i].is_none())
            .collect::<Vec<_>>()
        {
            match opening.status(nodes, &mut clients[ingress])? {
                status @ Registration::Finalized { .. } => {
                    finalized[index] = Some((status, started.elapsed()));
                }
                Registration::Received | Registration::Verified => (),
                Registration::RetryQueueFull if index == full => {
                    let retry = devices[0].prepare_uca_registration(opening.raw.clone())?;
                    send_input(nodes, &mut devices[0], &retry)?;
                }
                other => anyhow::bail!("unexpected publication status for {index}: {other:?}"),
            }
        }
    }
    let confirmed = finalized
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .context("missing finalization")?;
    let mut latencies = confirmed
        .iter()
        .map(|(_, elapsed)| elapsed.as_millis())
        .collect::<Vec<_>>();
    latencies.sort_unstable();
    let last_height = confirmed
        .iter()
        .filter_map(|(status, _)| match status {
            Registration::Finalized { height, .. } => Some(*height),
            _ => None,
        })
        .max()
        .context("no confirmed registrations")?;
    let heads = heads(nodes, clients, last_height, 0)?;
    assert!(heads.windows(2).all(|pair| pair[0] == pair[1]));
    let mut proof_index = admitted[0];
    if flow == FixtureFlow::Numbered {
        use novovm_protocol::native_query::{UcaNumberSelectorV1, UcaNumberStateV1};
        use novovm_protocol::uca_registration::ORDINARY_UCA_NUMBER_MIN;
        let mut observed = std::collections::BTreeSet::new();
        let mut final_registration = None;
        for (opening, (status, _)) in openings.iter().zip(&confirmed) {
            let id = SignedUcaRegistrationV1::decode(&opening.raw)?
                .intent
                .identity;
            let UcaNumberStateV1::Present {
                number,
                state_root,
                height,
                identity,
            } = numbered::discover(
                nodes,
                &mut clients[ingress],
                UcaNumberSelectorV1::Identity(id.clone()),
            )?
            else {
                anyhow::bail!("finalized registration has no number");
            };
            assert_eq!(
                (state_root, height, &identity),
                (heads[0].state_root, last_height, &id)
            );
            if matches!(status,Registration::Finalized{height,..} if *height==last_height) {
                final_registration = Some((
                    SignedUcaRegistrationV1::decode(&opening.raw)?.intent,
                    number,
                ));
            }
            assert!(
                observed.insert(number),
                "two distinct registrations received the same number"
            );
            assert_eq!(
                numbered::discover(
                    nodes,
                    &mut clients[ingress],
                    UcaNumberSelectorV1::Number(number)
                )?,
                UcaNumberStateV1::Present {
                    number,
                    state_root,
                    height,
                    identity
                }
            );
            println!(
                "UCA registration {:?} finalized {status:?}, number {number}",
                opening.selector
            );
        }
        let (intent, number) =
            final_registration.context("original V7 final registration missing")?;
        let material =
            origin::material(nodes, &mut clients[ingress], &intent.identity, last_height)?;
        assert_eq!(
            material,
            novovm_protocol::native_query::UcaOriginMaterialV1::Registration {
                origin: novovm_protocol::uca_number::UcaOriginV1 {
                    height: last_height,
                    index: 0
                },
                intent: intent.clone(),
                original_number: Some(number)
            }
        );
        let parent = archived_parent(nodes)?;
        let domain = crate::native_pipeline::consensus::wire::Context {
            height: last_height,
            parent_block_hash: parent.block_hash,
            parent_decision_hash: parent.decision_hash,
            ..nodes[0].node.controller.context()
        };
        let bytes = header_at(nodes, &mut clients[ingress], last_height)?;
        let header = crate::native_pipeline::consensus::statement::finalized_header::verify(
            &bytes,
            &nodes[0].node.validators,
            domain,
            &parent,
        )?;
        use crate::native_pipeline::business::uca_registration_origin::verify_origin_receipt;
        verify_origin_receipt(&intent, Some(number), &header)?;
        assert!(verify_origin_receipt(&intent, Some(number + 1), &header).is_err());
        println!("V7 original registration at H{last_height} validated with original number {number}, changed number rejected");
        assert!(observed
            .into_iter()
            .eq((ORDINARY_UCA_NUMBER_MIN + 1)..=(ORDINARY_UCA_NUMBER_MIN + openings.len() as u64)));
    }
    if flow == FixtureFlow::Origin {
        use novovm_protocol::uca_number::UcaOriginV1;
        let positions = origin::archived_positions(nodes, start_height, last_height)?;
        assert_eq!(positions.len(), openings.len());
        let mut seen = std::collections::BTreeSet::new();
        let mut nonzero = None;
        for (i, (opening, (status, _))) in openings.iter().zip(&confirmed).enumerate() {
            let hash: [u8; 32] = Sha256::digest(&opening.raw).into();
            let position = *positions
                .get(&hash)
                .context("signed registration absent from archive")?;
            let Registration::Finalized { height, .. } = status else {
                anyhow::bail!("not finalized");
            };
            assert_eq!(position.height, *height);
            let number = position.to_string();
            assert!(seen.insert(number.clone()));
            assert_eq!(number.parse::<UcaOriginV1>()?, position);
            let id = SignedUcaRegistrationV1::decode(&opening.raw)?
                .intent
                .identity;
            origin::check_all(
                nodes,
                &mut clients[ingress..=ingress],
                &id,
                position,
                &heads[0],
            )?;
            if position.index > 0 {
                nonzero = Some(i);
            }
            println!(
                "UCA origin registration {} at height {} index {} number {number}",
                rpc::hex(&hash),
                position.height,
                position.index
            );
        }
        proof_index = nonzero.context("no real block included two registrations")?;
    }
    if matches!(flow, FixtureFlow::Numbered | FixtureFlow::Origin) {
        let other = (ingress + 1) % clients.len();
        let retry = clients[other].prepare_uca_registration(duplicate.raw.clone())?;
        send_input(nodes, &mut clients[other], &retry)?;
        assert_eq!(
            duplicate.status(nodes, &mut clients[other])?,
            confirmed[admitted[0]].0
        );
        assert_eq!(super::heads(nodes, clients, last_height, 0)?, heads);
    }
    assert_eq!(
        duplicate.status(nodes, &mut clients[ingress])?,
        confirmed[admitted[0]].0
    );
    println!(
        "UCA opening: four ingress devices, submitted={}, finalized={}, initial_full=1, duplicate_replays=1, proposer={initial_leader}/round {start_round}->{next_leader}/round {next_round}, heights={start_height}..={last_height}, observed_p50_ms={}, observed_p95_ms={}, observed_per_s={:.3}",
        openings.len(), confirmed.len(), latencies[(latencies.len() * 50).div_ceil(100) - 1],
        latencies[(latencies.len() * 95).div_ceil(100) - 1],
        confirmed.len() as f64 / started.elapsed().as_secs_f64()
    );
    for (opening, (status, elapsed)) in openings.iter().zip(&confirmed) {
        println!(
            "UCA opening observation {:?} => {status:?}, observed_ms={}",
            opening.selector,
            elapsed.as_millis()
        );
    }
    let expired = Opening::new(
        runtime,
        &nodes[ingress],
        &keygen.generate_keypair()?,
        last_height,
        last_height + 1,
    )?;
    let prepared = devices[0].prepare_uca_registration(expired.raw.clone())?;
    send_input(nodes, &mut devices[0], &prepared)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "registration expiry status deadline"
        );
        match expired.status(nodes, &mut clients[ingress])? {
            Registration::NotRecent => continue,
            Registration::OutsideValidityWindow => break,
            other => anyhow::bail!("expired registration unexpectedly accepted: {other:?}"),
        }
    }
    println!(
        "UCA expired opening at exclusive upper bound {} => OutsideValidityWindow",
        last_height + 1
    );
    Ok((
        openings[proof_index].selector.clone(),
        confirmed[proof_index].0,
        last_height,
        SignedUcaRegistrationV1::decode(&openings[proof_index].raw)?.intent,
    ))
}
