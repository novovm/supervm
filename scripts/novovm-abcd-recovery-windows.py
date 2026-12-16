"""Summarize the controller's ABCD NUAP recovery timeline without adding overlapping spans."""
import json
from pathlib import Path
import sys


def summarize(directory):
    rows = [json.loads(line) for line in (directory / "timeline.jsonl").read_bytes().splitlines()]
    if not rows or any(len(r) != 17 for r in rows):
        raise ValueError("requires phase-aware recovery samples")
    if any(b[0] < a[0] or b[1] < a[1] or any(y < x for x, y in zip(a[11:], b[11:]))
           for a, b in zip(rows, rows[1:])):
        raise ValueError("clock, head or cumulative phase regression")
    # Head publication can precede the RPC index/round update. Exclude those
    # transitional snapshots instead of inferring a spurious R1 -> R0 change.
    rows = [r for r in rows if r[6] == r[1]]
    if not rows:
        raise ValueError("no indexed samples")
    windows = []
    first = rows[0]
    for r in rows[1:]:
        if (first[1], first[5]) == (r[1], r[5]):
            continue
        if first[1] == r[1] and first[5] > r[5]:
            raise ValueError("round regression at one indexed height")
        windows.append(dict(height=first[1]+1, round=first[5],
                            local=first[9], observation_ms=r[0]-first[0],
                            outcome="head advanced" if first[1] < r[1] else "round advanced",
                            state_wait_ms=round((r[11]-first[11])/1e6, 3),
                            admission_ms=round((r[12]-first[12])/1e6, 3),
                            selection_ms=round((r[13]-first[13])/1e6, 3)))
        first = r
    evidence = {}
    detail = directory / "rounds.jsonl"
    if detail.exists():
        for line in detail.read_bytes().splitlines():
            _, _, _, local, state, *_ = json.loads(line)
            key = (state["height"], state["round"])
            item = evidence.setdefault(key, dict(proposal_timeout_seen=False,
                                                 nil_precommit_quorum_seen=False,
                                                 local_proposal_seen=False))
            item["proposal_timeout_seen"] |= state["propose"]["timer_elapsed"] is True
            item["local_proposal_seen"] |= local and state["proposed_round"] == key[1]
            item["nil_precommit_quorum_seen"] |= any(
                v["value"] is None and v["weight"] >= state["quorum_weight"]
                for v in state["precommit"]["value_weights"])
    for w in windows:
        w.update(evidence.get((w["height"], w["round"]), {}))
    return windows


if __name__ == "__main__":
    print(json.dumps(summarize(Path(sys.argv[1])), indent=2))
