# H3 ten-slot payment qualification

Use only the signed H2 reward fixture. Do not send these packets to a node.
The new founder viewing record changes the H0 candidate root. Regenerate
qualification material from both signed receiver claims. Existing H0 samples
without this field are intentionally rejected. No existing database migration.

## Reproduction on Windows

Use the same runtime pins and test feature set as H2 in GENESIS3-TESTS.txt.
From SUPERVM, run
`python research/uca-account-payment/build_ten_payment.py D:/WEB3_AI/AOEM D:/nov-b2-minimal-target`.
Requires AOEM Git object bced3b0d7881f8fbead1072db9201666e8d968a3 and its
locked dependencies offline. This revision includes the 517b837a circuit.
The script extracts only build inputs to a temporary directory in the established
cache. It adjusts the offline benchmark's exact-depth guard to accept one
through ten real branches for the ten-slot profile and redirects two timers
to stderr. The circuit already encodes absent slots with bounded_path_values.
No synthesized siblings, path truncation, new verifier or parameter generation.

Set NOV_TEN_EXE to the absolute h3-ten-payment.exe path, NOV_TEN_SHA256 to
its independently checked uppercase SHA-256, and NOV_TEN_PARAMS to the pinned
Pasta IPA k13 file. Run the actual_private_reward_spend_review test in
GENESIS3-TESTS.txt. Without NOV_TEN_EXE the existing five-slot diagnostic
remains available. An explicitly requested ten-slot run propagates failures.

The first child takes the parameters, header and protected witness on stdin.
The verifier child receives only parameters, public header and proof. The host
decodes the candidate transaction, recomputes its statement and checks the
ephemeral signature. The original controller authorization remains host-local.
NVK13A10 is a qualification tag. No production ABI, admission or fee change.

## Scale

The state key hash is SHA-256. Patricia branch indices increase strictly from
0 through 255 (native_pipeline/state/tree.rs). This bounds a complete path
at 256 actual branches. Ten only bounds this proof profile.
Run `python research/uca-account-payment/patricia_depth.py`. For each prefix
level i from 1 to 256 the model counts a branch with probability
1-exp(-(N-1)/2^i). N counts all state leaves, including metadata. A user
or note can generate multiple leaves. These are planning estimates only.

| Total leaves | Mean | Median | P95 | P99 |
| ---: | ---: | ---: | ---: | ---: |
| 10000 | 13.620 | 14 | 15 | 16 |
| 100000000 | 26.908 | 27 | 29 | 29 |
| 1000000000 | 30.230 | 30 | 32 | 33 |
| 5000000000 | 32.552 | 33 | 34 | 35 |

A release needs authenticated coverage of every allowed depth before issuing
notes. The table cannot serve as a safety bound. Do not reveal path length
by choosing a suite per note. A future segmented proof would need to bind the
same hidden leaf and key, consecutive private intermediate hashes and ordered
branch indices to the certified root, with a uniform public transcript.
No such long-path payment verifier is qualified here.

## 2026-12-16 capacity decision record

Reproduce with patricia_sample.py. The sample hashes deterministic lab keys
with the native state-key domain and splits sorted intervals at the first
differing bit. A second algorithm checks every path on the smallest sample.
No production counts, database benchmark or payment proof throughput implied.

| Lab leaves | Median | P99 | Maximum | Paths fitting 10 |
|---:|---:|---:|---:|---:|
|100|7|9|9|100|
|500|9|12|13|450|
|1000|10|13|14|593|
|2000|11|14|15|436|
|10000|14|16|17|1|
|100000|17|19|22|0|
|1000000|20|23|25|0|

### Candidate comparison, no protocol selection

- Fixed 256 branches covers every native path. Sibling hashes alone occupy
  8192 bytes. The current ten-slot prover cannot establish its runtime cost.
- Recursion over the current tree would require up to 26 groups of ten.
  Group count must stay hidden. Intermediate values must link the same
  private leaf, ordered bits and sibling paths up to the certified head.
  Aggregation costs and available prover memory are unmeasured.
- Prefer evaluating an append-only note commitment subtree first. With depth
  40, sibling hashes occupy 1280 bytes. Capacity is 2^40 *outputs*, including
  spent notes, fees and rewards. Even with no issuance and an empty tree,
  three outputs per payment allow at most 366503875925 payments. Require an
  approved expansion rule before activation. Forty hashes can still be
  expensive; tree separation alone cannot make k13 fit.

The parent root must authenticate the subtree version, count and root. Nodes
can check this public link once at the parent. The hidden proof must bind
the same chain, parent, subtree root, note commitment, recovery digest and
nullifier secret. Keep one authoritative append order and one nullifier set.
Issuance and payment must atomically append all outputs in consensus order,
update the frontier and spent set, and commit the receipt at the same root.
Do not introduce a second spendable path. Require the current parent until a
historical-root rule is approved. Old proofs need fresh witnesses, never
fresh nullifiers for the same note. Wallets should consume authenticated
position-independent update batches, with restart replay from a verified
checkpoint. Direct position-specific queries can disclose the note. No
subtree implementation, migration or historical-root exception is enabled.
