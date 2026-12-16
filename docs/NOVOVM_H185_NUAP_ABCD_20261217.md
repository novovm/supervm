# H185 and NUAP admission, ABCD qualification

## Original 65fd220f window (H179¨C188)

Same signed inputs as the Flow row of NOVOVM_NUAP_SEED_ABCD_20261217.md.
Recomputed each wire SHA-256 and domain-separated command ID from 4096 originals.
All unique and equal to index. SHA-256 of sorted concatenated binary command IDs
`d10699e494401574863a11fbad7ee1da6b62669104416ac2fe1907931c808f23`.
No resubmission. Pre/post subtraction on C gives 12312 signature result rows,
10570 verified gossip inputs and 1742 rejected inputs. These are different stages.
A rejected input need not be a bad signature. 8216 rows above unique load
does not establish three copies per ID. Old per-check records were never emitted.
Repair reservations (+12468) count shared rows, not recipient deliveries.
C had 6913 backpressured polls. 224763 NUAP state waits (20.461 s),
330456 admission polls (21.017 s), 622131 selection polls (17.954 s),
121 admission tasks (0.495 s worker time), 8 checkpoints (0.151 s).
Nested, overlapping measurements, not an additive latency decomposition.

First samples, seconds relative to C client launch. Cross-host wall clocks are
approximate. A/D step transitions are observations, not proof of votes sent.
B's old final snapshot does not contain its H185 event history.

|Round / proposer|C enter / pending|A observations|D observations|
|---|---|---|---|
|0 B|11.860 / 873|12.258 pool 700, precommit 17.334|12.820 pool 411, prevote 17.945|
|1 A|22.110 / 3052|22.415 pool 2688, proposed and prevote 26.088, precommit 39.129|23.190 pool 1523, prevote 33.596, precommit 39.846|
|2 D|45.000 / 3147|45.546 pool 3147, prevote 60.416|49.637 pool 2314, no sampled local proposal, precommit 64.703|
|3 C|70.703 / 3147|71.069 pool 3147|71.673 pool 2640|

H185 observed committed on C at 77.125. Thus 65.265 s = 10.250 + 22.890 +
25.703 + 6.422. A connected process can miss readiness for a proposal or quorum.
The first three rounds fit the nil/timeout budgets but old records cannot identify
the first missing vote or distinguish delayed receipt from delayed validation.
A control file SHA-256 af2b39845ecddb4e86330af36dcacc842d22fc362199c5a8a456a125145241f5.
D control file SHA-256 b84db3c113c8cda70e8ef9d80e51895ddef20d23ecbccf0454fa5155321f6907.

## Changes in d485ea89

A journal-confirmed round change calls repair_application_leader for pending rows.
Peer copies previously fell through cached_admission to repeat signature work
and state preflight before pending deduplication. Suppress exact peer copies
only while pipeline-owned checked bytes remain pending. No client success inferred.
Only local proposers prepare a NUAP body. Group adjacent read keys on the
same authenticated parent, retain individual command checks. No timer, AOEM,
quorum or ledger changes. Multiple changes tested together cannot isolate their
individual effects. Use --trace-nuap and scripts/novovm-abcd-check-rows.py
with a fresh process per seat and one --pair TRACE PROGRESS per seat.

## Same-source four-host Release d485ea89, H189¨C195

Existing qualification domain 7875411804, original stores, AOEM and validator
identities. Same features as 65fd220f. Linux and Windows each passed 10 NUAP
tests plus resident_nuap_ingress_reopen (3/1 ignored respectively in the filter).
Progress sampled at 500 ms with critical profiling; previous window 200 ms
without critical profiling. New signed inputs, different heights and leader
sequence. This is a field comparison, not a controlled single-variable trial.
B reported 2 vCPUs and load average 2.91 before the run and 4.90 mid-run.

4096 new disjoint commands, one submission, transport confirmed. Authorized
online body order, QC, plan and receipt verification completed. Rows per block
1, 336, 609, 908, 908, 908, 426. Delivery 2844 ms, observation 60547 ms,
independent verification 9406 ms. **72797 ms, failed strict <45000 ms**.
56.27 observed verified rows/s, no qualifying score. Timer starts after local
file validation, fsync and attempt record. Body fetch/decode 8610.365 ms.
Individual grants were 5513 bytes in the sampled wire file. 908 such rows
alone require about 5 MB before fanout, framing, retries or other messages.

C pre/post: 4096 checked, 0 rejected; state wait 5233 calls / 2247 ms,
admission polling 4606 ms, selection polling 1273 ms. C reserved 9741 repair
inputs and recorded 4 expired sends. Seven QC decisions. The command count
does not include signature checks performed independently during execution.

Plan SHA-256 b4d2a4acf30334a9c0eec277a5f0b6ef85aaa49ae0ac75c51c825523b765b5c3
Windows node d2b5db6a75978b257e2c09d33b29dd5f56a81891fa989b2ff6d6eb136d6cc4af
Linux node e651fc8830889de27c44a3d66f025fb8985dd59a6db06052e3b244f838a53ed0
Index a6408fc2525ebcbd6afac030cc78136c290f499198be49ccfc203bcb9f1ea0b5
Online proof result 1258c0eeac4b58a1a5eab74c66408dfb0acb3d12a49dc2f9d41003aab9edbefe
Timing 2b1d4f83b10ea8c962551fcdddc9a333964b4cfb9083d37beb6f79c4e912e011

### Evidence from four independent processes

All four exited normally, H195 indexed on the same independently verified point,
0 pending and 0 execution failures. No critical or per-ID trace drops. Local
gossip is not a requirement for each row: a validator can learn a row from the
certified body. Per-seat signature results by command multiplicity:

|Seat|0|1|2|3|checked rows|pending copies suppressed|checked with receipt present|
|---|---:|---:|---:|---:|---:|---:|---:|
|A|0|3188|908|0|5004|10796|908|
|B|1537|2417|71|71|2772|0|284|
|C|0|4096|0|0|4096|0|0|
|D|0|4096|0|0|4096|0|0|

C received only client rows. A suppressed 6300 at H192 R2, 3207 at H193 R1
and 1289 at H194 R0. A's 908 repeated checks arrived from peer 0 at H193.
These are fresh IDs, not attribution of the historical 12312 rows.
D reported 47 unmatched responses and 2727 continuation_other, first static
context pinned handshake completion budget full. Keep this distinct from NUAP
rejections. C expired sends rose to 8 by process end.

### Why online does not imply timely votes

Local deltas only, independent of cross-machine clock skew. H192 R0 C took
3.662 s from H191 decision ACK to its own proposal event. A received the
proposal 3.648 s after its H191 decision ACK, durably voted nil 1.399 s later,
then completed candidate execution 155 ms **after** that vote. D received the
proposal 3.550 s after its H191 ACK, durably voted nil 1.490 s later,
then completed execution another 535 ms later. B had already voted nil at
H190 3.122 s before completing the candidate. B's H191 ACK was 15.801 s
after its H190 ACK and it had no H192 R0 proposal event. At H192 R1, B
needed 13.230 s after H191 ACK to reach its local proposal; C and A and D
all voted nil without recording that proposal in R1. A took R2. C spent
35.098 s between H191 and H192 decisions. H193 skipped B once more and
A took R1. B applied H195 127.271 s after its H189 ACK vs C's 61.431 s.
B spent 29.044 s encoding progress across the entire profiled process.
No CPU isolation or clock synchronization inferred.

Local audit CSV SHA-256 5eb701a97a4f0952ebc795f0b471fa3d77ef28eb842ab2b614e04076aa6718d0
Rounds d9f9fcd028c1a8d97044f0044913c44b8b2ebb3a002fab79fbd2043e97bc098f
Timeline a2ed17cf5cba17b6258be245df7426ceb9ab97fd0bce1c7d520a39719b85f3c7
