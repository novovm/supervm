"""Real Rep4 ring tests on loopback. Arithmetic only, no account or receipt."""
import secrets
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from run_joint_local import run
from test_party_qualification import approval, install_table, payment, signed_words


def check(home):
    with TemporaryDirectory() as tmp:
        nodes = [Path(tmp) / str(i) for i in range(4)]
        for node in nodes:
            node.mkdir(mode=0o700)
        key = [secrets.randbits(32) for _ in range(8)]
        other = key.copy()
        other[-1] ^= 1
        install_table(nodes, [(1, key, 100_000_000_000), (1, other, 10_000_000_000)])
        proposals = payment(key, [100_000_000_000, 60_000_000_000, 60_000_000_000,
                                  39_000_000_000, 1_000_000_000])
        for label, edits in [
            ("consistent", []),
            ("balanced_primary", [(12, 1), (16, 1), (20, -1)]),
            ("mirror_only", [(28 + 12, 1)]),
            ("lookup_high_bit", [(7, 1 << 63)]),
            ("both_local_copies", [(12, 1), (28 + 12, 1)]),
            ("input_reissued", []),
            ("unselected_note_overwritten", []),
            ("duplicate_output", []),
            ("empty_output", []),
            ("one_host_changes_last_word", []),
            ("upper_bit_injected", []),
        ]:
            header = [secrets.randbits(32) for _ in range(16)]
            outputs = [secrets.randbits(32) for _ in range(24)]
            if label == "input_reissued":
                outputs[:8] = key
            elif label == "unselected_note_overwritten":
                outputs[16:] = other
            elif label == "duplicate_output":
                outputs[8:16] = outputs[:8]
            elif label == "empty_output":
                outputs[:8] = [0] * 8
            elif label == "upper_bit_injected":
                outputs[-1] |= 1 << 63
            nullifier = [secrets.randbits(32) for _ in range(8)]
            reviews = approval(key, 60_000_000_000, nullifier + outputs)
            inputs = []
            for i, node in enumerate(nodes):
                values = list(map(int, proposals[i].split()))
                if i == 0:
                    for index, delta in edits:
                        values[index] = (values[index] + delta) % (1 << 64)
                supplied = outputs.copy()
                if i == 0 and label == "one_host_changes_last_word":
                    supplied[-1] ^= 1
                inputs.append(b" ".join((signed_words(header + nullifier + supplied), (node / "state.shares").read_bytes(),
                                          signed_words(values), reviews[i])).decode("ascii"))
            results = run(home, inputs, False, "hidden_query_joint")
            expected = [int(label == "consistent")] + header
            if any(list(map(int, line.split()[1:])) != expected for line in results):
                raise RuntimeError("unexpected Rep4 output for " + label)
            print(label, "accept" if label == "consistent" else "reject", "4/4")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
