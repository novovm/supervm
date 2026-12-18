"""Two cold PKL110 linked spends with ephemeral keys. No network submission."""
from base64 import b64decode, b64encode
from hashlib import sha256
from math import lcm
from pathlib import Path
from secrets import token_bytes, token_hex
from subprocess import run
from tempfile import TemporaryDirectory
from bound_pair import adb, shell, require, swap
from cycle_pair import exe, arm, local, U, word
from linked_pay import amounts, qualification_signer, generate_paillier_keypair

engine = exe.parent / "income_state.exe"


def state(op, data, fail=None):
    p = run([engine, *op.split()], input=data, capture_output=True)
    if fail is not None:
        require(p.returncode != 0 and fail in p.stderr and not p.stdout)
        return
    if p.returncode:
        raise ValueError(p.stderr[-500:])
    return p.stdout


def execute(folder, work):
    keys = [generate_paillier_keypair(n_length=3072) for _ in range(3)]
    signers = [qualification_signer() for _ in keys]
    ns = [pub.n.to_bytes(384, "big") for pub, _ in keys]
    scope = sha256(b"NOV/qual/chain/account/v1").digest()[:31] + bytes(1)
    slots = [i.to_bytes(4, "big") for i in (0x80010021, 33, 0x80010020)]
    openings = []
    for n, (public, _, _) in zip(ns, signers):
        ref = sha256(b"novovm-uca-spend-key/mldsa65/v1\0" + public).digest()
        grant = sha256(b"NOV/qual/grant" + ref + n).digest()[:31] + bytes(1)
        openings.append(scope + token_bytes(31) + bytes(1) + grant + bytes(128))
    rows = b"".join(
        keys[0][0].raw_encrypt(x * U).to_bytes(768, "big") for x in (20, 29)
    )
    incomes = [state("product", ns[0] + rows), bytes(768), bytes(768)]

    def paths():
        records = [
            slots[i] + local("leaf", opening) + ns[i]
            for i, opening in enumerate(openings)
        ]
        roster = b"".join(r + c for r, c in zip(records, incomes))
        proofs = [local("directory", s + roster) for s in slots]
        require(all(len(x) == 1056 and x[:32] == proofs[0][:32] for x in proofs))
        return proofs[0][:32], [r + p[32:] for r, p in zip(records, proofs)]

    root, witnesses = paths()
    start = state("projection save", scope + root + ns[0] + rows)
    require(start[32:800] == incomes[0])
    anchor = start[:32]
    file = Path(work) / "native.snapshot"
    file.write_bytes(start[800:])
    previous = []
    policy = (10).to_bytes(2, "big") + bytes([1]) + amounts(1, 2 * U)
    for i, x in enumerate((U, U // 2)):
        j = 1 - i
        fee = x // 1000
        n = ns[j] + ns[2] + ns[i]
        pin = anchor + scope + root + n + policy + incomes[i]
        pub, key = keys[i]
        view = pow(pub.n, -1, lcm(key.p - 1, key.q - 1)).to_bytes(384, "big")
        data = (
            openings[i]
            + witnesses[i][420:]
            + slots[i]
            + anchor
            + amounts(x, fee)
            + n
            + policy
            + incomes[i]
            + view
        )
        _, sk, check = signers[i]
        before = swap()
        result = shell(
            f"set -o pipefail; base64 -d | LD_LIBRARY_PATH={folder} {folder}/pay linked dense {folder}/public fold | base64",
            data=b64encode(data + sk) + b"\n",
        )
        delta = [v - u for u, v in zip(before, swap())]
        print("swap", delta)
        require(len(delta) == 2 and min(delta) >= 0 and sum(delta) <= 8192)
        frames = b64decode(b"".join(result.split()), validate=True)
        require(len(frames) == 2 * 13379)
        for offset in (0, 13379):
            f = frames[offset : offset + 10070]
            sig = frames[offset + 10070 : offset + 13379]
            packed = state("pack", pin[32:] + f)
            require(
                len(packed) == 8158
                and all(n not in packed for n in ns)
                and incomes[i] not in packed
            )
            require(state("restore", pin[32:] + packed) == f)
            state("restore", pin[32:] + packed[:-1], b"wrong linked format")
            changed = bytearray(pin[32:])
            changed[64] ^= 1
            require(not check(state("restore", changed + packed), sig))
            require(check(f, sig) and not signers[j][2](f, sig))
            target = witnesses[i][:36] + openings[i][64:96]
            require(local("linked", target + pin + f, "verify") == b"ok")
        require(frames[:128] == f[:128])
        new_opening = openings[i][:128] + word(x + fee) + word(1) + word(0)
        require(f[96:128] == local("leaf", new_opening))
        snapshot = file.read_bytes()
        body = (
            scope
            + root
            + f[64:128]
            + anchor
            + witnesses[i]
            + witnesses[j]
            + witnesses[2]
            + f[1347:2115]
            + f[2883:3651]
            + signers[i][0]
            + f
            + sig
        )
        request = snapshot[:32] + body + snapshot[32:]
        for index, reason in (
            (192, b"invalid linked debit target"),
            (192 + 4, b"invalid linked debit target"),
            (96, b"substituted payment effects"),
            (192 + 3 * 1444, b"substituted payment effects"),
            (192 + 3 * 1444 + 1536, b"invalid payment signature"),
        ):
            bad = bytearray(request)
            bad[index] ^= 1
            state("chain", bad, reason)
        print("wrong slot, prior commitment, serial, credit and signing key rejected")
        bad = bytearray(request)
        bad[192 + 420] ^= 1
        state("chain", bad, b"bad prior paths")
        require(file.read_bytes() == snapshot)
        out = state("chain", request)
        incomes[j], incomes[2] = out[64:832], out[832:1600]
        openings[i] = new_opening
        root, witnesses = paths()
        require(root == out[32:64])
        anchor = out[:32]
        tmp = file.with_suffix(".write")
        tmp.write_bytes(out[1600:])
        tmp.replace(file)
        del out, snapshot
        db = file.read_bytes()
        previous.append(body)
        for replay in previous:
            require(state("chain replay", db[:32] + replay + db[32:]) == b"")
        read = bytearray(db[:32] + body + db[32:])
        read[64:96] = root
        read[160:192] = anchor
        recovered = state("chain head", read)
        require(recovered == incomes[i] + incomes[j] + incomes[2])
        balances = [
            key.raw_decrypt(int.from_bytes(c, "big"))
            - int.from_bytes(o[128:160], "little")
            for (_, key), c, o in zip(keys, incomes, openings)
        ]
        require(
            balances
            == [[47999000000, U, 1000000], [48499000000, 499500000, 1500000]][i]
        )
        print(
            "post",
            i + 1,
            balances,
            "total",
            sum(balances),
            "reopened serials",
            len(previous),
            flush=True,
        )


def main():
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    assets = {
        "pay": (
            arm.with_name("cycle_vk.exe"),
            "c3770bca4d095b59af1263db4ef340aab347aaf64850ce7701e36b3be2de09a3",
        ),
        "public": (
            arm.with_name("linked-k11-public.pk"),
            "68f4b34c16ad5aef91681b963621d5502ba0205905a1345cbdda3dc9b23fbc99",
        ),
        "libnov_pasta_vk.so": (
            arm.with_name("libnov_pasta_vk.so"),
            "8d4a155bc622a30b9f9f557a2dff788487996cad50d311a98c175732132226ae",
        ),
        "libaoem_ffi.so": (
            Path(
                "D:/aouca38e4-android/qualification/aoem-crypto-android-arm64-0.1.0/jni/arm64-v8a/libaoem_ffi.so"
            ),
            "2ae05756c6bb9109af2774c62b57249979eeea895944fe0b1da1e58cd8d8648a",
        ),
    }
    folder = "/data/local/tmp/nov-chain-" + token_hex(10)
    shell("mkdir", "-m", "700", folder)
    try:
        for name, (path, pin) in assets.items():
            require(sha256(path.read_bytes()).hexdigest() == pin)
            run([adb, "push", path, folder + "/" + name], check=True)
            require(shell("sha256sum", folder + "/" + name).split()[0].decode() == pin)
        shell("chmod", "500", folder + "/pay")
        with TemporaryDirectory(dir=Path.home()) as work:
            execute(folder, work)
    finally:
        shell("rm", "-f", *[folder + "/" + k for k in assets])
        shell("rmdir", folder)


if __name__ == "__main__":
    main()
