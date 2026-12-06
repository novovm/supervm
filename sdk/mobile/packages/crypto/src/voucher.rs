//! A tender for one prepaid identity fee. The QR is a bearer secret.
use crate::AoemCrypto;
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    native_economics::{
        EnrollmentAccountIntent, EnrollmentSponsorIntent, SignedEnrollmentSponsorV1,
        ENROLLMENT_SPONSOR_CONTEXT, UCA_FEE_ATOMS,
    },
    native_query::AccountId,
    uca_spend::{spend_key_ref_v1, AssetAccountCreationV2, AssetSpendIntentV3, NATIVE_NOV_ASSET},
};
use std::fmt::Write;
use zeroize::Zeroizing;

const PREFIX: &str = "novovm:uca-fee:v1:";

/// Keep QR handling inside the protected storage or scanner owner. No
/// Debug, serde or implicit string conversion can expose the bearer key.
pub struct EnrollmentVoucherV1 {
    chain_id: u64,
    genesis: [u8; 32],
    seed: Zeroizing<[u8; 32]>,
}

pub struct VoucherFundingTarget {
    pub account: AccountId,
    pub public_key: Vec<u8>,
    pub creation: AssetAccountCreationV2,
}

impl VoucherFundingTarget {
    /// Attach the voucher's creation descriptor to the seller's ordinary
    /// signed NOV transfer. The caller retains control of the paying account,
    /// its nonce and fee approval. The payload can be submitted unchanged.
    pub fn prepare_funding(&self, mut intent: AssetSpendIntentV3) -> Result<AssetSpendIntentV3> {
        let expected = EnrollmentSponsorIntent::for_voucher(
            intent.chain_id,
            &intent.genesis,
            spend_key_ref_v1(&self.public_key)?,
        )?;
        ensure!(
            self.creation
                == EnrollmentSponsorIntent::voucher_account_creation(expected.payer_key_ref)
                && self.account == expected.payer
                && intent.recipient.as_slice() == self.account.as_bytes()
                && intent.asset == NATIVE_NOV_ASSET
                && intent.amount == UCA_FEE_ATOMS
                && intent.payer.as_slice() != self.account.as_bytes()
                && intent.authority_update.is_none()
                && intent
                    .recipient_creation
                    .as_ref()
                    .is_none_or(|existing| existing == &self.creation),
            "voucher funding requires an exact one-NOV transfer to its dedicated account"
        );
        intent.recipient_creation = Some(self.creation.clone());
        intent.validate()?;
        Ok(intent)
    }
}

impl EnrollmentVoucherV1 {
    pub fn generate(chain_id: u64, genesis: [u8; 32]) -> Result<Self> {
        ensure!(
            chain_id != 0 && genesis != [0; 32],
            "invalid voucher chain domain"
        );
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::getrandom(seed.as_mut())
            .map_err(|_| anyhow::anyhow!("voucher randomness unavailable"))?;
        Ok(Self {
            chain_id,
            genesis,
            seed,
        })
    }

    pub fn from_scanned_code(code: &str, chain_id: u64, genesis: [u8; 32]) -> Result<Self> {
        ensure!(
            chain_id != 0 && genesis != [0; 32],
            "invalid voucher chain domain"
        );
        ensure!(
            code.len() <= PREFIX.len() + 20 + 1 + 64 + 1 + 64 && code.is_ascii(),
            "invalid voucher code"
        );
        let mut fields = code
            .strip_prefix(PREFIX)
            .context("unsupported NOVOVM voucher")?
            .split(':');
        let domain = fields.next().context("missing voucher chain")?;
        let expected_chain = chain_id.to_string();
        ensure!(
            domain == expected_chain,
            "voucher belongs to a different chain"
        );
        let encoded_genesis = fields.next().context("missing voucher genesis")?;
        ensure!(
            decode_hex(encoded_genesis)? == genesis,
            "voucher belongs to a different genesis"
        );
        let encoded_seed = fields.next().context("missing voucher credential")?;
        ensure!(fields.next().is_none(), "invalid voucher trailing field");
        let mut seed = Zeroizing::new([0; 32]);
        decode_hex_into(encoded_seed, &mut seed)?;
        ensure!(*seed != [0; 32], "invalid empty voucher credential");
        Ok(Self {
            chain_id,
            genesis,
            seed,
        })
    }

    pub fn qr_payload(&self) -> Result<Zeroizing<String>> {
        let mut result = Zeroizing::new(String::with_capacity(PREFIX.len() + 150));
        write!(&mut *result, "{PREFIX}{}:", self.chain_id)?;
        for byte in self.genesis {
            write!(&mut *result, "{byte:02x}")?;
        }
        result.push(':');
        for byte in self.seed.iter() {
            write!(&mut *result, "{byte:02x}")?;
        }
        Ok(result)
    }

    /// Fund exactly one NOV through canonical account creation and wait for its
    /// finality before releasing the QR to the buyer.
    pub fn funding_target(&self, crypto: &AoemCrypto) -> Result<VoucherFundingTarget> {
        let key = crypto.open_uca_recovery()?.public_key(&self.seed)?;
        self.target_for_key(&key)
    }

    fn target_for_key(&self, public_key: &[u8]) -> Result<VoucherFundingTarget> {
        let key_ref = spend_key_ref_v1(public_key)?;
        let creation = EnrollmentSponsorIntent::voucher_account_creation(key_ref);
        let account =
            EnrollmentSponsorIntent::for_voucher(self.chain_id, &self.genesis, key_ref)?.payer;
        Ok(VoucherFundingTarget {
            account,
            public_key: public_key.to_vec(),
            creation,
        })
    }

    /// Prepare a payment authorization bound to this receiving account and
    /// enrollment. The native executor checks funding, authority and nonce.
    pub fn sign_fee(
        &self,
        crypto: &AoemCrypto,
        enrollment: &EnrollmentAccountIntent,
    ) -> Result<SignedEnrollmentSponsorV1> {
        ensure!(
            enrollment.chain_id == self.chain_id && enrollment.genesis == self.genesis,
            "voucher does not belong to this enrollment chain"
        );
        let mut session = crypto.open_uca_recovery()?;
        let public_key = session.public_key(&self.seed)?;
        let intent = EnrollmentSponsorIntent::for_voucher(
            self.chain_id,
            &self.genesis,
            spend_key_ref_v1(&public_key)?,
        )?;
        let signature = session.sign(
            &self.seed,
            &public_key,
            &intent.signing_bytes(enrollment)?,
            ENROLLMENT_SPONSOR_CONTEXT,
        )?;
        Ok(SignedEnrollmentSponsorV1 {
            intent,
            public_key,
            signature,
        })
    }
}

fn decode_hex(value: &str) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    decode_hex_into(value, &mut out)?;
    Ok(out)
}

fn decode_hex_into(value: &str, out: &mut [u8; 32]) -> Result<()> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "invalid voucher code encoding"
    );
    for (index, byte) in out.iter_mut().enumerate() {
        // Validated ASCII and hex above. Never attach parser input to errors.
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)?;
    }
    Ok(())
}
