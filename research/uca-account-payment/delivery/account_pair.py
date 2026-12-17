"""H3 account arithmetic qualification. No chain input or production admission."""
from base64 import b64encode, b64decode
from secrets import token_bytes, token_hex
from subprocess import run as child
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier, Lock
from time import monotonic
from bound_pair import shell, swap, adb, pair, require, digest, run

exe = pair.root / "delivery-native/account.exe"
arm = pair.root / "delivery-native-android/account.exe"
unit = 10**9


def w(n):
    return n.to_bytes(32, "little")


def local(mode, data):
    return child([exe, mode], input=data, capture_output=True, check=True).stdout


def scan(seed, frames):
    return int.from_bytes(
        local("scan", seed + b"".join(f[:384] for f in frames)), "big"
    )


def phone(payload, anchors, frame):
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    path = "/data/local/tmp/nov-account-" + token_hex(8)
    try:
        child([adb, "push", str(arm), path], check=True)
        shell("chmod", "700", path)
        require(
            shell("sha256sum", path).split()[0].decode()
            == digest(arm.read_bytes()).hex()
        )
        baseline = swap()
        for mode, data in [("series", payload), ("verify", anchors + frame)]:
            start = monotonic()
            result = b64decode(
                b"".join(
                    shell(
                        f"set -o pipefail; base64 -d | {path} {mode} | base64",
                        data=b64encode(data) + b"\n",
                    ).split()
                ),
                validate=True,
            )
            delta = [b - a for a, b in zip(baseline, swap())]
            print(
                "PKL110",
                mode,
                "wall_ms_including_adb_and_checks",
                round(1000 * (monotonic() - start)),
                "swap",
                delta,
            )
            require(
                len(delta) == 2 and all(n >= 0 for n in delta) and sum(delta) <= 8192
            )
            if mode == "series":
                require(len(result) == 3 * len(frame))
                series = [
                    result[j : j + len(frame)]
                    for j in range(0, len(result), len(frame))
                ]
                require(len({f[192:256] for f in series}) == 3)
                for mobile in series:
                    require(
                        mobile[:192] == frame[:192]
                        and local("verify", anchors + mobile) == b"verified\n"
                    )
            else:
                require(result == b"verified\n")
        return mobile
    finally:
        shell("rm", "-f", path)


def main():
    print(
        "Windows",
        digest(exe.read_bytes()).hex(),
        "Android",
        digest(arm.read_bytes()).hex(),
    )
    scope = w(int.from_bytes(token_bytes(31), "little"))
    # Two independent payer secrets, two eligible viewers and the fee viewer.
    # Sender inputs end at public points. No viewer is contacted during proving.
    seeds = [token_bytes(32) for _ in range(3)]
    views = [local("view", s) for s in seeds]
    states = [
        scope + w(int.from_bytes(token_bytes(31), "little")) + w(n * unit) + w(0) + w(0)
        for n in [49, 13]
    ]
    leaves = [local("payer", s) for s in states]
    anchors = local(
        "anchors", scope + b"".join(leaves) + b"".join(v[64:] for v in views)
    )

    def request(i, amount, fee):
        return (
            states[i]
            + w(amount)
            + w(fee)
            + leaves[1 - i]
            + views[1][64:]
            + views[0][:64]
            + views[2][:64]
            + bytes([i, 0])
        )

    data = request(0, unit, unit // 1000)
    frame, _ = run(exe, "prove", data)
    require(frame[160:192] == local("payer", states[0][:96] + w(1001000000) + w(1)))
    require(run(exe, "verify", anchors + frame)[0] == b"verified\n")
    print("windows debit 49000000000 -> 47999000000")
    mobile = phone(data, anchors, frame)
    require(mobile[:192] == frame[:192] and mobile != frame)
    # Deliberately omit all optional notifications and discard the sender payload.
    del data
    require([scan(s, [mobile]) for s in seeds] == [unit, 0, unit // 1000])
    print(
        "PKL110 proof independently verified. View-only user/other/treasury 1000000000/0/1000000"
    )
    second = local("prove", request(1, 2 * unit, 2 * unit // 1000))
    for bad in [
        request(0, 49 * unit, 49 * unit // 1000),
        request(0, unit, unit // 1000 - 1),
    ]:
        require(local("invalid", bad) == b"rejected\n")
    print("overdraft and wrong fee proof attempts rejected")
    stale = bytearray(anchors)
    stale[64] ^= 1
    require(
        child([exe, "verify"], input=stale + frame, capture_output=True).returncode == 1
    )
    # Independent verification outside lock, one atomic compare-and-append
    # inside. No persistent ledger. Both concurrent spends have valid proofs.
    conflict = local("prove", request(0, 3 * unit, 3 * unit // 1000))
    require(conflict[128:160] == frame[128:160] and conflict[160:192] != frame[160:192])
    barrier = Barrier(4)
    lock = Lock()
    accepted = {}

    def submit(f):
        require(local("verify", anchors + f) == b"verified\n")
        serial = f[128:160]
        barrier.wait(timeout=60)
        with lock:
            if serial in accepted:
                return False
            accepted[serial] = f
            return True

    with ThreadPoolExecutor() as pool:
        verdict = list(pool.map(submit, [frame, mobile, conflict, second]))
    require(sum(verdict[:3]) == 1 and verdict[3] and len(accepted) == 2)
    total = (5 if verdict[2] else 3) * unit
    for order in [list(accepted.values()), list(reversed(accepted.values()))]:
        require([scan(s, order) for s in seeds] == [total, 0, total // 1000])
    print(
        "changed grant root rejected; concurrent 4 valid proofs, 2 accepted; same-version replay rejected; merge order independent"
    )


if __name__ == "__main__":
    main()
