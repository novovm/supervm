//! Windows owner custody. Only accepts an already reviewed B2 payment.
use super::*;
use crate::enrollment_reward::installed::{BusinessActivationConfig, InstalledEnrollment};
use crate::enrollment_reward::{check_private_path, read_protected_packet, store_windows};
use novovm_node::native_pipeline::consensus::business_activation::GenesisB2;
use novovm_protocol::{private_nov_b2 as b2, uca_spend::spend_key_ref_v1};
use novovm_relay::purpose_keys::{load_mldsa, PurposeKeyMaterialV3, PurposeV1};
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

/// For the same protected Windows user only. Never publish the local path.
pub struct RetainedPayment {
    pub path: PathBuf,
    pub parent: ReviewedParent,
    pub packet_sha256: [u8; 32],
    pub receipt: [u8; 32],
}

/// The host retains the exact source and asks the owner once per payment.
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

/// Validated ciphertext and a single-use handoff. Complete all local proof
/// work before opening a short-lived authenticated session to the proposer.
pub struct ReviewedDelivery {
    parent: ReviewedParent,
    marker: PathBuf,
    binding: [u8; 32],
    body: Zeroizing<Vec<u8>>,
}

impl ReviewedDelivery {
    pub fn reserve(
        self,
        state: &mut InstalledNovRecipientState,
        parent: &ReviewedParent,
    ) -> Result<Vec<u8>> {
        ensure!(
            self.parent == *parent && state.b2_parent_capacity()?.0 == *parent,
            "B2 delivery parent changed"
        );
        reserve_once(&self.marker, &self.binding)?;
        let mut raw = self.body;
        Ok(std::mem::take(&mut *raw))
    }
}

impl EnrolledPayment<'_> {
    fn review<T>(
        &self,
        state: &mut InstalledNovRecipientState,
        verifier: &mut NovPaymentProofSession,
        finish: impl FnOnce(
            &mut InstalledNovRecipientState,
            &MldsaRuntime,
            &mut NovPaymentProofSession,
            &str,
            PreparedOfflinePayment<'_>,
        ) -> Result<T>,
    ) -> Result<T> {
        use crate::SignedNovViewingKey;
        use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
        let owner = self.wallet;
        // Resolve the certified tier before constructing either signature.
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
        ensure!(
            account != self.recipient.claim.account,
            "same sender and recipient"
        );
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
                income.recover_in_session(state, &runtime, &local, profile, Some(verifier))?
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
            finish(state, &runtime, verifier, &identity.number, prepared)
        })
    }

    pub fn export(
        &self,
        state: &mut InstalledNovRecipientState,
        sessions: PrivatePaymentProofSessions<'_>,
        approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
    ) -> Result<Vec<u8>> {
        let (mut ready, _) =
            self.export_and_retain(state, sessions, |_, intent, public| approve(intent, public))?;
        Ok(std::mem::take(&mut *ready.body))
    }

    /// Export exactly once, returning only the local reference and identifiers.
    /// The receiver still needs a finalized header and its own viewing key.
    pub fn export_retained(
        &self,
        state: &mut InstalledNovRecipientState,
        sessions: PrivatePaymentProofSessions<'_>,
        approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
    ) -> Result<RetainedPayment> {
        let (_, retained) =
            self.export_and_retain(state, sessions, |_, intent, public| approve(intent, public))?;
        Ok(retained)
    }

    /// Return the same independently verified, durably sealed bytes for direct
    /// delivery. No second construction or proof verification in this process.
    pub fn export_and_retain(
        &self,
        state: &mut InstalledNovRecipientState,
        sessions: PrivatePaymentProofSessions<'_>,
        approve: impl FnOnce(&str, &AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
    ) -> Result<(ReviewedDelivery, RetainedPayment)> {
        self.review(
            state,
            sessions.verifier,
            |state, runtime, verifier, sender, prepared| {
                let review = self.delivery_review(&prepared)?;
                let (slot, raw, parent) = export_to_slot(
                    self.wallet.directory,
                    state,
                    PrivatePaymentProofSessions {
                        prover: sessions.prover,
                        verifier,
                    },
                    runtime,
                    prepared,
                    |intent, public| approve(sender, intent, public),
                )?;
                let tx = PrivateNovTransactionV1::decode(
                    &raw,
                    PacketBudget::default().max_transaction_bytes,
                )?;
                let payment = RetainedPayment {
                    path: slot.with_extension("payment"),
                    parent,
                    packet_sha256: Sha256::digest(&raw).into(),
                    receipt: tx.public.digest()?,
                };
                let seal = payment_seal(
                    &slot,
                    review,
                    &parent,
                    payment.packet_sha256,
                    payment.receipt,
                )?;
                reserve_once(&slot.with_extension("payment-review"), &seal)?;
                Ok((
                    ReviewedDelivery {
                        parent,
                        marker: slot.with_extension("payment-delivery"),
                        binding: seal,
                        body: Zeroizing::new(raw),
                    },
                    payment,
                ))
            },
        )
    }

    // Only the immutable selection can be compared across two local reviews.
    // A fresh review intentionally randomizes all three encrypted outputs.
    fn delivery_review(&self, prepared: &PreparedOfflinePayment<'_>) -> Result<[u8; 32]> {
        let [spent] = prepared.witness.payment.consumed else {
            anyhow::bail!("expected one input")
        };
        let mut review = Sha256::new()
            .chain_update(payment_review(prepared)?)
            .chain_update(b2_wallet_capacity(prepared.profile.0)?.to_be_bytes())
            .chain_update(spent.output.note_commitment)
            .chain_update(self.max_fee.to_be_bytes())
            .chain_update(Sha256::digest(self.number.as_bytes()))
            .chain_update(Sha256::digest(self.recipient.claim.signing_bytes()?))
            .chain_update(Sha256::digest(self.recipient.controller_public_key))
            .chain_update(Sha256::digest(self.recipient.signature));
        match &self.source {
            SpendSource::Reward { packet_sha256 } => review.update(packet_sha256),
            SpendSource::Received(income) => {
                review.update(income.signed_packet_sha256);
                review.update(u64::try_from(income.transaction)?.to_be_bytes());
                review.update(u64::try_from(income.output)?.to_be_bytes());
                review.update(income.expected_atoms.to_be_bytes());
            }
        }
        Ok(review.finalize().into())
    }

    /// Reopen only the signed packet sealed by this exact approved export.
    /// Reserve delivery once, after routing. A crash or ambiguous result must
    /// be reconciled by finality, never by generating another proof.
    pub fn review_payment_delivery(
        &self,
        state: &mut InstalledNovRecipientState,
        reviewed_packet_sha256: [u8; 32],
        reviewed_receipt: [u8; 32],
    ) -> Result<ReviewedDelivery> {
        let mut verifier = state.b2_proof_session()?;
        self.review(
            state,
            &mut verifier,
            |state, runtime, verifier, _, prepared| {
                use novovm_protocol::private_nov_k13::statement;
                let keys = Keys::open(self.wallet.directory, runtime, &prepared, false)?;
                let delivery = keys.slot.with_extension("payment-delivery");
                check_private_path(&delivery)?;
                ensure!(
                    !delivery.try_exists()?,
                    "B2 payment delivery already reserved"
                );
                let review = self.delivery_review(&prepared)?;
                let parent = state.verified_payment_parent(&prepared.public)?;
                let seal = payment_seal(
                    &keys.slot,
                    review,
                    &parent,
                    reviewed_packet_sha256,
                    reviewed_receipt,
                )?;
                ensure!(
                    read_protected_packet(&keys.slot.with_extension("payment-review"))?.as_slice()
                        == seal,
                    "different approved B2 payment"
                );
                let raw = read_protected_packet(&keys.slot.with_extension("payment"))?;
                ensure!(
                    <[u8; 32]>::from(Sha256::digest(&*raw)) == reviewed_packet_sha256,
                    "different retained B2 packet"
                );
                let limit = PacketBudget::default().max_transaction_bytes;
                let tx = PrivateNovTransactionV1::decode(&raw, limit)?;
                ensure!(
                    tx.public.digest()? == reviewed_receipt
                        && anchor(&tx.public) == anchor(&prepared.public)
                        && tx.public.effect_contract == prepared.public.effect_contract
                        && tx.public.nullifiers == prepared.public.nullifiers
                        && tx.encode(limit)? == *raw,
                    "wrong B2 payment or parent"
                );
                let (rules, activation) = prepared.profile;
                let (_, fee) = rules.wallet_parameters(&tx.public)?;
                let policy = fee.digest(
                    tx.public.chain_id,
                    &tx.public.genesis,
                    &tx.public.effect_contract,
                )?;
                let signed = statement(&tx.public, &policy, &keys.public)?;
                ensure!(
                    read_protected_packet(&keys.slot.with_extension("statement"))?.as_slice()
                        == signed,
                    "wrong B2 one-time reservation"
                );
                let depth = b2_wallet_capacity(rules)?;
                ensure!(
                    verifier.verify_b2_delegated_at(&tx, &policy, depth)? == signed[64..],
                    "B2 delegated signer changed"
                );
                state.verify_private_spend_profile(&tx.public, rules, activation)?;
                Ok(ReviewedDelivery {
                    parent,
                    marker: delivery,
                    binding: seal,
                    body: raw,
                })
            },
        )
    }
}

const PAYMENT_RECORDS: [&str; 4] = ["statement", "payment", "payment-review", "payment-delivery"];

struct Keys {
    controller: PurposeKeyMaterialV3,
    public: Public,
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
        let raw = if create {
            ensure!(
                !slot.try_exists()?,
                "B2 note already reserved; reconcile the original"
            );
            for ext in ["grant", "grant-delivery"]
                .into_iter()
                .chain(PAYMENT_RECORDS)
            {
                let path = slot.with_extension(ext);
                check_private_path(&path)?;
                ensure!(!path.try_exists()?, "missing previous B2 spending key");
            }
            let pair = runtime.generate_keypair()?;
            let mut bytes = Zeroizing::new(Vec::with_capacity(
                32 + pair.public_key.len() + pair.expanded_secret_key.len(),
            ));
            bytes.extend_from_slice(&id);
            bytes.extend_from_slice(&pair.public_key);
            bytes.extend_from_slice(&pair.expanded_secret_key);
            let saved = store_windows(&slot, &bytes)?;
            ensure!(*saved == *bytes, "concurrent B2 delegation");
            saved
        } else {
            read_protected_packet(&slot)?
        };
        let end = 32 + MLDSA65_PUBLIC_KEY_BYTES;
        ensure!(
            raw.len() == end + novovm_relay::purpose_keys::VALIDATOR_SECRET_BYTES
                && raw[..32] == id[..],
            "wrong B2 note or authority"
        );
        let public: Public = raw[32..end].try_into()?;
        ensure!(public != *pk, "controller cannot delegate to itself");
        Ok(Self {
            controller,
            public,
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

// Bind the immutable approval to its parent, amount, and recipient.
fn payment_review(prepared: &PreparedOfflinePayment<'_>) -> Result<[u8; 32]> {
    Ok(Sha256::new()
        .chain_update(prepared.public.anchor_block_hash)
        .chain_update(prepared.public.anchor_state_root)
        .chain_update(prepared.public.effect_contract)
        .chain_update(prepared.intent.signing_bytes()?)
        .finalize()
        .into())
}

// This digest stays in the owner's DPAPI store. It is not a wire field.
fn payment_seal(
    slot: &Path,
    review: [u8; 32],
    parent: &ReviewedParent,
    packet: [u8; 32],
    receipt: [u8; 32],
) -> Result<[u8; 32]> {
    let statement = read_protected_packet(&slot.with_extension("statement"))?;
    Ok(Sha256::new()
        .chain_update(review)
        .chain_update(parent.height.to_be_bytes())
        .chain_update(parent.state_version.to_be_bytes())
        .chain_update(parent.decision_hash)
        .chain_update(parent.receipt_batch_commitment)
        .chain_update(Sha256::digest(&*statement))
        .chain_update(packet)
        .chain_update(receipt)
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

/// Reserve one protected key and one statement for this exact payment.
pub fn export_reviewed_payment(
    dir: &Path,
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    runtime: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
) -> Result<Vec<u8>> {
    Ok(export_to_slot(dir, resolver, sessions, runtime, prepared, approve)?.1)
}

fn export_to_slot(
    dir: &Path,
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    runtime: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
) -> Result<(PathBuf, Vec<u8>, ReviewedParent)> {
    let depth = b2_wallet_capacity(prepared.profile.0)?;
    // The received payment may have used a different tier. Switch the
    // verifier first so its old public key can drop before prover setup.
    sessions.prover.require_b2_prover_for_depth(depth)?;
    sessions.verifier.prepare_b2_verifier(depth)?;
    sessions.prover.prepare_b2_prover(depth)?;
    resolver.verify_private_spend_profile(
        &prepared.public,
        prepared.profile.0,
        prepared.profile.1,
    )?;
    let parent = resolver.verified_payment_parent(&prepared.public)?;
    approve(prepared.intent, &prepared.public)?;
    let keys = Keys::open(dir, runtime, &prepared, true)?;
    let retained = keys.slot.with_extension("payment");
    let statement = keys.slot.with_extension("statement");
    let raw = export_prepared(
        resolver,
        sessions,
        runtime,
        prepared,
        keys.controller()?,
        &keys.public,
        |p, c, m| {
            ensure!(
                c == b2::PAYMENT_CONTEXT && m.len() == 96,
                "unexpected controller approval"
            );
            reserve_once(&statement, m)?;
            keys.authorize(runtime, p, c, m)
        },
        |p, c, m| {
            ensure!(
                p == &keys.public && c == b2::SPEND_CONTEXT,
                "unexpected B2 signing purpose"
            );
            ensure!(
                read_protected_packet(&statement)?.as_slice() == m,
                "B2 signed payment statement changed"
            );
            sign(runtime, p, &keys.secret, c, m)
        },
    )?;
    let saved = store_windows(&retained, &raw)?;
    ensure!(saved.as_slice() == raw, "retained B2 payment conflict");
    Ok((keys.slot, raw, parent))
}
