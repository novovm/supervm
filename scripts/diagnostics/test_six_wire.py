"""Run with the preserved mobile-six-183 directory. No keys or generated pins."""
from pathlib import Path
import runpy
import sys

check = runpy.run_path(str(Path(__file__).with_name("check-six-qualification.py")))
wire = check["check_wire"]
exact = check["exact"]


def flip(data, i):
    return data[:i] + bytes([data[i] ^ 1]) + data[i+1:]


def reject(*args):
    try:
        wire(*args)
    except ValueError:
        return
    raise AssertionError("altered review fields accepted")


def main(base):
    count = rejected = 0
    for directory in sorted(base.glob("pkl-*")):
        packet = exact(directory / "offline-only.nvnpay", 34708)
        header = exact(directory / "header.bin", 547)
        wire(packet, header)
        count += 1
        # Domain, parent, effect, counts, nullifier, proof length, suite, one-time key.
        for offset in [0, 8, 16, 48, 56, 88, 120, 152, 153, 185, 795, 799, 807]:
            reject(flip(packet, offset), header)
            rejected += 1
        # All ordered commitments, recovery digests, lengths and encrypted bodies.
        for index in range(3):
            for field in [0, 32, 64, 66, 202]:
                reject(flip(packet, 186 + index * 203 + field), header)
                rejected += 1
        reject(packet[:186] + packet[389:592] + packet[186:389] + packet[592:], header)
        rejected += 1
        for offset in [0, 16, 80, 112, 160, 192, 224, 256, 288, 352, 416]:
            reject(packet, flip(header, offset))
            rejected += 1
    if not count:
        raise SystemExit("missing mobile vectors")
    print(f"wire_vectors={count} rejected={rejected} proof_check=false mpc=false")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
