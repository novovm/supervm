"""Credit and re-spend proof qualification. No enrolled credentials or transaction RPC."""
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
from math import lcm

from hidden_debit import amount, fresh, generate_paillier_keypair, invoke, phone, require, word


def products(rows):
    lib = Path("../../../aoem/windows/core/bin/aoem_ffi.dll").resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        (folder / "credits.bin").write_bytes(b"".join(rows))
        subprocess.run(
            [sys.argv[1], "--ignored", "--exact", "public_product::linked_credit_products"],
            env=dict(os.environ, NOVOVM_AOEM_TEST_LIBRARY=str(lib), NOVOVM_PRODUCT_DIRECTORY=tmp),
            check=True,
        )
        out = (folder / "products.bin").read_bytes()
        require(len(out) == 768 * len(rows))
        return [out[j:j+768] for j in range(0, len(out), 768)]


def main():
    unit = 10**9
    domain = fresh()
    slots = [x.to_bytes(4, "big") for x in secrets.SystemRandom().sample(range(2**32), 3)]
    keys = [generate_paillier_keypair(n_length=3072) for _ in slots]
    ns = [pub.n.to_bytes(384, "big") for pub, _ in keys]
    secrets_ = [fresh() for _ in slots]
    grants = [fresh() for _ in slots]
    policy = bytes([0, 10, 1]) + amount(1) + amount(2 * unit)
    incomes = [pub.raw_encrypt(x).to_bytes(768, "big")
               for (pub, _), x in zip(keys, [49 * unit, 0, 0])]
    used = [0] * 3
    version = [0] * 3

    def opening(i):
        return (domain + secrets_[i] + grants[i] + word(0)
                + word(used[i]) + word(version[i]) + word(0))

    def records():
        return [slot + invoke("leaf", opening(i)) + ns[i] + incomes[i]
                for i, slot in enumerate(slots)]

    def snapshot(rows):
        paths = [invoke("directory", slot + b"".join(rows)) for slot in slots]
        require(all(p[:32] == paths[0][:32] for p in paths))
        return paths[0][:32], [p[32:] for p in paths]

    current = records()
    root, paths = snapshot(current)
    for sender, receiver, value in [(0, 1, unit), (1, 0, unit // 2)]:
        fee = value // 1000
        anchor = fresh()
        pub, sk = keys[sender]
        view = pow(pub.n, -1, lcm(sk.p - 1, sk.q - 1)).to_bytes(384, "big")
        tail = ns[receiver] + ns[2] + ns[sender] + policy + incomes[sender]
        pins = grants[sender] + anchor + domain + root + tail
        req = (opening(sender) + paths[sender] + slots[sender] + anchor
               + amount(value) + amount(fee) + tail + view)
        if "--android" in sys.argv:
            pair = phone(req)
            frame, warm = pair[:10134], pair[10134:]
            require(frame != warm and frame[:128] == warm[:128])
            require(invoke("linked", pins + warm, "verify") == b"ok")
        else:
            frame = invoke("linked", req, "prove")
        require(invoke("linked", pins + frame, "verify") == b"ok")
        used[sender] += value + fee
        version[sender] += 1
        debit = records()
        require(snapshot(debit)[0] == frame[96:128])
        targets = [receiver, 2]
        rows = [ns[i] + incomes[i] + frame[start:start+768]
                for i, start in zip(targets, [1347, 2883])]
        for i, ct in zip(targets, products(rows)):
            incomes[i] = ct
        updated = records()
        edits = [old + new + path for old, new, path in zip(current, updated, paths)]
        result = invoke("refresh", root + b"".join(edits))
        before = root
        root, paths = result[:32], [result[i:i+1024] for i in range(32, len(result), 1024)]
        require((root, paths) == snapshot(updated))
        require(root != before and root != frame[96:128])
        invoke("linked", pins[:96] + root + pins[128:] + frame, "verify", reject=True)
        current = updated
        available = [key.raw_decrypt(int.from_bytes(ct, "big")) - spent
                     for (_, key), ct, spent in zip(keys, incomes, used)]
        expected = ([47999000000, 1000000000, 1000000] if sender == 0
                    else [48499000000, 499500000, 1500000])
        require(available == expected and sum(available) == 49 * unit)
        print("step", sender + 1, "verified units", available, "stale root rejected")


if __name__ == "__main__":
    main()
