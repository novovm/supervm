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
