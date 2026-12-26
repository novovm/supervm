//! `round-bft-transport/v1`: NEW development-only opaque network messages.
//!
//! Call encoding, body hashing and decoding on the assembly/ingress owner, NOT
//! the consensus poll loop. These operations deliberately inspect a whole body.
//! The bounded fragment layer moves bytes; neither its digest nor `body_id`
//! authenticates business inputs. A proposal's body reference is untrusted and
//! unsigned metadata. Before voting the host must independently pin its context,
//! construct BatchRequest with LOCAL fee policy, execute the original bytes and
//! compare the resulting BlockStatement. This codec grants no such authority.

use super::wire::{self, Hash, Proposal, Quorum, Vote};
use crate::native_pipeline::execution::plan::BatchContext;
use crate::native_pipeline::ingress::apfl::{ApflLimits, ApflTransferBatch};
use anyhow::{ensure, Context, Result};
use novovm_network::novorudp::fragments::{OutgoingMessage, MAX_MESSAGE_BYTES};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const PROTOCOL: &str = "round-bft-transport/v1";
const MAGIC: &[u8; 8] = b"NVHOSTN1";
const PREFIX_BYTES: usize = 11;
const CONTEXT_BYTES: usize = 308;

mod early;
pub use early::{early_body_id, EarlyBodyScope};
mod transactions;
pub use transactions::TransactionsScope;
pub mod probe;
pub use probe::NetworkProbe;
mod apfl;
pub use apfl::{apfl_body_id, apfl_early_body_id};
mod uca;
#[cfg(all(feature = "iroh-transport", feature = "consensus-qualification"))]
pub(crate) use uca::reference_size;
pub use uca::uca_body_id;
pub(crate) use uca::{
    candidate_body_id, candidate_body_id_and_wire_len, candidate_request, native_v4,
    native_v4_policy, stored_body, uca_body_reference,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Shared authenticated relative-time exchange; never execution evidence.
    NetworkTime(novovm_network::network_time::coordination::TimeExchangeV1),
    /// Explicit opt-in, fixed non-business diagnostic (tag 21). Older nodes
    /// reject it. It never enters execution, voting, chat or persistence.
    NetworkProbe(NetworkProbe),
    Body {
        context: BatchContext,
        raw_transactions: Vec<Vec<u8>>,
    },
    Proposal {
        proposal: Proposal,
        valid_quorum: Option<Quorum>,
        body_id: Hash,
    },
    Vote(Vote),
    /// Same-round signed evidence for catch-up only; not a decision QC.
    FarRoundWitness(Vec<Vote>),
    Decision {
        proposal: Proposal,
        certificate: Quorum,
        body_id: Hash,
    },
    RequestBody {
        body_id: Hash,
    },
    /// Ask for an already decided block extending THIS exact parent. This is
    /// a development-v1 message extension (tag 6); older decoders reject it.
    /// A request grants neither archive authority nor permission to sign.
    RequestDecision {
        context: wire::Context,
    },
    /// Optional parent-independent raw input, never a candidate or a vote.
    /// Tags 7/8 carry their own explicit payload version; old decoders reject.
    EarlyBody {
        scope: EarlyBodyScope,
        raw_transactions: Vec<Vec<u8>>,
    },
    /// A small reference to one immutable announcement. The controller must
    /// check the origin/round and authorize this exact parent independently.
    BindBody {
        scope: EarlyBodyScope,
        announcement_id: Hash,
        context: BatchContext,
    },
    /// Non-authoritative input gossip. It has neither parent/leader privileges
    /// nor a receipt. Every receiving pool must independently authenticate it.
    Transactions {
        scope: TransactionsScope,
        raw_transactions: Vec<Vec<u8>>,
    },
    /// Flow credit only: a complete input was handed to a bounded consumer.
    /// NOT signature validation, pool admission, durability or finality.
    TransactionsTaken {
        scope: TransactionsScope,
        fragment_id: Hash,
    },
    /// Structured transfer input; the canonical V3 body identity is unchanged.
    /// Tags 11--13 have payload version 1 and do not grant execution authority.
    ApflBody {
        context: BatchContext,
        batch: Arc<ApflTransferBatch>,
    },
    ApflEarlyBody {
        scope: EarlyBodyScope,
        batch: Arc<ApflTransferBatch>,
    },
    ApflTransactions {
        scope: TransactionsScope,
        batch: Arc<ApflTransferBatch>,
    },
    /// Explicit NUAS structural body (tag 14), not a V3 reinterpretation.
    /// Locator hints are untrusted; execution rechecks the exact parent state.
    AssetBody {
        context: BatchContext,
        batch: Arc<novovm_protocol::uca_spend_batch::AssetSpendBatchV3>,
    },
    /// NUAS structural application input (tag 15). Transport custody is not
    /// signature admission or UCA spending authority.
    AssetTransactions {
        scope: TransactionsScope,
        batch: Arc<novovm_protocol::uca_spend_batch::AssetSpendBatchV3>,
    },
    /// One bounded pending-input window on the existing authenticated peer lane.
    PullPendingAssets {
        session: [u8; 16],
    },
    /// Optional current-proposer NUAP pool keys (tag 25). The full original
    /// body remains available under RequestBody. No authority or votes here.
    ApplicationBodyReference {
        context: BatchContext,
        body_id: Hash,
        transactions: Vec<Hash>,
    },
    /// Ordered pool locators for an exact v2 body (tag 20), not a candidate or
    /// signature proof. Reconstructed rows must match the full body commitment.
    AssetBodyReference {
        context: BatchContext,
        body_id: Hash,
        transactions: Vec<Hash>,
    },
}

/// Operational decoder ceilings, not activated production block parameters.
#[derive(Clone, Copy, Debug)]
pub struct DecodeLimits {
    pub transactions: usize,
    pub transaction_bytes: usize,
    pub body_bytes: usize,
    pub message_bytes: usize,
}

impl DecodeLimits {
    fn validate(self) -> Result<()> {
        ensure!(
            (1..=65_536).contains(&self.transactions)
                && self.transaction_bytes > 0
                && self.transaction_bytes <= self.body_bytes
                && self.body_bytes <= self.message_bytes
                && (PREFIX_BYTES..=MAX_MESSAGE_BYTES).contains(&self.message_bytes),
            "invalid host network codec limits"
        );
        Ok(())
    }
}

/// Largest verified Proposal/Vote/Decision envelope. Derive from the original
/// evidence codec, including a full-set QC, not from a historical signature size.
pub(super) fn durable_control_bound(validators: usize, limits: DecodeLimits) -> Result<usize> {
    let (vote, proposal, quorum) = wire::evidence_wire_bounds(validators)?;
    let proposal_with_qc = PREFIX_BYTES + 4 + proposal + 1 + 4 + quorum + 32;
    Ok(proposal_with_qc
        .max(PREFIX_BYTES + 4 + vote)
        .min(limits.message_bytes))
}

/// Derive once from the locally pinned chain, never from an incoming message.
pub fn fragment_domain(chain_id: u64, genesis: Hash, protocol: Hash) -> Hash {
    let mut digest = Sha256::new();
    digest.update(b"novovm-round-bft-transport/v1/fragments\0");
    digest.update(chain_id.to_be_bytes());
    digest.update(genesis);
    digest.update(protocol);
    digest.finalize().into()
}

/// Full-body work; call once on the assembly owner and retain the immutable
/// prepared message for bounded frame retries. Its ID is a fragment ID, not a
/// BodyId, executed candidate, block value or consensus decision identity.
pub fn prepare_message(
    domain: Hash,
    message: &Message,
    limits: DecodeLimits,
) -> Result<OutgoingMessage> {
    OutgoingMessage::new(domain, encode(message, limits)?, limits.message_bytes)
}

/// Commits every context field and every ordered original transaction byte.
/// Transport budgets do not enter the identity; no peer-supplied tx hash does.
pub fn body_id(
    context: &BatchContext,
    raw_transactions: &[Vec<u8>],
    limits: DecodeLimits,
) -> Result<Hash> {
    limits.validate()?;
    // Hash the same canonical envelope without copying the entire block.
    let len = checked_payload_len(context, raw_transactions, limits)?;
    let mut header = Vec::with_capacity(CONTEXT_BYTES + 4);
    append_context(&mut header, context);
    header.extend_from_slice(&u32::try_from(raw_transactions.len())?.to_be_bytes());
    let mut digest = raw_body_hasher(len);
    digest.update(header);
    for row in raw_transactions {
        digest.update(u32::try_from(row.len())?.to_be_bytes());
        digest.update(row);
    }
    Ok(digest.finalize().into())
}

fn raw_body_hasher(len: usize) -> Sha256 {
    let mut digest = Sha256::new();
    digest.update(b"novovm-round-bft-transport/v1/body\0");
    digest.update((len as u64).to_be_bytes());
    digest
}

#[cfg(feature = "iroh-transport")]
fn raw_body_hash(payload: &[u8]) -> Hash {
    let mut digest = raw_body_hasher(payload.len());
    digest.update(payload);
    digest.finalize().into()
}

/// Recover the original body identity from a locally encoded raw proposal.
/// The host prefix is framing and does not enter the body commitment.
#[cfg(feature = "iroh-transport")]
pub(crate) fn encoded_raw_body_id(bytes: &[u8]) -> Result<Hash> {
    ensure!(
        bytes.len() > PREFIX_BYTES
            && &bytes[..8] == MAGIC
            && bytes[8..10] == 1u16.to_be_bytes()
            && bytes[10] == 1,
        "encoded proposal is not a raw body"
    );
    Ok(raw_body_hash(&bytes[PREFIX_BYTES..]))
}

pub fn encode(message: &Message, limits: DecodeLimits) -> Result<Vec<u8>> {
    limits.validate()?;
    let mut out = Vec::from(MAGIC.as_slice());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.push(match message {
        Message::Body { .. } => 1,
        Message::Proposal { .. } => 2,
        Message::Vote(_) => 3,
        Message::Decision { .. } => 4,
        Message::RequestBody { .. } => 5,
        Message::RequestDecision { .. } => 6,
        Message::EarlyBody { .. } => 7,
        Message::BindBody { .. } => 8,
        Message::Transactions { .. } => 9,
        Message::TransactionsTaken { .. } => 10,
        Message::ApflBody { .. } => 11,
        Message::ApflEarlyBody { .. } => 12,
        Message::ApflTransactions { .. } => 13,
        Message::AssetBody { .. } => 14,
        Message::AssetTransactions { .. } => 15,
        Message::AssetBodyReference { .. } => 20,
        Message::ApplicationBodyReference { .. } => 25,
        Message::NetworkProbe(_) => 21,
        Message::NetworkTime(_) => 22,
        Message::FarRoundWitness(_) => 23,
        Message::PullPendingAssets { .. } => 24,
    });
    match message {
        Message::Body {
            context,
            raw_transactions,
        } => append_body(&mut out, context, raw_transactions, limits)?,
        Message::Proposal {
            proposal,
            valid_quorum,
            body_id,
        } => {
            append_blob(&mut out, &wire::encode_proposal(proposal)?, limits)?;
            out.push(u8::from(valid_quorum.is_some()));
            if let Some(quorum) = valid_quorum {
                append_blob(&mut out, &wire::encode_quorum(quorum)?, limits)?;
            }
            out.extend_from_slice(body_id);
        }
        Message::Vote(vote) => append_blob(&mut out, &wire::encode_vote(vote)?, limits)?,
        Message::FarRoundWitness(votes) => {
            ensure!(
                (1..=wire::MAX_VALIDATORS).contains(&votes.len()),
                "invalid far-round vote count"
            );
            let (vote_bytes, _, _) = wire::evidence_wire_bounds(1)?;
            ensure!(
                PREFIX_BYTES + 2 + votes.len() * vote_bytes <= limits.message_bytes,
                "far-round witness exceeds byte budget"
            );
            out.extend_from_slice(&(votes.len() as u16).to_be_bytes());
            for vote in votes {
                out.extend_from_slice(&wire::encode_vote(vote)?);
            }
        }
        Message::Decision {
            proposal,
            certificate,
            body_id,
        } => {
            append_blob(&mut out, &wire::encode_proposal(proposal)?, limits)?;
            append_blob(&mut out, &wire::encode_quorum(certificate)?, limits)?;
            out.extend_from_slice(body_id);
        }
        Message::RequestBody { body_id } => out.extend_from_slice(body_id),
        Message::RequestDecision { context } => {
            context.validate_shape()?;
            out.extend_from_slice(&context.chain_id.to_be_bytes());
            out.extend_from_slice(&context.genesis_config_commitment);
            out.extend_from_slice(&context.protocol_commitment);
            out.extend_from_slice(&context.epoch.to_be_bytes());
            out.extend_from_slice(&context.validator_set_hash);
            out.extend_from_slice(&context.height.to_be_bytes());
            out.extend_from_slice(&context.parent_block_hash);
            out.extend_from_slice(&context.parent_decision_hash);
        }
        Message::EarlyBody {
            scope,
            raw_transactions,
        } => {
            early::append_body(&mut out, scope, raw_transactions, limits)?;
        }
        Message::BindBody {
            scope,
            announcement_id,
            context,
        } => {
            early::append_bind(&mut out, scope, announcement_id, context, limits)?;
        }
        Message::Transactions {
            scope,
            raw_transactions,
        } => {
            transactions::append(&mut out, scope, raw_transactions, limits)?;
        }
        Message::TransactionsTaken { scope, fragment_id } => {
            transactions::append_taken(&mut out, scope, fragment_id)?;
        }
        Message::ApflBody { context, batch } => {
            apfl::append_body(&mut out, context, batch, limits)?;
        }
        Message::ApflEarlyBody { scope, batch } => {
            apfl::append_early(&mut out, scope, batch, limits)?;
        }
        Message::ApflTransactions { scope, batch } => {
            apfl::append_transactions(&mut out, scope, batch, limits)?;
        }
        Message::AssetBody { context, batch } => {
            uca::append_body(&mut out, context, batch, limits)?;
        }
        Message::AssetTransactions { scope, batch } => {
            uca::append_transactions(&mut out, scope, batch, limits)?;
        }
        Message::PullPendingAssets { session } => {
            ensure!(*session != [0; 16], "empty pending pull session");
            out.extend_from_slice(session);
        }
        Message::NetworkProbe(probe) => probe.append(&mut out)?,
        Message::NetworkTime(time) => out.extend_from_slice(&time.encode()?),
        Message::ApplicationBodyReference {
            context,
            body_id,
            transactions,
        } => uca::append_application_reference(&mut out, context, body_id, transactions, limits)?,
        Message::AssetBodyReference {
            context,
            body_id,
            transactions,
        } => uca::append_reference(&mut out, context, body_id, transactions, limits)?,
    }
    ensure!(
        out.len() <= limits.message_bytes,
        "host network message exceeds byte budget"
    );
    Ok(out)
}

/// Solicited recovery has its own transport-completion identity. A realtime
/// object may have been consumed while outside the bounded consensus window;
/// that DONE must not suppress the later reply to an exact current request.
/// Tags 16--19 preserve every signed/body payload byte and the existing lanes.
/// This is NOT a new candidate identity or permission to execute/publish.
pub(crate) fn encode_recovery_reply(message: &Message, limits: DecodeLimits) -> Result<Vec<u8>> {
    let tag = match message {
        Message::Decision { .. } => 16,
        Message::Body { .. } => 17,
        Message::ApflBody { .. } => 18,
        Message::AssetBody { .. } => 19,
        _ => anyhow::bail!("recovery reply requires exact decision or body"),
    };
    let mut bytes = encode(message, limits)?;
    bytes[10] = tag;
    Ok(bytes)
}

/// An incomplete reply can only inform source rotation. The full object,
/// exact body ID and signed evidence are still checked after reassembly.
pub(super) fn recovery_body_prefix(bytes: &[u8], parent: &wire::Context) -> bool {
    if bytes.get(10) != Some(&17) || !matches!(message_lane(bytes), Ok(1)) {
        return false;
    }
    read_context(&mut Reader {
        bytes,
        offset: PREFIX_BYTES,
    })
    .is_ok_and(|c| {
        c.chain_id == parent.chain_id
            && c.genesis_config_commitment == parent.genesis_config_commitment
            && c.protocol_commitment == parent.protocol_commitment
            && c.parent_block_hash == parent.parent_block_hash
            && c.parent_height.checked_add(1) == Some(parent.height)
            && c.height == parent.height
    })
}

/// Allocation-free lane classification for the ingress owner's reservation.
/// This checks only the wire prefix; it grants no decode or signing authority.
#[cfg(test)]
pub(crate) fn body_prefix(bytes: &[u8]) -> Result<bool> {
    Ok(message_lane(bytes)? == 1)
}

/// Separate raw input from both consensus control and candidate body queues.
pub(crate) fn message_lane(bytes: &[u8]) -> Result<usize> {
    ensure!(bytes.len() >= PREFIX_BYTES, "truncated host network prefix");
    ensure!(
        &bytes[..8] == MAGIC && bytes[8..10] == 1u16.to_be_bytes(),
        "host network protocol/version mismatch"
    );
    match bytes[10] {
        1 | 7 | 11 | 12 | 14 | 17..=20 | 25 => Ok(1),
        2..=6 | 8 | 10 | 16 | 21..=23 => Ok(0),
        9 | 13 | 15 | 24 => Ok(2),
        _ => anyhow::bail!("unknown host network message kind"),
    }
}

pub fn decode(bytes: &[u8], limits: DecodeLimits) -> Result<Message> {
    limits.validate()?;
    ensure!(
        bytes.len() >= PREFIX_BYTES && bytes.len() <= limits.message_bytes,
        "invalid host network message length"
    );
    let mut reader = Reader { bytes, offset: 0 };
    ensure!(
        reader.take(8)? == MAGIC && reader.take(2)? == 1u16.to_be_bytes(),
        "host network protocol/version mismatch"
    );
    // Reply envelopes differ only in delivery purpose. Reuse all original
    // payload preflights/readers; canonical business/evidence identity does not
    // include this transport namespace. Unknown kinds still fail closed.
    let kind = match reader.byte()? {
        16 => 4,
        17 => 1,
        18 => 11,
        19 => 14,
        kind => kind,
    };
    let message = match kind {
        1 => {
            let context = read_context(&mut reader)?;
            let count = reader.u32()? as usize;
            ensure!(
                count > 0 && count <= limits.transactions && count <= reader.remaining() / 5,
                "transaction count exceeds input or budget"
            );
            // Preflight the entire body BEFORE allocating a transaction vector
            // or any raw transaction. A forged count cannot reserve huge memory.
            let mut scan = reader.clone();
            let mut total = 0usize;
            for _ in 0..count {
                let raw = scan.blob(limits.body_bytes)?;
                ensure!(
                    body_row_fits(raw, &context, limits),
                    "raw body row exceeds its profile bound"
                );
                total = total
                    .checked_add(raw.len())
                    .context("body length overflow")?;
                ensure!(total <= limits.body_bytes, "raw body exceeds byte budget");
            }
            ensure!(scan.remaining() == 0, "host body has trailing bytes");
            let mut raw_transactions = Vec::with_capacity(count);
            for _ in 0..count {
                raw_transactions.push(reader.blob(limits.body_bytes)?.to_vec());
            }
            Message::Body {
                context,
                raw_transactions,
            }
        }
        2 => {
            let proposal = wire::decode_proposal(reader.blob(wire::MAX_WIRE_BYTES)?)?;
            let valid_quorum = match reader.byte()? {
                0 => None,
                1 => Some(wire::decode_quorum(reader.blob(wire::MAX_WIRE_BYTES)?)?),
                _ => anyhow::bail!("noncanonical optional quorum tag"),
            };
            Message::Proposal {
                proposal,
                valid_quorum,
                body_id: reader.hash()?,
            }
        }
        3 => Message::Vote(wire::decode_vote(reader.blob(wire::MAX_WIRE_BYTES)?)?),
        4 => Message::Decision {
            proposal: wire::decode_proposal(reader.blob(wire::MAX_WIRE_BYTES)?)?,
            certificate: wire::decode_quorum(reader.blob(wire::MAX_WIRE_BYTES)?)?,
            body_id: reader.hash()?,
        },
        5 => Message::RequestBody {
            body_id: reader.hash()?,
        },
        6 => {
            let context = wire::Context {
                chain_id: reader.u64()?,
                genesis_config_commitment: reader.hash()?,
                protocol_commitment: reader.hash()?,
                epoch: reader.u64()?,
                validator_set_hash: reader.hash()?,
                height: reader.u64()?,
                parent_block_hash: reader.hash()?,
                parent_decision_hash: reader.hash()?,
            };
            context.validate_shape()?;
            Message::RequestDecision { context }
        }
        7 => early::decode_body(&mut reader, limits)?,
        8 => early::decode_bind(&mut reader)?,
        9 => transactions::decode(&mut reader, limits)?,
        10 => transactions::decode_taken(&mut reader)?,
        tag @ (11..=13) => apfl::decode(tag, &mut reader, limits)?,
        14 => uca::decode(&mut reader, limits)?,
        15 => uca::decode_transactions(&mut reader, limits)?,
        20 => uca::decode_reference(&mut reader, limits)?,
        25 => uca::decode_application_reference(&mut reader, limits)?,
        21 => Message::NetworkProbe(NetworkProbe::read(&mut reader)?),
        22 => Message::NetworkTime(
            novovm_network::network_time::coordination::TimeExchangeV1::decode(
                reader.take(novovm_network::network_time::coordination::EXCHANGE_BYTES)?,
            )?,
        ),
        23 => {
            let count = usize::from(reader.u16()?);
            let (vote_bytes, _, _) = wire::evidence_wire_bounds(1)?;
            ensure!(
                (1..=wire::MAX_VALIDATORS).contains(&count)
                    && reader.remaining() == count * vote_bytes,
                "invalid far-round witness length"
            );
            let votes = (0..count)
                .map(|_| wire::decode_vote(reader.take(vote_bytes)?))
                .collect::<Result<Vec<_>>>()?;
            Message::FarRoundWitness(votes)
        }
        24 => {
            let session: [u8; 16] = reader.take(16)?.try_into()?;
            ensure!(session != [0; 16], "empty pending pull session");
            Message::PullPendingAssets { session }
        }
        _ => anyhow::bail!("unknown host network message kind"),
    };
    ensure!(
        reader.remaining() == 0,
        "host network message has trailing bytes"
    );
    Ok(message)
}

fn append_blob(out: &mut Vec<u8>, bytes: &[u8], limits: DecodeLimits) -> Result<()> {
    ensure!(
        bytes.len() <= wire::MAX_WIRE_BYTES,
        "signed evidence exceeds wire bound"
    );
    let size = out
        .len()
        .checked_add(4)
        .and_then(|n| n.checked_add(bytes.len()))
        .context("message size overflow")?;
    ensure!(
        size <= limits.message_bytes,
        "host network message exceeds byte budget"
    );
    out.extend_from_slice(&u32::try_from(bytes.len())?.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn raw_intake_row_fits(row: &[u8], limits: DecodeLimits) -> bool {
    !row.is_empty()
        && (row.len() <= limits.transaction_bytes
            || (novovm_protocol::uca_registration::is_origin_claim(row)
                && row.len() <= novovm_protocol::uca_registration::MAX_ORIGIN_CLAIM_BYTES)
            || (novovm_protocol::uca_enrollment::is_first_enrollment(row)
                && row.len() <= novovm_protocol::uca_enrollment::MAX_FIRST_ENROLLMENT_BYTES)
            || (novovm_protocol::native_economics::reward::packet::bounded_wire(row)))
}

fn body_row_fits(row: &[u8], context: &BatchContext, limits: DecodeLimits) -> bool {
    use crate::native_pipeline::{
        business::{nov_privacy::note_state::is_payment_profile, uca_registration},
        persistence::PacketBudget,
    };
    let tagged = novovm_protocol::private_nov::PrivateNovTransactionV1::has_private_input_tag(row);
    if is_payment_profile(context) {
        tagged && row.len() <= PacketBudget::default().max_transaction_bytes
    } else {
        !tagged
            && !row.is_empty()
            && (row.len() <= limits.transaction_bytes
                || uca_registration::permits_expanded_registration_row(context, row))
    }
}

fn checked_payload_len(
    context: &BatchContext,
    raw: &[Vec<u8>],
    limits: DecodeLimits,
) -> Result<usize> {
    ensure!(
        !raw.is_empty() && raw.len() <= limits.transactions,
        "transaction count exceeds budget or empty"
    );
    let total = raw.iter().try_fold(0usize, |sum, tx| {
        ensure!(
            body_row_fits(tx, context, limits),
            "raw transaction exceeds size budget or empty"
        );
        sum.checked_add(tx.len()).context("raw body size overflow")
    })?;
    ensure!(total <= limits.body_bytes, "raw body exceeds byte budget");
    let size = raw
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(CONTEXT_BYTES + 4 + PREFIX_BYTES))
        .and_then(|n| n.checked_add(total))
        .context("body envelope size overflow")?;
    ensure!(
        size <= limits.message_bytes,
        "body envelope exceeds message budget"
    );
    Ok(size - PREFIX_BYTES)
}

fn append_body(
    out: &mut Vec<u8>,
    context: &BatchContext,
    raw: &[Vec<u8>],
    limits: DecodeLimits,
) -> Result<()> {
    out.reserve(checked_payload_len(context, raw, limits)?);
    append_context(out, context);
    out.extend_from_slice(&u32::try_from(raw.len())?.to_be_bytes());
    for tx in raw {
        out.extend_from_slice(&u32::try_from(tx.len())?.to_be_bytes());
        out.extend_from_slice(tx);
    }
    Ok(())
}

fn append_context(out: &mut Vec<u8>, c: &BatchContext) {
    out.extend_from_slice(&c.chain_id.to_be_bytes());
    out.extend_from_slice(&c.genesis_config_commitment);
    out.extend_from_slice(&c.protocol_commitment);
    out.extend_from_slice(&c.business_program);
    out.extend_from_slice(&c.semantic_version.to_be_bytes());
    out.extend_from_slice(&c.effect_contract);
    out.extend_from_slice(&c.parent_block_hash);
    out.extend_from_slice(&c.parent_height.to_be_bytes());
    out.extend_from_slice(&c.parent_state_root);
    out.extend_from_slice(&c.parent_receipt_root);
    out.extend_from_slice(&c.parent_state_version.to_be_bytes());
    out.extend_from_slice(&c.receipt_codec);
    out.extend_from_slice(&c.height.to_be_bytes());
    out.extend_from_slice(&c.slot.to_be_bytes());
    out.extend_from_slice(&c.timestamp_unix_ms.to_be_bytes());
}

fn read_context(reader: &mut Reader<'_>) -> Result<BatchContext> {
    Ok(BatchContext {
        chain_id: reader.u64()?,
        genesis_config_commitment: reader.hash()?,
        protocol_commitment: reader.hash()?,
        business_program: reader.hash()?,
        semantic_version: reader.u32()?,
        effect_contract: reader.hash()?,
        parent_block_hash: reader.hash()?,
        parent_height: reader.u64()?,
        parent_state_root: reader.hash()?,
        parent_receipt_root: reader.hash()?,
        parent_state_version: reader.u64()?,
        receipt_codec: reader.hash()?,
        height: reader.u64()?,
        slot: reader.u64()?,
        timestamp_unix_ms: reader.u64()?,
    })
}

#[derive(Clone)]
struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        ensure!(length <= self.remaining(), "truncated host network message");
        let start = self.offset;
        self.offset += length;
        Ok(&self.bytes[start..self.offset])
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }
    fn hash(&mut self) -> Result<Hash> {
        Ok(self.take(32)?.try_into()?)
    }
    fn blob(&mut self, max: usize) -> Result<&'a [u8]> {
        let length = self.u32()? as usize;
        ensure!(length <= max, "host network field exceeds byte budget");
        self.take(length)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "transport/early_tests.rs"]
mod early_tests;

#[cfg(test)]
#[path = "transport/recovery_tests.rs"]
mod recovery_tests;
