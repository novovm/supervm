"""Cross-check bound delivery and the existing SHA note preimage. No H2 spend."""
from pathlib import Path
from base64 import b64encode, b64decode
from secrets import token_bytes, token_hex
from subprocess import run as child
from time import monotonic
from exporter_pair import VALUES, require, nkc, digest, commitments, run
import native_pair as pair

pair.native = pair.root / "delivery-native/bound.exe"
arm = pair.root / "delivery-native-android/bound.exe"
adb = "D:/Android/Sdk/platform-tools/adb.exe"


def check(frame, secrets, scope):
    for i, (seed, epoch, nk, body) in enumerate(secrets):
        row = frame[i * 608 : (i + 1) * 608]
        wire = b"NVPALL01" + row[:384]
        expected = commitments(
            scope, b"\x20" + body[:32], body[32:48], body[48:], nk, wire
        )[1]
        require(
            expected
            == b"".join(
                int.from_bytes(row[j : j + 32], "little").to_bytes(16, "big")
                for j in range(480, 608, 32)
            )
        )
        require(pair.local("recover", seed + epoch + row) == body)
        pair.local("recover", secrets[(i + 1) % 3][0] + epoch + row, True)
        bad = bytearray(row)
        bad[192] ^= 1
        pair.local("recover", seed + epoch + bad, True)
    print("note/digest=3 recover=3 wrong-key=3 tampered=3")


def shell(*args, data=b""):
    p = child([adb, "shell", "-T", *args], capture_output=True, input=data, timeout=150)
    if p.stderr:
        print(p.stderr.decode().strip())
    require(p.returncode == 0)
    return p.stdout


def swap():
    return [int(s.split()[1]) for s in shell("grep pswp /proc/vmstat").splitlines()]


def main():
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    scope = (7).to_bytes(8, "big") + token_bytes(32)
    secrets = []
    payload = scope
    for i, value in enumerate(VALUES):
        seed = token_bytes(32)
        account = token_bytes(32)
        epoch = (i + 1).to_bytes(16, "big")
        nk = nkc(seed, scope, b"\x20" + account)
        body = account + value.to_bytes(16, "big") + token_bytes(32)
        secrets.append((seed, epoch, nk, body))
        payload += pair.local("pub", seed) + epoch + nk + body
    intents = pair.local("intent", payload)
    print(
        "exe",
        digest(pair.native.read_bytes()).hex(),
        "arm",
        digest(arm.read_bytes()).hex(),
    )
    print("intent pin", digest(intents).hex())
    frame, _ = run(pair.native, "prove", payload)
    require(run(pair.native, "verify", intents + frame)[0] == b"verified\n")
    check(frame, secrets, scope)
    require(run(pair.native, "misdeliver", payload)[0] == b"rejected\n")
    path = "/data/local/tmp/nov-bound-" + token_hex(8)
    try:
        child([adb, "push", str(arm), path], check=True)
        shell("chmod", "700", path)
        require(
            shell("sha256sum", path).split()[0].decode()
            == digest(arm.read_bytes()).hex()
        )
        before = swap()
        for mode in ("prove", "verify"):
            start = monotonic()
            # Windows adb shell treats binary 0x1a as EOF. Only ASCII travels on this pipe.
            result = b64decode(
                b"".join(
                    shell(
                        f"set -o pipefail; base64 -d | {path} {mode} | base64",
                        data=b64encode(payload if mode == "prove" else intents + frame)
                        + b"\n",
                    ).split()
                ),
                validate=True,
            )
            print(
                "phone",
                mode,
                "wall incl adb",
                round(monotonic() - start, 3),
                "bytes",
                len(result),
            )
            delta = [b - a for a, b in zip(before, swap())]
            print("cumulative pswpin/out", delta)
            require(
                len(delta) == 2 and all(x >= 0 for x in delta) and sum(delta) <= 8192
            )
            if mode == "prove":
                check(result, secrets, scope)
                require(
                    run(pair.native, "verify", intents + result)[0] == b"verified\n"
                )
            else:
                require(result == b"verified\n")
    finally:
        shell("rm", "-f", path)


if __name__ == "__main__":
    main()
