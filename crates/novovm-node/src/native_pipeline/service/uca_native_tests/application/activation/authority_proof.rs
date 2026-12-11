//! Check the proof relation against a real isolated native QC and state root.
use super::*;
use crate::native_pipeline::{
    consensus::statement::ParentPoint,
    proof::uca_authority::{verify_guest_input, UcaAuthorityClaimV1, UcaAuthorityStatementV1},
    service::client::operator::receipt_proof::FinalityVerifier,
    state::tree::{state_node_children, NodeHash, StateNodeReader},
};
use std::collections::BTreeMap;
mod installed;

pub(super) struct StateNodes(pub(super) BTreeMap<NodeHash, Vec<u8>>);
impl StateNodeReader for StateNodes {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(hash).cloned())
    }
}

pub(super) fn export_origin_history(
    config: &ResidentConfig,
    verifier: &FinalityVerifier,
    parent: ParentPoint,
    set_hash: NodeHash,
    claim: &novovm_protocol::uca_registration::UcaOriginClaimV1,
) -> Result<()> {
    let Some(library) = std::env::var_os("NOVOVM_UCA_NATIVE_TEST_LIBRARY") else {
        return Ok(());
    };
    let old = claim
        .registration
        .as_ref()
        .context("original registered subject")?;
    let header = verifier.verify_header(&old.finalized_header, &parent)?;
    crate::native_pipeline::business::uca_registration_origin::verify_origin_receipt(
        &old.intent,
        old.original_number,
        &header,
    )?;
    let point = header.point();
    ensure!(
        point.height == claim.origin.height,
        "historical fixture source height"
    );
    let statement = UcaAuthorityStatementV1 {
        protocol: header.execution_context().protocol_commitment,
        height: point.height,
        block_hash: point.block_hash,
        state_root: point.state_root,
        claim: UcaAuthorityClaimV1::Registration(old.intent.clone()),
    };
    let material = novovm_protocol::native_query::UcaOriginMaterialV1::Registration {
        origin: claim.origin,
        intent: old.intent.clone(),
        original_number: old.original_number,
    };
    installed::Evidence {
        statement: &statement,
        payload: installed::Payload::Origin(material),
        header: &old.finalized_header,
        parent,
        config,
        set_hash,
        label: &format!("historical-registration-{}", point.height),
    }
    .check_client(std::path::Path::new(&library))
}

pub(super) fn check_certified(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    verifier: &FinalityVerifier,
    config: &ResidentConfig,
    parent: ParentPoint,
    claims: (UcaAuthorityClaimV1, UcaAuthorityClaimV1),
    label: &str,
) -> Result<()> {
    let (claim, rejected) = claims;
    let expected = nodes[0].node.controller.parent();
    let protocol = nodes[0].node.controller.context().protocol_commitment;
    let deadline = Instant::now() + TIMEOUT;
    let mut download = Download::header(expected.height);
    let header = loop {
        ensure!(
            Instant::now() < deadline,
            "UCA proof header download deadline"
        );
        let response = query(nodes, client, download.selector()?)?;
        if let Some(bytes) = download.accept(response)? {
            break bytes;
        }
    };
    let certified = verifier.verify_header(&header, &parent)?;
    let point = certified.point();
    assert_eq!(point, expected);
    if matches!(certified.execution_context().semantic_version, 7 | 8) {
        let now = wall_ms()?;
        let certified_ms = certified.execution_context().timestamp_unix_ms;
        let genesis_ms = config.genesis.timestamp_unix_ms;
        assert!(now - genesis_ms > 3_600_000);
        assert!(now
            .checked_sub(certified_ms)
            .is_some_and(|age| age < 60_000));
        println!("UCA login consensus clock height={} genesis_ms={genesis_ms} certified_ms={certified_ms} client_ms={now} age_ms={} state_root={}", point.height, now-certified_ms, rpc::hex(&point.state_root));
    }
    let state = read_certified_state(nodes, point.state_root, deadline)?;
    let mut statement = UcaAuthorityStatementV1 {
        protocol,
        height: point.height,
        block_hash: point.block_hash,
        state_root: point.state_root,
        claim,
    };
    let framed = statement.capture_guest_input(&state)?;
    let expected_journal = statement.journal()?;
    assert_eq!(verify_guest_input(&framed[4..])?, expected_journal);
    assert!(verify_guest_input(&framed[4..framed.len() - 1]).is_err());
    let mut tampered = framed.clone();
    *tampered.last_mut().unwrap() ^= 1;
    assert!(verify_guest_input(&tampered[4..]).is_err());
    if let Some(library) = std::env::var_os("NOVOVM_UCA_NATIVE_TEST_LIBRARY") {
        installed::Evidence {
            statement: &statement,
            payload: installed::Payload::Authority {
                state: &state,
                rejected: &rejected,
            },
            header: &header,
            parent,
            config,
            set_hash: nodes[0].node.validators.hash(),
            label,
        }
        .check_client(std::path::Path::new(&library))?;
    }
    statement.claim = rejected;
    assert!(statement.capture_guest_input(&state).is_err());
    assert_ne!(statement.journal()?, expected_journal);
    statement.state_root[0] ^= 1;
    assert!(statement.capture_guest_input(&state).is_err());
    if let Some(path) = std::env::var_os("NOVOVM_UCA_PROOF_TEST_OUTPUT") {
        let path = std::path::PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_dir(),
            "existing isolated proof output directory required"
        );
        for (suffix, bytes) in [
            ("guest-input", framed.as_slice()),
            ("journal", expected_journal.as_slice()),
            ("header", header.as_slice()),
        ] {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path.join(format!("{label}-{suffix}.bin")))?;
            file.write_all(bytes)?;
        }
    }
    println!(
        "UCA certified state relation: {label}, height {}, root {}",
        point.height,
        crate::native_pipeline::service::rpc::hex(&point.state_root)
    );
    Ok(())
}

pub(super) fn read_certified_state(
    nodes: &mut [rpc::RpcLifecycle],
    root: NodeHash,
    deadline: Instant,
) -> Result<StateNodes> {
    let mut pending = vec![root];
    let mut state = StateNodes(BTreeMap::new());
    while !pending.is_empty() {
        let hashes: Vec<_> = pending.drain(..pending.len().min(64)).collect();
        let mut ticket = loop {
            ensure!(
                Instant::now() < deadline,
                "UCA test state read submission deadline"
            );
            if let Some(ticket) = nodes[0]
                .node
                .pipeline
                .try_read_state_nodes(hashes.clone())?
            {
                break ticket;
            }
            std::thread::yield_now();
        };
        let values = loop {
            ensure!(Instant::now() < deadline, "UCA test state read deadline");
            if let Some(values) = ticket.try_take()? {
                break values;
            }
            std::thread::yield_now();
        };
        for (hash, bytes) in hashes.into_iter().zip(values) {
            let bytes = bytes.context("certified state node missing")?;
            if let Some([left, right]) = state_node_children(&hash, &bytes)? {
                pending.extend([left, right]);
            }
            assert!(state.0.insert(hash, bytes).is_none());
            ensure!(
                state.0.len() < 4096,
                "UCA isolated fixture state exceeded bound"
            );
        }
    }
    Ok(state)
}
