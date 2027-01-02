//! Shared NOVONET client entry points over the application's retained owner.
//!
//! The mailbox protocol, discovery, privacy and device receipts are defined by
//! the existing transport. The app continues to own its contact authorization,
//! application-level delivery and channel selection. The native relay object
//! driver is a candidate API for verified routes and live device authorization.
//! Node and product adoption is verified separately.
//!
//! Durable object APIs opt in to application-owned encrypted custody. They
//! are independent of relay dialing and firewall traversal. Their adapters
//! own progress storage, the atomic business commit, pending-checkpoint
//! retirement, and completed receipt lookup. An authenticated link using
//! the existing constructor uses the original transport feedback path.
use anyhow::Result;
mod mobile;
#[cfg(feature = "virtual-nic")]
pub use novovm_network::virtual_nic;
use novovm_network::product_service_lease::request_mailbox_multiplex_v6;

pub use novovm_network::{
    adaptive, egress, policy,
    discovery_control::{
        decode_uca_node_locator_v2, native_chain_query_address, native_only_query_endpoint,
        serve_locator_phase_v1, DiscoveryClient, PublicReadReferralUnsupported,
    },
    novorudp::endpoint::{
        ConfiguredUdpObservationsV1, NativeRecoveryAuthorityV1, NativeRecoveryLocatorV1,
        ObservedUdpAddressV1,
    },
    bound_session::{
        confirm_object_continuity_v1, negotiate_object_continuity_v1, AuthenticatedObjectContinuityV1,
    },
    carrier_stream::{CarrierMultiplexV1, CarrierStreamV1},
    duplex::{
        byte_stream::{
            RelayByteStreamCompletionV1, RelayByteStreamControlV1, RelayByteStreamV1,
            RelayForwardMetricsV1, RelayWriteProgressV1,
        },
        product_relay_client::{ProductRelayClientConfigV1, ProductRelayTlsTrustV1},
    },
    iroh_transport::{IrohAddressV1, IrohControlV1, IrohEndpointOwnerV1},
    mailbox_rpc::{MailboxClientSessionV2, MailboxReplyV1, MailboxRequestV1},
    mailbox_structured,
    native_application::{
        paired, recovery,
        ApplicationFutureV1, AuthenticatedApplicationPeerV1, NativeApplicationClientV1,
        NativeApplicationDispatcherV1, NativeApplicationHandlerV1, NativeApplicationRouteV1,
    },
    novorudp::{
        carrier_io::NativeCarrierPump,
        object_link::{NativeObjectLink, NativeReceiveDurabilityV1},
        stun,
        send_durability::{
            NativeSendCheckpointV1, NativeSendDurabilityV1, NativeSendEnqueueV1,
            NativeSendProgressV1,
        },
    },
    product_overlay::TransportIdentity,
    tls_transport::{
        resident_objects::NativeRelayObjectRouteV1, TlsControlV1, TlsScopeV1, TlsStreamV1,
    },
};

#[cfg(feature = "private-apfl-listener")]
pub use novovm_network::product_rendezvous_owned::{
    run_self_owned_mailbox_on_endpoint_with_private_apfl_v8, NativeMailboxListenerV7,
    PrivateApflIngress,
};

/// UCA over the application's retained NOVONET owner and its native IO lane.
#[cfg(feature = "uca")]
pub mod uca {
    pub use novovm_node::native_pipeline::service::network::acode_pairing::{
        acode_pairing_signing_bytes_v1,
        exchange_acode_pairing_v1, verify_acode_pairing_signatures_v1,
        AcodePairingApprovalV1, AcodePairingChallengeV1,
        AcodePairingReplyV1, AcodePairingRequestV1, AcodePairingRouteV1,
        AcodePairingRoutesV1, ACODE_PAIRING_CONTEXT_V1,
    };
    use std::cell::RefCell;

    use novovm_network::transport_binding::BoundSecureChannelV1;

    pub use novovm_network::{
        discovery_control::NativeLocatorDiscoveryV1,
        iroh_transport::IrohScopeV1,
        novorudp::carrier::NativeDatagramIo, product_directory::PeerSignedRelayRecordV1,
    };
    pub use novovm_node::native_pipeline::service::{
        client::{
            operator::ClientConfig, uca_application_status_query, uca_registration_status_query,
            NativeApplicationClient,
        },
        network::{
            discover_acode_pairing_routes_v1, discover_uca_command_routes, discover_uca_command_routes_in, sync_installed_chain_with_identity, sync_installed_chain_observed,
            sync_installed_state_with_identity, uca_number_proof::fetch_origin_proof_with_identity,
            InstalledUcaAuthority, UcaAuthorityReviewV1,
        },
    };

    /// Resolve a public UCA number to an independently authorized route.
    /// Callers pin the returned device key in the existing mailbox handshake.
    pub async fn resolve_uca_application_route(
        authority: &mut InstalledUcaAuthority,
        discovery: &NativeLocatorDiscoveryV1,
        scope: &IrohScopeV1,
        identity: &super::TransportIdentity,
        uca_number: &str,
    ) -> anyhow::Result<PeerSignedRelayRecordV1> {
        let address = authority.resolve_uca_address(uca_number)?;
        let authority = RefCell::new(authority);
        discovery
            .lookup_uca_device(scope, identity, address.position, |key| {
                authority.borrow_mut().permits_uca_directory_device(
                    discovery.pins(),
                    address.position,
                    key,
                )
            })
            .await
    }

    /// Use the installed finalized-state verifier when the retained relay
    /// driver adopts a fresh carrier. The application can also enforce its
    /// own grant or contact policy in the same adoption callback.
    pub fn authorize_uca_relay_object_adoption(
        authority: &mut InstalledUcaAuthority,
        pins: (u64, [u8; 32], [u8; 32]),
        local_uca: &str,
        remote_uca: &str,
        channel: &BoundSecureChannelV1,
    ) -> anyhow::Result<()> {
        let local = authority.resolve_uca_address(local_uca)?;
        let remote = authority.resolve_uca_address(remote_uca)?;
        anyhow::ensure!(
            local.certified_height == remote.certified_height
                && local.state_root == remote.state_root,
            "UCA device grants must use the same finalized state"
        );
        anyhow::ensure!(
            authority.permits_uca_directory_device(
                pins,
                local.position,
                channel.local_identity_public_key()
            )? && authority.permits_uca_directory_device(
                pins,
                remote.position,
                channel.remote_identity_public_key()
            )?,
            "NOVONET carrier adoption requires both current UCA device grants"
        );
        let latest = authority.resolve_uca_address(remote_uca)?;
        anyhow::ensure!(
            latest.certified_height == remote.certified_height
                && latest.state_root == remote.state_root,
            "finalized UCA state changed during carrier adoption"
        );
        Ok(())
    }
}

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
