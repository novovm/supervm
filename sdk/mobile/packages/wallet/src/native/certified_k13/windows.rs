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
        // Resolve again after delegation. The new grant may have changed the
        // public tree capacity, while the note and delegated key stay identical.
        let rules = state.verified_b2_rules(self.genesis, self.certificate)?;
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

    /// Call only after checking the selected proposer's authenticated route.
    /// Once reserved, any uncertain delivery must be reconciled read-only.
    /// The caller must never re-sign or retry by opening a new transport.
    pub fn reserve_grant_delivery(
        &self,
        state: &mut InstalledNovRecipientState,
        reviewed_sha256: [u8; 32],
    ) -> Result<b2::NoteGrant> {
        self.review(state, |state, runtime, prepared| {
            let keys = Keys::open(self.wallet.directory, runtime, &prepared, false)?;
            let grant = keys.unsent_grant(state, runtime, &prepared)?;
            let intent = prepared.intent;
            let raw = grant
                .encode(intent.chain_id, &intent.genesis)
                .map_err(anyhow::Error::msg)?;
            ensure!(
                <[u8; 32]>::from(Sha256::digest(&raw)) == reviewed_sha256,
                "different reviewed B2 grant"
            );
            reserve_once(
                &keys.slot.with_extension("grant-delivery"),
                &reviewed_sha256,
            )?;
            Ok(grant)
        })
    }

    pub fn export(
        &self,
        state: &mut InstalledNovRecipientState,
        sessions: PrivatePaymentProofSessions<'_>,
        approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
    ) -> Result<Vec<u8>> {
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
    created: bool,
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
        let created = create && !slot.try_exists()?;
        let raw = if created {
            for ext in ["grant", "grant-delivery", "statement", "payment"] {
                let path = slot.with_extension(ext);
                check_private_path(&path)?;
                ensure!(!path.try_exists()?, "missing previous B2 spending key");
            }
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
            created,
        })
    }

    fn retained_grant(
        &self,
        runtime: &MldsaRuntime,
        prepared: &PreparedOfflinePayment<'_>,
        same_review: bool,
    ) -> Result<b2::NoteGrant> {
        let record = read_protected_packet(&self.slot.with_extension("grant"))?;
        ensure!(
            record.len() == b2::NoteGrant::WIRE_BYTES + 32,
            "invalid protected B2 grant"
        );
        let (raw, review) = record.split_at(b2::NoteGrant::WIRE_BYTES);
        if same_review {
            ensure!(review == grant_review(prepared)?, "B2 grant review changed");
        }
        let intent = prepared.intent;
        let grant = b2::NoteGrant::decode(raw, intent.chain_id, &intent.genesis)
            .map_err(anyhow::Error::msg)?;
        let [note] = prepared.witness.payment.consumed else {
            anyhow::bail!("expected one input")
        };
        let key = b2::grant_key(
            intent,
            &note.output.note_commitment,
            &spend_key_ref_v1(&self.public)?,
            &self.salt,
        )
        .map_err(anyhow::Error::msg)?;
        ensure!(
            grant.payer.as_slice() == intent.payer.as_slice()
                && grant.epoch == intent.authorization_epoch
                && grant.controller == *self.controller()?
                && grant.key() == key,
            "protected B2 grant belongs to another owner or note"
        );
        runtime.verify(
            &grant.controller,
            &b2::grant_value(intent, &key),
            b2::APPROVAL_CONTEXT,
            &grant.signature,
        )?;
        Ok(grant)
    }

    fn unsent_grant(
        &self,
        resolver: &mut InstalledNovRecipientState,
        runtime: &MldsaRuntime,
        prepared: &PreparedOfflinePayment<'_>,
    ) -> Result<b2::NoteGrant> {
        for ext in ["grant-delivery", "statement", "payment"] {
            let path = self.slot.with_extension(ext);
            check_private_path(&path)?;
            ensure!(!path.try_exists()?, "B2 grant already reserved or spent");
        }
        let grant = self.retained_grant(runtime, prepared, true)?;
        resolver.require_new_b2_grant(
            &prepared.public,
            prepared.intent,
            &prepared.witness.payment.consumed[0].output.note_commitment,
            &spend_key_ref_v1(&self.public)?,
            &self.salt,
            prepared.profile,
        )?;
        Ok(grant)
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

// The grant itself authorizes a note, not an amount. Bind its local handoff
// to the original review, excluding the randomized future payment outputs.
fn grant_review(prepared: &PreparedOfflinePayment<'_>) -> Result<[u8; 32]> {
    Ok(Sha256::new()
        .chain_update(prepared.public.anchor_block_hash)
        .chain_update(prepared.public.anchor_state_root)
        .chain_update(prepared.public.effect_contract)
        .chain_update(prepared.intent.signing_bytes()?)
        .finalize()
        .into())
}

/// Unlike idempotent packet storage, even an identical prior reservation
/// forbids a second handoff. Publish a synced file without replacing a peer.
fn reserve_once(path: &Path, message: &[u8]) -> Result<()> {
    use std::io::Write;
    check_private_path(path)?;
    let sealed = novovm_exec::windows_custody::protect(message)?;
    let mut stage = tempfile::Builder::new()
        .prefix(".b2-")
        .tempfile_in(path.parent().context("missing B2 wallet directory")?)?;
    stage.write_all(&sealed)?;
    stage.as_file().sync_all()?;
    stage.persist_noclobber(path).map_err(|err| err.error)?;
    ensure!(
        read_protected_packet(path)?.as_slice() == message,
        "B2 reservation mismatch"
    );
    Ok(())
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
    if !keys.created {
        // A previous process could have stopped between signing and sealing.
        // Never sign again when its exact original is missing or unverifiable.
        return keys.unsent_grant(resolver, runtime, &prepared);
    }
    let review = grant_review(&prepared)?;
    let intent = prepared.intent;
    let grant = sign_note_grant(
        resolver,
        runtime,
        prepared,
        keys.controller()?,
        &keys.public,
        &keys.salt,
        |p, c, m| keys.authorize(runtime, p, c, m),
    )?;
    let mut record = Zeroizing::new(
        grant
            .encode(intent.chain_id, &intent.genesis)
            .map_err(anyhow::Error::msg)?,
    );
    record.extend_from_slice(&review);
    let saved = store_windows(&keys.slot.with_extension("grant"), &record)?;
    ensure!(
        saved.as_slice() == record.as_slice(),
        "retained B2 grant conflict"
    );
    Ok(grant)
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
    let depth = b2_wallet_capacity(prepared.profile.0)?;
    sessions.prover.require_b2_prover_for_depth(depth)?;
    sessions.verifier.require_b2_depth(depth)?;
    resolver.verify_private_spend_profile(
        &prepared.public,
        prepared.profile.0,
        prepared.profile.1,
    )?;
    approve(prepared.intent, &prepared.public)?;
    let keys = Keys::open(dir, runtime, &prepared, false)?;
    // Spending requires a new certified parent. Recheck the same key and
    // issuer here, then require its authenticated grant path before signing.
    keys.retained_grant(runtime, &prepared, false)?;
    // Keep the exact wire body next to the one-time reservation. A restart
    // must recover that packet instead of producing a new randomized proof.
    let retained = keys.slot.with_extension("payment");
    check_private_path(&retained)?;
    ensure!(!retained.try_exists()?, "B2 payment already retained");
    let statement = keys.slot.with_extension("statement");
    check_private_path(&statement)?;
    ensure!(!statement.try_exists()?, "B2 one-time key already reserved");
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
            reserve_once(&statement, m)?;
            sign(runtime, p, &keys.secret, c, m)
        },
        Some(&keys.salt),
    )?;
    let saved = store_windows(&retained, &raw)?;
    ensure!(saved.as_slice() == raw, "retained B2 payment conflict");
    Ok(raw)
}
