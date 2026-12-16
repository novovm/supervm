"""Cross-check four public H3 arithmetic log extracts. No signing authority."""
from pathlib import Path
import re
import sys

RESULT = re.compile(r"P([0-3]) H3 bit=1 session=([0-9a-f]{128}) wall=([0-9]+[.][0-9]{3})s admission=false")


def check(session, lines):
    if len(lines) != 4:
        raise ValueError("missing or duplicate seat")
    elapsed = {}
    for line in lines:
        match = RESULT.fullmatch(line)
        if not match or match[2] != session or match[1] in elapsed:
            raise ValueError("wrong session, seat or verdict")
        elapsed[match[1]] = float(match[3])
    return max(elapsed.values())


if __name__ == "__main__":
    results = Path(sys.argv[2]).read_text(encoding="ascii").splitlines()
    slow = check(sys.argv[1], results)
    changed = ("1" if sys.argv[1][0] == "0" else "0") + sys.argv[1][1:]
    for bad in (results[:-1], results[:3] + results[:1],
                [results[0].replace("bit=1", "bit=0")] + results[1:],
                [results[0].replace(sys.argv[1], changed)] + results[1:]):
        try:
            check(sys.argv[1], bad)
        except ValueError:
            continue
        raise ValueError("invalid evidence accepted")
    print(f"four matching arithmetic results, slowest {slow:.3f}s, admission=false")
