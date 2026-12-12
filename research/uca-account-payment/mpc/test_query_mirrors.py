"""Real Rep4 ring tests on loopback. Arithmetic only, no account or receipt."""
import secrets
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from run_joint_local import run
from test_party_qualification import install_table, payment, signed_words


def check(home):
    with TemporaryDirectory() as tmp:
        nodes = [Path(tmp) / str(i) for i in range(4)]
        for node in nodes:
            node.mkdir(mode=0o700)
        key = [secrets.randbits(32) for _ in range(8)]
        install_table(nodes, [(1, key, 100_000_000_000)])
        proposals = payment(key, [100_000_000_000, 60_000_000_000, 60_000_000_000,
                                  39_000_000_000, 1_000_000_000])
        for label, edits in [
            ("consistent", []),
            ("balanced_primary", [(12, 1), (16, 1), (20, -1)]),
            ("mirror_only", [(28 + 12, 1)]),
            ("lookup_high_bit", [(7, 1 << 63)]),
            ("both_local_copies", [(12, 1), (28 + 12, 1)]),
        ]:
            header = [secrets.randbits(32) for _ in range(16)]
            inputs = []
            for i, node in enumerate(nodes):
                values = list(map(int, proposals[i].split()))
                if i == 0:
                    for index, delta in edits:
                        values[index] = (values[index] + delta) % (1 << 64)
                inputs.append(b" ".join((signed_words(header), (node / "state.shares").read_bytes(),
                                          signed_words(values))).decode("ascii"))
            results = run(home, inputs, False, "hidden_query_joint")
            expected = [int(not edits)] + header
            if any(list(map(int, line.split()[1:])) != expected for line in results):
                raise RuntimeError("unexpected Rep4 output for " + label)
            print(label, "reject" if edits else "accept", "4/4")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
