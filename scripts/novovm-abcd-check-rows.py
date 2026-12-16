"""Cross-check bounded local admission events against the original NUAP index."""
import argparse
import csv
import hashlib
import json
from collections import Counter, defaultdict
from pathlib import Path


def require(ok, why):
    if not ok:
        raise ValueError(why)


def commands(index):
    ids = set()
    for line in index.read_bytes().splitlines():
        row = json.loads(line)
        require(Path(row["file"]).name == row["file"], "nonlocal input")
        raw = (index.parent / row["file"]).read_bytes()
        require(hashlib.sha256(raw).hexdigest() == row["sha256"], "file mismatch")
        require(raw.startswith(b"NUAP\x01\x41"), "unexpected wire format")
        size = int.from_bytes(raw[6:8], "big")
        require(0 < size <= len(raw) - 8, "invalid intent")
        cmd = hashlib.sha256(b"novovm/uca/application-command/v1\0" + raw[:6] + raw[8:8+size]).digest()
        require(cmd == bytes(row["command"]) and cmd not in ids, "duplicate or wrong ID")
        ids.add(cmd)
    require(ids, "empty index")
    return ids


def analyze(ids, trace, status):
    lines = trace.read_text().splitlines()
    require(lines and lines.pop() == "# dropped=0", "incomplete trace")
    events = defaultdict(Counter)
    sources = Counter()
    groups = Counter()
    for row in csv.DictReader(lines):
        key = bytes.fromhex(row["command"].removeprefix("0x"))
        kind = row["event"]
        require(key in ids, "unexpected command")
        require(kind in ("checked", "checked_pending", "checked_receipt",
                         "bad_signature", "pending_copy", "finalized_hint"), "unknown event")
        events[key][kind] += 1
        sources[row["source"], kind] += 1
        groups[row["height"], row["round"], row["source"], kind] += 1
    hist = Counter(e.total()-e["pending_copy"]-e["finalized_hint"] for e in (events[k] for k in ids))
    checks = sum(k*v for k, v in hist.items())
    snapshot = json.loads(status.read_bytes())
    require(checks == snapshot["rpc_authentication"]["checked_rows"], "signature row count mismatch")
    print(trace.name, "checks per ID", sorted(hist.items()), "checked", checks,
          "sources", sorted(sources.items()))
    crit = snapshot["stage_profile"]["critical_path"]
    print("critical", crit["enabled"], "dropped", crit["dropped"], "events", len(crit["events"]))
    require(crit["enabled"] and not crit["dropped"], "critical events incomplete")
    return events, groups, crit["events"]


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("index", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("--pair", nargs=2, action="append", required=True, type=Path)
    a = p.parse_args()
    ids = commands(a.index)
    results = [analyze(ids, *pair) for pair in a.pair]
    with a.output.open("x", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["command", *[x.name for x, _ in a.pair]])
        for cmd in sorted(ids):
            writer.writerow([cmd.hex(), *[json.dumps(events[cmd], sort_keys=True)
                                         for events, _, _ in results]])
    with a.output.with_suffix(".rounds.csv").open("x", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["trace", "height", "round", "source", "event", "rows"])
        for (trace, _), (_, groups, _) in zip(a.pair, results):
            for key, count in sorted(groups.items()):
                writer.writerow([trace.name, *key, count])
    with a.output.with_suffix(".timeline.csv").open("x", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["trace", "height", "round", "local_us", "wall_us", "event", "value", "body"])
        for (trace, _), (_, _, critical) in zip(a.pair, results):
            for e in critical:
                writer.writerow([trace.name, e["height"], e["round"], e["elapsed_ns"]//1000,
                                 e["wall_unix_us"], e["event"], e["value"], e["body"]])
