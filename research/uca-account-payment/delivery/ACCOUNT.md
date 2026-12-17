# Account debit and mergeable income qualification, 2026-12-17

Rejected for the one-second product gate. This is a Halo2 k=12 qualification
on test inputs, not a live H2 balance, a second ledger, or a node suite.
Use the cached dependencies documented in NATIVE.md. Run in this directory:

    python build_native.py --account
    python build_native.py --account --android
    python -B -u account_pair.py

The builder uses the field, range, Pallas, Poseidon and timing primitives
from native.rs. No spent note, change note, HPKE proof or notification.
The PKL110 CLI is pushed under a unique temporary name and removed in finally.
Only freshly generated test material may enter this harness.

## What is proved

A private member of a two-account snapshot increments cumulative debit and
version. A second two-leaf directory authenticates a private receiving point.
The public fee destination is pinned by its digest. Public inputs are a scope,
three directory/fee anchors, one version serial, the next account commitment,
one ephemeral point and two encrypted amount/tag pairs. No account selector,
long-term individual key or plaintext amount is sent to the verifier.
The test binds exact fee * 1000 = amount, positive amount, bounded integers
and nonnegative remaining capacity. This only covers the exact-divisibility
case. It does not configure or implement the full protocol fee schedule.

The 49 NOV account pays 1 NOV and 0.001 NOV, leaving 47.999 NOV of
capacity. The verifier checks the expected new account commitment in the
harness. The two income increments use the same constrained amounts, separate
domains and a common ephemeral scalar. The public record itself carries the
encrypted increments. Scan only verified, finalized records. Auxiliary messages
are absent. Removing the records would break recovery. No viewing seed enters
the prover. Windows scanned the phone records with each independent seed.
State merging in this test means adding verified income on read. No protocol
for private consolidation into the next spendable balance is claimed.

## Evidence

Windows executable SHA256 8067e86caf9038ea50ef7986777f7bb2b51a6c07b8ebec7717299c92c92a84b2
Android executable SHA256 a90efba74862cd90359321e6a1be390afd57a66894e65de87060544ce10bb30b
Windows frame SHA256 3f384558f2ce6a98b75c3e7207174090a86c298d5075747d93c753de773beda3

| Metric | Windows CPU | PKL110 ARM64 |
| --- | ---: | ---: |
| Prepare ms | 928 | 4334 |
| Proof generation us | 431068 | 1359591 / 1360162 / 1376323 |
| Separate verifier us | 7141 / 7154 | 48565 / 46546 |
| Prover peak | 53415936 bytes | 49016 KiB |
| Verifier peak | 11771904 bytes | 8660 KiB |

Prove timer includes fresh scalar generation and statement computation.
It excludes parameter/key setup, self-check and transport. Three real proofs
with distinct ephemeral points, same payment and cached proving key, total
phone process time with ADB and self-checks 8781 ms. Combined system swap
counter delta after verification 1 page, threshold 8192. Proof 2720 bytes,
frame 3104 bytes. Both platforms independently verified the other's proof.
A separate initial single phone run measured 1386111 us with 4550 ms setup.

Tests passed: each of the 12 public fields changed individually, changed
recipient anchor, overdraft and one-atom fee underpayment all rejected.
Offline scan recovered 1000000000 / 0 / 1000000 atoms for user, unrelated
viewer and treasury. Four concurrently verified submissions raced one
in-memory compare-and-append lock. Two independent payer versions accepted,
one replay and one competing amount on the same version rejected. Both
merge orders yielded the same totals. This is not durable consensus.

## Missing for product use

Local roots are not authenticated UCA state. Existing X25519 grants do not
authorize Pallas keys. The toy account secret is not ML-DSA-65 authorization.
No full-size authenticated directory, hidden directory updates, key rotation,
income-to-spend reconciliation, durable serial set, cold restart, multi-node
finality, full transaction relationship privacy or independent cryptographic
review. In particular, replacing a specific public leaf can reveal the payer.
The small anonymity sets and traffic patterns do not establish unlinkability.
The custom masking construction is experimental. Do not deploy.
