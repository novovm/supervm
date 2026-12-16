"""Same H3 economics, scope, accounts, seeds, epochs, nullifier commitments and blinds."""
from pathlib import Path
from secrets import token_bytes
from subprocess import run as child
from exporter_pair import (
    run,
    check,
    require,
    send,
    restore,
    VALUES,
    view,
    nkc,
    digest,
    InvalidTag,
)

root = Path("D:/WEB3_AI/AOEM/target-c-hpke-kdf-test")
native = root / "delivery-native/native.exe"
hpke = root / "h3_delivery_compare.exe"


def local(mode, data, reject=False):
    p = child([native, mode], capture_output=True, input=data)
    require((p.returncode != 0 and not p.stdout) if reject else p.returncode == 0)
    return p.stdout


def main():
    scope = (7).to_bytes(8, "big") + token_bytes(32)
    seeds = [token_bytes(32) for _ in VALUES]
    accounts = [b"\x20" + token_bytes(32) for _ in VALUES]
    rows = []
    payload = scope
    for i, (seed, account, value) in enumerate(zip(seeds, accounts, VALUES)):
        nk = nkc(seed, scope, account)
        row = send(
            0,
            scope,
            account,
            value,
            i + 1,
            view(seed).public_key().public_bytes_raw(),
            nk,
        )
        rows.append(row)
        require(row[0][208:241] == account)
        payload += (
            local("pub", seed) + (i + 1).to_bytes(16, "big") + nk + row[0][209:289]
        )
    print(
        "native",
        digest(native.read_bytes()).hex(),
        "HPKE",
        digest(hpke.read_bytes()).hex(),
    )
    intents = local("intent", payload)
    require(len(intents) == 96)
    frame, _ = run(native, "prove", payload)
    require(run(native, "verify", intents + frame)[0] == b"verified\n")
    # Valid proof paired with another authorized payee order must not pass.
    changed = intents[32:64] + intents[:32] + intents[64:]
    p = child([native, "verify"], input=changed + frame, capture_output=True)
    require(p.returncode == 1 and not p.stdout)
    for i, seed in enumerate(seeds):
        public = frame[i * 480 : (i + 1) * 480]
        suffix = (i + 1).to_bytes(16, "big") + public
        require(local("recover", seed + suffix) == rows[i][0][209:289])
        local("recover", seeds[(i + 1) % 3] + suffix, True)
        bad = bytearray(suffix)
        bad[16 + 192] ^= 1
        local("recover", seed + bad, True)
    require(run(native, "misdeliver", payload)[0] == b"rejected\n")
    print(
        "native recovered=3 wrong_key=3 changed_cipher=3 public_negative=36 misdelivery=1"
    )
    frame, _ = run(hpke, "prove", b"".join(r[0] for r in rows))
    check(hpke, frame, [r[1] for r in rows])
    for i, (_, row, wire) in enumerate(rows):
        require(
            restore(0, seeds[i], scope, wire, row[-64:]) == (accounts[i], VALUES[i])
        )
        try:
            restore(0, seeds[(i + 1) % 3], scope, wire, row[-64:])
        except InvalidTag:
            continue
        raise ValueError("wrong recipient")
    print("HPKE recovered=3 wrong_key=3 changed_digest=1")


if __name__ == "__main__":
    main()
