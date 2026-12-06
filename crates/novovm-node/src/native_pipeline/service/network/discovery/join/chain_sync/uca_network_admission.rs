//! A NOVONET member proves the authorization signed by its own UCA.
use super::{InstalledUcaAuthority, UcaAuthorityReviewV1};
use crate::native_pipeline::proof::uca_authority::UcaAuthorityClaimV1;
use anyhow::{ensure, Context, Result};
use novovm_network::{
    service_concurrency::ServiceConcurrencyV1, transport_binding::BoundSecureChannelV1,
};
use novovm_protocol::{native_query::UcaIdentityIdV1, uca_application::ApplicationGrantSelectorV1};
use serde::Deserialize;
use std::{
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NetworkAdmissionPolicy {
    identity: UcaIdentityIdV1,
}

pub(crate) struct AdmissionEvidence {
    pub(crate) identity: UcaIdentityIdV1,
    pub(crate) height: NonZeroU64,
    pub(crate) revision: NonZeroU64,
    pub(crate) proof: Vec<u8>,
}

impl AdmissionEvidence {
    pub(crate) fn review(
        &self,
        chain: u64,
        genesis: [u8; 32],
        device_public_key: &[u8],
    ) -> UcaAuthorityReviewV1 {
        UcaAuthorityReviewV1 {
            height: self.height,
            max_age_ms: None,
            claim: UcaAuthorityClaimV1::DeviceGrant {
                selector: self_device_selector(
                    chain,
                    genesis,
                    self.identity.clone(),
                    device_public_key,
                ),
                revision: self.revision.get(),
            },
        }
    }
}

pub(crate) fn self_device_selector(
    chain_id: u64,
    genesis: [u8; 32],
    identity: UcaIdentityIdV1,
    device_public_key: &[u8],
) -> ApplicationGrantSelectorV1 {
    ApplicationGrantSelectorV1::novonet_self_device(chain_id, genesis, identity, device_public_key)
}

fn evidence(
    authority: &mut InstalledUcaAuthority,
    selector: ApplicationGrantSelectorV1,
) -> Result<AdmissionEvidence> {
    let address = authority
        .uses_uca_proof_positions()
        .then(|| authority.resolve_uca_identity(&selector.identity))
        .transpose()?;
    let (review, proof) = authority.prove_current_device(selector)?;
    ensure!(
        address.is_none_or(|address| address.certified_height == review.height.get()),
        "NOVONET UCA address changed while proving the current device"
    );
    let UcaAuthorityClaimV1::DeviceGrant { selector, revision } = review.claim else {
        anyhow::bail!("NOVONET authority produced a different claim");
    };
    Ok(AdmissionEvidence {
        identity: selector.identity,
        height: review.height,
        revision: NonZeroU64::new(revision).context("zero NOVONET authorization revision")?,
        proof,
    })
}

pub(crate) struct NetworkUcaAdmission {
    profile: PathBuf,
    profile_sha256: String,
    policy: NetworkAdmissionPolicy,
    resources: Arc<ServiceConcurrencyV1>,
    checkpoint: PathBuf,
    observed_height: watch::Sender<u64>,
}

impl NetworkUcaAdmission {
    pub(crate) fn open(
        profile: &Path,
        profile_sha256: &str,
        policy: NetworkAdmissionPolicy,
        resources: Arc<ServiceConcurrencyV1>,
    ) -> Result<Self> {
        let installed = super::read_installed_profile(profile, Some(profile_sha256))?;
        let (_, anchor) = installed.verification_domain()?;
        let checkpoint = super::checkpoint_root(&installed, anchor)?;
        Ok(Self {
            profile: profile.canonicalize()?,
            profile_sha256: profile_sha256.to_owned(),
            policy,
            resources,
            checkpoint,
            observed_height: watch::channel(0).0,
        })
    }

    fn current_height(&self) -> Result<u64> {
        let height = super::cached_header_paths(&self.checkpoint)?
            .last_key_value()
            .map_or(0, |(&height, _)| height);
        self.observed_height.send_if_modified(|known| {
            if height > *known {
                *known = height;
                true
            } else {
                false
            }
        });
        ensure!(
            height == *self.observed_height.borrow(),
            "NOVONET verified cache regressed"
        );
        Ok(height)
    }

    pub(crate) async fn observe(&self) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            self.current_height()?;
        }
    }

    pub(crate) async fn wait_for_successor(&self, height: u64) {
        let mut observed = self.observed_height.subscribe();
        let _ = observed.wait_for(|current| *current != height).await;
    }

    pub(crate) fn locator_address(
        &self,
        (chain, genesis, _): (u64, [u8; 32], [u8; 32]),
        key: &[u8],
    ) -> Result<novovm_protocol::uca_number::ProofPositionV2> {
        let mut authority = InstalledUcaAuthority::open(&self.profile, &self.profile_sha256)?;
        let address = authority.resolve_uca_identity(&self.policy.identity)?;
        let selector = self_device_selector(chain, genesis, address.identity, key);
        let grant = authority.read_current_device_grant(selector.clone())?;
        ensure!(
            grant.height == address.certified_height
                && grant.state_root == address.state_root
                && grant.height == self.current_height()?
                && grant.permits_device_at_observed_height(&selector, grant.revision),
            "local NOVONET locator device grant is inactive or under a different state"
        );
        Ok(address.position)
    }

    pub(crate) fn prove_devices(
        &self,
        channel: &BoundSecureChannelV1,
        (chain, genesis, _): (u64, [u8; 32], [u8; 32]),
        remote_identity: UcaIdentityIdV1,
    ) -> Result<(AdmissionEvidence, AdmissionEvidence)> {
        let mut work = self
            .resources
            .try_acquire_work(super::MAX_UCA_AUTHORITY_PROOF_BYTES * 2)
            .context("NOVONET UCA admission is busy; retry the connection")?;
        let mut authority = InstalledUcaAuthority::open(&self.profile, &self.profile_sha256)?;
        let remote = evidence(
            &mut authority,
            self_device_selector(
                chain,
                genesis,
                remote_identity,
                channel.remote_identity_public_key(),
            ),
        )
        .context("remote device has no current self-authorized NOVONET grant")?;
        let local = evidence(
            &mut authority,
            self_device_selector(
                chain,
                genesis,
                self.policy.identity.clone(),
                channel.local_identity_public_key(),
            ),
        )
        .context("local device has no current self-authorized NOVONET grant")?;
        ensure!(
            remote.height == local.height && local.height.get() == self.current_height()?,
            "NOVONET state advanced during admission; retry the connection"
        );
        work.completed();
        Ok((remote, local))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_protocol::asas_login;

    #[test]
    fn novonet_self_authorization_has_no_issuer_and_is_scoped_to_the_device() -> Result<()> {
        let identity = UcaIdentityIdV1::new("fixture").map_err(anyhow::Error::msg)?;
        let first = self_device_selector(9, [5; 32], identity.clone(), &[7; 32]);
        let second = self_device_selector(9, [5; 32], identity, &[8; 32]);
        assert_ne!(first.device, second.device);
        assert_ne!(first.grant_id()?, second.grant_id()?);
        assert_eq!(first.service, second.service);
        assert_ne!(first.application, asas_login::application_id());
        Ok(())
    }
}
