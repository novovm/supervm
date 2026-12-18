# Encrypted income operator and native state witness, 2026-12-17

NO-GO. This is a separate qualification from CHECKPOINT.md. No private
payment was signed, submitted or activated. No phone payment latency is
reported from an amount decryption.

## Code paths

AOEM bf5eccdc adds compute.public_product_n2_v1 (103) on the existing
aoem_execute_ops_wire_v1 entry. The operation checks the privacy entitlement,
uses the existing Rayon pool and publishes one context-bound compute result
with the caller's sequence. Only public unsigned big-endian residues cross
the interface. Product range and unit checks do not prove amount validity.
The SUPERVM shared handle consumes the result once. There is no alternative
executor on missing capability. Use an authenticated modulus and a dedicated
sequence allocated in order by the owner of the context.

The native Route stages globally scoped debit markers and a paged record in
one unpublished write set. The conflict key deliberately excludes routing
and income revision. The host must derive the serial from a valid spend proof,
authenticate the directory, reject cross-batch conflicts, and add all other
effects before committing. No transaction dispatch currently calls aoem_changes.
The fixture calls the same underlying arithmetic via static Rust linkage.

InstalledUcaAuthority.prove_current_income and verify_current_income use
NVICPF01, the current certified header, its state root, bounded declared
pages, the requested height and an independent freshness recheck. They
require a locally selected route and economic domain. There is no finalized
network checkpoint containing these records yet. The state witness test
uses an independently held staged root, not a finality certificate.

## Reproduction

From SUPERVM root run .vscode/daily-rust.ps1 check novovm-node.
AOEM cargo check --offline --no-default-features -p aoem-ffi --lib passed
with debug symbols and incremental compilation off. The upstream locked
check initially failed. Cargo locally omitted the unused optional zeroize
edge for zkvm-executor in this feature selection. The tracked lockfile
was restored. No FULLMAX package or runtime entitlement check was executed.

From this directory with the existing Windows cache pins in build_income.py,
the AOEM source checkout, Android SDK 36 and Android Studio JBR:

    $w='D:/WEB3_AI/AOEM/target-c-hpke-kdf-test/delivery-native'
    python -m pip install --target "$w/paillier-deps" phe==1.5.0
    python build_income.py $aoemCheckout
    $env:JAVA_HOME='C:/Program Files/Android/Android Studio/jbr'
    & "$env:JAVA_HOME/bin/javac.exe" --release 11 -cp D:/Android/Sdk/platforms/android-36/android.jar -d $w IncomeReader.java
    & D:/Android/Sdk/build-tools/36.1.0/d8.bat --min-api 26 --lib D:/Android/Sdk/platforms/android-36/android.jar --output "$w/income.zip" "$w/IncomeReader.class"
    python income_product.py --load

- Windows income_state.exe SHA256 289A1690E0A4742EAE9608443D9CE9BAA524B50DA4DD325F0198E7DCF4C491DB
- Android income.zip SHA256 74EE61D457189D81D50A269975B1102ADDC6E857B6A06A63B7BB5C73ABA55EFD

## Observations

Fresh 3072-bit Paillier test key, random two-way split of each total,
independent randomized encryptions, big-endian 768-byte aggregate. The
test key is ephemeral, passed via USB stdin only. Never supply wallet keys.
Java BigInteger test code is not a production key store or hardened signer.

| Total in atoms (1 NOV = 1000000000) | PKL110 decrypt us |
|---|---:|
|0|150570|
|1|150511|
|100001000000000|150516|
|98765432100000|150455|
|18446744073709551617|150502|
|random 128-bit|150529|
|340282366920938463463374607431768211455|150456|

All seven matched by SHA-256 over fixed-width plaintexts, no amount table
or notification. System swap delta 0/0. Decryption includes modular exponentiation
and exact quotient checks, excludes JVM startup, key preparation, witness checks
and signing. Five malformed product cases rejected. Each state run checked
two-row vs sequential root equality, wrong parent, duplicate/conflicting serials,
route replacement, invalid operands, modified witness and stale root rejection.

The separate load test used 100000 random public residue operands and
test conflicts derived from operand hashes. It did not use signed payments.
Product 173565 us, uneven split matched. Native candidate staging including
serial checks, 35 sequential planner calls, reductions and final witness
readback took 2451 ms. Witness 10671 bytes in this run. Replacing the last
operand with the first triggered debit already consumed with no result.
No persist, network consensus, concurrent common-parent admission or TPS claim.

## Release blockers

A stable modulus or shared state key reveals grouping. No hidden routing
or unlinkability guarantee. No proof yet connects these ciphertexts to
the authorized debit, fee policy, current recipient and aggregate amount
bounds. The previous fixed-cohort Halo2 relation is incompatible. Do not
supply its wallet with the decrypted amount as an unverified witness.
A cumulative income decoder is not full wallet restoration. Key rollover,
authorized spend state recovery, authenticated policy, proof review, atomic
durability, node restart, platform security and end-to-end device latency
remain open. This arithmetic profile has no post-quantum qualification.

## Windows FullMax runtime update, AOEM c452939a

The arithmetic-only static linkage described above is superseded for product
acceptance. The runtime test loads the SUPERVM Windows DLL via AoemDyn,
creates a shared handle and dispatches opcode 103 via aoem_execute_ops_wire_v1.
The DLL digest is ebbfd9923b547c9291507986728db72c3acacdbf2f8377b948b57e9c5e91220b.
The earlier 31306037 DLL failed with unavailable product result lifecycle.
The official Windows FullMax packager checked 90 symbols, six plugins,
the hosted C compute smoke test and checksums. The host retains previous
KMS, HSM and zkVM plugins. No running node was replaced.

Run daily-rust.ps1 test aoem-bindings then use the reported unit-test
executable as the first argument to verify_product_runtime.py and
aoem/windows/core/bin/aoem_ffi.dll as the second. Python cryptography
generates an independent 3072-bit modulus for randomized ciphertexts.
Only the modulus, three ciphertexts and expected product reach the test.
The decrypted reference total is 2^128 - 1. This is an arithmetic vector,
never an authorized UCA payment or an issued balance.

Passed from the installed path: single and split reductions equal the
independent product, invalid zero and non-unit inputs leave no result,
a successful result cannot be taken twice. Also passed all eight resident
tests with NOVOVM_AOEM_TEST_LIBRARY set to the same absolute DLL path
(5 compute, 3 storage). 41 other unit tests and 3 doc tests passed.

The stable route-derived page key and fixed modulus remain linkable.
No confidential consensus transition, certified reward account conversion,
protected Android approval, live transfer or chain restart is claimed.
