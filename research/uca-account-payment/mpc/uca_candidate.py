"""Local-only transport for isolated UCA candidate shares. No receipt or signing."""
import sys
from pathlib import Path
from run_joint_local import run


def main():
    lines = sys.stdin.read(65537).splitlines()
    if len(lines) != 4 or any(len(s.split()) != 448 for s in lines):
        raise ValueError("expected four fixed-size candidate inputs")
    results = run(Path(sys.argv[1]).resolve(), lines, False, "hidden_query_joint")
    if len(results) != 4:
        raise RuntimeError("incomplete Rep4 result")
    for line in results:
        print(line)


if __name__ == "__main__":
    main()
