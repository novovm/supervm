"""Emit alternative layouts from one qualification relation into a fresh scratch tree."""
from pathlib import Path
import sys

if __name__ == "__main__":
    template = Path(__file__).with_name("apfl_cmp.mpc.in").read_text()
    for variant, packed in (("apfl_cmp3", False), ("apfl_cmp4", True)):
        with (Path(sys.argv[1]) / (variant + ".mpc")).open("xb") as output:
            output.write((f"PACKED = {packed}\n" + template).encode())
