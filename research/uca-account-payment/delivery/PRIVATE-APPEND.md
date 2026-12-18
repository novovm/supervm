# Private account append qualification

Status: unsigned experiment on main. Do not activate or send to the V4/V5
signer. No authorized NOV assets or account keys are used.

## What changed

* AOEM ec7e9fcc AppendProjection assigns new positions by authenticated
  count and batch order. The writer receives no old member index. Its two
  unit tests exercise reordered sparse updates and append rollback on stale
  heads, wrong counts, zero entries and exhaustion. Depth 63 is finite.
* The Halo2 circuit proves membership of an existing cumulative debit state
  and the receiver's Pallas public key in two separate 63-level directories.
  It constrains the next cumulative debit, version, capacity bound, fee
  policy and serial. It reuses the linked fee gadget. The updated commitment
  is appended without addressing the old account. Income is NOT updated by
  this circuit. The experiment starts with a privately opened capacity.
* Instead of sending three stable Paillier moduli, one fresh ephemeral
  Pallas point and two Poseidon-masked amounts with separate authentication
  tags are constrained in the same proof. The treasury grant is public.
  Neither the payer slot, old leaf, receiver key, nor receiver slot is an
  instance. The 17 field elements are domain, two roots, treasury grant,
  serial, new state commitment, ephemeral x/y, two ciphertext/tag pairs,
  four fee parameters and an anchor. Independent verification pins the
  expected roots, domain, treasury, anchor and fee policy. Qualification
  pins are locally supplied, not finalized. No anonymity claim follows
  from checking literal byte absence.
* In the driver, membership paths are reconstructed from complete local
  projections. This is an oracle for correctness, not a scalable private
  witness distribution mechanism. No user-specific path goes to a node.

## Non-composable results

The public-product operator 103 requires a common modulus and compatible
ciphertexts. A fresh DH pad cannot be removed by multiplying such inputs.
Sending a stable routing hash or an equality token would reintroduce
grouping. This format provides single-event recovery with the view key
when given the authenticated event. It provides neither private discovery
nor constant-work cumulative recovery. Do not combine the previous V5
re-spend, income benchmark or phone timings with this statement. Never
turn per-event recovery into a phone-side scan of the global log.

Appending leaves keeps old versions in the tree. A durable unique
(domain, serial) check must remain atomic with both credits, the new
commitment, root and count. A verifier only authenticates the relation.
The device grant, authorization rotation, transaction signature, hidden
credit reduction, consensus and recovery after disk restart are open.
No chain settlement or production cryptographic qualification is implied.

## Reproduction

Use the existing delivery toolchain and AOEM_MOBILE_SRC set to AOEM
ec7e9fcc. From this directory:

```
python build_native.py --cycle --private-append
python private_append.py --adversarial
python build_native.py --cycle --private-append --android --linked-opt --mobile-vk --arm-fast --mobile-key --pkl110
python private_append.py --android
python private_append.py --export
python private_append.py --android --packed
```

Two exports from the empty circuit matched. The 61,867,274-byte pack is
pinned to c89f3f7b24d2136ba746c919c23496857a5626841f0355c4a967155a0c0cdfd0.
Neither per-payment randomness nor secret inputs are part of the pack.

## PKL110 results

The same payer pays 1 plus 0.001 NOV twice from 49 NOV of test capacity,
updating the cumulative spend version. B does not spend the recovered event.
Each CLI process proves its transition twice with fresh randomness. No APK,
phone signing, network or receipt is timed. K=13, 5974 rows, 3488 bytes
including 544 bytes of public inputs. ARM fold, zero GPU dispatches.
Times in microseconds. Cold includes loading or creating the keys inside
the prover, not starting Android or transferring the pack. Each run uses
fresh keys and witnesses with equivalent amounts and policy.

| preparation | version | ready | cold total | warm total | VmHWM KiB | system swap in/out |
|---|---:|---:|---:|---:|---:|---:|
| keygen | 0 | 7192780 | 9305597 | 2171961 | 108764 | 117/2501 |
| keygen | 1 | 7036268 | 9130522 | 2177455 | 108788 | 70/0 |
| packed | 0 | 501612 | 2644508 | 2131198 | 137700 | 6/146 |
| packed | 1 | 501221 | 2622123 | 2147349 | 137684 | 2/110 |

Eight independent Windows proof verifications passed. Packed run verification
times 30606, 31626, 15366, 25017 us (without key initialization, concurrent
desktop tests). All eight event pairs recovered under the intended view keys.
The cold frames also checked wrong keys. Changed roots, anchor, serial,
replacement state, either ciphertext, proof bytes and stale pins rejected.
Desktop reproving with one extra fee unit or overdraft failed verification.
Reproving the old state under the updated parent yielded a valid proof AND
the same spend serial. This demonstrates the requirement for a durable spent
set. No reboot or chain-level double-spend refusal is claimed.

E reported NOVOCHAT main 6c381b56 pins SUPERVM 5916dfd4. Android ARM64
locked build succeeded, PCLM50 review state tests 3/3 passed. This unsigned
proof is not a Wallet SDK transaction, nor has it been signed on the phone.

After extracting the shared fee constraints, the Windows V5 hidden_debit.py
regression passed both versions and 20 rejection cases.

## Append-only receiver witness refresh (AOEM 047bc38e)

A wallet holding an earlier opening can update it using one common message
for the old and new checkpoints. Open the last leaf of the old prefix in
the new tree. Below the fork of the local and boundary paths the local
siblings are unchanged. At the fork use the reconstructed boundary subtree.
Above it use the boundary siblings. Replacing each right sibling of the
boundary with an empty subtree when ascending from a left child must recover
the old root. Check the old local opening, new boundary and refreshed local
opening too. A rewritten prefix fails even with two individually valid openings.

At depth 63 the common input is 2128 bytes (two root/count pairs and 64
field elements), independent of the number of intervening appends. The
wallet consumes no intervening events. The host builds a reference tree
for test data only. This requires an initial private opening and independently
finalized heads. Serving a unique checkpoint pair per wallet could reveal
synchronization history. Use common broadcast checkpoints. This cannot
authenticate revocations by itself or discover/aggregate incoming payments.
Do not use this as evidence for an anonymous credit router. The earlier
sparse decoy scheme is retired. No change to the circuit, signer or consensus.

With the builds above using AOEM 047bc38e, run
`python private_append.py --refresh --adversarial` and
`python private_append.py --refresh --android --packed`.
Windows rejected six corrupt update inputs, excess fee and overdraft.
Reproving an old debit still gave the same serial. AOEM projection tests
passed 4/4 including every old member for all prefix lengths up to 32.
The Windows verifier accepted all four PKL110 proofs. Recipient and treasury
event recovery passed. Same unsigned payer scenario as above. No recipient
re-spend or durable conflict enforcement. All timing columns in microseconds.

| version | ready | cold incl refresh | warm incl refresh | refresh cold/warm | Windows verify warm/cold | VmHWM KiB | system swap in/out |
|---|---:|---:|---:|---:|---:|---:|---:|
|0|504022|2602747|2221168|27918/34160|15516/14308|137548|13/7632|
|1|498127|2649450|2136211|27901/29480|15117/17176|137880|11/2342|
