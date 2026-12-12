//! Local-only inventory and recovery. Never publish this data in events or RPC.
use super::*;
use crate::{NovNoteViewingKeyV1, NovViewingKeyClaimV2, PreparedPrivateNote, SignedNovViewingKey};
use anyhow::ensure;
use novovm_exec::pq_signature::MldsaRuntime;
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
        "expected native UCA32 account"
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
        matches!(&self.note.opening().owner, AccountId::Bytes32(_))
            && self.note.opening().owner == self.authority.account
            && self.note.opening().amount > 0
            && self.path_depth <= usize::from(novovm_protocol::private_nov_k13::MAX_PATH_DEPTH)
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
        "expected native UCA32 account"
    );
    let tx =
        PrivateNovTransactionV1::decode(source, PacketBudget::default().max_transaction_bytes)?;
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
        "expected native UCA32 account"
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
