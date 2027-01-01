//! Windows owner custody. Only accepts an already reviewed B2 payment.
use super::*;
use crate::enrollment_reward::installed::{BusinessActivationConfig, InstalledEnrollment};
use crate::enrollment_reward::{check_private_path, read_protected_packet, store_windows};
use novovm_node::native_pipeline::{
    consensus::business_activation::GenesisB2, service::network::CertifiedNovRecipientAuthority,
};
use novovm_protocol::{
    private_nov_b2 as b2, private_nov_k13::statement, uca_spend::spend_key_ref_v1,
};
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
        continuation: Option<&[u8]>,
        finish: impl FnOnce(
            &mut InstalledNovRecipientState,
            &MldsaRuntime,
            &mut NovPaymentProofSession,
            &str,
            &[u8],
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
        .review_outputs(
            &directory,
            state,
            &runtime,
            profile,
            |notes| {
                if let Some(rows) = continuation {
                    restore_outputs(rows, at.chain_id, &at.genesis, notes)?;
                }
                Ok(())
            },
            |state, prepared| {
                finish(
                    state,
                    &runtime,
                    verifier,
                    &identity.number,
                    &signed.receiving_public_key,
                    prepared,
                )
            },
        )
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
            None,
            |state, runtime, verifier, sender, _, prepared| {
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
                    Some(review),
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
                let record = payment_record(
                    &slot,
                    review,
                    &parent,
                    payment.packet_sha256,
                    payment.receipt,
                )?;
                reserve_once(&slot.with_extension("payment-review"), &record)?;
                Ok((
                    ReviewedDelivery {
                        parent,
                        marker: slot.with_extension("payment-delivery"),
                        binding: Sha256::digest(&record).into(),
                        body: Zeroizing::new(raw),
                    },
                    payment,
                ))
            },
        )
    }

    /// Finish an interrupted proof using only the already authorized outputs
    /// and signature. No signing key, approval callback or network delivery.
    pub fn resume_proof(
        &self,
        state: &mut InstalledNovRecipientState,
        sessions: PrivatePaymentProofSessions<'_>,
        id: [u8; 32],
    ) -> Result<RetainedPayment> {
        let slot = local_slot(self.wallet.directory, id);
        for ext in ["payment", "payment-review", "payment-delivery"] {
            let file = slot.with_extension(ext);
            check_private_path(&file)?;
            ensure!(!file.try_exists()?, "B2 payment already sealed or reserved");
        }
        let record = read_intent(&slot)?;
        let signed = read_protected_packet(&slot.with_extension("statement"))?;
        let protected = read_protected_packet(&slot.with_extension("payment-continuation"))?;
        let split = protected
            .len()
            .checked_sub(MLDSA65_SIGNATURE_BYTES)
            .context("incomplete continuation")?;
        let (outputs, signature) = protected.split_at(split);
        self.review(
            state,
            sessions.verifier,
            Some(outputs),
            |state, runtime, verifier, _, key, prepared| {
                let parent = state.verified_payment_parent(&prepared.public)?;
                let intent = prepared.intent;
                let [spent] = prepared.witness.payment.consumed else {
                    anyhow::bail!("wrong input count")
                };
                let original = local_id(
                    intent.chain_id,
                    &intent.genesis,
                    &intent.payer,
                    intent.authorization_epoch,
                    &intent.spend_key_ref,
                    &spent.output.note_commitment,
                );
                ensure!(
                    attempt_id(original, parent.height) == id
                        && record.parent == parent
                        && record.account == intent.payer
                        && record.chain == intent.chain_id
                        && record.genesis == intent.genesis
                        && record.controller == intent.spend_key_ref
                        && record.review == self.delivery_review(&prepared)?
                        && record.statement == <[u8; 32]>::from(Sha256::digest(&*signed)),
                    "changed B2 approval or parent"
                );
                let receipt = prepared.public.digest()?;
                let raw = export_prepared(
                    state,
                    PrivatePaymentProofSessions {
                        prover: sessions.prover,
                        verifier,
                    },
                    prepared,
                    key.try_into()?,
                    |pk, context, msg| {
                        ensure!(
                            context == b2::PAYMENT_CONTEXT && msg == signed.as_slice(),
                            "changed B2 statement"
                        );
                        runtime.verify(pk, msg, context, signature)?;
                        Ok(signature.try_into()?)
                    },
                )?;
                let path = slot.with_extension("payment");
                reserve_once(&path, &raw)?;
                let packet_sha256 = Sha256::digest(&raw).into();
                let review = payment_record(&slot, record.review, &parent, packet_sha256, receipt)?;
                reserve_once(&slot.with_extension("payment-review"), &review)?;
                retire_continuation(&slot)?;
                Ok(RetainedPayment {
                    path,
                    parent,
                    packet_sha256,
                    receipt,
                })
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
            None,
            |state, runtime, verifier, _, _, prepared| {
                let keys = Keys::open(self.wallet.directory, runtime, &prepared, false)?;
                let delivery = keys.slot.with_extension("payment-delivery");
                check_private_path(&delivery)?;
                ensure!(
                    !delivery.try_exists()?,
                    "B2 payment delivery already reserved"
                );
                let review = self.delivery_review(&prepared)?;
                let parent = state.verified_payment_parent(&prepared.public)?;
                let record = payment_record(
                    &keys.slot,
                    review,
                    &parent,
                    reviewed_packet_sha256,
                    reviewed_receipt,
                )?;
                let raw = read_protected_packet(&keys.slot.with_extension("payment"))?;
                ensure!(
                    sealed_review(&keys.slot, &raw, false)? == record,
                    "different approved B2 payment"
                );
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
                let signed = statement(&tx.public, &policy, keys.controller()?)?;
                ensure!(
                    read_protected_packet(&keys.slot.with_extension("statement"))?.as_slice()
                        == signed,
                    "wrong B2 payment reservation"
                );
                let depth = b2_wallet_capacity(rules)?;
                ensure!(
                    verifier.verify_b2_at(&tx, &policy, depth)? == signed[64..],
                    "B2 controller changed"
                );
                state.verify_private_spend_profile(&tx.public, rules, activation)?;
                // Only an explicit delivery review may finish the interrupted
                // publication after proof, controller and current-head checks.
                ensure!(
                    store_windows(&keys.slot.with_extension("payment-review"), &record)?.as_slice()
                        == record,
                    "B2 delivery review conflict"
                );
                retire_continuation(&keys.slot)?;
                Ok(ReviewedDelivery {
                    parent,
                    marker: delivery,
                    binding: Sha256::digest(&record).into(),
                    body: raw,
                })
            },
        )
    }
}

// Keep the output openings under the owner's existing DPAPI boundary only
// during proof production. Amounts and owners are recovered from the newly
// verified request. Never restore them from caller-controlled bytes.
fn restore_outputs(
    mut bytes: &[u8],
    chain: u64,
    genesis: &[u8; 32],
    notes: [&mut crate::PreparedPrivateNote; 3],
) -> Result<()> {
    for note in notes {
        let blind = bytes.split_off(..32).context("missing output blinding")?;
        let length = u32::from_le_bytes(
            bytes
                .split_off(..4)
                .context("missing ciphertext length")?
                .try_into()?,
        ) as usize;
        ensure!(
            length == note.recovery_ciphertext.len(),
            "different ciphertext width"
        );
        note.recovery_ciphertext
            .copy_from_slice(bytes.split_off(..length).context("missing ciphertext")?);
        note.opening.blinding.copy_from_slice(blind);
        note.output = note
            .opening
            .output(chain, genesis, &note.recovery_ciphertext)?;
    }
    ensure!(bytes.is_empty(), "trailing continuation data");
    Ok(())
}

fn retire_continuation(slot: &Path) -> Result<()> {
    let path = slot.with_extension("payment-continuation");
    check_private_path(&path)?;
    if path.try_exists()? {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

const PAYMENT_RECORDS: [&str; 6] = [
    "payment-continuation",
    "payment-intent",
    "statement",
    "payment",
    "payment-review",
    "payment-delivery",
];

struct Keys {
    controller: PurposeKeyMaterialV3,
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
            payment.profile.0.uses_b2()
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
        let id = local_id(
            intent.chain_id,
            &intent.genesis,
            &intent.payer,
            intent.authorization_epoch,
            &intent.spend_key_ref,
            &spent.output.note_commitment,
        );
        let legacy = local_slot(dir, id);
        // The old slot was not height scoped. It may contain a grant or an
        // ambiguous delivery. Never infer expiry from the name of such a slot.
        for ext in ["sealed", "grant", "grant-delivery"]
            .into_iter()
            .chain(PAYMENT_RECORDS)
        {
            let path = legacy.with_extension(ext);
            check_private_path(&path)?;
            ensure!(
                !path.try_exists()?,
                "Prior B2 reservation requires reconciliation"
            );
        }
        let slot = local_slot(dir, attempt_id(id, payment.public.anchor_height));
        check_private_path(&slot)?;
        if create {
            for ext in PAYMENT_RECORDS {
                let path = slot.with_extension(ext);
                check_private_path(&path)?;
                ensure!(!path.try_exists()?, "B2 payment already reserved");
            }
        }
        Ok(Self { controller, slot })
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

fn local_id(
    chain: u64,
    genesis: &[u8; 32],
    payer: &[u8],
    epoch: u64,
    controller: &[u8; 32],
    note: &[u8; 32],
) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"NOV/wallet/local/B2/1")
        .chain_update(chain.to_be_bytes())
        .chain_update(genesis)
        .chain_update(payer)
        .chain_update(epoch.to_be_bytes())
        .chain_update(controller)
        .chain_update(note)
        .finalize()
        .into()
}

fn local_slot(dir: &Path, id: [u8; 32]) -> PathBuf {
    let id = sha2::digest::Output::<Sha256>::from(id);
    dir.join(format!("b2-{id:x}.sealed"))
}

// The spend relation accepts only the direct child of the reviewed parent.
// One reservation per note AND height (not per recipient, nonce, or fork).
// A new approval on a later certified parent still requires recovery of the
// very same unspent note and an absent nullifier. Do not rebase old bytes.
fn attempt_id(note_id: [u8; 32], height: u64) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"NOV/wallet/local/B2/parent-height/v1")
        .chain_update(note_id)
        .chain_update(height.to_be_bytes())
        .finalize()
        .into()
}

impl funding::RecoveredHolding {
    /// Keep locally before approval. Never include in the payment wire.
    pub fn payment_record_id(&self) -> [u8; 32] {
        let at = &self.authority;
        attempt_id(
            local_id(
                at.chain_id,
                &at.genesis,
                at.account.as_bytes(),
                at.authorization_epoch,
                &at.management_key_ref,
                &self.note.output.note_commitment,
            ),
            at.height,
        )
    }
}

// Retain the approved identifiers before delivery, even if the process never
// reports a response. The delivery marker commits to this entire DPAPI record.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PaymentRecord {
    slot: String,
    review: [u8; 32],
    parent: ReviewedParent,
    statement: [u8; 32],
    packet_sha256: [u8; 32],
    receipt: [u8; 32],
}

// Retain only the immutable inputs needed to reproduce the exact review
// record. The DPAPI packet and the signed statement stay in their own slots.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct IntentRecord {
    chain: u64,
    genesis: [u8; 32],
    account: Vec<u8>,
    controller: [u8; 32],
    slot: String,
    review: [u8; 32],
    parent: ReviewedParent,
    statement: [u8; 32],
}

fn read_intent(slot: &Path) -> Result<IntentRecord> {
    let bytes = read_protected_packet(&slot.with_extension("payment-intent"))?;
    let record: IntentRecord = serde_json::from_slice(&bytes)?;
    ensure!(
        slot.file_stem() == Some(std::ffi::OsStr::new(&record.slot)),
        "wrong B2 intent slot"
    );
    Ok(record)
}

// Crash after the exact packet was sealed but before the final review file.
// Reconstruct in memory only. Never repair a mismatched record, missing
// statement, legacy format, or a delivery marker whose review is missing.
fn sealed_review(slot: &Path, raw: &[u8], reserved: bool) -> Result<Vec<u8>> {
    let path = slot.with_extension("payment-review");
    check_private_path(&path)?;
    if path.try_exists()? {
        return Ok(read_protected_packet(&path)?.to_vec());
    }
    ensure!(!reserved, "missing reserved B2 payment review");
    let intent = read_intent(slot)?;
    let signed = read_protected_packet(&slot.with_extension("statement"))?;
    let tx = PrivateNovTransactionV1::decode(raw, PacketBudget::default().max_transaction_bytes)?;
    ensure!(
        signed.len() == 96
            && intent.statement == <[u8; 32]>::from(Sha256::digest(&*signed))
            && signed[..32] == tx.public.digest()?
            && tx.public.anchor_height == intent.parent.height
            && tx.public.anchor_block_hash == intent.parent.block_hash
            && tx.public.anchor_state_root == intent.parent.state_root,
        "incomplete B2 review mismatch"
    );
    payment_record(
        slot,
        intent.review,
        &intent.parent,
        Sha256::digest(raw).into(),
        tx.public.digest()?,
    )
}

fn payment_record(
    slot: &Path,
    review: [u8; 32],
    parent: &ReviewedParent,
    packet_sha256: [u8; 32],
    receipt: [u8; 32],
) -> Result<Vec<u8>> {
    let statement = read_protected_packet(&slot.with_extension("statement"))?;
    Ok(serde_json::to_vec(&PaymentRecord {
        slot: slot
            .file_stem()
            .context("missing B2 slot")?
            .to_string_lossy()
            .into_owned(),
        review,
        parent: *parent,
        statement: Sha256::digest(&*statement).into(),
        packet_sha256,
        receipt,
    })?)
}

impl RetainedPayment {
    /// Read-only interruption classification. No new packet or delivery is
    /// authorized. If a delivery marker exists, fail closed even on data loss.
    pub fn interrupted_parent(
        dir: &Path,
        id: [u8; 32],
        at: &CertifiedNovRecipientAuthority,
    ) -> Result<Option<(ReviewedParent, bool)>> {
        let slot = local_slot(dir, id);
        let exists = |ext: &str| -> Result<bool> {
            let file = slot.with_extension(ext);
            check_private_path(&file)?;
            Ok(file.try_exists()?)
        };
        if exists("payment")? || !exists("payment-intent")? {
            return Ok(None);
        }
        ensure!(
            !exists("payment-delivery")? && !exists("payment-review")?,
            "missing previously sealed B2 packet, reconcile only"
        );
        let record = read_intent(&slot)?;
        ensure!(
            record.controller == at.management_key_ref
                && record.chain == at.chain_id
                && record.genesis == at.genesis
                && record.account == at.account.as_bytes(),
            "B2 intent owner mismatch"
        );
        Ok(Some((
            record.parent,
            exists("statement")? && exists("payment-continuation")?,
        )))
    }

    /// Recover the original local reference only. A delivery reservation does
    /// not establish submission, and only independent certified replay can credit funds.
    pub fn reopen_local(
        dir: &Path,
        id: [u8; 32],
        at: &CertifiedNovRecipientAuthority,
        runtime: &MldsaRuntime,
    ) -> Result<(Self, bool)> {
        let slot = local_slot(dir, id);
        let marker = slot.with_extension("payment-delivery");
        check_private_path(&marker)?;
        let reserved = marker.try_exists()?;
        let path = slot.with_extension("payment");
        let raw = read_protected_packet(&path)?;
        let bytes = sealed_review(&slot, &raw, reserved)?;
        let record: PaymentRecord = serde_json::from_slice(&bytes)?;
        if reserved {
            let binding: [u8; 32] = Sha256::digest(&*bytes).into();
            ensure!(
                read_protected_packet(&marker)?.as_slice() == binding,
                "B2 delivery marker mismatch"
            );
        }
        let signed = read_protected_packet(&slot.with_extension("statement"))?;
        let tx =
            PrivateNovTransactionV1::decode(&raw, PacketBudget::default().max_transaction_bytes)?;
        let parent = record.parent;
        ensure!(
            slot.file_stem() == Some(std::ffi::OsStr::new(&record.slot))
                && record.packet_sha256 == <[u8; 32]>::from(Sha256::digest(&*raw))
                && record.statement == <[u8; 32]>::from(Sha256::digest(&*signed))
                && signed.len() == 96
                && tx.public.digest()? == record.receipt
                && anchor(&tx.public)
                    == (
                        at.chain_id,
                        at.genesis,
                        parent.height,
                        parent.block_hash,
                        parent.state_root
                    )
                && tx.proof.starts_with(b2::CONTROLLER_ENVELOPE),
            "B2 retained record mismatch"
        );
        let auth = b2::Authorization::decode(tx.proof).map_err(anyhow::Error::msg)?;
        ensure!(
            spend_key_ref_v1(auth.public_key)? == at.management_key_ref
                && signed.as_slice()
                    == statement(&tx.public, signed[32..64].try_into()?, auth.public_key)?,
            "B2 retained controller mismatch"
        );
        runtime.verify(
            auth.public_key,
            &signed,
            b2::PAYMENT_CONTEXT,
            auth.signature,
        )?;
        Ok((
            Self {
                path,
                parent,
                packet_sha256: record.packet_sha256,
                receipt: record.receipt,
            },
            reserved,
        ))
    }
}

/// Unlike idempotent packet storage, even an identical prior reservation
/// forbids a second handoff. Publish a synced file without replacing a peer.
fn reserve_once(path: &Path, message: &[u8]) -> Result<()> {
    use std::io::Write;
    let target = crate::enrollment_reward::private_publication_path(path)?;
    let path = target.as_path();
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

/// Reserve the reviewed statement once before signing with the protected controller.
pub fn export_reviewed_payment(
    dir: &Path,
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    runtime: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    approve: impl FnOnce(&AssetSpendIntentV3, &PrivateNovPublicInputsV1) -> Result<()>,
) -> Result<Vec<u8>> {
    Ok(export_to_slot(dir, resolver, sessions, runtime, prepared, None, approve)?.1)
}

fn export_to_slot(
    dir: &Path,
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    runtime: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    review: Option<[u8; 32]>,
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
    let keys = Keys::open(dir, runtime, &prepared, true)?;
    approve(prepared.intent, &prepared.public)?;
    let mut mark = payment_timer();
    let retained = keys.slot.with_extension("payment");
    let statement = keys.slot.with_extension("statement");
    let (chain, genesis, account, controller) = (
        prepared.intent.chain_id,
        prepared.intent.genesis,
        prepared.intent.payer.clone(),
        prepared.intent.spend_key_ref,
    );
    let mut protected_outputs = Zeroizing::new(Vec::new());
    if review.is_some() {
        for output in prepared.witness.payment.produced {
            protected_outputs.extend_from_slice(&output.opening.blinding);
            protected_outputs
                .extend_from_slice(&u32::try_from(output.recovery_ciphertext.len())?.to_le_bytes());
            protected_outputs.extend_from_slice(output.recovery_ciphertext);
        }
    }
    mark("prepare_retention");
    let raw = export_prepared(
        resolver,
        sessions,
        prepared,
        keys.controller()?,
        |p, c, m| {
            ensure!(
                c == b2::PAYMENT_CONTEXT && m.len() == 96,
                "unexpected controller approval"
            );
            if let Some(review) = review {
                let intent = IntentRecord {
                    chain,
                    genesis,
                    account,
                    controller,
                    slot: keys
                        .slot
                        .file_stem()
                        .context("missing B2 slot")?
                        .to_string_lossy()
                        .into_owned(),
                    review,
                    parent,
                    statement: Sha256::digest(m).into(),
                };
                reserve_once(
                    &keys.slot.with_extension("payment-intent"),
                    &serde_json::to_vec(&intent)?,
                )?;
            }
            reserve_once(&statement, m)?;
            let signature = keys.authorize(runtime, p, c, m)?;
            if review.is_some() {
                protected_outputs.extend_from_slice(&signature);
                reserve_once(
                    &keys.slot.with_extension("payment-continuation"),
                    &protected_outputs,
                )?;
            }
            Ok(signature)
        },
    )?;
    let mut mark = payment_timer();
    let saved = store_windows(&retained, &raw)?;
    ensure!(saved.as_slice() == raw, "retained B2 payment conflict");
    if review.is_some() {
        retire_continuation(&keys.slot)?;
    }
    mark("store_packet");
    Ok((keys.slot, raw, parent))
}

#[cfg(test)]
mod interruption_tests {
    use super::*;

    #[test]
    fn b2_interrupted_proof_restores_exact_outputs_and_rejects_partial_data() -> Result<()> {
        use novovm_protocol::{native_query::AccountId, private_nov::PrivateNovNoteOpeningV2};
        let note = |n: u8, b: u8| -> Result<crate::PreparedPrivateNote> {
            let opening = PrivateNovNoteOpeningV2 {
                owner: AccountId::Bytes32([n; 32]),
                amount: u128::from(n),
                blinding: [b; 32],
                nullifier_key_commitment: [8; 32],
            };
            let recovery_ciphertext = vec![b; n as usize];
            Ok(crate::PreparedPrivateNote {
                output: opening.output(7, &[2; 32], &recovery_ciphertext)?,
                opening,
                recovery_ciphertext,
            })
        };
        let originals = [note(1, 10)?, note(2, 11)?, note(3, 12)?];
        let mut bytes = Zeroizing::new(Vec::new());
        for item in &originals {
            bytes.extend_from_slice(&item.opening.blinding);
            bytes.extend_from_slice(&u32::try_from(item.recovery_ciphertext.len())?.to_le_bytes());
            bytes.extend_from_slice(&item.recovery_ciphertext);
        }
        let dir = tempfile::tempdir()?;
        let slot = local_slot(dir.path(), [42; 32]);
        let path = slot.with_extension("payment-continuation");
        reserve_once(&path, &bytes)?;
        let read = read_protected_packet(&path)?;
        let mut a = note(1, 4)?;
        let mut b = note(2, 5)?;
        let mut c = note(3, 6)?;
        ensure!(restore_outputs(
            &read[..read.len() - 1],
            7,
            &[2; 32],
            [&mut a, &mut b, &mut c]
        )
        .is_err());
        bytes.push(1);
        ensure!(restore_outputs(&bytes, 7, &[2; 32], [&mut a, &mut b, &mut c]).is_err());
        restore_outputs(&read, 7, &[2; 32], [&mut a, &mut b, &mut c])?;
        for (got, original) in [a, b, c].iter().zip(&originals) {
            ensure!(
                got.output == original.output
                    && got.recovery_ciphertext == original.recovery_ciphertext
            );
        }
        retire_continuation(&slot)?;
        ensure!(!path.try_exists()?);
        Ok(())
    }

    #[test]
    fn b2_interrupted_attempt_preserves_exclusion_and_original() -> Result<()> {
        let dir = tempfile::tempdir()?;
        // Exercise the same long owner directory for reservation and sealed output.
        let owner = dir.path().join("x".repeat(187));
        std::fs::create_dir(&owner)?;
        let id = [7; 32];
        let first = local_slot(&owner, attempt_id(id, 12)).with_extension("statement");
        let later = local_slot(&owner, attempt_id(id, 13)).with_extension("statement");
        let output = first.with_extension("payment");
        ensure!(&*store_windows(&output, b"original")? == b"original");
        ensure!(&*store_windows(&output, b"other")? == b"original");
        reserve_once(&first, b"approved")?;
        ensure!(reserve_once(&first, b"approved").is_err());
        ensure!(reserve_once(&first, b"different").is_err());
        reserve_once(&later, b"fresh approval")?;
        ensure!(&*read_protected_packet(&first)? == b"approved");
        ensure!(&*read_protected_packet(&later)? == b"fresh approval");
        ensure!(sealed_review(&first, b"", true).is_err());
        Ok(())
    }
}
