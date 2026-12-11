//! Drive one retained native object link across authenticated native TLS relay carriers.

use super::TlsScopeV1;
use crate::{
    bound_session::{authenticate_bound_session_observed, BoundSessionError},
    carrier_stream::{is_carrier_io_failure, CarrierStreamV1},
    duplex::{
        byte_stream::{relay_paths_unavailable, RelayByteStreamControlV1},
        product_relay_client::ProductRelayClientConfigV1,
        HandshakeReplayCacheV1,
    },
    novorudp::{
        carrier_io::NativeCarrierPump, endpoint::NativeEndpoint, object_link::NativeObjectLink,
    },
    product_overlay::TransportIdentity,
    transport_binding::BoundSecureChannelV1,
};
use anyhow::{Context, Result};
use std::{
    future::poll_fn,
    io,
    sync::Arc,
    task::{Context as TaskContext, Poll},
    time::{Duration, Instant},
};

pub struct NativeRelayObjectRouteV1 {
    pub identity: TransportIdentity,
    pub candidates: Vec<ProductRelayClientConfigV1>,
    pub remote_device_key: Vec<u8>,
    pub remote_endpoint_key: [u8; 32],
    pub initiator: bool,
    pub streams: Vec<u64>,
    pub deadline: Instant,
}

impl TlsScopeV1 {
    /// Run the same application poller and object owner after a carrier loss.
    /// The caller supplies current UCA/device authorization and its existing
    /// application work. Authentication and authorization errors end the run.
    pub async fn run_native_relay_objects<T>(
        &self,
        route: NativeRelayObjectRouteV1,
        authorize: impl Fn() -> Result<()> + Send + Sync + 'static,
        mut authorize_adoption: impl FnMut(&BoundSecureChannelV1) -> Result<()>,
        make_link: impl FnOnce(NativeEndpoint) -> Result<NativeObjectLink>,
        mut poll_application: impl FnMut(
            &mut NativeObjectLink,
            &str,
            &mut TaskContext<'_>,
        ) -> Poll<Result<T>>,
    ) -> Result<T> {
        let authorize = Arc::new(authorize);
        tokio::time::timeout_at(route.deadline.into(), async {
            let mut make_link = Some(make_link);
            let mut link = None;
            let mut replay = HandshakeReplayCacheV1::new(8);
            let mut backoff = Duration::from_millis(20);
            loop {
                authorize()?;
                let live_grant = authorize.clone();
                let control = RelayByteStreamControlV1::new(route.deadline, move || {
                    live_grant().map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))
                })?;
                let opened = self.open_native_relay(
                    route.identity.clone(), route.candidates.clone(), route.remote_device_key.clone(),
                    route.remote_endpoint_key, route.initiator, control,
                ).await;
                let (stream, relay, _) = match opened {
                    Ok(opened) => opened,
                    Err(error) if link.is_some() && (is_carrier_io_failure(&error)
                        || relay_paths_unavailable(&error)) => {
                        pause(&mut backoff).await;
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let mut stream = CarrierStreamV1::from(stream);
                let channel = match authenticate_bound_session_observed(
                    &mut stream, &route.identity, route.remote_device_key.clone(), route.initiator,
                    &mut replay, &mut |_, _| authorize(),
                ).await {
                    Ok(channel) => channel,
                    Err(BoundSessionError::Transport(error)) if link.is_some() && is_carrier_io_failure(&error) => {
                        pause(&mut backoff).await;
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                let mut pump = if let Some(retained) = link.as_mut() {
                    match NativeCarrierPump::resume_authorized(
                        &mut stream, channel, route.streams.clone(), retained, 0, |channel| {
                            authorize()?;
                            authorize_adoption(channel)
                        },
                    ).await {
                        Ok(pump) => pump,
                        Err(error) if is_carrier_io_failure(&error) => {
                            pause(&mut backoff).await;
                            continue;
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    authorize()?;
                    authorize_adoption(&channel)?;
                    let (endpoint, pump) = NativeCarrierPump::attach(&mut stream, channel, route.streams.clone())?;
                    link = Some(make_link.take().expect("initial object owner is built once")(endpoint)?);
                    pump
                };
                let retained = link.as_mut().expect("resident object owner");
                loop {
                    authorize()?;
                    tokio::select! {
                        result = poll_fn(|cx| poll_application(retained, &relay, cx)) => return result,
                        result = pump.progress() => match result {
                            Ok(()) => continue,
                            Err(error) if is_carrier_io_failure(&error) => break,
                            Err(error) => return Err(error),
                        },
                    }
                }
                drop(pump);
                drop(stream);
                pause(&mut backoff).await;
            }
        }).await.context("resident native relay object deadline expired")?
    }
}

async fn pause(backoff: &mut Duration) {
    tokio::time::sleep(*backoff).await;
    *backoff = (*backoff * 2).min(Duration::from_millis(500));
}
