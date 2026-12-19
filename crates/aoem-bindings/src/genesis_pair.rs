//! Explicit local qualification only. No runtime registration.
use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
pub struct Qualification(libloading::Library);
impl Qualification {
    pub fn load() -> Result<Self> {
        let path = std::fs::canonicalize(std::env::var("NOV_H0_TEST_DLL")?)?;
        let hash = Sha256::digest(std::fs::read(&path)?);
        ensure!(
            format!("{hash:X}") == std::env::var("NOV_H0_TEST_SHA256")?,
            "unexpected H0 qualification DLL"
        );
        // SAFETY: the operator pins the local AOEM example built for this ABI.
        Ok(Self(unsafe { libloading::Library::new(path)? }))
    }
    pub fn prove(&self, s: &[u8; 603], w: &[u8; 256], proof: &mut [u8; 27968]) -> Result<bool> {
        type Prove = unsafe extern "C" fn(&[u8; 603], &[u8; 256], &mut [u8; 27968]) -> bool;
        // SAFETY: fixed arrays match the pinned ABI and live for the call.
        unsafe { Ok(self.0.get::<Prove>(b"h0_pair_prove_v1")?(s, w, proof)) }
    }
    pub fn verify(&self, s: &[u8; 603], proof: &[u8; 27968]) -> Result<bool> {
        type Verify = unsafe extern "C" fn(&[u8; 603], &[u8; 27968]) -> bool;
        // SAFETY: immutable fixed-width public input and proof only.
        unsafe { Ok(self.0.get::<Verify>(b"h0_pair_verify_v1")?(s, proof)) }
    }

    pub fn prove_reward(
        &self,
        s: &[u8; 647],
        epoch: u64,
        w: &[u8; 256],
        proof: &mut [u8; 27968],
    ) -> Result<bool> {
        type Prove = unsafe extern "C" fn(&[u8; 647], u64, &[u8; 256], &mut [u8; 27968]) -> bool;
        // SAFETY: fixed-width slices match the pinned H2 qualification ABI.
        unsafe {
            Ok(self.0.get::<Prove>(b"h2_pair_prove_v1")?(
                s, epoch, w, proof,
            ))
        }
    }

    pub fn verify_reward(&self, s: &[u8; 647], epoch: u64, proof: &[u8; 27968]) -> Result<bool> {
        type Verify = unsafe extern "C" fn(&[u8; 647], u64, &[u8; 27968]) -> bool;
        // SAFETY: only immutable public input and proof cross this boundary.
        unsafe { Ok(self.0.get::<Verify>(b"h2_pair_verify_v1")?(s, epoch, proof)) }
    }
}

/// Separate fixed ABI for the two recovery proofs. Pin the bridge before
/// calling into it and retain its public verifier cache for process lifetime.
pub struct RecoveryQualification(libloading::Library);
impl RecoveryQualification {
    pub fn load() -> Result<&'static Self> {
        static LIB: std::sync::OnceLock<RecoveryQualification> = std::sync::OnceLock::new();
        if let Some(lib) = LIB.get() {
            return Ok(lib);
        }
        let path = std::fs::canonicalize(std::env::var("NOV_RECOVERY_TEST_DLL")?)?;
        let hash = Sha256::digest(std::fs::read(&path)?);
        ensure!(
            format!("{hash:X}") == std::env::var("NOV_RECOVERY_TEST_SHA256")?,
            "unexpected recovery qualification DLL"
        );
        // SAFETY: the local operator pins the example and the ABI below.
        let lib = Self(unsafe { libloading::Library::new(path)? });
        Ok(LIB.get_or_init(|| lib))
    }

    pub fn verify(&self, public: &[u128; 13], proof: &[u8]) -> Result<bool> {
        type Verify = unsafe extern "C" fn(&[u128; 13], &[u8; 49120]) -> bool;
        let proof = proof.try_into()?;
        // SAFETY: both arrays have the exact ABI sizes. No secrets on this path.
        unsafe {
            Ok(self.0.get::<Verify>(b"nov_recovery_verify_v1")?(
                public, proof,
            ))
        }
    }

    pub fn prove_checked(&self, public: &[u128; 13], witness: &[u8; 241]) -> Result<Vec<u8>> {
        type Prove = unsafe extern "C" fn(&[u128; 13], &[u8; 241], &mut [u8; 49120]) -> bool;
        let mut proof = vec![0; 49120];
        // SAFETY: fixed width buffers live for the call and do not alias.
        let ok = unsafe {
            self.0.get::<Prove>(b"nov_recovery_prove_v1")?(
                public,
                witness,
                proof.as_mut_slice().try_into()?,
            )
        };
        ensure!(
            ok && self.verify(public, &proof)?,
            "invalid generated recovery proof"
        );
        Ok(proof)
    }
}
