"""Local qualification. Only public anchors and proofs enter the replay archive."""
from base64 import b64encode, b64decode
from hashlib import sha256
from pathlib import Path
from secrets import token_bytes, token_hex
from subprocess import run
from tempfile import TemporaryDirectory
import sys
from bound_pair import shell, swap, adb, pair, require, digest

exe = pair.root / "delivery-native/cycle.exe"
arm = pair.root / "delivery-native-android/cycle.exe"
ZERO = bytes(32)
U = 10**9


def word(x):
    return x.to_bytes(32, "little")


def num(x):
    return int.from_bytes(x, "little")


def local(op, data, mode=None):
    p = run([exe, op] + ([mode] if mode else []), input=data, capture_output=True)
    if p.returncode == 1 and mode == "verify":
        raise ValueError("proof rejected")
    if p.returncode:
        raise RuntimeError((op, mode, p.returncode, p.stderr[-500:]))
    if mode:
        print(op, p.stderr.decode().strip(), flush=True)
    return p.stdout


def tree(leaves, n, index=0):
    require(len(leaves) <= n and 0 <= index < len(leaves))
    layers = local("tree", b"".join(leaves + [ZERO] * (n - len(leaves))))
    path = b""
    while n > 1:
        at = (index ^ 1) * 32
        path += layers[at : at + 32]
        layers = layers[n * 32 :]
        n //= 2
        index //= 2
    require(len(layers) == 32)
    return layers, path


def rejected(fn):
    try:
        fn()
    except ValueError:
        return
    raise AssertionError("accepted invalid transition")


class Replay:
    def __init__(self, initial):
        require(len(initial) == 192)
        self.prefix = initial[:32]
        self.directory = initial[32:96]
        self.leaves = [initial[j : j + 32] for j in range(96, 192, 32)]
        self.used = set()
        self.events = []
        self.head = sha256(initial).digest()

    def apply(self, op, f):
        require(op in ("pay", "merge") and len(f) > 384)
        require(f[:64] == self.prefix + tree(self.leaves, 16)[0])
        require(f[128:160] not in self.used and f[160:192] not in self.leaves)
        if op == "merge":
            i = num(f[64:96])
            require(i < len(self.events))
            event = self.events[i]
            require(
                f[96:128] == event[128:160]
                and f[192:320] == event[192:320]
                and f[320:384] == ZERO * 2
            )
        else:
            require(f[64:128] == self.directory)
        require(local(op, f, "verify") == b"ok")
        require(len(self.leaves) < 16)
        self.used.add(f[128:160])
        self.leaves.append(f[160:192])
        if op == "pay":
            self.events.append(f[:384])
        self.head = sha256(self.head + op.encode() + f).digest()


def encode(op, f):
    return bytes([int(op == "merge")]) + len(f).to_bytes(4, "big") + f


def reopen(data, initial, expected):
    v = Replay(initial)
    while data:
        require(len(data) >= 5 and data[0] in (0, 1))
        n = int.from_bytes(data[1:5], "big")
        require(384 < n <= len(data) - 5)
        v.apply(("pay", "merge")[data[0]], data[5 : 5 + n])
        data = data[5 + n :]
    require(v.head == expected)
    return v


def scan(seed, events):
    data = local("scan", seed + b"".join(events))
    return [int.from_bytes(data[j : j + 16], "big") for j in (0, 16)]


def mobile(op, payload):
    require(shell("getprop ro.product.model").strip() == b"PKL110")
    path = "/data/local/tmp/nov-cycle-" + token_hex(8)
    try:
        run([adb, "push", str(arm), path], check=True)
        shell("chmod", "700", path)
        require(
            shell("sha256sum", path).split()[0].decode()
            == digest(arm.read_bytes()).hex()
        )
        before = swap()
        result = shell(
            f"set -o pipefail; base64 -d | {path} {op} prove | base64",
            data=b64encode(payload) + b"\n",
        )
        delta = [b - a for a, b in zip(before, swap())]
        print("PKL110", op, "swap", delta)
        require(len(delta) == 2 and all(t >= 0 for t in delta) and sum(delta) <= 8192)
        return b64decode(b"".join(result.split()), validate=True)
    finally:
        shell("rm", "-f", path)


def qualify(archive):
    print(
        "Windows",
        digest(exe.read_bytes()).hex(),
        "Android",
        digest(arm.read_bytes()).hex(),
    )
    scope = token_bytes(31) + b"\0"
    seeds = [token_bytes(32) for _ in range(4)]
    keys = [local("view", s) for s in seeds]
    grants = [x[64:] for x in keys[:3]]
    # No income is spendable until the certified account commitment changes.
    states = [
        [scope, token_bytes(31) + b"\0", g, word(v * U), ZERO, ZERO, ZERO]
        for g, v in zip(grants, [49, 0, 0])
    ]

    def leaf(s):
        return local("leaf", b"".join(s))

    initial = scope + tree(grants, 4)[0] + keys[3][64:] + b"".join(map(leaf, states))
    v = Replay(initial)
    archive.write_bytes(b"")

    def payload(i, j=None, amount=0):
        state = states[i]
        idx = v.leaves.index(leaf(state))
        _, siblings = tree(v.leaves, 16, idx)
        raw = b"".join(state) + siblings
        if j is None:
            event = v.events[num(state[6])]
            return (
                raw
                + ZERO * 2
                + event[128:160]
                + event[192:320]
                + ZERO
                + seeds[i]
                + bytes([idx, 0])
            )
        return (
            raw
            + tree(grants, 4, j)[1]
            + word(amount)
            + word(amount // 1000)
            + keys[j][:64]
            + keys[3][:64]
            + ZERO
            + bytes([idx, j])
        )

    def advance(i, j=None, amount=0, phone=False):
        op = "merge" if j is None else "pay"
        b = payload(i, j, amount)
        f = mobile(op, b) if phone else local(op, b, "prove")
        next_state = states[i].copy()
        next_state[5] = word(num(next_state[5]) + 1)
        if j is None:
            pos = num(next_state[6])
            credit = scan(seeds[i], [v.events[pos]])[0]
            next_state[3] = word(num(next_state[3]) + credit)
            next_state[6] = word(pos + 1)
        else:
            next_state[4] = word(num(next_state[4]) + amount + amount // 1000)
        require(leaf(next_state) == f[160:192])
        v.apply(op, f)
        with archive.open("ab") as out:
            out.write(encode(op, f))
        states[i] = next_state
        rejected(lambda: v.apply(op, f))
        return f

    def balances(expected):
        available = [num(s[3]) - num(s[4]) for s in states]
        vault = scan(seeds[3], v.events)[1]
        require(available + [vault] == expected and sum(expected) == 49 * U)
        for i, s in enumerate(states):
            received = scan(seeds[i], v.events)[0]
            require(num(s[3]) == received + (49 * U if i == 0 else 0))
        print("verified atoms", expected, flush=True)

    stale_payer = states[0].copy()
    first = advance(0, 1, U)
    require(scan(seeds[1], v.events) == [U, 0])
    require(local("pay", payload(1, 2, U // 2), "reject") == b"rejected")
    wrong = bytearray(payload(1))
    wrong[608:640] = seeds[2]
    require(local("merge", wrong, "reject") == b"rejected")
    before = payload(1)
    merged = advance(1, phone=True)
    balances([47999000000, U, 0, 1000000])
    advance(1, 2, U // 2, phone=True)
    # Re-prove a stale cursor against the new account root using a fresh proof.
    bad = bytearray(payload(1))
    bad[416:576] = before[416:576]
    mismatch = local("merge", bad, "prove")
    require(mismatch[64:96] == word(1))
    rejected(lambda: v.apply("merge", mismatch))
    advance(2)
    advance(2)
    balances([47999000000, 499500000, 500000000, 1500000])
    advance(2, 0, U // 10)
    for _ in range(3):
        advance(0)
    balances([48099000000, 499500000, 399900000, 1600000])
    head = v.head
    del v
    # All CLI provers/verifiers have exited. Only wallet openings and trusted pins survive.
    data = archive.read_bytes()
    rejected(lambda: reopen(data[:4], initial, head))
    corrupted = bytearray(data)
    corrupted[5 + 384] ^= 1
    rejected(lambda: reopen(bytes(corrupted), initial, head))
    # A fresh process has no wallet inputs, and must reproduce all public state.
    cold = run(
        [sys.executable, "-B", __file__, "reopen", str(archive)],
        input=initial + head,
        check=True,
        capture_output=True,
    ).stdout
    v = reopen(data, initial, head)
    require(cold == summary(v))
    print("fresh verifier reconstructed identical root, events, serials", head.hex())
    # Rebuild a valid conflicting spend of version zero against the LATEST root.
    saved = states[0]
    states[0] = stale_payer
    conflict = local("pay", payload(0, 2, 2 * U), "prove")
    states[0] = saved
    require(local("pay", conflict, "verify") == b"ok")
    require(
        conflict[32:64] == tree(v.leaves, 16)[0] and conflict[128:160] == first[128:160]
    )
    rejected(lambda: v.apply("pay", conflict))
    require(v.head == head)
    print("valid fresh proof for consumed version rejected after reopen")
    rejected(lambda: v.apply("pay", first))
    rejected(lambda: v.apply("merge", merged))
    balances([48099000000, 499500000, 399900000, 1600000])
    # 48.048 exceeds A's pre-credit capacity of 47.999.
    advance(0, 1, 48 * U)
    for _ in range(3):
        advance(1)
    balances([51000000, 48499500000, 399900000, 49600000])
    print(
        "PASS public archive",
        len(v.used),
        "steps",
        len(v.events),
        "payments",
        v.head.hex(),
    )


def summary(v):
    return (
        v.head
        + tree(v.leaves, 16)[0]
        + digest(b"".join(sorted(v.used)))
        + digest(b"".join(v.events))
    )


if __name__ == "__main__" and sys.argv[1:2] == ["reopen"]:
    from contextlib import redirect_stdout

    pins = sys.stdin.buffer.read()
    require(len(pins) == 224)
    with redirect_stdout(sys.stderr):
        replay = reopen(Path(sys.argv[2]).read_bytes(), pins[:192], pins[192:])
    sys.stdout.buffer.write(summary(replay))
elif __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        qualify(Path(tmp) / "public-frames.bin")
