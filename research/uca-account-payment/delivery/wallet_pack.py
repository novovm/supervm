"""Reproduce the Wallet SDK arm64 public asset from a locked CPU producer."""
from hashlib import sha256
from pathlib import Path
from subprocess import run
import sys

CPU = "11b95ed9a3a3b510fb11b63436a8c963c380ca7d9e0368e3384b64168883940d"
ARM = "b6945ad4ffc9c7c62c05bd61c96b3c6703bfec554880e2485f6bff8f25a7f875"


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
