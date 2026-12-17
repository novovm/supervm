"""Fresh process vs same-process proving on the old Pay circuit only."""
from base64 import b64decode, b64encode
from hashlib import sha256
from subprocess import run
from tempfile import TemporaryDirectory
from pathlib import Path
from secrets import token_hex
from bound_pair import adb, shell, require, swap
from cycle_pair import exe, arm, local

PIN = "80b02c45bb696c9c3633e54d29f592a8f7226d19705aa2c36cd5d723cb7d255e"


def compare(data):
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    pack = local("checkpoint", b"", "bundle")
    require(sha256(pack).hexdigest() == PIN)
    print(
        "Windows",
        sha256(exe.read_bytes()).hexdigest(),
        "Android",
        sha256(arm.read_bytes()).hexdigest(),
    )
    folder = "/data/local/tmp/novpay-" + token_hex(10)
    shell("mkdir", "-m", "700", folder)
    path = folder + "/pay"
    params = folder + "/public"
    proofs = []
    try:
        with TemporaryDirectory() as d:
            src = Path(d) / "public"
            src.write_bytes(pack)
            run([adb, "push", str(arm), path], check=True)
            run([adb, "push", str(src), params], check=True)
            shell("chmod", "500", path)
            require(
                shell("sha256sum", path).split()[0].decode()
                == sha256(arm.read_bytes()).hexdigest()
            )
            for bad in [pack[:-1], bytes([pack[0] ^ 1]) + pack[1:], pack + bytes(1)]:
                src.write_bytes(bad)
                p = run(
                    [exe, "checkpoint", "cached", src], input=b"", capture_output=True
                )
                require(
                    p.returncode == 2 and not p.stdout and b"invalid pinned" in p.stderr
                )
            print("truncated, altered, appended cache rejected")
        for mode in ["prove", "warm", "cached"]:
            before = swap()
            print("PKL110", mode, flush=True)
            result = shell(
                f"set -o pipefail; base64 -d | {path} checkpoint {mode} {params} | base64",
                data=b64encode(data) + b"\n",
            )
            delta = [b - a for a, b in zip(before, swap())]
            print("swap", delta, flush=True)
            require(len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192)
            raw = b64decode(b"".join(result.split()), validate=True)
            require(len(raw) == 3808 * (2 if mode == "warm" else 1))
            for i in range(0, len(raw), 3808):
                f = raw[i : i + 3808]
                require(not proofs or proofs[0][:704] == f[:704])
                require(all(p[704:768] != f[704:768] for p in proofs))
                require(local("checkpoint", f, "verify") == b"ok")
                proofs.append(f)
        print("independent uncached verifies", len(proofs))
    finally:
        shell("rm", "-f", params, path)
        shell("rmdir", folder)
