"""Arithmetic qualification only. No production credentials or payments."""
import hashlib
import secrets
import subprocess
import sys
from base64 import b64decode, b64encode
from pathlib import Path

work = Path("D:/WEB3_AI/AOEM/target-c-hpke-kdf-test/delivery-native")
exe = work / "columns.exe"
table = work / "columns.tbl"
width = 128 * 64
pin = "218019617b0a867c1f6858cd40fbfb5d6d4c9a617fd275245821109d09e436d5"


def check(ok):
    if not ok:
        raise RuntimeError("column check failed")


def call(mode, data, reject=False):
    r = subprocess.run([exe, mode, table], input=data, capture_output=True)
    check(r.returncode == (1 if reject else 0))
    if reject:
        check(not r.stdout)
    if r.stderr and mode != "seal":
        print(r.stderr.decode().strip())
    return r.stdout


def mobile(request, expected):
    from bound_pair import adb, shell, swap
    check(shell("getprop ro.product.model").strip() == b"PKL110")
    folder = "/data/local/tmp/nov-col-" + secrets.token_hex(12)
    shell("mkdir", "-m", "700", folder)
    paths = []
    try:
        for src in (work.with_name("delivery-native-android") / exe.name, table):
            dest = folder + "/" + src.name
            paths.append(dest)
            subprocess.run([adb, "push", str(src), dest], check=True)
            check(shell("sha256sum", dest).split()[0].decode()
                  == hashlib.sha256(src.read_bytes()).hexdigest())
        shell("chmod", "500", paths[0])
        before = swap()
        cmd = f"set -o pipefail; base64 -d | {paths[0]} recover {paths[1]} | base64"
        data = b64decode(b"".join(shell(cmd, data=b64encode(request)).split()), validate=True)
        check(data == expected)
        delta = [b - a for a, b in zip(before, swap())]
        print("PKL110 recovered aggregate only", len(request), "swap", delta)
        check(min(delta) >= 0 and sum(delta) <= 8192)
    finally:
        for path in paths:
            shell("rm", "-f", path)
        shell("rmdir", folder)


def encode(n):
    return n.to_bytes(16, "little")


def test(n, payments):
    sk = [(secrets.randbelow(2**253 - 1) + 1).to_bytes(32, "little") for _ in range(n)]
    keys = [call("key", key) for key in sk]
    prefix = n.to_bytes(4, "little") + b"".join(keys)
    rows = [call("seal", prefix + b"".join(map(encode, amounts))) for amounts in payments]
    check(len(set(rows)) == len(rows) and all(len(row) == n * width for row in rows))
    joined = b"".join(rows)
    out = call("reduce", prefix + joined)
    check(out == call("split", prefix + b"".join(reversed(rows))))
    check(int.from_bytes(out[:4], "little") == len(rows))
    print("roster", n, "row_bytes", len(rows[0]), "checkpoint_bytes", len(out))
    bad = joined[:-32] + bytes(32)
    check(call("rollback", prefix + bad) == b"unchanged")
    call("reduce", prefix + joined[:-1], reject=True)
    call("reduce", prefix[:4] + keys[1] + prefix[36:] + joined, reject=True)
    for j, total in enumerate(map(sum, zip(*payments))):
        column = out[36 + j * width:36 + (j + 1) * width]
        start = 36 + n * width + j * 1024
        request = sk[j] + keys[j] + out[:36] + j.to_bytes(4, "little") + column + out[start:start+1024]
        if j == 0:
            for pos in (32, 64, 68, 100, 104, -1):
                bad = bytearray(request)
                bad[pos] ^= 1
                call("recover", bad, reject=True)
        call("recover", sk[j - 1] + request[32:], reject=True)
        if total >= 2**128:
            call("recover", request, reject=True)
            continue
        expected = encode(total) * 2
        check(call("recover", request) == expected)
        if "--android" in sys.argv and j == 0:
            mobile(request, expected)


if __name__ == "__main__":
    raw = call("alphabet", (100000).to_bytes(4, "little"))
    check(hashlib.sha256(raw).hexdigest() == pin)
    table.write_bytes(raw)
    test(2, [[1_000_000_000, 1_000_000], [500_000_000, 500_000]])
    test(4, [[2**128 - 2, 2**128 - 1, 0, 0], [1, 1, 0, 0]])
    test(7, [[secrets.randbits(118) if i == j % 7 else 0 for i in range(7)]
             for j in range(17)])
    print("all column checks passed")
