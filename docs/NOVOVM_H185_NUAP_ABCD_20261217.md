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

## Follow-up da70df5b, H196¨C202

After reconciling the first run, the node now signals selection progress only
when an actual candidate row advances. Previously the native idle detector
could park in the middle of a ready prefix. Pending grant conflict detection
now uses a derived set of all primary and secondary grant IDs, updated at
retention and removal and rebuilt via admission on recovery. The original
signed row, revision and parent checks remain authoritative. A peer hint for
a command with an existing local finalized receipt is discarded before
signature work. A rejection or an unknown status does not qualify. A hint
never establishes validity or success, and the client route is unchanged.

Each platform again passed the ten targeted NUAP tests and the independent
ingress/reopen test. The trace reader reproduced the original audit byte for
byte and rejected altered copies with a nonzero dropped count, foreign ID,
missing footer, extra signature result or unrecognized event.

One new submission of 4096 independently generated NUAP permits, disjoint
from earlier samples and H155, retained the verified H195 parent. Each input
is 5513 bytes. Original signed bytes total 22581248. Even a single full copy
at 10000/s needs 55.13 MB/s before framing. No payment or AOEM kernel TPS
is inferred. The next measurements use the same 500 ms profiling configuration
as d485ea89 but a different parent, proposer order and system conditions.

|C observation|65fd220f|d485ea89|da70df5b|
|---|---:|---:|---:|
|Signature rows|12312|4096|4096|
|NUAP state wait calls|224763|5233|5295|
|NUAP state wait ms|20461|2247|1174|
|Selection poll ms|17954|1273|1054|
|Admission poll ms|21017|4606|4567|
|Delivery ms|4609 (unknown)|2844|2671|
|Observation ms|110672|60547|45860|
|Independent verification ms|9672|9406|9687|
|Total ms|124953|72797|58218|
|Observed verified rows/s|32.78|56.27|70.36|
|Strict gate|fail|fail|fail|

Latest certified rows by height: 1, 1, 908, 908, 908, 908, 462. Body
fetch/decode 8818.273 ms. Four C signature tasks (70.5 ms cumulative).
C decision ACK intervals H197 to H198 18.810 s and H200 to H201 13.974 s.
The strict gate includes independent verification but does not wait for all
four hosts to catch up. B load average on two vCPUs went from 3.30 at startup
to 4.66 during catch-up. No scheduling priority or other workloads changed by
this test. No inference about uninstrumented performance.

Plan bfcc0b45c79616e163aec1e20ae2374fb1c1e13ea58c4784d8ded966aa76577b
Windows node fa08b61305b1b8e450d56bd11016dfa771febc5c0a30a0e0ca01953bac060c66
Linux node 6eb742d6d3a7f4de1c2610df1ec27b00659dd3af9f606d7560b16a07787bb8f1

### Four-host reconciliation

All four test processes drained normally with H202 indexed, pending=0 and
execution_failures=0. Identical full point, including block hash
a401c263b6f341b612eba26e5cf8d5edf90625c78a0558146b71cfa97d866b63
and state root 6ab6da0da7e1ddd8b0cc2a417b5628aa2bbffef5b01a02a54548a874c863cab5.
All four trace footers and critical event drop counts were zero.

|Seat|Checked once|Not seen in local admission|Checked twice or more|Pool copy|Finalized hint|H196 to H202 ACK span s|
|---|---:|---:|---:|---:|---:|---:|
|A|4096|0|0|2740|0|47.462|
|B|353|3743|0|0|142|125.667|
|C|4096|0|0|0|142|47.470|
|D|4096|0|0|8330|157|47.465|

B had one admission rejection after signature checking. No bad signature
event was observed. Outcome counters do not identify that row. B and C
reported six and eight expired sends by process end. Exact-set online
verification covers all 4096 commands regardless of local gossip coverage.
Neither a local check nor a suppressed hint constitutes a final receipt.

H198 R0 A and C voted for the same proposal (see local event traces).
B and D durably voted nil at +5.043 and +5.005 s respectively from their
own H197 decision ACK. On D the proposal was recorded at +2.958 s and
candidate execution at +5.227 s, 222 ms after its nil vote. No quorum
of three for the value. D proposed in R1 and obtained finality.
H201 R0: the scheduled B node was behind. On B the H200 durable decision
arrived 48.341 s after its H198 decision, versus 8.444 s on C. A/C/D
already went through a local nil vote and elected A in R1 without an R0
proposal event. This is evidence of validator lag and local readiness
missing the voting window, not proof that any one cause explains old H185.
The immediate remaining bottlenecks include preparing and verifying a full
candidate before a vote, B catching up, and re-fetching signed body bytes
for independent verification. CPU vs transport vs storage within the
candidate interval remains unresolved. No timer, quorum or security change.

Local evidence SHA-256

- audit.csv 74cca3fc89a35df0f9ea6bb409fe8e565d0781f4bde60fd0d92d281587a5f5ec
- audit.rounds.csv 480645a55a8b3265fbf8db9ca8f108a8071905067a15015db01570b8146805b3
- audit.timeline.csv 1c05ceb956b99c28116685be598f599a6f5fa04d13bc3ce038d8e5d009d4597d
- index.jsonl b01cd0763addf708ef2444d1f03f924a08ab2d337445312871d89b28452830ab
- timing.json 30584585ae9dc1a5be7ce87ac1ec28df06919044291c3a633d53c456203dace5
- unordered.json 4cc2f3d14f7a87281dbcd3ec463a63efd49ad68316b26da47c512bc4564a16ae
