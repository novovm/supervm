"""Paillier/Halo2 equality qualification. Fresh ephemeral inputs, no real wallet."""
import ctypes as ct
from math import lcm
from cycle_pair import local, word, U, exe, arm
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


def qualification_signer():
    ffi = ct.CDLL(str(Path("../../../aoem/windows/core/bin/aoem_ffi.dll").resolve()))
    pk, sk = ct.c_void_p(), ct.c_void_p()
    pn, sn = ct.c_size_t(), ct.c_size_t()
    require(
        ffi.aoem_mldsa_keygen_v1(
            65, ct.byref(pk), ct.byref(pn), ct.byref(sk), ct.byref(sn)
        )
        == 0
    )
    require((pn.value, sn.value) == (1952, 4032))
    public, secret = ct.string_at(pk, pn.value), ct.string_at(sk, sn.value)
    ffi.aoem_free(pk, pn)
    ffi.aoem_free(sk, sn)

    def signed(raw, sig):
        ctx = b"NOVOVM/asset/NOV-private-spend/v1"
        msg = bytes([0, len(ctx)]) + ctx + b"NOV/linked/qualification/4\0" + raw
        valid = ct.c_uint32()
        return (
            ffi.aoem_mldsa_verify(
                65, public, len(public), msg, len(msg), sig, len(sig), ct.byref(valid)
            )
            == 0
            and valid.value == 1
        )

    return public, secret, signed


def main():
    vk = "--mobile-vk" in sys.argv
    runs = 0
    if "--dense-runs" in sys.argv:
        runs = int(sys.argv[sys.argv.index("--dense-runs") + 1])
        require(runs > 0 and vk and "--android" in sys.argv)
    binary = arm.with_name("cycle_vk.exe") if vk else arm
    shader = arm.with_name("libnov_pasta_vk.so")
    public, secret, signed = qualification_signer()
    keys = [generate_paillier_keypair(n_length=3072) for _ in range(3)]
    ns = b"".join(pub.n.to_bytes(384, "big") for pub, _ in keys)
    pub, key = keys[2]
    view = pow(pub.n, -1, lcm(key.p - 1, key.q - 1)).to_bytes(384, "big")
    rows = b"".join(pub.raw_encrypt(x * U).to_bytes(768, "big") for x in [20, 29])
    cp = run(
        [exe.parent / "income_state.exe"],
        input=ns[768:] + rows,
        capture_output=True,
        check=True,
    ).stdout
    require(len(cp) == 768)
    scope = sha256(b"NOV/qual/chain/account/v1").digest()[:31] + b"\0"
    grant = sha256(b"novovm-uca-spend-key/mldsa65/v1\0" + public).digest()
    # Qualification account directory binds the current spend and income keys.
    grant = sha256(b"NOV/qual/grant" + grant + ns[768:]).digest()[:31] + b"\0"
    state = scope + token_bytes(31) + b"\0" + grant + bytes(128)
    # Sparse, non-zero high slot. Only the holder gets its siblings.
    slot = (0x80010021).to_bytes(4, "big")
    # Independent recipient and treasury slots exercise shared and distant paths.
    owners = [
        local("leaf", scope + token_bytes(31) + b"\0" + token_bytes(31) + b"\0" + bytes(128))
        for _ in range(2)
    ]

    def project(debit, receipt, fee):
        return local(
            "directory",
            slot + slot + debit + ns[768:] + cp
            + (33).to_bytes(4, "big") + owners[0] + ns[:384] + receipt
            + (0x80010020).to_bytes(4, "big") + owners[1] + ns[384:768] + fee,
        )

    directory = project(local("leaf", state), bytes(768), bytes(768))
    require(len(directory) == 33 * 32)
    root = directory[:32]
    certified = run(
        [exe.parent / "income_state.exe", "projection"],
        input=scope + root + ns[768:] + rows,
        capture_output=True,
        check=True,
    ).stdout
    require(len(certified) == 800 and certified[32:] == cp)
    anchor = certified[:32]
    path = directory[32:] + slot + anchor
    policy = (10).to_bytes(2, "big") + bytes([1]) + amounts(1, 2 * U)
    tail = ns + policy + cp
    target = slot + local("leaf", state) + grant
    pin = target + anchor + scope + root + tail
    tax = U // 1000
    data = state + path + amounts(U, tax) + tail + view
    expected = local("leaf", state[:128] + word(U + tax) + word(1) + word(0))
    seen = set()

    member_checked = False

    def verify(f):
        nonlocal member_checked
        require(local("linked", pin + f, "verify") == b"ok")
        require(f[96:128] == expected)
        if "--stage-pair" in sys.argv:
            run(
                [exe.parent / "income_state.exe", "pair"],
                input=scope + root + ns[768:] + rows + anchor
                + project(expected, f[1347:2115], f[2883:3651])[:32]
                + f[:32] + f[64:96] + ns[:768] + f[1347:2115] + f[2883:3651],
                check=True,
            )
            print("paired credits staged, witness restored, replay rejected")
        for j, (_, key) in enumerate(keys):
            p = 1347 + 1536 * j
            c = f[p : p + 768]
            require(
                (j == 2 or c not in seen)
                and key.raw_decrypt(int.from_bytes(c, "big")) == [U, tax, 49 * U][j]
            )
            seen.add(c)

        if "--controller-member" in sys.argv and not member_checked:
            # Feed only the digest of an independently verified frame and the
            # public qualification key reference. No signing or key export.
            import os

            test = sys.argv[sys.argv.index("--controller-member") + 1]
            require(bool(os.environ.get("NOV_TEST_CONTROLLER_MEMBER")))
            key_ref = sha256(b"novovm-uca-spend-key/mldsa65/v1\0" + public).digest()
            result = run(
                [test, "controller_paths_use_native_records_and_reject_stale_keys", "--nocapture"],
                env=dict(os.environ, NOV_TEST_VERIFIED_FRAME=(sha256(f).digest() + key_ref).hex()),
                capture_output=True,
            )
            print(result.stderr.decode())
            require(result.returncode == 0 and b"1 passed" in result.stdout
                    and b"private sibling substitution rejected" in result.stderr)
            member_checked = True

    if "--profile-verifier" in sys.argv:
        import os

        f = local("linked", data, "prove")
        verify(f)
        verifier = Path(sys.argv[sys.argv.index("--profile-verifier") + 1])
        profile = run(
            [verifier, "linked", "verify"],
            input=pin + f,
            capture_output=True,
            env=dict(
                os.environ,
                NOV_LINKED_VERIFY_PROFILE=sys.argv[
                    sys.argv.index("--profile-verifier") + 2
                ],
            ),
        )
        require(profile.returncode == 0 and profile.stdout == b"ok")
        print(profile.stderr.decode())
        return

    if "--sdk-dir" in sys.argv:
        from sdk_pair import exercise

        exercise(Path(sys.argv[sys.argv.index("--sdk-dir") + 1]), data, verify, pin)
        require("--controller-member" not in sys.argv or member_checked)
        return

    def reject(pkt, reason):
        p = run([exe, "linked", "verify"], input=pin + pkt, capture_output=True)
        require(p.returncode == 1 and reason in p.stderr and not p.stdout)

    f = local("linked", data, "prove")
    verify(f)
    # Rebinding a proof to another head or changing the hidden direction must fail.
    for index in (0,4,36):
        bad = bytearray(pin)
        bad[index] ^= 1
        result = run([exe, "linked", "verify"], input=bad + f, capture_output=True)
        require(result.returncode == 1 and b"halo or pin" in result.stderr and not result.stdout)
    print("wrong update slot, old debit and controller grant rejected")
    bad_head = pin[:68] + bytes([pin[68] ^ 1]) + pin[69:]
    checked = run([exe, "linked", "verify"], input=bad_head + f, capture_output=True)
    require(checked.returncode == 1 and not checked.stdout)
    bad_slot = bytearray(data)
    bad_slot[224 + 32 * 32] ^= 128
    reject(local("linked", bad_slot, "prove"), b"halo or pin")
    for j in [32, 96, 128, 160, 544, 928, 2883, 6003, len(f) - 1]:
        reject(f[:j] + bytes([f[j] ^ 1]) + f[j + 1 :], b"halo or pin")
    for j in [6004, 6437]:
        reject(f[:j] + bytes([f[j] ^ 1]) + f[j + 1 :], b"equality")
    reject(local("linked", data, "mismatch"), b"equality")
    for x, y in [(U - 1, tax + 1), (49 * U, 49 * tax)]:
        reject(
            local("linked", state + path + amounts(x, y) + tail + view, "prove"),
            b"halo or pin",
        )
    for j in [1312, 1314, 1347 + 3072, 6870]:
        reject(
            f[:j] + bytes([f[j] ^ 1]) + f[j + 1 :],
            b"equality" if j == 6870 else b"halo or pin",
        )
    for rate, up, lo, hi, x, fee in [
        (13, 1, 1, U, U + 1, 1300001),
        (13, 0, 1, U, U + 1, 1300000),
        (1, 0, 100, 200, 1, 100),
        (10000, 1, 1, 200, U, 200),
        (2, 1, 17, 17, 2 * U, 17),
    ]:
        policy = rate.to_bytes(2, "big") + bytes([up]) + amounts(lo, hi)
        alt = ns + policy + cp
        frame = local("linked", state + path + amounts(x, fee) + alt + view, "prove")
        require(local("linked", target + anchor + scope + root + alt + frame, "verify") == b"ok")
        require(frame[64:96] == f[64:96])
        require(
            frame[96:128]
            == local("leaf", state[:128] + word(x + fee) + word(1) + word(0))
        )
        require(keys[1][1].raw_decrypt(int.from_bytes(frame[2883:3651], "big")) == fee)
    print("20 negatives and 5 fee variants passed")
    # Changing certified income must not refresh the debit serial.
    newer = rows[:768] + pub.raw_encrypt(30 * U).to_bytes(768, "big")
    cp = run([exe.parent / "income_state.exe"], input=ns[768:] + newer,
             capture_output=True, check=True).stdout
    refreshed = project(local("leaf", state), bytes(768), bytes(768))
    new_root = refreshed[:32]
    head = run([exe.parent / "income_state.exe", "projection"],
               input=scope + new_root + ns[768:] + newer,
               capture_output=True, check=True).stdout
    require(head[32:] == cp and new_root != root and head[:32] != anchor)
    policy = tail[1152:1187]
    fresh_pin = target + head[:32] + scope + new_root + ns + policy + cp
    fresh = local("linked", state + refreshed[32:] + slot + head[:32]
                  + amounts(U, tax) + ns + policy + cp + view, "prove")
    require(local("linked", fresh_pin + fresh, "verify") == b"ok")
    require(fresh[64:96] == f[64:96])
    reject(fresh, b"halo or pin")
    print("income refresh preserves serial and rejects stale pin")
    cp = tail[-768:]
    if "--android" not in sys.argv:
        return

    require(shell("getprop ro.product.model").strip() == b"PKL110")
    pack = local("linked", b"", "bundle")
    require(
        sha256(pack).hexdigest()
        == "749ece6c367012fd1612cd8c37f7352b8e281babc70013608b43d0119d4e966b"
    )
    print(
        "Windows",
        sha256(exe.read_bytes()).hexdigest(),
        "Android",
        sha256(binary.read_bytes()).hexdigest(),
    )
    lib = Path(
        "D:/aouca38e4-android/qualification/aoem-crypto-android-arm64-0.1.0/jni/arm64-v8a/libaoem_ffi.so"
    )
    require(
        sha256(lib.read_bytes()).hexdigest()
        == "2ae05756c6bb9109af2774c62b57249979eeea895944fe0b1da1e58cd8d8648a"
    )
    folder = "/data/local/tmp/novpay-" + token_hex(10)
    shell("mkdir", "-m", "700", folder)
    path = folder + "/pay"
    params = folder + "/public"
    proofs = []
    try:
        with TemporaryDirectory(dir=Path.home()) as d:
            src = Path(d) / "public"
            from wallet_pack import android_pack

            if runs:
                pk_pack = arm.with_name("linked-k11-public.pk").read_bytes()
                require(
                    sha256(pk_pack).hexdigest()
                    == "68f4b34c16ad5aef91681b963621d5502ba0205905a1345cbdda3dc9b23fbc99"
                )
                src.write_bytes(pk_pack)
            else:
                src.write_bytes(android_pack(pack))
            run([adb, "push", lib, folder + "/libaoem_ffi.so"], check=True)
            if vk:
                run(
                    [adb, "push", str(shader), folder + "/libnov_pasta_vk.so"],
                    check=True,
                )
                digest = sha256(shader.read_bytes()).hexdigest()
                require(
                    shell("sha256sum", folder + "/libnov_pasta_vk.so")
                    .split()[0]
                    .decode()
                    == digest
                )
                print("Vulkan runtime", digest)
            run([adb, "push", str(binary), path], check=True)
            run([adb, "push", str(src), params], check=True)
            shell("chmod", "500", path)
            require(
                shell("sha256sum", path).split()[0].decode()
                == sha256(binary.read_bytes()).hexdigest()
            )
            if runs:
                for bad in [
                    pk_pack[:-1],
                    pk_pack[:-1] + bytes([pk_pack[-1] ^ 1]),
                    pk_pack + b"0",
                ]:
                    src.write_bytes(bad)
                    run([adb, "push", src, params], check=True)
                    test = run(
                        [
                            adb,
                            "shell",
                            f"LD_LIBRARY_PATH={folder} {path} linked dense {params} fold </dev/null",
                        ],
                        capture_output=True,
                    )
                    require(
                        test.returncode == 2
                        and b"invalid pinned" in test.stdout + test.stderr
                    )
                src.write_bytes(pk_pack)
                run([adb, "push", src, params], check=True)
                print("Android dense PK truncated, modified and appended rejected")
            for bad in [pack[:-1], bytes([pack[0] ^ 1]) + pack[1:], pack + bytes(1)]:
                src.write_bytes(bad)
                p = run([exe, "linked", "cached", src], input=b"", capture_output=True)
                require(
                    p.returncode == 2 and not p.stdout and b"invalid pinned" in p.stderr
                )
            print("truncated, altered, appended cache rejected")
        cases = [("prove", ""), ("warm", ""), ("cached", "")]
        if vk:
            cases = [("bench", "bench")] + [
                ("warm", m) for m in ("cpu", "mixed", "gpu")
            ]
            if "--batch-fft" in sys.argv:
                cases = [("warm", m) for m in ("cpu", "mixed", "batch")]
            if "--profile-arm" in sys.argv:
                cases = [("warm", m) for m in ("cpu", "batch", "direct", "arm")]
            if "--ipa" in sys.argv:
                cases = [("warm", m) for m in ("arm", "fold", "prefetch", "basis")]
            if runs:
                cases = [("dense", "fold")] * runs
            if "--reverse" in sys.argv:
                start = int(cases[0][0] == "bench")
                cases[start:] = reversed(cases[start:])
        for mode, backend in cases:
            before = swap()
            print("PKL110", mode, backend, flush=True)
            profile = (
                "AOEM_HALO2_IPA_PROFILE=1 AOEM_HALO2_GPU_PROFILE=1 "
                if "--ipa" in sys.argv
                else ""
            )
            result = shell(
                f"set -o pipefail; base64 -d | {profile}LD_LIBRARY_PATH={folder} {path} linked {mode} {params} {backend} | base64",
                data=b64encode(b"" if mode == "bench" else data + secret) + b"\n",
            )
            delta = [b - a for a, b in zip(before, swap())]
            print("swap", delta, flush=True)
            require(len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192)
            if mode == "bench":
                continue
            raw = b64decode(b"".join(result.split()), validate=True)
            size = len(f) + 3309
            require(len(raw) == size * (2 if mode in ("warm", "dense") else 1))
            for i in range(0, len(raw), size):
                frame = raw[i : i + len(f)]
                sig = raw[i + len(f) : i + size]
                require(
                    signed(frame, sig)
                    and not signed(frame[:-1] + bytes([frame[-1] ^ 1]), sig)
                )
                require(frame[:128] == f[:128])
                verify(frame)
                proofs.append(frame)
        print(
            "PKL110 signature, income and dual decryption and independent verification",
            len(proofs),
        )
    finally:
        if vk:
            shell("rm", "-f", folder + "/libnov_pasta_vk.so")
        shell("rm", "-f", params, path, folder + "/libaoem_ffi.so")
        shell("rmdir", folder)


if __name__ == "__main__":
    main()
