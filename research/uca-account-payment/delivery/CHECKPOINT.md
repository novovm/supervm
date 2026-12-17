# Cumulative encrypted income qualification, 2026-12-17

NO-GO. Run from this directory with the pinned caches in build_native.py.

    python build_native.py --cycle
    python build_native.py --cycle --android
    python checkpoint_pair.py --bulk --phone
    python checkpoint_pair.py --phone

Omit --phone to prove locally. The checkpoint profile never calls merge or scan.
The earlier cycle profile remains a comparison only. No node writes.

## What the measurement covers

The fixture uses three public receiving keys plus a fee key. One randomized
Pallas R and four encrypted columns travel together. Each column represents
rP + (2^64 + value)G. Unselected lanes receive encrypted zero. The host
adds R and corresponding columns and subtracts one offset point from each
sum per binary join. Every input must already have passed admission exactly
once. The reducer alone cannot detect malicious inputs, duplicates or omissions.

The Halo2 circuit binds the debit leaf's grant to the privately selected view
key, checks its cumulative encrypted income against the matching column,
bounds spent plus amount and fee by initial funding plus income, increments
only the debit version, and creates all four columns with one constrained
routing choice. Test fee is exactly amount/1000. No fee policy approval.
The debit serial depends on scope, spend secret and debit version alone.
The public verifier matches the prior row, directory, scope and account root,
rejects reused serials, verifies the proof, then updates its in-memory state.
A fresh valid proof from the original debit leaf under the latest root after
A receives new income still collides with the first serial and is refused.

A 320-byte aggregate row, scope, account root, directory and replay tip are
checked against a SHA-256 pin supplied by the test harness. This assumes
a trusted pin. An untrusted server supplying both pin and row is insufficient.
The separate Windows cold reader gets public frames and independent start/end
pins. It rebuilds the aggregate, account root and serial set. This tests file
replay only. No production database, consensus certificate or four-node run.

## Evidence

- Windows binary SHA256 bee411352d6591100176026c795be54c0b494fd6d2d142dfd16af3fdb3410ee8
- Android SHA256 7f31d6f172c977eac82bea5570478f1a5d310ae3b8c5abe1651e07fd475a22eb
- Windows generated 100000 fresh encrypted test rows of 1 NOV each plus
  0.001 NOV fee in 10879 ms. AOEM Halo2 arithmetic::parallelize binary
  reduction took 46746 us. Recovered 0 / 100000 / 0 / 100 NOV.
  This excludes input proofs, state authentication and consensus. It is
  not AOEM execution-runtime throughput. The aggregate is a trusted fixture.
- PKL110 USB CLI, k=13, 2784 proof bytes plus 1024 statement bytes.
  Each row below starts a new process. Recovery is inside prove_us.
  Windows verify_us excludes setup. Swap columns are system page deltas.
  Key preparation, local self-check after proving, authorization, networking
  and finality are excluded from prove_us.

| payment | prep ms | pin + recovery us | prove us | VmHWM KiB | swap in/out | verify us |
|---|---:|---:|---:|---:|---:|---:|
| merchant B to C after 100000 |8073|2585|2239665|88256|1/0|11869|
| A to B |8101|3025|2317268|88348|479/0|12178|
| B to C |8325|2386|2249931|88156|2/0|18996|
| C to A |8180|2145|2242556|88272|3/0|16451|

Independent cycle starts with 49 NOV. After payments of 1, 0.5 and 0.1,
replay produced 48.099, 0.4995, 0.3999 and 0.0016 NOV. Swapped ciphertext,
replay, stale debit, overspend and false income rejected. The additional
fresh-process archive checks ran separately with Windows proofs.

## Remaining gates

Recovery matches only a finite catalog of qualification amounts; other totals
fail closed. Only cumulative income is recovered from the row. Recovering
the debit opening, key rotation and unrestricted amount recovery remain open.
The three-slot cohort and fee key are visible. No large-directory unlinkability
or collusion claim. The account tree has 16 leaves. No authenticated UCA
directory, protected ML-DSA authorization, native AOEM atomic persistence,
dynamic fee, or production security review. The CLI uses ephemeral test keys.
Parallel aggregation of already accepted rows does not solve simultaneous
admission against a common parent. The replay harness serializes admissions.
Even before adding those checks the phone exceeds the one-second budget.
