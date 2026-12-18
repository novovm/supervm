# Encrypted column arithmetic and PKL110 recovery

**Do not admit this encoding to consensus.** The experiment measures a
full-cover alternative to the addressed single-event ciphertext in
PRIVATE-APPEND.md. It does not replace that proof or establish that the
amounts it authorizes are the ones being added.

For each roster position and each of 128 amount bits, the sender independently
samples a fresh scalar r and sends the Pallas pair (rG, rY + bit*G). Y is
that column's public view key. Unselected positions encrypt zero in all
128 lanes. No Paillier modulus or selected index appears in a row. All
positions must have authenticated keys, a fixed canonical order for this
batch and the same key epoch. The roster itself remains visible. This is
an arithmetic test of a route-independent write pattern, not an anonymity
proof. A small roster, registration changes, traffic or querying a specific
column can reveal associations.

AOEM sums the pairs in parallel over lanes. It stages every lane before
replacing totals. Malformed encodings and a count overflow abort the update.
For each lane the view key removes the aggregate mask. Counts use a pinned
public codebook for 0 through 100000. Reading 128 codes and checked binary
reconstruction handles every u128 total. Values outside the range fail.
The public table is generated on Windows and shipped once, not regenerated
from account history. Its size is 3600036 bytes. It supports 100000 rows
per aggregate, not an unlimited chain horizon. This is not a benchmark of
100000 signed transactions. No rollover or historical merge was tested.

The ordered projection commits to position, public key, row count and the
aggregated ciphertext. The benchmark supplies the expected root locally.
A real wallet must obtain it independently from the latest finalized state
under the correct chain, roster and key epoch. It must not trust a root
served with a witness. No private retrieval protocol is provided here.

## Run

Set AOEM_MOBILE_SRC to the AOEM checkout at 6f832c32. From this directory:

```
python build_native.py --columns
python build_native.py --columns --android --linked-opt
python -u columns.py --android
```

The qualification driver source-links the same AOEM encrypted_columns and
projection modules. It does not use the production DLL. No payment signing
key or account data is used. Each mobile process receives 9320 bytes via
pipes, including a local test view scalar, 8192 bytes of aggregated
ciphertext and 1024 bytes of siblings. The view scalar must never accompany
a network response. The phone gets no individual rows or notifications.

| Columns | Rows | Bytes per row | Windows reduce us | PKL110 cold recovery us | Warm us |
|---:|---:|---:|---:|---:|---:|
| 2 | 2 | 16384 | 17245 | 44602 | 16904 |
| 4 | 2 | 32768 | 31987 | 40207 | 27770 |
| 7 | 17 | 57344 | 297228 | 43681 | 19243 |

Windows time includes decoding, addition and encoding before projection.
Phone time includes reading and hashing the table on first use, witness
verification and decryption. Excludes ADB, process startup, app UI, signing,
proof generation and network. All three system swap deltas were zero.
The phone recovered 1.5 NOV, u128::MAX and a randomized sum respectively.
Windows checked every total including zero and overflow rejection, wrong
key, malformed input rollback, duplicate keys, reversed split reduction
and changes to key, count, root, slot, column and path.

## Release blockers

At 8192 bytes per account per payment this construction is linear in the
entire cover set. A million positions would require 8192000000 bytes per
row. Restricting updates to a stable merchant group leaks grouping. A
hash of the destination is also linkable. Reject this layout for public
deployment. Further work needs a sublinear, independently verifiable
private write with no per-receipt phone work, authenticated roster changes,
a side-channel review of codeword lookup, and an atomic spent-serial check.
Syntactically valid points do not prove zero cover, exact amount, valid
authorization, or conservation. No UCA settlement, re-spend, or reboot
result is claimed.

AOEM standalone cargo test --locked --offline --features native-uca --lib
native_uca::encrypted_columns passed (1 passed, 70 filtered). The standalone
lockfile now lists the existing optional zeroize dependency.

E reported NOVOCHAT main 28e83dfa, Android ARM64 locked build and PCLM50
6 native tests passed including review invalidation. A Kotlin/JNI probe
exercised foreground and invalidation on the real library. No production
payment approval dialog or enrolled asset signature was exercised.
