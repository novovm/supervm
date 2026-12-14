//! Host API for the qualified AOEM native cryptography runtime.
use anyhow::{ensure, Result};
use novovm_exec::{AoemExecFacade, AoemExecOpenOptions};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

pub use novovm_exec::nov_payment_proof::NovPaymentProofSession;
mod recovery;
mod voucher;
pub use novovm_exec::pq_signature::{
    AoemMldsaParameterSet, Mldsa65RecoverySession, MldsaKeyPair, MldsaRuntime,
};
pub use novovm_exec::uca_authority::UcaProofSession;
pub use recovery::UcaRecoveryPhraseV1;
pub use voucher::{EnrollmentVoucherV1, VoucherFundingTarget};

pub struct AoemCrypto {
    facade: AoemExecFacade,
}

impl AoemCrypto {
    /// Use an immutable, application-owned native-code directory and an
    /// independently supplied manifest digest. Do not use a download directory.
    pub fn open(library: &Path, sha256: [u8; 32]) -> Result<Self> {
        let library = Self::verify_library(library, sha256)?;
        Ok(Self {
            facade: AoemExecFacade::open(library, AoemExecOpenOptions::default())?,
        })
    }

    /// Check the pinned bytes without creating a second facade on warm use.
    pub fn verify_library(library: &Path, sha256: [u8; 32]) -> Result<std::path::PathBuf> {
        let library = library.canonicalize()?;
        let mut file = File::open(&library)?;
        ensure!(
            file.metadata()?.is_file(),
            "AOEM runtime must be a regular file"
        );
        let mut digest = Sha256::new();
        let mut block = [0; 16 * 1024];
        loop {
            let size = file.read(&mut block)?;
            if size == 0 {
                break;
            }
            digest.update(&block[..size]);
        }
        ensure!(
            <[u8; 32]>::from(digest.finalize()) == sha256,
            "AOEM runtime SHA-256 mismatch"
        );
        Ok(library)
    }

    /// Existing AOEM qualification checks run when acquiring the long-lived owner.
    pub fn mldsa(&self, parameters: AoemMldsaParameterSet) -> Result<MldsaRuntime> {
        Ok(self.facade.mldsa_runtime_v1(parameters)?)
    }

    pub fn open_uca_recovery(&self) -> Result<Mldsa65RecoverySession> {
        self.facade.mldsa65_recovery_session()
    }

    pub fn asset_spend_verifier(&self) -> Result<novovm_exec::uca_spend::AssetSpendVerifierV3> {
        self.facade.asset_spend_verifier_v3()
    }

    /// The UCA consumer still checks chain domain, certified state root and claim.
    pub fn open_uca_proof(&self) -> Result<UcaProofSession> {
        UcaProofSession::new(&self.facade)
    }

    /// Open verification of archived NOV payment receipts on the pinned library.
    pub fn open_nov_payment_verifier(&self) -> Result<NovPaymentProofSession> {
        NovPaymentProofSession::new(&self.facade)
    }

    /// The old library's opcode-102 capability cannot select a new payment suite.
    pub fn open_nov_payment_proof(&self) -> Result<NovPaymentProofSession> {
        let session = NovPaymentProofSession::new(&self.facade)?;
        session.require_wallet_prover()?;
        Ok(session)
    }

    /// Open the isolated k=13 wallet suite on the explicitly pinned AOEM library.
    pub fn open_offline_k13_wallet_proof(&self) -> Result<NovPaymentProofSession> {
        let session = NovPaymentProofSession::new(&self.facade)?;
        session.require_k13_prover()?;
        Ok(session)
    }
}
