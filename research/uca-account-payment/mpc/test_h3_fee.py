"""Actual four-player Rep4 fee arithmetic vectors, no admission rights."""
from pathlib import Path
import secrets
import sys

from run_joint_local import run
from test_party_qualification import approval, limbs, payment, signed_words, split_words

MAX = (1 << 128) - 1


def trial(home, label, amount, rate, up, floor, cap, charge, valid):
    old = amount + charge + 17
    assert old <= MAX
    header, key, tail = [[secrets.randbits(32) for _ in range(n)] for n in (16, 8, 48)]
    rows = [[] for _ in range(4)]
    for n in range(8):
        shares = split_words([1] + key + limbs(old) if n == 3 else [0] * 13)
        for j in range(4):
            rows[j].extend(shares[j] + shares[(j + 1) % 4])
    proposal = payment(key, [old, amount, amount, 17, charge])
    auth = approval(key, amount, tail)
    rule = [rate, up] + limbs(floor) + limbs(cap)
    inputs = [b" ".join([signed_words(header + tail + rows[j]), proposal[j],
                         auth[j], signed_words(rule)]).decode() for j in range(4)]
    results = run(home, inputs, False, "h3_fee")
    if len(results) != 4 or any(list(map(int, x.split()[1:])) != [int(valid)] + header
                                for x in results):
        raise RuntimeError("unexpected decision " + label)
    print(label, valid, "4/4", flush=True)


if __name__ == "__main__":
    home = Path(sys.argv[1]).resolve()
    for label, amount, rate, up, floor, cap in [
        ("exact", 10**9, 10, 1, 0, MAX),
        ("down", 10001, 3333, 0, 0, MAX),
        ("up", 10001, 3333, 1, 0, MAX),
        ("minimum", 19, 1, 1, 42, MAX),
        ("cap", 2**101, 9999, 0, 0, 2**65),
        ("wide", 2**126 + 19, 9876, 1, 0, MAX),
        ("full", 2**112 - 1, 10000, 0, 0, MAX),
    ]:
        quote = min(cap, max(floor, (amount * rate + 9999 * up) // 10000))
        for delta in (0, -1, 1):
            trial(home, label + str(delta), amount, rate, up, floor, cap,
                  quote + delta, delta == 0)
    for rate, up, floor, cap in [(0, 0, 1, MAX), (10001, 0, 1, MAX),
                                (1, 2, 1, MAX), (1, 1, 2, 1), (1, 0, 0, 0)]:
        trial(home, "invalid-policy", 10000, rate, up, floor, cap, 1, False)
