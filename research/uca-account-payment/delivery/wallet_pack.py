"""Reproduce the Wallet SDK arm64 public asset from a locked CPU producer."""
from hashlib import sha256
from pathlib import Path
from subprocess import run
import sys

CPU = "e86c333a56977779e00a196d0fa0172b8269a8eee73939fb6b5d9850f8b0ad7a"
ARM = "b76abe8355cc80351d052db6368e3ae7433d42e2ca27af3f57c695a0ed331c61"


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
