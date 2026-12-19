# H360 isolated NUAP qualification attempt, 2026-12-19

**Blocked before first submit.** No new finality rate, coverage result or four-host pass. Chain 7875411804 only. The historical 908 outstanding commands were not submitted. The previous [aa1fe042 baseline](NOVOVM_NUAP_AA1FE042_20261219.md) remains the last measured run.

## Evidence and scope

The prior 4096-command join measured 25 checks before B's first body submission at the corresponding height, 64 later, 355 finalized hints and 3652 IDs absent from B admission. B's NVINPUT1 repair-kind receive counters contained 1990 new, 12023 duplicate and 2222 history frames. Duplicate plus history is 14245/16235. History can include probes after completion. Neither these aggregates nor per-command timestamps identify each fragment's ACK or establish a single cause of all excess traffic.

In 0359da15 the existing sender probe path also covers early repair retries during initial transmission. With an unchanged gap, advancing ACK epoch alone cannot reset the progress counter. First repair and periodic full repair remain. The regression exercises a three-fragment gap with an unconfirmed tail and observes 3, 3, 1, 3 repair-kind frames. The first test vector exceeded one ACK window and was rejected. Test-only correction 798029b4 uses a valid window. Windows targeted sender tests 38 passed, Linux 37 passed on a 0359da15 copy with the corrected test file. Windows default package test failed compiling relay examples with missing iroh.

UdpTransport previously reported a configured request without applying it. It now sets the receive buffer on the owning socket when larger than the default and records OS readback. B's UDP 43171 sample showed rb425984 versus rb212992 previously. B's rmem_max was 212992. No host-wide tuning. This observation is from startup, not a load test.

## Release and cold open

A built Linux and D built Windows at 0359da15484704675a5845d0f4a465db60453a69. Rechecked all five Linux and six Windows files. Manifest SHA-256 values

- Linux 584e132dc1e352796c534a97ebcf51ab68c0da7b0dc00798961be7abe78ef415
- Windows ea6ae2581ed5c40bdd1f1d2ff7d9aa6df54271094eacc8abb1781fe0b1de5f81
- Shared preflight db77a9224f662b7f535a0d871f7b78474195772053f48349cba1d4b6220fe856

A and D authenticated each other and exited at indexed H360 with zero business pending and zero execution failures. Final native pending counts were 2 and 4. D restored both qualification ACLs. C's initial launcher rejected a precreated order directory before node launch. After correcting the staging directory, three C opens and the first two B opens reported journal opening timeout with no signer activated. B's third launch returned a PID, then SSH banner exchange failed. No B indexed observation returned. Do not assume the B process exited or restart it without checking.

Local evidence in D:/Temp/abcd-0359da15-live. H361/index.jsonl holds 908 new inputs, SHA-256 1291591dff4a79c545a23ad13246459bdb92b55f38039267b60c0c677f70d1df. No stage.attempt. No 4096 stage. No modification to production services, AOEM kernel, signing rules, timeouts or 45 s acceptance conditions.
