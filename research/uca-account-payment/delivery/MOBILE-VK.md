# PKL110 linked v2 Vulkan qualification

Run with the existing Windows verifier and income_state.exe in LINKED-V2.md:

    python build_native.py --cycle --android --linked-opt --mobile-vk
    python linked_pay.py --android --mobile-vk
    python linked_pay.py --android --mobile-vk --reverse

PKL110 Mali-G57 MC2 driver 159387648 shaderInt64=0 timestamp bits 64.
Stock PastaVulkan::new rejects this device. AOEM shaders match bf5eccdc.
The pinned adapter uses pasta_fft.comp with 32-bit Vesta arithmetic adapted
to Pasta Fp, and vesta_msm.comp mixed addition for Vesta bucket sums.
A separate Android Vulkan runtime uses coherent mapped buffers and command
buffer timestamps. This bypasses the unavailable stock int64 scheduler,
not the circuit or verifier. No changes to the AOEM repository.
Normal Android builds retain the CPU path without a Vulkan dependency.
Forced GPU errors abort. No secret production inputs: scalar-dependent
bucket access and GPU memory handling lack side-channel qualification.

Each run has fresh test keys. All modes in a run use the same input,
20 + 29 NOV cumulative income, 1 payment, 0.001 fee, 47.999 remaining,
independent randomness, 13379-byte signed packet. Windows verifies the
signature, message mutation rejection, Halo2 and Paillier relations, debit
leaf and three decryptions. No app launch, protected signer, network or
ledger submission. See LINKED-V2.md for additional limits.

Iteration 0 starts a fresh CLI process timed after stdin through signing,
including device open and pipeline creation. Iteration 1 uses the same
process. OS and driver caches are not cleared. Mixed uses GPU FFT and CPU
MSM. GPU means both callbacks offloaded, with CPU scatter and final bucket
reduction. Remaining proving work, Paillier and signing stay on CPU. Counts
represent queue submissions, not individual dispatches. Device timestamps
exclude host packing, compilation, submission and readback overhead.

## Forward order

    mode    iter  ready_us  halo_us sign_us  signed_us  GPU FFT/MSM  GPU FFT ns / MSM ns
    CPU        0    485083   880524    4025    1369672      0/0                0 / 0
    CPU        1         -   827569    1375    1282784      0/0                0 / 0
    mixed      0    531555  1118484    3235    1653640     23/0         94601761 / 0
    mixed      1         -  1049451    2495    1490842     23/0        112600690 / 0
    GPU        0    527195  7533444    3575    8064543     23/16        76007839 / 4227534570
    GPU        1         -  5783790    1252    6228320     23/16        71254992 / 4429805808

Peak KiB and system swap deltas in/out: CPU 51916 0/0, mixed 93356 2/0,
GPU 391504 8/0. GPU cold MSM callback wall 6671206 us vs CPU 267749 us.
Six frames verified. 18 negatives, five fee variants and three pack rejects passed.

## Arithmetic checks

Random scalars and points, CPU result equality checked before timing report.
Second pass per size from the forward run in microseconds (GPU device rounded):

    terms  FFT CPU  Vulkan wall  GPU    MSM CPU  Vulkan wall    GPU
      512     1281         2875  158      13391        83853  45025
     1024      924         4071  183      14125       127099  87180
     2048     1383         3651  344      20100       204429 162484
     4096     2095         4867  715      36006       369859 321033
     8192     3923         6744 1590      67444       703317 649452

No wall time crossover. Earlier unrolled MSM build reached 994536 KiB and
307/47828 swap pages, failing the 8192 guard. Passing eight limbs at runtime
limited expansion. Forward microbenchmark peak 357488 KiB, swap 3/0.

    Windows a71fc299b7049fb39a633bea84300bd99a6e7ef16d059c0c47ca0e511cf5e45d
    Android d8da30b51efc5162b26714fca7ac3cc02fd2cbca69a732d2350e1d650b506d3a
    libnov_pasta_vk.so f1a85fb722a0ee49f3f1203e5674833f8c51c5099590d81530661b33673f8af3
    FFT SPIR-V 304b042676f2da2961e6ff2a013ac28e8812a3cecc67f4c5f7bd2d8fba04128f
    MSM SPIR-V 53b31a89cb7785c0af4fd509ba4263a20539509a9e4db755ce83449cf3771233

## Reverse order, independent fresh fixture

    mode    iter  ready_us  halo_us sign_us  signed_us  GPU FFT/MSM  GPU FFT ns / MSM ns
    GPU        0    531365  7547265     993    8079973     23/16        71121223 / 4216064645
    GPU        1         -  5608654    1551    6053314     23/16        70707302 / 4229087416
    mixed      0    548655  1108623    2342    1659990     23/0         96781684 / 0
    mixed      1         -  1005754    1368    1451021     23/0        113266455 / 0
    CPU        0    496537   830530    2234    1329449      0/0                0 / 0
    CPU        1         -   803805    1483    1254223      0/0                0 / 0

Peak KiB and swap in/out: arithmetic 357616 12/0, GPU 391548 95/0,
mixed 93844 8/0, CPU 51912 0/0. All six frames passed independent checks.
Same negative and fee cases passed. No fallback in either order.
Cold gate missed. Keep the CPU default. These results cover this adapter
and device only. Neither the stock 64-bit backend nor a device-resident
batched prover was measured.

## Follow-up on PKL110, batched FFT with CPU MSM

    python build_native.py --cycle --android --linked-opt --mobile-vk
    python linked_pay.py --android --mobile-vk --batch-fft
    python linked_pay.py --android --mobile-vk --batch-fft --reverse

    cycle_vk.exe cdbcdb6dd3369077b104d641cd08832a7ac72db0b53742adb34c06b51da12260
    libnov_pasta_vk.so 84b076f65b26a220e04a6cac33d5773cec613c1c263ab6fbac772bfc79313eff

One linked payment per proof. The AOEM Halo2 ProverFft adapter submits
independent columns together using the shader's Y dimension. It reuses
three public twiddle tables on device, keyed by domain size and root.
Witness columns still cross the host boundary. Each batch proof used 11
queue submissions for 23 FFT columns vs 23 submissions in mixed mode.
All modes used 16 CPU MSM calls, no fallback. Mali-G57 MC2, driver
159387648, shaderInt64=0. Timestamp intervals cover GPU commands.
FFT wall includes host marshaling, pipeline setup on first use and waits,
excluding advice scaling and padding between callbacks.

Iteration 0 starts at linked entry in a new process, including device
open, preparation, income recovery, proof and ephemeral ML-DSA-65 signing.
Iteration 1 repeats input work and signing with parameters ready. Both
exclude process launch, stdin, Android UI, protected signer and settlement.
Each order shares a fixture across modes, with fresh proof randomness.

    mode   i   halo_us   sign_us signed_us    fft_us    gpu_ns    msm_us
    cpu    0    858976      1475   1341496    146210         0    265672
    cpu    1    823666       894   1328057    145210         0    259653
    mixed  0   1201758      1299   1738576    440645 112574995    300220
    mixed  1   1052180      3367   1504612    306225 113669456    294323
    batch  0    999952      1129   1529495    284786  72501228    275879
    batch  1    858166      1556   1305578    162558  72154383    270402
    batch  0    974833      1667   1526235    285691  72114767    270128
    batch  1    850322      2031   1289143    150823  70873536    269665
    mixed  0   1189363      1748   1735436    422551 112896684    301645
    mixed  1   1019398      1379   1461588    302686 113168993    277127
    cpu    0    826034      1042   1339885    137240         0    266453
    cpu    1    794256      1881   1241328    122856         0    252415

VmHWM KiB in row-pair order 51920, 93440, 101384, 101276, 93208, 52128.
System swap pages in/out 26/0, 0/0, 0/0, 3/0, 0/0, 0/0.
Both orders passed 18 negative cases, five fee variants and three cache
rejections each. Windows independently verified all 12 signed frames
(13379 bytes each), expected account update and decrypted amounts
(49 NOV cumulative income, 1 recipient, 0.001 fee). Altered frames failed
signature checks. No submission to a ledger.

Batch saved 209081 and 209201 us cold vs mixed but lost 187999 and
186350 us vs CPU. Warm rankings varied by order. Keep CPU default.
Subsecond signed cold gate failed.
