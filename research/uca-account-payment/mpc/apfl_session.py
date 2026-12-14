"""Generate an isolated repeated-execution program from the pinned binary relation."""
from hashlib import sha256
from pathlib import Path
import sys
from textwrap import indent

from apfl_bin import create

# Test workload shape only, never a production batch parameter.
CASES = ("valid", "excess", "valid", "mirror", "valid", "shift", "valid")


def program():
    source = create()
    if sha256(source.encode()).hexdigest() != "9b7f011df5bb74b31ed697cef36238023f75b55a4a6d8a8e58f74d375dfa4f20":
        raise ValueError("unexpected apfl_bin relation")
    return ("from Compiler.library import for_range, start_timer, stop_timer\n"
            f"@for_range({len(CASES)})\n"
            "def independent_round(i):\n"
            "    start_timer(1)\n" + indent(source, "    ") +
            "    stop_timer(1)\n")


if __name__ == "__main__":
    with (Path(sys.argv[1]) / "apfl_session.mpc").open("xb") as output:
        output.write(program().encode())
