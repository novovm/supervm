# H3 delivery proof comparison

These Windows CPU measurements cover the delivery relation only. They do
not activate a payment suite, spend an H2 reward or change a wallet format.
Keep the original pinned driver and verifier for qualification. Never send
these experimental frames to a node or use real wallet data here.

## Reproduce

Use the same AOEM checkout and dependency cache as README.md, Python with
cryptography and psutil, and a quiet machine with sufficient free commit.
In this directory run

    python -B build.py --compare
    python -B build.py --compare --fixed-context
    python -B -u compare.py PATH_TO_COMPARE_EXE PATH_TO_FIXED_EXE

For a separate stage profile on fresh inputs, set AOEM_HALO2_GPU_PROFILE=1
in the child environment and run

    python -B -u test_vectors.py PATH_TO_COMPARE_EXE --stream

The environment variable enables diagnostic timers. It does not select a GPU.
The driver never passes the opening or ephemeral scalar on the command line.
The input buffer is cleared on ordinary Rust return. Python and Halo2 can
make copies, so these tools accept ephemeral qualification vectors only.

## What is held constant

The same three sender vectors (1, 47.999 and 0.001 NOV) go to each mode
in a comparison. A separate Python implementation checks the ordered public
values. Each proof uses fresh randomness. Every mode performs prover-side
verification, followed by an independent verifier process. Times include
process startup, public parameter construction, key generation, self-check
and pipe I/O. They exclude the independent verifier and vector generation.
Peak working set is sampled via the Windows process high water mark.
The runner skips concurrent or joint work if available physical or commit
capacity is below the observed serial peak times (output count plus one).
This guard is for the comparison only. It cannot predict device fit.

- Serial uses one proving key and three independent transcripts.
- Fixed context evaluates the two public labeled extracts once at build
  time for the pinned HPKE suite, empty PSK identifier and fixed Wallet
  info. See [RFC 9180 section 5.1](https://www.rfc-editor.org/rfc/rfc9180.html#section-5.1).
  Their 64 bytes use fixed circuit bits. Each DH, secret-dependent KDF,
  stream encryption, tag and note binding remains in the circuit. This
  changes the verification key. Equal public values do not imply compatible
  proofs.
- Joint uses three instances of exactly the baseline circuit with one
  Halo2 transcript. It shares the proof opening, while each output still
  has its own constraints. The frame is three consecutive 144-byte public
  rows and one proof. The verifier rejects extra bytes, duplicate note
  commitments and inconsistent domains. It checks the supplied ordering
  but a payment verifier must still authenticate that order externally.
- Parallel retains the original three independent frames, sharing the
  immutable parameters and proving key. Scoped tasks return in output order.

These measurements do not cover hidden authorization membership, payment
signature binding, settlement, mobile memory or sustained throughput.

## 2026-12-17 single paired run

Windows i9-14900HX. Fresh processes in the order below. The public row hash
and frame hashes are in paired.txt. No production payment measurements.

| Profile | Cold prove + self-check (s) | Peak working set (GiB) | Frame (bytes) |
| --- | ---: | ---: | ---: |
| Serial | 55.906 | 2.48 | 147792 |
| Fixed context | 61.375 | 2.48 | 147792 |
| Joint | 56.031 | 6.11 | 137232 |
| Parallel | 41.672 | 6.12 | 147792 |

The joint verifier reported 58.128, 57.177 and 49.640 ms after setup.
All 13 negatives failed verification, including changes to each of the
three claim, note and ciphertext digests, swapped rows, truncated proof,
trailing data and changed final proof byte. Independent verification of
the parallel output also passed with the original single-note verifier.
Joint framing saved 10560 bytes. It still exceeds 64 KiB before adding
the payment packet. Parallel saved 14.234 seconds in this sample, with
over twice the serial working set. Do not choose it for mobile by default.
Warm-up, thermal conditions and order effects require repeated crossover
runs before treating these deltas as stable speedups.

The first harness attempt skipped both higher-memory cases due to an
invalid negative swap estimate on this host. The recorded complete run
uses GlobalMemoryStatusEx for available commit and physical memory.
## Separate CPU stage profile

Fresh three-output serial run, 58.640 s cold. Profiled k=15 with 149
advice columns and 100 permutation columns. Sum only the top-level
circuits=1 timers across all three calls. The nested MSM and FFT timers
overlap their enclosing stage, so adding them again would double count.

| Prover stage | Seconds |
| --- | ---: |
| Instance inputs | 0.058 |
| Advice including commitment and transforms | 11.402 |
| Lookup preparation | 9.587 |
| Permutation | 8.768 |
| Quotient preparation | 8.401 |
| Quotient | 3.963 |
| Evaluations | 1.604 |
| IPA opening | 3.646 |
| Total timed stages | 47.430 |

The rest includes 8.575 s parameter/VK setup and 2.285 s PK setup, plus
self-check, process and I/O costs. The X25519 ladder reuses 16 SHA columns
and allocates 45 dedicated digit columns with one lookup per column. The
timer measures all lookups, so it cannot assign all lookup time to X25519.
A useful next comparison is a layout reducing dedicated digit columns
without weakening any range checks or changing the wallet suite. Measure
total FFTs, lookup products, permutation sets and peak memory together.

Pallas/Vesta key agreement, Poseidon-based derivation and alternative
authenticated encryption are unmeasured protocol changes. A candidate
needs independent review, new key and suite binding, wallet recovery
compatibility, and equivalent hidden authorization and delivery checks.
Do not compare a bare hash or curve operation to this entire relation.
Vulkan has no measured result on this harness. The pinned CPU driver does
not install the AOEM Vulkan arithmetic provider.
