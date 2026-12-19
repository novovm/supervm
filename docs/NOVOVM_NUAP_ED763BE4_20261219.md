# H360 recovery and NUAP qualification, 2026-12-19

## Starting point and isolation

Baseline ed763be45c887ef59909b13b6972fceb164efaaa. Existing identity-only domain 7875411804, H360 root 6fd855f1e6267c411685178fc3a0cd216a68e1ffe3de59c2179dd89fcc0caf5c. Qualification only. No system-wide setting, production change, consensus timer change, AOEM kernel edit or replay of the H306 or previous H361 batch. The generator uses deterministic labels by purpose, start height and sequence. Reserve the existing smoke label for the new 908 to avoid colliding with the previous H361 load label, with the same transaction format and verification.

B's pinned SSH path was reachable again. Previous launcher PID 227312 was absent, UDP 43171 free, all three earlier opens logged a journal timeout without signer activation. Original H360 snapshot SHA-256 f249e190075ae5b65547035f1a685c6432b6dfe24f219752bfa03b1991356d19. SSH was active since Nov 28, restart counter 0. During the prior incident, 11:00–11:20 CST ten-minute samples had 52–61% idle and 0.34–1.40% I/O wait. No kernel OOM or hung-task entries seen. These aggregates do not establish a cause of the previous SSH failure.

Separate loopback socket option readbacks for requests of 4, 16 and 64 MiB were 425984 bytes each on B (rmem_max 212992). C read back 4194304, 16777216 and 67108864 bytes. This measures socket options only. It does not provide three distinct B load tests.

## Incremental recovery assessment at this revision

- The AOEM synchronous batch in native_pipeline/persistence/store.rs gives durable candidate and state material. Store::recover still checks the domain and both roots. A WAL replay alone cannot authorize a signer.
- In consensus/chain.rs, ChainRecovery::new requires H0 with the configured first-height context. A nonempty head starts Block(None). Each height requires the exact parent, archived proposal and precommit certificate, candidate digest and roots, business activation and timestamp. Final head reread and missing successor protect against partial rollback. The read handoff changes scheduling only. It is still a linear walk.
- round_bft/journal/opening.rs reconciles local signing state with the recovered chain, rechecks immutable replay references, latest outbox, schedule and head. service/rpc/startup_projection.rs builds bounded indexes during that walk. Reusing only the tip would also lose historical query coverage.
- Normal restart could reuse an independently trusted, rollback-protected prefix only if its complete point, validator context, time, business schedule and required projection coverage were bound and rechecked. A local clean-exit flag or mutable head is insufficient. No such alternative anchor is accepted by this path. Retain full recovery today. After a crash reconcile WAL and signer journal before voting. A new node needs independently authenticated history and missing bodies. Full audit must continue to verify from genesis. No checkpoint protocol introduced.

## Cold launch, existing H360

ed763be4 Release. Linux manifest SHA256 97349c7cb568f0dd6f04ddc6c85425ab09cad44eba25fde4d71cfc569066ac5d and Windows 2d9c91dc56867a52f385787c66585ad66bd6821062d9ea30b494e5f057e1b0c4. Shared preflight cb52c3ab8006ff256493e15ec8f23b270b6582024aaa51b99b830373204f58a9. A first B staging attempt failed the plan pin check before launch. The matching pin and all files were checked on retry.

Both B and C returned resident journal opening timeout, no signer activated. A/D held offline. No submission. C RocksDB recovery_started to recovery_finished was 4,227 us with OK status. B recovery_finished was OK. That event times WAL recovery, not subsequent journal authentication. C reported 32 MiB block cache, SST files totaling 1,002,402,163 B. B DB occupied 875 MiB. At ~58 seconds C process ReadTransferCount reached 52,107,802,678 B (271,794 operations). B final proc sample rchar 50,576,291,724 B, syscr 195,978, read_bytes 625,004,544 B and 47.63 CPU seconds. Process counters include other reads and cache hits and do not count distinct state bytes.

In persistence/packet.rs load_records reads the document, checks absence of a tail and loads and authenticates each referenced node by hash. A forward height walk need not be sequential in the SST files. A small block cache can service a lot of repeat reads through OS cache, still requiring copies and decompression. The counters alone cannot allocate the bytes to exact call sites.

15a8c135403444d263e646108a52ecd609b69270 reuses the existing storage open field on existing resident nodes with iroh-transport. Request 939524096 bytes for this run, capped at half of observed available memory with default floor. No change without explicit local allowance. No new cache or skipped checks. The OS observation is host level, so the operator allowance must also respect any tighter container limits. Main between these revisions also changed dependency pins and transport feature guards. This sequential reopen has warm OS pages, not a controlled single-variable benchmark.

## Physical qualification, 15a8c135

Manifest SHA256 Linux d1d91054ac13c5a88cdbe7327dcf05b28827e71634dd9dae2257cb3472933a38, Windows 55702107b6171698e643b62780218bf88c618da93055c287f42b8c75987bcf85, combined preflight f3df689cdafb03bc55120e82040c9b3d1115e0e06c68e5982250034189172ff5. All four preflighted the same commit with iroh-transport, consensus-qualification, novovm-exec/k13-uca32. D confirmed both temporary qualification ACLs restored at initial progress. Existing libraries retained. No production service changes.

B applied 821,702,656 bytes. C applied 939,524,096 bytes. B sampled rchar 840,175,475 B with 8,483 calls and 817,025,024 storage bytes just after opening. C ReadTransferCount 846,551,513 B, 8,505 operations. Both completed while using under 2% of the read volume already observed in the timeouts. B physical bytes actually increased. B first post-908 snapshot had 363 io_recover calls totaling 40.156 s vs 732 metadata reads totaling 0.268 s. The former includes candidate loading and validation in persistence/io.rs. The latter aggregates history and outbox reads. These include activity after initialization and cannot separate cold-only certificate checks, signer activation or database open times. First H360 projection visible A/B/C/D in 9.564 / 44.790 / 21.472 / 11.798 seconds respectively. All four had three authenticated validator peers before submission. These are cold process reopens, not power cycles.

One client submission per stage. Same-clock C observations require matching full independently verified point and matching index. Times for A/B/C/D start before the stage process, so include setup and polling. Client times use the existing stage clock.

| rows | heights | delivery / observe / verify (s) | client total (s) | independent TPS | A / B / C / D indexed (s) | both <45 |
|---|---|---|---|---|---|---|
|908|361–362|0.797 / 10.047 / 0.516|11.360|79.93|11.968 / 18.578 / 12.125 / 12.047|yes|
|4096|363–371|2.359 / 18.938 / 2.094|23.391|175.11|26.859 / 56.359 / 26.828 / 26.797|no|

No larger load. Block sizes 1,907 then 1,56,1,425,519,676,908,908,602. B indexed H365 at 7.359 s, H366–371 at 12.609, 19.250, 28.250, 41.484, 51.312 and 56.359 s. On B local timestamps H368 durable to H369 body submission took ~11.64 s, then registration ~1.52 s. H369 durable to H370 submission took ~8.47 s, registration ~1.25 s. These intervals include recovery and scheduling. They do not isolate network latency.

## Transport

B per-socket one-second ss samples showed rb425984. The receive queue reached 427008 during opening. Drops already reached 352 before submission, remained at 352 through the first stage and reached 430 during the second (+78, sampled across H370 durable publication and projection). That late increase cannot account for H366–369 lag. Recorded maximum native I/O gap through the second snapshot was 62.590 ms. No packet-to-event causal attribution.

B snapshot deltas, authenticated repair-kind frames including probes. First snapshot SHA256 c3eecd1bfcddbbc0f72f774e355babad0644edb9e218996854368211cfa98e07, second 73a208360e7898e9392b8d58183d35ec9f4664d38180c945df87fe3466ffa85f.

| rows | stream | initial received bytes | repair-kind received bytes | new / duplicate / history | ACK packets sent |
|---|---|---|---|---|---|
|908|NVINPUT1|3317154|8271468|1321 / 5123 / 755|3553|
|4096|NVINPUT1|1417345|15143011|2021 / 9644 / 1323|7080|
|908|NVBODY01|917489|7132436|5775 / 282 / 3|1737|
|4096|NVBODY01|3188446|33647604|26892 / 1547 / 170|8524|

4096 input duplicates plus history 10967/12988 (84.44%) vs 14245/16235 (87.74%) previously. Strict duplicates 9644/12988. Body repair had 26892 new fragments. Do not suppress all repairs. Initial received counters exclude packets lost before authentication. Aggregate ACKs cannot reconstruct individual missing ranges or split early and late repairs. B delivery ring had evicted 4142 events at second snapshot. The ordered hint path cannot eliminate missing originals. On same-parent round advance service/rpc.rs reopens the leader's repair bit on retained nonqueued application rows. Reservation does not certify custody. At fragment level object_sender.rs resets attempts on any reduction in total missing count, even if a leading gap persists. Both mechanisms warrant per-object correlation before changing retransmission.

## Admission reconciliation

All four traces ended with dropped=0. Recomputed command IDs from the original signed files, checked raw SHA256 against recovered execution positions and independent ordered proof, unique across both sets, no overlap with 908 old pending commands. Each of 5004 ingress IDs checked once on C. No missing or duplicated execution positions. A and D each recorded checks for all 5004. On B all checks came via the configured C peer. Classify by B's first body submission at the ID's actual height. No admission row does not mean lost business.

| rows | checked before | checked later | finalized hint only | absent |
|---|---|---|---|---|
|908|433 (47.69%)|0|142|333|
|4096|321 (7.84%)|72|55|3648|

B early counts H363–371 were 0,1,1,91,0,149,8,71,0. Both full blocks missed most inputs. B received six references and recorded zero exact reuses across both stages, 11 body requests. Other exact reuses A/C/D 7/8/8. Only H369 finalized at R1, all others R0. For 4096, terminal body attempts to B summed 34,836,222 initial, 120,032,716 repair and 405,932 probe bytes. Each large object had one recorded terminal sender. Both 908-row objects came from A, 74,840,378 bytes together. This excludes pending sends and is not an IP packet capture. B's receive counters cover different stages and cannot be subtracted as a measured packet loss rate. No fragment backpressure recorded on either stream.

| 4096 rates, rows/s | V7 run only | body submitted through registered | first submission to last durable local decision | durable interval excluding first block |
|---|---|---|---|---|
|B|6963.96|569.52|82.07|82.32|
|C|27256.26|1605.94|198.38|199.86|

First two rates use summed durations of matching successful candidates. Third begins at first body submission on that node. None are client throughput. No 10k TPS acceptance.

All 12 indexed points H360–371 seen on each host, all 11 new points match independent verification. H371 block d95c8a56697aecdab77c57fe6d12fe38d71d8623bf1fc9f6830d95d66a5bd2c8, state 01393ddb0fc4aae46d8460410d4da6ed1ccf7b7ddb6b0ff8b9cdb50472397f67. All observed H371 simultaneous business/native zero locally. Final snapshots had zero business pending, no execution or projection failure, but native pending 4/4/0/6 and expired sends 0/0/0/1. Continuous transport drain not established. Native rejections 0/3/165/0 remain unattributed.

## Local evidence SHA256

Retained under D:/Temp/abcd-15a8c135-live on C. No signed payloads, keys, runtime configs or databases published.

- H361/verified-commands.csv 52e58f884e17c89a927fc17f82cf9914a0b7d6e826b658cbf82541dd9775e67b
- H363/verified-commands.csv 848595679d718349fb9eec7f820d4496f9ca124e174b8ed6489dd1f8784be430
- B-admission-join.csv d580aa89e73bbfaffeac392451ad32fd180e84b807eb6e41c790d974f14ad35d
- rx9.log 753d97940d1a777e88a4a2ca5099c37adea451546cd1723564ebe052e7d54749
- H361/unordered.json 5212097d93fdc4ec51e7a6d3298ee19f8b149202f8471c6769015f60956774e6
- H363/unordered.json 72ac3fbe313f1e75349d4935b4c6d19f89da1848db240db6fb4329bb133b2b65
