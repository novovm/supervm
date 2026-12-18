"""Build the public pack on the qualification device from the empty circuit."""
from pathlib import Path
from tempfile import TemporaryDirectory
from cycle_pair import arm
from bound_pair import adb, shell, require, swap
from subprocess import run
from secrets import token_hex
from hashlib import sha256

f = "/data/local/tmp/nov-public-" + token_hex(8)
shell("mkdir", "-m", "700", f)
try:
    for p, n in [
        (arm.with_name("cycle_vk.exe"), "pay"),
        (arm.with_name("libnov_pasta_vk.so"), "libnov_pasta_vk.so"),
        (
            Path(
                "D:/aouca38e4-android/qualification/aoem-crypto-android-arm64-0.1.0/jni/arm64-v8a/libaoem_ffi.so"
            ),
            "libaoem_ffi.so",
        ),
    ]:
        run([adb, "push", p, f + "/" + n], check=True)
    shell("chmod", "500", f + "/pay")
    before = swap()
    shell(
        f"LD_LIBRARY_PATH={f} {f}/pay linked exportpk none arm </dev/null >{f}/export"
    )
    delta = [b - a for a, b in zip(before, swap())]
    print("swap", delta)
    require(min(delta) >= 0 and sum(delta) <= 8192)
    dest = arm.with_name("linked-k11-public.pk")
    with TemporaryDirectory(dir=dest.parent) as tmp:
        candidate = Path(tmp) / dest.name
        run([adb, "pull", f + "/export", candidate], check=True)
        require(
            sha256(candidate.read_bytes()).hexdigest()
            == "e4a3c4fbfad1eaa4df852d5e557dd47d9435fe05b327b7fb55702c425b421ae4"
        )
        candidate.replace(dest)
    print(dest.stat().st_size, sha256(dest.read_bytes()).hexdigest())
finally:
    for n in ["export", "pay", "libnov_pasta_vk.so", "libaoem_ffi.so"]:
        shell("rm", "-f", f + "/" + n)
    shell("rmdir", f)
