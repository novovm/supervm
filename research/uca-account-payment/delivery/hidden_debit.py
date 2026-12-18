"""Unsigned v5 Halo2 root-transition checks. No signer or transaction submission."""
import os
import secrets
import sys
import subprocess
from math import lcm
from pathlib import Path
from secrets import token_bytes

work = Path("D:/WEB3_AI/AOEM/target-c-hpke-kdf-test/delivery-native")
sys.path.insert(0, str(work / "paillier-deps"))
from phe.paillier import generate_paillier_keypair


def invoke(op, data, *mode, reject=False):
    result = subprocess.run(
        [work / "cycle_hidden.exe", op, *mode], input=data, capture_output=True,
        env=dict(os.environ, AOEM_UCA_LAYOUT_PROFILE="1"),
    )
    if reject:
        if result.returncode != 1 or result.stdout or b"halo or pin" not in result.stderr:
            raise RuntimeError("expected verifier rejection", result.returncode)
    elif result.returncode:
        raise RuntimeError(op, result.stderr[-800:])
    if mode and not reject:
        print(result.stderr.decode().strip())
    return result.stdout


def require(ok):
    if not ok:
        raise RuntimeError("hidden debit mismatch")


def word(n):
    return n.to_bytes(32, "little")


def amount(n):
    return n.to_bytes(16, "big")


def fresh():
    return token_bytes(31) + bytes(1)


def phone(request=None):
    from bound_pair import adb, shell, swap
    from base64 import b64encode, b64decode
    from tempfile import TemporaryDirectory
    from hashlib import sha256

    require(shell("getprop ro.product.model").strip() == b"PKL110")
    arm = work.with_name("delivery-native-android")
    folder = "/data/local/tmp/nov-root-" + secrets.token_hex(12)
    shell("mkdir", "-m", "700", folder)
    paths = []
    try:
        files = {"pay": arm / "cycle_hidden.exe", "libnov_pasta_vk.so": arm / "libnov_pasta_vk.so"}
        if request is not None:
            files["params"] = arm / "hidden-debit.pk"
        for name, src in files.items():
            dest = folder + "/" + name
            paths.append(dest)
            subprocess.run([adb, "push", str(src), dest], check=True)
            require(shell("sha256sum", dest).split()[0].decode() == sha256(src.read_bytes()).hexdigest())
        shell("chmod", "500", folder + "/pay")
        before = swap()
        launch = f"LD_LIBRARY_PATH={folder} {folder}/pay linked"
        if request is None:
            # Windows adb shell can expand LF to CRLF. Transfer the public
            # asset without a text channel and compare both device hashes.
            dest = folder + "/export"
            paths.append(dest)
            outputs = []
            with TemporaryDirectory(dir=arm) as tmp:
                local = Path(tmp) / "export"
                for _ in range(2):
                    shell(launch + f" exportpk none arm </dev/null >{dest}")
                    subprocess.run([adb, "pull", dest, str(local)], check=True)
                    outputs.append(local.read_bytes())
                    require(shell("sha256sum", dest).split()[0].decode()
                            == sha256(outputs[-1]).hexdigest())
            require(outputs[0] and outputs[0] == outputs[1])
            data = outputs[0]
            require(sha256(data).hexdigest()
                    == "bb852707e0c91b8cf67051d160e87312be64266c2f6d9bf25b4ac09bd7f5e4d7")
            print("public asset", len(data), sha256(data).hexdigest())
            (arm / "hidden-debit.pk").write_bytes(data)
        else:
            # Keep the private input in pipes only. Require pipeline success.
            cmd = f"set -o pipefail; base64 -d | {launch} dense {folder}/params fold | base64"
            data = b64decode(b"".join(shell(cmd, data=b64encode(request)).split()), validate=True)
            require(len(data) == 2 * 10134)
        delta = [b - a for a, b in zip(before, swap())]
        print("swap", delta)
        require(min(delta) >= 0 and sum(delta) <= 8192)
        return data
    finally:
        for path in paths:
            shell("rm", "-f", path)
        shell("rmdir", folder)


def main():
    if "--export" in sys.argv:
        phone()
        return
    keys = [generate_paillier_keypair(n_length=3072) for _ in range(3)]
    ns = [pub.n.to_bytes(384, "big") for pub, _ in keys]
    pub, key = keys[2]
    view = pow(pub.n, -1, lcm(key.p - 1, key.q - 1)).to_bytes(384, "big")
    unit = 10**9
    fee = unit // 1000
    cp = (pub.raw_encrypt(20 * unit) * pub.raw_encrypt(29 * unit) % pub.nsquare).to_bytes(768, "big")
    domain, secret, grant, anchor = [fresh() for _ in range(4)]
    slot = (0x80010021).to_bytes(4, "big")
    others = b"".join(
        idx.to_bytes(4, "big") + fresh() + n + bytes(768)
        for idx, n in zip([33, 0x80010020], ns[:2])
    )
    policy = bytes([0, 10, 1]) + amount(1) + amount(2 * unit)
    tail = b"".join(ns) + policy + cp

    def state(used, version):
        return domain + secret + grant + word(0) + word(used) + word(version) + word(0)

    def project(account):
        return invoke("directory", slot + slot + invoke("leaf", account) + ns[2] + cp + others)

    used = 0
    serials = set()
    previous = None
    for version in range(2):
        opening = state(used, version)
        path = project(opening)
        if previous is not None:
            require(path[:32] == previous)
        request = opening + path[32:] + slot + anchor + amount(unit) + amount(fee) + tail + view
        frame = invoke("linked", request, "prove")
        used += unit + fee
        post = project(state(used, version + 1))[:32]
        require(frame[96:128] == post and frame[32:64] == path[:32] and post != path[:32])
        previous = post
        # Regression evidence for the remaining public modulus linkage.
        require(frame[160:1312] == b"".join(ns))
        require(frame[64:96] not in serials)
        serials.add(frame[64:96])
        pins = grant + anchor + domain + path[:32] + tail
        require(invoke("linked", pins + frame, "verify") == b"ok")
        for j, (_, sk) in enumerate(keys):
            start = 1347 + j * 1536
            require(sk.raw_decrypt(int.from_bytes(frame[start:start + 768], "big"))
                    == [unit, fee, 49 * unit][j])
        if "--android" in sys.argv:
            pair = phone(request)
            cold, warm = pair[:10134], pair[10134:]
            require(cold != warm)
            for proof in (cold, warm):
                require(proof[:128] == frame[:128])
                require(invoke("linked", pins + proof, "verify") == b"ok")
                for j, (_, sk) in enumerate(keys):
                    start = 1347 + j * 1536
                    require(sk.raw_decrypt(int.from_bytes(proof[start:start + 768], "big"))
                            == [unit, fee, 49 * unit][j])
        # An old proof must not verify at the new debit root. The
        # signature/serial conflict database is still a separate requirement.
        invoke("linked", pins[:96] + post + pins[128:] + frame, "verify", reject=True)
        # A different sibling or direction must not produce an admissible
        # proof for the same parent. Re-prove instead of mutating proof bytes.
        for offset in (224, 224 + 32 * 32):
            changed = bytearray(request)
            changed[offset] ^= 1
            alternate = invoke("linked", changed, "prove")
            require(alternate[32:64] != path[:32])
            invoke("linked", pins + alternate, "verify", reject=True)
        for offset in [0, 32, 96, len(pins) + 64, len(pins) + 96, len(pins) + 1347, -1]:
            bad = bytearray(pins + frame)
            bad[offset] ^= 1
            invoke("linked", bad, "verify", reject=True)
        print("version", version, "frame_bytes", len(frame), "negatives", 10)
        anchor = fresh()


if __name__ == "__main__":
    main()
