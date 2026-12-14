"""Generate a binary-tail comparison from the exact pinned cmp4 relation."""
from hashlib import sha256
from pathlib import Path
import sys


def create():
    source = Path(__file__).with_name("apfl_cmp.mpc.in").read_text(encoding="utf-8")
    if sha256(source.encode()).hexdigest() != "636528ca965646dca135bf8885097233daae1255e0bb90653a39fa3b64b6fdbe":
        raise ValueError("review new comparison template before applying binary rewrite")

    def change(old, new):
        nonlocal source
        if source.count(old) != 1:
            raise ValueError("unexpected comparison template")
        source = source.replace(old, new)

    # Keep validity check for non-boolean occupied. With valid occupancy
    # only, the predicate equals the original multiplier.
    change("checks.append(ring_equality(occupied, 0) + ring_equality(occupied, 1))",
           "empty = ring_equality(occupied, 0)\n"
           "        occupied = ring_equality(occupied, 1)\n"
           "        checks.append(empty ^ occupied)")
    # Use XOR for comparisons and for 1-lo-hi (hi*lo is separately rejected).
    change("1 - prev_lo - prev_hi", "1 ^ prev_lo ^ prev_hi")
    change("(bit - expected) * (bit - expected)", "(bit ^ expected)")
    change("values = sintbit.conv(packed)", "values = packed.bit_decompose()")
    # All remaining predicates are single bits. Open only the final bit.
    change("print_ln('joint ' + ' '.join(['%s'] * 17),\n"
           "         *([valid.reveal()] + [word.reveal() for word in header[0][:16]]))",
           "from Compiler.library import check_point\n"
           "assert valid.n == 1\n"
           "check_point()\n"
           "opened = [valid.reveal().to_regint()] + [word.reveal() for word in header[0][:16]]\n"
           "check_point()\n"
           "print_ln('joint ' + ' '.join(['%s'] * 17), *opened)")
    return "PACKED = True\n" + source


if __name__ == "__main__":
    with (Path(sys.argv[1]) / "apfl_bin.mpc").open("xb") as output:
        output.write(create().encode())
