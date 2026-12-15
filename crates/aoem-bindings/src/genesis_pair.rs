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

    pub fn prove_reward(&self, s: &[u8; 647], epoch: u64, w: &[u8; 256], proof: &mut [u8; 27968]) -> Result<bool> {
        type Prove = unsafe extern "C" fn(&[u8; 647], u64, &[u8; 256], &mut [u8; 27968]) -> bool;
        // SAFETY: fixed-width slices match the pinned H2 qualification ABI.
        unsafe { Ok(self.0.get::<Prove>(b"h2_pair_prove_v1")?(s, epoch, w, proof)) }
    }

    pub fn verify_reward(&self, s: &[u8; 647], epoch: u64, proof: &[u8; 27968]) -> Result<bool> {
        type Verify = unsafe extern "C" fn(&[u8; 647], u64, &[u8; 27968]) -> bool;
        // SAFETY: only immutable public input and proof cross this boundary.
        unsafe { Ok(self.0.get::<Verify>(b"h2_pair_verify_v1")?(s, epoch, proof)) }
    }
}
