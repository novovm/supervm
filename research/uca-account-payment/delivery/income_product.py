"""Qualification only. No credentials from disk. No signed transactions."""
from base64 import b64encode, b64decode
from hashlib import sha256
from math import lcm
from secrets import randbits, token_bytes, token_hex
from subprocess import run
import sys
from bound_pair import adb, pair, shell, swap, require

base = pair.root / "delivery-native"
sys.path.insert(0, str(base / "paillier-deps"))
from phe.paillier import generate_paillier_keypair


def be(x, n=768):
    return x.to_bytes(n, "big")


def reduce_rows(rows, ok=True):
    result = run(
        [base / "income_state.exe", "product"],
        input=be(pub.n, 384) + rows,
        capture_output=True,
    )
    if len(rows) >= 76800000:
        print(result.stderr.decode().strip())
    if ok:
        require(result.returncode == 0 and len(result.stdout) == 768)
    else:
        require(
            result.returncode == 1
            and not result.stdout
            and b"invalid public product" in result.stderr
        )
    return int.from_bytes(result.stdout, "big")


def phone(payload):
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    path = "/data/local/tmp/nov-income-" + token_hex(8) + ".jar"
    archive = base / "income.zip"
    try:
        run([adb, "push", str(archive), path], check=True)
        shell("chmod", "400", path)
        require(
            shell("sha256sum", path).split()[0].decode()
            == sha256(archive.read_bytes()).hexdigest()
        )
        before = swap()
        out = shell(
            f"CLASSPATH={path} app_process /system/bin IncomeReader",
            data=b64encode(payload) + b"\n",
        )
        delta = [b - a for a, b in zip(before, swap())]
        require(len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192)
        print("PKL110 swap", delta)
        return out.splitlines()
    finally:
        shell("rm", "-f", path)


pub, sk = generate_paillier_keypair(n_length=3072)
unit = 10**9
targets = [
    0,
    1,
    100001 * unit,
    98765432100000,
    2**64 + 1,
    randbits(128),
    2**128 - 1,
]
frames = []
for t in targets:
    a = randbits(128) % (t + 1)
    rows = [pub.raw_encrypt(v) for v in (a, t - a)]
    agg = reduce_rows(b"".join(map(be, rows)))
    require(sk.raw_decrypt(agg) == t and agg == rows[0] * rows[1] % pub.nsquare)
    replay = run(
        [base / "income_state.exe"],
        input=be(pub.n, 384) + b"".join(map(be, rows)),
        capture_output=True,
    )
    if replay.returncode:
        raise RuntimeError(replay.stderr.decode()[-500:])
    require(replay.stdout == be(agg))
    frames.append(replay.stdout)
for bad in (be(0), be(pub.nsquare), be(pub.n), b"", bytes(767)):
    reduce_rows(bad, False)
print("Windows real encrypt/reduce/recover", len(frames), "invalid rejected", 5)
payload = (
    be(pub.n, 384)
    + be(lcm(sk.p - 1, sk.q - 1), 384)
    + be(len(frames), 4)
    + b"".join(frames)
)
out = phone(payload)
require(
    len(out) == len(targets) + 1
    and b64decode(out[-1]) == sha256(b"".join(be(v, 16) for v in targets)).digest()
)
print("PKL110 offline totals matched, decryption_us", list(map(int, out[:-1])))
if "--load" in sys.argv:
    # Arithmetic stress only. No transaction, authorization or amount claims.
    data = b"".join(b"\x00" + token_bytes(767) for _ in range(100000))
    full = reduce_rows(data)
    i = 768 * 49999
    require(full == reduce_rows(data[:i]) * reduce_rows(data[i:]) % pub.nsquare)
    print("uneven split matched")
    for invalid in [False, True]:
        rows = data if not invalid else data[:-768] + data[:768]
        result = run(
            [base / "income_state.exe", "load"],
            input=be(pub.n, 384) + rows,
            capture_output=True,
        )
        print(result.stderr.decode().strip()[-240:])
        if invalid:
            require(
                result.returncode == 1
                and not result.stdout
                and b"already consumed" in result.stderr
            )
        else:
            require(result.returncode == 0 and result.stdout == be(full))
