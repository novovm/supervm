# H249 NUAP parent-state differential and reference propagation

## Parent to child

The detached Linux witness at 7baaf260 used the frozen AOEM library
d73e4a2f1ec42f75e7b2356c10779330b1dc902113d290275042d3bf8a06bc33 and
the existing 23-file cold copy procedure on A. The input was the previously
certified H267 ceiling on qualification domain 7875411804. No transaction
was submitted by the witness. The command and qualification switches are
documented in [the initial comparison](NOVOVM_NUAP_AOEM_AUDIT_20261217.md).
The previous receipt-derived revision is no longer used.

1. Authenticate ancestry and the execution context. Batch verify canonical
   signed rows and bind the rebuilt plan to the certified candidate.
2. Capture the exact declared frontier at the authenticated H248 state root.
   Require the current active identity and issuer binding. Use the decoded
   grant revision or authenticated exclusion. Abort on incomplete paths.
3. Evaluate the six numeric outputs with AOEM V7 and run the five independent
   boundary probes. The target supports Authorize only.
4. Project the verified fields to the existing grant record and receipt
   encodings. Preserve declared access checks. Use the existing Patricia
   planner with the pinned AOEM SHA-256 entry point for each new key and
   staged node. Supply the canonical ordered receipt framing to the same
   library. Compare the independently derived root and receipt commitment
   to the header and compare each generated receipt byte for byte.
5. Require the verified final head to equal the pinned H267 point before
   accepting the result.

The archive verifier still validates the original block including its
receipts. Those receipts supply no revision or transition input. The
protocol planner, topology, parent path validation and encoding remain
Host work. This is not an all-device tree executor. The differential does
not authorize replacing the live transition, which still has a serial
Host callback. No kernel modification or state publication.

| A Linux Release, llvmpipe | Observation |
|---|---:|
| Authorization rows, H249 R1 | 908 |
| Signature batch | 16.936 ms |
| Parent capture and authority reads | 387.902 ms |
| Integer V7 run | 20.214 ms |
| Encode changes and stage tree | 13.930 ms |
| Staged nodes | 13,762 |
| Complete archive witness | 10.308898 s |

The component timers omit setup and other work. Neither the full archive
duration nor an individual operation is a consensus throughput measurement.

    H248 root   9522a2f7df825121d41e9541cb97cf9354a14b63021a61e8b9f41458d7848536
    order       b4e93ddcf4f2ac392d295f7f7d19107ec383d8b34c59f7b79b378d6feb91e60c
    program     fd511da27d8e202c44bd8509ee28b77ad543a4341be49e7f5528f77d77cb68af
    H249 root   8f6c01579a7a8dbcded3f0afe865c9563bf19c58c1f6db777f6a31474e2bd69f
    receipts    d78d21f560197e7e907ff25bec75b20b16b6ccab564270b67caed63e50ec7d8c
    result.json d4e851abde3dfe9f8bca268ee707ca29e982cf82847342d8b2bbc744e9f2688a

C also compared the H249 durable decision and the ordered signed-row
digests for all 19 heights H249 through H267 against its retained order
files. All 16,354 rows matched. This additional check establishes order
agreement. The independent grant transition above covers H249 only.

## D device-loss follow-up

The D operator read the WATCHDOG-20261217-1233.dmp header (3,765,582
bytes, SHA-256 4843be211544d7a0284fd91624e0ff694c93214cfd903e4adaf9c62563c55b04).
It records 0x141. The three event 153 entries identify GPUID 100 without
a more specific fault code. Deduplicating by watchdog dump yields four
incidents in August, one in September, three in October and one in December.
The current event was the only one in the preceding 30 days. The evidence
establishes recurrent NVIDIA timeouts. There is no process-level historical
GPU utilization or debugger stack identifying the initial cause. No driver
or timeout change, no dump upload and no repeat device-loss workload.

## Ordered reference scope

The fafd05b3 runner requires a pinned source with --nuap-reference and
--trace-nuap on the existing no-asset qualification domain. Identical peers
must opt in together. Tag 25 is a locator, never an executable body. The
receiver uses a verified demand and exact context, reconstructs signed bytes
from its own admitted rows and checks the complete body identity. A missing
row or mismatched body leaves the normal full request available. The same
peer and body are coalesced within a single poll. Other sources remain
available. A hint arriving after a request cannot undo traffic already sent.
Reuse counts alone do not measure bytes saved.

## Four machines, fresh NUAP submission after H267

Release fafd05b314898830230d88c321110aed91e8fde6, Windows A/C/D and
Linux B, features iroh-transport,consensus-qualification,novovm-exec/k13-uca32.
Preflight covered both node/client pairs. The runner checked the ctl
and original AOEM libraries separately. Windows and Linux each reported
59 passing filtered tests. An additional Windows asset-reference fixture
failed with "direct NOV genesis retired; manifest approval cannot issue
notes". No legacy issuance was enabled. A first invocation lacked the
manifest script. B initially lacked the owner credential directory, then
hit the 60 s journal-open deadline before signer activation. Both were
corrected or retried before submission without changing any deadline.

The C client submitted a new 908-row batch once. No H249 row was sent.
H268 contained one row, H269 contained 907. Transport 531 ms, local
observation 12,985 ms, independent online verification 531 ms, total
14,047 ms (64.64 verified NUAP/s). The verifier reused local order hints
for H269 with certified body reconstruction. All six H269 head fields
matched the external result at all four endpoints. Final pending and
execution failures were zero everywhere. This run exercised live
reference propagation with the existing executor, not a live V7 transition.

| Host | References queued / received / reused | Requested / served | Ingress checked | Other trace events |
|---|---|---|---:|---|
| A | 3 / 1 / 1 | 0 / 12 | 908 | 1,824 pending copies |
| B | 0 / 1 / 0 | 110 / 0 | 243 | 665 absent from ingress |
| C | 3 / 1 / 1 | 0 / 11 | 908 | none |
| D | 0 / 2 / 1 | 1 / 7 | 908 | 43 finalized hints |

scripts/novovm-abcd-check-rows.py recomputed command IDs and checked
trace counts against RPC counters. Zero dropped trace events. Each
observed command had one ingress check per observing host. Admission
is separate from block execution. B checked 142 of its 243 ingress rows
at H270 after catching up. A transient pending count of 74 at H269
drained without intervention. The count snapshot lacks IDs, so those
74 cannot be individually assigned. A, C, D reported 39, 39, 40 challenge
mismatches and B reported 8 SecureReplay events. No reference-body rejects.

| Local ms from H268 durable ACK | R0 first nil | R1 proposal | Body submitted | Execution done | H269 durable ACK |
|---|---:|---:|---:|---:|---:|
| A | 5016 | 11573 | 11004 | 11572 | 12637 |
| B | 7230 | 8669 | 20703 | 54517 | 55245 |
| C | 5014 | 11576 | 11581 | 12239 | 12643 |
| D | 5007 | 11580 | 11587 | 12622 | 12646 |

A prepared locally. B voted nil again and executed while in R2 before
persisting the R1 decision. B exceeded 45 seconds between ACKs. The
client score does not demonstrate four-way convergence within 45 s.
The stage totals overlap. B recorded 45.838 s inclusive nuap_state_wait.
The ordinary repair loop cleared requests every 250 ms and considered
each source independently. Archive decision delivery can also arm a
body continuation. The counters include queue coalescing, so 110 is
neither a count of complete transfers nor evidence of 110 full copies.
Native delivery byte tracing was off.

    plan        a59f6774ef97da74e78df4deb8fb2665a3b4e374c72aba8d3812831db48df292
    index       184b3c44e0d5b19bff843b157753c5287c26e01cb8331dce88eb9043e8fb8ba4
    proof       c00fb7e79bcfa6ea5111a8e281218754d733952219a4fccf5e95f8ec60276bd2
    timing      bc168679523ba040c8ec7841c447a4358e7ef56b71829dddafb0792514d13b7a
    commands    3d47dece2f828960a5aea89e2648af48a047bb3e518c99256cad0f17f94a35eb

## Cross-source coalescing and second four-machine run

ce29e919d60384e0b5327a7d70a414d6596e4ab3 groups ordinary missing
bodies by exact ID on the opted-in domain. One source owns the request,
with immediate fallback on queue pressure and rotation on the existing
repair tick. An already owned request retains its position without a new
send count. Typed successor claims remain separate. Explicit recovery
and decision continuations stay available. Linux reported 17 targeted
passes including recovery and actual non-proposer reopen.

Same Release profile, same stores, new signed inputs from H269, one
submission. All processes exited normally. The four final H273 points
match the independent verifier in all fields. Pending and execution
failures are zero, no critical or ingress trace drops. Client delivery
438 ms, observation 13,031 ms, online verification 485 ms. Total 13,954 ms
or 65.07 independently verified NUAP/s. Heights H270 through H273 held
1, 8, 111 and 788 rows in rounds 0, 0, 0 and 1.

| Host | Queued / received / reused | Requested / served | Ingress checked | Other events |
|---|---|---|---:|---|
| A | 6 / 3 / 3 | 0 / 8 | 908 | 1,576 pending copies, 126 finalized hints |
| B | 3 / 2 / 0 | 31 / 0 | 127 | 143 finalized hints |
| C | 3 / 4 / 3 | 0 / 2 | 908 | none |
| D | 3 / 4 / 4 | 0 / 7 | 908 | none |

B had no ingress event for 638 IDs. Independent block verification
covers all 908. A, C and D each had exactly one ingress check per ID.
B reported 24 SecureReplay, 30 network_time and 3 body_admission rejects.
C reported 176 challenge mismatches, 30 network_time and one vote reject.
D reported three network_time and one vote reject. A reported zero.
No reference-body rejects. These counts do not resolve the cause of
each rejection.

H273 R0 missed its window before substantial candidate computation.
On B, H272 durable ACK to first signature_batch_done took 4,867.564 ms.
From there to local proposal observation took 117.081 ms, including
58.884 ms from body submission to execution completion. On A the
first nil vote preceded receipt of that proposal by about 788 ms,
on D by 1,777 ms. These are within-host differences. The trace cannot
separate inbound delay from verification queueing before batch completion.
In R1 C and D submitted the body about 5 ms after proposal receipt.
B took 9,106.882 ms, then another 3,537.778 ms until execution completion.
B's H270 to H273 durable ACK interval was 24.613 s. It reached the
certified decision without being needed in the winning quorum.

B recorded 320 one-second samples. Across the 26.010 s window from the
last H269 sample before activity to H273 drained, CPU pressure (Linux
PSI some) was 59.83%, I/O 0.63%, memory 0.00%. Top-eight process deltas
as percentages of one core were 62.2 for node37-linux, 49.6 for the
read-bootstrap service, 34.9 for this qualification node, and 9.4 for
the separate V6 joint service. These are sampled lower bounds. No service
was stopped or reprioritized. Contention is measurable. Its causal share
is unknown. B's requests rose from 3 to 31 while at H272. Four-host
requests fell from 111 to 31, served counts from 30 to 17, but proposer
rotation, block sizes, warm-up and load differed. No byte-saving or
causal throughput estimate follows. Retries and unsolicited archive
continuations remain to be distinguished on the wire.

    plan        53c813171be832106d8d9cdd5ab76b2e43f53150ae8b7348eaf3b1df6c77cef9
    index       a1026f2a13599a8bfad7551dc191b0ad81d7000479a63f1b6a310d4f5b9e0940
    proof       d5323068014fc5e2437e41aa2625bdaa0d9d24abb51e35502c3d7ef6948f3d41
    timing      6f7ddf895cc375e3e91cd751648012cc6fc64709871cfadabd6dead0c8e2da57
    commands    7c93952d82b96b30ac9af38324bf883903754dcbe7293ba4549c97366c3c8ee4
    B samples   c7409643b000a03e95be2f43f5507339726df88e3e0daec9e435cf763a9b6785
    H273 root   02162fc6cbc6adca0146e69ec48ed8c49689cfbcf8fbb7d964664712eeda9001
