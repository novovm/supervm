"""Offline checks for the disposable lab vectors only. Never use with real shares."""
import sys
from pathlib import Path
import arithmetic_lab as lab


def check(folder):
    lab.package(folder / "common")
    packets = [(folder / f"seat-{i}/vector.json").read_bytes() for i in range(4)]
    endpoint_data = "".join(f"192.168.240.{i+1}:{port}\n"
                            for i, port in enumerate(lab.PORTS)).encode()
    lab.peers(endpoint_data, lab.digest(endpoint_data))
    bad = [endpoint_data[::-1], endpoint_data.replace(b".1:", b".2:"),
           endpoint_data.replace(b"192.168.", b"127.0."), endpoint_data.replace(b"49081", b"49083")]
    for data in bad:
        try:
            lab.peers(data, lab.digest(data))
        except ValueError:
            continue
        raise RuntimeError("invalid peer list accepted")
    for i in range(4):
        for wrong in (packets[i] + b"x", packets[(i + 1) % 4]):
            try:
                lab.vector(wrong, i, "valid")
            except ValueError:
                continue
            raise RuntimeError("modified or foreign vector accepted")

    # These are the pinned mathematical examples generated for this binary,
    # not ledger records. Only their comparison results reach stdout.
    modulus = 1 << 64
    tags = set()
    for case in lab.CASES:
        rows = [list(map(int, lab.vector(raw, i, case).split())) for i, raw in enumerate(packets)]
        if case == "digest":
            rows[2][0] ^= 1
        lab.require(all(r[:64] == rows[0][:64] for r in rows), "header mismatch")
        tags.add(tuple(rows[0][:16]))
        mismatches = []

        def block(start, n):
            for i in range(4):
                if rows[i][start+n:start+2*n] != rows[(i+1) % 4][start:start+n]:
                    mismatches.append((i, start))
            return [sum(r[j] for r in rows) % modulus for j in range(start, start+n)]

        state = [block(64+26*j, 13) for j in range(8)]
        proposal = block(272, 28)
        comparison = block(328, 60)
        lab.require(mismatches == {"mirror": [(2, 328)], "shift": [(0, 272), (0, 328)]}.get(case, []),
                    "wrong replicated component changed")
        lab.require(state[0][0] == 1 and not any(any(row) for row in state[1:]), "unexpected state layout")
        lab.require(proposal[:8] == state[0][1:9] == comparison[:8], "wrong lookup")
        lab.require(proposal[8:12] == state[0][9:], "wrong input")
        lab.require(proposal[12:16] == proposal[16:20] == comparison[8:12], "wrong amount")
        lab.require(comparison[12:] == rows[0][16:64], "wrong tail")
        old, _, paid, change, fee = [sum(x << (32*j) for j, x in enumerate(proposal[i:i+4]))
                                    for i in range(8, 28, 4)]
        lab.require(paid + change + fee - old == int(case == "excess"), "wrong conservation residual")
        print(case, "offline_vector_checked")
    lab.require(len(tags) == len(lab.CASES), "case identifier repeated")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
