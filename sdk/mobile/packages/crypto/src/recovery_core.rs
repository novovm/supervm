//! Mobile and desktop use the same versioned UCA recovery phrase and seed.
use anyhow::{ensure, Context, Result};
use bip39::{Language, Mnemonic};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const UCA_SEED_DOMAIN: &[u8] = b"NOVOVM/UCA/root-ML-DSA-65/recovery/v1\0";

/// A local secret with no Debug or serialization interface. The mnemonic
/// clears its word indices when dropped. Use only from the host's custody UI.
pub struct UcaRecoveryPhraseV1(Mnemonic);

impl UcaRecoveryPhraseV1 {
    pub fn generate() -> Result<Self> {
        let mut entropy = Zeroizing::new([0_u8; 32]);
        getrandom::getrandom(entropy.as_mut())
            .map_err(|_| anyhow::anyhow!("UCA recovery randomness unavailable"))?;
        Mnemonic::from_entropy_in(Language::English, entropy.as_ref())
            .map(Self)
            .map_err(|_| anyhow::anyhow!("UCA recovery phrase generation failed"))
    }

    /// Releases errors without echoing the input or any word.
    pub fn parse(phrase: &str) -> Result<Self> {
        ensure!(
            phrase.is_ascii(),
            "UCA recovery V1 uses the English word list"
        );
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, phrase)
            .map_err(|_| anyhow::anyhow!("Invalid UCA recovery words or checksum"))?;
        ensure!(
            mnemonic.word_count() == 24,
            "UCA recovery requires 24 words"
        );
        Ok(Self(mnemonic))
    }

    pub fn words(&self) -> impl Iterator<Item = &str> + '_ {
        self.0.words().map(|word| word as &str)
    }

    /// Derives the UCA root seed from the checked 256-bit mnemonic entropy.
    /// This domain is independent of wallet and device key material.
    pub fn derive_mldsa65_seed(&self) -> Result<Zeroizing<[u8; 32]>> {
        let (entropy, len) = self.0.to_entropy_array();
        let entropy = Zeroizing::new(entropy);
        let entropy = entropy
            .get(..32)
            .filter(|_| len == 32)
            .context("Invalid UCA recovery entropy")?;
        let mut digest = Sha256::new();
        digest.update(UCA_SEED_DOMAIN);
        digest.update(entropy);
        Ok(Zeroizing::new(digest.finalize().into()))
    }
}
