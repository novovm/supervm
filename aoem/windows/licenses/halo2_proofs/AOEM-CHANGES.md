# AOEM source provenance

This directory contains the library sources from the crates.io archive
`halo2_proofs 0.3.2` (SHA-256
`05713f117155643ce10975e0bee44a274bcda2f4bb5ef29a999ad67c1fa8d4d3`).
The upstream repository is https://github.com/zcash/halo2 at commit
`f6200adaa6ca064d8d2eaa6fcc5e2671232d7249`, subdirectory `halo2_proofs`.
LICENSE-MIT and LICENSE-APACHE are from the root of that commit. The
dependency is dual licensed under either license. The original version and
package identity are retained.

AOEM packages the library source and strips the registry manifest's example,
benchmark, integration-test and development-dependency entries. The package
has its own workspace and can be consumed from either AOEM Cargo workspace.

AOEM changes in `src/plonk/prover.rs` and `src/poly/domain.rs` expose a
fallible per-proof callback for the advice-column polynomial transforms. The
standard proving entry uses the upstream CPU FFT. Both routes share basis
conversions, scaling, blinding, commitments, transcript, and proof verification.
Proving-key construction can reuse the same exact FFT callback for the fixed
columns, permutation columns, and boundary polynomials.

The prover and verifier commit public instances using only their supplied
evaluation prefix and the original blinding term. The omitted zero suffix
contributes the group identity. This avoids allocating a full domain and
running a full-width MSM for a short public statement during verification.

The polynomial evaluator borrows immutable fixed, permutation, instance and
advice columns already owned by the proving key or this proof. It still owns
temporary product columns. Assignment conversion batch-inverts the rational
denominators in one column at a time. Permutation key generation uses the
finished copy mapping, omega powers and column deltas to form one evaluation
column at a time. These changes reduce peak memory without changing ordering,
field arithmetic or transcript contents.

For large Vesta group FFTs, independent butterflies within a merge share the
Rayon pool. MockProver uses an assignment membership index when checking gates.

The optional proving backend supplies fallible Vesta multisums for advice,
permutation product and quotient commitments, and for fixed and permutation
commitments in proving-side verification-key derivation. The callback receives
the canonical bases from the active parameters and the original blinding term.
CPU-only callers retain the original public proving and verification APIs.

For qualified large-domain openings, the prover forms each round's two
multisums in the original coefficient generators. The transcript challenges
weight the generators exactly as in the upstream fold. The setup, challenges,
opening blind and verifier remain compatible with upstream version 0.3.2.
A deterministic test compares the complete proof bytes from both algorithms.
