"""Measure sender encryption separately from Halo2. No admission or signing."""
from base64 import b64decode, b64encode
from hashlib import sha256
from secrets import token_hex
from subprocess import run
import sys
from bound_pair import adb, pair, shell, require, swap

base = pair.root / "delivery-native"
sys.path.insert(0, str(base / "paillier-deps"))
from phe.paillier import generate_paillier_keypair

require(shell("getprop ro.product.model").strip() == b"PKL110")
keys = [generate_paillier_keypair(n_length=3072) for _ in range(2)]
amounts = [10**9, 10**6]
payload = b"".join(pub.n.to_bytes(384, "big") for pub, _ in keys)
payload += b"".join(x.to_bytes(16, "big") for x in amounts)
path = "/data/local/tmp/nov-send-" + token_hex(10) + ".jar"
jar = base / "send.zip"
try:
    run([adb, "push", str(jar), path], check=True)
    shell("chmod", "400", path)
    require(
        shell("sha256sum", path).split()[0].decode()
        == sha256(jar.read_bytes()).hexdigest()
    )
    used = set()
    for mode in ["serial", "parallel"]:
        before = swap()
        out = shell(
            f"CLASSPATH={path} app_process /system/bin IncomeSend {mode}",
            data=b64encode(payload) + b"\n",
        ).splitlines()
        delta = [b - a for a, b in zip(before, swap())]
        print("swap", delta)
        require(
            len(out) == 6 and len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192
        )
        for i in [0, 3]:
            for j, (pub, sk) in enumerate(keys):
                raw = b64decode(out[i + 1 + j], validate=True)
                c = int.from_bytes(raw, "big")
                require(
                    len(raw) == 768
                    and 0 < c < pub.nsquare
                    and sk.raw_decrypt(c) == amounts[j]
                )
                require(raw not in used)
                used.add(raw)
            print("fresh" if not i else "repeat", mode, "total us", out[i].decode())
finally:
    shell("rm", "-f", path)
