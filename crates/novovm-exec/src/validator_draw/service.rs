//! Off the payment hot path. Assignment, witness selection and capacity
//! requirements come from the authenticated service plan, never from the host
//! volunteering its own hardware. A signature cannot authorize that plan.
use super::*;
use crate::pq_signature::{AoemMldsaParameterSet, MldsaVerifier};
use novovm_protocol::native_economics::contribution::{
    content::{ContributionPolicy, Service},
    Day, Work,
};

pub const RESPONSE_CONTEXT: &[u8] = b"NOVONET/service-response/ML-DSA-65/v1";
pub const RECEIPT_CONTEXT: &[u8] = b"NOVONET/service-acceptance/ML-DSA-65/v1";

pub struct ServiceSignatures<'a> {
    pub response: &'a [u8],
    pub witness_public: &'a [u8],
    pub acceptance: &'a [u8],
}

/// A service hour closed under the certified allocation plan. Both peers
/// attest the *same* copy, coverage and measurements. A complete copy earns
/// storage credit through the same slice as ordinary storage, never both.
#[derive(Clone, Copy)]
pub struct ArchiveHour {
    /// Opt-in L1 certification, replica allocation and reward binding.
    pub certification: Id,
    pub replica: Id,
    pub beneficiary: Id,
    pub day: u64,
    pub hour: u8,
    /// Canonical H1 through tip bodies verified from the genesis anchor.
    pub through: u64,
    pub block: Id,
    pub archive_digest: Id,
    pub archive_bytes: u64,
    pub recovered_bytes: u64,
    pub qualified_seconds: u64,
    /// Reserved and available bytes are measured after the replica is stored.
    pub growth_bytes: u64,
    pub recovery_bytes: u64,
    pub available_bytes: u64,
    /// Independent end-to-end restore and delivery, including disk reads.
    pub restore_ms: u64,
    pub maximum_restore_ms: u64,
}

impl ArchiveHour {
    fn check(&self, height: u64) -> Result<()> {
        ensure!(
            ![
                self.certification,
                self.replica,
                self.beneficiary,
                self.block,
                self.archive_digest
            ]
            .contains(&[0; 32])
                && self.through == height
                && height > 0
                && self.hour < 24
                && (1..=3600).contains(&self.qualified_seconds)
                && self.archive_bytes > 0
                && self.archive_bytes == self.recovered_bytes
                && self.growth_bytes > 0
                && self.recovery_bytes > 0
                && self.available_bytes
                    >= self
                        .recovery_bytes
                        .checked_add(self.growth_bytes)
                        .ok_or_else(|| anyhow::anyhow!("archive reserve overflow"))?
                && (1..=self.maximum_restore_ms).contains(&self.restore_ms),
            "incomplete or unqualified full archive"
        );
        Ok(())
    }

    fn append(&self, message: &mut Vec<u8>) {
        for tag in [
            self.certification,
            self.replica,
            self.beneficiary,
            self.block,
            self.archive_digest,
        ] {
            message.extend_from_slice(&tag);
        }
        message.push(self.hour);
        for value in [
            self.day,
            self.through,
            self.archive_bytes,
            self.recovered_bytes,
            self.qualified_seconds,
            self.growth_bytes,
            self.recovery_bytes,
            self.available_bytes,
            self.restore_ms,
            self.maximum_restore_ms,
        ] {
            message.extend_from_slice(&value.to_be_bytes());
        }
    }
}

pub struct ServiceVerifier<'a> {
    owner: &'a AoemExecFacade,
    verifier: MldsaVerifier<'a>,
}

impl AoemExecFacade {
    pub fn service_verifier(&self) -> Result<ServiceVerifier<'_>> {
        Ok(ServiceVerifier {
            owner: self,
            verifier: self.mldsa_verifier_v1(AoemMldsaParameterSet::MlDsa65)?,
        })
    }
}

impl ServiceCheck<'_> {
    /// Purpose-separated signatures bind the closed measurement to a
    /// preassigned independent witness, the current device and its public exit.
    pub fn statement(&self, window: &DrawWindow, facts: &DeviceFacts<'_>) -> Result<Vec<u8>> {
        ensure!(
            self.challenge != [0; 32]
                && self.witness != [0; 32]
                && self.witness != self.assigned_device
                && self.witness != facts.voting_key,
            "missing challenge or independent witness"
        );
        let mut bytes = b"NOVONET/closed-service/v1\0".to_vec();
        for value in [
            CHAIN_ID,
            window.height,
            window.epoch,
            window.seats as u64,
            facts.revision,
            self.measured_height,
            self.valid_until,
            self.observed_result.len() as u64,
        ] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for id in [
            GENESIS,
            PROTOCOL,
            window.block,
            window.root,
            window.policy,
            facts.grant.grant_id,
            facts.platform_nullifier,
            facts.voting_key,
            self.assignment,
            self.challenge,
            self.assigned_device,
            self.witness,
            self.expected_result,
        ] {
            bytes.extend_from_slice(&id);
        }
        match facts.endpoint.ip() {
            std::net::IpAddr::V4(v) => {
                bytes.push(4);
                bytes.extend_from_slice(&v.octets());
            }
            std::net::IpAddr::V6(v) => {
                bytes.push(6);
                bytes.extend_from_slice(&v.octets());
            }
        }
        bytes.push(u8::from(self.archive.is_some()));
        if let Some(hour) = self.archive {
            ensure!(
                hour.block == window.block && window.block != [0; 32],
                "archive block differs from certified block"
            );
            hour.check(window.height)?;
            hour.append(&mut bytes);
        }
        Ok(bytes)
    }
}

impl ServiceVerifier<'_> {
    /// Only the verifier constructs an eligibility row. The state owner must
    /// check the signed task against the assigned challenge before admission.
    pub fn check_draw_row(
        &self,
        window: DrawWindow,
        facts: DeviceFacts<'_>,
        work: ServiceCheck<'_>,
        signatures: ServiceSignatures<'_>,
    ) -> Result<EligibilityRow> {
        ensure!(
            window.policy != [0; 32]
                && window.root != [0; 32]
                && window.block != [0; 32]
                && window.seats > 0,
            "unbound service window"
        );
        let message = work.statement(&window, &facts)?;
        ensure!(
            self.owner.sha256_v1(signatures.witness_public)? == work.witness,
            "wrong service witness"
        );
        let fields = self.owner.check_service_facts(window, &facts, &work)?;
        if let Some(hour) = work.archive {
            // The independently assigned task result is the exact full archive
            // commitment plus its body byte count. Do not account for unrelated
            // results even when both signature holders attest to the claim.
            ensure!(
                work.observed_result
                    .split_at_checked(32)
                    .is_some_and(|(digest, count)| digest == hour.archive_digest
                        && count == hour.recovered_bytes.to_be_bytes()),
                "archive accounting differs from recovered content"
            );
        }
        self.verifier.verify(
            work.observed_device,
            &message,
            RESPONSE_CONTEXT,
            signatures.response,
        )?;
        self.verifier.verify(
            signatures.witness_public,
            &message,
            RECEIPT_CONTEXT,
            signatures.acceptance,
        )?;
        Ok(EligibilityRow {
            window,
            device: facts.selector.device,
            fields,
            evidence: self.owner.sha256_v1(&message)?,
            archive: work.archive,
        })
    }
}

impl EligibilityRow {
    /// Returns an audit input only. Day::review checks all work, spent marks,
    /// issued amounts and output conservation together before any settlement.
    pub fn archive_work(&self, day: &Day, policy: &ContributionPolicy) -> Result<Work> {
        let hour = self
            .archive
            .ok_or_else(|| anyhow::anyhow!("no full archive service"))?;
        ensure!(
            day.chain == CHAIN_ID
                && day.genesis == GENESIS
                && day.day == hour.day
                && day.parent_root == self.window.root
                && day.policy == self.window.policy,
            "archive settlement outside certified period"
        );
        let slot = hour
            .day
            .checked_mul(24)
            .and_then(|v| v.checked_add(u64::from(hour.hour)))
            .ok_or_else(|| anyhow::anyhow!("archive slot overflow"))?;
        Ok(policy.review(
            day,
            Service::Storage {
                replica: hour.replica,
                slot,
                assigned_bytes: hour.archive_bytes,
                retrievable_bytes: hour.recovered_bytes,
                eligible_seconds: hour.qualified_seconds,
            },
            self.evidence,
            hour.beneficiary,
        )?)
    }
}
