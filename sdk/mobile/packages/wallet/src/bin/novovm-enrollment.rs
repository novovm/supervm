//! Windows desktop or native node enrollment. No private key bytes on stdin.
#[cfg(any(windows, target_os = "linux"))]
#[path = "novovm-enrollment/node.rs"]
mod node;

#[cfg(all(windows, feature = "windows-b2"))]
#[path = "novovm-enrollment/b2.rs"]
mod b2;

#[cfg(not(any(windows, target_os = "linux")))]
fn main() {
    std::process::exit(1)
}

#[cfg(any(windows, target_os = "linux"))]
fn main() {
    let result = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(run)
        .ok()
        .and_then(|worker| worker.join().ok());
    match result {
        Some(Ok(reply)) => println!("{reply}"),
        Some(Err(error)) => {
            // Never send file paths, raw packets or credentials to the desktop.
            for cause in error.chain() {
                let detail = cause.to_string().to_ascii_lowercase();
                let class = [
                    "recovered nov note already spent",
                    "timeout",
                    "timed out",
                    "unavailable",
                    "checkpoint",
                    "route",
                    "profile",
                    "validator",
                    "envelope",
                    "proof",
                    "signature",
                    "digest",
                    "transport",
                    "mismatch",
                    "invalid",
                    "registry",
                    "registration",
                    "discovery",
                    "missing",
                    "expired",
                    "limit",
                    "status",
                    "not found",
                    "permission",
                    "busy",
                    "closed",
                    "rejected",
                    "frame",
                    "connection",
                ]
                .into_iter()
                .find(|label| detail.contains(label))
                .unwrap_or("unknown");
                eprintln!("enrollment: {class}");
            }
            std::process::exit(1)
        }
        None => std::process::exit(1),
    }
}

#[cfg(any(windows, target_os = "linux"))]
use novovm_node::native_pipeline::business::nov_privacy::note_state::private_allocations::view_authority::GenesisView;
#[cfg(any(windows, target_os = "linux"))]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: String,
    profile: std::path::PathBuf,
    pin: String,
    directory: std::path::PathBuf,
    public: Vec<u8>,
    height: u64,
    treasury: GenesisView,
    signature: Option<Vec<u8>>,
    digest: Option<[u8; 32]>,
    activation: Option<String>,
    #[cfg(all(windows, feature = "windows-b2"))]
    received: Option<Received>,
    #[cfg(all(windows, feature = "windows-b2"))]
    payment: Option<b2::Request>,
    node_enrollment: Option<node::NodeEnrollment>,
}

/// Read-only. An explicit source is mandatory; never substitute the enrollment
/// grant for a missing, mismatched or already spent transfer.
#[cfg(all(windows, feature = "windows-b2"))]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Received {
    manifest: std::path::PathBuf,
    archive: Option<std::path::PathBuf>,
    retained_payment: Option<std::path::PathBuf>,
    retained_batch: Option<Vec<std::path::PathBuf>>,
    parent: novovm_wallet::native::ReviewedParent,
    signed_packet_sha256: [u8; 32],
    transaction: usize,
    output: usize,
    expected_atoms: String,
}

#[cfg(any(windows, target_os = "linux"))]
fn run() -> anyhow::Result<serde_json::Value> {
    use anyhow::{ensure, Context};
    use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
    use novovm_protocol::{native_economics::SignedEconomicEnrollmentV1, native_query::AccountId};
    use novovm_wallet::{
        enrollment_reward::installed::*, NovViewingKeyClaimV2, SignedNovViewingKey,
    };
    use serde_json::json;
    use std::io::Read;
    let mut bytes = Vec::new();
    // Keep the same hard cap. Only B2 upgrade evidence can use its headroom.
    const BASE: usize = 131072;
    const RELEASE: usize = 32 * 1024;
    std::io::stdin()
        .take((BASE + RELEASE + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= BASE + RELEASE, "oversized input");
    let input: Input = serde_json::from_slice(&bytes)?;
    #[cfg(not(all(windows, feature = "windows-b2")))]
    ensure!(bytes.len() <= BASE, "oversized input");
    #[cfg(all(windows, feature = "windows-b2"))]
    b2::check_action(&input)?;
    #[cfg(target_os = "linux")]
    ensure!(
        novovm_protocol::nov_network::ISOLATED_V4 && input.node_enrollment.is_some(),
        "isolated V4 node enrollment required"
    );
    if input.node_enrollment.is_some() {
        node::check_action(&input)?;
    }
    #[cfg(windows)]
    let activation = input
        .activation
        .as_deref()
        .map(serde_json::from_str::<BusinessActivationConfig>)
        .transpose()
        .context("invalid enrollment activation certificate")?;
    #[cfg(all(windows, feature = "windows-b2"))]
    if bytes.len() > BASE {
        ensure!(
            input.action.starts_with("b2-") || input.action == "received-inventory",
            "oversized input"
        );
        let cert = activation.as_ref().context("missing upgrade")?;
        let release = cert.director_release.as_ref().context("missing upgrade")?;
        // The coordinator may include every timely response. Charge only
        // canonical evidence, never padding or the entire nested history.
        // The original certificate still goes to verified_b2_rules unchanged.
        let issued = serde_json::to_vec(release)?.len();
        ensure!(
            bytes.len() <= BASE + issued
                || bytes.len() <= BASE + issued + serde_json::to_vec(&cert.approvals)?.len(),
            "oversized B2 input"
        );
    }
    let dir = &input.directory;
    ensure!(
        dir.is_absolute() && dir.is_dir() && input.public.len() == 1952,
        "invalid enrollment scope"
    );
    let _guard = node::worker_lock(&input)?;
    let (device, receiving) = match &input.node_enrollment {
        Some(node) => (
            node.device_key_file.clone(),
            node.receiving_key_file.clone(),
        ),
        None => (
            dir.join("enrollment.device"),
            dir.join("enrollment.receiving"),
        ),
    };
    let identity_retained = dir.join("enrollment.identity").try_exists()?;
    let retained = dir.join("enrollment.review").try_exists()?;
    let sent = dir.join("enrollment.delivery").try_exists()?;
    let sealed = dir.join("enrollment.sealed").try_exists()?;
    ensure!(
        !identity_retained || !retained,
        "conflicting enrollment records"
    );
    ensure!(
        identity_retained || retained || (!sent && !sealed),
        "restore original review"
    );
    let reward_action = input.action.strip_prefix("reward-");
    let received_inventory =
        cfg!(all(windows, feature = "windows-b2")) && input.action == "received-inventory";
    // A V14 application and its reward were finalized as one envelope.
    // It has no separate identity delivery. Allow readback only.
    let combined_inventory = input.action == "inventory";
    if combined_inventory {
        ensure!(
            retained
                && sent
                && sealed
                && !identity_retained
                && input.digest.is_some()
                && input.signature.is_none(),
            "missing delivered enrollment or unexpected signature"
        );
    }
    if received_inventory {
        ensure!(
            identity_retained && input.signature.is_none() && input.digest.is_none(),
            "invalid received inventory scope"
        );
    } else if let Some(action) = reward_action {
        ensure!(
            identity_retained
                && input.signature.is_none()
                && matches!(
                    action,
                    "prove" | "verify-retained" | "check" | "submit" | "inventory"
                ),
            "missing retained identity or unsupported reward action"
        );
        ensure!(
            input.digest.is_some() == matches!(action, "check" | "submit"),
            "invalid reward digest scope"
        );
    }
    let vault = &input.treasury;
    #[cfg(windows)]
    if input.action == "keys" {
        ensure!(
            !identity_retained && !retained && input.signature.is_none() && input.digest.is_none(),
            "request retained"
        );
        let authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
        let (device, receiving) = authority.enrollment_public_keys(&device, &receiving, true)?;
        return Ok(json!({"device":device,"receiving":receiving,"treasury":vault.account}));
    }
    let (raw, identity_only) = match &input.node_enrollment {
        Some(node) => {
            ensure!(!identity_retained, "separate identity already retained");
            (node.reviewed(&input, retained)?, false)
        }
        #[cfg(target_os = "linux")]
        None => anyhow::bail!("node enrollment required"),
        #[cfg(windows)]
        None if identity_retained => {
            ensure!(
                input.signature.is_none(),
                "identity request already retained"
            );
            (retained_identity(dir)?, true)
        }
        #[cfg(windows)]
        None if !retained => {
            ensure!(
                input.action == "prove" && input.digest.is_none(),
                "missing reviewed packet"
            );
            let authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
            let identity_only =
                authority.supports_deferred_enrollment_at_latest_finalized(activation.as_ref())?;
            let completed = authority.complete_isolated_enrollment(
                &input.public,
                input
                    .signature
                    .as_deref()
                    .context("missing isolated approval")?,
                &device,
                &receiving,
                vault.account,
                input.height,
            )?;
            let signed = zeroize::Zeroizing::new(completed.signed.context("unsigned enrollment")?);
            if identity_only {
                (signed, true)
            } else {
                (retain_reviewed(dir, Some(&signed))?, false)
            }
        }
        #[cfg(windows)]
        None => (retain_reviewed(dir, None)?, false),
    };
    let signed = SignedEconomicEnrollmentV1::decode(&raw)?;
    let (first, binding) = signed.check_shape()?;
    ensure!(
        first.root_public_key == input.public
            && first.intent.registration.valid_from_height == input.height
            && signed.treasury_account == AccountId::Bytes32(vault.account),
        "different review"
    );
    let view = enrollment_view(dir, input.action == "prove")?;
    let owner = InstalledEnrollment {
        profile: &input.profile,
        profile_sha256: &input.pin,
        directory: dir,
        reviewed_request: &raw,
        view: &view,
    };
    #[cfg(all(windows, feature = "windows-b2"))]
    if input.action.starts_with("b2-") {
        ensure!(
            identity_retained && sent && sealed,
            "missing original delivery"
        );
        return b2::run(&input, &owner, &binding, activation.as_ref());
    }
    #[cfg(windows)]
    if reward_action.is_some() || received_inventory {
        // A delivery marker alone cannot authorize settlement. Bind the original
        // request to its certified position before entering the reward-only path.
        // The SDK verifies the unspent ticket at the current root on prove/send.
        let (_, delivered) = owner.identity_status()?;
        ensure!(delivered, "missing original identity delivery");
        let mut authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
        let (verified, _) = authority
            .finalized_enrollment_identity(&raw)?
            .context("missing finalized identity")?;
        ensure!(
            verified.device_scope.identity == first.intent.registration.identity
                && authority.permits_uca_peer(&verified.number, &first.device_public_key)?,
            "identity or device authorization mismatch"
        );
    } else if identity_only {
        match input.action.as_str() {
            "prove" | "verify-retained" => {
                ensure!(input.digest.is_none(), "unexpected request digest");
                let (digest, delivery) = if identity_retained {
                    owner.identity_status()?
                } else {
                    (owner.prepare_identity(activation.as_ref())?, false)
                };
                return Ok(json!({"digest":digest,"delivery":delivery}));
            }
            "check" | "submit" => {
                ensure!(identity_retained, "missing identity request");
                return owner.check_or_submit_identity(
                    input.digest.context("missing identity request digest")?,
                    input.action == "submit",
                    activation.as_ref(),
                );
            }
            "certify" => ensure!(identity_retained, "missing identity request"),
            _ => anyhow::bail!("unsupported identity action"),
        }
    }
    let action = reward_action.unwrap_or(input.action.as_str());
    match action {
        "inventory" | "received-inventory"
            if combined_inventory || reward_action.is_some() || received_inventory =>
        {
            use novovm_wallet::native::{
                funding::{recover_enrollment_reward_at, ExistingAccountView},
                InstalledNovRecipientState,
            };
            ensure!(sent && sealed, "missing reward delivery");
            let bytes = owner.delivered_packet()?;
            let packet = novovm_protocol::native_economics::reward::packet::decode(&bytes)?;
            if combined_inventory {
                let mut authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
                let (verified, _) = authority
                    .finalized_enrollment_identity(&bytes)?
                    .context("missing finalized enrollment envelope")?;
                ensure!(
                    Some(verified.request_hash) == input.digest
                        && verified.origin == packet.context.position
                        && verified.device_scope == first.intent.device_scope
                        && authority
                            .permits_uca_peer(&verified.number, &first.device_public_key)?,
                    "enrollment digest, position or device mismatch"
                );
            }
            let account = binding.receiving_account()?;
            let mut state =
                InstalledNovRecipientState::open(&input.profile, &input.pin, &node::state_base()?)?;
            let verifier = state.viewing_credential_runtime()?;
            let at = state.read_account(&account)?;
            let local = ExistingAccountView {
                chain_id: binding.chain_id,
                genesis: &binding.genesis,
                height: at.height,
                state_root: &at.state_root,
                account: &account,
                viewing: &view,
                credential: SignedNovViewingKey {
                    claim: &packet.claims[0],
                    controller_public_key: &signed.receiving_public_key,
                    signature: packet.signatures[0],
                },
            };
            #[cfg(all(windows, feature = "windows-b2"))]
            let mut received_rules = None;
            let holding = match action {
                "inventory" => recover_enrollment_reward_at(
                    &mut state,
                    &verifier,
                    &local,
                    &bytes,
                    packet.context.prior_count,
                )?,
                #[cfg(all(windows, feature = "windows-b2"))]
                "received-inventory" => {
                    use novovm_node::native_pipeline::{
                        consensus::business_activation::GenesisB2,
                        service::config::uca_genesis::UcaGenesisManifestV2,
                    };

                    let src = input.received.as_ref().context("missing payment source")?;
                    let certificate = activation.as_ref().context("missing payment certificate")?;
                    ensure!(src.manifest.is_absolute(), "invalid payment manifest path");
                    let genesis =
                        GenesisB2::from_manifest(&UcaGenesisManifestV2::read_file(&src.manifest)?)?;
                    let rules = state.verified_b2_rules(&genesis, certificate)?;
                    state.read_local_enrollment_reward(&at, &bytes)?;
                    state.current_view_at(
                        packet.economic_pin,
                        at.state_root,
                        local.credential.claim,
                    )?;
                    let received = src.income()?.recover(
                        &mut state,
                        &verifier,
                        &local,
                        (&rules, certificate),
                    )?;
                    received_rules = Some(rules);
                    received
                }
                _ => anyhow::bail!("unsupported inventory source"),
            };
            let mut inventory = json!({
                "height":holding.authority.height,
                "state":holding.authority.state_root,
                "path_depth":holding.path_depth,
                "fits_uca32_input":holding.fits_uca32_input()
            });
            let units = if action == "inventory" {
                "reward_atoms"
            } else {
                "received_atoms"
            };
            inventory[units] = holding.note.opening().amount.to_string().into();
            if combined_inventory || cfg!(all(windows, feature = "windows-b2")) {
                let head = &holding.authority;
                let AccountId::Bytes32(payer) = &head.account else {
                    anyhow::bail!("invalid account width")
                };
                let control = state.current_controller_membership(
                    payer,
                    (head.height, head.block_hash, head.state_root),
                    head.authorization_epoch,
                    head.management_key_ref,
                )?;
                inventory["controller_length_depth"] = control.length.len().into();
                inventory["controller_page_depth"] = control.page.len().into();
                #[cfg(all(windows, feature = "windows-b2"))]
                {
                    // A diagnostic for the current input and controller, never
                    // a prediction of the grant path at the next certified root.
                    let fits_controller = |depth: u16| {
                        control.length.len() <= usize::from(depth)
                            && control.page.len() <= usize::from(depth)
                    };
                    if let Some(rules) = received_rules {
                        let depth = rules.b2_capacity().context("missing B2 capacity")?;
                        inventory["b2_capacity"] = depth.into();
                        inventory["fits_b2_input_and_controller"] =
                            (holding.fits_b2_input(&rules) && fits_controller(depth)).into();
                    } else {
                        let depth = novovm_protocol::private_nov_b2::MAX_PATH_DEPTH;
                        inventory["fits_b2_path8_geometry"] =
                            (holding.fits_b2_path8_input() && fits_controller(depth)).into();
                    }
                }
            }
            Ok(inventory)
        }
        #[cfg(target_os = "linux")]
        "handoff" => {
            ensure!(
                retained && sealed && !sent,
                "missing undelivered node packet"
            );
            let digest = input.digest.context("missing packet digest")?;
            owner.handoff_node_packet(digest)?;
            Ok(json!({"digest":digest,"staged":true,"submitted":false}))
        }
        "verify-retained" => {
            ensure!(
                sealed && (retained || reward_action.is_some()) && input.digest.is_none(),
                "missing original packet"
            );
            let (digest, delivery) = owner.verify_retained()?;
            Ok(json!({"digest":digest,"delivery":delivery}))
        }
        "prove" => {
            let claim = NovViewingKeyClaimV2 {
                chain_id: binding.chain_id,
                genesis: binding.genesis,
                account: signed.treasury_account,
                authorization_epoch: 1,
                viewing_public_key: vault.viewing_public,
                nullifier_key_commitment: vault.nullifier_commitment,
            };
            let digest = owner.prepare_reviewed(
                &device,
                &receiving,
                SignedNovViewingKey {
                    claim: &claim,
                    controller_public_key: &vault.controller,
                    signature: &vault.signature,
                },
            )?;
            Ok(json!({"digest":digest,"delivery":sent}))
        }
        "certify" => {
            #[cfg(target_os = "linux")]
            use novovm_wallet::enrollment_reward::reopen_linux_enrollment as reopen;
            #[cfg(windows)]
            use novovm_wallet::enrollment_reward::reopen_windows_enrollment as reopen;
            use sha2::{Digest, Sha256};
            let packet = if identity_only {
                raw
            } else {
                reopen(&dir.join("enrollment.sealed"), &raw, &view)?
            };
            ensure!(
                Some(<[u8; 32]>::from(Sha256::digest(&*packet))) == input.digest,
                "packet changed"
            );
            let mut authority = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
            let Some((verified, _)) = authority.finalized_enrollment_identity(&packet)? else {
                return Ok(json!({"pending":true}));
            };
            ensure!(
                verified.device_scope.identity == first.intent.registration.identity,
                "enrollment identity proof mismatch"
            );
            ensure!(
                authority.permits_uca_peer(&verified.number, &first.device_public_key)?,
                "enrollment device grant is inactive"
            );
            Ok(
                json!({"number":verified.number,"height":verified.origin.height,
                "identity":verified.device_scope.identity,"block":verified.block_hash,"state":verified.state_root,
                "chain":binding.chain_id,"genesis":binding.genesis}),
            )
        }
        #[cfg(windows)]
        "resume-rejected" => owner.resume_rejected(input.digest.context("missing packet digest")?),
        "check" | "submit" => owner.check_or_submit(
            input.digest.context("missing packet digest")?,
            action == "submit",
        ),
        _ => anyhow::bail!("unsupported action"),
    }
}
