# Four physical seats, first NUAP finality, 2026-12-16

The four initialized 25838c6e Release seats reopened chain 7875411804.
Windows A/C/D communicated locally with each other and over public IPv4
with Linux B using native authenticated UDP. B temporarily used an idle
previously permitted NOVONET port. No security group, firewall or service
configuration was changed. All four bounded processes exited and released
their ports. This was a no-asset qualification, with no production H0.

C was not the proposer. A separate protected nonvalidator client on C
sent one smoke-v2 authorization to C over loopback, once, at
2026-12-15T16:39:50.7256698Z (start marker). B returned Finalized
over the public path. Stopwatch from just before invoking the submit CLI
through delivery response was 0.1753489 s, through the first status
response 2.4870244 s. These are client observations, not block intervals.

All seats persisted one decision and reached H2/R0 with zero execution
failures. H1/R0 position 0 matched on all four. Final native rejection
counts A/B/C/D were 1/4/508/65. Causes are unresolved.

- Request SHA256 2bf7601f93f3b7fc867ca0a9b407fbcbfcd31fe039959b7a6dbdcb3794c51ba7
- Block bda5014da7f6e85f74d9928b99e70fe367e91b7405a23f45f6af0c6564f593c7
- State 7a7d20c4934ddcf2fb4eb17feba8943bb3dcc9019975030611b12867d2e410da
- Receipt commitment 0ad733f4ead17e140ce44a4c38bbcaead6aebceb76b5d2005a136f954862faf8
- Decision ac473ec43fde67dda7e2ac53d3c91b623fd7284ecb4f1047c69f1cbd33edef15

After C exited normally, scripts/novovm-abcd-verify.py invoked the
separate Windows Release abcd_witness on a detached copy. Certificate,
candidate, request signature and full receipt matched. Changing the
observed revision failed comparison. Repeating a seat path was rejected.
The offline check including process launch took 203 ms excluding the wait
and copy. The submission-to-independent-verification interval exceeded
45 s. No claim of online latency, four signatures, payment or TPS.

Local evidence SHA256, excluding private inputs

- A 61bc002b16e13b1fae903b185977cf9dcb28847dae5d3301a2d99ff934702767
- B d6a693e625683065c9fd5c42cd7890f66d7db403e72ead36b8ae94a8eec9f403
- C 9b2b8d902ed54a19f9f010c245643059359e4b6c2bd81ac7be5c5180c0d27aaa
- D d35182799156a5d7ee35ca38dbd6e0fb09aca68db0f046961b1a524bbeb5b045
- Witness ccee1c4cceffe022fbdd1d24434a2da186d45f3f6e45315b9928084fa3eb3a72
- Result 36ba50eb6c34c5f508984e31aa339f00aca479cc5ff723c5575b84f93ad1f537
