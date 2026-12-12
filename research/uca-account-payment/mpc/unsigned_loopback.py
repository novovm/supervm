"""Launch the existing Rust Rep4 host only up to arithmetic and local reservation.
Disposable loopback TLS identities, arithmetic vectors only. No signer seed.
"""
import argparse
import hashlib
import os
from pathlib import Path
import secrets
import subprocess
from tempfile import TemporaryDirectory

from run_joint_local import loopback_port
from test_party_qualification import approval, install_table, payment, private_write, tail_words


def digest(party, state, words):
    body = b"".join(int(w).to_bytes(8, "big", signed=True) for w in words)
    return hashlib.sha256(b"NOV/uca32/rep4/words/v1\x00" + bytes([party, state]) + body).digest()


def exercise(runtime, six, scenario):
    with TemporaryDirectory(prefix="nov-unsigned-review-", dir="/tmp") as tmp:
        root = Path(tmp)
        nodes = [root / f"rep4-party-{i}" for i in range(4)]
        for node in nodes:
            node.mkdir(mode=0o700)
            for name in ("Player-Data", "reservations", "reviewed", "sessions"):
                (node / name).mkdir(mode=0o700)
            for name in ("Programs", "bin"):
                (node / name).symlink_to(runtime / name, target_is_directory=True)
        key = [secrets.randbits(32) for _ in range(8)]
        other = key.copy()
        other[-1] ^= 1
        install_table(nodes, [(1, key, 100_000_000_000), (1, other, 100_000_000_000)])
        amounts = [100_000_000_000, 60_000_000_000, 60_000_000_000, 39_000_000_000, 1_000_000_000]
        if scenario == "inflate":
            amounts[3] += 1
        if scenario == "changed_amount":
            amounts[1] += 1
            amounts[2] += 1
            amounts[3] -= 1
        proposals = payment(other if scenario == "stolen_input" else key, amounts)
        state = [digest(i, True, (n / "state.shares").read_bytes().split()) for i, n in enumerate(nodes)]
        shares = [digest(i, False, p.split()[:28]) for i, p in enumerate(proposals)]
        session = bytes([170]) * 32
        head = (1).to_bytes(8, "big") + secrets.token_bytes(32) + b"U32Q" + (1).to_bytes(8, "big")
        parent = secrets.token_bytes(64)
        binding = hashlib.sha256(b"qualification-only").digest() + secrets.token_bytes(96) + b"".join(state + shares)
        tail = secrets.token_bytes(128)
        if scenario == "conflict":
            # All hosts agree on the same public statement. Only the MPC
            # scan over private old keys detects re-issuing the input.
            tail = tail[:96] + b"".join(w.to_bytes(4, "big") for w in key)
        sessions = [session, bytes([187]) * 32] if scenario == "replay" else [session]
        reviews = {}
        for sid in sessions:
            approved_context = bytearray(head + parent + sid + binding)
            # Frame and all pins below remain internally consistent. Only
            # the independent review belongs to a different context.
            offsets = {
                "stale_parent": len(head) + len(parent) - 1,
                "stale_session": len(head) + len(parent) + len(sid) - 1,
                "stale_packet": len(head) + len(parent) + len(sid) + 31,
                "stale_statement": len(head) + len(parent) + len(sid) + 127,
                "stale_state_pin": len(head) + len(parent) + len(sid) + 255,
            }
            if scenario in offsets:
                approved_context[offsets[scenario]] ^= 1
            approved_effect = hashlib.sha512(b"NOV/uca32/rep4/effect/v1\x00" + approved_context).digest()
            reviews[sid] = approval(key, 60_000_000_000, tail_words(tail, approved_effect))
        if scenario == "changed_nullifier":
            tail = bytes([tail[0] ^ 1]) + tail[1:]
        if scenario == "changed_recipient":
            tail = tail[:32] + tail[64:96] + tail[32:64] + tail[96:]
        # Public encoding vectors used by the roster parser only. No signing or admission.
        roster = b"".join(bytes([i+1]) * 1952 for i in range(4))
        for i, n in enumerate(nodes):
            data = n / "Player-Data"
            subprocess.run(["openssl", "req", "-newkey", "rsa:2048", "-nodes", "-x509",
                            "-subj", f"/CN=P{i}", "-days", "1", "-keyout", data / f"P{i}.key",
                            "-out", data / f"P{i}.pem"], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=True)
            (data / f"P{i}.pem").chmod(0o600)
        base = loopback_port()
        for i, n in enumerate(nodes):
            data = n / "Player-Data"
            for j, peer in enumerate(nodes):
                if i != j:
                    private_write(data / f"P{j}.pem", (peer / "Player-Data" / f"P{j}.pem").read_bytes())
            subprocess.run(["openssl", "rehash", data], check=True)
            private_write(n / "peers.txt", "".join(f"127.0.0.1:{base+j}\n" for j in range(4)).encode())
            private_write(n / "chain.bin", head)
            private_write(n / "parent.bin", parent)
            private_write(n / "roster.bin", roster)
            for sid in sessions:
                current = head + parent + sid
                effect = hashlib.sha512(b"NOV/uca32/rep4/effect/v1\x00" + current + binding).digest()
                frame = current + effect + tail
                pin = n / "reviewed" / sid.hex()
                private_write(pin, frame + state[i] + shares[i])
                private_write(pin.with_suffix(".mirror"), shares[(i+1) % 4])
                private_write(pin.with_suffix(".binding"), binding)
                private_write(pin.with_suffix(".approval"), reviews[sid][i])
                folder = n / "sessions" / sid.hex()
                folder.mkdir(mode=0o700)
                private_write(folder / "statement.bin", frame)
                private_write(folder / "payment.shares", proposals[i])
        features = ["--features", "k13-uca32-six-research"] if six else []
        subprocess.run(["cargo", "test", "--locked", "--offline", *features,
                        "--", "--include-ignored", "--nocapture"],
                       cwd=Path(__file__).parent / "host-review", check=True,
                       env={**os.environ, "NOV_REP4_UNSIGNED_TEST": tmp,
                            "NOV_REP4_SCENARIO": scenario})


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("runtime", type=Path)
    parser.add_argument("--six", action="store_true", help="pin the UCA32 six-slot research suite")
    parser.add_argument("--conflict", action="store_true", help="require MPC to reject input re-issuance")
    parser.add_argument("--faults", action="store_true")
    args = parser.parse_args()
    if args.faults:
        for scenario in ("inflate", "stolen_input", "changed_amount", "changed_nullifier",
                         "changed_recipient", "conflict", "stale_parent", "stale_session",
                         "stale_packet", "stale_statement", "stale_state_pin", "replay"):
            exercise(args.runtime.resolve(), args.six, scenario)
    else:
        exercise(args.runtime.resolve(), args.six, "conflict" if args.conflict else "valid")
