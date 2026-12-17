"""Paillier/Halo2 equality qualification. Fresh ephemeral inputs, no real wallet."""
from cycle_pair import local, tree, word, U, exe, arm
from bound_pair import adb, pair, shell, require, swap
from secrets import token_bytes, token_hex
from hashlib import sha256
from subprocess import run
from base64 import b64encode, b64decode
from tempfile import TemporaryDirectory
from pathlib import Path
import sys

sys.path.insert(0, str(pair.root / "delivery-native/paillier-deps"))
from phe.paillier import generate_paillier_keypair


def amounts(x, y):
    return b"".join(i.to_bytes(16, "big") for i in (x, y))


def main():
    keys = [generate_paillier_keypair(n_length=3072) for _ in range(2)]
    ns = b"".join(pub.n.to_bytes(384, "big") for pub, _ in keys)
    scope = sha256(b"NOV/qual/chain/account/v1").digest()[:31] + b"\0"
    state = (
        scope
        + token_bytes(31)
        + b"\0"
        + local("view", token_bytes(32))[64:]
        + word(49 * U)
        + bytes(96)
    )
    root, path = tree([local("leaf", state)], 16)
    pin = scope + root + ns
    tax = U // 1000
    data = state + path + amounts(U, tax) + ns
    expected = local("leaf", state[:128] + word(U + tax) + word(1) + word(0))
    seen = set()

    def verify(f):
        require(local("linked", pin + f, "verify") == b"ok")
        require(f[96:128] == expected)
        for j, (_, key) in enumerate(keys):
            p = 928 + 1536 * j
            c = f[p : p + 768]
            require(
                c not in seen
                and key.raw_decrypt(int.from_bytes(c, "big")) == [U, tax][j]
            )
            seen.add(c)

    def reject(pkt, reason):
        p = run([exe, "linked", "verify"], input=pin + pkt, capture_output=True)
        require(p.returncode == 1 and reason in p.stderr and not p.stdout)

    f = local("linked", data, "prove")
    verify(f)
    for j in [32, 96, 128, 160, 544, 928, 2464, 4048, len(f) - 1]:
        reject(f[:j] + bytes([f[j] ^ 1]) + f[j + 1 :], b"halo or pin")
    for j in [4049, 4482]:
        reject(f[:j] + bytes([f[j] ^ 1]) + f[j + 1 :], b"equality")
    reject(local("linked", data, "mismatch"), b"equality")
    for x, y in [(U - 1, tax + 1), (49 * U, 49 * tax)]:
        reject(
            local("linked", state + path + amounts(x, y) + ns, "prove"), b"halo or pin"
        )
    print("14 negatives passed")
    if "--android" not in sys.argv:
        return

    require(shell("getprop ro.product.model").strip() == b"PKL110")
    pack = local("linked", b"", "bundle")
    require(
        sha256(pack).hexdigest()
        == "9838864146e67c04b8b58464cb7494f642292d1f47f19f93ddfc1bbd5bfbd165"
    )
    print(
        "Windows",
        sha256(exe.read_bytes()).hexdigest(),
        "Android",
        sha256(arm.read_bytes()).hexdigest(),
    )
    # Android skips one MSM callback. Check its independently generated pack pin.
    android_pack = pack[: 131140 + 8 * 64] + pack[131140 + 9 * 64 :]
    require(
        sha256(android_pack).hexdigest()
        == "2e0f6031c7a463af3f6c6bdbf83c7c050ccccedb452a8879a5964fd7d28cfc41"
    )
    folder = "/data/local/tmp/novpay-" + token_hex(10)
    shell("mkdir", "-m", "700", folder)
    path = folder + "/pay"
    params = folder + "/public"
    proofs = []
    try:
        with TemporaryDirectory() as d:
            src = Path(d) / "public"
            src.write_bytes(android_pack)
            run([adb, "push", str(arm), path], check=True)
            run([adb, "push", str(src), params], check=True)
            shell("chmod", "500", path)
            require(
                shell("sha256sum", path).split()[0].decode()
                == sha256(arm.read_bytes()).hexdigest()
            )
            for bad in [pack[:-1], bytes([pack[0] ^ 1]) + pack[1:], pack + bytes(1)]:
                src.write_bytes(bad)
                p = run([exe, "linked", "cached", src], input=b"", capture_output=True)
                require(
                    p.returncode == 2 and not p.stdout and b"invalid pinned" in p.stderr
                )
            print("truncated, altered, appended cache rejected")
        for mode in ["prove", "warm", "cached"]:
            before = swap()
            print("PKL110", mode, flush=True)
            result = shell(
                f"set -o pipefail; base64 -d | {path} linked {mode} {params} | base64",
                data=b64encode(data) + b"\n",
            )
            delta = [b - a for a, b in zip(before, swap())]
            print("swap", delta, flush=True)
            require(len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192)
            raw = b64decode(b"".join(result.split()), validate=True)
            require(len(raw) == len(f) * (2 if mode == "warm" else 1))
            for i in range(0, len(raw), len(f)):
                frame = raw[i : i + len(f)]
                require(frame[:128] == f[:128])
                verify(frame)
                proofs.append(frame)
        print("PKL110 dual decryption and independent verification", len(proofs))
    finally:
        shell("rm", "-f", params, path)
        shell("rmdir", folder)


if __name__ == "__main__":
    main()
