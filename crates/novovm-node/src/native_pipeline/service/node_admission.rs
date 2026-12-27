//! Startup authority for the V14 resident. The original journal and state I/O
//! own the finalized point and all reads of its authorization state.
use super::{
    rpc::{AuthorityAccessV1, AuthorityReadV1},
    ResidentConfig, StartMode,
};
use crate::native_pipeline::{
    business::{
        uca_application::ApplicationGrantAccessV1,
        uca_number::{identity_origin_key, origin_identity_key},
    },
    consensus::{statement::ParentPoint, transport::Message},
    pipeline::CandidatePipeline,
    state::frontier::DeclaredAccess,
};
use anyhow::{ensure, Result};
use novovm_protocol::{
    native_economics::SignedEconomicEnrollmentV1,
    native_query::{Answer, ApplicationGrantStateV1, Query, UcaOriginSelectorV1, UcaOriginStateV1},
    uca_application::ApplicationGrantSelectorV1,
    uca_number::ProofPositionV2,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(not(feature = "iroh-transport"), allow(dead_code))]
pub(super) enum V14NodeStartup {
    Bootstrap,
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
) -> Result<V14DeviceAuthority> {
    let origin = address.transaction();
    ensure!(
        address.proof_index == ProofPositionV2::IDENTITY
            && origin.height > 0
            && origin.height <= parent.height,
        "formal V14 UCA enrollment is not finalized",
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let read = |access| -> Result<Answer> {
        let mut read = AuthorityReadV1::new(
            access,
            parent.state_root,
            parent.height,
            pipeline.capture_budget(),
        )?;
        loop {
            if let Some(answer) = read.poll(pipeline)? {
                return Ok(answer);
            }
            ensure!(
                Instant::now() < deadline,
                "V14 startup authorization state read timed out"
            );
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
    let selector = ApplicationGrantSelectorV1::novonet_self_device(
        chain_id,
        genesis,
        identity,
        device_public_key,
    );
    let answer = read(grant_access(&selector)?)?;
    ensure!(
        permits_grant(answer, parent, &selector),
        "formal V14 device has no active finalized NOVONET grant",
    );
    Ok(V14DeviceAuthority {
        address,
        binding_checked: true,
        selector,
        head: parent,
        active: true,
        pending: None,
    })
}

fn grant_access(selector: &ApplicationGrantSelectorV1) -> Result<AuthorityAccessV1> {
    Ok(AuthorityAccessV1::Application {
        access: Box::new(ApplicationGrantAccessV1::new(selector.clone())?),
        native_registration: true,
    })
}

fn permits_grant(
    answer: Answer,
    parent: ParentPoint,
    selector: &ApplicationGrantSelectorV1,
) -> bool {
    matches!(answer, Answer::UcaApplicationGrant(ApplicationGrantStateV1::Present(grant))
        if grant.height == parent.height
            && grant.state_root == parent.state_root
            && grant.permits_device_at_observed_height(selector, grant.revision))
}

#[derive(Clone, Copy)]
enum Check {
    Origin,
    Identity,
    Grant,
}

pub(super) struct V14DeviceAuthority {
    pub(super) address: ProofPositionV2,
    selector: ApplicationGrantSelectorV1,
    head: ParentPoint,
    active: bool,
    binding_checked: bool,
    pending: Option<(Check, AuthorityReadV1)>,
}

impl V14DeviceAuthority {
    /// Only called with the original transport's signed registration from an
    /// acknowledged block. Treat the position as a hint until both immutable
    /// mappings and the live grant agree at the same certified state root.
    #[cfg(feature = "iroh-transport")]
    pub(super) fn enrolled(
        address: ProofPositionV2,
        selector: ApplicationGrantSelectorV1,
        head: ParentPoint,
        pipeline: &CandidatePipeline,
    ) -> Result<Self> {
        ensure!(
            address.proof_index == ProofPositionV2::IDENTITY
                && (1..=head.height).contains(&address.block_height),
            "unfinalized local enrollment"
        );
        let mut authority = Self {
            address,
            selector,
            head,
            active: false,
            binding_checked: false,
            pending: None,
        };
        authority.begin(Check::Origin, pipeline)?;
        Ok(authority)
    }

    fn begin(&mut self, check: Check, pipeline: &CandidatePipeline) -> Result<()> {
        let s = &self.selector;
        let origin = self.address.transaction();
        let read = |key| DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        };
        let access = match check {
            Check::Origin => AuthorityAccessV1::Origin {
                selector: UcaOriginSelectorV1::Origin(origin),
                read: read(origin_identity_key(s.chain_id, &s.genesis, origin)?),
            },
            Check::Identity => AuthorityAccessV1::Origin {
                selector: UcaOriginSelectorV1::Identity(s.identity.clone()),
                read: read(identity_origin_key(
                    s.chain_id,
                    &s.genesis,
                    s.identity.as_str(),
                )?),
            },
            Check::Grant => grant_access(s)?,
        };
        self.pending = Some((
            check,
            AuthorityReadV1::new(
                access,
                self.head.state_root,
                self.head.height,
                pipeline.capture_budget(),
            )?,
        ));
        Ok(())
    }

    pub(super) fn refreshing(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn is_current(&self, head: ParentPoint) -> bool {
        self.active && self.head == head
    }

    pub(super) fn poll(&mut self, pipeline: &CandidatePipeline, head: ParentPoint) -> Result<()> {
        if self.head != head {
            self.head = head;
            self.active = false;
            self.begin(
                if self.binding_checked {
                    Check::Grant
                } else {
                    Check::Origin
                },
                pipeline,
            )?;
        }
        let Some((check, read)) = self.pending.as_mut() else {
            return Ok(());
        };
        let Some(answer) = read.poll(pipeline)? else {
            return Ok(());
        };
        let check = *check;
        self.pending = None;
        match check {
            Check::Grant => {
                self.active = permits_grant(answer, self.head, &self.selector);
                // The identity/number pair is immutable. Refresh the grant at
                // every new head, including revocation and replacement.
                self.binding_checked |= self.active;
            }
            Check::Origin | Check::Identity => {
                if matches!(answer, Answer::UcaOrigin(UcaOriginStateV1::Present {
                    height, state_root, origin, identity,
                }) if height == head.height && state_root == head.state_root
                    && origin == self.address.transaction() && identity == self.selector.identity)
                {
                    self.begin(
                        if matches!(check, Check::Origin) {
                            Check::Identity
                        } else {
                            Check::Grant
                        },
                        pipeline,
                    )?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn bootstrap_read(query: &Query) -> bool {
    match query {
        Query::Status
        | Query::Receipt { .. }
        | Query::ReceiptProof(_)
        | Query::FinalizedHeader(_)
        | Query::FinalizedBody(_)
        | Query::StatePaths { .. }
        | Query::StateNode(_)
        | Query::UcaOrigin { .. }
        | Query::UcaNumber { .. }
        | Query::UcaOriginMaterial { .. }
        | Query::UcaOriginMaterialAuto { .. } => true,
        // Route only to the same authenticated grant check as FinalizedBody.
        // While the node revalidates its device at a new head, an authorized
        // reader must see Busy, not a permanent miss and a full body download.
        Query::FinalizedApplicationReference(_) => {
            cfg!(feature = "consensus-qualification") && novovm_protocol::nov_network::ISOLATED_V4
        }
        Query::UcaApplicationGrant { selector } => selector.is_novonet_self_device(),
        _ => false,
    }
}

#[test]
fn ordered_reference_during_device_refresh_reaches_only_the_isolated_grant_check() {
    let selector = novovm_protocol::native_query::ArchiveSelector {
        height: 99,
        offset: 0,
        digest: [0; 32],
    };
    assert!(bootstrap_read(&Query::FinalizedBody(selector)));
    assert_eq!(
        bootstrap_read(&Query::FinalizedApplicationReference(selector)),
        cfg!(feature = "consensus-qualification") && novovm_protocol::nov_network::ISOLATED_V4
    );
}

pub(super) fn bootstrap_intake(parent: ParentPoint, message: &Message) -> bool {
    // The consensus-owned economic initialization creates the first UCA at H1.
    // Native execution verifies the founder keys, genesis domain and signed transaction.
    parent.height == 0
        && matches!(message, Message::Transactions { raw_transactions, .. }
        if matches!(raw_transactions.as_slice(), [raw]
            if SignedEconomicEnrollmentV1::decode(raw).is_ok_and(|enrollment|
                enrollment.founder_asset_account.is_some() && enrollment.sponsor.is_none())))
}
