# Ordered NUAP bodies across proposal promotion on four hosts

## Scope and outcome

Windows A, C and D and Linux B ran Release from `198e59a7a353bfdf8b00ee383ff3e5345ad322ea` on the existing identity-only ABCD qualification domain 7875411804. All started from their own durable H305 stores, advanced through H310 and H316 and reached the same H318. The node and native client pins were checked against the same preflight plan. B used the existing software Vulkan driver. A and C used Intel and D used AMD. D reported both temporary test-key ACLs restored at first progress on each run. No active network deployment, production genesis, AOEM library change, manual offer, round reset or transaction retry.

**The early promotion case was observed at H314. The single-block 908-row case was observed separately at H318.** H318 remained in the same height when each reference arrived. The two observations establish different parts of the path. There is no four-host measurement here of an early next-height reference with 908 rows.

The existing signed offer map remains the only owner of verified future proposals. The qualification-only locator handoff retains at most one ordered list per authenticated peer per current or next height. All lists share one decoder body-byte budget for IDs. There is no signed round on these locators. A reference becomes usable only against an active matching source, proposer, height and body ID, including after the normal ACK-driven promotion. A miss still has the normal body recovery path. Reassembly needs every original signed row and its admission facts. The pipeline still checks the owner, exact parent and body, executes with AOEM, binds the statement and follows the normal validator journal and quorum rules.

## What the traces establish

Rejoining the H304 raw digests to the old B checks gave 908 distinct IDs, one check each. Last check to H303 durable ACK was 17,742.982 ms on B. H303 ACK to H304 submission for execution was 12,653.168 ms, comprising 5,018.558 ms, 5,008.260 ms and 2,626.350 ms around the two nil votes. The old B delivery trace was disabled. A missing direct proposal event cannot distinguish early retention from non-delivery.

At H314 B recorded the following sequence for A and body `32ad57c0efec`. Times are milliseconds on B's process clock. The locator events use the delivery log's fragment field for the body ID. Its purposes field carries no round. Only the original critical path and consensus data determine the round.

| H314 event | ms |
|---|---:|
| Verified future proposal retained | 123666.971 |
| Next-height ordered locator retained | 123710.004 |
| H313 durable decision ACK | 131471.533 |
| Proposal promoted | 131478.691 |
| Locator selected | 131478.797 |
| New local body retained | 131480.811 |
| Body submitted for execution | 131481.878 |
| Candidate registered with matching body | 132279.735 |
| H314 R0 durable decision ACK | 132283.494 |

All 39 commands had already been checked. Promotion to rebuilt took 2.120 ms and promotion to submission took 3.187 ms. B received two identical full objects from D and A **after** the durable ACK, at +1,186.094 and +1,345.612 ms. Combined sender traffic for that 215,486-byte object was 12,521,881 bytes. At H313 B reconstructed the R1 516-row candidate. A, D and C also sent the same 2,847,095-byte object toward B. The matched terminal attempts cost 243,722,479 bytes including repairs and probes. A and D delivered and C expired. B received the two full copies at +2,642.887 and +1,661.068 ms after H313 ACK. C recorded `archive_body_ready_after_decision_done` for that same object. The rolling delivery event buffers evicted older events, so the source of every send cannot be inferred. Existing archive delivery can arm the full object on decision completion for a non-precommitter even when the receiver reconstructed locally. Archive and partial-miss behavior remain unchanged.

## Full local hit at H318

The H317 proposer B and A came up first. B accepted a separate signed one-row input and voted. A second, disjoint submission contained 908 rows. The B process in the preceding H311 run retained its 420 s lifetime while A, C and D used 300 s. The H317 run used 360 s on A and B and 210 s on C and D. These are process lifetimes, independent of the 45 s verdict. The B pre-join snapshot at H316 recorded 909 pending, with no quorum. C and D joined through ordinary startup. Certified order assigns the first row to H317 and exactly the second batch to H318. The original RPC client's input and independent verifier ran on separate machines for this experiment. B used an independent, locally provisioned qualification transport identity and a pinned loopback endpoint. Only the signed inputs and public configuration traveled to B. Validator traffic used the original four-host network.

| B at H318 | R0 from A | R1 from D |
|---|---:|---:|
| Ordered locator object bytes | 29,413 | 29,413 |
| Initial sent UDP payload bytes including envelope | 45,364 | 45,364 |
| Datagrams | 39 | 39 |
| Repair and probe bytes | 0 | 0 |
| Locator lead before direct proposal, ms | 629.043 | 717.240 |
| Proposal to new local body, ms | 32.154 | 34.543 |
| Proposal to submission for execution, ms | 32.813 | 35.084 |
| Submission to candidate registration, ms | 5,410.407 | 3,468.569 |
| V7 open to run, ms | 2,479.457 | resident reuse |
| V7 run to done, ms | 78.836 | 97.680 |

Both body IDs matched the corresponding registered candidates, with different proposals across the two rounds. The independently certified body is R1 `ceb6aff90d`. B issued zero full-body requests during this run. Sender ledgers have no full H318 object toward B, and B logged receipt of both reference fragments. The 90,728 bytes measure the two reference transfers only. Original client uploads, gossip, other peers, votes, other streams and IP/UDP headers are excluded. Other peers did need full objects. The senders recorded 8,029,998 bytes toward D and 17,422,289 toward C in full H318 attempts. The traffic ledgers include terminal attempts only and omitted zero body entries.

B's first R0 durable nil vote came 3,008.800 ms after submission. V7 open was already in progress. The R0 candidate registered 2,401.607 ms after that nil vote. D also voted nil about 790 ms before registration. A voted for the R0 candidate. B was able to vote for R1 and durably confirmed it 3,582.528 ms after the direct R1 proposal. On C, H318 receipt projection became visible 17,664.690 ms after its durable decision during cold indexing. Mixed startup, different rounds, concurrent traffic and resource reuse prevent attribution of a speedup to a single component. A reported 578 handshake challenge mismatches during the staggered start window and C reported 14 flight conflicts. No such rejections occurred on B or D in this run.

## Timed outcomes

All results use the existing native submit and unordered online verifier. The strict threshold is less than 45 seconds. Each input set was attempted once. A later independent result never upgrades a missed deadline.

| Ingress | Certified rows per height | Measured total | Verdict |
|---|---|---:|---|
| C client directly to B over public UDP | No verified input or height advance during observation | delivery expired at 30 s, observed for 110 s | failed, no retry |
| New C-local submission H306–310 | 1, 31, 44, 45, 787 | 30.454 s | pass, 29.82 verified rows/s |
| New B-local submission H311–316 | 1, 1, 516, 39, 35, 316 | 47.385 s | failed |
| B-local 908-row batch following the H317 lead transaction | 1 lead then 908 | 111.566 s from second invocation, 123.486 s from lead | over threshold, staged quorum experiment |

For the first attempt the B RPC stream gained 2,518,721 fragment-accepted bytes and 35,394,977 duplicate-fragment bytes. B's pending and strict row counts were zero after observation. Preserve the outbox as unresolved. There is no proof of permanent rejection. The fresh C group used 360 ms for transport, 28,969 ms for observation and 1,125 ms for verification. B checked only 550 of 787 final H310 IDs before submitting its body. In contrast B checked all 908 H311–316 IDs before their respective first body submissions. That batch took 7,061.812 ms through remote dispatch and submission, 38,412.413 ms for observation and 1,910.725 ms for independent verification. B-local timings conservatively begin on C before the SSH invocation and include remote startup. H317–318 verification itself took 508.421 ms. These trials do not qualify steady-state throughput.

## Audit and reproducibility

The three independently verified groups contain 2,725 distinct commands including the separate lead row. The ingress traces ended with zero dropped rows. For each signed input we checked the original bytes, command derivation and digest, required one ingress `checked` event, and joined the digest to exactly one certified height and position. B finished checking all 908 H318 IDs 51,049.022 ms before its direct R0 proposal. No ID from the expired public attempt intersects the three certified groups or B's first-window checked IDs. Retain that attempt without resubmission. All four H318 reports agree on block `9faf131b25c7eda3a4eb2f6bb5e21a57cdb711eec1f8ec039d3ce5a7a8edfae2` and state `8e9d73396de844cd00441281d14200113d0101f85db160f07c119d94046945dd`. Business pending and execution failures were zero. The last B and C progress samples each showed 4 pending native deliveries and D showed 3. Transport drain remains unproven. All four processes exited and released their qualification ports.

Linux regression runs used the frozen AOEM library. After correcting the test-only error conversion in `7b2d0744`, the three early proposal, decision and wrong-parent cases, nil precommit recovery and the bounded NUAP codec test passed. The early-vote test initially failed on the retired direct transfer. After migrating its input to signed NUAP grants in `7923b6ce`, that test passed separately. These six targeted passes span two test revisions. No full CI claim.

Local evidence under `abcd-198e59a7-live` on C. SHA-256 pins follow. The traffic snapshots are from the live observations, distinct from exit reports. Full signed inputs, peer information and original progress reports stay off Git.

| Evidence | SHA-256 |
|---|---|
| windows/preflight.json | 215aae0e0f4d70e85b1b69a3e1ac35f82007c19d0a0714c3c6881819bb124c45 |
| H306/index.jsonl | e0ea3b3521e5ad734f02a0ea514dae522b6607111fb72e0b493598befb0e8196 |
| postexpiredB.json | 84b2a761e274c7726e0650ee15a8f5717afbc158800215e67b27fb4f94a3921e |
| smoke/H306/unordered.json | 15e610b0498fdd80a31580c48db2d571c2147fa4119cba63312c055ef242ab4c |
| smoke/H306/timing.json | 1e8c9e458f117d6620fa13ee4489ebfb3790850273e879b01b741ab83a188d14 |
| H311/unordered.json | b65d7bb07f52fb637a8ac084c552d495a5d8660f793c30d58573a765ffd977ee |
| H311/timing.json | 6c50d67cc6c7ef8e1a1c2a8d702763a55d2c1fac6deff1284996bc156a6f64e5 |
| mid311.json | f7058b628a67298ef4bab151921865221d795aade6413ea80282868358e196ba |
| snap-A311.json | ed8e68011567ce6f8bd5e82d100e8149cc95b29e3f4b6e87365a9d4162dc3560 |
| snapB311.json | 9aee795eaf98741555913cf689a406ce211a588a7122e5c33e6f0b904d210f93 |
| snap-C311.json | a0360550dbf347086ff4d54aadb42eb2ba93db91b97caa4246f0d6fbbd89bd79 |
| snap-D311.json | f48ea6a251f3dd534a76d73efdf2a569511afa65fc4d367d4b71b4aad7783208 |
| pre317.json | aaec1b7561238c5a19d0e7f6fc8347e672ebae042a16956a7358da7a59af20c9 |
| H317/index.jsonl | 541de26a65b1982f81afe972ee669d246ce07142e1bae8a89dc9690703f4ccaa |
| lead/H317/index.jsonl | 7f9328d9c14971899081dc85fda6adc7477583ff37ff815cd2882da26c262307 |
| H317/unordered.json | 1d3831923729e8a5b752bdbfe5d90e2d8d0e2189547073f10700cca1e684e1f7 |
| H317/timing.json | ae613c95da543b9628fb32e1fca4a68343144ff6bea985dbd659924d838d88e3 |
| windows/order317/318.sha256 | c538bb9447d593c3d0372ea864bb915f9826179b1b2c0159f941ac2ba9e6c0c3 |
| snap-A317.json | ebc47c17b8a0dc096565371bb58651d9ece5db33391ed686a3b10440d1f259cf |
| snapB317.json | 158d92c77f86c8858f6b8455fee254cce04b385159cff0846b4cfd0edbac488b |
| snap-C317.json | 098cc2dba5e88c0f525757713e65330fda2b4954d3edc12c2b5bc2fcffce34f4 |
| snap-D317.json | ff96430fa89f43a95c04ed512fdcd4e1e56dbb607ffc495221b755743eb40380 |
| B317.nuap.csv | 02bf84b38ba87e4700f3ea4c432676c898f2a3a2721ca7d28ce681a77121441d |
| verified-commands.csv | 564bb9f2eaf7f68504eaa1e25d81fa4f152089ee4a54795526b6c5b5fbb703e9 |
