"""Run in a fresh scratch MP-SPDZ root using unshare -Urn and fresh test TLS only."""
from pathlib import Path
import re
import argparse
import secrets
import subprocess
from tempfile import TemporaryDirectory
import time

from prepare_arithmetic_lab import vectors
from run_joint_local import loopback_port
from test_party_qualification import approval, install_table, payment, signed_words


def boundary(case):
    base = 1 << 32
    fee = 1_000_000_000
    sent = change = (1 << 96) - 1
    if case == "overflow":
        sent = (1 << 128) - 1
    if case == "zero_sent":
        sent = 0
    amount = (sent + change + fee) % (1 << 128)
    if case == "broken_carry":
        amount -= base
    if case == "borrow":
        amount = (1 << 128) - 1
        sent = change = 1
    if case == "max_value":
        amount = (1 << 128) - 1
        change = amount - fee - sent
    lookup = [secrets.randbits(32) for _ in range(8)]
    occupied = {"bad_flag": 2, "bad_top_bit": 1 << 63, "inactive": 0}.get(case, 1)
    rows = [(occupied, lookup, amount)] * (2 if case == "duplicate" else 1)
    if case == "last_slot":
        rows = [(0, [0]*8, 0)] * 7 + rows
    tx = payment(lookup, [amount, sent, sent, change, fee])
    header = [secrets.randbits(32) for _ in range(64)]
    equality = approval(lookup, sent, header[16:])
    with TemporaryDirectory() as tmp:
        nodes = [Path(tmp) / str(i) for i in range(4)]
        for n in nodes:
            n.mkdir(mode=0o700)
        install_table(nodes, rows)
        lines = []
        for i, n in enumerate(nodes):
            values = list(map(int, tx[i].split()))
            if case == "wide_claim" and i in (0, 3):
                # Preserve the represented integer, and alter *both* holders.
                offset = 8 if i == 0 else 36
                values[offset] = (values[offset]+base) % (1 << 64)
                values[offset+1] = (values[offset+1]-1) % (1 << 64)
            lines.append(b" ".join((signed_words(header), (n/"state.shares").read_bytes(),
                                     signed_words(values), equality[i])).decode())
    return lines


def execute(home, name, lines, expected):
    joint = [["joint", str(expected)] + lines[0].split()[:16]]
    run_players(home, name, lines, joint, f"bit={expected}")


def run_players(home, name, lines, joint, label, meter=None):
    measurements = []
    with TemporaryDirectory(dir=home) as tmp:
        root = Path(tmp)
        (root/"Programs").symlink_to(home/"Programs")
        data = root/"Player-Data"
        data.mkdir(mode=0o700)
        for item in (home/"Player-Data").iterdir():
            if item.suffix in (".key", ".pem", ".0"):
                (data/item.name).symlink_to(item)
        port = loopback_port()
        (root/"peers").write_text("".join(f"127.0.0.1:{port+i}\n" for i in range(4)))
        for i, line in enumerate(lines):
            (data/f"Input-P{i}-0").write_text(line+"\n")
        process = []
        start = time.monotonic()
        try:
            for i in range(4):
                process.append(subprocess.Popen([
                    home/"bin/Linux-adx/rep4-ring-party.x", str(i), name, "-ip", "peers",
                    "-m", "empty", "-OF", ".", "-v"], cwd=root, stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT, text=True))
            for i, p in enumerate(process):
                output = p.communicate(timeout=25)[0]
                opened = [s.split() for s in output.splitlines() if s.startswith("joint ")]
                if p.returncode or opened != joint:
                    raise RuntimeError(f"incorrect output, party {i}")
                if meter:
                    measurements.extend(meter(i, output))
                if i == 0:
                    stats = [s for s in output.splitlines() if re.fullmatch(
                        r"(Spent [0-9 .(),a-zA-Z/+-]+phase\.|Time = [0-9.e+-]+ seconds *|"
                        r"Data sent = [0-9.e+-]+ MB in ~[0-9]+ rounds \(party 0 only\)|"
                        r"Global data sent = [0-9.e+-]+ MB \(all parties\))", s)]
        finally:
            for p in process:
                if p.poll() is None:
                    p.kill()
                p.wait()
        print(name, "parties=4", label, f"wall_ms={1000*(time.monotonic()-start):.3f}")
        print(*measurements, *stats, sep="\n", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--compare", choices=("apfl_carry", "apfl_cmp3", "apfl_cmp4", "apfl_bin"),
                        default="apfl_carry")
    parser.add_argument("--extra-bits", action="store_true")
    args = parser.parse_args()
    names = [s.split(":")[0].strip() for s in Path("/proc/net/dev").read_text().splitlines()[2:]]
    if names != ["lo"]:
        raise SystemExit("loopback-only network namespace required")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    cases = ["valid"] * 6 + ["excess", "mirror", "shift", "two_carry", "max_value", "last_slot",
                               "bad_flag", "bad_top_bit", "duplicate", "inactive", "wide_claim",
                               "overflow", "zero_sent", "borrow", "broken_carry"]
    if args.extra_bits:
        cases.extend(["upper_%d" % i for i in range(64)])
    programs = ("hidden_query_joint", args.compare) if args.compare == "apfl_carry" else ("apfl_carry", args.compare)
    if args.compare == "apfl_bin":
        programs = ("apfl_cmp4", args.compare)
    for i, case in enumerate(cases):
        if case in ("valid", "excess", "mirror", "shift"):
            lines = [party["cases"][case] for party in vectors()]
        else:
            lines = boundary(case)
        if case.startswith("upper_"):
            # One party edits its ring word, including bits above 32.
            # Rotate over all seats and SIMD lanes in the independent review.
            bit = int(case[6:])
            party = bit % 4
            values = list(map(int, lines[party].split()))
            values[328 + (bit % 60)] ^= 1 << bit
            lines[party] = signed_words([n % (1 << 64) for n in values]).decode()
        expected = int(case in ("valid", "max_value", "two_carry", "last_slot"))
        print(f"case={case} pair={i+1}")
        for name in programs if i % 2 == 0 else reversed(programs):
            execute(Path.cwd(), name, lines, expected)


if __name__ == "__main__":
    main()
