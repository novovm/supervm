# NUAP four-host qualification, aa1fe042, 2026-12-19

Isolated identity-only domain 7875411804, existing H347. Windows A/C/D and Linux B used Release aa1fe042a25569427a745d8dab27011d5894719f, common preflight SHA-256 f5a64227adc0222464ccd41645f6ee4a65399746f0a660d685c36ca745b4e732. Original frozen runtimes. No production change or retry of the outstanding H306 sample. C generated new signed inputs and submitted each once. B first lacked the launcher manifest helper. After supplying the pinned file, one journal open timed out with no signer activated and a clean drain. A subsequent open succeeded on the original database with the same 60 s guard. D confirmed both temporary ACLs restored.

| New rows | Heights | Delivery / observe / verify ms | Independent total ms | Verified rows/s | A / B / C / D indexed ms |
|---|---|---|---:|---:|---|
|908|348–350|703 / 8500 / 563|9766|92.98|10063 / 19766 / 10266 / 10141|
|4096|351–360|3219 / 23531 / 3391|30141|135.89|31093 / 63343 / 31172 / 30968|

The stage timer covers submission through online independent verification. For synchronization, C started its monotonic clock before invoking the stage and recorded the first matching complete head with query index caught up via local progress, SMB or SSH. Includes observation delay. Both gates require strictly under 45 s. **4096 failed synchronization.** The previous a88faba7 client rate was 126.89 rows/s. Heights, network conditions and block occupancies differ. No causal speedup or steady-state 10k claim.

## B receive-side evidence

Snapshots after H350 and H360, second interval by counter subtraction. Authenticated repair-kind frames include probes. Counts follow receiver classification.

| Rows | Stream | Initial accepted | Repair accepted / duplicate / history | ACK frames sent |
|---|---|---:|---|---:|
|908|NVINPUT1|1344|1843 / 6537 / 1381|3134|
|908|NVBODY01|223|6210 / 1052 / 32|1281|
|4096|NVINPUT1|1208|1990 / 12023 / 2222|6673|
|4096|NVBODY01|3901|25703 / 5921 / 263|8388|

Only 12.26% of second-stage input repair frames added a fragment, versus 80.61% for body repair. No input rejection or fragment backpressure recorded. This does not establish per-packet loss or match an ACK to a particular command. B reused one exact body at H348 and none in the second stage.

| B height | Rows | Previous durable ACK to body submission ms | Capture ms | V7 run ms | Submission to registration ms |
|---|---:|---:|---:|---:|---:|
|357|908|16554.5|1065.8|29.8|1975.2|
|358|908|10144.6|971.8|47.0|2172.5|
|359|908|9790.3|1764.9|28.5|2954.0|

These three pre-execution intervals alone span 36.489 s. They include waiting for proposals, recovery and scheduling. They cannot be assigned entirely to link transit. The two changes under test sample a stale gap on ordinary retry and consume exact request completion once. Neither guarantees availability of original transactions.

## Terminal body and reference writes toward B

| Heights | Initial B | Repair B | Probe B | Total B | New requests |
|---|---:|---:|---:|---:|---:|
|348–350|7570776|21850449|215475|29636700|2|
|351–360|34837311|138596540|1463522|174897373|9|

Counts include native envelopes, exclude transaction gossip and IP/UDP overhead. Sender writes do not establish delivery. Compared to 236161993 bytes for the prior 4096 run, total writes fell 25.94%. No repeated large body object across senders was observed. H357–359 each had one full reply from A. Together they still cost 23034225 initial, 114288547 repair and 286005 probe bytes. That is 4.96 repair bytes per initial byte even with one source. On B all three first local durable votes preceded body submission. The final decisions were in rounds 1, 0, 0.

## Reconciliation

All 52 indexed observations at H348–360 matched the corresponding independently verified full point. H360 block `e28827c5e6f6feb270e2ceba4d584d5812086897782cb1568a907c264511c224`, state root `6fd855f1e6267c411685178fc3a0cd216a68e1ffe3de59c2179dd89fcc0caf5c`.

C evidence in `D:/Temp/abcd-aa1fe042-live`. SHA-256 of H348 and H351 verified-commands.csv respectively

- `1c61ecf9216432f720a0fb8ab8b8787c488b7a7b0e70bd9380e3709638a9b34d`
- `91f3ca8ca70a73ca3230335ae6e05726f1b234ab96c28e6ac7ceaca5b218bc87`

For each original file, recompute its command ID and signed-file digest, match the digest once in independently verified execution order, and join B events by command ID to the first local body submission timestamp. All 5004 IDs distinct, no omissions or duplicate effects, disjoint from the 908 unresolved IDs. C checked each once. A and D each checked all rows. All four admission traces ended with zero dropped events.

| B input | Checked before submission | Checked later | Finalized hint only | No admission event |
|---|---:|---:|---:|---:|
|908|371|71|0|466|
|4096|25|64|355|3652|

B-admission-join.csv SHA-256 `ddf76d39027fa0faea17f5950a1a8fe00841fdb2b1d89339157797602d8f010d`. The earlier 99 was any check. The comparable count is now 89, all Peer(1). Strictly early coverage is 25/4096 (0.61%), zero across H355–360. Missing admission events do not imply signature failures. The UDP socket drop counter was already rising during cold open and measured 3420 between stages and 4624 later. Sampled limits were 212992 bytes. The counters cannot localize every loss. Prioritize delivery of original inputs before body recovery and investigate early gap retries separately from ordinary retries.

| 4096 rates, rows/s | V7 | Candidate | Between durable ACKs |
|---|---:|---:|---:|
|A|25666.48|1661.06|158.08|
|B|8968.89|353.34|70.76|
|C|25629.67|706.81|157.74|
|D|36118.66|1674.77|157.79|

V7 and submission-to-registration totals use the final matching candidate per block. Inter-ACK excludes the first block. All four final snapshots had zero business pending and zero execution failures. All individually reached zero native pending at H360, but terminal native counts A/B/C/D were 2/6/1/4. Sustained transport drain is unproven.
