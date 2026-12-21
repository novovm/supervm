//! Preview-only private economic transitions. No wire opcode, activation,
//! signed receipt, proof bypass or publication capability. The client must
//! never interpret a preview root as funding or the digest as authorization.
use super::{
    private_allocations::{check_contribution_recipients, ContributionRecipient},
    require_absent, reserve_fresh,
};
use crate::native_pipeline::business::{
    quoted_transfer::Account,
    uca_spend_state::{
        account_record_changes, read_account_authority_with, AssetAccountAuthorityV2,
    },
};
use crate::native_pipeline::state::tree::{
    empty_root, read_state_membership_v1, read_state_value, read_state_values, stage_state_update,
    NodeHash, StagedStateUpdate, StateChange, StateNodeReader, MAX_BATCH_READ_KEYS,
};
use anyhow::{ensure, Context, Result};
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_protocol::native_economics::contribution::{Allocation, ClosedSupply, Day, Work};
use novovm_protocol::{
    native_economics::{
        enrollment_amounts, founder_genesis_enrollment_amounts, EnrollmentFeeSource,
        MonthlyReferencePrice, GENESIS_ALLOCATION_ATOMS, INITIAL_SUPPLY_ATOMS, UCA_FEE_ATOMS,
    },
    private_nov::{check_private_nov_recovery_v1, private_note_state_key_v1, PrivateNovOutputV1},
};
use novovm_protocol::{
    native_query::AccountId, private_nov::private_nov_owner_reference, uca_spend::NATIVE_NOV_ASSET,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(super) const SUPPLY: &[u8] = b"novovm/private-economy/v1/supply/";
const SETTLEMENT: &[u8] = b"novovm/private-economy/v1/settlement/";
const REQUEST: &[u8] = b"novovm/private-economy/v1/enrolled/";

/// Single-policy preview only. Reject the earlier 72-byte preview record:
/// it lacks the cumulative allowance, so continuity cannot be established.
struct Cursor {
    day: u64,
    actual: u128,
    annual_limit: u128,
    cumulative_limit: u128,
}

impl Cursor {
    fn decode(bytes: &[u8], policy: NodeHash) -> Result<Self> {
        ensure!(
            bytes.len() == 88 && bytes[..32] == policy,
            "invalid settlement cursor or policy"
        );
        let c = Self {
            day: u64::from_be_bytes(bytes[32..40].try_into()?),
            actual: u128::from_be_bytes(bytes[40..56].try_into()?),
            annual_limit: u128::from_be_bytes(bytes[56..72].try_into()?),
            cumulative_limit: u128::from_be_bytes(bytes[72..88].try_into()?),
        };
        ensure!(
            c.actual <= c.cumulative_limit && c.cumulative_limit <= c.annual_limit,
            "invalid cumulative allowance"
        );
        Ok(c)
    }
}

/// Public aggregate counters only. No asset address or individual balance.
#[derive(Default, PartialEq, Eq, Debug)]
struct Supply {
    founder_bound: bool,
    count: u64,
    issued: u128,
    fees: u128,
}

impl Supply {
    fn encode(&self) -> Vec<u8> {
        let mut b = vec![u8::from(self.founder_bound)];
        b.extend(self.count.to_be_bytes());
        b.extend(self.issued.to_be_bytes());
        b.extend(self.fees.to_be_bytes());
        b
    }
    fn decode(b: &[u8]) -> Result<Self> {
        ensure!(b.len() == 41 && b[0] <= 1, "invalid private supply record");
        let s = Self {
            founder_bound: b[0] == 1,
            count: u64::from_be_bytes(b[1..9].try_into()?),
            issued: u128::from_be_bytes(b[9..25].try_into()?),
            fees: u128::from_be_bytes(b[25..41].try_into()?),
        };
        ensure!(
            s.issued >= INITIAL_SUPPLY_ATOMS
                && s.fees == u128::from(s.count) * UCA_FEE_ATOMS
                && (s.founder_bound || (s.count == 0 && s.issued == INITIAL_SUPPLY_ATOMS)),
            "inconsistent private supply"
        );
        Ok(s)
    }
    /// Before policy rollover exists, all non-genesis issuance is either
    /// the native reward schedule or the current cumulative contribution.
    fn check_contribution(&self, prior: u128) -> Result<()> {
        let expected = INITIAL_SUPPLY_ATOMS
            .checked_add(novovm_protocol::native_economics::enrollment_issuance_atoms(self.count)?)
            .context("enrollment issuance overflow")?;
        ensure!(
            expected.checked_add(prior) == Some(self.issued),
            "settlement cursor disagrees with private supply"
        );
        Ok(())
    }

    fn sponsored(&mut self) -> Result<u128> {
        ensure!(self.founder_bound, "missing H1");
        let cost = enrollment_amounts(self.count, EnrollmentFeeSource::Sponsor)?;
        ensure!(
            cost.total_issuance_atoms == 0
                && cost.recipient_atoms == 0
                && cost.treasury_atoms == UCA_FEE_ATOMS
                && cost.sponsor_debit_atoms == cost.treasury_atoms,
            "invalid sponsor accounting"
        );
        let fees = self
            .fees
            .checked_add(cost.treasury_atoms)
            .context("fee overflow")?;
        self.count = cost.next_nonfounder_count;
        self.fees = fees;
        Ok(cost.sponsor_debit_atoms)
    }

    fn reward(&mut self) -> Result<[u128; 2]> {
        ensure!(self.founder_bound, "missing H1");
        // After the reward cutoff the existing protocol rejects Reward.
        // No voucher or sponsor debit is inferred from a public account.
        let a = enrollment_amounts(self.count, EnrollmentFeeSource::Reward)?;
        ensure!(
            a.sponsor_debit_atoms == 0
                && a.recipient_atoms.checked_add(a.treasury_atoms) == Some(a.total_issuance_atoms),
            "unbalanced issuance"
        );
        let issued = self
            .issued
            .checked_add(a.total_issuance_atoms)
            .context("issuance overflow")?;
        let fees = self
            .fees
            .checked_add(a.treasury_atoms)
            .context("fee overflow")?;
        self.count = a.next_nonfounder_count;
        self.issued = issued;
        self.fees = fees;
        Ok([a.recipient_atoms, a.treasury_atoms])
    }
}

/// Binding inputs must come from verified genesis / UCA transcripts. Opaque
/// commitments here, never a UCA number, account prefix or raw signature.
pub struct Domain {
    pub chain: u64,
    pub signing_domain: NodeHash,
    pub founder_binding: NodeHash,
    pub treasury_binding: NodeHash,
}

pub use super::issued_recovery::{read_issued_recovery_v1, IssueOutput};
use super::issued_recovery::{recovery_key, source_key, IssueRoleV1, IssueSourceV1, RECOVERY_PART};

pub enum Issue {
    /// Ordered founder and treasury notes. Only against the empty tree.
    Genesis([IssueOutput; 2]),
    /// Bind already issued founder note, never issue it again.
    Founder {
        request: NodeHash,
        binding: NodeHash,
    },
    /// Ordered recipient and treasury notes, no sponsor transaction.
    Reward {
        request: NodeHash,
        binding: NodeHash,
        outputs: [IssueOutput; 2],
    },
}

pub(super) fn stage_recovery(
    note_key: &[u8],
    output: &PrivateNovOutputV1,
    body: &[u8],
    source: IssueSourceV1,
    keys: &mut BTreeSet<Vec<u8>>,
    writes: &mut Vec<StateChange>,
) -> Result<()> {
    check_private_nov_recovery_v1(output, body)?;
    let source = source.commitment(note_key)?;
    let (slot, seal) = source.slot(note_key, &output.recovery_ciphertext_digest);
    for (key, value) in [
        (source_key(note_key), source.encode()),
        (slot, seal.to_vec()),
    ] {
        reserve_fresh(keys, &key)?;
        writes.push(StateChange::Put { key, value });
    }
    ensure!(
        (body.len() + 2).div_ceil(RECOVERY_PART)
            <= MAX_BATCH_READ_KEYS.saturating_sub(writes.len()),
        "issued recovery exceeds native state batch limit"
    );
    let framed = [&u16::try_from(body.len())?.to_be_bytes()[..], body].concat();
    for (part, bytes) in framed.chunks(RECOVERY_PART).enumerate() {
        let key = recovery_key(note_key, part.try_into()?);
        reserve_fresh(keys, &key)?;
        writes.push(StateChange::Put {
            key,
            value: bytes.to_vec(),
        });
    }
    Ok(())
}

/// Resolve the proposed tree without publishing or populating an external store.
struct ProposedTree<'a> {
    parent: &'a dyn StateNodeReader,
    update: &'a StagedStateUpdate,
}

impl StateNodeReader for ProposedTree<'_> {
    fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
        match self.update.nodes().get(hash) {
            Some(bytes) => Ok(Some(bytes.clone())),
            None => self.parent.read_node(hash),
        }
    }
}

fn delivery_depth(tree: &ProposedTree<'_>, domain: &Domain, item: &IssueOutput) -> Result<usize> {
    let out = &item.output;
    check_private_nov_recovery_v1(out, &item.recovery_ciphertext)?;
    let key =
        private_note_state_key_v1(domain.chain, &domain.signing_domain, &out.note_commitment)?;
    let path = read_state_membership_v1(
        tree,
        tree.update.root(),
        &key,
        &out.recovery_ciphertext_digest,
    )?
    .context("recovery output missing or inconsistent at proposed private root")?;
    Ok(path.len())
}

pub struct Preview {
    pub proposed_root: NodeHash,
    pub statement: NodeHash,
    pub issued_atoms: u128,
    pub identity_fees_atoms: u128,
    // Local-only, immutable output order. No second balance index or
    // plaintext recovery material. This is never a certified archive.
    deliveries: Box<[IssueOutput]>,
    depths: Box<[usize]>,
    source: (NodeHash, NodeHash, u128, u128),
}

impl Preview {
    fn checked(
        tree: ProposedTree<'_>,
        domain: &Domain,
        statement: NodeHash,
        supply: &Supply,
        deliveries: Vec<IssueOutput>,
    ) -> Result<Self> {
        let proposed_root = tree.update.root();
        let depths = deliveries
            .iter()
            .map(|item| {
                let stored = read_issued_recovery_v1(
                    &tree,
                    proposed_root,
                    domain.chain,
                    domain.signing_domain,
                    item.output.note_commitment,
                )?;
                ensure!(
                    stored.output == item.output
                        && stored.recovery_ciphertext == item.recovery_ciphertext,
                    "staged recovery does not match issuance"
                );
                delivery_depth(&tree, domain, item)
            })
            .collect::<Result<Vec<_>>>()?
            .into_boxed_slice();
        Ok(Self {
            depths,
            proposed_root,
            statement,
            issued_atoms: supply.issued,
            identity_fees_atoms: supply.fees,
            deliveries: deliveries.into_boxed_slice(),
            source: (proposed_root, statement, supply.issued, supply.fees),
        })
    }

    /// Exact membership depth at this proposed economic subroot only.
    /// The combined finalized state can have a different path and must be read
    /// again by the wallet. No geometry truncation or payment approval here.
    pub fn proposed_depth_at(&self, index: usize, expected: &PrivateNovOutputV1) -> Result<usize> {
        self.recovery_at(index, expected)?;
        self.depths
            .get(index)
            .copied()
            .context("missing proposed depth")
    }

    pub fn recovery_count(&self) -> usize {
        self.deliveries.len()
    }

    /// Read only the encrypted body for the exact expected slot. The caller
    /// must keep its own expected output, independently verify the opening
    /// and establish finality and unspent status before using a real holding.
    pub fn recovery_at(&self, index: usize, expected: &PrivateNovOutputV1) -> Result<&IssueOutput> {
        ensure!(
            self.source
                == (
                    self.proposed_root,
                    self.statement,
                    self.issued_atoms,
                    self.identity_fees_atoms
                ),
            "private preview context changed"
        );
        let item = self
            .deliveries
            .get(index)
            .context("missing preview recovery slot")?;
        ensure!(&item.output == expected, "preview recovery output mismatch");
        check_private_nov_recovery_v1(expected, &item.recovery_ciphertext)?;
        Ok(item)
    }
}

fn stage_private_issuance(
    reader: &dyn StateNodeReader,
    parent: NodeHash,
    writes: &[StateChange],
) -> Result<StagedStateUpdate> {
    use crate::native_pipeline::business::nov_transfer_batch::legacy_asset_key;
    use novovm_protocol::native_economics::NativeEconomicStateV1;
    ensure!(
        read_state_value(reader, parent, NativeEconomicStateV1::STATE_KEY)?.is_none(),
        "legacy economic ledger at private issuance parent"
    );
    for change in writes {
        let key = match change {
            StateChange::Put { key, .. } | StateChange::Delete { key } => key,
        };
        ensure!(!legacy_asset_key(key), "legacy leaf in private issuance");
    }
    stage_state_update(reader, parent, writes)
}

#[path = "private_economy/founder.rs"]
pub(crate) mod founder;
#[path = "private_economy/sponsored.rs"]
mod sponsored;
pub use sponsored::PendingSponsoredEnrollment;

/// Public aggregate proof keys. The caller pins the economic domain from
/// approved roles independently of the witness. No account or note is read.
pub(crate) fn supply_keys(pin: NodeHash) -> Result<[Vec<u8>; 3]> {
    ensure!(pin != [0; 32], "missing private economic domain");
    Ok([
        [SUPPLY, &pin[..]].concat(),
        [SETTLEMENT, &pin[..]].concat(),
        novovm_protocol::native_economics::NativeEconomicStateV1::STATE_KEY.to_vec(),
    ])
}

// Reconstruct the same pre-root transcript for issuance and local recovery.
// This is not a proof verifier or a source of write authority.
fn reward_transcript(
    packet: &novovm_protocol::native_economics::reward::packet::Packet<'_>,
    request: NodeHash,
    management_key_ref: NodeHash,
) -> Result<(Supply, AssetAccountAuthorityV2, NodeHash)> {
    let ctx = &packet.context;
    ensure!(
        ctx.prior_count.checked_add(2) == Some(ctx.position.height)
            && ctx.position.index == 0
            && request != [0; 32]
            && packet.recovery_proofs.is_some(),
        "expected consecutive reward after H1"
    );
    // Prepare derives the proposed prefix without replaying enrollment history.
    // Execute checks its count, issuance, fees and contribution at the parent.
    let mut supply = Supply {
        founder_bound: true,
        count: ctx.prior_count,
        issued: INITIAL_SUPPLY_ATOMS
            .checked_add(
                novovm_protocol::native_economics::enrollment_issuance_atoms(ctx.prior_count)?,
            )
            .context("enrollment issuance overflow")?,
        fees: UCA_FEE_ATOMS
            .checked_mul(u128::from(ctx.prior_count))
            .context("fee overflow")?,
    };
    let amounts = supply.reward()?;
    let domain = packet.economic_pin;
    let owner = packet.claims[0].account;
    let binding = private_nov_owner_reference(&owner);
    let controller = AssetAccountAuthorityV2 {
        account: owner.as_bytes().to_vec(),
        asset: NATIVE_NOV_ASSET,
        active: true,
        current_spend_epoch: 1,
        management_key_ref,
        recovery_key_ref: None,
    };
    let mut h = Sha256::new()
        .chain_update(b"NOV/private-economy/statement/v1\0")
        .chain_update(domain)
        .chain_update(ctx.parent)
        .chain_update(ctx.position.height.to_be_bytes())
        .chain_update([2])
        .chain_update(request)
        .chain_update(binding)
        .chain_update(supply.encode())
        .chain_update(b"NOV/private-economy/controller/v1\0")
        .chain_update(Sha256::digest(postcard::to_allocvec(&controller)?));
    for (out, amount) in packet.outputs.iter().zip(amounts) {
        h.update(amount.to_be_bytes());
        h.update(out.note_commitment);
        h.update(out.recovery_ciphertext_digest);
    }
    let statement: NodeHash = h.finalize().into();
    Ok((supply, controller, statement))
}

#[cfg(all(test, feature = "isolated-classic-reward"))]
pub(crate) fn reward_cursor_key(
    ctx: &novovm_protocol::native_economics::reward::RewardContext,
) -> Vec<u8> {
    super::super::next_output_key(&super::super::spend_domain(ctx.chain, ctx.genesis))
}

// H2 predates the reverse index. Slot zero is immutable and checked directly
// for every append. Later recipients additionally reserve a unique key.
#[cfg(all(test, feature = "isolated-classic-reward"))]
pub(crate) fn first_classic_slot(
    ctx: &novovm_protocol::native_economics::reward::RewardContext,
) -> Vec<u8> {
    super::super::output_key(&super::super::spend_domain(ctx.chain, ctx.genesis), 0)
}

fn issued_destination_key(
    domain: &NodeHash,
    recipient: &novovm_protocol::native_economics::reward::packet::ClassicRecipient<'_>,
) -> Vec<u8> {
    [
        b"novovm/native-nov/issued-classic-key/v1\0".as_slice(),
        domain,
        &recipient.evidence[192..224],
    ]
    .concat()
}

/// Match the recipient slot of the first paid enrollment to the authenticated
/// issuance state and original receiving credential. The authenticated packet
/// digest binds the bytes, but does not reverify proofs or authorize spending.
pub fn read_first_reward(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    chain: u64,
    genesis: NodeHash,
    account: &AccountId,
    raw: &[u8],
) -> Result<IssueOutput> {
    read_enrollment_reward_at(
        reader,
        root,
        chain,
        genesis,
        account,
        novovm_protocol::uca_number::UcaOriginV1 {
            height: 2,
            index: 0,
        },
        raw,
    )
}

/// Project only an authenticated issuance into the existing Classic origin
/// format. Caller supplies a verified ancestor and the same certified spend
/// parent for every member. No current spending authority is implied.
#[cfg(all(test, feature = "isolated-classic-reward"))]
pub(crate) fn certified_classic_origin(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    verified: &crate::native_pipeline::consensus::statement::finalized_header::VerifiedHeader,
    body: &crate::native_pipeline::persistence::StoredCandidate,
) -> Result<crate::native_pipeline::persistence::packet::ReplayedConfidentialOutput> {
    verified.check_recovered_candidate(body)?;
    indexed_classic_origin(reader, root, body)
}

// Called only after the body is matched to a certified ancestor, either by
// VerifiedHeader above or by the verified snapshot index during spend review.
#[cfg(all(test, feature = "isolated-classic-reward"))]
pub(crate) fn indexed_classic_origin(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    body: &crate::native_pipeline::persistence::StoredCandidate,
) -> Result<crate::native_pipeline::persistence::packet::ReplayedConfidentialOutput> {
    use crate::native_pipeline::persistence::packet::ReplayedConfidentialOutput;
    let [raw] = body.raw_transactions() else {
        anyhow::bail!("expected one isolated reward")
    };
    let ctx = body.context();
    let packet = novovm_protocol::native_economics::reward::packet::decode(raw)?;
    let recipient = packet.recipient.as_ref().context("non-Classic issuance")?;
    ensure!(
        packet.context.parent == ctx.parent_state_root,
        "wrong issuer parent"
    );
    read_enrollment_reward_at(
        reader,
        root,
        ctx.chain_id,
        ctx.genesis_config_commitment,
        &packet.claims[0].account,
        novovm_protocol::uca_number::UcaOriginV1 {
            height: ctx.height,
            index: 0,
        },
        raw,
    )?;
    let e = recipient.evidence;
    let AccountId::Bytes32(owner) = &packet.claims[0].account else {
        anyhow::bail!("Classic enrollment requires a 32-byte UCA payer")
    };
    Ok(ReplayedConfidentialOutput {
        issuance_account: Some(*owner),
        output_index: recipient.output_index,
        transaction_hash: Sha256::digest(raw).into(),
        transaction_public_key: e[..32].try_into()?,
        output_ordinal: 0,
        public_key: e[192..224].try_into()?,
        commitment: e[256..288].try_into()?,
        encrypted_amount: e[320..328].try_into()?,
        view_tag: e[328],
    })
}

/// Match a consecutive enrollment to its independently selected position.
/// Only the certified recipient record is evidence of issuance. This does
/// not establish current spend authority or a complete eligible ring.
pub(crate) fn read_enrollment_reward_at(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    chain: u64,
    genesis: NodeHash,
    account: &AccountId,
    position: novovm_protocol::uca_number::UcaOriginV1,
    raw: &[u8],
) -> Result<IssueOutput> {
    use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
    let packet = packet::decode(raw)?;
    let ctx = &packet.context;
    ensure!(
        ctx.position == position && ctx.prior_count.checked_add(2) == Some(position.height),
        "wrong enrollment reward position or prefix"
    );
    ensure!(
        ctx.chain == chain && ctx.genesis == genesis && packet.claims[0].account == *account,
        "wrong reward account or domain"
    );
    let command = SignedEconomicEnrollmentV1::decode(packet.request)?;
    let (first, intent) = command.check_shape()?;
    ensure!(
        command.founder_asset_account.is_none()
            && command.sponsor.is_none()
            && intent.receiving_account()? == *account,
        "expected paid reward enrollment"
    );
    let transcript = novovm_exec::uca_enrollment::first_enrollment_transcript(
        &first,
        chain,
        genesis,
        ctx.position.height,
    )?;
    let (_, _, statement) = reward_transcript(
        &packet,
        Sha256::digest(transcript).into(),
        intent.receiving_key_ref,
    )?;
    let expected = IssueSourceV1 {
        role: IssueRoleV1::EnrollmentReward,
        parent_root: ctx.parent,
        height_or_day: ctx.position.height,
        index: 0,
        statement,
    };
    let commitment = packet.outputs[0].note_commitment;
    let key = private_note_state_key_v1(chain, &genesis, &commitment)?;
    if let Some(recipient) = &packet.recipient {
        let domain = super::super::spend_domain(chain, genesis);
        let cursor = read_state_value(reader, root, &super::super::next_output_key(&domain))?;
        let index = recipient.output_index;
        ensure!(
            super::super::read_next_output(cursor.as_deref())? > index,
            "issued Classic output is outside the certified prefix"
        );
        ensure!(
            index == 0
                || read_state_value(reader, root, &issued_destination_key(&domain, recipient))?
                    .as_deref()
                    == Some(index.to_be_bytes().as_slice()),
            "wrong certified Classic recipient index"
        );
        let expected_member = recipient.ring_record();
        ensure!(
            read_state_value(reader, root, &super::super::output_key(&domain, index))?.as_deref()
                == Some(expected_member.as_slice()),
            "certified Classic ring record differs from the approved recipient"
        );
    }
    let (item, source) = super::issued_recovery::read_reward_source(
        reader,
        root,
        chain,
        genesis,
        commitment,
        packet
            .recipient
            .as_ref()
            .map(|p| (&packet.outputs[0].recovery_ciphertext_digest, p)),
    )?;
    ensure!(
        source == expected.commitment(&key)?
            && item.output == packet.outputs[0]
            && item.recovery_ciphertext == packet.ciphertexts[0],
        "first enrollment reward source mismatch"
    );
    let (credential, public) =
        crate::native_pipeline::business::uca_registration::paid_enrollment::read_issued_credential(
            chain,
            &genesis,
            novovm_protocol::uca_number::ProofPositionV2::receiving(ctx.position),
            |key| read_state_value(reader, root, key),
        )?;
    ensure!(
        credential.account == *account
            && credential.key_ref == intent.receiving_key_ref
            && public == command.receiving_public_key
            && credential.enrollment_hash == NodeHash::from(Sha256::digest(raw)),
        "first reward differs from authenticated receiving credential"
    );
    Ok(item)
}

// Compile the reward's keys and bytes with the same source transcript
// as plan_with_binding. This function cannot authorize a write. The caller
// must require the authenticated supply prefix, fresh keys, and verified proof pair.
#[cfg(all(test, feature = "genesis-pair-qualification"))]
pub(crate) fn qualified_reward_effects(
    packet: &novovm_protocol::native_economics::reward::packet::Packet<'_>,
    request: NodeHash,
    management_key_ref: NodeHash,
) -> Result<Vec<StateChange>> {
    use super::private_allocations::view_authority;
    let ctx = &packet.context;
    let domain = packet.economic_pin;
    let binding = private_nov_owner_reference(&packet.claims[0].account);
    let (supply, controller, statement) = reward_transcript(packet, request, management_key_ref)?;
    let mut writes = account_record_changes(ctx.chain, &ctx.genesis, &controller)?;
    writes.push(view_authority::initial_for_pin(domain, &packet.claims[0])?);
    // The spend backend consumes this exact (one-time key, commitment)
    // projection. It is not an additional issuance. The NCR1 receipt cannot
    // be spent through a legacy 32-byte note path.
    if let Some(recipient) = &packet.recipient {
        let spend = super::super::spend_domain(ctx.chain, ctx.genesis);
        let next = recipient
            .output_index
            .checked_add(1)
            .context("Classic output cursor overflow")?;
        writes.push(StateChange::Put {
            key: super::super::output_key(&spend, recipient.output_index),
            value: recipient.ring_record(),
        });
        if recipient.output_index != 0 {
            writes.push(StateChange::Put {
                key: issued_destination_key(&spend, recipient),
                value: recipient.output_index.to_be_bytes().to_vec(),
            });
        }
        writes.push(StateChange::Put {
            key: super::super::next_output_key(&spend),
            value: next.to_be_bytes().to_vec(),
        });
    }
    for (tag, value) in [(0u8, request), (1, binding)] {
        writes.push(StateChange::Put {
            key: founder::marker(domain, tag, value),
            value: vec![1],
        });
    }
    let mut keys = BTreeSet::new();
    for (i, out) in packet.outputs.iter().enumerate() {
        let key = private_note_state_key_v1(ctx.chain, &ctx.genesis, &out.note_commitment)?;
        reserve_fresh(&mut keys, &key)?;
        let source = IssueSourceV1 {
            role: if i == 0 {
                IssueRoleV1::EnrollmentReward
            } else {
                IssueRoleV1::EnrollmentTreasury
            },
            parent_root: ctx.parent,
            height_or_day: ctx.position.height,
            index: i.try_into()?,
            statement,
        };
        stage_recovery(
            &key,
            out,
            packet.ciphertexts[i],
            source,
            &mut keys,
            &mut writes,
        )?;
        writes.push(StateChange::Put {
            key,
            value: match (i, &packet.recipient) {
                (0, Some(recipient)) => super::issued_recovery::recipient_value(
                    &out.recovery_ciphertext_digest,
                    recipient,
                ),
                _ => out.recovery_ciphertext_digest.to_vec(),
            },
        });
    }
    writes.push(StateChange::Put {
        key: supply_keys(domain)?[0].clone(),
        value: supply.encode(),
    });
    Ok(writes)
}

pub(crate) fn economic_declarations(
    pin: [u8; 32],
) -> Result<[crate::native_pipeline::state::frontier::DeclaredAccess; 3]> {
    let mut access =
        supply_keys(pin)?.map(
            |key| crate::native_pipeline::state::frontier::DeclaredAccess {
                key,
                may_put: false,
                may_delete: false,
            },
        );
    access.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(access)
}

pub(crate) fn verified_supply(
    pin: NodeHash,
    mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<(u64, u128, u128, u128)> {
    let [supply, cursor, legacy] = supply_keys(pin)?;
    ensure!(
        read(&legacy)?.is_none(),
        "conflicting legacy economic ledger"
    );
    let s = Supply::decode(&read(&supply)?.context("missing private supply")?)?;
    ensure!(s.founder_bound, "founder not bound");
    // The authenticated cursor supplies actual issuance only. This is
    // not a policy approval or a price certificate.
    let contribution = match read(&cursor)? {
        None => 0,
        Some(bytes) => {
            let policy = bytes
                .get(..32)
                .context("short settlement cursor")?
                .try_into()?;
            Cursor::decode(&bytes, policy)?.actual
        }
    };
    s.check_contribution(contribution)?;
    Ok((s.count, s.issued, s.fees, contribution))
}

impl Domain {
    pub(crate) fn economic_domain(&self) -> Result<NodeHash> {
        ensure!(
            self.chain != 0
                && self.signing_domain != [0; 32]
                && self.founder_binding != [0; 32]
                && self.treasury_binding != [0; 32]
                && self.founder_binding != self.treasury_binding,
            "invalid domain or roles"
        );
        let domain = Sha256::new()
            .chain_update(b"NOV/private-economy/v1\0")
            .chain_update(self.chain.to_be_bytes())
            .chain_update(self.signing_domain)
            .chain_update(self.founder_binding)
            .chain_update(self.treasury_binding)
            .finalize();
        Ok(domain.into())
    }
    /// Derive both expected reward outputs from this exact prefix. Never
    /// accept a client-supplied enrollment rank or amount.
    pub(super) fn next_reward_amounts(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
    ) -> Result<[u128; 2]> {
        let key = [SUPPLY, self.economic_domain()?.as_slice()].concat();
        Supply::decode(
            &read_state_value(reader, parent, &key)?
                .context("missing supply at enrollment prefix")?,
        )?
        .reward()
    }

    /// Review one closed month within a single policy period. Only the
    /// caller's authenticated head is trusted. The close record under that
    /// head names both historical roots and the certified cost. No pricing
    /// authority, year rollover or close writer is provided here.
    pub fn preview_month(
        &self,
        reader: &dyn StateNodeReader,
        head: NodeHash,
        price: MonthlyReferencePrice,
    ) -> Result<MonthlyReferencePrice> {
        let domain = self.economic_domain()?;
        let month = price.effective_month();
        let close_key = [
            b"novovm/private-economy/v1/closed-month/".as_slice(),
            &domain,
            &month.to_be_bytes(),
        ]
        .concat();
        let close =
            read_state_value(reader, head, &close_key)?.context("missing certified month")?;
        ensure!(close.len() == 128, "invalid month close");
        let policy: NodeHash = close[..32].try_into()?;
        ensure!(policy != [0; 32], "empty monthly policy");
        let cost = u128::from_be_bytes(close[112..].try_into()?);
        let supply_key = [SUPPLY, domain.as_slice()].concat();
        let cursor_key = [SETTLEMENT, domain.as_slice()].concat();
        let snapshot = |bytes: &[u8], period: u64| -> Result<(ClosedSupply, Option<Cursor>)> {
            let height = u64::from_be_bytes(bytes[..8].try_into()?);
            let root: NodeHash = bytes[8..].try_into()?;
            let s = Supply::decode(
                &read_state_value(reader, root, &supply_key)?.context("missing monthly supply")?,
            )?;
            ensure!(s.founder_bound, "unbound founder");
            let cursor = read_state_value(reader, root, &cursor_key)?
                .map(|bytes| Cursor::decode(&bytes, policy))
                .transpose()?;
            let contribution = cursor.as_ref().map_or(0, |c| c.actual);
            // Until rollover is defined, a reset is never inferred. The
            // protocol replays the native enrollment schedule for each count.
            let enrollment = s
                .issued
                .checked_sub(INITIAL_SUPPLY_ATOMS)
                .and_then(|v| v.checked_sub(contribution))
                .context("negative enrollment")?;
            Ok((
                ClosedSupply {
                    chain: self.chain,
                    genesis: self.signing_domain,
                    month: period,
                    height,
                    root,
                    issued: s.issued,
                    nonfounder_count: s.count,
                    enrollment,
                    contribution,
                },
                cursor,
            ))
        };
        let (before, start) = snapshot(
            &close[32..72],
            month.checked_sub(1).context("missing prior month")?,
        )?;
        let (after, end) = snapshot(&close[72..112], month)?;
        if let Some(start) = start {
            let end = end.context("missing month-end settlement cursor")?;
            ensure!(
                end.day > start.day
                    && start.annual_limit == end.annual_limit
                    && end.cumulative_limit >= start.cumulative_limit,
                "inconsistent monthly settlement sequence"
            );
        }
        Ok(after.next_price(&before, price, cost)?)
    }

    /// The prior close must commit to the complete settlement. The day key
    /// is independent of draft policy and proposal data. The parent root
    /// cannot be part of a value stored underneath itself. Day::review binds
    /// that root separately. This consumer never creates a close record.
    fn closed_day(
        domain: NodeHash,
        day: &Day,
        work: &[Work],
        outputs: &[Allocation],
        recipient_digest: NodeHash,
    ) -> (Vec<u8>, NodeHash) {
        let key = [
            b"novovm/private-economy/v1/closed-day/".as_slice(),
            &domain,
            &day.day.to_be_bytes(),
        ]
        .concat();
        let mut h = Sha256::new()
            .chain_update(b"NOV/closed-day/settlement/v2\0")
            .chain_update(&key)
            .chain_update(recipient_digest)
            .chain_update(day.policy);
        for n in [
            day.annual_limit,
            day.cumulative_limit,
            day.daily_limit,
            day.prior_in_year,
            day.actual,
        ] {
            h.update(n.to_be_bytes());
        }
        let mut rows: Vec<_> = work.iter().collect();
        rows.sort_unstable_by_key(|r| r.slice);
        h.update((rows.len() as u64).to_be_bytes());
        for r in rows {
            h.update(r.slice);
            h.update(r.evidence);
            h.update(r.beneficiary);
            h.update(r.weight.to_be_bytes());
        }
        h.update((outputs.len() as u64).to_be_bytes());
        for a in outputs {
            h.update(a.beneficiary);
            h.update(a.atoms.to_be_bytes());
            h.update(a.output.note_commitment);
            h.update(a.output.recovery_ciphertext_digest);
        }
        (key, h.finalize().into())
    }

    /// Local-only opening audit against a previously authenticated close.
    /// This does not certify the work, approve a policy, authorize issuance
    /// or demonstrate that a recipient can decrypt its note.
    pub fn preview_day(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
        day: &Day,
        work: &[Work],
        outputs: &[Allocation],
        recipients: &[ContributionRecipient<'_>],
        verifier: &MldsaRuntime,
    ) -> Result<Preview> {
        ensure!(
            self.chain == day.chain
                && self.signing_domain == day.genesis
                && day.parent_root == parent,
            "wrong contribution parent or chain"
        );
        let (recipient_digest, bodies) =
            check_contribution_recipients(reader, verifier, day, outputs, recipients)?;
        Ok(self
            .plan_day(
                reader,
                parent,
                day,
                work,
                outputs,
                &bodies,
                recipient_digest,
            )?
            .0)
    }

    fn plan_day(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
        day: &Day,
        work: &[Work],
        outputs: &[Allocation],
        bodies: &[&[u8]],
        recipient_digest: NodeHash,
    ) -> Result<(Preview, StagedStateUpdate)> {
        ensure!(
            self.chain == day.chain
                && self.signing_domain == day.genesis
                && parent == day.parent_root
                && outputs.len() == bodies.len(),
            "wrong contribution context"
        );
        let domain = self.economic_domain()?;
        let key = [SUPPLY, domain.as_slice()].concat();
        let mut supply =
            Supply::decode(&read_state_value(reader, parent, &key)?.context("missing supply")?)?;
        ensure!(supply.founder_bound, "missing founder binding");
        let cursor = [SETTLEMENT, domain.as_slice()].concat();
        if let Some(bytes) = read_state_value(reader, parent, &cursor)? {
            let last = Cursor::decode(&bytes, day.policy)?;
            ensure!(
                last.day.checked_add(1) == Some(day.day)
                    && last.actual == day.prior_in_year
                    && last.annual_limit == day.annual_limit
                    && last.cumulative_limit <= day.cumulative_limit,
                "inconsistent settlement cursor"
            );
            let previous = Day {
                day: last.day,
                ..*day
            };
            ensure!(
                read_state_value(reader, parent, &previous.settlement_key())?.as_deref()
                    == Some(&[1][..]),
                "missing prior settlement replay marker"
            );
        } else {
            ensure!(day.prior_in_year == 0, "missing prior settlement");
            if let Some(number) = day.day.checked_sub(1) {
                let previous = Day {
                    day: number,
                    ..*day
                };
                ensure!(
                    read_state_value(reader, parent, &previous.settlement_key())?.is_none(),
                    "missing cursor after previously settled day"
                );
            }
        }
        supply.check_contribution(day.prior_in_year)?;
        let review = day.review(work, outputs, |root, k| -> Result<bool> {
            Ok(read_state_value(reader, *root, k)?.is_some())
        })?;
        let (closed_key, expected) = Self::closed_day(domain, day, work, outputs, recipient_digest);
        ensure!(
            read_state_value(reader, parent, &closed_key)?.as_deref() == Some(expected.as_slice()),
            "missing or mismatched certified contribution close"
        );
        let mut writes = Vec::new();
        for id in review.replay_keys {
            writes.push(StateChange::Put {
                key: id.to_vec(),
                value: vec![1],
            });
        }
        let mut recovery_keys = BTreeSet::new();
        let transcript = Sha256::new()
            .chain_update(b"NOV/private-economy/day-preview/v2\0")
            .chain_update(expected)
            .chain_update(domain)
            .chain_update(review.statement);
        let source_statement: NodeHash = transcript.clone().finalize().into();
        for (index, (allocation, body)) in outputs.iter().zip(bodies).enumerate() {
            let out = &allocation.output;
            let note_key =
                private_note_state_key_v1(day.chain, &day.genesis, &out.note_commitment)?;
            let source = IssueSourceV1 {
                role: IssueRoleV1::Contribution,
                parent_root: parent,
                height_or_day: day.day,
                index: index.try_into()?,
                statement: source_statement,
            };
            stage_recovery(
                &note_key,
                out,
                body,
                source,
                &mut recovery_keys,
                &mut writes,
            )?;
            writes.push(StateChange::Put {
                key: note_key,
                value: out.recovery_ciphertext_digest.to_vec(),
            });
        }
        if !recovery_keys.is_empty() {
            require_absent(&read_state_values(
                reader,
                parent,
                &recovery_keys.into_iter().collect::<Vec<_>>(),
            )?)?;
        }
        supply.issued = supply
            .issued
            .checked_add(day.actual)
            .context("supply overflow")?;
        writes.push(StateChange::Put {
            key,
            value: supply.encode(),
        });
        writes.push(StateChange::Put {
            key: cursor,
            value: [
                day.policy.as_slice(),
                &day.day.to_be_bytes(),
                &review.cumulative_atoms.to_be_bytes(),
                &day.annual_limit.to_be_bytes(),
                &day.cumulative_limit.to_be_bytes(),
            ]
            .concat(),
        });
        let stage = stage_private_issuance(reader, parent, &writes)?;
        let statement = transcript.chain_update(stage.root()).finalize().into();
        // Clone the borrowed encrypted bytes only after the entire stage
        // succeeded. The allocation rows and beneficiary tags stay private.
        let deliveries = outputs
            .iter()
            .zip(bodies)
            .map(|(a, body)| IssueOutput {
                output: a.output,
                recovery_ciphertext: body.to_vec(),
            })
            .collect();
        Ok((
            Preview::checked(
                ProposedTree {
                    parent: reader,
                    update: &stage,
                },
                self,
                statement,
                &supply,
                deliveries,
            )?,
            stage,
        ))
    }

    /// This is only the economic subroot. Both the authorization and
    /// independent opening/recovery checks must cover statement before
    /// integrating with the UCA batch. No StateChange escapes this API.
    pub fn preview(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
        height: u64,
        op: Issue,
    ) -> Result<Preview> {
        let (preview, _) = self.plan(reader, parent, height, op)?;
        Ok(preview)
    }

    fn plan(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
        height: u64,
        op: Issue,
    ) -> Result<(Preview, StagedStateUpdate)> {
        self.plan_with_controller(reader, parent, height, op, None)
    }

    /// Only the local signed allocation reviewer supplies controller material.
    /// Raw arithmetic previews never register an asset controller.
    pub(super) fn plan_with_controller(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
        height: u64,
        op: Issue,
        controller: Option<&AssetAccountAuthorityV2>,
    ) -> Result<(Preview, StagedStateUpdate)> {
        self.plan_with_binding(reader, parent, height, op, controller, None)
    }

    pub(super) fn plan_with_binding(
        &self,
        reader: &dyn StateNodeReader,
        parent: NodeHash,
        height: u64,
        op: Issue,
        controller: Option<&AssetAccountAuthorityV2>,
        binding_records: Option<super::private_allocations::EnrollmentRecords>,
    ) -> Result<(Preview, StagedStateUpdate)> {
        let domain = self.economic_domain()?;
        let key = [SUPPLY, domain.as_slice()].concat();
        let mut s = if matches!(op, Issue::Genesis(_)) {
            ensure!(
                parent == empty_root() && height == 0,
                "genesis only at empty root"
            );
            Supply {
                issued: INITIAL_SUPPLY_ATOMS,
                ..Default::default()
            }
        } else {
            Supply::decode(
                &read_state_value(reader, parent, &key)?.context("no private genesis at parent")?,
            )?
        };
        let (kind, request, binding, outputs, amounts) = match op {
            Issue::Genesis(outputs) => {
                ensure!(
                    GENESIS_ALLOCATION_ATOMS.checked_mul(2) == Some(s.issued),
                    "bad genesis supply"
                );
                (
                    0u8,
                    None,
                    self.founder_binding,
                    Some(outputs),
                    [GENESIS_ALLOCATION_ATOMS; 2],
                )
            }
            Issue::Founder { request, binding } => {
                ensure!(
                    !s.founder_bound && binding == self.founder_binding,
                    "invalid founder"
                );
                founder_genesis_enrollment_amounts(height, s.count)?;
                s.founder_bound = true;
                (1, Some(request), binding, None, [0; 2])
            }
            Issue::Reward {
                request,
                binding,
                outputs,
            } => {
                ensure!(
                    height > 1
                        && binding != [0; 32]
                        && binding != self.founder_binding
                        && binding != self.treasury_binding,
                    "invalid beneficiary"
                );
                (2, Some(request), binding, Some(outputs), s.reward()?)
            }
        };
        let mut h = Sha256::new()
            .chain_update(b"NOV/private-economy/statement/v1\0")
            .chain_update(domain)
            .chain_update(parent)
            .chain_update(height.to_be_bytes())
            .chain_update([kind])
            .chain_update(request.unwrap_or_default())
            .chain_update(binding)
            .chain_update(s.encode());
        let mut writes = Vec::new();
        let mut keys = BTreeSet::new();
        if let Some(record) = controller {
            let owner = AccountId::Bytes32(record.account.as_slice().try_into()?);
            ensure!(
                owner.as_bytes() != [0; 32]
                    && private_nov_owner_reference(&owner) == binding
                    && record.asset == NATIVE_NOV_ASSET
                    && record.active
                    && record.current_spend_epoch == 1
                    && (kind != 2 || record.recovery_key_ref.is_none()),
                "invalid initial native controller"
            );
            if kind == 1 {
                // H1 binds the pre-existing founder authority, never rewrites it.
                let address = Account::try_from(owner.as_bytes()).map_err(anyhow::Error::msg)?;
                let original = read_account_authority_with(
                    self.chain,
                    &self.signing_domain,
                    &address,
                    |key| read_state_value(reader, parent, key),
                )?;
                ensure!(original == *record, "founder controller disagrees with H0");
            } else {
                for change in account_record_changes(self.chain, &self.signing_domain, record)? {
                    let StateChange::Put { key, .. } = &change else {
                        anyhow::bail!("unexpected account record deletion");
                    };
                    reserve_fresh(&mut keys, key)?;
                    writes.push(change);
                }
            }
            // The exact record is also part of the source transcript. No
            // plaintext UCA-to-account index or balance key is created.
            h.update(b"NOV/private-economy/controller/v1\0");
            h.update(Sha256::digest(postcard::to_allocvec(record)?));
        }
        if let Some(binding_records) = binding_records {
            ensure!(controller.is_some(), "unexpected enrollment records");
            let records = binding_records.into_changes(kind == 0)?;
            for change in records {
                // Page codecs emit deletes for unused tails. Reserve them for
                // the same parent absence check but never execute a delete.
                let k = match &change {
                    StateChange::Put { key, .. } | StateChange::Delete { key } => key,
                };
                ensure!(k != &key, "enrollment record collides with supply");
                reserve_fresh(&mut keys, k)?;
                if matches!(change, StateChange::Put { .. }) {
                    writes.push(change);
                }
            }
        }
        if let Some(id) = request {
            ensure!(id != [0; 32], "empty registration digest");
            for (tag, value) in [(0u8, id), (1, binding)] {
                let k = founder::marker(domain, tag, value);
                reserve_fresh(&mut keys, &k)?;
                writes.push(StateChange::Put {
                    key: k,
                    value: vec![1],
                });
            }
        }
        let mut deliveries = Vec::new();
        if let Some(pair) = outputs {
            ensure!(
                pair[0].output.recovery_ciphertext_digest
                    != pair[1].output.recovery_ciphertext_digest,
                "duplicate recovery envelope"
            );
            // Compute the complete ordered issue transcript before deriving
            // either slot. The final preview additionally commits to the result root.
            for (item, amount) in pair.iter().zip(amounts) {
                h.update(amount.to_be_bytes());
                h.update(item.output.note_commitment);
                h.update(item.output.recovery_ciphertext_digest);
            }
            let source_statement: NodeHash = h.clone().finalize().into();
            for (index, (item, amount)) in pair.into_iter().zip(amounts).enumerate() {
                let out = item.output;
                ensure!(
                    amount > 0 && out.recovery_ciphertext_digest != [0; 32],
                    "empty issuance"
                );
                let k = private_note_state_key_v1(
                    self.chain,
                    &self.signing_domain,
                    &out.note_commitment,
                )?;
                reserve_fresh(&mut keys, &k)?;
                let source = IssueSourceV1 {
                    role: match (kind, index) {
                        (0, 0) => IssueRoleV1::GenesisFounder,
                        (0, 1) => IssueRoleV1::GenesisTreasury,
                        (2, 0) => IssueRoleV1::EnrollmentReward,
                        (2, 1) => IssueRoleV1::EnrollmentTreasury,
                        _ => anyhow::bail!("invalid native issue output"),
                    },
                    parent_root: parent,
                    height_or_day: height,
                    index: index.try_into()?,
                    statement: source_statement,
                };
                stage_recovery(
                    &k,
                    &out,
                    &item.recovery_ciphertext,
                    source,
                    &mut keys,
                    &mut writes,
                )?;
                writes.push(StateChange::Put {
                    key: k,
                    value: out.recovery_ciphertext_digest.to_vec(),
                });
                deliveries.push(item);
            }
        }
        require_absent(&read_state_values(
            reader,
            parent,
            &keys.into_iter().collect::<Vec<_>>(),
        )?)?;
        writes.push(StateChange::Put {
            key,
            value: s.encode(),
        });
        let stage = stage_private_issuance(reader, parent, &writes)?;
        if let Some(expected) = controller {
            let proposed = ProposedTree {
                parent: reader,
                update: &stage,
            };
            let address =
                Account::try_from(expected.account.as_slice()).map_err(anyhow::Error::msg)?;
            let stored =
                read_account_authority_with(self.chain, &self.signing_domain, &address, |key| {
                    read_state_value(&proposed, stage.root(), key)
                })?;
            ensure!(
                stored == *expected,
                "proposed native authority does not match signed allocation"
            );
        }
        h.update(stage.root());
        Ok((
            Preview::checked(
                ProposedTree {
                    parent: reader,
                    update: &stage,
                },
                self,
                h.finalize().into(),
                &s,
                deliveries,
            )?,
            stage,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::issued_recovery::read_issued_recovery_with_source_v1;
    use super::*;
    use novovm_protocol::private_nov::private_nullifier_state_key_v1;
    use std::collections::BTreeMap;
    // Opaque structural digest for state-only vectors. No signature or credential is asserted.
    const TEST_CLOSE: NodeHash = [0x24; 32];
    // Structural vectors only. No user account, private key, spend or proof.
    #[derive(Default)]
    struct Tree(BTreeMap<NodeHash, Vec<u8>>);
    impl StateNodeReader for Tree {
        fn read_node(&self, h: &NodeHash) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(h).cloned())
        }
    }
    impl Tree {
        fn retain(&mut self, st: StagedStateUpdate) -> NodeHash {
            self.0.extend(st.nodes().clone());
            st.root()
        }
    }
    fn output(i: u8) -> IssueOutput {
        let recovery_ciphertext = vec![1, i];
        IssueOutput {
            output: PrivateNovOutputV1 {
                note_commitment: Sha256::digest([0, i]).into(),
                recovery_ciphertext_digest: Sha256::new()
                    .chain_update(b"NOVOVM/private-recovery/v1\0")
                    .chain_update(&recovery_ciphertext)
                    .finalize()
                    .into(),
            },
            recovery_ciphertext,
        }
    }
    fn domain() -> Domain {
        Domain {
            chain: 1,
            signing_domain: [1; 32],
            founder_binding: [2; 32],
            treasury_binding: [3; 32],
        }
    }
    fn h1() -> Issue {
        Issue::Founder {
            request: [4; 32],
            binding: [2; 32],
        }
    }
    fn reward(r: u8, b: u8, i: u8) -> Issue {
        Issue::Reward {
            request: [r; 32],
            binding: [b; 32],
            outputs: [output(i), output(i + 1)],
        }
    }

    #[test]
    fn proposed_controllers_and_issued_notes_share_one_immutable_prefix() -> Result<()> {
        // Structural authority records only. No signed genesis or real funding.
        let mut t = Tree::default();
        let owner = |id| AccountId::Bytes32([id; 32]);
        let binding = |id| private_nov_owner_reference(&owner(id));
        let d = Domain {
            founder_binding: binding(2),
            treasury_binding: binding(3),
            ..domain()
        };
        let controller = |id| AssetAccountAuthorityV2 {
            account: owner(id).as_bytes().to_vec(),
            asset: NATIVE_NOV_ASSET,
            active: true,
            current_spend_epoch: 1,
            management_key_ref: [id + 10; 32],
            recovery_key_ref: None,
        };
        let read = |tree: &Tree, root, id| {
            let address = Account::try_from(owner(id).as_bytes()).map_err(anyhow::Error::msg)?;
            read_account_authority_with(d.chain, &d.signing_domain, &address, |key| {
                read_state_value(tree, root, key)
            })
        };
        let h0 = || Issue::Genesis([output(1), output(2)]);
        let founder = AssetAccountAuthorityV2 {
            recovery_key_ref: Some([42; 32]),
            ..controller(2)
        };
        assert!(d
            .plan_with_controller(&t, empty_root(), 0, h0(), Some(&controller(3)))
            .is_err());
        let (_, st) = d.plan_with_controller(&t, empty_root(), 0, h0(), Some(&founder))?;
        let r0 = t.retain(st);
        assert_eq!(read(&t, r0, 2)?, founder);
        assert!(read(&t, r0, 3).is_err());
        let bind = || Issue::Founder {
            request: [4; 32],
            binding: d.founder_binding,
        };
        assert!(d
            .plan_with_controller(&t, r0, 1, bind(), Some(&controller(2)))
            .is_err());
        let (p, st) = d.plan_with_controller(&t, r0, 1, bind(), Some(&founder))?;
        assert_eq!(p.recovery_count(), 0);
        assert_eq!(p.issued_atoms, INITIAL_SUPPLY_ATOMS);
        let r1 = t.retain(st);
        let enroll = || Issue::Reward {
            request: [5; 32],
            binding: binding(6),
            outputs: [output(3), output(4)],
        };
        for wrong in [
            controller(7),
            AssetAccountAuthorityV2 {
                account: vec![6; 20],
                ..controller(6)
            },
            AssetAccountAuthorityV2 {
                active: false,
                ..controller(6)
            },
            AssetAccountAuthorityV2 {
                current_spend_epoch: 2,
                ..controller(6)
            },
        ] {
            assert!(d
                .plan_with_controller(&t, r1, 2, enroll(), Some(&wrong))
                .is_err());
        }
        let (_, st) = d.plan_with_controller(&t, r1, 2, enroll(), Some(&controller(6)))?;
        let r2 = t.retain(st);
        assert!(read(&t, r1, 6).is_err());
        assert_eq!(read(&t, r2, 6)?, controller(6));
        assert_eq!(read(&t, r2, 2)?, founder);
        assert!(read(&t, r2, 3).is_err());
        let commitment = output(3).output.note_commitment;
        assert!(read_issued_recovery_v1(&t, r1, d.chain, d.signing_domain, commitment).is_err());
        assert_eq!(
            read_issued_recovery_v1(&t, r2, d.chain, d.signing_domain, commitment)?.output,
            output(3).output
        );
        assert!(d
            .plan_with_controller(&t, r2, 3, enroll(), Some(&controller(6)))
            .is_err());
        Ok(())
    }

    #[test]
    fn contribution_replay_and_supply_share_one_root() -> Result<()> {
        let d = domain();
        let mut t = Tree::default();
        let (_, st) = d.plan(&t, empty_root(), 0, Issue::Genesis([output(1), output(2)]))?;
        let r0 = t.retain(st);
        let (_, st) = d.plan(&t, r0, 1, h1())?;
        let r1 = t.retain(st);
        let mut day = Day {
            chain: d.chain,
            genesis: d.signing_domain,
            parent_root: r1,
            policy: [6; 32],
            day: 1,
            prior_in_year: 0,
            annual_limit: 20,
            cumulative_limit: 15,
            daily_limit: 10,
            actual: 10,
        };
        let rows = |id| {
            [Work {
                slice: [id; 32],
                evidence: [id; 32],
                beneficiary: [7; 32],
                weight: 1,
            }]
        };
        let alloc = |i| {
            [Allocation {
                beneficiary: [7; 32],
                atoms: 10,
                output: output(i).output,
            }]
        };
        // Structural state vectors only. No certification or issuance authority.
        let close = |tree: &mut Tree, day: &Day, id, i| -> Result<NodeHash> {
            let (key, value) =
                Domain::closed_day(d.economic_domain()?, day, &rows(id), &alloc(i), TEST_CLOSE);
            let st = stage_state_update(
                tree,
                day.parent_root,
                &[StateChange::Put {
                    key,
                    value: value.to_vec(),
                }],
            )?;
            Ok(tree.retain(st))
        };
        assert!(d
            .plan_day(&t, r1, &day, &rows(8), &alloc(3), &[&[1, 3]], TEST_CLOSE)
            .is_err());
        let r1 = close(&mut t, &day, 8, 3)?;
        day.parent_root = r1;
        let mut changed = rows(8);
        changed[0].weight += 1;
        assert!(d
            .plan_day(&t, r1, &day, &changed, &alloc(3), &[&[1, 3]], TEST_CLOSE)
            .is_err());
        assert!(d
            .plan_day(&t, r1, &day, &rows(8), &alloc(4), &[&[1, 4]], TEST_CLOSE)
            .is_err());
        assert!(d
            .plan_day(&t, r1, &day, &rows(8), &alloc(3), &[&[1, 4]], TEST_CLOSE)
            .is_err());
        let (p, st) = d.plan_day(&t, r1, &day, &rows(8), &alloc(3), &[&[1, 3]], TEST_CLOSE)?;
        assert!(d
            .plan_day(&t, r1, &day, &rows(8), &alloc(3), &[&[1, 3]], [0x25; 32])
            .is_err());
        assert_eq!(p.recovery_count(), 1);
        assert!(p.proposed_depth_at(0, &output(3).output)? > 0);
        assert_eq!(
            p.recovery_at(0, &output(3).output)?.recovery_ciphertext,
            [1, 3]
        );
        assert!(p.recovery_at(0, &output(4).output).is_err());
        assert_eq!(p.issued_atoms, INITIAL_SUPPLY_ATOMS + 10);
        let r2 = t.retain(st);
        let (stored, source) = read_issued_recovery_with_source_v1(
            &t,
            r2,
            day.chain,
            day.genesis,
            output(3).output.note_commitment,
        )?;
        assert_eq!(stored.recovery_ciphertext, output(3).recovery_ciphertext);
        assert_eq!(source.encode().len(), 64);
        let k =
            private_note_state_key_v1(day.chain, &day.genesis, &output(3).output.note_commitment)?;
        assert!(read_state_value(&t, r1, &k)?.is_none());
        assert_eq!(
            read_state_value(&t, r2, &k)?,
            Some(output(3).output.recovery_ciphertext_digest.to_vec())
        );
        day.parent_root = r2;
        day.cumulative_limit = 20;
        day.prior_in_year = 10;
        assert!(d
            .plan_day(&t, r2, &day, &rows(9), &alloc(4), &[&[1, 4]], TEST_CLOSE)
            .is_err());
        day.day = 2;
        // All failure cases below have their own matching close on a sibling
        // branch. A close mismatch must not mask a failed replay check.
        let branch = |t: &mut Tree,
                      mut scenario: Day,
                      work: &[Work],
                      outputs: &[Allocation],
                      bodies: &[&[u8]],
                      mut changes: Vec<StateChange>|
         -> Result<()> {
            let (key, digest) =
                Domain::closed_day(d.economic_domain()?, &scenario, work, outputs, TEST_CLOSE);
            changes.push(StateChange::Put {
                key,
                value: digest.to_vec(),
            });
            let st = stage_state_update(t, r2, &changes)?;
            scenario.parent_root = t.retain(st);
            ensure!(
                d.plan_day(
                    t,
                    scenario.parent_root,
                    &scenario,
                    work,
                    outputs,
                    bodies,
                    TEST_CLOSE
                )
                .is_err(),
                "invalid sibling settlement accepted"
            );
            Ok(())
        };
        let mut repeated_slice = rows(9);
        repeated_slice[0].slice = [8; 32];
        let mut repeated_evidence = rows(9);
        repeated_evidence[0].evidence = [8; 32];
        for work in [repeated_slice, repeated_evidence] {
            branch(&mut t, Day { ..day }, &work, &alloc(4), &[&[1, 4]], vec![])?;
        }
        // Actual is still 10. A day with zero issuance must not roll its
        // cumulative allowance back from 15 to 14 even though 10 fits.
        branch(
            &mut t,
            Day {
                actual: 0,
                cumulative_limit: 14,
                ..day
            },
            &[],
            &[],
            &[],
            vec![],
        )?;
        branch(
            &mut t,
            Day {
                prior_in_year: 0,
                ..day
            },
            &rows(9),
            &alloc(4),
            &[&[1, 4]],
            vec![StateChange::Delete {
                key: [SETTLEMENT, d.economic_domain()?.as_slice()].concat(),
            }],
        )?;
        let prior_marker = Day { day: 1, ..day }.settlement_key();
        branch(
            &mut t,
            Day { ..day },
            &rows(9),
            &alloc(4),
            &[&[1, 4]],
            vec![StateChange::Delete {
                key: prior_marker.to_vec(),
            }],
        )?;
        let r2 = close(&mut t, &day, 9, 4)?;
        day.parent_root = r2;
        assert!(d
            .plan_day(&t, r2, &day, &rows(8), &alloc(4), &[&[1, 4]], TEST_CLOSE)
            .is_err());
        day.prior_in_year = 0;
        assert!(d
            .plan_day(&t, r2, &day, &rows(9), &alloc(4), &[&[1, 4]], TEST_CLOSE)
            .is_err());
        day.prior_in_year = 10;
        assert!(d
            .plan_day(&t, r2, &day, &rows(9), &alloc(3), &[&[1, 3]], TEST_CLOSE)
            .is_err());
        day.cumulative_limit = 19;
        assert!(d
            .plan_day(&t, r2, &day, &rows(9), &alloc(4), &[&[1, 4]], TEST_CLOSE)
            .is_err());
        day.cumulative_limit = 20;
        let (p, st) = d.plan_day(&t, r2, &day, &rows(9), &alloc(4), &[&[1, 4]], TEST_CLOSE)?;
        assert_eq!(p.issued_atoms, INITIAL_SUPPLY_ATOMS + 20);
        let settled = t.retain(st);
        let (_, st) = d.plan(&t, settled, 8, reward(10, 11, 12))?;
        let end = t.retain(st);
        let price = MonthlyReferencePrice::genesis(5);
        assert!(d.preview_month(&t, end, price).is_err());
        let key = [
            b"novovm/private-economy/v1/closed-month/".as_slice(),
            &d.economic_domain()?,
            &5u64.to_be_bytes(),
        ]
        .concat();
        let record =
            |tree: &mut Tree, policy: NodeHash, prior: NodeHash, cost: u128| -> Result<NodeHash> {
                let value = [
                    policy.as_slice(),
                    &1u64.to_be_bytes(),
                    &prior,
                    &8u64.to_be_bytes(),
                    &end,
                    &cost.to_be_bytes(),
                ]
                .concat();
                let st = stage_state_update(
                    tree,
                    end,
                    &[StateChange::Put {
                        key: key.clone(),
                        value,
                    }],
                )?;
                Ok(tree.retain(st))
            };
        let head = record(&mut t, day.policy, r1, 20)?;
        let quote = d.preview_month(&t, head, price)?;
        assert_eq!(quote, price.schedule_from_closed_cost_period(5, 20, 20)?);
        assert!(d.preview_month(&t, head, quote).is_err());
        for head in [
            record(&mut t, [99; 32], r1, 20)?,
            record(&mut t, day.policy, r1, 0)?,
            record(&mut t, day.policy, settled, 20)?,
            record(&mut t, day.policy, [33; 32], 20)?,
        ] {
            assert!(d.preview_month(&t, head, price).is_err());
        }
        Ok(())
    }
    #[test]
    fn settlement_cursor_enforces_supply_and_allowance() -> Result<()> {
        let mut supply = Supply {
            founder_bound: true,
            issued: INITIAL_SUPPLY_ATOMS,
            ..Supply::default()
        };
        supply.reward()?;
        supply.issued += 5;
        supply.check_contribution(5)?;
        assert!(supply.check_contribution(0).is_err());
        assert!(supply.check_contribution(6).is_err());
        let policy = [7u8; 32];
        let record = |limit: u128| {
            [
                policy.as_slice(),
                &1u64.to_be_bytes(),
                &5u128.to_be_bytes(),
                &10u128.to_be_bytes(),
                &limit.to_be_bytes(),
            ]
            .concat()
        };
        assert!(Cursor::decode(&record(5)[..72], policy).is_err());
        assert!(Cursor::decode(&record(4), policy).is_err());
        assert!(Cursor::decode(&record(11), policy).is_err());
        assert!(Cursor::decode(&record(5), policy).is_ok());
        Ok(())
    }

    #[test]
    fn issuance_boundaries_and_no_free_sponsor() -> Result<()> {
        let mut s = Supply {
            issued: INITIAL_SUPPLY_ATOMS,
            founder_bound: true,
            ..Default::default()
        };
        let initial = s.encode();
        assert!(s.sponsored().is_err());
        assert_eq!(s.encode(), initial);
        let mut credited = 0u128;
        for i in 1..=10000 {
            let old = s.issued;
            let [recipient, treasury] = s.reward()?;
            assert_eq!(s.count, i);
            assert_eq!(s.issued - old, recipient + treasury);
            credited += recipient;
            assert_eq!(s.issued, INITIAL_SUPPLY_ATOMS + credited + s.fees);
            assert_eq!(s.fees, u128::from(i) * UCA_FEE_ATOMS);
        }
        assert_eq!(s.issued - INITIAL_SUPPLY_ATOMS, 77800 * UCA_FEE_ATOMS);
        let before = s.encode();
        assert!(s.reward().is_err());
        assert_eq!(s.encode(), before);
        let supply = s.issued;
        assert_eq!(s.sponsored()?, UCA_FEE_ATOMS);
        assert_eq!(s.count, 10001);
        assert_eq!(s.fees, 10001 * UCA_FEE_ATOMS);
        assert_eq!(s.issued, supply);
        Supply::decode(&s.encode())?.check_contribution(0)?;
        assert!(s.check_contribution(1).is_err());
        s.count = u64::MAX;
        let before = s.encode();
        assert!(s.sponsored().is_err());
        assert_eq!(s.encode(), before);
        Ok(())
    }

    #[test]
    fn source_record_omits_plaintext_role_rank_and_shared_statement() -> Result<()> {
        let item = IssueSourceV1 {
            role: IssueRoleV1::EnrollmentReward,
            parent_root: [7; 32],
            height_or_day: 42,
            index: 0,
            statement: [9; 32],
        };
        let other = IssueSourceV1 {
            role: IssueRoleV1::EnrollmentTreasury,
            index: 1,
            ..item
        };
        let first = item.commitment(b"note1")?.encode();
        let second = other.commitment(b"note2")?.encode();
        assert_ne!(&first[..32], &second[..32]);
        assert_ne!(&first[32..], &second[32..]);
        for bytes in [first, second] {
            assert_eq!(bytes.len(), 64);
            assert!(!bytes
                .windows(32)
                .any(|x| x == item.statement || x == item.parent_root));
            assert!(!bytes
                .windows(8)
                .any(|x| x == item.index.to_be_bytes() || x == item.height_or_day.to_be_bytes()));
        }
        assert!(IssueSourceV1 { index: 1, ..item }
            .commitment(b"note1")
            .is_err());
        Ok(())
    }

    #[test]
    fn issued_note_and_body_without_matching_native_slot_are_rejected() -> Result<()> {
        let d = domain();
        let mut t = Tree::default();
        let (_, st) = d.plan(&t, empty_root(), 0, Issue::Genesis([output(1), output(2)]))?;
        let root = t.retain(st);
        let out = output(1).output;
        let k = private_note_state_key_v1(d.chain, &d.signing_domain, &out.note_commitment)?;
        let read = |tree: &Tree, id| {
            read_issued_recovery_with_source_v1(
                tree,
                root,
                d.chain,
                d.signing_domain,
                output(id).output.note_commitment,
            )
        };
        let (_, founder) = read(&t, 1)?;
        let (_, treasury) = read(&t, 2)?;
        assert!(founder != treasury);
        let (slot, _) = founder.slot(&k, &out.recovery_ciphertext_digest);
        let mut altered = founder.encode();
        altered[0] ^= 1;
        let mut wrong_binding = founder.encode();
        wrong_binding[63] ^= 1;
        let mut changes = vec![
            StateChange::Delete {
                key: source_key(&k),
            },
            StateChange::Delete { key: slot },
        ];
        for value in [
            treasury.encode(),
            altered,
            wrong_binding,
            vec![0; 64],
            vec![1; 81],
        ] {
            changes.push(StateChange::Put {
                key: source_key(&k),
                value,
            });
        }
        for change in changes {
            let staged = stage_state_update(&t, root, &[change])?;
            let changed = t.retain(staged);
            // The note leaf and encrypted recovery bytes remain intact.
            for key in [&k, &recovery_key(&k, 0)] {
                assert_eq!(
                    read_state_value(&t, root, key)?.unwrap(),
                    read_state_value(&t, changed, key)?.unwrap()
                );
            }
            assert!(read_issued_recovery_v1(
                &t,
                changed,
                d.chain,
                d.signing_domain,
                out.note_commitment
            )
            .is_err());
        }
        assert!(read(&t, 1)?.1 == founder);
        Ok(())
    }

    #[test]
    fn issued_recovery_strictly_requires_same_root_parts_and_digest() -> Result<()> {
        let d = domain();
        for len in [254, 255, 510, 511, usize::from(u16::MAX)] {
            let mut t = Tree::default();
            let mut first = output(1);
            let body = vec![42; len];
            first.recovery_ciphertext = body.clone();
            first.output.recovery_ciphertext_digest = Sha256::new()
                .chain_update(b"NOVOVM/private-recovery/v1\0")
                .chain_update(&body)
                .finalize()
                .into();
            let out = first.output;
            let (_, st) = d.plan(&t, empty_root(), 0, Issue::Genesis([first, output(2)]))?;
            let root = t.retain(st);
            let read = |t: &Tree, at| {
                read_issued_recovery_v1(t, at, d.chain, d.signing_domain, out.note_commitment)
            };
            let item = read(&t, root)?;
            assert_eq!(item.output, out);
            assert_eq!(item.recovery_ciphertext, body);
            assert!(read(&t, empty_root()).is_err());
            assert!(read_issued_recovery_v1(
                &t,
                root,
                d.chain + 1,
                d.signing_domain,
                out.note_commitment
            )
            .is_err());
            let key = private_note_state_key_v1(d.chain, &d.signing_domain, &out.note_commitment)?;
            let part = recovery_key(&key, ((len + 1) / RECOVERY_PART).try_into()?);
            let mut value = read_state_value(&t, root, &part)?.unwrap();
            *value.last_mut().unwrap() ^= 1;
            for change in [
                StateChange::Put {
                    key: part.clone(),
                    value,
                },
                StateChange::Delete { key: part.clone() },
                StateChange::Put {
                    key: recovery_key(&key, 0),
                    value: vec![0],
                },
                StateChange::Put {
                    key: key.clone(),
                    value: vec![8; 32],
                },
                StateChange::Delete { key: key.clone() },
            ] {
                let changed = stage_state_update(&t, root, &[change])?;
                let changed = t.retain(changed);
                assert!(read(&t, changed).is_err());
            }
            assert_eq!(read(&t, root)?.recovery_ciphertext, body);
        }
        Ok(())
    }

    #[test]
    fn proposed_membership_requires_the_exact_native_note_and_body() -> Result<()> {
        let t = Tree::default();
        let d = domain();
        let (preview, stage) =
            d.plan(&t, empty_root(), 0, Issue::Genesis([output(1), output(2)]))?;
        let tree = ProposedTree {
            parent: &t,
            update: &stage,
        };
        let expected = output(1);
        let depth = delivery_depth(&tree, &d, &expected)?;
        assert_eq!(preview.proposed_depth_at(0, &expected.output)?, depth);
        assert!(preview.proposed_depth_at(1, &expected.output).is_err());
        assert!(delivery_depth(&tree, &d, &output(3)).is_err());
        let mut substituted = output(2);
        substituted.output.note_commitment = expected.output.note_commitment;
        // The encrypted bytes match their digest, but the digest does not
        // belong to this commitment at the proposed root.
        check_private_nov_recovery_v1(&substituted.output, &substituted.recovery_ciphertext)?;
        assert!(delivery_depth(&tree, &d, &substituted).is_err());
        assert!(delivery_depth(&tree, &Domain { chain: 2, ..d }, &expected).is_err());
        Ok(())
    }

    #[test]
    fn preview_recovery_rejects_relabelled_or_damaged_material() -> Result<()> {
        let mut p = domain().preview(
            &Tree::default(),
            empty_root(),
            0,
            Issue::Genesis([output(1), output(2)]),
        )?;
        let expected = output(1).output;
        assert_eq!(p.recovery_at(0, &expected)?.recovery_ciphertext, [1, 1]);
        assert!(p.recovery_at(1, &expected).is_err());
        assert!(p.recovery_at(usize::MAX, &expected).is_err());
        let mut changed = expected;
        changed.note_commitment[0] ^= 1;
        assert!(p.recovery_at(0, &changed).is_err());
        changed = expected;
        changed.recovery_ciphertext_digest[0] ^= 1;
        assert!(p.recovery_at(0, &changed).is_err());
        p.statement[0] ^= 1;
        assert!(p.recovery_at(0, &expected).is_err());
        p.statement[0] ^= 1;
        p.proposed_root[0] ^= 1;
        assert!(p.recovery_at(0, &expected).is_err());
        p.proposed_root[0] ^= 1;
        p.deliveries[0].recovery_ciphertext[0] ^= 1;
        assert!(p.recovery_at(0, &expected).is_err());
        Ok(())
    }

    #[test]
    fn genesis3_issuance_rejects_mixed_parent_and_writes() -> Result<()> {
        use novovm_protocol::native_economics::NativeEconomicStateV1;
        let mut tree = Tree::default();
        let ledger = NativeEconomicStateV1::STATE_KEY;
        let old = StateChange::Put {
            key: ledger.to_vec(),
            value: vec![1],
        };
        let polluted = tree.retain(stage_state_update(&tree, empty_root(), &[old])?);
        let d = domain();
        let (_, clean) = d.plan(
            &tree,
            empty_root(),
            0,
            Issue::Genesis([output(1), output(2)]),
        )?;
        let clean_root = tree.retain(clean);
        let mixed = tree.retain(stage_state_update(
            &tree,
            clean_root,
            &[StateChange::Put {
                key: ledger.to_vec(),
                value: vec![1],
            }],
        )?);
        assert!(d.preview(&tree, mixed, 1, h1()).is_err());
        assert!(d.preview(&tree, clean_root, 1, h1()).is_ok());
        let valid = StateChange::Put {
            key: SUPPLY.to_vec(),
            value: vec![1],
        };
        assert!(stage_private_issuance(&tree, polluted, &[valid.clone()]).is_err());
        for key in [ledger, b"novovm/replacement/nov-direct/v1/balance/test"] {
            for change in [
                StateChange::Delete { key: key.to_vec() },
                StateChange::Put {
                    key: key.to_vec(),
                    value: vec![0; 16],
                },
            ] {
                assert!(
                    stage_private_issuance(&tree, empty_root(), &[valid.clone(), change]).is_err()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn atomic_genesis_founder_reward_and_reopen() -> Result<()> {
        let mut t = Tree::default();
        let d = domain();
        let genesis = || Issue::Genesis([output(1), output(2)]);
        assert!(d
            .preview(&t, empty_root(), 0, Issue::Genesis([output(1), output(1)]))
            .is_err());
        let mut missing = output(2);
        missing.recovery_ciphertext.clear();
        assert!(d
            .preview(&t, empty_root(), 0, Issue::Genesis([output(1), missing]))
            .is_err());
        let (g, st) = d.plan(&t, empty_root(), 0, genesis())?;
        assert_eq!(g.recovery_count(), 2);
        assert_eq!(
            g.recovery_at(1, &output(2).output)?.recovery_ciphertext,
            [1, 2]
        );
        assert_eq!(g.issued_atoms, INITIAL_SUPPLY_ATOMS);
        let r0 = t.retain(st);
        assert!(d.preview(&t, r0, 0, genesis()).is_err());
        assert!(d.preview(&t, r0, 2, reward(5, 6, 3)).is_err());
        let (f, st) = d.plan(&t, r0, 1, h1())?;
        assert_eq!(f.recovery_count(), 0);
        assert!(f.recovery_at(0, &output(1).output).is_err());
        assert_eq!(
            (f.issued_atoms, f.identity_fees_atoms),
            (INITIAL_SUPPLY_ATOMS, 0)
        );
        let r1 = t.retain(st);
        assert!(d.preview(&t, r1, 1, h1()).is_err());
        assert!(d.preview(&t, r1, 2, reward(5, 3, 3)).is_err());
        let mut bad = reward(5, 6, 3);
        if let Issue::Reward { outputs, .. } = &mut bad {
            outputs[1] = output(1);
        }
        assert!(d.preview(&t, r1, 2, bad).is_err());
        let mut swapped = reward(5, 6, 3);
        if let Issue::Reward {
            outputs: [a, b], ..
        } = &mut swapped
        {
            std::mem::swap(&mut a.recovery_ciphertext, &mut b.recovery_ciphertext);
        }
        assert!(d.preview(&t, r1, 2, swapped).is_err());
        let (p, st) = d.plan(&t, r1, 2, reward(5, 6, 3))?;
        assert_eq!(p.issued_atoms, INITIAL_SUPPLY_ATOMS + 50 * UCA_FEE_ATOMS);
        assert_eq!(p.recovery_count(), 2);
        assert!(p.proposed_depth_at(1, &output(4).output)? > 0);
        for (index, id) in [3, 4].into_iter().enumerate() {
            let expected = output(id);
            let read = p.recovery_at(index, &expected.output)?;
            assert_eq!(read.recovery_ciphertext, expected.recovery_ciphertext);
        }
        assert_eq!(p.identity_fees_atoms, UCA_FEE_ATOMS);
        assert_eq!(
            d.next_reward_amounts(&t, r1)?,
            [49 * UCA_FEE_ATOMS, UCA_FEE_ATOMS]
        );
        assert!(d.next_reward_amounts(&t, empty_root()).is_err());
        let parent = t.retain(st);
        let t = Tree(t.0.clone());
        for i in 1..=4 {
            let out = output(i).output;
            let k = private_note_state_key_v1(d.chain, &d.signing_domain, &out.note_commitment)?;
            assert_eq!(
                read_state_value(&t, parent, &k)?,
                Some(out.recovery_ciphertext_digest.to_vec())
            );
            let (stored, source) = read_issued_recovery_with_source_v1(
                &t,
                parent,
                d.chain,
                d.signing_domain,
                out.note_commitment,
            )?;
            assert_eq!(stored.recovery_ciphertext, output(i).recovery_ciphertext);
            assert_eq!(source.encode().len(), 64);
            if i > 2 {
                assert!(read_state_value(&t, r1, &k)?.is_none());
            }
        }
        for op in [reward(5, 7, 5), reward(7, 6, 5), reward(7, 8, 3)] {
            assert!(d.preview(&t, parent, 3, op).is_err());
        }
        assert_eq!(
            p.statement,
            d.preview(&t, r1, 2, reward(5, 6, 3))?.statement
        );
        assert_ne!(
            p.statement,
            d.preview(&t, r1, 2, reward(5, 6, 7))?.statement
        );
        assert!(Domain { chain: 2, ..d }
            .preview(&t, parent, 3, reward(7, 8, 5))
            .is_err());
        Ok(())
    }

    #[test]
    fn same_batch_and_persisted_nullifier_rejected() -> Result<()> {
        let d = domain();
        let mut t = Tree::default();
        let key = private_nullifier_state_key_v1(d.chain, &d.signing_domain, &[9; 32])?;
        let other = private_nullifier_state_key_v1(d.chain, &d.signing_domain, &[8; 32])?;
        let mut taken = BTreeSet::new();
        reserve_fresh(&mut taken, &key)?;
        assert!(reserve_fresh(&mut taken, &key).is_err());
        require_absent(&read_state_values(
            &t,
            empty_root(),
            std::slice::from_ref(&key),
        )?)?;
        let st = stage_state_update(
            &t,
            empty_root(),
            &[StateChange::Put {
                key: key.clone(),
                value: vec![1],
            }],
        )?;
        let root = t.retain(st);
        let reopened = Tree(t.0.clone());
        assert!(
            require_absent(&read_state_values(&reopened, root, &[other.clone(), key])?).is_err()
        );
        assert!(read_state_value(&reopened, root, &other)?.is_none());
        Ok(())
    }
    // Persistence regression only. No finalized header or admission decision is made.
    #[test]
    fn reopen_native_tree_rejects_spent_identifier() -> Result<()> {
        struct Disk(rocksdb::DB);
        impl StateNodeReader for Disk {
            fn read_node(&self, h: &NodeHash) -> Result<Option<Vec<u8>>> {
                Ok(self.0.get(h)?)
            }
        }
        let dir =
            std::env::temp_dir().join(format!("nov-private-root-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&dir)?;
        let d = domain();
        let db = Disk(rocksdb::DB::open_default(&dir)?);
        let (_, initial) = d.plan(&db, empty_root(), 0, Issue::Genesis([output(1), output(2)]))?;
        let persist = |db: &Disk, st: &StagedStateUpdate| -> Result<()> {
            let mut batch = rocksdb::WriteBatch::default();
            for (h, b) in st.nodes() {
                batch.put(h, b);
            }
            batch.put(b"test-head", st.root());
            let mut opts = rocksdb::WriteOptions::default();
            opts.set_sync(true);
            db.0.write_opt(batch, &opts)?;
            Ok(())
        };
        persist(&db, &initial)?;
        let k = private_nullifier_state_key_v1(d.chain, &d.signing_domain, &[9; 32])?;
        let change = StateChange::Put {
            key: k.clone(),
            value: vec![1],
        };
        require_absent(&read_state_values(
            &db,
            initial.root(),
            std::slice::from_ref(&k),
        )?)?;
        let st = stage_state_update(&db, initial.root(), &[change])?;
        persist(&db, &st)?;
        drop(db);
        let db = Disk(rocksdb::DB::open_for_read_only(
            &rocksdb::Options::default(),
            &dir,
            false,
        )?);
        let root: NodeHash = db.0.get(b"test-head")?.unwrap().try_into().unwrap();
        assert_eq!(root, st.root());
        let stored = read_issued_recovery_v1(
            &db,
            root,
            d.chain,
            d.signing_domain,
            output(1).output.note_commitment,
        )?;
        assert_eq!(stored.recovery_ciphertext, output(1).recovery_ciphertext);
        assert!(require_absent(&read_state_values(&db, root, &[k])?).is_err());
        assert!(d
            .preview(&db, root, 0, Issue::Genesis([output(3), output(4)]))
            .is_err());
        drop(db);
        rocksdb::DB::destroy(&rocksdb::Options::default(), &dir)?;
        Ok(())
    }
}
