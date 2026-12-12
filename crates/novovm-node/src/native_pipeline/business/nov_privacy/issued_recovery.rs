//! Read-only native issuance recovery shared by the node and Android SDK.
use crate::native_pipeline::state::tree::{
    read_state_value, read_state_values, NodeHash, StateNodeReader,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::private_nov::{
    check_private_nov_recovery_v1, private_note_state_key_v1, PrivateNovOutputV1,
};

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
    let note_key = private_note_state_key_v1(chain, &signing_domain, &commitment)?;
    let note = read_state_value(reader, root, &note_key)?.context("missing issued note")?;
    let output = PrivateNovOutputV1 {
        note_commitment: commitment,
        recovery_ciphertext_digest: note.as_slice().try_into()?,
    };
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
    Ok(IssueOutput {
        output,
        recovery_ciphertext,
    })
}
