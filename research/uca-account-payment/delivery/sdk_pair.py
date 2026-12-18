"""Drive the extracted qualification AAR on PKL110 without a payment key."""
from base64 import b64encode, b64decode
from secrets import token_hex
from subprocess import run
from hashlib import sha256
from bound_pair import adb, shell, swap, require
from cycle_pair import exe


def exercise(root, data, verify, pin):
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    folder = "/data/local/tmp/wallet-jni-" + token_hex(10)
    files = [
        root / "classes.dex",
        root / "assets/novovm/linked-dense-v2-arm64.bin",
        root / "jni/arm64-v8a/libnov_pasta_vk.so",
        root / "jni/arm64-v8a/libnov_wallet_linked.so",
    ]
    shell("mkdir", "-m", "700", folder)
    try:
        for f in files:
            name = folder + "/" + f.name
            run([adb, "push", f, name], check=True)
            require(
                shell("sha256sum", name).split()[0].decode()
                == sha256(f.read_bytes()).hexdigest()
            )
            shell("chmod", "500", name)
        for i in range(3):
            before = swap()
            result = shell(
                f"set -o pipefail; cd {folder} && base64 -d | LD_LIBRARY_PATH={folder} dalvikvm -Djava.library.path={folder} -cp classes.dex LinkedProverTest {files[1].name} | base64",
                data=b64encode(data) + bytes([10]),
            )
            delta = [b - a for a, b in zip(before, swap())]
            print("swap", delta)
            require(len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192)
            raw = b64decode(b"".join(result.split()), validate=True)
            require(len(raw) == 20140)
            for frame in [raw[:10070], raw[10070:]]:
                verify(frame)
                bad = run(
                    [exe, "linked", "verify"],
                    input=pin + frame[:-1] + bytes([frame[-1] ^ 1]),
                    capture_output=True,
                )
                require(bad.returncode == 1 and not bad.stdout)
        print(
            "6 unsigned JNI proofs independently verified, 6 modified proofs rejected"
        )
    finally:
        for f in files:
            shell("rm", "-f", folder + "/" + f.name)
        shell("rmdir", folder)
