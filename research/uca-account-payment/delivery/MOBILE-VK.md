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
