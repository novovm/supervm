"""Historical H4 readback only. Never use as wallet input or live balance."""
from pathlib import Path
import tarfile, json, hashlib, sys

if not __debug__:
    raise RuntimeError("assertions required")


def H(b):
    return hashlib.sha256(b).digest()


def be(n, k=8):
    return int(n).to_bytes(k, "big")


def he(x):
    return bytes.fromhex(x.removeprefix("0x"))


d = Path(sys.argv[1])
f = d / "C-V14-H4-mobile-certified-public-state-9219c578.tar.gz"
a = json.loads(
    (d / "C-9caf-Windows-readback-of-mobile-H4-state-fixture.json").read_text(
        encoding="utf-8-sig"
    )
)
assert (
    H(f.read_bytes()).hex()
    == a["fixture_sha256"].lower()
    == "d9ed52512acb2b96eee51ed46bc4b6ea79a3374d41dbb88aeb0b9d7719362c2a"
)
with tarfile.open(f) as t:
    e = json.load(t.extractfile("enrollment.json"))
    p = json.load(t.extractfile("profile.json"))
    nodes = {
        he(Path(n).stem): t.extractfile(n).read()
        for n in t.getnames()
        if n.endswith(".node")
    }
assert e["height"] == a["verified_height"] == 4 and he(e["state_root"]) == he(
    a["state_root"]
)
root = he(a["state_root"])
leaves = {}


def walk(h, prefix="", depth=0):
    b = nodes[h]
    assert H(b"novovm-state-patricia-v1:node\0" + b) == h
    bits = lambda x: format(int.from_bytes(x, "big"), "0256b")
    if b[0] == 1:
        assert (
            bits(b[1:33]).startswith(prefix)
            and len(b) == 35 + int.from_bytes(b[33:35], "big")
            and b[1:33] not in leaves
        )
        leaves[b[1:33]] = (b[35:], depth)
    else:
        assert b[0] == 2 and len(b) == 99
        i = int.from_bytes(b[1:3], "big")
        key = bits(b[3:35])
        assert (
            len(prefix) <= i < 256 and key.startswith(prefix) and set(key[i:]) == {"0"}
        )
        walk(b[35:67], key[:i] + "0", depth + 1)
        walk(b[67:], key[:i] + "1", depth + 1)


walk(root)


def get(key):
    return leaves[H(b"novovm-state-patricia-v1:key\0" + be(len(key)) + key)][0]


assert p["chain_id"] == e["chain_id"] == 781
domain = be(p["chain_id"]) + bytes(p["genesis"])
u = str(e["uca_number"])
assert (
    u == str(a["uca_number"])
    and str(e["receiving_number"]) == str(a["receiving_number"]) == u + u[:-1] + "1"
)
w = int(u[1:3])
pos = be(u[3 : -1 - w]) + be(u[-1 - w : -1], 4)
prefix = (
    b"novovm/uca/receiving/enrollment-proof-position-v2/"
    + domain
    + pos
    + b"\0"
    + pos
    + b"\1"
)
r = get(prefix)
assert len(r) == 97 and r[0] == 1
account = r[1:33]
ref = r[33:65]
assert get(b"novovm/uca/receiving/key-index-v2/" + domain + ref) == pos + b"\1"
assert get(prefix + b"/key/len") == (1952).to_bytes(4, "little")
pub = b"".join(get(prefix + b"/key/page/" + be(i, 2)) for i in range(8))
assert len(pub) == 1952 and H(b"novovm-uca-spend-key/mldsa65/v1\0" + pub) == ref
bal = get(b"novovm/replacement/nov-direct/v1/balance/" + account)
nonce = get(
    b"novovm/replacement/nov-direct/v1/nonce/"
    + H(b"novovm-asset-spend-nonce/v2\0" + domain + b"\x20" + account)
)
assert len(bal) == 16 and len(nonce) == 8
controller = b"novovm/asset-spend-state/v2/" + domain + b"/account/\x20" + account
data = get(controller + b"/page/\0\0")
assert int.from_bytes(get(controller + b"/len"), "little") == len(data)
assert data == b"\x20" + account + b"\1\1\1" + ref + b"\0"
assert (
    bytes(p["genesis"]).hex()
    == "a2077733e289050229a72ca174724af7a729bb86ba5dc0b3f77161eb6bb55091"
)
# note_state stores a 32-byte recovery digest. Hashed keys cannot identify notes.
# This bound is specific to the ff15450d UCA32 suite and pinned H4 archive.
depths = sorted(depth for value, depth in leaves.values() if len(value) == 32)
assert depths == [6, 7]
limit = 5
print(
    json.dumps(
        dict(
            chain=781,
            height=4,
            reachable_leaves=len(leaves),
            account_bytes=len(account),
            key_index_and_opening_key_match=True,
            active_at_h4=True,
            epoch_at_h4=1,
            historical_credit_positive=bool(any(bal)),
            historical_nonce_initialized=True,
            private_holdings="unknown",
            value32_branch_depths=depths,
            k13_branch_limit=limit,
            k13_possible_inputs_upper_bound=sum(depth <= limit for depth in depths),
            live_account_match="not established",
            matches_original_C_verifier_domain=False,
        )
    )
)
