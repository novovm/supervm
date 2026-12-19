# NUAP propagation and ACK evidence at H371

Scope is the isolated chain 7875411804. The measurements below rejoin the [15a8c135 run](NOVOVM_NUAP_ED763BE4_20261219.md). The candidate is `f7582f9f0c4bad87c3ef2f016381984415cf9700`. Keep independent finality and indexed synchronization on every validator strictly below 45,000 ms, timed separately from the same first submission. No historical pending input may be retried.

## Where work accumulates

Use B's monotonic events only. H363 durable to H371 durable was 49.746 s. For H364 through H371, 42.614 s (85.66%) elapsed between the previous durable event and the next first body submission. The remaining 7.132 s ran from submission through durability. The first interval includes waiting for decisions, transport, admission and local scheduling. It cannot be attributed exclusively to network loss. The previous run's client already independently verified all 4,096 rows in 23.391 s (175.11 TPS), while the last indexed host was observed after 56.359 s. The latter failed.

| Height | Prior durable to first body submitted | Submitted to registered | Submitted to durable | Early / late / no B admission event |
|---|---:|---:|---:|---:|
| 369 | 11.639 s | 1.515 s | 1.519 s | 8 / 71 / 829 |
| 370 | 8.472 s | 1.249 s | 1.256 s | 71 / 0 / 837 |

The local join covers 5,004 unique signed inputs from H361–371. Check the original byte hash and domain-separated command ID, consume the ordered raw hashes exactly once, then compare each node's first checked timestamp with its own first body submission at that height. Expired delivery hints and pending copies do not qualify as admission. On the 4,096 row group A/C/D each had 4,096 early, B had 321 early, 72 late, 55 finalized hints and 3,648 absent. No admission event does not imply permanent loss. The verified order includes every ID.

H369's eight early rows had input offsets 1856–1863. Offsets 1678–1748 were checked 209.357–209.687 ms too late. H370's 71 early rows had offsets 2574–2579 and 2592–2656. All came through B's C-facing slot. At H369 R1 A recorded pending copies of the same 2,418 IDs from both C and D, including both full blocks. The same-parent round change reopens pending grants for the new proposer. C's two NVINPUT1 slots per peer can turn over at different rates. A local reservation or a transport DONE alone cannot establish durable admission, so the fallback remains. Without a reservation-to-object join, an old duplicate cannot be tied definitively to one particular send trigger.

## Single source amplification

A recorded one delivered archive attempt to B for each distinct 5,009,759 byte body. Terminal sender counts include encoded datagrams and exclude IP and UDP headers.

| Height | Initial bytes / frames | Repair bytes / frames | Probe bytes / frames |
|---|---:|---:|---:|
| 369 | 7,678,075 / 6,524 | 33,994,449 / 28,884 | 77,848 / 69 |
| 370 | 7,678,075 / 6,524 | 25,375,951 / 21,561 | 35,980 / 34 |

Total 74,840,378 bytes. Of these 59,370,400 were repairs. That number does not measure duplicates received. Subtracting Bfirst from Bsecond on B gives the following **whole 4,096 row** counts, including probes sent as repair frames.

| Stream | Accepted initial | Newly useful repair | Duplicate repair | Completed history | Duplicate plus history share of repairs |
|---|---:|---:|---:|---:|---:|
| NVINPUT1 | 1,207 | 2,021 | 9,644 | 1,323 | 84.44% |
| NVBODY01 | 2,711 | 26,892 | 1,547 | 170 | 6.00% |

The senders recorded 29,416 initial frames for large bodies to B in this group. Even including small bodies, B authenticated just 2,711 initial frames. Socket drops grew by 78 during load. They cannot explain this difference alone. Application logs cannot distinguish loss upstream of the socket from loss before authentication. Neither the old aggregate counters nor the bounded delivery event tail preserve the per-fragment ACK history.

## Implementation

* In the original Gossip repair selector a grant flowed through the 384 KiB TransferV3 branch. Only 71 signed rows of 5,513 bytes fit (391,423 bytes, compared with 396,936 for 72). This explains the limit, but does not by itself prove which sender reservation carried the 71 commands at H370. Fresh UCA fanout already used the larger signed-input allowance. Use the same UCA budget for repairs while retaining order, recipient masks, count limits and ownership. An unavailable peer still needs a free input slot before queued grants retire.
* The old sender reset retry attempts on any drop in remaining object count, including changes beyond the already repaired leading gap. Retain the existing probe cadence on that gap. Early gap repair must not suppress the unconfirmed tail's first ordinary repair.
* Large native UDP jobs formerly advanced the initial cursor at every writable poll until the whole object was sent. Use the existing 64-fragment feedback window as starting credit. Grow on fresh confirmed progress and reduce on evidence of gaps once per outstanding flight. The original deadline permits the next original fragment to solicit feedback. Pending writes, gap repair, reliable carriers, signature checks, quotas and deadlines remain in force.
* The opt-in qualification trace binds the ordered command set to the reserved fragment ID and peer mask. With delivery profiling, a bounded companion binary records actual frame completions, receive decisions, sent ACK windows and received/stale ACKs. Match the 64-bit object prefix only after checking for ambiguity against full reservation IDs. Use the directed peer pair and generation. Session serials are process local. A missing trace, ambiguous prefix or nonzero dropped count cannot establish an exhaustive fragment history.

## Historical comparison

[The October forward-progress run](../artifacts/audit/native-tps-forward-progress-20261024/README.md) used Windows loopback, four processes, compact APFL/Ed25519 transfers and four receipt responses. The 11,898.54 TPS aggregate excluded input preparation and independent postchecks. The [later controller measurement](../artifacts/audit/native-controller-throughput-20261031/README.md) already showed roughly 2,500 TPS on the large-signature asset workload on one host. A 5,513-byte NUAP input at 10,000 per second requires 441.04 Mbit/s for a single full receiving copy before framing and repairs. The old asset successor optimization remains in the source. Its activity counters were zero on the four H371 hosts and the grant path is current-height only. The overlap path was introduced with `192d483b`. NUAP entered in `9bb1ec56` selecting the current parent (`source: None`), with leader-only selection in `d485ea89`. See [application selection](../crates/novovm-node/src/native_pipeline/service/rpc/application.rs#L500-L517). The [pure-grant fast path](../crates/novovm-node/src/native_pipeline/service/rpc.rs#L826-L837) from `e644eda5` skips the asset nonce selector and its successor offers. Removing that fast path would not add NUAP successor support. No like-for-like four-host 10,000 independent NUAP result was found.

## Matched network experiments

No admission or node was run for these experiments. Extract the 908 H369 inputs in their independently verified order, with no consensus framing. The payload is 5,005,804 bytes, SHA-256 `e83da42257c58b736a685ea309bdd1237e0cd842c14909404c2e8952aa4f749e`. This has 6,518 UDP fragments versus the archive object's 6,524. A temporary test module in an isolated source copy uses NativeObjectLink, real loopback UDP sockets and the network crate's component identity fixture. The handshake here does **not** qualify ML-DSA-65, chain execution, WAN throughput or consensus. No production key, test transaction submission, global socket setting or release binary changed for the experiment.

Single-object Linux on A, three trials per shape. A poll handles at most 32 frames here. Stride is the number of sender polls per receiver poll. Cells give median elapsed ms / median repair packets. Buffers are SO_RCVBUF readbacks.

| Readback bytes | Stride | Baseline f42e1dd4 | ACK change 15a330ec | ACK and initial pacing f7582f9f |
|---:|---:|---:|---:|---:|
|131072|1|40.196 / 0|39.912 / 0|40.619 / 0|
|131072|8|565.113 / 6255|575.160 / 6254|45.627 / 1252|
|425984|1|39.897 / 0|39.502 / 0|41.408 / 0|
|425984|8|105.983 / 5662|115.379 / 5661|54.235 / 984|

All three versions delivered 12/12. Total repairs 35,751 / 35,746 / 5,674 and separate probes 0 / 5 / 0. Gossip selection is not exercised by this link test. The ACK change alone saved no packets when probes are counted. Receiver-paced first transmissions cut repairs 84.13% in this mixture, from 2.254967 to 0.552741 seconds aggregate wall time. The balanced cases were slightly slower. Variation was substantial at stride 8 and 131072 bytes on the new version (200–1267 repairs). No duplicate fragments were accepted as new work. A separate balanced run with periodic sender delay also delivered 12/12 with zero repairs. There is no basis to transfer this percentage to B.

D Windows, same revised source and strides, actual readbacks 65536 and 212992. Single-packet delivery 12/12 in 1.216295 s total with 4752 repairs and 5 probes. Segmentation enabled on the test socket only (reported batch limit 32) delivered 12/12 in 0.931717 s with 4672 repairs and 5 probes. No repairs at stride 1. Different host, OS and buffer sizes preclude a same-machine Linux comparison.

### Simultaneous transactions and body

Using the same revised Linux link on A, transmit that 908-row opaque body alongside the first 8, 71 or 908 rows on the input stream. One trial per buffer, stride and input size. Check reconstructed bytes and full object hashes. This tests contention between lanes. It does not replay historical Gossip batch boundaries. Both lane constants end in byte 49, so classify by the actual stream tag in the trace, not the truncated console field.

* 24/24 verified, 227,052 trace events, zero trace drops. Cross-check both sides of all 4,098 feedback records received by object, session, epoch, missing mask, remaining count, size and completion. Each of the 5,731 repair writes corresponds to a missing sequence in its ACK. There were 5 additional probes. The 432 repeat repair writes to a previously repaired sequence preceded that sequence's first acceptance. No duplicate or history hit was recorded at the receiver.
* Body streams had 78,216 initial writes, 4,245 repairs and 2 probes. Of the repair-kind arrivals, 3,924 filled gaps. Input streams had 28,344 initial writes, 1,486 repairs, 3 probes and 1,375 gap fills. The balanced cases required no repairs. Repeated sends in this test are consistent with undelivered datagrams under load. A failed write-to-accept match does not identify a physical discard point.
* Recomputed the 908 command IDs and signed-byte hashes, full transport object IDs and exact 768-byte fragment spans. Across 14,844 command occurrences (including repeated use of the same source in separate trials), 1,085 intersect at least one gap fill. A frame can span two commands. Occurrences must not be counted as distinct transactions.

### Deployment and evidence

The candidate passed targeted Linux network tests (66), Windows network tests (65), and the Linux Gossip selection (6 passed, 4 ignored). The original gap and grant selection failures were reproduced on the previous implementation. One unrelated node test binding needed mutable access to the test operator key to compile. No change to the AOEM kernel, consensus timeouts or production deployment.

| File or artifact | SHA-256 |
|---|---|
|Linux five-file SHA256SUMS|fa29808fb5e17ec198a3a349d9baa019bda5b442bece3cadbc3f79ea18668fbe|
|Windows six-file SHA256SUMS|3f63f6fb1f438d1b481ce0aceae414c01c470462debb4128821421cbfd407d71|
|Shared preflight|60b5a723ef909016c9828482bc025bd1fc2aedd824755a7f25fd40f7bb585d9a|
|H361-H371-joined.csv|defedacd0db42624bd120bef8a8507ad303dac81323025adb335142ba21a1f45|
|transport-old.log|8baa6ca1c285a9b1903de3a86d7511c27543cb97b024ff33d5a3d285f41a1fb5|
|transport-mid.log|23ac56c9c0da08820f9a8de7a6e71aa644098b5612f6d837c818a0896c8d94e2|
|transport-new.log|3f180b9992be17abb9bf5a53fc3110bcc71e3965c6bcfd6c0f661b7c9a6ac259|
|transport-single.log|a6ba48bd6278f30dbd4dd46eb6f028c9b76c83ff32d2e38e088f2db0de3048f0|
|transport-segmented.log|2bc51cad8d2db5d2f43e8d0447584c85460f54a71c865735f3d0ad5ccab89125|
|transport-joint.bin|bafa02d05d7f621db35b82a0a92f158eef293b3e85bafc6afabf5469a56f61ee|
|joint-objects.csv|a00afa5b1ce1dc95973dfc541f04bcfa48829016aa940bbe00c4b1dfa1f5598c|
|H369-loopback-commands.csv|f981feef705e2b428d748ff6168129d5a45f95d099fe007a022ce2c2f31ebcd4|

Raw evidence retained on C in `D:/Temp/abcd-f7582f9f-live`. Offline artifact checks passed on A/C/D against H371. The pinned B management connection timed out before the SSH server banner from both C and A. The cloud console requires login. B's current state and socket ownership could not be confirmed. No nodes started and no new load was submitted. The new four-host 908 and 4,096 gates, all-host drain, B admission coverage and independent finality TPS remain unmeasured. The next run must check both gates on fresh 908 rows before 4,096. Production services, original databases, ACLs, firewall rules and historical pending commands were untouched.
