use super::*;
use crate::native_pipeline::service::network::{connect_route_observed, QuerySession};
use novovm_network::{
    bound_session::BoundSessionError,
    discovery_control::NativeLocatorDiscoveryV1,
    iroh_transport::{
        iroh_stream_failure_kind_v1, IrohConnectUnavailableV1, IrohConnectionFailureKindV1,
        IrohEndpointOwnerV1, IrohStreamFailureKindV1,
    },
    native_application::timing::record,
    novorudp::endpoint::NativePeer,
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

async fn connect_authority_route<'a>(
    scope: &'a novovm_network::iroh_transport::IrohScopeV1,
    route: &novovm_network::iroh_transport::IrohAddressV1,
    peer: &[u8],
    identity: TransportIdentity,
    domain: &MessageDomain,
    expires_at_ms: u64,
) -> Result<(
    novovm_network::carrier_stream::CarrierStreamV1<'a>,
    novovm_network::transport_binding::BoundSecureChannelV1,
)> {
    let observe = |stage| record("authority-followed", format_args!("{stage}"));
    let attempt =
        connect_route_observed(scope, route, peer, identity.clone(), domain, observe).await;
    match attempt {
        Err(error) if query_carrier_unavailable(&error) => {
            if wall_ms()? >= expires_at_ms {
                return Err(error);
            }
            record(
                "authority-followed",
                format_args!("retry_same_signed_carrier"),
            );
            connect_route_observed(scope, route, peer, identity, domain, observe).await
        }
        result => result,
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
    relay_owner: Rc<tokio::sync::OnceCell<IrohEndpointOwnerV1>>,
    selector: ApplicationGrantSelectorV1,
) -> Result<ApplicationGrantViewV1> {
    Ok(certified_local_with_head(
        runtime,
        discovery,
        config,
        identity,
        domain,
        authority,
        relay_owner,
        selector,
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
    relay_owner: Rc<tokio::sync::OnceCell<IrohEndpointOwnerV1>>,
    selector: ApplicationGrantSelectorV1,
) -> Result<(ApplicationGrantViewV1, Status)> {
    let discovery = discovery.clone();
    let identity = identity.clone();
    let domain = domain.clone();
    let validators = config.validators.clone();
    // The worker gives unnumbered requests ten seconds. Keep time for the
    // pipe reply and endpoint cleanup after the two authenticated status reads.
    let budget = Duration::from_millis(config.timeout_ms.min(9000));
    runtime.block_on(async move {
        let owner = IrohEndpointOwnerV1::bind(discovery.carrier_config()?, || Ok(())).await?;
        let result = owner.with_continuous_service_v4(|| Ok(()), move |scope| Box::pin(async move {
            tokio::time::timeout(budget, Box::pin(async move {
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
                    let checked = route.run_with_owner(scope, Some(budget), Some(&relay_owner), async |scope, address| {
                        let (mut stream, channel) =
                            connect_authority_route(scope, &address, &peer, identity.clone(), &domain, locator.expires_at_ms).await?;
                        let session = QuerySession::attach(&mut stream, channel, domain.clone())?;
                        read_at_live_head(session, &authority, selector.clone()).await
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
                    let (mut stream, channel) = match connect_authority_route(
                        scope, &route, &peer, identity.clone(), &domain, locator.expires_at_ms,
                    ).await {
                        Ok(connection) => connection,
                        Err(error) if query_carrier_unavailable(&error) => {
                            record("authority-followed", format_args!("transport_unavailable"));
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    let session = QuerySession::attach(&mut stream, channel, domain.clone())?;
                    return read_at_live_head(session, &authority, selector).await;
                }
                anyhow::bail!("no signed original validator carrier for current authorization")
            })).await?
        })).await;
        let closed = owner.close().await;
        let value = result?;
        closed?;
        Ok(value)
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
    let (view, certified_block_hash) = {
        let mut authority = authority.borrow_mut();
        let view = authority.read_current_device_grant(selector)?;
        (view, authority.authenticated_grant_block_hash())
    };
    record("authority-followed", format_args!("certified_local_grant"));
    let Answer::Status(after) = session.query(Query::Status).await? else {
        anyhow::bail!("authenticated original chain status missing after local grant check");
    };
    ensure!(
        !before.recovering
            && !before.projection_failed
            && before.indexed_height == before.height
            && !after.recovering
            && !after.projection_failed
            && after.indexed_height == after.height
            && before.height == after.height
            && before.block_hash == after.block_hash
            && before.state_root == after.state_root
            && certified_block_hash == Some(after.block_hash)
            && view.height == after.height
            && view.state_root == after.state_root,
        "independently certified grant state differs from the live original chain"
    );
    Ok((view, after))
}

#[cfg(test)]
mod tests {
    use super::*;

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
