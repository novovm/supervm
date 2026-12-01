use super::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LocalStatePolicy {
    pub(super) profile: PathBuf,
    pub(super) profile_sha256: String,
    pub(super) state_dir: PathBuf,
}

pub(super) fn observe_certified_local(
    runtime: &tokio::runtime::Runtime,
    discovery: &novovm_network::discovery_control::NativeLocatorDiscoveryV1,
    config: &ClientConfig,
    identity: &TransportIdentity,
    domain: &MessageDomain,
    authority: Rc<RefCell<InstalledUcaAuthority>>,
    selector: ApplicationGrantSelectorV1,
) -> Result<ApplicationGrantViewV1> {
    Ok(certified_local_with_head(
        runtime, discovery, config, identity, domain, authority, selector,
    )?
    .0)
}

pub(super) fn certified_local_with_head(
    runtime: &tokio::runtime::Runtime,
    discovery: &novovm_network::discovery_control::NativeLocatorDiscoveryV1,
    config: &ClientConfig,
    identity: &TransportIdentity,
    domain: &MessageDomain,
    authority: Rc<RefCell<InstalledUcaAuthority>>,
    selector: ApplicationGrantSelectorV1,
) -> Result<(ApplicationGrantViewV1, Status)> {
    use crate::native_pipeline::service::network::{connect_route, QuerySession};
    use novovm_network::{
        iroh_transport::IrohEndpointOwnerV1, product_service_lease::IrohServiceEndpointV1,
    };
    let discovery = discovery.clone();
    let identity = identity.clone();
    let domain = domain.clone();
    let validators = config.validators.clone();
    let budget = Duration::from_millis(config.timeout_ms.min(8000));
    runtime.block_on(async move {
        let owner = IrohEndpointOwnerV1::bind(discovery.carrier_config()?, || Ok(())).await?;
        let result = owner.with_continuous_service_v4(|| Ok(()), move |scope| Box::pin(async move {
            tokio::time::timeout(budget, Box::pin(async move {
                for validator in validators {
                    let peer = validator.transport_public_key;
                    let Ok(record) = discovery.lookup_original_chain_carrier(scope, &identity, &peer).await else {
                        continue;
                    };
                    let route = IrohServiceEndpointV1::from_record(&record)?.address;
                    let (mut stream, channel) =
                        connect_route(scope, &route, &peer, identity.clone(), &domain).await?;
                    let mut session = QuerySession::attach(&mut stream, channel, domain.clone())?;
                    let Answer::Status(before) = session.query(Query::Status).await? else {
                        anyhow::bail!("authenticated original validator status missing");
                    };
                    let view = authority.borrow_mut().read_current_device_grant(selector)?;
                    let Answer::Status(after) = session.query(Query::Status).await? else {
                        anyhow::bail!("authenticated original validator status missing after local grant check");
                    };
                    ensure!(
                        !before.recovering && !before.projection_failed && before.indexed_height == before.height
                            && !after.recovering && !after.projection_failed && after.indexed_height == after.height
                            && before.height == after.height && before.block_hash == after.block_hash
                            && before.state_root == after.state_root
                            && view.height == after.height && view.state_root == after.state_root,
                        "independently certified grant state differs from the live original chain"
                    );
                    return Ok((view, after));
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
