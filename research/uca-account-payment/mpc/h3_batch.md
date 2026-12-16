# H3 SIMD arithmetic qualification, 2026-12-17

WSL Ubuntu-24.04, MP-SPDZ 0.4.4, four loopback Rep4 players. No admission,
signing, remote network, state mutation, or chain transaction. One player
invocation per seat for three independent fee relations. Width three is a
test shape only. No resident request service or scheduling policy is implied.

The generator pins the scalar h3_fee source and maps every input to a vector.
The runner transposes the four sets of 458-word rows by lane. The multiplier,
carry, fee clamps, approval and mirror checks apply separately in every lane.
The runner checks each player's exact sequence of decision bits and all 16
header words per lane. Each case has independent random shares and header.
No cross-lane nullifier or consensus check is provided.

## Reproduction

Set MPC to this directory. From the existing qualification MP-SPDZ home
with local nonproduction test certificates and the pinned h3_fee artifacts:

    python3 -B "$MPC/h3_batch.py" 3 > Programs/Source/h3_batch3.mpc
    python3 -B compile.py -E rep4-ring -R 64 h3_batch3
    sha256sum -c "$MPC/h3_batch3.sha256"
    python3 -B "$MPC/h3_batch_test.py" "$PWD"

Generated source SHA256 31642229acc1051d6d1ffb4c8ef0509305fe55fbb3161b4f45729945ae21ed2f.
Verbose evidence h3_batch_verbose.txt SHA256 17a4a70ffee088f0b38d9b0c5a8f7222363bf335eb97dd73a5496ca5062cb376.

## Observations

Single paired workload, fresh inputs in each run. Start before first launch
and finish after checking all four outputs. Excludes vector generation and
sealing. Same three valid amount cases (49 NOV example, fractional rounding,
capped fee) run sequentially then together. The measured wall time includes
process startup, setup and teardown. P0's internal phases do not isolate TLS.

| Metric | Three fresh starts summed | SIMD three lanes |
| --- | ---: | ---: |
| Wall seconds | 0.904494 | 0.408351 |
| P0 online rounds | 345 | 115 |
| P0 offline rounds | 99 | 93 |
| P0 approximate total rounds | 447 | 209 |
| Global sent MB | 36.3966 | 35.0639 |

For SIMD, P0 reports 0.125569 s online (0.0410676 communication), 0.0614872 s
offline (0.0314349 communication). Player counters are not RTTs. SIMD mainly
amortizes online dependencies and launch costs. It does not lower single-lane
online depth. Earlier run without verbose diagnostics measured 1.430867 s
versus 0.688515 s. Neither run predicts four-machine latency.

Mixed cases also passed all four seats: [1,0,1] rejects a one-atom overcharge
despite equal reduction of change. [0,1,0] rejects one seat's rate mismatch
and a one-atom undercharge with compensating change. These arithmetic
qualification vectors do not authorize use of any issued note.
