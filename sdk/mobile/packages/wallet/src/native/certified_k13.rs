//! Isolated export only. This module never prepares a network submission.
use super::*;
#[cfg(all(windows, feature = "windows-b2"))]
pub mod windows;
use anyhow::ensure;
use novovm_exec::{nov_payment_proof::NovWalletInputPath, pq_signature::MldsaRuntime};
use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
use novovm_protocol::private_nov::PrivateNovNoteWitnessV1;
use zeroize::Zeroize;

/// Opaque: only the local directory and current controller checks can create it.
pub struct CertifiedRecipientNote {
    note: crate::PreparedPrivateNote,
    parent: (u64, [u8; 32], u64, [u8; 32], [u8; 32]),
}

fn anchor(p: &PrivateNovPublicInputsV1) -> (u64, [u8; 32], u64, [u8; 32], [u8; 32]) {
    (
        p.chain_id,
        p.genesis,
        p.anchor_height,
        p.anchor_block_hash,
        p.anchor_state_root,
    )
}

impl CertifiedRecipientNote {
    pub fn witness(&self) -> PrivateNovNoteWitnessV1<'_> {
        self.note.witness()
    }
}

/// Only anchor fields are used before output construction. The signed viewing
/// claim comes over a private channel. Never encrypt to an enrollment key.
pub fn prepare_recipient(
    directory: &InstalledUcaAuthority,
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    parent: &PrivateNovPublicInputsV1,
    economic_pin: [u8; 32],
    number: &str,
    recipient: &crate::SignedNovViewingKey<'_>,
    amount: u128,
) -> Result<CertifiedRecipientNote> {
    let opening = directory.resolve_receiving_at_parent(number, parent)?;
    ensure!(
        opening.account.as_bytes().len() == novovm_protocol::private_nov_k13::RECIPIENT_BYTES,
        "NOV receiving account cannot be represented by the selected K13 suite"
    );
    ensure!(
        recipient.claim.account == opening.account,
        "different receiving account"
    );
    let (current, _, _) =
        resolver.current_view_at(economic_pin, parent.anchor_state_root, recipient.claim)?;
    ensure!(
        current.chain_id == parent.chain_id
            && current.genesis == parent.genesis
            && current.height == parent.anchor_height
            && current.block_hash == parent.anchor_block_hash
            && current.state_root == parent.anchor_state_root,
        "NOV controller and enrollment snapshots differ"
    );
    let expected = crate::ExpectedNovRecipientAuthority {
        chain_id: current.chain_id,
        genesis: &current.genesis,
        account: &opening.account,
        active: current.active,
        authorization_epoch: current.authorization_epoch,
        management_key_ref: current.management_key_ref,
    };
    let note = crate::prepare_private_note(verifier, &expected, recipient, amount)?;
    Ok(CertifiedRecipientNote {
        note,
        parent: anchor(parent),
    })
}

/// Independent local controller approval plus a distinct single-use signer.
/// Neither a successful proof nor this local check is a network asset receipt.
#[allow(clippy::too_many_arguments)]
pub fn export_from_installed_state(
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    verifier: &MldsaRuntime,
    public: PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    approval: &PrivateNovPaymentApproval<'_>,
    recipient: &CertifiedRecipientNote,
    witness: &LocalPrivateNovWitness<'_>,
    one_time_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<Vec<u8>> {
    export_with_signers(
        resolver,
        sessions,
        verifier,
        public,
        profile,
        approval.intent,
        approval.public_key,
        recipient,
        witness,
        one_time_public_key,
        |_, _, _| Ok(*approval.signature),
        sign,
    )
}

/// Native host callback for the protected controller. The host must review
/// this intent, authenticate locally and refuse any other signing context.
/// No caller-supplied byte string is forwarded to either key.
#[allow(clippy::too_many_arguments)]
pub fn export_with_signers(
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    verifier: &MldsaRuntime,
    public: PrivateNovPublicInputsV1,
    profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
    intent: &AssetSpendIntentV3,
    controller_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    recipient: &CertifiedRecipientNote,
    witness: &LocalPrivateNovWitness<'_>,
    one_time_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    authorize: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<Vec<u8>> {
    let prepared = prepare_offline_payment(resolver, public, profile, intent, recipient, witness)?;
    export_prepared(
        resolver,
        sessions,
        verifier,
        prepared,
        controller_public_key,
        one_time_public_key,
        authorize,
        sign,
    )
}

/// Local, single use and non-serializable. The payment, intent, policy and
/// ordered witness cannot be replaced between prefetch and confirmation.
/// Drop on cancellation or logout. No key seed, approval or spend reservation
/// is obtained during prefetch.
pub struct PreparedOfflinePayment<'a> {
    public: PrivateNovPublicInputsV1,
    profile: (&'a PrivateNovPaymentRules<'a>, &'a dyn PaymentAuthority),
    intent: &'a AssetSpendIntentV3,
    witness: &'a LocalPrivateNovWitness<'a>,
    request: Zeroizing<Vec<u8>>,
    paths: novovm_node::native_pipeline::service::network::CertifiedNovSpendPaths,
}

fn require_offline_shape(input_count: usize, output_count: usize) -> Result<()> {
    ensure!(
        input_count == 1 && output_count == 3,
        "K13 offline export requires one input and three outputs"
    );
    Ok(())
}

pub(super) fn b2_wallet_capacity(rules: &PrivateNovPaymentRules<'_>) -> Result<u16> {
    use novovm_protocol::private_nov_b2 as b2;
    let depth = rules
        .b2_capacity()
        .context("unresolved B2 parent capacity")?;
    ensure!(
        rules.requires_b2_grant() && (depth == b2::MAX_PATH_DEPTH || b2::is_adaptive_depth(depth)),
        "unsupported B2 wallet capacity"
    );
    Ok(depth)
}

fn require_b2_geometry(
    geometry: &novovm_exec::nov_payment_proof::NovPaymentVerificationGeometry<'_>,
    depth: u16,
) -> Result<()> {
    ensure!(
        geometry.input_path_depths == [depth]
            && geometry.controller_depths == [depth; 2]
            && geometry.payer_bytes == 32
            && geometry.recipient_bytes == 32
            && geometry.outputs == 3,
        "B2 requires matching certified payment rules"
    );
    Ok(())
}

/// Read all authenticated material during payment review, before entering
/// either signing callback. Generic multi-input spend APIs remain separate.
pub fn prepare_offline_payment<'a>(
    resolver: &mut InstalledNovRecipientState,
    public: PrivateNovPublicInputsV1,
    profile: (&'a PrivateNovPaymentRules<'a>, &'a dyn PaymentAuthority),
    intent: &'a AssetSpendIntentV3,
    recipient: &CertifiedRecipientNote,
    witness: &'a LocalPrivateNovWitness<'a>,
) -> Result<PreparedOfflinePayment<'a>> {
    require_offline_shape(public.nullifiers.len(), public.outputs.len())?;
    let (rules, activation) = profile;
    let payment = witness.payment;
    let selected = payment
        .produced
        .get(payment.recipient_index)
        .context("missing NOV recipient")?;
    ensure!(
        anchor(&public) == recipient.parent
            && selected.output == recipient.note.output
            && selected.recovery_ciphertext == recipient.note.recovery_ciphertext,
        "NOV recipient output or parent changed"
    );
    let paths = resolver.read_private_spend_proof_paths(
        &public,
        intent,
        payment.consumed,
        rules,
        activation,
    )?;
    let (geometry, fee) = rules.wallet_parameters(&public)?;
    // A short note can fit several suites. Select only the certified geometry
    // before requesting either local signature, never by observed note depth.
    if rules.requires_b2_grant() {
        let depth = b2_wallet_capacity(rules)?;
        require_b2_geometry(geometry, depth)?;
        let slots = usize::from(depth);
        ensure!(
            matches!(paths.notes.as_slice(), [path] if path.len() == slots)
                && paths.controller_length.len() == slots
                && paths.controller_page.len() == slots,
            "B2 witness padding differs from the certified parent"
        );
    } else {
        require_uca32_geometry(geometry)?;
    }
    fee.check_private_witness(intent, payment)?;
    let request = Zeroizing::new(public.checked_private_signing_bytes(intent, payment)?);
    Ok(PreparedOfflinePayment {
        public,
        profile,
        intent,
        witness,
        request,
        paths,
    })
}

/// Delegate the entire input note to a protected one-time key. This consumes
/// the review: after the grant finalizes the payment needs a fresh parent.
/// The wallet must retain the secret opening and the delegated key locally.
pub fn sign_note_grant(
    resolver: &mut InstalledNovRecipientState,
    verifier: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    controller: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    one_time: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    salt: &[u8; 32],
    authorize: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<novovm_protocol::private_nov_b2::NoteGrant> {
    use novovm_protocol::{
        private_nov_b2 as b2,
        uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3},
    };
    let intent = prepared.intent;
    intent.validate()?;
    ensure!(
        intent.authority == AssetSpendAuthorityV3::Controller
            && intent.authority_update.is_none()
            && intent.recipient_creation.is_none()
            && verifier.parameters() == novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65
            && spend_key_ref_v1(controller)? == intent.spend_key_ref
            && one_time.iter().any(|&b| b != 0),
        "B2 requires a current controller and a distinct delegated key"
    );
    let [note] = prepared.witness.payment.consumed else {
        anyhow::bail!("B2 requires one note")
    };
    let delegated = spend_key_ref_v1(one_time)?;
    let key = b2::grant_key(intent, &note.output.note_commitment, &delegated, salt)
        .map_err(anyhow::Error::msg)?;
    let message = b2::grant_value(intent, &key);
    let (rules, activation) = prepared.profile;
    ensure!(rules.requires_b2_grant(), "B2 delegation not activated");
    resolver.require_new_b2_grant(
        &prepared.public,
        intent,
        &note.output.note_commitment,
        &delegated,
        salt,
        (rules, activation),
    )?;
    let signature = authorize(controller, b2::APPROVAL_CONTEXT, &message)?;
    verifier.verify(controller, &message, b2::APPROVAL_CONTEXT, &signature)?;
    resolver.require_new_b2_grant(
        &prepared.public,
        intent,
        &note.output.note_commitment,
        &delegated,
        salt,
        (rules, activation),
    )?;
    Ok(b2::NoteGrant {
        payer: intent.payer.as_slice().try_into()?,
        epoch: intent.authorization_epoch,
        commitment: key[b2::GRANT_PREFIX.len()..].try_into()?,
        controller: *controller,
        signature,
    })
}

/// Revalidate against the latest locally certified head. An expired, advanced
/// or replaced head must fail before either signer runs. No automatic rebase.
#[allow(clippy::too_many_arguments)]
pub fn export_prepared(
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    verifier: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    controller_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    one_time_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    authorize: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
) -> Result<Vec<u8>> {
    export_with_delegation(
        resolver,
        sessions,
        verifier,
        prepared,
        controller_public_key,
        one_time_public_key,
        authorize,
        sign,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn export_with_delegation(
    resolver: &mut InstalledNovRecipientState,
    sessions: PrivatePaymentProofSessions<'_>,
    verifier: &MldsaRuntime,
    prepared: PreparedOfflinePayment<'_>,
    controller_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    one_time_public_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
    authorize: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
    sign: impl FnOnce(
        &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        &'static [u8],
        &[u8],
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
    grant_salt: Option<&[u8; 32]>,
) -> Result<Vec<u8>> {
    let PreparedOfflinePayment {
        public,
        profile: (rules, activation),
        intent,
        witness,
        request,
        paths,
    } = prepared;
    let payment = witness.payment;
    let (_, fee) = rules.wallet_parameters(&public)?;
    ensure!(
        rules.requires_b2_grant() == grant_salt.is_some(),
        "wallet proof profile differs from certified rules"
    );
    let b2 = if let Some(salt) = grant_salt {
        let depth = b2_wallet_capacity(rules)?;
        sessions.prover.require_b2_prover_for_depth(depth)?;
        sessions.verifier.require_b2_depth(depth)?;
        Some((salt, depth))
    } else {
        sessions.prover.require_k13_prover()?;
        sessions.verifier.require_k13()?;
        None
    };
    ensure!(
        novovm_protocol::uca_spend::spend_key_ref_v1(controller_public_key)?
            == intent.spend_key_ref,
        "wrong controller key"
    );
    let [path] = paths.notes.as_slice() else {
        anyhow::bail!("expected one certified input")
    };
    let seed = witness.viewing_key.protected_seed();
    let input = NovWalletInputPath {
        nullifier_seed: &seed,
        state_path: path,
    };
    if let Some((_, depth)) = b2 {
        NovPaymentProofSession::check_b2_wallet_shape_at(
            intent,
            one_time_public_key,
            payment,
            &input,
            depth,
        )?;
    } else {
        NovPaymentProofSession::check_k13_wallet_shape(
            intent,
            one_time_public_key,
            payment,
            &input,
        )?;
    }
    let spent = &payment.consumed[0];
    let key = witness.viewing_key.nullifier_key(
        public.chain_id,
        &public.genesis,
        &spent.opening.owner,
    )?;
    ensure!(
        payment.input_nullifier_keys == [&*key],
        "NOV nullifier key mismatch"
    );
    let mut recovered = crate::recover_private_note(
        public.chain_id,
        &public.genesis,
        &spent.opening.owner,
        witness.viewing_key,
        &spent.output,
        spent.recovery_ciphertext,
    )?;
    let matches = recovered.owner == spent.opening.owner
        && recovered.amount == spent.opening.amount
        && recovered.blinding == spent.opening.blinding
        && recovered.nullifier_key_commitment == spent.opening.nullifier_key_commitment;
    recovered.amount.zeroize();
    recovered.blinding.zeroize();
    recovered.nullifier_key_commitment.zeroize();
    ensure!(matches, "NOV recovered input differs from approved opening");
    let grant;
    let delegation = if let Some((salt, depth)) = b2 {
        grant = resolver.read_b2_grant_path(
            &public,
            intent,
            &spent.output.note_commitment,
            &novovm_protocol::uca_spend::spend_key_ref_v1(one_time_public_key)?,
            salt,
            (rules, activation),
        )?;
        let delegation = novovm_exec::nov_payment_proof::B2DelegationPaths {
            depth,
            recovery: paths.controller_recovery,
            length: &paths.controller_length,
            page: &paths.controller_page,
            salt,
            grant: &grant,
        };
        delegation.check_paths()?;
        Some(delegation)
    } else {
        None
    };
    let signature = Zeroizing::new(authorize_current(
        resolver.verify_private_spend_profile(&public, rules, activation),
        request,
        |bytes| {
            authorize(
                controller_public_key,
                novovm_protocol::private_nov::PRIVATE_NOV_SPEND_CONTEXT_V1,
                bytes,
            )
        },
    )?);
    PrivateNovPaymentApproval {
        intent,
        public_key: controller_public_key,
        signature: &signature,
    }
    .verify_local(verifier, &public, fee, payment)?;
    #[cfg(not(feature = "k13-uca32"))]
    drop(signature);
    resolver.verify_private_spend_profile(&public, rules, activation)?;
    let limit = PacketBudget::default().max_transaction_bytes;
    let digest = public.digest()?;
    if let Some(delegation) = delegation {
        use novovm_exec::nov_payment_proof::NovK13WalletApproval;
        use novovm_protocol::{private_nov_b2 as b2, private_nov_k13::statement};
        let policy = fee.digest(public.chain_id, &public.genesis, &public.effect_contract)?;
        let message = statement(&public, &policy, one_time_public_key)?;
        let signature = Zeroizing::new(sign(one_time_public_key, b2::SPEND_CONTEXT, &message)?);
        resolver.verify_private_spend_profile(&public, rules, activation)?;
        let approval = NovK13WalletApproval {
            intent,
            public_key: one_time_public_key,
            signature: &signature,
        };
        let proof = sessions.prover.prove_wallet_relation(
            &public,
            fee,
            &approval,
            payment,
            &input,
            Some(&delegation),
        )?;
        let bytes = PrivateNovTransactionV1 {
            public,
            proof: &proof,
            recovery_ciphertexts: payment
                .produced
                .iter()
                .map(|n| n.recovery_ciphertext)
                .collect(),
        }
        .encode(limit)?;
        let tx = PrivateNovTransactionV1::decode(&bytes, limit)?;
        ensure!(
            tx.public.digest()? == digest
                && sessions
                    .verifier
                    .verify_b2_delegated_at(&tx, &policy, delegation.depth)?
                    == message[64..],
            "B2 signed export differs"
        );
        resolver.verify_private_spend_profile(&tx.public, rules, activation)?;
        return Ok(bytes);
    }
    let bytes = crate::export_k13_offline_payment(
        sessions.prover,
        crate::K13OfflinePayment {
            public,
            intent,
            fee,
            witness: payment,
            input: &input,
            one_time_public_key,
        },
        limit,
        sign,
    )?;
    let tx = PrivateNovTransactionV1::decode(&bytes, limit)?;
    ensure!(
        tx.public.digest()? == digest,
        "NOV exported payment changed"
    );
    #[cfg(feature = "k13-uca32")]
    {
        resolver.review_uca32_export(
            verifier,
            &bytes,
            intent,
            controller_public_key,
            &signature,
            payment,
            rules,
            activation,
        )?;
        drop(signature);
    }
    sessions.verifier.verify_k13_offline(&tx, fee)?;
    resolver.verify_private_spend_profile(&tx.public, rules, activation)?;
    Ok(bytes)
}

// The read and the signing callback run synchronously. Consume the request
// even if the state went stale or the protected signer refused approval.
fn authorize_current<T>(
    current: Result<()>,
    request: Zeroizing<Vec<u8>>,
    authorize: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<T> {
    current?;
    authorize(&request)
}

#[cfg(test)]
#[test]
fn expired_offline_review_cannot_reach_the_signer() {
    let result: Result<()> = authorize_current(
        Err(anyhow::anyhow!("certified parent advanced during approval")),
        Zeroizing::new(Vec::new()),
        |_| panic!("stale approval reached signer"),
    );
    assert!(result.is_err());
}

#[cfg(test)]
#[test]
fn offline_shape_never_truncates_multiple_inputs_or_outputs() {
    assert!(require_offline_shape(1, 3).is_ok());
    for (inputs, outputs) in [(0, 3), (2, 3), (1, 2), (1, 4)] {
        assert!(require_offline_shape(inputs, outputs).is_err());
    }
}

fn require_uca32_geometry(
    geometry: &novovm_exec::nov_payment_proof::NovPaymentVerificationGeometry<'_>,
) -> Result<()> {
    use novovm_protocol::private_nov_k13::{MAX_PATH_DEPTH, UCA32};
    if UCA32 {
        ensure!(
            geometry.payer_bytes == 32
                && geometry.recipient_bytes == 32
                && geometry.outputs == 3
                && geometry.input_path_depths == [MAX_PATH_DEPTH],
            "authenticated UCA asset profile does not match the compiled wallet suite"
        );
    }
    Ok(())
}

#[cfg(all(test, feature = "k13-uca32"))]
#[test]
fn b2_geometry_must_match_the_whole_parent_tier() {
    use novovm_exec::nov_payment_proof::NovPaymentVerificationGeometry;
    use novovm_protocol::private_nov_b2::{ADAPTIVE_DEPTHS, MAX_PATH_DEPTH};
    for depth in std::iter::once(MAX_PATH_DEPTH).chain(ADAPTIVE_DEPTHS) {
        let other = if depth == MAX_PATH_DEPTH {
            ADAPTIVE_DEPTHS[0]
        } else {
            MAX_PATH_DEPTH
        };
        let mut geometry = NovPaymentVerificationGeometry {
            payer_bytes: 32,
            recipient_bytes: 32,
            outputs: 3,
            input_path_depths: &[depth],
            controller_depths: [depth; 2],
        };
        assert!(require_b2_geometry(&geometry, depth).is_ok());
        assert!(require_b2_geometry(&geometry, other).is_err());
        for mixed in [[depth, other], [other, depth], [other, other]] {
            geometry.controller_depths = mixed;
            assert!(require_b2_geometry(&geometry, depth).is_err());
        }
    }
}

#[cfg(all(test, feature = "k13-uca32"))]
#[test]
fn certified_geometry_cannot_select_another_suite() {
    use novovm_exec::nov_payment_proof::NovPaymentVerificationGeometry;
    use novovm_protocol::private_nov_k13::MAX_PATH_DEPTH;
    let mut shape = NovPaymentVerificationGeometry {
        payer_bytes: 32,
        recipient_bytes: 32,
        outputs: 3,
        input_path_depths: &[MAX_PATH_DEPTH],
        controller_depths: [0, 0],
    };
    assert!(require_uca32_geometry(&shape).is_ok());
    for depths in [&[][..], &[5], &[6], &[7], &[5, 6]] {
        shape.input_path_depths = depths;
        assert_eq!(
            require_uca32_geometry(&shape).is_ok(),
            depths == [MAX_PATH_DEPTH]
        );
    }
    shape.input_path_depths = &[MAX_PATH_DEPTH];
    shape.recipient_bytes = 20;
    assert!(require_uca32_geometry(&shape).is_err());
    shape.recipient_bytes = 32;
    shape.outputs = 2;
    assert!(require_uca32_geometry(&shape).is_err());
}

/// Build all three encrypted outputs from one recovered input and one certified parent.
/// Borrow the proof witness only during local review. After grant finality the caller
/// must recover the same note again at the new root.
pub struct B2Transfer<'a> {
    pub input: &'a funding::RecoveredHolding,
    pub viewing: &'a crate::NovNoteViewingKeyV1,
    pub payer: &'a crate::SignedNovViewingKey<'a>,
    pub recipient: &'a crate::SignedNovViewingKey<'a>,
    pub treasury: &'a crate::SignedNovViewingKey<'a>,
    pub number: &'a str,
    pub amount: u128,
    pub max_fee: u128,
    pub nonce: u64,
    pub economic_pin: [u8; 32],
}

impl B2Transfer<'_> {
    pub fn review<T>(
        &self,
        directory: &InstalledUcaAuthority,
        resolver: &mut InstalledNovRecipientState,
        verifier: &MldsaRuntime,
        profile: (&PrivateNovPaymentRules<'_>, &dyn PaymentAuthority),
        finish: impl FnOnce(&mut InstalledNovRecipientState, PreparedOfflinePayment<'_>) -> Result<T>,
    ) -> Result<T> {
        use novovm_protocol::{
            native_arithmetic::bounded_proportional_fee,
            private_nov::{
                private_nov_note_nullifier_v1, PrivateNovFeeOutputV1, PrivateNovPaymentWitnessV1,
            },
            uca_spend::{AssetSpendAuthorityV3, NATIVE_NOV_ASSET},
        };
        let at = &self.input.authority;
        ensure!(
            self.input.fits_b2_input(profile.0)
                && at.active
                && self.payer.claim.account == at.account
                && self.viewing.public_key() == self.payer.claim.viewing_public_key
                && self.amount > 0,
            "invalid B2 input or controller"
        );
        let nk = self
            .viewing
            .nullifier_key(at.chain_id, &at.genesis, &at.account)?;
        let nullifier =
            private_nov_note_nullifier_v1(at.chain_id, &at.genesis, &self.input.note.output, &nk);
        ensure!(nullifier == self.input.nullifier, "different B2 note");
        let mut public = PrivateNovPublicInputsV1 {
            chain_id: at.chain_id,
            genesis: at.genesis,
            anchor_height: at.height,
            anchor_block_hash: at.block_hash,
            anchor_state_root: at.state_root,
            effect_contract: profile.0.effect_contract(),
            nullifiers: vec![nullifier],
            outputs: vec![],
        };
        resolver.verify_private_spend_profile(&public, profile.0, profile.1)?;
        let (_, fee) = profile.0.wallet_parameters(&public)?;
        let charge = bounded_proportional_fee(
            self.amount,
            fee.rate_bps.into(),
            fee.round_up,
            fee.minimum,
            fee.maximum,
        );
        ensure!(
            charge <= self.max_fee
                && novovm_protocol::private_nov::private_nov_owner_reference(
                    &self.treasury.claim.account
                ) == fee.vault,
            "B2 fee exceeds approval or wrong vault"
        );
        let change = self
            .input
            .note
            .opening()
            .amount
            .checked_sub(self.amount)
            .and_then(|v| v.checked_sub(charge))
            .filter(|v| *v > 0)
            .context("insufficient B2 change")?;
        let recipient = prepare_recipient(
            directory,
            resolver,
            verifier,
            &public,
            self.economic_pin,
            self.number,
            self.recipient,
            self.amount,
        )?;
        let mut output = |signed: &crate::SignedNovViewingKey<'_>, amount| {
            let (current, _, _) =
                resolver.current_view_at(self.economic_pin, at.state_root, signed.claim)?;
            ensure!(
                (
                    current.chain_id,
                    current.genesis,
                    current.height,
                    current.block_hash,
                    current.state_root
                ) == anchor(&public),
                "B2 output parent changed"
            );
            crate::prepare_private_note(
                verifier,
                &crate::ExpectedNovRecipientAuthority {
                    chain_id: at.chain_id,
                    genesis: &at.genesis,
                    account: &signed.claim.account,
                    active: current.active,
                    authorization_epoch: current.authorization_epoch,
                    management_key_ref: current.management_key_ref,
                },
                signed,
                amount,
            )
        };
        let remainder = output(self.payer, change)?;
        let vault = output(self.treasury, charge)?;
        let produced = [recipient.witness(), remainder.witness(), vault.witness()];
        public.outputs = produced.iter().map(|n| n.output).collect();
        let next = at.height.checked_add(1).context("height overflow")?;
        let intent = AssetSpendIntentV3 {
            authority: AssetSpendAuthorityV3::Controller,
            chain_id: at.chain_id,
            genesis: at.genesis,
            payer: at.account.as_bytes().to_vec(),
            recipient: self.recipient.claim.account.as_bytes().to_vec(),
            asset: NATIVE_NOV_ASSET,
            amount: self.amount,
            max_fee: charge,
            nonce: self.nonce,
            not_before_height: next,
            expires_at_height: next.checked_add(1).context("expiry overflow")?,
            authority_update: None,
            recipient_creation: None,
            authorization_epoch: at.authorization_epoch,
            spend_key_ref: at.management_key_ref,
        };
        let payment = PrivateNovPaymentWitnessV1 {
            consumed: &[self.input.note.witness()],
            input_nullifier_keys: &[&nk],
            produced: &produced,
            recipient_index: 0,
            fee_outputs: &[PrivateNovFeeOutputV1 {
                index: 2,
                recipient: &self.treasury.claim.account,
                amount: charge,
            }],
        };
        let witness = LocalPrivateNovWitness {
            payment: &payment,
            viewing_key: self.viewing,
        };
        let prepared =
            prepare_offline_payment(resolver, public, profile, &intent, &recipient, &witness)?;
        finish(resolver, prepared)
    }
}
