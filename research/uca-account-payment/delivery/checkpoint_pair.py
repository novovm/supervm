"""Three-slot checkpoint qualification. Only public data enters replay."""
import sys
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
from hashlib import sha256
from cycle_pair import (
    local,
    mobile,
    tree,
    token_bytes,
    word,
    U,
    require,
    rejected,
    digest,
)


def cp(mode, data):
    return local("checkpoint", data, mode)


def small(n):
    return n.to_bytes(8, "little")


def recover(row, idx):
    return int.from_bytes(
        cp("recover", seeds[idx] + row[:64] + row[64 * (idx + 1) : 64 * (idx + 2)]),
        "little",
    )


class Replay:
    def __init__(self, initial):
        self.row = initial[:320]
        self.leaves = [initial[j : j + 32] for j in range(320, 416, 32)]
        self.used = set()
        self.tip = digest(scope + keys + initial)

    def apply(self, f):
        require(f[:64] == scope + tree(self.leaves, 16)[0])
        require(f[128:704] == keys + self.row)
        require(f[64:96] not in self.used and f[96:128] not in self.leaves)
        require(cp("verify", f) == b"ok")
        row = cp("add", self.row + f[704:1024])
        tip = digest(self.tip + f + row)
        self.leaves.append(f[96:128])
        self.used.add(f[64:96])
        self.row, self.tip = row, tip


def summary(v):
    return v.tip + tree(v.leaves, 16)[0] + digest(b"".join(sorted(v.used))) + v.row


if sys.argv[1:2] == ["reopen"]:
    from contextlib import redirect_stdout

    data = Path(sys.argv[2]).read_bytes()
    scope, keys = data[:32], data[32:288]
    pins = sys.stdin.buffer.read()
    require(len(pins) == 64 and digest(data[:704]) == pins[:32])
    with redirect_stdout(sys.stderr):
        replay = Replay(data[288:704])
        for at in range(704, len(data), 3808):
            frame = data[at : at + 3808]
            require(len(frame) == 3808)
            replay.apply(frame)
        require(replay.tip == pins[32:])
        result = summary(replay)
    sys.stdout.buffer.write(result)
    sys.exit()


def cold(proofs):
    header = scope + keys + initial
    pins = digest(header) + chain.tip
    with TemporaryDirectory() as temp:
        path = Path(temp) / "public.bin"
        path.write_bytes(header + b"".join(proofs))
        args = [sys.executable, __file__, "reopen", str(path)]
        check = run(args, input=pins, capture_output=True, check=True)
        require(check.stdout == summary(chain))
        path.write_bytes(header + b"".join(proofs[:-1]))
        require(run(args, input=pins, capture_output=True).returncode != 0)
    print("cold public replay matched, missing final frame rejected")


seeds = [token_bytes(32) for _ in range(4)]
directory = [local("view", seed) for seed in seeds]
keys = b"".join(d[:64] for d in directory)
if "--bulk" in sys.argv:
    row = cp("bulk", keys + small(100000))
    require([recover(row, j) for j in range(4)] == [0, U * 100000, 0, U * 100])
    print("100000 encrypted additions OK")
    bulk = row


scope = token_bytes(31) + bytes(1)


def state(i, spent, version):
    return (
        scope
        + secrets[i]
        + directory[i][64:]
        + word(49 * U if i == 0 else 0)
        + word(spent)
        + word(version)
        + word(0)
    )


def payload(i, j, amount, stale=False):
    idx = i if stale else indices[i]
    st = state(i, 0, 0) if stale else state(i, spent[i], versions[i])
    require(local("leaf", st) == chain.leaves[idx])
    anchor = sha256(
        b"NOV/checkpoint/test/1"
        + scope
        + tree(chain.leaves, 16)[0]
        + keys
        + chain.row
        + chain.tip
    ).digest()
    income = 0
    return (
        st
        + tree(chain.leaves, 16, idx)[1]
        + keys
        + chain.row
        + seeds[i]
        + small(income)
        + small(amount)
        + small(amount // 1000)
        + bytes([idx, i, j])
        + chain.tip
        + anchor
    )


secrets = [token_bytes(31) + bytes(1) for _ in range(3)]
spent, versions, indices = [0] * 3, [0] * 3, list(range(3))
initial = (bulk if "--bulk" in sys.argv else cp("init", keys)) + b"".join(
    local("leaf", state(i, 0, 0)) for i in indices
)
chain = Replay(initial)
if "--cold-pay" in sys.argv:
    from cold_pay import compare

    compare(payload(0, 1, U))
    sys.exit()
if "--bulk" in sys.argv:
    data = payload(1, 2, U)
    payment = mobile("checkpoint", data) if "--phone" in sys.argv else cp("prove", data)
    chain.apply(payment)
    require(recover(chain.row, 1) == 100000 * U)
    require(recover(chain.row, 2) == U)
    require(chain.leaves[-1] == local("leaf", state(1, U + U // 1000, 1)))
    rejected(lambda: chain.apply(payment))
    cold([payment])
    print("merchant single proof accepted against 100000 encrypted additions")
    sys.exit()
proofs = []
for i, j, amount in [(0, 1, U), (1, 2, U // 2), (2, 0, U // 10)]:
    data = payload(i, j, amount)
    f = mobile("checkpoint", data) if "--phone" in sys.argv else cp("prove", data)
    if i == 0:
        rejected(lambda: chain.apply(f[:704] + f[768:832] + f[704:768] + f[832:]))
    chain.apply(f)
    proofs.append(f)
    spent[i] += amount + amount // 1000
    versions[i] += 1
    indices[i] = len(chain.leaves) - 1
    require(local("leaf", state(i, spent[i], versions[i])) == f[96:128])
    rejected(lambda: chain.apply(f))
cold(proofs)
pin = chain.tip
chain = Replay(initial)
for proof in proofs:
    chain.apply(proof)
require(chain.tip == pin)
balances = [recover(chain.row, i) for i in range(4)]
balances[0] += 49 * U
for i in range(3):
    balances[i] -= spent[i]
print("replayed", balances)
require(balances == [48099000000, 499500000, 399900000, 1600000])
# Fresh inclusion witness to the old debit leaf under today's root and new income.
again = cp("prove", payload(0, 2, U, True))
require(again[64:96] == proofs[0][64:96] and cp("verify", again) == b"ok")
rejected(lambda: chain.apply(again))
d = payload(1, 0, U)
require(cp("reject", d[:960] + small(U) + d[968:987]) == b"")
require(cp("reject", d[:960] + small(2 * U) + d[968:987]) == b"")
require(chain.tip == pin)
print("replay, stale spend, overspend, false income, altered ciphertext checks passed")
