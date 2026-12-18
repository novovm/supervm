# NUAP qualification, 19 December 2026

## Scope

Isolated identity-only domain 7875411804. No submission, publication, restart of an active service, production key change or signing of H0. No AOEM kernel changes. The 45-second gate remains strictly below 45 seconds through independent finality. This replay cannot score that gate or supply live TPS.

- 28f6cb1e replaces the formal application candidate CPU callback with an AOEM Integer V7 batch. The program evaluates expected vs observed revision, successor and overflow, validity interval and expiry. AOEM computes the ordered receipt commitment, tree hashes and statement digest. No Host arithmetic fallback on a failed resource call.
- NOVOVM still processes authenticated identity and authorization policy, translates actions to records, stages phone recovery links, serializes pages and receipts, and orchestrates the tree. The old transition helper is test-only. This is a partial migration. The Vulkan row count is a business counter, not physical GPU telemetry.
- 346d3c77 repairs integration test calls. bd3cff1a retains only the session and same-shape program on the compute owner. A shape change closes the old handle. No authenticated input, outcome or receipt can serve as the next batch. A run error discards the handle.
- Gossip gives lagging peers repair opportunities under fresh load and defers work when all slots are closed. Archive continuation suppresses a specific overlap on the same session after delivery. Explicit recovery requests remain available. Neither change proves that B catches up faster or that every duplicate or missed vote is resolved.

## Replay

The Release abcd_witness uses an independently copied archive, pinned head and AOEM library. It verifies H249 and the ordered signed transactions, binds the execution plan, captures H248 and computes the projected state and ordered receipts. It checks the actual candidate executor against this result and checks archived bytes last. The second executor call on bd3cff1a repeats signature verification and parent capture outside the execution timer. Both calls use the same historical block. The detached comparison has already run before the first timed candidate. This is neither a fresh first transaction nor a change of parent between samples.

| Item | Hex |
| --- | --- |
| H248 state root | 9522a2f7df825121d41e9541cb97cf9354a14b63021a61e8b9f41458d7848536 |
| Ordered digest, 908 rows | b4e93ddcf4f2ac392d295f7f7d19107ec383d8b34c59f7b79b378d6feb91e60c |
| V7 program SHA-256 | fd511da27d8e202c44bd8509ee28b77ad543a4341be49e7f5528f77d77cb68af |
| H249 state root | 8f6c01579a7a8dbcded3f0afe865c9563bf19c58c1f6db777f6a31474e2bd69f |
| H249 ordered receipt commitment | d78d21f560197e7e907ff25bec75b20b16b6ccab564270b67caed63e50ec7d8c |
| Frozen Linux AOEM SHA-256 | d73e4a2f1ec42f75e7b2356c10779330b1dc902113d290275042d3bf8a06bc33 |
| Frozen Windows AOEM SHA-256 | 1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50 |

| Source, host | Head | First executor ms | Same handle ms | Whole witness s |
| --- | ---: | ---: | ---: | ---: |
| 28f6cb1e A Linux | 267 | 944.207 | n/a | 11.792 |
| 28f6cb1e B Linux | 273 | 5059.348 | n/a | 153.574 |
| 28f6cb1e B new copy, warm driver cache | 273 | 4430.508 | n/a | 115.503 |
| 28f6cb1e C Windows | 273 | 45665.624 | n/a | 185.766 |
| bd3cff1a A Linux | 267 | 993.944 | 213.145 | 12.480 |
| bd3cff1a B Linux | 273 | 4026.895 | 1727.495 | 123.912 |
| bd3cff1a C Windows | 273 | 37579.771 | 653.349 | 165.453 |

All of these samples used CPU Vulkan. B used locally unpacked Ubuntu userspace packages with a process-only loader path. On C an ordinary-user offline witness used the x64 lavapipe ICD from [Mesa for Windows](https://github.com/pal1000/mesa-dist-win/blob/master/readme.md). The archive digest matched the GitHub release digest. The DLL has no Authenticode signature. It is excluded from deployment, key custody and node operation. The earlier SwiftShader attempt failed the shaderInt64 requirement (rc=-4). No alternate numerical fallback was enabled.

B's detached V7 run changed from 38,173,409 us to 103,311 us in the earlier two processes. Driver cache state and scheduling matter. During bd3cff1a, pidstat samples on two vCPUs showed the witness using 81.25 then 55.42 percent of a core, node37-linux using 53.62 then 48.77 and the read bootstrap service using 50.66 then 42.61. The old qualification process had parent PID 1 in a session scope, a different chain ID and UDP 47292. In four seconds its H18 R362 progress counter advanced 117381990 to 117383459, pending transactions stayed zero, network deliveries stayed at ten and the native tick thread accrued 2.826 s of CPU. This establishes competition, not the cause of a particular late vote. Nothing was stopped or reprioritized.

## Evidence and remaining gates

SHA-256 pins, excluding all identity material

| File | Digest |
| --- | --- |
| bd3cff1a Windows six-file SHA256SUMS, checked again on C | 9d4b0c0978d3ceaba5a7c19e07554c3d0c37fbd18525d21713546b4e6ece3f48 |
| bd3cff1a Windows abcd_witness.exe | f998aebe3df0655775f7ac9917f458915ce460186733ae6c3bb52adec225c9df |
| bd3cff1a Linux abcd_witness, A and B | ea57e75713808cf24c2c1c6fc97f69c81c841061d00d05250d444ab8c8be6cfa |
| bd3cff1a A result.json | bce520f536193515d7e35d4505407b3248459fcacc2c62b5f8b016638a251dd8 |
| bd3cff1a B h249-result.json | 415e7c6852f3aef20ec9dd8a29ac159536ef73a47e5c618e55d954c3294cfe3b |
| 28f6cb1e B h249-result.json | 5734a30162a6c74cd6fcc1804e9dda5dcffd04e5a1268c03e03ae6269646e5de |
| 28f6cb1e B h249-warm-result.json | 3836d968420bd6807b80fda8380587880bf87d61c0cfaafd87f53361fe4933df |
| 28f6cb1e C lvp-result.json | 85ea28396ec6b6ff6f1eebe25844daf74b5cb87f3a58e85e4fd9e3ec2fc4f4fd |
| bd3cff1a C bd3-result.json | e924e930f80bcaef0a9fe3be417522b19fee08e1f9f90fcce9e78b4739dff267 |

B and C independently exported 908 distinct request digests at height 249. SHA-256 of the compact JSON string list in certified order was c05a346635cd04eba693f0a8259c9bbe8bbfde53c308e1c73c9a83f9b15a57b4 on both. The C result matched the prior result on every non-timing field including all 25 certified order lists. These are archived request digests, not a new live command-ID reconciliation.

Linux Release targeted tests on A reported 21 passes. Four additional ignored gossip tests failed before the network assertions in the retired direct issuance fixture. The earlier 346d3c77 persistent device proof test reached the proof component and failed on invalid v2 opcode 100 with the frozen library. No legacy genesis or unverified proof library was enabled. The local Windows test link also failed with an EVM dependency and insufficient space. A Release build does not establish a passing suite.

D built the Windows executables only. The previous RTX 5090 device loss remains unresolved. An unprivileged process can select the signed AMD driver but gets OS error 5 checking the two protected key files. The privileged loader cannot reliably exclude the 5090 through process environment filters. No ACL or driver changes, no GPU retry on D. A verified, enforceable backend choice under the existing qualification identity is still needed. Only the new offline witness was delivered to B.

Consequently the four-host 908 and 4096 live runs were not started. Larger stages through 65536 stay unscored. No reduction of vote timeouts or independent verification requirements. Even the fastest measured resident candidate phase exceeds the 90.8 ms per 908 transactions that a non-overlapped 10000 TPS pipeline would require. Neither throughput nor the cause of proposal timeouts can be inferred from this archive alone.
