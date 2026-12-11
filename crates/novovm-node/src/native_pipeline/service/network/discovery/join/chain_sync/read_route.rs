//! An authenticated introducer may name a public reader, but cannot choose
//! the client's IP destinations. Only release-pinned peers use the usual scope.
use super::*;
use novovm_network::discovery_control::{native_locator_id_v1, public_read_locator_id_v1};

/// Build the nested carrier or query future directly across a short-lived
/// stack frame. Its caller retains only a pointer across polls. This matters
/// on the default Windows executable stack at low optimization levels.
#[inline(never)]
pub(super) fn boxed_read<F: std::future::Future>(
    create: impl FnOnce() -> F,
) -> std::pin::Pin<Box<F>> {
    Box::pin(create())
}

pub(crate) struct ReadRoute {
    address: IrohAddressV1,
    relay_only: Option<IrohConfigV1>,
    expires_at_ms: u64,
}

impl ReadRoute {
    pub(crate) fn pinned_validator(record: &PeerSignedRelayRecordV1) -> Result<Self> {
        Ok(Self {
            address: IrohServiceEndpointV1::from_record(record)?.address,
            relay_only: None,
            expires_at_ms: record.expires_at_ms,
        })
    }

    pub(super) fn new(record: &PeerSignedRelayRecordV1, profile: &Profile) -> Result<Self> {
        let mut address = IrohServiceEndpointV1::from_record(record)?.address;
        let relay_only = if profile
            .lookup_transport_keys
            .contains(&record.relay_public_key)
        {
            ensure!(
                record.record_id == native_locator_id_v1(profile.pins()),
                "fixed read locator domain differs"
            );
            None
        } else {
            ensure!(
                profile.public_read_referrals()
                    && record.record_id == public_read_locator_id_v1(profile.pins()),
                "read service lacks a signed public referral"
            );
            address.direct.clear();
            address
                .relays
                .retain(|relay| approved_read_relay(&profile.relays, relay));
            ensure!(
                !address.relays.is_empty(),
                "public read service has no release-approved relay"
            );
            Some(profile.carrier_config()?.with_relay_only()?)
        };
        Ok(Self {
            address,
            relay_only,
            expires_at_ms: record.expires_at_ms,
        })
    }

    pub(crate) fn native_address(
        &self,
        record: &PeerSignedRelayRecordV1,
    ) -> Result<Option<SocketAddr>> {
        if self.relay_only.is_none() {
            novovm_network::discovery_control::native_chain_query_address(record)
        } else {
            Ok(None)
        }
    }

    pub(crate) async fn run<T>(
        self,
        fixed_scope: &IrohScopeV1,
        budget: Option<Duration>,
        operation: impl AsyncFnOnce(&IrohScopeV1, IrohAddressV1) -> Result<T>,
    ) -> Result<T> {
        self.run_with_owner(fixed_scope, budget, None, operation)
            .await
    }

    pub(crate) async fn run_borrowed<T>(
        self,
        scope: &IrohScopeV1,
        budget: Duration,
        operation: impl AsyncFnOnce(&IrohScopeV1, IrohAddressV1) -> Result<T>,
    ) -> Result<T> {
        let remaining = self.expires_at_ms.saturating_sub(wall_ms()?);
        ensure!(remaining > 0, "installed read locator expired before dial");
        // Public referrals may only use an already retained relay-only owner.
        // Never downgrade the referral or start a second endpoint for the app.
        ensure!(
            self.relay_only.is_none() || scope.is_relay_only(),
            "public reader requires a retained relay-only endpoint"
        );
        let budget = budget.min(Duration::from_millis(remaining));
        tokio::time::timeout(budget, boxed_read(|| operation(scope, self.address))).await?
    }

    pub(crate) async fn run_with_owner<T>(
        self,
        fixed_scope: &IrohScopeV1,
        budget: Option<Duration>,
        relay_owner: Option<&tokio::sync::OnceCell<IrohEndpointOwnerV1>>,
        operation: impl AsyncFnOnce(&IrohScopeV1, IrohAddressV1) -> Result<T>,
    ) -> Result<T> {
        let remaining = self.expires_at_ms.saturating_sub(wall_ms()?);
        ensure!(remaining > 0, "installed read locator expired before dial");
        let Some(config) = self.relay_only else {
            let future = boxed_read(|| operation(fixed_scope, self.address));
            return match budget {
                Some(limit) => tokio::time::timeout(limit, future).await?,
                None => future.await,
            };
        };
        // Dropping direct hints on a normal Iroh endpoint still permits a
        // hole-punch upgrade. The restricted owner has no IP transport at all.
        let lease = Duration::from_millis(remaining);
        let deadline = Instant::now() + budget.unwrap_or(lease).min(lease);
        if let Some(relay_owner) = relay_owner {
            let owner = tokio::time::timeout_at(
                deadline.into(),
                relay_owner.get_or_try_init(|| bind_carrier(config)),
            )
            .await??;
            return owner
                .with_relay_only_service_v1(async |scope| {
                    let query = boxed_read(|| operation(scope, self.address));
                    tokio::time::timeout_at(deadline.into(), query).await?
                })
                .await;
        }
        let owner =
            tokio::time::timeout_at(deadline.into(), boxed_read(|| bind_carrier(config))).await??;
        let result = boxed_read(|| {
            owner.with_relay_only_service_v1(async |scope| {
                let query = boxed_read(|| operation(scope, self.address));
                tokio::time::timeout_at(deadline.into(), query).await?
            })
        })
        .await;
        let closed = boxed_read(|| owner.close()).await;
        let value = result?;
        closed?;
        Ok(value)
    }
}

/// Give fixed services first choice and reserve an early attempt for a public
/// reader if several fixed discovery-only services stall until their deadlines.
pub(in super::super) fn order_installed_candidates(
    candidates: impl IntoIterator<Item = PeerSignedRelayRecordV1>,
    profile: &Profile,
) -> Vec<PeerSignedRelayRecordV1> {
    use rand::seq::SliceRandom;
    let (mut fixed, mut public): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|record| {
        profile
            .lookup_transport_keys
            .contains(&record.relay_public_key)
    });
    let mut rng = rand::thread_rng();
    fixed.shuffle(&mut rng);
    public.shuffle(&mut rng);
    let mut ordered = Vec::with_capacity(fixed.len() + public.len());
    let mut fixed = fixed.into_iter();
    let mut public = public.into_iter();
    while fixed.len() + public.len() > 0 {
        ordered.extend(fixed.next());
        ordered.extend(public.next());
    }
    ordered
}

pub(super) async fn query_archive<T: 'static>(
    owner: &IrohEndpointOwnerV1,
    candidate: &PeerSignedRelayRecordV1,
    identity: TransportIdentity,
    domain: MessageDomain,
    profile: &Profile,
    budget: Duration,
    query: impl AsyncFnOnce(&mut QuerySession<'_>) -> Result<T> + 'static,
) -> Result<T> {
    query_archive_on(
        owner, candidate, identity, domain, profile, budget, false, query,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn query_archive_on<T: 'static>(
    owner: &IrohEndpointOwnerV1,
    candidate: &PeerSignedRelayRecordV1,
    identity: TransportIdentity,
    domain: MessageDomain,
    profile: &Profile,
    budget: Duration,
    borrow_only: bool,
    query: impl AsyncFnOnce(&mut QuerySession<'_>) -> Result<T> + 'static,
) -> Result<T> {
    let route = ReadRoute::new(candidate, profile)?;
    let peer = candidate.relay_public_key.clone();
    let operation = async move |scope: &IrohScopeV1, address| {
        let (mut stream, channel) =
            connect_route(scope, &address, &peer, identity, &domain).await?;
        let mut session = QuerySession::attach(&mut stream, channel, domain)?;
        boxed_read(|| query(&mut session)).await
    };
    owner
        .with_continuous_service_v4(
            || Ok(()),
            |scope| {
                boxed_read(|| async move {
                    if borrow_only {
                        route.run_borrowed(scope, budget, operation).await
                    } else {
                        route.run(scope, Some(budget), operation).await
                    }
                })
            },
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_public_read_does_not_dial_from_direct_owner() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(boxed_read(check_borrowed_public_read))
    }

    async fn check_borrowed_public_read() -> Result<()> {
        let local = IrohConfigV1::new(&[], "127.0.0.1".parse()?)?
            .with_bind_address("127.0.0.1:0".parse()?)?;
        let owner = bind_carrier(local).await?;
        let route = ReadRoute {
            address: IrohAddressV1 {
                endpoint_key: [1; 32],
                direct: Vec::new(),
                relays: Vec::new(),
            },
            relay_only: Some(IrohConfigV1::new(&[], "127.0.0.1".parse()?)?),
            expires_at_ms: wall_ms()? + 15_000,
        };
        let result = owner
            .with_continuous_service_v4(
                || Ok(()),
                |scope| {
                    boxed_read(|| {
                        route.run_borrowed(scope, Duration::from_secs(1), async |_, _| {
                            panic!("a public referral must not dial from a direct endpoint")
                        })
                    })
                },
            )
            .await;
        owner.close().await?;
        let result: Result<()> = result;
        assert_eq!(
            result.unwrap_err().to_string(),
            "public reader requires a retained relay-only endpoint"
        );
        Ok(())
    }
}
