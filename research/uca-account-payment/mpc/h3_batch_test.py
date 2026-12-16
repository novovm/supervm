"""Loopback only. Real Rep4 arithmetic on fresh qualification vectors, no admission."""
from contextlib import ExitStack
from hashlib import sha256
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time

from h3_seats import sealed_input
from run_joint_local import loopback_port
from test_party_qualification import approval, limbs, payment, signed_words, split_words


def vector(amount, rate, up, floor, cap, delta=0, mismatch=False):
    correct = min(cap, max(floor, (amount * rate + 9999 * up) // 10000))
    old = 49 * 10**9
    fee = correct + delta
    header, key, tail = [[secrets.randbits(32) for _ in range(n)] for n in (16, 8, 48)]
    rows = [[] for _ in range(4)]
    for n in range(8):
        parts = split_words([1] + key + limbs(old) if n == 3 else [0] * 13)
        for j in range(4):
            rows[j].extend(parts[j] + parts[(j + 1) % 4])
    proposal = payment(key, [old, amount, amount, old - amount - fee, fee])
    auth = approval(key, amount, tail)
    lane = []
    for j in range(4):
        policy = [rate + int(mismatch and j == 2), up] + limbs(floor) + limbs(cap)
        words = b" ".join([signed_words(header + tail + rows[j]), proposal[j],
                           auth[j], signed_words(policy)]).split()
        if len(words) != 458:
            raise ValueError("wrong H3 input size")
        lane.append(words)
    return lane, [int(delta == 0 and not mismatch)] + header


def run(home, cases):
    profile = {1: "h3_fee", 3: "h3_batch3"}[len(cases)]
    manifest = Path(__file__).with_name(profile + ".sha256")
    for line in manifest.read_text().splitlines():
        pin, name = line.split()
        if sha256((home / name).read_bytes()).hexdigest() != pin:
            raise ValueError("unrecognized artifact")
    lanes, expected = zip(*(vector(*case) for case in cases))
    with tempfile.TemporaryDirectory(dir=home.parent) as tmp, ExitStack() as stack:
        work = Path(tmp)
        (work / "Programs").symlink_to(home / "Programs")
        keys = work / "Player-Data"
        keys.mkdir(mode=0o700)
        for path in (home / "Player-Data").iterdir():
            if path.suffix in (".pem", ".key", ".0"):
                (keys / path.name).symlink_to(path)
        streams = []
        for party in range(4):
            payload = b" ".join(word for col in zip(*(lane[party] for lane in lanes), strict=True)
                                for word in col) + b"\n"
            streams.append(stack.enter_context(sealed_input(keys, party, payload)))
        base = str(loopback_port())
        started = time.monotonic()
        players = []
        try:
            for party, stream in enumerate(streams):
                players.append(subprocess.Popen(
                    [home / "bin/Linux-adx/rep4-ring-party.x", str(party), profile,
                     "-v", "-pn", base, "-h", "127.0.0.1", "-OF", "."],
                    pass_fds=(stream.fileno(),), cwd=work, stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True))
            for idx, proc in enumerate(players):
                out, _ = proc.communicate(timeout=120)
                actual = tuple(list(map(int, x.split()[1:])) for x in out.splitlines()
                               if x.startswith("joint "))
                if proc.returncode or actual != expected:
                    raise RuntimeError(f"P{idx} invalid status or ordered results")
                if idx == 0:
                    for line in out.splitlines():
                        if line.startswith(("Time =", "Data sent =", "Global data sent =", "Timer 1", "Time1 =", "Spent ")):
                            print(line.strip())
            print(profile, "4/4", [x[0] for x in expected],
                  f"wall={time.monotonic()-started:.6f}s", flush=True)
        finally:
            for proc in players:
                if proc.poll() is None:
                    proc.kill()
                proc.wait()


if __name__ == "__main__":
    os.umask(0o077)
    home = Path(sys.argv[1]).resolve()
    standard = (10**9, 10, 1, 0, 2**128 - 1)
    small = (10001, 3333, 0, 0, 2**128 - 1)
    bounded = (10**7, 40, 1, 5, 500)
    for case in (standard, small, bounded):
        run(home, [case])
    run(home, [standard, small, bounded])
    run(home, [small, standard + (1,), bounded])
    run(home, [standard + (0, True), small, bounded + (-1,)])
