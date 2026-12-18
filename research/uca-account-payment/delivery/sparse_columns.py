"""Public access-pattern cost and leakage control. Never a payment admission path."""
import hashlib
import secrets
import sys

from columns import call, check, encode, mobile, pin, table, width


def index(i):
    return i.to_bytes(4, "little")


def exercise(size):
    # Only touched positions have test keys. This tests sparse address space,
    # not a registered population or real UCA lookup.
    k = (size - 1).bit_length()
    rng = secrets.SystemRandom()
    target = rng.randrange(size)
    keys = {}
    rows = []
    sets = []
    payments = [10**9, 500000000, secrets.randbits(118)]
    for value in payments:
        others = rng.sample(range(size - 1), k - 1)
        chosen = sorted([target] + [j + (j >= target) for j in others])
        sets.append(set(chosen))
        for i in chosen:
            if i not in keys:
                s = encode(secrets.randbits(128)) + encode(secrets.randbits(125))
                keys[i] = (s, call("key", s))
        request = index(k) + b"".join(keys[i][1] for i in chosen)
        request += b"".join(encode(value if i == target else 0) for i in chosen)
        cells = call("seal", request)
        rows.append(secrets.token_bytes(32) + b"".join(
            index(i) + keys[i][1] + cells[j*width:(j+1)*width]
            for j, i in enumerate(chosen)))
    print("space", size, "columns", k, "row_bytes", len(rows[0]),
          "common_after_two", len(sets[0] & sets[1]),
          "common_after_three", len(set.intersection(*sets)),
          "expected_extra_after_two", (k-1)**2 / (size-1))
    request = index(target) + index(k)
    out = call("sparse", request + b"".join(rows))
    check(out == call("sparse-split", request + b"".join(reversed(rows))))
    check(len(out) == 40 + width + 1024)
    call("sparse", request + rows[0] * 2, reject=True)
    call("sparse-split", request + rows[0] * 2, reject=True)
    call("sparse", request + rows[0] + rows[1][:-32] + bytes(32), reject=True)
    opening = b"".join(keys[target]) + out
    expected = encode(sum(payments)) * 2
    check(call("recover", opening) == expected)
    if "--android" in sys.argv:
        mobile(opening, expected)
    print("aggregate and conflicts checked")


if __name__ == "__main__":
    raw = call("alphabet", index(100000))
    check(hashlib.sha256(raw).hexdigest() == pin)
    table.write_bytes(raw)
    for size in (1024, 1000000, 100000000):
        exercise(size)
