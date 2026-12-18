# Linked v3 consecutive payments, PKL110

AOEM 474634591d420d48d946fea8f980bf51a43e78ea, SUPERVM base 43f589a8.
Qualification only. No live accounts or RPC submission.

## Execution path

AOEM projection::transition checks each old branch against the same root,
rejects duplicate slots and reduces shared parents using both replacements.
Route::projected_payment requires the current payer checkpoint and old projection,
uses the outputs of both encrypted reductions, then returns a single write set
for the serial, both credits and directory update. No independent root selected
by the wallet is accepted by the consecutive-payment driver.

The Windows driver pins the input root separately, checks the stored native
node hashes, and uses AOEM to recompute the three-leaf change from local paths.
It compares the result with a separate sparse rebuild. It stages with native
OwnedStateInput, saves node bytes, exits and restores them in new processes.
These temporary files are qualification snapshots, not production database
recovery or a new ledger. The driver knows the account positions. The two
headers use qualification metadata. No signed block or consensus receipt
is implied. Both mobile frames are checked, only one is applied per payment.

## Reproduction

Use the pinned PKL110 artifacts and Windows caches from PROJECTION-V3.md.
From this directory with AOEM_MOBILE_SRC set to the above checkout run

    python build_income.py $env:AOEM_MOBILE_SRC
    python -u linked_chain.py

Only generated test credentials are used. The phone receives the private
prover input and ephemeral signing material over adb. Do not use real keys.
The Android APK and protected owner were not invoked. Amounts below use
the existing test fee policy. No fee policy is approved by this test.

| Event | A | B | Treasury income | Total |
| --- | ---: | ---: | ---: | ---: |
| Initial | 49 | 0 | 0 | 49 |
| A pays B 1 | 47.999 | 1 | 0.001 | 49 |
| B pays A 0.5 | 48.499 | 0.4995 | 0.0015 | 49 |

The second spend uses B's actual first credit. Both serials were rejected
on reopen. Negative checks include a changed branch before staging, a wrong
signature key, a truncated compact frame and a substituted receiver modulus.
The serialized state is checked unchanged after branch rejection.

## Measurements

Microseconds from the PKL110 CLI prover entry through ML-DSA-65 signature.
Each payment starts a process and repeats once with loaded parameters.
Excludes preparing the paths, adb, compact coding, biometric authorization,
application startup and network. The warm repetition is not a second debit.

| Run | Payment | Cold | Warm | Peak KiB | System swap in/out |
| --- | --- | ---: | ---: | ---: | --- |
| Original | A to B | 954017 | 958272 | 53440 | 0/0 |
| Original | B to A | 984724 | 1027614 | 53264 | 46/2053 |
| Compact check 1 | A to B | 972092 | 965896 | - | 258/48 |
| Compact check 1 | B to A | 964624 | 937550 | 53248 | 219/10146 FAILED |
| Compact check 2 | A to B | 959622 | 951647 | 53208 | 2/0 |
| Compact check 2 | B to A | 971779 | 949462 | 53432 | 38/16 |

The first compact run stopped before verification of the second payment due
to system paging over the 8192 limit. The next run passed the unchanged gate.
Its Windows Halo2 plus equality times were 93522, 80876, 136191 and 157073 us.
The last included 146555 us of equality checking. No signature time included
in those Windows numbers. Wallet native-client library tests passed 11/11.

## Boundaries

NVLNK003 drops 1152 bytes of moduli and 768 bytes of income and adds an
8-byte tag. It reconstructs the exact 10070-byte signed payload from 8158
bytes plus trusted pins. The compact signed size is 11467 bytes. The CLI
still emits the expanded frame locally. The SDK response checker requires
the reviewed frame, all three certified grants, the current controller,
the pinned head and a valid signature. It does not trigger a protected
signature or grant admission. It has not been run against a live directory.

Omission is not unlinkability. Observers may test candidate moduli against
equality relations. Path acquisition, stable routes, exposed signature
verification and reusing the same income can also link payments. Do not
publish these frames. The proof still needs an authenticated connection
between its hidden old debit and the exact updated slot, plus hidden grant
authorization and private routing. No production projection writer, protected
NOVOCHAT integration, atomic finality, node cold restart or 3 s receipt has
been qualified. The 500 ms target was missed.
