"""Reproduce the Wallet SDK arm64 public asset from a locked CPU producer."""
from hashlib import sha256
from pathlib import Path
from subprocess import run
import sys

CPU = "749ece6c367012fd1612cd8c37f7352b8e281babc70013608b43d0119d4e966b"
ARM = "38f1f20e452d89d1bc3599268658baa115c77480fe28ce62bc8627dcae628827"


def android_pack(pack):
    if sha256(pack).hexdigest() != CPU:
        raise ValueError("wrong circuit or producer")
    # The Android Halo2 build omits one MSM and the corresponding pair
    # of transforms. Verified byte-for-byte against native bundle output.
    end = 131140
    vk = end + 4
    fft = vk + 23 * 64
    pair = (2048 + 16384) * 32 + 64
    out = (
        pack[:end]
        + (22 * 64).to_bytes(4, "little")
        + pack[vk : vk + 8 * 64]
        + pack[vk + 9 * 64 : fft + 22 * pair]
        + pack[fft + 23 * pair :]
    )
    if sha256(out).hexdigest() != ARM:
        raise ValueError("wrong Android proving asset")
    return out


if __name__ == "__main__":
    producer, dest = map(Path, sys.argv[1:])
    data = android_pack(
        run(
            [producer, "linked", "bundle"], input=b"", capture_output=True, check=True
        ).stdout
    )
    dest.parent.mkdir(exist_ok=True, parents=True)
    dest.write_bytes(data)
    print(len(data), ARM)
