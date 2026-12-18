"""Qualification only. No signing, chain, or account recovery claims."""
import os
from pathlib import Path
import subprocess
import secrets
import sys
from hidden_debit import work, require, fresh, word, amount


def call(op, data, reject=False):
    args = [work / "cycle_append.exe"]
    args.extend(["append", op] if op not in ("leaf", "view") else [op])
    r = subprocess.run(args, input=data, capture_output=True,
                       env=dict(os.environ, AOEM_UCA_LAYOUT_PROFILE="1"))
    if reject:
        require(r.returncode == 1 and not r.stdout)
    elif r.returncode:
        raise RuntimeError(op, r.stderr[-600:])
    elif r.stderr:
        print(r.stderr.decode().strip())
    return r.stdout


def path(rows, i):
    idx = i.to_bytes(8, "big")
    p = call("local-path", idx + b"".join(rows))
    return p[:32], idx + p[32:]


def phone(req=None, modes=("fold",)):
    from bound_pair import adb, shell, swap
    from base64 import b64encode, b64decode
    from hashlib import sha256

    require(shell("getprop ro.product.model").strip() == b"PKL110")
    arm = work.with_name("delivery-native-android")
    folder = "/data/local/tmp/nov-append-" + secrets.token_hex(10)
    shell("mkdir", "-m", "700", folder)
    paths = []
    try:
        ffi = Path("D:/aouca38e4-android/qualification/aoem-crypto-android-arm64-0.1.0/jni/arm64-v8a/libaoem_ffi.so")
        for src in (arm / "cycle_append.exe", arm / "libnov_pasta_vk.so", ffi):
            name = src.name
            dest = folder + "/" + name
            paths.append(dest)
            subprocess.run([adb, "push", str(src), dest], check=True)
            require(shell("sha256sum", dest).split()[0].decode()
                    == sha256(src.read_bytes()).hexdigest())
        shell("chmod", "500", paths[0])
        before = swap()
        pack = arm / "append-public.pk"
        dest = folder + "/params"
        paths.append(dest)
        if req is None:
            import tempfile
            with tempfile.TemporaryDirectory(dir=arm) as tmp:
                candidate = Path(tmp) / "candidate.pk"
                hashes = []
                for _ in range(2):
                    shell(f"LD_LIBRARY_PATH={folder} {paths[0]} append export </dev/null >{dest}")
                    subprocess.run([adb, "pull", dest, str(candidate)], check=True)
                    digest = sha256(candidate.read_bytes()).hexdigest()
                    require(shell("sha256sum", dest).split()[0].decode() == digest)
                    hashes.append(digest)
                require(hashes[0] == hashes[1] == "c89f3f7b24d2136ba746c919c23496857a5626841f0355c4a967155a0c0cdfd0")
                print("public asset", candidate.stat().st_size, hashes[0])
                delta = [b - a for a, b in zip(before, swap())]
                print("export swap", delta)
                require(min(delta) >= 0 and sum(delta) <= 8192)
                candidate.replace(pack)
            return
        mode = "pair"
        if "--packed" in sys.argv:
            subprocess.run([adb, "push", str(pack), dest], check=True)
            require(shell("sha256sum", dest).split()[0].decode() == sha256(pack.read_bytes()).hexdigest())
            mode = "packed " + dest
        if "--refresh" in sys.argv:
            mode = "refresh-" + mode
        results = {}
        for backend in modes:
            require(backend in ("fold", "direct", "gpu"))
            print("phone_backend", backend, flush=True)
            cmd = (f"set -o pipefail; base64 -d | NOV_APPEND_BACKEND={backend} "
                   f"AOEM_UCA_LAYOUT_PROFILE=1 LD_LIBRARY_PATH={folder} "
                   f"{paths[0]} append {mode} | base64")
            data = b64decode(b"".join(shell(cmd, data=b64encode(req)).split()), validate=True)
            delta = [b - a for a, b in zip(before, swap())]
            print("swap", delta)
            require(min(delta) >= 0 and sum(delta) <= 8192)
            require(len(data) == 2 * 3488)
            results[backend] = data[:3488], data[3488:]
            before = swap()
        return results
    finally:
        for path_name in paths:
            shell("rm", "-f", path_name)
        shell("rmdir", folder)


def native(data, *args, replay=False):
    result = subprocess.run([work / "income_state.exe", "append", *args],
                            input=data, capture_output=True)
    if replay:
        require(result.returncode == 1 and not result.stdout
                and b"debit already consumed" in result.stderr)
    elif result.returncode:
        raise RuntimeError(result.stderr[-500:])
    return result.stdout


def main():
    if "--gpu-msm" in sys.argv:
        require("--compare-vk" in sys.argv)
    if "--compare-vk" in sys.argv:
        require("--android" in sys.argv and "--packed" in sys.argv)
    if "--export" in sys.argv:
        phone()
        return
    unit = 10**9
    domain, secret, grant = fresh(), fresh(), fresh()
    policy = bytes([0, 10, 1]) + amount(1) + amount(2 * unit)
    recv, vault = secrets.token_bytes(32), secrets.token_bytes(32)
    rv, tv = call("view", recv), call("view", vault)
    others = [call("view", secrets.token_bytes(32))[64:] for _ in range(19)]
    update = b""
    prove = "prove"
    if "--refresh" in sys.argv:
        # Local reference tree only. Neither the old path nor the target
        # index are arguments to the common checkpoint update.
        old_count = 15
        old = others[:5] + [rv[64:]] + others[5:old_count-1]
        old_root, route = path(old, 5)
        extended = old + others[old_count-1:]
        directory, edge = path(extended, old_count-1)
        update = (old_root + old_count.to_bytes(8, "big") + directory
                  + len(extended).to_bytes(8, "big") + old[-1] + edge[8:])
        require(len(update) == 2128)
        prove = "refresh-prove"
    else:
        directory, route = path(others + [rv[64:]], len(others))

    def state(v):
        return (domain + secret + grant + word(49 * unit) + word(v * 1001000000)
                + word(v) + word(0))

    rows = [fresh() for _ in range(23)] + [call("leaf", state(0))]
    first = None
    snapshot = None
    stage = "--stage" in sys.argv
    for v in range(2):
        anchor = fresh()
        root, witness = path(rows, len(rows) - 1)
        if stage:
            if snapshot is None:
                snapshot = native(domain + root)
            anchor = snapshot[:31] + bytes(1)
            prefix = len(rows).to_bytes(8, "big") + b"".join(rows)
        pins = domain + root + directory + tv[64:] + anchor + policy
        req = (state(v) + witness + route + word(unit) + word(unit // 1000)
               + rv[:64] + tv[:64] + policy + anchor)
        if "--android" in sys.argv:
            modes = ["fold"]
            if "--compare-vk" in sys.argv:
                require("--packed" in sys.argv)
                modes = ["fold", "direct"]
                if "--gpu-msm" in sys.argv:
                    modes.append("gpu")
                if v:
                    modes.reverse()
            alternatives = {}
            ephemerals = set()
            for backend, (cold, warm) in phone(update + req, modes).items():
                for proof in (cold, warm):
                    require(proof[:192] == cold[:192] and proof[384:544] == cold[384:544])
                    require(proof[192:256] not in ephemerals)
                    ephemerals.add(proof[192:256])
                    require(call("verify", pins + proof) == b"ok")
                    for j, seed, value in ((0, recv, unit), (1, vault, unit // 1000)):
                        require(call("recover", seed + bytes([j]) + proof[:544]) == word(value))
                alternatives[backend] = cold
                print("verified cold and warm", backend, flush=True)
            frame = alternatives["direct" if "--compare-vk" in sys.argv else "fold"]
            require(all(x[:192] == frame[:192] and x[384:544] == frame[384:544]
                        for x in alternatives.values()))
        else:
            frame = call(prove, update + req)
        if update and v == 0:
            for offset in (0, 39, 40, 80, 112, len(update)-32):
                bad = bytearray(update)
                bad[offset] ^= 1
                call(prove, bad + req, reject=True)
            print("common boundary verified, six malformed updates rejected")
        if "--android" not in sys.argv:
            require(call("verify", pins + frame) == b"ok")
        require(frame[160:192] == call("leaf", state(v+1)))
        require(all(k not in frame for k in (secret, grant, recv, vault, rv[:32], rv[32:64],
                                               rv[64:], rows[-1], witness, route)))
        for slot, key, value in [(0, recv, unit), (1, vault, unit // 1000)]:
            event = bytes([slot]) + frame[:544]
            require(call("recover", key + event) == word(value))
            require(call("recover", (vault if slot == 0 else recv) + event) == word(0))
        if first is None:
            first = frame
            for pos in (32, 64, 128, 160, 195+128, 195+160, 195+256, 195+320, -1):
                bad = bytearray(pins + frame)
                bad[pos] ^= 1
                call("verify", bad, reject=True)
        else:
            require(first[128:160] != frame[128:160])
            require(first[192:256] != frame[192:256])
            call("verify", pins + first, reject=True)
        if v == 0 and "--adversarial" in sys.argv:
            for value, fee in [(unit, unit // 1000 + 1), (49 * unit, 49 * unit // 1000)]:
                wrong = (state(v) + witness + route + word(value) + word(fee)
                         + rv[:64] + tv[:64] + policy + anchor)
                call("verify", pins + call(prove, update + wrong), reject=True)
            print("fee and overdraft rejected")
        if v == 1 and "--adversarial" in sys.argv:
            # The original commitment is still a member. The verifier alone
            # cannot reject a new proof against it. The serial must be stable.
            old_root, old_path = path(rows, len(rows) - 2)
            require(old_root == root)
            duplicate = call(prove, update + state(0) + old_path + req[224 + len(witness):])
            require(call("verify", pins + duplicate) == b"ok")
            require(duplicate[128:160] == first[128:160])
            if stage:
                native(domain + duplicate[:544] + prefix + snapshot, replay=True)
                print("fresh old-state proof rejected by reopened serial")
            else:
                print("re-proved old state authenticates; same serial, durable conflict check required")
        if stage:
            # Separate processes reopen the full authenticated node snapshot.
            # Only test data flows to this unsigned qualification executable.
            head = domain + frame[:544] + prefix
            post = native(head + snapshot)
            require(post[:32] != snapshot[:32])
            require(native(head + snapshot) == post)
            effects = native(head + post, "read")
            require(effects == frame[160:384])
            recovered = frame[:160] + effects + frame[384:544]
            for j, seed, value in ((0, recv, unit), (1, vault, unit // 1000)):
                require(call("recover", seed + bytes([j]) + recovered) == word(value))
            snapshot = post
            print("AOEM staged and reopened", v, post[:32].hex())
        rows.append(frame[160:192])
        print("version", v, "credit+fee recovery passed")


if __name__ == "__main__":
    main()
