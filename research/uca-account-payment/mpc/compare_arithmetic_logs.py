"""Check four unsigned C2 stdout logs for consistency, never admission or host identity."""
import argparse
from pathlib import Path
import re


def compare(logs, start, interval):
    if len(logs) != 4 or start <= 0 or interval < 30:
        raise ValueError("expected four ordered logs and an explicit experiment window")
    maxima = {}
    for seat, raw in enumerate(logs):
        lines = raw.decode("ascii").splitlines()
        if len(lines) != 8:
            raise ValueError(f"incomplete or mixed log P{seat}")
        for index, case in enumerate(("valid", "excess", "mirror", "shift")):
            when = start + interval * index
            header = f"ARITH_ONLY ready P{seat} case={case} start={when} no_admission=true"
            pattern = (rf"ARITH_ONLY P{seat} case={case} bit={int(index == 0)} "
                       r"elapsed_s=([0-9]+[.][0-9]{3}) signatures=0 admission=false")
            match = re.fullmatch(pattern, lines[2 * index + 1])
            if lines[2 * index] != header or not match:
                raise ValueError(f"inconsistent P{seat} {case}")
            duration = float(match[1])
            if not 0 < duration <= min(120, interval - 10):
                raise ValueError("elapsed time outside window")
            maxima[case] = max(maxima.get(case, 0), duration)
    return maxima


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--start", type=int, required=True)
    cli.add_argument("--interval", type=int, required=True)
    cli.add_argument("logs", type=Path, nargs=4, help="P0 through P3, stdout only")
    args = cli.parse_args()
    print("UNSIGNED arithmetic only, max seconds", compare(
        [p.read_bytes() for p in args.logs], args.start, args.interval))
