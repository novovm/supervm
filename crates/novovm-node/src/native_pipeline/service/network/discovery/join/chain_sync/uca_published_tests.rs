use super::*;
use crate::native_pipeline::service::network::discovery::join::{
    chain_sync::{checkpoint_root_in, read_snapshot::ReadSnapshot},
    read_snapshot_service::{serve, start_reader},
};
use novovm_network::{
    discovery_control::native_locator_id_v1, iroh_transport::IrohConfigV1,
    product_directory::sign_relay_record_v1, product_service_lease::IrohServiceEndpointV1,
};
use novovm_relay::transport_identity::ephemeral_transport_identity;
use std::{
    env,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;

#[test]
#[ignore = "requires real isolated H14 certified state and a fresh pinned proof review"]
fn real_registration_proof_falls_back_between_independent_snapshot_readers() -> Result<()> {
    let required = |name| env::var_os(name).with_context(|| format!("missing {name}"));
    let dir = PathBuf::from(required("NOVOVM_UCA_H14_PROFILE_DIR")?);
    let profile_path = dir.join("profile.json");
    let pin = env::var("NOVOVM_UCA_NATIVE_SDK_PROFILE_SHA256")?;
    let review = read_review::<UcaAuthorityReviewV1>(
        &dir.join("review.json"),
        &env::var("NOVOVM_UCA_NATIVE_SDK_REVIEW_SHA256")?,
    )?;
    require_registration(&review)?;
    let proof = read_cache_file(
        &PathBuf::from(required("NOVOVM_UCA_NUMBER_PROOF")?),
        MAX_UCA_NUMBER_PROOF_BYTES,
    )?;
    let digest = Sha256::digest(&proof).into();
    let number = "101131".parse()?;
    let mut authority = InstalledUcaAuthority::open(&profile_path, &pin)?;
    let expected = authority.verify_origin(&review, number, &proof)?;
    assert_eq!(expected.authority.height, 14);

    let mut profile = read_installed_profile(&profile_path, Some(&pin))?;
    let (domain, anchor) = profile.verification_domain()?;
    let pins = profile.pins();
    let archive = checkpoint_root_in(
        &PathBuf::from(required("NOVOVM_UCA_H14_ARCHIVE_STATE")?),
        &profile,
        anchor,
    )?;
    let make_reader = |corrupt: bool| -> Result<_> {
        let temp = tempfile::tempdir()?;
        let cache = checkpoint_root_in(&temp.path().canonicalize()?, &profile, anchor)?;
        let nodes = cache.join("state-nodes");
        fs::create_dir_all(&nodes)?;
        let header = format!("{:020}.proof", expected.authority.height);
        fs::copy(archive.join(&header), cache.join(&header))?;
        for entry in fs::read_dir(archive.join("state-nodes"))? {
            let entry = entry?;
            fs::copy(entry.path(), nodes.join(entry.file_name()))?;
        }
        store(&cache, &digest, &proof)?;
        store(&cache, &digest, &proof)?;
        if corrupt {
            let mut changed = proof.clone();
            *changed.last_mut().context("proof is empty")? ^= 1;
            fs::write(publication_path(&cache, &digest), changed)?;
        }
        let snapshot = ReadSnapshot::open(
            &temp.path().canonicalize()?,
            &profile_path,
            &pin,
            expected.authority.height,
            NonZeroUsize::new(fs::read_dir(&nodes)?.count()).context("no certified state nodes")?,
            Instant::now() + Duration::from_secs(60),
        )?;
        Ok((temp, snapshot))
    };
    let (_bad_data, bad_snapshot) = make_reader(true)?;
    let (_good_data, good_snapshot) = make_reader(false)?;
    let library = profile_base(&profile_path)?.join(&profile.library);
    let identity = || {
        ephemeral_transport_identity(&library, &profile.library_sha256)
            .map(|(identity, _)| identity)
    };
    let bad = identity()?;
    let good = identity()?;
    let recipient = identity()?;
    assert_ne!(bad.public_key(), good.public_key());
    profile.lookup_transport_keys = vec![bad.public_key().to_vec(), good.public_key().to_vec()];

    let (downloaded, serving) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(read_route::boxed_read(|| async {
            let loopback = || -> Result<_> {
                Ok(IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
                    .with_bind_address("127.0.0.1:0".parse()?)?)
            };
            let bad_owner = bind_carrier(loopback()?).await?;
            let good_owner = bind_carrier(loopback()?).await?;
            let client = bind_carrier(loopback()?).await?;
            let (bad_ready, bad_record) = oneshot::channel();
            let (good_ready, good_record) = oneshot::channel();
            let (stop_bad, bad_stop) = oneshot::channel();
            let (stop_good, good_stop) = oneshot::channel();
            let bad_reader = run_reader(&bad_owner, bad, pins, bad_snapshot, bad_ready, bad_stop);
            let good_reader = run_reader(
                &good_owner,
                good,
                pins,
                good_snapshot,
                good_ready,
                good_stop,
            );
            let request = read_route::boxed_read(|| async {
                let bad = bad_record.await?;
                let good = good_record.await?;
                let result = read_route::boxed_read(|| {
                    fetch_from_readers(
                        &client,
                        &profile,
                        &domain,
                        &recipient,
                        vec![bad, good.clone()],
                        digest,
                        true,
                    )
                })
                .await;
                let _ = stop_bad.send(());
                let _ = stop_good.send(());
                let result = result?;
                assert_eq!(result.1, fingerprint(&good.relay_public_key));
                Ok::<_, anyhow::Error>(result)
            });
            let (_, _, result) = tokio::try_join!(bad_reader, good_reader, request)?;
            bad_owner.close().await?;
            good_owner.close().await?;
            client.close().await?;
            Ok::<_, anyhow::Error>(result)
        }))?;
    assert_eq!(downloaded, proof);
    let mut offline = InstalledUcaAuthority::open(&profile_path, &pin)?;
    let verified = offline.verify_origin(&review, number, &downloaded)?;
    assert_eq!(verified.authority, expected.authority);
    assert_eq!(verified.number, number);
    println!("UCA published proof verified after provider fallback height={} state_root={} number={} proof_sha256={} bytes={} provider={serving}",
        verified.authority.height, super::super::hex(&verified.authority.state_root),
        verified.number, fingerprint(&downloaded), downloaded.len());
    Ok(())
}

type Pins = (u64, [u8; 32], [u8; 32]);

fn run_reader(
    owner: &IrohEndpointOwnerV1,
    identity: TransportIdentity,
    pins: Pins,
    snapshot: ReadSnapshot,
    ready: oneshot::Sender<PeerSignedRelayRecordV1>,
    stop: oneshot::Receiver<()>,
) -> impl std::future::Future<Output = Result<()>> + '_ {
    read_route::boxed_read(|| async move {
        let resources = novovm_network::service_concurrency::ServiceConcurrencyV1::from_host();
        let (ingress, worker) = start_reader(Arc::new(Mutex::new(snapshot)), resources)?;
        let outcome = owner.with_continuous_service_v4(|| Ok(()), move |scope| {
            read_route::boxed_read(|| async move {
                let now = super::super::super::wall_ms()?;
                let record = sign_relay_record_v1(
                    &identity, native_locator_id_v1(pins),
                    vec![IrohServiceEndpointV1 {instance: rand::random(), address: scope.address()? }.endpoint()?],
                    now, now + 30_000, now,
                )?;
                ready.send(record).map_err(|_| anyhow::anyhow!("fixture client closed"))?;
                tokio::select! {
                    result = serve(scope, identity, pins, ingress, Some(Instant::now() + Duration::from_secs(30))) => result,
                    _ = stop => Ok(()),
                }
            })
        }).await;
        worker.await?;
        outcome
    })
}
