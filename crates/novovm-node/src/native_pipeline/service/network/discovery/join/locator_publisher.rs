//! Refresh the directory lease of a locator signed by the running node.
use super::*;

pub fn run_installed_native_locator_publisher(
    profile_path: &Path,
    profile_sha256: &str,
    signed_locator_path: &Path,
    custody_path: &Path,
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
        validators
            .iter()
            .any(|v| v.transport_public_key == identity.public_key()),
        "locator publisher custody is not a validator transport identity of the installed chain"
    );

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let owner = bind_carrier(profile.carrier_config()?).await?;
            let pins = profile.pins();
            let mut previous: Option<PeerSignedRelayRecordV1> = None;
            loop {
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
                    let [first, second] =
                        prepare_directory_sources(&profile, &identity, read_seeds(base, &profile))?;
                    previous = Some(record.clone());
                    let identity = identity.clone();
                    let sources = profile.seeds.each_ref().map(|seed| fingerprint(&seed.transport_key));
                    owner.with_operation(
                        IrohControlV1::new(Instant::now() + INSTALLED_SOURCE_BUDGET + Duration::from_secs(1), || Ok(()))?,
                        |scope| Box::pin(async move {
                            let (first, second) = tokio::join!(
                                publish_to_source(scope, &identity, pins, first, &record, &bytes),
                                publish_to_source(scope, &identity, pins, second, &record, &bytes),
                            );
                            for (source, result) in sources.into_iter().zip([first, second]) {
                                match result {
                                    Ok(()) => println!("{}", serde_json::json!({
                                        "event": "native_node_locator_published",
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
                // Refresh within the existing 30-second directory lease, without
                // changing the node's signature or extending its signed lifetime.
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        })
}

async fn publish_to_source(
    scope: &IrohScopeV1,
    identity: &TransportIdentity,
    pins: Pins,
    candidates: Result<SeedCandidates>,
    record: &PeerSignedRelayRecordV1,
    bytes: &[u8],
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
            Exchange::Publisher(LocalLocators {
                ordinary: bytes.to_vec(),
                read_service: None,
            }),
            vec![record.relay_public_key.clone()],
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
        result.records.as_slice() == std::slice::from_ref(record),
        "directory did not return the exact signed locator after publication"
    );
    Ok(())
}
