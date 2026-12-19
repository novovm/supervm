# NUAP archive and cold recovery, four-host qualification

## Rechecked baseline

The prior `198e59a7` run ended on H318 in the existing identity-only qualification domain. The H313 recovery object was 2,847,095 bytes, fragment prefix `eab001a577`. The per-object UDP counters include the native envelope and exclude IP and UDP headers. They are terminal send attempts, not logical block sizes.

| Toward B | Initial bytes | Repair bytes | Probe bytes | Terminal state |
|---|---:|---:|---:|---|
| A | 4,363,667 | 40,212,249 | 0 | Delivered |
| C | 4,363,667 | 158,177,030 | 30,624 | Expired |
| D | 4,363,667 | 32,211,047 | 528 | Delivered |
| Total | 13,091,001 | 230,600,326 | 31,152 | 243,722,479 bytes |

A receiver periodically asks every peer for the decision at its exact next parent. Each peer can answer from its checked archive. The old server automatically continued from decision delivery to a full body for a non-precommitter. C logged `archive_body_ready_after_decision_done` for this object. Earlier A and D trigger events rolled out of their bounded traces. Their terminal sends are visible but the trigger of each cannot be recovered. Work already admitted drains under its original deadline even if retired. This explains zero final purpose flags and why a retired transfer can still use bandwidth. A and D copies reached B after publication.

In `5ae61c0f`, only checked grant blocks in the existing homogeneous NUAP reference mode use pull-only archive repair. A decision ACK conveys no claim of possession. A verified offer without a local candidate or retained body still drives the normal exact body request and rotating source fallback. Explicit archive demand stays with that peer's checked body under queue pressure. Unrelated hints, repeated decision ACKs and peer cache sharing cannot take its credit. Full recovery bytes, ongoing reassembly, independent execution, publication and validation rules are retained.

### B at H318 R1

Of 3,468.569 ms from body submission to candidate registration, 1,425.239 ms preceded the grant projection marker, 1,403.290 ms elapsed before V7 began, 97.680 ms were in the V7 run interval, 11.444 ms preceded tree work, 75.344 ms covered the tree and 455.508 ms elapsed before execution completion. Registration took 0.063 ms. Times are process-local and rounded. The remaining time cannot be labeled disk or lock wait. The new markers split planning, capture and packet preparation.

The 908 checked inputs have one identity and 908 selectors. The old execution projection requested 33 identity keys plus 2 authorization keys per effect. Sharing only successful identity reads under the same immutable input, parent, rules and full identity prefix reduces the expected 31,780 logical key requests to 1,849 for this input. Each effect still checks its own grant. These are logical requests, not physical disk reads. Program capacity is reserved lazily against the admitted plan and existing wire limits only on AOEM versions supporting variable rows. On older libraries exact row counts are retained. B runs software Vulkan. The frozen V7 path does not expose an equivalent dedicated CPU implementation for a backend comparison.

### C at H318

At durable publication, the RPC cursor had reached H232. H317 appeared 17,582.073 ms later, H318 another 82.615 ms later. Reopening used to validate the archive and then read the same prefix again for RPC. The new startup handoff reuses the bounded registration and grant projection only after continuous parent checks, complete recovery and exact head equality. The original reader handles the suffix beginning at the first unsupported block or authorized order-export height.

### Unresolved public submission

The old H306 attempt (input index SHA-256 `e0ea3b3521e5ad734f02a0ea514dae522b6607111fb72e0b493598befb0e8196`) remains unresolved. It was not sent again. The 5,009,605-byte request needs 6,523 fragments. Across the B application stream, 236 initial and 1,904 repair fragments were newly accepted, with 30,073 duplicates and no new fragment rejections or receiver backpressure. Even attributing all fresh fragments to this request leaves fewer than a third. The client expired at 30.000005 s. No signature batch or pending row appeared. The configured 10 ms feedback wait permits repeated repairs. These stream totals cannot reconstruct object-specific ACK progress at the sender, the location of packet loss, or a permanent business rejection.

## Same-source Release at 5ae61c0f

Qualification only, chain 7875411804. A built Linux for B and D built Windows for A/C/D. Source `5ae61c0f667a13c9e5ce0370fa2da3476662a79c`, locked offline Release, `iroh-transport,consensus-qualification,novovm-exec/k13-uca32`, frozen libraries. The native client submitted to C, with networked validators and a separate online verifier. This does not retest public submission directly to B. No live network changes, key changes or resubmission of old commands.

| Artifact | SHA-256 |
|---|---|
| Windows node | `3ea86ee1dca84530394473252197002fe640a29ed258c2ec86b09109e2c50730` |
| Linux node | `1a15510fb891b9029249d4d17fb1793c4ccebb6d8accc0da08e2f40eac13559e` |
| Preflight | `e67ad690661e84d75e25aa13ddc0f91a300c2574dd24ce1ccec05c88a9e57442` |

| Fresh rows | Heights | Submit ms | Observe ms | Online verify ms | Total ms | Verified rows/s | Strict <45 s |
|---:|---|---:|---:|---:|---:|---:|---|
| 908 | H319–320 | 625 | 59,468 | 6,782 | 66,875 | 13.58 | fail |
| 908 | H321–325 | 328 | 15,344 | 953 | 16,625 | 54.62 | pass |
| 4,096 | H326–336 | 24,266 | 57,312 | 13,000 | 94,578 | 43.31 | fail |

The second 908 was an independent sample, with A/D reopened and B/C still resident. Its pass opened the 4,096 step with all four processes reopened. The observer kept draining after the scoring deadline. Each fresh manifest had one durable attempt. All three verified even when the gate failed. Terminal evidence on all four matched the certified point of each run, including the same H336 state root `b7152e5cfc1278d6c5e11891ab2a87fb0e0e683d6c50679a2eda1abe1380de0a`. The last snapshots had zero business pending and zero execution failures. Transport delivery counts at exit were 0/6/2/4 (A/B/C/D). Earlier A, B and C snapshots each recorded both queues empty at H336. No such sample was captured on D. Continuous control traffic means business completion does not prove persistent network drain.

For each signed input we rehashed the original bytes and command ID, looked up its unique position in the per-height SHA-256 order and checked against the online verified output. All 5,912 commands distinct, one C ingress check each, zero missing or repeated positions and no overlap with the 908 unresolved commands. Each of the four final traces for H336 ended with zero dropped rows. Raw evidence stays on the hosts.

| First height | Independent proof SHA-256 | Per-command reconciliation CSV SHA-256 |
|---|---|---|
| 319 | `a365f7325fb4211f143e0d5685f3aa94206885d24a5fdb0350be1bab98bd448c` | `8ae0e70886538821ea5da277a79909ae7c997ef98558f76d61669fc8c4a25dee` |
| 321 | `265536d15bbb2356d124a788b63fc2bbc019c7f18323c35a02d5d1cfcdb42cf9` | `d9bcab27a8ad52965b9cdf7ae51d5d31abe7d60ffa4a6277ee65c2f9ac37e7a7` |
| 326 | `ae0adc4258e7a91b9a49459881706dcade829efdb125156f4b36007bb48cf9b6` | `c238010d28167e3f6a46f63fe6039891546228d265dffb786ddf360299e0941b` |

### Accounting and timing

The table uses each node's local monotonic clock. The first two rates divide final rows by summed V7 run intervals and body-submission-to-registration intervals of **only** the candidates bound to the final durable block. They exclude other candidates, gaps, proofs and network costs. The third rate divides all rows after the first block by the interval from the first durable ACK to the last on that node. It includes catch-up on B. Only client timing above is a complete end-to-end measurement.

| Rows | Observer | V7 rows/s | Candidate rows/s | Inter-ACK rows/s |
|---:|---|---:|---:|---:|
| 908 second | B | 4,228.78 | 227.51 | 35.83 |
| 908 second | C | 10,905.95 | 490.45 | 61.76 |
| 4,096 | B | 9,745.67 | 344.25 | 48.56 |
| 4,096 | C | 2,556.44 | 260.34 | 53.49 |

The two 908 distributions were 168/740 at R2/R1 and 1/84/90/179/554 at R0/R0/R0/R0/R1. H319 included a cold D one-row candidate exceeding 6 s and a C-to-B 908-row reference that expired after 45,364 initial, 92,985,354 repair and 119,944 probe bytes. This is a different transfer from the archive body.

B opened V7 once for H319 and reused it through H325 with changes in active rows. In the second sample, 2,330.605 ms of 3,991.060 ms of candidate preparation and registration lay between plan-ready and capture-done. H325 alone used 1,476.519 ms there. The interval from H324 durable ACK to H325 submission was 16,869.763 ms on B. B's checked commands before submission covered 1/1, 72/84, 8/90, 54/179 and 0/554. An independent client can verify the finality certificate before the last replica catches up.

In the 4,096 run B opened once at H326 (about 2,278 ms from open to run) and reused 11 times. The extra candidate was for H329. A, C and D each opened once and reused 12 times. These are per-process markers. The general backend field remains `aoem_semantic_v2_cpu_callbacks`. V7 wall intervals are not hardware GPU kernel times. C's Intel run intervals ranged from 14.053 to 284.505 ms on the final candidates, B's software Vulkan from 24.009 to 46.366 ms. Other compilation on C overlapped qualification. No controlled hardware acceleration claim follows.

| B height | Rows | Final round | Checked before body submission | V7 ms | Submitted to registered ms | C publication to visible ms |
|---:|---:|---:|---:|---:|---:|---:|
| 326 | 1 | 0 | 0 | 45.523 | 2,386.415 | 22.791 |
| 327 | 141 | 0 | 34 | 38.994 | 444.481 | 56.563 |
| 328 | 57 | 0 | 18 | 24.009 | 181.142 | 49.844 |
| 329 | 666 | 1 | 213 | 35.932 | 1,738.940 | 220.931 |
| 330 | 179 | 0 | 0 | 38.986 | 448.087 | 71.267 |
| 331 | 52 | 0 | 0 | 34.036 | 188.230 | 36.869 |
| 332 | 42 | 0 | 0 | 32.112 | 156.416 | 18.514 |
| 333 | 908 | 1 | 0 | 37.297 | 2,110.943 | 142.002 |
| 334 | 908 | 0 | 0 | 45.070 | 1,657.027 | 114.443 |
| 335 | 908 | 0 | 0 | 41.963 | 1,551.403 | 294.229 |
| 336 | 234 | 2 | 234 | 46.366 | 1,035.257 | 105.521 |

For H333–335 the time from the previous B ACK to body submission was 17,239.735, 16,621.234 and 13,558.751 ms. On B, 518 distinct gossip inputs were checked across this run. A/C/D each recorded 4,096. B's 4,380 strict checks count work across ingress and execution, not distinct effects. In the retained H336 trace the next-height hint arrived at 164,693.445 ms, H335 published at 172,962.800, the same hint was selected at 172,967.973, rebuilt at 172,989.682 and submitted at 173,000.949. All 234 rows were checked by that point. Full-sized 908 next-height promotion was not established.

On C the fourth client batch started at 2.121087 s and reached transport delivery at 23.730726 s, versus completion of the third at 2.686022 s. Reported client credit wait was zero. This identifies a long in-flight tail but does not isolate packet loss or CPU scheduling. Independent header query and QC work took 3.254 s of 12.887 s inside the verifier. Some B and C startup attempts aborted on the 60 s journal-open guard before signer activation. New process logs were used for each restart. On successful opens at H325, the first projection was visible at A 19.050 s, B 59.358 s, C 38.980 s and D 15.897 s. Startup itself remains costly. D restored the original two ACLs after the first progress report, including cleanup on a failed timed startup.

### Two sources can still answer one pull

The first change removed automatic post-decision sends in the scoped mode. It did not suppress repeated explicit requests. B issued 50 body requests through H325 and 223 in the H326–336 process. Before H324 and H325, two sets of identical control fragments were delivered 11 and 36 times roughly 250 ms apart. The logs do not decode each control object. Both A and D sent B matching complete reply fragments for H324 and H325. In H333–335 alone the same three recovery objects went from both A and D to B, totaling 345,080,743 wire bytes. Purpose labels can vanish during retirement and do not prove first cause.

| Toward B | Reply fragment prefix | Full copies | Initial + repair + probe bytes |
|---|---|---:|---:|
| H333 | `9421a763b6` | 2 | 97,036,582 |
| H334 | `a476e9120b` | 2 | 140,971,973 |
| H335 | `2d076eef40` | 2 | 107,072,188 |
| All three | A and D | 6 | 345,080,743 |

The six transfers break down into 46,068,450 initial bytes, 298,999,189 repair bytes and 13,104 probe bytes. Preventing the second source from starting cannot by itself remove all of the repairs on the original path.

Each of the six had 6,524 initial datagrams. Repair counts at A were 33,160 / 55,607 / 38,655 and at D 36,233 / 51,120 / 39,268. The native sender preserves the write cursor on identical feedback. After the prior pass, an idle cursor can reuse the last missing ranges on the existing 10 ms feedback timer. The separate early gap retry can also fire before initial transmission finishes. Neither timer proves loss. The retained event ring lacks per-fragment ACK timing for these six objects.

### Sender and receiver cross-check

The B route on all three senders was public UDP 43171. Across H326–336 the complete terminal-attempt counters for B include 218,695,838 bytes from A, 5,061,605 from C and 215,537,761 from D (439,295,204 total). These include references. On B the entire process recorded 126,397,732 bytes at immediate UDP receive, including all streams. Its authenticated NVBODY01 stream counted 4,125 data and 54,340 repair frames. Of those repairs, 49,831 delivered new fragments, 4,379 were duplicates and 130 hit history. No body fragment backpressure or rejection was recorded. NVINPUT1 separately counted 27,491 duplicate repair fragments and just 7,220 accepted repairs.

The surrounding B host sysstat eth0 samples on 2026-12-19 from 00:10:00 to 00:30:01 UTC were 316.80 KiB/s over about 600 s and 207.57 KiB/s over about 601 s. This gives roughly 322.39 MB total inbound across the host, including other activity. Reported interface rxdrop/s and rxerr/s were 0.00 in both intervals. UDP socket history was unavailable. The system-wide receive-buffer error total is cumulative and cannot be attributed to qualification. These counters have different scopes and clocks. The difference is not an object loss percentage. It warrants checking upstream delivery and burst pacing as well as receiver scheduling. Disabling all repairs would remove most of the actual newly accepted body fragments on B.

The original periodic decision query drove unconditional rotation of unresolved ordinary pulls. The follow-up change samples the existing peer and body lane reassembler on this tick. A matching raw recovery prefix for the current chain, parent and height can defer rotation only on unambiguous demand and advancing progress on one object. Fragment duplicates do not increase progress. Session loss, no progress, expiry or a different object restore fallback. The prefix is a scheduling hint. Only completed bytes, the original body checks, deterministic execution and certified publication can establish correctness. This follow-up is **not** included in the 5ae61c0f numbers.

## Verification boundaries

The four-host run used only the first commit. On the same source with test change `c5071171`, the Linux Release three-height lifecycle test passed in 30.54 s, checking the four reopened indexes before the first live poll and matching every grant receipt with independently read archives. The legacy publication test failed because direct NOV genesis is retired.

The `a88faba7` source-rotation patch was also tested on that snapshot. The two native progress tests, two body pull tests and three recovery namespace tests passed. An additional run of 26 native archive tests and the three-height test passed. The broader ordinary filter recorded 20 passed, 35 ignored and 2 failures under retired NOV ledger and transfer-codec checks. No direct NOV route was restored.

## Follow-up Release preparation

Both hosts built source `a88faba720b0cf269da7a78b75cfc419b9e94c51`. C verified all six Windows and five Linux artifacts against the builders' manifests. B verified the Linux files in the new qualification directory. D checked the Windows files and the H336 exit record, leaving the two original ACLs untouched. The Windows set for A was staged for pickup. During preparation the original A control host disconnected. Binary preflight alone establishes no runtime result.

| Artifact | SHA-256 |
|---|---|
| Linux SHA256SUMS | `159c40d84795e08b32146f0b1ec90ab1f9817a4cdbedd40608b5875691afd4c1` |
| Windows SHA256SUMS | `c67d07f47fda1b7689754be1e2a5ceb0ef5a7550dcbf24f4e5a71f2028cdea5a` |
| Linux node | `1dc8c2abd853f8b013cf15861ac51a50ad3de36fab0d984baf96b6d882f5a922` |
| Windows node | `535728556184fd7d961cc703b1ec5a3c56950227a0e062a16ba602566485ab22` |
| Preflight | `abbe90bbdc2bd1a2725a3ac19cea82131154e134545433d1dd4992cb7b20ce0a` |
