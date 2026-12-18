# NUAP effects and qualification drain, 2026-12-19

## B resource isolation

The operator authorized a normal drain only after checking that the obsolete test was unused. Verified the session scope, exact executable, PID file, Linux foreground signal handler and chain. The old job was node37-linux (PID 3829776, UDP 47292, chain 7299669739), unrelated to ABCD (UDP 43171, chain 7875411804). A reported the previous authentication to B was about 146 hours old. B had two peers without a session and a third whose last authentication was over 117 hours old. No TCP session, receipt query, pending business or active recovery was observed. At H17, waiting for H18 R362, the tick count advanced from 121785127 to 121786476 while connection failures advanced from 508443 to 508450. Its launcher supplied no lifetime limit.

One pidfd SIGTERM entered the native foreground drain. The exact drained marker, summary, unchanged head, zero pending transactions and release of the socket were checked. Ten outstanding network deliveries were still reported. They are not confirmed deliveries. The production validator and read bootstrap remained active. No force kill, production restart, database or credential changes.

- Executable SHA-256 `6b2fc21dbd84c781cb531b0ad7ea47e1352a63da8822f6d9caee1226a66d1ed7`
- qual37-summary.json SHA-256 `e17b03c9393dd768222ccbf898a4bf2bddf265c885df7177f06a94481a4d3513`

## Execution boundary

aff97181b3a3a195cde3be3aec71d03bfdbce804 runs the production grant computation as one integer graph over all verified effects. Eleven inputs yield status, successor revision, tombstone, start and expiry. The graph selects the authenticated previous validity period on revoke and enforces replacement activation. An additional program runs only for phone recovery replacements, compares both 128-bit halves of the reference with explicit presence and selects the successor. It has a separate resident slot. No AOEM implementation change.

NOVOVM still enforces identity, ownership, validation of admissible signed operations and current phone authority. It maps actions and encodes ordered records, pages and receipts. Canonical protocol identifiers and admission checks remain in Host code. No claim of a completely Host-free lifecycle. No proof of a speedup from the larger graph in isolation.

The detached witness validates the pinned manifest without checking the existence of two signing files it never opens. Node and initializer validation continue to require protected signing and transport files. The frozen library pins from [the earlier replay](NOVOVM_NUAP_RESIDENT_20261219.md) were retained across both platforms. No new signing authority was created.

## Timing and controls

Times in milliseconds except the last column. The independent six-input predicate check is timed separately from the actual eleven-input executor. Its program digest does not identify the larger executor. Both executor calls receive fresh verified captures. They do not include input acquisition, quorum voting, publication or network latency. A used a pinned H267 archive and the other seats H273. All target the same H249 on H248.

| Build, machine | Detached predicates | First executor | Resident executor | Whole process s |
| --- | ---: | ---: | ---: | ---: |
| bd3cff1a B before drain | 87.951 | 4026.895 | 1727.495 | 123.912 |
| bd3cff1a B after drain | 87.660 | 3555.599 | 938.625 | 80.369 |
| aff97181 B after drain | 54.713 | 3011.372 | 932.696 | 72.814 |
| aff97181 A Linux | 23.087 | 983.142 | 190.363 | 12.426 |
| aff97181 C Windows | 21180.963 | 24888.272 | 453.459 | 97.234 |
| aff97181 D Windows | 26.284 | 282.654 | 219.999 | 17.391 |

C reopened the previously verified detached H273 working copy after pinning its 23 files. It used the same isolated non-admin CPU Vulkan setup described in the earlier report. No node used that driver for signing. All non-timing fields matched the prior output on C, including 908 distinct ordered request digests. Cold and warm archive times are not comparable between hosts.

The baseline B before/after comparison kept the same executable, library, input pin and storage location. Signature time went from 166.173 to 90.778 ms and parent acquisition from 2404.636 to 1664.279 ms. Detached V7 time barely changed. Whole-process wall time includes opening and validating history. These single samples are sensitive to cache and scheduler effects. They cannot attribute a specific proposal timeout to the other job.

## Results and limitations

- H249 contained 908 signed requests. Ordered SHA-256 b4e93ddcf4f2ac392d295f7f7d19107ec383d8b34c59f7b79b378d6feb91e60c, state root 8f6c01579a7a8dbcded3f0afe865c9563bf19c58c1f6db777f6a31474e2bd69f, receipt commitment d78d21f560197e7e907ff25bec75b20b16b6ccab564270b67caed63e50ec7d8c. The H248 authenticated parent supplies the prior records. Archived receipts provide comparison only.
- Windows on D passed the negative control (absent ICD, -9) and enumerated only the signed AMD integrated adapter with shaderInt64 under a non-elevated process. The witness loaded amdvlk64.dll. The 5090 was not retried. WATCHDOG 0x141 in nvlddmkm.sys is a failure signature, not a confirmed hardware diagnosis. The elevated loader cannot rely on the same [environment filters](https://github.com/KhronosGroup/Vulkan-Loader/blob/v1.4.341/loader/loader_environment.c#L138-L148). D's original signing and transport custody remain restricted. No access or driver change was made.
- A Linux ran 21 focused regressions successfully. The test-only 1e9dee05 full-width reference and action boundary run passed separately with the actual AOEM runtime, including reused program handles and changed inputs. The persistent authorization test requires a separately qualified proof component. The frozen execution library alone was not substituted for that requirement.
- B used CPU Vulkan. No new transaction was sent. The 45-second test still requires a single submission and independent verification on a live quorum. The online 908 and 4096 gates, subsequent 16384 and 65536 stages, and 10000 independently finalized TPS remain open.

## SHA-256 evidence

| Artifact | SHA-256 |
| --- | --- |
| Windows six-file SHA256SUMS checked on C | 851c99e98659c645d52944f5a96a2a5bc413faf2544821bc08d1dcad931c53f0 |
| Windows abcd_witness.exe | 9b8d61a40928aedea49a851140104ab616ee6699b4d00cbbbdccd49a61afd819 |
| Linux abcd_witness | 81a19e2739423fb1c39392a9375919cd6edf74fa10c5ecd6f86841314ce19e26 |
| A H249 | 4975f351d93c2f3207e4b85be388c1c7d5d252be36d3e61fc3fae321397123c9 |
| B bd3cff1a after drain | 68f61dd52f427124838be718da35fbe573e62d7bc8917c69fdbed33c6feaf07c |
| B aff97181 after drain | 797d9ba12360da80e033176274956e3eb3d1175cba4b710b20c64f31e6351718 |
| D receipt.json | 9b61144aa391f98cb725114909106ad37a26ee6263e540240843ef5ee7ca102c |
| C aff-result.json | 927ab4c9210e8349a88c2332f9ae3ac4b489c8c637d23c2944471379f1bce767 |
