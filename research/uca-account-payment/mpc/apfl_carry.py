"""Generate a separate research program. Never overwrite the pinned qualification."""
import hashlib
from pathlib import Path
import sys


def candidate():
    raw = Path(__file__).with_name("hidden_query_joint.mpc").read_bytes().replace(b"\r\n", b"\n")
    if hashlib.sha256(raw).hexdigest() != "d9fbf8a0de1c41e9a08de5a7e2c376649c05b642f9c4bfb5846fa9a8494b6329":
        raise ValueError("baseline changed; re-audit transformation")
    source = raw.decode()
    # Reuse all input parsing, masks, independent approval and header checks.
    pre = source[:source.index("matches = []")]
    scan = source[source.index("for occupied, key, balance, consistent in state:"):
                  source.index("    matches.append(selected)")]
    amounts = source[source.index("claimed, requested, sent, change, fee ="):source.index("carry = sint(0)")]
    return pre + amounts + "matches = []\n" + scan + """
    # Exactly one selected row; constrain it to the full four-limb claim.
    checks.append(1 - selected * (1 - same_key(balance, claimed)))
    checks.extend(1 - selected * earlier for earlier in matches)
    matches.append(selected)
checks.append(1 - all_true(1 - selected for selected in matches))

# With base B=2^32, sent+change+fee-claimed+2 = B*carry_out + (2-carry_in).
# Decompose all four deltas independently. Reject negative ring wrap, every
# middle bit, out-of-range carries and any disagreement across boundaries.
prev_lo, prev_hi = 0, 0
for i in range(LIMBS):
    checks.extend(u32_range(value[i]) for value in (claimed, requested, sent, change, fee))
    checks.extend((
        ring_equality(requested[i], sent[i]),
        ring_equality(fee[i], FEE if i == 0 else 0),
    ))
    delta = (sent[i] + change[i] + fee[i] - claimed[i] + 2).bit_decompose(64)
    checks.append(all_true(1 - b for b in delta[2:32] + delta[34:]))
    # For the two bits (lo,hi) of a valid carry 0..2, the bits of 2-c
    # are (lo,1-lo-hi). Both sides are bits when the carry check holds.
    for bit, expected in ((delta[0], prev_lo), (delta[1], 1 - prev_lo - prev_hi)):
        checks.append(1 - (bit - expected) * (bit - expected))
    prev_lo, prev_hi = delta[32:34]
    checks.append(1 - prev_lo * prev_hi)
checks.extend((1 - prev_lo, 1 - prev_hi, 1 - ring_equality(sum(sent), 0)))
""" + source[source.index("valid = all_true(checks)"):]


if __name__ == "__main__":
    with (Path(sys.argv[1]) / "apfl_carry.mpc").open("xb") as output:
        output.write(candidate().encode())
