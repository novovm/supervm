# Wallet SDK Android handoff to NOVOCHAT (E)

Status is qualification only. Acknowledgement from E is pending. The remote
NOVOCHAT main checked here was 306a2afd with SUPERVM 9caf6f80. Do not replace
an existing user's credentials or submit this frame. No APK was installed.

## Android

AOEM 29f8bf17. From this directory use the MOBILE-PK.md toolchain and environment.
Build with the additional --wallet-jni switch after exporting the pinned public
pack with the CLI. Run the following with the same JBR as the Android build.

    python build_native.py --cycle --android --linked-opt --mobile-vk --arm-fast --mobile-key --pkl110 --wallet-jni
    python ../../../sdk/mobile/packages/wallet/android/build-linked.py <native-dir> <jdk-root> <output-dir>

The companion AAR is specific to PKL110 (ARM64, API 26 minimum). Do not ship
it as a general Android library. The builder rejects unknown native or pack
hashes. Exact binaries may depend on build paths and compiler.
SHA-256 of novovm-wallet-linked-pkl110-qualification.aar
0b7db396ecbddfde56c91061ec11e327d5da84aa6aa2e32841fca9549242eede

LinkedProver.proveUnsigned receives a private qualification witness and a
stream opened on LinkedProver.ASSET. The stream remains caller owned.
Never use a payment private key as input. No signing or broadcast API is
exported. Always require independent verification of the 10070-byte result.
The Java caller buffer is cleared on return. This is not a claim that all
temporary bigint allocations are zeroized. Branches and bucket indexing in
the research prover still need a side-channel review for protected use.

Extract the AAR, compile android-tests/LinkedProverTest.java with classes.jar
on the classpath and dex both with d8 --min-api 26. From this directory run
python linked_pay.py --sdk-dir <extracted-dir>. This executes the packaged
Java and JNI code under dalvikvm with a 20 + 29 NOV qualification checkpoint,
a 1 NOV payment, 0.001 test fee and expected 47.999 remaining. No debit occurs.

WALLET-JNI.csv records 3 fresh ART processes, 2 calls each. First calls took
980594 / 958258 / 972058 us. Second calls took 970060 / 972675 / 963660 us.
Both read and decode the asset. Timers exclude VM launch, signing, finality
and network. The through_proof_us field is unsigned in this run. Windows
independently accepted all six, rejected six mutated frames and checked
decryption and the expected state commitment. Corrupt asset rejected in
all three processes. System swap deltas were [0,5514], [0,1394], [0,0].
An earlier full Java array version failed the 8192-page guard [46,11291].
The current version streams through a 64 KiB Java buffer. No causal claim
about other processes or system swap.

## Current income and missing production gates

InstalledUcaAuthority.export_head_income and verify_head_income require a
current independently authenticated UCA head. Wallet native::verify_head_income
returns an opaque HeadIncome after chain verification and comparison of height,
block hash and root. The caller must obtain the domain, route and modulus from
independently authenticated policy. The inclusion proof does not attest route
ownership or spend authority. This reader is not a new balance source.

Before authorizing payment, bind the account directory to that same finalized
root. Version 3 replaces the 16-leaf linked directory with a sparse 32-level path.
See PROJECTION-V3.md for the current pins. The local grant and signing domain
are qualification-only. No authenticated production routing policy or finalized
49 NOV account input was available. The node has no linked account admission
and AOEM atomic transition for debit serial, recipient, fee and receipt.
Do not sign the qualification frame with enrolled keys. E should report the
actual pinned SDK, AAR and APK hashes, view-only signing count, cancellation
and locked-key rejection, then cold confirm-to-final receipt latency and a
second spend from the recipient once these gates exist. Never export secrets.

## Windows

Use linked_pay.py --profile-verifier <instrumented-cycle.exe> 64.
The original Windows verifier first checks the same frame. The profiled
build repeats full verification after key setup, without caching verdicts.
WINDOWS-EQUALITY.csv contains 64 repetitions, lane wall times and Windows
thread cycle counts. Median total 123832 us, median equality 114654 us.
Maximum total 181312 us, of which 168415 us was equality and the slowest
lane was income at 168195 us. The previous >500 ms observations did not
recur here. Their specific cause is unresolved. No stable 500 ms proving
or three-second application settlement claim. Genesis III remains NO-GO.

## 2026-12-18 native-client and E handoff

Windows native-client now exposes native::income_directory::IncomeDirectory.
Use the installed directory and resolver for the same economic domain.
verify_payment_routes checks both current receiving numbers, their controller
keys, view epochs and signed modulus grants against the payer's certified
head. certify_route asks a protected controller callback for a route grant
only. It does not sign payments. Keep all directory inputs local. A valid
controller grant alone cannot select among multiple same-epoch grants,
prove modulus construction, or replace an authenticated route policy.

The PKL110 qualification AAR digest above was reproduced. Its internal
four-level spend-state path still needs a proof binding to the authenticated
account directory. Do not substitute a public account identifier, send
private witnesses to a node, or authorize this frame using enrolled keys.
The new Windows Rust preflight is not exposed through the qualification AAR.
NOVOCHAT remote main checked at 306a2afd. E acknowledgement still pending.

Rebuild the state harness with python build_income.py <AOEM checkout>.
Run python linked_pay.py --stage-pair --sdk-dir <extracted AAR with test dex>.
This feeds the two verified ciphertexts and a common serial into native
state staging with the statically linked AOEM operator. The empty staging
root differs from the proof parent. Reopening a witness does not exercise
node restart or finalization. E should retain the existing installation
and verify SDK pin, cancellation, lock and view-only zero signing first.
Only after authenticated account admission and a protected spend context
exist, capture both final receipts and the next spend with no secret logs.

## 2026-12-18 E integration status

PKL110 reports org.novochat.app.dev 0.1.2 (146). NOVOCHAT main 306a2afd
still pins SUPERVM 9caf6f80 in build_support/verify_supervm.rs. This does
not identify the revision of the installed APK. E confirmation pending.
No app replacement or payment key invocation. Wallet native-client now
offers IncomeDirectory::payment_membership. The controller witness stays
local. The separately measured Windows circuit is not part of the AAR.

For reproduction build AOEM zkvm-executor example controller_member_qualification
with native-uca. Set NOV_TEST_CONTROLLER_MEMBER to its executable path.
Use the Windows Wallet SDK native-client library test executable with
linked_pay.py --stage-pair --controller-member <wallet-test-exe> --sdk-dir
<extracted AAR with test dex>. This verifies a phone proof before forwarding
its digest and the test controller reference to the 64-account fixture.
Only qualification inputs are allowed. No enrolled secrets are needed.
See GENESIS3-TESTS.txt for the exact scope, timings and negative cases.

## 2026-12-19 E handoff, linked v4

See LINKED-TARGET-V4.md. NOVOCHAT remote main 306a2afd pins SUPERVM
9caf6f80. No E acknowledgement or protected signing run was obtained.
AAR SHA-256 6dfba865f4ef0c1e0830feab7c2add151cf43c23b05c950f3a3cd23c6c92c330
JNI SHA-256 6764872859d946f38f99086d25b75e3646390157ea8b0011c3f157c0324378d3
Dense PK SHA-256 68f4b34c16ad5aef91681b963621d5502ba0205905a1345cbdda3dc9b23fbc99
The unsigned producer keeps its 3655-byte request and 10070-byte output.
Keep the enrolled key outside this qualification ABI. A future protected
owner must bind approval to the reviewed amount, recipient, fee, certified
head and current controller before signature and reject lock, cancellation,
rotation and stale approval. Return APK and SDK pins and separate the
app cold time, protected authorization and terminal receipt measurements.

## Linked account review and E integration

Wallet native-client exposes IncomeDirectory::review_linked_frame for local
pin checks only. Supply payer, recipient and treasury in that order, the
income proof, certified anchor, independently authenticated fee policy and
the reviewed frame. The 35 arithmetic bytes alone do not authenticate the
vault. check_linked_response now takes the typed policy and repeats these
checks. Neither API validates the entire proof or enables submission.

E must keep the enrolled key out of NOV/linked/qualification/4. The existing
Android AssetSpendIntentV3 parser cannot approve this transcript. Do not
add a raw signing endpoint. The protected owner needs a production intent
with independently checked amount, destination, fee, current authority,
certified parent, serial and exact effect commitment. Invalidate approvals
on cancellation, lock, rotation or parent change. Return APK and SDK pins,
protected confirmation result and independently verified incoming receipt.
PKL110 reported org.novochat.app.dev 0.1.2 (146). No acknowledgement,
protected payment, app timing or funded account was verified.

Windows regression on SUPERVM main with base 346d3c77
- novovm-protocol 140 passed. Reserved income, debit and directory keys
  and checked treasury identity, role and fee encoding.
- novovm-wallet native-client lib 11 passed. No live route test.
- aoem-bindings 41 unit and 3 doc tests passed. Eight ignored by default.
  Three of those eight resident::storage::tests::real_ cases passed when
  explicitly run against aoem/windows/core/bin/aoem_ffi.dll, including
  cold reopen and bad acknowledgement. Five compute tests remain ignored.
- SHA256 31306037D7E764BD93E493FF61D4C69952ED1FFC18C2663B5D2C806D815E8947
  aoem_capabilities_json omitted compute_public_product_n2_v1_opcode.
  Require opcode 103 and result lifecycle before dispatch. No fallback.

Block release. Route::prefix still identifies a stable group and the
executor receives the target. Removing modulus bytes from local transport
does not hide the state access trace. No production account settlement,
second spend, chain restart replay result or end-to-end performance claim.

## E handoff after Windows opcode 103 integration

Windows product dispatch now passes via the installed FullMax core, see
INCOME.md. This changes no Android runtime or signing ABI. NOVOCHAT remote
306a2afd still pins SUPERVM 9caf6f80 and accepts AssetSpendIntentV3.
Keep enrolled payment credentials out of the linked qualification frame.
No E acknowledgement or protected PKL110 transaction was obtained.

## NOVOCHAT / E integration boundary for root transitions

LINKED-ROOT-V5.md uses an unsigned, incompatible statement. Do not sign its
bytes under AssetSpendIntentV3 or V4. The JNI build rejects --hidden-debit.
Before enabling the protected signer, agree on a single versioned payment
encoding with the node verifier. Require the finalized anchor, current UCA
spend authority and policy, transition roots, replay serial, credit bindings
and proof under that encoding. Cancel, lock, revoke and account switch must
invalidate outstanding prompts. Report APK and SDK revisions and finalized
receipts for payment and re-spend separately. No E acknowledgement yet.
