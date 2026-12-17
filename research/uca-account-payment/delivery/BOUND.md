## 2026-12-17 selection decision

No suite selected. HPKE is excluded from new payment selection. The historical
implementation remains untouched. A candidate must demonstrate the complete
single-payment proof on the target phone within one second including all three
outputs, authenticated current recipient grants, authorized spend, membership,
nullifier, fee and conservation. Report cold preparation separately. Do not
add independent component timings to claim a payment result.

### Rejected Pallas + SHA bridge measurement

On the same local qualification setup as NATIVE.md, use the existing pinned
SHA sources in delivery-compare, python build_native.py --bridge, then
python build_native.py --bridge --android and python -B -u bound_pair.py.
No transaction broadcast or node writes. Windows and PKL110 used the same
three fresh output openings and intent pins with independent ephemeral scalars.
Amounts in NOV were 1, 47.999 and 0.001. These are output vectors only.
No H2 input was spent. This is a native ARM64 CLI test, not NOVOCHAT.

The circuit equality-copies the private account, amount, blind, nullifier-key
commitment and scope into AOEM SHA-256 constraints. Three lanes share SHA
columns. Each row ends with four 128-bit limbs of the existing V2 note and
recovery digest. The verifier hashes NVPALL01 plus the canonical first twelve
fields and checks the recovery digest. The Python reference independently
recomputed all six pairs of note and digest across both runs. The bridge
does not yet verify a payment proof or a chain grant. Existing V2 viewing
claims authenticate X25519 keys, not Pallas points. Do not reinterpret them.
The local intent pins are not a substitute for proof of current authority.

| One paired sample | Windows CPU | PKL110 |
| --- | ---: | ---: |
| Prepare ms | 1855 | 7493 |
| Pure proof ms | 1530 | 6658 |
| Prove including self-check, excluding prepare, us | 1541846 | 6721871 |
| Prover wall including export and transport ms | 3422 | 14360 |
| Peak prover | 313319424 bytes working set | 277072 KiB VmHWM |
| Independent verify (first, warm, repeat) us | 14714 / 15317 / 13740 | 63591 / 52045 / 57886 |
| Verify with preparation, first ms | 1331 | 5461 |
| Peak verifier | 19685376 bytes working set | 13468 KiB VmHWM |

Both proofs 30880 bytes, each delivery frame 32704 bytes. Phone verified
Windows frame. Windows verified phone frame in 16682 / 14042 / 13045 us.
All outputs recovered offline on Windows. Wrong keys, altered ciphertext,
public field changes and a re-proved wrong recipient with original intent
were rejected. Phone cumulative pswpin/out deltas 7 / 6212 pages, below
8192 combined in this sample. Earlier Android attempt stopped on truncated
binary input. The harness now pipes Base64 through adb shell in both directions.

Windows executable SHA256 2230ad02290010188105c44cc40b30af88126a9d1cc835e78c149645af6b38ed
Android executable SHA256 d98de1f5744b74503997da6b805c9c077dee0a4b1f70782f9a05a4fdde0fc5e3
Combined intent SHA256 d487b1a2a461fe04ebcc9548d0041f092a510adde78a9eecf8c99313f1bd295c
Windows frame SHA256 9b2a61e4db8b12224e5b9c650dacae101d85d497a687f64c43cbdb711483636c
