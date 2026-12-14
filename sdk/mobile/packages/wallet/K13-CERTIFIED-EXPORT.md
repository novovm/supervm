# K13 certified export boundary

AOEM 902b5d20 and Wallet b62221db remain the isolated NOVOCHAT phone reference.
The archive manifest SHA-256 is E59B6B3FA9A0B735DA8BD814140D695442BB4A82943EF8A2BD6321CE402DDBD1
(37 files). Keep the APK, AAR, traces, parameters and exports outside source control.

## UCA wallet proof suite V2 (32-byte Asset Account)

Build AOEM 8c6811b9 with k13-timing,mldsa,k13-uca32 and the same pinned IPA
parameters. Build the existing wallet AAR with -Uca32. The embedded AOEM
SHA-256 is e4e9642e681381da106f2ca12a3e048b1d7264a18ba639258efbf46dbacb6c20.
The Wallet SDK AAR for UCA exposes public verification only for K13. It excludes the
temporary account generator. Do not copy the old QA activity or reuse its
parent, key material or fee policy.

The NOVOCHAT Rust host needs novovm-wallet features native-client,
k13-uca32,k13-android-offline. Use uca32::open on the app-owned immutable
nov-k13-uca32 directory, separate prover and verifier sessions, and the
existing installed native client. Both payer and recipient must be exactly
32 bytes. Use native::certified_k13::prepare_recipient followed by
export_with_signers. Require the local asset owner to authorize only the
private spend context for the reviewed payment. The independent one-time
signer signs the V2 statement. Do not substitute enrollment, chat, identity
or ordinary transfer signatures. Do not send private witness data to C.

## Historical five-slot verification only

Build android/verify-uca32.rs as a separate Windows binary with the same
Wallet and protocol features plus zkvm-executor feature k13-uca32. Pass
the pinned Windows AOEM DLL, pinned IPA parameters and either --prepare-only
or the directory containing halo2-k13.nvnpay. Source NOV_LOCAL_K13_POLICY,
NOV_LOCAL_K13_POLICY_SHA256 and NOV_LOCAL_K13_PARENT_SHA256 independently
from the authorized local chain reader. The last digest covers the exact
parent tuple encoded in verify-uca32.rs. Never derive these pins from the
incoming transaction. This verifier checks pinned inputs, signature and
proof only. No consensus state, MPC admission or ledger writes.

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

## Certified six-slot research verifier

Build the same source in a separate Windows host with the feature
six-research-verifier forwarding zkvm-executor/k13-uca32-six-research.
Keep zkvm-executor/k13-uca32 enabled, use novovm-wallet with native-client
and k13-uca32-six-research, and add serde_json 1 and novovm-node with
iroh-transport. Resolve all NOV dependencies from the same checkout and
use the workspace vendor patches for netdev, netwatch and simple-dns.
Select the chain at compile time with NOV_K13_VERIFY_DOMAIN. A different
chain requires a separately reviewed build. No runtime suite fallback.

Invoke verify-uca32-six.exe DLL PARAMS DIRECTORY on the independent host.
Only halo2-k13.nvnpay comes from DIRECTORY. Set these trusted local inputs
outside the incoming packet directory before starting the verifier.

- NOV_LOCAL_K13_PROFILE and NOV_LOCAL_K13_PROFILE_SHA256 identify the
  installed profile and its independently approved SHA-256.
- NOV_LOCAL_K13_STATE_DIR points to the isolated certified native state.
- NOV_LOCAL_K13_DIRECT_FEE points to the DirectNovFeePolicy JSON.
- NOV_LOCAL_K13_ACTIVATION points to the existing BusinessActivationConfig
  JSON with approved private payment rules. No activation is performed.

Use absolute paths. The old policy and parent digest overrides are ignored.
The reader refreshes the certified tip before reading the packet and after
proof verification. Both observations must agree. This is an offline check,
not a lock on future state. Timing excludes state reads and negative cases.
Passing --prepare-only instead of DIRECTORY never checks an account, a
chain approval or a payment.
