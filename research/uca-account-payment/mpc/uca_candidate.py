"""Local or sealed four-seat transport for isolated UCA candidate shares. No receipt or signing."""
import sys
from pathlib import Path
from run_joint_local import run


def main():
    if len(sys.argv) == 5 and sys.argv[2:4] == ["h3_fee", "seal"]:
        from h3_seats import seal
        seal(sys.stdin.read(65537).splitlines(), sys.argv[4])
        print("sealed")
        return
    if sys.argv[2:] not in ([], ["h3_fee"]):
        raise ValueError("unknown Rep4 profile")
    profile = "h3_fee" if sys.argv[2:] else "hidden_query_joint"
    width = 458 if sys.argv[2:] else 448
    lines = sys.stdin.read(65537).splitlines()
    if len(lines) != 4 or any(len(s.split()) != width for s in lines):
        raise ValueError("expected four fixed-size candidate inputs")
    results = run(Path(sys.argv[1]).resolve(), lines, False, profile)
    if len(results) != 4:
        raise RuntimeError("incomplete Rep4 result")
    for line in results:
        print(line)


if __name__ == "__main__":
    main()
