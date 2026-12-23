//! Refresh the directory lease of a locator signed by the running node.
use super::*;
use novovm_network::discovery_control::{encode_uca_node_locator_v2, uca_node_locator_id_v2};
use novovm_protocol::uca_receiving_number::UcaReceivingNumberV2;

pub fn run_installed_native_locator_publisher(
    profile_path: &Path,
    profile_sha256: &str,
    signed_locator_path: &Path,
    custody_path: &Path,
) -> Result<()> {
    run_locator_publisher(
        profile_path,
        profile_sha256,
        signed_locator_path,
        custody_path,
        None,
    )
}

/// Publish a running node's existing signed coordinates under its finalized
/// UCA. The same device key signs both records. Initial chain synchronization
/// and the original consensus transport keep their existing entrances.
pub fn run_installed_native_uca_locator_publisher(
    profile_path: &Path,
    profile_sha256: &str,
    signed_locator_path: &Path,
    custody_path: &Path,
    uca_number: &str,
) -> Result<()> {
    let position: ProofPositionV2 = uca_number.parse()?;
    ensure!(
        position.proof_index == ProofPositionV2::IDENTITY && position.block_height > 0,
        "native locator publication requires a finalized UCA number"
    );
    run_locator_publisher(
        profile_path,
        profile_sha256,
        signed_locator_path,
        custody_path,
        Some(position),
    )
}

fn run_locator_publisher(
    profile_path: &Path,
    profile_sha256: &str,
    signed_locator_path: &Path,
    custody_path: &Path,
    position: Option<ProofPositionV2>,
) -> Result<()> {
    let (profile, _, _) = installed_chain_profile(profile_path, Some(profile_sha256))?;
    let base = profile_base(profile_path)?;
    let identity = load_transport_identity(
        custody_path,
        profile.chain_id,
        &base.join(&profile.library),
        &profile.library_sha256,
    )?;
    let validators = &profile
        .verification
        .as_ref()
        .context("validator pins")?
        .validators;
    ensure!(
        position.is_some()
            || validators
                .iter()
                .any(|v| v.transport_public_key == identity.public_key()),
        "locator publisher custody is not a validator transport identity of the installed chain"
    );

    ensure!(
        position.is_none()
            || crate::native_pipeline::service::config::is_economic_genesis_protocol(
                profile.protocol
            ),
        "native UCA locator requires the economic genesis profile"
    );
    let authority = position
        .map(|_| InstalledUcaAuthority::open(profile_path, profile_sha256))
        .transpose()?;
    let checkpoint =
        position.map(|address| signed_locator_path.with_extension(format!("uca-{address}.json")));
    let _ownership = position
        .map(|address| lock_native_uca_locator(signed_locator_path, address))
        .transpose()?;

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let owner = bind_carrier(profile.carrier_config()?).await?;
            let pins = profile.pins();
            let mut previous: Option<PeerSignedRelayRecordV1> = None;
            let mut projected = match &checkpoint {
                Some(path) if path.try_exists()? => Some(read_document(path)?),
                _ => None,
            };
            let mut publication_tick =
                tokio::time::interval(crate::native_pipeline::service::network::LOCATOR_PUBLICATION_INTERVAL);
            publication_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                publication_tick.tick().await;
                let result = async {
                    let record: PeerSignedRelayRecordV1 = read_document(signed_locator_path)?;
                    let bytes = encode_node_locator_v1(&record, pins)?;
                    ensure!(
                        decode_node_locator_v1(&bytes, identity.public_key(), pins, wall_ms()?, &identity)?
                            == record,
                        "signed node locator changed during wire conversion"
                    );
                    if let Some(prior) = &previous {
                        ensure!(
                            record.sequence > prior.sequence || record == *prior,
                            "signed node locator regressed or conflicts with an accepted sequence"
                        );
                    }
                    let (record_to_publish, bytes) = if let (Some(address), Some(authority), Some(path)) =
                        (position, authority.as_ref(), checkpoint.as_ref())
                    {
                        let published = validated_uca_node_locator(
                            authority, &identity, pins, address, &record, projected.as_ref(),
                        )?;
                        let bytes = encode_uca_node_locator_v2(&published, pins, address)?;
                        if projected.as_ref() != Some(&published) {
                            publish(path, &published)?;
                            projected = Some(published.clone());
                        }
                        (published, bytes)
                    } else {
                        (record.clone(), bytes)
                    };
                    let [first, second] =
                        prepare_directory_sources(&profile, &identity, read_seeds(base, &profile))?;
                    previous = Some(record.clone());
                    let identity = identity.clone();
                    let sources = profile.seeds.each_ref().map(|seed| fingerprint(&seed.transport_key));
                    owner.with_operation(
                        IrohControlV1::new(Instant::now() + INSTALLED_SOURCE_BUDGET + Duration::from_secs(1), || Ok(()))?,
                        |scope| Box::pin(async move {
                            let (first, second) = tokio::join!(
                                publish_to_source(scope, &identity, pins, first, &record_to_publish, &bytes, position),
                                publish_to_source(scope, &identity, pins, second, &record_to_publish, &bytes, position),
                            );
                            for (source, result) in sources.into_iter().zip([first, second]) {
                                match result {
                                    Ok(()) => println!("{}", serde_json::json!({
                                        "event": if position.is_some() { "native_uca_locator_published" } else { "native_node_locator_published" },
                                        "uca_number": position.map(|value| value.to_string()),
                                        "source_transport_sha256": source,
                                        "transport_identity_sha256": fingerprint(identity.public_key()),
                                        "sequence": record.sequence,
                                        "expires_at_ms": record.expires_at_ms,
                                    })),
                                    Err(error) => eprintln!("native node locator source {source}: {error:#}"),
                                }
                            }
                            Ok(())
                        }),
                    ).await
                }.await;
                if let Err(error) = result {
                    eprintln!("native node locator publication: {error:#}");
                }
            }
        })
}

pub(crate) fn lock_native_uca_locator(
    signed_locator_path: &Path,
    address: ProofPositionV2,
) -> Result<std::fs::File> {
    let path = signed_locator_path.with_extension(format!("uca-{address}.lock"));
    let parent = path.parent().context("UCA locator directory missing")?;
    std::fs::create_dir_all(parent)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    lock.try_lock()
        .context("another publisher owns this UCA locator")?;
    Ok(lock)
}

pub(in crate::native_pipeline::service) fn validated_uca_node_locator(
    authority: &InstalledUcaAuthority,
    identity: &TransportIdentity,
    pins: Pins,
    address: ProofPositionV2,
    ordinary: &PeerSignedRelayRecordV1,
    checkpoint: Option<&PeerSignedRelayRecordV1>,
) -> Result<PeerSignedRelayRecordV1> {
    let receiving = UcaReceivingNumberV2::for_enrollment(address.transaction());
    authority.verify_node_enrollment(
        &address.to_string(),
        identity.public_key(),
        &receiving.to_string(),
    )?;

    let record_id = uca_node_locator_id_v2(pins, address)?;
    ensure!(
        ordinary.relay_public_key == identity.public_key()
            && ordinary.record_id == native_locator_id_v1(pins),
        "UCA locator source does not belong to the local node"
    );
    verify_relay_record_authenticity_v1(ordinary, identity)?;
    let projected = relay_only_uca_coordinates(ordinary)?;
    if let Some(prior) = checkpoint {
        verify_relay_record_authenticity_v1(prior, identity)?;
        ensure!(
            prior.relay_public_key == identity.public_key()
                && prior.record_id == record_id
                && prior.sequence <= ordinary.sequence,
            "UCA locator checkpoint belongs to another publisher or is newer than its source"
        );
        if prior.sequence == ordinary.sequence {
            ensure!(
                prior.endpoints == projected
                    && prior.issued_at_ms == ordinary.issued_at_ms
                    && prior.expires_at_ms == ordinary.expires_at_ms,
                "same UCA locator sequence changed coordinates or lease"
            );
            return Ok(prior.clone());
        }
    }
    sign_uca_node_coordinates(identity, record_id, ordinary, None, wall_ms()?)
}

fn relay_only_uca_coordinates(
    ordinary: &PeerSignedRelayRecordV1,
) -> Result<Vec<novovm_network::product_directory::RelayEndpointV1>> {
    use novovm_network::discovery_control::native_chain_query_address;
    let mut endpoints = ordinary.endpoints.clone();
    if native_chain_query_address(ordinary)?.is_some() {
        endpoints[0].uri = IrohServiceEndpointV1::from_record(ordinary)?
            .endpoint()?
            .uri;
    }
    Ok(endpoints)
}

pub(in crate::native_pipeline::service::network) fn sign_uca_node_coordinates(
    identity: &TransportIdentity,
    record_id: String,
    ordinary: &PeerSignedRelayRecordV1,
    qualified: Option<crate::native_pipeline::service::network::QualifiedNativeEndpoint>,
    wall: u64,
) -> Result<PeerSignedRelayRecordV1> {
    let qualified = qualified.filter(|address| address.expires_at_ms > wall);
    let (endpoints, expires_at_ms) = if let Some(address) = qualified {
        use novovm_network::discovery_control::{
            native_chain_query_endpoint, MAX_UCA_QUERY_URI_BYTES,
        };
        let mut carrier = IrohServiceEndpointV1::from_record(ordinary)?;
        let mut endpoint = native_chain_query_endpoint(&carrier, address.address)?;
        if endpoint.uri.len() > MAX_UCA_QUERY_URI_BYTES {
            // Preserve the witnessed interface and approved relays. Never edit
            // the signed ordinary locator or replace the witnessed UDP port.
            carrier
                .address
                .direct
                .retain(|route| route.ip() == address.address.ip());
            endpoint = native_chain_query_endpoint(&carrier, address.address)?;
            ensure!(
                endpoint.uri.len() <= MAX_UCA_QUERY_URI_BYTES,
                "UCA query route exceeds discovery budget"
            );
        }
        (
            vec![endpoint],
            ordinary.expires_at_ms.min(address.expires_at_ms),
        )
    } else {
        (
            relay_only_uca_coordinates(ordinary)?,
            ordinary.expires_at_ms,
        )
    };
    Ok(sign_relay_record_v1(
        identity,
        record_id,
        endpoints,
        ordinary.issued_at_ms,
        expires_at_ms,
        ordinary.sequence,
    )?)
}

async fn publish_to_source(
    scope: &IrohScopeV1,
    identity: &TransportIdentity,
    pins: Pins,
    candidates: Result<SeedCandidates>,
    record: &PeerSignedRelayRecordV1,
    bytes: &[u8],
    position: Option<ProofPositionV2>,
) -> Result<()> {
    let SeedCandidates {
        preferred,
        fallback,
    } = candidates?;
    let failures = Arc::new(NetworkFailures::default());
    let attempt = |candidate| {
        query(
            scope,
            identity.clone(),
            candidate,
            pins,
            match position {
                Some(address) => Exchange::UcaPublisher {
                    share_udp: false,
                    address,
                    publication: PublicReadPublication {
                        bytes: bytes.to_vec(),
                        sequence: record.sequence,
                        expires_at_ms: record.expires_at_ms,
                    },
                },
                None => Exchange::Publisher(LocalLocators {
                    provider: None,
                    ordinary: bytes.to_vec(),
                    read_service: None,
                }),
            },
            position
                .is_none()
                .then(|| record.relay_public_key.clone())
                .into_iter()
                .collect(),
            failures.clone(),
        )
    };
    let result = tokio::time::timeout(INSTALLED_SOURCE_BUDGET, async {
        let Some(fallback) = fallback else {
            return attempt(preferred).await;
        };
        match tokio::time::timeout(INSTALLED_SOURCE_BUDGET / 2, attempt(preferred)).await {
            Ok(Err(error)) if !error.is::<BootstrapDialUnavailable>() => Err(error),
            Ok(Ok(found)) => Ok(found),
            Ok(Err(_)) | Err(_) => attempt(fallback).await,
        }
    })
    .await
    .context("locator publication deadline")??;
    ensure!(
        position.is_some() || result.records.as_slice() == std::slice::from_ref(record),
        "directory did not return the exact signed locator after publication"
    );
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn uca_locator_requires_live_listener_evidence_before_signing_udp() -> Result<()> {
        use crate::native_pipeline::consensus::native::tests::separated_material;
        use crate::native_pipeline::service::network::QualifiedNativeEndpoint;
        use novovm_network::discovery_control::{
            native_chain_query_address, native_chain_query_endpoint,
        };

        let (_, identities, _, _) = separated_material()?;
        let identity = &identities[0];
        let pins = (1, [2; 32], [3; 32]);
        let position = "301100".parse()?;
        let kind = uca_node_locator_id_v2(pins, position)?;
        let carrier = IrohServiceEndpointV1 {
            instance: [4; 32],
            address: IrohAddressV1 {
                endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[5; 32])
                    .verifying_key()
                    .to_bytes(),
                direct: Vec::new(),
                relays: vec!["https://relay.example/".into()],
            },
        };
        let bridged = "172.18.0.1:47292".parse()?;
        let verified = "192.168.71.58:47292".parse()?;
        let ordinary = sign_relay_record_v1(
            identity,
            native_locator_id_v1(pins),
            vec![native_chain_query_endpoint(&carrier, bridged)?],
            10,
            100,
            1,
        )?;
        let relay = sign_uca_node_coordinates(identity, kind.clone(), &ordinary, None, 20)?;
        assert_eq!(native_chain_query_address(&relay)?, None);
        let witness = QualifiedNativeEndpoint {
            address: verified,
            expires_at_ms: 50,
        };
        let native =
            sign_uca_node_coordinates(identity, kind.clone(), &ordinary, Some(witness), 20)?;
        assert_eq!(native_chain_query_address(&native)?, Some(verified));
        assert_eq!(native.expires_at_ms, 50);
        verify_relay_record_authenticity_v1(&native, identity)?;
        let mut multi = carrier.clone();
        let local = "192.168.71.58:52399".parse()?;
        multi.address.direct.push(local);
        for i in 1..=5 {
            multi
                .address
                .direct
                .push(format!("[2001:db8:ffff:ffff:ffff:ffff:ffff:{i}]:52399").parse()?);
        }
        let route = native_chain_query_endpoint(&multi, verified)?;
        assert!(route.uri.len() > novovm_network::discovery_control::MAX_UCA_QUERY_URI_BYTES);
        let wide = sign_relay_record_v1(
            identity,
            native_locator_id_v1(pins),
            vec![route],
            10,
            100,
            2,
        )?;
        let compact = sign_uca_node_coordinates(identity, kind.clone(), &wide, Some(witness), 20)?;
        encode_uca_node_locator_v2(&compact, pins, position)?;
        verify_relay_record_authenticity_v1(&compact, identity)?;
        assert_eq!(native_chain_query_address(&compact)?, Some(verified));
        let kept = IrohServiceEndpointV1::from_record(&compact)?;
        assert_eq!(kept.address.direct, vec![local]);
        assert_eq!(kept.address.relays, multi.address.relays);
        let expired = sign_uca_node_coordinates(identity, kind, &ordinary, Some(witness), 50)?;
        assert_eq!(native_chain_query_address(&expired)?, None);
        Ok(())
    }
    use super::*;
    use crate::native_pipeline::service::network::{
        native_locator_renewal, LOCATOR_PUBLICATION_INTERVAL, RENDEZVOUS_MAX_TTL_V1,
    };

    #[test]
    fn economic_genesis_locator_renews_inside_directory_lease_without_public_read() {
        let protocol =
            crate::native_pipeline::service::config::economic_genesis_protocol_commitment();
        let renewal = native_locator_renewal(protocol, false);
        assert_eq!(renewal, native_locator_renewal(protocol, true));
        // One signing interval, one publication interval and one directory
        // exchange must fit before the previous revision is retired.
        let publication_deadline = INSTALLED_SOURCE_BUDGET + Duration::from_secs(1);
        assert!(
            renewal + LOCATOR_PUBLICATION_INTERVAL + publication_deadline < RENDEZVOUS_MAX_TTL_V1
        );
        assert_eq!(
            native_locator_renewal([0; 32], false),
            Duration::from_secs(40)
        );
    }
}
