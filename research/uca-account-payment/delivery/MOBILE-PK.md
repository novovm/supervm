# PKL110 cold and hot signed UCA account proof

AOEM 29f8bf1765ceb0247bb913f3cf676a0f5ae42f9e on main. Qualification only.
Same linked v2 relation and Windows verifier as ARM-IPA.md. CPU on device.
No GPU submissions. The mobile-pk feature is opt-in.

## Timing contract

Each invocation creates a new ML-DSA-65 qualification key and fresh Paillier keys.
All five pairs within it share the exact state, authorization, checkpoint and
policy. Each proof uses fresh randomness. Two encrypted credits (20 + 29 NOV)
fund a 1 NOV payment with a 0.001 NOV test fee and 47.999 NOV remaining.
The same transfer is replayed as a benchmark, never submitted to a ledger.

Cold starts a new Android CLI process for every pair. Timing starts inside
linked::run after stdin and ends after signing the 13,379-byte frame.
It includes pinned file read and authentication, parameter and PK load, income
recovery, encryption, dynamic fee relation, Halo2, equality responses and signing.
Hot is the second payment in that process with public proving data retained.
No OS page cache flush. No application startup, checkpoint fetch, protected
user key interaction, network, finality or actual transfer is measured.

## Implementation

The 14,877,962-byte pack includes canonical affine IPA bases, VK commitments,
transcript representative, fixed values, permutation bases and scale factors,
coefficient and coset polynomials, and boundary polynomials. The caller checks
the exact trusted SHA-256 before decoding. The loader checks canonical fields,
curve points, layout, lengths and transcript, then reconstructs constraint
metadata and copy wiring locally from the empty circuit. It skips polynomial
key generation, commitments and FFT reconstruction. The public pack contains
no payment witness. Export is an offline packaging operation.

AOEM schedules left and right IPA sums together, joins the independent blind
terms and batch-normalizes before ordered transcript writes. Vesta generator
folding uses only public transcript challenges. Signed windows share radix
shifts and zeroize the encoded scalar buffer. Like the reference MSM this is
variable-time bucket arithmetic. It is not approved for constant-time callers.
FFT work splits according to the worker pool. Quotient tiles use local scratch
and work stealing, with the same vanishing divisor and evaluation domain.
Timing changes across builds combine several effects, not isolated speedups.

## Reproduce

Use the ARM-IPA.md dependency cache and set AOEM_MOBILE_SRC to the exact
AOEM checkout above. The Cortex-A76 build is specific to this device.

    $env:RUST_MIN_STACK='33554432'
    python build_native.py --cycle --android --linked-opt --mobile-vk --arm-fast --mobile-key --pkl110
    python export_mobile_pk.py
    python -u linked_pay.py --android --mobile-vk --ipa --dense-runs 5

    cycle_vk.exe ee62bb461a4e3fe834669cb19acd0ae7a9a1ec8f7268a82ddac68e8f9df603d8
    linked-k11-public.pk 9c7fe098f93861a451ce39b8fc1abe2bc6df6315bb77b8a8db4438742cadf7f5
    Windows cycle.exe a71fc299b7049fb39a633bea84300bd99a6e7ef16d059c0c47ca0e511cf5e45d

For mobile_arithmetic_check.rs reuse the Android native.args in the build
directory, replacing its last three lines with the check source, -o and an
output name. Run the resulting binary on PKL110. All 13 MSM lengths matched
direct bit sums and 6 FFT sizes matched polynomial evaluation at sampled roots.

## Results in microseconds

MOBILE-PK.csv includes all verified pairs and overlapping phase timings.
Zero load fields on hot rows mean reused. VmHWM covers both frames together.
Windows verify time excludes signature and setup. All frames independently
passed ML-DSA verification, altered-message rejection, Windows Halo2 and
Paillier verification, state comparison and decryption. Each suite also ran
18 negative cases, 5 fee variants and corruption checks for both cache formats.
An initial harness run failed signature verification when the Python PK pack
variable shadowed the public signature key. That run failed and is excluded
from verified pairs. The corrected harness uses separate variables.

1. Dense PK, paired IPA and tiled quotient.
2. Local FFT leaves and shared MSM radix shifts.
3. Affine parameter transport and contiguous field decoding.
4. Signed windows in commitment and opening MSMs.
5. Paired blind computation, batched normalization, parallel upper FFT merges and Cortex-A76 build.
6. Repeat of build 5 with newly generated qualification keys.

Only suites 5 and 6 use the final executable. Strict threshold per frame is
1,000,000 us. No inference about sustained thermal loads or app latency.

| Final build | Below 1 s | Min | Median | Max |
|---|---|---|---|---|
| Cold | 10/10 | 908683 | 930844 | 969882 |
| Hot | 10/10 | 913777 | 938929.5 | 973736 |

| Suite | Pair | Cold | Hot |
|---|---|---|---|
| 1 | 1 | 1098283 | 1020822 |
| 1 | 2 | 1067280 | 1028718 |
| 1 | 3 | 1085567 | 1015869 |
| 1 | 4 | 1097954 | 1000451 |
| 1 | 5 | 1078608 | 1031560 |
| 2 | 1 | 1035489 | 1024886 |
| 2 | 2 | 1065248 | 1013824 |
| 2 | 3 | 1073526 | 1006791 |
| 2 | 4 | 1074876 | 1001101 |
| 2 | 5 | 1091226 | 1004953 |
| 3 | 1 | 999583 | 1007628 |
| 3 | 2 | 1002146 | 994631 |
| 3 | 3 | 1036089 | 1036663 |
| 3 | 4 | 1016146 | 1006301 |
| 3 | 5 | 1045218 | 1038984 |
| 4 | 1 | 1021587 | 997041 |
| 4 | 2 | 999521 | 1029918 |
| 4 | 3 | 1045171 | 1002741 |
| 4 | 4 | 977378 | 1004293 |
| 4 | 5 | 986255 | 987892 |
| 5 | 1 | 908683 | 935576 |
| 5 | 2 | 931429 | 922045 |
| 5 | 3 | 969882 | 973736 |
| 5 | 4 | 921471 | 930957 |
| 5 | 5 | 922637 | 928748 |
| 6 | 1 | 944229 | 956442 |
| 6 | 2 | 930259 | 913777 |
| 6 | 3 | 946769 | 970001 |
| 6 | 4 | 935934 | 942283 |
| 6 | 5 | 926939 | 965328 |

Peak process HWM was 53,488 KiB. One pair had a system swap counter
delta of [1, 0], the rest [0, 0]. Windows verification had two outliers
(539357 and 545175 us). All 20 final proofs verified. Cause of those
outliers is unresolved. The signed time excludes independent verification.

Genesis III remains NO-GO. Production authorization, hidden routing and
consensus settlement are outside this qualification.
