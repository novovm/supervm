# NUAP source retention on four hosts

Reused the [pinned a88faba7 Release](NOVOVM_NUAP_ARCHIVE_20261219.md) on the four existing qualification databases at H336, domain 7875411804. No transport changes between the runs. No production changes. D restored both original ACLs after a 24.050 s read window. One submission per fresh index through C. No replay of the unresolved H306 input.

| Heights | Rows | Submit ms | Observe ms | Verify ms | Total ms | Verified TPS | Strict <45s |
|---|---:|---:|---:|---:|---:|---:|---|
|337–338|908|625|10594|625|11844|76.66|pass|
|339–347|4096|4015|24954|3312|32281|126.89|pass|

The first run split 1 / 907. The next split 1 / 32 / 1 / 371 / 376 / 755 / 908 / 908 / 744. The previous 94.578 s run used reopened processes, different block sizes and different traffic. The new 4096 ran warm. This comparison cannot assign the entire improvement to source retention. The verifier spent 878.845 ms in header query and QC out of 3200.524 ms internal time. Neither run measures sustained throughput.

All four H338 and H347 snapshots matched the full independently verified points, including H347 state root `4d0aa985504c07540d34f788ab8cd6c6712c571873285165a32afe5b958e6721`. Each H347 snapshot recorded matching RPC height and zero business and native delivery queues. Independent sampling cannot establish simultaneous or permanent emptiness. B was still catching up after the client passed.

| Host | H336 startup projection s | 4096 V7 rows/s | Candidate rows/s | Capture ms | Candidate ms | Inter-ACK rows/s |
|---|---:|---:|---:|---:|---:|---:|
|A|19.711|28028.84|1608.22|1505.5|2546.9|145.58|
|B|57.601|8612.88|338.39|6682.2|12104.5|68.90|
|C|39.031|28955.20|706.06|3420.2|5801.2|145.56|
|D|22.907|34552.95|1374.12|1375.6|2980.8|145.58|

Same final-candidate and first-to-last durable ACK definitions as the earlier report. Capture spans plan-ready to capture-done. B took 59.435 s between the first and last ACK of the second stage. It missed 45 s even on this narrower interval. Its first projection at H336 took slightly less time than at H325. These observations do not establish scaling or separate storage, CPU and queue time.

## Recovery and delivery

Terminal body and reference bytes toward B, including the native envelope. No IP/UDP overhead or transaction gossip included.

| Heights | Initial | Repair | Probe | Total |
|---|---:|---:|---:|---:|
|337–338|7714618|37214202|4524|44933344|
|339–347|42514706|193488180|159107|236161993|

B issued 1 then 10 new body requests, down from 223 in the older 4096 run. H345 was served by A alone (33,030,483 bytes). At H346 A and D still sent the same 5,009,759 byte object, prefix `5497ac4feb`, costing 109,284,779 bytes. B received D at 199.601 s, submitted at 199.645 s and received A at 201.230 s. At H346 B had already voted twice before either completion. A progress stall or a round transition can still release the owner. The retained logs cannot identify which triggered the second pull. H347 had one large A reply. Keeping one source does not solve same-source repair.

During the two stages B authenticated 43,719 body repair frames. 40,247 filled gaps, 3,357 duplicated fragments and 115 hit history. On NVINPUT1 only 4,265 of 33,891 repair frames filled gaps, 26,873 duplicated fragments and 2,753 hit history. No new protocol or retry timer was used. One-second Linux socket samples on the qualification port showed a 212,992 byte receive limit and cumulative drops of 0 before the first batch, 453 between batches and 913 after the second. This confirms local socket drops but does not isolate individual frames or explain all upstream loss.

The older H326–336 per-command join found B's 518 checks came from C (284), A (150) and D (84). Another 341 IDs reached the admission trace after the receipt was final. 3,237 IDs lacked an admission trace. A and D each checked all 4096 from C. Missing trace entries do not mean failed signatures.

## Final reconciliation

Both independent proofs matched the four snapshots. The final processes all exited at H347 with no pending business or execution errors. The terminal live delivery counters were 3/6/0/2 on A/B/C/D after the earlier empty samples. Each CSV ended with zero dropped rows. Rehashing signed bytes and command IDs, joining to the certified order, and checking the original C ingress found 5,004 distinct IDs, one position and one check each. No missing or repeated effect and no H306 overlap.

| Stage | Independent proof SHA256 | Joined CSV SHA256 |
|---|---|---|
| 908 | dfa243cf0422c9470e09e4a4aa3d5541d1843d2d028820d125c7dba2dac50216 | 54c7dcfa26c0af6d9cda6db1c07e06393277fb0e8d3169f7da240d393c541445 |
| 4096 | 31156f817188568a5e067ba5c8a36bee18222c8e554b41304f0113bc6ada28d0 | 2125f1de72884e43d314d554edac8f808df26209af2b64151320329f16b8a910 |

A and D each checked all inputs from C. B checked 303 then 99 from C alone. B saw 71 then 245 additional IDs only after finalization. 534 then 3752 IDs had no B admission event. B checks before first body submission were 1/1 and 231/907, then 0/1, 1/32, 1/1, 97/371, 0/376, 0/755, 0/908, 0/908 and 0/744. B recorded no reference rebuild. C rebuilt both full 908 blocks. C's verifier-only rate was 1236.71 rows/s in stage two.

The B H338 to H347 snapshot delta includes 956 ms in capture calls and 5335 ms in node I/O across the process. Background report encoding consumed 17276 ms over 430 calls. These overlapping counters include other work and idle observations. They cannot be added or assigned exclusively to candidate latency. Cold recovery still walks each certified historical record in consensus/chain.rs. No multi-identity inference, sustained rate or per-fragment loss cause is established.

## Follow-up request and command audit

Both sets below contain 4096 different commands. Each join uses the actual ordered, independently verified commands for its run. Each node's Peer index was mapped through that node's validator configuration. A and D checked all 4096 directly from C in both runs.

| B observations | H326–336 | H339–347 |
|---|---:|---:|
| Checked from C | 284 | 99 |
| Checked from A | 150 | 0 |
| Checked from D | 84 | 0 |
| Seen only after publication | 341 | 245 |
| No admission trace | 3237 | 3752 |
| NVINPUT1 new fragment bytes | 9714565 | 3309956 |
| NVINPUT1 duplicate bytes | 32222847 | 18307987 |
| NVINPUT1 sent ACK frames | 17436 | 8352 |

The second column of measurements uses the H347 minus H338 counters to exclude the preceding 908. Both input streams showed zero fragment rejection and zero fragment backpressure. No individual packet RTT or correspondence between a missing command and an unassembled fragment can be recovered from these counters. The observed gap begins before a full set of commands reaches admission. The 419 fewer checks comprise 185 fewer direct checks plus 234 fewer checks from other peers. In the prior run those 234 were checked at local H334 and went into H336.

Re-encoding RequestBody from the certified H346 candidate body ID, the qualification chain ID, genesis and protocol yielded the exact native fragment ID
`4d5f68879670efb277a660b72d2d9eb6ab1a49fbf60c4065ffaf6892f78a191b`.
The three matches on B's monotonic clock were as follows.

| Destination | Admitted ms | Delivered ms | Difference ms |
|---|---:|---:|---:|
| A | 186722.927 | 186737.077 | 14.150 |
| D | 186961.726 | 187198.552 | 236.826 |
| A | 187212.820 | 187365.237 | 152.417 |

The second A admission was only 14.269 ms after D delivery. All three precede B's first durable H346 vote at 191719 ms. The rotation check required visible advancing reply fragments. It did not consume the request's own transport confirmation. This explains how a second source was enlisted before the first vote without waiting for a round change. Delivery time includes scheduling and is not a network RTT.

Revision 50a366d2 uses the existing probe cursor on a known gap after a failed retry, leaving the first repair, positive progress, periodic full repair, configured feedback timer and TTL in place. Revision aa1fe042 consumes a matching peer and request completion once on the existing rotation tick. A repeated confirmation cannot retain the source indefinitely. Neither change establishes receipt of a valid body. These changes postdate the measured run.
