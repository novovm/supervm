# ABCD online NUAP qualification, 2026-12-16 NZDT

Domain 7875411804, identity-only. Windows A/C/D on a mixed LAN and Linux B over public IPv4 UDP 43171. Same Release node source 25838c6e and original per-seat stores and ML-DSA-65 identities. No cloud rule changes. This does not test private NOV or all-WAN topology.

## Verification boundary

The new abcd_online example (iroh-transport + consensus-qualification) accepts a pinned trust file and the ordered signed inputs of one complete block. Starting from the verified initial parent, the independent process checks the certified header against its previous point, authenticates NUAP inputs with AOEM, reconstructs the plan and compares the ordered receipt commitment. Passing an arbitrary parent without prior verification is not a trust bootstrap. Reused H1 without resubmission. Both C and B served H1. Wrong pin and an H3 input against H2 failed with trust pin mismatch and different NUAP result respectively.

The series script pins the client, verifier, submission configuration, trust and request manifest. It creates an exclusive attempt file before each call. Preserve it even if a call times out. Local progress only triggers a read from B. It cannot establish finality. The summary script checks evidence links and timings, not cryptography. Online verifier SHA256 5ee7ea5f7924cd6a9ce1893c476875050440c0d0920b48d992f175f18340ba2c.

## Series 1

Four hosts overlapped for over 30 minutes including idle time. H2 through H101 took 498.844 s with one new request per block and a fresh verifier for every height. All 100 passed. The four final head objects matched the verified H101 point including decision hash, state root and receipt commitment. Zero execution failures. Idle remained H102/R0.

| Client monotonic interval (ms) | Median | P95 | Max |
| --- | ---: | ---: | ---: |
| Submit through transport delivery report | 141 | 203 | 281 |
| Then wait for local head observation | 2047 | 2188 | 2203 |
| Then public online proof and recording | 2781.5 | 2969 | 3032 |
| End to end | 4984 | 5203 | 5297 |

Includes process, observation and file costs. No inference of pure BFT, cryptography, or execution latency. No throughput claim. The original H1 external 2487.0244 ms included 175.3489 ms submit and 2311.6755 ms status call (2151 ms inside query, overlapping block production).

Series 1 native reject counters A/B/C/D 2/184/371/18. C stayed at 371 across idle samples. These node builds do not have the new breakdown. In a separate short C diagnostic before series 1, all 735 rejects were in the handshake bucket (continuations and full handshakes combined), zero lifecycle rejects. No transaction during that diagnostic. Neither the historical 508 nor series 1 can be retroactively assigned to specific causes.

Private local evidence online1/run100.log SHA256 87e962aab31b13d524c2cfe6bbaa5d547188632d34d105d0ac7cf078391b3137. Recompute from that directory:

```text
python <repo>/scripts/novovm-abcd-series-summary.py series run100.log a092f1f434084b9feb90d1e7ca8b7e5a82aec76d2bb43551f99c812d9ea8a80b 529fbaf4125e2d03c533a389699756762d0775f6594fd196da2be24b01407471
```

## Series 2

A was scheduled for H102/R0 and remained stopped. B/C/D reopened at H101. One new signed request submitted to C, no manual proposal or round edit. Transport report 156 ms, wait for local observation 13640 ms, independent online check via B and recording 2641 ms. Total 16437 ms, strictly under 45000 ms. A restart requested only after verification. This is not R77/R88/R444 coverage.

- H102 block 5c7e605d3b80d57da374be6141a17dfa9858c5c75873a20c7d83d3927fbcb99d
- H102 state ec89fed4a0d7fe4f20aea6e7817f4c431efcc265a246af3aa1363d14c2c028a6
- failover/h102.verified SHA256 b9144245cecb5968c76b60ba212e784aacee893f22c68a6ae138caba12417daf

A observed its original H101 at +1.172 s and H102 head and index at +6.187 s from launch. All four final heads matched the H102 verified point, 102 durable decisions and zero execution failures each. A/B/C/D reported 2/0/448/102 native rejects. Counts remain under investigation.
