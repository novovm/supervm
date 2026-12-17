# NUAP and AOEM execution ownership, 2026-12-17

Scope is the no-asset ABCD qualification domain 7875411804. No new
submission, production change, AOEM kernel edit or new execution authority.
This is a partial migration. The production grant transition still uses
a single callback and must not be reported as an algebraic batch.

## Evidence at the boundary

The input is the original e644eda5 run described in
[NOVOVM_ABCD_CREDIT_20261217.md](NOVOVM_ABCD_CREDIT_20261217.md).
The local audit decoded the intent length from bytes 6..8, checked the
NUAP magic, recomputed the domain-separated command ID from the signed
intent, and checked the SHA-256 of every original signed file against
ordered.csv. All 16,384 indices and IDs were unique. Concatenating the
binary 32-byte signed-file hashes in execution order reproduced each of
the 21 orderL16 height files byte for byte. This is offline reconciliation,
not a second signature verification of the entire series.

| Item | Result |
|---|---|
| H247 through H267 signed bytes | 90,324,992 |
| SHA-256 of ordered binary hashes over all heights | a1166e60eb10403a4d0a495ce9420d44af588341ecacf93e872d8b8b88a366c3 |
| H249 R1 | 908 rows, 5,005,804 signed bytes |
| H249 ordered binary hashes | 29,056 bytes, SHA-256 b4e93ddcf4f2ac392d295f7f7d19107ec383d8b34c59f7b79b378d6feb91e60c |
| C crashL16/post.json SHA-256 | c577be3ea1ddd1cbf2387768ec158e9af8c30928e6b6eaf47361cba62c012e2d |

C recorded 16 signature_batch_done events, six local offers, 25 body
submissions, 25 callback entries, 25 completed candidates and 21 durable
decisions. All 25 registered body digests were distinct. H250, H254,
H255 and H256 each had two candidates. Counts of signature batches are
not counts of rows or proof of redundant signatures.

At H255 R0 C received the proposal at 160231 ms on its own elapsed
clock, submitted the body at 161263, entered the callback at 161522,
started tree work at 161747, finished it at 161764, registered at
161884 and durably voted for the value at 161888. At R1 the body digest
changed from 24b6e9b4 to 9f6f679f. C durably decided at 179382 ms.
The callback-to-tree interval includes other work. On A the previous
run recorded a nil vote 2639 ms **before** body submission on A.
Accelerating execution alone cannot recover this missed vote.
No cross-host subtraction or bandwidth attribution is used.

## Source audit and changes

Paths below are relative to crates/novovm-node/src/native_pipeline unless noted.

| Stage | Ownership, findings and remaining work |
|---|---|
| Signing | novovm-protocol/src/uca_application.rs binds canonical intent bytes to purpose and chain. Command ID alone does not bind all public-key and signature bytes. |
| Admission | service/rpc/application.rs keeps checked facts. e645d396 passes local facts through consensus/bodies.rs and pipeline/mod.rs with owner identity, count, byte budget and exact signed-input reattachment. Foreign facts fail. No peer supplies trusted facts. |
| Candidate | pipeline/compute.rs consumes the original checked rows after batch verification on the untrusted path. business/uca_application/batch.rs prepares the plan without decoding and reconstructing checked rows a second time. Canonical serialization still occurs. |
| State | Admission and selection separately inspect current authorization. Execution checks the captured parent again. ReadSeedLease can reuse authenticated material under the exact parent. It cannot turn admission into a perpetual authorization or restore a stale decision. |
| Dependencies | ApplicationGrantBodyV1 merges declared accesses and rejects conflicting grant effects. No change to duplicate rejection, selector binding, replacement order, or consensus order. No new permission to reorder writes. |
| Execution | ApplicationGrantInputV1::finish still traverses checked rows and constructs effects, pages and receipts in Host code. e645d396 reads peak callbacks from the actual session report. The component count and zero GPU fields still describe this path, not sampled device utilization. |
| Propagation | service/rpc/gossip.rs and selected_application_raw still transmit original commands. The compact asset format cannot carry NUAP semantics. The local online verifier hint is not peer availability. A compact path needs ordered signed-byte references, exact missing-row retrieval, retention accounting and canonical full-body checks before voting. No peer wire change here. |
| Voting and publication | consensus/bodies/successor.rs accepts structured APFL/asset inputs for its successor path. NUAP lacks this cross-height shortcut. Preserve the exact parent, plan, full data, QC, durable decision, WAL, anti-equivocation and atomic publication. |
| Independent proof | service/client/operator/online_nuap.rs now records the certified point and plan commitment per block. Reconstruction still requires the original signatures, QC, body and ordered receipt commitment. Historical per-block reports predate this addition. |

## Capability decision

The Windows qualification DLL SHA-256 was
1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50.
Its capability document advertised ML-DSA verification, native transfer,
checked integer V7, composition, dataflow and binary results. The
aoem_execute_ops_wire_v1 entry point was exported. These facts do not
identify an actual GPU dispatch.

AOEM source inspected at 80c1c930 under crates/ffi/aoem-ffi/src.
The generic read/write/add/increment wire in wire_dispatch.rs has physical
version checks. A grant revision is an authenticated logical field.
The native transfer program operates on a different state layout.
uca_authority_wire.rs proves or verifies authority. None of these by
itself implements a full grant transition. Integer V7 can compose
numeric predicates. No complete existing mapping was established for
authenticated identity and selector reads, authorization policy,
prior grant decoding, revocation, successor and phone recovery changes,
canonical page encoding and deterministic state-root effects. This is
a gap in the demonstrated mapping, not proof that a new opcode is required.

A full differential must start from the authenticated parent, independently
derive the grant records and page writes, apply the canonical ordered batch,
compare the new state root and every receipt, and exercise rejected rows
including recovery and revocation with no partial publication. Until then
the detached check below cannot replace the live path.

## Detached V7 check

Use main 77371be8 (includes e645d396 and 0378046c). Build the existing
abcd_witness Release example with iroh-transport, consensus-qualification
and novovm-exec/k13-uca32. Use a new detached copy of a stopped qualification
store, a pinned configuration, the pinned library above and the independently
verified H267 point from the pinned unordered.json. Set NOVOVM_ABCD_GRANT_V7=1
only for that process and leave AOEM_PERSISTENCE_PATH unset. Supply the
existing arguments in order, including the compact JSON point as one argument.

    abcd_witness CONFIG CONFIG_SHA256 DETACHED_COPY LIBRARY_SHA256 HEAD_JSON 249 8533e72fa539fd775eacc8c471c024ed123f531725fd40f3240ff413d592b987

The witness verifies ancestry to the supplied ceiling and checks the
recovered bodies against the certified headers. It batch verifies target
ML-DSA signatures, checks canonical bytes and domain, and rejects duplicate
command IDs. A checked APFLOU01 graph evaluates revision equality, next
revision, u64 range, start/end bounds and expiry in AOEM. The previous
revision comes from the certified receipt. Host code projects protocol
fields and compares canonical receipt bytes and their ordered commitment.
The counted rows exclude five boundary probes (wrong revision, overflow,
too early, exclusive end, expiry). This witness accepts authorization
only. It has no signer, state publication, fallback executor or network.

## Release checks

At e645d396 both Windows and Linux passed the targeted ML-DSA admission
and real authorization/revocation, atomic failure and cold recovery tests.
The first attempts encountered mismatched test and host library lookup
paths. Both hosts used explicit paths to their verified platform runtime
for the reruns. Windows passed six additional NUAP tests and an explicit
reopen test. Linux reported 11 passed and three ignored in the NUAP filter
and a separate non-proposer test passed. Both compiled abcd_online.
These checks are separate from the historical four-machine throughput.

### D Windows result, failed

Release build completed in 166 s. The 43 retained cold-copy files matched.
The run exited 1 after 19.766 s. Integer V7 failed with
aoem_execute_ops_wire_v1 rc=-4, ERROR_DEVICE_LOST, primitive_stage=copy_buffers,
copy_ops=1, copy_size_bytes=711872, lock_queue_wait_us=0, lock_pool_wait_us=0.
D result.err SHA-256 d9c796060e1319fc21530559d7fc7abf27daf16a4b2624ffba27bff67391601e.

The size matches the result layout in AOEM apfl_integer_outcome.rs,
908 × (4 status words + 6 outputs × 32 limbs) × 4 bytes.
The input alone is 697344 bytes. This locates where device loss surfaced,
not which GPU operation caused it. The signed input and archive checks
preceding the V7 call reached that point. The failure aborted verification
before the H267 ceiling comparison, receipt comparison and boundary controls.
No partial proof or throughput is accepted.

D reported RTX 5090 driver 32.0.16.1088. On 2026-12-17 UTC+8,
nvlddmkm event 153 occurred at 12:33:39.209, 41.052 and 45.795.
The error file was written at 12:33:46.154. LiveKernelEvent 141 followed
at 12:33:59.521 with a Blackwell TDR report and WATCHDOG-20261217-1233.dmp.
No WHEA, 117 or Display 4101 was reported in the surrounding five minutes.
Hardware, driver and workload causation remain unresolved. No device
retry, TDR changes, deadline changes or Host substitution were made.

### A Linux result, numerical and receipt differential passed

A built the same 77371be8 Release witness under WSL. The only enumerated
Vulkan device was llvmpipe. This is software Vulkan correctness evidence,
not a hardware GPU performance measurement. The original H267 point matched
in all six fields. The Linux qualification configuration changed only paths.
The 23 cold-copy files matched individually. One invocation exited 0.

| Check | Result |
|---|---|
| Whole witness including archive through H267 | 9.567315 s |
| H249 R1, state version 62407 | 908 canonical signed authorizations |
| ML-DSA batch including verifier creation | 16.571 ms |
| Checked V7 run including wire exchange, excluding resource setup | 19.596 ms |
| Ordered SHA-256 | matches C b4e93ddc above |
| Canonical receipts and ordered commitment | 908 matched, commitment matched |
| Separate predicate boundary probes | 5 matched expected failure columns |
| Recomputed state root | No |

    Linux AOEM  d73e4a2f1ec42f75e7b2356c10779330b1dc902113d290275042d3bf8a06bc33
    program     fd511da27d8e202c44bd8509ee28b77ad543a4341be49e7f5528f77d77cb68af
    block       2cb94539f2512edbe95071dc0754766d41c6452f092ba432c6631053cbe25341
    state root  8f6c01579a7a8dbcded3f0afe865c9563bf19c58c1f6db777f6a31474e2bd69f
    receipts    d78d21f560197e7e907ff25bec75b20b16b6ccab564270b67caed63e50ec7d8c
    decision    5c6a9ed6174f75a77430cfd3febf0d98818426bf6972604c370b03d230e243b4
    result.json 5c7644b130e50d8011bfb21119a753fe9046e9844d658b8753e6ac626fb81ddd

Evidence on A under A-witness-1797482194150/result.json. The root above
is the authenticated header field. The numeric graph did not read parent
grant records or derive a new tree. No end-to-end TPS or recovery gate is
awarded from this offline comparison.
