//! Wire the already-bound test sockets and original AOEM stores into the
//! resident RPC owner. No alternate admission, proposal or consensus path.
use super::*;

pub(crate) fn lifecycle(
    controller: NativeLifecycle,
    pipeline: CandidatePipeline,
    template: BatchContext,
    validators: Arc<ValidatorSet>,
    identity: TransportIdentity,
    database: std::path::PathBuf,
) -> Result<rpc::RpcLifecycle> {
    #[cfg(not(feature = "iroh-transport"))]
    let _ = identity;
    rpc::RpcLifecycle::new(
        ResidentNode {
            #[cfg(feature = "iroh-transport")]
            b2_preload: Default::default(),
            application_store: Some(database),
            profile: config::ORIGINAL_PROFILE.into(),
            v14_node_startup: None,
            v14_device_authority: None,
            public_asset_receipt_proofs: false,
            public_finalized_bodies: false,
            scoped_finalized_body_reads: Default::default(),
            qualification_body_read: None,
            public_state_sync: false,
            // No separate public client listener is started by this fixture.
            #[cfg(feature = "iroh-transport")]
            native_client_limit: 0,
            #[cfg(feature = "iroh-transport")]
            native_udp_address: "127.0.0.1:0".parse()?,
            controller,
            pipeline,
            template,
            validators,
            #[cfg(feature = "iroh-transport")]
            transport_identity: identity,
        },
        8,
    )
}
