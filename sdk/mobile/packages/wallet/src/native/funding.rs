//! Local-only inventory and recovery. Never publish this data in events or RPC.
use super::*;
use crate::{NovNoteViewingKeyV1, NovViewingKeyClaimV2, PreparedPrivateNote, SignedNovViewingKey};
use anyhow::ensure;
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_node::native_pipeline::consensus::business_activation::{
    BusinessActivationConfig, GenesisB2,
};
use novovm_node::native_pipeline::service::network::CertifiedNovRecipientAuthority;
use novovm_protocol::private_nov::private_nov_note_nullifier_v1;

pub struct ViewingCredential {
    claim: NovViewingKeyClaimV2,
    controller: [u8; MLDSA65_PUBLIC_KEY_BYTES],
    signature: [u8; MLDSA65_SIGNATURE_BYTES],
}

impl ViewingCredential {
    pub fn signed(&self) -> SignedNovViewingKey<'_> {
        SignedNovViewingKey {
            claim: &self.claim,
            controller_public_key: &self.controller,
            signature: &self.signature,
        }
    }
}

/// Authorize the restored viewing key only. No account key generation or raw
/// user-provided message. The protected owner must require local confirmation.
pub fn certify_viewing_key(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    account: &AccountId,
    viewing: &NovNoteViewingKeyV1,
    controller: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    authorize: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<ViewingCredential> {
    ensure!(
        matches!(account, AccountId::Bytes32(_)),
        "expected a 32-byte native asset account identifier"
    );
    let at = resolver.read_account(account)?;
    ensure!(
        at.active && crate::spend_key_ref_v1(controller)? == at.management_key_ref,
        "not the current NOV account controller"
    );
    let claim = NovViewingKeyClaimV2 {
        chain_id: at.chain_id,
        genesis: at.genesis,
        account: account.clone(),
        authorization_epoch: at.authorization_epoch,
        viewing_public_key: viewing.public_key(),
        nullifier_key_commitment: viewing.nullifier_key_commitment(
            at.chain_id,
            &at.genesis,
            account,
        )?,
    };
    let signature = authorize(
        controller,
        crate::NOV_VIEWING_KEY_CONTEXT_V2,
        &claim.signing_bytes()?,
    )?;
    let credential = ViewingCredential {
        claim,
        controller: *controller,
        signature,
    };
    let current = resolver.read_account(account)?;
    let expected = crate::ExpectedNovRecipientAuthority {
        chain_id: current.chain_id,
        genesis: &current.genesis,
        account,
        active: current.active,
        authorization_epoch: current.authorization_epoch,
        management_key_ref: current.management_key_ref,
    };
    crate::verify_receiving_viewing_key(verifier, &expected, &credential.signed())?;
    Ok(credential)
}

/// A snapshot observation, never a spending permit. Recheck the parent,
/// controller and nullifier at signing and again during consensus.
pub struct RecoveredHolding {
    pub authority: CertifiedNovRecipientAuthority,
    pub note: PreparedPrivateNote,
    pub nullifier: [u8; 32],
    pub path_depth: usize,
}

impl RecoveredHolding {
    /// Geometry only. This does not check fees or authorize a payment.
    pub fn fits_uca32_input(&self) -> bool {
        self.fits_depth(novovm_protocol::private_nov_k13::MAX_PATH_DEPTH)
    }

    /// Geometry only for the original eight-slot suite.
    pub fn fits_b2_path8_input(&self) -> bool {
        self.fits_depth(novovm_protocol::private_nov_b2::MAX_PATH_DEPTH)
    }

    /// Geometry only. The live parent is rechecked when signing.
    pub fn fits_b2_input(&self, rules: &PrivateNovPaymentRules<'_>) -> bool {
        certified_k13::b2_wallet_capacity(rules).is_ok_and(|depth| self.fits_depth(depth))
    }

    fn fits_depth(&self, depth: u16) -> bool {
        matches!(&self.note.opening().owner, AccountId::Bytes32(_))
            && self.note.opening().owner == self.authority.account
            && self.note.opening().amount > 0
            && self.path_depth <= usize::from(depth)
            && self.note.recovery_ciphertext.len() == crate::private_recovery::RECOVERY_BYTES
    }
}

/// Source bytes may come from untrusted storage. Only the independently
/// authenticated tree supplies membership and current unspent status. This
/// authenticates an output, not the transaction's history or its other slots.
pub fn recover_holding(
    resolver: &mut InstalledNovRecipientState,
    account: &AccountId,
    viewing: &NovNoteViewingKeyV1,
    source: &[u8],
    index: usize,
) -> Result<RecoveredHolding> {
    ensure!(
        matches!(account, AccountId::Bytes32(_)),
        "expected a 32-byte native asset account identifier"
    );
    let tx =
        PrivateNovTransactionV1::decode(source, PacketBudget::default().max_transaction_bytes)?;
    recover_packet_slot(resolver, account, viewing, &tx, index)
}

fn recover_packet_slot(
    resolver: &mut InstalledNovRecipientState,
    account: &AccountId,
    viewing: &NovNoteViewingKeyV1,
    tx: &PrivateNovTransactionV1<'_>,
    index: usize,
) -> Result<RecoveredHolding> {
    let at = resolver.read_account(account)?;
    ensure!(
        tx.public.chain_id == at.chain_id
            && tx.public.genesis == at.genesis
            && tx.public.anchor_height < at.height,
        "wrong NOV domain or unconfirmed source"
    );
    let output = *tx.public.outputs.get(index).context("missing NOV output")?;
    let ciphertext = *tx
        .recovery_ciphertexts
        .get(index)
        .context("missing NOV recovery body")?;
    recover_at_head(resolver, at, account, viewing, output, ciphertext)
}

/// Recover an output delivered outside a payment packet (genesis, reward
/// or settlement). The delivery envelope is untrusted. This does not
/// authenticate an issuance category, grant spend rights or create a note.
pub fn recover_native_output(
    resolver: &mut InstalledNovRecipientState,
    account: &AccountId,
    viewing: &NovNoteViewingKeyV1,
    chain_id: u64,
    genesis: &[u8; 32],
    output: novovm_protocol::private_nov::PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<RecoveredHolding> {
    ensure!(
        matches!(account, AccountId::Bytes32(_)),
        "expected a 32-byte native asset account identifier"
    );
    ensure!(
        ciphertext.len() == crate::private_recovery::RECOVERY_BYTES,
        "invalid recovery length"
    );
    let at = resolver.read_account(account)?;
    ensure!(
        at.chain_id == chain_id && &at.genesis == genesis,
        "wrong NOV domain"
    );
    recover_at_head(resolver, at, account, viewing, output, ciphertext)
}

fn recover_at_head(
    resolver: &mut InstalledNovRecipientState,
    at: CertifiedNovRecipientAuthority,
    account: &AccountId,
    viewing: &NovNoteViewingKeyV1,
    output: novovm_protocol::private_nov::PrivateNovOutputV1,
    ciphertext: &[u8],
) -> Result<RecoveredHolding> {
    ensure!(
        &at.account == account && at.active,
        "inactive or mismatched account"
    );
    let opening = crate::recover_private_note(
        at.chain_id,
        &at.genesis,
        account,
        viewing,
        &output,
        ciphertext,
    )?;
    let note = PreparedPrivateNote {
        output,
        recovery_ciphertext: ciphertext.to_vec(),
        opening,
    };
    let key = viewing.nullifier_key(at.chain_id, &at.genesis, account)?;
    let nullifier = private_nov_note_nullifier_v1(at.chain_id, &at.genesis, &output, &key);
    let path_depth = resolver
        .read_unspent_note_path(&at, &output, &nullifier)?
        .len();
    Ok(RecoveredHolding {
        authority: at,
        note,
        nullifier,
        path_depth,
    })
}

/// Only request slots for which this local wallet already holds viewing material.
/// Never request another party's viewing key. Slot order conveys no role or provenance.
pub struct LocalOutputSlot<'a> {
    pub index: usize,
    pub account: &'a AccountId,
    pub viewing: &'a NovNoteViewingKeyV1,
}

fn validate_slots(indices: impl IntoIterator<Item = usize>) -> Result<()> {
    let mut seen = [false; 3];
    for index in indices {
        let slot = seen.get_mut(index).context("invalid K13 output slot")?;
        ensure!(!*slot, "duplicate K13 output slot");
        *slot = true;
    }
    ensure!(seen.contains(&true), "no local K13 outputs selected");
    Ok(())
}

/// Recover locally owned receipts or change from a three-output packet. Returns
/// all selected holdings in request order or none. This checks the individual
/// notes at one certified local head, not inclusion of the source transaction.
/// Each holding still requires separate authorization and fresh spend checks.
/// Use recover_holding for inventory of notes outside the current proof geometry.
pub fn recover_k13_inputs(
    resolver: &mut InstalledNovRecipientState,
    source: &[u8],
    slots: &[LocalOutputSlot<'_>],
) -> Result<Vec<RecoveredHolding>> {
    recover_inputs(resolver, source, slots, RecoveredHolding::fits_uca32_input)
}

/// Read already received notes against the same authenticated head, never as an authorization.
pub fn recover_b2_path8_inputs(
    resolver: &mut InstalledNovRecipientState,
    source: &[u8],
    slots: &[LocalOutputSlot<'_>],
) -> Result<Vec<RecoveredHolding>> {
    recover_inputs(
        resolver,
        source,
        slots,
        RecoveredHolding::fits_b2_path8_input,
    )
}

/// Check received notes against the public capacity at one authenticated head.
/// As with recover_holding, transaction inclusion needs separate full replay.
pub fn recover_b2_inputs(
    resolver: &mut InstalledNovRecipientState,
    source: &[u8],
    slots: &[LocalOutputSlot<'_>],
    genesis: &GenesisB2,
    certificate: &BusinessActivationConfig,
) -> Result<Vec<RecoveredHolding>> {
    let first = slots.first().context("missing B2 output")?;
    let before = resolver.read_account(first.account)?;
    let rules = resolver.verified_b2_rules(genesis, certificate)?;
    let depth = certified_k13::b2_wallet_capacity(&rules)?;
    recover_inputs(resolver, source, slots, |holding| {
        let current = &holding.authority;
        current.height == before.height
            && current.block_hash == before.block_hash
            && current.state_root == before.state_root
            && holding.fits_depth(depth)
    })
}

fn recover_inputs(
    resolver: &mut InstalledNovRecipientState,
    source: &[u8],
    slots: &[LocalOutputSlot<'_>],
    fits: impl Fn(&RecoveredHolding) -> bool,
) -> Result<Vec<RecoveredHolding>> {
    validate_slots(slots.iter().map(|slot| slot.index))?;
    ensure!(
        slots
            .iter()
            .all(|slot| matches!(slot.account, AccountId::Bytes32(_))),
        "expected 32-byte native asset account identifiers"
    );
    let tx =
        PrivateNovTransactionV1::decode(source, PacketBudget::default().max_transaction_bytes)?;
    ensure!(
        tx.public.nullifiers.len() == 1 && tx.public.outputs.len() == 3,
        "unexpected K13 payment geometry"
    );
    let mut result = Vec::<RecoveredHolding>::with_capacity(slots.len());
    for slot in slots {
        let item = recover_packet_slot(resolver, slot.account, slot.viewing, &tx, slot.index)?;
        ensure!(
            fits(&item),
            "recovered output outside current UCA proof geometry"
        );
        // Packet decoding already rejects repeated commitments. Check identifiers
        // independently and reject a tip advance even for different local accounts.
        for prior in &result {
            let a = &prior.authority;
            let b = &item.authority;
            ensure!(
                a.chain_id == b.chain_id
                    && a.genesis == b.genesis
                    && a.height == b.height
                    && a.block_hash == b.block_hash
                    && a.state_root == b.state_root,
                "certified head changed across recovered outputs"
            );
            ensure!(
                prior.nullifier != item.nullifier,
                "repeated recovered nullifier"
            );
        }
        result.push(item);
    }
    Ok(result)
}

/// Supplied by the existing host after device login. Public account metadata
/// is a consistency constraint, never evidence of device or asset authority.
pub struct ExistingAccountView<'a> {
    pub chain_id: u64,
    pub genesis: &'a [u8; 32],
    pub height: u64,
    pub state_root: &'a [u8; 32],
    pub account: &'a AccountId,
    pub viewing: &'a NovNoteViewingKeyV1,
    pub credential: SignedNovViewingKey<'a>,
}

fn checked_existing_view(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
) -> Result<CertifiedNovRecipientAuthority> {
    ensure!(
        matches!(local.account, AccountId::Bytes32(_)),
        "expected a 32-byte asset account identifier"
    );
    let at = resolver.read_account(local.account)?;
    ensure!(
        at.account == *local.account
            && at.chain_id == local.chain_id
            && at.genesis == *local.genesis
            && at.height == local.height
            && at.state_root == *local.state_root,
        "UCA login and wallet snapshots differ"
    );
    let expected = crate::ExpectedNovRecipientAuthority {
        chain_id: at.chain_id,
        genesis: &at.genesis,
        account: local.account,
        active: at.active,
        authorization_epoch: at.authorization_epoch,
        management_key_ref: at.management_key_ref,
    };
    crate::private_recovery::check_local_view(
        verifier,
        &expected,
        &local.credential,
        local.viewing,
    )?;
    Ok(at)
}

/// First paid enrollment only. Match the original issuance transcript, then
/// require the local viewing credential, amount and unspent path at one head.
/// The returned inventory record cannot authorize a Classic spend.
pub fn recover_enrollment_reward(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
    packet: &[u8],
) -> Result<RecoveredHolding> {
    recover_enrollment_reward_at(resolver, verifier, local, packet, 0)
}

/// Recover the original applicant note at a reviewed enrollment prefix.
/// The certified issuance record, viewing key, amount and unspent path must
/// all match. Payment still requires current controller and note authority.
pub fn recover_enrollment_reward_at(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
    packet: &[u8],
    prior_count: u64,
) -> Result<RecoveredHolding> {
    recover_paid_enrollment(resolver, verifier, local, packet, Some(prior_count))
}

fn recover_paid_enrollment(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
    packet: &[u8],
    expected_prefix: Option<u64>,
) -> Result<RecoveredHolding> {
    use novovm_protocol::native_economics::{enrollment_amounts, EnrollmentFeeSource};
    let at = checked_existing_view(resolver, verifier, local)?;
    let (item, prior_count) = resolver.read_local_enrollment_reward(&at, packet)?;
    if let Some(expected) = expected_prefix {
        ensure!(prior_count == expected, "wrong enrollment prefix");
    }
    let holding = recover_at_head(
        resolver,
        at,
        local.account,
        local.viewing,
        item.output,
        &item.recovery_ciphertext,
    )?;
    let expected = enrollment_amounts(prior_count, EnrollmentFeeSource::Reward)?;
    ensure!(
        holding.note.opening().amount == expected.recipient_atoms,
        "wrong enrollment reward"
    );
    Ok(holding)
}

/// The commitment is a private lookup hint, never authority. Read the
/// encrypted body locally and require an exact unspent proof after decryption.
pub fn recover_existing_issuance(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
    commitment: [u8; 32],
) -> Result<RecoveredHolding> {
    let at = checked_existing_view(resolver, verifier, local)?;
    let item = resolver.read_local_issuance_body(&at, commitment)?;
    ensure!(
        item.output.note_commitment == commitment
            && item.recovery_ciphertext.len() == crate::private_recovery::RECOVERY_BYTES,
        "invalid issued note envelope"
    );
    recover_at_head(
        resolver,
        at,
        local.account,
        local.viewing,
        item.output,
        &item.recovery_ciphertext,
    )
}

/// Read only from a detached local archive. The application owns the state
/// resolver, the UCA login session and all protected viewing material. Never
/// auto-enroll or replace a missing key. An included output may be too deep for
/// this prover; retain its full depth for inventory, not a truncated proof.
pub fn recover_existing_archive_slot(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
    archive: &std::path::Path,
    position: (u64, usize, usize),
    profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
) -> Result<RecoveredHolding> {
    let (height, transaction, output) = position;
    ensure!(
        height > 0 && height <= local.height,
        "archive height outside login snapshot"
    );
    let at = checked_existing_view(resolver, verifier, local)?;
    let packet = resolver.read_included_private_payment_packet(
        archive,
        height,
        transaction,
        profile.0,
        profile.1,
        PacketBudget::default(),
    )?;
    recover_archive_output(resolver, local, &at, &packet, output)
}

/// Select exactly one source. An unavailable archive never selects another file.
#[derive(Clone, Copy)]
pub enum IncomeSource<'a> {
    Archive(&'a std::path::Path),
    #[cfg(all(windows, feature = "windows-b2"))]
    RetainedPayment(&'a std::path::Path),
    #[cfg(all(windows, feature = "windows-b2"))]
    RetainedBatch(&'a [std::path::PathBuf]),
}

/// Exact source selected by the receiver. The hash covers the signed NVNPAY01
/// bytes, not the public input digest, transport acknowledgement or note ID.
pub struct ReviewedIncome<'a> {
    pub source: IncomeSource<'a>,
    pub parent: &'a ReviewedParent,
    pub signed_packet_sha256: [u8; 32],
    pub transaction: usize,
    pub output: usize,
    pub expected_atoms: u128,
}

impl ReviewedIncome<'_> {
    pub fn recover(
        &self,
        resolver: &mut InstalledNovRecipientState,
        verifier: &MldsaRuntime,
        local: &ExistingAccountView<'_>,
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    ) -> Result<RecoveredHolding> {
        self.recover_in_session(resolver, verifier, local, profile, None)
    }

    pub(super) fn recover_in_session(
        &self,
        resolver: &mut InstalledNovRecipientState,
        verifier: &MldsaRuntime,
        local: &ExistingAccountView<'_>,
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        session: Option<&mut NovPaymentProofSession>,
    ) -> Result<RecoveredHolding> {
        ensure!(
            self.parent.height < local.height
                && self.expected_atoms != 0
                && self.output < 3
                && profile.0.uses_b2(),
            "invalid B2 income selection"
        );
        let at = checked_existing_view(resolver, verifier, local)?;
        let budget = PacketBudget::default();
        let packet = match self.source {
            IncomeSource::Archive(path) => {
                let (_, packet) = resolver.read_reviewed_private_payment_packet(
                    path,
                    self.parent,
                    (self.transaction, self.signed_packet_sha256),
                    profile,
                    budget,
                    session,
                )?;
                Zeroizing::new(packet)
            }
            #[cfg(all(windows, feature = "windows-b2"))]
            IncomeSource::RetainedBatch(paths) => {
                ensure!(
                    paths.len() > 1
                        && paths.len() <= budget.max_transactions
                        && self.transaction < paths.len(),
                    "invalid protected payment batch"
                );
                let mut packets = Vec::with_capacity(paths.len());
                let mut remaining = budget.max_bytes;
                for path in paths {
                    ensure!(
                        path.is_absolute() && path.extension().is_some_and(|ext| ext == "payment"),
                        "expected protected B2 payment files"
                    );
                    let raw = crate::enrollment_reward::read_protected_packet(path)?;
                    ensure!(
                        raw.len() <= budget.max_transaction_bytes
                            && PrivateNovTransactionV1::has_wire_tag(&raw),
                        "invalid retained payment row"
                    );
                    remaining = remaining
                        .checked_sub(raw.len())
                        .context("payment batch too large")?;
                    packets.push(raw);
                }
                let rows: Vec<&[u8]> = packets.iter().map(|raw| raw.as_slice()).collect();
                resolver.verify_retained_private_batch(
                    &rows,
                    self.parent,
                    (self.transaction, self.signed_packet_sha256),
                    profile,
                    budget,
                    session,
                )?;
                // No reopening of mutable files between replay and decryption.
                packets.swap_remove(self.transaction)
            }
            #[cfg(all(windows, feature = "windows-b2"))]
            IncomeSource::RetainedPayment(path) => {
                ensure!(
                    path.extension().is_some_and(|ext| ext == "payment"),
                    "expected a protected B2 payment file"
                );
                let packet = crate::enrollment_reward::read_protected_packet(path)?;
                ensure!(
                    PrivateNovTransactionV1::has_wire_tag(&packet),
                    "invalid protected B2 payment"
                );
                resolver.verify_retained_private_payment(
                    &packet,
                    self.parent,
                    (self.transaction, self.signed_packet_sha256),
                    profile,
                    budget,
                    session,
                )?;
                packet
            }
        };
        let holding = recover_archive_output(resolver, local, &at, &packet, self.output)?;
        ensure!(
            holding.note.opening().amount == self.expected_atoms,
            "received amount mismatch"
        );
        Ok(holding)
    }
}

fn recover_archive_output(
    resolver: &mut InstalledNovRecipientState,
    local: &ExistingAccountView<'_>,
    at: &CertifiedNovRecipientAuthority,
    packet: &[u8],
    output: usize,
) -> Result<RecoveredHolding> {
    let holding = recover_holding(resolver, local.account, local.viewing, packet, output)?;
    let current = &holding.authority;
    ensure!(
        current.chain_id == at.chain_id
            && current.genesis == at.genesis
            && current.height == at.height
            && current.block_hash == at.block_hash
            && current.state_root == at.state_root
            && current.authorization_epoch == at.authorization_epoch
            && current.management_key_ref == at.management_key_ref,
        "wallet head or account changed while recovering archived payment"
    );
    Ok(holding)
}

/// One untrusted encrypted delivery. Use payment slots or detached native outputs;
/// the caller supplies only material already available in its local wallet.
pub struct LocalRecoveryBody<'a> {
    pub output: novovm_protocol::private_nov::PrivateNovOutputV1,
    /// Detached recovery ciphertext or a complete paid enrollment envelope.
    pub ciphertext: &'a [u8],
}

impl<'a> LocalRecoveryBody<'a> {
    /// Select the applicant slot locally. Only the certified inventory read
    /// below can establish its provenance, opening and unspent status.
    pub fn first_reward(raw: &'a [u8]) -> Result<Self> {
        Self::select_reward(raw, 0, true)
    }

    /// Select the original applicant output at the expected paid prefix.
    /// Inventory reads still require a matching certified issuance record.
    pub fn enrollment_reward(raw: &'a [u8], prior_count: u64) -> Result<Self> {
        Self::select_reward(raw, prior_count, false)
    }

    fn select_reward(raw: &'a [u8], prior_count: u64, first_only: bool) -> Result<Self> {
        use novovm_protocol::native_economics::reward::packet;
        use novovm_protocol::nov_network::{CHAIN_ID, GENESIS};
        ensure!(
            packet::is_packet(raw) && packet::bounded_wire(raw),
            "invalid enrollment envelope"
        );
        let parsed = packet::decode(raw)?;
        ensure!(
            parsed.recovery_proofs.is_some()
                && parsed.context.prior_count == prior_count
                && parsed.context.position.height >= 2
                // A batch can assign several positions at one height. The
                // resolver authenticates the spent ticket before crediting.
                && ((parsed.context.position.index == 0
                    && prior_count <= parsed.context.position.height - 2)
                    || (!first_only && (parsed.context.chain, parsed.context.genesis) == (CHAIN_ID, GENESIS))),
            "expected enrollment prefix and recovery proofs"
        );
        Ok(Self {
            output: parsed.outputs[0],
            ciphertext: raw,
        })
    }
}

/// Local diagnostics for the explicitly selected deliveries only. No account,
/// commitment, amount, nullifier, state hash or secret path belongs in telemetry.
#[derive(Default)]
pub struct RecoveryDepths {
    pub certified_height: u64,
    pub by_depth: std::collections::BTreeMap<usize, usize>,
    pub fits_current_geometry: usize,
}

impl RecoveryDepths {
    fn record(&mut self, depth: usize, fits: bool) {
        *self.by_depth.entry(depth).or_default() += 1;
        self.fits_current_geometry += usize::from(fits);
    }
}

/// Re-open each supplied output under one verified local UCA asset account and head.
/// Fail the entire read on any stale, missing, spent or repeated delivery. Never
/// equate an error with zero funds. Excess path depth remains visible in the
/// histogram; this read neither truncates a branch nor grants permission to pay.
pub fn diagnose_recovery_depths(
    resolver: &mut InstalledNovRecipientState,
    account: &AccountId,
    viewing: &NovNoteViewingKeyV1,
    chain_id: u64,
    genesis: &[u8; 32],
    deliveries: &[LocalRecoveryBody<'_>],
) -> Result<RecoveryDepths> {
    inspect_inventory(deliveries, None, |body| {
        recover_native_output(
            resolver,
            account,
            viewing,
            chain_id,
            genesis,
            body.output,
            body.ciphertext,
        )
    })
    .map(|(stats, _)| stats)
}

/// Local UI projection of the supplied verified unspent notes only. Missing
/// history cannot be treated as zero. Never persist as a spendable balance.
pub struct ViewedInventory {
    pub certified_height: u64,
    pub state_root: [u8; 32],
    pub note_count: usize,
    pub verified_atoms: u128,
}

/// No identity secret, payment approval or signing callback is accepted.
/// The host unlocks the account's view key and supplies its signed credential.
pub fn view_existing_inventory(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    local: &ExistingAccountView<'_>,
    deliveries: &[LocalRecoveryBody<'_>],
) -> Result<ViewedInventory> {
    let at = checked_existing_view(resolver, verifier, local)?;
    let pinned = (
        at.height,
        at.block_hash,
        at.state_root,
        at.authorization_epoch,
        at.management_key_ref,
    );
    let (_, verified_atoms) = inspect_inventory(deliveries, Some(pinned), |body| {
        if body.ciphertext.len() == crate::private_recovery::RECOVERY_BYTES {
            return recover_native_output(
                resolver,
                local.account,
                local.viewing,
                local.chain_id,
                local.genesis,
                body.output,
                body.ciphertext,
            );
        }
        // No fallback to detached recovery if the issuance check fails.
        let holding = recover_paid_enrollment(resolver, verifier, local, body.ciphertext, None)?;
        ensure!(
            holding.note.output == body.output,
            "reward envelope was relabelled"
        );
        Ok(holding)
    })?;
    Ok(ViewedInventory {
        certified_height: at.height,
        state_root: at.state_root,
        note_count: deliveries.len(),
        verified_atoms,
    })
}

type InventoryHead = (u64, [u8; 32], [u8; 32], u64, [u8; 32]);

#[derive(Default)]
struct VerifiedTotals {
    nullifiers: std::collections::BTreeSet<[u8; 32]>,
    atoms: u128,
}

impl VerifiedTotals {
    fn add(&mut self, nullifier: [u8; 32], amount: u128) -> Result<()> {
        let next = self
            .atoms
            .checked_add(amount)
            .context("NOV inventory amount overflow")?;
        ensure!(
            self.nullifiers.insert(nullifier),
            "repeated local nullifier"
        );
        self.atoms = next;
        Ok(())
    }
}

fn inspect_inventory(
    deliveries: &[LocalRecoveryBody<'_>],
    pinned: Option<InventoryHead>,
    mut recover: impl FnMut(&LocalRecoveryBody<'_>) -> Result<RecoveredHolding>,
) -> Result<(RecoveryDepths, u128)> {
    use std::collections::BTreeSet;
    ensure!(!deliveries.is_empty(), "no local recovery bodies supplied");
    let mut stats = RecoveryDepths::default();
    let mut head = pinned;
    let mut totals = VerifiedTotals::default();
    let mut commitments = BTreeSet::new();
    for body in deliveries {
        ensure!(
            commitments.insert(body.output.note_commitment),
            "repeated local output"
        );
        let recovered = recover(body)?;
        let at = &recovered.authority;
        let observed = (
            at.height,
            at.block_hash,
            at.state_root,
            at.authorization_epoch,
            at.management_key_ref,
        );
        ensure!(
            *head.get_or_insert(observed) == observed,
            "certified head changed during diagnostics"
        );
        totals.add(recovered.nullifier, recovered.note.opening().amount)?;
        stats.certified_height = at.height;
        stats.record(recovered.path_depth, recovered.fits_uca32_input());
    }
    Ok((stats, totals.atoms))
}

#[cfg(test)]
mod tests {
    use super::validate_slots;

    #[test]
    fn first_reward_rejects_truncated_or_detached_input() {
        for raw in [
            b"NUIR\x08A".as_slice(),
            b"NUIR\x07A",
            &[0; crate::private_recovery::RECOVERY_BYTES],
        ] {
            assert!(super::LocalRecoveryBody::first_reward(raw).is_err());
        }
    }

    #[test]
    fn viewing_totals_reject_replay_and_overflow_without_partial_addition() {
        let mut totals = super::VerifiedTotals::default();
        totals.add([1; 32], 49).unwrap();
        assert!(totals.add([1; 32], 49).is_err());
        assert!(totals.add([2; 32], u128::MAX).is_err());
        totals.add([2; 32], 1).unwrap();
        assert_eq!(totals.atoms, 50);
        assert_eq!(totals.nullifiers.len(), 2);
    }

    #[test]
    fn diagnostics_keep_full_depth_and_separate_geometry_counts() {
        let mut stats = super::RecoveryDepths::default();
        stats.record(5, true);
        stats.record(5, false);
        stats.record(6, false);
        stats.record(256, false);
        assert_eq!(stats.fits_current_geometry, 1);
        assert_eq!(
            stats.by_depth.into_iter().collect::<Vec<_>>(),
            [(5, 2), (6, 1), (256, 1)]
        );
    }

    #[test]
    fn local_slot_selection_is_bounded_unique_and_nonempty() {
        assert!(validate_slots([]).is_err());
        assert!(validate_slots([0, 1, 0]).is_err());
        assert!(validate_slots([3]).is_err());
        assert!(validate_slots([usize::MAX]).is_err());
        assert!(validate_slots([2, 0]).is_ok());
        assert!(validate_slots([1]).is_ok());
    }
}
