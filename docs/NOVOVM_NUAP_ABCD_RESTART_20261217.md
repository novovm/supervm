# ABCD NUAP crash recovery, 2026-12-17 NZDT

Qualification domain 7875411804, existing databases, Release 5e246848 on A/C/D Windows and B Linux. Independent ML-DSA-65 verification. No asset operations. No original H155 unknown command was retried. No round or database edits.

## Fault boundary

One client attempt per set. Only C was running during submission. This prevents a peer copy or an already committed block from masking a lost acceptance. After checking every command and signed digest against the checksummed pending journal, the harness killed only C's tracked qualification child (33748 then 38432), checked the unchanged journal again and reopened existing stores. A/B/D joined for recovery. This tests abrupt loss of the accepting process with every command outstanding, not power loss, loss of disk or interruption inside a journal write. It does not test a mixed already-finalized prefix at crash time.

The 4096 delivery deadline returned unknown after 4.781 s. The original attempt continued at C. No retry. The 1024 submit process took 0.328 s. Durable pending sets were confirmed at +20.515 and +99.391 s respectively (includes observer and audit overhead). The time gate was not used to kill recovery.

| Commands | Certified heights and rows | C restart to indexed drain | Through independent check from restart | Full attempt including outage and coordination | <45 s |
|---|---|---:|---:|---:|---|
|1024|157–161 / 1,271,104,1,647|49.532 s|53.297 s|109.062 s|fail|
|4096|162–166 / 908,908,908,908,464|228.562 s|242.828 s|354.938 s|fail|

A/B/C/D reached the same block hash and state root with zero pending and zero execution failures. A first B snapshot at H165 with 71 pending failed reconciliation. Later B automatically indexed H166, confirmed again on exit. A reported 3895 gossip input rejections and D 2379 native message rejections for the larger run. Those counts are not classified. Speculative execution batches are not committed effects.

The independent online verifier consumed each exact signed digest once from certified bodies in actual order, checked signatures, parent chain, QC, execution plan and ordered receipts and required an empty expected set. State versions 9245 → 10269 → 14365. Both command sets were disjoint, also disjoint from all 1243 archived H155 unknown IDs. CSVs link each input to its reconstructed journal and exact-set proof, not a claimed per-row position. The Python audit is offline accounting over pinned results, not a second cryptographic verifier.

## Where time went

Historical 30.52 TPS on 195f5b95 includes 0.875 s submit, 29.485 s observation/drain, 3.187 s external verification. No per-stage trace for that exact interval. No flush/compaction overlap found in C's retained RocksDB log (first flush +81.678 s, compaction +121.253 s). This does not rule out WAL latency. Do not assign a unique historical cause from new runs.

C recovery profiles below are cumulative, overlapping across workers, including idle sampling through exit. Do not sum spans or equate them with disk service time.

| Rows | NUAP state wait count / seconds | Node read calls / seconds | Admission / selection poll seconds | NUAP checkpoint / metadata write seconds | Verifier internal / body fetch and decode seconds |
|---|---|---|---|---|---|
|1024|55596 / 11.143|56028 / 5.389|2.362 / 5.240|0.035 / 0.087|2.782 / 2.302|
|4096|397278 / 120.602|399205 / 47.081|37.672 / 31.494|0.146 / 0.236|12.780 / 11.351|

Before crash, state waits were 17428 and 69678 (about 17 per command). On recovery these became 54 and 97 per command. At 4096, replay finished at +62.984 s during R2, H162 was observed at +112.015 after entering R4 and H163 at +173.250 after entering R3. The first two blocks took 76% of observation time despite both being full. Repeated asynchronous tree traversal, scheduling and missed proposal windows warrant a controlled same-load comparison. C had competing compute (~18 logical cores observed during admission). No clean steady-state TPS estimate from these faults. Current main's same-parent read reuse is not in these binaries.

## SHA-256 records

Local evidence under %LOCALAPPDATA%/NOVOVM/abcd-5e246848/crash{1024,4096}. Use scripts/novovm-abcd-audit-restart.py --help. Retain outbox, fault record, progress, original signed files and trusted pins separately. Ordered by increasing load.

### 1024

- config `960679deb3ab9aee23187581e88bbc483050c0fce09db8cb0c672b6827bda393`
- index `4cdfeba8bbe9fa4ee878bec5bf9291f343a0ced9f712fb52591516329942442e`
- trust `93a5667df913f01b53bb947f110457d6170c94a2962066d0676185ffdd0d63bd`
- journal `148f4328c004718124f92f94ecd9f6995c6b67dbb27f7deb1eb6f475ba30c7b7`
- block `231f2396e88fc42c2be5093b4507ed8a952110eaeddabaf38643632810bff4f3`
- state root `49cbd334a3789648bdf4e685dafcf04d0893515270d205958ca4630991e3dabe`
- reconcile-1797452044066366300.json `983df6d4cb5b5044f9ccfb4f36186f2cfb5f58d695ef2cd3448c3f9fc031810f`
- audit.csv `f54c9776573050d6058d5fbf341e62a5660530088ba66df2d36477f190f3ed28`
- timeline.jsonl `9501483629144250b5b669f797ec42807cf227c9a31706655de4d69e556a4d95`
- recover1024.json `457041063d7fbf44f3f674de647587e0f928e4ba92385ad1d07d3ddfff2e2cb2`
- B1024.json `f183288f1c4e0c4fa4eebcd6dabe50a5f62c09698f4a9d967ab039cca8e9b7e1`

### 4096

- config `90eae2252c01d1180544127e01a9e9223606b5d9a53740d6392b4e73f0559383`
- index `2f1a4dd812b3c233d33337bdc1da6c3eb41795ec36bd21316c89646f798537d8`
- trust `ad6109e5417b5929388ffecaaafad1b6a4fe4e5b823ddb19a849cb35c51ca42a`
- journal `260306f73a70a395e3f61865c03df17465735cfbfd83d69466f030a79879409f`
- block `adc93704d8c6a3eab193c44468683a4900fb75668ceada71e59d08c236706a54`
- state root `53c1dfa108e0855c6181996a366049dad21773b095b344f9bb55596e5f0ca5f4`
- reconcile-1797452550020296400.json `72288572f1f6a168805f5492f778b56b003a4aeb38238ca59ffb588ee4fa3518`
- audit.csv `6deae0c0ebaee4df107146392394d8ec80a9448e2224a76ddf737747b09e1f5a`
- timeline.jsonl `0b7eda3a86eb64d9441b23f47893eb6d50c78b920af1269dd4c8a735cfc92638`
- recover4096.json `f0b08b196b5d81aeb2a2f2dcba5e56b274f1b34c727709e6e6d660ca6768a073`
- B4096exit.json `e2a5161917cd6585e2e54ceac57299aee40a030b4000c2ef0a7900ce2d94ffbc`
