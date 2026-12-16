# H3 confidential delivery qualification

Run on Windows from the existing C build environment with the AOEM repository
and its compiler cache. Run python build.py here, then python test_vectors.py
with the printed executable path. Independently check and pin the executable
before setting NOV_H3_DELIVERY and NOV_H3_DELIVERY_SHA256 for node tests.
No Cargo rebuild or change to the AOEM checkout is required. This bridge uses
the pinned k15 HPKE circuit at AOEM 286d6ea1 and applies the instance changes
in build.py to the extracted sources. Do not use issuance verifier keys.

## Inputs and receipts

The prover reads exactly three 449-byte local records from a closed pipe.
Each contains the 13 original big-endian 128-bit issuance inputs and 241-byte
ephemeral witness. Treat all of this as secret. Never write it to reports or
distribute it to nodes. Only the original chain scope and note and ciphertext
commitments become public. The epoch is a private input. The encrypted body
still constrains the owner and amount in the note commitment. The same circuit
computes a fresh per-output viewing-claim commitment using SHA-256 over the
domain NOV/payment-view/v1 followed by a zero byte, the 32-byte NVVK digest
and the original fresh 32-byte secret note blinding. Reusing a blind risks
linkability. The driver clears its input buffer on ordinary return. No
production secure-memory guarantee is made for copied Halo2 witnesses.

The output contains three records of 49264 bytes. Each contains a 16-byte
big-endian chain ID, 32-byte genesis, blinded viewing claim, note commitment,
recovery ciphertext digest (32 bytes each), then 49120 proof bytes. The
verify process accepts the exact 147792 bytes on stdin and returns verified
with a newline only after all three verify in the same chain domain with
distinct commitments. Both processes must exit successfully. This is three
independent proofs, not aggregation. No stable identity, public amount or
unblinded credential digest is part of the nine public field elements.

The outer verifier must match every ordered output and the certified parent.
In particular a valid encryption to an arbitrary key does not prove that the
key is current or authorized. The host fixture can recompute the blinded claim
from private openings. A public node cannot. Independent verification of
authenticated viewing grants against these same hidden commitments by MPC or
a membership circuit remains mandatory before admission. The bridge has no
state writer, receipt, signing key or production dispatcher.

## Initial Windows run

Fresh ephemeral Python sender vectors, X25519, HMAC-SHA256 and ChaCha20-Poly1305
independently computed via cryptography and Python, no ledger inputs. Original
support extraction used the cached AOEM recovery harness, SHA256 of bridge
F9FC35AA596E69486CA066BC6E1931B280C611EC04BB6C8B62CF7559B6B37487.
All three real proofs and the separate verifier succeeded. Mutations in the
blinded claim, note, ciphertext digest and proof all rejected. Log SHA256
08514633C2AB8A5EC6C988A6324AA8502780E73C7DF1374A64E766983C9E2894.
Per-output prove plus self-check 17537839, 16918837, 19754659 us and verify
41937, 42769, 43217 us. Excludes process startup and initial context creation.
These are individual instrumented samples, not a throughput benchmark.

The initial rebuild re-extracts the support helpers from pinned Git source
instead of relying on the cached local harness source. Rebuilt executable
SHA256 62ADDB6EB1C30B73F020BD853C3B617BBA2BC61CD5BD574E9AB8607FC5AE3C9E.
Record any node fixture run separately under its actual executable pin.

## Reused public keys and framing

The cached build writes h3_delivery_cached.exe separately, preserving the
original receiver and the three independent proof encodings. The pinned
k15 relation, opening inputs, fresh proof randomness and per-proof self-check
do not change. The prover now derives its circuit-only PK once per process
instead of once per output. The verifier never constructs a PK. Do not
parallelize three full circuits unconditionally on a memory-constrained
device. This CPU qualification has no GPU or mobile performance claim.

The existing prove and verify commands still require exactly one frame
followed by EOF. For public verification only, verify-stream takes complete
147792-byte frames over a pipe. Send one at a time, drain diagnostics
separately and read one verified line per frame before sending more. Close
and discard the pipe on missing response, malformed input or process failure.
A valid frame followed by an invalid one returns only the first verdict.
A frame never reuses the previous frame's acceptance, chain scope or note set.
The caller still checks canonical order, authorization, signature and the
certified parent, and handles replay. Never interpret repeated successful
proof checks as permission to spend twice.

Run python -B test_vectors.py <cached-exe> --stream. The hot checks verify
the same public frame again to measure key reuse. There are no independent
payments or throughput estimates here.


Windows CPU, 2026-12-17, qualification vectors only. Executable SHA256
34436A365AC6F3EC704DFC71FE53893960E60C7960A871A0F00716EDBD86090E.
Log SHA256 a4e209a525af85b00757536f0dc0b0579e23f7fc6e1613ed82a0a39d1bb2bc53.
Three outputs verified in an independent process. All four single-frame
mutations and the final corrupted stream frame rejected. Fresh public bundle
SHA256 92246dba3acfae4411bf60e6d981dfc7af7ee135756ce48a7c8f1a701e3b5345.
The prover took 74078 ms including 11135490 us parameter/VK setup and
3048168 us PK setup once. Three proof plus self-check times in us were
22560542 (includes PK setup), 20681617 and 19514085. Observed process peak
working set at least 2662334464 bytes. No matched prover speedup claim.
The resident public verifier took 10906 ms on the first full frame and
219 and 203 ms on subsequent full frames. This is initialization reuse
on one test host, not a new algorithm or an end-to-end transaction metric.
