# V5 debit root proof qualification

No production admission. The V4 node writer needs an explicit update position.
Do not pass a V5 root in place of a V4 leaf or reuse the V4 signing ABI.

The prover opens one 32-level path privately. The same constrained boolean
directions, sibling cells and income checkpoint authenticate both the old and
new debit states. Bytes 96..128 now hold a debit-only projected post-root.
The verifier no longer takes a slot or old debit leaf. The authorization tag
uses domain 304, grant and spend serial. Income refresh alone cannot change
the serial (domain, secret and spend version). The proof does not certify
the grant issuer or establish finality of the anchor.

The two transitions use a random qualification anchor per version and
20 + 29 NOV of encrypted income. Each debits 1 NOV plus 0.001 NOV under
the test policy. A separate Windows process checks the proof and the
ciphertext equality relations. The harness checks all three decryptions,
compares the post-root to the AOEM directory projection and requires that
root as the next parent. There are no enrolled keys, signatures or ledger
writes. The second debit uses the same payer, not the recipient.

## Reproduction

Use the existing Windows delivery build dependencies and PKL110 with AOEM
c452939a. From this directory in PowerShell:

```powershell
$env:AOEM_MOBILE_SRC='<AOEM checkout>'
python build_native.py --cycle --hidden-debit
python build_native.py --cycle --hidden-debit --android --linked-opt --mobile-vk --arm-fast --mobile-key --pkl110
python hidden_debit.py --export
python -u hidden_debit.py --android
```

The first Windows adb shell export expanded LF bytes. Curve validation
rejected it. Binary pull with on-device SHA-256 comparison produced two
identical public packs of 29,754,634 bytes, pinned SHA-256
bb852707e0c91b8cf67051d160e87312be64266c2f6d9bf25b4ac09bd7f5e4d7.
Private test input uses pipes only.

## PKL110 measurements

ARM fold, no GPU submissions. Each version starts a fresh command process
and proves twice with fresh randomness. Microseconds from prover entry,
including parallel preparation on iteration zero. Excludes adb, application
startup, protected signing, submission and consensus.

| spend version | parallel ready | cold Halo2 | cold total | warm Halo2 | warm total | VmHWM KiB | swap in/out |
|---|---:|---:|---:|---:|---:|---:|---:|
|0|307523|1123108|1430664|1132785|1428829|89520|0/0|
|1|314889|1131352|1446276|1152278|1442155|89676|2/11|

2806 rows (k=12 vs 1970 rows k=11), 10134 bytes unsigned. Windows
Halo2 + equality verification of the four phone proofs took 119992,
113638, 119826 and 110170 us excluding key setup. Two desktop proofs
also passed. Each version rejected a stale parent, two independently
re-proved changed paths (sibling and direction), and changes to grant,
anchor, pinned root, serial, post-root, ciphertext and proof (20 total).

## Remaining privacy and execution barriers

The test also confirms that bytes 160..1312 repeat all three Paillier
moduli across versions. The grant and income checkpoint remain external
pins. The node can still group credits by route. Hiding the debit path
from the proof verifier alone does not hide the state writer or provide
private witness updates. A post-root alone cannot supply the state data
needed to construct subsequent paths. Two independent post-roots against
one parent cannot simply overwrite one another.

Require unlinkable authenticated credit routing and a verifiable batch
transition including both credits, durable serial conflict detection,
witness refresh, and finality before enabling any signing or settlement.
Neither 500 ms proving nor 3 s final receipt is qualified.
