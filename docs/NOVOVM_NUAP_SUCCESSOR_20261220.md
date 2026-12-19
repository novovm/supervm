# NUAP next-height execution and the H369 timing window

## What changed

The [inheritance audit](NOVOVM_NUAP_INHERITANCE_20261219.md) describes the frozen network build `f7582f9f`. The separate node change in `ec76ce17` uses the existing single Lookahead. The round-zero leader for the next height can select grants once the current block has an executed candidate. It skips its parent's exact command IDs, obtains authority from that candidate's authenticated state and reuses owner-bound verified input. The original pure-grant shortcut still skips asset nonce scans. An invalid speculative read cannot reject an otherwise pending command from the published pool.

Active work retains foreground byte and ticket headroom. A failed reservation leaves the signed rows for normal selection. Once the parent is durable, a grant that has not acquired an authentication ticket moves to foreground with its original evidence. Already submitted work keeps the same ticket. No competing RPC proposal can be made while this handoff is pending. An ordinary prepare failure releases the exact private input. An unknown write outcome remains fatal.

A private child cannot authorize a vote, publication, early remote response or change to the public receipt index. The original journal ACK must identify the exact parent and round-zero successor context. Schedule, leader and proposer time are checked again. The original registered candidate path remains responsible for consensus. The qualification hint can run after the handoff without waiting for local index refresh. Nothing expands the networks or clients allowed to read bodies.

## Did the next proposer have its inputs?

The following is retrospective. The source was `15a8c135`, before the new scheduling and transport candidates. Join `H361-H371-joined.csv` (SHA-256 `defedacd0db42624bd120bef8a8507ad303dac81323025adb335142ba21a1f45`) to the [four original progress snapshots](NOVOVM_NUAP_INHERITANCE_20261219.md#local-evidence-ledger). There were 5,004 different command IDs. Use the round-zero leader of the **child** according to `round_bft/wire.rs`, even if another round ultimately proposed. H361, H365 and H369 have the same slot. The first two have B offers. A's H369 offer was in R1.

For each command that eventually appeared in the child, count the leader's first local checked event up to its own parent registration and parent durable ACK. Times in the other columns are differences of that leader's monotonic events. A check does not prove continued pool residency or that those rows would have been selected. This table makes no clock comparison across hosts.

| Child | R0 leader | Checked by parent registration | Checked by parent ACK | Final rows | Parent registration to ACK, ms | ACK to index, ms | ACK to child body submission, ms |
|---|---|---|---|---|---|---|---|
| H362 | A | 907 | 907 | 907 | 962.767 | 2.858 | 1,119.342 |
| H364 | C | 56 | 56 | 56 | 127.712 | 14.904 | 168.935 |
| H365 | B | 0 | 0 | 1 | 3.267 | 68.996 | 113.580 |
| H366 | A | 419 | 425 | 425 | 20.824 | 5.597 | 544.935 |
| H367 | D | 443 | 519 | 519 | 168.003 | 23.481 | 658.295 |
| H368 | C | 676 | 676 | 676 | 18.603 | 82.126 | 1,549.691 |
| H369 | B | 8 | 8 | 908 | 6.571 | 257.521 | 11,638.854 |
| H370 | A | 908 | 908 | 908 | 503.349 | 50.109 | 896.038 |
| H371 | D | 602 | 602 | 602 | 123.382 | 60.985 | 1,231.196 |

H361 began the 908-row stage. H363 began the 4,096-row stage after the independent check of the previous stage. Neither boundary measures a continuous supply of the next input.

B recorded six verified H369 R1 vote events at +6.658 to +6.675 ms after H368 ACK. The collector also logs retained future votes when promoting them (`consensus/progress.rs`), so these timestamps measure local insertion, not datagram arrival. B did not record an H369 local offer. By body submission it had checked only the same eight rows. The other 71 checked rows followed submission. At H370 B had zero of the next 908 checked by H369 ACK. Exactly 71 were checked between +1,127.934 and +1,128.490 ms. At 5,513 bytes per grant, 71 fit the old 384 KiB repair path and 72 did not. Exact ACK history for that run is unavailable.

The H370 scheduled leader, A, had all 908 checked at parent registration and 503.349 ms before ACK. This is an opportunity for earlier preparation. H369 on B had neither that input coverage nor that window. Making private execution possible alone cannot recover that lost full-batch opportunity or establish a network speedup.

## Real AOEM and journal checks

A (Linux) and D (Windows) used isolated builds of `f7582f9f` with the ten source files changed by `ec76ce17` overlaid exactly. The production and test run directories were separate from the frozen four-host qualification. The stale-result checks in `241bb6a5` and issuer coverage in `894ade08` change only tests. The later `succ5` overlay includes the cursor handoff from `bee51af5`. All ten uncompressed files match the corresponding Git blobs. These runs do not qualify intervening changes by other authors on main.

The component fixture drives four validators in one process with a test transport mesh, actual AOEM stores and ML-DSA-65 validator and application keys. Two signers first authorize, then revoke at the published revision. Another case uses one issuer for two distinct devices in successive heights, followed by both revocations. The pool still allows only one pending write per selector. The exact ACK test runs two participants until the child finishes. It reopens the journal to ensure no child or parent became public without quorum. The stale test flips one bit of the private result's parent state root at H1 and of its recorded source round at H3. It preserves actual rounds, votes, signatures and journal state. Each row still goes through ordinary execution if the speculative result is discarded.

After H4 each store is reopened, checking the head, proposals, round-zero certificates, exact signed bytes and one matching command ID, selector grant ID, prior and new revision and revocation status per height. This is a cold reopen after shutdown. The source-round injection tests the dependency guard and does not simulate a network partition.

| Release and case | H2 and H4 per next leader, auth / execute / complete before ACK / promote / discard | Through four-store check, s |
|---|---|---|
| A Linux succ2, held quorum | 1 / 1 / 1 / 1 / 0 | 3.716 |
| A Linux succ2, natural | 1 / 1 / 1 / 1 / 0 | 2.820 |
| A Linux succ2, serial control | 0 / 0 / 0 / 0 / 0 | 2.848 |
| D Windows succ2, held quorum | 1 / 1 / 1 / 1 / 0 | 1.502 |
| D Windows succ2, natural | 1 / 1 / 1 / 1 / 0 | 1.195 |
| D Windows succ2, serial control | 0 / 0 / 0 / 0 / 0 | 1.263 |
| A Linux succ3, stale dependency | 1 / 1 / 1 / 0 / 1 | 3.668 |
| A Linux succ5, held quorum | 1 / 1 / 1 / 1 / 0 | 3.868 |
| A Linux succ5, natural | 1 / 1 / 1 / 1 / 0 | 2.828 |
| A Linux succ5, one issuer | 1 / 1 / 1 / 1 / 0 | 3.589 |
| A Linux succ5, stale dependency | 1 / 1 / 1 / 0 / 1 | 3.632 |
| D Windows succ5, held quorum | 1 / 1 / 1 / 1 / 0 | 1.706 |
| D Windows succ5, natural | 1 / 1 / 1 / 1 / 0 | 1.301 |
| D Windows succ5, one issuer | 1 / 1 / 1 / 1 / 0 | 1.572 |
| D Windows succ5, stale dependency | 1 / 1 / 1 / 0 / 1 | 1.490 |
| D Windows succ5, serial control | 0 / 0 / 0 / 0 / 0 | 1.467 |

The final overlay passed four AOEM cases and eight guard and proposal-time cases on both hosts. D also passed the serial control. Linux Release Clippy completed with warnings. The two diagnostics in the changed files concern existing unused asset code in `rpc.rs`.

The two default and one serial case plus four successor guard and four proposal-time tests passed on each succ2 host. Both positive paths also passed in the three-case Linux succ3 run. The earlier Windows succ1 held case missed H1 before submitting the child. It passed when run alone. The cause of that first failure remains unresolved. No deadline was increased.

```sh
cargo test --release --locked -p novovm-node --lib --features iroh-transport,consensus-qualification application_successor:: -- --ignored --test-threads=1 --nocapture
NOVOVM_TEST_NUAP_SERIAL=1 cargo test --release --locked -p novovm-node --lib --features iroh-transport,consensus-qualification native_nuap_successor_progress -- --ignored --test-threads=1 --nocapture
```

The serial switch is compiled only for tests. Independent process comparisons use separate Release binaries. The controller test durations include cold work, differ in fresh keys and inputs and should not be used for throughput estimates.

## Single-host process comparison

The order was frozen, successor, successor, frozen. Each arm starts four independent WSL2 Release processes on A over full-mesh UDP loopback. Each arm has a fresh identity-only domain. The four seats have independent keys and state. The resource settings were unchanged across arms. Each arm submits 908 fresh signed grants once to seat 0 and, after both gates pass, 4,096 more on the same chain. Seat 1 serves a separate `abcd_online --unordered` verifier. The qualification-domain restriction on ordered hints remains in force, so neither side uses the special four-host hint. The node hashes are listed below.

The monotonic clock starts immediately before the submit process. The all-seat column is the last observation of the required indexed head and drained pending grants across four processes. The separate verifier starts after that observation. The end-to-end column includes both, and throughput divides rows by that elapsed time. This is a burst measurement. The last pending network deliveries are checked at shutdown separately.

| Arm | Rows | Blocks | Submit s | All seats s | Verifier internal s | End-to-end s | End-to-end TPS | Promotions |
|---|---|---|---|---|---|---|---|---|
| First frozen | 908 | 2 | 0.260 | 3.251 | 1.830 | 5.107 | 177.78 | 0 |
| First frozen | 4096 | 9 | 0.876 | 5.907 | 4.877 | 10.809 | 378.95 | 0 |
| First successor | 908 | 2 | 0.265 | 3.259 | 0.446 | 3.727 | 243.63 | 0 |
| First successor | 4096 | 10 | 0.877 | 5.784 | 4.693 | 10.501 | 390.04 | 1 |
| Second successor | 908 | 2 | 0.265 | 3.408 | 1.821 | 5.254 | 172.82 | 0 |
| Second successor | 4096 | 9 | 0.875 | 5.781 | 4.667 | 10.469 | 391.23 | 0 |
| Second frozen | 908 | 2 | 0.260 | 3.267 | 0.470 | 3.757 | 241.70 | 0 |
| Second frozen | 4096 | 8 | 0.823 | 5.996 | 4.445 | 10.469 | 391.27 | 0 |

Every 908 batch split as 1 and 907. The 4096 block sizes by arm were as follows.

* First frozen, domain 7770104452 — 2, 34, 60, 136, 792, 689, 908, 908, 567.
* First successor, 7757336907 — 1, 5, 67, 404, 272, 460, 908, 908, 908, 163.
* Second successor, 7526659115 — 2, 195, 121, 195, 440, 908, 908, 908, 419.
* Second frozen, 7680390208 — 2, 48, 136, 774, 470, 908, 908, 850.

C recomputed each group digest as SHA-256 of its sorted 32-byte input IDs concatenated without delimiters. The eight batches contained 20,016 distinct inputs. Each seat reported all 5,004 inputs checked within its arm, zero missing or extra. The [independent verifier](../crates/novovm-node/src/native_pipeline/service/client/operator/online_nuap.rs) consumes each signed byte hash once in certified order, rechecks signatures, the execution plan and receipt commitments, and rejects unmatched inputs. Its exported report contains certified counts, plan and receipt commitments. It does not enumerate the verified IDs. C checked ID digests, count and height continuity, report success and four matching final heads and roots from the retained evidence. This is separate from a second cryptographic replay on C.

All sixteen processes exited normally with no execution failures or pending deliveries at exit. Native rejections by seat were 3/9/2/0, 6/6/0/4, 2/7/3/7 and 2/7/0/6. They all fell under `body_admission`, with no finer attribution in the returned counters. In-flight network deliveries could still exist at the time the last indexed seat was observed.

Only one H4 child of five rows completed privately in the first successor arm. Promotions were zero in the other three arms. The second successor and second frozen arms had almost identical 4,096 end-to-end times. At 908 the faster independent verifier switched arms. These observations do not establish a throughput benefit. Even the faster 4096 run spent over four seconds in the verifier alone. Keys, domain, signer order and block boundaries changed between arms. Operator settings were identical, with a 4 KiB difference in reported host memory between pairs. A pilot with manually sequenced observations is excluded.

### What happened before the parent ACK

All critical events were retained. On each scheduled next leader, the first window opened while the parent was still executing or awaiting quorum. For the six 908-row blocks in the successor arms, the same leader opened another window at the same height after ACK. The table uses the leader's own elapsed clock and subtracts its parent ACK time. It does not depend on clocks being synchronized.

| Arm | Child | Seat | First window ms | Next window ms | Body submitted ms |
|---|---|---|---|---|---|
| First successor | H9 | 3 | -2.555 | 30.476 | 640.172 |
| First successor | H10 | 0 | -28.506 | 68.605 | 839.453 |
| First successor | H11 | 2 | -12.829 | 59.127 | 780.696 |
| Second successor | H8 | 0 | -32.047 | 20.802 | 575.119 |
| Second successor | H9 | 3 | -24.384 | 37.855 | 856.254 |
| Second successor | H10 | 1 | -16.398 | 65.925 | 760.154 |

In the first arm H4 on seat 1 had a 26.742 ms window and submitted its five rows for execution 16.492 ms before ACK. Registration followed 23.559 ms after ACK. The 908-row windows did not reach the same stage. A window event alone cannot establish which rows it contained or how many had passed preflight.

The selector compared the entire position. A private window carried the source context and round. The new foreground position had no source marker, so even on the identical durable parent the comparison restarted selection. The follow-up keeps the existing window, authenticated prefix, pending IDs and any read ticket together. It clears the source marker only on an exact pre-poll source and round, a nonempty window and the same `Pin::promoted` test used by the body owner. Other parent changes drop the cursor. Existing projection, leader, body and authorization checks still apply. This handoff of unfinished selection is distinct from promotion of a submitted child.

### Time distribution at 4,096

Use one process's own elapsed times for each column, then show the range across the four processes. The last column sums the signed gaps between a local durable ACK and the next local body submission for execution, divided by time from the first body's submission to the last durable ACK of the batch. A pre-ACK start contributes a negative gap. Candidate registration includes state capture and V7. Durations can overlap and must not be summed across columns.

| Arm | Sum of V7 run to done, ms | Plan ready to capture done, ms | Body submitted to registered, ms | Registered to ACK, ms | First submission for execution to last ACK, ms | Inter-height gap fraction |
|---|---|---|---|---|---|---|
| First successor | 46.9–52.4 | 76.0–79.6 | 673.4–724.4 | 435.1–580.9 | 5295.7–5341.5 | 75.84–78.17% |
| Second successor | 40.9–46.4 | 74.6–80.5 | 664.1–689.5 | 454.0–629.3 | 5242.8–5299.3 | 75.04–78.76% |

The time spent between heights includes admission, candidate selection, waiting on the proposer and data transfer. It cannot all be attributed to transport. Dividing rows by the accumulated phase durations gives 78,095–100,187 rows/s for the V7 interval and 5,654–6,168 rows/s for body submission through registration. Neither includes all inter-height gaps, durable consensus and independent verification.

The two 908 stages each paid for a cold H1 V7 resource open on every seat. Open to first run spanned 812–1,000 ms across the eight samples. Each later height reported reuse. The first proposer had checked only one ID on submission of its own H1 body in both arms, explaining the 1 + 907 split without asserting any missing network frames.

For 4,096 rows, the ingress process logged 1,024 distinct IDs by submission of its first candidate for execution. The other three had logged 6/2/6 in the first arm and 7/5/7 in the second. First to last checked events took 1.551 and 1.589 s at ingress and 3.053–3.485 s on the other seats. Even after the last local check there were another 1.867–3.811 s until that seat's final durable ACK. These timestamps are matched to the batch input ID set on the same process. They do not prove any particular order at admission or split time between networking and authentication.

## Result after preserving the unfinished window

The final run used the `succ5` overlay on the same frozen release source, domain 7488644520, and the same frozen external verifier and generator. The three node builds explicitly enabled `iroh-transport,consensus-qualification,novovm-exec/k13-uca32`. The library tests and Clippy explicitly enabled the first two features. The AOEM shared library SHA-256 was `d73e4a2f1ec42f75e7b2356c10779330b1dc902113d290275042d3bf8a06bc33`. A checked the mapping and file digest for all four final processes. Earlier process samples used the same launch path and pinned file digest.

| Rows | Blocks | Submit s | All seats s | Verifier internal s | End-to-end s | Independent TPS | Promotions |
|---|---|---|---|---|---|---|---|
| 908 | 2 | 0.276 | 3.361 | 0.424 | 3.812 | 238.22 | 0 |
| 4096 | 11 | 0.965 | 5.818 | 5.091 | 10.933 | 374.66 | 1 |

The first stage split 1 + 907. The second split 1, 5, 45, 295, 178, 326, 502, 908, 908, 908, 20. H4 seat 2 submitted the five-row child 21.411 ms before parent ACK and registered 5.497 ms after. The three full blocks each opened one window on the scheduled leader. The H10/H11/H12 windows started 49.501/14.865/8.194 ms before ACK. Their body submissions followed ACK by 512.191/738.974/824.848 ms. None had a second window. Full-block work still did not reach execution before ACK. Preserving the partial selector eliminated the observed second openings. No stable gain in independent throughput has been shown.

For 4,096 rows the range of per-process totals was 49.0–53.4 ms for V7 runs, 77.6–86.4 ms for capture, 717.9–795.7 ms for body submission through registration and 609.1–795.6 ms for registration through ACK. Inter-height gaps still accounted for 70.59–74.13% of the 5.288–5.362 s from the first body submission to the last durable ACK. This interval excludes initial ingress and external verification. Independent verification alone took 5.091 s. The observed gaps and the verifier both matter to this serial end-to-end measurement.

There were 25,020 distinct input IDs across the four preceding arms and this run. Three final seats logged 5,004 checked IDs each. Seat 2 had 4,978. C matched the exact 26-ID difference to 26 peer `finalized_hint` events, zero-based offsets 2227–2252 in the second batch. These events were recorded 101.965–102.070 ms after seat 2's H10 ACK. [Admission](../crates/novovm-node/src/native_pipeline/service/rpc/admission.rs) skips a peer hint when the command already has a local finalized receipt. Those events count toward neither early verification nor new execution. The external verifier accepted all signed inputs exactly once. Native rejections were 4/6/7/3, all in `body_admission`. The observed H13 snapshots had no execution failures, pending grants or outstanding native deliveries. All four processes exited with status 0.

* H13 block hash `b02b3c500391af68be05e6bae5503bde1c44ef92b2e586d46fdee658a036d53e`
* H13 state root `89897e3d8cdbec389862de75ea64b65eddb55f323bfcc80e3eadae562705a9a2`

This is one additional sample with a different split and fresh inputs. The frozen four-host run remains outstanding.

## Fragment and ACK accounting

I re-read the frozen joint-stream trace in the [ACK study](NOVOVM_NUAP_ACK_FLIGHT_20261219.md) on C. It contains 227,052 events in 24 objects, with no recorder drops. The input and body shared one loopback session in each trial. Row size was 5,513 bytes, full input or body 5,005,804 bytes. The trace uses distinct stream tags even when the console label is identical. For each session the clock starts at the first recorded event and ends at each stream's complete feedback at the sender. Useful Mbit/s counts both opaque payloads once over the longer interval. The clocks exclude transaction creation, authentication and finality. These are single samples on A's Linux loopback.

| Receive buffer B | Receive stride | Input rows | Input ACK ms | Body ACK ms | Both Mbit/s | Input repairs | Body repairs | Repeat repairs |
|---|---|---|---|---|---|---|---|---|
| 131072 | 1 | 8 | 1.17 | 45.70 | 884.1 | 0 | 0 | 0 |
| 131072 | 1 | 71 | 6.61 | 46.05 | 937.6 | 0 | 0 | 0 |
| 131072 | 1 | 908 | 87.17 | 86.69 | 918.8 | 0 | 0 | 0 |
| 131072 | 8 | 8 | 21.68 | 47.17 | 856.4 | 34 | 142 | 13 |
| 131072 | 8 | 71 | 35.74 | 57.49 | 751.0 | 88 | 886 | 56 |
| 131072 | 8 | 908 | 98.07 | 91.62 | 816.7 | 263 | 1117 | 164 |
| 425984 | 1 | 8 | 1.02 | 42.02 | 961.4 | 0 | 0 | 0 |
| 425984 | 1 | 71 | 6.53 | 45.24 | 954.4 | 0 | 0 | 0 |
| 425984 | 1 | 908 | 83.76 | 83.29 | 956.2 | 0 | 0 | 0 |
| 425984 | 8 | 8 | 1.38 | 44.65 | 904.7 | 0 | 573 | 27 |
| 425984 | 8 | 71 | 27.93 | 54.73 | 788.9 | 187 | 889 | 22 |
| 425984 | 8 | 908 | 89.86 | 93.21 | 859.3 | 914 | 638 | 150 |

Across these sessions the trace counts 125,418,012 initial bytes, 6,744,250 repair bytes (5.38% of initial) and 5,885 probe bytes. Of 5,731 repair writes, 5,267 matched feedback with the initial cursor still below object size when the sender processed it. Each sequence had already been sent and appeared in its feedback gap mask. The median interval from processing feedback to repair was 60 microseconds. All 432 repeat repairs used a different feedback epoch from the preceding repair of the same sequence. Median repeat spacing was 10.130 ms. The sender responded to new gap reports in this workload. The trace cannot place a drop at a particular network queue or establish the cause of old public-link amplification. The historical 84.13% figure concerns a separate single-stream loopback mixture.

The four-host control stays on frozen `f7582f9f`. C and A could not complete the pinned B management handshake. C timed out waiting for the server identification, before authentication. The cloud console needed a signed-in session. B's original process, port, H371 signer and durable state could not be confirmed. No physical test input, unresolved 908-row batch or live service was touched. There is no new public C to B goodput, loss, raw coverage, body hit rate, drain or four-host result. The earlier physical 4,096 result was 23.391 s through independent verification (175.11 TPS), 56.359 s to all hosts, a failed dual gate. Both times must be strictly below 45 seconds on fresh 908 before 4,096. The successor package must remain separate for the subsequent comparison.

## Evidence hashes

Artifacts on C are relative to `D:/NOV-Exchange/`. Source overlays are in `A/From-C/transport-h369-f7582f9f/`. A logs and the process evidence in `solo/` are in `A/To-C/abcd-f7582f9f-linux/`. D logs are in `D/To-C/abcd-f7582f9f-windows/`. The physical snapshots and frozen release manifests are pinned in the two reports linked above.

| Artifact | SHA-256 |
|---|---|
| succ2.zip | `0a9421b9b68b8d22125b37e9f40f79177b922f903561ae929e57246892c1c02b` |
| succ3.zip | `0a3e7b4da601209ce52d37fabe708d87c99427d0cc59d3533eae25500c148ad5` |
| succ4.zip | `18056a6825cd9b5548eae3fa2d3a2ce0c1a3acd2befe71ce3607cd2198413f7d` |
| succ5.zip | `1b031fec052a5c0cc01d82336086ee44559c252b1482309a98c69702eebc0cae` |
| A succ2-application.log | `841d65bd4d4f470f9da309fb76d85b5e67d5077f0b59ca117085478297c07c49` |
| A succ2-build.log | `0df8201489147b5b9dcb88704c6917d0c7a708d8ee68671c7f461780d6f21efe` |
| A succ2-regression.log | `00b8f50d4070df7a8dd259fa08c699a8db7cb3faee34a19a40ad88392f3a926e` |
| A succ2-serial.log | `520f32066073b78da9e55dbfe166a346288390502d3e2f2567331e50e840f656` |
| A succ3-application.log | `58ab3a18fa848237b34ee9aebe22c9bc2924949e22454640dc36587fa3e830d5` |
| A succ4-application.log | `d8229921253e6dc46d01b1845b466617e5b23da9eca8223f6d1f5576c69c8ddd` |
| A succ4-serial.log | `7d5a80834489651f8c8103f71c36e150654626d4da47f12ca44c5ca57c703c6e` |
| A succ5-application.log | `d42106574af2b7a7f24eeda2e552ecda4661bab665fde9e829663fa6c23be1ed` |
| A succ5-build.log | `01d4fc76b7883ee5e7183cb7ced2ba595d315ca4773a0c154daae3f0f0fcbbae` |
| A succ5-clippy.log | `d6f66f1dd7da27b34c41ed3e08d9b6f595a0ac82cf5c9c336dad64b24ab8c554` |
| A succ5-guard.log | `47e8781eefa7ad95aada933b69912de32ce053b8e48a71421cff556fa2047fcc` |
| D succ2-bodies-successor.log | `d52e8271e851c78f7bacf740b31eaeed56a705e9a13463e0114d256293e1c9f9` |
| D succ2-default.log | `0aae59b2ae06a8443b2667491c3e9aa4cf440f6bf96da456d4c4e1136051ab30` |
| D succ2-native_nuap_successor_progress.log | `610293b1a4586ee46d0d9779d3ac3155e3fa71eb3081be1375fe1ccdf4618bd7` |
| D succ2-proposal_time.log | `da90eea4c1f64024dc30269bb346d6eca73972eec950808e745153e830d01370` |
| D succ5-bodies-successor.log | `019504baeb2c89303efd8845e1153fb39f4ec54e764888ee5cf420c8f1b32a40` |
| D succ5-default.log | `4d755c79bb8d0fc18d951b054cd56cd97e9d4fcc9a5d79187f1af7972bd136c1` |
| D succ5-native_nuap_successor_progress.log | `e8c14ea295f4818462fc2c05e79bb6c19ff7e4c122f30f96a0b7053bde57b9ac` |
| D succ5-proposal_time.log | `8d2d570bb1c3153a9bb351ecc1504329671048d69cd3b3b79321e6377d4824ee` |
| solo/carry-succ5-account.json.gz | `901ae74d29b31f65a4899d8d7ec2c6cc4c477f2ab89cd57a375e714966309412` |
| solo/carry-succ5-events.json.gz | `7348eeeeaf59d5701b68b1abe0259a7b061c9eb5f17f8b248f8821762cc73b67` |
| solo/carry-succ5-hints.json | `43b14b2f650c06d69a03d6076ac52790e6192a66ae6c138a4eb676a8d0079269` |
| solo/carry-succ5.json | `4e2ae3fb6b18078d1f6abf691813d78f63d38498543ed75416c7fd9b14dc229f` |
| solo/paired-base-account.json.gz | `e33df17921393d5b01a273a612b25533230033a14df52b3f023c5fe724b4cd19` |
| solo/paired-base.json | `32e303b40206f51025143ecb2c9e5080887692f888f0261a56cb0a5b9fb749c4` |
| solo/paired-succ2-account.json.gz | `1a7f52229fdf4ec91df4a7a73d8303f127372a76e0b94ecda81860c6bf1e6b18` |
| solo/paired-succ2-events.json.gz | `de6f56f7a863e332a1dfdd975164d4f3696ea6f74de752c53d7764f9f9c63cc4` |
| solo/paired-succ2.json | `d9319390699eae297561133820d148a89c60aa17c27c57e30e6636740900fbfe` |
| solo/reverse-base-account.json.gz | `fe36caeae93c8947a5ad221f485b89c290b611892538e2795efa21f3906c0b02` |
| solo/reverse-base.json | `0fed33b8332c432433f7e68b1d0736de8a4d6f10c5082bdc4c804b8fdcafb015` |
| solo/reverse-succ2-account.json.gz | `332d89ebe7cb4aa9b804a6a3c68c330c03ffc424406a530785ac7cb61a108cd7` |
| solo/reverse-succ2-events.json.gz | `79cd9fd4967ddf840c3c848de79693455004f9b61180bc229f72429050813a33` |
| solo/reverse-succ2.json | `1ee3aaedfbc21b716a9eb902d3dd53a780dbcbbb2231fe001fc2346ff9f503b6` |
| paired-base node | `a0770824a691e92ffde38886cdbfb588d6210f946c2fe0c30b67d22d2c336292` |
| paired-succ2 node | `3bee8eefb203d25ec0f42d8edec8daa1dbf6c6721014683a7d3558659ddd23a2` |
| carry-succ5 node | `2a988c7b5a85210e207afdb37e3b45b9b6419eef60fdd0f6cb487d6537c42304` |
