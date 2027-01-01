//! Sender-side preparation for the detached NVRWD001 proof.
//! The node must separately authenticate the ordered prefix, registration and
//! current authorities. This helper cannot approve admission or issuance.
use crate::{
    private_recovery::prepare_reward_pair, ExpectedNovRecipientAuthority, PreparedPrivateNote,
    SignedNovViewingKey,
};
use anyhow::{ensure, Result};
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_protocol::native_economics::{
    enrollment_amounts,
    reward::{Delivery, RewardContext, RewardStatement},
    EnrollmentFeeSource,
};
use zeroize::Zeroizing;

/// Completed AOEM outputs in applicant, treasury order. No opening or private
/// key is serialized. Obtain the economic pin, context and both authorities
/// independently from the same authenticated parent, never from an envelope.
pub struct EnrollmentRewardPacket<'a> {
    pub request: &'a [u8],
    pub recipients: [SignedNovViewingKey<'a>; 2],
    pub frame: &'a [u8],
    pub recovery_proofs: [&'a [u8]; 2],
}

impl EnrollmentRewardPacket<'_> {
    /// Assemble NUIR08 without re-encoding the signed NUIR06 request.
    /// Both verification callbacks must use the host's pinned AOEM verifier.
    /// The returned bytes grant no admission, finality or spending privilege.
    pub fn assemble(
        &self,
        owner: &novovm_exec::AoemExecFacade,
        context: &RewardContext,
        economic_pin: [u8; 32],
        authorities: [&ExpectedNovRecipientAuthority<'_>; 2],
        verify_pair: impl FnOnce(&[u8; 647], u64, &[u8; 27968]) -> Result<bool>,
        mut verify_recovery: impl FnMut(&[u128; 13], &[u8]) -> Result<bool>,
    ) -> Result<Vec<u8>> {
        use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
        ensure!(
            economic_pin != [0; 32],
            "missing authenticated economic domain"
        );
        let signed = SignedEconomicEnrollmentV1::decode(self.request)?;
        ensure!(
            signed.receiving_public_key == self.recipients[0].controller_public_key
                && signed.treasury_account == context.treasury
                && signed.founder_asset_account.is_none()
                && signed.sponsor.is_none(),
            "wrong enrollment recipient or fee source"
        );
        let first = owner.verify_paid_first_enrollment(
            &signed,
            context.chain,
            context.genesis,
            context.position.height,
        )?;
        owner.verify_enrollment_economics(
            context.chain,
            context.genesis,
            first.intent_digest(),
            first.root_public_key(),
            novovm_exec::economic_enrollment::EnrollmentAccountProof {
                intent: signed.check_shape()?.1,
                receiving_public_key: &signed.receiving_public_key,
                receiving_signature: &signed.receiving_signature,
            },
            None,
        )?;
        let verifier =
            owner.mldsa_runtime_v1(novovm_exec::pq_signature::AoemMldsaParameterSet::MlDsa65)?;
        for (authority, grant) in authorities.into_iter().zip(&self.recipients) {
            crate::verify_receiving_viewing_key(&verifier, authority, grant)?;
        }
        let envelope = packet::encode(
            economic_pin,
            self.request,
            self.frame,
            self.recipients.each_ref().map(|r| r.claim),
            self.recipients.each_ref().map(|r| r.signature),
            self.recipients[1].controller_public_key,
        )?;
        let raw = packet::encode_with_recovery(&envelope, self.recovery_proofs)?;
        let decoded = packet::decode(&raw)?;
        let actual = &decoded.context;
        ensure!(
            decoded.request == self.request
                && decoded.economic_pin == economic_pin
                && actual.chain == context.chain
                && actual.genesis == context.genesis
                && actual.position == context.position
                && actual.parent == context.parent
                && actual.treasury == context.treasury,
            "reward packet differs from authenticated enrollment"
        );
        let instances = decoded.recovery_instances(context.prior_count)?;
        ensure!(
            verify_pair(
                decoded.frame[..647].try_into()?,
                decoded.claims[1].authorization_epoch,
                decoded.frame[683..].try_into()?,
            )?,
            "invalid reward proof"
        );
        let proofs = decoded
            .recovery_proofs
            .ok_or_else(|| anyhow::anyhow!("missing recovery proofs"))?;
        for (instance, proof) in instances.iter().zip(proofs) {
            ensure!(
                verify_recovery(instance, proof)?,
                "invalid ordered recovery proof"
            );
        }
        Ok(raw)
    }
}

impl EnrollmentRewardPacket<'_> {
    /// The protected host must commit the complete NUIR08 without replacing
    /// any existing registration, then read and decrypt that same record.
    /// Use trusted local AOEM callbacks and the local NUIR06, never peer pins.
    #[allow(clippy::too_many_arguments)]
    pub fn assemble_and_store(
        &self,
        owner: &novovm_exec::AoemExecFacade,
        context: &RewardContext,
        economic_pin: [u8; 32],
        authorities: [&ExpectedNovRecipientAuthority<'_>; 2],
        verify_pair: impl FnOnce(&[u8; 647], u64, &[u8; 27968]) -> Result<bool>,
        verify_recovery: impl FnMut(&[u128; 13], &[u8]) -> Result<bool>,
        view: &crate::NovNoteViewingKeyV1,
        persist_and_read: impl FnOnce(&[u8]) -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Vec<u8>> {
        let raw = self.assemble(
            owner,
            context,
            economic_pin,
            authorities,
            verify_pair,
            verify_recovery,
        )?;
        check_recovered_enrollment(&raw, self.request, view)?;
        let stored = persist_and_read(&raw)?;
        ensure!(*stored == raw, "protected enrollment record mismatch");
        Ok(raw)
    }
}

/// Wallet-local handoff. The host supplies a private, ACL-restricted path
/// for this registration and an already protected applicant viewing key.
/// Never let an incoming registration select the file, verifier or pins.
#[cfg(windows)]
impl EnrollmentRewardPacket<'_> {
    #[allow(clippy::too_many_arguments)]
    pub fn assemble_and_store_windows(
        &self,
        owner: &novovm_exec::AoemExecFacade,
        context: &RewardContext,
        economic_pin: [u8; 32],
        authorities: [&ExpectedNovRecipientAuthority<'_>; 2],
        verify_pair: impl FnOnce(&[u8; 647], u64, &[u8; 27968]) -> Result<bool>,
        verify_recovery: impl FnMut(&[u128; 13], &[u8]) -> Result<bool>,
        view: &crate::NovNoteViewingKeyV1,
        path: &std::path::Path,
    ) -> Result<Vec<u8>> {
        self.assemble_and_store(
            owner,
            context,
            economic_pin,
            authorities,
            verify_pair,
            verify_recovery,
            view,
            |raw| store_windows(path, raw),
        )
    }
}

#[cfg(windows)]
pub(crate) fn private_publication_path(path: &std::path::Path) -> Result<std::path::PathBuf> {
    // Check the original components before canonicalization can resolve a junction.
    check_private_path(path)?;
    // tempfile passes paths directly to MoveFileExW. Canonicalize only the
    // existing directory so Windows supplies its extended-length spelling.
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing private directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("missing private filename"))?;
    let target = dir.canonicalize()?.join(name);
    check_private_path(&target)?;
    Ok(target)
}

#[cfg(windows)]
pub(crate) fn store_windows(path: &std::path::Path, raw: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    use novovm_exec::windows_custody::protect;
    use std::io::Write;

    let target = private_publication_path(path)?;
    let path = target.as_path();
    if !path.try_exists()? {
        let sealed = protect(raw)?;
        let mut stage = tempfile::Builder::new()
            .prefix(".enrollment-")
            .tempfile_in(
                path.parent()
                    .ok_or_else(|| anyhow::anyhow!("missing private directory"))?,
            )?;
        stage.write_all(&sealed)?;
        stage.as_file().sync_all()?;
        if let Err(e) = stage.persist_noclobber(path) {
            // A concurrent publisher must still pass the exact readback below.
            if e.error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e.error.into());
            }
        }
    }
    read_protected_packet(path)
}

#[cfg(windows)]
pub(crate) fn check_private_path(path: &std::path::Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    ensure!(
        path.is_absolute() && path.file_name().is_some(),
        "private file path required"
    );
    for part in path.ancestors() {
        match part.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.file_attributes() & 0x400 == 0,
                "reparse point in wallet path"
            ),
            Err(e) if part == path && e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn read_protected_packet(path: &std::path::Path) -> Result<Zeroizing<Vec<u8>>> {
    use novovm_exec::windows_custody::{unprotect, MAX_PROTECTED_BYTES};
    use std::io::Read;
    check_private_path(path)?;
    let mut sealed = Vec::new();
    std::fs::File::open(path)?
        .take((MAX_PROTECTED_BYTES + 1) as u64)
        .read_to_end(&mut sealed)?;
    ensure!(
        sealed.len() <= MAX_PROTECTED_BYTES,
        "oversized custody record"
    );
    let raw = unprotect(&sealed)?;
    ensure!(
        raw.len() <= novovm_protocol::native_economics::reward::packet::MAX_PACKET,
        "oversized protected enrollment"
    );
    Ok(raw)
}

/// Check the local request and applicant opening after protected readback.
/// This is not admission. Recheck issuance and unspent status against the
/// certified head with LocalRecoveryBody::first_reward and view_existing_inventory.
pub fn check_recovered_enrollment(
    raw: &[u8],
    reviewed: &[u8],
    view: &crate::NovNoteViewingKeyV1,
) -> Result<()> {
    let packet = novovm_protocol::native_economics::reward::packet::decode(raw)?;
    let context = &packet.context;
    let claim = &packet.claims[0];
    ensure!(
        packet.request == reviewed
            && packet.recovery_proofs.is_some()
            && claim.viewing_public_key == view.public_key()
            && claim.nullifier_key_commitment
                == view.nullifier_key_commitment(
                    context.chain,
                    &context.genesis,
                    &claim.account
                )?,
        "wrong enrollment request or local recovery key"
    );
    let opening = crate::recover_private_note(
        context.chain,
        &context.genesis,
        &claim.account,
        view,
        &packet.outputs[0],
        packet.ciphertexts[0],
    )?;
    ensure!(
        opening.amount
            == enrollment_amounts(context.prior_count, EnrollmentFeeSource::Reward)?
                .recipient_atoms,
        "incorrect applicant reward"
    );
    Ok(())
}

/// Reopen the original packet for inventory verification only. The reviewed
/// NUIR06 must come from the local registration journal. A protected record
/// does not establish finality, current authority or spendability.
#[cfg(windows)]
pub fn reopen_windows_enrollment(
    path: &std::path::Path,
    reviewed: &[u8],
    view: &crate::NovNoteViewingKeyV1,
) -> Result<Zeroizing<Vec<u8>>> {
    let raw = read_protected_packet(path)?;
    check_recovered_enrollment(&raw, reviewed, view)?;
    Ok(raw)
}

pub struct PreparedEnrollmentReward {
    notes: [PreparedPrivateNote; 2],
    viewing_public_keys: [[u8; 32]; 2],
    treasury_epoch: u64,
    statement: RewardStatement,
}

impl PreparedEnrollmentReward {
    /// Supply the applicant first and the treasury second. Both authorities
    /// must come from independently authenticated inputs, never from claims.
    pub fn prepare(
        verifier: &MldsaRuntime,
        context: &RewardContext,
        request: &[u8],
        recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
    ) -> Result<Self> {
        Self::prepare_inner(verifier, context, request, recipients, None, |_, _| Ok(()))
    }

    /// Local proof generation only. The callback must verify each proof
    /// against the supplied public instance before returning. Neither secret
    /// witness may escape the protected proving boundary.
    pub fn prepare_with_recovery(
        verifier: &MldsaRuntime,
        context: &RewardContext,
        request: &[u8],
        recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
        mut prove_and_verify: impl FnMut(&[u128; 13], &[u8; 241]) -> Result<Vec<u8>>,
    ) -> Result<(Self, [Vec<u8>; 2])> {
        let mut proofs = Vec::with_capacity(2);
        let prepared = Self::prepare_inner(
            verifier,
            context,
            request,
            recipients,
            None,
            |instance, witness| {
                let proof = prove_and_verify(instance, witness)?;
                ensure!(proof.len() == 49120, "invalid recovery proof width");
                proofs.push(proof);
                Ok(())
            },
        )?;
        Ok((
            prepared,
            proofs
                .try_into()
                .map_err(|_| anyhow::anyhow!("missing recovery proof"))?,
        ))
    }

    fn prepare_inner(
        verifier: &MldsaRuntime,
        context: &RewardContext,
        request: &[u8],
        recipients: [(&ExpectedNovRecipientAuthority<'_>, &SignedNovViewingKey<'_>); 2],
        local_view: Option<&crate::NovNoteViewingKeyV1>,
        prove: impl FnMut(&[u128; 13], &[u8; 241]) -> Result<()>,
    ) -> Result<Self> {
        let cost = enrollment_amounts(context.prior_count, EnrollmentFeeSource::Reward)?;
        let notes = prepare_reward_pair(
            verifier,
            recipients,
            local_view,
            [cost.recipient_atoms, cost.treasury_atoms],
            prove,
        )?;
        let deliveries = std::array::from_fn(|i| Delivery {
            claim: recipients[i].1.claim,
            output: &notes[i].output,
            ciphertext: &notes[i].recovery_ciphertext,
        });
        let statement = context.statement(request, deliveries)?;
        ensure!(
            statement.public_inputs().len() == 647,
            "unexpected reward statement"
        );
        Ok(Self {
            notes,
            viewing_public_keys: recipients.map(|(_, cert)| cert.claim.viewing_public_key),
            treasury_epoch: recipients[1].0.authorization_epoch,
            statement,
        })
    }

    /// Local AOEM call only. Never serialize or log the witness. The opening
    /// is the sender's original randomness, not recovered recipient plaintext.
    pub fn with_local_witness<T>(
        &self,
        prove: impl FnOnce(&[u8; 647], u64, &[u8; 256]) -> Result<T>,
    ) -> Result<T> {
        let mut witness = Zeroizing::new([0u8; 256]);
        for (i, part) in witness.as_chunks_mut::<128>().0.iter_mut().enumerate() {
            let opening = self.notes[i].opening();
            part[..32].copy_from_slice(opening.owner.as_bytes());
            part[32..64].copy_from_slice(&self.viewing_public_keys[i]);
            part[64..96].copy_from_slice(&opening.nullifier_key_commitment);
            part[96..].copy_from_slice(&opening.blinding);
        }
        prove(
            self.statement.public_inputs().try_into()?,
            self.treasury_epoch,
            &witness,
        )
    }

    pub fn into_notes(self) -> [PreparedPrivateNote; 2] {
        self.notes
    }
}

/// Wallet-local production call. Obtain both authorities, position, count,
/// treasury and economic pin from the same verified head. No wire command
/// selects a DLL, supplies a verifier or authorizes a state transition.
pub struct EnrollmentRewardRequest<'a> {
    pub request: &'a [u8],
    pub context: &'a RewardContext,
    pub economic_pin: [u8; 32],
    pub authorities: [&'a ExpectedNovRecipientAuthority<'a>; 2],
    pub recipients: [SignedNovViewingKey<'a>; 2],
}

impl EnrollmentRewardRequest<'_> {
    pub fn prove_and_store(
        self,
        owner: &novovm_exec::AoemExecFacade,
        view: &crate::NovNoteViewingKeyV1,
        persist_and_read: impl FnOnce(&[u8]) -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Vec<u8>> {
        use novovm_exec::{
            nov_payment_proof::NovRewardSession, pq_signature::AoemMldsaParameterSet,
        };
        use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
        ensure!(
            self.economic_pin != [0; 32],
            "missing authenticated economic domain"
        );
        let signed = SignedEconomicEnrollmentV1::decode(self.request)?;
        let binding = signed.check_shape()?.1;
        ensure!(
            signed.sponsor.is_none()
                && signed.founder_asset_account.is_none()
                && signed.receiving_public_key == self.recipients[0].controller_public_key
                && binding.receiving_account()? == *self.authorities[0].account
                && signed.treasury_account == self.context.treasury
                && signed.treasury_account == *self.authorities[1].account,
            "reward does not match approved accounts"
        );
        let verifier = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
        let mut prover = NovRewardSession::new(owner)?;
        let mut recovery = NovRewardSession::new(owner)?;
        let mut pair = NovRewardSession::new(owner)?;
        // Verify both completed proofs against the decoded final envelope, not
        // merely the prover's local copy. Only proofs leave the witness scope.
        let mut proofs = Vec::with_capacity(2);
        let prepared = PreparedEnrollmentReward::prepare_inner(
            &verifier,
            self.context,
            self.request,
            std::array::from_fn(|i| (self.authorities[i], &self.recipients[i])),
            Some(view),
            |instance, witness| {
                proofs.push(prover.prove_recovery(instance, witness)?);
                Ok(())
            },
        )?;
        let [user, vault] = proofs.as_slice() else {
            anyhow::bail!("expected two recovery proofs")
        };
        let proof = prepared.with_local_witness(|public, epoch, witness| {
            prover.prove_pair(public, epoch, witness)
        })?;
        let frame = prepared.statement.frame(packet::pair_suite(), &proof)?;
        EnrollmentRewardPacket {
            request: self.request,
            recipients: self.recipients,
            frame: &frame,
            recovery_proofs: [user, vault],
        }
        .assemble_and_store(
            owner,
            self.context,
            self.economic_pin,
            self.authorities,
            |public, epoch, proof| {
                pair.verify_pair(public, epoch, proof)?;
                Ok(true)
            },
            |public, proof| {
                recovery.verify_recovery(public, proof)?;
                Ok(true)
            },
            view,
            persist_and_read,
        )
    }

    #[cfg(windows)]
    pub fn prove_and_store_windows(
        self,
        owner: &novovm_exec::AoemExecFacade,
        view: &crate::NovNoteViewingKeyV1,
        path: &std::path::Path,
    ) -> Result<Vec<u8>> {
        self.prove_and_store(owner, view, |raw| store_windows(path, raw))
    }
}

#[cfg(all(target_os = "linux", feature = "native-client", feature = "sha2"))]
mod linux;
#[cfg(all(target_os = "linux", feature = "native-client", feature = "sha2"))]
pub use linux::{open_owner_file, reopen_linux_enrollment};

#[cfg(all(
    any(windows, target_os = "linux"),
    feature = "native-client",
    feature = "sha2"
))]
pub mod installed;

/// Issue both fixed genesis shares locally. Only public evidence leaves the wallet.
#[cfg(feature = "native-client")]
pub fn prove_genesis_issuance(
    owner: &novovm_exec::AoemExecFacade,
    manifest: &novovm_node::native_pipeline::service::config::uca_genesis::UcaGenesisManifestV2,
    domain: [u8; 32],
    approvals:&[novovm_node::native_pipeline::service::config::uca_genesis::UcaGenesisApprovalV2],
    recipients: [SignedNovViewingKey<'_>; 2],
) -> Result<novovm_node::native_pipeline::service::config::uca_genesis::GenesisIssuance> {
    use anyhow::Context;
    use novovm_exec::{nov_payment_proof::NovRewardSession, pq_signature::AoemMldsaParameterSet};
    use novovm_node::native_pipeline::{
        business::nov_privacy::note_state::private_allocations::view_authority::GenesisView,
        service::config::uca_genesis::GenesisIssuance,
    };
    use novovm_protocol::{
        native_economics::GENESIS_ALLOCATION_ATOMS, native_query::AccountId,
        uca_spend::spend_key_ref_v1,
    };
    manifest.verify_allocation_approvals(4, owner, domain, approvals)?;
    ensure!(
        owner.capabilities_json()?["compute_zk_nov_genesis_v1"].as_bool() == Some(true),
        "AOEM H0 issuance support not installed"
    );
    let [founder] = manifest.accounts.as_slice() else {
        anyhow::bail!("missing founder authority")
    };
    let accounts = [
        AccountId::Bytes32(founder.asset_account.as_slice().try_into()?),
        manifest
            .genesis
            .economic_treasury_account()?
            .context("missing treasury")?,
    ];
    let controllers = [
        &founder.management_public_key,
        &manifest.treasury_controller,
    ];
    let authority = |i: usize| -> Result<ExpectedNovRecipientAuthority<'_>> {
        Ok(ExpectedNovRecipientAuthority {
            chain_id: manifest.genesis.chain_id,
            genesis: &domain,
            account: &accounts[i],
            active: true,
            authorization_epoch: 1,
            management_key_ref: spend_key_ref_v1(controllers[i])?,
        })
    };
    let authorities = [authority(0)?, authority(1)?];
    let mut prover = NovRewardSession::new(owner)?;
    let verifier = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let mut proofs = Vec::with_capacity(2);
    let notes = prepare_reward_pair(
        &verifier,
        std::array::from_fn(|i| (&authorities[i], &recipients[i])),
        None,
        [GENESIS_ALLOCATION_ATOMS; 2],
        |instance, witness| {
            proofs.push(prover.prove_recovery(instance, witness)?);
            Ok(())
        },
    )?;
    drop(prover);
    let view = |i: usize| -> Result<GenesisView> {
        let r = &recipients[i];
        Ok(GenesisView {
            account: accounts[i].as_bytes().try_into()?,
            controller: r.controller_public_key.to_vec(),
            viewing_public: r.claim.viewing_public_key,
            nullifier_commitment: r.claim.nullifier_key_commitment,
            signature: r.signature.to_vec(),
        })
    };
    GenesisIssuance::prove(
        owner,
        manifest,
        domain,
        approvals,
        [view(0)?, view(1)?],
        [notes[0].witness(), notes[1].witness()],
        proofs
            .try_into()
            .map_err(|_| anyhow::anyhow!("missing H0 delivery"))?,
    )
}

/// Bind the DPAPI record to the reviewed domain and role account. Only the
/// viewing key is restored here. This never grants a management signature.
#[cfg(all(windows, feature = "genesis-custody"))]
pub fn genesis_view_windows(
    path: &std::path::Path,
    domain: [u8; 32],
    account: [u8; 32],
    create: bool,
) -> Result<crate::NovNoteViewingKeyV1> {
    ensure!(
        domain != [0; 32] && account != [0; 32],
        "missing H0 binding"
    );
    let mut prefix = b"NOV/H0/view/v1".to_vec();
    prefix.extend(domain);
    prefix.extend(account);
    check_private_path(path)?;
    let stored = if create {
        ensure!(!path.try_exists()?, "view already exists; use reopen-view");
        let view = crate::NovNoteViewingKeyV1::generate()?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(prefix.len() + 32));
        bytes.extend_from_slice(&prefix);
        bytes.extend_from_slice(view.protected_seed().as_ref());
        let read = store_windows(path, &bytes)?;
        ensure!(*read == *bytes, "view readback mismatch");
        read
    } else {
        read_protected_packet(path)?
    };
    ensure!(
        stored.len() == prefix.len() + 32 && stored.starts_with(&prefix),
        "view domain or account mismatch"
    );
    let mut seed = Zeroizing::new([0; 32]);
    seed.copy_from_slice(&stored[prefix.len()..]);
    crate::NovNoteViewingKeyV1::restore(seed)
}
