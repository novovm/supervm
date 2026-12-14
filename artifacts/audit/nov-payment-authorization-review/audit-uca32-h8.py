"""Local aggregate geometry only. Requires previously verified checkpoint records.
Never authenticates finality, discovers ownership or infers an account balance.
"""
import hashlib
import json
import sys
from collections import Counter
from pathlib import Path


def require(ok):
    if not ok:
        raise ValueError("invalid checkpoint or incomplete tree")


def digest(s):
    value = bytes.fromhex(s.removeprefix("0x"))
    require(len(value) == 32 and any(value))
    return value


def collect(folder, root):
    hist, candidates = Counter(), Counter()
    pending = [(root, "", 0)]
    visited = set()
    while pending:
        h, prefix, depth = pending.pop()
        require(h not in visited)
        visited.add(h)
        path = folder / ("0x" + h.hex() + ".node")
        require(path.is_file() and not path.is_symlink() and path.stat().st_size <= 65570)
        b = path.read_bytes()
        require(hashlib.sha256(b"novovm-state-patricia-v1:node\0" + b).digest() == h)
        if b[0] == 1:
            bits = format(int.from_bytes(b[1:33], "big"), "0256b")
            require(bits.startswith(prefix) and len(b) == 35 + int.from_bytes(b[33:35], "big"))
            hist[depth] += 1
            if len(b) == 35 + 32:
                candidates[depth] += 1
        else:
            require(b[0] == 2 and len(b) == 99)
            i = int.from_bytes(b[1:3], "big")
            bits = format(int.from_bytes(b[3:35], "big"), "0256b")
            require(len(prefix) <= i < 256 and bits.startswith(prefix) and set(bits[i:]) == {"0"})
            for side, child in enumerate((b[35:67], b[67:])):
                pending.append((child, bits[:i] + str(side), depth + 1))
    return hist, candidates


def audit(directory):
    def load(p):
        return json.loads(p.read_text(encoding="utf-8-sig"))

    a = load(directory / "verified-h8-summary.json")
    b = load(directory / "network-h8-final-acceptance.json")
    require(a["verified"] is True and a["height"] == b["height"] == 8)
    for name in ("block_hash", "state_root", "proof_sha256"):
        require(digest(a[name]) == digest(b[name]))
    snapshot = directory / "b-network-certified-state-20261204-060634"
    chain = load(snapshot / "pinned-b-only.json")["chain_id"]
    require(chain == 91129655606029)
    if sys.platform == "win32":
        snapshot = Path("\\\\?\\" + str(snapshot.resolve()))
    folder, = (snapshot / "NOVOVM" / "native-discovery").rglob("state-nodes")
    hist, candidates = collect(folder, digest(a["state_root"]))
    return dict(scope="historical H8 only", chain=chain, height=8, leaves=sum(hist.values()),
                depth_histogram=hist, value32_depth_histogram=candidates,
                value32_upper_bounds={n: sum(k for d, k in candidates.items() if d <= n)
                                      for n in (5, 6)}, authenticated_holdings="unknown")


if __name__ == "__main__":
    try:
        print(json.dumps(audit(Path(sys.argv[1])), sort_keys=True))
    except (IndexError, KeyError, ValueError, TypeError, OSError):
        sys.exit("No measurement: checkpoint mismatch, missing data or invalid tree.")
