# PKL110 linked account payment, ARM64 and Vulkan timing

    python build_native.py --cycle --android --linked-opt --mobile-vk --arm-fast
    python -u linked_pay.py --android --mobile-vk --profile-arm
    python -u linked_pay.py --android --mobile-vk --profile-arm --reverse

Use MOBILE-VK.md and LINKED-V2.md prerequisites. Build on Windows with
NDK 28.2.13676358, Android SDK CMake 3.22.1 and local Cargo registry
aws-lc-sys 0.47.0 (AWS-LC 5.12.0). The opt-in executable requires ARM64
AES, SHA2 and LSE, confirmed on this handset. No change to default SDK
dispatch. Mali-G57 MC2, driver 159387648, shaderInt64=0, 64-bit timestamps.
The four modes share one executable and device libraries.

    cycle_vk.exe d18ef9e8746a0dceed3a2e8ed90dbf90c9e8fa62b1d820168ec482ffac50bf1b
    libnov_pasta_vk.so 8d4a155bc622a30b9f9f557a2dff788487996cad50d311a98c175732132226ae
    Windows verifier a71fc299b7049fb39a633bea84300bd99a6e7ef16d059c0c47ca0e511cf5e45d

CPU and batch are in-build controls with the original bigint path.
Arm and direct both use AWS-LC constant-time Montgomery exponentiation
and SHA256 for the same pinned pack. Only the public 128-bit challenge
uses a 16-byte exponent input. Arm reuses public twiddles keyed by
domain size and root with the AOEM Halo2 CPU butterfly. Direct overlaps
Vulkan open and pipeline creation with payment preparation, writes
canonical fields into coherent mapped memory, waits on the submission's
fence and copies the result back before canonical field decoding.
Both GPU modes keep three public root tables resident and use 11 submits
for 23 FFT columns. All modes use 16 CPU MSM calls. No GPU fallback.

## Raw timing in microseconds

Each order starts from a fresh fixture, shared across modes. Iteration 0
starts at linked entry after stdin in a fresh process. Iteration 1 includes
fresh input and proof work with keys ready. Signed includes all timed
preparation. Response is part of input. Ready includes concurrent inputs
and public keys. FFT and MSM callback times are included in Halo2.
Peak is process VmHWM in KiB for both iterations. Swap is system pages in/out.

    mode   i    input response    Halo2     sign   signed      FFT      MSM   ready   peak  swap
    cpu    0   471519    26123   829822      726  1316326   138671   264893  485596  52224  59, 7445
    cpu    1   470294    22659   818742      952  1290573   137504   252954
    batch  0   481385    26389  1013030     3771  1674554   290542   285344  657397  99420  74, 0
    batch  1   451855    25504   877956     1407  1331788   163104   270770
    direct 0   325101    26587   855005     1684  1271119   133481   270631  414072  96792  1, 0
    direct 1   271199    18165   853849     1112  1126712   155146   267546
    arm    0   303306    22885   783711     1535  1168990    97204   255216  383356  53256  0, 0
    arm    1   274710    21197   790277     1031  1066686    93383   261702
    arm    0   318421    25465   829878     1712  1206271   107115   259778  374308  53448  13, 0
    arm    1   262358     8979   776304     1079  1040040   101290   262731
    direct 0   313129    18710   846635      995  1274848   158417   265107  426783  96628  0, 0
    direct 1   265057     6998   878583      935  1144877   167299   261462
    batch  0   487193    26692   981226     1040  1530247   277623   273369  547620  99040  0, 0
    batch  1   435425     9449   890223     1190  1327147   168035   275595
    cpu    0   478027    25100   830832     1669  1325554   149197   253386  492576  52508  19, 0
    cpu    1   445713    23516   844666     1283  1292148   148511   258705

## Vulkan callback breakdown in milliseconds

Device is the command interval from Vulkan timestamps. Extra is FFT wall
minus that interval. Pipeline is synchronous pipeline creation inside
the callback. Encode and decode include canonical field conversions.
Copy covers data-buffer memcpy calls. Record includes descriptor updates.
WaitEx is fence or idle wait minus device time, an estimate since execution
can overlap queue submission. Query measures timestamp retrieval. Other
includes root preparation, storage allocation, staging, cleanup and
unattributed wall time. Do not add device time to the full host wait.

    mode   i  device   extra    pipe  encode  decode    copy  record  submit  WaitEx   query   other
    batch  0  72.692 217.850 125.749  10.815  33.472  12.019   1.090   0.657  16.777   0.053  17.219
    batch  1  71.674  91.430   0.003  12.504  31.825  15.940   1.005   0.692  17.710   0.049  11.701
    direct 0  51.685  81.796   0.001   9.925  29.416  13.224   1.307   0.718  16.496   0.065  10.642
    direct 1  68.727  86.419   0.002  11.750  35.828  10.914   1.173   0.881  18.828   0.057   6.984
    direct 0  69.985  88.432   0.001  11.207  35.211  13.552   1.083   0.580  16.862   0.068   9.867
    direct 1  72.012  95.287   0.002  14.076  35.291  18.776   1.270   0.879  17.429   0.071   7.494
    batch  0  71.226 206.397 126.849   8.793  29.194  13.056   0.962   0.575  15.757   0.043  11.168
    batch  1  73.316  94.719   0.005  12.313  32.158  19.570   1.283   0.881  17.095   0.055  11.359

Original batch cold extra averaged 212.124 ms. Synchronous pipeline
creation averaged 126.299 ms. Direct cold extra averaged 85.114 ms.
Background pipeline and fence creation took 179529 and 202119 us,
with only 45 and 83 us left waiting at join. This shifts work into
preparation. It does not remove GPU startup costs. Conversion and
bulk readback remain significant. Fence alone showed no clear wait win.

A preliminary direct mapped read decoded in 79.208 ms cold and 65.797 ms
hot in the first order. Its reverse run stopped at 26/19152 swap pages
on arm. Excluded. The final runs above retained the 8192-page guard.
An earlier single-codegen-unit build exited 3221225477. Final build uses
the compiler default for codegen units.

## Scope

Both orders passed independent Windows verification of all 16 signed
13379-byte frames total, altered-message signature rejection, expected
account commitment and decryption (20 + 29 cumulative income, 1 NOV
recipient, 0.001 test fee, 47.999 remaining). Each harness run passed
18 protocol negatives, five fee variants and three pack rejections on
Windows. Two samples per mode are insufficient for tail latencies.
No subsecond signed result. Neither the APK nor a protected signer,
routing privacy, real account admission, network or consensus was tested.
The original qualification limitations in LINKED-V2.md still apply.
