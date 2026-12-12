"""Offline delivery audit. Reads public candidate artifacts only. Never executes them."""
import argparse
from hashlib import sha256
from pathlib import Path
from zipfile import ZipFile

# Frozen receipt for this particular qualification. Never accept a hash supplied by the zip.
PACKAGE = "b525e301da2e778cebdaf394c4fab63cdd5d462891c49a6da71cbf8082d72464"
PROGRAM = "b9d92acb12f30f6315a2512c8119c49651f91fa32ddef16b9817b394fd70c6eb"
LAUNCHER = "2761cef514cb185a3e6a5aefc7117ead9fd540632c8f3f0ffc2eb4bbb0b7a092"


def check(ok):
    if not ok:
        raise ValueError("wrong or incomplete qualification artifacts")


def entries(data):
    pairs = [line.split("  " if b"  " in data else " ", 1)
             for line in data.decode("ascii").splitlines()]
    result = {name: pin for pin, name in pairs}
    check(len(result) == len(pairs))
    return result


def audit(root):
    from io import BytesIO
    package = (root / "preflight-1c9fc6f3.zip").read_bytes()
    check(sha256(package).hexdigest() == PACKAGE)
    launcher = (root / "nov-rep4-unsigned-review").read_bytes()
    check(sha256(launcher).hexdigest() == LAUNCHER)
    check(launcher[:6] == b"\x7fELF\x02\x01" and launcher[18:20] == b"\x3e\x00")
    with ZipFile(BytesIO(package)) as z:
        pins = entries(z.read("SHA256SUMS"))
        check(len(pins) == 12 and len(z.namelist()) == 13)
        check(set(z.namelist()) == set(pins) | {"SHA256SUMS"})
        program = z.read("hidden_query_joint.sha256")
        check(sha256(program).hexdigest() == PROGRAM)
        check(Path(__file__).with_name("hidden_query_joint.sha256").read_bytes()
              .replace(b"\r\n", b"\n") == program)
        parts = entries(program)
        check(len(parts) == 8 and parts.items() <= pins.items())
        for name, pin in pins.items():
            check(sha256(z.read(name)).hexdigest() == pin)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    audit(parser.parse_args().directory)
    print("12 files, 8 program pins, launcher OK. No host or network qualification.")
