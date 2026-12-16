# ABCD same-source NUAP comparison, 2026-12-17 NZDT

Release 65fd220fe273677be9c02e4675beff2f9f0dfe0e with iroh-transport, consensus-qualification and novovm-exec/k13-uca32. Independent Windows and Linux builds for the same existing qualification domain 7875411804. No protocol changes, new issuance, old H155 retries or edits to stores. Old ctl and AOEM pins retained. The staged plan only describes inputs, not certification.

## Full pending journal, process loss

Only C ran during initial admission. The controller checked the full journal against every new command and signed byte digest and terminated only the tracked qualification child, then verified the journal again before reopening. Each load was submitted once. A delivery deadline on 4096 left an unknown client outcome, not permission to resend. Authenticated body order, QC, receipt commitments and exact-set checks used abcd_online --unordered.

| C sample | 1024 old | 1024 new | 4096 old | 4096 new |
|---|---:|---:|---:|---:|
| Accepted set checked and child gone, seconds |20.515|12.453|99.391|52.750|
| Initial admission state waits |17428|9856|69678|39804|
| Replay complete, seconds |see earlier report|17.578|62.984|55.656|
| Recovery waits |55596|39228|397278|152971|
| Waits per command |54.29|38.31|96.99|37.35|
| Cumulative wait seconds |11.143|7.171|120.602|24.831|
| Node read calls |56028|39449|399205|154668|
| Node read seconds |5.389|2.071|47.081|5.515|
| Admission poll seconds |2.362|8.264|37.672|20.624|
| Selection poll seconds (rounded) |5.24|3.10|31.49|18.92|
| Reopen to indexed drain, seconds |49.532|29.922|228.562|122.140|
| Reopen to verified, seconds |53.297|33.875|242.828|132.359|
| Attempt through verification including coordination, seconds |109.062|83.016|354.938|194.688|

Only the new 1024 reopen interval passes strict <45 s. Neither full attempt passes. One run per size. Different parents, proposer rotation, tree size, peer startup and competing load preclude a causal speedup estimate. Profiles overlap. No NUAP hit/miss counters in this release. UCA query seed_nodes does not measure these reads. Admission and selection share the same wait span. Replay and selection overlap, so assigning all waits before replay completion to replay would be incorrect. CPU sampling on C through drain averaged 61.6% and 42.1%, peaks 99% and 100%. A separate compute task consumed about 13 logical CPUs during 4096 admission. B had load average over 3 on two vCPUs. No competing service was stopped.

H167–168 carried 908 and 116 commands. H169–173 carried 908/908/908/908/464. For 4096 the first committed head appeared at +40.140 s during replay. The second at +56.515 s. The third at +78.765 s. Six round advances across these five heights. C detail sampling started during H170. H170/R0, H171/R0, H172/R0, H172/R1 and H173/R0 all showed proposal timeout and nil precommit quorum. C was local proposer at H172/R0 with no observed local proposal before timeout. D reported a local proposal at H171/R0 yet C timed out. A recorded local proposals at H169/R1, H172/R2 and H173/R1. Distinguish preparation from propagation and processing. There is no per-peer proposal send/receive trace proving where each timeout started. See scripts/novovm-abcd-recovery-windows.py for sampled transitions. Unindexed publication samples are excluded. The observations are not exact time spent preparing proposals.

Offline accounting first rejected the 4096 journal when reconstructed in file order. The four 1024-row groups in order 0,1,3,2 reproduce the exact SHA-256 captured before and after termination. The audit now permits an explicit full permutation, checked separately from certified execution order. Both sets (5120 distinct commands) passed and exclude the 1243 H155 IDs. B's first live 1024 progress copy ended with extra braces during a writer update. Only the post-exit JSON was used. B lagged at H171 with 994 pending while C was already at H173; its final H173 head and index agreed. C received 517 rejected gossip inputs, A 1512. D counted 20 network-time, 4 vote, 6 SecureReplay and 2 ObjectAck rejections. No inference that all rejections are benign.

## Partial finality interruption

Two offline load preparations at the same start height overlapped in command IDs. The preflight caught this before submission. Neither was used. A distinct signed 2048-command set (generator label smoke) was checked against all previous sets. The label changes deterministic application IDs, not the protocol. C first accepted all 2048 alone at H173. Peers then joined. The controller killed only the tracked C process after H174 was indexed and the journal contracted. After exit the checksummed journal contained 1336 distinct original signed inputs. Its complement of 712 independently verified against H174 and the saved pre-crash head. C reopened without manual intervention. Unlike the full-pending test, peers could assist catch-up here.

Indexed drain +22.531 s. First verification failed at +29.734 s (native query deadline, no fresh node observation). One read-only verification retry completed at +43.359 s from reopen. Preserve the original failure. No resubmission. Independent verification covered H174–178 with 712,69,1,908,358 ordered receipts and state version delta 2048. This was process termination after a completed checkpoint, not a power cut or interrupted journal write.

## Separate fault-free load window

After all hosts indexed H178, a fresh 4096-command signed load was submitted once to the warm four-host group. No injected fault or restart within the timed interval. This is a finite batch, not a sustained soak. The script's 4.609 s submit phase returned unknown (delivery deadline), 110.672 s for observation, 9.672 s verification, 124.953 s overall or **32.78 observed independently verified transactions/s**. Gate failed and stage exited 1. No resend. The proof covered H179–188 (1,7,1,204,195,541,908,908,908,423). Across all four new workloads 11264 distinct signed commands matched the exact-set proofs with the corresponding version increases and no H155 overlap.

The independent sampler began before stage preparation. H184 first seen at +11.860 s and H185 at +77.125 s, a 65.265 s gap (52.2% of the stage duration). C reported 3147 pending at +22.719 s and H185 progressed to R3. B sampled only 213 pending while at H184. D recorded 2517 at H185/R2. Unsynchronized samples show unequal pool progress, not packet-loss counts. H186 and H187 also reached R1. Only 0.155 s in header retrieval/QC and 8.687 s in body fetch/decode within verification.

C progress deltas across the warm window: 12312 checked rows for 4096 unique commands, 10570 verified gossip inputs and 1742 rejected inputs. See service/rpc/admission.rs finish_admission for checked_rows. These are aggregate counters, not per-ID execution counts. The repair path reserved 12468 input rows (235 batches), not evidence of remote delivery. 6913 backpressured polls, 3 expired sends. 224763 NUAP state waits (20.461 s), 227492 node reads (6.814 s), admission polling 21.017 s, selection polling 17.954 s, checkpoints 0.151 s and metadata writes 0.245 s. A substantial reduction in recovery I/O did not resolve repeated admission, proposal timing or propagation. No change to AOEM, cryptographic checks, timeouts or scheduling parameters.

## Local receipts

Under %LOCALAPPDATA%/NOVOVM/abcd-65fd220f. Recovery window analysis uses timeline.jsonl plus optional rounds.jsonl. Missing flags mean no detail sample. Negative controls rejected both a repeated index and an incorrect but complete journal permutation. Raw signed payloads are not included in Git.

### crash1024

- index.jsonl `77d9ef1cfa40a445748c70211be36211252e536d83a7e9279217538d153f2964`
- fault.json `620b8b8967601028e60edd7704356daac0dd8ad3f7cb913171012a19f9397baf`
- audit-final.csv `b66c5e05412322d798bdb9cf3102c63b098cfa8af3b610e99d5992e520c8767e`
- timeline.jsonl `490e60d0579a64800c3e029419943798f66bba376825814aae32f2b977aa2e83`
- reconcile-1797457036142877100.json `87f1a4d44a3946ae21629785b7ddc06d2063106a66b30b80bb82fcf6f0a0b8d9`
- journal at exit `6f4bed5f0ee3c4e528594913e32c4b6e55cd23a13aa35d61d8d3a4cbd8fd9aee`

### crash4096

- index.jsonl `2bb1e2bfd604958bdf923d0d6e76386b5d4916a2be80be43a2a40426eea82c35`
- fault.json `5da8c19fb71203eb5fa7da5d2bf3338a5198405ddbe4ac12aaa34e5f61280dd1`
- audit-final.csv `1bfe5240f63fd72598242b4b5ebbcaa70b8dbe9d39ad381635c1ccd336f0c26b`
- timeline.jsonl `82b172f30c8a162688ac61eb6462420369965ef26c587c463f5b7d06d092972d`
- rounds.jsonl `e40e80362281149a97dc457e3728fdc034a259cbacbea6a1b704c3b250fc9332`
- order.json `5fd3be06cc710089e9eefc76a6084c2b439a1a7c1d90b1a459e04ddcfac0c4f8`
- reconcile-1797457394455671100.json `bd9a30b785f91becff97d9c154b94a02af1a45dcda9106ee271653299f65764d`
- journal at exit `aa0466fd18f3be2859390297065245ed451ed4692ffd81b2abae19584935b111`

### crashMid

- index.jsonl `25b1c6c55eac5eaa49f679287165d89a933e15dec4f543d82e8fea09c62b48e0`
- fault.json `e5dc6836131415716bd89cc2962c37d8a02ee8a67c65689aaf62108830f35d56`
- suffix.json `96bc06ba88761be93f14a8e271331011724edab258e4a7c56d72e79ec048e053`
- prefix-proof.json `4c2ad51fbd7d993e74c6b5960c68c0199702d66c265677f72fa8ca140e495d21`
- timeline.jsonl `93b0d1e67323d7233ad5806a0d929f02207dd9b2cad68a6f69a40996764f5efd`
- reconcile-1797457793818181400.json `2c9200a0ea325ecbe3c58c76826a33caadcfde36950fe600a52bf7f5af46356c`
- journal at exit `b70b21478f2b6117bc8a663e6fde75f5e41bab2c7ac9b54b06ead89592474442`

### crashFlow

- index.jsonl `1fd0375501caf86098ae123b97eb1ea3c97028f45874f7dc7cc063846d5fc06a`
- timing.json `28074b9bd548ab1eb6c0ca800443ef21063eea72cb7f5b02b9d970337cefb5cd`
- load.jsonl `afedb62caace797c1d7bdcd1c873ebfd9df7ff3e037ebb674b358b8dddd56789`
- unordered.json `c24ab87badc2c0ea960c17e31d99662938de14c4b0e59f2fef91266383e3c342`

### Release and final head

- preflight.json `e960dfce60a178eeb102baecabeb07f42d3e8736954fbc6eda68d7669566faf2`
- novovm-node.exe `13d1dea956c210ce884abc312d0e8b29a129971b7a4a96004fdb1d9fc7184f4c`
- abcd_online.exe `9023bb83d041200ab3b7485f3d895666e440d71ef18df659afceb575a4578f02`
- novovm-node `c977180fd16790c3f8edf61292bebe04cf31053b8b8d4270919b14e9f8fcb111`
- build-manifest.json `69b636ce18cf58a13aa748f1c21aaedc92c7c16ac624878a45f434135386519c`
- recoverMid.json `32ddd7aedd05509faccf45a319f120b359813d5634f32e06ffd1cf72383b24fc`
- BMid.json `228863dfec0dc6be2c74c10cb20c6d5ee96984b8aaf8bf0e3324290c16a0fb4e`
- H188 block `7bea954bcf1db9d38f536c484733c186983cd95139e8538220de00a5feda927f`
- State root `b3f84d3ad71ee1109e5f333b03a677c568fbe6838f270d92561994ff35fe6723`
- A final progress `178bb15afe899b71bf42c797ec33d425dadee1276c1c310c3f70b9477ac7eeed`
- D final progress `0b9c343adc00f0ec0a97c23d7b918c4dd6eabb5e014618d06392aa48de87f2b8`

A, B, C and D all reported the H188 head above, pending zero and no execution failure. D independently observed 64.979 seconds at H185. A sampled its own H185/R1 proposal and all four observed rounds R0 through R3. The last successful round does not establish why the earlier proposal did not finalize.
