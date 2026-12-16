# Deterministic recovery in the H3 delivery circuit

Windows CPU qualification for one three-output payment workload. No
production suite selection, no signed ledger transaction, no private inputs
in the evidence. The input side, wallet signature, parent membership, fee
and nullifier proof are outside this delivery comparison.

## Reproduction

Use the same compilers, pinned AOEM source and cache as COMPARISON.md.
Start in this directory with cryptography and psutil installed.

    python -B build.py --compare
    python -B build.py --compare --exporter
    $env:AOEM_HALO2_GPU_PROFILE = '1'
    python -B -u exporter_pair.py BASE_EXE EXPORTER_EXE --parallel
    python -B -u exporter_negative.py EXPORTER_EXE

Use the two executables printed by the builds, in that order. The profile
variable enables CPU timing diagnostics. Fresh qualification seeds and
ephemerals remain in process memory or anonymous pipes. Do not supply real
wallet credentials. The Windows harness uses available physical memory and
commit capacity to conditionally run parallel proofs. A skipped mode has no
result. The parallel tasks operate on the same three outputs as the serial
run of that profile.

## Relation and limits

NVNREC01 encrypts the 81-byte opening. TESTSCAN encrypts the 32-byte
account and 16-byte amount. It derives the 32-byte blind by HPKE Export
with the Wallet SDK label followed by the same 40-byte chain and genesis
scope. Both HMAC expansions are inside Halo2. Each of the 256 derived bits
must equal the opening bits used by both the note and the blinded NVVK
claim. The proof still constrains both X25519 ladders, key schedule,
ChaCha20, Poly1305 and the exact envelope digest. The shorter body uses
one ChaCha payload block and seven Poly1305 blocks including AAD and lengths.
Each verifier builds its own VK and receives only public frames.

The comparison shares account IDs, view public keys, nullifier key
commitments, epochs, scope, amounts and order across the two profiles.
Fresh encapsulations and different recovery digests imply different note
commitments. Identical signed transaction bytes would be an invalid control.
The Python recipient uses the restored viewing seed, public scope, envelope
and commitments. It recomputes DH from the recipient side without sender
secrets, checks the AEAD and reconstructs the note before comparing results.

A proof against a fixed blinded claim rejects a different key. A sender who
substitutes the entire claim and proves against it is a different case.
The node must still verify hidden membership of that exact claim under the
current authorized parent and bind all ordered outputs to the payment.
Wallet decryption does not implement this check. TESTSCAN is not accepted
by the production wallet. Do not enable dispatch from these results.
## Windows CPU results, 2026-12-17

Single paired run on i9-14900HX. Input amounts in NOV were 1, 47.999
and 0.001, totaling 49. No sustained improvement claim. Each row starts
fresh processes. Prove wall time includes parameter and key setup, all
three proofs, local verification and pipe I/O. Separate public verifier
timings are one cold frame followed by two calls in the same process.
Peak memory is process peak working set, excluding Python and other processes.

| Profile | Prove s | Peak GiB | Cold verify ms | Warm verify ms | Verifier peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| NVNREC01 serial | 56.422 | 2.481 | 8718 | 141 / 125 | 77.59 |
| TESTSCAN serial | 55.546 | 2.482 | 8672 | 125 / 125 | 77.71 |
| NVNREC01 parallel | 41.953 | 6.136 | 8656 | 125 / 125 | 77.78 |
| TESTSCAN parallel | 40.969 | 6.090 | 8500 | 141 / 141 | 77.67 |

All frames consisted of 3 x (144 public bytes + 49120 proof bytes).
The 137 to 104 byte envelope change applies only to the separate recovery
payload. The measured serial difference was 1.55 percent, parallel 2.35
percent. Keeping k=15, 149 advice columns, 100 permutation columns and
the same lookup configuration leaves the main polynomial costs intact.

### Three serial proofs, top-level timers summed in seconds

| Stage | NVNREC01 | TESTSCAN |
| --- | ---: | ---: |
| Instances | 0.063 | 0.055 |
| Advice | 10.523 | 10.273 |
| Lookup preparation | 9.196 | 9.257 |
| Permutation | 8.189 | 8.083 |
| Quotient preparation | 8.396 | 8.102 |
| Quotient | 4.061 | 3.928 |
| Evaluations | 1.585 | 1.474 |
| IPA opening | 3.619 | 3.328 |
| Total instrumented | 45.630 | 44.500 |

The serial candidate spent 10.649 s on parameter, VK and PK setup alone.
Even perfect reuse cannot reach five seconds. Target reductions in lookup
products, transformed advice columns and permutation sets, including
the X25519 digit layout. Require equivalent range checks under the same
authenticated credentials. Measure again before choosing any suite.

## Negative and offline checks

See [timings and outcomes](exporter-results.txt). Three intended recipients
recovered the exact accounts and amounts per profile. Wrong viewing seeds
failed AEAD authentication. Both serial and parallel verifier streams rejected
an altered second recovery digest. Both cross-profile checks failed.
The candidate prover emitted no usable frame for a wrong blind, encryption to
a different key with the intended claim digest fixed, or a changed AEAD tag
with both note and recovery commitments recomputed. These are qualification
checks on independent test keys, without chain authorization or a mobile run.
