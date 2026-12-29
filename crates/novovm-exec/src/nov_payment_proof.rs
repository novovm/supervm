//! NOV payment verification through AOEM's existing computation wire.
use crate::{AoemExecFacade, AoemExecSession, OpsWireOp, OpsWireV1Builder};
use anyhow::{ensure, Context, Result};
use novovm_protocol::native_query::MAX_ARCHIVE_PROOF_BYTES;
use sha2::{Digest, Sha256};

mod k13;
mod reward;
mod wallet;
pub use k13::{B2ControllerPaths, NovK13WalletApproval};
pub use reward::NovRewardSession;
pub use wallet::{NovWalletInputPath, NovWalletPathBranch, NovWalletProofWitness};

const SEMANTIC: &[u8] = b"compute.zk.nov_payment_verify_v1";
const REQUEST_ID: &str = "novovm-nov-payment";
const MAX_TRANSCRIPT: usize = 1024 * 1024;

/// Circuit geometry from the authenticated execution profile.
pub struct NovPaymentVerificationGeometry<'a> {
    pub payer_bytes: u8,
    pub recipient_bytes: u8,
    pub input_path_depths: &'a [u16],
    pub outputs: u8,
    pub controller_depths: [u16; 2],
}

/// Evidence that the configured AOEM verifier accepted both public
/// digests. The fields are intentionally private and have no wire decoder.
pub struct VerifiedNovPayment {
    payment: [u8; 32],
    policy: [u8; 32],
}

impl VerifiedNovPayment {
    pub fn matches(&self, payment: &[u8; 32], policy: &[u8; 32]) -> bool {
        &self.payment == payment && &self.policy == policy
    }
}

pub struct NovPaymentProofSession {
    runtime: AoemExecSession,
    sequence: u64,
    batch_verification: bool,
    k13_available: bool,
    k13_prover: bool,
    b2_path8: bool,
    b2_adaptive: bool,
    b2_prepare: bool,
    b2_prover: bool,
    k13_runtime: std::sync::Arc<crate::AoemDyn>,
    k13_signature: Option<crate::pq_signature::OwnedMldsaVerifier>,
}

fn k13_capabilities(caps: &serde_json::Value) -> (bool, bool) {
    use novovm_protocol::private_nov_k13::{SIX_RESEARCH, UCA32};
    let six = caps["compute_zk_nov_payment_k13_uca32_six_research_v1"].as_bool();
    let five = caps["compute_zk_nov_payment_k13_uca32_v2"].as_bool();
    let status = caps["compute_zk_nov_payment_b2_wallet_release_status"].as_str();
    if SIX_RESEARCH {
        let ready = six == Some(true)
            && five == Some(false)
            && status == Some("aoem-nov-b2-k13-uca32-six-research-v1");
        return (ready, ready);
    }
    if six == Some(true) {
        return (false, false);
    }
    if UCA32 {
        (
            five == Some(true),
            status == Some("aoem-nov-b2-k13-uca32-offline-v2"),
        )
    } else {
        (
            caps["compute_zk_nov_payment_k13_offline_v1"].as_bool() == Some(true),
            status == Some("aoem-nov-b2-k13-offline-v1"),
        )
    }
}

#[test]
fn k13_runtime_suite_is_not_negotiated() {
    let mut caps = serde_json::json!({
        "compute_zk_nov_payment_k13_uca32_six_research_v1": true,
        "compute_zk_nov_payment_k13_uca32_v2": false,
        "compute_zk_nov_payment_b2_wallet_release_status": "aoem-nov-b2-k13-uca32-six-research-v1"
    });
    let six = novovm_protocol::private_nov_k13::SIX_RESEARCH;
    assert_eq!(k13_capabilities(&caps), (six, six));
    caps["compute_zk_nov_payment_b2_wallet_release_status"] = "unknown".into();
    assert_eq!(k13_capabilities(&caps), (false, false));
    caps["compute_zk_nov_payment_k13_uca32_v2"] = true.into();
    caps["compute_zk_nov_payment_b2_wallet_release_status"] =
        "aoem-nov-b2-k13-uca32-offline-v2".into();
    assert_eq!(k13_capabilities(&caps), (false, false));
    caps["compute_zk_nov_payment_k13_uca32_six_research_v1"] = false.into();
    let five = novovm_protocol::private_nov_k13::UCA32 && !six;
    assert_eq!(k13_capabilities(&caps), (five, five));
}

fn supports_path8(caps: &serde_json::Value) -> bool {
    caps["compute_zk_nov_payment_b2_path8_v1"].as_bool() == Some(true)
        && caps["compute_zk_nov_payment_b2_frame_v1"].as_bool() == Some(true)
        && caps["compute_zk_nov_payment_verify_v1"].as_bool() == Some(true)
        && caps["compute_zk_nov_payment_verify_v1_opcode"].as_u64() == Some(101)
}

fn supports_adaptive(caps: &serde_json::Value) -> bool {
    supports_path8(caps) && caps["compute_zk_nov_payment_b2_controller_v1"].as_bool() == Some(true)
}

#[test]
#[ignore = "requires a pinned NOVOVM_AOEM_TEST_LIBRARY"]
fn replay_reuses_only_the_installed_payment_session() -> Result<()> {
    let path = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("AOEM runtime path")?;
    let wallet = AoemExecFacade::open(&path, Default::default())?;
    let other = AoemExecFacade::open(&path, Default::default())?;
    let mut session = NovPaymentProofSession::new(&wallet)?;
    let original = std::ptr::from_ref(&session);
    NovPaymentProofSession::with_replay_verifier(&wallet, Some(&mut session), |borrowed| {
        assert!(std::ptr::eq(original, borrowed));
        Ok(())
    })?;
    let err =
        NovPaymentProofSession::with_replay_verifier::<()>(&other, Some(&mut session), |_| {
            panic!("must reject a session from another load before replay")
        })
        .unwrap_err();
    assert_eq!(err.to_string(), "NOV proof session runtime mismatch");
    Ok(())
}

#[test]
fn path8_requires_the_full_verification_lane() {
    let caps = serde_json::json!({
        "compute_zk_nov_payment_b2_path8_v1": true,
        "compute_zk_nov_payment_b2_frame_v1": true,
        "compute_zk_nov_payment_verify_v1": true,
        "compute_zk_nov_payment_verify_v1_opcode": 101
    });
    assert!(supports_path8(&caps));
    assert!(!supports_adaptive(&caps));
    let mut retired = caps.clone();
    retired["compute_zk_nov_payment_b2_adaptive_v1"] = true.into();
    assert!(!supports_adaptive(&retired));
    let mut adaptive = caps.clone();
    adaptive["compute_zk_nov_payment_b2_controller_v1"] = true.into();
    assert!(supports_adaptive(&adaptive));
    for key in adaptive.as_object().unwrap().keys() {
        let mut missing = adaptive.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(!supports_adaptive(&missing));
    }
    for key in caps.as_object().unwrap().keys() {
        let mut missing = caps.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(!supports_path8(&missing));
    }
    let mut wrong = caps;
    wrong["compute_zk_nov_payment_verify_v1_opcode"] = 102.into();
    assert!(!supports_path8(&wrong));
}

impl NovPaymentProofSession {
    pub fn require_adaptive_runtime(facade: &AoemExecFacade) -> Result<()> {
        ensure!(
            supports_adaptive(&facade.capabilities_json()?),
            "adaptive B2 requires the full AOEM capacity range at opcode 101"
        );
        Ok(())
    }

    pub fn require_b2_adaptive(&self) -> Result<()> {
        ensure!(self.b2_adaptive, "adaptive AOEM B2 verifier unavailable");
        Ok(())
    }

    pub fn require_path8_runtime(facade: &AoemExecFacade) -> Result<()> {
        anyhow::ensure!(
            supports_path8(&facade.capabilities_json()?),
            "V17 requires the AOEM B2 path8 verifier at opcode 101"
        );
        Ok(())
    }

    /// Reuse the wallet's verifier for an incoming payment, never its result.
    /// Only standalone readers open a fresh session. A different runtime fails
    /// even if it advertises the same capabilities.
    pub fn with_replay_verifier<T>(
        facade: &AoemExecFacade,
        session: Option<&mut Self>,
        verify: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if let Some(session) = session {
            ensure!(
                std::sync::Arc::ptr_eq(&session.k13_runtime, &facade.dynlib),
                "NOV proof session runtime mismatch"
            );
            return verify(session);
        }
        verify(&mut Self::new(facade)?)
    }

    pub fn new(facade: &AoemExecFacade) -> Result<Self> {
        let capabilities = facade.capabilities_json().unwrap_or_default();
        let (k13_available, k13_prover) = k13_capabilities(&capabilities);
        Ok(Self {
            runtime: facade.create_session()?,
            sequence: 0,
            batch_verification: capabilities["compute_zk_nov_payment_verify_v1_batch"].as_bool()
                == Some(true),
            k13_available,
            k13_prover,
            b2_path8: supports_path8(&capabilities),
            b2_adaptive: supports_adaptive(&capabilities),
            b2_prepare: capabilities["compute_zk_nov_payment_b2_prepare_v1"].as_bool()
                == Some(true),
            b2_prover: capabilities["compute_zk_nov_payment_prove_v1"].as_bool() == Some(true)
                && capabilities["compute_zk_nov_payment_prove_v1_opcode"].as_u64() == Some(102)
                && capabilities["compute_zk_nov_payment_b2_wallet_release_status"].as_str()
                    == Some("aoem-nov-b2-uca32-path8-v1"),
            k13_runtime: std::sync::Arc::clone(&facade.dynlib),
            k13_signature: None,
        })
    }

    pub fn verify(
        &mut self,
        geometry: &NovPaymentVerificationGeometry<'_>,
        payment: [u8; 32],
        policy: [u8; 32],
        proof: &[u8],
    ) -> Result<VerifiedNovPayment> {
        ensure!(
            (1..=MAX_TRANSCRIPT).contains(&proof.len()),
            "NOV proof size"
        );
        self.verify_frame(geometry, b"AONV0001", payment, policy, proof)?;
        Ok(VerifiedNovPayment { payment, policy })
    }

    /// Verify an immutable ordered batch before any chain write. Older
    /// qualified runtimes can verify the identical proofs individually.
    pub fn verify_batch(
        &mut self,
        geometry: &NovPaymentVerificationGeometry<'_>,
        policy: [u8; 32],
        rows: &[([u8; 32], &[u8])],
    ) -> Result<()> {
        ensure!(!rows.is_empty(), "empty NOV proof batch");
        if !self.batch_verification || rows.len() == 1 {
            for (position, (payment, proof)) in rows.iter().enumerate() {
                self.verify(geometry, *payment, policy, proof)
                    .with_context(|| {
                        format!("private NOV proof at candidate position {position}")
                    })?;
            }
            return Ok(());
        }
        let bytes = rows.iter().try_fold(4usize, |bytes, (_, proof)| {
            ensure!(
                (1..=MAX_TRANSCRIPT).contains(&proof.len()),
                "NOV proof size"
            );
            bytes
                .checked_add(32 + 4 + proof.len())
                .filter(|&length| length <= MAX_ARCHIVE_PROOF_BYTES)
                .context("NOV proof batch byte budget")
        })?;
        let mut payload = Vec::with_capacity(bytes);
        payload.extend_from_slice(&u32::try_from(rows.len())?.to_le_bytes());
        for (payment, proof) in rows {
            payload.extend_from_slice(payment);
            payload.extend_from_slice(&u32::try_from(proof.len())?.to_le_bytes());
            payload.extend_from_slice(proof);
        }
        self.verify_frame(
            geometry,
            b"AONV0002",
            Sha256::digest(&payload).into(),
            policy,
            &payload,
        )
    }

    fn verify_frame(
        &mut self,
        geometry: &NovPaymentVerificationGeometry<'_>,
        version: &[u8; 8],
        subject: [u8; 32],
        policy: [u8; 32],
        proof_payload: &[u8],
    ) -> Result<()> {
        let input_count = u8::try_from(geometry.input_path_depths.len())?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("NOV proof sequence exhausted")?;
        let mut payload =
            Vec::with_capacity(88 + usize::from(input_count) * 2 + proof_payload.len());
        payload.extend_from_slice(version);
        payload.extend_from_slice(&self.sequence.to_le_bytes());
        payload.extend_from_slice(&[
            geometry.payer_bytes,
            geometry.recipient_bytes,
            input_count,
            geometry.outputs,
        ]);
        for depth in geometry.controller_depths {
            payload.extend_from_slice(&depth.to_le_bytes());
        }
        payload.extend_from_slice(&subject);
        payload.extend_from_slice(&policy);
        for depth in geometry.input_path_depths {
            payload.extend_from_slice(&depth.to_le_bytes());
        }
        payload.extend_from_slice(proof_payload);
        let mut wire = OpsWireV1Builder::new();
        wire.push(OpsWireOp {
            opcode: 101,
            flags: 0,
            reserved: 0,
            key: SEMANTIC,
            value: &payload,
            delta: 0,
            expect_version: None,
            plan_id: 0,
        })?;
        let result = self.runtime.execute_ops_wire_v1(&wire.finish().bytes)?;
        ensure!(
            result.processed == 1
                && result.success == 1
                && result.failed_index == u32::MAX
                && result.total_writes == 0,
            "AOEM rejected NOV payment verification"
        );
        let acknowledgement =
            self.runtime
                .handle
                .compute_result_take_v1(REQUEST_ID, self.sequence, 64)?;
        ensure!(
            acknowledgement == payload[24..88],
            "AOEM NOV proof digest binding differs"
        );
        Ok(())
    }
}
