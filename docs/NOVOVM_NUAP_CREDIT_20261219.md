# NUAP qualification on four hosts, 2026-12-19

Only the asset-free domain 7875411804 was used. Existing databases resumed from H273. No replay of historical or uncertain requests. No changes to production, quorum, voting timers or AOEM.

## Frozen measurements

Source aff97181b3a3a195cde3be3aec71d03bfdbce804. SHA-256 pins

| Image | Windows A/C/D | Linux B |
|---|---|---|
| Node | 57f52f1ed52e92a95aeaf67db7a96881a0a335203ffd6e0fa6196d2fb1f3a9b4 | 82311cf1dfd09b626450e7ba40730a492cce2a217a674eead15fbb3f7e4c93c6 |
| AOEM | 1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50 | d73e4a2f1ec42f75e7b2356c10779330b1dc902113d290275042d3bf8a06bc33 |

A and C selected Intel, D selected AMD and B used lavapipe. Adapter selection does not measure work dispatched. The generic pipeline status reported CPU callbacks. Neither this label nor the V7 entry in source establishes accelerator utilization.

| Requested | Heights | Submit ms | Observe ms | Independent verification ms | Total ms | Verified TPS |
|---:|---|---:|---:|---:|---:|---:|
|908|274|1125|40609|563|42297|21.47|
|4096|275–281|3406|34250|2328|39984|102.44|
|16384|282–298, partial|incomplete|timeout|later audit only|failed|no score|

Strictly less than 45 seconds from client start through independent verification. Preparation, signing and preflight file sync precede that timer. No waiting for all replicas in the timer. H274 reached R2. H275–281 carried 1, 42, 908, 908, 908, 908, 421. C observed R1 at H277 and H281. The first two successful stages do not establish sustained throughput.

## Partial delivery

The submitter confirmed offsets 0–11264 in twelve 1024-row objects. The final delivery was logged at 27,952,393 us. No send started for offsets 12288–16383. At exit 62,032,685 of 67,108,864 bytes were retained, leaving 5,076,179 bytes. The next 1024 rows needed 6,722,560 bytes. Only 773 would fit. Link busy was zero at that stall, though some earlier sends saw busy polls. This identifies the immediate sender stall, not the underlying cause of every slow block. The original 110-second observation also expired. No escalation to 65536.

C projected 1, 39, 75, thirteen blocks of 908 and 369. The first read-only attempts at H296 and H298 timed out. After existing-database reopen, the original 12288 signed inputs were independently verified online through H298 in a separate audit (verifier process 11,532,147 us). No resubmission. The 4096 unsent inputs were excluded from the audit and have no finality claim.

C trace had zero drops. Joining each manifest command ID to its signed file SHA-256 and ordered position produced exactly one checked event and one position for each of 17292 inputs, zero for 4096. Additional events were 1958 pending_copy and 213 finalized_hint. Local evidence under D:/Temp/abcd-aff97181-live, SHA-256

- H274/unordered.json 6ac5778f30585bed006b702380f06a01af4c9fcc2e64e0f128130a9ac12305d9
- H275/unordered.json 61a42896a6ef129fcef7f8120889df4e4010d30a50216179ce82a80476327c09
- H282/recheck-298.json bd43d5361ddc1fbbc22a6830c7b2816bd727dbfb5b413f48b78d5c7adfbca294
- verified-commands.csv fba159ad6dc97a36892e43b58952c2031d2643e62778e464b1972e04fac4e7eb

A/C/D H298 block 9c19999120c3a78cffe965dc0e6163dc547dadc613e9dac292845f82f686dbae, state root 72dbada709609559035f4dfc630450bb8e8abef691fd28735ecebfc001c96151. B ended the original window at H290 with 2774 pending. A recorded 121 challenge mismatches and four rejected votes. Business drain and network drain are separate.

D confirmed both original ACLs restored, including independent watchdog verification. No 5090 stress retry. WATCHDOG dump SHA-256 4843be211544d7a0284fd91624e0ff694c93214cfd903e4adaf9c62563c55b04. WER classified 0x141 in nvlddmkm.sys Blackwell. No correlated WHEA or device removal in the inspected window. No symbolized stack or contemporaneous power and thermal telemetry. Root cause unresolved.

## Recovery and execution evidence

After B and C reopened the original qualification stores for a separate catch-up window, B still ended at H290. Its 2774 cold checked IDs were unique, all matching authorized signed files at H291–298 (203, 213, 606, 90, 142, 881, 497, 142). There was no new submission. Of the 908 rows in H291 only 203 appeared in this cold trace. B had entered H291 projection near the end of the original run. In the second run it never entered body submission or V7 execution, despite a recent authenticated session with C. It reported 645 body requests and 12 expired sends. C reported one archive read, 41 logical services and seven expired sends. RequestDecision repair is periodic at 250 ms. Explicit response counting includes enqueue_kind reusing an existing delivery. These are not 41 confirmed full transfers. Missing assembly and expiration events preclude a causal wire diagnosis. This window did not converge.

| Local SHA-256 | File |
|---|---|
| a15a72813824050cb66f29fb61d2db4d78e77446e7a52d9a31ee2816ee90c498 | Bcatch.nuap.csv |
| d2f26998f58f546fca53a3cdc5ecd7da6a69837e26b709349f0c26e802ac1894 | Bprogress.nuap.csv |

Process-local critical_path monotonic spans. Pair each open or reuse with the next run and done of that height. No inter-machine clock subtraction. The open span includes program materialization and session.open. It excludes preceding close or session creation.

| Host | Open count | Open to run median ms | Reuses | Reused run to done median ms |
|---|---:|---:|---:|---:|
| B | 11 | 2180.042 | 10 | 62.746 |
| C | 11 | 42.770 | 18 | 33.898 |

At H274 R1 B recorded a durable vote about 5.65 seconds before body submission. The next projection began 864 ms after body submission. V7 begin to done took another 2919 ms after 902 ms of projection. Faster V7 alone cannot recover that missed vote. C recorded 29 execution batches and 20020 integer rows, exceeding the 17292 unique finalized inputs. Candidate work must not be counted as finalized throughput. Different adapters, platform, scheduling and input shapes confound hardware attribution.

### Separate A to B catch-up

With the same old binaries and databases, only A and B started. The B qualification launcher explicitly enabled NOVOVM_PROFILE_NATIVE_DELIVERY=1. A retained the unmodified launcher. B authenticated A on its native path and automatically reached the same H298 block and state root with zero pending, zero execution failures, indexed H298. B durable ACK times for H291–298 were 66.075, 86.927, 107.354, 117.431, 126.641, 135.878, 152.949 and 158.619 seconds on its process-local clock. This was a separate recovery window after manual peer availability changed. It does not prove automatic source switching or a 45-second recovery. No user transaction was sent.

## Follow-up candidate

f249eebb moves execution grant and command digest computation to AOEM over shared canonical protocol bytes and sizes unsent qualification input to available credit. It leaves already submitted objects untouched. Protocol check and isolated credit boundary test passed on C. A confirmed Linux Release and the Cargo unit test (1 passed), D built Windows Release and C verified all six files against the pinned manifest. Windows node SHA-256 84592e2bcafcd84aae44a092862775582d0ce6f076bd825e6c870edb3d845ac7. Linux node SHA-256 e68a3986b9979fe7427dd51b78ecc2748d55e6c3ddf28f49e8fffef9b275c78f. Do not attribute the above results to this candidate.

The Windows candidate recomputed H249 from the authenticated H248 state in a cold copy pinned to the certified H298 head. The entire H249–273 order prefix from the previous witness matched. All non-timing fields in grant_predicates_v7 matched, including the 908-row order digest, parent, resulting root and receipt commitment. Intel witness production_us=577667, resident_us=366586, v7_run_us=30678. These intervals overlap. This is a regression witness, not a new four-host score. Local new-result.json SHA-256 b468ecee7c8fa50c82ee9cc5cd924beffebbd57244cb610ba7e7d9f2fd86d1f6.

## Final cross-check

BpeerA.json SHA-256 ddff0a7c2408881298a2eab672da294706c65b2bc1823cf54878ab001b13a120 matched the entire C H298 head. B indexed H298 and exited with zero business pending and zero execution failures. A also exited normally. BpeerA.nuap.csv SHA-256 7a4ed0bd523da17635cff662fc9ddcef45825508ed040eeed28b552b70d00506 had no dropped events. It contained 2358 checked commands mapped to H293-298. The other 416 cold IDs map exactly to H291 (203) and H292 (213), both already projected before the first checked event in this window. The check count is not the ledger count. The candidate cold certified order for every H274-298 block matched all 17292 original ordered file digests.
