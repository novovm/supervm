//! Thin shared adapter between existing protected custody, qualified AOEM and
//! the original network identity interface. No listener or service is started.
use crate::purpose_keys::{self, PurposeKeyMaterialV3, PurposeV1};
use anyhow::{ensure, Result};
use novovm_exec::{
    pq_signature::{AoemMldsaParameterSet, MldsaRuntime, MldsaVerifyInput, OwnedMldsaVerifier},
    AoemExecFacade,
};
use novovm_network::product_overlay::{
    TransportIdentity, TransportSignatureProvider, TransportVerifier,
};
#[cfg(not(windows))]
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, sync::Arc};

struct AoemTransportSigner {
    runtime: MldsaRuntime,
    verifier: OwnedMldsaVerifier,
    key: PurposeKeyMaterialV3,
}

impl TransportSignatureProvider for AoemTransportSigner {
    fn public_key(&self) -> &[u8] {
        &self.key.public_key
    }
    fn sign(&self, message: &[u8], context: &[u8]) -> Result<Vec<u8>> {
        Ok(self.runtime.sign(
            &self.key.public_key,
            &self.key.expanded_secret_key,
            message,
            context,
        )?)
    }
    fn verify(
        &self,
        public: &[u8],
        message: &[u8],
        context: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        self.verifier.verify(MldsaVerifyInput {
            public_key: public,
            message,
            context,
            signature,
        })?;
        Ok(())
    }
}

pub fn from_mldsa(runtime: MldsaRuntime, key: PurposeKeyMaterialV3) -> Result<TransportIdentity> {
    ensure!(
        runtime.parameters() == AoemMldsaParameterSet::MlDsa65,
        "transport requires ML-DSA-65"
    );
    runtime.sign(
        &key.public_key,
        &key.expanded_secret_key,
        &key.public_key,
        PurposeV1::Transport.pair_context(),
    )?;
    let verifier = runtime.verification_owner_v1()?;
    TransportIdentity::new(Arc::new(AoemTransportSigner {
        runtime,
        verifier,
        key,
    }))
}

// Stream the entire pinned artifact on every open. CNG avoids hashing a large
// library in unoptimized Rust on internal Windows desktop builds.
#[cfg(windows)]
pub(crate) fn pinned_file_digest(path: &Path, max: u64) -> Result<String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData, BCRYPT_HASH_HANDLE,
        BCRYPT_SHA256_ALG_HANDLE,
    };
    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            // SAFETY: only a successfully created, uniquely owned CNG hash.
            unsafe { BCryptDestroyHash(self.0) };
        }
    }
    let mut file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.len() <= max, "pinned file bound");
    let mut raw = std::ptr::null_mut();
    // SAFETY: the provider manages its object buffer. No key for SHA-256.
    let status = unsafe {
        BCryptCreateHash(
            BCRYPT_SHA256_ALG_HANDLE,
            &mut raw,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            0,
            0,
        )
    };
    ensure!(status >= 0 && !raw.is_null(), "CNG SHA-256 unavailable");
    let hash = Hash(raw);
    let mut bytes = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        // SAFETY: n is bounded by the live 64 KiB buffer.
        let status = unsafe { BCryptHashData(hash.0, bytes.as_ptr(), n as u32, 0) };
        ensure!(status >= 0, "CNG SHA-256 update failed");
    }
    let mut digest = [0u8; 32];
    // SAFETY: SHA-256 writes exactly 32 bytes to this exclusive buffer.
    let status = unsafe { BCryptFinishHash(hash.0, digest.as_mut_ptr(), 32, 0) };
    ensure!(status >= 0, "CNG SHA-256 finish failed");
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(all(windows, test))]
#[test]
fn pinned_digest_matches_portable_sha256() -> Result<()> {
    use sha2::{Digest, Sha256};
    let path = std::env::current_exe()?;
    assert!(pinned_file_digest(&path, 1).is_err());
    assert_eq!(
        pinned_file_digest(&path, u64::MAX)?,
        format!("{:x}", Sha256::digest(std::fs::read(path)?))
    );
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn pinned_file_digest(path: &Path, max: u64) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.len() <= max, "pinned file bound");
    let mut hash = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Standalone owners have no loaded runtime to borrow. Require an explicit
/// approved artifact and use the same facade/custody; never use a raw-key path.
fn load_runtime(library: &Path, sha256: &str) -> Result<MldsaRuntime> {
    load_qualified_runtime(library, sha256).map(|(_, runtime)| runtime)
}

pub(crate) fn load_qualified_runtime(
    library: &Path,
    sha256: &str,
) -> Result<(AoemExecFacade, MldsaRuntime)> {
    ensure!(
        sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "explicit lowercase AOEM SHA-256 required"
    );
    let library = library.canonicalize()?;
    ensure!(
        pinned_file_digest(&library, u64::MAX)? == sha256,
        "AOEM SHA-256 mismatch before load"
    );
    let facade = AoemExecFacade::open(&library, Default::default())?;
    let runtime = facade.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    ensure!(
        pinned_file_digest(&library, u64::MAX)? == sha256,
        "AOEM changed during identity qualification"
    );
    Ok((facade, runtime))
}

pub fn load_transport_identity(
    key_path: &Path,
    chain_id: u64,
    library: &Path,
    sha256: &str,
) -> Result<TransportIdentity> {
    let runtime = load_runtime(library, sha256)?;
    open_transport_identity(runtime, key_path, chain_id)
}

/// First-run custody for an ordinary device. Create only at an absent path;
/// any existing file must pass original purpose, domain and pair checks.
pub fn provision_transport_identity(
    key_path: &Path,
    chain_id: u64,
    library: &Path,
    sha256: &str,
) -> Result<TransportIdentity> {
    let runtime = load_runtime(library, sha256)?;
    match std::fs::symlink_metadata(key_path) {
        Ok(_) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let created = purpose_keys::generate_mldsa(
                key_path,
                PurposeV1::Transport,
                chain_id,
                || {
                    let key = runtime.generate_keypair()?;
                    PurposeKeyMaterialV3::new(key.public_key, key.expanded_secret_key)
                },
                |public, secret, challenge| {
                    check_transport_pair(&runtime, public, secret, challenge)
                },
            );
            if let Err(error) = created {
                // A concurrent owner may have completed creation. Accept only
                // through the original protected reader and qualification.
                return open_transport_identity(runtime, key_path, chain_id).map_err(
                    |read_error| error.context(format!("open after create: {read_error:#}")),
                );
            }
        }
        Err(error) => return Err(error.into()),
    }
    open_transport_identity(runtime, key_path, chain_id)
}

fn open_transport_identity(
    runtime: MldsaRuntime,
    key_path: &Path,
    chain_id: u64,
) -> Result<TransportIdentity> {
    let key = purpose_keys::load_mldsa(
        key_path,
        PurposeV1::Transport,
        chain_id,
        |public, secret, challenge| check_transport_pair(&runtime, public, secret, challenge),
    )?;
    from_mldsa(runtime, key)
}

fn check_transport_pair(
    runtime: &MldsaRuntime,
    public: &[u8],
    secret: &[u8],
    challenge: &[u8],
) -> Result<()> {
    runtime.sign(
        public,
        secret,
        challenge,
        PurposeV1::Transport.pair_context(),
    )?;
    Ok(())
}

/// Offline comparison only; no root material, network request or registration proof is returned.
#[cfg(feature = "iroh-transport")]
pub(crate) fn matches_uca_identity(
    key_path: &Path,
    expected: &str,
    chain_id: u64,
    library: &Path,
    sha256: &str,
) -> Result<bool> {
    let runtime = load_runtime(library, sha256)?;
    let public = purpose_keys::inspect_mldsa(
        key_path,
        PurposeV1::Identity,
        chain_id,
        |public, secret, challenge| {
            runtime.sign(
                public,
                secret,
                challenge,
                PurposeV1::Identity.pair_context(),
            )?;
            Ok(())
        },
    )?;
    let reference = novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1(
        novovm_adapter_api::UcaKeyAlgo::Mldsa65,
        &public.public_key,
    );
    let mut name = String::from("uca:");
    for byte in reference {
        use std::fmt::Write;
        write!(&mut name, "{byte:02x}")?;
    }
    Ok(name == expected)
}

#[derive(Clone)]
pub struct QualifiedTransportVerifier(OwnedMldsaVerifier);
impl QualifiedTransportVerifier {
    /// Reuse an already qualified runtime without loading another library or
    /// retaining any signing key. Trust and authorization remain with callers.
    pub fn from_runtime(runtime: &MldsaRuntime) -> Result<Self> {
        ensure!(
            runtime.parameters() == AoemMldsaParameterSet::MlDsa65,
            "transport requires ML-DSA-65"
        );
        Ok(Self(runtime.verification_owner_v1()?))
    }
}
impl TransportVerifier for QualifiedTransportVerifier {
    fn verify(
        &self,
        public: &[u8],
        message: &[u8],
        context: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        self.0.verify(MldsaVerifyInput {
            public_key: public,
            message,
            context,
            signature,
        })?;
        Ok(())
    }
}

pub fn load_transport_verifier(library: &Path, sha256: &str) -> Result<QualifiedTransportVerifier> {
    QualifiedTransportVerifier::from_runtime(&load_runtime(library, sha256)?)
}

/// Use one qualified library for both finalized-header signatures and UCA proofs.
pub fn load_qualified_facade_and_verifier(
    library: &Path,
    sha256: &str,
) -> Result<(AoemExecFacade, QualifiedTransportVerifier)> {
    let (facade, runtime) = load_qualified_runtime(library, sha256)?;
    Ok((facade, QualifiedTransportVerifier::from_runtime(&runtime)?))
}

/// A short-lived peer for authenticating a live probe without a stored key.
pub fn ephemeral_transport_identity(
    library: &Path,
    sha256: &str,
) -> Result<(TransportIdentity, QualifiedTransportVerifier)> {
    let runtime = load_runtime(library, sha256)?;
    let verifier = QualifiedTransportVerifier::from_runtime(&runtime)?;
    let key = runtime.generate_keypair()?;
    let material = PurposeKeyMaterialV3::new(key.public_key, key.expanded_secret_key)?;
    Ok((from_mldsa(runtime, material)?, verifier))
}

#[cfg(test)]
#[path = "transport_identity_fixture.rs"]
pub(crate) mod component_fixture;

#[cfg(test)]
mod tests {
    use super::component_fixture::component_identity;

    #[test]
    fn branded_component_identity_binds_context_and_shares_public_owner() {
        let identity = component_identity([11; 32]);
        let cloned = identity.clone();
        assert!(std::ptr::eq(
            identity.public_key().as_ptr(),
            cloned.public_key().as_ptr()
        ));
        let signature = identity.sign(b"message", b"purpose-a").unwrap();
        cloned
            .verify(identity.public_key(), b"message", b"purpose-a", &signature)
            .unwrap();
        assert!(cloned
            .verify(identity.public_key(), b"message", b"purpose-b", &signature)
            .is_err());
        assert!(cloned
            .verify(identity.public_key(), b"changed", b"purpose-a", &signature)
            .is_err());
    }
}
