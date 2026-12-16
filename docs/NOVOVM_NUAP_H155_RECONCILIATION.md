# NUAP reconciliation at H155

Run `python scripts/novovm-abcd-audit-h155.py <abcd-195f5b95>` on C. Offline only.
The archived index SHA-256 and the one-shot attempt marker match
`790ab1c67bddb24d972c01757f0f207cd464614e9b8cc0010d938d3932f100d9`.
All 4096 input digests and independently recomputed command IDs match the index.
The pinned witness and existing independent verifier report from
[NOVOVM_ABCD_ONLINE_ORDER_20261216](NOVOVM_ABCD_ONLINE_ORDER_20261216.md)
cover 2853 distinct inputs in ten blocks. The four second-window heads match H155.
This audit reuses that proof result. It does not perform fresh ML-DSA or QC verification.

The complement in original input order is local `unknown155.jsonl`, SHA-256
`26e5d6f92c8b575ee82a55ec6919168fcf15394ac00cb19af3c1e0974db0f684`.
Unknown counts in successive groups of 1024 inputs were 0, 0, 219 and 1024.
The 1243 original files total 6852659 bytes. Both metrics equal C1 pending counters.
C1 SHA-256 is `6f75b3c3eecaf43a467b13e4d583760617d883a5fac191eebffaae15ded3797a`.
C1 did not record per-entry IDs. Do not infer exact pool membership, permanent
loss, rejection or permission to resubmit. No historical record was imported.

## Implementation and limits

The resident owner writes a bounded node-local pending checkpoint under the
database directory. A group publishes by synced file replacement. The previous
image is authoritative until rename. Unix also syncs the parent directory.
This is separate from consensus WAL and is not block data. No replicated custody
or Windows power-loss guarantee is claimed. Transport delivery remains distinct
from a locally checkpointed Received query and independent finality. Mixed pool
restart guarantees remain false. Reopen waits for archive projection, filters
known finalized commands and uses normal signature, current-root and selection
checks. Corrupt images or failed storage reads fail closed. Full pending image
rewrites can amplify writes and block the poll owner. Measure before rollout.

The qualification client retains pinned inputs and an exclusive attempt before
submission. Use --reconcile for read-only full proof and --observe-seconds for
a longer observation budget. The pass clock remains strictly under 45 seconds.
Partial proof is unresolved. No submission retry is part of reconciliation.

## Evidence and open gates

- Windows cargo check of node library, tests and abcd_online with iroh-transport
  and consensus-qualification passed before adding the second test-only case.
  A full cargo test build was stopped for low space.
- Focused rustc test harness linked cached protocol libraries and exercised only
  journal encoding, file replacement and load, outside the node. Two tests passed.
  Real signed inputs, abandoned temporary file, wrong domain, duplicate command,
  empty replacement and truncation were checked. With NOVOVM_NUAP_SAMPLE_DIR
  pointing at load4096 and NOVOVM_NUAP_INDICES containing one zero-based index
  from each unknown file, the writer exited with code 73 without Rust destructors.
  All 1243 bytestrings and command IDs matched after reopen. Single debug run,
  123068 us replace and 171050 us load, excluding signing, verification and RPC.
- Client subprocess fault injection with two real files exercised timeout,
  second submission refusal, read-only resume selection and altered file rejection.
  No live submission or query. Full service restart, fault during a write,
  duplicate terminal effects and four-host performance remain unqualified.
- C1 recorded 47 signature batches, 8067 checked rows and 461 rejected rows
  across the whole process. Not unique counts. Stage profiling was off.
  Existing 1024 observation time 29485 ms includes polling and drain. Enable
  NOVOVM_PROFILE_STAGES=1 for nuap_admission_poll, nuap_selection_poll,
  nuap_state_wait and nuap_checkpoint. Ticket lifetime includes scheduling
  delays and interrupted reads. Timings overlap. No new TPS claim.
