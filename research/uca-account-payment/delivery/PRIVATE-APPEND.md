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

## Native state staging with the AOEM Windows runtime

Run from this directory after the private-append builds above, with AOEM
047bc38e and the existing Windows caches:

    python build_income.py $env:AOEM_MOBILE_SRC
    python private_append.py --stage --adversarial
    python private_append.py --stage --android --packed

The Windows host independently checks Halo2 before extracting the public
statement. AppendBatch in the node consumes post-verification statements only.
It cannot authorize a transaction. It stages a single directory replacement
and one existing domain/serial key per payment using OwnedStateInput and
stage_on_runtime. Each 224-byte marker contains the new debit commitment,
ephemeral point and two ciphertext/tag pairs. The native write addresses
do not use a receiver key, receiver slot or Paillier modulus. The serial
links the pair within this payment. No secondary balance or route index
is maintained. Stage does not publish the update.

AOEM DLL SHA256 ebbfd9923b547c9291507986728db72c3acacdbf2f8377b948b57e9c5e91220b
was used for Patricia key and node hashing. Poseidon append uses source-linked
AOEM and a full prefix reference rebuild in the Windows harness. The test
anchor uses the first 31 bytes of a local parent root and a high zero byte.
No authenticated chain head, grant or UCA signature is provided. No RPC
or consensus dispatch was enabled.

Both commands passed. Each staged the same inputs twice against the same
parent and compared the entire native snapshot byte for byte. A new process
checked node hashes, read the spent marker and returned its encrypted effects.
The host used the known serial and test view keys to recover 1 and 0.001 NOV.
Both versions use the same payer with 49 initial test capacity. The Windows
adversarial run also rejected an invalid fee, overdraft, duplicate serial
within a batch and a newly proved old debit on the updated root (valid proof,
already consumed serial). An injected projection failure returned no stage.
No node database restart, finality or recipient re-spend was tested.

PKL110 unsigned CLI timings in microseconds. Cold includes proving key load.
Windows verification excludes initialization. No GPU dispatch.

|version|cold|warm|Windows warm/cold verify|VmHWM KiB|system swap in/out|native staged root|
|---|---:|---:|---:|---:|---:|---|
|0|2626458|2144674|21591/17830|137736|8/2327|8da847c76a03acb9b9df491696bfc173f8856ee8711617360479eeefdfe09b1c|
|1|2593824|2128272|14876/14936|137764|3/332|d849b5ef5da9c6f5898f3ea73b8efe278d7bd1a46935baf50d50a6340723e50d|

**Routing remains blocked.** Hiding storage positions does not implement a
private sum. The current additive pads are independent hashes of event-specific
DH secrets. Adding ciphertexts leaves a sum of pads that the receiver cannot
derive from a single aggregate point. Grouping by a stable token would expose
the very relation to be hidden. No phone scan or stable grouping fallback.

## Paired PKL110 Vulkan run, append circuit only

Use the Android and Windows builds above with AOEM 047bc38e, including
the rebuilt libnov_pasta_vk.so (new dispatch counter). Run from delivery:

    python private_append.py --android --packed --refresh --compare-vk --stage --adversarial

Within each payer version the exact same private request goes to both
backends. Order reverses on version one. Each backend starts a fresh CLI,
loads the same pinned public pack, refreshes the witness, then proves twice
with independent randomness. The clock starts inside the CLI after stdin.
It includes key loading, device setup, witness refresh and proving through
serialization. It excludes ADB, app launch, protected signing, network,
state execution and finality. Cold does not imply clearing OS caches.
Only the cold hybrid proof is selected for staging. The alternatives share
a serial and cannot count as additional payments.

Device Mali-G57 MC2, driver 159387648, shaderInt64=0. The 32-bit shader
adapter and secret-handling restrictions from MOBILE-VK.md still apply.
The command counter increments at vkCmdDispatch. Queue completion and
timestamps precede reporting. A requested GPU path with zero commands
aborts. Host MSM in the hybrid mode is intentional. The fold and direct
modes also use different CPU scheduling, so differences are end-to-end
backend costs, not isolated shader speedups.

Layout counts from this run: 5974 rows, of which the two private 63-level
paths each take 1764 (28 per level). Generator multiplication uses 508.
Both deliveries together use 1384 including variable-base multiplication,
mask/tag hashing and additions. The other 554 include the anchor. These
are layout row counts, not timing shares. Eliminating wallet refresh alone
does not remove the two membership constraints.

Failed attempts retained: first CPU run exceeded the 8192 system swap
guard (89 in, 9801 out). With --gpu-msm added, the GPU FFT + MSM attempt
also exceeded it (554 in, 8013 out). Each proof dispatched 236 times for
23 FFT and 16 MSM callbacks, zero host MSM callbacks, zero fallback.
Cold 25199283 us, warm 23011007 us, VmHWM 432048 KiB. GPU timestamp MSM
alone took 19949510752 / 20331493385 ns. The guard stopped this comparison
before independent verification. Do not treat these samples as verified.

Paired CPU and hybrid results in microseconds. Four CLI processes with
independent Windows verification for all eight frames. No fallback.
Per hybrid proof: 23 FFT columns in 11 submissions, 106 Vulkan dispatches,
16 host MSM callbacks. CPU dispatched zero GPU commands.

| version | mode | ready | cold | warm | verify cold/warm | peak KiB | swap in/out |
|---|---|---:|---:|---:|---:|---:|---:|
|0|fold|506669|2674242|2124210|16354/18505|137864|0/0|
|0|direct|505122|3011098|2417167|17838/16753|169708|6/0|
|1|direct|501284|3034977|2346435|14823/19099|170188|48/0|
|1|fold|503771|2648086|2173363|14279/16160|137980|3/0|

Cold direct waits for pipeline setup took 130829 and 139873 us inside
proving. Cold FFT callback wall times were 453960 and 450471 us including
223684389 and 212412004 ns of device work. Swapping order did not reverse
the slowdown. Keep fold as the qualification default.

The selected hybrid statements produced snapshot roots
33976075fc44f02cd1ab4ff4b1f0ad4c9bf0a8124883dfd17c83bbc4da2b7c25 and
3b342687006147151a3c691708907ccf36bf867b007dc6b97087c8818a6f23fe.
Both reopened with credit and fee recovery. The six boundary mutations,
wrong fee, overdraft and fresh proof of an already staged serial were
rejected. Same payer twice. No income reduction or recipient spending.
