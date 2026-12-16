"""Capacity experiment only. No chain inputs, user data or payment proofs.

Compute exact branch counts for deterministic lab keys. A compressed binary
Patricia tree branches once at the first differing bit of each sorted interval.
Compare to sibling occupancy directly on a small instance.
"""
from bisect import bisect_left
from collections import Counter
from hashlib import sha256
from math import ceil


def digest(index):
    key = b"capacity-only/" + index.to_bytes(8, "big")
    data = b"novovm-state-patricia-v1:key\0" + len(key).to_bytes(8, "big") + key
    return int.from_bytes(sha256(data).digest(), "big")


def depths(keys):
    result = [0] * len(keys)
    todo = [(0, len(keys), 0)]
    while todo:
        lo, hi, depth = todo.pop()
        if hi - lo == 1:
            result[lo] = depth
            continue
        bit = (keys[lo] ^ keys[hi - 1]).bit_length() - 1
        boundary = ((keys[lo] >> bit) + 1) << bit
        mid = bisect_left(keys, boundary, lo, hi)
        assert lo < mid < hi
        todo.extend(((lo, mid, depth + 1), (mid, hi, depth + 1)))
    return result


if __name__ == "__main__":
    small = sorted(map(digest, range(100)))
    assert depths(small) == [len({(x ^ y).bit_length() for y in small if x != y})
                             for x in small]
    assert max(depths([0] + [1 << i for i in range(256)])) == 256
    print("lab_leaves p50 p95 p99 max fit10")
    for count in (100, 500, 1000, 2000, 10000, 100000, 1000000):
        hist = Counter(depths(sorted(map(digest, range(count)))))
        def quantile(q):
            return next(i for i in sorted(hist)
                        if sum(hist[j] for j in hist if j <= i) >= ceil(count*q))
        print(count, quantile(.5), quantile(.95), quantile(.99), max(hist),
              sum(hist[j] for j in hist if j <= 10))
