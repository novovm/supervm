//! Startup authority for the V14 resident. The original journal and state I/O
//! own the finalized point and all reads of its authorization state.
use super::{ResidentConfig, StartMode};
use crate::native_pipeline::{
    business::{uca_application::ApplicationGrantAccessV1, uca_number::origin_identity_key},
    consensus::statement::ParentPoint,
    pipeline::CandidatePipeline,
    state::frontier::DeclaredAccess,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    native_query::{Answer, ApplicationGrantStateV1, UcaOriginSelectorV1, UcaOriginStateV1},
    uca_application::ApplicationGrantSelectorV1,
    uca_number::ProofPositionV2,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum V14NodeStartup {
    Bootstrap,
    #[cfg_attr(not(feature = "iroh-transport"), allow(dead_code))]
    Authorized(ProofPositionV2),
}

impl V14NodeStartup {
    #[cfg(feature = "iroh-transport")]
    pub(super) fn address(self) -> Option<ProofPositionV2> {
        match self {
            Self::Bootstrap => None,
            Self::Authorized(address) => Some(address),
        }
    }
}

pub(super) fn start_mode(
    config: &ResidentConfig,
    start: StartMode,
) -> Result<Option<V14NodeStartup>> {
    let mode = config.v14_node_startup()?;
    ensure!(
        !matches!(mode, Some(V14NodeStartup::Authorized(_))) || start == StartMode::Existing,
        "formal V14 startup requires an existing finalized UCA enrollment; use explicit bootstrap for genesis",
    );
    Ok(mode)
}

pub(super) fn require_device(
    pipeline: &CandidatePipeline,
    parent: ParentPoint,
    (chain_id, genesis): (u64, [u8; 32]),
    address: ProofPositionV2,
    device_public_key: &[u8],
) -> Result<()> {
    use super::rpc::{AuthorityAccessV1, AuthorityReadV1};

    let origin = address.transaction();
    ensure!(
        address.proof_index == ProofPositionV2::IDENTITY
            && origin.height > 0
            && origin.height <= parent.height,
        "formal V14 UCA enrollment is not finalized",
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let read = |access| -> Result<Answer> {
        let mut read =
            AuthorityReadV1::new(access, parent.state_root, parent.height, pipeline.capture_budget())?;
        loop {
            if let Some(answer) = read.poll(pipeline)? {
                return Ok(answer);
            }
            ensure!(Instant::now() < deadline, "V14 startup authorization state read timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let Answer::UcaOrigin(UcaOriginStateV1::Present { identity, .. }) =
        read(AuthorityAccessV1::Origin {
            selector: UcaOriginSelectorV1::Origin(origin),
            read: DeclaredAccess {
                key: origin_identity_key(chain_id, &genesis, origin)?,
                may_put: false,
                may_delete: false,
            },
        })?
    else {
        anyhow::bail!("formal V14 UCA identity is absent from the finalized state");
    };
    let selector =
        ApplicationGrantSelectorV1::novonet_self_device(chain_id, genesis, identity, device_public_key);
    let Answer::UcaApplicationGrant(ApplicationGrantStateV1::Present(grant)) =
        read(AuthorityAccessV1::Application {
            access: Box::new(ApplicationGrantAccessV1::new(selector.clone())?),
            native_registration: true,
        })?
    else {
        anyhow::bail!("formal V14 device has no finalized NOVONET grant");
    };
    ensure!(
        grant.height == parent.height
            && grant.state_root == parent.state_root
            && grant.permits_device_at_observed_height(&selector, grant.revision),
        "formal V14 device grant is inactive on the certified head",
    );
    Ok(())
}
