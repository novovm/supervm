//! Read-only native issuance recovery shared by the node and Android SDK.
use crate::native_pipeline::state::tree::{
    read_state_value, read_state_values, NodeHash, StateNodeReader,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::private_nov::{
    check_private_nov_recovery_v1, private_note_state_key_v1, PrivateNovOutputV1,
};

use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum IssueRoleV1 {
    GenesisFounder = 1,
    GenesisTreasury = 2,
    EnrollmentReward = 3,
    EnrollmentTreasury = 4,
    Contribution = 5,
}

/// Evidence of a particular native issuance slot at the supplied trusted root.
/// This is *not* a signature, a proof of opening or permission to spend.
/// Never expose the role or per-event linkage in wallet telemetry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct IssueSourceV1 {
    pub role: IssueRoleV1,
    pub parent_root: NodeHash,
    pub height_or_day: u64,
    pub index: u64,
    /// Hash of the native issuance transcript before adding the staged root.
    /// Including the resulting root here would make the root self-referential.
    pub statement: NodeHash,
}

pub(super) fn source_key(note_key: &[u8]) -> Vec<u8> {
    [b"novovm/private-economy/v2/source/".as_slice(), note_key].concat()
}

impl IssueSourceV1 {
    fn check(&self) -> Result<()> {
        use IssueRoleV1::*;
        let empty = crate::native_pipeline::state::tree::empty_root();
        ensure!(self.statement != [0; 32], "empty native issuance statement");
        let valid = match self.role {
            GenesisFounder | GenesisTreasury => {
                self.parent_root == empty
                    && self.height_or_day == 0
                    && self.index == u64::from(self.role == GenesisTreasury)
            }
            EnrollmentReward | EnrollmentTreasury => {
                self.parent_root != empty
                    && self.height_or_day > 1
                    && self.index == u64::from(self.role == EnrollmentTreasury)
            }
            Contribution => self.parent_root != empty,
        };
        ensure!(valid, "invalid native issuance role or position");
        Ok(())
    }

    fn encode(self) -> Result<Vec<u8>> {
        self.check()?;
        Ok([
            &[self.role as u8][..],
            &self.parent_root,
            &self.height_or_day.to_be_bytes(),
            &self.index.to_be_bytes(),
            &self.statement,
        ]
        .concat())
    }

    // Never store the economic transcript, role, period or rank in the tree.
    // Each private transcript commits to the ordered, blinded outputs.
    // The locator enforces uniqueness of the statement/slot pair. The second
    // hash binds its private opening and the note without linking sibling slots.
    pub(super) fn commitment(&self, note_key: &[u8]) -> Result<SourceCommitmentV2> {
        let slot = Sha256::new()
            .chain_update(b"NOV/private-economy/slot-locator/v2\0")
            .chain_update(self.statement)
            .chain_update(self.index.to_be_bytes())
            .finalize()
            .into();
        let binding = Sha256::new()
            .chain_update(b"NOV/private-economy/source/v2\0")
            .chain_update(self.encode()?)
            .chain_update(note_key)
            .finalize()
            .into();
        Ok(SourceCommitmentV2 { slot, binding })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SourceCommitmentV2 {
    slot: NodeHash,
    binding: NodeHash,
}

impl SourceCommitmentV2 {
    pub(super) fn encode(self) -> Vec<u8> {
        [self.slot.as_slice(), self.binding.as_slice()].concat()
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() == 64, "missing opaque issuance source");
        let slot: NodeHash = bytes[..32].try_into()?;
        let binding: NodeHash = bytes[32..].try_into()?;
        ensure!(
            slot != [0; 32] && binding != [0; 32],
            "empty issuance source"
        );
        Ok(Self { slot, binding })
    }

    pub(super) fn slot(&self, note_key: &[u8], digest: &NodeHash) -> (Vec<u8>, NodeHash) {
        let key = [b"novovm/private-economy/v2/slot/".as_slice(), &self.slot].concat();
        let seal = Sha256::new()
            .chain_update(b"NOV/private-economy/slot/v2\0")
            .chain_update(self.encode())
            .chain_update(note_key)
            .chain_update(digest)
            .finalize()
            .into();
        (key, seal)
    }
}

/// Issuance does not have a payment input. Require the same detached recovery
/// bytes that a private payment would supply, without inventing a spend.
/// The staged tree must retain these bodies under the same root as the digest.
pub struct IssueOutput {
    pub output: PrivateNovOutputV1,
    pub recovery_ciphertext: Vec<u8>,
}

// Recovery bytes live under the same state root as the unchanged payment leaf.
// No account, event class or beneficiary is present in the locator. The first
// two bytes give the exact ciphertext length, as in PrivateNovTransactionV1.
pub(super) const RECOVERY_PART: usize = 256; // Patricia v1 maximum leaf value
pub(super) fn recovery_key(note_key: &[u8], part: u16) -> Vec<u8> {
    [
        b"novovm/private-economy/v1/recovery/".as_slice(),
        note_key,
        &part.to_be_bytes(),
    ]
    .concat()
}

// One typed leaf replaces the applicant's legacy note value. Old readers
// require exactly 32 bytes. The issued credential pins the full outer wire.
pub(crate) fn recipient_value(
    digest: &NodeHash,
    proof: &novovm_protocol::native_economics::reward::packet::ClassicRecipient<'_>,
) -> Vec<u8> {
    let e = proof.evidence;
    // Compressed tx key, one-time key, amount commitment, masked amount and tag.
    [
        b"NCR1".as_slice(),
        digest,
        &e[..32],
        &e[192..224],
        &e[256..288],
        &e[320..329],
    ]
    .concat()
}

/// Read from an independently authenticated native root, not a Preview.
/// Missing bodies (including old digest-only roots) fail closed. Membership
/// binds these bytes but does not prove finality, ownership or unspentness.
/// The wallet must verify the opening and nullifier at the same trusted head.
pub fn read_issued_recovery_v1(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    chain: u64,
    signing_domain: NodeHash,
    commitment: NodeHash,
) -> Result<IssueOutput> {
    Ok(read_issued_recovery_with_source_v1(reader, root, chain, signing_domain, commitment)?.0)
}

pub(super) fn read_issued_recovery_with_source_v1(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    chain: u64,
    signing_domain: NodeHash,
    commitment: NodeHash,
) -> Result<(IssueOutput, SourceCommitmentV2)> {
    read_reward_source(reader, root, chain, signing_domain, commitment, None)
}

pub(super) fn read_reward_source(
    reader: &dyn StateNodeReader,
    root: NodeHash,
    chain: u64,
    signing_domain: NodeHash,
    commitment: NodeHash,
    recipient: Option<(
        &NodeHash,
        &novovm_protocol::native_economics::reward::packet::ClassicRecipient<'_>,
    )>,
) -> Result<(IssueOutput, SourceCommitmentV2)> {
    let note_key = private_note_state_key_v1(chain, &signing_domain, &commitment)?;
    let note = read_state_value(reader, root, &note_key)?.context("missing issued note")?;
    let output = PrivateNovOutputV1 {
        note_commitment: commitment,
        recovery_ciphertext_digest: match recipient {
            Some((digest, proof)) => {
                ensure!(
                    note == recipient_value(digest, proof),
                    "wrong finalized Classic output"
                );
                *digest
            }
            None => note.as_slice().try_into()?,
        },
    };
    let source = SourceCommitmentV2::decode(
        &read_state_value(reader, root, &source_key(&note_key))?
            .context("missing native issuance source")?,
    )?;
    let (slot, expected) = source.slot(&note_key, &output.recovery_ciphertext_digest);
    ensure!(
        read_state_value(reader, root, &slot)?.as_deref() == Some(expected.as_slice()),
        "native issuance slot mismatch"
    );
    let first = read_state_value(reader, root, &recovery_key(&note_key, 0))?
        .context("missing issued recovery header")?;
    let len = usize::from(u16::from_be_bytes(
        first
            .get(..2)
            .context("short issued recovery header")?
            .try_into()?,
    ));
    ensure!(
        len > 0 && first.len() == (len + 2).min(RECOVERY_PART),
        "invalid issued recovery header"
    );
    let mut recovery_ciphertext = Vec::with_capacity(len);
    recovery_ciphertext.extend_from_slice(&first[2..]);
    let count = u16::try_from((len + 2).div_ceil(RECOVERY_PART))?;
    if count > 1 {
        let keys = (1..count)
            .map(|i| recovery_key(&note_key, i))
            .collect::<Vec<_>>();
        for part in read_state_values(reader, root, &keys)? {
            let bytes = part.context("missing issued recovery part")?;
            ensure!(
                bytes.len() == (len - recovery_ciphertext.len()).min(RECOVERY_PART),
                "invalid issued recovery part"
            );
            recovery_ciphertext.extend_from_slice(&bytes);
        }
    }
    ensure!(
        recovery_ciphertext.len() == len,
        "incomplete issued recovery"
    );
    check_private_nov_recovery_v1(&output, &recovery_ciphertext)?;
    Ok((
        IssueOutput {
            output,
            recovery_ciphertext,
        },
        source,
    ))
}
