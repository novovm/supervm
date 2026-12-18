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
