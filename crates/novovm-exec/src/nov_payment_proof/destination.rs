//! Local projection only. A destination cannot authorize issuance or a spend.
use crate::{AoemExecFacade, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Result};
use zeroize::Zeroizing;

#[derive(PartialEq, Eq)]
pub struct ClassicDestination {
    pub public_spend_key: [u8; 32],
    pub public_view_key: [u8; 32],
}

impl AoemExecFacade {
    /// Invoke inside native custody after account, grant and epoch checks.
    /// Never forward a secret through the application or the network.
    /// The caller retains responsibility for sealing and reopening both keys.
    pub fn classic_destination(
        &self,
        spend: &Zeroizing<[u8; 32]>,
        view: &Zeroizing<[u8; 32]>,
    ) -> Result<ClassicDestination> {
        self.project_classic(spend, view, None)
    }

    /// Local custody only. Require the caller to authenticate the full body,
    /// index and typed leaf first. Returns no mask, key offset or spend permission.
    pub fn check_classic_issuance(
        &self,
        spend: &Zeroizing<[u8; 32]>,
        view: &Zeroizing<[u8; 32]>,
        domain: [u8; 32],
        hash: [u8; 32],
        index: u64,
        recipient: &packet::ClassicRecipient<'_>,
    ) -> Result<()> {
        let body = packet::decode(recipient.inner)?;
        ensure!(
            body.recipient.is_none()
                && body.recovery_proofs.is_some()
                && index == recipient.output_index,
            "expected original recovery envelope"
        );
        use novovm_protocol::native_economics::{enrollment_amounts, EnrollmentFeeSource};
        let amount = u64::try_from(
            enrollment_amounts(body.context.prior_count, EnrollmentFeeSource::Reward)?
                .recipient_atoms,
        )?;
        let e = recipient.evidence;
        let public = [
            domain.as_slice(),
            &hash,
            &index.to_be_bytes(),
            &e[..32],
            &e[192..224],
            &e[256..288],
            &e[320..329],
            &amount.to_be_bytes(),
        ]
        .concat();
        let actual = self.project_classic(spend, view, Some(&public))?;
        ensure!(
            actual.public_spend_key == e[128..160] && actual.public_view_key == e[64..96],
            "reopened keys differ from the approved destination"
        );
        Ok(())
    }

    /// Wallet-local Classic construction only. The caller authenticates the
    /// ring, locator and destinations before construction and verifies the
    /// returned transaction independently before requesting UCA consent.
    #[allow(clippy::too_many_arguments)]
    pub fn build_classic_grant_transfer(
        &self,
        spend: &Zeroizing<[u8; 32]>,
        view: &Zeroizing<[u8; 32]>,
        domain: [u8; 32],
        ring: &crate::resident::classic_privacy::TrustedRing,
        position: u8,
        source_hash: [u8; 32],
        tx_key: [u8; 32],
        encrypted: [u8; 8],
        tag: u8,
        amount: u64,
        policy: crate::resident::classic_privacy::WalletFeePolicy,
        cap: u64,
        payments: [(&ClassicDestination, u64); 3],
    ) -> Result<Vec<u8>> {
        use crate::resident::classic_privacy::{
            WalletFeeRounding, WalletFeeSplitRemainder, MAX_TRANSACTION_BYTES,
        };
        const ID: &str = "novovm-grant";
        let caps = self.capabilities_json()?;
        ensure!(
            caps["compute_crypto_classic_wallet_destination_v1"] == true
                && caps["compute_crypto_classic_wallet_build_transfer_v1"] == true
                && caps["compute_crypto_classic_wallet_build_transfer_v1_opcode"] == 116,
            "Classic wallet unavailable"
        );
        let source = ring
            .members
            .get(usize::from(position))
            .ok_or_else(|| anyhow::anyhow!("invalid grant position"))?;
        ensure!(
            ring.members.len() == 16
                && ring
                    .members
                    .windows(2)
                    .all(|w| w[0].output_index < w[1].output_index)
                && payments
                    .iter()
                    .all(|(to, value)| *value > 0 && to.public_view_key != to.public_spend_key)
                && payments
                    .iter()
                    .try_fold(0u64, |n, (_, v)| n.checked_add(*v))
                    .is_some_and(|n| n <= amount),
            "invalid grant wallet inputs"
        );
        // Build the existing AOWV0002 request without reallocating secrets.
        let mut tail = Zeroizing::new(Vec::with_capacity(2048));
        tail.extend(policy.rate_bps.to_le_bytes());
        tail.push(u8::from(policy.rounding == WalletFeeRounding::Ceil));
        tail.extend(policy.minimum.to_le_bytes());
        tail.extend(policy.maximum.to_le_bytes());
        tail.extend(policy.service_share_bps.to_le_bytes());
        tail.push(u8::from(
            policy.split_remainder == WalletFeeSplitRemainder::Network,
        ));
        tail.extend(cap.to_le_bytes());
        tail.extend([0, 1, 2]);
        tail.extend_from_slice(ID.as_bytes());
        tail.push(position);
        let locator = [
            b"AOWD0002".as_slice(),
            &domain,
            &source_hash,
            &source.output_index.to_be_bytes(),
            &tx_key,
            &source.public_key,
            &source.commitment,
            &encrypted,
            &[tag],
            &amount.to_be_bytes(),
        ]
        .concat();
        tail.extend(u16::try_from(locator.len())?.to_le_bytes());
        tail.extend_from_slice(&locator);
        for member in &ring.members {
            tail.extend(member.output_index.to_le_bytes());
            tail.extend(member.public_key);
            tail.extend(member.commitment);
        }
        for (to, value) in payments {
            tail.extend(to.public_spend_key);
            tail.extend(to.public_view_key);
            tail.extend(value.to_le_bytes());
        }
        let session = self.create_session()?;
        let mut wire = OpsWireV1Builder::new();
        let len = 116 + tail.len();
        wire.push(OpsWireOp {
            opcode: 116,
            flags: 0,
            reserved: 0,
            key: b"compute.crypto.classic_wallet_build_transfer_v1",
            value: &vec![0; len],
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let mut bytes = Zeroizing::new(wire.finish().bytes);
        let start = bytes.len() - len;
        let p = &mut bytes[start..];
        p[..8].copy_from_slice(b"AOWV0002");
        p[8..16].copy_from_slice(&1u64.to_le_bytes());
        p[16..18].copy_from_slice(&(ID.len() as u16).to_le_bytes());
        p[18..20].copy_from_slice(&[1, 3]);
        p[20..52].copy_from_slice(&domain);
        p[52..84].copy_from_slice(&spend[..]);
        p[84..116].copy_from_slice(&view[..]);
        p[116..].copy_from_slice(&tail);
        drop(tail);
        let result = session.execute_ops_wire_v1(&bytes)?;
        drop(bytes);
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "Classic grant transaction rejected"
        );
        let out = session
            .handle
            .compute_result_take_v1(ID, 1, MAX_TRANSACTION_BYTES + 1024)?;
        ensure!(out.starts_with(b"AOWR0002"), "wrong Classic sealed result");
        Ok(out)
    }

    fn project_classic(
        &self,
        spend: &Zeroizing<[u8; 32]>,
        view: &Zeroizing<[u8; 32]>,
        issuance: Option<&[u8]>,
    ) -> Result<ClassicDestination> {
        let caps = self.capabilities_json()?;
        ensure!(
            caps["compute_crypto_classic_wallet_destination_v1"] == true
                && caps["compute_crypto_classic_wallet_build_transfer_v1"] == true
                && caps["compute_crypto_classic_wallet_build_transfer_v1_opcode"] == 116,
            "AOEM Classic destination support unavailable"
        );
        // A private session owns precisely one result. Build the final allocation
        // with placeholders so no reallocations or Debug-able ops contain keys.
        let session = self.create_session()?;
        let mut wire = OpsWireV1Builder::new();
        let (request, response) = if issuance.is_some() {
            (b"AOWD0002", b"AOWP0002")
        } else {
            (b"AOWD0001", b"AOWP0001")
        };
        let public = issuance.unwrap_or_default();
        let blank = vec![0; 80 + public.len()];
        wire.push(OpsWireOp {
            opcode: 116,
            flags: 0,
            reserved: 0,
            key: b"compute.crypto.classic_wallet_build_transfer_v1",
            value: &blank,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let mut bytes = Zeroizing::new(wire.finish().bytes);
        let start = bytes.len() - blank.len();
        let payload = &mut bytes[start..];
        payload[..8].copy_from_slice(request);
        payload[8..16].copy_from_slice(&1u64.to_le_bytes());
        payload[16..48].copy_from_slice(spend.as_slice());
        payload[48..80].copy_from_slice(view.as_slice());
        payload[80..].copy_from_slice(public);
        let result = session.execute_ops_wire_v1(&bytes)?;
        drop(bytes);
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "Classic destination rejected"
        );
        let out = session
            .handle
            .compute_result_take_v1("classic-destination", 1, 72)?;
        ensure!(
            out.len() == 72 && &out[..8] == response,
            "invalid destination frame"
        );
        let public_spend_key = out[8..40].try_into()?;
        let public_view_key = out[40..].try_into()?;
        ensure!(
            public_spend_key != [0; 32]
                && public_view_key != [0; 32]
                && public_spend_key != public_view_key,
            "invalid destination keys"
        );
        Ok(ClassicDestination {
            public_spend_key,
            public_view_key,
        })
    }
}

use crate::pq_signature::AoemMldsaParameterSet;
use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
pub const FIRST_REWARD_DESTINATION_CONTEXT: &[u8] =
    b"NOV/isolated/first-reward/Classic/destination/v1";

/// Detached isolated enrollment consent only. No issuance or spending authority.
pub struct DestinationApproval {
    pub destination: ClassicDestination,
    pub signature: Vec<u8>,
}

// Fixed 64-byte suffix after the complete bounded NUIR08. This preserves
// the exact NUIR06, parent, amount, slots, claims, epochs and recovery proofs.
// No caller-supplied digest or external choice of verification key.
pub fn first_reward_destination_message(
    raw: &[u8],
    destination: &ClassicDestination,
) -> Result<Vec<u8>> {
    let spend = destination.public_spend_key;
    let view = destination.public_view_key;
    ensure!(
        raw.len() <= packet::MAX_PACKET && spend != view && spend != [0; 32] && view != [0; 32],
        "invalid Classic reward destination or envelope size"
    );
    Ok([raw, &spend, &view].concat())
}

impl DestinationApproval {
    /// Only checks the detached signature. The node must independently verify
    /// the envelope against the certified parent and the original request.
    pub fn check_signature(&self, owner: &AoemExecFacade, raw: &[u8]) -> Result<()> {
        let packet = packet::decode(raw)?;
        let signed = SignedEconomicEnrollmentV1::decode(packet.request)?;
        ensure!(
            packet.recovery_proofs.is_some()
                && packet.recipient.is_none()
                && packet.context.classic_applicant_position()
                && packet.claims[0].authorization_epoch == 1
                && signed.founder_asset_account.is_none()
                && signed.sponsor.is_none(),
            "expected ordinary first reward"
        );
        owner
            .mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?
            .verify(
                &signed.receiving_public_key,
                &first_reward_destination_message(raw, &self.destination)?,
                FIRST_REWARD_DESTINATION_CONTEXT,
                &self.signature,
            )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a pinned isolated AOEM Classic runtime"]
    fn isolated_destination_reopens_with_same_keys() -> Result<()> {
        use anyhow::Context;
        use sha2::{Digest, Sha256};
        let path = std::env::var_os("NOV_CLASSIC_TEST_LIBRARY").context("missing library")?;
        let digest = std::env::var("NOV_CLASSIC_TEST_SHA256")?;
        let open = || -> Result<AoemExecFacade> {
            ensure!(
                format!("{:x}", Sha256::digest(std::fs::read(&path)?)) == digest,
                "wrong isolated runtime"
            );
            AoemExecFacade::open(&path, Default::default())
        };
        let key = || -> Result<_> {
            let mut bytes = Zeroizing::new([0u8; 32]);
            loop {
                getrandom::getrandom(bytes.as_mut())
                    .map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
                if bytes[31] < 16 && *bytes != [0; 32] {
                    return Ok(bytes);
                }
            }
        };
        let (spend, view) = (key()?, key()?);
        let first = open()?.classic_destination(&spend, &view)?;
        let host = open()?;
        assert!(host.classic_destination(&spend, &view)? == first);
        assert!(host.classic_destination(&spend, &spend).is_err());
        assert!(host
            .classic_destination(&spend, &Zeroizing::new([0; 32]))
            .is_err());
        let changed = host.classic_destination(&spend, &key()?)?;
        assert!(first.public_spend_key == changed.public_spend_key);
        assert!(first.public_view_key != changed.public_view_key);
        Ok(())
    }
}
