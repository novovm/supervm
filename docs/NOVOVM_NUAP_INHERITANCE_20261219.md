# NUAP performance inheritance audit through H371

## Evidence boundary

The [follow-up measurements](NOVOVM_NUAP_SUCCESSOR_20261220.md) cover the grant successor, the unfinished window at parent ACK and four-process comparisons. This matrix preserves the pre-change source and physical results.

This audit freezes source at `f7582f9f` and the [network evidence at ac75d5c6](NOVOVM_NUAP_ACK_FLIGHT_20261219.md). Source locations below are relative to `crates/novovm-node/src/native_pipeline/` at that revision. The [physical run](NOVOVM_NUAP_ED763BE4_20261219.md) used `15a8c135`, isolated chain `7875411804`, starting at H360. Its H371 counters can establish which older paths ran. Only the transport experiment measured the new receiver pacing. The frozen evidence ends before a four-host run with that change.

Three gaps were present in the frozen grant path. Application admission occupies the signature work slot during authority capture. Application selection cannot submit a private next-height job. Receipt projection reads the published archive for application contexts. The largest measured B interval was before submission of the next body for execution. The data cannot assign that delay to any one of these gaps.

## Comparable baselines

| Evidence | Workload and topology | Timer and result | Comparison supported |
|---|---|---|---|
| [192d483b, lookahead](../artifacts/audit/native-lookahead-20261016/README.md#L32-L79) | One Windows host, four processes, CPU. 65,536 signed native transfers, 1,024 senders with 64 nonces each and one recipient | First SDK submission through receipts on all four. A/B/A/B, 6,083.27 to 6,990.01 TPS | +14.91% for this transfer experiment. Separate diagnostic sample had 63 authentication starts, 35 execution starts before parent ACK, 63 promotions, zero completions before ACK and zero discards |
| [8b8e76f0, same executable path](../artifacts/audit/native-tps-forward-progress-20261024/README.md#L81-L103) | APFL / Ed25519, same-host Windows four processes, CPU, 65,536 pre-signed transfers per run | Submission through all four receipts, ABBA. Nonce overlap alone 11,320.92 TPS, signature reuse 11,898.54 TPS | +5.10% throughput. P95 increased from 846.521 to 891.075 ms, P99 from 1,075.859 to 1,119.286 ms. External independent verification outside this metric |
| [9d7d6304, larger signatures](../artifacts/audit/native-controller-throughput-20261031/README.md#L460-L534) | Controller V3 asset transfer, ML-DSA-65, same-host four processes. 65,536 rows, 5,453,061 encoded bytes per 1,024-row body | Sustained finalized rate CPU 2,527.66, GPU-required 2,608.20, CPU 2,547.24 TPS | A separate historical workload. Changes in encoding, authorization and execution prevent inference of the signature cost by subtraction |
| Current ML-DSA-65 NUAP, one host and four processes | Need the same signed grant distribution, ingress, durability and independent verifier as the physical run | No comparable sample in the audited evidence | [Signed takeover](NOVOVM_SIGNED_TAKEOVER_RELEASE_20261215.md) exercised a different process and load model |
| Physical ML-DSA-65 NUAP, four hosts | A/C/D Windows and B Linux, 908 then 4,096 grants on one continuous chain | 79.93 and 175.11 independent TPS, details below | Pre-change baseline. The second stage missed the all-host gate |
| Matched NUAP successor comparison | Same machine set, network revision, state shape, signature mix, execution backend and timing boundaries with only successor eligibility varied | No matched pair in the frozen evidence | A new comparison must establish actual starts, promotions, wasted work and end-to-end benefit separately |

The historical transfer measurements exclude provisioning and signing. Their receipt clocks do not include the NUAP client's external reconstruction and certificate checks. The 11,898.54 figure consequently cannot establish a prior four-host independent NUAP rate or a loss attributable to one commit.

## Capability matrix

Historical entries distinguish transfer and asset capabilities from later grant-specific additions. Runtime entries refer to H361-H371 unless the experiment is named. A count establishes use. A change in throughput requires a comparable control.

| Capability | Historical implementation | Present at f7582f9f | NUAP call path | Observed use | Evidence for benefit |
|---|---|---|---|---|---|
| Compact transfer representation | APFL transfer views | Yes | Grants use canonical signed application bytes. The transport mode name still includes APFL | Zero APFL view transactions on every host | No measured compact transfer saving for these grants |
| Admission and signature reuse | 8b8e76f0, admitted transfer facts | Yes | Ordered exact grant facts can attach to the execution plan, with strict verification on a miss | 5,004 rows covered by offers or exact reconstruction on A and D, 5,003 on C and two on B | Reconciled work counts below. The historical +5.10% belongs to APFL |
| Signature and authority capture overlap | UCA asset admission has separate in-flight authority ownership | Yes | Grant authority capture stays in the active signature slot | One retained slot at peak on each host. Zero submissions or signature completions during UCA capture | No measured grant overlap gain |
| Batch authenticated state access | Authenticated tree reads and parent-bound reuse | Yes | Application batches merge requested keys and use the authenticated read seed | All four captured 11 candidate batches. B plan-ready through capture-done totaled 2,526 ms | [Earlier same-signer case](NOVOVM_NUAP_ARCHIVE_20261219.md) reduced logical requests from 31,780 to 1,849. Physical reads and a multi-identity speedup remain unmeasured |
| Computation and resident resources | Historical transfer execution in AOEM. Grant V7 added later | Yes | Application batch executes with the AOEM V7 resident resource | Each host opened once, reused ten times and processed 5,004 rows across 11 runs | Ten runs avoided reopening. Backend labels or row counts alone do not establish hardware utilization |
| Same-value candidate reuse | Existing work owned by the consensus body store | Yes | A matching known body can retain existing work after context and ID checks | Eleven submissions, completions and registrations per host over eleven heights | No extra completed candidate observed. No counterfactual count of avoided jobs |
| Next-height speculation | 192d483b private successor followed by asset support | Yes | Application selection has no eligible successor body at this revision | All seven successor counters zero on all hosts | No measured grant gain. Historical +14.91% applies to transfers only |
| Fresh fanout and repair | Existing Gossip reservations, peer masks and native input slots | Yes | Grants use UCA fresh capacity. Candidate repair now uses the same UCA budget | Older run gave B 321 early IDs out of 4,096. A/C/D each had 4,096 | The previous 384 KiB repair limit fit 71 signed rows. New public-link coverage unknown |
| Ordered local reconstruction | Application-specific reference added after historical transfer tests | Yes | Resolve ordered raw IDs against local authenticated inputs and check the reconstructed body ID | Exact reconstructions A/B/C/D were 7/0/8/8 | Local hits observed. B had no full hit. Misses retain independent full-body recovery |
| Receiver-paced first sends | Existing authenticated fragment ACK and repair machinery | Yes, revised | Shared by native objects including grants and full bodies | [Linux loopback](NOVOVM_NUAP_ACK_FLIGHT_20261219.md) delivered 12/12 per variant using real H369 bytes | Initial / ACK-only / paced repair counts 35,751 / 35,746 / 5,674 with 0 / 5 / 0 probes. The 84.13% reduction covers this mixture only |
| Persistent candidate writes | Atomic storage batch present at all three historical revisions | Yes | Shared durable candidate path plus separate consensus metadata and application admission journal | Eleven durable decisions in the window on each host | Batch boundaries verified in code. Device flush counts and isolated savings unavailable |
| Warm receipt projection | Published packet used by 8b8e76f0 and 9d7d6304 | Yes | Application contexts explicitly excluded. Verified archive feeds the application projection | Warm blocks zero on all four | B post-ACK visibility median 224.650 ms. No warm grant comparison |
| Batch external verification | Historical SDK observed final receipts. Grant verifier added later | Yes | Ordered body reconstruction, bounded next-header prefetch, batch input verification and receipt commitment | Both samples verified all signed inputs. Exact order hints worked on 1/2 and 7/9 heights | External verification took 0.516 and 2.094 s. No standalone control for prefetch |

## Where the paths diverge

### Before and during candidate execution

1. `service/rpc/admission.rs:773-789,837-892,1341-1358` polls a separate `admission.uca` alongside the next signature job. On grant signature completion, `Phase::Application` occupies `admission.work`. While authority work is pending, the same slot remains occupied and the poll returns before dequeuing another batch. Each host recorded `max_retained_stage_slots=1` and both overlap counters at zero. This finding is limited to this admission owner.
2. `service/rpc/application/batch.rs:95-153,190-247` and `pipeline/compute.rs:615-654,923-1000` separate authenticated state capture from signature work. A complete exact set of domain-bound signed rows permits attachment of admitted facts. A body obtained without that set still gets strict signature checks. On all eleven heights, plan-ready to capture-done totaled 476.50 / 2,526.14 / 997.10 / 617.77 ms on A/B/C/D. These intervals include scheduling.
3. `business/uca_application/batch.rs:344-396` runs the resident V7 operation. `pipeline/compute.rs:1086-1125` also emits derived execution statistics. A generic CPU callback tag and assigned GPU row or wave fields cannot identify device activity.
4. `service/rpc.rs:687-728` and `consensus/bodies.rs:275-331` distinguish ordered reconstruction from exact work reuse. The former supplies original bytes and facts. The latter retains an existing matching candidate. Neither a hint nor a matching body ID authorizes a vote. The parent, statement, execution and certificate checks continue to apply.

### Successor eligibility

`service/rpc.rs:1600` reports `successor_overlap_active` as a literal true. Actual gates are in `consensus/bodies/successor.rs:241-345` and `pipeline/authentication.rs:196-212`. The local node must be next height's round-zero proposer, with a live parent, available foreground capacity and no freeze or recovery conflict. The four-validator settings in `service.rs:543,944-954` allow twelve body slots and two in-flight jobs. Capacity alone cannot create a job.

The parent candidate supplies a private execution point and a nonce overlay. The local allowlist and typed submission in `consensus/bodies/successor.rs:540-619` accept `ApflBody` and `AssetBody`. Remote admission and early publication at lines 367 and 475 are asset-specific. The existing pin, foreground reservation, invalidation and promotion logic at lines 53-80 and 648-853 constrains private work until the precise parent is durable.

The grant selector entered in `9bb1ec56`. That revision already built a current-parent offer, and its successor owner admitted only APFL and NUAS. The later `e644eda5` grant-only shortcut avoided scanning asset nonces. Reverting that shortcut would still leave the original type gate and current-parent selection unchanged. At the frozen revision, `service/rpc/application.rs:483-518,620-661` selects against the published parent and current proposer, then offers raw transactions plus facts. The selection path in `service/rpc.rs:816-837,903,933-935,1158` returns after a current offer and skips nonce selection for grant-only traffic. Removing the skip alone cannot bind grant revision, revocation, identity and authority to the private parent. Future reference retention in `consensus/native_lifecycle/application_reference.rs:53-173` preserves order metadata only.

All four nodes reported zero authentication starts, execution starts, completions before parent ACK, promotions, discards, early peer obligations and early bytes. A future comparison must preserve exact parent binding, receipt commitments, foreground progress, stale-work disposal and post-ACK promotion. A missed promotion after a parent change can be correct.

### Durability, readback and independent verification

- `persistence/store.rs:588-727` groups candidate storage mutations at a persistence step, performs an atomic write for nonempty changes and checks stored material. `persistence/metadata.rs:93` handles a separate journal boundary. Each host reported 2,837 persistence phase calls. These counts do not measure physical fsyncs or one write per transaction.
- `service/rpc/application_journal.rs:120-160` compares pending IDs and checkpoints changed pending sets via a synchronized temporary file and replacement. Checkpoint counts A/B/C/D were 465 / 25 / 10 / 468. Checkpoint times include comparisons. The generic `pending_survives_restart` field in `service/rpc.rs:1604` is literal. Application durability depends on its store and checkpoint. No crash was induced in these two stages.
- `service/rpc.rs:1272-1296,1313-1346` selects the archive for application contexts, an exclusion already present at grant introduction. `service/rpc/startup_projection.rs:30-90` and `service/rpc.rs:622-657` seed the archive counter from the indexed prefix. The 371 archive blocks include H360 and earlier history. This count cannot establish 371 fresh archive reads. The 17 / 6 / 16 / 15 verified archive material reuses count reply material. Candidate execution has separate ownership.
- `service/client/operator/online_nuap.rs:250-355,369-483` overlaps one next-header fetch with current work. It verifies certificates and parent continuity in order, tests any local order hint against the body, consumes the complete signed set, verifies inputs, binds the execution plan and checks ordered receipts. This is independent finality verification, with validator execution serving a different role. For 4,096 rows the client reported 397,132 us header fetch, 2,472 us certificate verification, 919,532 us body fetch/decode and 305,753 us input/plan/receipt work. Overlapped timers must remain separate.

## Physical reconciliation

The first stage had 1 and 907 rows at H361-H362. The second had 1, 56, 1, 425, 519, 676, 908, 908 and 602 at H363-H371. Align local critical events by height, body ID and value, compare durable block hashes against the independent per-block points, and use each node's monotonic clock for elapsed times. All 44 publications matched. No dropped critical events were reported. On B the registered round differed from the durable round at H362, H367 and H369. On D it differed at H361. A round-only join would lose these matches.

| H361-H371 observations | A | B | C | D |
|---|---:|---:|---:|---:|
| RPC checked / rejected rows | 5,004 / 0 | 826 / 1 | 5,004 / 0 | 5,004 / 0 |
| Gossip verified inputs | 5,004 | 825 | 5,004 | 5,004 |
| Local offer heights | 362, 366, 369, 370 | 361, 365 | 364, 368 | 363, 367, 371 |
| References received / exact hits | 7 / 7 | 6 / 0 | 8 / 8 | 8 / 8 |
| Requested bodies | 0 | 11 | 1 | 0 |
| Rows on heights with neither offer nor exact hit | 0 | 5,002 | 1 | 0 |
| Strict verified rows | 5,004 | 5,828 | 5,005 | 5,004 |
| Strict rows minus RPC checked rows | 0 | 5,002 | 1 | 0 |
| Median durable ACK to receipt visibility, ms | 35.444 | 224.650 | 77.606 | 31.225 |
| Maximum durable ACK to receipt visibility, ms | 60.385 | 388.242 | 188.455 | 71.519 |
| Native deliveries pending at snapshot | 4 | 4 | 0 | 6 |

Strict work minus checked rows exactly matches the number of rows at heights lacking a local offer or exact hit on each host. B's two local offers contained one row each. The remaining nine bodies comprised 5,002 rows. These 5,002 rows measure work. Identifying duplicate commands individually would require a per-command join. The checked count includes one rejection on B. The transfer-oriented `signature_work.reused_rows` field stayed zero even on A and D. It does not count grant fact attachment. Per-ID early coverage in the [admission join](NOVOVM_NUAP_ACK_FLIGHT_20261219.md) uses a different predicate and the 4,096 stage alone.

On B, H363 durable to H371 durable took 49.746 s. Of that, 42.614 s (85.66%) elapsed from previous durability to next body submission. That interval includes delivery, admission, scheduling and recovery. The eleven ACK-to-visibility intervals on B totaled 2.022 s and may overlap this work. H369 and H370 had only 8 and 71 early IDs respectively. A sent one full archive object per height, totaling 74,840,378 encoded bytes including 59,370,400 repair bytes. Transmitted repair bytes cannot identify duplicate reception individually.

| Signed rows | Delivery / observation / external verifier (s) | Client elapsed / independent TPS | Last matching indexed host observed from C (s) | Both strictly under 45 s |
|---|---|---|---|---|
| 908 | 0.797 / 10.047 / 0.516 | 11.360 / 79.93 | B 18.578 | Pass |
| 4,096 | 2.359 / 18.938 / 2.094 | 23.391 / 175.11 | B 56.359 | Fail |

The C observer included stage setup and polling. Both stages ended at a common independently verified point and matching index. All four H371 pending application queues were empty. The native delivery gauges above do not prove network drain. A new release must clear both clocks on fresh 908 inputs before 4,096. Preserve historical pending inputs without resubmission. Neither a short component interval nor this baseline establishes 10,000 independently verified TPS.

### Local evidence ledger

Files are relative to `D:/Temp/abcd-15a8c135-live/`. The independent results are `H361/unordered.json` and `H363/unordered.json`. These snapshots were read locally without accessing active nodes.

| Snapshot | SHA-256 |
|---|---|
| Aactive.json | `4533bd5fa86c472743426ac3425534bb5bd9b9188ca42b3496708f3d418f5196` |
| Bprogress.json | `cb53c25e47a05b653687d7d695bea21e78e64fe404cfde52e5d6ee2e16adaa30` |
| windows/Cactive.json | `ef23b8abe130845a4da6cdeaa3d5cab080f35d1e984deddae30833bfd0242512` |
| Dactive.json | `4c7971b5932284e68e088981cd20bd5fb2bae137283f09e990c71bb4aca56e24` |
| H361/unordered.json | `5212097d93fdc4ec51e7a6d3298ee19f8b149202f8471c6769015f60956774e6` |
| H363/unordered.json | `72ac3fbe313f1e75349d4935b4c6d19f89da1848db240db6fb4329bb133b2b65` |
