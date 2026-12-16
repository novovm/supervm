# Offline recovery and proof obligations

## What the existing wallet can do

For each finalized output and its available recovery bytes, the wallet
can try NovNoteViewingKeyV1::discover_note_account locally. It needs the
viewing seed, chain ID, genesis commitment, public output and ciphertext.
It opens NVNREC01, derives the nullifier-key commitment using the recovered
account, rebuilds the native output and returns only a matching 32-byte
account hint. Do not publish hints or query a server by the resulting ID.
The existing account-specific recovery still checks the selected account.

Treat this as discovery. Independently verify finality, inclusion, the
applicable authenticated grant and spent status before inventory credit.
Scanning an incomplete archive cannot establish a zero balance. A current
view key cannot reconstruct past epochs without protected historical material.
A view key must never be sufficient to spend. Keep controller authorization
and one-time transaction signing separate. A full scan is linear in candidate
outputs times applicable view keys. Mobile needs authenticated incremental
sync and resumable cursors before assuming bounded latency.

## Test-only variant

The three-output test uses fresh HPKE sender contexts, public recipient
material and the existing native note commitment. A domain-separated
[RFC 9180 exporter](https://www.rfc-editor.org/rfc/rfc9180.html#section-5.3)
derives the 32-byte blind on both sides. The plaintext contains only the
32-byte account and 16-byte amount. The envelope is 8 + 32 + 48 + 16 = 104
bytes, down from 137. No new tag is accepted by the wallet. The test uses
in-memory generated keys and public outputs, no chain publication.

This saves 33 bytes per output. It adds exporter work. There is no new
Halo2 proof, security review or measured speedup. The normal proof remains
necessary. In particular the sender can choose a wrong recipient key or
inconsistent nullifier-key commitment unless the verifier checks the same
authenticated claim and output. Recipient-side detection comes too late
to protect an offline recipient from an irreversible invalid delivery.

## Lower-cost relation to evaluate

For each ordered output, require one private witness linking the authorized
view public key, controller, nullifier-key commitment and key version at
the authenticated parent to the public ephemeral material, protected amount,
owner, derived blind and exact recovery digest in the native commitment.
Bind the chain, suite, transaction context and output position without a
circular dependency on the final ciphertext or note hash. A one-time
address alone cannot recover a hidden amount. Never derive the opening
from public randomness alone. Ensure enrollment proves appropriate control
and key consistency. Keep historical recovery through rotation and reject
revoked keys for new outputs.

A future circuit-friendly suite must retain recipient privacy and authenticated
delivery and undergo independent review. Compare total proving time and memory
on the same three-output workload, including active grant membership. Do not
treat ciphertext size, local scanning or a wallet self-check as a public proof.
