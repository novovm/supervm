"""Check four unsigned C2 stdout logs for consistency, never admission or host identity."""
import argparse
from pathlib import Path
import re


def compare(logs, start, interval):
    if len(logs) != 4 or start <= 0 or interval < 30:
        raise ValueError("expected four ordered logs and an explicit experiment window")
    if any(b"case=interrupted" in raw for raw in logs):
        return compare_drop(logs, start)
    if any(b"RESULT " in raw for raw in logs):
        return compare_c4(logs, start, interval)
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


def compare_drop(logs, start):
    for seat, raw in enumerate(logs):
        lines = raw.decode("ascii").splitlines()
        header = f"ARITH_ONLY ready P{seat} case=interrupted start={start} no_admission=true"
        if len(lines) != 2 or lines[0] != header:
            raise ValueError("unexpected interruption transcript")
        if seat == 3:
            m = re.fullmatch(r"INTERRUPTED P3 peers=3 lo_bytes=([0-9]+) no_result admission=false",
                             lines[1])
            if not m or int(m[1]) < 131072:
                raise ValueError("missing in-flight evidence")
        elif not re.fullmatch(rf"ARITH_ONLY P{seat} interrupted (timeout no_result|aborted rc=-?[1-9][0-9]*) admission=false", lines[1]):
            raise ValueError("missing peer rejection")
    return {"interrupted": "no output"}


def compare_c4(logs, start, interval):
    hashes = {}
    maxima = {}
    for seat, raw in enumerate(logs):
        lines = iter(raw.decode("ascii").splitlines())
        for i, case in enumerate(("valid", "excess", "mirror", "shift", "digest", "absent")):
            prefix = f"ARITH_ONLY ready P{seat} case={case} start={start+i*interval} no_admission=true"
            if next(lines, None) != prefix:
                raise ValueError("incorrect seat, case or schedule")
            if case == "absent":
                expected = ("ARITH_ONLY P3 deliberately absent admission=false" if seat == 3 else
                            rf"ARITH_ONLY P{seat} absent (timeout no_result|aborted rc=-?[1-9][0-9]*) admission=false")
                if not re.fullmatch(expected, next(lines, "")):
                    raise ValueError("missing absence record")
                break
            match = re.fullmatch(rf"RESULT {case} ([a-f0-9]{{64}})", next(lines, ""))
            if not match or hashes.setdefault(case, match[1]) != match[1]:
                raise ValueError("inconsistent public result")
            line = next(lines, "")
            if line.startswith("Data sent = "):
                line = next(lines, "")
            pattern = (rf"ARITH_ONLY P{seat} case={case} bit={int(i==0)} "
                       r"elapsed_s=([0-9]+[.][0-9]{3}) signatures=0 admission=false")
            match = re.fullmatch(pattern, line)
            if not match or not 0 < float(match[1]) <= min(120, interval - 10):
                raise ValueError("unexpected arithmetic result")
            maxima[case] = max(float(match[1]), maxima.get(case, 0))
        if next(lines, None) is not None:
            raise ValueError("trailing data")
    if len(set(hashes.values())) != 5:
        raise ValueError("reused result")
    return maxima


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--start", type=int, required=True)
    cli.add_argument("--interval", type=int, required=True)
    cli.add_argument("logs", type=Path, nargs=4, help="P0 through P3, stdout only")
    args = cli.parse_args()
    print("UNSIGNED arithmetic only, max seconds", compare(
        [p.read_bytes() for p in args.logs], args.start, args.interval))
