//! Verify registrations from certified headers and original state without opening the asset archive.
use super::{
    read_snapshot::{read_cache_file, SnapshotNodes},
    *,
};
use crate::native_pipeline::{
    business::{
        uca_identity::IdentityAccessV1,
        uca_number::{identity_origin_key, origin_identity_key},
        uca_registration::{self as registration, registration_declarations},
        uca_registration_origin::verify_origin_receipt,
    },
    execution::plan::{BatchPlan, PlanBudget},
    service::rpc::hex,
    state::{
        frontier::{CaptureBudget, OwnedStateInput},
        tree::{read_state_value, StateNodeReader},
    },
};
use novovm_protocol::{
    uca_number::UcaOriginV1,
    uca_registration::{RegistrationCommand, SignedUcaRegistrationV1},
};
use novovm_relay::transport_identity::load_qualified_facade_and_verifier;

const REQUEST_BYTES: usize = 8192;
const IDENTITY_BUDGET: CaptureBudget = CaptureBudget {
    keys: 64,
    nodes: 64 * 257,
    bytes: 2 * 1024 * 1024,
};

// Prefetch only. The normal signed request and dual inclusion verifiers
// remain the sole authorities for registration and number publication.
pub(super) async fn fetch_paths(
    cache: &mut StateCache,
    session: &mut QuerySession<'_>,
    tip: ParentPoint,
    domain: &MessageDomain,
    request: &Path,
) -> Result<()> {
    let (signed, command) =
        SignedUcaRegistrationV1::decode_command(&read_cache_file(request, REQUEST_BYTES)?)?;
    ensure!(
        command == RegistrationCommand::Register,
        "expected registration"
    );
    let id = signed.intent.identity.as_str();
    let access = IdentityAccessV1::new(domain.chain_id, &domain.genesis, id)?;
    let forward = identity_origin_key(domain.chain_id, &domain.genesis, id)?;
    if let Some(bytes) = cache.lookup(session, tip, &forward).await? {
        let origin = UcaOriginV1::from_bytes(&bytes)?;
        let reverse = origin_identity_key(domain.chain_id, &domain.genesis, origin)?;
        cache.lookup(session, tip, &reverse).await?;
        for item in access.declarations() {
            cache.lookup(session, tip, &item.key).await?;
        }
    }
    Ok(())
}

pub fn verify_installed_registration_evidence(
    profile_path: &Path,
    profile_sha256: &str,
    height: u64,
    signed_path: &Path,
) -> Result<serde_json::Value> {
    let (profile, domain, anchor) = installed_chain_profile(profile_path, Some(profile_sha256))?;
    let minimum = minimum_checkpoint(&profile);
    ensure!(
        height > anchor.height,
        "registration height must follow the installed anchor"
    );
    let cache = checkpoint_root(&profile, anchor)?;
    let history = cached_header_paths(&cache)?;
    let library = profile_base(profile_path)?
        .join(&profile.library)
        .canonicalize()?;
    let (facade, signatures) =
        load_qualified_facade_and_verifier(&library, &profile.library_sha256)?;
    let verifier = FinalityVerifier::new(&domain, signatures);
    let mut parent = anchor;
    for (&number, path) in history.range(..height) {
        parent = verify_cached_header(&verifier, parent, number, path, minimum)?;
    }
    ensure!(
        parent.height.checked_add(1) == Some(height),
        "registration parent is not synchronized"
    );
    let header_path = history
        .get(&height)
        .context("registration header is not synchronized")?;
    let header = verifier.verify_header(
        &read_cache_file(header_path, finalized_header::MAX_BYTES)?,
        &parent,
    )?;
    let point = header.point();
    if let Some(pin) = minimum {
        pin.check(point)?;
    }
    verify_through_minimum(&verifier, &history, point, minimum, "registration evidence")?;

    let raw = read_cache_file(signed_path, REQUEST_BYTES)?;
    let request_sha256 = fingerprint(&raw);
    let (signed, command) = SignedUcaRegistrationV1::decode_command(&raw)?;
    ensure!(
        command == RegistrationCommand::Register,
        "registration evidence requires the original Register command"
    );
    let verified =
        facade.verify_uca_registration_v1(signed, domain.chain_id, domain.genesis, height)?;
    let intent = verified.intent();
    let context = header.execution_context();
    ensure!(
        registration::is_profile(context),
        "certified block does not use a UCA registration profile"
    );

    let evidence = if registration::supports_origin_registration(context) {
        let provider = SnapshotNodes::proof_source(cache.join("state-nodes"))?;
        if provider.read_node(&point.state_root)?.is_none() {
            return Ok(serde_json::json!({"kind":"registration_state_required", "height":height}));
        }
        let id = intent.identity.as_str();
        let access = IdentityAccessV1::new(domain.chain_id, &domain.genesis, id)?;
        let input = OwnedStateInput::capture(
            &provider,
            point.state_root,
            access.declarations(),
            IDENTITY_BUDGET,
        )?;
        access.verify_registration_binding(&input, verified.public_key(), verified.proof_id())?;
        let number = read_state_value(
            &provider,
            point.state_root,
            &identity_origin_key(domain.chain_id, &domain.genesis, id)?,
        )?
        .context("certified registration origin missing")?;
        let origin = UcaOriginV1::from_bytes(&number)?;
        ensure!(
            origin.height == height
                && u64::from(origin.index) < header.transaction_count()
                && read_state_value(
                    &provider,
                    point.state_root,
                    &origin_identity_key(domain.chain_id, &domain.genesis, origin)?
                )?
                .as_deref()
                    == Some(id.as_bytes()),
            "certified origin does not bind this registration at its execution height"
        );
        "certified_registration_state"
    } else {
        // V5/V6 commit the complete singleton operation. This also rejects a
        // different wire signature over identical intent bytes.
        verify_origin_receipt(intent, None, &header)?;
        let declarations = registration_declarations(intent)?;
        let budget = PlanBudget {
            transactions: 1,
            transaction_bytes: REQUEST_BYTES,
            body_bytes: REQUEST_BYTES,
            access_keys: declarations.len(),
        };
        let plan = BatchPlan::new(*context, vec![raw], declarations, budget)?;
        header.bind_execution_plan(&plan)?;
        "certified_singleton_registration_receipt"
    };
    Ok(serde_json::json!({
        "kind": evidence, "independently_verified_finality": true, "success": true,
        "request_sha256": request_sha256, "height": height, "chain_id": domain.chain_id,
        "genesis": domain.genesis, "block_hash": hex(&point.block_hash),
        "state_root": hex(&point.state_root), "semantic_version":context.semantic_version,
    }))
}
