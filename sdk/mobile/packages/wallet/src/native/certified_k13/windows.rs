//! Windows owner custody. Only accepts an already reviewed B2 payment.
use super::*;
use crate::enrollment_reward::{check_private_path, read_protected_packet, store_windows};
use novovm_protocol::{private_nov_b2 as b2, uca_spend::spend_key_ref_v1};
use novovm_relay::purpose_keys::{load_mldsa, PurposeKeyMaterialV3, PurposeV1};
use rand::{rngs::OsRng, TryRngCore};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

type Public = [u8; MLDSA65_PUBLIC_KEY_BYTES];
type Signature = [u8; MLDSA65_SIGNATURE_BYTES];

struct Keys {
    controller: PurposeKeyMaterialV3,
    public: Public,
    salt: Zeroizing<[u8; 32]>,
    secret: Zeroizing<Vec<u8>>,
    slot: PathBuf,
}

impl Keys {
    fn open(
        dir: &Path,
        runtime: &MldsaRuntime,
        payment: &PreparedOfflinePayment<'_>,
        create: bool,
    ) -> Result<Self> {
        let intent = payment.intent;
        ensure!(
            payment.profile.0.requires_b2_grant()
                && runtime.parameters()
                    == novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65,
            "expected certified B2 and ML-DSA-65"
        );
        let [spent] = payment.witness.payment.consumed else {
            anyhow::bail!("expected one input")
        };
        let controller_path = dir.join("enrollment.receiving");
        check_private_path(&controller_path)?;
        let purpose = PurposeV1::AssetManagement;
        let controller = load_mldsa(&controller_path, purpose, intent.chain_id, |p, s, m| {
            let sig = runtime.sign(p, s, m, purpose.pair_context())?;
            runtime.verify(p, m, purpose.pair_context(), &sig)?;
            Ok(())
        })?;
        let pk: &Public = controller.public_key.as_slice().try_into()?;
        ensure!(
            spend_key_ref_v1(pk)? == intent.spend_key_ref,
            "wrong enrollment controller"
        );
        let id = Sha256::new()
            .chain_update(b"NOV/wallet/local/B2/1")
            .chain_update(intent.chain_id.to_be_bytes())
            .chain_update(intent.genesis)
            .chain_update(&intent.payer)
            .chain_update(intent.authorization_epoch.to_be_bytes())
            .chain_update(intent.spend_key_ref)
            .chain_update(spent.output.note_commitment)
            .finalize();
        let slot = dir.join(format!("b2-{id:x}.sealed"));
        check_private_path(&slot)?;
        let raw = if create && !slot.try_exists()? {
            ensure!(
                !slot.with_extension("statement").try_exists()?,
                "missing previous B2 spending key"
            );
            let pair = runtime.generate_keypair()?;
            let mut bytes = Zeroizing::new(Vec::with_capacity(
                64 + pair.public_key.len() + pair.expanded_secret_key.len(),
            ));
            bytes.extend_from_slice(&id);
            bytes.resize(64, 0);
            OsRng.try_fill_bytes(&mut bytes[32..64])?;
            bytes.extend_from_slice(&pair.public_key);
            bytes.extend_from_slice(&pair.expanded_secret_key);
            let saved = store_windows(&slot, &bytes)?;
            ensure!(*saved == *bytes, "concurrent B2 delegation");
            saved
        } else {
            read_protected_packet(&slot)?
        };
        let end = 64 + MLDSA65_PUBLIC_KEY_BYTES;
        ensure!(
            raw.len() == end + novovm_relay::purpose_keys::VALIDATOR_SECRET_BYTES
                && raw[..32] == id[..],
            "wrong B2 note or authority"
        );
        let public: Public = raw[64..end].try_into()?;
        ensure!(public != *pk, "controller cannot delegate to itself");
        Ok(Self {
            controller,
            public,
            salt: Zeroizing::new(raw[32..64].try_into()?),
            secret: Zeroizing::new(raw[end..].to_vec()),
            slot,
        })
    }

    fn controller(&self) -> Result<&Public> {
        Ok(self.controller.public_key.as_slice().try_into()?)
    }

    fn authorize(
        &self,
        runtime: &MldsaRuntime,
        p: &Public,
        context: &[u8],
        message: &[u8],
    ) -> Result<Signature> {
        ensure!(self.controller()? == p, "controller changed");
        sign(
            runtime,
            p,
            &self.controller.expanded_secret_key,
            context,
            message,
        )
    }
}

fn sign(
    runtime: &MldsaRuntime,
    p: &Public,
    secret: &[u8],
    context: &[u8],
    message: &[u8],
) -> Result<Signature> {
    let bytes = Zeroizing::new(runtime.sign(p, secret, message, context)?);
    Ok(bytes.as_slice().try_into()?)
}

/// The owner must approve the full note delegation separately from the later spend.
/// No signing bytes or private material are accepted from the host.
pub fn delegate_reviewed_note(
    dir: &Path,
    resolver: &mut InstalledNovRecipientState,
    runtime: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    approve: impl FnOnce(&AssetSpendIntentV3, &[u8; 32], u128) -> Result<()>,
) -> Result<b2::NoteGrant> {
    let [note] = prepared.witness.payment.consumed else {
        anyhow::bail!("expected one input")
    };
    resolver.verify_private_spend_profile(
        &prepared.public,
        prepared.profile.0,
        prepared.profile.1,
    )?;
    approve(
        prepared.intent,
        &note.output.note_commitment,
        note.opening.amount,
    )?;
    let keys = Keys::open(dir, runtime, &prepared, true)?;
    sign_note_grant(
        resolver,
        runtime,
        prepared,
        keys.controller()?,
        &keys.public,
        &keys.salt,
        |p, c, m| keys.authorize(runtime, p, c, m),
    )
}

/// Rebuild the review on the finalized grant parent. Never provision a replacement
/// key during spending. Reserve the exact statement before releasing a signature.
pub fn export_reviewed_payment(
    dir: &Path,
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    runtime: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
) -> Result<Vec<u8>> {
    resolver.verify_private_spend_profile(
        &prepared.public,
        prepared.profile.0,
        prepared.profile.1,
    )?;
    approve(prepared.intent, &prepared.public)?;
    let keys = Keys::open(dir, runtime, &prepared, false)?;
    export_with_delegation(
        resolver,
        sessions,
        runtime,
        prepared,
        keys.controller()?,
        &keys.public,
        |p, c, m| keys.authorize(runtime, p, c, m),
        |p, c, m| {
            ensure!(
                p == &keys.public && c == b2::SPEND_CONTEXT,
                "unexpected B2 signing purpose"
            );
            let record = keys.slot.with_extension("statement");
            let saved = store_windows(&record, m)?;
            ensure!(
                saved.as_slice() == m,
                "one-time key reserved by another payment"
            );
            sign(runtime, p, &keys.secret, c, m)
        },
        Some(&keys.salt),
    )
}
