"""Run fresh arithmetic vectors in a single isolated MP-SPDZ session."""
from pathlib import Path
import re
import subprocess

from apfl_session import CASES
from prepare_arithmetic_lab import vectors
from test_apfl_carry import run_players


def measure(party, output):
    # With -v the repeated timer reports cumulative seconds and network rounds.
    samples = re.findall(
        r"^Stopped timer 1 at ([0-9.eE+-]+) \(([0-9.eE+-]+) MB, (\d+) rounds,",
        output, re.M)
    if len(samples) != len(CASES):
        raise RuntimeError("missing session timers")
    elapsed = mb = rounds = 0
    for i, (case, (time, traffic, count)) in enumerate(zip(CASES, samples)):
        end, total, steps = float(time), float(traffic), int(count)
        if not (end > elapsed and total > mb and steps > rounds):
            raise RuntimeError("non-increasing cumulative counters")
        yield (f"P{party} step={i+1} case={case} elapsed_ms={(end-elapsed)*1000:.4f} "
               f"sent_mb={total-mb:.6f} rounds={steps-rounds}")
        elapsed, mb, rounds = end, total, steps


def main():
    if [s.split(":")[0].strip() for s in Path("/proc/net/dev").read_text().splitlines()[2:]] != ["lo"]:
        raise SystemExit("loopback-only network namespace required")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    subprocess.run(["sha256sum", "-c", Path(__file__).with_name("apfl_session.sha256")], check=True)
    # One fresh table and sharing per round. Never consume two cases of a vectors() call.
    rows = [[s["cases"][case].split() for s in vectors()] for case in CASES]
    for seat in zip(*rows):
        if any(len(words) != 448 for words in seat):
            raise ValueError("session layout mismatch")
        for lo, hi in ((0, 16), (64, 272), (272, 328), (328, 448)):
            if len({tuple(words[lo:hi]) for words in seat}) != len(CASES):
                raise ValueError("duplicate session material")
    lines = ["\n".join(" ".join(words) for words in seat) for seat in zip(*rows)]
    expected = [["joint", str(int(case == "valid"))] + row[0][:16] for case, row in zip(CASES, rows)]
    run_players(Path.cwd(), "apfl_session", lines, expected, f"checked={len(CASES)}", measure)


if __name__ == "__main__":
    main()
