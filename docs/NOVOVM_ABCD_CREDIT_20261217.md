# NUAP projected credit and online order, 2026-12-17

Qualification only, chain 7875411804. Original H246 databases, signing
identities and journals. No production change or AOEM modification.

## Why the previous window stopped

Reconcile the two clocks before interpreting the C trace from 18c071a0.
The harness clock includes ~10.900 s of file sync before the single attempt.
The 30 s submission budget expired at ~41.01 s on that clock. At 40.86 s
the node had 10,158 pending, H230 and 11,264 signature checks. The first
full-pool sample followed the deadline. At H231, 1,942 finalized plus
10,503 resident rows could cover only 12,445 of the first 13,312 rows.
The 64 MiB retention bound left 5,197 bytes. H231 was still full at 74.11 s.

The serialized application admission owner holds the partially consumed
batch on pool_wait. With two client handoff slots the next two batches can
queue but batch 16 cannot complete that handoff before the cutoff. The old
sender shared one deadline across every body. The old logs cannot establish
whether any fragments of batch 16 were transmitted. Only the first 15,360
were independently proven. The 1,024 remain unknown, never retried.
The new manifest is disjoint from prior manifests including both sealed sets.

## Controls

* e644eda5, same Release features. First attempt through independent proof
  must take strictly less than 45 seconds. Resource drain duration does not
  change the gate. Keep the same 30 s interval per outstanding object and
  bound stalled submissions. Do not reset an object's clock on peer progress.
* File prefetch runs alongside native polling. Charge offered rows against
  the existing retention budget including metadata and an upper estimate
  for selector bytes. Release local credit from exact signed-row hashes in
  projected blocks. These hints confer no admission or finality authority.
  The node checks its own capacity. No object retries after acceptance.
* Only the local qualification run uses per-height hash files. Verify the
  authorized body prefix and full digest over reconstructed bytes, QC,
  signed inputs, plan and ordered receipts independently. A missing or
  incorrect reconstruction falls back to native reads for verification.
* Pure application pools skip asset nonce scans. Retain queue order once per
  projected block. Mixed pools and in-flight reads retain their original path.

## B host

Unrelated NOVONET qualification 7299669739, H17, round 362,
resident-cold22.json, PID 3829776, parent 1, session-119194.scope, stdin
/dev/null. No run duration or tick limit set. The configured native product
defaults to unlimited ticks. In ~15 s of progress snapshots, 4,281 more ticks,
10 outstanding deliveries throughout and 3 more send expirations. No pending
transactions. During a separate 12 s schedstat interval the native tick thread
used 8.50 CPU seconds. No claim that retries alone account for all CPU.
Leave this process, its uncompleted work and the read bootstrap untouched.

## H247–267, single 16,384-row attempt

Transport confirmed. All 16 objects delivered. Last offset 15,360
started at 94.326 s, confirmed at 95.765 s. Sender reported 87.553 s
waiting for projected pool credit (overlaps execution). Receipt observation
and proof ran after submission, as in the earlier stage tool.

| Timed stage | seconds |
|---|---:|
| Submit process | 96.140 |
| Further observation until drain | 95.469 |
| Independent verification process | 8.828 |
| Total | 200.437 |

**FAIL** at 45 s. Observed 81.74 independently verified NUAP/s.
No escalation to 65,536. This is not private payment TPS. H247 held 1,
H248 held 29, H249–266 each held 908, H267 held 10. Exact match of
16,384 distinct original commands and signed-byte digests, no duplicates.
One authorized body request per block, 20 reconstructions with hints.
Header fetch 1.903 s, QC verification 0.0054 s, body fetch/decode
4.268 s, input/plan/receipt 0.982 s. Substages exclude setup.

C process phase counters between pre and post (include file preparation,
overlap and observation, not additive): native_selection 0.404 s vs
77.706 s in the prior partial run, NUAP selection polling 1.757 s,
state waits 8.660 s, admission polling 6.615 s, execute_cpu 5.549 s.
On C, R0 proposers derived by validator-ID sort are B/A/D/C starting H1.
All five B slots H249/253/257/261/265 finalized at R1, together 67.94 s
between preceding and current durable decisions. A H250/254 and D H255
also changed round. H256 (C) took 34.75 s to R2.

Local evidence under abcd-e644eda5/crashL16 (SHA-256):

    index.jsonl    7261d728342ce9ccef23330bfa553e7e3baf6a30035b961b84949e02c88127d1
    ordered.csv    627ca683803a79ef176bdaab2c74f36b0cdc5bdfd1410243c2ccb9dbfd850cfc
    delivery.log   ad9b67bd8ec4da08b7113c155b1f7519e8bf9c35918559cadc364d91cdd720a2
    timing.json    91085d9fd36bee8ef01f55fa09664164701016ea899e6c3dc458ad3cc70a71a8
    unordered.json aa8ed40e62fb1acecd634b95179ee8de265408ad6b1387749dcc744ba9e80c53

## Where votes missed the window

All times below are milliseconds from that machine's previous durable
decision. No subtraction of different hosts' clocks. All four critical
event streams reported zero drops.

| Seat / height | Proposal received | Body submitted | Local nil | Candidate done |
|---|---:|---:|---:|---:|
| D 250 | 1251 | 4570 | 5046 | 5107 |
| D 254 | 1323 | 4880 | 5168 | 5467 |
| A 255 | 2163 | 7789 | 5150 | 8289 |
| A 256 | 2694 | 5108 | 5155 | 5602 |

At H256, C voted for the value at 2601 and D at 4911. A missed the
deadline, B was behind, and two votes cannot decide. H257 R0 belonged
to B, which opened selection at 1585, voted nil at 5443 and offered at
10169. Delays before body submission dominate several misses. Admission
signature completions overlap the gap on D 250 and A 255. The trace does
not separate network transfer, assembly and scheduling in that interval.

H247 to H267 durable decision spans A/B/C/D were 190.603/401.914/190.603/
190.607 s. B's 402.57 s scheduler sample showed 165.36 CPU seconds and
214.58 runnable wait seconds across sampled threads, including 126.68 s
of tick runnable wait and 41.78 s of candidate runnable wait. CPU PSI
247.477 s, IO PSI 7.391 s. Other measured users in one-core percent:
node37 55.17%, read bootstrap 49.06%, existing node 9.01%. No removal
experiment. Scheduler pressure is established, exclusive causality is not.

Four final snapshots matched the independently verified H267 point and
index. All pending, execution failure and rejected gossip input counts zero.
Native message rejection totals A/B/C/D 1/354/106/119. Trace of per-row
admission dropped 36,666 events on A. Strict per-row audit covers B/C/D
only (4,938/16,384/16,384 checked, none checked twice). The separate
ordered finality reconciliation covers the entire input set. C proof
completed before B caught up, so do not read 81.74 as four-way drain TPS.

    all-events.csv 9bc55d872ca6955ba0a60e382c2dc4e183bdfe78d1618e87d507ff9c0d729e68
    audit.csv      4f0c2611d7b433174a6c217959e41e4e34751cb72cf5d57f092ffb6cf917fe35
    scheduler.jsonl 1e2fe81e3f95b16c8ce18d3cee4231f540ef4a2012716f7e4cb32354308ac89d
