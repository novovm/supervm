# K13 certified export boundary

AOEM 902b5d20 and Wallet b62221db remain the isolated NOVOCHAT phone reference.
The archive manifest SHA-256 is E59B6B3FA9A0B735DA8BD814140D695442BB4A82943EF8A2BD6321CE402DDBD1
(37 files). Keep the APK, AAR, traces, parameters and exports outside source control.

## Native client only

Use the installed UCA directory with the same chain, genesis, height, block
hash and state root as the intended spend. prepare_recipient resolves the
enrollment position locally and checks a privately supplied signed viewing
claim against current account authority. No automatic viewing claim discovery
or additional-account ownership proof is available. Never use the original
enrollment public key as a substitute for a current viewing key.

export_from_installed_state checks the certified payment profile, note paths,
controller approval, input recovery, nullifier secret and selected output.
It requests a distinct one-time signature only after preflight, rechecks the
serialized statement and verifies the package before checking the parent again.
This cannot reserve a nullifier. The caller gets offline bytes only.

Ordinary EnrollmentAccountIntent::receiving_account yields Bytes32.
Frozen K13 uses 32-byte payer and 20-byte recipient, one input and up to five
path branches. Do not truncate or alias the account, discard branches, change
the active profile or reopen retired opcodes. A separately versioned compatible
relation and an authenticated private state source are prerequisites for
ordinary UCA payments. The Android QA entry uses temporary accounts and has
no certified native client. Never route a failed native request to QA.

## Evidence and remaining tests

Run the wallet library tests with feature k13-android-offline and
NOV_K13_EVIDENCE pointing at the frozen archive, including the ignored
check_device_export_binding test. The 12 mutations per device exercise wire
bindings only. They do not simulate a compromised proof verifier at admission.

On the frozen APK the first PKL110 continuity window stopped at 14755 combined
swap pages. The second finished one cold and ten hot rounds with 6006 pages,
435664 KiB high-water RSS and 476 KiB peak sampled process swap. The final
transaction digest was d687fde3d2d8c076abd9cab1beb126cd7c67c0a3f14d56585d5ac14aa82496f9
(SHA-256). Independent offline verification passed. No stability qualification.

The next Android profile build retains worker-local library handles and still
hashes library and parameter bytes on each use. Recheck on device before
claiming a timing benefit. This does not attest runtime memory integrity.

No dynamic MPC threshold is qualified. The four-party reference assumes at
most one malicious participant. Open resource sampling cannot enforce that
assumption. Require authenticated resharing and independent checks over the
same hidden openings, authorization, parent, nullifiers, outputs, ciphertexts
and fee policy before admission. Reject any missing result. Test forced proof
success against minting, theft, revoked keys, redirection and double spend
with zero committed writes. Recovery, respending, atomic consensus commit
and restart replay remain unqualified. No fixed privileged signer fallback.
