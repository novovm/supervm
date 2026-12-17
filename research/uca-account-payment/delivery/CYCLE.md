# Account income reconciliation qualification

This profile uses Halo2 and local anchors. It is not a production asset or a
consensus suite. It does not start any NOVOVM service. No HPKE or MPC path.

In the established Windows Rust and Android NDK environment described in
NATIVE.md and ACCOUNT.md, run from this directory with a connected PKL110:

    python build_native.py --cycle
    python build_native.py --cycle --android
    python -B -u cycle_pair.py

## Relation

The account commitment covers scope, spend secret, viewing point grant,
funded capacity, cumulative spend, version and the next income log index.
Only authorized capacity less cumulative spend is available. A debit cannot
modify funded capacity or the income index. A merge cannot modify spend.
Both increment version and emit the same serial for the same old account
version. The public reviewer must check spent serials even for a valid
membership proof because older leaf commitments remain in the snapshot.

The payment circuit checks a hidden member of a 16-leaf state directory and
a hidden receiver in a separate four-leaf grant directory. The exact example
fee relation is amount = fee * 1000 in atoms. The two encrypted records
carry customer income and restricted treasury fees. K=13, 2784 proof bytes.
The treasury can view fees but has no spending transition in this harness.

The merge circuit (k=12, 2720 proof bytes) consumes no monetary instrument.
It proves the viewing point derived from private viewing material matches
the grant in the old account. It computes the shared point and tag, then
constrains the increment to the decrypted amount on equality and exactly
zero otherwise. A nonmatching record still advances the cursor by one.
The verifier must match the origin serial, ephemeral point, ciphertext and
tag to the exact payment at that cursor. Without this external check a valid
algebraic proof could refer to the wrong event. Amount and updated capacity
are bounded to 128 bits, version and cursor to 64 bits.

The append-only test archive contains public proof frames only. Rebuild
starts from trusted initial commitments and an independently retained head.
A fresh verifier process receives neither spend nor viewing material. The
wallet side retains openings in the parent process. Recovery of a lost wallet
from a seed alone is not demonstrated. The temporary archive is not an AOEM
database. There is no atomic disk transaction or finality claim.

## Boundaries

* A serial is checked by the sequential replay harness. Native contention,
  crash consistency and multi-validator finality remain untested.
* A per-event proof advances the cursor, so new work is linear in unprocessed
  events. This is unsuitable for a global payment log. An authenticated batch
  or prefix proof and protected wallet checkpoints are still required.
* Public merge indices reveal which record is being processed. Even when a
  match bit stays private, timing, directory size and access patterns can
  correlate users. No general unlinkability or anonymity claim.
* The sender and receiver directory pins come from local inputs. This does
  not prove current UCA authorization, ML-DSA-65, uniqueness of view grants,
  rotation, general fee policy or the security of the experimental cipher.
  Test keys only. The Android CLI is not NOVOCHAT.


## 2026-12-17 Windows and PKL110 evidence

Windows SHA256 839a38e092a97d68f1fa1acba87491a3d4aeeb02afdb6a787184fe4c5114f345
Android SHA256 50e96173f6750f1c46dfc4ad837d2dc2f32399866b864b58a866187c3dfd5ae8

Third run completed 13 transitions, 4 payments and 9 merges. A, B, C
available and treasury received, in atoms, independently checked after each
set of merges. Each row sums to 49,000,000,000.

| Step | A | B | C | Treasury |
| --- | ---: | ---: | ---: | ---: |
| A pays B | 47999000000 | 1000000000 | 0 | 1000000 |
| B pays C | 47999000000 | 499500000 | 500000000 | 1500000 |
| C pays A and after reopening | 48099000000 | 499500000 | 399900000 | 1600000 |
| A pays B again | 51000000 | 48499500000 | 399900000 | 49600000 |

Replayed head f39ac735885f3f0f57f695d18dc57385e5e30beda3275efc1b5bc99e32d9ebe5
Final head 0f971c819c68227b04ec2e2598dab11cf5d18c6cd74e74a5ec740ed1f88a604e

B could not spend before merging. Wrong view seed, old event at current
cursor, repeated frames, truncated archive and corrupt proof rejected.
After reopening, a separately generated proof for another amount against
the latest state root verified cryptographically, but its old version serial
caused rejection with unchanged head. A then spent 48.048 including fee,
exceeding its 47.999 pre-credit availability.

| PKL110 CLI | Prepare ms | Prove us | Peak KiB | Swap in/out | Windows verify us |
| --- | ---: | ---: | ---: | ---: | ---: |
| B merge | 4664 | 1313916 | 48200 | 79/0 | 8206 |
| B debit | 7890 | 2152885 | 87956 | 145/104 | 12217 |

Proof timers exclude parameter/key preparation, self-check, transport and
finality. The first run reached three payments then a Python bytearray type
error interrupted archive corruption testing. Fixed and rerun. Second run
phone debit 2180061 us, swap 228/9325 exceeded the 8192-page limit, aborted.
The successful repeat leaves stability and the one-second gate open.
