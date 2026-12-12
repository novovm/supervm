use super::DefaultRouteDetails;
pub(super) use super::netdev_impl::{get_state, home_router};

pub async fn default_route() -> Option<DefaultRouteDetails> {
    // Use the same Windows IP Helper adapter names as get_state. Waiting on
    // the WMI provider here can stall both startup and network recovery.
    let iface = tokio::task::spawn_blocking(netdev::interface::get_default_interface)
        .await
        .ok()?
        .ok()?;
    Some(DefaultRouteDetails {
        interface_name: iface.name,
    })
}
