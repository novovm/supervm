"""Produce disposable arithmetic vectors for the unprivileged four-seat MP-SPDZ test."""
import hashlib
import json
from pathlib import Path
import secrets
import sys
from tempfile import TemporaryDirectory

from test_party_qualification import install_table, payment, signed_words, split_words, limbs


def vectors():
    value = 100_000_000_000
    transfer = 60_000_000_000
    fee = 1_000_000_000
    lookup = [secrets.randbits(32) for _ in range(8)]
    with TemporaryDirectory() as tmp:
        nodes = [Path(tmp) / str(i) for i in range(4)]
        for node in nodes:
            node.mkdir(mode=0o700)
        install_table(nodes, [(1, lookup, value)])
        old = [(node/"state.shares").read_bytes() for node in nodes]
    batch = secrets.token_bytes(32)
    seats = [dict(party=i, arithmetic_only=batch.hex(), cases={}) for i in range(4)]
    for case in ("valid", "excess", "mirror", "shift", "digest", "absent"):
        word_bytes = hashlib.sha512(b"NOV/isolated/arithmetic-vector-only/" + batch + case.encode()).digest()
        prefix = [int.from_bytes(word_bytes[j:j+4], "big") for j in range(0, 64, 4)]
        tail = [secrets.randbits(32) for _ in range(48)]
        change = value - transfer - fee + int(case == "excess")
        prop = payment(lookup, [value, transfer, transfer, change, fee])
        # Bare arithmetic equalities only. No U32Q frame, credential,
        # controller authorization, ledger entry, receipt or user data.
        equalities = split_words(lookup + limbs(transfer) + tail)
        for i, seat in enumerate(seats):
            mirror = equalities[i] + equalities[(i+1) % 4]
            candidate = list(map(int, prop[i].split()))
            if case == "mirror" and i == 2:
                mirror[-1] ^= 1
            if case == "shift" and i == 1:
                for idx, delta in [(12, 1), (16, 1), (20, -1)]:
                    candidate[idx] = (candidate[idx] + delta) % (1 << 64)
                mirror[8] = (mirror[8] + 1) % (1 << 64)
            local_prefix = prefix.copy()
            if case == "digest" and i == 2:
                local_prefix[0] ^= 1
            fields = [signed_words(local_prefix + tail), old[i], signed_words(candidate), signed_words(mirror)]
            words = b" ".join(fields).decode()
            if len(words.split()) != 448:
                raise RuntimeError("vector layout changed")
            seat["cases"][case] = words
    return seats


if __name__ == "__main__":
    out = Path(sys.argv[1])
    out.mkdir(mode=0o700, exist_ok=False)
    pins = []
    for i, item in enumerate(vectors()):
        folder = out / f"seat-{i}"
        folder.mkdir(mode=0o700)
        data = json.dumps(item, separators=(",", ":")).encode()
        with (folder / "vector.json").open("xb") as f:
            f.write(data)
        pins.append(hashlib.sha256(data).hexdigest())
    print(*pins, sep="\n")
