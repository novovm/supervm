# ABCD online NUAP qualification — 2026-12-16

Source 195f5b95c739f338deccc0b1bc5e02ea5b7f534b. Build hosts D (Windows x64, MSVC) and A (WSL Linux x64), Rust 1.100.1 Release locked offline, iroh-transport,consensus-qualification,novovm-exec/k13-uca32. Existing domain 7875411804, H136, original per-host stores, identities, AOEM and pinned initialization-only ctl. B UDP 43171. Plan SHA256 3c100e9935ea637f5c9b4ffa9c31b1b7b763e6597922a297c7cc794386260b9a. Windows and Linux SHA256SUMS digests respectively 4fb7dc95114cbde77eb6bf54e8a551ffcf52defa25fac8f114e57144b177fd55 and b99fd2d451037fe2841cddaaeb6a2103fb76e4beb42f4b32b7165cee9307b09e.

B rejected a partial upload in preflight. Full transfer, hash and preflight passed. First startup failed closed without owner credential directory. Existing protected directory supplied to the next invocation. Default nice 0, ionice none. B load average 2.57 before and 3.98 during the second stage on two vCPUs. No exclusive CPU reservation. Windows LAN plus cloud Linux, not four WAN sites.

## C external client, online body order, independent process

Only C grants its QA transport reader H137–392 for one hour. Closed public reads. All times in milliseconds unless stated. No additional transaction submissions after unknown outcome.

- 1024 unique signed grants, H137–145: 1,21,21,22,1,276,192,201,289. Single stage from submission through independent verification 33547 (30.5243 observed TPS). Submission process 875 (native delivery 365.885), observation 29485, verification process 3187. Verification subtotals: header wait 103.747, QC 2.691, body fetch/decode 2524.172, input/plan/receipts 216.492. Header wait excludes overlapped prefetch. Observation includes polling and pending queue drain, not pure consensus. No WAN verifier speedup inferred from a local verifier.
- 4096 fresh signed grants: delivery deadline unknown, submission process 4719. Full proof read unavailable. Failed, no timed TPS. No 16384 or 65536 run. In the bounded foreground window C drained at H155 with 1243 pending, 4 expired sends, 461 rejected gossip inputs. H146–155: 1,1,6,1,92,1,27,908,908,908. Detached order extracted from a cold C copy with the existing witness. 2853 unique members matched. Reopened C, independently verified that subset online in 6572.038 ms internal time. The other 1243 lacked finality evidence and were absent from the reopened C pending pool. Volatile retention plus finite process window matters. Do not infer loss location or silently retry.
- A/C/D ended at H155, B at H154. Initial run handshake detail counters zero on all four. C rejects: 25 network time, 2 body admission, 2 votes, 1 object ACK. B: 23 network time, 12 body admission, 2 votes. On reopen B reached H155, recording 17 flight conflicts and 10 secure replay rejects during catchup. FlightConflict combines different commitments on the same source/transfer and incompatible PART expiry. No proof which branch fired. No security changes.

Evidence under C LocalAppData NOVOVM/abcd-195f5b95, SHA-256:

- load1024/timing.json dcc57c2b72472b414325379548fb1b45b0dbc1062f34066fd150346b2170233a
- load1024/unordered.json ff65952e0398d014912ba3c9db5f7fa3ec2c964405917662d17a26fc2f268d00
- witness155.json 69137076d243ca76e554a04513520bb7d892d553ec92ad1078c6eb868e84db32
- load4096/read-1797389760860791100.json a98097f31b5e6074f3dd15ae6966cbdbda2922de64c769536706008de6148a7e

Second existing window (A/D 120 s, B/C 135 s) completed at H155, next H156 R3, pending 0 and execution failures 0 on all four. All four drained points equal the independently verified subset point, block b9a7c02c30bd6b895e5827271339676e8d2a37ecbc25dec260cdf677d66a8114. First window was bounded at C/A/D 240 s, B 200 s with staggered starts. The 4096 stage began with less than two minutes of overlap remaining. For the next run allow substantially more drain time independently of the 45 s pass/fail clock. Reconcile by original command digest before any decision on unresolved inputs.
