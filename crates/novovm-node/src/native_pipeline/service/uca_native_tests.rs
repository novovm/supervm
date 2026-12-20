//! Four original services/four independent databases, in ONE process, actual
//! localhost NovoRUDP application and validator sockets. The UDP closure has no
//! direct transaction injection, HTTP observer, synthetic vote or alternate execution authority.
//! This is not four-process/machine, mainnet, full PQ consensus or TPS evidence.
//! The labelled admission/selection subcase injects real signed batches into
//! the original consumer and offers only already admitted rows without a peer
//! quorum, then reopens the same genesis databases before the UDP closure.
use super::*;
use crate::native_pipeline::business::direct_nov_fee::DirectNovFeePolicy;
use crate::native_pipeline::business::fixed_supply::NOV_FIXED_SUPPLY_BASE_UNITS;
use crate::native_pipeline::consensus::crypto::AoemConsensusCrypto;
use crate::native_pipeline::service::config::test_asset_genesis::approve_manifest;
use config::uca_genesis::{
    UcaGenesisAccountV2, UcaGenesisGrantV2, UcaGenesisIdentityV2, UcaGenesisManifestV2,
    UcaInitializationConfigV2,
};
use novovm_adapter_api::uca_spend_policy::SuppliedAssetSpendGrantV2;
use novovm_consensus::round_bft::crypto::ConsensusSigner;
use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade, AoemExecOpenOptions};
use novovm_network::novorudp::object_sender::ObjectSendState;
use novovm_protocol::{
    native_query::{
        Answer, AssetReadIntentV2, AssetSpendStateViewV2, AssetState, Query, ReceiptState,
    },
    uca_spend::{
        spend_key_ref_v1, AssetAuthorityUpdateV2, AssetGrantConfigV2, AssetSpendIntentV3,
        SignedAssetSpendV3, MAX_SIGNED_SPEND_BYTES,
    },
    uca_spend_batch::{AssetSpendBatchLimitsV3, AssetSpendBatchV3},
};
use sha2::{Digest, Sha256};
use std::{net::UdpSocket, path::PathBuf};

mod application;
#[cfg(feature = "iroh-transport")]
mod founder_operator;

const IDS: [&str; 2] = ["uca:native-alice", "uca:native-bob"];
const ADDRESSES: [[u8; 20]; 2] = [[11; 20], [12; 20]];
const TIMEOUT: Duration = Duration::from_secs(45);

fn wall_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn proportional_base() -> DirectNovFeePolicy {
    let mut p = policy();
    p.policy_version = 3;
    p.reserve_share_bps = 0;
    p.fee_share_bps = 0;
    p.risk_buffer_share_bps = 0;
    p.min_risk_buffer_nov = 0;
    p.redeem_paused = true;
    p.clearing_enabled = false;
    p
}

// Small-unit and nonstandard split for the legacy arithmetic counterexample only.
fn proportional_fixture_policy() -> DirectNovFeePolicy {
    use crate::native_pipeline::business::direct_nov_fee::{
        FeeRoundingV2, ProportionalFeeV3, SplitRemainderV2,
    };
    let mut p = proportional_base();
    p.amount_fee_v3 = Some(ProportionalFeeV3 {
        minimum_fee_units: 0,
        maximum_fee_units: u128::MAX,
        rate_bps: 10,
        rounding: FeeRoundingV2::Ceil,
        service_share_bps: 6234,
        network_share_bps: 3766,
        split_remainder: SplitRemainderV2::Service,
    });
    p
}

// The fee fragment is input to the complete isolated manifest only.
// The original signed policy, never this file, is authoritative at replay.
fn uca_v2_payment_policy() -> Result<DirectNovFeePolicy> {
    let mut p = proportional_base();
    p.amount_fee_v3 = Some(serde_json::from_str(include_str!(
        "../business/direct_nov_fee/uca-v2-amount-fee.json"
    ))?);
    p.classic_wallet_policy()?;
    Ok(p)
}

fn policy() -> DirectNovFeePolicy {
    DirectNovFeePolicy {
        amount_fee_v3: None,
        quote_ttl_ms: 15000,
        policy_version: 1,
        policy_source: "default".into(),
        resolution_source: "runtime_state".into(),
        reserve_share_bps: 7000,
        fee_share_bps: 2000,
        risk_buffer_share_bps: 1000,
        min_reserve_bucket_nov: 0,
        min_fee_bucket_nov: 0,
        min_risk_buffer_nov: 1,
        settlement_paused: false,
        redeem_paused: false,
        clearing_enabled: true,
        clearing_daily_nov_hard_limit: 1_000_000,
        clearing_require_healthy_risk_buffer: false,
        clearing_constrained_max_slippage_bps: 500,
        clearing_constrained_daily_usage_bps: 8000,
        clearing_constrained_strategy: "daily_volume_only".into(),
        mapped_asset_auto_heal_rollback_enabled: false,
        mapped_asset_reorg_response_policy: "report_only".into(),
    }
}

fn start(configs: &[ResidentConfig], mode: StartMode) -> Result<Vec<rpc::RpcLifecycle>> {
    configs
        .iter()
        .map(|config| {
            rpc::RpcLifecycle::new(
                ResidentNode::start(config.clone(), mode)?,
                config.batch_size,
            )
        })
        .collect()
}

fn connect(
    config: &ResidentConfig,
    validators: Arc<ValidatorSet>,
    key: novovm_network::product_overlay::TransportIdentity,
) -> Result<client::NativeApplicationClient> {
    ensure!(
        config.genesis.validators.iter().all(|v| {
            v.public_key != key.public_key() && v.transport_public_key != key.public_key()
        }),
        "client is validator"
    );
    let transport_public = purpose_keys::read_mldsa_material(
        &config.transport_key_file,
        PurposeV1::Transport,
        config.genesis.chain_id,
    )?
    .public_key;
    client::NativeApplicationClient::connect(
        UdpSocket::bind("127.0.0.1:0")?,
        key,
        NativePeer {
            key: transport_public,
            address: config.udp_addr,
        },
        MessageDomain {
            chain_id: config.genesis.chain_id,
            genesis: config.genesis.genesis_config_commitment,
            protocol: config.genesis.protocol_commitment,
            validators,
        },
        if config
            .business_activation
            .as_ref()
            .is_some_and(|bundle| bundle.activation.next.semantic_version == 8)
            || config::is_economic_genesis_protocol(config.genesis.protocol_commitment)
        {
            native_decode_limits(config.batch_size, true)
        } else {
            DecodeLimits {
                transactions: 2,
                transaction_bytes: MAX_SIGNED_SPEND_BYTES,
                body_bytes: 2 * MAX_SIGNED_SPEND_BYTES,
                message_bytes: 512 * 1024,
            }
        },
        LaneLimits {
            receive: ReassemblyLimits {
                max_message_bytes: 512 * 1024,
                messages: 2,
                bytes: 1024 * 1024,
                peer_messages: 2,
                peer_bytes: 1024 * 1024,
                ttl: Duration::from_secs(30),
            },
            send: NativeSendLimits {
                messages: 2,
                bytes: 1024 * 1024,
                peer_messages: 2,
                peer_bytes: 1024 * 1024,
            },
        },
        NativeSendPolicy {
            window: NovoRudpWindowConfig {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 32,
                batch_pause_ms: 0,
                ack_wait_ms: 10,
                ..Default::default()
            },
            pacing: NovoRudpPacingProfile {
                packet_copies: 1,
                tail_packet_copies: 1,
                batch_size: 32,
                batch_pause_ms: 0,
                ack_wait_ms: 10,
                no_progress_backoff: false,
            },
            ttl: Duration::from_secs(30),
        },
        wall_ms()?,
        Instant::now(),
    )
}

fn tick(nodes: &mut [rpc::RpcLifecycle]) -> Result<()> {
    for (index, node) in nodes.iter_mut().enumerate() {
        node.poll(Instant::now())
            .with_context(|| format!("node {index} poll"))?;
        ensure!(
            node.status()["projection_error"].is_null(),
            "node {index} projection: {}",
            node.status()
        );
    }
    Ok(())
}

fn send(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    signed: &SignedAssetSpendV3,
    _payer: usize,
    _recipient: usize,
) -> Result<()> {
    let batch = Arc::new(AssetSpendBatchV3::from_raw(
        &[signed.encode()?],
        AssetSpendBatchLimitsV3 {
            transactions: 2,
            transaction_bytes: MAX_SIGNED_SPEND_BYTES,
            body_bytes: 2 * MAX_SIGNED_SPEND_BYTES,
        },
    )?);
    let prepared = client.prepare_asset_spend(batch)?;
    let deadline = Instant::now() + TIMEOUT;
    let mut sent = false;
    loop {
        ensure!(Instant::now() < deadline, "native NUAS delivery timeout");
        tick(nodes)?;
        let now = Instant::now();
        for completion in client.poll(wall_ms()?, now, 64)?.completed {
            if completion.body.id() == prepared.id() {
                ensure!(
                    completion.state == ObjectSendState::Delivered,
                    "native input expired"
                );
                return Ok(()); // Only custody. Never used as final receipt.
            }
        }
        if !sent {
            sent = client.try_send(&prepared, now)?;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn query(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    selector: Query,
) -> Result<Answer> {
    let prepared = client.prepare_query(selector)?;
    let deadline = Instant::now() + TIMEOUT;
    let mut sent = false;
    loop {
        ensure!(Instant::now() < deadline, "native query timeout");
        tick(nodes)?;
        let now = Instant::now();
        let _ = client.poll(wall_ms()?, now, 64)?;
        if !sent {
            sent = client.try_send_query(&prepared, now)?;
        }
        if let Some(response) = client.poll_query_response(&prepared, now)? {
            return Ok(response.answer);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn receipt(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    signed: &SignedAssetSpendV3,
) -> Result<ReceiptState> {
    let hash = Sha256::digest(signed.intent.signing_bytes()?).into();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "NUAS final receipt timeout: {:?}",
            nodes.iter().map(|n| n.status()).collect::<Vec<_>>()
        );
        if let Answer::Receipt {
            state: state @ ReceiptState::Finalized { .. },
            ..
        } = query(nodes, client, Query::Receipt { hash })?
        {
            return Ok(state);
        }
    }
}

fn state(
    nodes: &mut [rpc::RpcLifecycle],
    client: &mut client::NativeApplicationClient,
    intent: &AssetSpendIntentV3,
    _payer: usize,
    _recipient: usize,
) -> Result<AssetSpendStateViewV2> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(Instant::now() < deadline, "native UCA state timeout");
        if let Answer::AssetSpendState(AssetState::Present(view)) = query(
            nodes,
            client,
            Query::AssetSpendState {
                intent: AssetReadIntentV2::new(intent).map_err(anyhow::Error::msg)?,
            },
        )? {
            return Ok(*view);
        }
    }
}

fn fee(receipt: ReceiptState, height: u64, expected_nonce: u64) -> Result<u128> {
    if let ReceiptState::Finalized {
        success: true,
        nonce_after,
        charged_fee,
        height: actual,
        ..
    } = receipt
    {
        ensure!(
            actual == height && nonce_after == expected_nonce && charged_fee > 0,
            "wrong finalized height/nonce/fee"
        );
        Ok(charged_fee)
    } else {
        anyhow::bail!("unexpected UCA receipt {receipt:?}")
    }
}

fn publish(
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    ingress: usize,
    signed: &SignedAssetSpendV3,
) -> Result<ReceiptState> {
    send(nodes, &mut clients[ingress], signed, 0, 0)?;
    let receipts = clients
        .iter_mut()
        .map(|client| receipt(nodes, client, signed))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        receipts.iter().all(|r| r == &receipts[0]),
        "asset lifecycle four-node receipts differ"
    );
    Ok(receipts[0])
}

fn account_views(
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    alice: &AssetSpendIntentV3,
    bob: &AssetSpendIntentV3,
) -> Result<Vec<(AssetSpendStateViewV2, AssetSpendStateViewV2)>> {
    let views = clients
        .iter_mut()
        .map(|client| {
            Ok((
                state(nodes, client, alice, 0, 1)?,
                state(nodes, client, bob, 1, 0)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        views.iter().all(|v| v == &views[0]) && views[0].0.state_root == views[0].1.state_root,
        "asset lifecycle four-node authority/ledger roots differ"
    );
    Ok(views)
}

/// The original public ingress must reject unauthorized management/spending
/// without a candidate, fee, nonce, grant or authority mutation on ANY node.
fn reject_unchanged(
    nodes: &mut [rpc::RpcLifecycle],
    clients: &mut [client::NativeApplicationClient],
    ingress: usize,
    signed: &SignedAssetSpendV3,
    observations: (&AssetSpendIntentV3, &AssetSpendIntentV3),
) -> Result<()> {
    let before = account_views(nodes, clients, observations.0, observations.1)?;
    let baseline = match query(nodes, &mut clients[ingress], Query::Status)? {
        Answer::Status(status) => status.rejected_inputs,
        other => anyhow::bail!("asset lifecycle status {other:?}"),
    };
    send(nodes, &mut clients[ingress], signed, 0, 0)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "unauthorized lifecycle input not rejected"
        );
        if let Answer::Status(status) = query(nodes, &mut clients[ingress], Query::Status)? {
            ensure!(
                status.height == before[0].0.height && status.pending == 0,
                "unauthorized lifecycle input created state/work"
            );
            if status.rejected_inputs > baseline {
                break;
            }
        }
    }
    assert_eq!(
        account_views(nodes, clients, observations.0, observations.1)?,
        before,
        "authorization refusal changed authority, budget, nonce, balance or root"
    );
    Ok(())
}

#[test]
#[ignore = "real trusted AOEM; four original services and DBs in one process, actual UDP, run alone"]
fn actual_native_uca_single_client_respend_and_cold_recovery() -> Result<()> {
    run_native_uca_service_fixture(false)
}

#[test]
#[ignore = "real trusted AOEM; four original services, bounded pool pressure and real publication, run alone"]
fn actual_native_uca_pool_backpressure_preserves_nonce_prefix_and_recaptures() -> Result<()> {
    run_native_uca_service_fixture(true)
}

fn run_native_uca_service_fixture(pool_pressure: bool) -> Result<()> {
    run_native_uca_service_fixture_with(pool_pressure, None, None, false, false)
}

#[test]
#[ignore = "qualified AOEM; four original services, authenticated source learning and cold recovery, run alone"]
fn actual_native_uca_authenticated_route_learning_and_cold_recovery() -> Result<()> {
    run_native_uca_service_fixture_with(false, None, None, true, false)
}

#[test]
#[ignore = "qualified AOEM; original four-service ML-DSA initialization and UDP identity reads, run alone"]
fn actual_native_uca_identity_readonly_query() -> Result<()> {
    run_native_uca_service_fixture_with(false, None, None, false, true)
}

#[test]
#[ignore = "qualified AOEM; four original services, real UDP V4 application/asset publication and cold recovery, run alone"]
fn actual_native_uca_application_publication_and_cold_recovery() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::ApplicationV3,
    )
}

#[test]
#[ignore = "qualified AOEM; four original V2 stores, verified boundary, native registration and grants"]
fn actual_native_v2_existing_chain_uca_activation() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::ActivationV2,
    )
}

#[test]
#[ignore = "real AOEM, four isolated stores, V6 to V7 activation, live consensus clock and offline UCA number proofs"]
fn actual_numbered_uca_registration_login_and_recovery() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::Numbered,
    )
}

#[test]
#[ignore = "four isolated validators, origin numbering, historical authorization and offline login"]
fn actual_uca_origin_batch_registration_and_login() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::Origin,
    )
}

#[test]
#[ignore = "real four-node UDP load; 10,000 independently signed UCA registrations"]
fn actual_uca_registration_target_rate() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::Pressure,
    )
}

#[test]
#[ignore = "qualified AOEM; real four-service proportional-fee publication/replay and original RocksDB cold recovery"]
fn actual_native_proportional_fee_respend_and_cold_recovery() -> Result<()> {
    let mut p = proportional_fixture_policy();
    run_native_uca_service_fixture_with(false, None, Some(p.clone()), false, false)?;
    // Small explicit bounds keep this original funded fixture valid; candidate
    // commercial units are independently checked in the arithmetic table.
    let m = p.amount_fee_v3.as_mut().unwrap();
    m.rate_bps = 1000;
    m.minimum_fee_units = 5;
    m.maximum_fee_units = 7;
    run_native_uca_service_fixture_with(false, None, Some(p), false, false)
}

type GossipServiceCheck = fn(&mut [rpc::RpcLifecycle], &[SignedAssetSpendV3]) -> Result<()>;

enum AdmissionFixtureCheck {
    Gossip(GossipServiceCheck),
    ColdPendingRecovery,
}

#[test]
#[ignore = "real AOEM and original cold store plus native receipt query; run alone"]
fn existing_pending_recovery_admits_same_signed_batch_after_cold_open() -> Result<()> {
    run_native_uca_service_fixture_with(
        false,
        Some(AdmissionFixtureCheck::ColdPendingRecovery),
        None,
        false,
        false,
    )
}

pub(super) fn with_uca_gossip_service_fixture(check: GossipServiceCheck) -> Result<()> {
    run_native_uca_service_fixture_with(
        false,
        Some(AdmissionFixtureCheck::Gossip(check)),
        None,
        false,
        false,
    )
}

fn run_native_uca_service_fixture_with(
    pool_pressure: bool,
    gossip_check: Option<AdmissionFixtureCheck>,
    amount_policy: Option<DirectNovFeePolicy>,
    learn_routes: bool,
    identity_only: bool,
) -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        pool_pressure,
        gossip_check,
        amount_policy,
        learn_routes,
        identity_only,
        FixtureFlow::AssetsV2,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FixtureFlow {
    AssetsV2,
    ApplicationV3,
    ActivationV2,
    Numbered,
    Origin,
    #[cfg(feature = "iroh-transport")]
    FirstEnrollment,
    #[cfg(feature = "iroh-transport")]
    FounderEnrollment,
    #[cfg(feature = "iroh-transport")]
    RewardFinality,
    #[cfg(feature = "iroh-transport")]
    RewardSpendReview,
    #[cfg(feature = "iroh-transport")]
    PhoneReplacement,
    #[cfg(feature = "iroh-transport")]
    PhoneRecovery,
    Pressure,
}

#[cfg(all(feature = "iroh-transport", feature = "genesis-pair-qualification"))]
#[test]
#[ignore = "requires real H2 finality and pinned AOEM runtimes"]
fn actual_private_reward_spend_review() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        Some(uca_v2_payment_policy()?),
        false,
        false,
        FixtureFlow::RewardSpendReview,
    )
}

#[cfg(all(feature = "iroh-transport", feature = "genesis-pair-qualification"))]
#[test]
#[ignore = "requires coordinated isolated enrollment and pinned AOEM runtimes"]
fn actual_proportional_private_reward_finality_reopen_and_replay() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        Some(uca_v2_payment_policy()?),
        false,
        false,
        FixtureFlow::RewardFinality,
    )
}
#[cfg(all(feature = "iroh-transport", feature = "genesis-pair-qualification"))]
#[test]
#[ignore = "requires pinned AOEM pair and recovery runtimes and four loopback validators"]
fn actual_private_reward_finality_reopen_and_replay() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::RewardFinality,
    )
}

#[cfg(feature = "iroh-transport")]
#[test]
#[ignore = "requires qualified AOEM and four loopback native validators"]
fn actual_economic_founder_first_block_and_receiving_proof() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::FounderEnrollment,
    )
}

#[cfg(feature = "iroh-transport")]
#[test]
#[ignore = "requires qualified AOEM and four loopback native validators"]
fn actual_economic_phone_replacement_finalizes_both_scopes() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::PhoneReplacement,
    )
}

#[cfg(feature = "iroh-transport")]
#[test]
#[ignore = "requires qualified AOEM and four loopback native validators"]
fn actual_economic_phone_recovery_tracks_successive_finalized_replacements() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::PhoneRecovery,
    )
}

impl FixtureFlow {
    fn uses_origin(self) -> bool {
        match self {
            Self::Origin => true,
            #[cfg(feature = "iroh-transport")]
            Self::FirstEnrollment => true,
            _ => false,
        }
    }
}

#[cfg(feature = "iroh-transport")]
#[test]
#[ignore = "requires qualified AOEM and four local resident nodes"]
fn actual_native_atomic_first_enrollment_finalizes_once_and_verifies_offline() -> Result<()> {
    run_native_uca_service_fixture_with_versioned(
        false,
        None,
        None,
        false,
        false,
        FixtureFlow::FirstEnrollment,
    )
}

fn run_native_uca_service_fixture_with_versioned(
    pool_pressure: bool,
    gossip_check: Option<AdmissionFixtureCheck>,
    amount_policy: Option<DirectNovFeePolicy>,
    learn_routes: bool,
    identity_only: bool,
    flow: FixtureFlow,
) -> Result<()> {
    let application_mode = flow == FixtureFlow::ApplicationV3;
    #[cfg(feature = "iroh-transport")]
    let founder_enrollment = matches!(
        flow,
        FixtureFlow::RewardSpendReview
            | FixtureFlow::RewardFinality
            | FixtureFlow::FounderEnrollment
            | FixtureFlow::PhoneReplacement
            | FixtureFlow::PhoneRecovery
    );
    #[cfg(not(feature = "iroh-transport"))]
    let founder_enrollment = false;
    #[cfg(feature = "iroh-transport")]
    let phone_replacement = flow == FixtureFlow::PhoneReplacement;
    #[cfg(not(feature = "iroh-transport"))]
    let phone_replacement = false;
    #[cfg(feature = "iroh-transport")]
    let phone_recovery = matches!(
        flow,
        FixtureFlow::PhoneRecovery
            | FixtureFlow::FounderEnrollment
            | FixtureFlow::RewardFinality
            | FixtureFlow::RewardSpendReview
    );
    #[cfg(not(feature = "iroh-transport"))]
    let phone_recovery = false;
    let library = PathBuf::from(
        std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
            .context("explicit trusted library required")?,
    )
    .canonicalize()?;
    ensure!(
        aoem_bindings::default_host_dll_path().canonicalize()? == library,
        "keygen/library mismatch"
    );
    let runtime = AoemExecFacade::open(&library, AoemExecOpenOptions::default())?;
    #[cfg(all(windows, feature = "isolated-classic-reward"))]
    if flow == FixtureFlow::RewardFinality
        && matches!(
            std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS").as_deref(),
            Ok("ring" | "resume-h1")
        )
    {
        return application::resume_classic(&runtime, &library);
    }
    // Continuation is fail-closed even in builds without the transport
    // fixture. Never fall through to CreateNew for a retained domain.
    ensure!(
        !matches!(
            std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS").as_deref(),
            Ok("ring" | "resume-h1")
        ),
        "ring continuation requires isolated Windows custody"
    );
    #[cfg(all(windows, feature = "isolated-classic-reward"))]
    if flow == FixtureFlow::RewardFinality
        && std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS").as_deref() == Ok("retain-h2")
    {
        // Before creating a domain or generating a key, check the exact
        // fee policy that will be signed into its manifest.
        ensure!(amount_policy.as_ref()==Some(&uca_v2_payment_policy()?),
        "retained Classic issuance requires actual_proportional_private_reward_finality_reopen_and_replay");
    }
    // Protected custody requires real Unix ownership/0700. A checkout on WSL
    // DrvFs may not supply that metadata; use the original platform temp owner
    // rather than weakening custody checks or borrowing a service credential.
    #[cfg(unix)]
    let evidence_root = std::env::temp_dir().join("novovm-uca-native-services");
    #[cfg(not(unix))]
    let evidence_root = std::env::var_os("NOVOVM_UCA_TEST_EVIDENCE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/runtime-rebuild/consensus-tests/uca-native-services")
        });
    let directory = evidence_root.join(format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    std::fs::create_dir_all(&directory)?;
    let directory = config::native_path(&directory.canonicalize()?);
    let _credential = config::test_custody::TestCredentialGuard::new(&directory)?;
    let crypto = AoemConsensusCrypto::new(&runtime)?;
    let node_keys = (0..4)
        .map(|index| config::test_custody::generate_node_keys(&directory, 781, index, &crypto))
        .collect::<Result<Vec<_>>>()?;
    // Provision the isolated founder and first ordinary operator roles before
    // signing the manifest. Keep every validator/transport pair, weight and
    // canonical rotation. This case requires the initial proposers online and
    // authorized; it does not qualify failover to bootstrap-only peers.
    #[cfg(all(feature = "iroh-transport", feature = "genesis-pair-qualification"))]
    let node_keys = if flow == FixtureFlow::RewardFinality
        && std::env::var_os("NOVOVM_TEST_CONSECUTIVE_REWARDS").is_some()
    {
        use novovm_consensus::round_bft::wire::Validator;
        let mut pairs = node_keys;
        let mut members = pairs
            .iter()
            .map(|pair| Validator::new(pair.signer.public_key(), 1))
            .collect::<Result<Vec<_>>>()?;
        let set = ValidatorSet::new(781, 1, 1, members.clone())?;
        for (height, slot) in [(2, 0), (3, 2)] {
            let proposer = set.leader(height, 0)?;
            let index = members
                .iter()
                .position(|m| m.id() == proposer)
                .context("unknown proposer")?;
            members.swap(slot, index);
            pairs.swap(slot, index);
        }
        ensure!(
            ValidatorSet::new(781, 1, 1, members)?.hash() == set.hash(),
            "validator set changed"
        );
        pairs
    } else {
        node_keys
    };
    let (client_identity, _) = config::test_custody::generate_transport_key(
        &directory,
        781,
        "application-client",
        &crypto,
    )?;
    let keygen = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    // Independent: two managers, two spending keys, one shared identity, two
    // recovery keys, two replacement spending keys and a replacement manager.
    let keys = (0..10)
        .map(|_| {
            let pair = keygen.generate_keypair()?;
            Ok((pair.public_key, pair.expanded_secret_key))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut manifest = UcaGenesisManifestV2 {
        genesis: GenesisConfig {
            chain_id: 781,
            validator_epoch: 1,
            protocol_commitment: config::protocol_commitment(),
            genesis_config_commitment: [0; 32],
            // The opt-in offline client checks the wall-clock freshness of a
            // newly initialized isolated chain. Keep the historical fixture clock otherwise.
            timestamp_unix_ms: if flow == FixtureFlow::Numbered || flow.uses_origin() {
                // A real restart with a checkpoint already older than the app's one-hour login policy.
                wall_ms()?
                    .checked_sub(7_200_000)
                    .context("clock predates fixture")?
            } else if std::env::var_os("NOVOVM_UCA_NATIVE_TEST_LIBRARY").is_some() {
                u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?
            } else {
                172_800_500
            },
            validators: (0..4)
                .map(|i| GenesisValidator {
                    public_key: node_keys[i].signer.public_key().to_vec(),
                    transport_public_key: node_keys[i].transport.public_key().to_vec(),
                    weight: 1,
                })
                .collect(),
            allocations: vec![
                GenesisAllocation {
                    account_hex: "0b".repeat(20),
                    amount: "1000".into(),
                },
                // Explicit fixture reserve: issued, but no spend grant. This
                // is not an approved deployment allocation.
                GenesisAllocation {
                    account_hex: "fe".repeat(20),
                    amount: (NOV_FIXED_SUPPLY_BASE_UNITS - 1000).to_string(),
                },
            ],
            policy: amount_policy.clone().unwrap_or_else(policy),
        },
        identities: vec![UcaGenesisIdentityV2 {
            uca_id: IDS[0].into(),
            identity_public_key: keys[4].0.clone(),
            founder_transport_public_key: None,
        }],
        accounts: (0..2)
            .map(|i| {
                Ok(UcaGenesisAccountV2 {
                    uca_id: IDS[0].into(),
                    asset_account: ADDRESSES[i].to_vec(),
                    management_public_key: keys[i].0.clone(),
                    recovery_public_key: Some(keys[i + 5].0.clone()),
                    grants: vec![UcaGenesisGrantV2 {
                        spend_public_key: keys[i + 2].0.clone(),
                        grant: SuppliedAssetSpendGrantV2 {
                            asset: 1,
                            account: ADDRESSES[i].to_vec(),
                            key_ref: spend_key_ref_v1(&keys[i + 2].0)?,
                            authorization_epoch: 1,
                            permits_nov_transfer: true,
                            revoked: false,
                            not_before_height: 1,
                            expires_at_height: 100,
                            max_debit_per_intent: 500,
                            remaining_debit_budget: 1000,
                        },
                    }],
                })
            })
            .collect::<Result<Vec<_>>>()?,
    };
    #[cfg(feature = "iroh-transport")]
    let mut keys = keys;
    #[cfg(feature = "iroh-transport")]
    let founder_operator = if founder_enrollment {
        founder_operator::FounderOperator::from_environment(&library, &directory)?
    } else {
        None
    };
    if founder_enrollment {
        #[cfg(feature = "iroh-transport")]
        if let Some(operator) = &founder_operator {
            keys[4] = (operator.public_key()?, zeroize::Zeroizing::new(Vec::new()));
            manifest.identities[0].identity_public_key = keys[4].0.clone();
        }
        use novovm_protocol::native_economics::GENESIS_ALLOCATION_ATOMS;
        manifest.genesis.protocol_commitment = if phone_recovery {
            config::phone_recovery_genesis_protocol_commitment()
        } else if phone_replacement {
            config::phone_replacement_genesis_protocol_commitment()
        } else {
            config::economic_genesis_protocol_commitment()
        };
        if phone_recovery {
            manifest.identities[0].founder_transport_public_key =
                Some(manifest.genesis.validators[0].transport_public_key.clone());
        }
        manifest.genesis.timestamp_unix_ms = wall_ms()?;
        for allocation in &mut manifest.genesis.allocations {
            allocation.amount = GENESIS_ALLOCATION_ATOMS.to_string();
        }
        let key_ref = novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1(
            novovm_adapter_api::UcaKeyAlgo::Mldsa65,
            &keys[4].0,
        );
        manifest.identities[0].uca_id =
            novovm_exec::uca_registration::registration_identity_from_key_ref(&key_ref);
        manifest.accounts.truncate(1);
        manifest.accounts[0].asset_account = vec![1; 32];
        manifest.genesis.allocations[0].account_hex = "01".repeat(32);
        manifest.genesis.allocations[1].account_hex = "02".repeat(32);
        manifest.accounts[0].uca_id = manifest.identities[0].uca_id.clone();
        manifest.accounts[0].grants.clear();
    }
    let version = if application_mode { 3 } else { 2 };
    let domain = manifest.signing_domain_for_version(version)?;
    let approval_keys = keys
        .iter()
        .map(|(p, s)| (p.as_slice(), s.as_slice()))
        .collect::<Vec<_>>();
    #[cfg(feature = "iroh-transport")]
    let operator_material = founder_operator
        .as_ref()
        .map(|operator| {
            operator.approve_and_sign(
                &directory,
                &runtime,
                &manifest,
                &keys,
                &node_keys[0].transport_path,
            )
        })
        .transpose()?;
    #[cfg(feature = "iroh-transport")]
    let operator_approvals = operator_material
        .as_ref()
        .map(|(approvals, _)| approvals.clone());
    #[cfg(not(feature = "iroh-transport"))]
    let operator_approvals: Option<Vec<_>> = None;
    let approvals = if let Some(approvals) = operator_approvals {
        approvals
    } else if application_mode {
        let plan = manifest.prepare_approvals_for_version(version)?;
        let signer = runtime.mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)?;
        plan.subjects()
            .map(|(subject, public)| {
                let (_, secret) = approval_keys
                    .iter()
                    .find(|(key, _)| *key == public)
                    .context("application fixture lacks subject-purpose key")?;
                Ok(config::uca_genesis::UcaGenesisApprovalV2 {
                    subject: subject.clone(),
                    signature: signer.sign(
                        public,
                        secret,
                        &plan.signing_bytes(subject)?,
                        plan.signing_context(),
                    )?,
                })
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        approve_manifest(&runtime, &manifest, &approval_keys)?
    };
    let (material, founder_notes) = if founder_enrollment && phone_recovery {
        use config::uca_genesis::tests::{private_notes_with_views, review_notes};
        let signer = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let management = novovm_exec::pq_signature::MldsaKeyPair {
            public_key: keys[0].0.clone(),
            expanded_secret_key: keys[0].1.clone(),
        };
        let treasury_key = signer.generate_keypair()?;
        let (notes, views) = private_notes_with_views(
            &signer,
            manifest.genesis.chain_id,
            domain,
            &management,
            &treasury_key,
        )?;
        let (_, first) = review_notes(&manifest, version, &runtime, domain, &approvals, &notes)?;
        let material = config::uca_startup_tests::private_material_for_notes(
            &manifest, domain, approvals, &first, &notes, &views,
        )?;
        (material, Some((notes.0, views, notes.1)))
    } else {
        let initial = if application_mode {
            manifest.compile_for_version(version, &runtime, domain, &approvals)?
        } else {
            manifest.compile(&runtime, domain, &approvals)?
        };
        let material = UcaInitializationConfigV2 {
            #[cfg(all(test, feature = "genesis-pair-qualification"))]
            qualification_pair: None,
            version,
            pages: vec![],
            identities: manifest.identities.clone(),
            accounts: manifest.accounts.clone(),
            approvals,
            expected_signing_domain: domain,
            expected_initial_root: initial.state().root(),
            expected_final_commitment: initial.final_commitment(),
        };
        (material, None)
    };
    let initial_root = material.expected_initial_root;
    #[cfg(not(feature = "iroh-transport"))]
    let _ = founder_notes;
    let mut genesis = manifest.genesis;
    genesis.genesis_config_commitment = domain;
    println!(
        "UCA original native service evidence={}",
        directory.display()
    );
    let (reserved, mut configs) =
        loopback_configs(&directory, &library, &genesis, &material, flow, |i| {
            (
                &node_keys[i].validator_path,
                &node_keys[i].transport_path,
                node_keys[i].signer.public_key(),
            )
        })?;
    #[cfg(feature = "iroh-transport")]
    if genesis.protocol_commitment == config::phone_recovery_genesis_protocol_commitment() {
        let missing = configs[0].clone();
        let expected = "V14 requires NOVONET identity or bootstrap configuration";
        let original_database = missing.database.clone();
        let error = ResidentNode::start(missing.clone(), StartMode::CreateNew)
            .err()
            .context("unguarded V14 resident startup")?;
        ensure!(format!("{error:#}").contains(expected), "{error:#}");
        let transport =
            UdpTransport::bind_for_chain(NodeId(0), "127.0.0.1:0", missing.genesis.chain_id)?;
        let error = ResidentNode::start_on_transport(missing, StartMode::CreateNew, transport)
            .err()
            .context("unguarded V14 supplied-transport startup")?;
        ensure!(format!("{error:#}").contains(expected), "{error:#}");
        ensure!(
            !original_database.exists(),
            "missing V14 config opened the database"
        );

        for (index, cfg) in configs.iter_mut().enumerate() {
            let bootstrap = directory.join(format!("node-{index}-novonet.json"));
            std::fs::write(
                &bootstrap,
                serde_json::to_vec(&serde_json::json!({
                    "relays": [], "nameserver": "127.0.0.1", "bind_address": "127.0.0.1:0",
                    "public_record_file": directory.join(format!("node-{index}-discovery.json")),
                    "peer_records": [], "discovery": true, "uca_bootstrap_only": true,
                    "fallback_after_ms": 1000, "retry_ms": 500, "udp_recovery_ms": 2000
                }))?,
            )?;
            cfg.novonet_config_file = Some(bootstrap);
        }
    }
    // Model the public node's stale/private peer candidates using distinct
    // reserved sockets which never respond. Other nodes still dial its real
    // address. Only the configured ML-DSA peer's actual authenticated source
    // can make this node publish and answer all-four final receipt queries.
    let _unreachable_candidates = if learn_routes {
        let reserved = (0..3)
            .map(|_| UdpSocket::bind("127.0.0.1:0"))
            .collect::<std::io::Result<Vec<_>>>()?;
        for (peer, socket) in configs[0].peers.iter_mut().zip(&reserved) {
            peer.address = socket.local_addr()?;
        }
        configs[0].learn_authenticated_peer_routes = true;
        reserved
    } else {
        Vec::new()
    };
    drop(reserved);
    let mut nodes = start(&configs, StartMode::CreateNew)?;
    let validators = nodes[0].node.validators.clone();
    let ingress = (0..4)
        .find(|i| !nodes[*i].node.controller.is_local_leader().unwrap())
        .context("nonleader ingress missing")?;
    let mut clients = configs
        .iter()
        .map(|config| connect(config, validators.clone(), client_identity.clone()))
        .collect::<Result<Vec<_>>>()?;
    #[cfg(feature = "iroh-transport")]
    if founder_enrollment {
        return application::run_founder(
            &runtime,
            &configs,
            &keys,
            nodes,
            clients,
            client_identity,
            operator_material.map(|(_, signed)| signed),
            founder_notes,
            flow,
        );
    }
    if application_mode {
        return application::run(
            &runtime,
            &configs,
            &keys,
            nodes,
            clients,
            ingress,
            client_identity,
        );
    }
    if identity_only {
        use novovm_protocol::native_query::{
            ApplicationGrantStateV1, IdentityStateV1, IdentityStatusV1, QueryError, UcaIdentityIdV1,
        };
        use novovm_protocol::uca_application::ApplicationGrantSelectorV1;
        let selector = |identity: &str, chain_id, genesis| -> Result<Query> {
            Ok(Query::UcaIdentity {
                identity: UcaIdentityIdV1::new(identity).map_err(anyhow::Error::msg)?,
                chain_id,
                genesis,
            })
        };
        let expected_ref =
            novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1(
                novovm_adapter_api::UcaKeyAlgo::Mldsa65,
                &keys[4].0,
            );
        let application = |identity: &str, chain_id, genesis| -> Result<Query> {
            Ok(Query::UcaApplicationGrant {
                selector: ApplicationGrantSelectorV1 {
                    chain_id,
                    genesis,
                    identity: UcaIdentityIdV1::new(identity).map_err(anyhow::Error::msg)?,
                    application: [7; 32],
                    service: [8; 32],
                    device: [9; 32],
                },
            })
        };
        for client in &mut clients {
            for (identity, present) in [(IDS[0], true), (IDS[1], false)] {
                let deadline = Instant::now() + TIMEOUT;
                loop {
                    ensure!(Instant::now() < deadline, "identity observation timeout");
                    match query(
                        &mut nodes,
                        client,
                        selector(identity, genesis.chain_id, domain)?,
                    )? {
                        Answer::UcaIdentity(IdentityStateV1::Pending) => {}
                        Answer::UcaIdentity(IdentityStateV1::Present(view)) if present => {
                            assert_eq!(view.primary_key_ref.as_slice(), expected_ref);
                            assert_eq!(view.status, IdentityStatusV1::Active);
                            assert_eq!(view.state_root, initial_root);
                            assert_eq!(view.height, 0);
                            break;
                        }
                        Answer::UcaIdentity(IdentityStateV1::Missing { state_root, height })
                            if !present =>
                        {
                            assert_eq!(state_root, initial_root);
                            assert_eq!(height, 0);
                            break;
                        }
                        other => anyhow::bail!("unexpected identity observation {other:?}"),
                    }
                }
            }
            for wrong in [
                selector(IDS[0], genesis.chain_id + 1, domain)?,
                selector(IDS[0], genesis.chain_id, [99; 32])?,
                application(IDS[0], genesis.chain_id + 1, domain)?,
                application(IDS[0], genesis.chain_id, [99; 32])?,
            ] {
                assert_eq!(
                    query(&mut nodes, client, wrong)?,
                    Answer::Error(QueryError::Unavailable)
                );
            }
            // The original registered identity has NO application grant. Never
            // turn successful transport/identity authentication into permission.
            for (identity, identity_present) in [(IDS[0], true), (IDS[1], false)] {
                let deadline = Instant::now() + TIMEOUT;
                loop {
                    ensure!(Instant::now() < deadline, "application observation timeout");
                    match query(
                        &mut nodes,
                        client,
                        application(identity, genesis.chain_id, domain)?,
                    )? {
                        Answer::UcaApplicationGrant(ApplicationGrantStateV1::Pending) => {}
                        Answer::UcaApplicationGrant(ApplicationGrantStateV1::Missing {
                            state_root,
                            height,
                        }) if identity_present => {
                            assert_eq!((state_root, height), (initial_root, 0));
                            break;
                        }
                        Answer::UcaApplicationGrant(ApplicationGrantStateV1::IdentityMissing {
                            state_root,
                            height,
                        }) if !identity_present => {
                            assert_eq!((state_root, height), (initial_root, 0));
                            break;
                        }
                        other => anyhow::bail!("unexpected application observation {other:?}"),
                    }
                }
            }
        }
        for node in nodes {
            node.node.shutdown()?;
        }
        // This test does not issue app grants, spend assets or modify an existing identity.
        return Ok(());
    }
    let intent =
        |payer: usize, recipient: usize, amount: u128, epoch: u64| -> Result<AssetSpendIntentV3> {
            Ok(AssetSpendIntentV3 {
                authority: novovm_protocol::uca_spend::AssetSpendAuthorityV3::DelegatedGrant,
                asset: 1,
                authority_update: None,
                recipient_creation: None,
                chain_id: genesis.chain_id,
                genesis: domain,
                payer: ADDRESSES[payer].to_vec(),
                authorization_epoch: epoch,
                spend_key_ref: spend_key_ref_v1(&keys[payer + 2].0)?,
                recipient: ADDRESSES[recipient].to_vec(),
                amount,
                max_fee: 50,
                nonce: 0,
                not_before_height: 1,
                expires_at_height: 100,
            })
        };
    let signer = runtime.asset_spend_signer_v3()?;
    let transfer = signer.sign(intent(0, 1, 100, 1)?, &keys[2].0, &keys[2].1)?;
    if matches!(
        flow,
        FixtureFlow::ActivationV2 | FixtureFlow::Numbered | FixtureFlow::Pressure
    ) || flow.uses_origin()
    {
        assert_eq!(configs[0].uca_initialization.as_ref().unwrap().version, 2);
        assert!(!nodes[0].supports_application());
        send(&mut nodes, &mut clients[ingress], &transfer, 0, 1)?;
        let finalized = receipt(&mut nodes, &mut clients[ingress], &transfer)?;
        fee(finalized, 1, 1)?;
        return application::activate_v2(
            &runtime,
            &configs,
            nodes,
            clients,
            client_identity,
            flow,
            (&keys[4].0, &keys[4].1),
        );
    }
    let make_batch = |spends: &[SignedAssetSpendV3]| -> Result<Arc<AssetSpendBatchV3>> {
        let raws = spends
            .iter()
            .map(|spend| spend.encode().map_err(anyhow::Error::msg))
            .collect::<Result<Vec<_>>>()?;
        Ok(Arc::new(AssetSpendBatchV3::from_raw(
            &raws,
            AssetSpendBatchLimitsV3 {
                transactions: 3,
                transaction_bytes: MAX_SIGNED_SPEND_BYTES,
                body_bytes: 3 * MAX_SIGNED_SPEND_BYTES,
            },
        )?))
    };
    let mut prefix = Vec::new();
    for nonce in 1..=1 {
        let mut next = intent(0, 1, 1, 1)?;
        next.nonce = nonce;
        prefix.push(signer.sign(next, &keys[2].0, &keys[2].1)?);
    }
    prefix.push(transfer.clone()); // Entire final chunk is an exact cache hit.
    if matches!(
        &gossip_check,
        Some(AdmissionFixtureCheck::ColdPendingRecovery)
    ) {
        let batch = make_batch(std::slice::from_ref(&transfer))?.encode()?;
        let path = directory.join("cold-pending.nuapfl");
        std::fs::write(&path, &batch)?;
        let pin = Sha256::digest(&batch).into();
        assert!(rpc::PendingAssetRecovery::load(StartMode::CreateNew, &path, pin).is_err());
        assert!(rpc::PendingAssetRecovery::load(StartMode::Existing, &path, [0; 32]).is_err());
        for node in nodes {
            node.node.shutdown()?;
        }
        let mut reopened = start(&configs[..1], StartMode::Existing)?;
        let mut observer = connect(
            &configs[0],
            reopened[0].node.validators.clone(),
            client_identity.clone(),
        )?;
        let hash = Sha256::digest(transfer.intent.signing_bytes()?).into();
        assert!(matches!(
            query(&mut reopened, &mut observer, Query::Receipt { hash })?,
            Answer::Receipt {
                state: ReceiptState::NotRecent,
                ..
            }
        ));
        reopened.pop().unwrap().node.shutdown()?;
        let mut reopened = start(&configs[..1], StartMode::Existing)?;
        let mut observer = connect(
            &configs[0],
            reopened[0].node.validators.clone(),
            client_identity,
        )?;
        let mut recovery = Some(rpc::PendingAssetRecovery::load(
            StartMode::Existing,
            &path,
            pin,
        )?);
        let report = reopened[0]
            .poll_pending_asset_recovery(&mut recovery, Instant::now())?
            .context("empty cold store must not need another replay tick")?;
        assert!(recovery.is_none());
        assert_eq!(
            report["recovered_pending_hashes"],
            serde_json::json!([rpc::hex(&hash)])
        );
        assert_eq!(report["finalized"], false);
        assert!(matches!(
            query(&mut reopened, &mut observer, Query::Receipt { hash })?,
            Answer::Receipt {
                state: ReceiptState::Received,
                indexed_height: 0
            }
        ));
        assert_eq!(std::fs::read(&path)?, batch);
        reopened.pop().unwrap().node.shutdown()?;
        return Ok(());
    }
    if let Some(AdmissionFixtureCheck::Gossip(check)) = gossip_check {
        let mut signed = vec![transfer.clone(), prefix[0].clone()];
        for nonce in 2..4 {
            let mut next = intent(0, 1, 1, 1)?;
            next.nonce = nonce;
            signed.push(signer.sign(next, &keys[2].0, &keys[2].1)?);
        }
        signed.push(signer.sign(intent(1, 0, 1, 1)?, &keys[3].0, &keys[3].1)?);
        let checked = check(&mut nodes, &signed);
        for node in nodes {
            node.node.shutdown()?;
        }
        return checked;
    }
    if pool_pressure {
        nodes[ingress].prepare_uca_pool_backpressure_for_test(
            make_batch(std::slice::from_ref(&transfer))?,
            make_batch(&prefix)?,
        )?;
        // No client resend or direct pool release. The original selector,
        // consensus and published projection must free the accepted prefix.
        let mut receipts = Vec::new();
        for client in &mut clients {
            let first = receipt(&mut nodes, client, &transfer)?;
            let second = receipt(&mut nodes, client, &prefix[0])?;
            fee(first, 1, 1)?;
            fee(second, 2, 2)?;
            receipts.push((first, second));
        }
        ensure!(receipts.iter().all(|value| value == &receipts[0]));
        let deadline = Instant::now() + TIMEOUT;
        while nodes[ingress].status()["pending"] != 0
            || nodes[ingress].status()["rpc_authentication"]["uca_authority_pending"] != false
        {
            ensure!(
                Instant::now() < deadline,
                "pool pressure suffix failed to drain"
            );
            tick(&mut nodes)?;
        }
        nodes[ingress].assert_uca_pool_backpressure_recovered_for_test()?;
        let before = clients
            .iter_mut()
            .map(|client| state(&mut nodes, client, &prefix[0].intent, 0, 1))
            .collect::<Result<Vec<_>>>()?;
        ensure!(before.iter().all(|value| value == &before[0]));
        ensure!(before[0].next_nonce == 2);
        drop(clients);
        for node in nodes {
            node.node.shutdown()?;
        }
        let mut nodes = start(&configs, StartMode::Existing)?;
        let mut clients = configs
            .iter()
            .map(|config| connect(config, validators.clone(), client_identity.clone()))
            .collect::<Result<Vec<_>>>()?;
        for (index, client) in clients.iter_mut().enumerate() {
            assert_eq!(receipt(&mut nodes, client, &transfer)?, receipts[index].0);
            assert_eq!(receipt(&mut nodes, client, &prefix[0])?, receipts[index].1);
            assert_eq!(
                state(&mut nodes, client, &prefix[0].intent, 0, 1)?,
                before[index]
            );
        }
        drop(clients);
        for node in nodes {
            node.node.shutdown()?;
        }
        println!("NUAS retained-byte pool pressure: accepted prefix published, waiting row recaptured at new parent and published without resend; four-node receipts/state and cold recovery equal");
        return Ok(());
    }
    let mut bad = signer.sign(intent(0, 1, 1, 1)?, &keys[2].0, &keys[2].1)?;
    bad.signature[0] ^= 1;
    let next_valid = (2..4)
        .map(|nonce| {
            let mut next = intent(0, 1, 1, 1)?;
            next.nonce = nonce;
            signer
                .sign(next, &keys[2].0, &keys[2].1)
                .map_err(anyhow::Error::msg)
        })
        .collect::<Result<Vec<_>>>()?;
    println!("UCA overlap/cached-tail/ready-pool selection counterexample");
    nodes[ingress].assert_uca_overlap_body_boundaries_for_test(
        make_batch(std::slice::from_ref(&transfer))?,
        make_batch(&prefix)?,
        make_batch(&[bad.clone(), bad])?,
        make_batch(&next_valid)?,
    )?;
    // Admission/selection cannot publish: no quorum, reset, deletion or
    // fabricated authorization. Reopen the SAME original genesis
    // databases before the existing real UDP/respend/recovery acceptance.
    drop(clients);
    drop(nodes);
    let mut nodes = start(&configs, StartMode::Existing)?;
    let mut clients = configs
        .iter()
        .map(|config| connect(config, validators.clone(), client_identity.clone()))
        .collect::<Result<Vec<_>>>()?;
    let mut tampered = transfer.clone();
    tampered.signature[0] ^= 1;
    let stale = signer.sign(intent(0, 1, 100, 2)?, &keys[2].0, &keys[2].1)?;
    for rejected in [&tampered, &stale] {
        let baseline = match query(&mut nodes, &mut clients[ingress], Query::Status)? {
            Answer::Status(s) => s.rejected_inputs,
            other => anyhow::bail!("status {other:?}"),
        };
        send(&mut nodes, &mut clients[ingress], rejected, 0, 1)?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(Instant::now() < deadline, "invalid NUAS not rejected");
            if let Answer::Status(s) = query(&mut nodes, &mut clients[ingress], Query::Status)? {
                ensure!(
                    s.height == 0 && s.pending == 0,
                    "invalid input created state/work"
                );
                if s.rejected_inputs > baseline {
                    break;
                }
            }
        }
    }
    send(&mut nodes, &mut clients[ingress], &transfer, 0, 1)?;
    let first = clients
        .iter_mut()
        .map(|client| receipt(&mut nodes, client, &transfer))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        first.iter().all(|r| r == &first[0]),
        "first receipts differ"
    );
    let first_fee = fee(first[0], 1, 1)?;
    let respend = signer.sign(intent(1, 0, 40, 1)?, &keys[3].0, &keys[3].1)?;
    send(&mut nodes, &mut clients[ingress], &respend, 1, 0)?;
    let second = clients
        .iter_mut()
        .map(|client| receipt(&mut nodes, client, &respend))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        second.iter().all(|r| r == &second[0]),
        "second receipts differ"
    );
    let second_fee = fee(second[0], 2, 1)?;
    let mut before = Vec::new();
    for client in &mut clients {
        let alice = state(&mut nodes, client, &transfer.intent, 0, 1)?;
        let bob = state(&mut nodes, client, &respend.intent, 1, 0)?;
        ensure!(
            alice.height == 2 && bob.height == 2 && alice.state_root == bob.state_root,
            "mixed published roots"
        );
        ensure!(
            alice.next_nonce == 1 && bob.next_nonce == 1,
            "account nonce differs"
        );
        ensure!(
            alice.remaining_debit_budget == 1000 - 100 - first_fee
                && bob.remaining_debit_budget == 1000 - 40 - second_fee,
            "grant consumption differs"
        );
        ensure!(
            alice.payer_balance == 940 - first_fee
                && bob.payer_balance == 60 - second_fee
                && alice.recipient_balance == bob.payer_balance
                && bob.recipient_balance == alice.payer_balance,
            "debit/credit or respend mismatch"
        );
        before.push((alice, bob));
    }
    ensure!(
        before.iter().all(|s| s == &before[0]),
        "four-node UCA state differs"
    );
    // Exact already-published bytes cannot consume a second nonce or budget.
    send(&mut nodes, &mut clients[ingress], &transfer, 0, 1)?;
    assert_eq!(
        receipt(&mut nodes, &mut clients[ingress], &transfer)?,
        first[0]
    );
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    let mut nodes = start(&configs, StartMode::Existing)?;
    let mut clients = configs
        .iter()
        .map(|config| connect(config, validators.clone(), client_identity.clone()))
        .collect::<Result<Vec<_>>>()?;
    for (index, client) in clients.iter_mut().enumerate() {
        assert_eq!(receipt(&mut nodes, client, &transfer)?, first[0]);
        assert_eq!(receipt(&mut nodes, client, &respend)?, second[0]);
        let after = (
            state(&mut nodes, client, &transfer.intent, 0, 1)?,
            state(&mut nodes, client, &respend.intent, 1, 0)?,
        );
        assert_eq!(after, before[index]);
    }

    if let Some(p) = &amount_policy {
        let m = p.amount_fee_v3.as_ref().unwrap();
        let expected = if m.minimum_fee_units == 0 {
            (1, 1)
        } else {
            (7, 5)
        };
        ensure!(
            (first_fee, second_fee) == expected,
            "proportional respend fee differs from explicit bounded/unbounded fixture"
        );
        drop(clients);
        for node in nodes {
            node.node.shutdown()?;
        }
        println!("proportional fee: four original services/DBs, durable receipts, respend, exact replay and cold recovery passed; no deployment or TPS claim");
        return Ok(());
    }

    // Continue on these SAME recovered databases. Every management/recovery
    // transition is signed by its independent account-purpose key, submitted
    // through the original UDP client, confirmed by the four original journals
    // and observed through the existing typed published-state query.
    let refs = keys
        .iter()
        .map(|(public, _)| spend_key_ref_v1(public).map_err(anyhow::Error::msg))
        .collect::<Result<Vec<_>>>()?;
    let replacement_grant = |key: usize, budget: u128| AssetGrantConfigV2 {
        key_ref: refs[key],
        permits_nov_transfer: true,
        not_before_height: 1,
        expires_at_height: 100,
        max_debit_per_intent: 100,
        remaining_debit_budget: budget,
    };
    let management = |epoch: u64,
                      nonce: u64,
                      key: usize,
                      use_recovery: bool,
                      active: bool,
                      grants: Vec<AssetGrantConfigV2>|
     -> Result<SignedAssetSpendV3> {
        let mut action = intent(0, 0, 0, epoch)?;
        action.nonce = nonce;
        action.spend_key_ref = refs[key];
        action.authority = novovm_protocol::uca_spend::AssetSpendAuthorityV3::Controller;
        action.authority_update = Some(AssetAuthorityUpdateV2 {
            use_recovery,
            next_epoch: epoch + 1,
            active,
            management_key_ref: refs[9],
            recovery_key_ref: Some(refs[5]),
            grants,
        });
        signer.sign(action, &keys[key].0, &keys[key].1)
    };
    let rotate = management(1, 1, 0, false, true, vec![replacement_grant(7, 200)])?;
    let rotated_receipt = publish(&mut nodes, &mut clients, ingress, &rotate)?;
    let rotate_fee = fee(rotated_receipt, 3, 2)?;
    let mut new_spend_intent = intent(0, 1, 10, 2)?;
    new_spend_intent.nonce = 2;
    new_spend_intent.spend_key_ref = refs[7];
    let new_spend = signer.sign(new_spend_intent, &keys[7].0, &keys[7].1)?;
    let rotated = account_views(&mut nodes, &mut clients, &new_spend.intent, &respend.intent)?;
    for (alice, bob) in &rotated {
        ensure!(
            alice.height == 3
                && alice.current_spend_epoch == 2
                && alice.account_active
                && alice.management_key_ref == refs[9]
                && alice.recovery_key_ref == Some(refs[5])
                && alice.next_nonce == 2
                && alice.grant_epoch == 2
                && alice.remaining_debit_budget == 200
                && alice.payer_balance == before[0].0.payer_balance - rotate_fee
                && bob.next_nonce == 1
                && bob.remaining_debit_budget == before[0].1.remaining_debit_budget
                && bob.payer_balance == before[0].1.payer_balance,
            "published manager rotation changed wrong account or consumed spend budget"
        );
    }
    let mut old_spend_intent = new_spend.intent.clone();
    old_spend_intent.spend_key_ref = refs[2];
    let revoked = signer.sign(old_spend_intent, &keys[2].0, &keys[2].1)?;
    reject_unchanged(
        &mut nodes,
        &mut clients,
        ingress,
        &revoked,
        (&new_spend.intent, &respend.intent),
    )?;
    // Obsolete manager, another asset's manager under the SAME UCA, and the
    // UCA identity key cannot acquire this concrete account's authority.
    for key in [0, 1, 4] {
        let wrong = management(2, 2, key, false, false, vec![])?;
        reject_unchanged(
            &mut nodes,
            &mut clients,
            ingress,
            &wrong,
            (&new_spend.intent, &respend.intent),
        )?;
    }
    let new_spend_receipt = publish(&mut nodes, &mut clients, ingress, &new_spend)?;
    let new_spend_fee = fee(new_spend_receipt, 4, 3)?;
    let spent = account_views(&mut nodes, &mut clients, &new_spend.intent, &respend.intent)?;
    for (alice, bob) in &spent {
        ensure!(
            alice.height == 4
                && alice.next_nonce == 3
                && alice.remaining_debit_budget == 200 - 10 - new_spend_fee
                && alice.payer_balance == rotated[0].0.payer_balance - 10 - new_spend_fee
                && bob.payer_balance == rotated[0].1.payer_balance + 10
                && bob.next_nonce == 1,
            "replacement key did not spend with continuous account nonce"
        );
    }
    let mut cross_account_intent = intent(1, 0, 1, 1)?;
    cross_account_intent.nonce = 1;
    cross_account_intent.spend_key_ref = refs[7];
    let cross_account = signer.sign(cross_account_intent, &keys[7].0, &keys[7].1)?;
    reject_unchanged(
        &mut nodes,
        &mut clients,
        ingress,
        &cross_account,
        (&new_spend.intent, &respend.intent),
    )?;
    let freeze = management(2, 3, 9, false, false, vec![])?;
    let freeze_receipt = publish(&mut nodes, &mut clients, ingress, &freeze)?;
    let freeze_fee = fee(freeze_receipt, 5, 4)?;
    let frozen = account_views(&mut nodes, &mut clients, &new_spend.intent, &respend.intent)?;
    for (alice, bob) in &frozen {
        ensure!(
            alice.height == 5
                && !alice.account_active
                && alice.current_spend_epoch == 3
                && alice.next_nonce == 4
                && alice.management_key_ref == refs[9]
                && alice.recovery_key_ref == Some(refs[5])
                && alice.payer_balance == spent[0].0.payer_balance - freeze_fee
                && alice.remaining_debit_budget == spent[0].0.remaining_debit_budget
                && bob.payer_balance == spent[0].1.payer_balance
                && bob.next_nonce == 1,
            "freeze authority/fees/nonce were not atomically published"
        );
    }
    let mut frozen_spend_intent = new_spend.intent.clone();
    frozen_spend_intent.authorization_epoch = 3;
    frozen_spend_intent.nonce = 4;
    let frozen_spend = signer.sign(frozen_spend_intent, &keys[7].0, &keys[7].1)?;
    reject_unchanged(
        &mut nodes,
        &mut clients,
        ingress,
        &frozen_spend,
        (&new_spend.intent, &respend.intent),
    )?;
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    let mut nodes = start(&configs, StartMode::Existing)?;
    let mut clients = configs
        .iter()
        .map(|config| connect(config, validators.clone(), client_identity.clone()))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(
        account_views(&mut nodes, &mut clients, &new_spend.intent, &respend.intent)?,
        frozen,
        "cold restart lost the published frozen authority"
    );
    for client in &mut clients {
        assert_eq!(receipt(&mut nodes, client, &rotate)?, rotated_receipt);
        assert_eq!(receipt(&mut nodes, client, &new_spend)?, new_spend_receipt);
        assert_eq!(receipt(&mut nodes, client, &freeze)?, freeze_receipt);
    }
    // Recovery is the configured ASSET recovery key, never identity recovery,
    // another account's recovery key or an obsolete spending key.
    for key in [4, 6, 7] {
        let wrong = management(3, 4, key, true, true, vec![replacement_grant(8, 150)])?;
        reject_unchanged(
            &mut nodes,
            &mut clients,
            ingress,
            &wrong,
            (&new_spend.intent, &respend.intent),
        )?;
    }
    let recover = management(3, 4, 5, true, true, vec![replacement_grant(8, 150)])?;
    let recovery_receipt = publish(&mut nodes, &mut clients, ingress, &recover)?;
    let recovery_fee = fee(recovery_receipt, 6, 5)?;
    let mut recovered_spend_intent = intent(0, 1, 7, 4)?;
    recovered_spend_intent.nonce = 5;
    recovered_spend_intent.spend_key_ref = refs[8];
    let recovered_spend = signer.sign(recovered_spend_intent, &keys[8].0, &keys[8].1)?;
    let recovered = account_views(
        &mut nodes,
        &mut clients,
        &recovered_spend.intent,
        &respend.intent,
    )?;
    for (alice, bob) in &recovered {
        ensure!(
            alice.height == 6
                && alice.account_active
                && alice.current_spend_epoch == 4
                && alice.next_nonce == 5
                && alice.management_key_ref == refs[9]
                && alice.recovery_key_ref == Some(refs[5])
                && alice.grant_epoch == 4
                && alice.remaining_debit_budget == 150
                && alice.payer_balance == frozen[0].0.payer_balance - recovery_fee
                && bob.payer_balance == frozen[0].1.payer_balance
                && bob.next_nonce == 1,
            "asset recovery reset nonce, charged spend budget or changed another account"
        );
    }
    let mut obsolete_after_recovery = recovered_spend.intent.clone();
    obsolete_after_recovery.spend_key_ref = refs[7];
    let obsolete_after_recovery = signer.sign(obsolete_after_recovery, &keys[7].0, &keys[7].1)?;
    reject_unchanged(
        &mut nodes,
        &mut clients,
        ingress,
        &obsolete_after_recovery,
        (&recovered_spend.intent, &respend.intent),
    )?;
    let recovered_spend_receipt = publish(&mut nodes, &mut clients, ingress, &recovered_spend)?;
    let recovered_spend_fee = fee(recovered_spend_receipt, 7, 6)?;
    let lifecycle_before = account_views(
        &mut nodes,
        &mut clients,
        &recovered_spend.intent,
        &respend.intent,
    )?;
    let lifecycle_receipts = [
        (&rotate, rotated_receipt),
        (&new_spend, new_spend_receipt),
        (&freeze, freeze_receipt),
        (&recover, recovery_receipt),
        (&recovered_spend, recovered_spend_receipt),
    ];
    for (alice, bob) in &lifecycle_before {
        ensure!(
            alice.height == 7
                && alice.next_nonce == 6
                && alice.current_spend_epoch == 4
                && alice.account_active
                && alice.remaining_debit_budget == 150 - 7 - recovered_spend_fee
                && alice.payer_balance
                    == 923
                        - first_fee
                        - rotate_fee
                        - new_spend_fee
                        - freeze_fee
                        - recovery_fee
                        - recovered_spend_fee
                && bob.payer_balance == 77 - second_fee
                && bob.remaining_debit_budget == 1000 - 40 - second_fee
                && bob.next_nonce == 1,
            "durable lifecycle fees, nonce, balances or budgets differ"
        );
    }
    for (signed, expected) in &lifecycle_receipts {
        send(&mut nodes, &mut clients[ingress], signed, 0, 0)?;
        assert_eq!(
            receipt(&mut nodes, &mut clients[ingress], signed)?,
            *expected
        );
    }
    assert_eq!(
        account_views(
            &mut nodes,
            &mut clients,
            &recovered_spend.intent,
            &respend.intent
        )?,
        lifecycle_before,
        "published authority replay consumed nonce/fees or reset grant budget"
    );
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    let mut nodes = start(&configs, StartMode::Existing)?;
    let mut clients = configs
        .iter()
        .map(|config| connect(config, validators.clone(), client_identity.clone()))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(
        account_views(
            &mut nodes,
            &mut clients,
            &recovered_spend.intent,
            &respend.intent
        )?,
        lifecycle_before,
        "cold lifecycle authority, fees, nonce, balances or budgets differ"
    );
    for client in &mut clients {
        assert_eq!(receipt(&mut nodes, client, &transfer)?, first[0]);
        assert_eq!(receipt(&mut nodes, client, &respend)?, second[0]);
        for (signed, expected) in &lifecycle_receipts {
            assert_eq!(receipt(&mut nodes, client, signed)?, *expected);
        }
    }
    std::fs::write(
        directory.join("report.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "real_services":4, "real_databases":4, "processes":1, "machines":1,
            "transport":"original NovoRUDP/APFL application and validator sockets", "single_submission_ingress":ingress,
            "http":false, "direct_transaction_injection":false, "first":first, "second":second,
            "state_before_and_after":before, "invalid_signature_rejected":true, "wrong_authorization_epoch_rejected":true,
            "published_replay_unchanged":true, "cold_restart":true, "TPS_acceptance":false, "production_activation":false,
            "authenticated_peer_route_learning":learn_routes,
            "asset_lifecycle": {
                "rotate":rotated_receipt, "replacement_key_spend":new_spend_receipt,
                "freeze":freeze_receipt, "recover":recovery_receipt, "recovered_key_spend":recovered_spend_receipt,
                "frozen_state_before_and_after_restart":frozen,
                "final_state_before_and_after_restart":lifecycle_before,
                "revoked_key_rejected":true, "old_manager_rejected":true,
                "same_identity_cross_account_spend_rejected":true,
                "identity_and_other_account_authority_rejected":true,
                "identity_and_other_account_recovery_rejected":true,
                "rejected_inputs_no_fee_nonce_or_authority_change":true,
                "original_journal_durable_queries":true, "published_management_replay_unchanged":true,
                "forced_crash_during_management_publish":false, "offline_management_catchup":false,
            },
        }))?,
    )?;
    drop(clients);
    for node in nodes {
        node.node.shutdown()?;
    }
    println!("NUAS original application -> four original services/DBs -> durable transfer/respend, manager and spend-key rotation, freeze/recovery, rejected cross-account/identity authority -> repeated cold state/receipt equality; no HTTP, no direct input, no forced publish crash, no offline management catchup, no TPS claim");
    Ok(())
}

#[test]
fn enrollment_fee_policy_matches_private_payment_rules() -> Result<()> {
    use crate::native_pipeline::consensus::business_activation::PrivateNovPaymentActivationProfileV1;
    use novovm_protocol::{native_economics::NOV_ATOMS_PER_NOV, native_query::AccountId};
    // Fee checks only. No proof geometry is enabled by this test.
    let profile = PrivateNovPaymentActivationProfileV1 {
        fee_vault: AccountId::Bytes32([2; 32]),
        payer_bytes: 32,
        recipient_bytes: 32,
        input_path_depths: vec![8],
        outputs: 3,
        controller_depths: [6, 7],
    };
    assert!(profile.payment_rules(&policy()).is_err());
    assert!(policy().classic_wallet_policy().is_err());
    let selected = uca_v2_payment_policy()?;
    assert_ne!(selected, proportional_fixture_policy());
    let wallet = selected.classic_wallet_policy()?;
    assert_eq!(
        (
            wallet.rate_bps,
            wallet.minimum,
            wallet.maximum,
            wallet.service_share_bps
        ),
        (20, 2_000_000, 50_000_000_000, 9000)
    );
    let rules = profile.payment_rules(&selected)?;
    let fee = rules.verifier_fee_policy();
    for (amount, expected) in [
        (NOV_ATOMS_PER_NOV, 2_000_000),
        (NOV_ATOMS_PER_NOV / 2, 2_000_000),
        (NOV_ATOMS_PER_NOV + 1, 2_000_001),
        (30_000 * NOV_ATOMS_PER_NOV, 50_000_000_000),
    ] {
        assert_eq!(
            novovm_protocol::native_arithmetic::bounded_proportional_fee(
                amount,
                fee.rate_bps.into(),
                fee.round_up,
                fee.minimum,
                fee.maximum,
            ),
            expected
        );
    }
    Ok(())
}

#[cfg(feature = "iroh-transport")]
#[test]
fn economic_payment_replay_requires_exact_approved_parent_and_profile() -> Result<()> {
    use crate::native_pipeline::{
        business::uca_registration as uca,
        consensus::{
            business_activation::{
                private_payment_business_rules, rules, BusinessActivationConfig, BusinessSchedule,
                PrivateNovPaymentActivationProfileV1,
            },
            statement::ParentPoint,
        },
        execution::plan::BatchContext,
    };
    use novovm_consensus::round_bft::{
        crypto::ConsensusSigner,
        test_vectors::FixtureSigningKey,
        wire::{
            activation::{ActivationApproval, BusinessActivation},
            Context, Validator, ValidatorSet,
        },
    };
    use novovm_protocol::native_query::AccountId;
    let key = FixtureSigningKey::from_bytes(&[5; 32]);
    let validator = Validator::new(key.public_key(), 1)?;
    let set = ValidatorSet::new_for_test(7, 1, 1, vec![validator.clone()])?;
    let policy = proportional_fixture_policy();
    let parent = ParentPoint {
        height: 7,
        block_hash: [3; 32],
        decision_hash: [4; 32],
        state_root: [5; 32],
        receipt_batch_commitment: [6; 32],
        state_version: 12,
    };
    let boundary = Context {
        chain_id: 7,
        genesis_config_commitment: [1; 32],
        protocol_commitment: config::phone_recovery_genesis_protocol_commitment(),
        epoch: 1,
        validator_set_hash: set.hash(),
        height: 8,
        parent_block_hash: parent.block_hash,
        parent_decision_hash: parent.decision_hash,
    };
    let original = BatchContext {
        chain_id: boundary.chain_id,
        genesis_config_commitment: boundary.genesis_config_commitment,
        protocol_commitment: boundary.protocol_commitment,
        business_program: uca::phone_recovery_program_id(),
        semantic_version: uca::PHONE_RECOVERY_SEMANTIC_VERSION,
        effect_contract: uca::phone_recovery_effect_contract(&policy)?,
        parent_block_hash: parent.block_hash,
        parent_height: parent.height,
        parent_state_root: parent.state_root,
        parent_receipt_root: parent.receipt_batch_commitment,
        parent_state_version: parent.state_version,
        receipt_codec: uca::founder_enrollment_receipt_codec(),
        height: boundary.height,
        slot: 0,
        timestamp_unix_ms: 8,
    };
    let profile = PrivateNovPaymentActivationProfileV1 {
        fee_vault: AccountId::Bytes32([2; 32]),
        payer_bytes: 32,
        recipient_bytes: 32,
        input_path_depths: vec![8],
        outputs: 3,
        controller_depths: [6, 7],
    };

    let next = private_payment_business_rules(
        &profile.payment_rules(&policy)?,
        boundary.protocol_commitment,
    );
    assert_eq!(next.semantic_version, 15);
    let activation = BusinessActivation {
        context: boundary,
        parent_state_root: parent.state_root,
        parent_receipt_root: parent.receipt_batch_commitment,
        parent_state_version: parent.state_version,
        previous: rules(&original),
        next,
    };
    let mut approved = BusinessActivationConfig {
        activation,
        approvals: vec![ActivationApproval {
            signer: validator.id(),
            signature: key.sign(&activation.signing_bytes()?).to_bytes(),
        }],
        predecessor: None,
        private_payment_profile: Some(profile),
    };
    let replay = |cfg: &BusinessActivationConfig, genesis: &BatchContext| {
        BusinessSchedule::verify_for_execution_follower(cfg, genesis, &policy, &set)
    };
    let schedule = replay(&approved, &original)?;
    let mut candidate = original;
    schedule.apply(&mut candidate, boundary.height);
    assert_eq!(rules(&candidate), next);
    assert!(schedule.matches(&candidate, boundary, parent));
    assert!(!schedule.matches(
        &candidate,
        boundary,
        ParentPoint {
            state_root: [9; 32],
            ..parent
        }
    ));
    // Replay qualification must not grant resident admission.
    assert!(BusinessSchedule::verify(&approved, &original, &policy, &set).is_err());
    let mut wrong = original;
    wrong.effect_contract[0] ^= 1;
    assert!(replay(&approved, &wrong).is_err());
    let mut altered = approved.clone();
    altered
        .private_payment_profile
        .as_mut()
        .unwrap()
        .input_path_depths[0] = 5;
    assert!(replay(&altered, &original).is_err());
    approved.approvals.clear();
    assert!(replay(&approved, &original).is_err());
    Ok(())
}

fn loopback_configs<'a>(
    directory: &std::path::Path,
    library: &std::path::Path,
    genesis: &config::GenesisConfig,
    material: &UcaInitializationConfigV2,
    flow: FixtureFlow,
    keys: impl Fn(usize) -> (&'a std::path::Path, &'a std::path::Path, &'a [u8]),
) -> Result<(Vec<UdpSocket>, Vec<ResidentConfig>)> {
    let reserved = (0..4)
        .map(|_| UdpSocket::bind("127.0.0.1:0"))
        .collect::<std::io::Result<Vec<_>>>()?;
    let addresses = reserved
        .iter()
        .map(UdpSocket::local_addr)
        .collect::<std::io::Result<Vec<_>>>()?;
    let configs = (0..4)
        .map(|i| {
            Ok(ResidentConfig {
                profile: config::ORIGINAL_PROFILE.into(),
                library: library.to_owned(),
                database: directory.join(format!("node-{i}.rocksdb")),
                rpc_addr: None,
                signing_key_file: keys(i).0.to_owned(),
                transport_key_file: keys(i).1.to_owned(),
                key_storage: config::NodeKeyStorage::ProtectedV1,
                udp_addr: addresses[i],
                peers: (0..4)
                    .filter(|j| *j != i)
                    .map(|j| NativePeerConfig {
                        public_key: keys(j).2.to_vec(),
                        address: addresses[j],
                    })
                    .collect(),
                native_client_limit: 2,
                public_asset_receipt_proofs: false,
                public_finalized_bodies: false,
                scoped_finalized_body_reads: Default::default(),
                qualification_body_read: None,
                public_state_sync: false,
                learn_authenticated_peer_routes: false,
                novonet_config_file: None,
                genesis: genesis.clone(),
                uca_initialization: Some(material.clone()),
                business_activation: None,
                workers: 2,
                execution_backend: Default::default(),
                signature_backend: config::test_signature_backend()?,
                batch_size: if flow == FixtureFlow::Pressure {
                    128
                } else {
                    2
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((reserved, configs))
}
