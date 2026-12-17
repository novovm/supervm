# PKL110 cold preparation, 2026-12-17

NO-GO. Two separate paths. Neither supplies an authorized end-to-end payment.

## Fixed Pay circuit (CHECKPOINT.md)

Run python build_native.py --cycle, python build_native.py --cycle --android,
then python checkpoint_pair.py --cold-pay. Same input for all four proofs,
49 NOV funded, 1 NOV payment and 0.001 NOV test fee. Each new process
reconstructs its keys. Cold means a new Android CLI process, with no assumption
about filesystem page cache. Timing begins at cryptographic setup after stdin
and stops at proof generation. Excludes app startup, Android key unlock, USB,
self-verification, UCA signing, networking, consensus and receipt recovery.
The hot sample is a second proof in the same process with a fresh randomizer.

| Run | Params us | VK us | PK us | Ready us | Prove us | Ready through proof us | Self-check us | Windows verify us |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Fresh generation |6577841|802900|978024|8358766|2246289|10605497|76326|11184|
| New process with pack |78018|250133|952856|1281008|2283069|3564557|75482|7729|
| Same process, second proof |0|0|0|0|2270949|2271745|84754|11452|
| New process with pack again |74103|249877|942146|1266126|2275290|3541899|72848|11259|

Process VmHWM KiB and swap page deltas respectively: 88356 (5/0),
90460 (1/0, including the hot iteration), 89524 (0/0). Guard 8192 pages.
One run per row, no percentile or statistically significant throughput claim.
Windows independently generated parameters and VK for each verification.
All four passed, all ephemeral public points differed. No debit was submitted.
The 2784-byte proof and 1024-byte instance still cover the fixed three-slot
Pallas circuit with test denominations. They do not validate Paillier.

Bundle generation uses only k=13 public parameters and Pay::empty().
The Android binary pins the whole file digest before decoding any point.
Each MSM checks the digest of its static scalar vector, in order. The PK is
regenerated, no private witness, transaction randomness or signing key is stored.
Windows rejected truncation, mutation and trailing data. A separate trial
storing fixed PK FFT outputs increased size to 50073580 bytes, ready time to
1471947 us and peak to 138396 KiB. That implementation was discarded.

SHA256
- Windows 11c6bbd9d308978166be0d8421d74fed21e10a9c1a5ef721ca9b7b72e91e4873
- Android 77e4948a42ffe08f01ff78b74d186fa5425ca42b3bdff2e151b591154b2237b1
- 525508-byte pack 80b02c45bb696c9c3633e54d29f592a8f7226d19705aa2c36cd5d723cb7d255e

## Paillier sender arithmetic only

Use INCOME.md setup, substituting IncomeSend.java and IncomeSend.class,
send.zip and python income_send.py. Archive SHA256
c6959c50063b8b6c8f0171f82ceedbf93ff83290e7dc3b2637ea713a071c314e.
Only two independent fresh test public keys and test amounts enter the phone.
Serial and parallel each start a new app_process. Time includes RNG setup on
first use, randomization and both encryptions. Excludes JVM launch, input
parsing, output encoding, authorization and proofs. Windows independently
decrypted all eight ciphertexts to 1 NOV or 0.001 NOV and checked distinctness.

| Two encryptions | First us | Repeat us | Swap in/out |
|---|---:|---:|---:|
| Serial |312943|302782|0/0|
| Parallel |168316|151722|0/0|

No cross-scheme equality claim. Before accepting any debit, a verifier needs
a proof that each ciphertext encodes the exact bounded integer deducted under
the same fee policy and authorized keys, not an unconstrained residue or a
wallet-reported total. Substituting a ciphertext or increasing fees while
decreasing payment by the same amount must invalidate the public proof.
No such verifier is implemented here. No Paillier suite selection.
