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
use serde::{Deserialize, Serialize};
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
    credentials: Option<PathBuf>,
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PresentedGrant {
    selector: ApplicationGrantSelectorV1,
    revision: NonZeroU64,
    authorization: NetworkDeviceKeyAuthorizationV1,
}

impl PresentedGrant {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        Ok(serde_json::from_slice(&read_cache_file(
            path,
            CREDENTIAL_BYTES,
        )?)?)
    }

    pub(crate) fn check_device(
        &self,
        public_key: &[u8],
        chain_id: u64,
        genesis: [u8; 32],
    ) -> Result<()> {
        self.selector.validate()?;
        ensure!(
            self.selector.application == novonet_application_id()
                && self.selector.chain_id == chain_id
                && self.selector.genesis == genesis,
            "UCA network credential differs from the installed NOVONET scope or chain"
        );
        ensure!(
            self.authorization.device_public_key == public_key
                && self.selector.device.as_slice() == Sha256::digest(public_key).as_slice(),
            "UCA network credential is for a different local device key"
        );
        Ok(())
    }

    pub(crate) fn review(
        &self,
        height: NonZeroU64,
        max_age_ms: NonZeroU64,
    ) -> UcaAuthorityReviewV1 {
        UcaAuthorityReviewV1 {
            height,
            max_age_ms: Some(max_age_ms),
            claim: UcaAuthorityClaimV1::DeviceGrant {
                selector: self.selector.clone(),
                revision: self.revision.get(),
            },
        }
    }
}

pub(crate) struct AdmissionEvidence {
    pub(crate) height: NonZeroU64,
    pub(crate) proof: Vec<u8>,
}

enum EvidenceSource {
    Installed { path: PathBuf, height: NonZeroU64 },
    FinalizedSnapshot,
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
            policy.credentials.as_ref().is_none_or(|path| path.is_absolute() && plain_directory(path))
                && policy.role_issuer_sha256.len() == 64
                && policy
                    .role_issuer_sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "UCA network admission requires an approved role issuer and an absolute, private path for any installed credentials"
        );
        Ok(Self {
            profile: profile.canonicalize()?,
            profile_sha256: profile_sha256.to_owned(),
            policy,
            resources,
        })
    }

    pub(crate) fn expects_presentation(&self) -> bool {
        self.policy.credentials.is_none()
    }

    pub(crate) fn authorize(
        &self,
        channel: &BoundSecureChannelV1,
        identity: &TransportIdentity,
        now_ms: u64,
    ) -> Result<Instant> {
        let directory = self
            .policy
            .credentials
            .as_ref()
            .context("UCA network credential must be presented on the authenticated channel")?;
        let name = format!("{:x}", Sha256::digest(channel.remote_identity_public_key()));
        let credential_path = directory.join(format!("{name}.json"));
        let credential: NetworkCredential = serde_json::from_slice(
            &read_cache_file(&credential_path, CREDENTIAL_BYTES)
                .context("no installed UCA network credential for the authenticated peer")?,
        )?;
        let source = EvidenceSource::Installed {
            path: directory.join(format!("{name}.proof")),
            height: credential.height,
        };
        let grant = PresentedGrant {
            selector: credential.selector,
            revision: credential.revision,
            authorization: credential.authorization,
        };
        self.admit(channel, identity, now_ms, grant, source)
            .map(|(expiry, _)| expiry)
    }

    pub(crate) fn authorize_presentation(
        &self,
        channel: &BoundSecureChannelV1,
        identity: &TransportIdentity,
        now_ms: u64,
        credential: PresentedGrant,
    ) -> Result<(Instant, AdmissionEvidence)> {
        ensure!(
            self.expects_presentation(),
            "UCA credential presentation is not enabled"
        );
        let (expiry, evidence) = self.admit(
            channel,
            identity,
            now_ms,
            credential,
            EvidenceSource::FinalizedSnapshot,
        )?;
        Ok((
            expiry,
            evidence.context("UCA admission proof was not produced")?,
        ))
    }

    fn admit(
        &self,
        channel: &BoundSecureChannelV1,
        identity: &TransportIdentity,
        now_ms: u64,
        credential: PresentedGrant,
        source: EvidenceSource,
    ) -> Result<(Instant, Option<AdmissionEvidence>)> {
        let device = Sha256::digest(channel.remote_identity_public_key());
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
            source,
            max_age_ms: self.policy.max_finalized_age_ms,
            credential: &credential,
            subject,
            grant: grant_id[2..].to_owned(),
            verified: Mutex::new(None),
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
        let (proof_until, evidence) = status
            .verified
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
        let expiry = Instant::now()
            .checked_add(Duration::from_millis(valid_until - now))
            .context("UCA network session deadline overflow")?;
        Ok((expiry, evidence))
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
    source: EvidenceSource,
    max_age_ms: NonZeroU64,
    credential: &'a PresentedGrant,
    subject: [u8; 32],
    grant: String,
    verified: Mutex<Option<(u64, Option<AdmissionEvidence>)>>,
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
            || delegation_epoch != self.credential.revision.get()
        {
            return Ok(false);
        }
        let verify = || -> Result<(u64, Option<AdmissionEvidence>)> {
            let mut authority = InstalledUcaAuthority::open(self.profile, self.profile_sha256)?;
            let evidence = match &self.source {
                EvidenceSource::Installed { path, height } => {
                    let review = self.credential.review(*height, self.max_age_ms);
                    authority.verify(
                        &review,
                        &read_cache_file(path, MAX_UCA_AUTHORITY_PROOF_BYTES)?,
                    )?;
                    None
                }
                EvidenceSource::FinalizedSnapshot => {
                    let height = authority.latest_cached_height()?;
                    let review = self.credential.review(height, self.max_age_ms);
                    let proof = authority.prove(&review)?;
                    Some(AdmissionEvidence { height, proof })
                }
            };
            let expiry = authority
                .last_certified_timestamp_ms()
                .and_then(|timestamp| timestamp.checked_add(self.max_age_ms.get()))
                .context("UCA network proof freshness deadline overflow")?;
            Ok((expiry, evidence))
        };
        let checked =
            verify().map_err(|_| ProductIdentityErrorV1::AuthorizationStatusUnavailable)?;
        *self
            .verified
            .lock()
            .map_err(|_| ProductIdentityErrorV1::AuthorizationStatusUnavailable)? = Some(checked);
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
