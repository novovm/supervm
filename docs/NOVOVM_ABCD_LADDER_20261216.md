# ABCD NUAP ladder and consecutive failures, 2026-12-16 NZDT

Same identity-only domain 7875411804, independent original stores, 25838c6e Release nodes on Windows A/C/D and Linux B. Mixed LAN and B public UDP 43171. C native submission, separate verifier process reading B. No live ledger changes or private NOV claims.

## D offline, C interrupted, H111

D was the scheduled R0 proposer. A/B/C started from verified H110. A single original signed NUAP reached transport delivery in 141 ms. C drained at +9.344 s and relaunched from its store at +22.015 s relative to the harness clock (includes launching the collector). The collector observed H111 at +38.172 s and completed independent online verification at +40.750 s from just before submission. Margin 4.250 s. The separately verified archive certificate records R2. D only resumed after verification. All four final points were identical, zero execution failures. No injected votes, forced proposal, edited journal or transaction retry.

This exercises two failed rounds including temporary loss of quorum. It does not reproduce latency or loss shaping, or an initially idle R77, R88 or R444. Existing stores resumed at R0. Empty pools do not advance to arbitrary high rounds.

## Batch results

| Signed inputs | Heights | Count | Reordered positions | Online verification time, seconds | Header fetch + QC subset, seconds |
| ---: | --- | ---: | ---: | ---: | ---: |
| 16 | 103–106 | 4 | 0 | 4.362 | 4.196 |
| 128 | 107–110 | 4 | 92 | 4.270 | 4.135 |
| 1024 | 112–117 | 6 | 413 | 6.247 | 5.921 |
| 4096 | 118–136 | 19 | 868 | 14.797 | 14.068 |

16 inputs completed the original timed pass in 6.687 s (2.393 independently observed TPS), including 0.500 s submission through delivery, 1.797 s until local observation and 4.390 s external verification. Same 4 blocks via C took 0.240 s inside the verifier, with 0.064 s for header download and QC. Reversed order failed plan binding. Times include different network paths and loads, not isolated crypto benchmarks.

128 initially failed before sending because the tool passed the transaction count as the endpoint poll quantum. Fixed to respect the existing 64 datagram maximum and used a distinct signed set. 128 and 1024 failed the original order check. 4096 hit the client 4500 ms delivery deadline with outcome unknown. C was still processing at 45 seconds. No resend. B ran under Linux idle CPU and I/O scheduling in that stage due to existing host load. C recorded 768 gossip input rejects, distinct from execution failures. The four-host run does not isolate their causes.

After each failed stage, a detached cold copy supplied certified order only. The reconciler checks the exact original request set, then independently verifies the ordered inputs, header ancestry, signatures, plan and reconstructed receipt commitment through the online endpoint. The last three verification times exclude submission, consensus and detached order recovery. They do not count as timed TPS or deadline passes. A client must still obtain authenticated ordering information while the node is running for reordered batches. The tool currently targets fresh revision-zero authorizations only.

H118–136 occupancy in order: 1, 2, 1, 1, 44, 17, 10, 1, 123, 79, 60, 555, 1, 378, 218, 908, 436, 908, 353. Two full 908-row blocks. All 4096 inputs matched exactly once. The four drained H136 heads match the verified point (block 88de43c07890cb9b2fe6d06290ae3634f756b29a6db678004b8cbe9bc5972de6), with zero execution failures. No throughput inference from transport delivery. Larger stages and sustained load are outstanding.

## Handshake evidence

C diagnostic-only samples in separate restart windows recorded 294 direct_other, then 190 with first static context "native handshake carrier mismatch". The direct dispatcher accepts NVHSHK prefixes. The offer/response decoder requires NVHSHK02. A Finished uses NVHSHK03 and can reach that fallback if the original attempt fails. No packet capture proves every rejection is a Finished. The historical 508 remain unclassified.

The responder now stops periodic Finished retry only upon authenticated permitted data from the matching session. A first implementation removed the wire and failed a delayed challenge test. Retaining it until original expiry passed 26 targeted Release tests. A C-only rollout still observed 926 direct_other and the same first context with original peers. No claim of a four-host fix. No global firewall changes.

## Local evidence pins (SHA-256)

- weak/h111.verified 618557ff231820debc19729f82ddd92dee13dcc8ad85631302444bef842ae124
- qc111.json 6a4e023bcb18b9b59f49e52afb37af8e6c13477fe291c129f13b79c4e63a917e
- verified1024.json 4e712d676b9d52e11564c2c8cdeb81570f398b122c27e81b1ab103b1f2648179
- verified4096.json dfe21d549c3681489167c69519b18079c1d0422a336097846ca3d22f5ad8f950
- qc8.json 5c3ff4be68a66d92a8a2e08448abf5600ccfa145e6d031ccbb4eb738ccb3b7ed
