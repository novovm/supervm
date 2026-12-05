use super::*;
use crate::native_pipeline::service::network::{connect_route_observed, QuerySession};
use novovm_network::{
    bound_session::BoundSessionError,
    discovery_control::NativeLocatorDiscoveryV1,
    iroh_transport::{
        iroh_stream_failure_kind_v1, IrohAddressV1, IrohConfigV1, IrohConnectUnavailableV1,
        IrohConnectionFailureKindV1, IrohEndpointOwnerV1, IrohScopeV1, IrohStreamFailureKindV1,
    },
    native_application::timing::record,
    novorudp::endpoint::NativePeer,
    product_directory::PeerSignedRelayRecordV1,
    product_service_lease::IrohServiceEndpointV1,
};
use std::{cell::RefCell, rc::Rc};

fn query_carrier_unavailable(error: &anyhow::Error) -> bool {
    let transport = match error.downcast_ref::<BoundSessionError>() {
        Some(BoundSessionError::Transport(cause)) => cause,
        Some(_) => return false,
        None => error,
    };
    transport.is::<IrohConnectUnavailableV1>()
        || matches!(
            iroh_stream_failure_kind_v1(transport),
            Some(
                IrohStreamFailureKindV1::FinishedEarly
                    | IrohStreamFailureKindV1::Reset
                    | IrohStreamFailureKindV1::Connection(
                        IrohConnectionFailureKindV1::Timeout
                            | IrohConnectionFailureKindV1::Reset
                            | IrohConnectionFailureKindV1::RemoteGracefulClose
                    )
            )
        )
}

async fn read_carrier_head(
    scope: &IrohScopeV1,
    route: &IrohAddressV1,
    identity: TransportIdentity,
    domain: &MessageDomain,
    locator: &PeerSignedRelayRecordV1,
    authority: &RefCell<InstalledUcaAuthority>,
    selector: ApplicationGrantSelectorV1,
) -> Result<(ApplicationGrantViewV1, Status)> {
    let observe = |stage| record("authority-followed", format_args!("{stage}"));
    let read = async |identity, selector| {
        let (mut stream, channel) = connect_route_observed(
            scope,
            route,
            &locator.relay_public_key,
            identity,
            domain,
            observe,
        )
        .await?;
        let session = QuerySession::attach(&mut stream, channel, domain.clone())?;
        read_at_live_head(session, authority, selector).await
    };
    match read(identity.clone(), selector.clone()).await {
        Err(error) if query_carrier_unavailable(&error) => {
            if wall_ms()? >= locator.expires_at_ms {
                return Err(error);
            }
            record(
                "authority-followed",
                format_args!("retry_same_signed_carrier"),
            );
            read(identity, selector).await
        }
        result => result,
    }
}

#[derive(Default)]
pub(super) struct AuthorityCarriers {
    discovery: tokio::sync::OnceCell<IrohEndpointOwnerV1>,
    relay_only: tokio::sync::OnceCell<IrohEndpointOwnerV1>,
}

impl AuthorityCarriers {
    async fn discovery(
        &self,
        config: impl FnOnce() -> Result<IrohConfigV1>,
    ) -> Result<&IrohEndpointOwnerV1> {
        self.discovery
            .get_or_try_init(|| async { IrohEndpointOwnerV1::bind(config()?, || Ok(())).await })
            .await
    }

    pub(super) async fn close(&self) -> Result<()> {
        let mut result = Ok(());
        for owner in [&self.discovery, &self.relay_only]
            .into_iter()
            .filter_map(|cell| cell.get())
        {
            result = result.and(owner.close().await);
        }
        result
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LocalStatePolicy {
    pub(super) profile: PathBuf,
    pub(super) profile_sha256: String,
    pub(super) state_dir: PathBuf,
}

pub(super) fn observe_certified_local(
    runtime: &tokio::runtime::Runtime,
    discovery: &NativeLocatorDiscoveryV1,
    config: &ClientConfig,
    identity: &TransportIdentity,
    domain: &MessageDomain,
    authority: Rc<RefCell<InstalledUcaAuthority>>,
    carriers: Rc<AuthorityCarriers>,
    selector: ApplicationGrantSelectorV1,
) -> Result<ApplicationGrantViewV1> {
    Ok(certified_local_with_head(
        runtime, discovery, config, identity, domain, authority, carriers, selector,
    )?
    .0)
}

pub(super) fn certified_local_with_head(
    runtime: &tokio::runtime::Runtime,
    discovery: &NativeLocatorDiscoveryV1,
    config: &ClientConfig,
    identity: &TransportIdentity,
    domain: &MessageDomain,
    authority: Rc<RefCell<InstalledUcaAuthority>>,
    carriers: Rc<AuthorityCarriers>,
    selector: ApplicationGrantSelectorV1,
) -> Result<(ApplicationGrantViewV1, Status)> {
    let discovery = discovery.clone();
    let identity = identity.clone();
    let domain = domain.clone();
    let validators = config.validators.clone();
    // The worker gives unnumbered requests ten seconds. Keep time for the pipe
    // reply after the two authenticated status reads.
    let budget = Duration::from_millis(config.timeout_ms.min(9000));
    runtime.block_on(async move {
        tokio::time::timeout(budget, Box::pin(async move {
            let owner = carriers.discovery(|| discovery.carrier_config()).await?;
            let retained = carriers.clone();
            owner.with_continuous_service_v4(|| Ok(()), move |scope| Box::pin(async move {
                let followed = authority.borrow().followed_query_locators(&identity)?;
                for (locator, route) in followed {
                    record("authority-followed", format_args!("verified_locator"));
                    let peer = locator.relay_public_key.clone();
                    if let Some(address) = route.native_address(&locator)? {
                        let session = QuerySession::connect_native(
                            identity.clone(), NativePeer { key: peer, address }, domain.clone(),
                        )?;
                        let checked = read_at_live_head(session, &authority, selector).await;
                        if checked.is_ok() {
                            record("authority-followed", format_args!("verified_live_native_head"));
                        }
                        return checked;
                    }
                    let checked = route.run_with_owner(scope, Some(budget), Some(&retained.relay_only), async |scope, address| {
                        read_carrier_head(scope, &address, identity.clone(), &domain, &locator, &authority, selector.clone()).await
                    }).await;
                    match checked {
                        Ok(head) => {
                            record("authority-followed", format_args!("verified_live_carrier_head"));
                            return Ok(head);
                        }
                        Err(error) if query_carrier_unavailable(&error) => {
                            record("authority-followed", format_args!("transport_unavailable"));
                        }
                        Err(error) => return Err(error),
                    }
                }

                record("authority-followed", format_args!("validator_discovery"));
                for validator in validators {
                    let peer = validator.transport_public_key;
                    let Ok(locator) = discovery.lookup_original_chain_carrier(scope, &identity, &peer).await else {
                        continue;
                    };
                    let route = IrohServiceEndpointV1::from_record(&locator)?.address;
                    match read_carrier_head(
                        scope, &route, identity.clone(), &domain, &locator, &authority, selector.clone(),
                    ).await {
                        Ok(head) => return Ok(head),
                        Err(error) if query_carrier_unavailable(&error) => {
                            record("authority-followed", format_args!("transport_unavailable"));
                            continue;
                        }
                        Err(error) => return Err(error),
                    }
                }
                anyhow::bail!("no signed original validator carrier for current authorization")
            })).await
        })).await?
    })
}

async fn read_at_live_head(
    mut session: QuerySession<'_>,
    authority: &RefCell<InstalledUcaAuthority>,
    selector: ApplicationGrantSelectorV1,
) -> Result<(ApplicationGrantViewV1, Status)> {
    let Answer::Status(before) = session.query(Query::Status).await? else {
        anyhow::bail!("authenticated original chain status missing");
    };
    record("authority-followed", format_args!("first_status"));
    ensure!(
        !before.recovering && !before.projection_failed && before.indexed_height == before.height,
        "authenticated original chain is not ready for an authority read"
    );
    let (view, certified_block_hash) = {
        let mut authority = authority.borrow_mut();
        let view = authority.read_current_device_grant(selector)?;
        (view, authority.authenticated_grant_block_hash())
    };
    record("authority-followed", format_args!("certified_local_grant"));
    ensure!(
        certified_block_hash == Some(before.block_hash)
            && view.height == before.height
            && view.state_root == before.state_root,
        "independently certified grant state differs from the live original chain"
    );
    let Answer::Status(after) = session.query(Query::Status).await? else {
        anyhow::bail!("authenticated original chain status missing after local grant check");
    };
    record("authority-followed", format_args!("second_status"));
    ensure!(
        !after.recovering
            && !after.projection_failed
            && after.indexed_height == after.height
            && before.height == after.height
            && before.block_hash == after.block_hash
            && before.state_root == after.state_root,
        "independently certified grant state differs from the live original chain"
    );
    Ok((view, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn independent_authority_reads_retain_one_endpoint_until_pipe_close() -> Result<()> {
        let carriers = AuthorityCarriers::default();
        let initial = carriers
            .discovery(|| IrohConfigV1::new(&[], "127.0.0.1".parse()?))
            .await?;
        let subsequent = carriers
            .discovery(|| anyhow::bail!("a later request must retain the same endpoint"))
            .await?;
        assert_eq!(initial.snapshot().instance, subsequent.snapshot().instance);
        for owner in [initial, subsequent] {
            owner
                .with_continuous_service_v4(|| Ok(()), |_| Box::pin(async { Ok(()) }))
                .await?;
        }
        assert_eq!(subsequent.snapshot().operations_started, 2);
        carriers.close().await?;
        assert!(initial.snapshot().closed);
        Ok(())
    }

    #[test]
    fn source_retry_does_not_treat_policy_or_unclassified_errors_as_transport() {
        for error in [
            BoundSessionError::Authentication(anyhow::anyhow!("peer authentication failed")).into(),
            BoundSessionError::Local(anyhow::anyhow!("local key unavailable")).into(),
            BoundSessionError::Transport(anyhow::anyhow!("unclassified carrier failure")).into(),
            anyhow::anyhow!(
                "independently certified grant state differs from the live original chain"
            ),
        ] {
            assert!(!query_carrier_unavailable(&error));
        }
    }
}
