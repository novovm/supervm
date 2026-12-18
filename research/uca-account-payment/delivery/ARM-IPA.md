# PKL110 ARM64 commitment and IPA comparison

Use the ARM-VK-PROFILE.md inputs and toolchain. Fetch AOEM main in
D:/WEB3_AI/AOEM so the pinned f0ad77c0 object is present, or set
AOEM_MOBILE_SRC to the corresponding checkout. The builder verifies
the same normalized source digest in either case.

    $env:RUST_MIN_STACK='33554432'
    python build_native.py --cycle --android --linked-opt --mobile-vk --arm-fast
    python -u linked_pay.py --android --mobile-vk --ipa
    python -u linked_pay.py --android --mobile-vk --ipa --reverse

    cycle_vk.exe 4714baf3c422b77ba642d4a70cc5459e15ba012a4871e62a42111cf68196b8ee
    libnov_pasta_vk.so 8d4a155bc622a30b9f9f557a2dff788487996cad50d311a98c175732132226ae
    arm64_msm.rs b7bbe95dd6e825042905b01cde269e51fa7e6b5c2fbb9cc7b04eec2f9511266a
    Windows verifier a71fc299b7049fb39a633bea84300bd99a6e7ef16d059c0c47ca0e511cf5e45d

## Timing boundaries

PKL110 command-line qualification with the previously pinned Android
Halo2 77fc1b7ba9b3b49d rlib and the new AOEM source module. Each order
uses a fresh test fixture shared across its modes. Income 20 + 29 NOV,
payment 1 NOV, test fee 0.001 NOV, remaining 47.999 NOV. Each proof
uses fresh randomness and one ML-DSA-65 signature. Profile logging
is enabled across all modes. No GPU dispatch in this comparison.

- arm uses the previous ARM64 algorithms in the same build.
- fold encodes each scalar once, accumulates mixed buckets by window,
  then recombines them in radix order. It keeps Halo2's transcript
  challenge generator folding. Like the baseline, this uses variable-time
  buckets. It is an opt-in benchmark, never a fixed-schedule replacement.
  Three Paillier responses run in parallel after the shared challenge.
  A proof-local, zeroizing buffer reads fresh OS randomness in bulk.
  Fixed column input digests and canonical output decoding run concurrently.
- prefetch also decodes the authenticated fixed column pack in parallel
  with parameter loading, before VK assembly. The full pack digest,
  per-input ordered hashes, canonical field checks and exact end check
  remain mandatory. Interleaved hash words are never used as field data.
  This still reconstructs a typed Halo2 PK through keygen_pk_with_fft.
- basis uses fold's preparation with the AOEM original-basis IPA opening.
  The callback MSM time then includes opening work, including L/R.
  In other modes the opening's internal MSM is outside that counter.

## Measured microseconds

Iteration 0 starts after stdin in a new process through signed output.
Iteration 1 reuses parameters, VK and PK. Response is part of input.
Ready includes both concurrent branches. PK excludes predecode. MSM,
L/R and generator folding are inside Halo2. Do not add overlapping times.
HWM is peak process KiB across both iterations. Swap is system pages in/out.

    mode     i   input    resp     MSM     L/R   Gfold   Halo2    sign  signed      PK  ready   HWM  swap
    arm      0  298165    9402  282244   95711   83364  870533    1113 1259099  260408 387090 53456  4, 58
    arm      1  272164   17080  263550   89435   81143  800352     846 1073916
    fold     0  282025   11178  227244   83048   78678  765489     647 1145626  236896 379368 53040  0, 0
    fold     1  262396   14666  228779   85865   80905  749499     720 1012907
    prefetch 0  301104   14605  233207   86404   84103  771521     640 1121614  189591 349349 71380  0, 1141
    prefetch 1  256089   14295  219682   84624   83738  735298     513  992914
    basis    0  330138   21284  496728  237731     280  819279    4415 1156750  206931 331999 52856  0, 0
    basis    1  267031   12141  521446  243433     175  847767    1279 1117157
    basis    0  299478   12416  507238  230393     152  827085    1627 1204728  236868 374615 52908  0, 0
    basis    1  275224   19000  529093  256986     189  857602    5836 1140089
    prefetch 0  302533   15662  243076   97797   83517  774203    1383 1127421  190197 351786 71392  0, 1057
    prefetch 1  274888   18350  238638   90120   78042  764462     647 1040799
    fold     0  289816   11557  228743   92097   80663  765975     718 1149676  241087 381558 53196  1, 0
    fold     1  265559   18103  226132   86124   84467  748557    1020 1016050
    arm      0  297231   22518  259971   88866   80412  818747    1434 1204700  246851 384482 53324  0, 0
    arm      1  273719   17289  255281   87234   84351  802587    2645 1079647

Predecode 58596 and 68815 us overlapped parameter loading, using
18434000 scratch bytes. PK time alone overstates savings. Total cold
ready time fell by 30019 and 29772 us against fold. The original-basis
variant removed nearly all generator folding, but increased L/R MSM
to 230393-256986 us. Keep it opt-in. The parallel responses did not
consistently outperform the control. No isolated Paillier speed claim.

One hot result below 1 s did not repeat. Neither cold sample passed.
The hot paths for fold and prefetch do identical work after key setup.
Peak process memory rose to 71392 KiB with predecode. No SDK promotion.

## Verification

Windows shared_msm comparison against best_multiexp passed on 12 lengths
from empty through 2049, including random points and scalars, identity,
zero, one and minus one. Both orders passed 18 negatives, 5 fee variants,
3 pack rejections on Windows and the unchanged device swap guard. Windows
independently checked 16 signed 13379-byte frames, altered signatures,
account transition and decryptions. The cached Windows verifier binary
was unchanged. Updated host code also passed rustc metadata compilation.
An intermediate rustc run exited 3221225477. The recorded build used
eight compiler codegen units. Runtime parallelism follows the Rayon pool.

No protected production signer, application startup, authenticated live
checkpoint, transaction submission, routing privacy or finality claim.
See LINKED-V2.md for remaining qualification and side-channel limitations.
