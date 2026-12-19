use super::*;
use crate::native_pipeline::consensus::native::NATIVE_QUERY_IDLE_TIMEOUT;
use crate::native_pipeline::service::network::{connect_route_observed, QuerySession, ReadRoute};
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
use tokio::{
    sync::{mpsc, oneshot, OnceCell},
    task::{JoinHandle, LocalSet},
};

type HeadReadResult = Result<(ApplicationGrantViewV1, Status)>;

struct HeadRead {
    selector: ApplicationGrantSelectorV1,
    reply: oneshot::Sender<HeadReadResult>,
}

struct RetainedCarrierQuery {
    locator: PeerSignedRelayRecordV1,
    requests: mpsc::Sender<HeadRead>,
    task: JoinHandle<()>,
    observed_at: Instant,
}

impl RetainedCarrierQuery {
    fn matches(&self, locator: &PeerSignedRelayRecordV1, budget: Duration) -> bool {
        self.locator == *locator
            && !self.requests.is_closed()
            && self.observed_at.elapsed() < NATIVE_QUERY_IDLE_TIMEOUT.saturating_sub(budget)
    }

    async fn read(&self, selector: ApplicationGrantSelectorV1) -> HeadReadResult {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(HeadRead { selector, reply })
            .await
            .map_err(|_| anyhow::anyhow!("authenticated read connection retired"))?;
        response
            .await
            .context("authenticated read connection ended")?
    }
}

impl Drop for RetainedCarrierQuery {
    fn drop(&mut self) {
        self.task.abort();
    }
}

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
        let mut session = QuerySession::attach(&mut stream, channel, domain.clone())?;
        read_at_live_head(&mut session, authority, selector).await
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

async fn serve_carrier_queries(
    scope: &IrohScopeV1,
    address: &IrohAddressV1,
    identity: &TransportIdentity,
    domain: &MessageDomain,
    locator: &PeerSignedRelayRecordV1,
    authority: &RefCell<InstalledUcaAuthority>,
    active: &mut Option<HeadRead>,
    requests: &mut mpsc::Receiver<HeadRead>,
) -> Result<()> {
    ensure!(
        wall_ms()? < locator.expires_at_ms,
        "authority locator expired"
    );
    let (mut stream, channel) = connect_route_observed(
        scope,
        address,
        &locator.relay_public_key,
        identity.clone(),
        domain,
        |stage| record("authority-followed", format_args!("{stage}")),
    )
    .await?;
    let mut session = QuerySession::attach(&mut stream, channel, domain.clone())?;
    while let Some(request) = active.as_ref() {
        ensure!(
            wall_ms()? < locator.expires_at_ms,
            "authority locator expired"
        );
        let checked = read_at_live_head(&mut session, authority, request.selector.clone()).await;
        if checked.as_ref().is_err_and(query_carrier_unavailable) {
            return checked.map(|_| ());
        }
        ensure!(
            wall_ms()? < locator.expires_at_ms,
            "authority locator expired"
        );
        let checked_ok = checked.is_ok();
        let Some(request) = active.take() else { break };
        if request.reply.send(checked).is_err() || !checked_ok {
            break;
        }
        *active = tokio::time::timeout(NATIVE_QUERY_IDLE_TIMEOUT, requests.recv())
            .await
            .ok()
            .flatten();
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct AuthorityCarriers {
    discovery: Rc<OnceCell<IrohEndpointOwnerV1>>,
    relay_only: Rc<OnceCell<IrohEndpointOwnerV1>>,
    queries: RefCell<Option<RetainedCarrierQuery>>,
    tasks: LocalSet,
}

impl AuthorityCarriers {
    pub(super) fn read_published(
        &self,
        runtime: &tokio::runtime::Runtime,
        discovery: &NativeLocatorDiscoveryV1,
        validator: &[u8],
        identity: &TransportIdentity,
        domain: &MessageDomain,
        authority: Rc<RefCell<InstalledUcaAuthority>>,
        selector: ApplicationGrantSelectorV1,
        budget: Duration,
    ) -> HeadReadResult {
        let discovery = discovery.clone();
        let validator = validator.to_vec();
        let identity = identity.clone();
        let domain = domain.clone();
        self.tasks.block_on(runtime, async {
            tokio::time::timeout(budget, async {
                let now = wall_ms()?;
                let retained = self.queries.take().filter(|query| {
                    query.locator.relay_public_key == validator
                        && now < query.locator.expires_at_ms
                        && query.matches(&query.locator, budget)
                });
                if let Some(mut query) = retained {
                    record(
                        "authority-followed",
                        format_args!("reuse_signed_validator_query"),
                    );
                    match query.read(selector.clone()).await {
                        Ok(head) => {
                            query.observed_at = Instant::now();
                            self.queries.replace(Some(query));
                            return Ok(head);
                        }
                        Err(error) if query_carrier_unavailable(&error) => {}
                        Err(error) => return Err(error),
                    }
                }
                let owner = self.discovery(|| discovery.carrier_config()).await?;
                let lookup_identity = identity.clone();
                let lookup_validator = validator.clone();
                let locator = owner
                    .with_continuous_service_v4(
                        || Ok(()),
                        move |scope| {
                            Box::pin(async move {
                                discovery
                                    .lookup_original_chain_carrier(
                                        scope,
                                        &lookup_identity,
                                        &lookup_validator,
                                    )
                                    .await
                            })
                        },
                    )
                    .await?;
                ensure!(
                    locator.relay_public_key == validator && wall_ms()? < locator.expires_at_ms,
                    "signed validator locator expired or changed identity"
                );
                record(
                    "authority-followed",
                    format_args!("verified_validator_locator"),
                );
                let route = ReadRoute::pinned_validator(&locator)?;
                let mut query = self.start_query(route, locator, identity, domain, authority);
                let head = query.read(selector).await?;
                query.observed_at = Instant::now();
                self.queries.replace(Some(query));
                record(
                    "authority-followed",
                    format_args!("verified_certified_carrier_grant"),
                );
                Ok(head)
            })
            .await?
        })
    }

    async fn discovery(
        &self,
        config: impl FnOnce() -> Result<IrohConfigV1>,
    ) -> Result<&IrohEndpointOwnerV1> {
        self.discovery
            .get_or_try_init(|| async { IrohEndpointOwnerV1::bind(config()?, || Ok(())).await })
            .await
    }

    fn start_query(
        &self,
        route: ReadRoute,
        locator: PeerSignedRelayRecordV1,
        identity: TransportIdentity,
        domain: MessageDomain,
        authority: Rc<RefCell<InstalledUcaAuthority>>,
    ) -> RetainedCarrierQuery {
        let (requests, mut inbox) = mpsc::channel(1);
        let fixed = self.discovery.clone();
        let restricted = self.relay_only.clone();
        let signed = locator.clone();
        let task = tokio::task::spawn_local(Box::pin(async move {
            let Some(fixed) = fixed.get() else { return };
            let result = fixed.with_continuous_service_v4(|| Ok(()), move |scope| Box::pin(async move {
                let mut active = inbox.recv().await;
                if active.is_none() { return Ok(()); }
                let outcome = route.run_with_owner(scope, None, Some(&restricted), async |scope, address| {
                    let run = async |active: &mut Option<HeadRead>, inbox: &mut mpsc::Receiver<HeadRead>| {
                        serve_carrier_queries(scope, &address, &identity, &domain, &signed, &authority, active, inbox).await
                    };
                    match run(&mut active, &mut inbox).await {
                        Err(error) if query_carrier_unavailable(&error) && wall_ms()? < signed.expires_at_ms => {
                            record("authority-followed", format_args!("retry_same_signed_carrier"));
                            run(&mut active, &mut inbox).await
                        }
                        result => result,
                    }
                }).await;
                if let (Err(error), Some(request)) = (outcome, active) {
                    let _ = request.reply.send(Err(error));
                }
                Ok(())
            })).await;
            if result.is_err() {
                record("authority-followed", format_args!("query_scope_stopped"));
            }
        }));
        RetainedCarrierQuery {
            locator,
            requests,
            task,
            observed_at: Instant::now(),
        }
    }

    pub(super) fn close(&self, runtime: &tokio::runtime::Runtime) -> Result<()> {
        self.queries.take();
        self.tasks.block_on(runtime, self.close_endpoints())
    }

    async fn close_endpoints(&self) -> Result<()> {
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
    /// The original NOVONET follower maintains this certified store independently.
    #[serde(default)]
    pub(super) background_follow: bool,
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
    // Leave time for the pipe reply after the two authenticated status reads.
    let budget = Duration::from_millis(config.timeout_ms.min(PUBLISHED_AUTHORITY_QUERY_TIMEOUT_MS));
    let retained = carriers.clone();
    carriers.tasks.block_on(runtime, async move {
        let read = tokio::time::timeout(budget, Box::pin(async move {
            let owner = retained.discovery(|| discovery.carrier_config()).await?;
            let retained = retained.clone();
            owner.with_continuous_service_v4(|| Ok(()), move |scope| Box::pin(async move {
                let followed = authority.borrow().followed_query_locators(&identity)?;
                for (locator, route) in followed {
                    record("authority-followed", format_args!("verified_locator"));
                    if let Some(address) = route.native_address(&locator)? {
                        retained.queries.take();
                        let mut session = QuerySession::connect_native(
                            identity.clone(), NativePeer { key: locator.relay_public_key, address }, domain.clone(),
                        )?;
                        let checked = read_at_live_head(&mut session, &authority, selector).await;
                        if checked.is_ok() {
                            record("authority-followed", format_args!("verified_live_native_head"));
                        }
                        return checked;
                    }
                    let prior = retained.queries.take().filter(|entry| entry.matches(&locator, budget));
                    let mut source = match prior {
                        Some(entry) => {
                            record("authority-followed", format_args!("reuse_authenticated_query"));
                            entry
                        }
                        None => retained.start_query(route, locator, identity.clone(), domain.clone(), authority.clone()),
                    };
                    let checked = source.read(selector.clone()).await;
                    match checked {
                        Ok(head) => {
                            source.observed_at = Instant::now();
                            retained.queries.replace(Some(source));
                            record("authority-followed", format_args!("verified_live_carrier_head"));
                            return Ok(head);
                        }
                        Err(error) if query_carrier_unavailable(&error) => {
                            record("authority-followed", format_args!("transport_unavailable"));
                        }
                        Err(error) => return Err(error),
                    }
                }

                retained.queries.take();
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
        })).await;
        if read.is_err() {
            record("authority-followed", format_args!("authority_budget_exhausted"));
        }
        read?
    })
}

async fn read_at_live_head(
    session: &mut QuerySession<'_>,
    authority: &RefCell<InstalledUcaAuthority>,
    selector: ApplicationGrantSelectorV1,
) -> Result<(ApplicationGrantViewV1, Status)> {
    let Answer::Status(before) = session.query(Query::Status).await? else {
        anyhow::bail!("authenticated original chain status missing");
    };
    record("authority-followed", format_args!("first_status"));
    if before.recovering || before.projection_failed || before.indexed_height != before.height {
        record(
            "authority-followed",
            format_args!(
                "initial_status_not_ready height={} indexed={} recovering={} projection_failed={}",
                before.height, before.indexed_height, before.recovering, before.projection_failed,
            ),
        );
        anyhow::bail!("authenticated original chain is not ready for an authority read");
    }
    let (view, certified_block_hash) = {
        let mut authority = authority.borrow_mut();
        let view = authority.read_current_device_grant(selector)?;
        (view, authority.authenticated_grant_block_hash())
    };
    record("authority-followed", format_args!("certified_local_grant"));
    let block_matches = certified_block_hash == Some(before.block_hash);
    let root_matches = view.state_root == before.state_root;
    if view.height != before.height || !block_matches || !root_matches {
        record("authority-followed", format_args!(
            "certified_head_mismatch local_height={} online_height={} block_matches={} root_matches={}",
            view.height, before.height, block_matches, root_matches,
        ));
        anyhow::bail!("independently certified grant state differs from the live original chain");
    }
    record("authority-followed", format_args!("second_status_started"));
    let after = match session.query(Query::Status).await {
        Ok(Answer::Status(status)) => status,
        Ok(answer) => {
            let kind = match answer {
                Answer::Error(novovm_protocol::native_query::QueryError::Busy) => "busy",
                Answer::Error(novovm_protocol::native_query::QueryError::Unavailable) => {
                    "unavailable"
                }
                _ => "unexpected_response",
            };
            record(
                "authority-followed",
                format_args!("second_status_no_result {kind}"),
            );
            anyhow::bail!("authenticated original chain status missing after local grant check");
        }
        Err(error) => {
            let kind = if query_carrier_unavailable(&error) {
                "carrier_unavailable"
            } else {
                match error.downcast_ref::<BoundSessionError>() {
                    Some(BoundSessionError::Transport(_)) => "other_transport",
                    Some(BoundSessionError::Authentication(_)) => "authentication",
                    Some(BoundSessionError::Local(_)) => "local",
                    _ => "unclassified",
                }
            };
            record(
                "authority-followed",
                format_args!("second_status_failed {kind}"),
            );
            return Err(error);
        }
    };
    record("authority-followed", format_args!("second_status"));
    let ready =
        !after.recovering && !after.projection_failed && after.indexed_height == after.height;
    let block_matches = before.block_hash == after.block_hash;
    let root_matches = before.state_root == after.state_root;
    if !ready || before.height != after.height || !block_matches || !root_matches {
        record("authority-followed", format_args!(
            "final_status_mismatch initial_height={} final_height={} ready={} block_matches={} root_matches={}",
            before.height, after.height, ready, block_matches, root_matches,
        ));
        anyhow::bail!("independently certified grant state differs from the live original chain");
    }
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
        carriers.close_endpoints().await?;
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
