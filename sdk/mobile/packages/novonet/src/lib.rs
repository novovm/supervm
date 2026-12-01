//! Shared NOVONET client entry points over the application's retained owner.
//!
//! The mailbox protocol, discovery, privacy and device receipts are defined by
//! the existing transport. The app continues to own its contact authorization,
//! durable application-level delivery and channel selection.
use anyhow::Result;
use novovm_network::product_service_lease::request_mailbox_multiplex_v6;

pub use novovm_network::{
    carrier_stream::{CarrierMultiplexV1, CarrierStreamV1},
    iroh_transport::{IrohAddressV1, IrohControlV1, IrohEndpointOwnerV1},
    mailbox_rpc::{MailboxClientSessionV2, MailboxReplyV1, MailboxRequestV1},
    mailbox_structured,
    native_application::{AuthenticatedApplicationPeerV1, NativeApplicationClientV1},
    product_overlay::TransportIdentity,
};

/// Select the existing Iroh mailbox protocol from an authorized continuous
/// scope and authenticate its first mailbox lane.
/// The caller supplies the pinned peer from the original discovery and privacy
/// policy. The production mailbox session owns the handshake and replay checks.
pub async fn open_mailbox<'stream, 'scope>(
    stream: &'stream mut CarrierStreamV1<'scope>,
    identity: &TransportIdentity,
    expected_peer: Vec<u8>,
) -> Result<MailboxSession<'stream, 'scope>> {
    let connection = request_mailbox_multiplex_v6(stream).await?;
    let session =
        MailboxClientSessionV2::begin_continuous_v6(stream, identity, expected_peer).await?;
    Ok(MailboxSession {
        session,
        connection,
    })
}

/// Retains the multiplex owner for the entire authenticated mailbox lane.
pub struct MailboxSession<'stream, 'scope> {
    session: MailboxClientSessionV2<'stream, 'scope>,
    connection: CarrierMultiplexV1<'scope>,
}

impl MailboxSession<'_, '_> {
    pub async fn request(&mut self, request: MailboxRequestV1) -> Result<MailboxReplyV1> {
        self.session.request(request).await
    }

    pub async fn finish(self) -> Result<()> {
        let Self {
            session,
            connection,
        } = self;
        let result = session.finish().await;
        drop(connection);
        result
    }
}
