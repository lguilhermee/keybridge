//! Builds the top-level server router.

use crate::{
    cursor::transport::TransportRegistry, network::NetworkClients, remote::RemoteHub, Result,
};

pub fn router(registry: TransportRegistry, clients: NetworkClients) -> Result<axum::Router> {
    super::cursor::router(registry, clients)
}

pub fn router_with_remote(
    registry: TransportRegistry,
    clients: NetworkClients,
    remote_hub: RemoteHub,
) -> Result<axum::Router> {
    super::cursor::router_with_remote(registry, clients, remote_hub)
}
