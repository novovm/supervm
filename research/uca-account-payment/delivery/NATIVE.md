# Pallas delivery qualification (not a consensus suite)

Run in the Windows qualification environment used by build.py. Cache
halo2_poseidon 0.1.0 using cargo info halo2_poseidon@0.1.0 first. Then run
python build.py --compare, python build_native.py and python -B -u native_pair.py.
The two builds share Halo2, rustc options and dependency cache. The harness
sends ephemeral inputs through pipes, never through files or arguments.

## Comparison boundary

One H3 workload in atoms: 49,000,000,000 in, 1,000,000,000 to the recipient,
47,999,000,000 change and 1,000,000 fee. Both delivery runs share chain,
genesis, order, account identifiers, epoch, seed material, nullifier-key
commitments, amounts and note blinds. Independent ephemeral keys. This is
paired delivery proving only. No existing signed payment is replayed. The
new keys and commitments cannot be substituted into the current SHA payment
proof. The comparison changes cipher, commitment, domain size and proof
batching together, so it cannot attribute speedup to a single primitive.

The Pallas circuit over Fp uses Vesta IPA, k=12, three instances in one
transcript. An implicit leading one and 253 constrained bits drive both
scalar multiplications. Affine point checks, slope constraints and nonzero
addition denominators bind the ephemeral public point and shared point.
The reference path uses pasta_curves multiplication and halo2_poseidon
P128Pow5T3 fixed-length hashing. The gates implement the permutation and
absorption separately. Each domain is the first absorbed field word.

* Domain 1 derives a key from chain, genesis, output slot, ephemeral point,
  view point and DH result. Domains 2 through 6 generate additive pads for
  two account limbs, amount and two blind limbs. Domain 7 authenticates
  the five ciphertext words with the derived key.
* Domain 8 commits to ephemeral point, ciphertext and tag. Domain 9 binds
  the private recipient intent including view key, epoch, account, nullifier
  commitment, amount and blind. Domain 10 binds note contents to recovery.
* The wallet supplies ordered blinded intents independently before proving.
  The public verifier needs those pins and the frame. Recovery independently
  derives the shared key, checks the tag, decrypts, reconstructs the nullifier
  commitment and checks all three digests. No view secret enters proving.
* Negative cases include a real proof attempt with substituted view point
  and freshly recomputed tag, recovery digest and note but fixed intent.
  Separately test a valid frame against swapped intent pins, altered public
  fields, order, chain, truncated proof, wrong private keys and bad ciphertext.

## Unresolved gates

The custom Poseidon encryption and tag are experimental, without an
independent security review. Never reuse ephemeral scalars. This harness
does not supply protected memory or constant-time guarantees. Never use
wallet secrets here. Pins are local test expectations. A verifier accepting
sender-selected pins could accept a wholesale recipient substitution.
Production requires hidden membership against current authenticated view
grants, signature and payment linkage to the same notes, replay controls,
key lifecycle and security review. No SDK, fee, settlement, production
verification or chain changes. Keep HPKE active.


## Measured Windows CPU run

See native-results.txt (stdout) and native-timing.txt (stderr). One paired run,
not a percentile. The second native prove timing is the wrong-key negative.
Cold prove wall includes parameter setup, proving key, self-check and export.
HPKE per-output prove timers include first-use keygen on the first call and
self-checks; do not compare their sum to raw create_proof. Native raw prove
664 ms, checked 675.149 ms. First verifier times include VK setup. Warm
native times are inner calls, HPKE stream times include local IPC. Native
verifier process wall also includes 36 negative checks. Peaks are Windows
process peak working sets from psutil, excluding the Python driver.

| Three-output delivery | NVNREC01 | Native candidate |
| --- | ---: | ---: |
| Cold prove wall ms | 55406 | 1594 |
| Prover peak MiB | 2540.98 | 81.08 |
| Cold verify ms | 8375 | 932 |
| Warm verify ms | 125 / 125 | 9.063 / 8.762 |
| Verifier peak MiB | 77.56 | 11.22 |
| Proof bytes | 147360 | 4544 |
| Public frame bytes | 147792 | 5984 |

Frame size excludes separately pinned intents and payment data. No mobile,
end-to-end payment or finality timing is inferred.
