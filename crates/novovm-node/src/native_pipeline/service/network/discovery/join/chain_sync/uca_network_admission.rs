//! Verify an installed UCA credential for a protected NOVONET role.
use super::{
    read_snapshot::{plain_directory, read_cache_file},
    InstalledUcaAuthority, UcaAuthorityReviewV1, MAX_UCA_AUTHORITY_PROOF_BYTES,
};
use crate::native_pipeline::proof::uca_authority::UcaAuthorityClaimV1;
use anyhow::{ensure, Context, Result};
use novovm_network::{
    product_identity::{
        authorize_bound_network_peer_v1, NetworkDeviceAuthorizationStatusV1,
        NetworkDeviceCapabilityV1, NetworkDeviceKeyAuthorizationV1, ProductIdentityErrorV1,
    },
    product_overlay::TransportIdentity,
    service_concurrency::ServiceConcurrencyV1,
    transport_binding::BoundSecureChannelV1,
};
use novovm_protocol::uca_application::ApplicationGrantSelectorV1;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const CREDENTIAL_BYTES: usize = 64 * 1024;

fn novonet_application_id() -> [u8; 32] {
    Sha256::digest(b"NOVOVM/NOVONET/application/v1\0").into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NetworkAdmissionPolicy {
    credentials: PathBuf,
    role_issuer_sha256: String,
    max_finalized_age_ms: NonZeroU64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkCredential {
    selector: ApplicationGrantSelectorV1,
    revision: NonZeroU64,
    height: NonZeroU64,
    authorization: NetworkDeviceKeyAuthorizationV1,
}

pub(crate) struct NetworkUcaAdmission {
    profile: PathBuf,
    profile_sha256: String,
    policy: NetworkAdmissionPolicy,
    resources: Arc<ServiceConcurrencyV1>,
}

impl NetworkUcaAdmission {
    pub(crate) fn open(
        profile: &Path,
        profile_sha256: &str,
        policy: NetworkAdmissionPolicy,
        resources: Arc<ServiceConcurrencyV1>,
    ) -> Result<Self> {
        ensure!(
            policy.credentials.is_absolute()
                && plain_directory(&policy.credentials)
                && policy.role_issuer_sha256.len() == 64
                && policy
                    .role_issuer_sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "UCA network admission requires an approved role issuer and private credentials directory"
        );
        Ok(Self {
            profile: profile.canonicalize()?,
            profile_sha256: profile_sha256.to_owned(),
            policy,
            resources,
        })
    }

    pub(crate) fn authorize(
        &self,
        channel: &BoundSecureChannelV1,
        identity: &TransportIdentity,
        now_ms: u64,
    ) -> Result<Instant> {
        let device = Sha256::digest(channel.remote_identity_public_key());
        let name = format!("{device:x}");
        let credential_path = self.policy.credentials.join(format!("{name}.json"));
        let credential: NetworkCredential = serde_json::from_slice(
            &read_cache_file(&credential_path, CREDENTIAL_BYTES)
                .context("no installed UCA network credential for the authenticated peer")?,
        )?;
        let authorization = &credential.authorization;
        let issuer = Sha256::digest(&authorization.authority_public_key);
        check_scope(
            &credential.selector,
            issuer.into(),
            device.into(),
            &self.policy.role_issuer_sha256,
        )?;
        let grant = credential.selector.grant_id()?;
        let mut subject = Sha256::new();
        subject.update(b"NOVOVM/NOVONET/network-grant-commitment/v1\0");
        subject.update(grant);
        let subject: [u8; 32] = subject.finalize().into();
        let grant_id = crate::native_pipeline::service::rpc::hex(&grant);
        let status = CertifiedGrant {
            profile: &self.profile,
            profile_sha256: &self.profile_sha256,
            proof: self.policy.credentials.join(format!("{name}.proof")),
            review: UcaAuthorityReviewV1 {
                height: credential.height,
                max_age_ms: self.policy.max_finalized_age_ms,
                claim: UcaAuthorityClaimV1::DeviceGrant {
                    selector: credential.selector,
                    revision: credential.revision.get(),
                },
            },
            subject,
            grant: grant_id[2..].to_owned(),
            revision: credential.revision.get(),
            verified_until: Mutex::new(None),
        };
        let mut verification = self
            .resources
            .try_acquire_work(MAX_UCA_AUTHORITY_PROOF_BYTES + CREDENTIAL_BYTES)
            .context("UCA network authorization capacity unavailable; retry the connection")?;
        let peer = authorize_bound_network_peer_v1(
            channel,
            authorization,
            NetworkDeviceCapabilityV1::UcaProofDispatcher,
            now_ms,
            &status,
            identity,
        )?;
        verification.completed();
        let proof_until = status
            .verified_until
            .into_inner()
            .ok()
            .flatten()
            .context("UCA network credential has no verified lease")?;
        let valid_until = proof_until.min(peer.authorization_expires_at_ms());
        let now = super::wall_ms()?;
        ensure!(
            valid_until > now,
            "UCA network credential expired during admission"
        );
        Instant::now()
            .checked_add(Duration::from_millis(valid_until - now))
            .context("UCA network session deadline overflow")
    }
}

fn check_scope(
    selector: &ApplicationGrantSelectorV1,
    issuer: [u8; 32],
    device: [u8; 32],
    approved_issuer: &str,
) -> Result<()> {
    ensure!(
        selector.application == novonet_application_id(),
        "UCA credential does not authorize the NOVONET application"
    );
    ensure!(
        selector.service == issuer
            && crate::native_pipeline::service::rpc::hex(&issuer).trim_start_matches("0x")
                == approved_issuer,
        "UCA credential issuer differs from the approved issuer"
    );
    ensure!(
        selector.device == device,
        "UCA credential does not bind the authenticated session device"
    );
    Ok(())
}

struct CertifiedGrant<'a> {
    profile: &'a Path,
    profile_sha256: &'a str,
    proof: PathBuf,
    review: UcaAuthorityReviewV1,
    subject: [u8; 32],
    grant: String,
    revision: u64,
    verified_until: Mutex<Option<u64>>,
}

impl NetworkDeviceAuthorizationStatusV1 for CertifiedGrant<'_> {
    fn is_authorization_active(
        &self,
        subject: &[u8; 32],
        authorization_id: &str,
        delegation_epoch: u64,
        _now_ms: u64,
    ) -> Result<bool, ProductIdentityErrorV1> {
        if subject != &self.subject
            || authorization_id != self.grant
            || delegation_epoch != self.revision
        {
            return Ok(false);
        }
        let verify = || -> Result<u64> {
            let proof = read_cache_file(&self.proof, MAX_UCA_AUTHORITY_PROOF_BYTES)?;
            let mut authority = InstalledUcaAuthority::open(self.profile, self.profile_sha256)?;
            authority.verify(&self.review, &proof)?;
            authority
                .last_verified_timestamp_ms()
                .and_then(|timestamp| timestamp.checked_add(self.review.max_age_ms.get()))
                .context("UCA network proof freshness deadline overflow")
        };
        let expiry =
            verify().map_err(|_| ProductIdentityErrorV1::AuthorizationStatusUnavailable)?;
        *self
            .verified_until
            .lock()
            .map_err(|_| ProductIdentityErrorV1::AuthorizationStatusUnavailable)? = Some(expiry);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novovm_protocol::{asas_login, native_query::UcaIdentityIdV1};

    #[test]
    fn uca_network_scope_rejects_an_application_grant_for_asas() -> Result<()> {
        let mut grant = ApplicationGrantSelectorV1 {
            chain_id: 1,
            genesis: [5; 32],
            identity: UcaIdentityIdV1::new("fixture").map_err(anyhow::Error::msg)?,
            application: asas_login::application_id(),
            service: [7; 32],
            device: [9; 32],
        };
        let approved_issuer = "07".repeat(32);
        assert!(check_scope(&grant, grant.service, grant.device, &approved_issuer).is_err());
        grant.application = novonet_application_id();
        check_scope(&grant, grant.service, grant.device, &approved_issuer)?;
        assert!(check_scope(&grant, grant.service, [8; 32], &approved_issuer).is_err());
        assert!(check_scope(&grant, grant.service, grant.device, &"08".repeat(32)).is_err());
        Ok(())
    }
}
