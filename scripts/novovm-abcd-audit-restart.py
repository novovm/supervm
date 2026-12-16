"""Reconcile a saved ABCD crash run with the online verifier's exact-set receipt.

Offline accounting only. Supply the original trusted pins and verifier receipt
hash from the qualification record. This does not replace cryptographic replay.
"""
import argparse
import hashlib
import json
from pathlib import Path


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).digest()


def checked(path, pin):
    data = path.read_bytes()
    require(digest(data).hex() == pin, path.name)
    return data


def audit(a):
    base = a.index.parent
    outbox = json.loads((base / "outbox.json").read_bytes())
    fault = json.loads((base / "fault.json").read_bytes())
    before = json.loads(checked(a.before, fault["progress"]))
    proof = json.loads(checked(a.receipt, a.receipt_sha256))
    config = json.loads(checked(a.config, a.config_sha256))
    rows = checked(a.index, a.index_sha256).splitlines()
    history = {bytes.fromhex(json.loads(line)["command"])
               for line in checked(a.history, a.history_sha256).splitlines()}
    require(len(history) == 1243, "unexpected H155 exclusion set")
    chain = outbox["chain_id"]
    parent = outbox["parent"]
    trust = json.loads(checked(a.trust, a.trust_sha256))
    require(trust["parent"] == parent and outbox["trust"] == a.trust_sha256
            and (base / "stage.attempt").read_bytes() == a.index_sha256.encode(),
            "attempt or trusted parent mismatch")
    require(chain == 7875411804 and outbox["index"] == a.index_sha256
            and before["head"] == parent and before["pending"] == len(rows)
            and fault["pending"] == fault["rows"] == len(rows) > 0, "pre-crash state")
    # A transport batch can arrive before an earlier batch. A supplied order
    # must be a full permutation, and the original pinned journal must match.
    order = range(len(rows))
    if a.journal_order:
        order = json.loads(a.journal_order.read_bytes())
        require(isinstance(order, list) and len(order) == len(rows)
                and all(type(i) is int for i in order)
                and sorted(order) == list(range(len(rows))), "invalid journal permutation")
    h = hashlib.sha256(b"NOVOVM-NUAP-PENDING-1" + chain.to_bytes(8, "big")
                       + bytes(config["qualification_body_read"]["genesis"]))
    ids = {}
    for i in order:
        row = json.loads(rows[i])
        require(row["file"] == f"{i}.nuap", "unexpected path")
        raw = checked(base / row["file"], row["sha256"])
        size = int.from_bytes(raw[6:8], "big")
        require(raw[:6] == b"NUAP\x01A" and 0 < size <= len(raw)-8, "NUAP encoding")
        key = digest(b"novovm/uca/application-command/v1\0" + raw[:6] + raw[8:8+size])
        require(key == bytes(row["command"]) and key not in ids
                and key not in history, f"invalid, repeated or historical command {i}")
        ids[key] = row["sha256"]
        h.update(len(raw).to_bytes(4, "big"))
        h.update(raw)
    h.update(h.digest())
    require(h.hexdigest() == fault["sha"] == a.journal_sha256, "journal mismatch")
    tip = proof["point"]
    blocks = proof["per_block"]
    require(proof["kind"] == "certified_online_nuap_series"
            and proof["independently_verified_finality"] is True
            and proof["order_from_body"] is True and proof["chain_id"] == chain
            and proof["blocks"] == len(blocks)
            and [b["height"] for b in blocks] == list(range(parent["height"]+1, tip["height"]+1))
            and all(b["rows"] > 0 for b in blocks)
            and sum(b["rows"] for b in blocks) == proof["rows"] == len(ids)
            == tip["state_version"] - parent["state_version"], "finality coverage")
    for path in a.progress:
        status = json.loads(path.read_bytes())
        require(status["head"] == tip and status["pending"] == 0
                and status["execution_failures"] == 0
                and not status["nuap_recovery_active"]
                and status["rpc_indexed_height"] == tip["height"], path.name)
    with a.output.open("xb") as f:
        f.write(b"command_id,signed_sha256,journal_sha256,exact_set_receipt_sha256\n")
        for key, sha in ids.items():
            f.write(f"{key.hex()},{sha},{a.journal_sha256},{a.receipt_sha256}\n".encode())
    print(len(ids), tip["height"], digest(a.output.read_bytes()).hex())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("index", "receipt", "config", "trust", "history"):
        parser.add_argument(name, type=Path)
        parser.add_argument(name + "_sha256")
    parser.add_argument("before", type=Path)
    parser.add_argument("journal_sha256")
    parser.add_argument("output", type=Path)
    parser.add_argument("progress", type=Path, nargs="+")
    parser.add_argument("--journal-order", type=Path, help="JSON array of zero-based input indices")
    audit(parser.parse_args())
