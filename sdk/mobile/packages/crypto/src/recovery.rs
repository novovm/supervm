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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_v1_checks_twenty_four_words_and_checksum() -> Result<()> {
        let canonical = Zeroizing::new(format!("{}art", "abandon ".repeat(23)));
        let phrase = UcaRecoveryPhraseV1::parse(&canonical)?;
        assert_eq!(phrase.words().count(), 24);
        let expected = [
            0xe6, 0xc8, 0xc9, 0xe5, 0x7d, 0x7f, 0x6b, 0xba, 0xe2, 0x72, 0xfa, 0xdc, 0xd7, 0x8f,
            0xf1, 0xe2, 0x27, 0xc5, 0xc0, 0x05, 0x0a, 0x8f, 0xc0, 0x0f, 0xd3, 0x3e, 0x5c, 0xfe,
            0xab, 0x4d, 0x0c, 0xa7,
        ];
        let recovered = phrase.derive_mldsa65_seed()?;
        assert_eq!(&recovered[..], &expected[..]);
        assert!(UcaRecoveryPhraseV1::parse(&canonical.replace("art", "abandon")).is_err());
        assert!(UcaRecoveryPhraseV1::parse(&canonical[8..]).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires a pinned AOEM runtime with the production recovery semantic"]
    fn founder_mnemonic_restores_same_public_key_and_signs() -> Result<()> {
        use crate::AoemCrypto;

        let (library, digest) = pinned_runtime()?;
        let phrase = UcaRecoveryPhraseV1::generate()?;
        let mut words = Zeroizing::new(String::with_capacity(24 * 9));
        for word in phrase.words() {
            if !words.is_empty() {
                words.push(' ');
            }
            words.push_str(word);
        }
        let enrolled_public_key = {
            let runtime = AoemCrypto::open(&library, digest)?;
            runtime
                .open_uca_recovery()?
                .public_key(&*phrase.derive_mldsa65_seed()?)?
        };
        drop(phrase);
        let runtime = AoemCrypto::open(&library, digest)?;
        let restored = UcaRecoveryPhraseV1::parse(&words)?;
        let recovered_seed = restored.derive_mldsa65_seed()?;
        let mut session = runtime.open_uca_recovery()?;
        assert_eq!(session.public_key(&recovered_seed)?, enrolled_public_key);
        session.sign(
            &recovered_seed,
            &enrolled_public_key,
            b"NOVOVM economic genesis recovery qualification",
            b"NOVOVM/identity-and-asset/genesis-init/v3",
        )?;
        println!("Fresh mnemonic restored the same founder-purpose ML-DSA-65 public key in a fresh AOEM session");
        Ok(())
    }

    #[test]
    #[ignore = "requires a pinned AOEM runtime with the production recovery semantic"]
    fn scanned_voucher_retains_funding_account_and_signs_only_one_fee() -> Result<()> {
        use crate::{AoemCrypto, AoemMldsaParameterSet, EnrollmentVoucherV1};
        use novovm_protocol::native_economics::{
            EnrollmentAccountIntent, EnrollmentSponsorKind, ENROLLMENT_SPONSOR_CONTEXT,
        };

        let (library, digest) = pinned_runtime()?;
        let genesis = [3; 32];
        let runtime = AoemCrypto::open(&library, digest)?;
        let original = EnrollmentVoucherV1::generate(17, genesis)?;
        let funding = original.funding_target(&runtime)?;
        let code = original.qr_payload()?;
        drop(original);
        assert!(EnrollmentVoucherV1::from_scanned_code(&code, 18, genesis).is_err());
        let scanned = EnrollmentVoucherV1::from_scanned_code(&code, 17, genesis)?;
        assert_eq!(scanned.funding_target(&runtime)?.account, funding.account);
        let mut enrollment = EnrollmentAccountIntent {
            founder_asset_account: None,
            chain_id: 17,
            genesis,
            enrollment_intent_digest: [4; 32],
            receiving_key_ref: [5; 32],
        };
        let fee = scanned.sign_fee(&runtime, &enrollment)?;
        assert_eq!(fee.intent.kind, EnrollmentSponsorKind::Voucher);
        assert_eq!(fee.intent.payer, funding.account);
        assert_eq!(fee.intent.nonce, 0);
        let verifier = runtime.mldsa(AoemMldsaParameterSet::MlDsa65)?;
        verifier.verify(
            &fee.public_key,
            &fee.intent.signing_bytes(&enrollment)?,
            ENROLLMENT_SPONSOR_CONTEXT,
            &fee.signature,
        )?;
        enrollment.enrollment_intent_digest = [6; 32];
        assert!(verifier
            .verify(
                &fee.public_key,
                &fee.intent.signing_bytes(&enrollment)?,
                ENROLLMENT_SPONSOR_CONTEXT,
                &fee.signature,
            )
            .is_err());
        println!("Scanned voucher retained the same funding account and rejected reuse of its signature for another enrollment");
        Ok(())
    }

    fn pinned_runtime() -> Result<(std::path::PathBuf, [u8; 32])> {
        let path = std::env::var_os("NOVOVM_AOEM_RECOVERY_LIBRARY")
            .context("AOEM recovery library path")?;
        let expected =
            std::env::var("NOVOVM_AOEM_RECOVERY_SHA256").context("AOEM recovery library digest")?;
        ensure!(
            expected.len() == 64 && expected.is_ascii(),
            "invalid AOEM digest length"
        );
        let mut digest = [0_u8; 32];
        for (i, byte) in digest.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&expected[i * 2..i * 2 + 2], 16)?;
        }
        Ok((std::path::PathBuf::from(path), digest))
    }

    #[test]
    fn generated_phrase_restores_the_same_seed() -> Result<()> {
        let generated = UcaRecoveryPhraseV1::generate()?;
        let mut words = Zeroizing::new(String::with_capacity(24 * 9));
        for word in generated.words() {
            if !words.is_empty() {
                words.push(' ');
            }
            words.push_str(word);
        }
        let restored = UcaRecoveryPhraseV1::parse(&words)?;
        assert!(*generated.derive_mldsa65_seed()? == *restored.derive_mldsa65_seed()?);
        Ok(())
    }
}
