"""Compile-time extension to the pinned APFL carry program, H3 only."""
from apfl_carry import candidate
import sys

RULE = """
# Four independently supplied policies. No policy words are revealed.
policies = [[sint.get_input_from(p) for _ in range(10)] for p in range(PARTIES)]
for other in policies[1:]:
    checks.append(same_key(other, policies[0]))
rate, up = policies[0][:2]
floor, cap = policies[0][2:6], policies[0][6:]
checks.extend(u32_range(x) for x in policies[0])
checks.extend((1 - ring_equality(rate, 0),
               1 - (10000 - rate).bit_decompose(64)[63],
               ring_equality(up, 0) + ring_equality(up, 1),
               1 - ring_equality(sum(cap), 0)))


def ge_scaled(x, a, y, b, offset=0):
    # Normalize signed low limbs with floor division. With checked inputs
    # abs(delta) < 2^47, so the signed high half is the exact carry.
    carry = offset
    for j in range(LIMBS):
        bits = (x[j] * a - y[j] * b + carry).bit_decompose(64)
        carry = sum(bits[k] * (1 << (k - 32)) for k in range(32, 63)) - bits[63] * (1 << 31)
    return 1 - bits[63]


checks.extend((ge_scaled(fee, 1, floor, 1), ge_scaled(cap, 1, fee, 1)))
# floor <= f <= cap. Unless pinned by a bound, require
# f*10000 <= amount*rate + rounding < (f+1)*10000.
bias = up * 9999
checks.append(1 - (1 - same_key(fee, floor)) *
              (1 - ge_scaled(sent, rate, fee, 10000, bias)))
checks.append(1 - (1 - same_key(fee, cap)) *
              ge_scaled(sent, rate, fee, 10000, bias - 10000))
"""


def program():
    source = candidate()
    for old, new in (
        ("FEE = 1000000000", ""),
        ("        ring_equality(fee[i], FEE if i == 0 else 0),", ""),
        ("valid = all_true(checks)", RULE + "valid = all_true(checks)"),
    ):
        if source.count(old) != 1:
            raise ValueError("recheck APFL program layout")
        source = source.replace(old, new)
    return source


if __name__ == "__main__":
    sys.stdout.write(program())
