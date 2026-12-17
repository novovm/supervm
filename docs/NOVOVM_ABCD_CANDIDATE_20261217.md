# NUAP ABCD candidate timing at 19795621

Original qualification domain 7875411804 with verified H210 as parent.
Windows and Linux x64 Release from 19795621e02e86611c591f84ded12540f1d44ecf
with iroh-transport, consensus-qualification and novovm-exec/k13-uca32.
Original AOEM libraries and databases, one submission of 4096 new signed
NUAP grants. Disjoint command set from earlier trials and H155 unknowns.
No production change. No timeout, signature, vote or QC changes.

Changes under test include merging declared effects without redundant
selector preparation, avoiding unnecessary set differences, bytewise trie
prefix masking, reuse of validated common path lengths, streaming raw
body identity and reserving the checked serialized size. The independent
verifier can now try complete authenticated rows from the second archive
slice when the first reconstruction misses. It still requires a full
matching prefix, length and digest before the normal independent checks.
All changes ran together on a later parent. This is not a single-factor
comparison.

## Host B

A ten-second pidstat sample before launch showed 86.11% of one core
for node37-linux (PID 3829776, older NOVONET qualification directory,
parent 1). Its novovm-native-t thread alone used 71.43%. The native
client in novovm-b-read-bootstrap.service (PID 3481882) used 50.05%.
A separate four-second sample showed 86.03%, 49.13% and 9.73% for
the older qualification process, bootstrap and existing consensus node
respectively. No stop, renice or affinity changes. No counterfactual
without these competing processes was run.

During H211-H219, /proc deltas for the same three PIDs and start ticks
show 51.42%, 48.80% and 8.89% of one core. The nearest samples bracket
116.22 s. CPU some pressure 80.015 s, IO 1.060 s, memory 0.135 s.
The qualification process accumulated 68.12 s running and 85.96 s
runnable wait across threads seen in adjacent samples. Native tick
group 40.33/45.15 s, candidate 7.80/18.86 s, semantic 16.01/11.69 s.
Overlapping thread durations are not elapsed time. Short tasks can be
missed. CPU competition is directly observed, its isolated impact unknown.

## Candidate timeline

Local monotonic milliseconds from each preceding durable decision.
Window to offer includes selection, reading parent state, preflight,
other work and scheduler delay. Callback to tree includes checking
business transitions, constructing changes and encoding receipts.
Completion includes candidate packet construction and event delivery.
These are intervals, not CPU counters. Late offers may belong to an
earlier selection window. Only the decision and vote events carry
consensus authority.

|Host / height|Window|Offer|Submit|Callback|Tree start|Tree end|Done|First nil in relevant round|
|---|---:|---:|---:|---:|---:|---:|---:|---:|
|C 216|55|3278|3282|3556|4982|5008|5198|5062|
|B 216|8203|18561|18561|19513|23174|23269|23654|18212|
|A 216|26095|26922|26922|27068|27473|27485|27592|¨C|
|B 217|504|13429|13431|15213|21111|21194|21733|5026|
|A 217|10194|11021|11022|11155|11574|11586|11679|¨C|
|A 218|67|919|919|1061|1479|1490|1585|¨C|

At H216 C missed R0 by 136 ms. B's selection crossed its R1 nil vote.
A succeeded in R2. B lagged at H217, A took R1. H218 succeeded at R0.
All three certified blocks contain 908 commands. The two earlier
unsuccessful windows are not assumed to have identical payloads.
The previous H207 trace did not split the 3928 ms interval on D.

## Independent finality

4,096 disjoint grants at H211-H219. Rows 1/16/1/375/500/908/908/908/479.
Delivery 4.719 s, observation 53.313 s, verification 10.265 s,
68.297 s or 59.97 verified TPS. Gate failed. All three 908-row blocks
required 204 chunks each. Only H212 reconstructed. Total body retrieval
and decode 9.310 s. No improvement claim for reconstruction.
A/B/C/D durable ACK spans 56.385/116.091/56.384/56.384 s.
All heads matched the independent result, indexed H219, zero pending
and zero execution failures. A/C/D checked 4096 IDs each once, B 2282
once and 1814 unseen at admission. B had one gossip rejection and C/D
had 10/6 expired sends. No critical events dropped.

## Next change

For each NUAP identity observation the old path first checked all 33
declared keys via read_many, then reread those same 33 keys once to
decode the identity and once for original binding. The generated workload
uses one issuer with distinct grants. Both preflight and execution use this
path. These are logical reads against an immutable captured parent, not
physical disk reads. The next change uses the same authenticated pages for
canonical decoding and the original binding check. Permission checks,
key order, missing pages, trailing pages and per-command validation remain.

## Local evidence SHA256

- index.jsonl 7ca0ba9e157001255593b8f08f1c53891283fc4f93c63420c8f8137b2d091afd
- timing.json 11dfb78b888325ca5ce098e9a560ef714c7800d3275200a55cd396f971d50641
- unordered.json ef0ca99cd401f7f7a860d0ef7f74dc5af34d079a2eb8ba0968e7f590c1e2b20c
- audit.csv a755d06f8ee93eeae77176490250a0aa263f77619be942b9536b324fc8321e5d
- audit.timeline.csv f13d3c4d5af0b8b76edebeee600d1fd1daebbdd1001e4eb84a4c7990b8c5b816
- audit.rounds.csv 8eb0cd2c7c476e0213c2e5fbc4f925bc977f1ae56bdeaed33237e10f1d2b6eb5
- scheduler-by-height.csv 38452512631d82dc01a428a2abccc539b558e6d7d36d197d6a11a6c74243c12f
- scheduler.jsonl 9ff892e9695eec9f6dbd10caa45a0482162b46d69a49285924cb079a0e8f44ed
- preflight.json 1f0c20e93422f78e581a005b3324d3c28ca4c27014ce6b108008ff972fb6917d
- windows/novovm-node.exe f1811df00ea2408a4d2d21de38362f5e1668c24755eeffcb4f5448b5218670e7
- windows/novovm-native-client.exe 58fdbd4c53ec8376f3042a7991ed606818528749b869ae4c091a4062b6ba3ac7
- linux/novovm-node f4dca13257931e4d37d5c95427185faa97f8130f86ea103ccb7a8b4fbdaf6516
- linux/novovm-native-client 4420dbfb17ae89e497d5a8b5f579e663f23d2bfbb2946d93aec80dd947cffbab

## Follow-up at 18c071a0

Same Release profiles and existing domain. Windows 30 targeted tests
passed with four ignored. Linux reported 25 targeted tests passed.
Full CI and payment qualification remain separate.

4,096 fresh grants, H220-H226. Windows/Linux started at the verified H219.
Delivery 2.454 s, observation 23.140 s, independent verification 8.672 s,
total 34.266 s, 119.535 verified TPS. Strict client gate passed.
Block counts 1/1/525/908/908/908/845. Only H225 required R1.
A/B/C/D durable decision spans 24.225/67.055/24.231/24.228 s.
All four indexed H226 with zero pending and zero execution failures.
A/C/D admission checked every ID once. B checked 137 once with one
gossip rejection. C expired six sends. D had 11 network_time rejections.
Body decode and retrieval still took 7.654 s, including two 908-row
blocks of 204 chunks each. One 908-row block reconstructed in one chunk.

|Host / height|Window|Offer|Submit|Callback|Tree start|Tree end|Done|Proposal|
|---|---:|---:|---:|---:|---:|---:|---:|---:|
|D 223|27|1276|1276|1441|1604|1621|1732|1734|
|C 224|79|1293|1294|1492|1728|1745|1872|1877|
|A 225 R1|10118|10669|10669|10814|10957|10968|11066|11068|

The C selection window interval went from 3223 ms at H216 to 1214 ms at
H224. Callback before tree went from 1426 to 236 ms. Tree staging took
26 vs 17 ms. C aggregate execute spans 5.096 vs 1.268 s for ten vs seven
executions. Different heights, load, execution counts and rounds mean
this comparison cannot assign all of the gain to page reuse alone.
B concurrent load on the same three processes was 57.53/49.38/8.86%
of one core. Matched qualification thread runtime/wait 26.07/32.07 s.
B observed no H225 R0 proposal and had only caught H224 after peers
had already progressed beyond H225 relative to their H220 ACKs.
The 45 s gate concerns independent finality, not four-host catch-up.

### H220 evidence SHA256

- index.jsonl 787ee98c5aa03971af1c908c4c661fb015ef8ca97e925e642851ad3c7f5f5bc8
- timing.json a5a8aa7cd7ded77dccc51931aeab097a9c1c5e3688bf443d6ff3b4e1fd03ccd0
- unordered.json aa9ec9aded19eeeee82c86ac1afaa595f712e7ec511767448088eef287135c29
- audit.csv 207ee5b9eee132474877a4926d0c45d6a38bbe8f5a87f57aee9244e30b80e342
- audit.timeline.csv cf4561bba633c62760497218e771ae7bfe2630d7c0d29733310f9ef8c5c0e8b8
- audit.rounds.csv 31106ea73d493670638fc7a68571ddc4155c0c26a84b47ff12b18ad788709198
- scheduler-by-height.csv d079fbebc9326345e8266b29d9738f4104382f982e00a62dfe090d7ce187ea37
- scheduler.jsonl ef1cdc16d35bc8b79ac66348fc11469f64978cfc1e7da7568d43210e1c5d4cc3
- preflight.json 3827290fd742cb531f96b62203af6a3ced49bae5f490939a8b3c46b9d218a059
- windows/novovm-node.exe 79d3dc42fa012b81475f671389d85795039f0af682f4c38f0654401db30c5839
- windows/novovm-native-client.exe 4b7d69f699c7f99159d8e15034ca1c661e90dcfe933f63b6b2d77486769de614
- linux/novovm-node 9c3375cd064135d01b70a4eed23633f3c482031139bcf2c31fab52f4232dff97
- linux/novovm-native-client 3d76ec2c1c5a084a401f2939c84053fff0e80c6fa259dd5e31ed53b7cbcf6055

## 16,384 grant attempt on 18c071a0

Single attempt from H226. New manifest. The submission-only client
timeout was set to the supported 30000 ms from 4500 ms for the entire
16-batch stream. Verification kept 4500 ms per block. Drain observation
390 s, unchanged 45 s pass gate. No replay.

Transport timed out at 30.110 s with delivery deadline, outcome unknown.
The H246 empty-pool observation came at 179.735 s and the full-set
verification failed at 206.079 s with requested archive proof unavailable.
A separate read-only verification of the first 15,360 originals passed
in 26.561 s against H227-H246, covering the exact signed set, QC chain,
execution plans, order and receipt commitments. The remaining 1,024
are quarantined locally as unknown, never retried. No TPS score for
this attempt, and no progression to 65,536.

C reached 10,503 pending at 67,103,667 retained bytes (57,903,039
payload and 9,200,628 authentication). Only 5197 of 64 MiB remained.
This is the retention guard in service/rpc/application.rs. Admission
resumed as blocks freed capacity. The observed saturation followed
the submit timeout. It cannot on its own explain which transport
completion was missed. No late proof is a timed pass.

C pre/post inclusive native_selection 77.706 s across 443362 polls,
NUAP selection 4.204 s, execute 5.199 s, parent state wait 8.824 s,
checkpoint 2.321 s and persistence 1.505 s. These intervals overlap.
The native selection span includes the non-NUAP selection path after
poll_application_selection returns false. asset_nonce_selection_window
filters the shared order for asset rows, potentially visiting every
grant during pure NUAP work. Quantifying its share requires finer
attribution. Do not loosen pool protection or change consensus timers.

All four nodes exited normally with the independently verified H246 head,
indexed 246, no pending rows and no execution failures. First to last durable
decision intervals in seconds A 178.550, B 374.095, C 178.551 and D 178.555.
R1 at H231/H233/H234/H235/H237/H241/H245 and R2 at H232.
B sampled background use in percent of a core was 53.59/48.81/9.03
for the same older node, bootstrap and existing node. Matched qualification
threads accumulated 177.20 s running and 218.13 s runnable wait.
CPU some pressure 239.767 s over 374.4 s of scheduler samples.

The four-trace checker correctly failed on A (21281 dropped events).
A retained checks for the 15360 verified IDs, but absence or uniqueness
cannot be inferred for omitted events. Complete B/C/D check passed against
the original full manifest. C and D each checked the verified 15360 once,
B checked 6711 once. No logged ID from the quarantined last batch.
No critical-path drops. The local 1024 unknown entries are outside the
verified set as of H246. This does not establish permanent loss.
Do not automatically replay the batch.

### H227 evidence SHA256

- index.jsonl b70518418c17b94f443e2dc4a7e046b4873319c9bc93c21f7e1e9f4f2fcaef7b
- prefix-15360.json d4ef4035719ad71b63d2c896b7332e3a3acdadbcbeda17e1e50ecc4889e142e8
- unknown-1024.jsonl 66355edbba211a7156ec73f75d5f8b62d3a49e156b1bdbba8994821391c5f02d
- audit-BCD.csv 901c98219ca793621d2b35d7865446dcf5d38cb195f7b097d061fb36f05df762
- audit-BCD.timeline.csv 4dc77c7683439b1a1b193d2af3f738ab155a9b2824c269de00f2602d498ca5b3
- scheduler-by-height.csv a7b2445317c88e3a3f99d6fadb400cf54debbf30a9d9f903e5fde98e6b3e6b28
- submit.err 3c50d7e4f5ac22b6080bbd33c6ef893de6842f1c485025bb2d4bdedbf2fc0811
- unordered.err e3134af156087573110980e9bff4fa94ac3e3560eb65ba541948d4ce071c5c85
- schedulerL16.jsonl 86120d9c9a610f5c2de7546ff0db4db2bbd570b919c23e22a8b06dbed667941e
- A.nuap.csv 67d5b87e464dfad7c0090c9ecfb640a0b80e77720aa41bcd4a3228e89e5ed6e0
- BL16.nuap.csv 3a0ccd439b7bcce75cb76e2a30c2288b85ce92fb65ed8432e15fffe9c32ca402
- steadyL16.nuap.csv 9e0120c9d14d66d4e69cfc56e9d46a1a44a240645596183e8e92490fd5cc231e
- D.nuap.csv 40c79f59e97c3ad31f4daedf909a4c06be3ca4963e7cdb5517f418a73754ee86
- A.json 48ee0243936d2187e2f6ca3dcb958c92866766ab4ec56f0205b0d820aee3f1f0
- BL16.json cd814aa1e3e19bef8773d6b6e1141e15ccc30aa0b2a7ebf548e191f32545ee8e
- steadyL16.json d7cf6865d1a19372fb727dbdc51a86b6fa395e3f5b6905e68a57325d6175a034
- D.json b79d9b06e0da382d50f0f6737fa370d79c042f0454474214b839c27c2db9ec95
