//! Windows owner custody. Only accepts an already reviewed B2 payment.
use super::*;
use crate::enrollment_reward::installed::{BusinessActivationConfig, InstalledEnrollment};
use crate::enrollment_reward::{check_private_path, read_protected_packet, store_windows};
use novovm_node::native_pipeline::consensus::business_activation::GenesisB2;
use novovm_protocol::{private_nov_b2 as b2, uca_spend::spend_key_ref_v1};
use novovm_relay::purpose_keys::{load_mldsa, PurposeKeyMaterialV3, PurposeV1};
use rand::{rngs::OsRng, TryRngCore};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

type Public = [u8; MLDSA65_PUBLIC_KEY_BYTES];
type Signature = [u8; MLDSA65_SIGNATURE_BYTES];

/// The enrollment packet always supplies the owner's signed viewing credential.
/// Only an explicit reward selection may spend its first output.
pub enum SpendSource<'a> {
    Reward { packet_sha256: [u8; 32] },
    Received(funding::ReviewedIncome<'a>),
}

/// The host retains the exact source and asks the owner for each approval.
/// Neither operation opens a transport or submits a transaction.
pub struct EnrolledPayment<'a> {
    pub wallet: &'a InstalledEnrollment<'a>,
    pub genesis: &'a GenesisB2,
    pub certificate: &'a BusinessActivationConfig,
    pub source: SpendSource<'a>,
    pub recipient: &'a crate::SignedNovViewingKey<'a>,
    pub number: &'a str,
    pub amount: u128,
    pub max_fee: u128,
    pub nonce: u64,
}

impl EnrolledPayment<'_> {
    fn review<T>(
        &self,
        state: &mut InstalledNovRecipientState,
        finish: impl FnOnce(
            &mut InstalledNovRecipientState,
            &MldsaRuntime,
            PreparedOfflinePayment<'_>,
        ) -> Result<T>,
    ) -> Result<T> {
        use crate::SignedNovViewingKey;
        use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
        let owner = self.wallet;
        let rules = state.verified_path8_rules(self.genesis, self.certificate)?;
        let profile: (_, &dyn PaymentAuthority) = (&rules, self.certificate);
        ensure!(owner.identity_status()?.1, "missing identity delivery");
        let raw = owner.delivered_packet()?;
        let packet = packet::decode(&raw)?;
        ensure!(
            packet.request == owner.reviewed_request,
            "different enrollment"
        );
        let signed = SignedEconomicEnrollmentV1::decode(packet.request)?;
        let (first, binding) = signed.check_shape()?;
        let mut directory = InstalledUcaAuthority::open(owner.profile, owner.profile_sha256)?;
        let (identity, _) = directory
            .finalized_enrollment_identity(packet.request)?
            .context("unconfirmed enrollment")?;
        ensure!(
            identity.origin == packet.context.position
                && identity.device_scope == first.intent.device_scope
                && directory.permits_uca_peer(&identity.number, &first.device_public_key)?,
            "enrollment or active device mismatch"
        );
        let account = binding.receiving_account()?;
        let at = state.read_account(&account)?;
        let runtime = state.viewing_credential_runtime()?;
        let local = funding::ExistingAccountView {
            chain_id: binding.chain_id,
            genesis: &binding.genesis,
            height: at.height,
            state_root: &at.state_root,
            account: &account,
            viewing: owner.view,
            credential: SignedNovViewingKey {
                claim: &packet.claims[0],
                controller_public_key: &signed.receiving_public_key,
                signature: packet.signatures[0],
            },
        };
        let input = match &self.source {
            SpendSource::Reward { packet_sha256 } => {
                ensure!(
                    <[u8; 32]>::from(Sha256::digest(&*raw)) == *packet_sha256,
                    "reward packet mismatch"
                );
                funding::recover_enrollment_reward_at(
                    state,
                    &runtime,
                    &local,
                    &raw,
                    packet.context.prior_count,
                )?
            }
            SpendSource::Received(income) => {
                // Authenticate the original credential, but do not require an unspent reward.
                state.read_local_enrollment_reward(&at, &raw)?;
                income.recover(state, &runtime, &local, profile)?
            }
        };
        let treasury = SignedNovViewingKey {
            claim: &packet.claims[1],
            controller_public_key: packet.controller,
            signature: packet.signatures[1],
        };
        B2Transfer {
            input: &input,
            viewing: owner.view,
            payer: &local.credential,
            recipient: self.recipient,
            treasury: &treasury,
            number: self.number,
            amount: self.amount,
            max_fee: self.max_fee,
            nonce: self.nonce,
            economic_pin: packet.economic_pin,
        }
        .review(&directory, state, &runtime, profile, |state, prepared| {
            finish(state, &runtime, prepared)
        })
    }

    pub fn delegate(
        &self,
        state: &mut InstalledNovRecipientState,
        approve: impl FnOnce(&AssetSpendIntentV3, &[u8; 32], u128) -> Result<()>,
    ) -> Result<b2::NoteGrant> {
        self.review(state, |state, runtime, prepared| {
            delegate_reviewed_note(self.wallet.directory, state, runtime, prepared, approve)
        })
    }

    pub fn export(
        &self,
        state: &mut InstalledNovRecipientState,
        sessions: PrivatePaymentProofSessions<'_>,
        approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
    ) -> Result<Vec<u8>> {
        sessions.prover.require_b2_prover()?;
        self.review(state, |state, runtime, prepared| {
            export_reviewed_payment(
                self.wallet.directory,
                state,
                sessions,
                runtime,
                prepared,
                approve,
            )
        })
    }
}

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
    // Keep the exact wire body next to the one-time reservation. A restart
    // must recover that packet instead of producing a new randomized proof.
    let retained = keys.slot.with_extension("payment");
    check_private_path(&retained)?;
    ensure!(!retained.try_exists()?, "B2 payment already retained");
    let raw = export_with_delegation(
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
    )?;
    let saved = store_windows(&retained, &raw)?;
    ensure!(saved.as_slice() == raw, "retained B2 payment conflict");
    Ok(raw)
}
