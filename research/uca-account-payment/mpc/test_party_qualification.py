"""Single-host integration test for node-local Rep4 qualification, using loopback only."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import secrets
import subprocess
from tempfile import TemporaryDirectory

from run_joint_local import loopback_port


def private_write(path, data):
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as file:
        file.write(data)


def split_words(words):
    parties = [[] for _ in range(4)]
    for word in words:
        for party in parties[:-1]:
            share = secrets.randbits(64)
            party.append(share)
            word -= share
        parties[-1].append(word & 0xFFFF_FFFF_FFFF_FFFF)
    return parties


def limbs(amount):
    return [amount >> (32 * index) & 0xFFFF_FFFF for index in range(4)]


def signed_words(words):
    return " ".join(
        str(value - (1 << 64) if value >= (1 << 63) else value) for value in words
    ).encode()


def approval(key, amount, identifiers):
    # Separate random mask from payment(), never derived from its shares.
    assert len(key) == 8 and len(identifiers) == 48
    shares = split_words(key + limbs(amount) + identifiers)
    return [signed_words(row + shares[(i + 1) % 4]) for i, row in enumerate(shares)]


def tail_words(tail, effect):
    assert len(tail) == 128 and len(effect) == 64
    words = tail + effect
    return [int.from_bytes(words[i:i+4], "big") for i in range(0, len(words), 4)]


class ArithmeticVector(list):
    # Test-only clear inputs from the qualification data generator.
    pass


def payment(key, amounts):
    shares = split_words(key + sum(map(limbs, amounts), []))
    vector = ArithmeticVector(signed_words(row + shares[(i + 1) % 4]) for i, row in enumerate(shares))
    vector.authorized_input = key.copy()
    vector.authorized_amount = amounts[1]
    return vector


def install_table(nodes, rows):
    accounts = [[] for _ in nodes]
    blank = (0, [0] * 8, 0)
    for active, key, amount in rows + [blank] * (8 - len(rows)):
        separate = split_words([active] + key + limbs(amount))
        for index, words in enumerate(accounts):
            words.extend(separate[index] + separate[(index + 1) % 4])
    for node, words in zip(nodes, accounts, strict=True):
        state = node / "state.shares"
        state.unlink(missing_ok=True)
        private_write(state, signed_words(words))


def prepare(root, runtime, enroller):
    nodes = []
    certificates = []
    for index in range(4):
        subprocess.run([enroller, str(index), root], stdout=subprocess.DEVNULL, check=True)
        node = root / f"rep4-party-{index}"
        nodes.append(node)
        (node / "bin").symlink_to(runtime / "bin", target_is_directory=True)
        (node / "Programs").symlink_to(runtime / "Programs", target_is_directory=True)
        (node / "Player-Data").mkdir(mode=0o700)
        (node / "sessions").mkdir(mode=0o700)
        (node / "reservations").mkdir(mode=0o700)
        (node / "reviewed").mkdir(mode=0o700)
        key = node / "Player-Data" / f"P{index}.key"
        certificate = node / "Player-Data" / f"P{index}.pem"
        subprocess.run(
            ["openssl", "req", "-newkey", "rsa:2048", "-nodes", "-x509", "-sha256",
             "-subj", f"/CN=P{index}", "-days", "1", "-out", certificate, "-keyout", key],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True,
        )
        certificate.chmod(0o600)
        certificates.append(certificate.read_bytes())
    roster = b"".join((node / "receipt.pub").read_bytes() for node in nodes)
    chain = (1).to_bytes(8, "big") + secrets.token_bytes(32) + (1).to_bytes(4, "big") + (1).to_bytes(8, "big")
    parent = secrets.token_bytes(64)
    for node in nodes:
        private_write(node / "roster.bin", roster)
        private_write(node / "chain.bin", chain)
        private_write(node / "parent.bin", parent)
        for index, certificate in enumerate(certificates):
            name = node / "Player-Data" / f"P{index}.pem"
            if not name.exists():
                private_write(name, certificate)
        subprocess.run(["openssl", "rehash", node / "Player-Data"], check=True)
    return nodes, chain + parent


def start_session(nodes, head, records, mismatch=None, nullifier=None):
    session_id = secrets.token_bytes(32)
    if nullifier is None:
        nullifier = secrets.token_bytes(32)
    statement = head + session_id + secrets.token_bytes(64) + nullifier + secrets.token_bytes(96)
    reviews = approval(records.authorized_input, records.authorized_amount, tail_words(statement[-128:], statement[-192:-128]))
    for index, (node, proposal) in enumerate(zip(nodes, records, strict=True)):
        private_write(node / "reviewed" / (session_id.hex() + ".approval"), reviews[index])
        directory = node / "sessions" / session_id.hex()
        directory.mkdir(mode=0o700)
        body = statement
        if index == mismatch:
            body = statement[:-1] + bytes([statement[-1] ^ 1])
        private_write(directory / "statement.bin", body)
        private_write(directory / "payment.shares", proposal)
    return session_id.hex()


def group(peer_tool, nodes, session, missing=None):
    base_port = loopback_port()
    peers = "".join(f"127.0.0.1:{base_port + index}\n" for index in range(4)).encode()
    for node in nodes:
        path = node / "peers.txt"
        path.unlink(missing_ok=True)
        private_write(path, peers)
    with ExitStack() as stack:
        processes = [
            stack.enter_context(subprocess.Popen(
                [peer_tool, "qualify", node, session],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ))
            for index, node in enumerate(nodes) if index != missing
        ]
        return [(*process.communicate(timeout=18), process.returncode) for process in processes]


def single(peer_tool, node, session, mode="qualify"):
    return subprocess.run([peer_tool, mode, node, session], capture_output=True, timeout=16)


def test(runtime, enroller, peer_tool):
    with TemporaryDirectory(prefix="nov-party-qualification-") as temporary:
        nodes, head = prepare(Path(temporary), runtime, enroller)
        first = [secrets.randbits(32) for _ in range(8)]
        second = [secrets.randbits(32) for _ in range(8)]
        rows = [(1, first, 100_000_000_000), (1, second, 70_000_000_000)]
        install_table(nodes, rows)
        amounts = [100_000_000_000, 60_000_000_000, 60_000_000_000, 39_000_000_000, 1_000_000_000]
        valid = payment(first, amounts)
        nullifier = secrets.token_bytes(32)
        session = start_session(nodes, head, valid, nullifier=nullifier)
        runs = group(peer_tool, nodes, session)
        assert all(result == 0 for _, _, result in runs), runs
        receipts = nodes[0] / "sessions" / session / "receipts"
        receipts.mkdir(mode=0o700)
        for index, node in enumerate(nodes):
            signature = (node / "sessions" / session / "qualified.sig").read_bytes()
            private_write(receipts / f"P{index}.sig", signature)
        assert single(peer_tool, nodes[0], session, "verify").returncode == 0
        assert single(peer_tool, nodes[0], session).returncode != 0
        (receipts / "P3.sig").unlink()
        assert single(peer_tool, nodes[0], session, "verify").returncode != 0
        private_write(receipts / "P3.sig", (receipts / "P2.sig").read_bytes())
        assert single(peer_tool, nodes[0], session, "verify").returncode != 0
        print("qualification_valid=4/4 aggregation=pass replay=reject missing_or_replaced_signature=reject")

        conflict = start_session(nodes, head, valid, nullifier=nullifier)
        runs = group(peer_tool, nodes, conflict)
        assert all(result != 0 and b"nullifier is already reserved" in err for _, err, result in runs), runs
        assert all(not (node / "sessions" / conflict / "qualified.sig").exists() for node in nodes)
        print("second_session_same_public_nullifier=reject")

        invalid = start_session(nodes, head, valid, mismatch=1)
        runs = group(peer_tool, nodes, invalid)
        assert all(result != 0 and b"Rep4 rejected" in err for _, err, result in runs), runs
        assert all(not (node / "sessions" / invalid / "qualified.sig").exists() for node in nodes)

        wrong = payment(first, [*amounts[:3], amounts[3] + 1, amounts[4]])
        invalid = start_session(nodes, head, wrong)
        runs = group(peer_tool, nodes, invalid)
        assert all(result != 0 and b"Rep4 rejected" in err for _, err, result in runs), runs

        alternative = payment(second, [70_000_000_000, 50_000_000_000, 50_000_000_000, 19_000_000_000, 1_000_000_000])
        runs = group(peer_tool, nodes, start_session(nodes, head, alternative))
        assert all(result == 0 for _, _, result in runs), runs

        unknown = payment([a ^ 1 for a in first], amounts)
        runs = group(peer_tool, nodes, start_session(nodes, head, unknown))
        assert all(result != 0 and b"Rep4 rejected" in err for _, err, result in runs), runs

        state = nodes[1] / "state.shares"
        original = state.read_bytes()
        substituted = [int(word) & 0xFFFF_FFFF_FFFF_FFFF for word in original.split()]
        # Change the first amount limb of the unselected row. A valid selected
        # balance and valid ranges can only fail here on the replica comparison.
        substituted[26 + 9] = (substituted[26 + 9] + 1) & 0xFFFF_FFFF_FFFF_FFFF
        state.write_bytes(signed_words(substituted))
        runs = group(peer_tool, nodes, start_session(nodes, head, valid))
        assert all(result != 0 and b"Rep4 rejected" in err for _, err, result in runs), runs
        state.write_bytes(original)

        install_table(nodes, rows + [(1, first, 100_000_000_000)])
        runs = group(peer_tool, nodes, start_session(nodes, head, valid))
        assert all(result != 0 and b"Rep4 rejected" in err for _, err, result in runs), runs
        install_table(nodes, rows)
        print("private_two_rows=pass missing_or_duplicate_match=reject modified_peer_share=reject")

        stale = start_session(nodes, head[:-1] + bytes([head[-1] ^ 1]), valid)
        result = single(peer_tool, nodes[0], stale)
        assert result.returncode != 0 and b"parent" in result.stderr
        assert not (nodes[0] / "sessions" / stale / "attempted").exists()

        missing = start_session(nodes, head, valid)
        runs = group(peer_tool, nodes, missing, missing=3)
        assert all(result != 0 and b"failed or timed out" in err for _, err, result in runs), runs
        assert all(not (node / "sessions" / missing / "qualified.sig").exists() for node in nodes)
        print("mismatched_digest=reject conservation=reject wrong_parent=reject missing_peer=reject")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("runtime", type=Path)
    parser.add_argument("examples", type=Path)
    args = parser.parse_args()
    test(args.runtime.resolve(), args.examples.resolve() / "enroll_rep4_party",
         args.examples.resolve() / "qualify_rep4_party")
