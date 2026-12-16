> Historical qualification at or before 65fd220f. The payment share adapter and
> Rep4 runner have been removed from the node and protocol. These commands
> and worker requirements do not apply to current ordinary NOV payments.

# H3 fee arithmetic qualification

The original 448-word U32Q qualification stays pinned to its old bytecode.
Never interpret a U32Q result as an H3 decision. Generate h3_fee from the
pinned carry program. This separate 458-word input profile adds rate in basis
points, round-up flag, four little-endian u32 minimum limbs and four maximum
limbs per party. The existing statement already binds the fee digest, including
the vault reference, chain, genesis and effect contract. The host checks it
against PrivateNovFeePolicyV1 and checks the actual recipient. The arithmetic
program checks all four copies and computes the following relation privately.

Let x be sent atoms, r the rate, m the minimum and M the maximum. Require
1 <= r <= 10000, flag in {0,1}, 0 <= m <= f <= M and M > 0. Put
t = x*r + flag*9999. Except at f=m require 10000*f <= t. Except at
f=M require t < 10000*(f+1). These inequalities uniquely select
clamp(floor(t/10000),m,M), including m=M and the unsigned 128-bit boundary.
Each signed limb difference including carry has absolute value below 2^47.
Arithmetic right shift by 32 implements floor division even on a borrow.
The sign of the last delta is the sign of the entire scaled difference.
All monetary limbs are range checked before accepting. No amount is opened.

## Reproduction

On Ubuntu with the existing MP-SPDZ qualification installation, separate test
certificates and pinned player, set MPC to this source directory and run
from the MP-SPDZ home using a fresh program name h3_fee.

```sh
python3 -B "$MPC/h3_fee.py" > Programs/Source/h3_fee.mpc
python3 -B compile.py -E rep4-ring -R 64 h3_fee
sha256sum -c "$MPC/h3_fee.sha256"
python3 -B "$MPC/test_h3_fee.py" "$PWD"
```

For the node test follow ../H3-TEN.md and set NOV_H3_REP4=1 and NOV_REP4_HOME
to the Linux directory. The test uses the existing H2 fixture and starts
separate Rep4 players on loopback only after the ten-slot verifier succeeds.
The program never consumes a Halo2 success bit. The test supplies the same
openings locally for state and proposed shares. The approval is also prepared
locally. This cannot establish independent provisioning or multi-host security.

## Remaining boundaries

A real seat must derive its own policy and vault authorization from the same
certified parent and active height. A versioned distributed adapter must pin
the ten-slot packet bytes and policy, hidden state and intent before dispatch.
Four matching policies could all be wrong if they came from one proposer.
No H3 admission or production signature follows from these results.

The 35476-byte packet binds three ciphertext digests. It carries no HPKE
delivery proofs. The issuance verifier exposes amount at index 4, owner at
5..6 and claim digest at 7..8. Reusing it unmodified leaks payment details.
The Rep4 fee program checks no encryption. Require a privacy-preserving proof
of the same openings, current receiver authorization, nullifier secret
commitment and encryption for every ordered output before admitting payments.
A hash of an arbitrary ciphertext does not demonstrate decryptability.

## Physical seat transport (no admission)

Run actual_private_reward_spend_review with NOV_H3_REP4 and both pinned
NOV_TEN_EXE and NOV_H3_DELIVERY verifiers. For a separate physical run set
NOV_H3_SEAL_TLS_SHA256 to the approved SHA-256 of P0..P3 PEMs concatenated
in order. The coordinator's private ~/nov-h3-seats/public must contain the
four corresponding fresh lab certificates. The valid case writes one
authenticated CMS envelope per seat in a new sealed/ directory instead of
running the valid case locally. Negative cases still run locally. Do not
redistribute this directory. Send only the intended envelope to each seat,
with its digest and the common session via an authenticated control path.
Never use production keys or production shares.

Each Linux non-root seat has its own private working directory, tls/ with
the four pinned public certificates and only its own local key, and its own
P<i>.cms. Use a verified kit with h3_seats.py, arithmetic_lab.py, peers.txt,
h3_fee.sha256 and the files listed there. Run python3 -B kit/h3_seats.py
PARTY TLS_SHA256 PEERS_SHA256 0 for preflight, then replace 0 with
UNIX_START CMS_SHA256 SESSION_HEX for a single attempt. Each input is sealed in an inherited Linux memfd just before launch.
Burn the session on any failure. Require four matching verified echoes and
successful exits. A failed or absent player cannot authorize any writes.

The session binds fresh randomness and the coordinator's digest of the
certified parent block and state, ten-slot packet, ordered delivery frame,
statement and two signatures. The arithmetic checks consistency of supplied
shares. Remote seats do not yet reconstruct certified state, validate the
packet themselves or certify the hidden viewing grant. No receipt is issued.
