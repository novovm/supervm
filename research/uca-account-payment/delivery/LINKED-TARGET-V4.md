# Linked v4 debit target qualification, 2026-12-19

SUPERVM base cb23354a, AOEM 47463459. No activation, issuance, network
submission or live-device credential access. The linked suite remains
qualification-only. The compact NVLNK003 storage layout is unchanged.
The proof, grant checks, parameter pins and signature transcript must be
used together. There is no v3 proof fallback.

## Proven relation and local checks

The 32 constrained branch bits used to reconstruct the prior root also
produce the slot by doubling and adding from the most significant bit.
Halo2 exposes one additional instance computed with Poseidon over
[303, old debit commitment, grant, slot, serial]. The old commitment and
grant are the same cells used for the membership and state transition.
The serial remains independent of cumulative income. The verifier derives
the extra instance from its own local inputs. The 68-byte target prefix
belongs only to the local verifier and is excluded from the public frame.

Route::projected_payment verifies an ML-DSA-65 signature over the expanded
v4 frame with the packaged AOEM runtime. It derives the candidate grant
from the same public key reference and payer modulus. It checks the exact
domain, projection, serial, receipt and fee before producing writes. The
verifier callback sees those same route pins, current cumulative income,
policy, anchor and debit target. The post-debit commitment comes from
the verified frame. The AOEM projector checks the same old slot and
commitment and reduces the actual ciphertexts in one write set.

The ML-DSA algorithm is verified externally, not in Halo2. The controller
reference is committed inside the circuit via the grant. Credentials here
are generated for the run. This does not certify live UCA key epochs or
verify a protected NOVOCHAT approval. The execution test supplies the
local roster and runs the proof verifier in another process. It does not
authorize accepting these inputs from a caller in a live network.

## Reproduction

Use the caches and native build instructions in PROJECTION-V3.md, exporting
the new dense pack before the JNI build. Run from this directory.

    python build_income.py $env:AOEM_MOBILE_SRC
    python -u linked_pay.py --stage-pair
    python -u linked_chain.py
    python -u linked_pay.py --stage-pair --sdk-dir D:/Temp/nov-wallet-linked-pkl110

Windows verified the 1970-row k=11 proof. In addition to the previous
20 negatives and five fee cases, independently changing slot, old commitment
or controller grant failed verification. A refreshed income kept the same
serial. Each consecutive payment also rejected changed slot, old commitment,
serial, credit, signing key and branch before updating the file.

## PKL110 results after node write-set integration

Microseconds. Cold starts inside the CLI prover and includes parameter
preparation and the ephemeral signature. Hot repeats the same operation.
One signed frame per payment was staged. The Android process does not
perform admission, update the database or obtain a consensus receipt.

| Payment | Cold | Warm | Cold ready | Cold Halo2 | Peak KiB | Swap in/out |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| A to B | 957935 | 983179 | 296236 | 656899 | 53328 | 0/0 |
| B to A | 978627 | 970707 | 302009 | 665579 | 53140 | 1/0 |

The first payment produced 47.999, 1 and 0.001 NOV. B used that credit
to pay 0.5 plus 0.0005 NOV. Final balances were 48.499, 0.4995 and 0.0015
NOV. Both old serials were rejected after opening the native snapshot in
a fresh process. This is not a durable node restart. The verifier checked
four frames in 81.770, 81.186, 89.862 and 113.372 ms excluding signature.

The JNI AAR independently produced six unsigned proofs and rejected six
modified frames on host verification. Elapsed JNI times in us were
1001684, 1018633, 1003125, 1034347, 1005186 and 1013689.

## Release blockers

The local projection maintainer still sees account slots. Hidden paths
do not provide oblivious updates. Known moduli can be tested against
Paillier relations, and reusable controller signature checks can link
payments. The local grant is a qualification credential. Do not enable
live admission without private routing, certified current authorization,
a consensus-owned projection writer and independent validator replay.
Real device approval, finalized credit, restart, 500 ms proving and 3 s
receipt have not been demonstrated.
